use crate::parser::oracle_nom::error::{oracle_err, OracleError, OracleResult};
use nom::branch::alt;
use nom::bytes::complete::{is_not, tag, tag_no_case, take_till, take_until};
use nom::character::complete::{anychar, multispace0, multispace1, one_of};
use nom::combinator::{
    all_consuming, eof, map, map_opt, not, opt, peek, recognize, rest, value, verify,
};
use nom::multi::{many_till, separated_list1};
use nom::sequence::{delimited, pair, preceded, terminated};
use nom::Parser;

use super::super::oracle_cost::parse_fixed_blight;
use super::super::oracle_nom::bridge::nom_on_lower;
use super::super::oracle_nom::condition::parse_werent;
use super::super::oracle_nom::duration::parse_duration;
use super::super::oracle_nom::enters_under::{
    bind_control_clause, fold_control_clauses, name_entry_control_antecedent,
};
use super::super::oracle_nom::filter::parse_not_chosen_this_way;
use super::super::oracle_nom::primitives as nom_primitives;
use super::super::oracle_nom::primitives::parse_keyword_name;
use super::super::oracle_nom::target::controller_phrase_among;
use super::super::oracle_target::{parse_target, parse_target_with_ctx, parse_type_phrase_folding};
use super::super::oracle_util::{contains_possessive, parse_count_expr, parse_subtype, TextPair};
use super::imperative::{
    parse_same_name_reference, parse_subject_hand_owner, CHOOSER_DOMAIN_CONTROLLERS,
};
use super::lower::WhereXBinding;
use super::{apply_where_x_to_filter, release_iteration_destination, strip_trailing_where_x};
use crate::parser::oracle_ir::ast::*;
use crate::parser::oracle_ir::context::ParseContext;
use crate::parser::oracle_ir::effect_chain::DoesTheSameSubject;
use crate::parser::oracle_quantity::{
    parse_cda_quantity, parse_event_context_quantity, parse_for_each_object_filter_clause,
    parse_quantity_ref,
};
use crate::types::ability::{
    AbilityCondition, AbilityDefinition, AbilityKind, AttachCardinality, AttachSelection,
    CastingPermission, ChoiceAssignmentSide, ChoiceType, ChooseFromZoneConstraint, Chooser,
    ChosenGroupId, Comparator, ContinuousModification, ControllerRef, CopyRecipient,
    CopyRetargetPermission, CounterSourceRider, DigRestOrder, DigRestRemainder, DigSecondKeep,
    DigSource, Duration, Effect, EffectScope, ExcessRecipient, ExileConcealment, FaceDownBody,
    FaceDownProfile, FilterProp, ForEachCategoryAction, LibraryPosition, ManaSpendRestriction,
    MultiTargetSpec, ObjectScope, PermissionGrantee, PlayerFilter, PtValue, QuantityExpr,
    QuantityRef, RevealUntilDisposition, SpellStackToGraveyardReplacement, StaticDefinition,
    SubAbilityLink, TargetChoiceTiming, TargetFilter, ThisWayCause, TokenAttackDestination,
    TypeFilter, TypedFilter,
};
use crate::types::card_type::CoreType;
use crate::types::counter::CounterType;
use crate::types::keywords::{Keyword, KeywordKind};
use crate::types::mana::ManaCost;
use crate::types::statics::StaticMode;
use crate::types::zones::Zone;

/// CR 303.4f: Parse the host of "put it onto the battlefield attached to X"
/// inside a library-search compound.
fn parse_search_attach_host_ref(input: &str) -> OracleResult<'_, TargetFilter> {
    alt((
        value(
            TargetFilter::SelfRef,
            alt((
                tag("~"),
                tag("this creature"),
                tag("this permanent"),
                tag("this artifact"),
            )),
        ),
        value(
            TargetFilter::ParentTarget,
            alt((
                tag("that enchanted creature"),
                tag("that enchanted permanent"),
                tag("enchanted player"),
                tag("that player"),
                tag("that creature"),
                tag("that permanent"),
                tag("that token"),
                tag("that card"),
                tag("the creature"),
                tag("the permanent"),
                tag("the token"),
            )),
        ),
        parse_search_attach_host_target,
    ))
    .parse(input)
}

fn parse_search_attach_host_target(input: &str) -> OracleResult<'_, TargetFilter> {
    let (filter, remainder) = parse_target(input);
    if remainder.trim().is_empty() {
        Ok((remainder, filter))
    } else {
        Err(nom::Err::Error(OracleError::new(
            input,
            nom::error::ErrorKind::Fail,
        )))
    }
}

fn parse_search_attach_host_phrase_comma(input: &str) -> OracleResult<'_, TargetFilter> {
    let (rest, phrase) = take_until(",")(input)?;
    let (rest, _) = tag(",")(rest)?;
    let (_, filter) = parse_search_attach_host_ref(phrase.trim())?;
    Ok((rest, filter))
}

fn parse_search_attach_host_phrase_then(input: &str) -> OracleResult<'_, TargetFilter> {
    let (rest, phrase) = take_until(" then ")(input)?;
    let (rest, _) = tag(" then ")(rest)?;
    let (_, filter) = parse_search_attach_host_ref(phrase.trim())?;
    Ok((rest, filter))
}

fn parse_search_attach_host_phrase_period(input: &str) -> OracleResult<'_, TargetFilter> {
    let (rest, phrase) = take_until(".")(input)?;
    let (rest, _) = tag(".")(rest)?;
    let (_, filter) = parse_search_attach_host_ref(phrase.trim())?;
    Ok((rest, filter))
}

fn parse_search_attach_host_phrase_eof(input: &str) -> OracleResult<'_, TargetFilter> {
    let (_, filter) = all_consuming(parse_search_attach_host_ref).parse(input)?;
    Ok(("", filter))
}

fn parse_search_attach_host_phrase(input: &str) -> OracleResult<'_, TargetFilter> {
    alt((
        parse_search_attach_host_phrase_comma,
        parse_search_attach_host_phrase_then,
        parse_search_attach_host_phrase_period,
        parse_search_attach_host_phrase_eof,
    ))
    .parse(input)
}

/// CR 701.3a + CR 303.4f: Parse an "attached to <host>" rider from return /
/// search destination remainders (Gift of Immortality, Next of Kin, Lynde).
///
/// Returns `(host, unconsumed_remainder)` so rules-bearing suffixes after the
/// host phrase (`, then attach …`, `. Exile those Auras …`) stay available for
/// normal continuation parsing (Cass, Hand of Vengeance; Storm Herald).
pub(crate) fn parse_search_attach_host(text: &str) -> Option<(TargetFilter, &str)> {
    let lower = text.to_ascii_lowercase();
    nom_on_lower(text, &lower, |input| {
        let (input, _) = take_until("attached to").parse(input)?;
        let (input, _) = tag("attached to ").parse(input)?;
        let (input, filter) = parse_search_attach_host_phrase(input)?;
        Ok((input, filter))
    })
}

/// CR 608.2c + CR 701.23i: Strip a leading player-subject from a search-result
/// continuation chunk so the absorption matcher sees the bare verb form. Used
/// by the SearchDestination follow-up absorber to handle iterated-search
/// variants (Winds of Abandon: "those players put those cards onto the
/// battlefield tapped") whose subject was demoted from a top-level subject
/// because the put-step has already been folded into the search continuation.
///
/// Single nom `alt()` over the player-subject prefixes — extend by adding new
/// arms here, never by adding more enumerated `matches!` arms downstream.
///
/// Intentionally does NOT delegate to `subject::parse_subject_application`:
/// that function is a full subject parser that returns a `SubjectApplication`
/// (filter + targeting + multi-target spec) for use at clause boundaries.
/// Here we only need to peel a known set of player-pronoun prefixes from a
/// continuation chunk before re-tokenizing — there is no filter to derive,
/// no target to attach, and no multi-target structure. The simpler local form
/// keeps the search-continuation absorber decoupled from the subject parser's
/// richer return type and avoids constructing/then-discarding a
/// `SubjectApplication` on the hot continuation path.
fn strip_search_result_subject(lower: &str) -> &str {
    alt((
        tag::<_, _, OracleError<'_>>("those players "),
        tag("that player "),
        tag("each player "),
    ))
    .parse(lower)
    .map(|(rest, _)| rest)
    .unwrap_or(lower)
}

fn is_search_result_reveal_clause(lower: &str) -> bool {
    search_result_reveal_number(lower).is_some()
}

pub(super) fn search_result_reveal_number(lower: &str) -> Option<AnaphorNumber> {
    all_consuming(delimited(
        tag::<_, _, OracleError<'_>>("reveal "),
        alt((
            value(
                AnaphorNumber::Singular,
                alt((tag("that card"), tag("the card"), tag("it"))),
            ),
            value(
                AnaphorNumber::Plural,
                alt((tag("those cards"), tag("them"))),
            ),
        )),
        opt(tag(".")),
    ))
    .parse(lower.trim())
    .ok()
    .map(|(_, number)| number)
}

/// CR 701.23a + CR 406.3: compose the optional continuation connector, the
/// searched-card reference, and the concealment suffix. `all_consuming` is
/// intentional: a later rider (for example, a counter instruction) belongs to
/// a different parser and must not be silently swallowed by this continuation.
fn parse_exile_search_result_clause(lower: &str) -> Option<bool> {
    let input = lower.trim();
    all_consuming(map(
        (
            opt(terminated(
                alt((tag::<_, _, OracleError<'_>>("and then"), tag("then"))),
                multispace1,
            )),
            tag("exile"),
            multispace1,
            alt((
                tag::<_, _, OracleError<'_>>("those cards"),
                tag("that card"),
                tag("the card"),
                tag("them"),
                tag("it"),
            )),
            opt(alt((tag(" face down"), tag(" in a face-down pile")))),
            opt(tag(".")),
        ),
        |(_, _, _, _, face_down, _)| face_down.is_some(),
    ))
    .parse(input)
    .ok()
    .map(|(_, face_down)| face_down)
}

#[derive(Clone, Copy)]
pub(super) enum SearchResultReferent {
    ThatCard,
    It,
    Them,
    ThoseCards,
}

fn parse_search_result_referent(input: &str) -> OracleResult<'_, SearchResultReferent> {
    alt((
        value(SearchResultReferent::ThatCard, tag("that card ")),
        value(SearchResultReferent::It, tag("it ")),
        value(SearchResultReferent::Them, tag("them ")),
        value(SearchResultReferent::ThoseCards, tag("those cards ")),
    ))
    .parse(input)
}

pub(super) fn parse_put_into_your_hand_prefix(
    input: &str,
) -> OracleResult<'_, SearchResultReferent> {
    let (input, _) = tag("put ").parse(input)?;
    let (input, referent) = parse_search_result_referent(input)?;
    let (input, _) = tag("into your hand").parse(input)?;
    Ok((input, referent))
}

#[derive(Clone, Copy)]
enum PutAgreement {
    Bare,
    ThirdPerson,
}

/// CR 701.23a + CR 608.2c: The common prefix of a search-result Battlefield
/// delivery, retaining agreement and referent for the continuation's caller.
fn parse_search_result_put_onto_battlefield_restatement(
    input: &str,
) -> OracleResult<'_, (PutAgreement, SearchResultReferent, bool)> {
    let (input, agreement) = alt((
        value(PutAgreement::Bare, tag("put ")),
        value(PutAgreement::ThirdPerson, tag("puts ")),
    ))
    .parse(input)?;
    let (input, referent) = parse_search_result_referent(input)?;
    let (input, _) = tag("onto the battlefield").parse(input)?;
    let (input, tapped) = opt(tag(" tapped")).parse(input)?;
    Ok((input, (agreement, referent, tapped.is_some())))
}

/// CR 701.23a + CR 608.2c: The common prefix of a search-result hand delivery,
/// retaining agreement and referent for destination-rider cohesion.
fn parse_search_result_put_into_hand_restatement(
    input: &str,
) -> OracleResult<'_, (PutAgreement, SearchResultReferent)> {
    let (input, agreement) = alt((
        value(PutAgreement::Bare, tag("put ")),
        value(PutAgreement::ThirdPerson, tag("puts ")),
    ))
    .parse(input)?;
    let (input, referent) = parse_search_result_referent(input)?;
    let (input, _) = alt((tag("into your hand"), tag("into their hand"))).parse(input)?;
    Ok((input, (agreement, referent)))
}

/// CR 701.23a + CR 608.2c: True when the bare-`and` remainder is a search-result
/// destination rider ("put(s) <referent> onto the battlefield [tapped] / into
/// your|their hand") closed by a clause or sentence terminator (EOF, `.`, `,`,
/// or `;`) rather than a trailing unrelated clause.
fn is_search_result_put_destination_rider(remainder_trimmed: &str) -> bool {
    let lower = remainder_trimmed.trim_start().to_ascii_lowercase();
    let bare = strip_search_result_subject(&lower);
    let Ok((rest, _)) = alt((
        value((), parse_search_result_put_onto_battlefield_restatement),
        value((), parse_search_result_put_into_hand_restatement),
    ))
    .parse(bare) else {
        return false;
    };
    let matched = alt((
        value((), eof::<_, OracleError<'_>>),
        value((), tag(".")),
        value((), tag(",")),
        value((), tag(";")),
    ))
    .parse(rest.trim_start())
    .is_ok();
    matched
}

pub(super) fn inherited_search_delivery_counters(
    source: &str,
) -> Option<Vec<(CounterType, QuantityExpr)>> {
    let lower = source
        .trim()
        .trim_end_matches('.')
        .trim_end()
        .to_ascii_lowercase();
    let (rest, (PutAgreement::ThirdPerson, SearchResultReferent::It, true)) =
        parse_search_result_put_onto_battlefield_restatement(&lower).ok()?
    else {
        return None;
    };
    let (_, counters) = all_consuming(preceded(
        tag(" "),
        super::lower::parse_enter_counters_clause_body,
    ))
    .parse(rest)
    .ok()?;
    Some(counters)
}

/// CR 701.23a + CR 701.18a: Bare "put it onto the battlefield" restatement
/// after a search compound. Shared by the bare-`and` split suppressor and the
/// SearchDestination follow-up absorber.
fn is_search_result_put_onto_battlefield_restatement(lower: &str) -> bool {
    let bare = strip_search_result_subject(lower.trim().trim_end_matches('.'));
    parse_search_result_put_onto_battlefield_restatement(bare)
        .map(|(rest, _)| rest.trim().is_empty())
        .unwrap_or(false)
}

/// CR 608.2c: True when `before_lower` contains "draft a card from " followed by
/// "spellbook" as its terminal noun phrase before " and ".
fn is_spellbook_draft_bare_and_prefix(before_lower: &str) -> bool {
    (
        take_until::<_, _, OracleError<'_>>("draft a card from "),
        tag("draft a card from "),
        take_until("spellbook"),
        tag("spellbook"),
        eof,
    )
        .parse(before_lower.trim_end())
        .is_ok()
}

/// CR 608.2c: Parses the destination rider for a compound spellbook draft:
/// "put it onto the battlefield[ tapped]" or "exile it". Unmodeled riders like
/// "exile it face down" fail to match so they fall through honestly.
fn parse_spellbook_draft_destination_rider(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = alt((
        value(
            (),
            pair(
                tag::<_, _, OracleError<'_>>("put it onto the battlefield"),
                opt(tag(" tapped")),
            ),
        ),
        value((), tag("exile it")),
    ))
    .parse(input)?;
    let (input, _) =
        alt((value((), eof), value((), tag(".")), value((), tag(",")))).parse(input)?;
    Ok((input, ()))
}

/// CR 701.24b + CR 608.2c: Parse a later search-result instruction that puts
/// the found card or cards at a specific position in the searched library.
/// Verb agreement, result referent, and library position are independent
/// grammar axes so controller and inherited player subjects share one
/// production.
fn parse_search_result_library_position_restatement(
    input: &str,
) -> OracleResult<'_, LibraryPosition> {
    let (input, _) = alt((tag::<_, _, OracleError<'_>>("put "), tag("puts "))).parse(input)?;
    let (input, _) = alt((
        tag("that card "),
        tag("it "),
        tag("the card "),
        tag("them "),
        tag("those cards "),
        tag("the chosen cards "),
    ))
    .parse(input)?;
    alt((
        value(LibraryPosition::Top, tag("on top")),
        map(nom_primitives::parse_nth_from_top, |n| {
            LibraryPosition::NthFromTop { n }
        }),
    ))
    .parse(input)
}

fn has_search_result_library_position_restatement(lower: &str) -> bool {
    let bare = strip_search_result_subject(lower.trim().trim_end_matches('.'));
    parse_search_result_library_position_restatement(bare).is_ok()
        || nom_primitives::scan_at_word_boundaries(lower, |input| {
            parse_search_result_library_position_restatement(strip_search_result_subject(input))
        })
        .is_some()
}

fn has_conditional_search_result_destination(lower: &str) -> bool {
    fn parse_clause(input: &str) -> Result<(&str, ()), nom::Err<OracleError<'_>>> {
        let (input, _) = parse_search_result_put_onto_battlefield_restatement(input)?;
        alt((
            value(
                (),
                (
                    alt((tag(" if it's "), tag(" if it is "))),
                    take_until(" card"),
                    tag(" card"),
                    opt(tag(".")),
                ),
            ),
            value(
                (),
                (
                    opt(preceded(tag(" if "), is_not("."))),
                    tag(". otherwise, put "),
                    parse_search_result_referent,
                    tag("into your hand"),
                ),
            ),
        ))
        .parse(input)
    }

    let bare = strip_search_result_subject(lower.trim().trim_end_matches('.'));
    parse_clause(bare).is_ok()
        || nom_primitives::scan_at_word_boundaries(lower, |input| {
            parse_clause(strip_search_result_subject(input))
        })
        .is_some()
}

/// CR 608.2c: a later "put/shuffle the chosen … and the rest …" instruction owns where the found cards go.
fn has_choice_partition_destinations(lower: &str) -> bool {
    nom_primitives::scan_at_word_boundaries(lower, |input| {
        map_opt(rest, parse_choice_partition_destinations).parse(input)
    })
    .is_some()
}

/// Parse count from "choose one/two/three/N of them/those" text using nom combinator.
/// Handles the untargeted chooser prefix forms: "choose ", "you choose ",
/// "an opponent chooses ". The targeted form is a subject the clause parser
/// announces (`lower_targeted_pool_chooser`).
fn parse_choose_count_from_text(lower: &str) -> u32 {
    // Strip chooser prefix using nom combinators (input already lowercase).
    let rest = tag("an opponent chooses ")
        .parse(lower)
        .map(|(rest, _)| rest)
        .unwrap_or_else(|_: nom::Err<OracleError<'_>>| {
            let s = tag::<_, _, OracleError<'_>>("you ")
                .parse(lower)
                .map(|(rest, _)| rest)
                .unwrap_or(lower);
            alt((tag::<_, _, OracleError<'_>>("choose "), tag("chooses ")))
                .parse(s)
                .map(|(rest, _)| rest)
                .unwrap_or(s)
        });
    // Delegate to nom combinator for the number.
    nom_primitives::parse_number
        .parse(rest)
        .map(|(_, n)| n)
        .unwrap_or(1)
}

fn parse_choice_partition_destinations(
    lower: &str,
) -> Option<(Zone, Zone, crate::types::zones::EtbTapState)> {
    parse_put_choice_partition_destinations(lower)
        .or_else(|| parse_shuffle_choice_partition_destinations(lower))
}

fn starts_have_base_power_toughness(input: &str) -> bool {
    value(
        (),
        (
            alt((
                tag_no_case::<_, _, OracleError<'_>>("have"),
                tag_no_case("has"),
            )),
            multispace1,
            tag_no_case("base"),
            multispace1,
            tag_no_case("power"),
            multispace1,
            tag_no_case("and"),
            multispace1,
            tag_no_case("toughness"),
            multispace1,
        ),
    )
    .parse(input)
    .is_ok()
}

fn parse_put_chosen_cards_at_library_position(lower: &str) -> Option<LibraryPosition> {
    value(
        LibraryPosition::Top,
        all_consuming((
            alt((
                tag::<_, _, OracleError<'_>>("put those cards on top"),
                tag("put the chosen cards on top"),
            )),
            opt(alt((
                tag(" of your library"),
                tag(" of their owner's library"),
            ))),
            tag(" in any order"),
            opt(tag(".")),
        )),
    )
    .parse(lower.trim())
    .map(|(_, position)| position)
    .ok()
}

fn parse_put_choice_partition_destinations(
    lower: &str,
) -> Option<(Zone, Zone, crate::types::zones::EtbTapState)> {
    let (rest, _) = tag::<_, _, OracleError<'_>>("put ").parse(lower).ok()?;
    let (rest, _) = parse_chosen_cards_reference(rest).ok()?;
    let (rest, chosen_destination) = parse_choice_partition_destination(rest).ok()?;
    let (rest, _) = tag::<_, _, OracleError<'_>>(" and ").parse(rest).ok()?;
    let (rest, _) = opt(tag::<_, _, OracleError<'_>>("put ")).parse(rest).ok()?;
    let (rest, _) = parse_rest_cards_reference(rest).ok()?;
    let (_, (rest_destination, rest_enter_tapped)) = parse_partition_rest_destination(rest).ok()?;
    Some((chosen_destination, rest_destination, rest_enter_tapped))
}

/// CR 608.2c: the rest pile goes to any partition destination, or onto the
/// battlefield (tapped when printed so).
fn parse_partition_rest_destination(
    input: &str,
) -> Result<(&str, (Zone, crate::types::zones::EtbTapState)), nom::Err<OracleError<'_>>> {
    alt((
        map(parse_choice_partition_destination, |zone| {
            (zone, crate::types::zones::EtbTapState::Unspecified)
        }),
        map(
            preceded(
                tag::<_, _, OracleError<'_>>(" onto the battlefield"),
                opt(tag(" tapped")),
            ),
            |tapped| {
                (
                    Zone::Battlefield,
                    crate::types::zones::EtbTapState::from_legacy_bool(tapped.is_some()),
                )
            },
        ),
    ))
    .parse(input)
}

fn parse_shuffle_choice_partition_destinations(
    lower: &str,
) -> Option<(Zone, Zone, crate::types::zones::EtbTapState)> {
    let (rest, _) = tag::<_, _, OracleError<'_>>("shuffle ").parse(lower).ok()?;
    let (rest, _) = parse_chosen_cards_reference(rest).ok()?;
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>(" into your library"),
        tag(" into their library"),
        tag(" into its owner's library"),
    ))
    .parse(rest)
    .ok()?;
    let (rest, _) = tag::<_, _, OracleError<'_>>(" and put ").parse(rest).ok()?;
    let (rest, _) = parse_rest_cards_reference(rest).ok()?;
    let (_, rest_destination) = parse_choice_partition_destination(rest).ok()?;
    Some((
        Zone::Library,
        rest_destination,
        crate::types::zones::EtbTapState::Unspecified,
    ))
}

fn parse_chosen_cards_reference(input: &str) -> Result<(&str, ()), nom::Err<OracleError<'_>>> {
    value(
        (),
        alt((
            tag::<_, _, OracleError<'_>>("the chosen cards"),
            tag("the chosen card"),
            tag("that card"),
            tag("the card"),
        )),
    )
    .parse(input)
}

pub(super) fn parse_rest_cards_reference(
    input: &str,
) -> Result<(&str, ()), nom::Err<OracleError<'_>>> {
    value(
        (),
        alt((
            tag::<_, _, OracleError<'_>>("the rest"),
            tag("the other cards"),
            tag("the other card"),
            // CR 608.2c: Bare "the other" ("...and the other into your hand")
            // appears in cultivate-class splits. Listed LAST so the longer
            // "the other card(s)" forms above are matched first (no shadowing).
            tag("the other"),
        )),
    )
    .parse(input)
}

/// CR 701.20a: "onto the battlefield" / "into your <zone>" / "into <zone>" kept-zone phrase.
fn parse_reveal_until_kept_zone_phrase(i: &str) -> OracleResult<'_, Zone> {
    let (i, zone) = preceded(
        alt((tag("onto the "), tag("into your "), tag("into "))),
        crate::parser::oracle_target::parse_zone_word,
    )
    .parse(i)?;
    let (i, _) = crate::parser::oracle_target::peek_zone_boundary(i)?;
    Ok((i, zone))
}

/// CR 202.3 + CR 608.2c: "if its mana value is <comparator> <dynamic
/// quantity>, put it onto <zone>[. otherwise, put it into <zone>]." — a
/// card-property branch on the RevealUntil hit card's own mana value,
/// distinct from the player-choice `kept_optional_to` shape ("you may put
/// that card onto the battlefield"). Covers Part in Friendship ("If its mana
/// value is less than or equal to the number of lands you control, put it
/// onto the battlefield. Otherwise, put it into your hand."). The RHS
/// quantity delegates to the shared `nom_quantity::parse_quantity`
/// combinator, so this covers the whole class of dynamic-threshold
/// conditional-destination reveal-until cards — not just "lands you
/// control" — and the trailing "otherwise" clause is optional so the
/// combinator also matches when the two sentences are split into separate
/// continuation chunks (the second chunk then falls through to the existing
/// bare "put it" absorption, which harmlessly refines `kept_destination` to
/// the same "otherwise" zone).
fn parse_reveal_until_conditional_kept(input: &str) -> OracleResult<'_, ContinuationAst> {
    let (i, _) = tag("if its mana value is ").parse(input)?;
    let (i, comparator) = crate::parser::oracle_nom::condition::parse_life_total_comparator(i)?;
    let (i, rhs) = crate::parser::oracle_nom::quantity::parse_quantity(i)?;
    let (i, _) = tag(", put it ").parse(i)?;
    let (i, if_true_destination) = parse_reveal_until_kept_zone_phrase(i)?;
    let (i, otherwise_destination) = opt(preceded(
        tag(". otherwise, put it "),
        parse_reveal_until_kept_zone_phrase,
    ))
    .parse(i)?;

    let filter = TargetFilter::Typed(TypedFilter {
        type_filters: Vec::new(),
        controller: None,
        properties: vec![FilterProp::Cmc {
            comparator,
            value: rhs,
        }],
    });

    Ok((
        i,
        ContinuationAst::RevealUntilConditionalKept {
            filter: Box::new(filter),
            if_true_destination,
            otherwise_destination,
        },
    ))
}

/// CR 701.20a + CR 608.2c: "put all <filter> cards revealed this way <zone>" after a
/// RevealUntil whose until-filter is that same <filter> names exactly the matched set (the
/// loop stops at the Nth match, so every <filter> card revealed is a hit) — the KeepEach
/// disposition to <zone> (Mass Polymorph, Synthetic Destiny, Old Stickfingers). A different
/// filter is a different set and is refused (falls through to the existing arms). A phrase
/// whose built filter is `TargetFilter::Any` is unparsed and cannot establish set identity
/// (it would alias any other degenerate until-filter), so it is refused too;
/// "all cards revealed this way" (empty filter) is the whole pile, owned by
/// `parse_reveal_until_all_to_zone_continuation`; "all other cards revealed this way" is the
/// rest pile (Dance, Pathetic Marionette; Sharp Eraser), owned by the PutRest arm, and is
/// refused by grammar before the filter is built.
fn parse_reveal_until_matched_set_to_zone<'a>(
    input: &'a str,
    reveal_filter: &TargetFilter,
) -> OracleResult<'a, ContinuationAst> {
    let (i, _) = opt(alt((tag("then "), tag("and ")))).parse(input)?;
    let (i, _) = alt((tag("puts "), tag("put "))).parse(i)?;
    let (i, _) = tag("all ").parse(i)?;
    // CR 608.2c: "all other cards revealed this way" names the non-matched rest, not the
    // matched set — refuse the rest-subject head by grammar. Defence in depth: the
    // `TargetFilter::Any` refusal below also stops it aliasing a degenerate until-filter.
    let (i, _) = not(tag("other ")).parse(i)?;
    // CR 608.2c: the phrase must build to a typed filter equal to the until-filter. An
    // unparsed phrase degrades to `Any` and cannot establish set identity.
    let (i, _) = verify(take_until(" cards revealed this way"), |text: &str| {
        if text.is_empty() {
            return false;
        }
        let filter = super::build_reveal_until_filter(text);
        filter != TargetFilter::Any && filter == *reveal_filter
    })
    .parse(i)?;
    let (i, _) = tag(" cards revealed this way ").parse(i)?;
    let (i, destination) = parse_reveal_until_kept_zone_phrase(i)?;
    let (i, _) = (opt(tag(".")), eof).parse(i)?;
    Ok((
        i,
        ContinuationAst::RevealUntilKept {
            destination,
            enter_tapped: false,
            enters_attacking: false,
            any_number: false,
            // eof-anchored: this chunk carries no rest clause; mirrors
            // `parse_reveal_until_rest_zone_and_order`'s no-rest-subject result (None, Preserve),
            // exactly as the Kindred Summons "put those cards" chunk does. A following
            // "then shuffle the rest…"/"then put the rest…" clause refines the rest pile.
            rest_destination: None,
            rest_order: DigRestOrder::Preserve,
            enters_under: None,
            optional_decline: None,
        },
    ))
}

/// CR 701.20a: Parse a whole-clause continuation moving all cards revealed by
/// an earlier `RevealUntil` to a single destination zone.
///
/// Handles:
/// - "puts those cards into their graveyard"
/// - "put those cards into your graveyard"
/// - "put all cards revealed this way on the bottom of your library in any order"
/// - "put all cards revealed this way on the bottom of your library in a random order"
/// - "put all cards revealed this way into your hand"
/// - "put all cards revealed this way into exile"
/// - "put the revealed cards on the bottom of your library in any order"
fn parse_reveal_until_all_to_zone_continuation(input: &str) -> OracleResult<'_, ContinuationAst> {
    alt((
        parse_reveal_until_all_to_zone_standard,
        parse_reveal_until_all_to_zone_that_player,
    ))
    .parse(input)
}

fn parse_reveal_until_put_verb(input: &str) -> OracleResult<'_, &str> {
    type E<'a> = OracleError<'a>;
    alt((tag::<_, _, E>("puts "), tag("put "))).parse(input)
}

fn parse_reveal_until_whole_pile_ref(input: &str) -> OracleResult<'_, &str> {
    type E<'a> = OracleError<'a>;
    alt((
        tag::<_, _, E>("all cards revealed this way"),
        tag("all cards revealed in this way"),
        tag("those cards"),
    ))
    .parse(input)
}

fn parse_reveal_until_graveyard_destination(input: &str) -> OracleResult<'_, Zone> {
    type E<'a> = OracleError<'a>;
    value(
        Zone::Graveyard,
        alt((
            tag::<_, _, E>(" into your graveyard"),
            tag(" into their graveyard"),
            tag(" into their owners' graveyards"),
            tag(" into its owner's graveyard"),
        )),
    )
    .parse(input)
}

fn parse_reveal_until_all_to_zone_standard(input: &str) -> OracleResult<'_, ContinuationAst> {
    type E<'a> = OracleError<'a>;
    let (input, _) = opt(alt((tag::<_, _, E>("then "), tag("and ")))).parse(input)?;
    let (input, _) = parse_reveal_until_put_verb(input)?;
    let (input, _) = alt((
        tag::<_, _, E>("the revealed cards"),
        parse_reveal_until_whole_pile_ref,
    ))
    .parse(input)?;
    let (input, destination) = alt((
        parse_reveal_until_graveyard_destination,
        value(
            Zone::Hand,
            alt((tag::<_, _, E>(" into your hand"), tag(" into their hand"))),
        ),
        value(
            Zone::Exile,
            alt((tag::<_, _, E>(" into exile"), tag(" in exile"))),
        ),
        value(
            Zone::Library,
            alt((
                tag::<_, _, E>(" on the bottom of your library"),
                tag(" on the bottom of their library"),
                tag(" on the bottom of its owner's library"),
                tag(" on the bottom of their owner's library"),
                tag(" on the bottom of their owners' libraries"),
                tag(" into your library"),
                tag(" into their library"),
                tag(" into its owner's library"),
            )),
        ),
    ))
    .parse(input)?;
    let (input, rest_order) = opt(alt((
        value(
            crate::types::ability::DigRestOrder::PlayerChoice,
            tag::<_, _, E>(" in any order"),
        ),
        value(
            crate::types::ability::DigRestOrder::Random,
            tag(" in a random order"),
        ),
    )))
    .parse(input)?;
    // CR 401.4: absent randomization, the owner orders cards placed together in a library.
    let rest_order = rest_order.unwrap_or(if destination == Zone::Library {
        DigRestOrder::PlayerChoice
    } else {
        DigRestOrder::Preserve
    });
    let (input, _) = opt(tag(".")).parse(input)?;
    let (input, _) = eof(input)?;
    Ok((
        input,
        ContinuationAst::RevealUntilAllToZone {
            destination,
            rest_order,
        },
    ))
}

/// CR 701.20a + CR 404.3: Parse the third-person whole-pile placement "that
/// player puts all cards revealed this way into their graveyard" (Mind
/// Funeral). It is the same whole-pile instruction as the imperative arm, so it
/// lowers to [`ContinuationAst::RevealUntilAllToZone`]. The named player owns
/// the pile and, under CR 404.3, may arrange cards put into their graveyard at
/// the same time, so the pile carries `DigRestOrder::PlayerChoice`.
///
/// Scoped to the graveyard destination and the whole-pile subject: Trepanation
/// Blade ("that player puts the revealed cards ...") and Nascent Metamorph
/// ("... on the bottom of their library ...") stay outside this arm.
fn parse_reveal_until_all_to_zone_that_player(input: &str) -> OracleResult<'_, ContinuationAst> {
    type E<'a> = OracleError<'a>;
    let (input, _) = tag::<_, _, E>("that player ").parse(input)?;
    let (input, _) = parse_reveal_until_put_verb(input)?;
    let (input, _) = parse_reveal_until_whole_pile_ref(input)?;
    let (input, destination) = parse_reveal_until_graveyard_destination(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    let (input, _) = eof(input)?;
    Ok((
        input,
        ContinuationAst::RevealUntilAllToZone {
            destination,
            rest_order: DigRestOrder::PlayerChoice,
        },
    ))
}

/// CR 701.20a: Detect the rest-pile zone in a `RevealUntil` continuation
/// chunk. The "rest" subject may be phrased as "the rest" / "all other cards
/// revealed this way" — and may be governed by an
/// imperative verb that itself encodes the zone ("exile all other cards
/// revealed this way" → Exile).
///
/// Returns `None` only when no rest-subject phrase is present in `lower`.
/// When a rest subject is detected but no explicit destination phrase is
/// found, defaults to `Zone::Library` (covers "on the bottom", "in any
/// order", "shuffles ... into their library", and the bare "and the rest"
/// variant). This matches the prior behavior of the kept-card and
/// standalone-rest arms before consolidation.
fn parse_reveal_until_rest_zone(lower: &str) -> Option<Zone> {
    // CR 701.20a: Recognize all rest-subject phrasings used across the
    // RevealUntil family. "the rest" is the canonical form; "all other cards"
    // and "the other cards" appear in Hermit Druid, Avenging Druid, Demonic
    // Consultation, Sacred Guide, Spoils of the Vault, Reviving Vapors, etc.
    let has_rest_subject = nom_primitives::scan_contains(lower, "the rest")
        || nom_primitives::scan_contains(lower, "all other cards")
        || nom_primitives::scan_contains(lower, "other cards revealed this way");
    if !has_rest_subject {
        return None;
    }

    // CR 701.20a: Imperative verb "exile" preceding the rest subject routes
    // the rest pile to exile (Aesthetic Consultation, Demonic Consultation,
    // Divining Witch, Sacred Guide, Spoils of the Vault).
    if nom_primitives::scan_contains(lower, "exile all other cards")
        || nom_primitives::scan_contains(lower, "exile the rest")
        || nom_primitives::scan_contains(lower, "exile the other cards")
    {
        return Some(Zone::Exile);
    }

    // Possessive variants for graveyard cover both single-controller
    // ("your", "their") and multi-controller ("their owners'") forms. The
    // multi-owner form is used by Dance, Pathetic Marionette where each
    // opponent's revealed cards return to their respective graveyards.
    if nom_primitives::scan_contains(lower, "into your graveyard")
        || nom_primitives::scan_contains(lower, "into their graveyard")
        || nom_primitives::scan_contains(lower, "into their owners' graveyards")
    {
        return Some(Zone::Graveyard);
    }

    // Default: bottom of library — covers "on the bottom of your library",
    // "in any order", "shuffles ... into their library", and the bare
    // "and the rest" with no zone phrase.
    Some(Zone::Library)
}

/// CR 401.4 + CR 608.2c: Detect both rest-pile zone and rest ordering for RevealUntil.
fn parse_reveal_until_rest_zone_and_order(lower: &str) -> (Option<Zone>, DigRestOrder) {
    let rest_zone = parse_reveal_until_rest_zone(lower);
    let rest_order = if nom_primitives::scan_contains(lower, "in a random order")
        || nom_primitives::scan_contains(lower, "shuffle ")
        || nom_primitives::scan_contains(lower, "shuffles ")
    {
        DigRestOrder::Random
    } else if nom_primitives::scan_contains(lower, "in any order")
        || rest_zone == Some(Zone::Library)
    {
        // CR 401.4: without an explicit randomization instruction, the owner
        // chooses the order of cards placed together at a library position.
        DigRestOrder::PlayerChoice
    } else {
        DigRestOrder::Preserve
    };
    (rest_zone, rest_order)
}

/// CR 701.20a + CR 701.20e + CR 608.2c: The remainder clause of a REVEAL
/// instruction — "Put all other cards revealed this way into your graveyard"
/// (Reviving Vapors) — recognized where it stands apart from that instruction
/// because an intervening clause reads the revealed card first ("You gain life
/// equal to that card's mana value"). Folding it into the `Dig` would move the
/// remainder BEFORE the intervening clause, violating CR 608.2c's written
/// order, so it stays its own instruction and names its population by
/// provenance: `TargetFilter::LastRevealed` scoped to `origin: Library`, i.e.
/// "the cards the preceding reveal revealed that are still in the library".
/// Those are the complement only because the kept cards have already left the
/// library, so a reveal whose selected cards are routed by downstream
/// sub_abilities (Zimone's Experiment) is untouched — including when the
/// player selected nothing.
///
/// Refused rather than guessed, leaving the clause unabsorbed:
///  * a clause whose destination phrase is not explicitly understood;
///  * a library remainder whose order the owner chooses (CR 401.4): this
///    instruction owns no ordering prompt of its own.
pub(super) fn parse_revealed_remainder_clause(input: &str) -> Option<ContinuationAst> {
    let lower = input.trim().to_lowercase();
    let (rest, _) = opt(tag::<_, _, OracleError<'_>>("then "))
        .parse(lower.as_str())
        .ok()?;
    // CR 701.20a: the imperative verb may itself name the zone ("exile all
    // other cards revealed this way").
    let (rest, verb_exiles) = alt((
        value(
            true,
            alt((tag::<_, _, OracleError<'_>>("exile "), tag("exiles "))),
        ),
        value(false, alt((tag("put "), tag("puts ")))),
    ))
    .parse(rest)
    .ok()?;
    // CR 608.2c: only the REST subject belongs to this arm. "all cards revealed
    // this way" names the whole revealed pile and is a different instruction.
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("all other cards revealed this way"),
        tag("the other cards revealed this way"),
        tag("other cards revealed this way"),
        tag("all other cards"),
        tag("the other cards"),
    ))
    .parse(rest)
    .ok()?;
    let (rest, explicit) = opt(parse_revealed_remainder_destination).parse(rest).ok()?;
    let (destination, rest_order) = match explicit {
        Some(parsed) => parsed,
        // CR 701.20a: a bare "exile <the rest>" routes to exile.
        None if verb_exiles => (Zone::Exile, DigRestOrder::Preserve),
        None => return None,
    };
    let (rest, _) = opt(tag::<_, _, OracleError<'_>>(".")).parse(rest).ok()?;
    rest.is_empty()
        .then_some(ContinuationAst::RevealedRemainder {
            destination,
            rest_order,
        })
}

/// CR 701.20a + CR 608.2c: may the backward scan from a "revealed this way"
/// remainder be carried ACROSS this clause to an earlier reveal?
///
/// The remainder names the population of ONE public reveal, and the engine keeps
/// exactly one such population (`GameState::last_revealed_ids`). A clause that
/// publishes a new one — a `Clash` clears the ledger and refills it with both
/// clashing players' top cards, and every other reveal producer overwrites it
/// just the same — therefore re-points a later remainder at cards the reveal
/// never produced. Written order (CR 608.2c) does not make that reading legal:
/// it makes the clause a NEW antecedent, and the remainder no longer refers to
/// the earlier reveal at all.
///
/// The test is a POSITIVE proof, deliberately an allow-list of effects that
/// cannot touch the reveal ledger rather than a survey of the ones that can: a
/// producer missed by a deny-list is exactly the defect this guards against,
/// while an observer missed by the allow-list only leaves an honest gap at its
/// written position. Wrappers (`CreateDelayedTrigger`, `TargetOnly`, …) are NOT
/// crossed even when they happen to nest an observer: their own resolution is
/// not proved to be reveal-free, so the honest answer is "unproved".
pub(super) fn clause_preserves_reveal_population(effect: &Effect) -> bool {
    // Pure life/pump/damage/continuous-modification arithmetic. Reads settled
    // card properties and moves no revealed library cards, so it cannot publish or
    // replace a reveal (Reviving Vapors' "You gain life...", Erratic Mutation's
    // "gets +X/-X...", Amplifire's continuous PT setting, Goblin Charbelcher's
    // damage). Extending this allow-list means proving the new clause reveal-free;
    // there is deliberately no deny-list to add to, because a missed producer is
    // the defect this predicate guards.
    //
    // CR 614.6: a Draw is NOT proved reveal-free. A replacement can turn it into
    // a reveal (Abundance: "If you would draw a card, you may instead ... reveal
    // cards from the top of your library until you reveal a card of the chosen
    // kind"), and the replaced draw never happens, so the later remainder would
    // read that replacement's population instead of the original reveal's.
    matches!(
        effect,
        Effect::GainLife { .. }
            | Effect::Pump { .. }
            | Effect::DealDamage { .. }
            | Effect::GenericEffect { .. }
    )
}

/// CR 608.2c: The destination a "revealed this way" remainder clause states
/// ("the other cards revealed this way", or "all cards revealed this way that
/// weren't put <zone>"), read through the shared partition-destination grammar
/// ([`parse_choice_partition_destination`]) so this path cannot drift from the
/// engine's single authority for "into your graveyard" / "into their hand" /
/// "on the bottom of ... library" spellings.
///
/// CR 400.5 + CR 401.4: a library remainder is accepted only with an explicit
/// randomization instruction. An owner-ordered remainder needs an ordering
/// prompt this instruction does not own, so it stays refused (the caller sees a
/// parse miss) rather than silently kept in place.
///
/// A graveyard destination is returned with `DigRestOrder::Preserve`; whether
/// a CR 404.3 owner-ordered graveyard remainder is accepted is the caller's
/// decision. The `RevealedRemainder` lowering refuses it, while the complement
/// `PutRest` caller ([`parse_revealed_not_put_remainder`]) routes it through
/// the Dig rest pile like every other Dig "put the rest into your graveyard".
fn parse_revealed_remainder_destination(input: &str) -> OracleResult<'_, (Zone, DigRestOrder)> {
    let (input, destination) = parse_choice_partition_destination(input)?;
    if destination != Zone::Library {
        return Ok((input, (destination, DigRestOrder::Preserve)));
    }
    let (input, _) = tag::<_, _, OracleError<'_>>(" in a random order").parse(input)?;
    Ok((input, (Zone::Library, DigRestOrder::Random)))
}

/// CR 608.2c + CR 701.20a: the parts of a "<whole pile> that weren't put <zone> <rest>" clause.
struct RevealedNotPutRemainder {
    /// The zone the relative clause excludes ("that weren't put onto the battlefield").
    excluded: Zone,
    /// Where the complement goes.
    destination: Zone,
    rest_order: DigRestOrder,
}

/// CR 608.2c + CR 701.20a: the remainder clause that names a reveal's pile minus the cards put
/// <zone> ("Then put all cards revealed this way that weren't put onto the battlefield into your
/// graveyard" — Genesis Wave, Saheeli's Directive, Knickknack Ouphe, Genesis Storm). The
/// relative clause makes the whole-pile subject the complement of the antecedent's put
/// partition, i.e. its rest pile. The destination reuses [`parse_revealed_remainder_destination`]
/// (CR 400.5 + CR 401.4: a library remainder only with an explicit random order).
fn parse_revealed_not_put_remainder(input: &str) -> OracleResult<'_, RevealedNotPutRemainder> {
    let (i, _) = opt(tag("then ")).parse(input)?;
    let (i, _) = parse_reveal_until_put_verb(i)?;
    let (i, _) = parse_reveal_until_whole_pile_ref(i)?;
    let (i, _) = (tag(" that "), parse_werent, tag(" put ")).parse(i)?;
    let (i, excluded) = parse_reveal_until_kept_zone_phrase(i)?;
    let (i, (destination, rest_order)) = parse_revealed_remainder_destination(i)?;
    let (i, _) = (opt(tag(".")), eof).parse(i)?;
    Ok((
        i,
        RevealedNotPutRemainder {
            excluded,
            destination,
            rest_order,
        },
    ))
}

/// Whole-line dig continuation "put the rest on the bottom of <owner's> library
/// [in a random order | in any order]" following a `Dig` or `ChooseFromZone`.
///
/// CR 400.5 + CR 608.2c: "in a random order" is an instruction distinct from
/// the player-chosen ordering in "in any order".
///
/// CR 400.3: a library is always its owner's, so the possessive ("your", "their",
/// "that player's", "that library") selects no player; it must not decide whether
/// the order instruction is read (Black Cat / Gonti: "... of their library in a
/// random order" / "... of that library in a random order").
///
/// CR 608.2c: "the rest of the/those cards [revealed this way]" names the same
/// remainder as "the rest". "of the revealed cards" and "of the exiled cards"
/// name other piles and are not accepted here.
fn parse_put_rest_on_bottom_line(input: &str) -> OracleResult<'_, DigRestOrder> {
    let (input, _) = (
        tag("put the rest"),
        opt((
            tag(" of "),
            alt((tag("the"), tag("those"))),
            tag(" cards"),
            opt(tag(" revealed this way")),
        )),
        tag(" on the bottom of "),
        alt((
            value((), tag("that library")),
            value((), (parse_partition_owner_possessive, tag("library"))),
        )),
    )
        .parse(input)?;
    let (input, rest_order) = opt(alt((
        value(DigRestOrder::Random, tag(" in a random order")),
        value(DigRestOrder::PlayerChoice, tag(" in any order")),
    )))
    .parse(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    let (input, _) = eof(input)?;
    Ok((input, rest_order.unwrap_or(DigRestOrder::Preserve)))
}

/// Whole-line dig continuation matcher — delegates to [`parse_put_rest_on_bottom_line`]
/// so continuation detection cannot drift from the combinator grammar.
fn matches_put_rest_on_bottom_line(lower: &str) -> bool {
    parse_put_rest_on_bottom_line(lower.trim()).is_ok()
}

pub(super) fn parse_choice_partition_destination(
    input: &str,
) -> Result<(&str, Zone), nom::Err<OracleError<'_>>> {
    alt((
        // CR 400.3: "their owners' graveyards" is the plural-owner form of the
        // same destination (Dance, Pathetic Marionette): each card goes to its
        // own owner's graveyard. Its own arm keeps the plural noun from pairing
        // with a singular possessive.
        value(
            Zone::Graveyard,
            tag::<_, _, OracleError<'_>>(" into their owners' graveyards"),
        ),
        preceded(
            (
                tag::<_, _, OracleError<'_>>(" into "),
                parse_partition_owner_possessive,
            ),
            alt((
                value(Zone::Graveyard, tag("graveyard")),
                value(Zone::Hand, tag("hand")),
                value(Zone::Library, tag("library")),
            )),
        ),
        value(
            Zone::Library,
            preceded(
                (tag(" on the bottom of "), parse_partition_owner_possessive),
                tag("library"),
            ),
        ),
        value(
            Zone::Exile,
            alt((
                tag::<_, _, OracleError<'_>>(" into exile"),
                tag(" in exile"),
            )),
        ),
    ))
    .parse(input)
}

/// CR 400.3: these zones are always the owner's, so the possessive selects no player.
fn parse_partition_owner_possessive(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag("your "),
            tag("their "),
            tag("its owner's "),
            tag("the player's "),
            tag("that player's "),
        )),
    )
    .parse(input)
}

fn append_definition_to_sub_chain(ability: &mut AbilityDefinition, mut next: AbilityDefinition) {
    // CR 608.2c + CR 701.13a: The Jodah, the Unifier "put the rest on the
    // bottom" cleanup gate is head-aware — it needs the chain HEAD's effect
    // (`ExileFromTopUntil { NextMatches }`) as well as the cast link (`cursor`)
    // and the cleanup (`next`). Snapshot the head effect before the traversal
    // consumes the `&mut` walk to the deepest sub. The plain linked-exile gate
    // is head-independent, so it stays inside the loop.
    let head_effect = ability.effect.clone();
    let mut cursor = ability;
    loop {
        if cursor.sub_ability.is_none() {
            if super::lower::is_linked_exile_cast_bottom_cleanup(cursor, &next.effect) {
                super::lower::normalize_linked_exile_cast_bottom_cleanup(cursor, &mut next.effect);
                // CR 608.2d: only an `OptionalEffectChoice` has a decline branch;
                // the resolution window's continuation runs the cleanup on every path.
                if cursor.optional {
                    cursor.else_ability = Some(Box::new(next.clone()));
                }
            } else if super::lower::is_exile_until_hit_bottom_cleanup(
                &head_effect,
                &cursor.effect,
                &next.effect,
            ) {
                // CR 608.2c + CR 701.13a: "the rest of those exiled cards" excludes
                // the hit whether the cast is a resolution-time offer or a standing
                // permission — the rewrite is a property of the WORDING, not of the
                // cast's optionality, so it runs either way.
                super::lower::normalize_exile_until_hit_bottom_cleanup(&mut next.effect);
                // CR 608.2d: the decline branch exists only where there is a
                // decline — a resolution-time optional cast. A lingering permission
                // (The Day of the Doctor: "for as long as this Saga remains on the
                // battlefield") is never accepted or declined as the ability
                // resolves, so stashing an else branch would publish a second,
                // unreachable copy of the cleanup to the chain scanners.
                if cursor.optional {
                    cursor.else_ability = Some(Box::new(next.clone()));
                }
            }
            cursor.sub_ability = Some(Box::new(next));
            break;
        }
        cursor = cursor
            .sub_ability
            .as_mut()
            .expect("sub_ability checked above")
            .as_mut();
    }
}

/// CR 701.20b + CR 608.2c: When a `RevealUntil` chains into library-scoped
/// `ForEachCategoryExile` (Sanar's Vivid), the reveal step must not route hits
/// to hand — the per-color exile reads from among cards still in the library.
pub(super) fn patch_reveal_until_for_library_category_exile(def: &mut AbilityDefinition) {
    if let Some(sub) = def.sub_ability.as_mut() {
        patch_reveal_until_for_library_category_exile(sub);
        if let (
            Effect::RevealUntil {
                matched_disposition,
                kept_destination,
                rest_destination,
                ..
            },
            Effect::ForEachCategory {
                action:
                    ForEachCategoryAction::ExileFromPool {
                        zone: Zone::Library,
                        ..
                    },
                ..
            },
        ) = (&mut *def.effect, &*sub.effect)
        {
            *matched_disposition = RevealUntilDisposition::RevealOnly;
            *kept_destination = Zone::Library;
            *rest_destination = Zone::Library;
        }
    }
}

/// CR 701.20a + CR 608.2c: a reveal-until whose revealed set is immediately
/// chosen from ("Choose one of the revealed creature cards", Dance, Pathetic
/// Marionette) reveals in place — the choose reads the library-resident
/// cards, and a later sweep ("Put all other cards revealed this way …")
/// places the rest. Flip the construction defaults (`KeepEach` + into-hand +
/// shuffled-into-library, which would phantom-move the kept match and shuffle
/// the rest) to `RevealOnly` + Library/Library, mirroring the Sanar patch
/// above.
///
/// Fires only on the untouched default tuple (`KeepEach`, kept Hand, rest
/// Library, `Random` order): any printed placement differs in at least one
/// slot — except a card printing exactly the default tuple, which is
/// indistinguishable and accepted as the documented residual risk. A
/// `Direct` zone scan does not read the revealed set, so only a `Legacy`-pool
/// choose (the reveal-pool anaphor's lowering) triggers the flip.
pub(super) fn patch_reveal_until_for_tracked_set_choose(def: &mut AbilityDefinition) {
    if let Some(sub) = def.sub_ability.as_mut() {
        patch_reveal_until_for_tracked_set_choose(sub);
        if let (
            Effect::RevealUntil {
                matched_disposition,
                kept_destination,
                rest_destination,
                rest_order,
                ..
            },
            Effect::ChooseFromZone {
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                ..
            },
        ) = (&mut *def.effect, &*sub.effect)
        {
            let is_default_tuple = matches!(
                (
                    &*matched_disposition,
                    &*kept_destination,
                    &*rest_destination,
                    &*rest_order
                ),
                (
                    RevealUntilDisposition::KeepEach,
                    Zone::Hand,
                    Zone::Library,
                    crate::types::ability::DigRestOrder::Random,
                )
            );
            if is_default_tuple {
                *matched_disposition = RevealUntilDisposition::RevealOnly;
                *kept_destination = Zone::Library;
                *rest_destination = Zone::Library;
            }
        }
    }
}

/// CR 701.20a + CR 608.2c + CR 608.2d: "all OTHER cards revealed this way"
/// after a choice FROM the revealed set ("Choose one of the revealed
/// creature cards", Dance, Pathetic Marionette) excludes the PICK, not the
/// ability's source. The target parser lowers "other" to `FilterProp::Another`
/// (source exclusion — vacuous here, the source is never revealed), so
/// rewrite it to `DistinctFrom{ParentTarget}` (the Radiance exclusion, which
/// reads the resolving ability's targets) whenever a `Legacy`-pool choose —
/// the reveal-pool anaphor's lowering — precedes the sweep in the chain.
///
/// `Legacy`-only on purpose: a `Direct` zone-scan pick is not a member of
/// the reveal set, so excluding it would be wrong (and a no-choose sweep
/// keeps its vacuous `Another`, byte-identical to today). Sweeps without an
/// "other" carry no `Another` and pass through untouched.
pub(super) fn rewrite_revealed_sweep_other_as_pick_exclusion(def: &mut AbilityDefinition) {
    fn walk(node: &mut AbilityDefinition, seen_legacy_choose: bool) {
        let mut seen = seen_legacy_choose;
        if matches!(
            &*node.effect,
            Effect::ChooseFromZone {
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                ..
            }
        ) {
            seen = true;
        }
        if seen {
            if let Effect::ChangeZoneAll { target, .. } = &mut *node.effect {
                crate::parser::oracle_target::exclude_parent_target_from_others(target);
            }
        }
        if let Some(sub) = node.sub_ability.as_mut() {
            walk(sub, seen);
        }
        if let Some(else_ability) = node.else_ability.as_mut() {
            walk(else_ability, seen);
        }
    }
    walk(def, false);
}

/// CR 608.2c + CR 205.2a: A bare "choose land or nonland" is an opaque
/// labeled choice. It becomes a library-card-kind choice only when a later
/// clause consumes "the chosen kind" through `MatchesLastChosenCardPredicate`.
pub(super) fn promote_labeled_card_predicate_choices_for_chosen_kind(def: &mut AbilityDefinition) {
    if let Some(sub) = def.sub_ability.as_mut() {
        promote_labeled_card_predicate_choices_for_chosen_kind(sub);
        if is_labeled_card_predicate_choice(&def.effect) && ability_uses_chosen_card_predicate(sub)
        {
            if let Effect::Choose {
                choice_type,
                persist,
                ..
            } = def.effect.as_mut()
            {
                *choice_type = ChoiceType::CardPredicate {
                    options: ChoiceType::land_or_nonland_card_predicate_options(),
                };
                *persist = false;
            }
        }
    }
    if let Some(else_ability) = def.else_ability.as_mut() {
        promote_labeled_card_predicate_choices_for_chosen_kind(else_ability);
    }
}

/// CR 205.2a + CR 608.2c: An immediately following type-dependent instruction
/// establishes the meaning of an otherwise opaque card-type list.
#[inline(never)]
pub(super) fn bind_labeled_card_type_sequence(def: &mut AbilityDefinition) {
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        let target = bind_labeled_card_type_consumer(def.effect.as_mut(), sub);
        bind_labeled_card_type_sequence(sub);
        if let Some((target, group)) = target {
            let mut declaration = AbilityDefinition::new(def.kind, Effect::TargetOnly { target });
            declaration.description = def.description.clone();
            declaration.declares_chosen_group = group;
            let chooser = std::mem::replace(def, declaration);
            def.sub_ability = Some(Box::new(chooser));
            def.sub_link = SubAbilityLink::SequentialSibling;
        }
    }
    if let Some(otherwise) = def.else_ability.as_deref_mut() {
        bind_labeled_card_type_sequence(otherwise);
    }
}

#[inline(never)]
fn bind_labeled_card_type_consumer(
    chooser: &mut Effect,
    consumer: &mut AbilityDefinition,
) -> Option<(TargetFilter, Option<ChosenGroupId>)> {
    use crate::types::ability::InstructionCardTypeReader;

    let Effect::Choose {
        choice_type,
        persist,
        ..
    } = chooser
    else {
        return None;
    };
    let ChoiceType::Labeled { options } = choice_type else {
        return None;
    };
    let types = crate::parser::oracle::labeled_card_type_options(options)?;
    match consumer.effect.as_mut() {
        Effect::DestroyAll { target, .. } => {
            if let Some(prop) = chosen_type_property(target) {
                *prop = FilterProp::IsChosenCardType;
                *choice_type = ChoiceType::card_type_from(types);
                *persist = false;
                consumer.reads_instruction_card_type = Some(InstructionCardTypeReader {});
            }
            None
        }
        Effect::ChooseOneOf { branches, .. }
            if !branches.is_empty()
                && branches
                    .iter()
                    .all(|branch| chosen_type_tap_population(branch).is_some()) =>
        {
            // CR 115.1a: An explicit "target player" in the population declares
            // the spell's player target. The card type and tap-or-untap choice
            // are made during resolution (CR 608.2d).
            let mut declarations = branches.iter().enumerate().filter_map(|(index, branch)| {
                chosen_type_tap_population(branch)
                    .is_some_and(|filter| filter.controller == Some(ControllerRef::TargetPlayer))
                    .then_some(index)
            });
            let declared_player = declarations.next();
            if declarations.next().is_some() {
                return None;
            }
            let group =
                declared_player.and_then(|index| branches[index].declares_chosen_group.take());
            for (index, branch) in branches.iter_mut().enumerate() {
                let Effect::SetTapState {
                    target: TargetFilter::Typed(filter),
                    ..
                } = branch.effect.as_mut()
                else {
                    unreachable!("all branches were checked for a typed tap population");
                };
                if let Some(group) = group.filter(|_| declared_player == Some(index)) {
                    filter.controller = Some(ControllerRef::DeclaredPlayer { group });
                }
                if let Some(prop) = filter
                    .properties
                    .iter_mut()
                    .find(|prop| is_chosen_type_property(prop))
                {
                    *prop = FilterProp::IsChosenCardType;
                }
                branch.reads_instruction_card_type = Some(InstructionCardTypeReader {});
            }
            *choice_type = ChoiceType::card_type_from(types);
            *persist = false;
            consumer.reads_instruction_card_type = Some(InstructionCardTypeReader {});
            declared_player.map(|_| (TargetFilter::Player, group))
        }
        _ => None,
    }
}

pub(super) fn chosen_type_tap_population(branch: &AbilityDefinition) -> Option<&TypedFilter> {
    let Effect::SetTapState {
        target: TargetFilter::Typed(filter),
        scope: EffectScope::All,
        ..
    } = branch.effect.as_ref()
    else {
        return None;
    };
    filter
        .properties
        .iter()
        .any(is_chosen_type_property)
        .then_some(filter)
}

fn is_chosen_type_property(prop: &FilterProp) -> bool {
    matches!(
        prop,
        FilterProp::IsChosenCreatureType {
            chosen_by: crate::types::ability::ChosenCreatureTypeBy::Source
        } | FilterProp::IsChosenCardType
    )
}

fn chosen_type_property(target: &mut TargetFilter) -> Option<&mut FilterProp> {
    let TargetFilter::Typed(filter) = target else {
        return None;
    };
    filter
        .properties
        .iter_mut()
        .find(|prop| is_chosen_type_property(prop))
}

/// CR 701.20b + CR 608.2c: In a reorder-only look instruction ("look at the
/// top N cards ... put them back in any order"), a later "reveal that card"
/// refers to the new top card of the library, not to a selected parent target.
/// Ordinary from-among Dig continuations keep their `ParentTarget` binding.
pub(super) fn rewrite_reorder_dig_backref_reveal_to_top(def: &mut AbilityDefinition) {
    if is_reorder_only_library_dig(&def.effect) {
        if let Some(sub) = def.sub_ability.as_mut() {
            rewrite_first_transparent_parent_reveal_to_top(sub);
        }
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        rewrite_reorder_dig_backref_reveal_to_top(sub);
    }
    if let Some(else_ability) = def.else_ability.as_mut() {
        rewrite_reorder_dig_backref_reveal_to_top(else_ability);
    }
}

fn is_reorder_only_library_dig(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::Dig {
            keep_count: None,
            destination: Some(Zone::Library),
            rest_destination: Some(Zone::Library),
            rest_split_top_count: None,
            reveal: false,
            ..
        }
    )
}

fn rewrite_first_transparent_parent_reveal_to_top(def: &mut AbilityDefinition) -> bool {
    if matches!(
        def.effect.as_ref(),
        Effect::Reveal {
            target: TargetFilter::ParentTarget
        }
    ) {
        *def.effect = Effect::RevealTop {
            player: TargetFilter::Controller,
            count: 1,
        };
        return true;
    }

    if !matches!(def.effect.as_ref(), Effect::Choose { .. } | Effect::NoOp) {
        return false;
    }

    def.sub_ability
        .as_deref_mut()
        .is_some_and(rewrite_first_transparent_parent_reveal_to_top)
}

fn is_labeled_card_predicate_choice(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::Choose {
            choice_type: ChoiceType::Labeled { options },
            ..
        } if *options
            == ChoiceType::card_predicate_labels(
                &ChoiceType::land_or_nonland_card_predicate_options()
            )
    )
}

fn ability_uses_chosen_card_predicate(def: &AbilityDefinition) -> bool {
    effect_uses_chosen_card_predicate(&def.effect)
        || def
            .condition
            .as_ref()
            .is_some_and(condition_uses_chosen_card_predicate)
        || def
            .sub_ability
            .as_deref()
            .is_some_and(ability_uses_chosen_card_predicate)
        || def
            .else_ability
            .as_deref()
            .is_some_and(ability_uses_chosen_card_predicate)
}

fn effect_uses_chosen_card_predicate(effect: &Effect) -> bool {
    match effect {
        Effect::Choose {
            choice_type: ChoiceType::CardPredicateGuess { .. },
            ..
        } => true,
        Effect::Dig { filter, .. }
        | Effect::RevealUntil { filter, .. }
        | Effect::SearchLibrary { filter, .. }
        | Effect::Seek { filter, .. } => target_filter_uses_chosen_card_predicate(filter),
        _ => false,
    }
}

fn condition_uses_chosen_card_predicate(condition: &AbilityCondition) -> bool {
    match condition {
        AbilityCondition::RevealedHasCardType {
            additional_filter: Some(FilterProp::MatchesLastChosenCardPredicate),
            ..
        } => true,
        AbilityCondition::TargetMatchesFilter { filter, .. }
        | AbilityCondition::SourceMatchesFilter { filter }
        | AbilityCondition::ZoneChangeObjectMatchesFilter { filter, .. }
        | AbilityCondition::ControllerControlsMatching { filter }
        | AbilityCondition::ZoneChangedThisWay { filter, .. }
        | AbilityCondition::CostPaidObjectMatchesFilter { filter } => {
            target_filter_uses_chosen_card_predicate(filter)
        }
        AbilityCondition::Not { condition }
        | AbilityCondition::ConditionInstead { inner: condition } => {
            condition_uses_chosen_card_predicate(condition)
        }
        AbilityCondition::And { conditions } | AbilityCondition::Or { conditions } => {
            conditions.iter().any(condition_uses_chosen_card_predicate)
        }
        _ => false,
    }
}

fn target_filter_uses_chosen_card_predicate(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(typed) => typed
            .properties
            .iter()
            .any(|property| matches!(property, FilterProp::MatchesLastChosenCardPredicate)),
        TargetFilter::Not { filter } => target_filter_uses_chosen_card_predicate(filter),
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().any(target_filter_uses_chosen_card_predicate)
        }
        _ => false,
    }
}

/// CR 608.2c: the zone-choice node a choice continuation ("put the chosen cards
/// … and the rest …") attaches to — the previous definition itself, or the
/// pool choice beneath the `TargetOnly` root a targeted chooser announces
/// ("Target opponent chooses one", `lower_targeted_pool_chooser`).
fn zone_choice_node_mut(def: &mut AbilityDefinition) -> Option<&mut AbilityDefinition> {
    if matches!(&*def.effect, Effect::ChooseFromZone { .. }) {
        return Some(def);
    }
    match (&*def.effect, def.sub_ability.as_deref_mut()) {
        (Effect::TargetOnly { .. }, Some(choice))
            if matches!(
                &*choice.effect,
                Effect::ChooseFromZone {
                    chooser: crate::types::ability::ZoneChoiceChooser::DeclaredPlayer { .. },
                    ..
                }
            ) =>
        {
            Some(choice)
        }
        _ => None,
    }
}

pub(super) fn deepest_effect(ability: &AbilityDefinition) -> &Effect {
    let mut cursor = ability;
    while let Some(sub) = cursor.sub_ability.as_deref() {
        cursor = sub;
    }
    &cursor.effect
}

/// CR 608.2c: Resolve the grant target for an exile-zone cast-permission
/// designation continuation ("it becomes plotted" / "it becomes foretold").
/// Generic over the designation — a tracked-set exile binds the grant to the
/// just-published set (`TrackedSetId(0)` sentinel); a single-object exile binds
/// to the parent target (which falls back to the ability source for anaphoric
/// "it" with no explicit target slot).
fn exile_designation_grant_target(previous: &AbilityDefinition) -> TargetFilter {
    match deepest_effect(previous) {
        Effect::ChangeZone {
            destination: Zone::Exile,
            target: TargetFilter::TrackedSet { .. } | TargetFilter::TrackedSetFiltered { .. },
            ..
        } => TargetFilter::TrackedSet {
            id: crate::types::identifiers::TrackedSetId(0),
        },
        Effect::ChangeZone {
            destination: Zone::Exile,
            ..
        } => TargetFilter::ParentTarget,
        _ => TargetFilter::ParentTarget,
    }
}

/// CR 205.1a + CR 613.1d: the "become(s) " animation/type-change verb in both
/// conjugations (conjugated "becomes " and imperative "become "). Single source
/// of truth for the bare-become conjunct split in `split_clause_sequence` — used
/// both for the remainder peek and the word-boundary antecedent scan so the two
/// conjugations are never enumerated in two places.
fn parse_become_verb(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((tag::<_, _, OracleError<'_>>("becomes "), tag("become "))),
    )
    .parse(input)
}

fn parse_becomes_plotted_continuation(lower: &str) -> bool {
    // allow-noncombinator: punctuation cleanup before all_consuming
    let text = lower.trim().trim_end_matches('.').trim();
    // CR 702.170c-d: Accept an optional "if you do," gate. The Plot-grant
    // cards read "You may exile a card. If you do, it becomes plotted." The
    // continuation already attaches after the optional exile instruction, so
    // the prefix is part of the same plotted-card continuation grammar.
    all_consuming((
        opt(alt((
            tag::<_, _, OracleError<'_>>("if you do, "),
            tag::<_, _, OracleError<'_>>("if you do "),
        ))),
        alt((
            value((), tag::<_, _, OracleError<'_>>("it becomes plotted")),
            value((), tag("that card becomes plotted")),
            value((), tag("they become plotted")),
        )),
    ))
    .parse(text)
    .is_ok()
}

fn parse_becomes_foretold_continuation(lower: &str) -> bool {
    // allow-noncombinator: punctuation cleanup before all_consuming
    let text = lower.trim().trim_end_matches('.').trim();
    // CR 702.143d: Accept an optional "if you do," gate for symmetry with the
    // plotted grammar (a future "you may exile a card. If you do, it becomes
    // foretold." card slots in here). The continuation already attaches after
    // the preceding exile instruction, so the gate prefix is part of the same
    // become-foretold continuation grammar.
    all_consuming((
        opt(alt((
            tag::<_, _, OracleError<'_>>("if you do, "),
            tag::<_, _, OracleError<'_>>("if you do "),
        ))),
        alt((
            value((), tag::<_, _, OracleError<'_>>("it becomes foretold")),
            value((), tag("that card becomes foretold")),
            value((), tag("they become foretold")),
        )),
    ))
    .parse(text)
    .is_ok()
}

/// Detects "its foretell cost is <cost specification>" — an effect-defined
/// foretell cost sentence (e.g. Ethereal Valkyrie: "Its foretell cost is its
/// mana cost reduced by {2}."). When this sentence follows a
/// `BecomesForetold` continuation, the cost-bearing form is not yet
/// representable in `CastingPermission::Foretold`; the grant must be
/// suppressed to avoid emitting a wrong zero-cost permission
/// (CR 702.143d: effect-defined foretell costs are a separate class from
/// printed `Keyword::Foretell` costs).
pub(super) fn is_foretell_cost_override_sentence(lower: &str) -> bool {
    // allow-noncombinator: punctuation cleanup before prefix check
    let text = lower.trim().trim_end_matches('.').trim();
    tag::<_, _, OracleError<'_>>("its foretell cost is ")
        .parse(text)
        .is_ok()
}

fn parse_put_all_back_in_any_order(lower: &str) -> bool {
    (
        tag::<_, _, OracleError<'_>>("put "),
        alt((tag("them"), tag("those cards"), tag("the cards"))),
        tag(" back"),
        alt((
            tag(" in any order"),
            tag(" on top of your library in any order"),
            tag(" on top in any order"),
        )),
        opt(tag(".")),
        eof,
    )
        .parse(lower.trim())
        .is_ok()
}

/// CR 701.20e + CR 608.2c: "[you may] put[s] [up to] one of them/those cards
/// [back] on top [of <library>]" after a look `Dig` — keep one looked-at card
/// on top of the library it came from. Returns how many are kept and the
/// remainder order. "You may" / "up to" make the keep optional; the bare
/// verb is mandatory (Ashnod's Cylix: "puts one of them back on top of their
/// library"). The third-person "puts" is the same instruction carried by a
/// player subject ("Target player looks at …, puts …").
fn parse_put_one_dig_card_on_top(lower: &str) -> Option<(PutCount, DigRestOrder)> {
    let (rest, (may, up_to, _, _, _, _)) = (
        alt((
            value(true, tag::<_, _, OracleError<'_>>("you may put ")),
            value(true, tag("may put ")),
            value(false, tag("puts ")),
            value(false, tag("put ")),
        )),
        opt(tag("up to ")),
        alt((tag("one of those cards"), tag("one of them"))),
        opt(tag(" back")),
        tag(" on top"),
        opt(preceded(tag(" of "), parse_split_library_owner)),
    )
        .parse(lower.trim())
        .ok()?;
    let (rest, order) = opt(value(
        DigRestOrder::Random,
        tag::<_, _, OracleError<'_>>(
            " and the rest on the bottom of your library in a random order",
        ),
    ))
    .parse(rest)
    .ok()?;
    terminated(opt(tag::<_, _, OracleError<'_>>(".")), eof)
        .parse(rest)
        .ok()?;
    let count = if may || up_to.is_some() {
        PutCount::up(1)
    } else {
        PutCount::exactly(1)
    };
    Some((count, order.unwrap_or(DigRestOrder::Preserve)))
}

/// "exile[s] the rest" — the third-person verb is the same instruction carried
/// by a player subject (Ashnod's Cylix: "…, then exiles the rest").
fn parse_exile_rest_clause(lower: &str) -> bool {
    (
        alt((
            tag::<_, _, OracleError<'_>>("exile the rest"),
            tag("exiles the rest"),
        )),
        opt(tag(".")),
        eof,
    )
        .parse(lower.trim())
        .is_ok()
}

/// CR 406.3 + CR 701.20e: Recognize the "[then] exile it/them/that card/those
/// cards/the card [face down]" clause that follows a private `Dig` look step —
/// the Gonti, Canny Acquisitor impulse idiom. Returns `Some(face_down)` when the
/// whole clause matches (`face_down = true` only for the explicit hidden-
/// information suffix). Composes the (pronoun × optional "face down") axes with
/// nom combinators rather than enumerating the permutations as match-arm
/// literals; the clause-boundary splitter has already stripped the leading
/// "then" connector.
fn parse_exile_looked_at_card(lower: &str) -> Option<bool> {
    let trimmed = lower.trim().trim_end_matches('.').trim_end();
    let (rest, _) = tag::<_, _, OracleError<'_>>("exile ").parse(trimmed).ok()?;
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("it"),
        tag("them"),
        tag("that card"),
        tag("those cards"),
        tag("the card"),
    ))
    .parse(rest)
    .ok()?;
    let (rest, face_down) = alt((
        value(
            true,
            preceded(
                multispace1::<_, OracleError<'_>>,
                tag::<_, _, OracleError<'_>>("face down"),
            ),
        ),
        value(false, eof::<_, OracleError<'_>>),
    ))
    .parse(rest)
    .ok()?;
    eof::<_, OracleError<'_>>(rest).ok()?;
    Some(face_down)
}

/// CR 702.75a + CR 406.3: Recognize "exile <number> of them face down" — a player
/// CHOICE of exactly that many cards from among the cards a preceding private
/// `Dig` looked at (the Gonti, Lord of Luxury class, `one`: "look at the top
/// four cards of an opponent's library, exile one of them face down ..."; the
/// Black Cat, Cunning Thief class, `two`). Distinct from
/// `parse_exile_looked_at_card` ("exile it/them ...", the Gonti, Canny
/// Acquisitor wholesale impulse idiom): "<number> of them" means the controller
/// selects exactly that many of the N looked-at cards. Returns the number
/// alongside the counter riders. The "face down" suffix is the
/// CR 406.3 hidden-information marker required by this class; pure-peek Digs
/// (Delver of Secrets — no exile clause) never reach this recognizer.
///
/// CR 122.1: An optional counter rider ("... face down with a hatching counter
/// on it", The Dragon-Kami Reborn) may follow "face down". `Some(entries)`
/// signals a match (empty `entries` = the bare Gonti form; non-empty = the
/// counters the fusion threads onto the chosen exiled card). Delegates the
/// rider to the shared `parse_counter_suffix_body_combinator`, so every
/// `<count> <type> counter(s) on it` shape (a/two/X, +1/+1, keyword, named)
/// is covered by the one building block — not just "a hatching counter".
fn parse_exile_n_of_them_face_down(lower: &str) -> Option<(u32, Vec<(CounterType, QuantityExpr)>)> {
    let trimmed = lower.trim().trim_end_matches('.').trim_end();
    // CR 701.20e + CR 406.3: "exile <number> of them|those cards face down" — the number
    // axis is the shared `parse_number` ("one" for Gonti, "two" for Black Cat), never
    // a per-count tag. Zero is not an exile instruction.
    let (rest, (_, count, _, _, _, _)) = (
        tag::<_, _, OracleError<'_>>("exile "),
        verify(nom_primitives::parse_number, |n: &u32| *n >= 1),
        multispace1,
        tag("of "),
        alt((tag("them"), tag("those cards"))),
        multispace1,
    )
        .parse(trimmed)
        .ok()?;
    let (rest, _) = tag::<_, _, OracleError<'_>>("face down").parse(rest).ok()?;
    // CR 122.1: optional "with <count> <type> counter(s) on it" rider. Either
    // the bare form (nothing after "face down") or exactly one counter clause.
    match preceded(
        tag::<_, _, OracleError<'_>>(" with "),
        crate::parser::oracle_effect::parse_counter_suffix_body_combinator,
    )
    .parse(rest)
    {
        Ok((after, entry)) => {
            eof::<_, OracleError<'_>>(after).ok()?;
            Some((count, vec![entry]))
        }
        Err(_) => {
            eof::<_, OracleError<'_>>(rest).ok()?;
            Some((count, Vec::new()))
        }
    }
}

// CR 603.7b + CR 608.2c: the installer owns the complete damage-trigger body,
// including unsupported instructions that must prevent a partial installation.
fn keeps_delayed_player_damage_body(text: TextPair<'_>) -> bool {
    use super::{delayed_player_damage_admission, DelayedPlayerDamageAdmission};

    super::parse_delayed_this_turn_head(text).is_some_and(|(head, _)| {
        !matches!(
            delayed_player_damage_admission(head),
            DelayedPlayerDamageAdmission::OutsideFamily
        )
    })
}

pub(super) fn parse_delayed_body_separator(input: &str) -> OracleResult<'_, ClauseBoundary> {
    alt((
        value(
            ClauseBoundary::Then,
            preceded(opt(tag(",")), preceded(tag(" "), parse_then_connector)),
        ),
        value(
            ClauseBoundary::Comma,
            alt((tag(", and "), tag(", "), tag(" and "))),
        ),
        value(ClauseBoundary::Sentence, tag(". ")),
    ))
    .parse(input)
}

pub(super) fn split_clause_sequence(text: &str) -> Vec<ClauseChunk> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    let mut paren_depth = 0usize;
    let mut in_single_quote = false;
    // CR 111.3 (issue #4605): a created token has the abilities defined in its
    // creation effect. Tracks whether the currently-open single-quoted span is a
    // genuine NESTED ability quote — the inner ability of a token/permanent
    // created inside a double-quoted granted ability (Urza's Saga:
    // `... gains "... create a token with 'X.'"`). Only an anchored opener
    // (`with '` / `and '` / `or '` / `, '`) opens such a span; a possessive or
    // contraction apostrophe (`~'s`, `can't`) does not. Inside a genuine ability
    // quote a `.` is part of the quoted text, NOT a sentence boundary.
    let mut single_quote_is_ability = false;
    let mut in_double_quote = false;
    // CR 109.5 + CR 115.1: once a compound-subject-each head ("you and" / "~ and"
    // followed by "<noun> each") is detected, keep the WHOLE distributed body
    // intact for the rest of the current chunk — its internal " and "s
    // ("get +2/+0 and gain haste ... and attack this turn if able") are body
    // delimiters owned by `try_parse_compound_subject_each`, not clause splits.
    let mut compound_subject_each_sticky = false;
    // CR 701.55a + CR 701.55d: once a villainous-choice head ("[subject] face(s)
    // a villainous choice — ") is detected, keep the WHOLE choice block intact
    // for the rest of the current sentence. Everything after the em-dash is one
    // indivisible instruction whose internal "," / " then " / " and " / " or "
    // are branch delimiters owned by `try_parse_choose_one_of_inline`, not clause
    // splits. Without this latch the chunker bisects a branch body (e.g. Ensnared
    // by the Mara: "... until they exile a nonland card, then you may cast that
    // card ...") and the lead-in is severed into a failing `Unimplemented{face}`.
    let mut villainous_choice_sticky = false;
    // CR 603.7b + CR 608.2c: once a chunk opens an inline delayed trigger
    // ("Whenever … this turn, …" / "Until …, whenever …, …"), a following
    // sentence whose subject is an anaphor for the trigger's referent is part
    // of that trigger's effect (The Last Ronin III: "…, put three +1/+1
    // counters on it. It gains trample, lifelink, and indestructible until end
    // of turn."), so it stays in the trigger's chunk and reaches the delayed
    // parser with its anaphors bound. See `continues_inline_delayed_body`.
    let mut inline_delayed_sticky = false;
    // CR 608.2c: once a self-reference possessive (`~'s`) appears in the
    // current chunk, a bare " and " in that chunk stays inside it ("~'s
    // controller sacrifices it and draws a card" is one instruction for one
    // subject). Cleared whenever a chunk is pushed and at every sentence
    // boundary. See the bare-and site below.
    let mut self_possessive_holds_bare_and = false;

    while let Some(ch) = chars.next() {
        match ch {
            '(' if !in_single_quote && !in_double_quote => {
                paren_depth += 1;
                current.push(ch);
            }
            ')' if !in_single_quote && !in_double_quote => {
                paren_depth = paren_depth.saturating_sub(1);
                current.push(ch);
            }
            '\'' if !in_double_quote => {
                match classify_apostrophe(&current, chars.peek().copied()) {
                    Apostrophe::WordPossessive => {}
                    // CR 201.5 + CR 201.5c: `~` is the normalized name of the
                    // object the text is on, so `~'s` is that object's
                    // possessive, not quoted text (an opening quote follows a
                    // space or an anchor, never `~`). It opens no quote span;
                    // it only holds bare-and splitting for the rest of the
                    // chunk.
                    Apostrophe::SelfReferencePossessive => {
                        self_possessive_holds_bare_and = true;
                    }
                    Apostrophe::QuoteMark => {
                        if in_single_quote {
                            in_single_quote = false;
                            single_quote_is_ability = false;
                        } else {
                            in_single_quote = true;
                            // Anchor mirrors `extract_token_static_abilities`'s
                            // single-quote pass: only `with '` / `and '` / `or '` /
                            // `, '` opens a genuine nested ability span.
                            single_quote_is_ability =
                                ends_with_single_quote_ability_anchor(&current);
                        }
                    }
                }
                current.push(ch);
            }
            '"' if !in_single_quote => {
                in_double_quote = !in_double_quote;
                current.push(ch);
                if !in_double_quote {
                    let remainder = chars.clone().collect::<String>();
                    if quote_closes_sentence_before_sequence(&current, &remainder) {
                        push_clause_chunk(&mut chunks, &current, Some(ClauseBoundary::Sentence));
                        current.clear();
                        self_possessive_holds_bare_and = false;
                        while matches!(chars.peek(), Some(c) if c.is_whitespace()) {
                            chars.next();
                        }
                    }
                }
            }
            ',' if paren_depth == 0
                && !in_single_quote
                && !in_double_quote
                // CR 701.55a: inside a latched villainous-choice block, "," is a
                // branch delimiter (", then" / ", or"), not a clause boundary.
                && villainous_choice_sticky =>
            {
                current.push(ch);
            }
            ',' if paren_depth == 0 && !in_single_quote && !in_double_quote => {
                let remainder = chars.clone().collect::<String>();
                // CR 608.2c + CR 109.5: ", then <verb>" after a compound-subject-each
                // head continues the distributed body ("you and defending player
                // each draw a card, then discard a card" — every named player does
                // both), so it is not a clause boundary. Splitting would strand the
                // trailing verb on the controller alone.
                let lower = current.to_ascii_lowercase();
                let comma_split =
                    split_comma_clause_boundary(&current, &remainder).filter(|(boundary, _)| {
                        !(compound_subject_each_sticky && matches!(boundary, ClauseBoundary::Then))
                            && !keeps_delayed_player_damage_body(TextPair::new(&current, &lower))
                    });
                if let Some((boundary, chars_to_skip)) = comma_split {
                    push_clause_chunk(&mut chunks, &current, Some(boundary));
                    current.clear();
                    compound_subject_each_sticky = false;
                    self_possessive_holds_bare_and = false;
                    for _ in 0..chars_to_skip {
                        chars.next();
                    }
                } else {
                    current.push(ch);
                }
            }
            // A sentence-ending period closes the clause (text-structure rule;
            // no governing CR). Top-level quoted ability text uses DOUBLE
            // quotes, so an open single quote here is either an apostrophe
            // `classify_apostrophe` reads as a quote mark or an unanchored
            // nested ability quote (Bloodrage Alpha's "it gains 'When this
            // creature enters, …'"). Either way the period splits here and the
            // single-quote state resets; splitting inside such a nested quote
            // is a known gap. A self-reference possessive (`~'s`) never opens
            // a quote (see `classify_apostrophe`).
            // `in_double_quote` (a genuine quoted ability) still suppresses the
            // split.
            // CR 111.3 (issue #4605): inside a genuine nested ability quote
            // (`single_quote_is_ability`) the `.` belongs to the quoted text
            // (`... with 'This token gets +1/+1 for each artifact you control.'`)
            // and must NOT close the clause — otherwise the span is bisected and
            // the token-creation effect loses its inner ability (and dispatches
            // to the inner `Pump` instead of `Token`).
            '.' if paren_depth == 0
                && !in_double_quote
                && !(in_single_quote && single_quote_is_ability) =>
            {
                in_single_quote = false;
                single_quote_is_ability = false;
                self_possessive_holds_bare_and = false;
                let remainder = chars.clone().collect::<String>();
                if (inline_delayed_sticky
                    || opens_inline_delayed_trigger(&current.to_ascii_lowercase()))
                    && continues_inline_delayed_body(&remainder.trim_start().to_ascii_lowercase())
                {
                    inline_delayed_sticky = true;
                    current.push(ch);
                    continue;
                }
                inline_delayed_sticky = false;
                push_clause_chunk(&mut chunks, &current, Some(ClauseBoundary::Sentence));
                current.clear();
                compound_subject_each_sticky = false;
                // CR 701.55a: a true sentence boundary ends the choice block.
                villainous_choice_sticky = false;
                while matches!(chars.peek(), Some(c) if c.is_whitespace()) {
                    chars.next();
                }
            }
            _ => {
                current.push(ch);
                // CR 701.55a: latch the villainous-choice block once the chunk
                // accumulated so far contains the choice opener "a villainous
                // choice — " (em-dash + trailing space). Anchored on the full
                // opener so it covers "face"/"faces" and any chooser prefix
                // ("that creature's controller faces a villainous choice — ").
                if !villainous_choice_sticky
                    && nom_primitives::scan_contains(
                        &current.to_ascii_lowercase(),
                        "a villainous choice \u{2014} ",
                    )
                {
                    villainous_choice_sticky = true;
                }
                // Detect bare " and " at word boundary followed by an imperative verb.
                // Handles patterns like "you lose 1 life and create a Treasure token".
                // Uses a restricted verb list to avoid false positives on noun phrases
                // like "target creature and all other creatures" or "it and each other".
                if paren_depth == 0 && !in_double_quote && current_ends_with_bare_and(&current) {
                    let remainder: String = chars.clone().collect();
                    let remainder_trimmed = remainder.trim_start();
                    // CR 608.2c: Card-name possessives like "~'s controller …" hold
                    // bare-and splitting for the rest of their chunk, so "~'s
                    // controller sacrifices it and draws a card" stays one clause
                    // (Hold for Ransom); an open single quote holds it too. Zack
                    // Fair's counter-move + attach tail is the sole exception:
                    // split at " and attach an Equipment that was attached …" even
                    // while bare-and splitting is held.
                    let holds_bare_and = in_single_quote || self_possessive_holds_bare_and;
                    let allow_held_bare_and_split = holds_bare_and
                        && (starts_attach_equipment_was_attached_clause(remainder_trimmed)
                            // CR 608.2c + CR 113.7a: `~'s controller` is a
                            // complete player predicate, so its chained action
                            // must reach the regular clause lowerer. Restrict
                            // this escape hatch to the exact typed source-owner
                            // subject; other possessives remain one clause.
                            || source_controller_predicate_has_action_tail(
                                &current,
                                remainder_trimmed,
                            ));
                    if !holds_bare_and || allow_held_bare_and_split {
                        // Suppress split when "and put" follows "from among" — the
                        // "put into hand / onto battlefield" is part of the same
                        // compound action, not a separate clause.
                        let before_and = &current[..current.len() - " and ".len()];
                        let before_lower = before_and.to_ascii_lowercase();
                        // CR 603.7a: Suppress bare-and splitting inside temporal prefix
                        // clauses (e.g., "at the beginning of your next upkeep, draw a
                        // card and gain 3 life"). The entire compound inner effect must
                        // stay as one clause so CreateDelayedTrigger wraps all effects.
                        // CR 608.2c: Preserve targeted compound actions so the effect
                        // parser can retarget continuation clauses like
                        // "tap target creature ... and put a stun counter on it".
                        let targeted_compound_continuation =
                            nom_primitives::scan_contains(&before_lower, "target")
                                && tag::<_, _, OracleError<'_>>("put ")
                                    .parse(remainder_trimmed)
                                    .is_ok();
                        // CR 615 + CR 615.5: "[If damage would be dealt to <target>
                        // this turn,] prevent that damage and put that many <kind>
                        // counter(s) on <target>" — the rider is the prevention
                        // follow-up, not a separate clause. The full sentence is
                        // owned by `try_parse_conditional_damage_prevention_with_followup`
                        // and bisecting here would strip the rider into a fresh
                        // chunk whose "on it" pronoun re-binds to the trigger source
                        // via `resolve_pronoun_target` instead of the parent
                        // target. Same suppression shape as the "tap target
                        // creature ... and put a stun counter on it" continuation.
                        let prevent_then_put_continuation =
                            nom_primitives::scan_contains(&before_lower, "prevent that damage")
                                && tag::<_, _, OracleError<'_>>("put ")
                                    .parse(remainder_trimmed)
                                    .is_ok();
                        // CR 701.18a + CR 701.23: "search [zones] for [filter] and exile them"
                        // is a single compound search-and-exile action — keep it together so
                        // the imperative dispatcher can recognize the multi-zone pattern.
                        // Accepts "search ..." and "then search ..." prefixes, and either
                        // "with that name" or "with the same name as that {card,creature,…}"
                        // suffixes (Eradicate / Counterbore / Surgical Extraction class).
                        let has_search_prefix =
                            nom_primitives::scan_contains(&before_lower, "search ");
                        let search_with_that_name = has_search_prefix
                            && parse_search_exile_name_suffix(&before_lower).is_ok()
                            && tag::<_, _, OracleError<'_>>("exile them")
                                .parse(remainder_trimmed)
                                .is_ok();
                        // CR 701.23a + CR 608.2c: "search [library and/or graveyard]
                        // for … and put <referent> onto the battlefield [tapped] /
                        // into your|their hand" is one search compound (The Hunger
                        // Tide Rises, Increasing Ambition). Without this guard the
                        // bare-`and` splitter peels the put-step into a sibling
                        // ChangeZone — duplicating SearchDestination on battlefield
                        // puts or stranding plural "put those cards into your hand"
                        // into an exile-origin ChangeZoneAll.
                        let search_put_destination = has_search_prefix
                            && is_search_result_put_destination_rider(remainder_trimmed);
                        // CR 608.2c: "draft a card from [X]'s spellbook and put it
                        // onto the battlefield [tapped]" (Brood Astronomer) /
                        // "draft a card from [X]'s spellbook and exile it"
                        // (Kayla's Kindling) — the destination rider completes the
                        // draft action and must NOT be bisected into a separate
                        // clause. The draft parser (`try_parse_spellbook_draft`)
                        // owns this compound action; bisecting it creates a
                        // destination-less DraftFromSpellbook (defaulting to Hand)
                        // plus an unanchored ChangeZone that erroneously targets
                        // the source permanent.
                        let spellbook_draft_continuation =
                            is_spellbook_draft_bare_and_prefix(&before_lower)
                                && parse_spellbook_draft_destination_rider(remainder_trimmed)
                                    .is_ok();
                        // CR 707.9: ", except <body> and <body> [and …]" — inside
                        // a copy-effect except clause, " and " is an internal
                        // delimiter between recognised body shapes (SetName, P/T,
                        // type additions, "has this ability", etc.) handled by
                        // the shared `become_copy_except` parser. The chain
                        // splitter must NOT bisect the body at this " and ", or
                        // the second body fragment ("and she has this ability")
                        // becomes a stray sub_ability and never reaches the
                        // except parser.
                        //
                        // `scan_contains` matches phrases starting at word
                        // boundaries (post-space), so we probe for the bare word
                        // "except " rather than ", except " — a leading comma
                        // never sits at a word start.
                        let inside_except_clause =
                            nom_primitives::scan_contains(&before_lower, "except ");
                        let choice_partition_remainder =
                            nom_primitives::scan_contains(&before_lower, "the chosen card")
                                && (opt(tag::<_, _, OracleError<'_>>("put ")), tag("the rest"))
                                    .parse(remainder_trimmed)
                                    .is_ok();
                        let sacrifice_rest_remainder = preceded(
                            opt(tag::<_, _, OracleError<'_>>("then ")),
                            alt((
                                tag::<_, _, OracleError<'_>>("sacrifices the rest"),
                                tag("sacrifice the rest"),
                            )),
                        )
                        .parse(remainder_trimmed)
                        .is_ok();
                        // CR 109.5 + CR 608.2c + CR 800.4g: "you and that player each <body>"
                        // (and analogous "you and <player-noun> each <body>" compound
                        // subjects) is a SINGLE compound subject distributing the body
                        // across two recipients — not two separate clauses.
                        // `try_parse_compound_subject_each` in the effect parser owns the
                        // distribution logic; here we must keep the text as one chunk so
                        // the combinator sees the full prefix.
                        //
                        // The detection is tight: the chunk-so-far must be exactly the
                        // first-subject token — "you" (player axis) or "~" (the
                        // self-reference, object axis; e.g. Gogo's "~ and that creature
                        // each ...") — so we do not suppress mid-sentence "you draw a
                        // card and that player draws a card" (two clauses). The remainder
                        // must start with a compound-subject noun phrase followed by
                        // " each " — distinguishing it from the standard clause-starter
                        // "that player <verb>" (which is a separate clause).
                        // CR 603.12 + CR 109.5 + CR 115.1: strip leading reflexive
                        // connector ("if you do, ", "when you do, ", ...) so the
                        // compound-subject body stays intact even when introduced by
                        // an "If you do," reflexive frame (Gogo, Mysterious Mime).
                        let trimmed = before_lower.trim_end();
                        let first_subject_token =
                        crate::parser::oracle_nom::condition::parse_reflexive_conditional_connector(
                            trimmed,
                        )
                        .map(|(rest, _)| rest.trim())
                        .unwrap_or(trimmed);
                        let compound_subject_each = (first_subject_token == "you"
                            || first_subject_token == "~")
                            && remainder_trimmed_starts_with_compound_subject_each(
                                remainder_trimmed,
                            );
                        // Eye to Eye / Mouth to Mouth: "you and <player> have a <kind>
                        // contest" is one compound-subject clause with no " each ".
                        let compound_subject_each = compound_subject_each
                            || (first_subject_token == "you"
                                && super::parse_physical_contest_tail(
                                    &remainder_trimmed.to_ascii_lowercase(),
                                )
                                .is_ok());
                        if compound_subject_each {
                            compound_subject_each_sticky = true;
                        }
                        // CR 608.2c: "Otherwise, X and Y" — the body following an
                        // "otherwise" prefix is a single Otherwise branch even when
                        // it contains an internal " and ". Without this guard the
                        // splitter peels "Y" off as a sibling clause that then
                        // attaches as a sub_ability of the conditional's PARENT
                        // effect instead of the else_ability body — the exemplar
                        // is Approach of the Second Sun's "Otherwise, put ~ into
                        // its owner's library seventh from the top and you gain
                        // 7 life" where "you gain 7 life" must stay inside the
                        // otherwise branch.
                        //
                        // Match only the printed Oracle-text shapes ("otherwise,
                        // " and "otherwise "), mirroring the otherwise-prefix
                        // table in `starts_prefix_clause`. This rejects accidental
                        // prefix overlap from any future text whose first word
                        // shares those letters but is not the conditional fallback
                        // keyword.
                        let inside_otherwise_body = alt((
                            tag::<_, _, OracleError<'_>>("otherwise, "),
                            tag("otherwise "),
                        ))
                        .parse(before_lower.trim_start())
                        .is_ok();
                        // CR 613.1d + CR 613.4b: "have base power and toughness N/N"
                        // is a layer-7b continuous modification, never an imperative
                        // clause starter. Suppress the split so
                        // `parse_continuous_modifications` can handle the compound
                        // (e.g. "lose all abilities and have base power and toughness
                        // 1/1 until end of turn") as a single GenericEffect with the
                        // correct `affected` filter inherited from the subject.
                        let have_base_pt_continuation =
                            starts_have_base_power_toughness(remainder_trimmed);
                        let continuous_modifier_conjunct =
                            starts_you_control_subject_predicate(&before_lower)
                                && alt((
                                    tag::<_, _, OracleError<'_>>("gain "),
                                    tag("gains "),
                                    tag("have "),
                                    tag("has "),
                                ))
                                .parse(remainder_trimmed)
                                .is_ok();
                        // CR 706.2: "roll a d{N} and (add|subtract) {quantity}" —
                        // the modifier clause is part of the same RollDie effect
                        // (it shifts the natural result) and must NOT be peeled
                        // off as a sibling clause. Without this suppression
                        // "Roll a d20 and add the number of cards in your hand"
                        // would split into ["Roll a d20", "add ..."] and the
                        // modifier silently becomes an Unimplemented sub_ability
                        // — bypassing the typed modifier path on every D&D-set
                        // d20 card.
                        let roll_die_modifier_continuation =
                            ends_with_roll_die_phrase(&before_lower)
                                && alt((tag::<_, _, OracleError<'_>>("add "), tag("subtract ")))
                                    .parse(remainder_trimmed)
                                    .is_ok();
                        // CR 705 + CR 707.10c: Comma splitting already keeps `if …`
                        // prefix clauses intact (see `starts_prefix_clause` in
                        // `split_comma_clause_boundary`), but a blocked comma leaves
                        // `, and ` in the buffer — which then hits this bare-`and`
                        // path and bisects the body anyway. Krark, the Thumbless:
                        // "If you win the flip, copy that spell, and you may choose
                        // new targets for the copy" must reach coin-flip branch
                        // parsing as one chunk so the CopyMayRetarget continuation
                        // absorbs the retarget grant. Suppress when the ` and `
                        // immediately follows a comma inside a prefix clause. Inside
                        // other prefix clauses a bare ` and ` without a comma (Chain
                        // cycle, many copies) must still split so the retarget grant
                        // reaches followup absorption; a coin-flip outcome body is
                        // held whole by `coin_flip_outcome_body` below.
                        let trimmed_before = before_lower.trim_end();
                        let inside_prefix_comma_and_continuation = trimmed_before.ends_with(',')
                            && starts_prefix_clause(
                                trimmed_before.trim_end_matches(',').trim_end(),
                            );
                        // CR 205.1a + CR 613.1d: a bare "becomes <descriptor>" conjunct
                        // splits off as its OWN become clause only when the antecedent is
                        // ALSO a become predicate (a compound-become like Alacrian Armory's
                        // "becomes saddled … and becomes an artifact creature …"). When the
                        // antecedent is a continuous-modification predicate ("This creature
                        // gets +3/+3 and becomes a Bear Berserker until end of turn"), the
                        // "becomes" is a TYPE-CHANGE modifier on the same continuous effect
                        // (CR 613.1d Layer 4), absorbed by `parse_continuous_modifications` —
                        // not a separate clause. Suppress the bare-become split in that case
                        // so the single GenericEffect carries both the pump and the subtype
                        // change. The antecedent is a become predicate iff its text already
                        // contains a "become(s) " verb. A single `parse_become_verb`
                        // combinator (`alt` of the two conjugations) is the source of truth
                        // for both the remainder peek and the word-boundary antecedent scan,
                        // so the two conjugations are never enumerated twice.
                        let bare_becomes_remainder = parse_become_verb(remainder_trimmed).is_ok();
                        let antecedent_is_become = nom_primitives::scan_at_word_boundaries(
                            &before_lower,
                            parse_become_verb,
                        )
                        .is_some();
                        let bare_becomes_continuation =
                            bare_becomes_remainder && !antecedent_is_become;
                        // CR 205.2a + CR 205.3a + CR 608.2c: "exile all A, all B,
                        // and all C" — a bare "and" before a "[all|each] <type>"
                        // union leg is a union delimiter, not a clause boundary
                        // (Everything Comes to Dust; covers the non-"except" union
                        // form too). The legs span both card types (205.2a:
                        // creature/artifact/enchantment) and subtypes (205.3a).
                        let mass_exile_union_continuation = continues_mass_exile_union(
                            &before_lower,
                            &remainder_trimmed.to_ascii_lowercase(),
                        );
                        // CR 205.1a + CR 613.1d: "It's a(n) <types> [with '<ability>']
                        // and it loses all other card types" (Vraska, the Silencer) is a
                        // single type-REPLACEMENT copula. The "loses all other card
                        // types" tail is the CR 205.1a signal that the copula SETS (not
                        // adds) the card types, so it must reach
                        // `parse_its_a_type_loses_others` attached to the copula head
                        // rather than being bisected into a verb-less "loses ..."
                        // sub_ability. This phrase is unique to the replacement form, so
                        // a bare " and " immediately before it is always an internal
                        // conjunct, never a clause boundary.
                        let remainder_lower_for_loses = remainder_trimmed.to_ascii_lowercase();
                        let loses_all_other_card_types_continuation = alt((
                            tag::<_, _, OracleError<'_>>("it loses all other card types"),
                            tag("loses all other card types"),
                        ))
                        .parse(remainder_lower_for_loses.as_str())
                        .is_ok();
                        // CR 608.2c: "you gain life and draw cards equal to its power"
                        // (Lifeblood Hydra) — coordinated amount-elided verbs share ONE
                        // trailing "equal to" postmodifier, so the " and " is internal
                        // to a single instruction owned by
                        // `try_parse_shared_equal_to_quantity_compound`. Same grammar
                        // (`parse_equal_to_qty_conjuncts`) and same subject tightness as
                        // the distributor: the chunk so far (reflexive connector
                        // stripped, as for `compound_subject_each`) must be exactly
                        // "[you ]<head>[ and <head>]*", and the remainder must continue
                        // the head run up to " equal to ".
                        let shared_equal_to_quantity_conjunct =
                            all_consuming(super::parse_equal_to_qty_conjuncts)
                                .parse(first_subject_token)
                                .is_ok()
                                && super::parse_equal_to_qty_verb_run(
                                    remainder_lower_for_loses.as_str(),
                                )
                                .is_ok();
                        // CR 705.2 + CR 608.2c: an inline coin-flip outcome ("If you
                        // win/lose the flip, <body>") governs its whole sentence, so
                        // each " and " conjunct of the body belongs to that outcome
                        // (Frenetic Sliver: "exile this permanent and return it …";
                        // Goblin Archaeologist: "destroy target artifact and untap
                        // this creature"; Sorcerer's Strongbox: "sacrifice this
                        // artifact and draw three cards"). Keep the sentence whole:
                        // the chunk-loop coin fold (`try_parse_coin_flip_branch`)
                        // parses the body as its own chain, which splits the
                        // conjuncts inside the outcome. The terminal "repeat this
                        // process" directive is the exception: "this process" is the
                        // whole ability, so it stays a chain-level chunk for
                        // `try_parse_repeat_process_directive` (Crooked Scales).
                        let coin_flip_outcome_body = super::conditions::parse_coin_flip_branch_head(
                            before_lower.trim_start(),
                        )
                        .is_ok()
                            && parse_terminal_repeat_process_directive(
                                remainder_lower_for_loses.as_str(),
                            )
                            .is_err();
                        let suppress = (nom_primitives::scan_contains(&before_lower, "from among")
                        && !sacrifice_rest_remainder)
                        || is_inside_temporal_prefix(&before_lower)
                        || is_inside_when_delayed_body(&before_lower)
                        || keeps_delayed_player_damage_body(TextPair::new(before_and, &before_lower))
                        || targeted_compound_continuation
                        || prevent_then_put_continuation
                        || search_with_that_name
                        || search_put_destination
                        || inside_except_clause
                        || choice_partition_remainder
                        || compound_subject_each
                        || compound_subject_each_sticky // CR 109.5 + CR 115.1: keep the whole compound-subject body intact
                        || villainous_choice_sticky // CR 701.55a: keep the whole villainous-choice block intact
                        || inside_otherwise_body
                        || have_base_pt_continuation
                        || continuous_modifier_conjunct
                        || roll_die_modifier_continuation
                        || bare_becomes_continuation
                        || mass_exile_union_continuation
                        || loses_all_other_card_types_continuation
                        || shared_equal_to_quantity_conjunct
                        || inside_prefix_comma_and_continuation
                        || coin_flip_outcome_body
                        || spellbook_draft_continuation;
                        if !suppress
                            && (starts_bare_and_clause(remainder_trimmed)
                                || reveal_hand_continues_with_conjugated_verb(
                                    &before_lower,
                                    remainder_trimmed,
                                ))
                        {
                            push_clause_chunk(&mut chunks, before_and, Some(ClauseBoundary::Comma));
                            current.clear();
                            compound_subject_each_sticky = false;
                            self_possessive_holds_bare_and = false;
                        } else if !suppress {
                            // CR 508.1d / CR 509.1c: "<subj> gains <keyword> until end
                            // of turn and <attack|must-be-blocked> ... if able" — the
                            // trailing conjunct is a recognized standalone combat
                            // requirement that is NOT verb-headed by any entry in
                            // `starts_bare_and_clause`'s list, so the bare-and logic
                            // above never splits it. Split it here and prepend
                            // conjunct 1's subject so each half reaches its existing
                            // parser with the correct `affected`. The combat-requirement
                            // gate keeps multi-keyword lists ("gains flying and haste")
                            // — which do NOT match the recognizer — on the untouched
                            // single-clause path.
                            if let Some(prepend) =
                                combat_requirement_conjunct_prepend(before_and, remainder_trimmed)
                                    .or_else(|| {
                                        exile_conjunct_prepend(&before_lower, remainder_trimmed)
                                    })
                                    .or_else(|| {
                                        mana_spent_amount_conjunct_prepend(
                                            before_and,
                                            remainder_trimmed,
                                        )
                                    })
                                    .or_else(|| {
                                        untap_restriction_conjunct_prepend(
                                            before_and,
                                            remainder_trimmed,
                                        )
                                    })
                            {
                                push_clause_chunk(
                                    &mut chunks,
                                    before_and,
                                    Some(ClauseBoundary::Comma),
                                );
                                current.clear();
                                compound_subject_each_sticky = false;
                                self_possessive_holds_bare_and = false;
                                current.push_str(&prepend);
                            }
                        }
                    }
                }
            }
        }
    }

    push_clause_chunk(&mut chunks, &current, None);
    chunks
}

/// CR 608.2c: split a subject-elided "… and gains control of …" continuation
/// off its head only when `head_carries_subject` confirms the head's subject
/// will be carried into it; the split and the carry share one classifier. The
/// probe sees the chain-entry context, so a per-chunk scope override (a chosen
/// player or "its controller" re-seeding `relative_player_scope`) is not visible
/// to it — no printed card reaches that case today. The generic splitter
/// cannot admit this conjugated form: where no carry applies,
/// a clause such as Coveted Jewel's "that player draws three cards and gains
/// control of this artifact" must remain a single instruction.
pub(super) fn split_subject_elided_control_continuations(
    chunks: Vec<ClauseChunk>,
    head_carries_subject: impl Fn(&str) -> bool,
) -> Vec<ClauseChunk> {
    let mut split = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let lower = chunk.text.to_ascii_lowercase();
        let Some(((), tail)) = nom_on_lower(&chunk.text, &lower, |input| {
            value(
                (),
                terminated(
                    take_until::<_, _, OracleError<'_>>(" and gains control of "),
                    tag(" and "),
                ),
            )
            .parse(input)
        }) else {
            split.push(chunk);
            continue;
        };
        let Some(head_end) = chunk
            .text
            .len()
            .checked_sub(tail.len())
            .and_then(|end| end.checked_sub(" and ".len()))
        else {
            split.push(chunk);
            continue;
        };
        let Some(head) = chunk.text.get(..head_end) else {
            split.push(chunk);
            continue;
        };
        if head.trim().is_empty() || tail.trim().is_empty() || !head_carries_subject(head.trim()) {
            split.push(chunk);
            continue;
        }
        split.push(ClauseChunk {
            text: head.trim().to_string(),
            boundary_after: Some(ClauseBoundary::Comma),
            leading_duration: chunk.leading_duration.clone(),
        });
        split.push(ClauseChunk {
            text: tail.trim().to_string(),
            boundary_after: chunk.boundary_after,
            leading_duration: chunk.leading_duration,
        });
    }
    split
}

/// CR 114.1: True when the clause-so-far begins with the emblem-creation head
/// (`you get an emblem with "…"` or the subject-stripped `get an emblem with
/// "…"`). Combinator-only dispatch mirroring `try_parse_emblem_creation`'s prefix
/// so the clause splitter treats an emblem's granted-ability quote as a
/// self-contained sentence. Also the emblem-head deferral predicate for
/// `should_defer_spell_to_effect`: a spell line matching this head routes to
/// the effect parser even when its quoted body looks like a static pattern.
pub(crate) fn is_emblem_creation_head(current: &str) -> bool {
    let is_emblem_head = alt((
        tag_no_case::<_, _, OracleError<'_>>("you get an emblem with \""),
        tag_no_case("get an emblem with \""),
    ))
    .parse(current.trim_start())
    .is_ok();
    is_emblem_head
}

/// Digital-only Alchemy (no CR entry): the one-time-boon twin of
/// `is_emblem_creation_head` — every printed recipient head, longest first.
/// A boon is a held trigger with no board presence (less even than an
/// emblem), so a sentence following its granted-trigger quote can never be
/// an anaphor referring back to it.
pub(crate) fn is_boon_creation_head(current: &str) -> bool {
    alt((
        tag_no_case::<_, _, OracleError<'_>>("target opponent gets a one-time boon with \""),
        tag_no_case("that player gets a one-time boon with \""),
        tag_no_case("you get a one-time boon with \""),
        tag_no_case("get a one-time boon with \""),
        tag_no_case("gets a one-time boon with \""),
    ))
    .parse(current.trim_start())
    .is_ok()
}

fn quote_closes_sentence_before_sequence(current: &str, remainder: &str) -> bool {
    let quoted_text_ends_sentence = current
        .chars()
        .rev()
        .nth(1)
        .is_some_and(|ch| matches!(ch, '.' | '!' | '?'));
    if !quoted_text_ends_sentence {
        return false;
    }

    // CR 114.1: An emblem is a self-contained command-zone object with no board
    // presence, so a sentence following its granted-ability quote can never be an
    // anaphor referring back to it (unlike a token/permanent granted-ability
    // quote, where a trailing "It becomes …" refers to the created object). When
    // the clause-so-far is the emblem head (`you get an emblem with "…"`), the
    // sentence-ending close quote always closes the sentence, so the emblem's
    // sibling effects split into their own clauses — Nissa, Who Shakes the World's
    // "… Search your library …" would otherwise be swallowed into the emblem's
    // static text (issue #5282).
    if is_emblem_creation_head(current) {
        return true;
    }
    // Digital-only Alchemy (no CR entry): same always-split rule for a boon
    // head — March Toward Perfection's "Draft a card from ~'s spellbook."
    // would otherwise be swallowed into the granted trigger (issue #7495).
    if is_boon_creation_head(current) {
        return true;
    }

    let trimmed = remainder.trim_start();
    let trimmed_lower = trimmed.to_ascii_lowercase();
    if alt((
        tag::<_, _, OracleError<'_>>("then, if "),
        tag("then if "),
        tag("then "),
        tag("if "),
        tag("otherwise"),
    ))
    .parse(trimmed_lower.as_str())
    .is_ok()
    {
        return true;
    }
    // CR 111.3 + CR 608.2c (issue #5844): a token/permanent granted-ability quote
    // that ends a sentence can be followed by a fresh IMPERATIVE sibling sentence
    // that acts on the created object — Alien Invasion: `… and "This token
    // attacks each combat if able." Put a +1/+1 counter on it for each invasion
    // counter on this enchantment, then …`. Without splitting here the whole
    // remainder is swallowed into the token-creation clause: its "for each
    // invasion counter" is mis-read as the token COUNT and the "+1/+1 counter"
    // pump is dropped entirely. Split when the continuation begins with an
    // imperative game-action verb; anaphoric-subject continuations ("It becomes
    // a 2/2 …", "The token is goaded", "That creature gains …") begin with a
    // pronoun/determiner, NOT a verb, and stay attached so the token-creation
    // path handles them inline.
    if starts_imperative_action_continuation(trimmed_lower.as_str()) {
        return true;
    }

    // CR 611.2a + CR 111.3 (issue class: Circle of Power): a token/permanent
    // granted-ability quote that ends a sentence can also be followed by a fresh
    // sibling sentence whose subject is a TYPED GROUP rather than a bare
    // imperative verb — "Wizards you control get +1/+0 and gain lifelink until
    // end of turn.", "Creatures you control get +1/+1 …". This one-shot mass
    // continuous effect (CR 611.2a) is a sibling of the token creation, not an
    // anaphor on the created object, so it must split off; otherwise the whole
    // remainder is swallowed into the token-creation clause and the mass
    // pump/grant is dropped entirely (the created token then also mis-reads a
    // trailing "for each …" as its own count). Unlike
    // `starts_imperative_action_continuation` (a bare verb head), the subject
    // here is a NOUN, recognized by its type/subtype head plus a following
    // continuous predicate verb.
    if starts_typed_group_continuous_continuation(trimmed_lower.as_str()) {
        return true;
    }

    // CR 602.2b + CR 601.2f: a "This ability costs {N} less/more to activate …"
    // sentence after a closed quote modifies the OUTER activated ability's total
    // cost — "this ability" names the ability whose text holds the sentence, never
    // the quoted grant (Llanowar Greenwidow: `It gains "If this permanent would
    // leave the battlefield, exile it instead …" This ability costs {1} less to
    // activate for each basic land type among lands you control.`). Splitting here
    // lets the sentence reach `extract_cost_reduction_from_chain` as its own chain
    // node; otherwise the quoted grant's static text swallows it and the reduction
    // is lost.
    if crate::parser::oracle_cost::is_self_cost_reduction_prefix(trimmed_lower.as_str()) {
        return true;
    }

    // CR 608.2c: read the whole text and apply the rules of English — a
    // granted-ability quote that ends a sentence can be followed by a fresh
    // causative "may have …" sentence directed at the affected object's
    // controller ("…life." That creature's controller may have this artifact
    // deal 1 damage to it." — Requiem Monolith). Split only on that narrow
    // causative form; arbitrary capitalized continuations ("The token is
    // goaded", "It becomes a 2/2 …") must stay attached to the quote.
    nom_primitives::scan_at_word_boundaries(trimmed_lower.as_str(), |i| {
        tag::<_, _, OracleError<'_>>("may have ").parse(i)
    })
    .is_some()
}

/// True iff `remainder_lower` begins a fresh IMPERATIVE sibling sentence — a game-
/// action verb such as "put "/"exile "/"create "/"tap " — as opposed to an
/// anaphoric-subject continuation ("It becomes …", "The token is goaded", "That
/// creature gains …") that the token-creation path keeps attached to the quote.
///
/// Reuses the shared clause-starter verb table (`starts_clause_text_lower`) but
/// first excludes the pronoun/determiner/subject starters it also recognizes for
/// comma / "then" / bare-"and" splits. Those subject starters, after a granted
/// quote, are anaphors that must stay attached (per the guardrail in
/// `quote_closes_sentence_before_sequence`); only a bare imperative verb marks a
/// genuine sibling effect here.
fn starts_imperative_action_continuation(remainder_lower: &str) -> bool {
    !starts_anaphoric_subject(remainder_lower) && starts_clause_text_lower(remainder_lower)
}

/// CR 611.2a + CR 111.3: true iff `remainder_lower` begins a fresh sibling
/// sentence whose subject is a TYPED GROUP applying a continuous predicate —
/// "creatures you control get +1/+1 …", "wizards you control gain lifelink until
/// end of turn". After a token/permanent granted-ability quote that ends a
/// sentence, such a one-shot mass continuous effect (CR 611.2a) is a sibling
/// instruction, never an anaphor on the created object (anaphors begin with a
/// pronoun/determiner and are handled by `starts_anaphoric_subject`).
///
/// Distinguished from a bare-verb imperative (`starts_imperative_action_
/// continuation`) by its NOUN head: recognized via the shared
/// `starts_with_type_word` combinator (the same type-word detector used by
/// `continues_mass_exile_union` in this module) plus a following continuous
/// predicate verb located by `find_predicate_start` — the exact pair
/// `try_parse_subject_continuous_clause` uses to split a subject from its
/// continuous predicate, so a `true` here means the continuation parses as a
/// group-continuous clause rather than being swallowed.
fn starts_typed_group_continuous_continuation(remainder_lower: &str) -> bool {
    crate::parser::oracle_target::starts_with_type_word(remainder_lower)
        && super::subject::find_predicate_start(remainder_lower).is_some()
}

/// True iff `remainder_lower` begins with a demonstrative/pronoun word that, after
/// a token/permanent's granted-ability quote, refers back to the CREATED object —
/// an anaphor ("It becomes …", "Its power …", "That creature gains …", "Those
/// tokens …", "They gain haste") that must stay attached to the quote rather than
/// split as a sibling imperative. Each starter carries a trailing space so only a
/// complete word matches (e.g. "it " does not fire on "item").
///
/// Restricted to genuine last-created anaphors. Independent subject-led clauses
/// that `starts_clause_text_lower` recognizes as fresh instructions — "You gain
/// …", "Each opponent …", "All creatures …" — are NOT token anaphors and must be
/// allowed to split, so they are deliberately absent here (issue #5844 review).
/// "The …" is likewise absent: it is not a `starts_clause_text_lower` starter, so
/// "The token is goaded" already fails the authority check and stays attached
/// without an explicit guard.
fn starts_anaphoric_subject(remainder_lower: &str) -> bool {
    alt((
        tag::<_, _, OracleError<'_>>("it "),
        tag("its "),
        tag("that "),
        tag("this "),
        tag("those "),
        tag("they "),
    ))
    .parse(remainder_lower)
    .is_ok()
}

/// CR 701.20a + CR 608.2c: true when the clause so far ends in "<subject> reveals
/// their hand" and the remainder is a subject-elided conjugated verb ("… and exiles
/// all cards …", "… and discards a creature card at random"). The revealing player
/// also performs that next instruction, so it is its own clause carrying that
/// subject. The split and the carry share one classifier, so a bare imperative or a
/// new subject ("… and you choose a nonland card from it") stays fused for the
/// reveal's own continuation grammar.
///
/// CR 608.2c + CR 603.12: inside an "if/when …, " prefix clause the conjunct
/// belongs to that clause's body (for "when you do," the reflexive trigger's
/// effect), which the conditional handler re-splits; splitting it here orphans
/// it from the body's gate and subject (Cabal Therapist), mirroring the
/// prefix-clause rule in `split_comma_clause_boundary`.
fn reveal_hand_continues_with_conjugated_verb(before_lower: &str, remainder_trimmed: &str) -> bool {
    if starts_prefix_clause(before_lower.trim_start()) {
        return false;
    }
    nom_primitives::scan_at_word_boundaries(before_lower, |input| {
        all_consuming(preceded(
            tag::<_, _, OracleError<'_>>("reveals "),
            parse_subject_hand_owner,
        ))
        .parse(input)
    })
    .is_some()
        && super::chunk_continues_anchored_subject(remainder_trimmed)
}

fn parse_search_exile_name_suffix(input: &str) -> Result<(&str, ()), nom::Err<OracleError<'_>>> {
    let (rest, _) = take_until::<_, _, OracleError<'_>>("with ").parse(input)?;
    let (rest, _) = alt((
        parse_same_name_reference,
        value((), tag("with the chosen name")),
    ))
    .parse(rest)?;
    let (rest, _) = eof.parse(rest)?;
    Ok((rest, ()))
}

/// CR 205.2a + CR 205.3a + CR 608.2c: true when the clause-so-far is an "exile
/// all/each …" mass effect and `next_lower` (the text right after a comma or a
/// bare "and") is another "[all|each] <type>" union leg — where `<type>` spans
/// both card types (205.2a) and subtypes (205.3a). Such a separator is a within-effect
/// union delimiter — not a clause boundary — so the whole multi-type union
/// reaches `parse_exile_ast` (→ `parse_mass_type_union`) as one chunk rather than
/// fragmenting "all artifacts" / "all enchantments" into verb-less sub_abilities
/// (Everything Comes to Dust). Combinator-only; no string-method dispatch.
fn continues_mass_exile_union(current_lower: &str, next_lower: &str) -> bool {
    type E<'a> = OracleError<'a>;
    if alt((tag::<_, _, E>("exile all "), tag("exile each ")))
        .parse(current_lower.trim_start())
        .is_err()
    {
        return false;
    }
    // The comma path leaves a leading conjunction ("and …" / "or …") on `next`.
    let seg = alt((
        tag::<_, _, E>("and/or "),
        tag::<_, _, E>("and "),
        tag::<_, _, E>("or "),
    ))
    .parse(next_lower.trim_start())
    .map(|(rest, _)| rest)
    .unwrap_or_else(|_| next_lower.trim_start())
    .trim_start();
    match alt((tag::<_, _, E>("all "), tag::<_, _, E>("each "))).parse(seg) {
        Ok((rest, _)) => crate::parser::oracle_target::starts_with_type_word(rest.trim_start()),
        Err(_) => false,
    }
}

fn split_comma_clause_boundary(current: &str, remainder: &str) -> Option<(ClauseBoundary, usize)> {
    let current_lower = current.trim().to_ascii_lowercase();
    let trimmed = remainder.trim_start();
    let whitespace_len = remainder.len() - trimmed.len();
    let trimmed_lower = trimmed.to_ascii_lowercase();

    // CR 118.14 + CR 609.4b: ", and mana of any type can be spent to cast that
    // spell" / ", and you may spend mana as though it were mana of any color to
    // cast those spells" modifies the cast grant it follows and is no part of
    // that grant's own grammar. Cut it off here — also after a prefix clause,
    // whose comma latch would otherwise glue it into a leading duration's or
    // condition's body — so the chunk loop folds it onto the grant.
    if super::starts_mana_spend_rider_conjunct(&trimmed_lower) {
        return Some((ClauseBoundary::Comma, whitespace_len));
    }

    // CR 601.2h + CR 608.2c: "<effect A> if {C1} was spent to cast this
    // spell, and <subject> <effect B> if {C2} was spent to cast this spell" — two
    // independently mana-gated instructions. Each half owns its own condition, so
    // the ", and" is a clause boundary even though the second half opens with a
    // subject noun phrase (not a verb `starts_clause_text_or_conjugated` knows).
    if starts_mana_spent_conjunct(&current_lower, &trimmed_lower) {
        return Some((ClauseBoundary::Comma, whitespace_len));
    }

    // CR 608.2c: "<effect A>, and <noun phrase> perpetually gets <P/T>" — a
    // sibling instruction whose subject is a noun phrase, not a verb the
    // clause-start recognisers know (Thorna and Twigtooth's "and the topmost
    // creature card in your library perpetually gets +X/+X").
    if starts_perpetual_subject_conjunct(&trimmed_lower) {
        return Some((ClauseBoundary::Comma, whitespace_len));
    }

    if starts_prefix_clause(&current_lower) {
        return None;
    }

    // CR 614.1a + CR 611.2a: "<effect>, and if a card would be put into your
    // graveyard from anywhere this turn, exile it instead" (Forgotten Cellar) —
    // the conjunct is a replacement effect the resolution creates, its own
    // instruction. Cut it off after its "and " so the chunk opens with its "if"
    // antecedent and keeps that antecedent's comma.
    if starts_windowed_graveyard_redirect_conjunct(&trimmed_lower) {
        return Some((ClauseBoundary::Comma, whitespace_len + "and ".len()));
    }

    // CR 611.2a + CR 608.2c: "<effect A>, and until your next turn, <effect B>
    // and <effect C>" (Perch Protection) — a conjunct headed by its own leading
    // duration is its own instruction, and that window scopes the predicates it
    // heads, not the clause before it. Cut it off after its "and " so the chunk
    // opens with the duration phrase and the clause parser reads it as a head
    // window.
    if starts_leading_duration_conjunct(&trimmed_lower) {
        return Some((ClauseBoundary::Comma, whitespace_len + "and ".len()));
    }

    // CR 205.2a + CR 205.3a + CR 608.2c: keep an "exile all/each A, all B, and
    // all C" union intact — a comma before a "[all|each] <type>" continuation is
    // a union delimiter, not a clause boundary (Everything Comes to Dust). Legs
    // span card types (205.2a) and subtypes (205.3a).
    if continues_mass_exile_union(&current_lower, &trimmed_lower) {
        return None;
    }

    // CR 707.9a: ", except <body>, [and] <body> [, …]" — inside a copy-effect
    // (BecomeCopy / CopyTokenOf) except clause, a comma (with or without a
    // following "and") between recognised body shapes is an internal delimiter,
    // not a clause boundary. Suppress the split so the whole except body reaches
    // the shared `become_copy_except` parser. Without this, a trailing keyword
    // body like ", and has haste" (The Apprentice's Folly: "create a token
    // that's a copy of it, except it isn't legendary, is a Reflection in
    // addition to its other types, and has haste") is bisected at the comma —
    // "has haste" deconjugates to the clause verb "have" — and orphaned as an
    // Unimplemented sub_ability instead of becoming an `AddKeyword` modification.
    // Mirrors the `inside_except_clause` guard on the bare-`and` chunk path.
    //
    // `scan_contains` matches at word boundaries, so probing for the bare word
    // "except " (a leading comma never sits at a word start) detects the clause
    // regardless of the leading "[,] " before "except".
    if nom_primitives::scan_contains(&current_lower, "except ")
        && starts_except_body_continuation(trimmed_lower.as_str())
    {
        return None;
    }

    // CR 701.18a: "search [library] for X, put/reveal Y" is a single compound action.
    // The search verb may follow a sequence connector like "Then" from a prior sentence.
    // CR 701.18a: Enumerated "search" prefixes — do NOT use contains(" search ").
    let search_start = alt((
        tag::<_, _, OracleError<'_>>("search "),
        tag("then search "),
        tag("you may search "),
        tag("you search "),
        tag("then you may search "),
        tag("then you search "),
    ))
    .parse(current_lower.as_str())
    .is_ok();
    if search_start
        && alt((tag::<_, _, OracleError<'_>>("reveal "), tag("put ")))
            .parse(trimmed_lower.as_str())
            .is_ok()
    {
        return None;
    }

    // CR 111.1 + CR 707.2: "for each <object>, create a token that's a copy
    // of it" is one copy-token instruction. The comma separates the object-set
    // head from the token body, not two independent clauses.
    if is_for_each_copy_token_continuation(&current_lower, trimmed, &trimmed_lower) {
        return None;
    }

    if tag::<_, _, OracleError<'_>>("then ")
        .parse(trimmed_lower.as_str())
        .is_ok()
    {
        let after_then = &trimmed["then ".len()..];
        let after_then_lower = &trimmed_lower["then ".len()..];
        // CR 701.20e + CR 608.2c: "reveal up to N <filter> from among them, then
        // put that card <kept-destination> ..." is a single from-among selection
        // action — the ", then put that card …" placement tail is the KEPT-card
        // destination of the same `DigFromAmong` continuation, not a standalone
        // clause. `parse_dig_from_among` → `parse_dig_destination_tail` consumes
        // this tail to patch the preceding `Dig`'s destination, so it must stay
        // one chunk. Without this, the body is bisected and the look-`Dig` is
        // never promoted to a selecting dig (Fertile Thicket: no DigChoice).
        //
        // Scoped to a KEPT-card anaphor ("that card", "those cards", "it",
        // "them", "the card") — the exact set `parse_dig_destination_tail`
        // strips. A "then put THE REST <destination>" tail (Zimone's Experiment:
        // "reveal up to two ... from among them, then put the rest on the
        // bottom") is the REST placement, which must still split off into its own
        // `PutRest` continuation to set `rest_destination`; suppressing that
        // split would drop the "rest on the bottom" routing. Unrelated trailers
        // ("…, then shuffle") also still split.
        let put_kept_card_tail = preceded(
            tag::<_, _, OracleError<'_>>("put "),
            alt((
                tag("that card "),
                tag("those cards "),
                tag("the card "),
                tag("it "),
                tag("them "),
            )),
        )
        .parse(after_then_lower)
        .is_ok();
        if nom_primitives::scan_contains(&current_lower, "from among") && put_kept_card_tail {
            return None;
        }
        // CR 608.2c + CR 406.3: "<player> looks at the top card of your library,
        // then exiles it face down" (Vulcan Mind-Meld) — the conjugated "exiles"
        // continues the SAME named subject's look, so the look and the exile are
        // one subject-predicate instruction. Splitting would hand the exile to
        // the ability's controller and drop the subject.
        let subject_exiles_looked_at_card = (
            tag::<_, _, OracleError<'_>>("exiles "),
            alt((tag("it"), tag("them"))),
            tag(" face down"),
        )
            .parse(after_then_lower)
            .is_ok();
        if subject_exiles_looked_at_card
            && nom_primitives::scan_contains(&current_lower, "looks at the top ")
        {
            return None;
        }
        // CR 701.55a + CR 608.2c: "[subject] does X, then faces a villainous
        // choice — …" continues a previously-named subject (the target's owner)
        // into a villainous-choice clause. The bare "faces a villainous choice"
        // verb is not in the imperative-verb table that
        // `starts_clause_text_or_conjugated` checks, so without this guard the
        // whole tail is silently dropped (This Is How It Ends). Recognize it as
        // a `Then` boundary so the continuation reaches the ChooseOneOf parser.
        if tag::<_, _, OracleError<'_>>("faces a villainous choice")
            .parse(after_then_lower)
            .is_ok()
        {
            return Some((ClauseBoundary::Then, whitespace_len + "then ".len()));
        }
        // CR 608.2c: "..., then do the same for <type> cards" continues the
        // antecedent action for a sibling card type (Estrid, the Masked: "Return
        // all non-Aura enchantment cards ... to the battlefield, then do the same
        // for Aura cards."). The "do the same" verb is not in the imperative-verb
        // table `starts_clause_text_or_conjugated` checks, so — exactly like the
        // villainous-choice guard above — without this the continuation is glued
        // into the prior clause and silently dropped (#4779: Auras never return).
        //
        // Gate the split on the SAME recognizer the chunk loop uses
        // (`try_parse_do_the_same_for_type`), so ONLY a clean pure-type
        // substitution is split off. Richer forms this PR does not model —
        // Gruesome Menagerie's "creature cards with mana value 2 and 3"
        // (`FilterProp` predicate) — fail the recognizer and stay glued exactly
        // as before, keeping this change's blast radius to the handled class.
        // The complete recognizer covers a terminal continuation. A following
        // comma-"then" clause (Glimpse of Tomorrow) is segmented by the same
        // grammar, so we do not weaken the pure-type whole-consumption rule.
        if try_parse_do_the_same_for_type(trimmed).is_some()
            || try_parse_do_the_same_for_subtype_list(trimmed).is_some()
            || starts_do_the_same_for_type_before_then(after_then)
        {
            return Some((ClauseBoundary::Then, whitespace_len + "then ".len()));
        }
        // Digital-only Alchemy (no CR entry): "draft a card from ~'s spellbook,
        // then exile it" (Arms Scavenger, Tibalt, Wicked Tormentor) — the
        // destination rider completes the draft and is consumed by
        // `try_parse_spellbook_draft`, exactly like the bare-"and" form guarded
        // by `spellbook_draft_continuation` in `split_clause_sequence`.
        if is_spellbook_draft_bare_and_prefix(&current_lower)
            && parse_spellbook_draft_destination_rider(after_then_lower).is_ok()
        {
            return None;
        }
        // CR 608.2c: "~'s controller sacrifices it, then draws two cards" (Soul
        // Ransom) / "~'s owner draws a card, then that player may put …"
        // (Pendant of Prosperity) — the continuation belongs to the source's
        // controller or owner, a player the chain anchor cannot carry into a
        // split chunk. Splitting would hand the continuation to the ability's
        // controller, so keep it glued to its subject (like the Vulcan Mind-Meld
        // guard above).
        if alt((
            tag::<_, _, OracleError<'_>>("~'s controller "),
            tag("~'s owner "),
        ))
        .parse(current_lower.as_str())
        .is_ok()
        {
            return None;
        }
        if starts_clause_text_or_conjugated(after_then)
            || starts_you_control_subject_predicate(after_then_lower)
            || starts_with_damage_clause(after_then_lower)
            || starts_target_players_subject_clause(after_then_lower)
        {
            return Some((ClauseBoundary::Then, whitespace_len + "then ".len()));
        }
    }

    // CR 120.2b + CR 608.2c: Multi-target damage split — "deals A damage to
    // T1, B damage to T2[, and C damage to T3]" (Cone of Flame, Banshee,
    // Serpentine Spike). When the closing chunk already established a
    // damage event AND the next segment is a bare "<amount> damage" tail,
    // the comma is a within-effect delimiter — not a clause boundary. Keep
    // the line as one chunk so `try_parse_multi_target_damage_chain` can
    // build the chained DealDamage sub_abilities.
    if current_ends_with_damage_recipient(&current_lower)
        && starts_with_damage_amount_continuation(&trimmed_lower)
    {
        return None;
    }

    // CR 613.4b + CR 611.2a: the no-"and" sibling form ", has base power and
    // toughness N/N" (e.g. the middle conjunct of "becomes a Spirit, has base
    // power and toughness 1/1, and gains ...") is a layer-7b continuous
    // modification, not an independent clause — keep it attached so
    // parse_continuous_modifications emits SetPower/SetToughness rather than
    // orphaning it as Unimplemented. Mirrors the bare-"and" guard below.
    if starts_have_base_power_toughness(trimmed) {
        return None;
    }
    if starts_clause_text_or_conjugated(trimmed)
        || starts_with_damage_clause(&trimmed_lower)
        || starts_targeted_pt_conjunct_lower(&trimmed_lower).is_ok()
    {
        return Some((ClauseBoundary::Comma, whitespace_len));
    }

    // Strip "and " connector before checking clause start
    // Handles patterns like ", and get {E}{E}" or ", and draw a card"
    if let Ok((after_and, _)) = tag::<_, _, OracleError<'_>>("and ").parse(trimmed_lower.as_str()) {
        // Multi-target damage chain final segment — same gate as the leading
        // "and" form but for ", and B damage to T2".
        if current_ends_with_damage_recipient(&current_lower)
            && starts_with_damage_amount_continuation(after_and)
        {
            return None;
        }
        // CR 613.1d + CR 613.4b: comma-list continuous modifiers such as
        // "loses all abilities, becomes a Coward ..., and has base power and
        // toughness 1/1" keep the base-P/T conjunct attached to the same
        // subject. It is a layer-7b modification, not an independent clause.
        if starts_have_base_power_toughness(after_and) {
            return None;
        }
        if starts_clause_text_or_conjugated(after_and) || starts_with_damage_clause(after_and) {
            return Some((ClauseBoundary::Comma, whitespace_len));
        }
        // CR 608.2c: ", and <permanents> you control gain …" after a complete clause is a new
        // instruction; a comma inside the head means a serial subject list ("Auras, Equipment,
        // and … you control"). A mana-spent-gated head is owned by `starts_mana_spent_conjunct`.
        if starts_you_control_subject_predicate(after_and)
            && super::subject_has_no_clause_boundary(&current_lower)
            && !nom_primitives::scan_contains(&current_lower, MANA_SPENT_TO_CAST)
        {
            return Some((ClauseBoundary::Comma, whitespace_len));
        }
    }

    None
}

/// CR 601.2h: True when the closing chunk already carries an
/// "if <mana> was spent to cast <it>" condition and the text after the comma is
/// an "and"-joined conjunct carrying its own such condition. The conjunct ends
/// at the next sentence boundary, so a later sentence's condition cannot make an
/// ungated conjunct look gated.
fn starts_mana_spent_conjunct(current_lower: &str, trimmed_lower: &str) -> bool {
    tag::<_, _, OracleError<'_>>("and ")
        .parse(trimmed_lower)
        .is_ok()
        && nom_primitives::scan_contains(current_lower, MANA_SPENT_TO_CAST)
        && nom_primitives::scan_contains(
            before_sentence_boundary(trimmed_lower),
            MANA_SPENT_TO_CAST,
        )
}

/// CR 608.2c: True when the text after the comma is an "and"-joined conjunct
/// whose own subject takes "perpetually get(s)" ("and the top creature card of
/// your library perpetually gets +1/+1"). The verb tail is owned by
/// `split_perpetual_get_clause`; the conjunct ends at the next sentence
/// boundary, so a later sentence's "perpetually" cannot promote an earlier
/// conjunct, and a subject holding a comma or period is not one noun phrase.
fn starts_perpetual_subject_conjunct(trimmed_lower: &str) -> bool {
    preceded(
        tag::<_, _, OracleError<'_>>("and "),
        rest::<_, OracleError<'_>>,
    )
    .parse(before_sentence_boundary(trimmed_lower))
    .ok()
    .and_then(|(_, conjunct)| super::split_perpetual_get_clause(conjunct))
    .is_some_and(|(subject, _)| {
        all_consuming(is_not::<_, _, OracleError<'_>>(",."))
            .parse(subject)
            .is_ok()
            && super::perpetual_conjunct_subject_opens_a_clause(subject)
    })
}

/// Phrase shared by every "if {C} was spent to cast <it>" gate.
const MANA_SPENT_TO_CAST: &str = "was spent to cast ";

/// CR 614.1a + CR 611.2a: Does the lowercase text after a comma open an
/// "and"-joined windowed graveyard redirect that runs to the end of its
/// sentence? `parse_windowed_graveyard_redirect_install` is the single
/// authority for that grammar.
fn starts_windowed_graveyard_redirect_conjunct(remainder_lower: &str) -> bool {
    tag::<_, _, OracleError<'_>>("and ")
        .parse(remainder_lower)
        .is_ok_and(|(conjunct, _)| {
            crate::parser::oracle_replacement::parse_windowed_graveyard_redirect_install(
                before_sentence_boundary(conjunct),
            )
            .is_some()
        })
}

/// CR 611.2a: Does the lowercase text after a comma open an "and"-joined
/// conjunct headed by its own leading duration ("and until your next turn,
/// …")? `lower::strip_leading_duration` is the single authority for the
/// leading-duration grammar, the same one the clause parser reads a head window
/// with.
fn starts_leading_duration_conjunct(remainder_lower: &str) -> bool {
    tag::<_, _, OracleError<'_>>("and ")
        .parse(remainder_lower)
        .is_ok_and(|(conjunct, _)| super::lower::strip_leading_duration(conjunct).is_some())
}

/// The text up to the first sentence boundary (". "), or all of it when the text
/// holds a single sentence.
fn before_sentence_boundary(text: &str) -> &str {
    take_until::<_, _, OracleError<'_>>(". ")
        .parse(text)
        .map_or(text, |(_, sentence)| sentence)
}

/// CR 608.2c: "They / Those can't be regenerated" names every Destroy of the
/// run it follows; any other subject ("It", "A creature destroyed this way")
/// names the nearest one.
fn cant_regenerate_scope(lower: &str) -> AnaphorNumber {
    if alt((tag::<_, _, OracleError<'_>>("they "), tag("those ")))
        .parse(lower)
        .is_ok()
    {
        AnaphorNumber::Plural
    } else {
        AnaphorNumber::Singular
    }
}

fn is_for_each_copy_token_continuation(
    current_lower: &str,
    next_text: &str,
    next_lower: &str,
) -> bool {
    let current = strip_sequence_connector_lower(current_lower);
    let Ok((object_clause, _)) = tag::<_, _, OracleError<'_>>("for each ").parse(current) else {
        return false;
    };
    if parse_for_each_object_filter_clause(object_clause.trim()).is_none() {
        return false;
    }

    let mut ctx = ParseContext::default();
    matches!(
        super::token::try_parse_token(next_lower, next_text, &mut ctx),
        Some(Effect::CopyTokenOf {
            target: TargetFilter::ParentTarget
                | TargetFilter::SelfRef
                | TargetFilter::TriggeringSource,
            ..
        })
    )
}

fn parse_then_connector(input: &str) -> OracleResult<'_, &str> {
    alt((tag("then, "), tag("then "))).parse(input)
}

fn strip_sequence_connector_lower(input: &str) -> &str {
    let trimmed = input.trim();
    parse_then_connector(trimmed)
        .map(|(rest, _)| rest.trim_start())
        .unwrap_or(trimmed)
}

/// CR 120.2b: True when the closing chunk text contains a `damage to `
/// boundary at a word position (i.e., the chunk has already established a
/// damage event with a recipient). Used by the multi-target damage chain
/// detector to recognize a continuation comma instead of a clause boundary.
fn current_ends_with_damage_recipient(current_lower: &str) -> bool {
    nom_primitives::scan_contains(current_lower, "damage to ")
}

/// CR 120.2b: True when `trimmed_lower` (post-comma, post-optional-"and ")
/// begins with a bare amount + "damage" tail — i.e. a damage continuation
/// segment that should be re-attached to the preceding damage clause.
///
/// Recognised amount shapes mirror [`parse_bare_damage_continuation`]:
/// fixed numbers, `half X`/`half <ref>`, `twice that much`, `that much`,
/// `X`. Each must be immediately followed by ` damage`.
fn starts_with_damage_amount_continuation(trimmed_lower: &str) -> bool {
    if let Ok((rest, _)) = alt((
        tag::<_, _, OracleError<'_>>("twice that much damage"),
        tag("that much damage"),
    ))
    .parse(trimmed_lower)
    {
        return rest.is_empty() || rest.starts_with([' ', ',', '.']);
    }
    let Some((_amount, rest)) = crate::parser::oracle_util::parse_count_expr(trimmed_lower)
        .ok()
        .flatten()
    else {
        return false;
    };
    tag::<_, _, OracleError<'_>>("damage").parse(rest).is_ok()
}

/// CR 707.9a: True when `trimmed_lower` (post-comma text) begins with a
/// recognised "except ..." body continuation. Only meaningful when the
/// chunk-so-far is already inside a copy-effect except clause (the caller gates
/// on that). The leading "and " connector is optional — "..., and has haste"
/// and "..., is a Reflection" are both internal except-body continuations.
///
/// The recognised heads mirror the body shapes in
/// `become_copy_except::parse_except_body` (keyword grants, type additions,
/// supertype removal, "has this ability", possessive name/loyalty overrides) so
/// this gate stays in lockstep with what that parser actually consumes.
fn starts_except_body_continuation(trimmed_lower: &str) -> bool {
    let body = tag::<_, _, OracleError<'_>>("and ")
        .parse(trimmed_lower)
        .map(|(rest, _)| rest)
        .unwrap_or(trimmed_lower);
    alt((
        value((), tag::<_, _, OracleError<'_>>("has ")),
        value((), tag("have ")),
        value((), tag("it has ")),
        value((), tag("it's ")),
        value((), tag("is ")),
        value((), tag("isn't ")),
        value((), tag("isnt ")),
        value((), tag("doesn't ")),
        value((), tag("doesnt ")),
        value((), tag("its ")),
        value((), tag("his ")),
        value((), tag("her ")),
        value((), tag("they're ")),
        value((), tag("theyre ")),
    ))
    .parse(body)
    .is_ok()
}

/// CR 603.7b: does this chunk open an inline delayed trigger — a "whenever"
/// head scoped by a "this turn"/"this combat" window, or one behind a leading
/// stated duration ("Until end of turn, whenever …")? The same two shapes
/// `try_parse_whenever_this_turn` accepts.
fn opens_inline_delayed_trigger(chunk_lower: &str) -> bool {
    let chunk = chunk_lower.trim_start();
    let (head, has_duration) = match super::lower::strip_leading_duration(chunk) {
        Some((_, rest)) => (rest.trim_start(), true),
        None => (chunk, false),
    };
    tag::<_, _, OracleError<'_>>("whenever ")
        .parse(head)
        .is_ok()
        && (has_duration
            || nom_primitives::scan_contains(head, "this turn, ")
            || nom_primitives::scan_contains(head, "this combat, "))
}

/// CR 608.2c: does the next sentence continue an open inline delayed trigger's
/// effect at the TEXT level? Only when its subject is an anaphor for the
/// trigger's own referent — "It gains trample …" (The Last Ronin III: the
/// creature attacking alone), "If they can't, they sacrifice …" (Davriel: the
/// attacking opponent). Read outside the trigger, that anaphor would bind the
/// ability's source instead. Every other following sentence ("Draw a card.",
/// "You may play it …", "Sacrifice them at the beginning of the next end
/// step.") stays its own chunk and is placed by the delayed-payload
/// continuation classifier (`resolve_delayed_payload_placements`), which nests
/// it only when the payload introduced what it refers to.
fn continues_inline_delayed_body(remainder_lower: &str) -> bool {
    let next_sentence = take_until::<_, _, OracleError<'_>>(".")
        .parse(remainder_lower)
        .map_or(remainder_lower, |(_, sentence)| sentence);
    let opens_with_subject_anaphor = alt((
        tag::<_, _, OracleError<'_>>("it "),
        tag("they "),
        tag("he "),
        tag("she "),
        tag("if it "),
        tag("if they "),
    ))
    .parse(remainder_lower)
    .is_ok();
    opens_with_subject_anaphor
        && !nom_primitives::scan_contains(next_sentence, "at the beginning of ")
        && !nom_primitives::scan_contains(next_sentence, "at end of combat")
}

fn starts_prefix_clause(current_lower: &str) -> bool {
    // CR 603.7a: Temporal prefix clauses must not be split on their internal comma.
    // CR 611.2b: "For as long as [condition], [effect]" — duration prefix clause.
    // CR 608.2c: a sequence-connected prefix ("Then if ...", "Then, for each ...")
    // owns its comma-delimited body exactly as the bare prefix does, so classify
    // the clause after the shared connector is stripped. Regression: A Good Thing
    // ("Then, if you have 1,000 or more life, you lose the game") — the splitter
    // must not bisect the conditional at the comma and orphan the body.
    let current_lower = strip_sequence_connector_lower(current_lower);
    alt((
        tag::<_, _, OracleError<'_>>("until "),
        tag("after "),
        tag("if "),
        tag("when "),
        tag("whenever "),
        tag("for each "),
        tag("otherwise"),
        tag("if not"),
        tag("the next time "),
        tag("at the beginning "),
        // CR 511.2 + CR 603.7a: bare "at end of combat, …" delayed-trigger prefix
        // — companion of the suffix form. Keep the deferred body attached so it
        // reaches `strip_temporal_prefix` instead of splitting at the comma
        // (Fortune, Loyal Steed: "at end of combat, exile it and …").
        tag("at end of combat"),
        // CR 603.7a: "At this turn's next end of combat, …" (Gaze of the Gorgon). Keep the
        // deferred body attached so it reaches `strip_temporal_prefix`.
        tag("at this turn's next end of combat"),
        tag("for as long as "),
        // CR 508.6 + CR 601.3: "During any turn [you attacked with X], [effect]"
        // — a play window (Neyali, Neriv, Boros Strike-Captain). Keep the whole
        // clause together for `try_parse_turn_window_play_grant`. A trailing
        // mana-spend rider is still cut off by `split_comma_clause_boundary` /
        // `starts_bare_and_clause_lower`, so the chunk loop folds it onto the
        // grant.
        tag("during any turn "),
        tag("during a turn "),
    ))
    .parse(current_lower)
    .is_ok()
}

/// Check whether `text` begins with an imperative verb or pronoun that can start
/// an independent clause.  Used by the clause splitter to detect boundaries at
/// commas, "then", and bare "and".
///
/// **Convention — trailing space:**
/// - *Transitive* verbs (always require an object): include a trailing space
///   (e.g. `"draw "`, `"destroy "`).  This prevents false matches on noun phrases.
/// - *Intransitive* verbs (can appear bare at end-of-sentence, e.g. `", then shuffle."`):
///   omit the trailing space so the prefix matches even when followed by punctuation.
///   Current intransitive entries: `"explore"`, `"investigate"`, `"proliferate"`,
///   `"shuffle"`.
pub(super) fn starts_clause_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    starts_clause_text_lower(&lower)
}

#[cfg(test)]
mod r2_shuffle_boundary_tests {
    use super::*;

    #[test]
    fn shuffle_token_preserves_imperative_and_conjugated_routes() {
        for text in [
            "shuffle",
            "shuffle.",
            "shuffle, then draw a card",
            "shuffle your library",
        ] {
            assert!(starts_clause_text(text), "{text}");
        }
        assert!(!starts_clause_text("shuffles it into their library"));
        assert!(starts_clause_text_or_conjugated(
            "shuffles it into their library"
        ));
        assert!(starts_clause_text_or_conjugated("draws two cards"));
        for text in ["shuffled", "shuffleboard", "shufflesomething"] {
            assert!(!starts_clause_text(text), "{text}");
            assert!(!starts_clause_text_or_conjugated(text), "{text}");
        }
    }
}

/// Check whether `text` begins with a conjugated (third-person) verb form that,
/// after deconjugation, would match a recognized imperative verb.
///
/// This handles patterns like "draws seven cards" or "sacrifices a creature"
/// where the subject carries over from the prior clause (e.g.,
/// "Each player discards their hand, then draws seven cards.").
///
/// Uses `normalize_verb_token` for irregular forms (does→do, has→have, copies→copy)
/// and the standard -s stripping for regular verbs.
pub(super) fn starts_clause_text_or_conjugated(text: &str) -> bool {
    if starts_clause_text(text) {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    let first_raw = lower.split_whitespace().next().unwrap_or("");
    // allow-noncombinator: punctuation trim on an already-tokenized word; not phrase dispatch.
    let first_word = first_raw.trim_end_matches(['.', ',', ';', ':', '!', '?']);
    // Only attempt deconjugation on words ending in 's' that aren't already
    // recognized — avoids false positives on noun phrases.
    if !first_word.ends_with('s') || first_word.ends_with("ss") {
        return false;
    }
    // Exclude possessive pronouns and determiners that happen to end in 's'
    // but are not conjugated verbs (e.g., "its", "this", "those").
    if matches!(
        first_word,
        "its" | "this" | "those" | "his" | "less" | "plus" | "as"
    ) {
        return false;
    }
    let base = super::normalize_verb_token(first_word);
    if base == first_word {
        return false; // normalize_verb_token didn't change it — not a conjugated verb
    }
    // Reconstruct with the base form and check again.
    let rest = &lower[first_raw.len()..];
    let deconjugated = format!("{base}{rest}");
    starts_clause_text_lower(&deconjugated)
}

/// CR 706.2: True iff `before_lower` ends with a "roll a d{N}" phrase (with
/// the standard set of polyhedral side counts) or the word-form variants
/// "six-sided die", "twenty-sided die", etc. Used by the bare-and splitter to
/// keep "roll a d20 and add/subtract X" intact so the typed modifier path
/// fires instead of producing a stray Unimplemented sub_ability.
fn ends_with_roll_die_phrase(before_lower: &str) -> bool {
    let trimmed = before_lower.trim_end();
    // Numeric form: any "roll a d<digits>" tail. allow-noncombinator:
    // structural rsplit on a runtime ' ' separator (not a literal dispatch
    // token) followed by a char-class digit scan — no string-method dispatch
    // against any literal phrase.
    if let Some(last_word) = trimmed.rsplit(' ').next() {
        // allow-noncombinator: CR 706.1a "d{digits}" structural shape — single-char prefix `d` followed by an ASCII-digit run on a pre-tokenized last-word slice; this is a CR-spec character-class scan, not dispatch against any literal phrase.
        if let Some(digits) = last_word.strip_prefix('d') {
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    // Word-form: "...-sided die". The tail must match one of the polyhedral
    // phrases. Take the last three space-separated tokens (`<N>-sided die`)
    // and parse them with nom alternatives.
    let tail = trimmed.rsplitn(3, ' ').collect::<Vec<_>>();
    if tail.len() != 3 {
        return false;
    }
    // tail is reversed; reconstruct "<N>-sided die" by re-joining.
    let candidate = format!("{} {}", tail[1], tail[0]);
    let parsed: Result<((), ()), nom::Err<OracleError<'_>>> = alt((
        value((), tag::<_, _, OracleError<'_>>("four-sided die")),
        value((), tag("six-sided die")),
        value((), tag("eight-sided die")),
        value((), tag("ten-sided die")),
        value((), tag("twelve-sided die")),
        value((), tag("twenty-sided die")),
    ))
    .parse(candidate.as_str())
    .map(|(_, v)| ((), v));
    parsed.is_ok()
}

fn starts_you_control_subject_predicate(s: &str) -> bool {
    let Ok((after_subject, subject)) =
        take_until::<_, _, OracleError<'_>>(" you control ").parse(s)
    else {
        return false;
    };
    if subject.trim().is_empty() {
        return false;
    }
    let Ok((predicate, _)) = tag::<_, _, OracleError<'_>>(" you control ").parse(after_subject)
    else {
        return false;
    };
    alt((
        tag::<_, _, OracleError<'_>>("get "),
        tag("gets "),
        tag("gain "),
        tag("gains "),
        tag("have "),
        tag("has "),
    ))
    .parse(predicate)
    .is_ok()
}

/// CR 115.1d + CR 608.2c: True when `s` is a distributive "any number of target
/// player(s) [each] <verb>" clause (Singularity Rupture: "Destroy all creatures,
/// then any number of target players each mill half their library, rounded
/// down."). The leading token is a player *subject*, not an imperative verb, so
/// `starts_clause_text_or_conjugated` misses it and the whole tail is dropped —
/// even though `parse_subject_application` lowers it to a per-player targeted
/// effect on its own. Recognize it so the `, then …` splitter peels it off as a
/// standalone continuation.
fn starts_target_players_subject_clause(s: &str) -> bool {
    preceded(
        tag::<_, _, OracleError<'_>>("any number of target player"),
        alt((tag("s each "), tag(" each "), tag("s "), tag(" "))),
    )
    .parse(s)
    .is_ok()
}

/// CR 613.1b + CR 110.2: True when `s` is a "<player-subject> gains control of …"
/// clause — i.e. the control-handoff predicate where a *player* (not the acting
/// controller) takes control of an object. The subject axis is the full set of
/// player-noun phrases (`an opponent`, `an opponent of your choice`, `target
/// opponent`, `that player`, `each opponent`, …) recognized by
/// `subject::starts_with_subject_prefix`; the predicate is the fixed verb phrase
/// "gains control of ". A player subject followed by this conjugated predicate is
/// always a standalone subject-predicate clause that lowers to
/// `Effect::GiveControl` (via the `GainControl → GiveControl` subject rewrite in
/// `oracle_effect::mod`), never a noun-phrase continuation of the prior conjunct.
/// So both the comma splitter and the bare-`and` splitter must peel it off as its
/// own clause — otherwise the control transfer is silently dropped (Slicer, Hired
/// Muscle: "untap it, goad it, and an opponent of your choice gains control of
/// it"). Scoped to the "gains control of" verb so plain GainControl (the acting
/// controller steals) stays on the un-split imperative path.
fn starts_player_gains_control_clause(s: &str) -> bool {
    let Ok((_predicate, subject)) =
        take_until::<_, _, OracleError<'_>>(" gains control of ").parse(s)
    else {
        return false;
    };
    if subject.trim().is_empty() {
        return false;
    }
    // The span before the predicate must be a recognized player-subject phrase.
    // Include the boundary space consumed by `take_until`; the predicate match
    // above guarantees the next byte is the ASCII space before "gains".
    let subject_phrase = &s[..subject.len() + 1];
    super::subject::starts_with_subject_prefix(subject_phrase)
}

/// CR 708.7 + CR 708.8: True when `s` is a "turn <object> face up" / "turn
/// <object> face down" face-toggle clause (Yarus, Roar of the Old Gods: "...,
/// then turn it face up"). CR 708.7 lets a face-down permanent's controller turn
/// it face up; CR 708.8 reverts its copiable values as it is turned face up.
///
/// Narrowly gated to the COMPLETE toggle shape so it never re-splits unrelated
/// "turn" phrasings ("turn it sideways", "each turn", "until your next turn"):
///   - `tag("turn ")` head,
///   - a recognized anaphoric/target object subject head (`it` / `this` / `that`
///     / `those` / `them` / `target`) consumed as a complete word — the same
///     object-subject axis the clause-starter table already recognizes,
///   - the comma-free remainder of the (possibly multi-word) subject up to the
///     `face ` marker,
///   - the `up` / `down` toggle leaf.
///
/// Only a full "turn &lt;object&gt; face up|down" may license the split.
fn starts_turn_face_up_down_clause(s: &str) -> bool {
    let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("turn ").parse(s) else {
        return false;
    };
    // Object-subject head as a complete word (anaphor / target determiner).
    let Ok((rest, _)) = terminated(
        alt((
            tag::<_, _, OracleError<'_>>("it"),
            tag("this"),
            tag("that"),
            tag("those"),
            tag("them"),
            tag("target"),
        )),
        tag::<_, _, OracleError<'_>>(" "),
    )
    .parse(rest) else {
        return false;
    };
    // Peel the comma-free remainder of the subject up to the " face " toggle
    // marker. take_until stops at the first occurrence, keeping the match local
    // to a single clause.
    let Ok((tail, subject_rest)) = terminated(
        take_until::<_, _, OracleError<'_>>("face "),
        tag::<_, _, OracleError<'_>>("face "),
    )
    .parse(rest) else {
        return false;
    };
    // A clause boundary inside the subject span means the " face " marker belongs
    // to a different clause — reject (byte scan, not a dispatch string-method).
    if subject_rest.bytes().any(|b| b == b',') {
        return false;
    }
    alt((
        value((), tag::<_, _, OracleError<'_>>("up")),
        value((), tag("down")),
    ))
    .parse(tail)
    .is_ok()
}

/// Inner implementation operating on pre-lowercased input.
fn shuffle_imperative_token(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        terminated(
            tag("shuffle"),
            peek(alt((value((), eof), value((), one_of(" \t\r\n.,;:"))))),
        ),
    )
    .parse(input)
}

fn starts_clause_text_lower(s: &str) -> bool {
    if starts_multiword_keyword_continuation(s) {
        return false;
    }

    // CR 608.2c + CR 107.7: a loyalty symbol written in effect text ("[−2]") is an
    // instruction of its own — "..., then [−2]." puts or removes loyalty counters
    // after the instruction before it (Comet, Stellar Pup's face-4/5 row) — so it
    // starts a clause, and the ", then" before it is a clause boundary. The symbol
    // combinator is the detector: the verb lexicon below holds words, not notation.
    if nom_primitives::parse_loyalty_symbol_delta(s).is_ok() {
        return true;
    }

    // CR 708.7 + CR 708.8: "turn <object> face up|down" face-toggle clause-starter
    // (Yarus, Roar of the Old Gods). A complete toggle shape is always its own
    // clause ("..., then turn it face up"), so it must split off to reach the
    // TurnFaceUp lowering; the narrow match leaves other "turn" phrasings intact.
    if starts_turn_face_up_down_clause(s) {
        return true;
    }

    // CR 613.1b + CR 110.2: "<player-subject> gains control of …" control-handoff
    // clause (Slicer, Hired Muscle). A player subject + "gains control of"
    // predicate is never a noun-phrase continuation, so it must split off as its
    // own clause to reach the GiveControl subject-rewrite path.
    if starts_player_gains_control_clause(s) {
        return true;
    }

    if alt((
        value((), tag::<_, _, OracleError<'_>>("assemble ")),
        value((), tag("reassemble ")),
        value((), tag("it assemble ")),
        value((), tag("it assembles ")),
        value((), tag("it reassemble ")),
        value((), tag("it reassembles ")),
    ))
    .parse(s)
    .is_ok()
    {
        return true;
    }

    // Table-driven prefix check via nom tag() — try all imperative verbs and
    // pronoun/determiner clause starters.  Split into multiple alt() groups
    // chained with .or() to stay within nom's 21-tuple limit.
    alt((
        value((), tag::<_, _, OracleError<'_>>("add ")),
        value((), tag("all ")),
        value((), tag("attach ")),
        value((), tag("airbend ")),
        value((), tag("cast ")),
        value((), tag("counter ")),
        value((), tag("create ")),
        value((), tag("deal ")),
        value((), tag("destroy ")),
        value((), tag("discard ")),
        value((), tag("draw ")),
        value((), tag("earthbend ")),
        value((), tag("each player ")),
        value((), tag("each opponent ")),
        value((), tag("each ")),
        value((), tag("exile ")),
        value((), tag("explore")),
        value((), tag("fight ")),
        value((), tag("flip ")),
        value((), tag("investigate")),
        value((), tag("gain control ")),
    ))
    .or(alt((
        // CR 701.46a: "adapt N" is an imperative keyword action, so it can start
        // a chained clause ("Convert Jetfire, then adapt 3.", Jetfire Air
        // Guardian). Placed in this 20-arm group to stay within nom's 21-tuple
        // limit.
        value((), tag("adapt ")),
        value((), tag("gain ")),
        value((), tag("get ")),
        value((), tag("have ")),
        value((), tag("look at ")),
        value((), tag("lose ")),
        value((), tag("mill ")),
        value((), tag("proliferate")),
        value((), tag("put ")),
        value((), tag("return ")),
        value((), tag("reveal ")),
        value((), tag("roll ")),
        value((), tag("sacrifice ")),
        value((), tag("scry ")),
        value((), tag("search ")),
        shuffle_imperative_token,
        value((), tag("surveil ")),
        value((), tag("tap ")),
        value((), tag("that ")),
        value((), tag("this ")),
        value((), tag("those ")),
    )))
    .or(value((), tag("open ")))
    .or(alt((
        value((), tag("conjure ")),
        value((), tag("target ")),
        value((), tag("transform ")),
        value((), tag("unattach ")),
        value((), tag("untap ")),
        value((), tag("you may ")),
        value((), tag("you ")),
        value((), tag("incubate ")),
        value((), tag("it ")),
        value((), tag("its controller ")),
        value((), tag("copy ")),
        value((), tag("double ")),
        value((), tag("goad ")),
        value((), tag("manifest ")),
        value((), tag("populate")),
        // CR 608.2c (issue #534): "choose " as a clause starter so chains
        // like "..., then choose an opponent" are split at the comma.
        // Without this, "choose an opponent" stays glued to the preceding
        // clause and `try_parse_choose_player_to_verb` is never invoked.
        value((), tag("choose ")),
        value((), tag("remove ")),
        value((), tag("seek ")),
        value((), tag("connive")),
        value((), tag("they ")),
        // CR 701.33a-b + CR 608.2c: "abandon ..." starts its own clause (', then abandon this scheme' tails on ongoing schemes). Placed in this 20-arm group to stay within nom's 21-tuple limit.
        value((), tag("abandon ")),
    )))
    .parse(s)
    .is_ok()
}

fn starts_multiword_keyword_continuation(s: &str) -> bool {
    let Ok((rest, _)) = alt((
        tag::<_, _, OracleError<'_>>("double strike"),
        tag("double team"),
    ))
    .parse(s) else {
        return false;
    };
    rest.chars()
        .next()
        .is_none_or(|ch| !ch.is_ascii_alphanumeric() && ch != '_')
}

/// CR 603.7a: Check if accumulated clause text begins with a temporal prefix
/// (delayed trigger condition), indicating the clause body should not be split.
/// These prefixes create CreateDelayedTrigger wrappers in parse_effect_chain_ir,
/// and splitting the inner compound effect would leave only the first sub-effect
/// wrapped while the remainder becomes a separate top-level clause.
fn is_inside_temporal_prefix(lower: &str) -> bool {
    // Check the raw accumulated text (which may include a leading comma+space
    // from a prior clause boundary). The temporal prefix starts the clause.
    let trimmed = lower.trim_start_matches(|c: char| c == ',' || c.is_whitespace());
    alt((
        tag::<_, _, OracleError<'_>>("at the beginning of the next "),
        tag("at the beginning of your next "),
        tag("at the end of "),
        // CR 603.7a: "At this turn's next end of combat, …" — the same prefix
        // `starts_prefix_clause` keeps whole, so a bare "and" inside the deferred
        // body stays with it (Triton Tactics: "… and it doesn't untap …").
        tag("at this turn's next end of combat"),
    ))
    .parse(trimmed)
    .is_ok()
}

/// CR 603.7a + CR 608.2c: a bare " and " past the head comma of a
/// when/whenever-headed clause is an internal conjunct of the delayed
/// trigger's payload, not a clause boundary (Heroic Sacrifice: "When that
/// creature dies this turn, put its counters on up to one target creature you
/// control and draw a card" — the draw belongs inside the delayed payload, not
/// as a sibling that resolves immediately). An " and " before the head comma
/// (inside the head itself) still splits. Mirrors the ", and" suppression
/// `inside_prefix_comma_and_continuation`, which already keeps comma-joined
/// conjuncts of prefix heads intact.
fn is_inside_when_delayed_body(lower: &str) -> bool {
    let trimmed = lower.trim_start_matches(|c: char| c == ',' || c.is_whitespace());
    if alt((tag::<_, _, OracleError<'_>>("whenever "), tag("when ")))
        .parse(trimmed)
        .is_err()
    {
        return false;
    }
    take_until::<_, _, OracleError<'_>>(", ")
        .parse(trimmed)
        .is_ok()
}

/// CR 109.5 + CR 115.1 + CR 608.2c: Detect that the remainder after the first
/// subject ("you and" / "~ and") starts a compound-subject distribution clause:
/// "<noun> each <body>".
///
/// Used by the chunk splitter to suppress " and " splitting when the entire
/// phrase is a single compound subject ("you and that player each Y", "~ and
/// that creature each Y") rather than two clauses joined by "and". The
/// recognized noun phrases mirror the expansion axis in
/// `try_parse_compound_subject_each`; new compound forms are added by extending
/// both sites in lockstep.
///
/// Recognized second-subject axes (mirror `try_parse_compound_subject_each`):
/// - the static player/object axes owned by
///   `parse_static_compound_second_subject` ("that player each", "that
///   opponent each", "target opponent each", "the attacking player each",
///   "target player each", "defending player each", "that creature each",
///   "those players each"),
///   shared with the effect parser so the two sites cannot drift.
/// - "target &lt;filter&gt;'s controller/owner each" — the possessive-actor form
///   (CR 109.4; Life at Stake's "You and target creature's controller each
///   secretly choose a number 0 or greater"), delegated to the shared axis
///   combinator so the two sites cannot drift.
fn remainder_trimmed_starts_with_compound_subject_each(remainder: &str) -> bool {
    let lower = remainder.to_ascii_lowercase();
    if super::parse_static_compound_second_subject(lower.as_str()).is_ok() {
        return true;
    }
    controlled_creature_each_subject_starts(&lower)
        || super::parse_possessive_actor_each_second_subject(&lower).is_some()
}

fn controlled_creature_each_subject_starts(lower: &str) -> bool {
    let Ok((_, type_phrase)) = terminated(
        take_until::<_, _, OracleError<'_>>(" you control each "),
        tag::<_, _, OracleError<'_>>(" you control each "),
    )
    .parse(lower) else {
        return false;
    };
    let type_phrase = type_phrase.trim();
    !type_phrase.is_empty()
        && take_until::<_, _, OracleError<'_>>(" and ")
            .parse(type_phrase)
            .is_err()
}

/// CR 608.2c: Zack Fair — "put ~'s counters … and attach an Equipment that was
/// attached …". Recognized as a bare-and tail even while a self-reference possessive holds bare-and splitting (`self_possessive_holds_bare_and`).
fn starts_attach_equipment_was_attached_clause(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let result = tag::<_, _, OracleError<'_>>("attach an equipment that was attached ")
        .parse(lower.as_str());
    result.is_ok()
}

/// True when `current` ends with the bare-and delimiter during character-by-
/// character clause chunking. Must match only the terminal suffix — a naive
/// `take_until(" and ")` from the start binds the first internal " and " (e.g.
/// Gogo's "~ and that creature each get +2/+0 and gain …") and returns false.
fn current_ends_with_bare_and(current: &str) -> bool {
    // allow-noncombinator: terminal suffix probe on incremental chunk buffer during char scan, not parsing dispatch.
    current.ends_with(" and ")
}

/// Restricted clause-start check for bare " and " splitting (not after comma).
/// Only includes imperative verbs that are unambiguously clause starters —
/// excludes bare pronouns/determiners like "all", "each", "it", "that", "those"
/// which commonly appear in noun phrases after "and"
/// (e.g. "target creature and all other creatures").
///
/// Subject-prefixed verb patterns ("you gain", "you lose", etc.) are safe because
/// "you" + verb is never a noun phrase — it always starts an independent clause.
///
/// Targeted-player-subject patterns ("target opponent <player-action>",
/// including the optional modal "target opponent may draw …") are likewise safe:
/// a "target <player>" subject followed by a player-action predicate opens its
/// own announced target (CR 601.2c) and is never a noun-phrase continuation — see
/// `starts_targeted_opponent_predicate_clause_lower`.
pub(crate) fn starts_bare_and_clause(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    starts_bare_and_clause_lower(&lower)
}

/// CR 608.2c + CR 113.7a: `~'s controller loses 2 life and you draw a card`
/// contains two actions. Card-name possessives otherwise hold bare-and splitting to
/// protect object predicates such as "~'s controller sacrifices it and draws a
/// card"; admit only the self-source player predicate followed by a normal
/// imperative clause start.
fn source_controller_predicate_has_action_tail(current: &str, tail: &str) -> bool {
    let lower = current.to_ascii_lowercase();
    let parsed = preceded(
        take_until::<_, _, OracleError<'_>>("~'s controller "),
        tag::<_, _, OracleError<'_>>("~'s controller "),
    )
    .parse(lower.as_str());
    parsed.is_ok_and(|(rest, _)| {
        tag::<_, _, OracleError<'_>>("loses ").parse(rest).is_ok() && starts_bare_and_clause(tail)
    })
}

fn starts_they_continuous_clause_lower(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = tag("they ").parse(input)?;
    alt((
        value(
            (),
            preceded(
                tag("gain "),
                alt((value((), parse_keyword_name), value((), tag("\"")))),
            ),
        ),
        value((), preceded(tag("have "), parse_keyword_name)),
        value((), preceded(tag("lose "), parse_keyword_name)),
        parse_complete_pump_predicate,
    ))
    .parse(input)
}

/// CR 608.2c + CR 611.2c: "[each ]get [an additional ]+N/+M[ <duration>]" that
/// ends its sentence. A trailing rider (unless/if/for each/where X) is refused,
/// so the conjunct stays unsplit and reports unsupported.
fn parse_complete_pump_predicate(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            opt(tag("each ")),
            tag("get "),
            super::lower::parse_pump_modifier_phrase,
            opt(preceded(tag(" "), parse_duration)),
            peek(alt((value((), eof), value((), tag("."))))),
        ),
    )
    .parse(input)
}

/// CR 601.2c + CR 611.2c: A second `"target <noun>"` clause joined by a bare
/// `" and "` opens its OWN target (each instance of the word "target" is a
/// distinct target — CR 601.2c) and applies a continuous modification
/// (CR 611.2c). Skulduggery: "... target creature you control gets +1/+1 and
/// target creature an opponent controls gets -1/-1." (also Monoist
/// Circuit-Feeder). Without this arm the second conjunct is not recognized as a
/// clause start and is swallowed by the first `Pump`, so the opponent-debuff is
/// dropped. The discriminator is a conjugated continuous-modification verb
/// (gets/gains/has/loses) somewhere after the `"target <noun>"` subject — a
/// genuine noun-phrase continuation ("... and target land") has no such verb
/// and is left un-split. `take_until` consumes the intervening qualifier
/// ("creature you control", "creature an opponent controls") up to the verb.
fn starts_target_continuous_clause_lower(s: &str) -> OracleResult<'_, ()> {
    let (rest, _) = tag("target ").parse(s)?;
    // CR 601.2c: the continuous-modification verb must live in the SAME sentence
    // as this "target <noun>" subject. Bound the verb scan to before the first
    // sentence-ending period so a "gets/gains/has/loses" in a LATER sentence is
    // not pulled back onto this subject. Otherwise the second target of a
    // two-target DECLARATION — "Choose target creature you control and target
    // creature you don't control. The creature you control gets +1/+1 ..."
    // (Tail Swipe / Joust / Blizzard Brawl, #4751) — is mis-read as a
    // "target <noun> gets +1/+1" continuous clause and the declaration is split,
    // dropping the second target slot. The verb scan runs on the bounded
    // segment but the arm still returns `rest` (standard nom discipline; the
    // boolean caller ignores the remainder).
    let segment = match take_until::<_, _, OracleError<'_>>(". ").parse(rest) {
        Ok((_, seg)) => seg,
        Err(_) => rest,
    };
    let _ = alt((
        value((), (take_until(" gets "), tag(" gets "))),
        value((), (take_until(" gains "), tag(" gains "))),
        value((), (take_until(" has "), tag(" has "))),
        value((), (take_until(" loses "), tag(" loses "))),
    ))
    .parse(segment)?;
    Ok((rest, ()))
}

/// CR 601.2c + CR 115.6: a "[up to one] [other] target <noun phrase> gets +-N/+-M" or
/// "another target <noun phrase> gets +-N/+-M" conjunct opens its OWN target - each
/// instance of the word "target" is a separate announced choice, and "up to one"
/// admits zero - so it starts a new clause after a comma ("target creature gets
/// +3/+3, up to one other target creature gets +2/+2, and ...") or after a bare
/// " and " ("... and another target creature gets -2/-0"). The discriminator is a P/T
/// modifier right after this conjunct's " gets ": a noun-phrase continuation ("... and
/// another target creature") and a keyword conjunct ("... other target creature gains
/// flying") are left un-split. The search is bounded to THIS conjunct (up to the next
/// comma or period) so a later conjunct's or sentence's " gets " is never pulled back
/// onto this subject.
fn starts_targeted_pt_conjunct_lower(s: &str) -> OracleResult<'_, ()> {
    let (rest, _) = alt((
        value((), tag("another target ")),
        value(
            (),
            (
                opt(tag::<_, _, OracleError<'_>>("up to one ")),
                opt(tag::<_, _, OracleError<'_>>("other ")),
                tag("target "),
            ),
        ),
    ))
    .parse(s)?;
    let (_, segment) = take_till::<_, _, OracleError<'_>>(|c| c == ',' || c == '.').parse(rest)?;
    let _ = (
        take_until(" gets "),
        tag(" gets "),
        nom_primitives::parse_pt_modifier,
    )
        .parse(segment)?;
    Ok((rest, ()))
}

/// CR 102.2 + CR 119.3 + CR 121.1 + CR 608.2c: a second "each opponent"/"each
/// player"/"each other player" clause joined by a bare " and " is a fresh player-scoped clause start
/// (Slitherwisp "you draw a card and each opponent loses 1 life"; Curry Favor;
/// Disinformation Campaign; Bad Deal; Clockwork Fox). Without this arm the
/// conjunct is swallowed by the first effect and the player-scoped half is
/// dropped. The discriminator is a conjugated player-action verb immediately
/// after the "each opponent "/"each player "/"each other player " subject — a bare-noun continuation
/// (Goblin Chainwhirler's "... and each creature you control") has no such verb
/// and is left un-split, preserving the single DamageAll. This only detects a
/// fresh player-scoped clause; owner-relative "other" semantics are applied later
/// by effect-chain antecedent logic. Player-scope sibling of
/// `starts_target_continuous_clause_lower`.
fn starts_each_player_predicate_clause_lower(s: &str) -> OracleResult<'_, ()> {
    let (rest, _) = alt((
        tag("each opponent "),
        tag("each player "),
        tag("each other player "),
    ))
    .parse(s)?;
    value((), parse_conjugated_player_action_verb).parse(rest)
}

/// CR 121.1 + CR 119.3 + CR 701.9a + CR 701.17a + CR 701.21a + CR 701.13a +
/// CR 608.2c: the third-person-singular player-action verb axis shared by the
/// player-subject clause splitters (`starts_each_player_predicate_clause_lower`
/// and `starts_targeted_opponent_predicate_clause_lower`). Every verb is a
/// player-only action — drawing (CR 121.1), gaining/losing life (CR 119.3),
/// discarding (CR 701.9a), milling (CR 701.17a), sacrificing (CR 701.21a),
/// exiling (CR 701.13a) — so ending a bare-`" and "` conjunct with one of them is
/// unambiguous: a player-subject predicate, never a noun-phrase continuation.
fn parse_conjugated_player_action_verb(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag("loses "),
            tag("gains "),
            tag("draws "),
            tag("discards "),
            tag("mills "),
            tag("sacrifices "),
            tag("exiles "),
        )),
    )
    .parse(input)
}

/// CR 601.2c + CR 115.1 + CR 608.2c: a fresh `"target opponent <player-action>"` conjunct joined
/// by a bare `" and "` opens its OWN announced player target (each instance of
/// the word "target" is a distinct target — CR 601.2c) and is a complete
/// subject-predicate clause, never a noun-phrase continuation of the prior
/// conjunct. Tataru Taru: "you draw a card and target opponent may draw a
/// card."; Mindculling: "You draw two cards and target opponent discards two
/// cards."; Brink of Madness: "… sacrifice ~ and target opponent discards their
/// hand." Without this arm the conjunct is swallowed by the first effect and the
/// player-scoped half is dropped (Tataru/Mindculling) or mis-bound as a
/// controller-scoped sub-ability (Brink).
///
/// The predicate axis is the optional modal (`may draw`, `may sacrifice`, pinned
/// by `subject::parse_player_action_verb` to the corpus-proven may-axis verbs) or
/// a third-person player-action verb. A genuine noun-phrase continuation ("… and
/// target opponent") has no such predicate and is left un-split. Player-scope
/// sibling of `starts_target_continuous_clause_lower`.
fn starts_targeted_opponent_predicate_clause_lower(s: &str) -> OracleResult<'_, ()> {
    let (rest, _) = tag("target opponent ").parse(s)?;
    value(
        (),
        alt((
            value(
                (),
                preceded(tag("may "), super::subject::parse_player_action_verb),
            ),
            value((), parse_conjugated_player_action_verb),
        )),
    )
    .parse(rest)
}

/// CR 608.2c + CR 122.1: "remove <quantity> <type> counter[s] [from it]" as a
/// bare-`" and "` conjunct is an independent imperative instruction, not a
/// noun-phrase continuation of the prior conjunct. Amy Pond: "choose a suspended
/// card you own and remove that many time counters from it" — without this split
/// the counter-removal clause is swallowed and never reaches the RemoveCounter
/// dispatcher. The discriminator is a `counter` token within THIS conjunct's
/// segment (bounded at the next `" and "` boundary so a later unrelated
/// `counter`/`counter target` token can't trigger a false split), which keeps
/// non-counter `remove ` conjuncts ("remove it from combat" — Gustcloak) on the
/// un-split path. Mirrors the trailing `.or()` arms
/// (`starts_target_continuous_clause_lower`) rather than expanding the verb-prefix
/// `alt(...)` tuple, which is already at nom's arity limit.
fn starts_remove_counter_clause_lower(s: &str) -> OracleResult<'_, ()> {
    let (rest, _) = tag("remove ").parse(s)?;
    // Bound the counter-token search to THIS conjunct segment only, so a
    // "counter" token in a LATER conjunct ("remove it from combat and counter
    // target spell") cannot trigger a false split.
    let segment = match take_until::<_, _, OracleError<'_>>(" and ").parse(rest) {
        Ok((_, seg)) => seg,
        Err(_) => rest,
    };
    // Check on the bounded segment but return `rest` (not the truncated segment
    // remainder) as the remaining input — correct nom discipline.
    let _ = value((), (take_until("counter"), tag("counter"))).parse(segment)?;
    Ok((rest, ()))
}

/// CR 122.1 + CR 608.2c + CR 109.5: a bare "gets a/an/N <kind> counter[s]"
/// conjunct joined by " and " is an independent player-counter instruction whose
/// subject carries over from the prior conjunct — Vraska's Fall: "Each opponent
/// sacrifices a creature or planeswalker of their choice and gets a poison
/// counter." Without this split the counter clause stays glued to the sacrifice
/// as an unscoped `try_split_targeted_compound` sub-ability, so the carried
/// "each opponent" `player_scope` never reaches it and the counter is given to
/// the source's controller instead of each opponent. Splitting it off routes it
/// through the chunk loop's scope-carry (mirroring "... and loses 2 life").
///
/// The discriminator is the SAME classifier the lowerer uses:
/// `imperative::try_parse_player_counter` (CR 122.1b — poison/experience/rad/
/// ticket only; it rejects energy, which lowers to `GainEnergy`, and object/P-T
/// counters like `+1/+1`). Reusing it guarantees the split set can never diverge
/// from what the chunk parser accepts as `GivePlayerCounter`, so no object/energy
/// counter text is split into a chunk the parser would reject or misroute. The
/// segment is bounded to THIS conjunct (up to the next " and ") so a later
/// `counter` token can't false-trigger. Mirrors the trailing `.or()` arm
/// `starts_remove_counter_clause_lower`.
fn starts_gets_counter_clause_lower(s: &str) -> OracleResult<'_, ()> {
    // Bound to THIS conjunct (up to the next " and ").
    let segment = match take_until::<_, _, OracleError<'_>>(" and ").parse(s) {
        Ok((_, seg)) => seg,
        Err(_) => s,
    };
    // Drop a trailing sentence period so the classifier's "ends with
    // counter[s]" check matches a chunk-final clause ("… gets a poison counter.").
    let core = match terminated(
        take_until::<_, _, OracleError<'_>>("."),
        tag::<_, _, OracleError<'_>>("."),
    )
    .parse(segment)
    {
        Ok((_, c)) => c,
        Err(_) => segment,
    };
    if super::imperative::try_parse_player_counter(core).is_some() {
        Ok((s, ()))
    } else {
        nom::combinator::fail::<_, (), OracleError<'_>>().parse(s)
    }
}

/// CR 601.2c + CR 508.1d + CR 509.1c: A second `"[up to] <n> target <filter>"`
/// conjunct joined by a bare `" and "` opens its OWN target (each instance of
/// the word "target" is a distinct target — CR 601.2c) and applies its own
/// combat requirement — an attack/block compulsion ("attacks or blocks this
/// combat if able", CR 508.1d/509.1c) or a combat prohibition ("can't attack or
/// block"). Boros Battleshaper: "... up to one target creature attacks or blocks
/// this combat if able and up to one target creature can't attack or block this
/// combat." Without this arm the second conjunct is not recognized as a clause
/// start (its subject is a noun phrase, not an imperative verb), so it is
/// swallowed and only one combat half parses. The discriminator is a
/// combat-requirement predicate (attacks/blocks/can't attack/can't block) after
/// the `"[up to] <n> target <filter>"` subject — a genuine noun-phrase
/// continuation ("destroy up to one target creature and up to one target
/// artifact") has no such verb and is left un-split. The predicate search is
/// bounded to THIS conjunct's segment (up to the next `" and "`) so a combat
/// verb in a later conjunct cannot trigger a false split. Combat sibling of
/// `starts_target_continuous_clause_lower`.
fn starts_up_to_target_combat_clause_lower(s: &str) -> OracleResult<'_, ()> {
    // Subject accepts both the counted "[up to] <n> target <filter>" form and the
    // bare "target <filter>" form — CR 601.2c: every "target" opens its own
    // target, numbered or not. An unnumbered second conjunct ("… and target
    // creature can't block this combat") therefore splits identically to the
    // counted Boros shape; the combat-requirement predicate below stays the
    // discriminator, so a bare-`target` noun-phrase continuation with no combat
    // verb is still left un-split.
    let (rest, _) = alt((
        value(
            (),
            (
                opt(tag::<_, _, OracleError<'_>>("up to ")),
                nom_primitives::parse_number,
                tag(" target "),
            ),
        ),
        value((), tag::<_, _, OracleError<'_>>("target ")),
    ))
    .parse(s)?;
    // Bound the combat-predicate search to THIS conjunct segment only.
    let segment = match take_until::<_, _, OracleError<'_>>(" and ").parse(rest) {
        Ok((_, seg)) => seg,
        Err(_) => rest,
    };
    let _ = alt((
        value((), (take_until("can't attack"), tag("can't attack"))),
        value((), (take_until("can't block"), tag("can't block"))),
        value((), (take_until("attacks "), tag("attacks "))),
        value((), (take_until("blocks "), tag("blocks "))),
    ))
    .parse(segment)?;
    Ok((rest, ()))
}

/// CR 608.2c: The bare terminal "repeat this process" directive, anchored to the
/// end of its segment (an optional period, then end of input).
///
/// "This process" is a back-reference to the whole ability (Crooked Scales), so
/// the directive always stays a chain-level chunk: the bare-and splitter splits
/// it off, and the coin-outcome guard in `split_clause_sequence` never keeps it
/// inside an outcome body. The counted, "for <kind>" and "any number of times"
/// shapes do not match.
fn parse_terminal_repeat_process_directive(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        terminated(tag("repeat this process"), (opt(tag(".")), eof)),
    )
    .parse(input)
}

/// Inner implementation operating on pre-lowercased input.
fn starts_bare_and_clause_lower(s: &str) -> bool {
    // CR 118.14 + CR 609.4b: "<cast grant> and they may spend mana as though it
    // were mana of any color to cast that spell" (Curse of Hospitality) — the
    // mana rider joined without a comma is the same conjunct the comma path cuts
    // (`starts_mana_spend_rider_conjunct`); split it off so the chunk loop folds
    // it onto the grant.
    if (super::parse_mana_spend_rider, opt(tag(".")), eof)
        .parse(s)
        .is_ok()
    {
        return true;
    }
    // CR 613.1b + CR 110.2: "<player-subject> gains control of …" control-handoff
    // clause (Slicer, Hired Muscle: "untap it, goad it, and an opponent of your
    // choice gains control of it"). A player subject + "gains control of"
    // predicate is always a standalone subject-predicate clause, never a
    // noun-phrase continuation of the prior conjunct — split it off so it reaches
    // the GiveControl subject-rewrite path instead of being dropped.
    if starts_player_gains_control_clause(s) {
        return true;
    }
    // Split into multiple alt() groups chained with .or() for nom's tuple limit.
    let has_verb_prefix = alt((
        value((), tag::<_, _, OracleError<'_>>("add ")),
        value((), tag::<_, _, OracleError<'_>>("create ")),
        value((), tag("destroy ")),
        value((), tag("draw ")),
        value((), tag("discard ")),
        value((), tag("exile ")),
        value((), tag("gain control ")),
        value((), tag("have ")),
        value((), tag("manifest ")),
        value((), tag("mill ")),
        value((), tag("open ")),
        value((), tag("put ")),
        value((), tag("return ")),
        value((), tag("sacrifice ")),
        value((), tag("scry ")),
        value((), tag("search ")),
        shuffle_imperative_token,
        value((), tag("surveil ")),
        value((), tag("tap ")),
        value((), tag("untap ")),
        // CR 701.27 + CR 701.28: "transform"/"convert" are imperative game actions.
        // Primal Amulet: "remove those counters and transform it" must split here so
        // each clause reaches the effect dispatcher independently.
        value((), tag("transform ")),
    ))
    .or(value((), tag("cast ")))
    // CR 608.2c: "<instruction> and repeat this process" — split only the
    // terminal bare directive (anchored to the end of the segment) so
    // "... and repeat this process for first strike" and the counted / "any
    // number of times" shapes are not newly split.
    .or(parse_terminal_repeat_process_directive)
    .or(value((), tag("cloak ")))
    .or(value((), tag("convert ")))
    // CR 701.34a + CR 608.2c: "draw a card and proliferate" is two
    // independent instructions. `proliferate` is intransitive, so it has no
    // trailing space; keep it in the bare-and splitter instead of letting the
    // Draw parser swallow it as an ignored tail.
    .or(value((), tag("proliferate")))
    // CR 608.2c + CR 701.68a: Sinister Gnarlbark's draw and Blight are
    // distinct instructions. Confirm the number ends at a word boundary.
    .or(value(
        (),
        terminated(
            parse_fixed_blight,
            peek(alt((
                value((), multispace1),
                value((), one_of(".,;")),
                value((), eof),
            ))),
        ),
    ))
    // CR 701.47a + CR 608.2c: "you lose 1 life and amass Zombies 1"
    // (Dreadhorde Invasion — issue #5341) is two independent instructions.
    // Without this arm the LoseLife half greedily swallows the whole chunk and
    // the Amass conjunct is dropped, so the upkeep trigger only loses life.
    // Trailing space mirrors other transitive keyword actions (`create `,
    // `sacrifice `): amass always takes a subtype + count.
    .or(value((), tag("amass ")))
    // CR 701.20a (issue #516): "reveal " as an imperative clause starter so
    // chains like "choose land or nonland and reveal cards from the top of
    // your library ..." split at the bare " and " and each half reaches its
    // dispatcher (`try_parse_named_choice` for "choose ...", and
    // `try_parse_reveal_until` for "reveal cards ..."). Without this the
    // chunk stays as one clause and `try_parse_named_choice` rejects the
    // "land or nonland and reveal ..." remainder because the second label
    // exceeds the 2-word cap.
    .or(value((), tag("reveal ")))
    .or(value((), tag("returns ")))
    // CR 701.26b + CR 701.26a + CR 608.2c: third-person "untaps"/"taps"
    // conjugation. Control-handoff class: "the attacking player gains control
    // of ~ and untaps it" (Contested Game Ball) — the followup tap-state clause
    // must split as its own conjunct so it deconjugates ("untaps it" → "untap
    // it") and reaches the tap dispatcher. Mirrors the imperative `untap `/`tap
    // ` axis above, different conjugation; sits in the `.or()` chain because the
    // first `alt()` tuple is at nom's 21-arm limit.
    .or(value((), tag("untaps ")))
    .or(value((), tag("taps ")))
    // CR 122.1 + CR 608.2c: third-person "puts" conjugation. Oversimplify
    // class: "Each player creates a … token and puts a number of +1/+1
    // counters on it equal to …" — the subject ("Each player") iterates and
    // the followup must split as its own clause so the Token effect's
    // continuation absorber (`try_parse_put_counters_on_token_followup`)
    // sees the counter placement on its own and lowers it to a
    // `PutCounter { target: LastCreated }` continuation step. Mirrors the
    // imperative `put ` axis above — same verb, different conjugation. Sits
    // in the `.or()` chain rather than the first `alt()` tuple because the
    // tuple is already at nom's 21-arm limit; adding it inline would push the
    // cluster over and trip the `Choice<...>` trait-bound check at compile
    // time.
    .or(value((), tag("puts ")))
    // CR 701.3a + CR 608.2c: an attach whose attachment is the source (`~`
    // after self-reference normalization) or an Equipment anaphor is its own
    // instruction, never a noun-phrase continuation; "that Equipment" is Grip
    // of Phyresis's selected-object anaphor.
    .or(alt((
        value((), tag("attach ~ ")),
        value((), tag("attach this equipment ")),
        value((), tag("attach that equipment ")),
        value((), tag("attach an equipment that was attached ")),
    )))
    .or(alt((
        // CR 608.2c: Subject-prefixed verb patterns — "you [verb]" is always a clause start.
        value((), tag("you gain ")),
        value((), tag("you lose ")),
        value((), tag("you draw ")),
        value((), tag("you create ")),
        value((), tag("you mill ")),
        value((), tag("you scry ")),
        value((), tag("you put ")),
        value((), tag("you exile ")),
        value((), tag("you return ")),
        value((), tag("you sacrifice ")),
        value((), tag("you search ")),
        value((), tag("you surveil ")),
        value((), tag("you get ")),
        // CR 725.1: "There is no monarch in a game until an effect instructs a
        // player to become the monarch" — becoming the monarch is its own
        // instruction, never a noun-phrase continuation of the conjunct before
        // it. CR 608.2c: the controller follows the printed instructions "in
        // the order written", so a trailing "… and you become the monarch" is
        // the NEXT instruction and must reach the clause dispatcher on its own.
        //
        // Exactly two lines in the whole corpus contain " and you become " —
        // both were broken, in different ways:
        //   Heart-Shaped Herb: "…with three +1/+1 counters on it AND YOU BECOME
        //     THE MONARCH" — dropped SILENTLY (reported supported, zero gaps).
        //     It failed at TWO seams: the return-destination counter suffix in
        //     `strip_return_destination_ext_with_remainder` (lower.rs) used to
        //     truncate its remainder at the counter clause's START offset,
        //     discarding the tail before any guard could see it (that seam now
        //     CONSUMES the clause as a leading entry rider, so the tail
        //     survives), and this splitter had no arm to peel the tail into its
        //     own chunk once it did.
        //   Fall from Favor: "tap enchanted creature AND YOU BECOME THE
        //     MONARCH" — isolated by `try_split_targeted_compound` (mod.rs) but
        //     dispatched through `parse_imperative_effect`, which never tries
        //     the subject-predicate path for a bare "you" subject, so it
        //     surfaced as `Unimplemented { name: "you" }`.
        // Splitting at the chunk level runs BEFORE both of those seams, so this
        // one arm recovers both cards.
        //
        // The tag is the SUBJECT+VERB boundary, not the designation: "become"
        // is a registered `PREDICATE_VERBS` member (subject.rs) and
        // `build_become_clause` (subject.rs) is the single authority that
        // adjudicates WHICH become (monarch / life total / day-night / color /
        // animation). Matching "you become the monarch" here would put
        // card-specific knowledge in the sentence-chunking layer. Mirrors the
        // `it becomes ` arm below — same predicate, different subject. A
        // blanket "you <PREDICATE_VERB>" rule is NOT safe: " and you control"
        // (22 corpus lines) is a relative clause, never a clause start.
        value((), tag("you become ")),
        value((), tag("you may ")),
        // CR 614.1b + CR 603.7a: "Effects that use the word 'skip' are
        // replacement effects" — a skip is its own instruction, never a
        // continuation of the conjunct before it. Ivory Gargoyle / Molten
        // Firebird: "return it to the battlefield under its owner's control at
        // the beginning of the next end step AND YOU SKIP YOUR NEXT DRAW STEP";
        // Waterspout Elemental: "return all other creatures to their owners'
        // hands and you skip your next turn."
        //
        // Without this arm the bare-and splitter left the whole sentence as ONE
        // clause, which cost both halves at once: the skip tail was swallowed by
        // the leading imperative (the CR 614.1b replacement vanished), AND the
        // temporal phrase stopped being a suffix — so `strip_temporal_suffix`
        // (lower.rs), which only matches a temporal phrase at the END of the
        // clause, never fired and the delayed return collapsed into an immediate
        // one. Splitting here restores the temporal phrase to clause-final
        // position, so ONE arm recovers both behaviors.
        value((), tag("you skip ")),
        // CR 707.10c: "[subject] may copy this spell and may choose a new
        // target for that copy" — the Chain cycle joins the optional copy and
        // its retarget grant with "and". "may choose" begins a verb phrase,
        // never a noun-phrase continuation, so the split is safe; it lets the
        // retarget clause reach `parse_followup_continuation_ast` rather than
        // being silently dropped as a `copy <target>` remainder.
        value((), tag("may choose ")),
        value((), tag("its controller ")),
        value((), tag("their controller ")),
        // Sword trigger patterns
        value((), tag("you untap ")),
        value((), tag("that player ")),
    )))
    .or(alt((
        // CR 608.2k: "it [conjugated-verb]" is always subject + predicate, never a
        // noun phrase. "doesn't"/"can't"/"cannot" are restriction predicates; "gains"/
        // "gets"/"has" are continuous modification predicates. Safe to split because
        // a bare pronoun followed by a conjugated verb cannot be part of a noun phrase.
        value((), tag::<_, _, OracleError<'_>>("it doesn't ")),
        value((), tag("it doesn\u{2019}t ")),
        value((), tag("it can't ")),
        value((), tag("it can\u{2019}t ")),
        value((), tag("it cannot ")),
        value((), tag("~ can't ")),
        value((), tag("~ can\u{2019}t ")),
        value((), tag("~ cannot ")),
        value((), tag("this creature can't ")),
        value((), tag("this creature can\u{2019}t ")),
        value((), tag("this creature cannot ")),
        value((), tag("it gains ")),
        value((), tag("it gets ")),
        value((), tag("it has ")),
        value((), tag("it loses ")),
        // CR 105.3 + CR 205.1a + CR 613.1d/e: "it becomes <descriptor>" is always
        // a subject (anaphor) + animation predicate, never a noun-phrase
        // continuation. Possessed Goat: "Put three +1/+1 counters on this creature
        // and it becomes a black Demon in addition to its other colors and types"
        // — without this split the conjunct is fed to the imperative-only path,
        // where it fails closed to an unimplemented effect named "it". Splitting
        // routes it through `parse_clause_ast` → `try_parse_subject_become_clause`,
        // where "it" resolves to the anaphoric/self subject and
        // `build_become_clause` produces the additive color/type modifications.
        value((), tag("it becomes ")),
        // CR 205.1a + CR 205.1b + CR 613.1d: the copula form "it's <descriptor>"
        // ("it's" = "it is") is always a subject (anaphor) + animation/type
        // predicate, never a noun-phrase continuation. Brilliance Unleashed:
        // "Otherwise, return it to the battlefield and it's a 3/3 Robot artifact
        // creature with flying" — without this split the conjunct is fed to the
        // imperative-only path and fails closed to an Unimplemented effect named
        // "it's". Splitting routes it through `parse_clause_ast` →
        // `try_parse_subject_clause` → the contracted "it's a …" handler, which
        // emits the animation (non-additive) or AddType/AddSubtype (additive)
        // modifications on the referenced (ParentTarget) permanent. The
        // straight-apostrophe and typographic-apostrophe forms are leaf variants
        // of the same contraction (CLAUDE.md "don't nest leaf variants").
        value((), alt((tag("it's "), tag("it’s ")))),
        value((), tag("this creature gets ")),
        value((), tag("~ gets ")),
    )))
    // CR 104.2b + CR 104.3e + CR 119.7 + CR 119.8: Plural-player subject +
    // restriction predicate. Everybody Lives! prints "Players can't lose life
    // this turn and players can't lose the game or win the game this turn.";
    // Angel's Grace prints "You can't lose the game this turn and your
    // opponents can't win the game this turn." (same conjunct in Celestine
    // Reef's chaos trigger and Courageous Resolve's fateful-hour list) — the
    // conjunction must split so each half parses as its own
    // subject + predicate clause
    // (`try_parse_subject_restriction_clause` → `parse_restriction_modes`).
    // Safe to split: a plural-player subject followed by "can't"/"cannot" can
    // only begin a subject-predicate clause, never a noun-phrase continuation.
    // The subject axis is composed with the negation axis rather than
    // enumerated per permutation (CLAUDE.md "compose, don't enumerate
    // permutations").
    //
    // Class boundary — the subject axis is deliberately closed over the two
    // forms printed cards actually feed to THIS bare-and boundary ("players",
    // "your opponents"; AtomicCards survey of `and <player-subject> can't`).
    // Sibling player-subject forms are excluded, each for cause:
    // - "opponents can't" (bare, The Bird Champion) and the static-line
    //   compounds (Platinum Angel, Abyssal Persecutor, Herald of Eternal
    //   Dawn, Cloudsteel Kirin's granted ability) never reach this splitter:
    //   whole-line "can't win/lose" statics are owned by the
    //   `is_cant_win_lose_compound` seam (`oracle.rs` B20), which splits at
    //   " and " before effect-sequence chunking.
    // - "your opponent can't" (singular) appears only inside reminder text
    //   (Adventurer Beguiler), which is stripped before parsing.
    // - "each opponent can't" / "an opponent can't" / "their opponents
    //   can't" appear in no printed Oracle text as a bare-and conjunct;
    //   admitting them here would be speculative grammar with no card able
    //   to exercise the lowering. Widen this axis only with a real card AND
    //   a verified `parse_subject_application` lowering for the new subject.
    .or(preceded(
        alt((
            tag::<_, _, OracleError<'_>>("players "),
            tag("your opponents "),
        )),
        value(
            (),
            alt((tag("can't "), tag("can\u{2019}t "), tag("cannot "))),
        ),
    ))
    // CR 109.3 + CR 201.4b + CR 608.2k: gendered pronouns ("he"/"she") used as an
    // Oracle-text subject refer to the card itself (Machine Man, Model X-51:
    // "... put a +1/+1 counter on ~ and he gains flying until end of turn";
    // Themberchaud: "... and he gains flying ..."). A bare gendered pronoun
    // followed by a conjugated continuous/restriction verb is unambiguously a
    // subject-predicate clause start — the same guarantee as the "it <verb>" arms
    // above — so split it here. Without the split the conjunct is fed to the
    // imperative-only `parse_imperative_effect`, which has no subject-predicate
    // path and fails it closed to an unimplemented effect named for the pronoun.
    // Splitting routes it through `parse_clause_ast`, where
    // `parse_subject_application` maps "he"/"she" to `SelfRef`
    // (subject.rs `matches!(lower, "he" | "she")`). The pronoun axis is composed
    // with the verb axis rather than enumerated per permutation (CLAUDE.md
    // "compose, don't enumerate permutations"); the verb set mirrors the "it "
    // continuous ("gains"/"gets"/"has"/"loses") and restriction ("doesn't"/"can't"/
    // "cannot") arms above.
    .or(preceded(
        alt((tag::<_, _, OracleError<'_>>("he "), tag("she "))),
        value(
            (),
            alt((
                tag("gains "),
                tag("gets "),
                tag("has "),
                tag("loses "),
                tag("doesn't "),
                tag("doesn\u{2019}t "),
                tag("can't "),
                tag("can\u{2019}t "),
                tag("cannot "),
            )),
        ),
    ))
    // Self-ref subject (it / this creature / ~) + a conjugated predicate that
    // the subject-clause path owns. The subject axis is composed once with the
    // predicate axis, not enumerated per permutation. A self-ref pronoun/phrase
    // followed by one of these predicates is always a subject-predicate clause
    // start, never a noun-phrase continuation.
    //
    // - CR 701.63: "endures N" ("you lose 1 life and this creature endures 1"
    //   — Sinkhole Surveyor).
    // - CR 510.1a: "assigns no combat damage [this turn]" (Goblin Vandal:
    //   "destroy target artifact defending player controls and this creature
    //   assigns no combat damage this turn"; Rysorian Badger: "you gain 1 life
    //   for each card exiled this way and this creature assigns no combat
    //   damage this turn"). Without this split the conjunct stays glued to the
    //   leading imperative, whose trailing-duration strip steals "this turn"
    //   and whose imperative-only fallback has no subject-predicate path, so
    //   the rider is lost (Vandal: `Unimplemented`; Badger: silently dropped,
    //   the card reported as supported). Splitting routes it through
    //   `parse_clause_ast` to the `assigns no combat damage` subject clause
    //   (subject.rs).
    .or(preceded(
        alt((
            tag::<_, _, OracleError<'_>>("it "),
            tag("this creature "),
            tag("~ "),
        )),
        value((), alt((tag("endures "), tag("assigns no combat damage")))),
    ))
    .or(alt((
        // CR 608.2c: Anaphoric back-reference subject + continuous-modification
        // predicate. The subject phrases ("those creatures" / "that creature" /
        // "those permanents" / "that permanent") reference the targets or
        // affected objects established by a prior conjunct in the same chain —
        // e.g. Nalia de'Arnise's "put a +1/+1 counter on each creature you
        // control and those creatures gain deathtouch until end of turn".
        // Without this split, the compound stays as one chunk;
        // `try_split_targeted_compound` bisects it and feeds the conjunct to
        // the imperative-only `parse_imperative_effect`, which has no
        // subject-predicate path and emits `Effect::Unimplemented { name:
        // "those", ... }`. Splitting here routes the conjunct through
        // `parse_clause_ast` → `try_parse_subject_continuous_clause` so the
        // keyword grant and its duration land on the sub-clause. Verb agreement
        // pairs each subject number with its matching continuous predicate:
        // "gain"/"have"/"lose" are the plural-subject stems, "gains"/"has"/
        // "loses" are the singular conjugations. Safe to split: an anaphoric
        // noun phrase followed by a conjugated continuous-modification verb
        // cannot be a continuation noun phrase.
        // Plural anaphoric subjects: "those {creatures,permanents,tokens}" +
        // plural-stem continuous verb. Nested-prefix form (CLAUDE.md "Nest
        // nom combinators by prefix dispatch") so subject ∈ {3 phrases} and
        // verb ∈ {gain,get,have,lose} compose without enumerating all 12
        // tuples, and the overall `alt(...)` arity stays
        // under nom's 21-tuple limit. The first inner `tag` binds the error
        // type for the rest of the tree.
        //
        // CR 608.2c + CR 611.2c: The bare pronoun "they" back-references the
        // objects established by a prior conjunct in the same chain — e.g.
        // Unbreakable Formation's "put a +1/+1 counter on each of those
        // creatures and they gain vigilance until end of turn", Overseer of
        // Vault 76's "put a +1/+1 counter on each creature you control and they
        // gain vigilance until end of turn". Without this split the compound
        // stays one chunk; `try_split_targeted_compound` then bisects it and
        // feeds the conjunct to the imperative-only `parse_imperative_effect`,
        // which has no subject-predicate path and emits an Unimplemented effect
        // named "they". Splitting here routes the conjunct through
        // `parse_clause_ast` → `try_parse_subject_continuous_clause`, where
        // "they" resolves to `ParentTarget` (CR 608.2c) and the comma-and
        // keyword list ("vigilance, indestructible, and haste") lowers to one
        // `AddKeyword` per keyword with the grant's duration (CR 611.2c). Safe
        // to split: a plural anaphoric subject followed by a conjugated
        // continuous-modification verb cannot be a continuation noun phrase.
        value(
            (),
            (
                alt((
                    tag::<_, _, OracleError<'_>>("those creatures "),
                    tag("those permanents "),
                    tag("those tokens "),
                )),
                alt((tag("gain "), tag("get "), tag("have "), tag("lose "))),
            ),
        ),
        value((), starts_they_continuous_clause_lower),
        // Singular anaphoric subjects: "that {creature,land,permanent,token}" +
        // singular-conjugation continuous verb (gains/gets/has/loses).
        // Single-token grants ("create one X token, that token gains haste")
        // are rarer than the plural form but real, so all three subject
        // nouns are paired with the singular verb set.
        value(
            (),
            (
                alt((
                    tag("that creature "),
                    tag("that land "),
                    tag("that permanent "),
                    tag("that token "),
                )),
                alt((tag("gains "), tag("gets "), tag("has "), tag("loses "))),
            ),
        ),
        // CR 602.5 + CR 603.2a + CR 608.2c: Possessive-anaphor activation
        // prohibition conjunct — "[X gets -3/-0] and its activated abilities
        // can't be activated" (Dovin Baan). The possessive subject axis ("its"/
        // "their"/"that creature's"/"that permanent's") is composed with the
        // fixed predicate so the split routes the conjunct through
        // `parse_clause_ast` → `try_parse_subject_restriction_clause`. Safe to
        // split: a possessive subject followed by "activated abilities can't be
        // activated" is always a subject-predicate restriction clause, never a
        // noun-phrase continuation of the prior conjunct.
        value(
            (),
            (
                alt((
                    tag("its "),
                    tag("their "),
                    tag("that creature's "),
                    tag("that creature\u{2019}s "),
                    tag("that permanent's "),
                    tag("that permanent\u{2019}s "),
                )),
                // CR 605.1a: dual-apostrophe predicate via the shared authority.
                crate::parser::oracle_static::parse_activated_abilities_cant_be_activated,
            ),
        ),
    )))
    // CR 601.2c + CR 611.2c: a fresh "target <noun> gets/gains/has/loses ..."
    // conjunct opens its own target and continuous modification (Skulduggery).
    // Wired as a trailing `.or()` arm (mirroring the
    // `starts_they_continuous_clause_lower` helper) rather than a new tuple
    // element so the enclosing `alt(...)` cluster stays under nom's 21-arm limit.
    .or(value((), starts_target_continuous_clause_lower))
    // CR 601.2c + CR 115.6: a "[up to one] [other] target <noun> gets +-N/+-M" or
    // "another target <noun> gets +-N/+-M" conjunct opens its OWN announced target,
    // so a bare " and " before it starts a fresh clause (Rookie Mistake, Arm the
    // Cathars' ", and" join). Trailing `.or()` arm for the same arity reason.
    .or(value((), starts_targeted_pt_conjunct_lower))
    // CR 102.2 + CR 119.3 + CR 121.1 + CR 608.2c: a fresh "each opponent"/"each
    // player" conjunct + conjugated player-action verb is a player-scoped clause
    // start (Slitherwisp, Curry Favor, Disinformation Campaign, Bad Deal,
    // Clockwork Fox). Trailing `.or()` arm (mirroring
    // `starts_target_continuous_clause_lower`) so the `alt(...)` cluster stays
    // under nom's 21-arm limit.
    .or(value((), starts_each_player_predicate_clause_lower))
    // CR 601.2c + CR 115.1 + CR 608.2c: a fresh "target opponent <player-action>"
    // conjunct (optional "may draw …" or a conjugated player-action verb) opens
    // its OWN announced player target (Tataru Taru, Mindculling, Brink of
    // Madness). Trailing `.or()` arm (mirroring
    // `starts_target_continuous_clause_lower`) so the `alt(...)` cluster stays
    // under nom's 21-arm limit.
    .or(value((), starts_targeted_opponent_predicate_clause_lower))
    // CR 608.2c + CR 122.1: a bare "remove <quantity> <type> counter[s] …"
    // conjunct is an independent counter-removal instruction (Amy Pond). Trailing
    // `.or()` arm (mirroring `starts_target_continuous_clause_lower`) so the
    // verb-prefix `alt(...)` cluster stays under nom's 21-arm limit.
    .or(value((), starts_remove_counter_clause_lower))
    // CR 122.1 + CR 109.5: a bare "gets a/an/N <kind> counter[s]" conjunct is a
    // carried-subject player-counter clause (Vraska's Fall). Trailing `.or()` arm
    // mirroring `starts_remove_counter_clause_lower`.
    .or(value((), starts_gets_counter_clause_lower))
    // CR 205.1a + CR 613.1d + CR 702.171b: a bare "becomes <descriptor>"
    // conjunct joined by " and " is a second animation/designation predicate whose
    // subject is carried over (anaphorically) from the prior conjunct — the same
    // demonstrative subject the first "becomes" clause used. Alacrian Armory:
    // "that permanent becomes saddled if it's a Mount and becomes an artifact
    // creature if it's a Vehicle" — without this split the compound stays one
    // chunk, the trailing-conditional peel only catches the LAST "if it's a …"
    // gate, and the residual fails closed to an Unimplemented effect named
    // "become". Splitting routes the second conjunct through `parse_clause_ast` →
    // `try_parse_subject_become_clause`, where the empty (carried-over) subject
    // resolves to the parent target and each conjunct's "if it's a <type>" gate
    // parses exactly as the standalone "[subject] becomes <descriptor> if it's a
    // <type>" clause does. A bare conjugated "becomes" (or imperative "become") is
    // always a verb predicate, never a noun-phrase continuation, so the split is
    // safe. Reuses the shared `parse_become_verb` combinator. Mirrors the anaphoric
    // "it becomes " arm above for the subject-carried form.
    .or(parse_become_verb)
    // CR 608.2c + CR 400.7i: "may play <card-anaphor>" / "may cast
    // <card-anaphor>" — a bare optional play/cast grant whose subject was
    // established by the prior conjunct (Lightstall Inquisitor: "each opponent
    // exiles a card from their hand and may play that card for as long as it
    // remains exiled"). "may play"/"may cast" always begins a verb phrase,
    // never a noun-phrase continuation of the prior conjunct, so the split
    // routes the conjunct to the per-grantee play-from-exile grant parser
    // (`try_parse_per_grantee_play_grant`). The "you may " subject-led form is
    // already covered by the `you may ` arm above; this arm catches the
    // subject-elided form after a player-scoped exile.
    .or(alt((
        value((), tag::<_, _, OracleError<'_>>("may play ")),
        value((), tag("may cast ")),
    )))
    // CR 601.2c + CR 508.1d/509.1c: a fresh "[up to] <n> target <filter>"
    // conjunct + combat-requirement predicate opens its own target and combat
    // compulsion/prohibition (Boros Battleshaper). Trailing `.or()` arm
    // (mirroring `starts_target_continuous_clause_lower`) so the `alt(...)`
    // cluster stays under nom's 21-arm limit.
    .or(value((), starts_up_to_target_combat_clause_lower))
    .parse(s)
    .is_ok();
    if has_verb_prefix {
        return true;
    }
    // "gain N <noun>" / "lose N <noun>" — imperative with numeric/X argument
    // (e.g., "gain 3 life", "lose 2 life") is a clause start. Bare "gain
    // <keyword>" / "gain a <keyword>" is a continuous-modification rider on
    // the previous pump clause and must NOT split (Heron's Grace, Sorin
    // Solemn Visitor, Soul of Theros, Jeskai Charm, ~14 cards). Discriminator:
    // the token after the verb must be a count expression (digits or "X"
    // followed by a word boundary), not a keyword name.
    if let Ok((rest, _)) = alt((tag::<_, _, OracleError<'_>>("gain "), tag("lose "))).parse(s) {
        // Reject conjugated "gains"/"loses" (handled separately above).
        let conjugated = tag::<_, _, OracleError<'_>>("gains ").parse(s).is_ok()
            || tag::<_, _, OracleError<'_>>("loses ").parse(s).is_ok();
        if !conjugated && next_token_is_count(rest) {
            return true;
        }
    }
    // CR 119.3 + CR 121.1 + CR 608.2c: Conjugated third-person-singular player
    // action verb + count argument. When the prior conjunct established a
    // targeted player subject ("Target player draws X cards and loses X life"
    // — Pact of the Serpent; "Target player draws a card and loses 1 life" —
    // Shadrix Silverquill mode), the second conjunct's verb appears in the
    // singular conjugation with the player subject elided. The verb axis is
    // restricted to player-only actions: "draws N cards" (CR 121.1), "loses
    // N life" (CR 119.3), "gains N life" (CR 119.3). These verbs never apply
    // to non-player subjects in Magic — life is a player-only attribute (CR
    // 119) and drawing is a player-only action (CR 121) — so the split is
    // safe regardless of prior subject. The count+noun discriminator keeps
    // conjugated continuous-modifier forms ("gains flying", "loses all
    // abilities") on the un-split path: those are never followed by a player
    // action count such as "a card" or "1 life". Sibling-clause X-binding
    // (`compute_sentence_where_x`) and player-subject inheritance
    // (`CarriedPlayerSubject`) handle the rest once both chunks
    // reach the chain loop.
    if let Ok((rest, _)) = alt((
        tag::<_, _, OracleError<'_>>("draws "),
        tag("loses "),
        tag("gains "),
    ))
    .parse(s)
    {
        if next_token_is_player_action_count(rest) {
            return true;
        }
    }
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("get ").parse(s) {
        let rest = rest.trim_start();
        if alt((
            value((), tag::<_, _, OracleError<'_>>("{e}")),
            value((), (nom_primitives::parse_number, multispace1, tag("{e}"))),
            value((), (tag("x"), multispace1, tag("{e}"))),
        ))
        .parse(rest)
        .is_ok()
        {
            return true;
        }
    }
    starts_with_damage_clause(s)
}

/// CR 508.1d / CR 509.1c: For a bare-`" and "` boundary, decide whether the
/// conjunction is "<subj> gain(s) <keyword> until end of turn **and** <combat
/// requirement> ... if able". Returns `Some(prepend)` — the subject text to
/// seed conjunct 2 with — only when BOTH halves match:
///
/// - `before_and` is a continuous clause (contains a gain/get predicate), and
/// - `remainder_trimmed` is a recognized standalone combat requirement
///   ("attack(s) ... if able" / "must be blocked ..." / "can block ...").
///
/// The prepend keeps conjunct 2's `affected` correct: for a *targeted* subject
/// ("target creature ...") it returns the anaphor `"it "` so the chunk loop's
/// unconditional-anaphor rewrite collapses conjunct 2's outer target to
/// `ParentTarget` (one shared target, not a second slot). For a non-targeted
/// set-scoped subject ("all Revelers ...") it returns the literal subject text
/// so `inject_subject_target` threads the typed filter onto conjunct 2.
///
/// Anchor-start case: when `before_and` itself BEGINS with the gain/get verb at
/// offset 0 (the subject was already lifted by an enclosing compound-subject
/// distribution, e.g. Gogo's "~ and that creature each get +2/+0 and gain haste
/// ... and attack this turn if able"), there is no subject to thread — return
/// `Some("")` so the conjunct splits with no prepend.
/// CR 701.13 + CR 608.2c: verb-gapping in a conjoined exile cost — "exile a
/// Human you control **and** an artifact you control" elides the second
/// "exile". The two conjuncts name *distinct* objects (a Human and an artifact),
/// so they lower to two separate `ChangeZone(Exile)` effects, not one `And`
/// filter. The bare-`and` recognizer never matches a noun-phrase continuation
/// (correctly — it must not over-split "target creature and all other
/// creatures"), so we restore the elided verb here: when conjunct 1 begins with
/// `"exile "` and conjunct 2 is a bare article-led object phrase, return
/// `"exile "` to prepend so the second conjunct reaches the exile parser as its
/// own clause (Fugitive of the Judoon III).
///
/// Tightly gated so it never fires on a genuine single-object continuation: the
/// remainder must be `a/an <phrase>` AND must parse to a concrete typed filter
/// with no unparsed remainder (other than an optional possessive tail).
fn exile_conjunct_prepend(before_lower: &str, remainder_trimmed: &str) -> Option<String> {
    // Conjunct 1 must contain the elided exile verb (the chunk may begin with an
    // optional "you may " frame: "You may exile a Human you control and …").
    if !nom_primitives::scan_contains(before_lower, "exile ") {
        return None;
    }
    let remainder_lower = remainder_trimmed.to_ascii_lowercase();
    // Conjunct 2 must be an article-led noun phrase (never a verb-headed clause —
    // those are already handled by `starts_bare_and_clause`).
    if alt((
        tag::<_, _, OracleError<'_>>("a "),
        tag::<_, _, OracleError<'_>>("an "),
    ))
    .parse(remainder_lower.as_str())
    .is_err()
    {
        return None;
    }
    // Isolate the object phrase: it ends at the first sentence/clause boundary
    // (". If you do, …" continuation, or a comma). Bounding the slice prevents
    // the trailing continuation from defeating the "no stray remainder" check.
    // allow-noncombinator: structural clause-boundary scan (locate the sentence/comma terminator), not parsing dispatch.
    let phrase_end = remainder_trimmed
        .find(['.', ','])
        .unwrap_or(remainder_trimmed.len());
    let phrase = remainder_trimmed[..phrase_end].trim();
    // The phrase must parse to a concrete typed object filter with no stray
    // remainder — this rejects open-ended continuations ("... and an opponent
    // gains control of it") and incomplete noun phrases.
    let (filter, rem) = parse_target(phrase);
    if !rem.trim().is_empty() || matches!(filter, TargetFilter::Any) {
        return None;
    }
    Some("exile ".to_string())
}

/// What a mana-gated conjunct's elided head hands out, which fixes the noun the
/// conjunct's amount must be followed by.
#[derive(Clone, Copy)]
enum ElidedHeadNoun {
    /// CR 120.2b: "<source> deals A damage to X".
    Damage,
    /// CR 119.3: "<player> gains/loses A life".
    Life,
}

fn parse_elided_head_verb(input: &str) -> OracleResult<'_, ElidedHeadNoun> {
    alt((
        value(ElidedHeadNoun::Damage, tag("deals ")),
        value(
            ElidedHeadNoun::Life,
            alt((tag("gains "), tag("gain "), tag("loses "), tag("lose "))),
        ),
    ))
    .parse(input)
}

/// CR 601.2h + CR 608.2c: "<subject> <verb> A <noun> if {C1} was spent to cast
/// this spell and B <noun> if {C2} was spent to cast this spell" — the second
/// conjunct is a bare "<amount> <noun> …" tail that elides the "<subject> <verb>"
/// head ("~ deals", "you gain") and carries its own mana-spent condition. Returns
/// the head (through the verb) to prepend so the conjunct reaches its parser as
/// its own gated clause. Requires both halves to carry a mana-spent condition
/// within their own sentence, so an ungated multi-target damage chain keeps its
/// own handling.
fn mana_spent_amount_conjunct_prepend(before_and: &str, remainder_trimmed: &str) -> Option<String> {
    let before_lower = before_and.to_ascii_lowercase();
    let remainder_lower = remainder_trimmed.to_ascii_lowercase();
    let remainder_sentence = before_sentence_boundary(&remainder_lower);
    if !nom_primitives::scan_contains(&before_lower, MANA_SPENT_TO_CAST)
        || !nom_primitives::scan_contains(remainder_sentence, MANA_SPENT_TO_CAST)
    {
        return None;
    }
    let (_, noun, after_head) =
        nom_primitives::scan_preceded(&before_lower, parse_elided_head_verb)?;
    let amount_matches = match noun {
        ElidedHeadNoun::Damage => starts_with_damage_amount_continuation(remainder_sentence),
        ElidedHeadNoun::Life => parse_count_expr(remainder_sentence)
            .ok()?
            .is_some_and(|(_, rest)| tag::<_, _, OracleError<'_>>("life").parse(rest).is_ok()),
    };
    if !amount_matches {
        return None;
    }
    Some(before_and[..before_lower.len() - after_head.len()].to_string())
}

fn combat_requirement_conjunct_prepend(
    before_and: &str,
    remainder_trimmed: &str,
) -> Option<String> {
    let remainder_lower = remainder_trimmed.to_ascii_lowercase();
    let cant_be_blocked_restriction =
        super::subject::is_cant_be_blocked_restriction_predicate(&remainder_lower);
    if !super::imperative::is_standalone_combat_requirement(&remainder_lower)
        && !super::subject::is_can_block_extra_predicate(&remainder_lower)
        && !super::subject::is_can_attack_despite_defender_predicate(&remainder_lower)
        && !(cant_be_blocked_restriction
            && cant_be_blocked_restriction_needs_subject_reattach(&remainder_lower))
    {
        return None;
    }
    continuous_grant_subject_prepend(before_and)
}

/// CR 502.3 + CR 611.2a: "<subj> gains <keyword> until end of turn and doesn't
/// untap during [its controller's | your] next untap step" (Homarid Warrior).
/// Like the combat-requirement case, the trailing "doesn't untap …" conjunct
/// is a restriction predicate that is NOT verb-headed by any entry in
/// `starts_bare_and_clause`, so the bare-and logic never splits it; left
/// unified, the keyword grant's mid-clause "until end of turn" is hidden from
/// the suffix-only `strip_trailing_duration` and the grant lowers to
/// `duration: None` (granted permanently, wrong). Split here and prepend
/// conjunct 1's subject so the restriction reaches `build_restriction_clause`
/// with the correct `affected`. Gated on the typed "next untap step" restriction
/// phrase only, so multi-keyword lists ("gains flying and haste …") stay on the
/// untouched single-clause path.
fn untap_restriction_conjunct_prepend(before_and: &str, remainder_trimmed: &str) -> Option<String> {
    let remainder_lower = remainder_trimmed.to_ascii_lowercase();
    let is_doesnt_untap = (nom_primitives::scan_contains(&remainder_lower, "doesn't untap")
        || nom_primitives::scan_contains(&remainder_lower, "does not untap"))
        && nom_primitives::scan_contains(&remainder_lower, "next untap step");
    if !is_doesnt_untap {
        return None;
    }
    continuous_grant_subject_prepend(before_and)
}

/// Shared subject-reattach for a continuous "gain(s)/get(s)" conjunct-1: returns
/// the subject text (with a trailing space) to prepend onto conjunct-2 so it
/// parses as its own subject-predicate clause. `""` when the subject was already
/// lifted (verb at offset 0); `"it "` for a targeted subject (anaphor); the
/// literal subject otherwise. `None` when conjunct-1 is not a continuous grant.
fn continuous_grant_subject_prepend(before_and: &str) -> Option<String> {
    let before_lower = before_and.to_ascii_lowercase();
    // CR 508.1d / CR 509.1c: chunk begins with the gain/get verb at offset 0
    // (subject already lifted by the enclosing compound-subject distribution);
    // emit an empty subject so the trailing conjunct splits.
    // This anchor-start check has PRIORITY over the interior `take_until` arms
    // below — those scan for the FIRST " gain"/" get" in the chunk, which would
    // spuriously bind an interior verb (e.g. "get +2/+0 and gain haste ..." has
    // " gain" mid-string) and return a bogus non-empty subject. A verb at
    // offset 0 unambiguously means the subject was already lifted.
    let anchor_start = {
        let r: nom::IResult<&str, &str, OracleError<'_>> =
            alt((tag("gain "), tag("gains "), tag("get "), tag("gets ")))
                .parse(before_lower.as_str());
        r.is_ok()
    };
    if anchor_start {
        return Some(String::new());
    }
    // Conjunct 1 must be a continuous predicate: locate the gain/get verb.
    let subject_text = take_until::<_, _, OracleError<'_>>(" gain")
        .parse(before_lower.as_str())
        .ok()
        .and_then(|(after, before_verb)| {
            // Confirm a real " gain " / " gains " verb boundary.
            alt((tag::<_, _, OracleError<'_>>(" gains "), tag(" gain ")))
                .parse(after)
                .ok()?;
            // Map the verb position back onto the original-case slice and keep
            // only the local sentence's subject.
            let subject = local_subject_before_continuous_verb(before_and, before_verb.len())?;
            (!subject.is_empty()).then_some(subject)
        })
        .or_else(|| {
            take_until::<_, _, OracleError<'_>>(" get")
                .parse(before_lower.as_str())
                .ok()
                .and_then(|(after, before_verb)| {
                    // Confirm a real " get " / " gets " verb boundary.
                    alt((tag::<_, _, OracleError<'_>>(" gets "), tag(" get ")))
                        .parse(after)
                        .ok()?;
                    // Map the verb position back onto the original-case slice
                    // and keep only the local sentence's subject.
                    let subject =
                        local_subject_before_continuous_verb(before_and, before_verb.len())?;
                    (!subject.is_empty()).then_some(subject)
                })
        })?;
    // Targeted subject → anaphor; non-targeted set subject → literal subject.
    let subject_lower = subject_text.to_ascii_lowercase();
    let targeted = alt((
        value((), tag::<_, _, OracleError<'_>>("another target ")),
        value((), tag("target ")),
    ))
    .parse(subject_lower.as_str())
    .is_ok();
    if targeted {
        Some("it ".to_string())
    } else {
        Some(format!("{subject_text} "))
    }
}

fn cant_be_blocked_restriction_needs_subject_reattach(remainder_lower: &str) -> bool {
    // Plain inline evasion grants are owned by `parse_continuous_modifications`
    // and must stay in one static definition. The where-suffixed form needs a
    // split so the first conjunct's duration is not hidden behind the trailing
    // variable definition.
    nom_primitives::scan_contains(remainder_lower, "where ")
}

fn local_subject_before_continuous_verb(before_and: &str, before_verb_len: usize) -> Option<&str> {
    let mut subject = before_and[..before_verb_len].trim();
    let mut remaining = subject;
    while let Ok((after_sentence, _)) = terminated(
        take_until::<_, _, OracleError<'_>>(". "),
        tag::<_, _, OracleError<'_>>(". "),
    )
    .parse(remaining)
    {
        subject = after_sentence.trim();
        remaining = subject;
    }
    (!subject.is_empty()).then_some(subject)
}

/// CR 121.1 / CR 119.1: Returns true when the token immediately following a
/// `gain `/`lose ` prefix is a count expression — i.e. digits, or `X`/`x`
/// terminated by a non-alphanumeric boundary so we don't false-match "x" inside
/// "x-cost" (only `X ` / `X,` / `X.` / end-of-string). Distinguishes imperative
/// "gain 3 life" / "lose X life" from continuous-modification "gain lifelink".
fn next_token_is_count(s: &str) -> bool {
    let trimmed = s.trim_start();
    // CR 107.1a + CR 121.1 + CR 119.3: a fraction-led amount ("half their life")
    // is a valid player-action count head; the divisor word is the split
    // discriminator. `parse_fraction_divisor` matches only half/third/tenth
    // (with trailing space), never keyword grants ("flying"/"all abilities").
    if crate::parser::oracle_nom::quantity::parse_fraction_divisor(trimmed).is_ok() {
        return true;
    }
    let first_char = match trimmed.chars().next() {
        Some(c) => c,
        None => return false,
    };
    if first_char.is_ascii_digit() {
        return true;
    }
    if first_char == 'x' || first_char == 'X' {
        let after = &trimmed[first_char.len_utf8()..];
        let next = after.chars().next();
        return next.map(|c| !c.is_alphanumeric()).unwrap_or(true);
    }
    false
}

/// CR 121.1 / CR 119.3: Returns true when a conjugated player-action verb is
/// followed by a count plus the matching player-action noun (`card(s)` or
/// `life`). Unlike the imperative `gain`/`lose` heuristic above, this accepts
/// article counts ("draws a card") without false-splitting continuous keyword
/// grants such as "gains flying" or "loses all abilities".
fn next_token_is_player_action_count(s: &str) -> bool {
    let trimmed = s.trim_start();
    // CR 107.1a + CR 121.1 + CR 119.3: a fraction-led amount ("half their life")
    // is a valid player-action count head; the divisor word is the split
    // discriminator. `parse_fraction_divisor` matches only half/third/tenth
    // (with trailing space), never keyword grants ("flying"/"all abilities").
    if crate::parser::oracle_nom::quantity::parse_fraction_divisor(trimmed).is_ok() {
        return true;
    }
    let count = alt((
        value((), nom_primitives::parse_number),
        value((), tag::<_, _, OracleError<'_>>("x")),
    ));
    let noun = alt((tag("cards"), tag("card"), tag("life")));
    (count, multispace1, noun).parse(trimmed).is_ok()
}

/// Checks if text starts with a subject-prefixed damage verb.
/// Matches: "it deals N damage", "~ deals N damage", "this creature deals N damage",
/// "that creature deals N damage", bare "deals N damage", etc.
/// Used by `starts_bare_and_clause` to split patterns like
/// "sacrifice ~ and it deals 3 damage to target player".
fn starts_with_damage_clause(lower: &str) -> bool {
    // CR 608.2c: a source-pronoun damage instruction follows the earlier effect in order.
    if (
        alt((tag::<_, _, OracleError<'_>>("he"), tag("she"))),
        multispace1,
        alt((tag("deals "), tag("deal "))),
    )
        .parse(lower)
        .is_ok()
    {
        return true;
    }
    if let Ok((_, before)) = take_until::<_, _, OracleError<'_>>("deals ")
        .parse(lower)
        .or_else(|_| take_until::<_, _, OracleError<'_>>("deal ").parse(lower))
    {
        let subject = before.trim();
        subject.is_empty() // bare "deals N damage"
            || subject == "it" // "it deals N damage"
            || subject == "~" // "~ deals N damage"
            || alt((
                tag::<_, _, OracleError<'_>>("this "),
                tag("that "),
            ))
            .parse(subject)
            .is_ok()
    } else {
        false
    }
}

/// CR 111.3 (issue #4605): true when the text accumulated right before an
/// apostrophe ends at a phrase boundary that opens a nested quoted ability
/// (`with '` / `and '` / `or '` / `, '`). Mirrors the opener anchors in
/// `extract_token_static_abilities`'s single-quote pass, so a possessive
/// (`~'s`) or contraction (`can't`) apostrophe is never treated as an
/// ability-quote opener and a sentence-ending `.` keeps splitting normally.
fn ends_with_single_quote_ability_anchor(current: &str) -> bool {
    // allow-noncombinator: terminal suffix probe on the incremental chunk buffer during the char scan in `split_clause_sequence`, not parsing dispatch against raw oracle text (mirrors `current_ends_with_bare_and`).
    ["with ", "and ", "or ", ", "]
        .iter()
        .any(|anchor| current.ends_with(anchor))
}

/// How `split_clause_sequence` reads an apostrophe in the text it scans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Apostrophe {
    /// A word's possessive or contraction ("opponent's", "can't", "players'").
    WordPossessive,
    /// CR 201.5 + CR 201.5c: the possessive of `~`, the normalized name of the
    /// object the text is on ("~'s power").
    SelfReferencePossessive,
    /// A single quotation mark that opens or closes quoted text.
    QuoteMark,
}

/// Classifies the apostrophe that follows `current` (the chunk scanned so far)
/// and precedes `next`. A structural character test inside the char scanner,
/// not phrase dispatch.
fn classify_apostrophe(current: &str, next: Option<char>) -> Apostrophe {
    match (current.chars().last(), next) {
        (Some('~'), Some(next)) if next.is_alphanumeric() => Apostrophe::SelfReferencePossessive,
        (Some(prev), Some(next))
            if prev.is_alphanumeric() && next.is_alphanumeric()
                || prev == 's' && next.is_whitespace() =>
        {
            Apostrophe::WordPossessive
        }
        _ => Apostrophe::QuoteMark,
    }
}

pub(super) fn push_clause_chunk(
    chunks: &mut Vec<ClauseChunk>,
    raw_text: &str,
    boundary_after: Option<ClauseBoundary>,
) {
    // CR 119.7 + CR 119.8: an Oxford-comma list ("X, Y, and Z") peeled from the
    // tail via the bare-and splitter leaves the second-to-last chunk ending in
    // a dangling list comma ("Y,") — trim it here, not just the sentence-final
    // period, or the comma survives into the clause text and breaks any
    // all_consuming parse (e.g. `parse_restriction_modes`) downstream.
    // Courageous Resolve's fateful-hour list ("you can't lose life this turn,
    // you can't lose the game this turn, and your opponents can't win the game
    // this turn") is the exemplar: without this trim, "can't lose the game
    // this turn," fails all_consuming and falls to Unimplemented.
    let text = raw_text.trim().trim_end_matches(['.', ',']).trim();
    if text.is_empty() {
        return;
    }
    chunks.push(ClauseChunk {
        text: text.to_string(),
        boundary_after,
        // Sole construction site: a chunk's leading duration is never known here.
        // `expand_leading_duration_chunks` is the only writer of `Some(..)`.
        leading_duration: None,
    });
}

// ---------------------------------------------------------------------------
// Leading-duration conjunct expansion (issue #7923)
// ---------------------------------------------------------------------------

/// CR 608.2c — "read the whole text and apply the rules of English".
///
/// True when this conjunct's LEADING TOKEN IS A CONJUGATED THIRD-PERSON FORM of a
/// recognized clause-starting verb — the exact shape `starts_clause_text_or_conjugated`
/// exists to recognize, and whose own doc states "the subject carries over from the
/// prior clause" ("gains trample if it's red").
///
/// READ THE NAME LITERALLY. This is NOT a general "has no subject" test, and it must
/// not be described as one: `starts_clause_text` accepts IMPERATIVES as well as subject
/// tokens, and `starts_clause_text_or_conjugated` short-circuits on it. An imperative
/// conjunct ("put a -1/-1 counter on that creature") also carries no subject, scores
/// `starts_clause_text == true`, and is ADMITTED here. Giant Oyster is admitted by this
/// guard and declined by `head_ends_with_dangling_phase_trigger`.
///
/// Why a conjugated continuation cannot be re-parented as a sibling chunk: with no
/// subject in its own text there is nothing for chain anaphor state to bind, and it
/// falls through to the chain default. Measured: recovering Aurelia's "gains trample if
/// it's red" as a sibling binds `affected: SelfRef` — AURELIA gains trample when the
/// TARGET is red.
///
/// MEASURED REACH, AND WHY IT STAYS THOUGH ITS MARGINAL EFFECT TODAY IS ZERO.
/// It declines 19 boundaries across 12 cards, every one a
/// `<subject> <verb1>, <verb2>, and <verb3>` continuous-modification merge. Removing
/// it ALONE moves zero cards: at 17 of those 19, `same_consumption` declines the
/// boundary anyway; at the other 2 (both Aurelia) `same_consumption` ACCEPTS, and it is
/// `recovered_conjunct_is_unparsed` that declines them in the shipped order. Remove
/// BOTH and Aurelia re-admits the boundary with `affected: SelfRef` — measured on a
/// full corpus run. So this guard is NOT load-bearing at the shipped configuration, and
/// it is NOT a performance pre-filter either (19 avoided parses over 35,798 cards is
/// noise).
///
/// It stays because the two guards state DIFFERENT facts that merely coincide on
/// Aurelia today: this one is a fact about ENGLISH GRAMMAR (CR 608.2c — a conjugated
/// conjunct inherits its subject), while `recovered_conjunct_is_unparsed` is a fact
/// about CURRENT PARSER COVERAGE whose own doc names the follow-up that shrinks its
/// population. When the generic detector learns to read a subject-inheriting conjunct,
/// that verdict flips and this guard becomes the only remaining defense. Deleting it
/// would make a CR 608.2c property depend on an accident of parser coverage.
///
/// The discriminator is the DIFFERENCE of two existing splitter authorities, not a new
/// table: accepted by `starts_clause_text_or_conjugated` and not by `starts_clause_text`
/// ⟺ conjugated verb, subject inherited.
fn recovered_conjunct_continues_prior_subject(text: &str) -> bool {
    let t = super::lower::strip_leading_sequence_connector(text).trim();
    !starts_clause_text(t) && starts_clause_text_or_conjugated(t)
}

/// CR 603.1 + CR 603.7: a boundary that severs a mid-sentence delayed-trigger head from
/// its body does not divide two independent instructions — it divides one printed "[At]
/// [event], [effect]" in half. Splitting there emits the trigger's body as a one-shot
/// the card never authorizes (measured: Giant Oyster gains a top-level
/// `PutCounter{ForAsLongAs SourceIsTapped}`).
fn head_ends_with_dangling_phase_trigger(head: &str) -> bool {
    let lower = head.to_ascii_lowercase();
    nom_primitives::scan_at_word_boundaries(
        &lower,
        crate::parser::oracle_trigger::parse_dangling_phase_trigger_head,
    )
    .is_some()
}

/// NO CR ANNOTATION, deliberately. This states what the PARSER'S OWN OUTPUT is not
/// evidence for; it implements no game rule. It is the second application point of
/// the single rule `severed_prefix_end` already states three lines above the
/// `find_map`:
///
/// > `Effect::Unimplemented` IS NOT EVIDENCE.
///
/// `severed_prefix_end`'s verdict is "everything after this prefix was read by the
/// parser and discarded". The existing G5 statement refuses that verdict when the
/// WHOLE-BODY parse is `Unimplemented` ("the parser did not understand the body" is
/// not evidence of prefix consumption). This is the same refusal on the RECOVERED
/// CONJUNCT side: the parser not understanding a conjunct is not evidence that the
/// conjunct is a recoverable instruction, and restructuring the chain around an
/// admission of ignorance is not recovery. (The HEAD side needs no third statement:
/// if `pre` is `Unimplemented` and `whole` is not, `same_consumption` already
/// rejects; if both are, G5 has already returned.)
///
/// EFFECT-SHAPED, NEVER TEXT-SHAPED. It must never inspect `Unimplemented`'s `name`
/// or `description`. A guard keyed on "play lands" would be a single-card carve-out;
/// this one is keyed on the variant and admits every future card of the same class.
/// ONE CLASS-WIDE EXCEPTION, keyed on a grammar and not on a card: a conjunct
/// carrying an every-mana concession (`mana_spend_concession_is_single_kind` →
/// `Some(false)`) keeps the verdict it had while that clause lowered to a static —
/// understood — because after a cast grant the chunk loop's rider fold handles it;
/// alone, the generic detector now reports the standalone concession gap.
///
/// SCOPE OF THE PROBE — IT IS A LOWER BOUND, AND THAT IS DELIBERATE.
/// `strip_leading_sequence_connector(..).trim()` reproduces the LOOP-HEAD
/// `normalized_text` of `parse_effect_chain_ir`'s chunk loop, and `parse_effect_clause`
/// is that loop's GENERIC clause detector. It is NOT byte-for-byte "the text
/// production parses" and NOT "the same detector": the loop REBINDS `normalized_text`
/// downstream (the `starting with you, ` strip) and reaches the generic detector only
/// after a long `try_parse_*` cascade of special-case recognizers. So this guard asks
/// "would the GENERIC detector understand this conjunct?", which is weaker than "would
/// production understand it?". The error is safe in practice: the guard can
/// over-decline a boundary a special-case recognizer would have handled, and can
/// wrongly accept one only through the concession exception, which does not check
/// for a preceding grant (alone, such a conjunct still surfaces as the standalone
/// gap). Measured today the exception answers exactly one conjunct, the one of
/// You Find Some Prisoners, which follows a grant.
///
/// Measured corpus reach (re-measured with the exception): exactly ONE decline, on The Belligerent
/// ("Until end of turn, you may look at the top card of your library any time, and
/// you may play lands and cast spells from the top of your library") — whose
/// recovered conjunct "and you may play lands" parses to a bare
/// `Unimplemented{play, "play lands"}` with `sub_ability: None`. Declining leaves that
/// card byte-identical to BASE_SHA. It declines no card that should split. NAMED
/// FOLLOW-UP: build the `play lands` permission grammar, which retires this decline
/// and the 13-card deferred class together.
fn recovered_conjunct_is_unparsed(text: &str, ctx: &ParseContext) -> bool {
    let t = super::lower::strip_leading_sequence_connector(text).trim();
    // An every-mana concession ("and you may spend mana as though it were mana
    // of any color to cast it", You Find Some Prisoners) is understood:
    // after a cast grant the chunk loop folds it onto that grant. Alone the
    // generic detector reports it as the standalone concession gap — a
    // representation limit, not ignorance of the conjunct.
    if super::mana_spend_concession_is_single_kind(&t.to_lowercase()) == Some(false) {
        return false;
    }
    matches!(
        super::parse_effect_clause(t, &mut ctx.clone()).effect,
        Effect::Unimplemented { .. }
    )
}

/// Structural equality over a `StaticDefinition` with exactly ONE field relaxed:
/// `description`, which is pure PROVENANCE (its only non-test consumers are the
/// coverage report and the frontend display — no resolver, layer pass, targeting or
/// expiry code reads it).
///
/// Written as an EXHAUSTIVE DESTRUCTURE WITH NO `..` on purpose: adding a field to
/// `StaticDefinition` must be a COMPILE ERROR here, not a silent narrowing of the
/// relaxation set. Do not "fix" a build break by adding `..`.
fn static_same_consumption(a: &StaticDefinition, b: &StaticDefinition) -> bool {
    let StaticDefinition {
        mode: a_mode,
        affected: a_affected,
        modifications: a_modifications,
        condition: a_condition,
        per_player_condition: a_per_player_condition,
        affected_zone: a_affected_zone,
        effect_zone: a_effect_zone,
        active_zones: a_active_zones,
        characteristic_defining: a_characteristic_defining,
        // RELAXED — provenance only. See the doc comment.
        description: _,
        attack_defended: a_attack_defended,
        source_controller: a_source_controller,
        source_object: a_source_object,
        bypass_beneficiary: a_bypass_beneficiary,
        protection_does_not_remove: a_protection_does_not_remove,
        room_door: a_room_door,
        granting_object: a_granting_object,
        bound_actor: a_bound_actor,
        origin: a_origin,
    } = a;
    let StaticDefinition {
        mode: b_mode,
        affected: b_affected,
        modifications: b_modifications,
        condition: b_condition,
        per_player_condition: b_per_player_condition,
        affected_zone: b_affected_zone,
        effect_zone: b_effect_zone,
        active_zones: b_active_zones,
        characteristic_defining: b_characteristic_defining,
        description: _,
        attack_defended: b_attack_defended,
        source_controller: b_source_controller,
        source_object: b_source_object,
        bypass_beneficiary: b_bypass_beneficiary,
        protection_does_not_remove: b_protection_does_not_remove,
        room_door: b_room_door,
        granting_object: b_granting_object,
        bound_actor: b_bound_actor,
        origin: b_origin,
    } = b;
    a_mode == b_mode
        && a_affected == b_affected
        && a_modifications == b_modifications
        && a_condition == b_condition
        && a_per_player_condition == b_per_player_condition
        && a_affected_zone == b_affected_zone
        && a_effect_zone == b_effect_zone
        && a_active_zones == b_active_zones
        && a_characteristic_defining == b_characteristic_defining
        && a_attack_defended == b_attack_defended
        && a_source_controller == b_source_controller
        && a_source_object == b_source_object
        && a_bypass_beneficiary == b_bypass_beneficiary
        && a_protection_does_not_remove == b_protection_does_not_remove
        && a_room_door == b_room_door
        && a_granting_object == b_granting_object
        && a_bound_actor == b_bound_actor
        && a_origin == b_origin
}

/// Do two parses CONSUME the same thing? Compares everything the ENGINE READS and
/// relaxes exactly one field in exactly one effect kind: `Effect::GenericEffect`'s
/// `StaticDefinition::description`.
///
/// Every OTHER effect kind is compared by FULL structural equality including any text
/// it carries — deliberately. `Effect::Unimplemented { description }` carries the
/// coverage-honest source fragment (SEMANTIC, not provenance), and an embedded
/// `AbilityDefinition`'s own `description` is evidence that a recognizer CONSUMED the
/// tail into a chain — the opposite of the verdict this function exists to reach.
fn same_consumption(a: &ParsedEffectClause, b: &ParsedEffectClause) -> bool {
    if a.duration != b.duration
        || a.sub_ability != b.sub_ability
        || a.distribute != b.distribute
        || a.multi_target != b.multi_target
        || a.condition != b.condition
        || a.optional != b.optional
        || a.unless_pay != b.unless_pay
    {
        return false;
    }
    match (&a.effect, &b.effect) {
        (
            Effect::GenericEffect {
                static_abilities: a_statics,
                duration: a_dur,
                target: a_target,
                end_cost: a_cost,
            },
            Effect::GenericEffect {
                static_abilities: b_statics,
                duration: b_dur,
                target: b_target,
                end_cost: b_cost,
            },
        ) => {
            a_dur == b_dur
                && a_target == b_target
                && a_cost == b_cost
                && a_statics.len() == b_statics.len()
                && a_statics
                    .iter()
                    .zip(b_statics.iter())
                    .all(|(x, y)| static_same_consumption(x, y))
        }
        (x, y) => x == y,
    }
}

/// Locate the end byte offset, WITHIN `body`, of sub-chunk `k`.
///
// allow-noncombinator: monotonic forward byte-offset location of an
// already-chunked fragment (mirrors ClauseIrBuilder::locate) — provenance
// bookkeeping, not parsing dispatch against any literal phrase.
/// `split_clause_sequence` trims only whitespace and `.`/`,` from each chunk, so every
/// chunk text is a contiguous substring of `body` and a monotonic forward scan locates
/// it. `None` (fragment not locatable) FAILS CLOSED at the call site — measured zero
/// occurrences over the corpus.
fn chunk_end_offset(body: &str, sub: &[ClauseChunk], k: usize) -> Option<usize> {
    let mut cursor = 0usize;
    for chunk in sub.iter().take(k + 1) {
        let found = body.get(cursor..)?.find(&chunk.text)?;
        cursor += found + chunk.text.len();
    }
    Some(cursor)
}

/// CR 608.2c + CR 611.2a: a leading duration states the lifetime of the WHOLE
/// instruction it prefixes, not only of its first conjunct.
///
/// `starts_prefix_clause` latches `"until "` / `"for as long as "` (as it also latches
/// `"if "`), so the whole sentence arrives as one chunk. A leading CONDITIONAL is then
/// re-chunked by the chunk-loop splitter; a leading DURATION has no such splitter and
/// instead reaches `parse_effect_clause`, which parses ONE clause from the body and
/// drops whatever the recognizer did not consume.
///
/// PARSER-AS-DETECTOR. Returns the end offset of the SHORTEST chunk prefix whose parse
/// is indistinguishable — per `same_consumption`'s DECLARED reach — from the parse of
/// the WHOLE body: everything after it was read by the parser and discarded. `None`
/// means the recognizer legitimately merged the entire body (Jump Scare, Stolen
/// Strategy, Titanic Ultimatum), represented the tail as its own chain (Xanathar,
/// Abeyance — U1's case), or a GUARD declined the boundary.
fn severed_prefix_end(body: &str, sub: &[ClauseChunk], ctx: &ParseContext) -> Option<usize> {
    if sub.len() < 2 {
        return None;
    }
    let whole = super::parse_effect_clause(body, &mut ctx.clone());
    // G5 — `Effect::Unimplemented` IS NOT EVIDENCE, whole-body side.
    // `placeholder_parsed_clause` yields `Effect::Unimplemented { description: None }`,
    // so two different bodies reaching it compare EQUAL. "The parser did not understand
    // the body" is not evidence of prefix consumption — decline.
    if matches!(whole.effect, Effect::Unimplemented { .. }) {
        return None;
    }
    (0..sub.len() - 1).find_map(|k| {
        let end = chunk_end_offset(body, sub, k)?;
        let head = body.get(..end)?;
        if head_ends_with_dangling_phase_trigger(head) {
            return None; // CR 603.7
        }
        if sub[k + 1..]
            .iter()
            .any(|c| recovered_conjunct_continues_prior_subject(&c.text))
        {
            return None; // CR 608.2c
        }
        let pre = super::parse_effect_clause(head, &mut ctx.clone());
        if !same_consumption(&pre, &whole) {
            return None;
        }
        // G5 — same rule, recovered-conjunct side. LAST because it is the only guard
        // that costs a parse per conjunct: reached only where the boundary would
        // otherwise be accepted, which is what makes its decline counter mean
        // "boundaries this guard removed". Its corpus cost is one parse per
        // recovered conjunct of each boundary that reaches it.
        if sub[k + 1..]
            .iter()
            .any(|c| recovered_conjunct_is_unparsed(&c.text, ctx))
        {
            return None;
        }
        Some(end)
    })
}

/// CR 611.2a + CR 608.2c: expand any chunk whose LEADING duration governs conjuncts
/// that the single-clause parse of its body discarded.
///
/// The head chunk keeps the printed duration PHRASE in its own text (so it still
/// reaches the leading-duration arm in `parse_effect_clause_inner` and U1's
/// `with_clause_chain_duration`); each recovered conjunct is emitted VERBATIM with the
/// duration carried as a TYPED `leading_duration`, never re-synthesized as prose —
/// that is what keeps every chunk a contiguous substring of the printed text and
/// `ClauseIrBuilder::locate`'s spans honest.
pub(super) fn expand_leading_duration_chunks(
    chunks: Vec<ClauseChunk>,
    ctx: &ParseContext,
) -> Vec<ClauseChunk> {
    let mut out: Vec<ClauseChunk> = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let Some((duration, body)) = super::lower::strip_leading_duration(&chunk.text) else {
            out.push(chunk);
            continue;
        };
        // `strip_leading_duration` returns a SUFFIX SUBSLICE of its input; every byte
        // offset below rests on that invariant, so check it rather than assume it.
        // Measured: zero firings over the whole corpus under `debug_assertions`.
        //
        // allow-noncombinator: byte-offset INVARIANT CHECK on a slice this function
        // did not produce (mirrors ClauseIrBuilder::locate's provenance
        // bookkeeping) — it dispatches on nothing and matches no literal phrase.
        // `body` is `strip_leading_duration`'s own return value, not a tag.
        debug_assert!(
            chunk.text.ends_with(body),
            "strip_leading_duration returned a non-suffix body: {body:?} from {:?}",
            chunk.text
        );
        // allow-noncombinator: the release-build FAIL-CLOSED half of the same
        // invariant check — same reasoning as the `debug_assert!` above.
        if !chunk.text.ends_with(body) {
            out.push(chunk);
            continue;
        }
        let prefix_len = chunk.text.len() - body.len();
        let sub = split_clause_sequence(body);
        let Some(end) = severed_prefix_end(body, &sub, ctx) else {
            out.push(chunk);
            continue;
        };
        // `severed_prefix_end` returns an offset produced by `chunk_end_offset`, so the
        // matching `k` always exists.
        //
        // allow-noncombinator: `Iterator::find` over chunk INDICES comparing two
        // `usize` byte offsets — not `str::find`, and not parsing dispatch against
        // any literal phrase.
        let Some(k) = (0..sub.len()).find(|&i| chunk_end_offset(body, &sub, i) == Some(end)) else {
            out.push(chunk);
            continue;
        };
        let head_text = chunk.text[..prefix_len + end]
            .trim()
            .trim_end_matches(['.', ','])
            .trim();
        if head_text.is_empty() {
            out.push(chunk);
            continue;
        }
        out.push(ClauseChunk {
            text: head_text.to_string(),
            boundary_after: sub[k].boundary_after,
            leading_duration: None,
        });
        let last = sub.len() - 1;
        for (i, tail) in sub.iter().enumerate().skip(k + 1) {
            out.push(ClauseChunk {
                text: tail.text.clone(),
                boundary_after: if i == last {
                    chunk.boundary_after
                } else {
                    tail.boundary_after
                },
                leading_duration: Some(duration.clone()),
            });
        }
    }
    out
}

/// CR 707.10c: A `CopySpell` may be the chain's effect directly (activated /
/// spell / triggered contexts) or nested inside a `CreateDelayedTrigger`
/// wrapper ("When you next cast ..., copy that spell"). Mirrors
/// `def_tree_has_optional`'s descent through `CreateDelayedTrigger`.
pub(super) fn effect_wraps_copy_spell(effect: &Effect) -> bool {
    match effect {
        Effect::CopySpell { .. } => true,
        Effect::CreateDelayedTrigger { effect: inner, .. } => {
            effect_wraps_copy_spell(&inner.effect)
        }
        _ => false,
    }
}

/// CR 608.2c: A `Destroy`/`DestroyAll` may be the chain's effect directly, or
/// nested inside a `CreateDelayedTrigger` wrapper ("When Merieke Ri Berit
/// leaves the battlefield or becomes untapped, destroy that creature.").
/// Mirrors `effect_wraps_copy_spell`'s descent through the same wrapper.
pub(super) fn effect_wraps_destroy_like(effect: &Effect) -> bool {
    match effect {
        Effect::Destroy { .. } | Effect::DestroyAll { .. } => true,
        Effect::CreateDelayedTrigger { effect: inner, .. } => {
            effect_wraps_destroy_like(&inner.effect)
        }
        _ => false,
    }
}

/// Mutable counterpart to `effect_wraps_destroy_like` — the effect to patch
/// when a "can't be regenerated" rider binds to the `DestroyLike` role,
/// unwrapping the same `CreateDelayedTrigger` wrapper.
pub(super) fn destroy_like_effect_mut(effect: &mut Effect) -> Option<&mut Effect> {
    match effect {
        Effect::Destroy { .. } | Effect::DestroyAll { .. } => Some(effect),
        Effect::CreateDelayedTrigger { effect: inner, .. } => {
            destroy_like_effect_mut(&mut inner.effect)
        }
        _ => None,
    }
}

/// CR 701.8 + CR 608.2c: nom recognizer for the "if a permanent's ability is
/// countered this way, destroy that permanent" continuation clause (Teferi's
/// Response, Green Slime). Operates on lowercased text; tolerates a trailing
/// period/whitespace.
///
/// Composed from independent axes rather than enumerated as full strings:
///   - condition subject ("a permanent's ability" / "an ability") — the gate
///     that scopes the destroy to *abilities* whose source is a permanent.
///   - destroy object ("that permanent" / "that source") — the determiner that
///     refers back to the countered ability's source permanent.
fn recognize_counter_destroy_rider(lower: &str) -> bool {
    let clause = lower.trim().trim_end_matches('.').trim_end();
    value(
        (),
        (
            tag::<_, _, OracleError<'_>>("if "),
            alt((tag("a permanent's ability"), tag("an ability"))),
            tag(" is countered this way, destroy "),
            alt((tag("that permanent"), tag("that source"))),
            eof,
        ),
    )
    .parse(clause)
    .is_ok()
}

/// Outcome of recognizing the Tishana's Tidebinder-shaped loses-all-abilities
/// rider clause (see [`recognize_counter_loses_abilities_rider`]).
enum CounterLosesAbilitiesRider {
    /// The clause was fully read: the source-permanent type gate is `Some(filter)`
    /// for the printed type list, `None` for the untyped "a permanent's ability".
    Gate(Option<Box<TargetFilter>>),
    /// The clause has the rider's shape but its type list cannot be read. The
    /// gate must not be dropped (that would widen the rider to every source), so
    /// the clause is claimed and gapped honestly instead.
    UnreadableTypeList,
}

/// CR 608.2c + CR 109.2: nom recognizer for the "if an ability of a <type list>
/// is countered this way, that permanent loses all abilities for as long as ~
/// remains on the battlefield" continuation clause (Tishana's Tidebinder).
/// Operates on lowercased text; tolerates a trailing period/whitespace.
///
/// Returns `None` when the clause is not this shape (including a duration other
/// than the presence-bound one). When the shape matches but the type list is not
/// fully readable it returns [`CounterLosesAbilitiesRider::UnreadableTypeList`],
/// so the clause is claimed and gapped rather than silently falling to the
/// generic sequence path or becoming an unrestricted `source_rider`.
///
/// Composed from independent axes rather than enumerated as full strings:
///   - condition subject ("an ability of <type list>" via
///     `parse_type_phrase_folding` / "a permanent's ability" / "an ability").
///   - the loses-abilities consequence on the countered ability's source.
///   - the CR 611.2b duration, read by `parse_duration`.
fn recognize_counter_loses_abilities_rider(lower: &str) -> Option<CounterLosesAbilitiesRider> {
    let clause = lower.trim().trim_end_matches('.').trim_end();
    let (rest, _) = tag::<_, _, OracleError<'_>>("if ").parse(clause).ok()?;
    let (rest, subject) = alt((
        map(
            preceded(
                tag::<_, _, OracleError<'_>>("an ability of "),
                take_until(" is countered this way, "),
            ),
            Some,
        ),
        value(None, alt((tag("a permanent's ability"), tag("an ability")))),
    ))
    .parse(rest)
    .ok()?;
    let (rest, _) =
        tag::<_, _, OracleError<'_>>(" is countered this way, that permanent loses all abilities ")
            .parse(rest)
            .ok()?;
    let (rest, duration) = parse_duration(rest).ok()?;
    // CR 611.2b + CR 702.26f: the only duration the rider resolver applies is the
    // presence-bound one ("for as long as ~ remains on the battlefield").
    if duration != Duration::WhileHostOnBattlefield {
        return None;
    }
    eof::<_, OracleError<'_>>.parse(rest).ok()?;
    let Some(type_list) = subject else {
        return Some(CounterLosesAbilitiesRider::Gate(None));
    };
    // `parse_type_phrase_folding` is infallible: an unrecognized phrase comes
    // back unconsumed, so require the whole list to be read.
    let (filter, remainder) = parse_type_phrase_folding(type_list);
    if !remainder.trim().is_empty() || matches!(filter, TargetFilter::Any) {
        return Some(CounterLosesAbilitiesRider::UnreadableTypeList);
    }
    Some(CounterLosesAbilitiesRider::Gate(Some(Box::new(filter))))
}

/// CR 701.6a + CR 614.1a: nom recognizer for the "if that spell is countered
/// this way, put it <zone> instead of into that player's graveyard"
/// continuation clause (Memory Lapse, Remand, Spell Crumple). Operates on
/// lowercased text; tolerates a trailing period/whitespace. Returns the parsed
/// [`SpellStackToGraveyardReplacement`], or `None` for an unsupported destination
/// (Hinder's "your choice of the top or bottom") so those cards are honestly
/// gapped rather than misparsed. "Exile it instead" also returns `None`: it
/// lowers to the `ChangeZone { Exile, ParentTarget }` rider `counter::resolve`
/// reads (Dissipate, Transcendent Dragon).
///
/// Composed from independent axes rather than enumerated as full strings:
///   - spell anaphor ("that spell" / "that card" / "it").
///   - destination ("on top of its owner's library" / "on the bottom of its
///     owner's library" / "into its owner's hand").
fn recognize_counter_spell_zone_redirect(lower: &str) -> Option<SpellStackToGraveyardReplacement> {
    let clause = lower.trim().trim_end_matches('.').trim_end();
    let mut parser = (
        tag::<_, _, OracleError<'_>>("if "),
        alt((tag("that spell"), tag("that card"), tag("it"))),
        tag(" is countered this way, put it "),
        alt((
            value(
                SpellStackToGraveyardReplacement::Library {
                    position: LibraryPosition::Top,
                },
                tag("on top of its owner's library"),
            ),
            value(
                SpellStackToGraveyardReplacement::Library {
                    position: LibraryPosition::Bottom,
                },
                tag("on the bottom of its owner's library"),
            ),
            value(
                SpellStackToGraveyardReplacement::Hand,
                tag("into its owner's hand"),
            ),
        )),
        tag(" instead of into that player's graveyard"),
        eof,
    );
    parser
        .parse(clause)
        .ok()
        .map(|(_, (_, _, _, destination, _, _))| destination)
}

/// CR 707.10c: nom parser for the "[you] may choose [a] new target[s] for
/// {the,that} copy/copies" continuation clause that grants copy retargeting.
///
/// Returns the clause's plurality: `true` for the plural "the copies" form
/// (Increasing Vengeance's "You may choose new targets for the copies" — every
/// copy the spell makes is retargetable), `false` for the singular "the copy" /
/// "that copy" forms (Fork/Twincast; the Chain cycle).
///
/// The leading optional connector accepts only the typed CR 608.2c `If` class
/// where the grant is printed as the consequent of a continuation rather than as
/// its own sentence — Spider-Verse's "you may copy it. IF YOU DO, you may choose new
/// targets for the copy." (compare Spinerock Tyrant, which prints the same grant as a
/// standalone sentence). Without it the clause reached the continuation recognizer
/// still wearing its "if you do, " prefix, failed `all_consuming`, and fell through
/// to an honest `orphaned_copy_retarget` residual — the copy was modeled, but its
/// controller could never retarget it.
///
/// Folding the `If` gate away is sound precisely because the copy it
/// rides is itself optional: "if you do" means "if you made the copy", and a retarget
/// permission on a copy that was never made is unreachable. So the gate carries no
/// information the `CopySpell`'s own optionality does not already carry, and CR 707.10c
/// is satisfied without a separate condition node. This reasoning does not extend to
/// negated connectors or literal `When`, which creates a CR 603.12 reflexive trigger.
/// The typed predicate below therefore accepts only
/// `EffectOutcome::OptionalEffectPerformed` and fails closed for every other result.
fn parse_inline_copy_retarget_connector(input: &str) -> OracleResult<'_, ()> {
    map_opt(
        crate::parser::oracle_nom::condition::parse_affirmative_reflexive_connector,
        |condition| condition.is_optional_effect_performed().then_some(()),
    )
    .parse(input)
}

pub(super) fn parse_copy_retarget_clause(input: &str) -> OracleResult<'_, bool> {
    map(
        (
            opt(parse_inline_copy_retarget_connector),
            opt(alt((tag(", and "), tag("and ")))),
            opt(tag("you ")),
            tag("may choose "),
            alt((tag("a new target "), tag("new targets "))),
            tag("for "),
            alt((
                value(true, tag("the copies")),
                value(false, alt((tag("the copy"), tag("that copy")))),
            )),
            opt(alt((tag("."), tag(",")))),
        ),
        |(_, _, _, _, _, _, all_copies, _)| all_copies,
    )
    .parse(input)
}

/// Operates on lowercased text; tolerates a trailing period/whitespace.
///
/// The clause is composed from independent axes rather than enumerated as full
/// strings:
///   - optional `"you "` subject ("You may choose ..." vs the bare "may choose
///     ..." form produced by clause-splitting Chain of Smog's "... and may
///     choose a new target for that copy").
///   - singular/plural target ("a new target" / "new targets").
///   - determiner ("the copy/copies" — Fork/Twincast; "that copy" — the Chain
///     cycle's "a new target for that copy").
pub(super) fn recognize_copy_retarget_clause(lower: &str) -> bool {
    all_consuming(parse_copy_retarget_clause)
        .parse(lower.trim())
        .is_ok()
}

/// CR 707.10c: plurality of a copy-retarget clause — `Some(true)` for the plural
/// "the copies" form (patch every copy the source makes), `Some(false)` for the
/// singular forms, `None` when the text is not a copy-retarget clause at all.
pub(super) fn copy_retarget_clause_all_copies(lower: &str) -> Option<bool> {
    all_consuming(parse_copy_retarget_clause)
        .parse(lower.trim())
        .ok()
        .map(|(_, all_copies)| all_copies)
}

/// CR 707.10c: Set `retarget` on the (possibly delayed-trigger-wrapped)
/// `CopySpell`. Returns true if a `CopySpell` was found and patched. A
/// `CreateDelayedTrigger` wrapper descends through its inner ability so a plural
/// clause reaches every copy the delayed trigger makes.
fn set_copy_retarget(effect: &mut Effect, perm: &CopyRetargetPermission, all: bool) -> bool {
    match effect {
        Effect::CopySpell { retarget, .. } => {
            *retarget = perm.clone();
            true
        }
        Effect::CreateDelayedTrigger { effect: inner, .. } => {
            set_copy_retarget_in_ability(inner, perm, all)
        }
        _ => false,
    }
}

/// CR 707.10c: Patch the `retarget` permission on the `CopySpell`(s) reachable
/// from this ability definition — its own effect, or a `CopySpell` carried as
/// a (transitive) `sub_ability`. The Chain cycle (Chain of Acid / Plasma /
/// Smog / Vapor) nests the optional copy under the parent effect ("Target
/// player discards two cards. That player may copy this spell ..."), so the
/// "and may choose a new target for that copy" continuation must descend the
/// sub-ability chain rather than only inspecting the top-level effect.
///
/// `all` distinguishes the plural "the copies" clause (CR 707.10c grants
/// retargeting to *every* copy — Increasing Vengeance's primary copy AND its
/// conditional "copy that spell twice" copy nested as a `sub_ability`) from the
/// singular "the copy" clause: when `all` is false the descent stops at the
/// nearest copy; when true it patches every copy in the sub-ability chain.
/// Returns true if at least one `CopySpell` was patched.
fn set_copy_retarget_in_ability(
    def: &mut AbilityDefinition,
    perm: &CopyRetargetPermission,
    all: bool,
) -> bool {
    let patched_here = set_copy_retarget(&mut def.effect, perm, all);
    if patched_here && !all {
        return true;
    }
    let patched_sub = def
        .sub_ability
        .as_deref_mut()
        .is_some_and(|sub| set_copy_retarget_in_ability(sub, perm, all));
    patched_here || patched_sub
}

/// CR 707.10c: Absorb an ORPHANED copy-retarget clause into a `CopySpell` the caller
/// has just brought into existence. Returns true if a copy was found and patched.
///
/// Exists for the mana-spend trigger fold (`oracle::extract_mana_spend_trigger_from_chain`),
/// which is a POST-PASS: "When that mana is spent to cast …, copy that spell" first
/// lowers to an `Unimplemented` gap node and is only re-parsed into a
/// `ManaSpellGrant::TriggerOnSpend` afterwards. So when the clause-streaming
/// continuation recognizer looked for the retarget sentence's antecedent, the
/// `CopySpell` DID NOT EXIST YET — the ordinary binding path cannot work here, by
/// construction, and the sentence necessarily fell through to an honest
/// `orphaned_copy_retarget` residual. This lets the fold reclaim it once the copy is
/// real (Pyromancer's Goggles, Primal Wellspring).
///
/// Declines (returns false) when the text is not a retarget clause or when no
/// `CopySpell` is reachable, so it can never strip an unrelated gap node.
pub(crate) fn absorb_orphaned_copy_retarget(
    ability: &mut AbilityDefinition,
    clause_lower: &str,
) -> bool {
    let Some(all_copies) = copy_retarget_clause_all_copies(clause_lower) else {
        return false;
    };
    set_copy_retarget_in_ability(
        ability,
        &CopyRetargetPermission::MayChooseNewTargets,
        all_copies,
    )
}

/// Membership mirror for `AntecedentRole::CopySpellBearer` (CR 707.10c) — does this
/// def's effect TREE bear a `CopySpell` that `set_copy_retarget_in_ability` can reach?
///
/// A STRUCTURAL MIRROR of that mutator's descent, and it lives beside it so the two
/// cannot drift apart: the def's own effect, through a `CreateDelayedTrigger` wrapper's
/// inner ability, and down the `sub_ability` chain. It deliberately does NOT descend
/// `else_ability` — the mutator does not either. A predicate WIDER than its mutator is
/// the dangerous direction here: `LastWithRole` stops the walk at the node it binds, so
/// claiming membership for a def the mutator cannot patch would swallow the retarget
/// instead of reaching the real copy further back.
///
/// Independent of the mutator's `all` flag BY CONSTRUCTION, so one predicate mirrors
/// both the singular ("the copy") and plural ("the copies") clause: `all` decides how
/// MANY copies get patched, never WHETHER one is found. Every return path of
/// `set_copy_retarget_in_ability` reduces to "a reachable `CopySpell` exists" — the
/// `!all` early return is taken only when `patched_here` is already true.
///
/// Membership therefore holds exactly when the mutator would return true, which is why
/// the binding site can `debug_assert!` the mutation lands.
pub(super) fn def_bears_retargetable_copy(def: &AbilityDefinition) -> bool {
    effect_bears_retargetable_copy(&def.effect)
        || def
            .sub_ability
            .as_deref()
            .is_some_and(def_bears_retargetable_copy)
}

/// The effect half of `def_bears_retargetable_copy` — mirrors `set_copy_retarget`.
///
/// Every arm here MUST have a counterpart there and vice versa. A predicate WIDER
/// than its mutator is the dangerous direction: `LastWithRole` stops the walk at the
/// node it binds, so claiming membership for a def the mutator cannot patch would
/// swallow the retarget instead of reaching the real copy further back.
fn effect_bears_retargetable_copy(effect: &Effect) -> bool {
    match effect {
        Effect::CopySpell { .. } => true,
        Effect::CreateDelayedTrigger { effect: inner, .. } => def_bears_retargetable_copy(inner),
        _ => false,
    }
}

/// The intervening optional cost (e.g. Birthing Ritual's "you may sacrifice a
/// creature") that sits between an anchor look `Dig` at top-level
/// `anchor_index` and its "from among those cards" dependent — the host whose
/// sub-ability carries the `DigSource::PriorLook` consumer Digs.
///
/// CR 608.2c: written order is real, so the intervening clause is found by
/// walking emission order FORWARD from the anchor (U6-C3 `Between { anchor }`
/// under the `DigLookbackTransparentCost` guard), never by assuming adjacency.
/// The single authority shared by the `DigFromAmong` restructure that installs
/// the consumers and the `PutRest` fan-out that later patches them, so both
/// bind the same host. Returns the host's current index in `defs`, or `None`
/// when no such clause intervenes.
fn dig_intervening_cost_host(
    env: &super::assembly::AssemblyEnv,
    defs: &[AbilityDefinition],
    anchor_index: usize,
) -> Option<usize> {
    env.node_id_at(anchor_index).and_then(|anchor| {
        env.resolve(
            defs,
            super::assembly::AntecedentSelector::Between { anchor },
            Some(super::assembly::BindGuard::DigLookbackTransparentCost),
            super::assembly::OnMiss::Ignore,
        )
    })
}

/// Whether the `Dig` patch arm can carry a `DigFromAmong` continuation's kept-card
/// entry faithfully: `Effect::Dig` has no controller or face-down field.
pub(super) fn dig_patch_represents_from_among(
    enters_under: &Option<ControllerRef>,
    face_down_profile: &Option<FaceDownProfile>,
) -> bool {
    enters_under.is_none() && face_down_profile.is_none()
}

/// Apply a clause's continuation to the defs built so far. `gated_by` is the
/// condition of the clause that owns the continuation text — the
/// conditional-second-keep fence reads only its presence.
pub(super) fn apply_clause_continuation(
    defs: &mut Vec<AbilityDefinition>,
    continuation: ContinuationAst,
    gated_by: Option<&AbilityCondition>,
    kind: AbilityKind,
    env: &super::assembly::AssemblyEnv,
) {
    match continuation {
        ContinuationAst::SearchDestination {
            destination,
            enter_tapped,
            enters_under,
            reveal,
            attach_host,
            actor,
            entry_counters,
        } => {
            // CR 110.2a: fail closed before touching either representation of
            // the put step. Search lowering may already have installed a
            // library-to-battlefield ChangeZone in the preceding definition;
            // patching that node and merely appending an Unimplemented sibling
            // would leave the default-controller move executable. Replacing
            // the whole search assembly also prevents an attachment rider from
            // surviving without the controller clause it depends on. The arena
            // keys this existing clause by its boxed-effect allocation, so mutate
            // that effect in place and clear both chain links rather than assigning
            // a new AbilityDefinition behind the arena's back.
            if let Some(possessor) = enters_under.unbound_possessor() {
                if let Some(previous) = defs.last_mut() {
                    *previous.effect = Effect::unimplemented(
                        "change_zone_enters_under_anaphor",
                        possessor.printed_clause(),
                    );
                    previous.sub_ability = None;
                    previous.else_ability = None;
                    previous.forward_result = false;
                } else {
                    defs.push(AbilityDefinition::new(
                        kind,
                        Effect::unimplemented(
                            "change_zone_enters_under_anaphor",
                            possessor.printed_clause(),
                        ),
                    ));
                }
                return;
            }
            // CR 701.23a: A multi-zone tutor ("graveyard, hand, and/or library")
            // finds the card in any searched zone, so the put-step must move it
            // from wherever it actually is (`origin: None`). A library-only
            // search keeps `origin: Some(Library)` — that origin doubles as the
            // CR 701.23b fail-to-find signal for the change-zone resolver.
            let mut multi_zone_search = false;
            if let Some(previous) = defs.last_mut() {
                if let Effect::SearchLibrary {
                    reveal: existing_reveal,
                    source_zones,
                    ..
                } = &mut *previous.effect
                {
                    *existing_reveal |= reveal;
                    multi_zone_search = source_zones.iter().any(|zone| *zone != Zone::Library);
                }
                apply_search_destination_to_ability_chain(
                    previous,
                    destination,
                    enter_tapped,
                    enters_under.as_controller_ref(),
                );
            }
            let put_origin = if multi_zone_search {
                None
            } else {
                Some(Zone::Library)
            };
            let put_effect = Effect::ChangeZone {
                actor,
                library_shuffle: Default::default(),
                origin: put_origin,
                destination,
                target: TargetFilter::Any,
                owner_library: false,
                enter_transformed: false,
                enters_under: enters_under.as_controller_ref(),
                enter_tapped: crate::types::zones::EtbTapState::from_legacy_bool(enter_tapped),
                enters_attacking: false,
                up_to: false,
                enter_with_counters: entry_counters,
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            };
            let mut change_zone = AbilityDefinition::new(kind, put_effect);
            if let Some(host) = attach_host {
                change_zone.forward_result = true;
                change_zone.sub_ability = Some(Box::new(AbilityDefinition::new(
                    kind,
                    Effect::Attach {
                        attachment: TargetFilter::SelfRef,
                        target: host,
                        // The moved card is the host; the attachment is the source.
                        selection: AttachSelection::AtResolution {
                            count: AttachCardinality::One,
                        },
                    },
                )));
            }
            defs.push(change_zone);
        }
        // CR 608.2c + CR 701.20a: the card choice a follow-up clause makes from a
        // revealed hand. After a single-player reveal (or a partial per-player
        // reveal) the choice refines that reveal (Kitesail Freebooter,
        // Thoughtseize). After a per-player whole-hand reveal ("Each opponent
        // reveals their hand."), that instruction completes for every player
        // before the next begins, so the choice is the next instruction's own
        // co-scoped step: a card-parking `RevealHand` over the same player that
        // adds no new public reveal (the hand is still revealed, CR 701.20a) —
        // it only privately shows the hand to the chooser (CR 701.20e) — and
        // starts that instruction (`SequentialSibling`). The printed controller
        // chooses (`reveal_hand::resolve`). The binding only steers the chain builder's
        // consumer rules; both bindings lower the same way.
        ContinuationAst::RevealHandFilter {
            card_filter,
            choice_optional,
            binding: _,
            choice_count,
        } => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            let reveal_scope = previous.player_scope.clone();
            let Effect::RevealHand {
                choice_count: existing_choice_count,
                target,
                card_filter: existing,
                choice_optional: existing_choice_optional,
                count,
                ..
            } = &mut *previous.effect
            else {
                return;
            };
            let card_filter = match card_filter {
                Some(filter) => filter,
                None if matches!(existing, TargetFilter::None) => TargetFilter::Any,
                None => existing.clone(),
            };
            let choice_step = match (reveal_scope, &*count) {
                (Some(scope), None) => {
                    let mut choice = AbilityDefinition::new(
                        kind,
                        Effect::RevealHand {
                            choice_count,
                            target: target.clone(),
                            card_filter,
                            count: None,
                            selection: crate::types::ability::CardSelectionMode::Chosen,
                            choice_optional,
                            reveal: false,
                            cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
                        },
                    );
                    choice.player_scope = Some(scope);
                    choice.sub_link = SubAbilityLink::SequentialSibling;
                    Some(choice)
                }
                // A single-player reveal, or a per-player partial reveal whose
                // revealed subset no later step can name: refine the reveal.
                _ => {
                    *existing = card_filter;
                    *existing_choice_optional = choice_optional;
                    *existing_choice_count = choice_count;
                    None
                }
            };
            defs.extend(choice_step);
        }
        ContinuationAst::ManaRestriction {
            restrictions: new_restrictions,
            grants: new_grants,
        } => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            if let Effect::Mana {
                restrictions,
                grants,
                ..
            } = &mut *previous.effect
            {
                restrictions.extend(new_restrictions);
                grants.extend(new_grants);
            }
        }
        ContinuationAst::ManaGrant { grants: new_grants } => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            if let Effect::Mana { grants, .. } = &mut *previous.effect {
                grants.extend(new_grants);
            }
        }
        ContinuationAst::CounterSourceStatic {
            source_static,
            source_filter,
        } => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            if let Effect::Counter {
                source_rider: existing,
                ..
            } = &mut *previous.effect
            {
                // CR 611.2b + CR 702.26f: "that permanent loses all abilities
                // for as long as this creature remains on the battlefield"
                // rider (Tishana's Tidebinder) — the printed wording is the
                // presence-bound state reading, so the rider's effect ends on
                // a phase-out of this creature, not only on its exit.
                *existing = Some(CounterSourceRider::LosesAbilities {
                    static_def: source_static,
                    source_filter,
                    duration: Box::new(Duration::WhileHostOnBattlefield),
                });
            }
        }
        // CR 608.2c: the rider's source-type gate is unreadable. Dropping it would
        // widen the rider to every source, so gap the whole counter honestly
        // (strict-failure marker) rather than counter with a wrong rider.
        ContinuationAst::CounterSourceRiderUnreadable { fragment } => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            if matches!(&*previous.effect, Effect::Counter { .. }) {
                *previous.effect =
                    Effect::unimplemented("counter_source_rider_type_list", fragment);
                previous.sub_ability = None;
                previous.else_ability = None;
            }
        }
        ContinuationAst::CounterSourceRiderDestroy => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            if let Effect::Counter {
                source_rider: existing,
                ..
            } = &mut *previous.effect
            {
                // CR 701.8: "If a permanent's ability is countered this way,
                // destroy that permanent." rider (Teferi's Response, Green Slime).
                *existing = Some(CounterSourceRider::Destroy);
            }
        }
        ContinuationAst::CounterSpellZoneRedirect { destination } => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            if let Effect::Counter {
                countered_spell_zone,
                ..
            } = &mut *previous.effect
            {
                // CR 701.6a + CR 614.1a: "put it <zone> instead of into that
                // player's graveyard" redirect (Memory Lapse, Remand, Spell
                // Crumple).
                *countered_spell_zone = Some(destination);
            }
        }
        ContinuationAst::CopyMayRetarget { all_copies } => {
            // CR 707.10c: bind the copy-bearing ability/abilities and grant their
            // CopySpell(s) the retarget permission. The copy is usually the last def,
            // but a clause that resolves between the copy and the retarget sentence can
            // sit in between (Narset's Reversal's bounce, Spinerock Tyrant's "those
            // spells gain wither" rider) — so this is a ROLE, not `LastEmitted`.
            //
            // `all_copies` — the PLURAL "you may choose new targets for the copIES" —
            // scopes over BOTH axes, and they are independent:
            //
            //   SELECTOR (which defs):   plural ⇒ `AllWithRole`, because a card can make
            //     its copies in SIBLING defs. Banish into Fable copies once if you
            //     control an artifact and again if you control an enchantment; Ulalek
            //     copies all spells, THEN all other abilities. A point binding reaches
            //     only the last of those and every earlier copy silently keeps its
            //     original targets — the CR 707.10c defect this arm exists to fix.
            //   MUTATION (which copies inside one def): plural ⇒ `all = true`, so the
            //     descent does not stop at the nearest copy. Increasing Vengeance's
            //     primary copy and its nested conditional "copy that spell twice" copy
            //     live in ONE def's sub-ability chain, and both must be patched.
            //
            // The singular clause ("the copy") keeps the nearest-only point binding on
            // both axes. Binding only defs already emitted is what makes the fan-out
            // safe: continuations apply in SOURCE ORDER, so a copy stated AFTER this
            // sentence (Choreographed Sparks' retarget-less second mode) is not in
            // `defs` yet and cannot be over-patched.
            //
            // `CopySpellBearer` is a LIVE predicate (`def_bears_retargetable_copy`) that
            // mirrors the mutator's descent exactly (own effect → CreateDelayedTrigger
            // wrapper → sub-ability chain), so every bound node patches. Recognition
            // already confirmed a preceding copy exists
            // (parse_followup_continuation_ast); if somehow none does, `OnMiss::Ignore`
            // keeps it a silent no-op, as before.
            let role = super::assembly::AntecedentRole::CopySpellBearer;
            let selector = if all_copies {
                super::assembly::AntecedentSelector::AllWithRole(role)
            } else {
                super::assembly::AntecedentSelector::LastWithRole(role)
            };
            for bound_index in
                env.resolve_all(defs, selector, None, super::assembly::OnMiss::Ignore)
            {
                // `CopySpellBearer` membership is the structural mirror of this
                // mutator's own success condition (`def_bears_retargetable_copy`), so a
                // bound node ALWAYS patches — the role and the mutator cannot disagree.
                let patched = set_copy_retarget_in_ability(
                    &mut defs[bound_index],
                    &CopyRetargetPermission::MayChooseNewTargets,
                    all_copies,
                );
                debug_assert!(
                    patched,
                    "CopySpellBearer membership must imply the mutator patches"
                );
            }
        }
        ContinuationAst::SuspectLastCreated => {
            defs.push(AbilityDefinition::new(
                kind,
                Effect::Suspect {
                    target: TargetFilter::LastCreated,
                    scope: EffectScope::Single,
                },
            ));
        }
        ContinuationAst::GoadLastCreated { duration } => {
            // CR 701.15b: Goaded is a designation on the created tokens. The
            // static-mode modification is an intermediate resolution encoding.
            defs.push(AbilityDefinition::new(
                kind,
                Effect::GenericEffect {
                    static_abilities: vec![StaticDefinition::continuous()
                        .affected(TargetFilter::LastCreated)
                        .modifications(vec![ContinuousModification::AddStaticMode {
                            mode: StaticMode::Goaded,
                        }])
                        .description("goaded".to_string())],
                    duration: duration.or(Some(Duration::Permanent)),
                    target: Some(TargetFilter::LastCreated),
                    end_cost: None,
                },
            ));
        }
        ContinuationAst::ChoiceAssignmentGainsControl => {
            // CR 608.2c + CR 608.2f: the handoff is the instruction after the per-object
            // choices — a following sibling of the repetition, so it runs once, after
            // the last choice, and processes every assigned object at once. A pushed
            // continuation step skips the boundary stamping of the clause loop, so the
            // link is set here. No stated duration (CR 611.2a). It reads no
            // `LastCreated`, so it keeps the "no SequentialSibling reads LastCreated" backstop.
            let mut handoff = AbilityDefinition::new(
                kind,
                Effect::GiveControl {
                    target: TargetFilter::ChoiceAssignment {
                        side: ChoiceAssignmentSide::Objects,
                    },
                    recipient: TargetFilter::ChoiceAssignment {
                        side: ChoiceAssignmentSide::PlayerForObject,
                    },
                },
            );
            handoff.sub_link = SubAbilityLink::SequentialSibling;
            defs.push(handoff);
        }
        ContinuationAst::SelfCostKeywordCostClarification => {}
        ContinuationAst::CantRegenerate { scope } => {
            // CR 608.2c: walk backward through the definition chain to find
            // the nearest Destroy/DestroyAll. The regen clause may not be
            // adjacent — e.g. Kirtar's Wrath threshold has a Token creation
            // between the DestroyAll and "Creatures destroyed this way can't
            // be regenerated."
            //
            // CR 608.2c + CR 701.19c: plural "They can't be regenerated" names
            // every Destroy of the run it follows (Plague Spores: "Destroy
            // target nonblack creature and target land. They can't be
            // regenerated."), so it fans out over the contiguous run of
            // DestroyLike defs ending at the nearest one; an earlier Destroy
            // separated from that run by another instruction is not part of
            // the antecedent.
            let bound: Vec<usize> = match scope {
                AnaphorNumber::Singular => env
                    .resolve(
                        defs,
                        super::assembly::AntecedentSelector::LastWithRole(
                            super::assembly::AntecedentRole::DestroyLike,
                        ),
                        None,
                        super::assembly::OnMiss::Ignore,
                    )
                    .into_iter()
                    .collect(),
                AnaphorNumber::Plural => {
                    let members = env.resolve_all(
                        defs,
                        super::assembly::AntecedentSelector::AllWithRole(
                            super::assembly::AntecedentRole::DestroyLike,
                        ),
                        None,
                        super::assembly::OnMiss::Ignore,
                    );
                    // The run ends at the nearest Destroy and extends back while
                    // each earlier member sits directly before the next.
                    let run_len = members
                        .windows(2)
                        .rev()
                        .take_while(|pair| pair[0] + 1 == pair[1])
                        .count()
                        + usize::from(!members.is_empty());
                    members[members.len() - run_len..].to_vec()
                }
            };
            for bound_index in bound {
                let def = &mut defs[bound_index];
                // CR 608.2c: the DestroyLike antecedent may be nested inside a
                // CreateDelayedTrigger wrapper (Merieke Ri Berit), so descend
                // through it via destroy_like_effect_mut rather than matching
                // def.effect directly — the registry now includes wrapped nodes.
                match destroy_like_effect_mut(&mut def.effect) {
                    Some(Effect::Destroy {
                        cant_regenerate, ..
                    })
                    | Some(Effect::DestroyAll {
                        cant_regenerate, ..
                    }) => {
                        *cant_regenerate = true;
                    }
                    _ => unreachable!(),
                }
            }
        }
        ContinuationAst::EndEffectCost { cost } => {
            // CR 116.2c + CR 608.2c: the termination clause is separated from the
            // animation by an intervening clause on all thirteen shipped cards
            // (an `Attach`, or an `Unimplemented` "move"), so this is a role +
            // guard bind, not `LastEmitted`.
            //
            // The guard is the DETECTOR's own predicate, so the def bound here is
            // exactly the def detection saw — and because `role_members` applies
            // the guard as a membership filter, a later empty-statics
            // `GenericEffect` cannot steal the bind and swallow the cost.
            let bound = env.resolve(
                defs,
                super::assembly::AntecedentSelector::LastWithRole(
                    super::assembly::AntecedentRole::GenericEffectHead,
                ),
                Some(super::assembly::BindGuard::EffectShape(
                    super::assembly::EffectClass::InstalledContinuousEffect,
                )),
                super::assembly::OnMiss::Ignore,
            );
            if let Some(bound_index) = bound {
                match &mut *defs[bound_index].effect {
                    Effect::GenericEffect { end_cost, .. } => *end_cost = Some(cost),
                    // The guard admits only `GenericEffect` with non-empty statics.
                    _ => unreachable!(),
                }
            }
        }
        ContinuationAst::ExcessDamageToController {
            source_keyword_condition,
        } => {
            // CR 120.4a + CR 608.2c: bind the nearest DealDamage and attach the
            // excess-redirect rider. The clause may not be adjacent to the DealDamage
            // effect, mirroring the CantRegenerate walk above — so this is a role, not
            // `LastEmitted`.
            //
            // `DamageDealer` is a LIVE predicate (`def_is_damage_dealer`), so
            // `LastWithRole` resolves to `(0..defs.len()).rev().find(|i|
            // is_damage_dealer(&defs[i]))` — the scan this replaces, over the same
            // `defs` at the same moment.
            let bound = env.resolve(
                defs,
                super::assembly::AntecedentSelector::LastWithRole(
                    super::assembly::AntecedentRole::DamageDealer,
                ),
                None,
                super::assembly::OnMiss::Ignore,
            );
            if let Some(bound_index) = bound {
                let def = &mut defs[bound_index];
                // CR 608.2c: `def` itself may be the `TargetOnly` head of a
                // Ram Through-class "Target creature you control deals
                // damage..." clause, with `DealDamage` nested as its
                // `sub_ability` — unwrap the same way `def_is_damage_dealer`
                // detected membership.
                match super::damage_dealer_effect_mut(def) {
                    Effect::DealDamage { excess, .. } => {
                        *excess = Some(ExcessRecipient::TargetController {
                            source_keyword: source_keyword_condition,
                        });
                    }
                    _ => unreachable!(),
                }
            }
        }
        ContinuationAst::PutRest {
            destination,
            reorder_all,
            rest_order,
            complement_of_put,
            rest_library_position,
        } => {
            // CR 608.2c + CR 701.20b (Portent of Calamity): After a per-category
            // exile from among revealed cards, "put the rest into <zone>" moves
            // the revealed cards still in the library — `LastRevealed` ∩ origin
            // Library — NOT Dig.rest_destination (a keep_count-0 reveal Dig
            // returns before applying rest) and NOT the chain tracked set of
            // cards just exiled (which would dump the player's picks into the
            // graveyard). Prefer this over Dig patching when both antecedents
            // exist in the clause list. The exiled-card tail ("put the rest of
            // the exiled cards …") is a distinct remainder set and must stay on
            // the imperative `ExiledBySource` path. A complement-named pile is a
            // Dig/RevealUntil's own rest pile, never the per-category revealed
            // remainder.
            let for_each_bound = defs.iter().rposition(|def| {
                matches!(
                    &*def.effect,
                    Effect::ForEachCategory {
                        action: ForEachCategoryAction::ExileFromPool { .. },
                        ..
                    }
                )
            });
            if for_each_bound.is_some() && destination != Zone::Hand && complement_of_put.is_none()
            {
                defs.push(AbilityDefinition::new(
                    kind,
                    Effect::ChangeZoneAll {
                        actor: crate::types::ability::LibraryInstructionActor::Controller,
                        origin: Some(Zone::Library),
                        destination,
                        target: TargetFilter::LastRevealed,
                        enters_under: None,
                        enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                        enters_attacking: false,
                        enter_with_counters: vec![],
                        conditional_enter_with_counters: vec![],
                        face_down_profile: None,
                        library_position: None,
                        library_shuffle: Default::default(),
                        random_order: false,
                        host_restriction: None,
                    },
                ));
                return;
            }
            // Absorbed into preceding Dig or RevealUntil — sets rest_destination
            // for unchosen/non-matching cards. CR 608.2c: When the preceding def is
            // a conditional "instead" alternative (new def with `else_ability =
            // base_def`), patch BOTH branches so the rest-placement applies whether
            // the condition was true or false.
            //
            // CR 608.2c: the "put the rest" clause patches the earlier "look at
            // the top N" instruction. When a transparent clause (e.g.
            // `Sacrifice` — Birthing Ritual) sits between the `Dig` and this
            // clause, `defs.last()` is the intervening clause. Search back for
            // the nearest rest-patchable def (`Dig`/`RevealUntil` — what
            // `patch_rest_destination_recursively` handles).
            let bound = env.resolve(
                defs,
                super::assembly::AntecedentSelector::LastWithRole(
                    super::assembly::AntecedentRole::DigOrRevealUntil,
                ),
                None,
                super::assembly::OnMiss::Ignore,
            );
            // CR 608.2c + CR 701.20a: "all cards revealed this way that weren't put <zone>"
            // is this reveal's rest pile only if its put partition went to that zone
            // (see `rest_pile_is_put_complement`); otherwise the pile is unbound — fail
            // closed rather than route a different set of cards.
            if let Some(put_zone) = complement_of_put {
                if !bound.is_some_and(|index| {
                    rest_pile_is_put_complement(&defs[index].effect, put_zone, destination)
                }) {
                    defs.push(AbilityDefinition::new(
                        kind,
                        Effect::unimplemented(
                            REVEALED_PUT_COMPLEMENT_UNBOUND,
                            "all cards revealed this way that weren't put",
                        ),
                    ));
                    return;
                }
            }
            if let Some(bound_index) = bound {
                // CR 701.20a + CR 608.2c: Dynamic-count reveal-only Digs
                // (`keep_count: 0`) return before `Dig.rest_destination` is
                // applied at runtime. Emit an explicit `LastRevealed` sibling
                // for the revealed-library remainder instead of patching an
                // unused field (Sunbird's Invocation / Enshrined Memories class).
                if !reorder_all && dig_needs_last_revealed_rest_sibling(&defs[bound_index].effect) {
                    let library_position =
                        (destination == Zone::Library).then_some(LibraryPosition::Bottom);
                    defs.push(AbilityDefinition::new(
                        kind,
                        Effect::ChangeZoneAll {
                            actor: crate::types::ability::LibraryInstructionActor::Controller,
                            origin: Some(Zone::Library),
                            destination,
                            target: TargetFilter::LastRevealed,
                            enters_under: None,
                            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                            enters_attacking: false,
                            enter_with_counters: vec![],
                            conditional_enter_with_counters: vec![],
                            face_down_profile: None,
                            library_position,
                            library_shuffle: Default::default(),
                            random_order: matches!(rest_order, DigRestOrder::Random),
                            host_restriction: None,
                        },
                    ));
                    return;
                }
                // CR 401.4 + CR 701.20e: "put the rest on top" is the degenerate
                // all-top split (Diabolic Vision), set before the patch so its
                // validation sees it.
                if !reorder_all && rest_library_position.as_deref() == Some(&LibraryPosition::Top) {
                    if let Effect::Dig {
                        count,
                        rest_split_top_count,
                        ..
                    } = &mut *defs[bound_index].effect
                    {
                        *rest_split_top_count = Some(count.clone());
                    }
                }
                patch_rest_destination_recursively(
                    &mut defs[bound_index],
                    destination,
                    reorder_all,
                    rest_order,
                );
                // CR 608.2c + CR 701.20e: when the anchor is the look-only Dig of
                // the intervening-optional-cost restructure (DigFromAmong arm,
                // Birthing Ritual), the looked-at set is disposed of by the
                // PriorLook consumer Digs nested under that cost — not by the
                // anchor, whose rest fields are never read (a keep-0 look returns
                // early in `dig::resolve`). "Put the rest … in a random order"
                // must reach them. The host is bound through
                // `dig_intervening_cost_host`, the same helper the restructure
                // calls, so producer and consumer cannot drift. `reorder_all` is
                // never forwarded: the consumers' kept destination is owned by
                // their own from-among clause.
                if !reorder_all {
                    if let Some(host) = dig_intervening_cost_host(env, defs, bound_index) {
                        if let Some(consumer) = defs[host].sub_ability.as_deref_mut().filter(|c| {
                            matches!(
                                &*c.effect,
                                Effect::Dig {
                                    source: DigSource::PriorLook,
                                    ..
                                }
                            )
                        }) {
                            patch_rest_destination_recursively(
                                consumer,
                                destination,
                                false,
                                rest_order,
                            );
                        }
                    }
                }
            }
        }
        // CR 701.20a + CR 701.20e + CR 608.2c: the remainder named separately
        // from the reveal that produced it (Reviving Vapors' trailing "Put all
        // other cards revealed this way into your graveyard"). It stays its own
        // instruction, after the clause that reads the revealed card, and
        // addresses the revealed cards still in the library — the complement,
        // named by provenance instead of an inferred tracked-set move.
        ContinuationAst::RevealedRemainder {
            destination,
            rest_order,
        } => {
            // CR 701.20a + CR 608.2c: the clause says "revealed this way", so
            // it names the population of a PUBLIC reveal instruction. The
            // complement is only defined from `LastRevealed` in the library
            // if the selected cards departed the library (`destination: Some(dest)`
            // where `dest != Library`). A private look or a reveal-only Dig
            // whose selected cards remain in the library cannot absorb it.
            let public_reveal = env
                .resolve(
                    defs,
                    super::assembly::AntecedentSelector::LastWithRole(
                        super::assembly::AntecedentRole::DigOrRevealUntil,
                    ),
                    None,
                    super::assembly::OnMiss::Ignore,
                )
                .is_some_and(|index| {
                    matches!(
                        &*defs[index].effect,
                        Effect::Dig {
                            reveal: true,
                            destination: Some(dest),
                            ..
                        } if *dest != Zone::Library
                    ) || matches!(&*defs[index].effect, Effect::RevealUntil { .. })
                });
            if !public_reveal {
                defs.push(AbilityDefinition::new(
                    kind,
                    Effect::unimplemented(
                        "revealed_remainder_without_reveal",
                        "all other cards revealed this way",
                    ),
                ));
                return;
            }
            // CR 404.3: an owner-ordered graveyard remainder needs an ordering
            // prompt this instruction does not own; rather than delivering in
            // arbitrary engine order, keep this shape honest as an unsupported gap.
            if destination == Zone::Graveyard {
                if let Some(index) = env.resolve(
                    defs,
                    super::assembly::AntecedentSelector::LastWithRole(
                        super::assembly::AntecedentRole::DigOrRevealUntil,
                    ),
                    None,
                    super::assembly::OnMiss::Ignore,
                ) {
                    if let Effect::RevealUntil {
                        matched_disposition,
                        kept_destination,
                        rest_destination,
                        ..
                    } = &mut *defs[index].effect
                    {
                        *matched_disposition = RevealUntilDisposition::RevealOnly;
                        *kept_destination = Zone::Library;
                        *rest_destination = Zone::Library;
                    }
                }
                defs.push(AbilityDefinition::new(
                    kind,
                    Effect::unimplemented(
                        "revealed_remainder_graveyard_order",
                        "all other cards revealed this way into graveyard",
                    ),
                ));
                return;
            }
            defs.push(AbilityDefinition::new(
                kind,
                Effect::ChangeZoneAll {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    origin: Some(Zone::Library),
                    destination,
                    target: TargetFilter::LastRevealed,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    library_position: (destination == Zone::Library)
                        .then_some(LibraryPosition::Bottom),
                    library_shuffle: Default::default(),
                    random_order: matches!(rest_order, DigRestOrder::Random),
                    host_restriction: None,
                },
            ));
        }
        ContinuationAst::DigFromAmongFilterUnreadable { fragment } => {
            append_unreadable_dig_filter(defs, kind, fragment);
        }
        ContinuationAst::DigFromAmong {
            quantity,
            filter: card_filter,
            destination: kept_dest,
            rest_destination: rest_dest,
            rest_split_top_count: rest_split_top,
            rest_order: continuation_rest_order,
            rest_library_position,
            enters_under,
            face_down_profile,
            enter_tapped,
            enters_attacking,
            reveal_verb,
            caused_by,
            enter_with_counters,
            constraint: budget,
        } => {
            // CR 608.2c: the "from among those cards" continuation patches the
            // earlier "look at the top N" instruction. When a transparent
            // clause (e.g. `Sacrifice` — Birthing Ritual) sits between the
            // `Dig` and this continuation, `defs.last()` is that intervening
            // clause, not the `Dig`. Search back for the nearest `Dig`/`Mill`.
            //
            // Special case — optional sacrifice interleaving (Birthing Ritual):
            // "look at top 7. Then you MAY sacrifice a creature. If you do, you
            // may put a creature card ... from among those cards onto the
            // battlefield." The choice must happen AFTER the sacrifice, not
            // before (CR 608.2c: follow written order). Detect this pattern and
            // restructure: root Dig becomes look-only; a `from_prior_look` Dig
            // gated on OptionalEffectPerformed is wired as the Sacrifice's
            // sub_ability; a decline branch Dig (keep_count=0, rest→Library)
            // is its else_ability, routing all 7 cards to library bottom if
            // the player declined the sacrifice.
            // U6-C3: bind the ANCHOR by role (`Dig`/`Mill`) instead of `rposition`.
            let dig_pos = env.resolve(
                defs,
                super::assembly::AntecedentSelector::LastWithRole(
                    super::assembly::AntecedentRole::DigOrMill,
                ),
                None,
                super::assembly::OnMiss::Ignore,
            );
            // CR 608.2c + CR 701.20e: a CONDITIONAL second keep ("If you don't,
            // put a card from among them into your hand" — Planar Genesis)
            // must not enter the unconditional second-keep path — the resolver
            // would offer the keep unconditionally. Fence it to an explicit
            // sibling receipt and return, skipping keep store, rest patch,
            // remainder, and validation entirely. Only `.is_some()` is read —
            // the gate VALUE is ignored by documented decision (the sibling
            // receipt is unconditional like the existing receipt family).
            // Gated FIRST keeps (`keep_count: None`) fall through to existing
            // handling below.
            if gated_by.is_some()
                && dig_pos.is_some_and(|pos| {
                    matches!(
                        &*defs[pos].effect,
                        Effect::Dig {
                            keep_count: Some(_),
                            ..
                        }
                    )
                })
            {
                defs.push(AbilityDefinition::new(
                    kind,
                    conditional_second_keep_effect(),
                ));
                return;
            }
            if let Some(dig_pos) = dig_pos {
                if matches!(&*defs[dig_pos].effect, Effect::Dig { .. }) {
                    // U6-C3 `Between { anchor }` — a LOOKBACK-TRANSPARENT INTERVENING
                    // CLAUSE between an anchor and its dependent. The dependent
                    // ("from among those cards") binds back to the anchor `Dig`, but a
                    // transparent clause (an optional Sacrifice/PayCost) may sit BETWEEN
                    // them in written order; the dependent looks straight through it.
                    // CR 608.2c: written order is real, so the intervening clause must be
                    // found by walking emission order FORWARD from the anchor — not by
                    // assuming adjacency. Resolved over `order`, never the output tree.
                    let sac_pos = dig_intervening_cost_host(env, defs, dig_pos);

                    if let Some(sac_pos) = sac_pos {
                        // CR 608.2d: no printed card budgets a keep behind an
                        // intervening optional cost (Birthing Ritual, the one
                        // printed shape, bounds each card's mana value, not the
                        // total), and demoting an anchor that already carries a
                        // budget would leave it on a look-only Dig; fail closed.
                        if budget.is_some()
                            || matches!(
                                &*defs[dig_pos].effect,
                                Effect::Dig {
                                    constraint: Some(_),
                                    ..
                                }
                            )
                        {
                            replace_with_unsupported_budgeted_keep(&mut defs[dig_pos]);
                            return;
                        }
                        // CR 608.2c + CR 701.20e: Birthing Ritual pattern.
                        debug_assert!(
                            dig_patch_represents_from_among(&enters_under, &face_down_profile),
                            "Dig-source face-down from-among with intervening sacrifice \
                             is not yet supported"
                        );
                        // 1. Demote the root Dig to look-only (no choice yet).
                        if let Effect::Dig {
                            keep_count,
                            destination,
                            filter,
                            rest_destination,
                            reveal,
                            up_to,
                            ..
                        } = &mut *defs[dig_pos].effect
                        {
                            *keep_count = Some(0);
                            *destination = None;
                            *filter = TargetFilter::Any;
                            *rest_destination = None;
                            *reveal = false;
                            *up_to = false;
                        }

                        // CR 401.4: the all-top remainder form ("and the rest on
                        // top of your library") has no printed card in this
                        // optional-sacrifice shape, and the PriorLook Digs built
                        // below carry `count: 0` — they read the looked-at set
                        // from `private_look_ids`, so there is no count expression
                        // the top remainder could be clamped from. Fail closed:
                        // the "if you do" clause becomes the strict unsupported
                        // receipt instead of a Dig that would bottom the pile.
                        if rest_library_position.as_deref() == Some(&LibraryPosition::Top)
                            && rest_split_top.is_none()
                        {
                            let mut unsupported =
                                AbilityDefinition::new(kind, unsupported_rest_split_effect());
                            unsupported.condition = Some(AbilityCondition::effect_performed());
                            defs[sac_pos].sub_ability = Some(Box::new(unsupported));
                            return;
                        }

                        // 2. Map quantity → keep_count / up_to for the choice Dig.
                        let (choice_keep_count, choice_keep_count_expr, choice_up_to) =
                            quantity.to_dig_keep();

                        // 3. Decline branch: put all looked-at cards on library
                        // bottom with no interactive choice (player declined
                        // the optional sacrifice).
                        let put_on_bottom = AbilityDefinition::new(
                            kind,
                            Effect::Dig {
                                player: TargetFilter::Controller,
                                count: QuantityExpr::Fixed { value: 0 },
                                keep_count: Some(0),
                                keep_count_expr: None,
                                up_to: false,
                                filter: TargetFilter::Any,
                                destination: None,
                                rest_destination: Some(Zone::Library),
                                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                                rest_split_top_count: None,
                                rest_order: DigRestOrder::Preserve,
                                reveal: false,
                                enter_tapped: false,
                                enters_attacking: false,
                                source: DigSource::PriorLook,
                                enter_with_counters: vec![],
                                second_keep: None,
                                constraint: None,
                            },
                        );

                        // 4. Choice Dig: reads private_look_ids, evaluates
                        // CMC filter with sacrifice snapshot in context.
                        // CR 701.20e: "put the rest on the bottom" is
                        // unconditional — route unchosen cards to Library.
                        let mut from_prior_look_dig = AbilityDefinition::new(
                            kind,
                            Effect::Dig {
                                player: TargetFilter::Controller,
                                count: QuantityExpr::Fixed { value: 0 },
                                keep_count: choice_keep_count,
                                keep_count_expr: choice_keep_count_expr,
                                up_to: choice_up_to,
                                filter: card_filter,
                                destination: kept_dest,
                                rest_destination: Some(rest_dest.unwrap_or(Zone::Library)),
                                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                                rest_split_top_count: None,
                                rest_order: continuation_rest_order,
                                reveal: false,
                                enter_tapped,
                                enters_attacking,
                                source: DigSource::PriorLook,
                                enter_with_counters,
                                second_keep: None,
                                constraint: None,
                            },
                        );
                        // Gate on sacrifice having been performed.
                        from_prior_look_dig.condition = Some(AbilityCondition::effect_performed());
                        // Decline branch fires when sacrifice was not performed.
                        from_prior_look_dig.else_ability = Some(Box::new(put_on_bottom));

                        // 5. Wire: Sacrifice.sub_ability = from_prior_look_dig.
                        defs[sac_pos].sub_ability = Some(Box::new(from_prior_look_dig));
                        return;
                    }
                }
            }

            // U6-C3 (corrected): CONSUME the anchor bound by role above. This used to
            // re-derive it with a raw backward scan, which made the role binding
            // output-inert on every path except the intervening-sacrifice one — the
            // only path that consumed `dig_pos` before returning. A probe that forced
            // `dig_pos` wrong therefore could not change the export: this fallthrough
            // silently recomputed the right answer. That is why the old "427 binds"
            // figure measured CALL-SITE REACHABILITY rather than output divergence.
            //
            // Equivalent by construction, not by inspection: `DigOrMill` is now a LIVE
            // predicate (`def_is_dig_or_mill`), so `LastWithRole(DigOrMill)` resolves
            // to `(0..defs.len()).rev().find(|i| is_dig_or_mill(&defs[i]))` — which is
            // this scan, evaluated over the same `defs` at the same moment. Nothing
            // between the bind and here mutates `defs`: every mutation in the branch
            // above is inside the `sac_pos` arm, which returns.
            let Some(dig_pos) = dig_pos else {
                return;
            };
            let previous = &mut defs[dig_pos];
            let mut unsupported_split = false;
            let mut unsupported_double_keep = false;
            let mut unsupported_budget = false;
            if let Effect::Dig {
                player: dig_player,
                count: dig_count,
                keep_count,
                keep_count_expr,
                up_to,
                filter,
                destination,
                rest_destination,
                rest_remainder,
                rest_split_top_count,
                rest_order,
                reveal,
                enter_tapped: dig_enter_tapped,
                enters_attacking: dig_enters_attacking,
                enter_with_counters: dig_enter_with_counters,
                second_keep,
                constraint,
                ..
            } = &mut *previous.effect
            {
                // NOTE (deferred, latent): the `Dig`-source from-among form does
                // not yet honor `enters_under` / `face_down_profile`. The `Dig`
                // resolver routes kept cards to `destination` itself (face up,
                // under the owner's control) and `Effect::Dig` has no controller/
                // face-down fields, so a hypothetical "look at the top N, then put
                // those creature cards onto the battlefield face down under your
                // control" card would silently ignore those clauses. No printed
                // card routes face-down/under-your-control entry through the `Dig`
                // form today (the Cyber class uses the `Mill` branch below). When
                // such a card appears, mirror the `Mill` branch: publish the dug
                // cards into the chain tracked set and PUSH a
                // `ChangeZoneAll`/`ChangeZone { face_down_profile, enters_under }`
                // reading `TrackedSetFiltered`, rather than patching the `Dig`.
                debug_assert!(
                    dig_patch_represents_from_among(&enters_under, &face_down_profile),
                    "Dig-source face-down/under-control from-among form is not yet \
                     supported; route via the tracked-set push (see Mill branch)"
                );
                // CR 701.20e: Map the typed `PutCount` onto the `Dig`'s
                // `keep_count`/`up_to`. `u32::MAX` is an unbounded parser
                // sentinel here: the Dig resolver clamps it to the number of
                // seen cards, preserving "all" and "any number" without the old
                // arbitrary 255 cap or overloading `None`'s default meaning.
                let (new_keep, new_keep_expr, new_up_to) = quantity.to_dig_keep();
                // CR 608.2c: a SECOND from-among keep clause names a second
                // selection from the remainder, not a replacement of the first
                // ("... onto the battlefield ... You may put ... into your
                // hand" — Wakanda Forever!). Route it to the Dig's second
                // keep. Fail closed when the existing keep is not a real
                // routed keep (a demoted look-only root, a reveal-only form)
                // or a second keep is already set (a third keep — no printed
                // card).
                let is_second_keep = keep_count.is_some();
                if is_second_keep {
                    // A reorder-form first keep (kept back to the library) is
                    // delivered inline by the resolver with no remainder left
                    // to select a second keep from — no printed card pairs it
                    // with a second keep, so it fails closed here.
                    let first_is_routed = matches!(destination, Some(dest) if *dest != Zone::Library)
                        && matches!(keep_count, Some(n) if *n > 0);
                    // A dynamic second-keep count has no carrier
                    // (`DigSecondKeep` keeps only the fixed count — no printed
                    // second-keep clause needs more), so it fails closed rather
                    // than dropping the expression.
                    if !first_is_routed || second_keep.is_some() || new_keep_expr.is_some() {
                        unsupported_double_keep = true;
                    }
                    // CR 608.2d: `DigSecondKeep` has no budget field; fail closed
                    // rather than drop it.
                    if budget.is_some() {
                        unsupported_budget = true;
                    }
                }
                if !unsupported_double_keep {
                    if is_second_keep {
                        *second_keep = Some(DigSecondKeep {
                            destination: kept_dest,
                            keep_count: new_keep,
                            up_to: new_up_to,
                            filter: card_filter,
                            enter_tapped,
                            enters_attacking,
                            enter_with_counters,
                        });
                    } else {
                        *keep_count = new_keep;
                        *keep_count_expr = new_keep_expr;
                        *up_to = new_up_to;
                        *filter = card_filter;
                        // CR 701.20b + CR 608.2c: When `destination` is None the kept
                        // cards are NOT auto-routed by the Dig resolver; downstream sub_abilities
                        // read the tracked set and route by type. Also promote the
                        // Dig to reveal:true — "from among them" is a reveal-form.
                        *destination = kept_dest;
                        *dig_enter_tapped = enter_tapped;
                        *dig_enters_attacking = enters_attacking;
                        *dig_enter_with_counters = enter_with_counters;
                        *constraint = budget;
                    }
                    // CR 701.20a vs 701.20e: a "reveal ... from among them" clause is
                    // public, so promote to reveal:true even when the kept card routes
                    // to a fixed destination (Fertile Thicket: reveal_verb=true,
                    // kept_dest=Some(Library)). Look-only digs (reveal_verb=false,
                    // kept_dest=Some(...)) keep reveal=false (private look, CR 701.20e).
                    // Applies to either keep: a second reveal-verb clause re-opens
                    // the public window for the shared pile.
                    if kept_dest.is_none() || reveal_verb {
                        *reveal = true;
                    }
                }
                if let Some(rd) = rest_dest {
                    *rest_destination = Some(rd);
                }
                // CR 401.2 + CR 701.20e: carry a Telling Time-class remainder
                // split onto the Dig it patches. Assigned unconditionally (not
                // `if let Some`) so a continuation that names a uniform
                // remainder CLEARS any split a previous continuation set —
                // the last clause to speak about the remainder owns it
                // (CR 608.2c, written order).
                //
                // CR 401.4: "… and the rest on top of your library in any
                // order" (Diabolic Vision) is the degenerate
                // all-top remainder, which `rest_destination: Some(Library)`
                // alone cannot express — the uniform route bottoms the pile.
                // Encode it with the split the Dig resolver already routes:
                // the dig's own `count` is an upper bound on the remainder
                // (`count` minus whatever was kept), and
                // `split_rest_pile_or_park` clamps the top count to the actual
                // pile, so the whole remainder lands on top and a 2+ card pile
                // is handed to its owner for the CR 401.4 arrangement.
                *rest_split_top_count = rest_split_top.map(|boxed| *boxed).or_else(|| {
                    (rest_library_position.as_deref() == Some(&LibraryPosition::Top))
                        .then(|| dig_count.clone())
                });
                *rest_order = continuation_rest_order;
                // CR 701.20e + CR 608.2c: this clause names where the chosen
                // cards go, so it also declares what happens to the others. A
                // later "put the rest …" clause re-declares it as a route
                // (`patch_rest_destination_recursively`).
                *rest_remainder = declared_selection_remainder(
                    kept_dest,
                    new_keep,
                    *rest_destination,
                    rest_split_top_count.is_some(),
                );
                // CR 401.4: validate the EFFECTIVE remainder this clause
                // leaves on the Dig (see `unsupported_rest_split`). "Any
                // number" lowers to `up_to == true`, which takes the ordinary
                // selection route and carries the split, so only the
                // deterministic mass route is rejected. A second keep
                // validates against ITS OWN keep params (the shared split it
                // may have just set); the first keep's were validated when
                // its own clause patched.
                let (eff_keep, eff_up_to, eff_dest) = if is_second_keep {
                    (new_keep, new_up_to, kept_dest)
                } else {
                    (*keep_count, *up_to, *destination)
                };
                unsupported_split = unsupported_rest_split(
                    dig_player,
                    rest_split_top_count.is_some(),
                    *rest_order,
                    eff_keep,
                    eff_up_to,
                    eff_dest,
                );
            } else if let Effect::Mill {
                destination: mill_destination,
                ..
            } = &*previous.effect
            {
                // CR 701.17c + CR 608.2c: "...from among the milled cards" after
                // a `Mill`. The `Mill` already mills its `count` cards to its
                // `destination` (CR 701.17a); the continuation reads that milled
                // set. `Mill` keeps its own `count`/`destination` intact and we
                // PUSH a fresh sub-ability that selects from the milled cards.
                // `TrackedSetFiltered` with the sentinel `TrackedSetId(0)`
                // resolves to the most recent tracked set at resolution — the
                // engine auto-publishes the `Mill`'s affected objects (the milled
                // cards) into that set. Phase-2 sub-chain assembly folds this
                // pushed def into `Mill.sub_ability`.
                //
                // CR 400.3: `TrackedSetFiltered` contributes no scan zone, so the
                // move's origin must be the zone the milled cards actually sit in
                // (the Mill's destination — Graveyard by default). Otherwise
                // `resolve_all` would default to scanning the battlefield and move
                // nothing.
                let mill_destination = *mill_destination;
                // CR 608.2d: the milled-set selection has no budget carrier.
                if budget.is_some() {
                    defs.push(AbilityDefinition::new(
                        kind,
                        unsupported_budgeted_keep_effect(),
                    ));
                    return;
                }
                match quantity {
                    PutCount::All => {
                        // CR 701.17c: "put ALL <filter> milled this way ..." moves
                        // the entire matching set → `ChangeZoneAll`.
                        defs.push(AbilityDefinition::new(
                            kind,
                            Effect::ChangeZoneAll {
                                actor: crate::types::ability::LibraryInstructionActor::Controller,
                                origin: Some(mill_destination),
                                destination: kept_dest.unwrap_or(Zone::Battlefield),
                                target: TargetFilter::TrackedSetFiltered {
                                    id: crate::types::identifiers::TrackedSetId(0),
                                    filter: Box::new(card_filter),
                                    // "from among the milled cards" is a
                                    // selection anaphor over a single-producer
                                    // set — zone-agnostic (every member is in the
                                    // mill destination already).
                                    caused_by,
                                },
                                enters_under,
                                enter_tapped: crate::types::zones::EtbTapState::from_legacy_bool(
                                    enter_tapped,
                                ),
                                enters_attacking,
                                enter_with_counters,
                                conditional_enter_with_counters: vec![],
                                face_down_profile,
                                library_position: None,
                                library_shuffle: Default::default(),
                                random_order: false,
                                host_restriction: None,
                            },
                        ));
                    }
                    PutCount::AnyNumber | PutCount::Up(_) | PutCount::Exactly(_) => {
                        let is_any_number = matches!(quantity, PutCount::AnyNumber);
                        let is_up_to = matches!(quantity, PutCount::AnyNumber | PutCount::Up(_));
                        let mut def = AbilityDefinition::new(
                            kind,
                            Effect::ChangeZone {
                                actor: crate::types::ability::LibraryInstructionActor::Controller,
                                library_shuffle: Default::default(),
                                // CR 400.3: a bounded "put up to N <filter> milled
                                // this way onto the battlefield face down" form
                                // must scan the milled cards' actual zone (the
                                // Mill destination), mirroring the `All` branch —
                                // `TrackedSetFiltered` contributes no scan zone.
                                // The default (hand-return) form keeps `origin:
                                // None`; the singular `resolve` path already
                                // derives the zone via `tracked_set_member_zone`.
                                origin: face_down_profile.as_ref().map(|_| mill_destination),
                                destination: kept_dest.unwrap_or(Zone::Hand),
                                target: TargetFilter::TrackedSetFiltered {
                                    id: crate::types::identifiers::TrackedSetId(0),
                                    filter: Box::new(card_filter),
                                    // Selection anaphor over the single milled
                                    // set — zone-agnostic (see the `All` arm).
                                    caused_by,
                                },
                                owner_library: false,
                                enter_transformed: false,
                                enters_under,
                                enter_tapped: crate::types::zones::EtbTapState::from_legacy_bool(
                                    enter_tapped,
                                ),
                                enters_attacking,
                                up_to: is_up_to,
                                enter_with_counters,
                                conditional_enter_with_counters: vec![],
                                face_down_profile,
                                enters_modified_if: None,
                            },
                        );
                        if is_any_number {
                            def = def
                                .multi_target(MultiTargetSpec::unlimited(0))
                                .target_choice_timing(TargetChoiceTiming::Resolution);
                        }
                        defs.push(def);
                    }
                }
            }
            if unsupported_split {
                let previous = &mut defs[dig_pos];
                *previous.effect = unsupported_rest_split_effect();
                previous.sub_ability = None;
                previous.else_ability = None;
                previous.forward_result = false;
            }
            if unsupported_double_keep {
                let previous = &mut defs[dig_pos];
                *previous.effect = unsupported_double_keep_effect();
                previous.sub_ability = None;
                previous.else_ability = None;
                previous.forward_result = false;
            }
            if unsupported_budget
                || matches!(
                    &*defs[dig_pos].effect,
                    Effect::Dig { constraint, up_to, keep_count, .. }
                        if unsupported_budgeted_keep(constraint.as_ref(), *up_to, *keep_count)
                )
            {
                replace_with_unsupported_budgeted_keep(&mut defs[dig_pos]);
            }
        }
        ContinuationAst::FaceDownProfileSpec { profile } => {
            // CR 708.2a / CR 205.1a: "They're N/M ... creatures." refines the
            // characteristics of the preceding put-face-down move. Walk back to
            // the nearest `ChangeZoneAll`/`ChangeZone` already carrying a
            // `face_down_profile` (set by the "... face down ..." put-clause) and
            // overwrite it with the specified profile. Mirror the DigFromAmong /
            // PutRest backward-walk idiom.
            // U6-C2b: bind the profile-holder by ROLE. "Already carries a profile"
            // is the binding condition itself — a node without one is not this
            // antecedent at all — so it lives in the registry, not in a guard.
            let bound = env.resolve(
                defs,
                super::assembly::AntecedentSelector::LastWithRole(
                    super::assembly::AntecedentRole::FaceDownProfileHolder,
                ),
                None,
                super::assembly::OnMiss::Ignore,
            );
            for def in bound.map(|i| &mut defs[i]).into_iter() {
                match &mut *def.effect {
                    Effect::ChangeZoneAll {
                        face_down_profile: fdp @ Some(_),
                        library_position: None,
                        library_shuffle: _,
                        random_order: false,
                        ..
                    }
                    | Effect::ChangeZone {
                        face_down_profile: fdp @ Some(_),
                        ..
                    }
                    // CR 708.2a: "put the top N ... onto the battlefield face
                    // down" lowers to `Effect::Manifest` (Cybership). Overwrite
                    // the seeded vanilla 2/2 profile with the spec's
                    // characteristics ("2/2 Cyberman artifact creatures").
                    | Effect::Manifest {
                        profile: fdp @ Some(_),
                        ..
                    }
                    // CR 708.2a: "Turn target creature face down" seeds a vanilla
                    // 2/2 profile; overwrite it with the parsed "It's a 2/2
                    // Cyberman artifact creature." characteristics (Cyber
                    // Conversion).
                    | Effect::TurnFaceDown {
                        profile: fdp @ Some(_),
                        ..
                    } => {
                        *fdp = Some(profile);
                        break;
                    }
                    _ => {}
                }
            }
        }
        ContinuationAst::ChangeZoneHostRestriction { filter } => {
            // CR 303.4f + CR 109.2: "Only <permanents> can be enchanted this way."
            // restricts the hosts of the Auras the preceding put-onto-the-battlefield
            // `ChangeZoneAll` moves. Recognition was gated on that effect; any other
            // antecedent keeps the sentence honest rather than dropping it.
            match defs.last_mut().map(|def| &mut *def.effect) {
                Some(Effect::ChangeZoneAll {
                    destination: Zone::Battlefield,
                    host_restriction,
                    ..
                }) => *host_restriction = Some(filter),
                _ => defs.push(AbilityDefinition::new(
                    kind,
                    Effect::unimplemented(
                        "change_zone_host_restriction_without_mass_entry",
                        "only those can be enchanted this way",
                    ),
                )),
            }
        }
        ContinuationAst::ChooseFromExile { count, chooser } => {
            defs.push(AbilityDefinition::new(
                kind,
                Effect::ChooseFromZone {
                    count,
                    zone: Zone::Exile,
                    additional_zones: Vec::new(),
                    zone_owner: crate::types::ability::ZoneOwner::Controller,
                    filter: None,
                    chooser: chooser.into(),
                    candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                    reciprocal_role: None,
                    gather_role: None,
                    up_to: false,
                    selection: crate::types::ability::CardSelectionMode::Chosen,
                    constraint: None,
                },
            ));
        }
        ContinuationAst::SearchRevealResult => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            if let Effect::SearchLibrary { reveal, .. } = &mut *previous.effect {
                *reveal = true;
            }
        }
        ContinuationAst::SearchResultClauseHandled => {}
        ContinuationAst::ExileSearchResultFaceDown => {
            if let Some(previous) = defs.last_mut() {
                previous.face_down_in_exile = ExileConcealment::FaceDown;
            }
        }
        ContinuationAst::PutChoiceRemainderOnBottom => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            let bottom_def = AbilityDefinition::new(
                kind,
                Effect::PutAtLibraryPosition {
                    target: TargetFilter::ExiledBySource,
                    count: crate::types::ability::QuantityExpr::Fixed { value: 0 },
                    position: crate::types::ability::LibraryPosition::Bottom,
                    arranger: None,
                },
            );
            // Walk into the sub_ability chain to find the right attachment point.
            // For ChooseFromZone, the sub_ability is ChangeZone(Library→Hand) and we
            // attach the bottom-placement as *its* sub_ability (unchosen targets flow there).
            // For a bare ChangeZone(Library→Hand), attach directly.
            let target_def = if zone_choice_node_mut(previous).is_some() {
                zone_choice_node_mut(previous).and_then(|choice| choice.sub_ability.as_deref_mut())
            } else {
                Some(previous)
            };
            if let Some(def) = target_def {
                if matches!(
                    &*def.effect,
                    Effect::ChangeZone {
                        origin: Some(Zone::Library),
                        destination: Zone::Hand,
                        ..
                    }
                ) && def.sub_ability.is_none()
                {
                    def.sub_ability = Some(Box::new(bottom_def));
                }
            }
        }
        ContinuationAst::ChoicePartitionDestinations {
            chosen_destination,
            rest_destination,
            rest_enter_tapped,
        } => {
            let Some(previous) = defs.last_mut().and_then(zone_choice_node_mut) else {
                return;
            };
            let existing_tail = previous.sub_ability.take();
            let mut chosen_def = AbilityDefinition::new(
                kind,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: chosen_destination,
                    target: TargetFilter::Any,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
            );
            let mut rest_def = AbilityDefinition::new(
                kind,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: rest_destination,
                    target: TargetFilter::Any,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: rest_enter_tapped,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
            );
            if (chosen_destination == Zone::Library || rest_destination == Zone::Library)
                && existing_tail.is_none()
            {
                rest_def.sub_ability = Some(Box::new(AbilityDefinition::new(
                    kind,
                    Effect::Shuffle {
                        target: TargetFilter::Controller,
                    },
                )));
            }
            if let Some(tail) = existing_tail {
                append_definition_to_sub_chain(&mut rest_def, *tail);
            }
            chosen_def.sub_ability = Some(Box::new(rest_def));
            previous.sub_ability = Some(Box::new(chosen_def));
        }
        ContinuationAst::PutChosenCardsAtLibraryPosition { position } => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            let mut unsupported_split = false;
            if let Effect::Dig {
                player,
                keep_count,
                up_to,
                destination,
                rest_destination,
                rest_remainder,
                rest_split_top_count,
                rest_order,
                ..
            } = &mut *previous.effect
            {
                // Preserve an explicit kept destination (Hand, Battlefield, etc.)
                // from an earlier "put one into your hand" clause; only default
                // destination to Library for reveal-only digs.
                if destination.is_none() {
                    *destination = Some(Zone::Library);
                }
                *rest_destination = Some(Zone::Library);
                // CR 608.2c: this clause places the rest itself, so the
                // remainder is a route, not the silent one.
                *rest_remainder = DigRestRemainder::Route;
                // CR 401.4: defaulting the kept destination to the library
                // makes this the kept-to-library reorder, which names both
                // positions and ignores a split an earlier clause installed
                // (see `unsupported_rest_split`).
                unsupported_split = unsupported_rest_split(
                    player,
                    rest_split_top_count.is_some(),
                    *rest_order,
                    *keep_count,
                    *up_to,
                    *destination,
                );
            }
            if unsupported_split {
                *previous.effect = unsupported_rest_split_effect();
                previous.sub_ability = None;
                previous.else_ability = None;
                previous.forward_result = false;
                return;
            }
            let put_def = AbilityDefinition::new(
                kind,
                Effect::PutAtLibraryPosition {
                    target: TargetFilter::Any,
                    count: QuantityExpr::Fixed { value: 0 },
                    position,
                    arranger: None,
                },
            );
            append_definition_to_sub_chain(previous, put_def);
        }
        ContinuationAst::ExileSearchRemainder => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            // Recognition only constructs this continuation after
            // `SearchLibrary { target_player: None, source_zones.len() >= 2 }`.
            // Keep that invariant loud here: this continuation is absorbed, so
            // silently returning would otherwise discard "exile the rest"
            // without emitting the required zone move.
            let Effect::SearchLibrary {
                source_zones,
                target_player: None,
                ..
            } = &*previous.effect
            else {
                unreachable!(
                    "ExileSearchRemainder must immediately follow a self multi-zone SearchLibrary"
                );
            };
            // CR 701.23a + CR 400.3: the preceding search selected from each
            // listed zone, so `origin: None` lets this mass move scan both the
            // library and graveyard constrained by `InAnyZone` below.
            // CR 608.2c: the selected cards are the search's tracked result;
            // exclude that set so only the unchosen remainder is exiled.
            let target = TargetFilter::Typed(
                TypedFilter::default()
                    .controller(ControllerRef::You)
                    .properties(vec![
                        FilterProp::InAnyZone {
                            zones: source_zones.clone(),
                        },
                        FilterProp::Not {
                            prop: Box::new(FilterProp::InTrackedSet {
                                id: crate::types::identifiers::TrackedSetId(0),
                            }),
                        },
                    ]),
            );
            append_definition_to_sub_chain(
                previous,
                AbilityDefinition::new(
                    kind,
                    Effect::ChangeZoneAll {
                        actor: crate::types::ability::LibraryInstructionActor::Controller,
                        origin: None,
                        destination: Zone::Exile,
                        target,
                        enters_under: None,
                        enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                        enters_attacking: false,
                        enter_with_counters: vec![],
                        conditional_enter_with_counters: vec![],
                        face_down_profile: None,
                        library_position: None,
                        library_shuffle: Default::default(),
                        random_order: false,
                        host_restriction: None,
                    },
                ),
            );
        }
        ContinuationAst::BecomesPlotted => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            let grant_def = AbilityDefinition::new(
                kind,
                Effect::GrantCastingPermission {
                    permission: CastingPermission::Plotted { turn_plotted: 0 },
                    target: exile_designation_grant_target(previous),
                    grantee: PermissionGrantee::ObjectOwner,
                },
            );
            append_definition_to_sub_chain(previous, grant_def);
        }
        ContinuationAst::BecomesForetold => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            // CR 702.143d: The card becomes foretold. `cost` is a placeholder
            // filled at resolution from the card's own Foretell keyword
            // (`casting::foretell_cost`, the single authority for "any foretell
            // cost it has"); `turn_foretold` is stamped at resolution, mirroring
            // Plotted's `turn_plotted: 0` placeholder.
            let grant_def = AbilityDefinition::new(
                kind,
                Effect::GrantCastingPermission {
                    permission: CastingPermission::Foretold {
                        cost: ManaCost::zero(),
                        turn_foretold: 0,
                    },
                    target: exile_designation_grant_target(previous),
                    grantee: PermissionGrantee::ObjectOwner,
                },
            );
            append_definition_to_sub_chain(previous, grant_def);
        }
        ContinuationAst::EntersTappedAttacking {
            moved_filter,
            destination,
        } => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            // CR 508.4 / CR 614.1: Patch the preceding effect to enter tapped and attacking.
            match &mut *previous.effect {
                Effect::CopyTokenOf {
                    enters_attacking,
                    attack_destination,
                    tapped,
                    ..
                } => {
                    *enters_attacking = true;
                    *tapped = true;
                    if !destination.is_controller_chooses() {
                        *attack_destination = destination;
                    }
                }
                Effect::Token {
                    enters_attacking,
                    attack_destination,
                    tapped,
                    ..
                } => {
                    *enters_attacking = true;
                    *tapped = true;
                    if !destination.is_controller_chooses() {
                        *attack_destination = destination;
                    }
                }
                Effect::ChangeZone {
                    enters_attacking,
                    enter_tapped,
                    enters_modified_if,
                    ..
                } => {
                    *enters_attacking = true;
                    *enter_tapped = crate::types::zones::EtbTapState::Tapped;
                    // CR 614.12: when the followup carried a leading "if that
                    // card is a/an <type>", gate the riders on the moved
                    // object's type at ChangeZone resolution instead of
                    // applying them unconditionally.
                    *enters_modified_if = moved_filter;
                }
                Effect::ChangeZoneAll {
                    enters_attacking,
                    enter_tapped,
                    ..
                } => {
                    *enters_attacking = true;
                    *enter_tapped = crate::types::zones::EtbTapState::Tapped;
                }
                Effect::Dig {
                    enters_attacking,
                    enter_tapped,
                    ..
                } => {
                    *enters_attacking = true;
                    *enter_tapped = true;
                }
                Effect::Meld { entry, .. } => {
                    *entry = crate::types::ability::PermanentEntryMode::TappedAndAttacking {
                        destination: crate::types::ability::EntryAttackDestination::AnyDefender,
                    };
                }
                _ => {}
            }
            // The iteration was attached to the definition before this sentence
            // was applied, so the destination it just named is released here.
            if let Some(qty) = &previous.repeat_for {
                release_iteration_destination(&mut previous.effect, qty);
            }
        }
        ContinuationAst::TokenEntersWithCounters {
            counter_type,
            count,
        } => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            // CR 122.6 + CR 614.12: an entry-counter rider patches the preceding
            // producer's entry counters — a created token (CR 122.6a), or every object a
            // battlefield mover puts onto the battlefield.
            if let Effect::Token {
                enter_with_counters,
                ..
            }
            | Effect::ChangeZone {
                destination: Zone::Battlefield,
                enter_with_counters,
                ..
            } = &mut *previous.effect
            {
                enter_with_counters.push((counter_type, count));
            }
        }
        ContinuationAst::PutCountersOnLastCreated {
            counter_type,
            count,
        } => {
            // CR 608.2c + CR 122.1: a separate instruction applied after the
            // token enters, to every token the create instruction made (Zaxara
            // ruling). `ContinuationStep`: a false or declined gate on the
            // creating instruction skips it, so the game-lifetime `LastCreated`
            // ledger is never read stale (G'raha Tia). Kind `Spell`: a sub is a
            // resolution step; `append_definition_to_sub_chain` bypasses the
            // fold's kind normalization. Under a player-scoped creation the
            // placement is co-scoped (CR 608.2e); the driver binds each
            // player's "it" to the tokens that player created.
            let mut placement = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::PutCounter {
                    counter_type,
                    count,
                    target: TargetFilter::LastCreated,
                },
            );
            placement.sub_link = SubAbilityLink::ContinuationStep;
            match defs.last_mut() {
                Some(previous) if matches!(&*previous.effect, Effect::Token { .. }) => {
                    // CR 608.2e: "Each player creates a token and puts counters on it" — the
                    // subject governs both actions, so the placement is the same players'
                    // second action, processed after every player completed the first. It
                    // carries the creating clause's player scope; an unscoped creation stays
                    // unscoped. (Same co-scoped stamp as the `RevealHandFilter` step above.)
                    placement.player_scope = previous.player_scope.clone();
                    append_definition_to_sub_chain(previous, placement);
                }
                // Recognition is gated on a `Token` antecedent; fail closed
                // rather than drop the instruction.
                _ => defs.push(AbilityDefinition::new(
                    kind,
                    Effect::unimplemented(
                        "created_token_counters_without_token",
                        "put counters on it",
                    ),
                )),
            }
        }
        ContinuationAst::TokenSourcePowerToughness {
            power: followup_power,
            toughness: followup_toughness,
        } => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            // CR 608.2h + CR 111.3: source-defined token P/T is locked in as
            // the token is created, using the resolving ability source's
            // characteristics.
            if let Effect::Token {
                power, toughness, ..
            } = &mut *previous.effect
            {
                *power = followup_power;
                *toughness = followup_toughness;
            }
        }
        ContinuationAst::CopyTokenExceptions { modifications } => {
            // CR 707.9a + CR 707.9b: recognition was gated on a preceding
            // `CopyTokenOf`, which is the def this sentence keeps defining.
            if let Some(Effect::CopyTokenOf {
                extra_keywords,
                additional_modifications,
                ..
            }) = defs.last_mut().map(|previous| &mut *previous.effect)
            {
                super::token::push_token_copy_exceptions(
                    modifications,
                    extra_keywords,
                    additional_modifications,
                );
            }
        }
        ContinuationAst::BecomeCopyExchange => {
            // CR 707.2: recognition was gated on a preceding self-copy.
            if let Some(Effect::BecomeCopy { recipient, .. }) =
                defs.last_mut().map(|previous| &mut *previous.effect)
            {
                *recipient = CopyRecipient::Exchange;
            }
        }
        ContinuationAst::RevealUntilKept {
            destination,
            enter_tapped: tapped,
            enters_attacking: attacking,
            any_number,
            rest_destination: rest_dest,
            rest_order: rest_ord,
            enters_under,
            optional_decline,
        } => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            if let Effect::RevealUntil {
                kept_destination,
                enter_tapped,
                enters_attacking,
                rest_destination,
                rest_order,
                kept_optional_to,
                matched_disposition,
                enters_under: effect_enters_under,
                ..
            } = &mut *previous.effect
            {
                // CR 701.20a + CR 608.2c: "put any number of those [filter] cards
                // onto [destination]" dispenses the *matched set* through a
                // controller choice (Aurora Awakener). Set the disposition and the
                // kept/rest destinations directly — the single-hit optional/decline
                // refinement below does not apply to a set selection.
                if any_number {
                    *matched_disposition = RevealUntilDisposition::ChooseAnyNumber;
                    *kept_destination = destination;
                    if destination == Zone::Battlefield {
                        *enter_tapped = crate::types::zones::EtbTapState::from_legacy_bool(tapped);
                        *enters_attacking = attacking;
                    }
                    if let Some(rest) = rest_dest {
                        *rest_destination = rest;
                    }
                    *rest_order = rest_ord;
                    *effect_enters_under = enters_under;
                    return;
                }
                match optional_decline {
                    // CR 701.20a + CR 608.2c: optional kept clause ("you may put
                    // that card onto the battlefield"). `destination` is the
                    // accept zone, `decline` the decline zone. `enter_tapped`
                    // applies to the accept zone (always Battlefield).
                    Some(decline) => {
                        *kept_optional_to = Some(destination);
                        *kept_destination = decline;
                        *enter_tapped = crate::types::zones::EtbTapState::from_legacy_bool(tapped);
                        // CR 508.4: accept zone is the battlefield here.
                        *enters_attacking = attacking;
                    }
                    // Mandatory kept clause. Refine `kept_destination` without
                    // clobbering a `kept_optional_to` set by a prior chunk (the
                    // GAP-1 fix: Songbirds' Blessing's "If you don't, put it into
                    // your hand" sentence refines the decline zone to Hand).
                    None => {
                        *kept_destination = destination;
                        if destination == Zone::Battlefield {
                            *enter_tapped =
                                crate::types::zones::EtbTapState::from_legacy_bool(tapped);
                            // CR 508.4: "put that card onto the battlefield
                            // tapped and attacking" (Raph & Mikey, Fireflux Squad).
                            *enters_attacking = attacking;
                        }
                    }
                }
                if let Some(rest) = rest_dest {
                    *rest_destination = rest;
                }
                *rest_order = rest_ord;
                *effect_enters_under = enters_under;
            }
        }
        ContinuationAst::GrantExtraTurnAfterControlledTurn => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            if let Effect::ControlNextTurn {
                grant_extra_turn_after,
                ..
            } = &mut *previous.effect
            {
                *grant_extra_turn_after = true;
            }
        }
        // CR 701.20a: "puts those cards into [zone]" / "put all cards revealed this way
        // into [zone]" — both the matching card and the non-matching cards go to the
        // same zone. Resolves back to the nearest DigOrRevealUntil antecedent via env
        // so that intervening instructions (such as Pump on Erratic Mutation) still
        // bind the placement to that reveal's pile.
        ContinuationAst::RevealUntilAllToZone {
            destination,
            rest_order,
        } => {
            let target_idx = env
                .resolve(
                    defs,
                    super::assembly::AntecedentSelector::LastWithRole(
                        super::assembly::AntecedentRole::DigOrRevealUntil,
                    ),
                    None,
                    super::assembly::OnMiss::Ignore,
                )
                .or_else(|| defs.len().checked_sub(1));
            if let Some(target_idx) = target_idx {
                // CR 608.2c: instructions are followed in the order written. When
                // any instruction sits between the reveal and this pile placement
                // (Goblin Charbelcher's damage, Erratic Mutation's pump),
                // folding the placement into the reveal would move the pile BEFORE
                // that instruction. Leave the cards where the reveal found them and
                // emit the placement as a later chain instruction over the revealed set.
                let has_intervening_instruction = target_idx + 1 < defs.len();
                // CR 404.3: the owner may arrange cards put into their graveyard at
                // the same time. A pile the owner orders (Mind Funeral's "That player
                // puts all cards revealed this way into their graveyard"), or one
                // displaced past an intervening instruction, needs an ordering prompt
                // this instruction does not own; rather than delivering in arbitrary
                // engine order, keep the shape honest as an unsupported gap.
                let owner_orders_graveyard =
                    destination == Zone::Graveyard && rest_order == DigRestOrder::PlayerChoice;
                if has_intervening_instruction || owner_orders_graveyard {
                    if destination == Zone::Graveyard {
                        if let Effect::RevealUntil {
                            matched_disposition,
                            kept_destination,
                            rest_destination,
                            ..
                        } = &mut *defs[target_idx].effect
                        {
                            *matched_disposition = RevealUntilDisposition::RevealOnly;
                            *kept_destination = Zone::Library;
                            *rest_destination = Zone::Library;
                        }
                        defs.push(AbilityDefinition::new(
                            kind,
                            Effect::unimplemented(
                                "revealed_remainder_graveyard_order",
                                "all cards revealed this way into graveyard",
                            ),
                        ));
                        return;
                    }

                    // CR 701.20a + CR 608.2c: intervening instructions must preserve the
                    // reveal population (Pump, DealDamage, GainLife). An intervening
                    // Clash or other reveal producer overwrites last_revealed_ids, and a
                    // Draw may be replaced by one (CR 614.6), so fail closed on unproved
                    // spans.
                    let span_safe = defs[target_idx + 1..]
                        .iter()
                        .all(|d| clause_preserves_reveal_population(&d.effect));
                    if !span_safe {
                        if let Effect::RevealUntil {
                            matched_disposition,
                            kept_destination,
                            rest_destination,
                            ..
                        } = &mut *defs[target_idx].effect
                        {
                            *matched_disposition = RevealUntilDisposition::RevealOnly;
                            *kept_destination = Zone::Library;
                            *rest_destination = Zone::Library;
                        }
                        defs.push(AbilityDefinition::new(
                            kind,
                            Effect::unimplemented(
                                "displaced_pile_placement_unsafe_span",
                                "all cards revealed this way",
                            ),
                        ));
                        return;
                    }

                    if let Effect::RevealUntil {
                        matched_disposition,
                        kept_destination,
                        rest_destination,
                        ..
                    } = &mut *defs[target_idx].effect
                    {
                        *matched_disposition = RevealUntilDisposition::RevealOnly;
                        *kept_destination = Zone::Library;
                        *rest_destination = Zone::Library;
                        let mut placement = AbilityDefinition::new(
                            kind,
                            Effect::ChangeZoneAll {
                                actor: crate::types::ability::LibraryInstructionActor::Controller,
                                origin: Some(Zone::Library),
                                destination,
                                // The cards this reveal revealed — those still in the
                                // library: a card an intervening replacement moved
                                // elsewhere (Swans's draw) is no longer part of the pile.
                                target: TargetFilter::LastRevealed,
                                enters_under: None,
                                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                                enters_attacking: false,
                                enter_with_counters: vec![],
                                conditional_enter_with_counters: vec![],
                                face_down_profile: None,
                                library_position: (destination == Zone::Library)
                                    .then_some(LibraryPosition::Bottom),
                                library_shuffle: Default::default(),
                                random_order: matches!(rest_order, DigRestOrder::Random),
                                host_restriction: None,
                            },
                        );
                        // An independent following instruction, performed on every
                        // branch of an intervening "instead" override.
                        placement.sub_link = SubAbilityLink::SequentialSibling;
                        defs.push(placement);
                        return;
                    }
                }
                patch_reveal_until_all_to_zone_recursively(
                    &mut defs[target_idx],
                    destination,
                    rest_order,
                );
            }
        }
        // CR 202.3 + CR 608.2c: "If its mana value is <comparator> <dynamic
        // quantity>, put it onto <zone>[. Otherwise, put it into <zone>]." —
        // populates the card-property-driven `kept_destination_if` branch
        // (Part in Friendship). `kept_destination` (the "otherwise" branch)
        // is refined only when the trailing "otherwise" clause was captured
        // in the same sentence; when the two sentences are separate
        // continuation chunks, the following bare "put it" chunk refines
        // `kept_destination` on its own (identical to the Songbirds'
        // Blessing "you may … / if you don't …" GAP-1 precedent).
        ContinuationAst::RevealUntilConditionalKept {
            filter,
            if_true_destination,
            otherwise_destination,
        } => {
            let Some(previous) = defs.last_mut() else {
                return;
            };
            if let Effect::RevealUntil {
                kept_destination,
                kept_destination_if,
                ..
            } = &mut *previous.effect
            {
                *kept_destination_if = Some((filter, if_true_destination));
                if let Some(otherwise) = otherwise_destination {
                    *kept_destination = otherwise;
                }
            }
        }
        // CR 406.3 + CR 701.20e: Rewrite the preceding private `Dig` (the
        // "look at the top N cards of <player>'s library" look step) into an
        // `Effect::ExileTop` so the looked-at card(s) actually leave the
        // library — the Gonti, Canny Acquisitor impulse idiom. `player`/`count`
        // were lifted from the `Dig` (with `ParentTarget` re-bound to the
        // triggering player) during recognition; `face_down` carries the
        // hidden-information suffix. ExileTop publishes a tracked set the
        // following `GrantCastingPermission(PlayFromExile)` binds to, so the
        // exiled card becomes playable.
        ContinuationAst::ExileLookedAtCard {
            player,
            count,
            face_down,
        } => {
            // `DigLook` is a LIVE predicate (`def_is_dig_look`) — it MUST be, and this
            // is the site that forces it: the rewrite below replaces the bound def's
            // effect IN PLACE, turning a `Dig` into an `ExileTop` with no change to
            // `defs.len()`. `observe`/`refresh` only run where the length changes, so a
            // cached registry would go on naming a def that is no longer a `Dig`.
            let Some(bound_index) = env.resolve(
                defs,
                super::assembly::AntecedentSelector::LastWithRole(
                    super::assembly::AntecedentRole::DigLook,
                ),
                None,
                super::assembly::OnMiss::Ignore,
            ) else {
                return;
            };
            // CR 608.2d: this rewrite replaces the whole Dig, so a budget on its
            // keep would be dropped; fail closed.
            if matches!(
                &*defs[bound_index].effect,
                Effect::Dig {
                    constraint: Some(_),
                    ..
                }
            ) {
                replace_with_unsupported_budgeted_keep(&mut defs[bound_index]);
                return;
            }
            *defs[bound_index].effect = Effect::ExileTop {
                player,
                count,
                position: crate::types::ability::LibraryPosition::Top,
                face_down,
                actor: crate::types::ability::LibraryInstructionActor::Controller,
            };
            // CR 608.2c + CR 401.1: "look at the top card of each player's library,
            // then exile those cards" — the `ScopedPlayer` owner marker set by
            // `parse_dig_library_owner` lifts this materialized `ExileTop` into a
            // per-player `player_scope: All` fan-out, the same shape the direct
            // "exile the top card of each player's library" path gets via the lift
            // in `parse_effect_chain_ir`. CR 102.2 + CR 102.3: the `Opponent`
            // owner marker ("each opponent's library", Lobelia) lifts the same way
            // into `player_scope: Opponent`. This is the symmetric materialization
            // seam: the direct path lifts where `parse_exile_ast` produces its
            // `ExileTop`, and this look-then-exile path lifts where the `Dig` is
            // back-patched into one. The lift survives assembly because this
            // back-patched def already passed the per-clause `player_scope` write,
            // and the current clause's write only touches its own def. The
            // after-scope play/cast tail (Extract Power's `CastFromZone`) is
            // detached by `split_player_scope_chain` and runs once for the
            // controller over the union of exiled cards.
            let d = &mut defs[bound_index];
            super::lift_distributive_exile_top_scope(&mut d.effect, &mut d.player_scope);
            // CR 406.3: "instructed to look at a card and then exile it face
            // down" — the looking player keeps the look. The rewrite above
            // erased the Dig look step, so chain the conceal that re-binds it
            // to the just-published exiled set; without it visibility redacts
            // the cards from their own controller. Scope: look access only.
            // Whether a trailing "cast from among them" can select and cast
            // during resolution (CR 608.2g) is a separate, still-open engine
            // defect, not claimed here. Face-up exile needs nothing (public).
            // The grantee is the recorded exiler — the controller in the
            // usual shape, the performing subject when one is named (Vulcan
            // Mind-Meld's "Target opponent looks … then exiles it").
            if face_down {
                append_conceal_sub_ability(
                    d,
                    PermissionGrantee::ObjectExiler,
                    TargetFilter::TrackedSet {
                        id: crate::types::identifiers::TrackedSetId(0),
                    },
                );
            }
        }
        // CR 702.75a + CR 406.3: "exile <N> of them face down" patches the
        // preceding private `Dig` into the Hideaway shape — the controller
        // selects exactly `count` looked-at cards and the `DigChoice` flow routes
        // them to exile. Mirror `database/hideaway.rs`: keep_count: count (1 for
        // Hideaway/Gonti, 2 for Black Cat), destination:Exile,
        // reveal stays false (CR 701.20e — the look was private), and chain a
        // `HideawayConceal` sub-ability to turn the chosen card face down and
        // link it to the source (so the trailing "you may cast that card ..."
        // permission, which reads the published tracked set / `ExiledBySource`,
        // binds to the dug card). Without this fusion the Dig short-circuited as
        // a keep_count:0 pure-peek and a sibling `ChangeZone { ParentTarget }`
        // exiled the trigger source itself (#1146).
        ContinuationAst::ExileLookedAtCardsFaceDown {
            count,
            enter_with_counters,
        } => {
            // Same `DigLook` antecedent as `ExileLookedAtCard` above — the two scans
            // this replaces had byte-identical predicates, so they name ONE role, not
            // two. LIVE, not cached: `append_conceal_sub_ability` nests a `sub_ability`
            // in place, which preserves `defs.len()` and so is invisible to `refresh`.
            let Some(bound_index) = env.resolve(
                defs,
                super::assembly::AntecedentSelector::LastWithRole(
                    super::assembly::AntecedentRole::DigLook,
                ),
                None,
                super::assembly::OnMiss::Ignore,
            ) else {
                return;
            };
            let previous = &mut defs[bound_index];
            let budgeted_keep_unsupported = match &mut *previous.effect {
                Effect::Dig {
                    keep_count,
                    up_to,
                    destination,
                    rest_destination,
                    rest_split_top_count,
                    rest_remainder,
                    constraint,
                    ..
                } => {
                    *keep_count = Some(count);
                    *up_to = false;
                    *destination = Some(Zone::Exile);
                    // CR 701.20e + CR 608.2c: "exile one of them face down"
                    // names where the chosen card goes and says nothing about
                    // the others, which stay in the library until a later
                    // clause moves them (Siphon Insight: "put the other on the
                    // bottom of that library").
                    *rest_remainder = declared_selection_remainder(
                        *destination,
                        *keep_count,
                        *rest_destination,
                        rest_split_top_count.is_some(),
                    );
                    // CR 608.2d: an exact exile keep may have no set within an
                    // earlier clause's budget.
                    unsupported_budgeted_keep(constraint.as_ref(), *up_to, *keep_count)
                }
                _ => unreachable!(),
            };
            if budgeted_keep_unsupported {
                replace_with_unsupported_budgeted_keep(previous);
                return;
            }
            // CR 406.3 + CR 608.2c: the looking player, the ability's controller, keeps the look.
            append_conceal_sub_ability(
                previous,
                PermissionGrantee::AbilityController,
                TargetFilter::ParentTarget,
            );
            // CR 122.1: a "... face down with a <type> counter on it" rider (The
            // Dragon-Kami Reborn) places the counters on the CHOSEN dug card.
            // Append after the conceal so each `PutCounter { ParentTarget }`
            // inherits the same bound target (the chosen exiled card) — without
            // this the counters rode a discarded sibling `ChangeZone`.
            append_counter_riders_sub_abilities(previous, enter_with_counters);
        }
        ContinuationAst::ChooseAndSacrificeRestFilter { sacrifice_filter } => {
            let Some(filter) = sacrifice_filter else {
                return;
            };
            let Some(previous) = defs.last_mut() else {
                return;
            };
            if let Effect::ChooseAndSacrificeRest {
                sacrifice_filter: existing,
                ..
            } = &mut *previous.effect
            {
                *existing = filter;
            }
        }
    }
}

/// CR 406.3 + CR 608.2c: append at the deepest sub a conceal that flips the just-exiled card(s)
/// face down and binds their look to `grantee`. `target` names the exiled cards:
/// `ParentTarget` for the Dig-choice flow (the chosen card), the just-published
/// set sentinel for the look-then-exile-all rewrite (ExileTop publishes a set
/// but binds no targets).
fn append_conceal_sub_ability(
    previous: &mut AbilityDefinition,
    grantee: PermissionGrantee,
    target: TargetFilter,
) {
    let conceal = Box::new(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::HideawayConceal {
            target,
            grantee: Some(grantee),
        },
    ));
    let mut cursor = previous;
    while cursor.sub_ability.is_some() {
        cursor = cursor
            .sub_ability
            .as_mut()
            .expect("sub_ability checked above");
    }
    cursor.sub_ability = Some(conceal);
}

/// CR 122.1 + CR 702.75a: Append the exile-rider's counters onto the fused
/// Hideaway exile. Each `PutCounter { target: ParentTarget }` link inherits the
/// continuation chain's bound target (the chosen dug card the `DigChoice` flow
/// routed to exile), so the whole chain places counters on the ONE card the
/// player selected — mirroring `lower_put_counter_list`'s `ParentTarget` chain.
/// Appended at the deepest sub (after the conceal) so it runs once the chosen
/// card is exiled face down. No-op for the bare Gonti form (empty `entries`).
fn append_counter_riders_sub_abilities(
    dig: &mut AbilityDefinition,
    entries: Vec<(CounterType, QuantityExpr)>,
) {
    // Build the counter chain right-to-left so each link owns its successor.
    let mut chain: Option<Box<AbilityDefinition>> = None;
    for (counter_type, count) in entries.into_iter().rev() {
        let mut def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::PutCounter {
                counter_type,
                count,
                target: TargetFilter::ParentTarget,
            },
        );
        def.sub_ability = chain;
        chain = Some(Box::new(def));
    }
    let Some(chain) = chain else {
        return;
    };
    let mut cursor = dig;
    while cursor.sub_ability.is_some() {
        cursor = cursor
            .sub_ability
            .as_mut()
            .expect("sub_ability checked above");
    }
    cursor.sub_ability = Some(chain);
}

fn apply_search_destination_to_ability_chain(
    ability: &mut AbilityDefinition,
    destination: Zone,
    enter_tapped: bool,
    enters_under: Option<ControllerRef>,
) {
    let mut cursor = Some(ability);
    while let Some(sub_ability) = cursor {
        if let Effect::ChangeZone {
            origin: Some(Zone::Library),
            destination: existing_destination,
            enter_tapped: existing_enter_tapped,
            enters_under: existing_enters_under,
            ..
        } = &mut *sub_ability.effect
        {
            *existing_destination = destination;
            *existing_enter_tapped =
                crate::types::zones::EtbTapState::from_legacy_bool(enter_tapped);
            // CR 110.2a: only overwrite when the clause specified a controller, so a value set by an earlier clause is preserved.
            if enters_under.is_some() {
                *existing_enters_under = enters_under.clone();
            }
        }
        cursor = sub_ability.sub_ability.as_deref_mut();
    }
}

/// CR 608.2c + CR 701.20b: True for "put the rest …" clauses that move the
/// revealed-library remainder after a per-category exile. False for the distinct
/// exiled-card tail ("put the rest of the exiled cards …"), which must bind to
/// `ExiledBySource` instead of `LastRevealed` / chain `TrackedSet`.
fn put_rest_targets_revealed_remainder(lower: &str) -> bool {
    nom_primitives::scan_contains(lower, "put the rest")
        && !nom_primitives::scan_contains(lower, "of the exiled cards")
        && !nom_primitives::scan_contains(lower, "of those exiled cards")
}

/// CR 701.20a + CR 608.2c: True when a trailing PutRest must become an explicit
/// `LastRevealed` sibling rather than patching `Dig.rest_destination`. Matches
/// reveal-only Digs already at `keep_count: 0` and dynamic-count reveal Digs
/// that assembly demotes to `keep_count: 0` after continuations are applied.
fn dig_needs_last_revealed_rest_sibling(effect: &Effect) -> bool {
    match effect {
        Effect::Dig {
            keep_count: Some(0),
            reveal: true,
            ..
        } => true,
        Effect::Dig {
            keep_count: None,
            reveal: true,
            filter: TargetFilter::Any,
            count,
            ..
        } => !matches!(count, QuantityExpr::Fixed { .. }),
        _ => false,
    }
}

/// CR 608.2c + CR 701.20a/701.20e: the deterministic "put ALL <filter> from
/// among them onto [destination]" mass route. Mirrors the dispatch condition in
/// `resolve_dig` (`raw_keep_num == u32::MAX && !is_up_to`, with a concrete kept
/// destination): "any number" lowers to the same unbounded sentinel but with
/// `up_to == true`, so it takes the ordinary selection route instead.
pub(super) fn is_mass_put_all(
    keep_count: Option<u32>,
    up_to: bool,
    kept_destination: Option<Zone>,
) -> bool {
    keep_count == Some(u32::MAX) && !up_to && kept_destination.is_some()
}

/// CR 401.4: whether a Dig's EFFECTIVE remainder split names a shape the Dig
/// resolver cannot honor, so the lowering must fail closed rather than let it
/// silently reach the library bottom or hand the owner an arrangement the card
/// does not grant. Evaluated on the final fields of the lowered Dig — after
/// inheritance into an "instead" alternative and after any later "put the rest
/// …" patch — never on the clause that first spoke about the remainder.
///
/// - The mass put-all route places the remainder through the uniform bottom
///   route and threads no split (`resolve_mass_put_all`).
/// - A kept-to-library reorder ("put that card on top of your library and the
///   rest on the bottom", Fertile Thicket) has already named both positions;
///   the resolver deliberately does not consult a split on that branch.
/// - A "random order" remainder is shuffled and then parked for the owner's
///   own arrangement (`split_rest_pile_or_park`). CR 401.4 gives the owner that
///   arrangement, but the card's "in a random order" overrides it (CR 101.1),
///   so no arrangement may be offered.
/// - A remainder in a library the controller may not own:
///   `split_rest_pile_or_park` hands its CR 401.4 arrangement to that
///   library's owner, but a card's "in any order" is an instruction its
///   controller follows (CR 608.2c; Sealed Fate ruling: "The controller of
///   this spell decides the order of the cards on the library."), so no
///   arrangement may be offered to the owner.
pub(super) fn unsupported_rest_split(
    library: &TargetFilter,
    has_split: bool,
    order: DigRestOrder,
    keep_count: Option<u32>,
    up_to: bool,
    kept_destination: Option<Zone>,
) -> bool {
    has_split
        && (*library != TargetFilter::Controller
            || order == DigRestOrder::Random
            || kept_destination == Some(Zone::Library)
            || is_mass_put_all(keep_count, up_to, kept_destination))
}

/// The strict unsupported receipt for [`unsupported_rest_split`] shapes.
pub(super) fn unsupported_rest_split_effect() -> Effect {
    Effect::unimplemented(
        "dig_rest_split_unsupported_shape",
        "put the rest on top of your library",
    )
}

// Single source of truth for the receipt name; tests compare against the const (Gate A family E).
pub(super) const DOUBLE_KEEP_UNSUPPORTED_SHAPE: &str = "dig_second_keep_unsupported_shape";

/// The strict unsupported receipt for a further from-among keep clause the
/// Dig cannot sequence: a second keep after a first keep that is not a real
/// routed keep (a demoted look-only root, a reveal-only form), or a third
/// keep (no printed card). Replaces the whole Dig so the card stays honestly
/// red instead of silently dropping the later selection.
pub(super) fn unsupported_double_keep_effect() -> Effect {
    Effect::unimplemented(
        DOUBLE_KEEP_UNSUPPORTED_SHAPE,
        "a further from-among keep this dig cannot sequence",
    )
}

// Single source of truth for the receipt name; tests compare against the const (Gate A family E).
pub(super) const BUDGETED_KEEP_UNSUPPORTED_SHAPE: &str = "dig_budgeted_keep_unsupported_shape";

/// CR 608.2d + CR 107.1c: whether a Dig's keep fields (`constraint`, `up_to`,
/// `keep_count`) carry a whole-set budget on a keep that does not always have
/// a legal choice, or that the Dig resolver would settle without the choice
/// the budget is validated at. Accepted: an "or less" budget on an up-to keep
/// of a literal count above zero ("up to N", "any number"), where the empty
/// set is always legal. Evaluated on the final fields of the lowered Dig,
/// wherever a clause rewrites its keep.
pub(super) fn unsupported_budgeted_keep(
    constraint: Option<&ChooseFromZoneConstraint>,
    up_to: bool,
    keep_count: Option<u32>,
) -> bool {
    let Some(constraint) = constraint else {
        return false;
    };
    match constraint {
        ChooseFromZoneConstraint::TotalManaValue {
            comparator: Comparator::LE,
            ..
        } => !(up_to && keep_count.is_some_and(|keep| keep > 0)),
        ChooseFromZoneConstraint::TotalManaValue { .. }
        | ChooseFromZoneConstraint::DistinctCardTypes { .. }
        | ChooseFromZoneConstraint::SharesQualities { .. } => true,
    }
}

/// The strict unsupported receipt for [`unsupported_budgeted_keep`] shapes and
/// for a budget on a keep with no carrier (a second keep, the PriorLook choice,
/// the milled set).
pub(super) fn unsupported_budgeted_keep_effect() -> Effect {
    Effect::unimplemented(
        BUDGETED_KEEP_UNSUPPORTED_SHAPE,
        "a total mana value budget on a keep this dig cannot enforce",
    )
}

fn replace_with_unsupported_budgeted_keep(def: &mut AbilityDefinition) {
    *def.effect = unsupported_budgeted_keep_effect();
    def.sub_ability = None;
    def.else_ability = None;
    def.forward_result = false;
}

// Single source of truth for the receipt name; tests compare against the const (Gate A family E).
pub(super) const CONDITIONAL_SECOND_KEEP_UNSUPPORTED_SHAPE: &str =
    "dig_conditional_second_keep_unsupported_shape";

/// CR 608.2c: the strict unsupported receipt for a CONDITIONAL second keep
/// ("If you don't, put a card from among them into your hand" — Planar
/// Genesis): a sibling effect pushed beside the Dig — never stored on its
/// unconditional `second_keep` carrier — so the card stays honestly red
/// instead of silently offering the keep unconditionally. A sibling of
/// [`DOUBLE_KEEP_UNSUPPORTED_SHAPE`], not a reuse — the conditional gap needs
/// distinct coverage attribution.
pub(super) fn conditional_second_keep_effect() -> Effect {
    Effect::unimplemented(
        CONDITIONAL_SECOND_KEEP_UNSUPPORTED_SHAPE,
        "a conditional from-among second keep this dig cannot gate",
    )
}

/// CR 701.20e + CR 608.2c: the remainder a selection clause declares for the
/// look-at Dig it completes (issue #7754, Through the Forest Gate: "put any
/// number of land cards from among them onto the battlefield tapped, then
/// shuffle").
///
/// Looking at cards does not move them (CR 701.20e). A clause that names where
/// the chosen cards go — out of the library or back on top of it — and names
/// no destination or split for the others (`rest_destination` is the remainder
/// instruction in force after this clause, including one an earlier clause
/// already declared) leaves those others in the library in their existing
/// order: `StayInLibrary`. A named remainder, a split, a selection that keeps
/// nothing, or one that routes no chosen card is a `Route`.
///
/// Evaluated where the selection is declared — the `DigFromAmong` and
/// `ExileLookedAtCardsFaceDown` continuations, and the "instead" alternative
/// built from a from-among clause (`conditions.rs`) — so the policy is lowered
/// once, during assembly. A later "put the rest …" clause owns the remainder by
/// re-declaring it as a route (`patch_rest_destination_recursively`).
pub(super) fn declared_selection_remainder(
    kept_destination: Option<Zone>,
    keep_count: Option<u32>,
    rest_destination: Option<Zone>,
    has_rest_split: bool,
) -> DigRestRemainder {
    if kept_destination.is_some()
        && keep_count != Some(0)
        && rest_destination.is_none()
        && !has_rest_split
    {
        DigRestRemainder::StayInLibrary
    } else {
        DigRestRemainder::Route
    }
}

// Single source of truth for the receipt name; tests compare against the const.
const REVEALED_PUT_COMPLEMENT_UNBOUND: &str = "revealed_put_complement_unbound";

/// CR 608.2c + CR 701.20a: whether `effect`'s rest pile is exactly "the cards
/// revealed this way that weren't put into `put_zone`" when that pile goes to
/// `rest_zone`. A public `Dig` qualifies when its single kept partition went to
/// `put_zone` (a second keep is another partition the complement would include).
/// A single-hit `RevealUntil` qualifies only as an optional put whose accept zone
/// is `put_zone` and whose decline zone is the rest zone (Genesis Storm); a
/// mandatory kept clause has no printed card in this class and fails closed.
fn rest_pile_is_put_complement(effect: &Effect, put_zone: Zone, rest_zone: Zone) -> bool {
    match effect {
        Effect::Dig {
            reveal: true,
            destination: Some(kept),
            second_keep: None,
            ..
        } => *kept == put_zone,
        Effect::RevealUntil {
            matched_disposition: RevealUntilDisposition::KeepEach,
            kept_destination_if: None,
            kept_optional_to: Some(accept),
            kept_destination,
            ..
        } => *accept == put_zone && *kept_destination == rest_zone,
        _ => false,
    }
}

/// Recursively patch `rest_destination` on Dig/RevealUntil effects reachable from
/// `def` via `else_ability`. CR 608.2c: When a preceding def is a conditional
/// "instead" wrapper (new_def with `else_ability = base_def`), a trailing
/// "Put the rest on the bottom..." clause applies to both the alternative and
/// base branches — neither branch is selected until resolution.
fn patch_rest_destination_recursively(
    def: &mut AbilityDefinition,
    destination: Zone,
    reorder_all: bool,
    rest_order: DigRestOrder,
) {
    let mut unsupported_split = false;
    match &mut *def.effect {
        Effect::Dig {
            player,
            keep_count,
            up_to,
            destination: kept_destination,
            rest_destination,
            rest_remainder,
            rest_split_top_count,
            rest_order: dig_rest_order,
            ..
        } => {
            if reorder_all {
                *kept_destination = Some(Zone::Library);
                *rest_destination = Some(Zone::Library);
            } else if rest_destination.is_none() {
                *rest_destination = Some(destination);
            }
            // CR 608.2c: the printed "put the rest …" instruction owns the
            // remainder, replacing a silent one an earlier from-among clause
            // declared (Follow the Lumarets patches both of its branches).
            *rest_remainder = DigRestRemainder::Route;
            *dig_rest_order = rest_order;
            // CR 401.4: a later order patch can pair a remainder split an
            // earlier clause installed with a random order the split resolver
            // cannot honor; validate the effective remainder (see
            // `unsupported_rest_split`).
            unsupported_split = unsupported_rest_split(
                player,
                rest_split_top_count.is_some(),
                *dig_rest_order,
                *keep_count,
                *up_to,
                *kept_destination,
            );
        }
        Effect::RevealUntil {
            rest_destination,
            rest_order: effect_rest_order,
            ..
        } => {
            *rest_destination = destination;
            *effect_rest_order = rest_order;
        }
        _ => {}
    }
    if unsupported_split {
        *def.effect = unsupported_rest_split_effect();
    }
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        patch_rest_destination_recursively(sub, destination, reorder_all, rest_order);
    }
    if let Some(else_def) = def.else_ability.as_deref_mut() {
        patch_rest_destination_recursively(else_def, destination, reorder_all, rest_order);
    }
}

/// Recursively patch `kept_destination`, `rest_destination`, and `rest_order` on RevealUntil effects
/// reachable from `def` via `sub_ability` or `else_ability`.
fn patch_reveal_until_all_to_zone_recursively(
    def: &mut AbilityDefinition,
    destination: Zone,
    rest_order: crate::types::ability::DigRestOrder,
) {
    if let Effect::RevealUntil {
        kept_destination,
        rest_destination,
        rest_order: effect_rest_order,
        ..
    } = &mut *def.effect
    {
        *kept_destination = destination;
        *rest_destination = destination;
        *effect_rest_order = rest_order;
    }
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        patch_reveal_until_all_to_zone_recursively(sub, destination, rest_order);
    }
    if let Some(else_def) = def.else_ability.as_deref_mut() {
        patch_reveal_until_all_to_zone_recursively(else_def, destination, rest_order);
    }
}

pub(super) fn continuation_absorbs_current(
    continuation: &ContinuationAst,
    current_effect: &Effect,
) -> bool {
    match continuation {
        ContinuationAst::RevealHandFilter { .. } => {
            matches!(current_effect, Effect::RevealHand { .. })
        }
        ContinuationAst::ManaRestriction { .. }
        | ContinuationAst::ManaGrant { .. }
        | ContinuationAst::CounterSourceStatic { .. }
        | ContinuationAst::CounterSourceRiderUnreadable { .. }
        | ContinuationAst::CounterSourceRiderDestroy
        | ContinuationAst::CounterSpellZoneRedirect { .. } => true,
        // CR 707.10c: recognition was already gated on a preceding CopySpell in
        // parse_followup_continuation_ast, so absorption is unconditional —
        // identical to the CounterSourceStatic precedent.
        ContinuationAst::CopyMayRetarget { .. } => true,
        ContinuationAst::SelfCostKeywordCostClarification => true,
        ContinuationAst::SearchDestination { .. } => false,
        ContinuationAst::SuspectLastCreated => matches!(current_effect, Effect::Suspect { .. }),
        ContinuationAst::GoadLastCreated { .. } => true,
        // Recognition was gated on a preceding player choice and admitted on its
        // per-object shape (oracle_effect::mod), so the clause is always absorbed
        // into its handoff.
        ContinuationAst::ChoiceAssignmentGainsControl => true,
        ContinuationAst::CantRegenerate { .. } => true,
        // CR 116.2c: recognition was already gated on a preceding
        // continuous-effect-installing `GenericEffect`, so absorption is
        // unconditional. Full absorption is REQUIRED, not merely convenient: the
        // clause grants a LATER special action and performs nothing at
        // resolution, so any def it emitted would be wrong — which is precisely
        // what the mandatory `Effect::PayCost` it replaces was.
        ContinuationAst::EndEffectCost { .. } => true,
        // CR 120.4a: recognition was gated on a preceding DealDamage, so the
        // rider is always absorbed into that effect (never a standalone effect).
        ContinuationAst::ExcessDamageToController { .. } => true,
        ContinuationAst::PutRest { .. } => true,
        // CR 701.20a + CR 701.20e: recognition is gated on a preceding reveal
        // instruction, and lowering appends the explicit `LastRevealed`
        // complement move as its own instruction.
        ContinuationAst::RevealedRemainder { .. } => true,
        ContinuationAst::ChooseFromExile { .. } => true,
        ContinuationAst::SearchRevealResult => true,
        ContinuationAst::SearchResultClauseHandled => true,
        ContinuationAst::ExileSearchResultFaceDown => true,
        ContinuationAst::PutChoiceRemainderOnBottom => true,
        ContinuationAst::ChoicePartitionDestinations { .. } => true,
        ContinuationAst::PutChosenCardsAtLibraryPosition { .. } => true,
        // Recognition is gated on a self multi-zone SearchLibrary, and lowering
        // appends its `ChangeZoneAll` child. It is therefore safe to absorb the
        // clause rather than emit an `Unimplemented` sibling.
        ContinuationAst::ExileSearchRemainder => true,
        ContinuationAst::BecomesPlotted => true,
        ContinuationAst::BecomesForetold => true,
        ContinuationAst::EntersTappedAttacking { .. } => true,
        ContinuationAst::TokenEntersWithCounters { .. } => true,
        // CR 608.2c: recognition was gated on a preceding Token effect, and the
        // lowering appends the placement under it (or fails closed).
        ContinuationAst::PutCountersOnLastCreated { .. } => true,
        ContinuationAst::TokenSourcePowerToughness { .. } => true,
        // Recognition was gated on the preceding copy effect each one patches.
        ContinuationAst::CopyTokenExceptions { .. } | ContinuationAst::BecomeCopyExchange => true,
        ContinuationAst::DigFromAmong { .. }
        | ContinuationAst::DigFromAmongFilterUnreadable { .. } => true,
        ContinuationAst::FaceDownProfileSpec { .. } => true,
        // CR 303.4f: recognition was gated on a preceding battlefield
        // `ChangeZoneAll`; lowering patches it or fails closed.
        ContinuationAst::ChangeZoneHostRestriction { .. } => true,
        ContinuationAst::GrantExtraTurnAfterControlledTurn => true,
        ContinuationAst::RevealUntilKept { .. } => true,
        ContinuationAst::RevealUntilAllToZone { .. } => true,
        ContinuationAst::RevealUntilConditionalKept { .. } => true,
        // Recognition was already gated on a preceding `Dig` in
        // parse_followup_continuation_ast; the "exile it [face down]" clause is
        // folded into that Dig (rewritten to ExileTop) and emits no sibling def.
        ContinuationAst::ExileLookedAtCard { .. } => true,
        // Recognition was already gated on a preceding `Dig`; the "exile <N> of
        // them face down" clause patches that Dig (keep_count: count / Exile) and
        // pushes the conceal sub-ability — it emits no sibling def.
        ContinuationAst::ExileLookedAtCardsFaceDown { .. } => true,
        ContinuationAst::ChooseAndSacrificeRestFilter { .. } => true,
    }
}

pub(super) fn parse_intrinsic_continuation_ast(
    text: &str,
    effect: &Effect,
    full_text: &str,
    ctx: &ParseContext,
) -> Option<ContinuationAst> {
    match effect {
        Effect::SearchLibrary { split, reveal, .. } => {
            // CR 701.23a + CR 608.2c: When the search carries a split destination
            // (cultivate-class "put one onto the battlefield tapped and the other
            // into your hand"), the partition is handled at resolution by the
            // `SearchPartitionChoice` flow. Suppress the flat default ChangeZone
            // here so the found set is not collapsed to a single battlefield move
            // (mirrors the `has_positional_put` suppression below).
            if split.is_some() {
                return None;
            }
            let full_lower = full_text.to_ascii_lowercase();
            // CR 400.7 + CR 701.23 + CR 701.24: Name-hate compounds ("search … graveyard,
            // hand, and library … with the same name as that {creature,spell,…} and exile
            // them"). The mandatory "all cards" form lowers to
            // `ChangeZoneAll { SameNameAsParentTarget }` (NOT SearchLibrary) and handles
            // the exile itself — suppress the generic put/exile step for it. The
            // interactive "any number" / "up to N" forms DO lower to `SearchLibrary`
            // (§9 R1 / D2) and need this intrinsic `ChangeZone { Exile }` destination to
            // remove the found set, so do NOT suppress them.
            if matches!(
                super::imperative::try_parse_multi_zone_same_name_exile(&full_lower),
                Some((_, MultiZoneExileQuantifier::All))
            ) {
                return None;
            }
            // CR 608.2c: Conditional result destinations ("put it onto the
            // battlefield tapped if it's a land card. Otherwise, put it into
            // your hand" — Archdruid's Charm) are represented by the parsed
            // conditional ChangeZone/else branch. Do not synthesize the
            // unconditional SearchDestination continuation ahead of that branch.
            if has_conditional_search_result_destination(&full_lower) {
                return None;
            }
            // CR 701.24b + CR 608.2c: If later clauses put the found card(s) in a
            // specified library position, suppress the default ChangeZone(→Hand).
            // The found cards stay outside the shuffled subset, and the separate
            // PutAtLibraryPosition effect applies the later positional instruction.
            let has_positional_put = has_search_result_library_position_restatement(&full_lower);
            if has_positional_put {
                return None;
            }
            // CR 701.24b: the found cards stay in the library until that partition moves them.
            if has_choice_partition_destinations(&full_lower) {
                return None;
            }
            let lower = text.to_lowercase();
            let attach_host = if nom_primitives::scan_contains(&full_lower, "attached to")
                || nom_primitives::scan_contains(&lower, "attached to")
            {
                parse_search_attach_host(&full_lower)
                    .map(|(host, _)| host)
                    .or(Some(TargetFilter::Any))
            } else {
                None
            };
            // CR 701.23a + CR 701.18a: Scan "onto the battlefield tapped" across
            // the whole sentence (full_lower) so the destination compound's
            // "enters tapped" modifier is detected even when the put-step is
            // in a sibling clause (Assassin's Trophy-style split).
            let enter_tapped = nom_primitives::scan_contains(&full_lower, "battlefield tapped");

            // Safety net: verify the clause splitter correctly separated all boundaries.
            // If this fires, a verb is missing from starts_clause_text() or the splitter's
            // search_start guard is incorrectly suppressing a split.
            // CR 701.18a: Shuffle clauses are part of the search compound action —
            // both "shuffle" and "that player shuffles" are valid terminators.
            #[cfg(debug_assertions)]
            if let Some(then_pos) = lower.rfind(", then ") {
                let after_then = lower[then_pos + ", then ".len()..].trim_end_matches('.');
                let is_shuffle_clause = alt((
                    value((), tag::<_, _, OracleError<'_>>("shuffle")),
                    value((), tag("that player shuffles")),
                ))
                .parse(after_then)
                .is_ok();
                if !is_shuffle_clause {
                    debug_assert!(
                        !starts_clause_text(after_then),
                        "Unsplit clause boundary in SearchLibrary continuation: \
                         ', then {}' — check starts_clause_text() for missing verb",
                        after_then,
                    );
                }
            }
            // CR 701.23a + CR 701.18a: The "put [it] onto the battlefield" /
            // "put [it] into your hand" destination clause for a library search
            // compound lives in the same sentence as the search, but may have
            // been split into a subsequent chunk by the comma-splitter (e.g.,
            // "search their library for a basic land card, put it onto the
            // battlefield, then shuffle"). Use full_lower so we scan across the
            // whole sentence rather than only the chunk containing "search".
            // CR 608.2c: the put-step is read from the search clause on, so an earlier
            // sentence's destination is never taken for it.
            let from_search = nom_primitives::scan_at_word_boundaries(&full_lower, |i: &str| {
                peek(tag(lower.as_str()))
                    .parse(i)
                    .map(|(from, _)| (from, from))
            })
            .unwrap_or(full_lower.as_str());
            // CR 701.23a: No stated destination means the found card is not moved.
            let destination = super::search::parse_stated_search_destination(from_search)?;
            Some(ContinuationAst::SearchDestination {
                destination,
                enter_tapped,
                // CR 110.2a: the SAME span (`full_lower`) as the
                // single-literal `scan_contains` this replaces — no widening.
                // `You`-wins makes the fold byte-for-byte non-regressive. This
                // seam has no object filter of its own (the found card is not
                // a parsed `TargetFilter` here), so the CR 108.3
                // moved-object-owner source can never fire: only a mapped,
                // `ParseContext`-declared referent binds. The one dangerous
                // scope value at this seam (`TargetPlayer`, which `filter.rs`
                // resolves to the FIRST player target of an unrelated slot) is
                // refused inside `map_relative_player_scope`, so the seam
                // needs no special-casing of its own.
                enters_under: bind_control_clause(
                    fold_control_clauses(&full_lower),
                    name_entry_control_antecedent(None, ctx),
                    ctx.entry_controller_for(destination),
                ),
                reveal: *reveal,
                attach_host,
                actor: Default::default(),
                entry_counters: Vec::new(),
            })
        }
        _ => None,
    }
}

/// CR 608.2c + CR 608.2k: Parse a Dig continuation's reveal/put filter with
/// the enclosing context, so anaphoric references bind to a triggering subject
/// when one exists.
fn parse_dig_from_among_filter<'a>(
    filter_text: &'a str,
    ctx: &mut ParseContext,
) -> (TargetFilter, &'a str) {
    // Preserve the unfiltered form for a bare card noun or no noun.
    if let Ok((rest, _)) = all_consuming(alt((
        tag::<_, _, OracleError<'_>>("cards"),
        tag("card"),
        tag("of them"),
        eof,
    )))
    .parse(filter_text)
    {
        (TargetFilter::Any, rest)
    } else {
        parse_target_with_ctx(filter_text, ctx)
    }
}

pub(super) const UNREADABLE_DIG_FILTER: &str = "dig_from_among_filter";

pub(super) fn unreadable_dig_filter(fragment: String) -> Effect {
    Effect::unimplemented(UNREADABLE_DIG_FILTER, fragment)
}

// Keep the ability and effect temporaries off the shared continuation frame.
#[inline(never)]
fn append_unreadable_dig_filter(
    defs: &mut Vec<AbilityDefinition>,
    kind: AbilityKind,
    fragment: String,
) {
    defs.push(AbilityDefinition::new(
        kind,
        unreadable_dig_filter(fragment),
    ));
}

/// The verb heading a dig keep clause.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DigKeepVerb {
    Put,
    Return,
    Reveal,
    Exile,
}

/// "[you may] put/return/reveal/exile " heading a dig keep clause. The
/// optional "you may " is returned so each keep form decides what it means.
fn parse_dig_keep_lead(input: &str) -> OracleResult<'_, (Option<&str>, DigKeepVerb)> {
    (
        opt(tag("you may ")),
        alt((
            value(DigKeepVerb::Put, tag("put ")),
            value(DigKeepVerb::Return, tag("return ")),
            value(DigKeepVerb::Reveal, tag("reveal ")),
            value(DigKeepVerb::Exile, tag("exile ")),
        )),
    )
        .parse(input)
}

/// CR 701.20e + CR 608.2c: Parse "put/return up to N [filter] from among
/// them/those cards onto the battlefield / into your hand / to your hand" into
/// a DigFromAmong continuation that patches the preceding Dig effect. The
/// player follows the Oracle text instructions in written order (CR 608.2c).
///
/// Also handles "put N of them into your hand [and the rest on the bottom]" — the simpler
/// form used by Impulse, Stock Up, Dig Through Time, etc. where no filter is specified.
///
/// CR 202.3 + CR 107.3i: A trailing "where X is <expression>" defining clause
/// (Birthing Ritual: "put a creature card with mana value X or less from among
/// those cards onto the battlefield, where X is 1 plus the sacrificed
/// creature's mana value") binds the literal `X` in the filter's `Cmc` bound.
/// The where-clause is stripped up front and applied to the parsed filter via
/// the shared `apply_where_x_to_filter` building block, so the `Cmc` bound
/// resolves against the sacrificed creature's mana value rather than staying an
/// unbounded `QuantityRef::Variable("X")`.
///
/// Examples:
/// - "put up to two creature cards with mana value 3 or less from among them onto the battlefield"
/// - "put a creature card from among them into your hand"
/// - "return a permanent card from among them to your hand"
/// - "you may reveal a creature card from among them and put it into your hand"
/// - "put two of them into your hand and the rest on the bottom of your library in any order"
/// - "put two of those cards into your hand"
pub(super) fn parse_dig_from_among(
    lower: &str,
    original: &str,
    ctx: &mut ParseContext,
) -> Option<ContinuationAst> {
    // CR 202.3 + CR 107.3i: Strip a trailing "where X is <expression>" defining
    // clause before destination/count/filter parsing. `where_x_expression`
    // (when present) is applied to the parsed filter at the end.
    let (lower, where_x_expression) = if original.len() == lower.len() {
        let (stripped, where_x) = strip_trailing_where_x(TextPair::new(original, lower));
        (stripped.lower, where_x)
    } else {
        (lower, None)
    };
    // CR 608.2c: A reflexive "if you do, " conditional prefix (Birthing Ritual:
    // "...sacrifice a creature. If you do, you may put a creature card ...")
    // rides on the followup clause text — the `IfYouDo` condition is lifted
    // onto the lowered def elsewhere. Strip the leading `if <cond>, ` so the
    // count/filter combinators see the bare imperative they expect.
    let lower = match (
        tag::<_, _, OracleError<'_>>("if "),
        take_until::<_, _, OracleError<'_>>(", "),
        tag::<_, _, OracleError<'_>>(", "),
    )
        .parse(lower)
    {
        Ok((rest, _)) => rest,
        Err(_) => lower,
    };
    // Determine kept-cards destination. `None` is the reveal-only form (Zimone's
    // Experiment): "reveal up to N <filter> cards from among them, then put the
    // rest on the bottom" — the kept cards are NOT auto-routed; subsequent
    // sub_abilities route them by type via `TargetFilter::TrackedSetFiltered`.
    let (destination, enter_tapped, enters_attacking) = parse_dig_kept_destination(lower);
    // CR 122.6 + CR 614.1c: entry counters from a "with ... counter(s) on it"
    // tail on this keep clause — moved (not cloned) into whichever return
    // below fires; exactly one can.
    let enter_with_counters = parse_dig_keep_entry_counters(lower);

    // CR 701.17c + CR 608.2c: "return a card milled this way to your hand"
    // is the same tracked-set continuation as "from among the milled cards",
    // but its filter appears before the "milled this way" marker rather than
    // before "from among".
    if let Ok((_, before_milled)) =
        take_until::<_, _, OracleError<'_>>("milled this way").parse(lower)
    {
        let before_milled = before_milled.trim();
        // CR 701.20a vs 701.20e: capture whether the stripped verb is "reveal"
        // (public) so the patch arm promotes the Dig to `reveal: true`.
        let (after_put, prefix_optional, reveal_verb) = if let Ok((rest, is_reveal)) = alt((
            value(false, tag::<_, _, OracleError<'_>>("you may put ")),
            value(true, tag("you may reveal ")),
            value(false, tag("you may return ")),
        ))
        .parse(before_milled)
        {
            (rest, true, is_reveal)
        } else if let Ok((rest, is_reveal)) = alt((
            value(false, tag::<_, _, OracleError<'_>>("put ")),
            value(false, tag("puts ")),
            value(true, tag("reveal ")),
            value(false, tag("return ")),
        ))
        .parse(before_milled)
        {
            (rest, false, is_reveal)
        } else {
            (before_milled, false, false)
        };

        // CR 701.17c: A mass quantifier ("put all/each creature cards milled this
        // way ...") moves the entire matching set, not a bounded count. Try it
        // before the count cascade so it lowers to a `ChangeZoneAll`.
        let (after_put_q, mass) =
            match alt((tag::<_, _, OracleError<'_>>("all "), tag("each "))).parse(after_put) {
                Ok((rest, _)) => (rest, true),
                Err(_) => (after_put, false),
            };

        let (quantity, filter_text) = if mass {
            (PutCount::All, after_put_q)
        } else if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("up to ").parse(after_put) {
            if let Ok((remainder, n)) = nom_primitives::parse_number.parse(rest) {
                (PutCount::up(n), remainder.trim())
            } else {
                (PutCount::up(1), rest)
            }
        } else if let Ok((rest, _)) =
            tag::<_, _, OracleError<'_>>("any number of ").parse(after_put)
        {
            (PutCount::AnyNumber, rest)
        } else if let Ok((rest, _)) = nom_primitives::parse_article.parse(after_put) {
            (
                if prefix_optional {
                    PutCount::up(1)
                } else {
                    PutCount::exactly(1)
                },
                rest,
            )
        } else if let Some((expr, remainder)) = parse_count_expr(after_put).ok()? {
            // CR 701.20e: literal → `Fixed` (identical lowering); "X" → `Variable`
            // → dynamic keep carried through `Dig.keep_count_expr`.
            (
                if prefix_optional {
                    PutCount::Up(expr)
                } else {
                    PutCount::Exactly(expr)
                },
                remainder.trim(),
            )
        } else {
            (
                if prefix_optional {
                    PutCount::up(1)
                } else {
                    PutCount::exactly(1)
                },
                after_put,
            )
        };

        let (filter, rest) = parse_dig_from_among_filter(filter_text, ctx);
        if all_consuming(terminated(
            opt(alt((
                tag::<_, _, OracleError<'_>>("from among the cards"),
                tag("that was"),
            ))),
            multispace0,
        ))
        .parse(rest.trim())
        .is_err()
            || names_total_mana_value_budget(lower)
        {
            return Some(ContinuationAst::DigFromAmongFilterUnreadable {
                fragment: original.to_owned(),
            });
        }
        // CR 107.3c: fail honestly instead of fabricating a raw-text placeholder.
        let filter =
            apply_where_x_to_filter(filter, WhereXBinding::bare(where_x_expression.as_deref()))?;

        // CR 110.2a: "... under your control" routes the kept cards to the
        // ability controller. Scan the FULL clause — the controller phrase
        // follows "milled this way", not the filter prefix.
        let enters_under = if nom_primitives::scan_contains(lower, "under your control") {
            Some(ControllerRef::You)
        } else {
            None
        };
        // CR 708.2a + CR 708.3: "... face down ..." puts the kept cards onto the
        // battlefield face down. The default profile (vanilla 2/2) is refined by
        // a trailing "They're N/M ..." clause (`FaceDownProfileSpec`).
        let face_down_profile = if nom_primitives::scan_contains(lower, "face down") {
            Some(FaceDownProfile::vanilla_2_2())
        } else {
            None
        };

        return Some(ContinuationAst::DigFromAmong {
            quantity,
            filter,
            destination,
            rest_destination: None,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Preserve,
            rest_library_position: None,
            enters_under,
            face_down_profile,
            enter_tapped,
            enters_attacking,
            reveal_verb,
            caused_by: Some(ThisWayCause::Milled),
            enter_with_counters,
            constraint: None,
        });
    }

    // CR 701.20e + CR 608.2c: "put/return/reveal … <filter> from among them/those
    // cards …" — the more specific grammar; try before the bare "put N of them"
    // idiom so "any number of Equipment cards from among them" never falls into
    // the count-only arm.
    if let Ok((source_tail, before_from)) =
        take_until::<_, _, OracleError<'_>>("from among ").parse(lower)
    {
        let before_from = before_from.trim();

        // Strip the leading "[you may] <verb> " (or a bare "puts ") using nom
        // combinators.
        // CR 701.20a vs 701.20e: capture whether the stripped verb was "reveal"
        // (a public action) vs "put"/"return" (a private look) so the patch arm can
        // promote the Dig to `reveal: true` even when the kept card routes to a
        // fixed destination (Fertile Thicket).
        let (after_put, verb) = alt((
            parse_dig_keep_lead,
            value((None, DigKeepVerb::Put), tag("puts ")),
        ))
        .parse(before_from)
        .map_or((before_from, None), |(rest, (_, verb))| (rest, Some(verb)));
        let reveal_verb = verb == Some(DigKeepVerb::Reveal);
        // CR 701.13a + CR 608.2c: "exile <n> from among them" is the Dig's kept
        // selection; the kept cards go to exile.
        let destination = if verb == Some(DigKeepVerb::Exile) {
            Some(Zone::Exile)
        } else {
            destination
        };

        // CR 701.20e: Mass quantifier ("put all/each <filter> from among them onto
        // the battlefield ...") moves the entire matching set → `PutCount::All`.
        let (after_put_q, mass) =
            match alt((tag::<_, _, OracleError<'_>>("all "), tag("each "))).parse(after_put) {
                Ok((rest, _)) => (rest, true),
                Err(_) => (after_put, false),
            };

        // Parse "up to N" or "a/an" or just a number
        // Delegate to nom combinator (input already lowercase from lower).
        let (quantity, filter_text) = if mass {
            (PutCount::All, after_put_q)
        } else if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("up to ").parse(after_put) {
            if let Ok((remainder, n)) = nom_primitives::parse_number.parse(rest) {
                (PutCount::up(n), remainder.trim())
            } else {
                (PutCount::up(1), rest)
            }
        } else if let Ok((rest, _)) =
            tag::<_, _, OracleError<'_>>("any number of ").parse(after_put)
        {
            (PutCount::AnyNumber, rest)
        } else if let Ok((rest, _)) = nom_primitives::parse_article.parse(after_put) {
            // "a creature card" / "an artifact card" — up_to 1 (player may choose none)
            (PutCount::up(1), rest)
        } else if let Some((expr, remainder)) = parse_count_expr(after_put).ok()? {
            // CR 701.20e: explicit count — literal ("two creature cards" → exactly
            // 2, `Fixed`, identical lowering) or dynamic ("X cards from among them"
            // → `Variable`, carried through `Dig.keep_count_expr`; Stargaze).
            (PutCount::Exactly(expr), remainder.trim())
        } else {
            (PutCount::up(1), after_put)
        };

        // Parse the filter from the remaining text (e.g., "creature cards with mana value 3 or less").
        let (filter, rest) = parse_dig_from_among_filter(filter_text, ctx);
        // CR 608.2d + CR 202.3: a whole-set budget on the kept cards follows
        // the per-card filter ("nonland permanent cards with total mana value
        // 4 or less"). Its shape is validated where it is bound
        // (`unsupported_budgeted_keep`).
        let (rest, constraint) = opt(preceded(
            multispace0,
            super::search::parse_fixed_total_mana_value_budget,
        ))
        .parse(rest)
        .unwrap_or((rest, None));
        if !rest
            .trim_end_matches(|ch: char| ch.is_whitespace() || ch == '.')
            .is_empty()
            || parse_dig_from_among_source(source_tail).is_err()
            || names_total_mana_value_budget(source_tail)
        {
            return Some(ContinuationAst::DigFromAmongFilterUnreadable {
                fragment: original.to_owned(),
            });
        }
        // CR 202.3 + CR 107.3i: Bind the literal `X` in the filter's `Cmc` bound
        // with the stripped "where X is <expression>" defining clause.
        // CR 107.3c: fail honestly instead of fabricating a raw-text placeholder.
        let filter =
            apply_where_x_to_filter(filter, WhereXBinding::bare(where_x_expression.as_deref()))?;

        // CR 110.2a + CR 708.2a/708.3: detect "under your control" / "face down" on
        // the full clause for the from-among put-step.
        let enters_under = if nom_primitives::scan_contains(lower, "under your control") {
            Some(ControllerRef::You)
        } else {
            None
        };
        let face_down_profile = if nom_primitives::scan_contains(lower, "face down") {
            Some(FaceDownProfile::vanilla_2_2())
        } else {
            None
        };

        // CR 608.2c: A trailing "and the rest on the bottom ..." rider sits in the
        // SAME clause as the from-among put-step when the rest-subject ("the rest")
        // does not begin with a recognized imperative verb, so `split_clause_sequence`
        // never splits it off into a standalone `PutRest` continuation (Muxus, Goblin
        // Grandee: "Put all ... from among them onto the battlefield and the rest on
        // the bottom of your library in a random order"). Capture it here with the
        // shared rest-anaphor matcher so the rest pile is routed correctly instead of
        // falling through to the `None`→Graveyard default. A genuinely separate
        // "Put the rest ..." sentence still patches via its own PutRest continuation.
        let (rest_destination, rest_order, rest_library_position) =
            parse_of_them_rest_destination(lower).map_or(
                (None, DigRestOrder::Preserve, None),
                |(destination, order, position)| (Some(destination), order, position),
            );

        return Some(ContinuationAst::DigFromAmong {
            quantity,
            filter,
            destination,
            rest_destination,
            rest_split_top_count: None,
            rest_order,
            rest_library_position,
            enters_under,
            face_down_profile,
            enter_tapped,
            enters_attacking,
            reveal_verb,
            caused_by: None,
            enter_with_counters,
            constraint,
        });
    }

    // CR 701.20e + CR 608.2c: bare "put N of them into your hand [and the rest on
    // the bottom]" — no filter, count explicit. Requires a put/reveal/return verb
    // prefix so unrelated "of them" anaphors (Gilgamesh's "attach one of them to …")
    // do not match.
    if let Ok((_, before_of)) = alt((
        take_until::<_, _, OracleError<'_>>(" of those cards"),
        take_until(" of those"),
        take_until(" of them"),
    ))
    .parse(lower)
    {
        let before_of = before_of.trim();
        if let Ok((after_put, (you_may, verb))) = parse_dig_keep_lead(before_of) {
            if names_total_mana_value_budget(lower) {
                return Some(ContinuationAst::DigFromAmongFilterUnreadable {
                    fragment: original.to_owned(),
                });
            }
            // CR 701.13a + CR 608.2c: "exile <n> from among them" is the Dig's kept
            // selection; the kept cards go to exile.
            let destination = if verb == DigKeepVerb::Exile {
                Some(Zone::Exile)
            } else {
                destination
            };
            let quantity = if let Ok((_rest, _)) = alt((
                tag::<_, _, OracleError<'_>>("any number of "),
                tag("any number"),
            ))
            .parse(after_put)
            {
                PutCount::AnyNumber
            } else if all_consuming(alt((tag::<_, _, OracleError<'_>>("all"), tag("each"))))
                .parse(after_put)
                .is_ok()
            {
                PutCount::All
            } else if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("up to ").parse(after_put) {
                nom_primitives::parse_number
                    .parse(rest)
                    .map_or(PutCount::up(1), |(_, n)| PutCount::up(n))
            } else if let Some((expr, _)) = parse_count_expr(after_put).ok()? {
                // CR 701.20e: literal → `Fixed`; "X" → `Variable` (dynamic keep).
                // CR 608.2d: a "you may" verb prefix makes the keep optional.
                if you_may.is_some() {
                    PutCount::Up(expr)
                } else {
                    PutCount::Exactly(expr)
                }
            } else {
                PutCount::up(1)
            };

            let (rest_destination, rest_order, rest_library_position) =
                parse_of_them_rest_destination(lower).map_or(
                    (None, DigRestOrder::Preserve, None),
                    |(destination, order, position)| (Some(destination), order, position),
                );
            // CR 401.2 + CR 701.20e: a Telling Time-class clause names both
            // library positions for the remainder rather than one destination
            // for all of it. The split implies the remainder's destination IS
            // the library, so it also supplies the `rest_destination` the
            // uniform "and the rest ..." grammar above did not find.
            let rest_split_top_count = parse_of_them_rest_split_top_count(lower).map(Box::new);
            let rest_destination = if rest_split_top_count.is_some() {
                Some(Zone::Library)
            } else {
                rest_destination
            };

            return Some(ContinuationAst::DigFromAmong {
                quantity,
                filter: TargetFilter::Any,
                destination,
                rest_destination,
                rest_split_top_count,
                rest_order,
                rest_library_position,
                enters_under: None,
                face_down_profile: None,
                enter_tapped,
                enters_attacking,
                reveal_verb: false,
                caused_by: None,
                enter_with_counters,
                constraint: None,
            });
        }
    }

    None
}

fn parse_dig_kept_destination(lower: &str) -> (Option<Zone>, bool, bool) {
    if let Some(parsed) = parse_dig_from_among_destination(lower) {
        return parsed;
    }

    if let Some(parsed) = parse_milled_this_way_destination(lower) {
        return parsed;
    }

    let destination = if nom_primitives::scan_contains(lower, "onto the battlefield") {
        Some(Zone::Battlefield)
    } else if nom_primitives::scan_contains(lower, "into your hand")
        || nom_primitives::scan_contains(lower, "into their hand")
        || nom_primitives::scan_contains(lower, "to your hand")
        || nom_primitives::scan_contains(lower, "to their hand")
    {
        Some(Zone::Hand)
    } else {
        None
    };
    (destination, false, false)
}

fn parse_milled_this_way_destination(lower: &str) -> Option<(Option<Zone>, bool, bool)> {
    let (tail, _) = preceded(
        take_until::<_, _, OracleError<'_>>("milled this way"),
        tag::<_, _, OracleError<'_>>("milled this way"),
    )
    .parse(lower)
    .ok()?;
    parse_dig_destination_tail(tail)
}

/// The "from among" anaphor that closes an exile-from-among keep clause.
fn parse_from_among_anaphor(input: &str) -> OracleResult<'_, &str> {
    alt((
        tag(" from among them"),
        tag(" from among those cards"),
        tag(" of those cards"),
        tag(" of them"),
    ))
    .parse(input)
}

/// CR 701.20e + CR 701.13a + CR 608.2c: "[then] [you may] exile <count>
/// [<filter>] (from among them / from among those cards / of those cards / of
/// them) [and [put] the rest/the other …]" after a look is the Dig's own kept
/// selection, not a mass exile of the looked-at pile. All-consuming: any tail
/// after the anaphor that is not a remainder clause ("face down", "at random",
/// "in a face-down pile", "until …") names a different selection and rejects
/// the fusion.
pub(super) fn parse_exile_from_among_keep_clause(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = opt(tag("then ")).parse(input)?;
    let (input, _) = opt(tag("you may ")).parse(input)?;
    let (input, _) = tag("exile ").parse(input)?;
    let (input, _) = many_till(anychar, peek(parse_from_among_anaphor)).parse(input)?;
    let (input, _) = parse_from_among_anaphor(input)?;
    let (input, _) = opt(preceded(tag(" "), (parse_rest_anaphor, rest))).parse(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    let (input, _) = eof(input)?;
    Ok((input, ()))
}

/// CR 608.2d + CR 202.3: whether `text` names a whole-set total mana value
/// budget. A keep position the dig reader binds no budget from (the text after
/// "from among them", the "<n> of them" keep, the "milled this way" keep)
/// refuses the clause rather than drop the budget.
fn names_total_mana_value_budget(text: &str) -> bool {
    nom_primitives::scan_contains(text, "with total mana value ")
}

fn parse_dig_from_among_source(input: &str) -> OracleResult<'_, &str> {
    preceded(
        tag("from among "),
        terminated(
            alt((
                tag("them"),
                tag("those cards"),
                tag("those"),
                tag("the milled cards"),
                tag("the revealed cards"),
            )),
            not(nom::character::complete::alphanumeric1),
        ),
    )
    .parse(input)
}

fn parse_dig_from_among_destination(lower: &str) -> Option<(Option<Zone>, bool, bool)> {
    let (tail, _) = preceded(
        take_until::<_, _, OracleError<'_>>("from among "),
        parse_dig_from_among_source,
    )
    .parse(lower)
    .ok()?;
    parse_dig_destination_tail(tail)
}

fn parse_dig_destination_tail(input: &str) -> Option<(Option<Zone>, bool, bool)> {
    // Strip a leading clause separator: "from among them, then put that card on
    // top ..." (Fertile Thicket) leaves a ", " before the "then put" verb.
    let input = input.trim_start();
    let (input, _) = opt(tag::<_, _, OracleError<'_>>(",")).parse(input).ok()?;
    let input = input.trim_start();
    let (input, _) = opt(alt((tag::<_, _, OracleError<'_>>("and "), tag("then "))))
        .parse(input)
        .ok()?;
    let input = input.trim_start();
    let (input, _) = opt(alt((
        tag::<_, _, OracleError<'_>>("put it "),
        tag("put them "),
        tag("put that card "),
        tag("put those cards "),
        tag("put the card "),
        tag("return it "),
        tag("return them "),
        tag("return that card "),
    )))
    .parse(input)
    .ok()?;
    let input = input.trim_start();

    if let Ok((rest, _)) = alt((
        tag::<_, _, OracleError<'_>>("onto the battlefield"),
        tag("to the battlefield"),
    ))
    .parse(input)
    {
        // Qualifiers belong to the kept-card clause. The continuation may
        // have a later sentence that describes the rest pile (for example,
        // "put the rest ... onto the battlefield tapped"), which must not
        // affect the kept-card entry mode.
        let (_, qualifier_tail) = take_till::<_, _, OracleError<'_>>(|character| character == '.')
            .parse(rest)
            .ok()?;
        let (tapped, attacking) = super::parse_battlefield_entry_qualifiers(qualifier_tail);
        return Some((Some(Zone::Battlefield), tapped, attacking));
    }

    if alt((
        tag::<_, _, OracleError<'_>>("into your hand"),
        tag("into their hand"),
        tag("to your hand"),
        tag("to their hand"),
    ))
    .parse(input)
    .is_ok()
    {
        return Some((Some(Zone::Hand), false, false));
    }

    // CR 401.4: cards put at a specific library position (top) are arranged by
    // owner; the DigChoice resolver inserts the kept card at index 0 and the
    // rest at the bottom. Mirrors `parse_put_one_dig_card_on_top` (the
    // unfiltered "back on top" phrasing) for the "reveal ... then put that card
    // on top of your library" form (Fertile Thicket).
    if alt((
        tag::<_, _, OracleError<'_>>("on top of your library"),
        tag("on top of their library"),
        tag("on top"),
    ))
    .parse(input)
    .is_ok()
    {
        return Some((Some(Zone::Library), false, false));
    }

    None
}

/// CR 122.6 + CR 614.1c: entry counters on a dig keep — a "with [N] [type]
/// counter(s) on it" tail after "onto the battlefield" in a from-among keep
/// clause ("... onto the battlefield with an indestructible counter on it" —
/// Wakanda Forever!). Scoped to the post-battlefield tail of THIS sentence so
/// a filter-side "with a +1/+1 counter" ("put a creature with a +1/+1 counter
/// from among them onto the battlefield") is never misread as an entry
/// counter. Tail-scoping also makes a non-battlefield keep with counters
/// unreachable by construction (counters require the battlefield phrase the
/// destination arms key on), so no fail-closed gate is needed here; the
/// resolver additionally applies entry counters on battlefield entry only.
/// Returns empty when the keep has no counter tail.
fn parse_dig_keep_entry_counters(lower: &str) -> Vec<(CounterType, QuantityExpr)> {
    // Mirror `parse_dig_destination_tail`'s battlefield arms: both "onto the
    // battlefield" and "to the battlefield" spellings route here (longest
    // first — "to the battlefield" is a substring of "onto the battlefield"),
    // and the qualifier window ends at the sentence boundary.
    let tail = alt((
        preceded(
            take_until::<_, _, OracleError<'_>>("onto the battlefield"),
            tag::<_, _, OracleError<'_>>("onto the battlefield"),
        ),
        preceded(
            take_until::<_, _, OracleError<'_>>("to the battlefield"),
            tag::<_, _, OracleError<'_>>("to the battlefield"),
        ),
    ))
    .parse(lower)
    .map(|(rest, _)| rest)
    .unwrap_or("");
    let sentence_tail = take_till::<_, _, OracleError<'_>>(|character| character == '.')
        .parse(tail)
        .map(|(_, head)| head)
        .unwrap_or(tail);
    super::lower::parse_with_counters_suffix(sentence_tail)
}

/// CR 708.2a + CR 205.1a: Parse a "They're N/M [types] [subtypes] creatures."
/// sentence into a `FaceDownProfile`. This is the "otherwise specified" override
/// for cards put onto the battlefield face down (Cyber-Controller: "They're 2/2
/// Cyberman artifact creatures."). Returns `None` when the sentence is not a
/// they're-characteristics clause.
///
/// Built entirely from typed combinators (no card-named hardcode): the P/T comes
/// from `parse_pt_value`, extra core types from a `tag` alt over the noncreature
/// core-type words (Creature is implicit per CR 708.2a), and subtypes from the
/// shared `oracle_util::parse_subtype` canonical-subtype matcher. Terminates on
/// "creature"/"creatures" + optional period.
pub(super) fn parse_theyre_face_down_profile(lower: &str) -> Option<FaceDownProfile> {
    // CR 205.1a: "They're / They are <characteristics> creatures."
    let (mut rest, _) = alt((tag::<_, _, OracleError<'_>>("they're "), tag("they are ")))
        .parse(lower)
        .ok()?;

    // CR 208.1: Optional N/M power/toughness. `parse_pt_value` returns
    // `(PtValue, PtValue)`; only literal `Fixed` values map to a profile P/T —
    // a `*`/`X` face-down P/T is not a supported "specified" characteristic.
    let (power, toughness) = match nom_primitives::parse_pt_value(rest) {
        Ok((after_pt, (p, t))) => {
            let power = match p {
                PtValue::Fixed(n) => Some(n),
                _ => return None,
            };
            let toughness = match t {
                PtValue::Fixed(n) => Some(n),
                _ => return None,
            };
            rest = after_pt.trim_start();
            (power, toughness)
        }
        Err(_) => (None, None),
    };

    // CR 205.1a: Loop over the characteristic words between the P/T and the
    // terminating "creature(s)". Extra core types (artifact/enchantment/land/
    // planeswalker — NOT creature, which is always present per CR 708.2a) and
    // creature subtypes ("Cyberman") accumulate; the loop ends at "creature(s)".
    let mut extra_core_types: Vec<CoreType> = Vec::new();
    let mut subtypes: Vec<String> = Vec::new();
    loop {
        rest = rest.trim_start();
        // Terminator: "creature" / "creatures" then optional ".".
        if let Ok((after, _)) =
            alt((tag::<_, _, OracleError<'_>>("creatures"), tag("creature"))).parse(rest)
        {
            let after = after.trim_start();
            let after = opt(tag::<_, _, OracleError<'_>>("."))
                .parse(after)
                .map_or(after, |(r, _)| r);
            if !after.trim().is_empty() {
                // Trailing text we didn't consume → not a clean they're clause.
                return None;
            }
            return Some(FaceDownProfile {
                power,
                toughness,
                // CR 708.2a: "They're ... creatures." is always a creature body —
                // Creature is implicit and `extra_core_types` layer on top.
                body: crate::types::ability::FaceDownBody::Creature,
                extra_core_types,
                subtypes,
                ward: None,
                cause: crate::types::ability::FaceDownCause::Manifest,
            });
        }
        // Extra core type word (Creature excluded — always implicit).
        if let Ok((after, ct)) = alt((
            value(CoreType::Artifact, tag::<_, _, OracleError<'_>>("artifact")),
            value(CoreType::Enchantment, tag("enchantment")),
            value(CoreType::Land, tag("land")),
            value(CoreType::Planeswalker, tag("planeswalker")),
        ))
        .parse(rest)
        {
            // Guard against matching a prefix of a longer word (word boundary).
            let boundary_ok = after.is_empty() || after.starts_with(char::is_whitespace);
            if boundary_ok {
                if !extra_core_types.contains(&ct) {
                    extra_core_types.push(ct);
                }
                rest = after;
                continue;
            }
        }
        // Creature subtype ("Cyberman", "Spirit", ...).
        if let Some((canonical, consumed)) = crate::parser::oracle_util::parse_subtype(rest) {
            subtypes.push(canonical);
            rest = &rest[consumed..];
            continue;
        }
        // Unrecognized token before "creature(s)" → not a parseable profile.
        return None;
    }
}

/// CR 708.2a + CR 205.1a: Parse the singular "It's a/an <characteristics>
/// <core-type-noun>." face-down characteristic clause for a permanent put onto
/// the battlefield face down (Yedora, Grave Gardener: "It's a Forest land.").
/// Also accepts the "It becomes a/an ..." copula variant used after a
/// turn-face-down effect (Mondassian Colony Ship: "Turn target creature face
/// down. It becomes a 2/2 Cyberman artifact creature."); both copulas describe
/// the same CR 205.1a characteristic-setting and refine the same face-down
/// profile via the `FaceDownProfileSpec` continuation. Returns `None` when the
/// sentence is not an it's/it-becomes-characteristics clause.
///
/// Built entirely from typed combinators (no card-named hardcode), mirroring
/// `parse_theyre_face_down_profile` for the plural creature form: optional N/M
/// P/T, then accumulated extra core types and subtypes, terminating on a
/// core-type noun. The terminating noun chooses the body — "creature(s)" →
/// `FaceDownBody::Creature` (Creature implicit, 2/2 default), any other core
/// type ("land", "artifact", ...) → `FaceDownBody::Noncreature` with that core
/// type explicit and no power/toughness (CR 208.1).
pub(super) fn parse_its_face_down_profile(lower: &str) -> Option<FaceDownProfile> {
    // CR 205.1a: "It's a / It is a / It becomes a <characteristics> <core-type>."
    // The "becomes" copula is the turn-face-down variant (Mondassian Colony
    // Ship); it sets the same characteristics as the "is" copula (Cyber
    // Conversion).
    let (mut rest, _) = alt((
        tag::<_, _, OracleError<'_>>("it's an "),
        tag("it's a "),
        tag("it is an "),
        tag("it is a "),
        tag("it becomes an "),
        tag("it becomes a "),
    ))
    .parse(lower)
    .ok()?;

    // CR 208.1: optional leading N/M power/toughness ("It's a 0/0 ... creature.").
    let (power, toughness) = match nom_primitives::parse_pt_value(rest) {
        Ok((after_pt, (PtValue::Fixed(p), PtValue::Fixed(t)))) => {
            rest = after_pt.trim_start();
            (Some(p), Some(t))
        }
        // A non-literal (`*`/`X`) face-down P/T is not a "specified" characteristic.
        Ok(_) => return None,
        Err(_) => (None, None),
    };

    // Accumulate extra core types and subtypes until a terminating core-type
    // noun. Creature is the only core type that maps to a creature body; every
    // other core-type noun ("land", "artifact", ...) terminates a non-creature
    // body whose core types come entirely from the effect.
    let mut extra_core_types: Vec<CoreType> = Vec::new();
    let mut subtypes: Vec<String> = Vec::new();
    loop {
        rest = rest.trim_start();
        // Non-terminal extra core type word (e.g. "artifact creature"). A
        // core-type word followed by a space is a *modifier*, not the clause's
        // terminating noun, so it must be tried BEFORE the bare-noun terminator
        // below. Otherwise "artifact creature" matches the terminal
        // `tag("artifact")`, leaves a non-empty " creature" tail, and rejects
        // the whole clause (the latent bug behind Missy / Cyber Conversion's
        // "It's a 2/2 Cyberman artifact creature.").
        if let Ok((after, ct)) = alt((
            value(
                CoreType::Artifact,
                tag::<_, _, OracleError<'_>>("artifact "),
            ),
            value(CoreType::Enchantment, tag("enchantment ")),
            value(CoreType::Land, tag("land ")),
            value(CoreType::Planeswalker, tag("planeswalker ")),
        ))
        .parse(rest)
        {
            if !extra_core_types.contains(&ct) {
                extra_core_types.push(ct);
            }
            rest = after;
            continue;
        }
        // Terminator: a core-type noun then optional ".". The terminal noun maps
        // directly to its `CoreType` — Creature is the only one that yields a
        // creature body; every other core type ("land", "artifact", ...)
        // terminates a non-creature body whose core types come from the effect.
        if let Ok((after, terminal)) = alt((
            value(
                CoreType::Creature,
                alt((tag::<_, _, OracleError<'_>>("creatures"), tag("creature"))),
            ),
            value(CoreType::Land, tag("land")),
            value(CoreType::Artifact, tag("artifact")),
            value(CoreType::Enchantment, tag("enchantment")),
            value(CoreType::Planeswalker, tag("planeswalker")),
        ))
        .parse(rest)
        {
            let after = after.trim_start();
            let after = opt(tag::<_, _, OracleError<'_>>("."))
                .parse(after)
                .map_or(after, |(r, _)| r);
            if !after.trim().is_empty() {
                return None;
            }
            return match terminal {
                // "... creature(s)." — creature body, P/T defaults to 2/2.
                CoreType::Creature => Some(FaceDownProfile {
                    power,
                    toughness,
                    body: FaceDownBody::Creature,
                    extra_core_types,
                    subtypes,
                    ward: None,
                    cause: crate::types::ability::FaceDownCause::Manifest,
                }),
                // "... land/artifact/enchantment/planeswalker." — non-creature
                // body whose core type is the terminal noun; no implicit
                // Creature, no power/toughness.
                ct => {
                    if power.is_some() || toughness.is_some() {
                        return None;
                    }
                    if !extra_core_types.contains(&ct) {
                        extra_core_types.push(ct);
                    }
                    Some(FaceDownProfile {
                        power: None,
                        toughness: None,
                        body: FaceDownBody::Noncreature,
                        extra_core_types,
                        subtypes,
                        ward: None,
                        cause: crate::types::ability::FaceDownCause::Manifest,
                    })
                }
            };
        }
        // Subtype (land type "Forest", creature type "Spirit", ...).
        if let Some((canonical, consumed)) = crate::parser::oracle_util::parse_subtype(rest) {
            subtypes.push(canonical);
            rest = &rest[consumed..];
            continue;
        }
        // Unrecognized token before a core-type noun → not a parseable profile.
        return None;
    }
}

/// CR 608.2c: the remainder anaphor of a same-clause keep ("… and [put] the
/// rest/the other …"); shared by the exile-from-among gate and the rest lowering
/// so the gate admits only what the lowering consumes.
fn parse_rest_anaphor(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            tag("and "),
            opt(tag("put ")),
            alt((tag("the rest"), tag("the other"))),
        ),
    )
    .parse(input)
}

/// Extract rest_destination from "put N of them into your hand and [put] the rest/the other on the bottom/graveyard".
/// Returns None if neither "and [put] the rest" nor "and [put] the other" anaphor is present.
///
/// CR 401.1 + CR 401.4: "the rest" / "the other" both refer to the un-chosen
/// remainder of the looked-at pile. The grammatical difference is purely a
/// count distinction — "the other" is used when exactly one card remains
/// (the count=2-keep=1 form, e.g. Sleight of Hand, Sea Gate Oracle); "the
/// rest" generalizes to any remainder count. Both anaphors point to the same
/// rest_destination semantics, so they share the same downstream zone
/// classification.
fn parse_of_them_rest_destination(
    lower: &str,
) -> Option<(Zone, DigRestOrder, Option<Box<LibraryPosition>>)> {
    let (_, (), after_rest) =
        nom_primitives::scan_at_word_boundaries_with_offset(lower, parse_rest_anaphor)?;
    let destination = if contains_possessive(after_rest, "into", "graveyard") {
        Zone::Graveyard
    } else if contains_possessive(after_rest, "into", "hand") {
        Zone::Hand
    } else {
        // Default: bottom of library ("on the bottom", "in any order", etc.)
        Zone::Library
    };
    // CR 401.4 + CR 701.20e: "on top of [the/that/their] library" and the bare
    // "on top" (Inzerva, Master of Insights: "... and the rest on top in any
    // order") are the library rest clauses that do not mean the bottom.
    // `Zone::Library` alone cannot carry the position, so the caller threads it
    // into the remainder routing (Diabolic Vision's "… and the rest on top of
    // your library"). The tail classifier is shared with the standalone
    // put-the-rest clause.
    let rest_library_position = if destination == Zone::Library {
        super::rest_tail_library_position(after_rest).map(Box::new)
    } else {
        None
    };
    let random = opt(preceded(
        take_until::<_, _, OracleError<'_>>(" in a random order"),
        tag(" in a random order"),
    ))
    .parse(after_rest)
    .ok()
    .is_some_and(|(_, matched)| matched.is_some());
    let player_choice = nom_primitives::scan_contains(after_rest, "in any order");
    Some((
        destination,
        if random {
            DigRestOrder::Random
        } else if player_choice {
            DigRestOrder::PlayerChoice
        } else {
            DigRestOrder::Preserve
        },
        rest_library_position,
    ))
}

/// CR 401.2: The library named by both halves of a remainder split. Factored
/// into one combinator precisely because CR 401.2 keeps a library a single
/// face-down pile — the top half and the bottom half must name the SAME
/// library, so they must not be able to drift into two different grammars.
fn parse_split_library_owner(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag::<_, _, OracleError<'_>>("your library"),
            tag("their library"),
        )),
    )
    .parse(input)
}

/// `<count> on top of <library>` — the top half of a remainder split.
fn parse_split_top_clause(input: &str) -> OracleResult<'_, u32> {
    terminated(
        nom_primitives::parse_number,
        nom::sequence::pair(tag(" on top of "), parse_split_library_owner),
    )
    .parse(input)
}

/// `<count> on the bottom of <library>` — the bottom half of a remainder split.
fn parse_split_bottom_clause(input: &str) -> OracleResult<'_, u32> {
    terminated(
        nom_primitives::parse_number,
        nom::sequence::pair(tag(" on the bottom of "), parse_split_library_owner),
    )
    .parse(input)
}

/// CR 401.2 + CR 608.2c: The trailing two-position tail of a Telling
/// Time-class instruction — `<n> on top of your library, and <m> on the bottom
/// of your library[.]` — anchored at end of clause.
///
/// The `eof` anchor is load-bearing: it is what keeps this from firing on a
/// card that merely mentions both positions somewhere mid-sentence. Yields the
/// TOP count; the bottom count is the implied complement (CR 401.2 admits no
/// third position), so it is parsed for grammar but deliberately not stored.
fn parse_rest_split_tail(input: &str) -> OracleResult<'_, u32> {
    let (input, top) = parse_split_top_clause(input)?;
    let (input, _) = tag(", and ").parse(input)?;
    let (input, _bottom) = parse_split_bottom_clause(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    let (input, _) = eof(input)?;
    Ok((input, top))
}

/// CR 401.2 + CR 701.20e + CR 608.2c: Recognize a Telling Time-class remainder
/// split on a dig continuation clause — "put one of those cards into your
/// hand, one on top of your library, and one on the bottom of your library."
///
/// Sibling of [`parse_of_them_rest_destination`], which handles the uniform
/// "... and the rest <somewhere>" form. The two are mutually exclusive by
/// grammar: this one requires both library positions to be named, that one
/// requires a "the rest"/"the other" subject. A plain "put the rest on the
/// bottom of your library" therefore still yields `None` here and keeps its
/// existing uniform routing.
///
/// Delegates the scan to the shared `scan_at_word_boundaries` building block
/// rather than assuming a fixed offset, since the kept clause ahead of the tail
/// varies in length ("put one of those cards into your hand" / "put one of them
/// into your hand").
pub(super) fn parse_of_them_rest_split_top_count(lower: &str) -> Option<QuantityExpr> {
    nom_primitives::scan_at_word_boundaries(lower.trim(), parse_rest_split_tail)
        .map(|top| QuantityExpr::Fixed { value: top as i32 })
}

/// CR 608.2c: The controller follows a card's instructions in written order;
/// later text may modify or refer to an earlier instruction. Some intervening
/// clauses sit BETWEEN the earlier instruction and the later modifying clause
/// without being the antecedent the later clause patches. Birthing Ritual is
/// the canonical case: "look at the top seven cards ... Then you may sacrifice
/// a creature. If you do, you may put a creature card ... onto the
/// battlefield" — the third clause's `DigFromAmong` continuation patches the
/// first clause's `Dig`, not the intervening `Sacrifice`.
///
/// This predicate marks clause kinds an antecedent search may legitimately
/// skip over when looking back for a `DigFromAmong` target. It is an
/// exhaustive `match` with no wildcard arm: adding a new `Effect` variant
/// forces a deliberate decision about whether it is lookback-transparent.
pub(super) fn clause_is_dig_lookback_transparent(effect: &Effect) -> bool {
    match effect {
        // CR 701.21 + CR 608.2c: A `Sacrifice` clause between a "look at the
        // top N" instruction and a later "if you do, put ... from among those
        // cards" continuation is transparent — the continuation patches the
        // `Dig`, and the sacrificed creature feeds the continuation's filter
        // via `ObjectScope::CostPaidObject`.
        Effect::Sacrifice { .. } | Effect::PayCost { .. } => true,
        // CR 406.3 + CR 608.2c + CR 701.24a: Exiling a face-down pile and
        // shuffling it for its "If you do" rider is an intervening instruction;
        // a later continuation may still refer to an earlier Dig.
        Effect::ExileFaceDownPile { .. } => true,
        // CR 608.2c + CR 702.170c: a casting permission granted to the kept card
        // ("If you do, it becomes plotted.") acts only on the card the Dig selected;
        // it neither selects nor re-binds the looked-at pile, so a later "put the
        // rest …" still patches the Dig (Make Your Own Luck).
        Effect::GrantCastingPermission {
            target: TargetFilter::ParentTarget,
            ..
        } => true,
        // CR 608.2c: a continuous effect whose every affected object is the kept
        // card (Winota's "It gains indestructible until end of turn.",
        // Aethermage's Touch's granted trigger) moves no library card and names
        // no other pile.
        Effect::GenericEffect {
            static_abilities,
            target: None | Some(TargetFilter::ParentTarget),
            ..
        } if !static_abilities.is_empty()
            && static_abilities
                .iter()
                .all(|def| matches!(def.affected, Some(TargetFilter::ParentTarget))) =>
        {
            true
        }
        // CR 701.3a + CR 608.2c: attaching the kept card (Armored Skyhunter)
        // leaves the looked-at pile as it is.
        Effect::Attach {
            attachment: TargetFilter::ParentTarget,
            ..
        } => true,
        // CR 701.27a + CR 608.2c: transforming the kept permanent (Nick Fury,
        // Agent of S.H.I.E.L.D.) leaves the looked-at pile as it is.
        Effect::Transform {
            target: TargetFilter::ParentTarget,
            scope: EffectScope::Single,
        } => true,
        // CR 406.3: turning the exiled card face up is its own resolving effect,
        // not a Dig-lookback-transparent clause.
        Effect::TurnFaceUp { .. } => false,
        // CR 708.2a: turning a permanent face down is its own resolving effect,
        // not a Dig-lookback-transparent clause.
        Effect::TurnFaceDown { .. } => false,
        Effect::StartYourEngines { .. }
        | Effect::EpicCopy { .. }
        | Effect::ChangeSpeed { .. }
        | Effect::DealDamage { .. }
        | Effect::ApplyPostReplacementDamage { .. }
        | Effect::ResumeDamageBatch { .. }
        | Effect::EachDealsDamageEqualToPower { .. }
        | Effect::EachSourceDealsDamage { .. }
        | Effect::Draw { .. }
        | Effect::Pump { .. }
        | Effect::PairWith { .. }
        | Effect::Destroy { .. }
        | Effect::Regenerate { .. }
        | Effect::RemoveAllDamage { .. }
        | Effect::Counter { .. }
        | Effect::CounterAll { .. }
        | Effect::Token { .. }
        | Effect::GainLife { .. }
        | Effect::LoseLife { .. }
        // CR 701.26a/b: all tap/untap scopes are treated identically here.
        | Effect::SetTapState { .. }
        | Effect::RemoveCounter { .. }
        | Effect::DiscardCard { .. }
        | Effect::Mill { .. }
        | Effect::Scry { .. }
        | Effect::PumpAll { .. }
        | Effect::DamageAll { .. }
        | Effect::DamageEachPlayer { .. }
        | Effect::DestroyAll { .. }
        | Effect::ChangeZone { .. }
        | Effect::ChangeZoneAll { .. }
        | Effect::Dig { .. }
        | Effect::GainControl { .. }
        | Effect::GainControlAll { .. }
        | Effect::ControlNextTurn { .. }
        | Effect::Attach { .. }
        | Effect::UnattachAll { .. }
        | Effect::Surveil { .. }
        | Effect::Fight { .. }
        | Effect::Bounce { .. }
        | Effect::BounceAll { .. }
        | Effect::Explore
        | Effect::ExploreAll { .. }
        | Effect::Investigate
        | Effect::Tribute { .. }
        | Effect::TimeTravel
        | Effect::BecomeMonarch { .. }
        | Effect::NoOp
        | Effect::Proliferate
        | Effect::ProliferateTarget { .. }
        | Effect::EndTheTurn
        | Effect::EndCombatPhase
        | Effect::Populate
        | Effect::Clash
        | Effect::Behold { .. }
        | Effect::Vote { .. }
        | Effect::SeparateIntoPiles { .. }
        | Effect::ExileTopCardContest { .. }
        | Effect::SwitchPT { .. }
        | Effect::CopySpell { .. }
        | Effect::CastCopyOfCard { .. }
        | Effect::CopyTokenOf { .. }
        | Effect::CreateTokenCopyFromPool { .. }
        | Effect::Myriad
        | Effect::Encore
        | Effect::Meld { .. }
        | Effect::ExileHaunting { .. }
        | Effect::HideawayConceal { .. }
        | Effect::CopyTokenBlockingAttacker { .. }
        | Effect::BecomeCopy { .. }
        // CR 707.2c (Metamorphic Alteration): the as-enters copy choice is its
        // own resolving effect, not a Dig-lookback-transparent clause.
        | Effect::ChoosePermanent { .. }
        | Effect::GainActivatedAbilitiesOfTarget { .. }
        | Effect::ChooseCard { .. }
        | Effect::PutCounter { .. }
        | Effect::PutCounterAll { .. }
        | Effect::MultiplyCounter { .. }
        | Effect::ReproduceEventCounters { .. }
        | Effect::DoublePT { .. }
        | Effect::DoublePTAll { .. }
        | Effect::MoveCounters { .. }
        | Effect::Animate { .. }
        | Effect::RegisterBending { .. }
        | Effect::GenericEffect { .. }
        | Effect::Cleanup { .. }
        | Effect::Mana { .. }
        | Effect::Discard { .. }
        | Effect::Shuffle { .. }
        | Effect::Transform { .. }
        | Effect::FlipPermanent { .. }
        | Effect::SearchLibrary { .. }
        | Effect::SearchOutsideGame { .. }
        // CR 400.11: reads a pack from outside the game, never a `Dig` antecedent.
        | Effect::OpenBoosterPack { .. }
        | Effect::RevealHand { .. }
        | Effect::RevealFromHand { .. }
        | Effect::Reveal { .. }
        | Effect::RevealTop { .. }
        | Effect::ExileTop { .. }
        | Effect::TargetOnly { .. }
        | Effect::Choose { .. }
        | Effect::OpponentGuess { .. }
        | Effect::SwapChosenLabels { .. }
        | Effect::RevealChosenNumbers { .. }
        | Effect::ChooseDamageSource { .. }
        | Effect::Suspect { .. }
        | Effect::Unsuspect { .. }
        | Effect::Connive { .. }
        | Effect::PhaseOut { .. }
        | Effect::PhaseIn { .. }
        | Effect::ForceBlock { .. }
        | Effect::ForceAttack { .. }
        | Effect::SolveCase
        | Effect::BecomePrepared { .. }
        | Effect::BecomeUnprepared { .. }
        | Effect::BecomeSaddled { .. }
        | Effect::BecomeBlocked { .. }
        | Effect::ReselectAttackTarget { .. }
        | Effect::SetClassLevel { .. }
        | Effect::CreateDelayedTrigger { .. }
        | Effect::CreateBoon { .. }
        | Effect::AddTargetReplacement { .. }
        | Effect::AddRestriction { .. }
        | Effect::ReduceNextSpellCost { .. }
        | Effect::GrantNextSpellAbility { .. }
        | Effect::AddPendingETBCounters { .. }
        | Effect::AddPendingEntersModifications { .. }
        | Effect::CreateEmblem { .. }
        | Effect::CastFromZone { .. }
        | Effect::FreeCastFromZones { .. }
        | Effect::ExileResolvingSpellInsteadOfGraveyard { .. }
        | Effect::PreventDamage { .. }
        | Effect::CreateDamageReplacement { .. }
        | Effect::CreateDrawReplacement { .. }
        | Effect::CreatePlaneswalkReplacement { .. }
        | Effect::LoseTheGame { .. }
        | Effect::WinTheGame { .. }
        | Effect::RollDie { .. }
        | Effect::FlipCoins { .. }
        | Effect::RingTemptsYou
        | Effect::VentureIntoDungeon
        | Effect::VentureInto { .. }
        | Effect::TakeTheInitiative
        | Effect::ArrangeLibraryTop { .. }
        | Effect::ArrangePlanarDeckTop { .. }
        | Effect::Planeswalk
        | Effect::AbandonScheme
        | Effect::SetSchemeInMotion { .. }
        | Effect::ChaosEnsues
        | Effect::RedistributeLifeTotals
        | Effect::ReverseTurnOrder
        | Effect::OpenAttractions { .. }
        | Effect::RollToVisitAttractions
        | Effect::AssembleContraptions { .. }
        | Effect::AssembleContraptionsFromRollDifference
        | Effect::CrankContraptions { .. }
        | Effect::ReassembleContraption { .. }
        | Effect::AssembleContraptionOnSprocket { .. }
        | Effect::ReassembleContraptionOnSprocket { .. }
        | Effect::PutSticker { .. }
        | Effect::ApplySticker { .. }
        | Effect::ProcessRadCounters
        | Effect::GrantCastingPermission { .. }
        | Effect::ChooseFromZone { .. }
        | Effect::RememberCard { .. }
        | Effect::ForEachCategory { .. }
        | Effect::ChooseObjectsIntoTrackedSet { .. }
        | Effect::ChooseAndSacrificeRest { .. }
        | Effect::EachPlayerCopyChosen { .. }
        | Effect::Exploit { .. }
        | Effect::GainEnergy { .. }
        | Effect::GivePlayerCounter { .. }
        | Effect::LoseAllPlayerCounters { .. }
        | Effect::ExileFromTopUntil { .. }
        | Effect::RevealUntil { .. }
        | Effect::Discover { .. }
        | Effect::PhysicalContest { .. }
        | Effect::Heist { .. }
        | Effect::HeistExile
        | Effect::Cascade
        | Effect::Ripple { .. }
        | Effect::MiracleCast { .. }
        | Effect::MadnessCast { .. }
        | Effect::PutAtLibraryPosition { .. }
        | Effect::ChooseDrawnThisTurnPayOrTopdeck { .. }
        | Effect::PutOnTopOrBottom { .. }
        | Effect::GiftDelivery { .. }
        | Effect::Goad { .. }
        | Effect::GoadAll { .. }
        | Effect::Detain { .. }
        | Effect::SetRoomDoorLock { .. }
        | Effect::ExchangeControl { .. }
        | Effect::ChangeTargets { .. }
        | Effect::Manifest { .. }
        | Effect::ManifestDread
        | Effect::Cloak { .. }
        | Effect::ExtraTurn { .. }
        | Effect::GrantExtraLoyaltyActivations { .. }
        | Effect::SkipNextTurn { .. }
        | Effect::SkipNextStep { .. }
        | Effect::AdditionalPhase { .. }
        | Effect::Double { .. }
        | Effect::ModifyAnnouncedX { .. }
        | Effect::RuntimeHandled { .. }
        | Effect::Incubate { .. }
        | Effect::Amass { .. }
        | Effect::EmpowerJace { .. }
        | Effect::Monstrosity { .. }
        | Effect::Renown { .. }
        | Effect::Bolster { .. }
        | Effect::Adapt { .. }
        | Effect::Learn
        | Effect::NoteManaSpent
        | Effect::NoteNumber { .. }
        | Effect::Forage
        | Effect::CompletePlayerAction { .. }
        | Effect::Harness
        | Effect::CollectEvidence { .. }
        | Effect::Endure { .. }
        | Effect::BlightEffect { .. }
        | Effect::Seek { .. }
        | Effect::SetLifeTotal { .. }
        | Effect::ExchangeLifeWithStat { .. }
        | Effect::ExchangeLifeTotals { .. }
        | Effect::SetDayNight { .. }
        | Effect::GiveControl { .. }
        | Effect::RemoveFromCombat { .. }
        | Effect::Conjure { .. }
        // CR 707.13: creates a copy from the Oracle card reference, never a `Dig`
        // antecedent.
        | Effect::CreateCardCopyByName { .. }
        | Effect::CombineHost { .. }
        | Effect::ChooseAugmentAndCombineWithHost { .. }
        | Effect::Intensify { .. }
        | Effect::ApplyPerpetual { .. }
        | Effect::DraftFromSpellbook { .. }
        | Effect::ChooseOneOf { .. }
        | Effect::ChooseCounterAdjustment { .. }
        // CR 614.12 + CR 303.4: Return-as-Aura is its own emitted sub-effect
        // following a `ChangeZone`; it is not a lookback-transparent clause
        // for the Dig-from-among continuation search.
        | Effect::ReturnAsAura { .. }
        | Effect::Specialize
        // CR 608.2d + CR 122.1: counter-kind choice / consume are their own
        // resolving effects, not Dig-lookback-transparent.
        | Effect::ChooseCounterKind { .. }
        | Effect::PutChosenCounter { .. }
        // Turtle Team-Up (no CR section — casual product): "the bosses play a
        // card" consumes the library top, so a `DigFromAmong` continuation must
        // NOT skip past it looking for an antecedent.
        | Effect::HordePlayCard { .. } => false,
        | Effect::Unimplemented { .. } => false,
    }
}

/// CR 702.34a / CR 702.128a / CR 702.180a: Recognize the redundant cost
/// clarification sentence that trails a self-cost graveyard keyword grant —
/// "the/its [flashback|embalm|harmonize] cost is equal to its/that card's mana
/// cost". The caller gates on the preceding GenericEffect carrying the matching
/// granted keyword, so this combinator only needs to confirm the grammatical
/// shape. Composed from chained `alt()` over the determiner, the self-cost
/// keyword token, and the possessive reference — not an enumeration of
/// whole-string permutations.
fn parse_self_cost_keyword_clarification(lower: &str) -> bool {
    let lower = lower.trim().trim_end_matches('.');
    all_consuming((
        opt(alt((tag::<_, _, OracleError<'_>>("the "), tag("its ")))),
        alt((tag("flashback"), tag("embalm"), tag("harmonize"))),
        tag(" cost is equal to "),
        alt((tag("its"), tag("that card's"), tag("that card\u{2019}s"))),
        tag(" mana cost"),
    ))
    .parse(lower)
    .is_ok()
}

/// CR 205.2a + CR 205.3a: Strip the moved-object subject prefix ("that card is
/// a/an", "it's a/an", "it is a/an") from a recognized card-type / subtype
/// condition clause, returning the type tail (`"enchantment card"`, a card type
/// per CR 205.2a; subtype tails per CR 205.3a). Only the affirmative
/// subjects are listed: a negated clause ("that card is not a/an") has no
/// matching prefix and falls through to `None`, so the caller declines to
/// emit a gate it cannot represent (the moved-object filter is affirmative).
fn strip_moved_object_subject(clause: &str) -> Option<&str> {
    alt((
        tag::<_, _, OracleError<'_>>("that card is a "),
        tag("that card is an "),
        tag("it's a "),
        tag("it's an "),
        tag("it is a "),
        tag("it is an "),
    ))
    .parse(clause.trim_start())
    .ok()
    .map(|(rest, _)| rest)
}

/// CR 614.12: recognize the optional leading moved-object type condition on a
/// ChangeZone "enters tapped and attacking" followup (Summoner's Grimoire:
/// "If that card is an enchantment card, it enters tapped and attacking").
///
/// Returns the continuation to emit, or `None` to emit NOTHING:
/// - no leading "if"  -> `EntersTappedAttacking { moved_filter: None, .. }`
///   (Stangg / Shark Shredder; byte-identical to the prior unconditional patch).
/// - recognized moved-object card-type condition -> `{ moved_filter: Some(..) }`.
/// - leading "if" present but NOT a recognized, materializable affirmative
///   card-type condition -> `None`. Because `apply_clause_continuation` sets
///   both riders UNCONDITIONALLY whenever this continuation is emitted, the only
///   correct behavior for an unrepresentable condition is to emit nothing,
///   leaving the bare " if " for the honest `Swallow:Condition_If` diagnostic.
fn parse_change_zone_enters_tapped_attacking(
    lower: &str,
    ctx: &mut ParseContext,
) -> Option<ContinuationAst> {
    let trimmed = lower.trim_start();
    // No leading "if": unconditional riders (unchanged behavior).
    let Ok((after_if, _)) = tag::<_, _, OracleError<'_>>("if ").parse(trimmed) else {
        return Some(ContinuationAst::EntersTappedAttacking {
            moved_filter: None,
            destination: TokenAttackDestination::ControllerChooses,
        });
    };
    // CR 614.12: the condition clause runs up to the first comma
    // ("that card is an enchantment card" | ", it enters tapped and attacking").
    let (_, condition_clause) = take_until::<_, _, OracleError<'_>>(",")
        .parse(after_if)
        .ok()?;
    // Single condition-recognition authority: confirm this is a recognized
    // moved-object card-type condition before materializing a filter.
    let recognized = matches!(
        super::conditions::try_nom_condition_as_ability_condition(condition_clause, ctx),
        Some(
            AbilityCondition::RevealedHasCardType { .. }
                | AbilityCondition::TargetMatchesFilter { .. }
        )
    );
    if !recognized {
        return None;
    }
    // N-D: materialize TargetFilter::Typed via parse_type_phrase_folding on the type
    // tail — RevealedHasCardType carries no TargetFilter, so reuse the canonical
    // materializer rather than reconstructing from the recognized condition.
    let type_tail = strip_moved_object_subject(condition_clause)?;
    let (filter, leftover) = crate::parser::oracle_target::parse_type_phrase_folding_with_ctx(
        type_tail,
        &mut ctx.clone_player_antecedents(),
    );
    if matches!(filter, TargetFilter::Any | TargetFilter::None) || !leftover.trim().is_empty() {
        return None;
    }
    Some(ContinuationAst::EntersTappedAttacking {
        moved_filter: Some(filter),
        destination: TokenAttackDestination::ControllerChooses,
    })
}

/// CR 508.4: the destination an "... enter(s) tapped and attacking ..." sentence
/// names.
fn entry_continuation_destination(lower: &str) -> TokenAttackDestination {
    nom_primitives::scan_at_word_boundaries(lower, |i| {
        preceded(
            (
                alt((tag("enters"), tag("enter"))),
                tag(" tapped and attacking"),
            ),
            super::token::parse_token_attack_destination,
        )
        .parse(i)
    })
    .unwrap_or_default()
}

/// CR 614.12 + CR 122.6 + CR 608.2c: an UNCONDITIONAL entry-counter rider after a
/// battlefield mover — "<it | that creature | each of them> enters with <an
/// additional | N additional> <+1/+1 | -1/-1> counter(s) on it" (Aberrant Return).
/// The rider modifies how each object the mover puts onto the battlefield enters
/// (a replacement effect from another source, CR 614.12), so it lowers onto the
/// mover's `enter_with_counters`, which the resolver applies to every moved object
/// at move time. The grammar is the single rider authority
/// (`try_parse_enters_this_way_additional_counter`): anchored at the subject and
/// required to consume the whole sentence, so a gated rider ("If a Hero enters
/// this way, …", "… if it's a creature") or a trailing quantity ("… for each …")
/// declines here and keeps its existing handling.
fn parse_moved_object_entry_counters_continuation(lower: &str) -> Option<ContinuationAst> {
    let Effect::PutCounter {
        counter_type,
        count,
        ..
    } = super::try_parse_enters_this_way_additional_counter(lower)?
    else {
        return None;
    };
    Some(ContinuationAst::TokenEntersWithCounters {
        counter_type,
        count,
    })
}

/// CR 614.12: returns true when `sentence` is a moved-object type-conditional
/// enters-modifier clause — a leading "if that card is a/an <type>" (or
/// "it's/it is a/an <type>") gating an "enters tapped and attacking" tail
/// (Summoner's Grimoire). Shared with the `Condition_If` swallow detector so the
/// represented clause can be located and stripped text-scoped, reusing the same
/// leading-condition combinators (`strip_moved_object_subject` +
/// `parse_type_phrase_folding`) that `parse_change_zone_enters_tapped_attacking` uses —
/// not a verbatim Oracle-string match.
pub(crate) fn is_moved_object_enters_modifier_clause(sentence: &str) -> bool {
    let lower = sentence.to_lowercase();
    let lower = lower.trim();
    if !(nom_primitives::scan_contains(lower, "enters tapped and attacking")
        || nom_primitives::scan_contains(lower, "enter tapped and attacking"))
    {
        return false;
    }
    let Ok((after_if, _)) = tag::<_, _, OracleError<'_>>("if ").parse(lower) else {
        return false;
    };
    let Some(type_tail) = strip_moved_object_subject(after_if) else {
        return false;
    };
    let (filter, _leftover) = crate::parser::oracle_target::parse_type_phrase_folding(type_tail);
    !matches!(filter, TargetFilter::Any | TargetFilter::None)
}

/// CR 122.1 + CR 614.1c + CR 608.2c + CR 400.7: returns true when `sentence` is a
/// moved-object battlefield-entry "this way" conditional whose counter payoff is
/// represented by `Effect::ChangeZone.conditional_enter_with_counters`. Shared
/// with the `Condition_If` swallow detector so the represented clause can be
/// located and stripped text-scoped, reusing the same combinator family that
/// produced the gate — not a verbatim Oracle-string match. Mirrors
/// `is_moved_object_enters_modifier_clause`: it keys on the entry-this-way
/// condition AND a "counter" payoff tail so it drops only the represented clause.
///
/// CLAUSE VOICES accepted (all four are represented by the same typed slot):
///   * active — "If you put an artifact onto the battlefield this way, put two
///     +1/+1 counters on it" (Oviya, Automech Artisan);
///   * present-tense typed — "If a Hero enters this way, it enters with two
///     additional +1/+1 counters on it" (Heroic Return, Recommission, Winter
///     Soldier Reborn Avenger);
///   * passive typed — "If an Equipment is put onto the battlefield this way, …";
///   * anaphoric — "It enters with two additional +1/+1 counters on it if it's a
///     creature" / "If it's an artifact, it enters with an additional +1/+1
///     counter on it" (What Must Be Done), represented once
///     `parse_effect_chain_ir_body` converts its `if it's a <type>` gate to the
///     entry-this-way gate after a battlefield move.
///
/// CONDITIONAL VOICE is deliberately held at `if ` only, POLARITY at affirmative
/// only, and the SUBJECT at typed-filter-carrying only — all three are enforced by
/// `parse_conditional_entry_this_way_rider`, whose doc comment carries the
/// rationale. A trigger-voiced rider ("When an Equipment enters this way, …" —
/// Adaptive Armorer, Masterpiece Vault), a negated gate, and the bare-pronoun
/// voice ("If it enters this way, …") all stay visible to the audit. The pronoun
/// exclusion is the one that matters most here: no lowering produces
/// `AbilityCondition::ZoneChangedThisWay { filter }` for a filter-less subject, so
/// `fold_enters_this_way_counter_rider` never folds it into the slot — treating it
/// as represented would let a compound card whose OTHER rider populates the slot
/// strip this unrepresented one out of the swallow detector's residual.
///
/// The "counter" payoff gate is load-bearing and unchanged: it keeps a non-counter
/// entry rider ("if a land enters this way, it enters tapped" — Silver Surfer,
/// Cosmic Voyager), which is genuinely unrepresented, flagged.
pub(crate) fn is_moved_object_entry_this_way_counters_clause(sentence: &str) -> bool {
    let lower = sentence.to_lowercase();
    let lower = lower.trim();
    if let Ok((body, _)) =
        crate::parser::oracle_nom::condition::parse_conditional_entry_this_way_rider(lower)
    {
        return nom_primitives::scan_contains(body, "counter");
    }
    is_anaphoric_entry_counters_clause(sentence)
}

/// CR 614.1c + CR 614.12: the anaphoric voices of the entry-counter rider — "It
/// enters with two additional +1/+1 counters on it if it's a creature" (trailing)
/// and "If it's an artifact, it enters with an additional +1/+1 counter on it"
/// (leading). Decided by the same strippers the effect-chain parser uses, in its
/// order, and the same predicate its guard conversion uses
/// (`conditions::anaphoric_entry_counter_gate`), so a sentence is recognized
/// exactly when that conversion represents it.
fn is_anaphoric_entry_counters_clause(sentence: &str) -> bool {
    let represented = |cond: &AbilityCondition, body: &str| {
        super::conditions::anaphoric_entry_counter_gate(cond, body).is_some()
    };
    let (leading, body) = super::conditions::strip_routed_leading_general_conditional(
        sentence,
        &mut ParseContext::default(),
    );
    if let Some((cond, _)) = leading {
        return represented(&cond, &body);
    }
    if let (Some(cond), body) = super::conditions::strip_card_type_conditional(sentence) {
        return represented(&cond, &body);
    }
    // The entry-counter rider follows the instruction that moved the permanent.
    match super::conditions::strip_routed_suffix_conditional(
        sentence,
        &mut ParseContext::default(),
        super::conditions::GatedInstructionPosition::AfterInstruction,
        &[],
    ) {
        (Some((cond, _)), body) => represented(&cond, &body),
        (None, _) => false,
    }
}

/// CR 120.4a + CR 608.2c + CR 702: Parse an excess-damage redirect rider,
/// with an optional source-keyword condition such as Ram Through's "If the
/// creature you control has trample" prefix. The body remains the same
/// CR 120.4a redirect; only the source-keyword gate is optional.
pub(crate) fn parse_excess_damage_to_controller_rider(
    input: &str,
) -> OracleResult<'_, Option<KeywordKind>> {
    /// CR 608.2c + CR 702: Parse the source-referential keyword gate.
    fn parse_source_keyword_condition(input: &str) -> OracleResult<'_, KeywordKind> {
        // This is not parse_inner_condition: Ram Through's definite phrase
        // refers to the damage source target selected by the preceding sentence,
        // not to any matching creature on the battlefield.
        let (input, _) = tag("if ").parse(input)?;
        let (input, _) = tag("the creature you control has ").parse(input)?;
        let (input, keyword_name) = parse_keyword_name(input)?;
        let keyword: Keyword = keyword_name
            .parse()
            .map_err(|_| nom::Err::Error(OracleError::new(input, nom::error::ErrorKind::Fail)))?;
        let (input, _) = tag(", ").parse(input)?;
        Ok((input, keyword.kind()))
    }

    let (input, source_keyword_condition) = opt(parse_source_keyword_condition).parse(input)?;
    let (input, _) =
        tag("excess damage is dealt to that creature's controller instead").parse(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    let (input, _) = eof(input)?;
    Ok((input, source_keyword_condition))
}

/// CR 608.2d: a reveal-choice consumer phrased "[you] may choose/exile/discard"
/// makes the post-reveal choice optional.
fn reveal_choice_is_optional(lower: &str) -> bool {
    alt((
        tag::<_, _, OracleError<'_>>("you may choose "),
        tag("may choose "),
        tag("you may exile "),
        tag("may exile "),
        tag("you may discard "),
        tag("may discard "),
    ))
    .parse(lower)
    .is_ok()
}

/// CR 608.2c + CR 701.20a: the object phrase of a clause that acts on a card
/// chosen from a revealed hand — "a/an/one [<type>] card [they | that player |
/// those players] revealed this way". Returns the chosen card's filter, or
/// `None` when no such phrase is present. Mass forms ("each nonland card revealed
/// this way", Fall; "for each blue instant card revealed this way", Sirocco) and
/// conditions ("a card with the chosen name is revealed this way") carry no
/// singular article + "card" + "revealed this way" run and are not matched.
/// The description is recognized in place and read by `parse_type_phrase_folding`
/// as printed.
pub(super) fn parse_revealed_this_way_card_filter(lower: &str) -> Option<TargetFilter> {
    let description = nom_primitives::scan_at_word_boundaries(lower, |input| {
        let (input, _) =
            alt((tag::<_, _, OracleError<'_>>("a "), tag("an "), tag("one "))).parse(input)?;
        // CR 608.2c: "card" alone, or a type phrase whose head noun is "card" —
        // kept as the printed slice for the type-phrase authority below.
        let (input, description) = alt((
            value(None, tag::<_, _, OracleError<'_>>("card")),
            map(
                recognize(terminated(take_until(" card"), tag(" card"))),
                Some,
            ),
        ))
        .parse(input)?;
        let (input, _) = opt(alt((
            tag::<_, _, OracleError<'_>>(" they"),
            tag(" that player"),
            tag(" those players"),
        )))
        .parse(input)?;
        let (input, _) = tag(" revealed this way").parse(input)?;
        Ok((input, description))
    })?;
    let filter = match description {
        None => TargetFilter::Typed(TypedFilter::card()),
        Some(phrase) => {
            let (filter, rem) = parse_type_phrase_folding(phrase);
            if !rem.trim().is_empty() {
                return None;
            }
            filter
        }
    };
    matches!(filter, TargetFilter::Typed(_)).then_some(filter)
}

pub(super) fn parse_followup_continuation_ast(
    text: &str,
    previous_effect: &Effect,
    ctx: &mut ParseContext,
) -> Option<ContinuationAst> {
    parse_followup_continuation_ast_with_search_destination(text, previous_effect, ctx, false)
}

/// CR 608.2c: an admitted discard-scoped search can restate its delivery
/// using the searcher's pronoun.
pub(super) fn parse_discard_scoped_search_hand_restatement(
    text: &str,
    previous: &Effect,
) -> Option<ContinuationAst> {
    if !matches!(
        previous,
        Effect::ChangeZone {
            origin: Some(Zone::Library),
            destination: Zone::Hand,
            ..
        }
    ) {
        return None;
    }
    let lower = text.to_lowercase();
    let (_, (_, referent)) = all_consuming(parse_search_result_put_into_hand_restatement)
        .parse(strip_search_result_subject(lower.trim()))
        .ok()?;
    matches!(
        referent,
        SearchResultReferent::It | SearchResultReferent::ThatCard
    )
    .then_some(ContinuationAst::SearchResultClauseHandled)
}

/// Variant used by the effect-chain assembler when the effective previous
/// effect was produced by a structural `SearchDestination` continuation. The
/// provenance is needed because multi-zone searches deliberately lower their
/// move with `origin: None`.
pub(super) fn parse_followup_continuation_ast_with_search_destination(
    text: &str,
    previous_effect: &Effect,
    ctx: &mut ParseContext,
    previous_is_search_destination_exile: bool,
) -> Option<ContinuationAst> {
    let lower = text.to_lowercase();
    let face_down_profile_spec =
        parse_theyre_face_down_profile(&lower).or_else(|| parse_its_face_down_profile(&lower));
    // The object phrase of a "… revealed this way" consumer after a hand reveal,
    // parsed once for the guarded arm below.
    let revealed_this_way_card = if let Effect::RevealHand { .. } = previous_effect {
        parse_revealed_this_way_card_filter(&lower)
    } else {
        None
    };

    match previous_effect {
        Effect::ChooseAndSacrificeRest { .. } => parse_choose_and_sacrifice_rest_followup(&lower),
        Effect::SearchLibrary { split: Some(_), .. }
            if super::search::is_zone_pair_search_split_clause(&lower) =>
        {
            Some(ContinuationAst::SearchResultClauseHandled)
        }
        Effect::SearchLibrary { .. } if is_search_result_reveal_clause(&lower) => {
            Some(ContinuationAst::SearchRevealResult)
        }
        Effect::RevealHand { .. }
            if nom_primitives::scan_contains(&lower, "card from it")
                || nom_primitives::scan_contains(&lower, "card from among")
                || nom_primitives::scan_contains(&lower, "one of them")
                || nom_primitives::scan_contains(&lower, "one of those") =>
        {
            // CR 608.2c + CR 608.2d: "… card from it for each <quantity>" (Last
            // Rites) chooses that many cards; the filter is read without the count.
            let (lower, choice_count) = super::split_reveal_choice_for_each(&lower, ctx);
            let card_filter = if nom_primitives::scan_at_word_boundaries(lower, |input| {
                alt((
                    tag::<_, _, OracleError<'_>>("one of them"),
                    tag("one of those"),
                ))
                .parse(input)
            })
            .is_some()
            {
                None
            } else if alt((
                tag::<_, _, OracleError<'_>>("you may choose "),
                tag("you choose "),
                tag("may choose "),
                tag("choose "),
            ))
            .parse(lower)
            .is_ok()
            {
                Some(super::parse_choose_filter(lower, ctx))
            } else {
                Some(super::parse_choose_filter_from_sentence(lower, ctx))
            };
            let choice_optional = reveal_choice_is_optional(lower);
            Some(ContinuationAst::RevealHandFilter {
                card_filter,
                choice_optional,
                binding: RevealChoiceBinding::FromIt,
                choice_count,
            })
        }
        // CR 608.2c + CR 701.20a: "<verb> a <type> card [they] revealed this way"
        // acts on a card chosen from the revealed hand — `apply_clause_continuation`
        // lowers the choice (typed card filter) onto a single-player reveal or, after
        // a per-player reveal, as its own co-scoped step; the chain builder re-binds
        // the consumer to the chosen card.
        Effect::RevealHand { .. } if revealed_this_way_card.is_some() => {
            revealed_this_way_card.map(|card_filter| ContinuationAst::RevealHandFilter {
                card_filter: Some(card_filter),
                choice_optional: reveal_choice_is_optional(&lower),
                binding: RevealChoiceBinding::RevealedThisWay,
                choice_count: None,
            })
        }
        Effect::Mana { .. } => {
            // CR 106.6: Only absorb a parsed spend restriction when every branch it
            // names is coverage-supported (see
            // `ManaSpendRestriction::is_coverage_supported`). Unsupported
            // restrictions are deliberately left unabsorbed so the residual clause
            // remains an `Effect::Unimplemented` (honest coverage red) instead of
            // marking a card supported while dropping an unsupported branch from
            // coverage accounting. Do not partially absorb mixed disjunctions. As of
            // CR 708.4 face-down spell casting every spend-restriction leaf is
            // production-live, so Tin Street Gossip's mixed disjunction now absorbs
            // (coverage green). A dropped unsupported restriction also drops any
            // paired `grants`; that is intentional (no real card pairs a grant with
            // an unsupported restriction).
            if let Some((restrictions, grants)) = super::mana::parse_mana_spend_restriction(&lower) {
                if !restrictions.is_empty()
                    && restrictions
                        .iter()
                        .all(ManaSpendRestriction::is_coverage_supported)
                {
                    return Some(ContinuationAst::ManaRestriction {
                        restrictions,
                        grants,
                    });
                }
            }
            // CR 106.6: "that spell can't be countered" as a standalone clause
            // after comma-splitting from the restriction text.
            if let Some(grants) = super::mana::parse_mana_spell_grant(&lower) {
                return Some(ContinuationAst::ManaGrant { grants });
            }
            None
        }
        // CR 702.34a / CR 702.128a / CR 702.180a: the redundant cost-clarification
        // sentence ("The/Its [flashback|embalm|harmonize] cost is equal to
        // its/that card's mana cost") that follows a self-cost graveyard keyword
        // grant. The grant already carries `ManaCost::SelfManaCost`, so this
        // sentence adds no semantics — absorb it so it never lowers to
        // `Effect::Unimplemented`. Gated on the preceding GenericEffect actually
        // carrying a self-cost graveyard keyword (Flashback/Embalm/Harmonize).
        Effect::GenericEffect {
            static_abilities, ..
        } if parse_self_cost_keyword_clarification(&lower)
            && static_abilities.iter().any(|def| {
                def.modifications.iter().any(|modification| {
                    matches!(
                        modification,
                        crate::types::ability::ContinuousModification::AddKeyword {
                            keyword: crate::types::keywords::Keyword::Flashback(_)
                                | crate::types::keywords::Keyword::Embalm(_)
                                | crate::types::keywords::Keyword::Harmonize(_)
                        }
                    )
                })
            }) =>
        {
            Some(ContinuationAst::SelfCostKeywordCostClarification)
        }
        // CR 608.2c + CR 109.2: "If an ability of an artifact, creature, or
        // planeswalker is countered this way, that permanent loses all
        // abilities for as long as ~ remains on the battlefield." (Tishana's
        // Tidebinder). The recognizer carries the printed type gate; a rider-shaped
        // clause whose type list it cannot read is claimed and gapped.
        Effect::Counter { .. }
            if let Some(rider) = recognize_counter_loses_abilities_rider(&lower) =>
        {
            match rider {
                CounterLosesAbilitiesRider::Gate(source_filter) => {
                    Some(ContinuationAst::CounterSourceStatic {
                        source_static: Box::new(StaticDefinition::continuous().modifications(
                            vec![crate::types::ability::ContinuousModification::RemoveAllAbilities],
                        )),
                        source_filter,
                    })
                }
                CounterLosesAbilitiesRider::UnreadableTypeList => {
                    Some(ContinuationAst::CounterSourceRiderUnreadable {
                        fragment: lower.trim().to_string(),
                    })
                }
            }
        }
        // CR 701.8 + CR 608.2c: "If a permanent's ability is countered this way,
        // destroy that permanent." (Teferi's Response, Green Slime). Claiming
        // this clause as a continuation prevents the generic sequence parser
        // from emitting a stray chained `Destroy { ParentTarget }`.
        Effect::Counter { .. } if recognize_counter_destroy_rider(&lower) => {
            Some(ContinuationAst::CounterSourceRiderDestroy)
        }
        // CR 701.6a + CR 614.1a: "If that spell is countered this way, put it
        // <zone> instead of into that player's graveyard." (Memory Lapse,
        // Remand, Spell Crumple). The `scan_contains` pre-guard mirrors the
        // source-rider arms above; the real classification is the combinator
        // recognizer, which returns `None` for unsupported destinations
        // (Hinder) so those cards stay honestly gapped; "exile it instead"
        // (Transcendent Dragon) also returns `None` and lowers to the exile rider.
        Effect::Counter { .. }
            if nom_primitives::scan_contains(&lower, "countered this way") => // allow-noncombinator
        {
            recognize_counter_spell_zone_redirect(&lower)
                .map(|destination| ContinuationAst::CounterSpellZoneRedirect { destination })
        }
        // CR 707.10c: "You may choose new targets for the copy/copies." after a
        // CopySpell — directly, or wrapped in a CreateDelayedTrigger ("When you
        // next cast ..., copy that spell"). The guard re-confirms the wrapper
        // actually contains a CopySpell.
        //
        // NOT the mana-spend-trigger shape (Pyromancer's Goggles, Primal Wellspring):
        // there the `CopySpell` is created by a POST-pass fold
        // (`oracle::extract_mana_spend_trigger_from_chain`), so it does not exist yet
        // when this recognizer runs and no arm here could bind it. That sentence is
        // reclaimed from its honest `orphaned_copy_retarget` residual by the fold
        // itself, via `absorb_orphaned_copy_retarget`.
        Effect::CopySpell { .. } | Effect::CreateDelayedTrigger { .. }
            if effect_wraps_copy_spell(previous_effect)
                && recognize_copy_retarget_clause(&lower) =>
        {
            Some(ContinuationAst::CopyMayRetarget {
                all_copies: copy_retarget_clause_all_copies(&lower).unwrap_or(false),
            })
        }
        // CR 702.75a + CR 406.3: "exile <N> of them face down" after a private
        // `Dig` (the "look at the top N cards of <player>'s library" look step)
        // — the Gonti, Lord of Luxury class (one) and Black Cat, Cunning Thief
        // (two). The controller selects exactly `count` of the looked-at cards and
        // exiles them face down. Patches the `Dig` into the
        // Hideaway shape (keep_count: count, destination: Exile) + chains a
        // `HideawayConceal` so the player-selected dug cards are the ones exiled
        // face down and linked to the source — NOT a sibling
        // `ChangeZone { ParentTarget }`, which exiled the trigger source itself.
        // `reveal: false` scopes this to the private look form.
        Effect::Dig { reveal: false, .. }
            if let Some((count, enter_with_counters)) =
                parse_exile_n_of_them_face_down(&lower) =>
        {
            // CR 122.1: carry any "... face down with a <type> counter on it"
            // rider so the fusion places the counters on the CHOSEN dug card.
            Some(ContinuationAst::ExileLookedAtCardsFaceDown {
                count,
                enter_with_counters,
            })
        }
        // CR 201.2 + CR 608.2c: "[You may] put one of those cards onto the
        // battlefield if it has the same name as a permanent" after Dig —
        // Mitotic-Manipulation-style name-match selection. Patches the
        // preceding Dig with destination=Battlefield, keep_count=1, up_to=true
        // (always optional — "may" or implicit "if"), and a filter that
        // restricts selectable cards to those sharing a name with any
        // permanent currently on the battlefield.
        Effect::Dig { .. }
            if (nom_primitives::scan_contains(&lower, "one of those cards")
                || nom_primitives::scan_contains(&lower, "one of them"))
                && nom_primitives::scan_contains(&lower, "onto the battlefield")
                && (nom_primitives::scan_contains(&lower, "the same name as a permanent")
                    || nom_primitives::scan_contains(&lower, "shares a name with a permanent")) =>
        {
            use crate::types::ability::{FilterProp, TypedFilter};
            Some(ContinuationAst::DigFromAmong {
                quantity: PutCount::up(1),
                filter: TargetFilter::Typed(TypedFilter::default().properties(vec![
                    FilterProp::NameMatchesAnyPermanent { controller: None },
                ])),
                destination: Some(Zone::Battlefield),
                rest_destination: None,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                rest_library_position: None,
                enters_under: None,
                face_down_profile: None,
                enter_tapped: false,
                enters_attacking: false,
                // "put one of those cards onto the battlefield" — a put, not a reveal.
                reveal_verb: false,
                caused_by: None,
                enter_with_counters: vec![],
                constraint: None,
            })
        }
        // "You may put one of those cards back on top of your library" after
        // Dig — keep up to one looked-at card on top, leaving the remainder
        // for a following rest-placement clause.
        Effect::Dig { .. } if parse_put_one_dig_card_on_top(&lower).is_some() => {
            let (quantity, rest_order) =
                parse_put_one_dig_card_on_top(&lower).expect("continuation guard just matched");
            Some(ContinuationAst::DigFromAmong {
                quantity,
                filter: TargetFilter::Any,
                destination: Some(Zone::Library),
                rest_destination: matches!(rest_order, DigRestOrder::Random)
                    .then_some(Zone::Library),
                rest_split_top_count: None,
                rest_order,
                rest_library_position: None,
                enters_under: None,
                face_down_profile: None,
                enter_tapped: false,
                enters_attacking: false,
                // "put one ... back on top" — a put, not a reveal.
                reveal_verb: false,
                caused_by: None,
                enter_with_counters: vec![],
                constraint: None,
            })
        }
        // "put them back in any order" after Dig means all looked-at cards
        // stay in the library and the player's submitted order becomes the
        // new top order. Leave keep_count unset so runtime resolves dynamic N.
        Effect::Dig { .. } if parse_put_all_back_in_any_order(&lower) => {
            Some(ContinuationAst::PutRest {
                destination: Zone::Library,
                reorder_all: true,
                rest_order: DigRestOrder::Preserve,
                complement_of_put: None,
                rest_library_position: None,
            })
        }
        Effect::SearchLibrary {
            source_zones,
            target_player: None,
            ..
        } if source_zones.len() >= 2 && parse_exile_rest_clause(&lower) => {
            Some(ContinuationAst::ExileSearchRemainder)
        }
        Effect::SearchLibrary { .. } | Effect::Shuffle { .. } | Effect::Dig { .. }
            if parse_put_chosen_cards_at_library_position(&lower).is_some() =>
        {
            Some(ContinuationAst::PutChosenCardsAtLibraryPosition {
                position: parse_put_chosen_cards_at_library_position(&lower)
                    .expect("guard parsed position"),
            })
        }
        Effect::ChangeZone { .. } | Effect::ChooseFromZone { .. }
            if parse_becomes_foretold_continuation(&lower) =>
        {
            Some(ContinuationAst::BecomesForetold)
        }
        Effect::ChangeZone { .. } | Effect::ChooseFromZone { .. }
            if parse_becomes_plotted_continuation(&lower) =>
        {
            Some(ContinuationAst::BecomesPlotted)
        }
        // "Exile the rest" after Dig — sets rest_destination on the preceding
        // looked-at pile while preserving any prior kept-card destination.
        Effect::Dig { .. } if parse_exile_rest_clause(&lower) => {
            Some(ContinuationAst::PutRest {
                destination: Zone::Exile,
                reorder_all: false,
                rest_order: DigRestOrder::Preserve,
                complement_of_put: None,
                rest_library_position: None,
            })
        }
        // CR 406.3 + CR 701.20e: "[then] exile it/them [face down]" after a
        // private `Dig` (the "look at the top N cards of <player>'s library"
        // look step). This is the Gonti, Canny Acquisitor impulse idiom —
        // "look at the top card of that player's library, then exile it face
        // down. You may play that card ...". Plain `Dig` only inspects the top
        // cards (CR 701.20e); without a destination they stay in the library,
        // so the exile clause must rewrite the `Dig` into an `Effect::ExileTop`
        // (the face-down impulse-exile primitive shared with Cunning Rhetoric /
        // Bomat Courier) for the looked-at card to actually leave the library.
        //
        // `reveal: false` scopes this to the private "look at" form — a public
        // "reveal the top card ... then exile it" is a different visibility
        // class and is not the impulse idiom. `parse_exile_looked_at_card`
        // composes the pronoun and optional "face down" axes with combinators.
        Effect::Dig {
            player: dig_player,
            count,
            reveal: false,
            ..
        } if parse_exile_looked_at_card(&lower).is_some() => {
            // CR 406.3: hidden-information suffix → the card is exiled face down.
            let face_down = parse_exile_looked_at_card(&lower).unwrap_or(false);
            // CR 608.2c: "that player's library" parsed to `ParentTarget` at the
            // Dig site; re-resolve it through the shared library-owner combinator
            // so a damage/attack trigger binds to `TriggeringPlayer` (the proven
            // Cunning Rhetoric path) rather than the blocked-attacker object that
            // `ParentTarget` resolves to in a combat-damage context.
            let player = match dig_player {
                TargetFilter::ParentTarget => super::imperative::that_player_library_filter(ctx),
                other => other.clone(),
            };
            Some(ContinuationAst::ExileLookedAtCard {
                player,
                count: count.clone(),
                face_down,
            })
        }
        // CR 608.2c + CR 701.20a: "Then put all cards revealed this way that weren't
        // put onto the battlefield <rest zone>" names a public reveal's rest pile by
        // complement (Genesis Wave, Saheeli's Directive, Knickknack Ouphe, Genesis
        // Storm). The from-among / "put that card" clause that decides the put zone is
        // absorbed and patches the reveal only at lowering, so this sees the unpatched
        // reveal: record the excluded zone and let lowering bind it (the `PutRest`
        // branch of `apply_clause_continuation`). A private look publishes no
        // "revealed this way" population. Checked before the generic Dig arm, which
        // rejects any clause mentioning "onto the battlefield".
        Effect::Dig { reveal: true, .. } | Effect::RevealUntil { .. }
            if let Ok((_, remainder)) = parse_revealed_not_put_remainder(lower.trim()) =>
        {
            Some(ContinuationAst::PutRest {
                destination: remainder.destination,
                reorder_all: false,
                rest_order: remainder.rest_order,
                complement_of_put: Some(remainder.excluded),
                rest_library_position: None,
            })
        }
        // CR 608.2c + CR 701.20e: "[then] [you may] exile <count> [<filter>] from
        // among them [and the rest …]" after a look is that look's own kept
        // selection (the face-down form above keeps precedence). Fuse it into the
        // Dig's keep so the picked card is the only one exiled and the following
        // "the exiled card" anaphor binds to it.
        Effect::Dig { .. } if parse_exile_from_among_keep_clause(lower.trim()).is_ok() => {
            parse_dig_from_among(&lower, text, ctx)
        }
        // "put the rest on the bottom" / "put them back" after Dig — sets
        // rest_destination on the preceding Dig effect. "put those cards" is
        // deliberately EXCLUDED: after a look-only Dig, "put those cards into
        // your graveyard" names the whole looked-at set (not a remainder), and
        // the zero-keep Dig path returns before applying that destination. A move
        // of the revealed cards onto the battlefield is not a rest pile (its
        // destination has no rest-pile reading), so it parses as its own
        // instruction (Game Preserve: "put those cards onto the battlefield").
        // An optional "you may put …" is likewise its own instruction
        // (CR 608.2c): folding it into the look would make the choice
        // unconditional, so it is assembled and bound as a separate clause.
        Effect::Dig { .. }
            if !nom_primitives::scan_contains(&lower, "you may")
                && !nom_primitives::scan_contains(&lower, "onto the battlefield")
                && (nom_primitives::scan_contains(&lower, "put them back")
                    || nom_primitives::scan_contains(&lower, "put the rest")) =>
        {
            let destination = if nom_primitives::scan_contains(&lower, "into your graveyard")
                || nom_primitives::scan_contains(&lower, "into their graveyard")
            {
                Zone::Graveyard
            } else if nom_primitives::scan_contains(&lower, "into your hand")
                || nom_primitives::scan_contains(&lower, "into their hand")
            {
                Zone::Hand
            } else {
                // Default: bottom of library (covers "on the bottom", "back in any order", etc.)
                Zone::Library
            };
            let rest_order = parse_put_rest_on_bottom_line(&lower)
                .map(|(_, order)| order)
                .unwrap_or_else(|_| {
                    // CR 401.4: "put those cards on the bottom ... in any order" also
                    // indicates player-chosen order, not just "put the rest on the bottom".
                    if destination == Zone::Library
                        && nom_primitives::scan_contains(&lower, "in any order")
                    {
                        DigRestOrder::PlayerChoice
                    } else {
                        DigRestOrder::Preserve
                    }
                });
            Some(ContinuationAst::PutRest {
                destination,
                reorder_all: false,
                rest_order,
                complement_of_put: None,
                rest_library_position: (destination == Zone::Library)
                    .then(|| super::parse_put_rest_library_position(&lower))
                    .flatten()
                    .map(Box::new),
            })
        }
        // CR 608.2c + CR 701.20b (Portent of Calamity / Sanar class): "Put the
        // rest into your graveyard" after a per-category exile from among the
        // revealed cards. The rest are the revealed cards still in the library
        // (not the cards just exiled into the chain tracked set).
        Effect::ForEachCategory {
            action: ForEachCategoryAction::ExileFromPool { .. },
            ..
        } if put_rest_targets_revealed_remainder(&lower) =>
        {
            let destination = if nom_primitives::scan_contains(&lower, "into your graveyard")
                || nom_primitives::scan_contains(&lower, "into their graveyard")
            {
                Zone::Graveyard
            } else if nom_primitives::scan_contains(&lower, "into your hand")
                || nom_primitives::scan_contains(&lower, "into their hand")
            {
                Zone::Hand
            } else {
                // "on the bottom", "on top of", and other library rest piles.
                Zone::Library
            };
            Some(ContinuationAst::PutRest {
                destination,
                reorder_all: false,
                rest_order: DigRestOrder::Preserve,
                complement_of_put: None,
                rest_library_position: None,
            })
        }
        // CR 701.20a + CR 608.2c: A reveal-until rest-pile clause may be
        // separated from the RevealUntil by a transparent intervening effect
        // ("~ deals damage equal to that card's mana value. Put that card into
        // your hand and the rest ..."). Recognize the rest-pile clause here;
        // apply_continuation_ast searches backward to patch the earlier
        // RevealUntil, so no standalone PutAtLibraryPosition is emitted.
        Effect::DealDamage { .. } if is_reveal_until_rest_pile_clause_after_intervening_effect(&lower) => {
            Some(ContinuationAst::PutRest {
                destination: parse_reveal_until_rest_zone(&lower).unwrap_or(Zone::Library),
                reorder_all: false,
                rest_order: DigRestOrder::Preserve,
                complement_of_put: None,
                rest_library_position: None,
            })
        }
        // CR 202.3 + CR 608.2c: "If its mana value is <comparator> <dynamic
        // quantity>, put it onto <zone>. [Otherwise, put it into <zone>.]" — a
        // card-property branch on the hit card's own mana value (Part in
        // Friendship). Checked BEFORE the bare "put it" arm below: that arm's
        // substring scan for "onto the battlefield" cannot see the leading
        // "if" condition and would otherwise treat the whole conditional
        // sentence as an unconditional kept-destination override, silently
        // dropping the "if" (and, per the DynamicQty swallow detector, its
        // dynamic quantity).
        Effect::RevealUntil { .. } if parse_reveal_until_conditional_kept(lower.trim()).is_ok() => {
            parse_reveal_until_conditional_kept(lower.trim())
                .ok()
                .map(|(_, continuation)| continuation)
        }
        // CR 701.20a + CR 608.2c: matched-set disposition "put all <until-filter> cards revealed
        // this way <zone>" (Mass Polymorph, Synthetic Destiny, Old Stickfingers).
        Effect::RevealUntil { filter, .. }
            if parse_reveal_until_matched_set_to_zone(lower.trim(), filter).is_ok() =>
        {
            parse_reveal_until_matched_set_to_zone(lower.trim(), filter)
                .ok()
                .map(|(_, continuation)| continuation)
        }
        // CR 701.20a + CR 608.2c: "Put any number of those [filter] cards onto the
        // battlefield, then put the rest … on the bottom … in a random order"
        // (Aurora Awakener). This is the multi-match disposition over the *set* of
        // matched cards: the controller chooses any subset for the battlefield and
        // every other revealed card goes to the rest pile. Absorbs into
        // `RevealUntilDisposition::ChooseAnyNumber` via the `any_number` flag.
        // Checked before "put that card" because "any number of those" is a
        // distinct disposition and never contains the singular "that card".
        Effect::RevealUntil { .. }
            if nom_primitives::scan_contains(&lower, "put any number of those")
                || nom_primitives::scan_contains(&lower, "puts any number of those") =>
        {
            // CR 701.20a: the only destination this disposition currently targets
            // is the battlefield ("put any number of those permanent cards onto
            // the battlefield"); a hand variant would slot in here identically.
            let (destination, enter_tapped, enters_attacking) =
                if nom_primitives::scan_contains(&lower, "onto the battlefield") {
                    (
                        Zone::Battlefield,
                        nom_primitives::scan_contains(&lower, "tapped"),
                        nom_primitives::scan_contains(&lower, "attacking"),
                    )
                } else {
                    (Zone::Hand, false, false)
                };
            let (rest_destination, rest_order) = parse_reveal_until_rest_zone_and_order(&lower);
            // "under your control" stamps the controller of the kept cards; absent
            // the clause they enter under the revealing player's control by default.
            // Mirrors the singular "put that card" arm so the set-disposition path
            // inherits the same enters-under building block.
            let enters_under = if nom_primitives::scan_contains(&lower, "under your control") {
                Some(ControllerRef::You)
            } else {
                None
            };
            Some(ContinuationAst::RevealUntilKept {
                destination,
                enter_tapped,
                enters_attacking,
                any_number: true,
                rest_destination,
                rest_order,
                enters_under,
                optional_decline: None,
            })
        }
        // CR 701.20a: "put that card into your hand / onto the battlefield" after RevealUntil
        // — overrides kept_destination. Also extracts rest_destination from a compound
        // rest clause merged on "and" (suppressed split because the rest-subject — "the
        // rest", "all other cards", "the other cards" — does not start with a recognized
        // imperative verb). Both bare imperative ("put that card", second-person
        // reveal-until) and third-person ("the player puts that card",
        // Polymorph / Proteus Staff / Transmogrify) forms are accepted.
        //
        // Plural filtered kept clauses ("put those land cards onto the battlefield tapped",
        // The Ring Goes South) use the same RevealUntilKept patch — checked before the
        // RevealUntilAllToZone arm because "those land cards" is not a "those cards"
        // substring and must not fall through with the default Hand kept destination.
        Effect::RevealUntil { .. }
            if nom_primitives::scan_contains(&lower, "put that card")
                || nom_primitives::scan_contains(&lower, "puts that card")
                || nom_primitives::scan_contains(&lower, "put it")
                || nom_primitives::scan_contains(&lower, "puts it")
                || ((nom_primitives::scan_contains(&lower, "put those")
                    || nom_primitives::scan_contains(&lower, "puts those"))
                    && nom_primitives::scan_contains(&lower, "onto the battlefield")) =>
        {
            let (destination, enter_tapped, enters_attacking) =
                if nom_primitives::scan_contains(&lower, "onto the battlefield") {
                    let tapped = nom_primitives::scan_contains(&lower, "tapped");
                    // CR 508.4: "put that card onto the battlefield tapped and
                    // attacking" (Raph & Mikey, Fireflux Squad).
                    let attacking = nom_primitives::scan_contains(&lower, "attacking");
                    (Zone::Battlefield, tapped, attacking)
                } else {
                    // Default "into your hand"
                    (Zone::Hand, false, false)
                };
            let (rest, rest_order) = parse_reveal_until_rest_zone_and_order(&lower);
            // CR 701.20a + CR 608.2c: "you may put that card onto the battlefield"
            // makes the kept destination a controller choice. The decline zone is
            // the explicit "if you don't, put it into your hand" (→ Hand) or the
            // bottom-of-library rest pile by default (→ Library).
            let optional = nom_primitives::scan_contains(&lower, "you may put");
            let optional_decline = if optional {
                Some(if nom_primitives::scan_contains(&lower, "into your hand") {
                    Zone::Hand
                } else {
                    Zone::Library
                })
            } else {
                None
            };
            let enters_under = if nom_primitives::scan_contains(&lower, "under your control") {
                Some(ControllerRef::You)
            } else {
                None
            };
            Some(ContinuationAst::RevealUntilKept {
                destination,
                enter_tapped,
                enters_attacking,
                any_number: false,
                rest_destination: rest,
                rest_order,
                enters_under,
                optional_decline,
            })
        }
        // CR 701.20a: "put the rest" / "the rest on the bottom" / "put the revealed cards"
        // after RevealUntil — overrides rest_destination. The "the rest" without "put"
        // occurs when split_clause_sequence splits "put X and the rest" on "and".
        // Also recognizes the third-person "puts" verb form (Polymorph chain).
        // CR 701.20a: "puts those cards into [zone]" / "put all cards revealed this way
        // into [zone]" after RevealUntil — the entire revealed pile (matching card +
        // everything revealed before it) goes to the same zone. Checked before the PutRest
        // arm because "those cards" / "all cards revealed this way" is a distinct
        // semantic from "the rest" and must override both kept_destination and rest_destination.
        // Used by Balustrade Spy, Consuming Aberration, Destroy the Evidence, Undercity
        // Informer, Erratic Mutation.
        Effect::RevealUntil { .. }
            if parse_reveal_until_all_to_zone_continuation(lower.trim()).is_ok() =>
        {
            parse_reveal_until_all_to_zone_continuation(lower.trim())
                .ok()
                .map(|(_, cont)| cont)
        }
        //   • "put the revealed cards" / "put them back" after RevealUntil — the
        //     revealed pile's destination override for the non-matching cards only.
        //   • "all other cards revealed this way" / "the other cards" / "exile all
        //     other cards revealed this way" — second-sentence rest clauses for
        //     Spoils of the Vault, Sacred Guide, Reviving Vapors and the broader
        //     "all other cards" family.
        Effect::RevealUntil { .. }
            if nom_primitives::scan_contains(&lower, "put the rest")
                || nom_primitives::scan_contains(&lower, "puts the rest")
                || nom_primitives::scan_contains(&lower, "the rest on the bottom")
                || nom_primitives::scan_contains(&lower, "the rest into your graveyard")
                || nom_primitives::scan_contains(&lower, "put the revealed cards")
                || nom_primitives::scan_contains(&lower, "put them back")
                || nom_primitives::scan_contains(&lower, "all other cards revealed this way")
                || nom_primitives::scan_contains(&lower, "other cards revealed this way") =>
        {
            // Delegate to the shared rest-zone/order matcher so the kept-card and
            // standalone-rest arms recognize the same destination and ordering
            // phrases ("in a random order" / "in any order", CR 401.4).
            let (destination, rest_order) = parse_reveal_until_rest_zone_and_order(&lower);
            Some(ContinuationAst::PutRest {
                destination: destination.unwrap_or(Zone::Library),
                reorder_all: false,
                rest_order,
                complement_of_put: None,
                rest_library_position: None,
            })
        }
        // "create a ... token and suspect it" → chain suspect on last created token
        Effect::Token { .. }
            if tag::<_, _, OracleError<'_>>("suspect ")
                .parse(lower.as_str())
                .is_ok() =>
        {
            Some(ContinuationAst::SuspectLastCreated)
        }
        // CR 701.19c + CR 608.2c: "It can't be regenerated" prevents regeneration shields;
        // later text modifies the preceding Destroy instruction per CR 608.2c. The
        // antecedent may be nested inside a CreateDelayedTrigger wrapper (Merieke Ri
        // Berit's "When ~ leaves the battlefield or becomes untapped, destroy that
        // creature. It can't be regenerated.") — mirrors the CopySpell arm above.
        // Ordered after the CopySpell arm (whose guard fails for a destroy-wrapping
        // trigger), so a CreateDelayedTrigger that wraps a Destroy falls through to
        // here rather than being intercepted.
        Effect::Destroy { .. } | Effect::DestroyAll { .. } | Effect::CreateDelayedTrigger { .. }
            if effect_wraps_destroy_like(previous_effect)
                && (nom_primitives::scan_contains(&lower, "can't be regenerated")
                    || nom_primitives::scan_contains(&lower, "can\u{2019}t be regenerated")
                    || nom_primitives::scan_contains(&lower, "cannot be regenerated")) =>
        {
            Some(ContinuationAst::CantRegenerate {
                scope: cant_regenerate_scope(&lower),
            })
        }
        // CR 120.4a + CR 608.2c + CR 702: excess-damage redirect rider on a
        // `DealDamage` (Flame Spill, Gandalf's Sanction, Ravenous Tyrannosaurus),
        // optionally source-keyword-gated (Ram Through's "If the creature you
        // control has trample" prefix). The combinator owns the full rider shape
        // so unrelated "if" clauses or partial excess-damage fragments fail closed.
        Effect::DealDamage { .. } => parse_excess_damage_to_controller_rider(&lower)
            .ok()
            .map(|(_, source_keyword_condition)| ContinuationAst::ExcessDamageToController {
                source_keyword_condition,
            }),
        Effect::ChooseFromZone { .. } if parse_put_rest_on_bottom_line(&lower).is_ok() => {
            Some(ContinuationAst::PutChoiceRemainderOnBottom)
        }
        Effect::ChooseFromZone { .. } => parse_choice_partition_destinations(&lower)
            .map(|(chosen_destination, rest_destination, rest_enter_tapped)| {
                ContinuationAst::ChoicePartitionDestinations {
                    chosen_destination,
                    rest_destination,
                    rest_enter_tapped,
                }
            })
            .or_else(|| {
                parse_put_chosen_cards_at_library_position(&lower)
                    .map(|position| ContinuationAst::PutChosenCardsAtLibraryPosition { position })
            }),
        // CR 608.2d: "Choose/You choose/An opponent chooses one/two/N of them/those"
        // after ChangeZone, ExileTop, RevealTop, RevealHand, or a search whose found
        // cards wait in the library → ChooseFromZone building block. The targeted
        // form ("Target opponent chooses …", CR 115.1a / CR 115.1c / CR 115.1d +
        // CR 601.2c) announces its chooser as a target, so it is lowered as a subject clause
        // (`lower_targeted_pool_chooser`), never collapsed into `Chooser::Opponent`.
        Effect::ChangeZone { .. }
        | Effect::ExileTop { .. }
        | Effect::RevealTop { .. }
        | Effect::RevealHand { .. }
        | Effect::SearchLibrary { .. }
            if (nom_primitives::scan_contains(&lower, "of them")
                || nom_primitives::scan_contains(&lower, "of those"))
                && alt((
                    tag::<_, _, OracleError<'_>>("choose "),
                    tag("you choose "),
                    tag("an opponent chooses "),
                ))
                .parse(lower.as_str())
                .is_ok() =>
        {
            let count = parse_choose_count_from_text(&lower);
            let chooser = if tag::<_, _, OracleError<'_>>("an opponent chooses ")
                .parse(lower.as_str())
                .is_ok()
            {
                Chooser::Opponent
            } else {
                Chooser::Controller
            };
            Some(ContinuationAst::ChooseFromExile { count, chooser })
        }
        Effect::ChangeZone {
            origin: Some(Zone::Library),
            destination: Zone::Hand,
            ..
        } if matches!(
            lower.trim(),
            "reveal that card" | "reveal those cards" | "reveal the card" | "reveal them" | "reveal it"
        ) || all_consuming(parse_put_into_your_hand_prefix)
            .parse(lower.trim())
            .is_ok_and(|(_, referent)| matches!(
                referent,
                SearchResultReferent::It | SearchResultReferent::ThatCard
            )) =>
        {
            Some(ContinuationAst::SearchResultClauseHandled)
        }
        Effect::SearchOutsideGame {
            destination: Zone::Hand,
            ..
        } if matches!(
            lower.trim(),
            "put that card into your hand" | "put it into your hand"
        ) =>
        {
            Some(ContinuationAst::SearchResultClauseHandled)
        }
        // CR 701.23a + CR 701.18a: When the preceding SearchDestination
        // continuation already moved the found card onto the battlefield
        // (e.g., Assassin's Trophy / Ranging Raptors / Harrow compound), the
        // explicit "put it onto the battlefield" chunk in the same sentence is
        // a paraphrase and must be absorbed to avoid a duplicate ChangeZone.
        // Third-person search text uses "puts it" (Field of Ruin) and has the
        // same meaning as the imperative "put it" form.
        //
        // CR 701.23i + CR 608.2c: Iterated-search variants (Winds of Abandon class)
        // surface a plural subject ("those players put those cards onto the
        // battlefield tapped") because the search step has `repeat_for:
        // TrackedSetSize`. The compound has already been folded by the
        // SearchDestination intrinsic continuation; the standalone restatement
        // here would duplicate the ChangeZone if not absorbed. Use a structural
        // prefix-strip on the player-subject so all (subject × pronoun × tapped)
        // permutations match without N! enumerated arms.
        Effect::ChangeZone {
            origin,
            destination: Zone::Battlefield,
            ..
        } if matches!(origin, None | Some(Zone::Library))
            && is_search_result_put_onto_battlefield_restatement(&lower) =>
        {
            Some(ContinuationAst::SearchResultClauseHandled)
        }
        Effect::ChangeZone {
            origin,
            destination: Zone::Exile,
            ..
        } if (matches!(origin, Some(Zone::Library))
            || (origin.is_none() && previous_is_search_destination_exile))
            && parse_exile_search_result_clause(&lower) == Some(true) =>
        {
            Some(ContinuationAst::ExileSearchResultFaceDown)
        }
        Effect::ChangeZone {
            origin,
            destination: Zone::Exile,
            ..
        } if (matches!(origin, Some(Zone::Library))
            || (origin.is_none() && previous_is_search_destination_exile))
            && parse_exile_search_result_clause(&lower) == Some(false) =>
        {
            Some(ContinuationAst::SearchResultClauseHandled)
        }
        Effect::ChangeZone {
            origin: Some(Zone::Library),
            destination: Zone::Hand,
            ..
        } if matches_put_rest_on_bottom_line(&lower) =>
        {
            Some(ContinuationAst::PutChoiceRemainderOnBottom)
        }
        // CR 614.12 + CR 122.6: an unconditional "… enters with … counter(s) on it"
        // rider after a battlefield mover becomes that mover's own entry counters.
        Effect::ChangeZone {
            destination: Zone::Battlefield,
            ..
        } if let Some(continuation) = parse_moved_object_entry_counters_continuation(&lower) => {
            Some(continuation)
        }
        // CR 303.4f + CR 109.2: "Only <permanents> can be enchanted this way." after a
        // put-onto-the-battlefield mass move (Retether) restricts the hosts of the Auras
        // it moves. A miss falls through to the later arms.
        Effect::ChangeZoneAll {
            destination: Zone::Battlefield,
            ..
        } if let Some(filter) = parse_enchanted_this_way_host_restriction(&lower) => {
            Some(ContinuationAst::ChangeZoneHostRestriction { filter })
        }
        // CR 708.2a + CR 205.1a: "They're N/M [types] [subtypes] creatures." (plural,
        // Cyber-Controller) or "It's a/an [types] [subtype] <core-type>." (singular,
        // Yedora's "It's a Forest land.") after a put-face-down clause (the
        // preceding Mill/ChangeZone/ChangeZoneAll carries `face_down_profile`).
        // Refines the face-down profile with the specified characteristics. Placed
        // BEFORE the broad Mill/Dig from-among arm so it claims the spec sentence.
        Effect::Mill { .. }
        | Effect::ChangeZone { .. }
        | Effect::ChangeZoneAll { .. }
        // CR 701.40a + CR 708.2a: "put the top N ... onto the battlefield face
        // down" lowers to `Effect::Manifest` (Cybership), seeded with a
        // `Some(_)` profile by the put-clause. The trailing "They're 2/2 Cyberman
        // artifact creatures." spec refines that seed via the back-walk patcher.
        | Effect::Manifest { profile: Some(_), .. }
        // CR 708.2a + CR 205.1a: "Turn target creature face down. It's a 2/2
        // Cyberman artifact creature." (Cyber Conversion) — the seeded vanilla
        // 2/2 profile on the preceding `TurnFaceDown` is refined by this spec
        // sentence via the back-walk patcher.
        | Effect::TurnFaceDown { profile: Some(_), .. }
            if face_down_profile_spec.is_some() =>
        {
            let profile = face_down_profile_spec.clone()?;
            Some(ContinuationAst::FaceDownProfileSpec { profile })
        }
        // "Put/return up to N [filter] from among them/those cards onto the
        // battlefield/into your hand/to your hand"
        // and "put N of them into your hand [and the rest on the bottom]"
        // after Dig — patches keep_count, filter, destination on the preceding Dig effect.
        //
        // CR 701.17c: An effect that refers to a milled card finds it in the
        // zone it moved to. "...from among the milled cards" after a `Mill`
        // is the same "from among [a prior selection set]" continuation as the
        // Dig form — `parse_dig_from_among` returns a `DigFromAmong`
        // continuation which, in `apply_clause_continuation`, pushes a
        // `TrackedSetFiltered`-targeted sub-ability when the source is a `Mill`.
        Effect::Dig { .. } | Effect::Mill { .. }
            if (nom_primitives::scan_contains(&lower, "from among them")
                || nom_primitives::scan_contains(&lower, "from among those cards")
                || nom_primitives::scan_contains(&lower, "from among the milled cards")
                || nom_primitives::scan_contains(&lower, "milled this way")
                || nom_primitives::scan_contains(&lower, "of them")
                || nom_primitives::scan_contains(&lower, "of those cards")
                || nom_primitives::scan_contains(&lower, "of those"))
                && (nom_primitives::scan_contains(&lower, "onto the battlefield")
                    || nom_primitives::scan_contains(&lower, "into your hand")
                    || nom_primitives::scan_contains(&lower, "into their hand")
                    || nom_primitives::scan_contains(&lower, "to your hand")
                    || nom_primitives::scan_contains(&lower, "to their hand")) =>
        {
            parse_dig_from_among(&lower, text, ctx)
        }
        // CR 701.33: "[You may] reveal [up to] N <filter> cards from among
        // them" after Dig — the reveal-only form where the kept cards are NOT
        // immediately routed to a fixed destination. Used by cards like
        // Zimone's Experiment where subsequent sub_abilities route the
        // revealed cards by type via `TargetFilter::TrackedSetFiltered`. The
        // Dig resolver populates a tracked set with the kept cards;
        // downstream effects consume that set.
        //
        // The guard is `from among` + `reveal` without any inline destination
        // phrase — if the clause carried its own destination, the previous
        // arm (with inline-destination requirement) would have matched first.
        Effect::Dig { .. }
            if nom_primitives::scan_contains(&lower, "reveal")
                && (nom_primitives::scan_contains(&lower, "from among them")
                    || nom_primitives::scan_contains(&lower, "from among those cards"))
                && !nom_primitives::scan_contains(&lower, "onto the battlefield")
                && !nom_primitives::scan_contains(&lower, "into your hand")
                && !nom_primitives::scan_contains(&lower, "into their hand") =>
        {
            parse_dig_from_among(&lower, text, ctx)
        }
        // CR 508.4 / CR 614.1: "It/The token enters tapped and attacking" (singular)
        // or "They/Those tokens enter tapped and attacking" (plural)
        // after CopyTokenOf, Token, or Meld. Tokens/copies always enter
        // unconditionally — no moved-object type gate applies.
        // CR 701.42c: a successfully melded permanent is the single object
        // entering in the follow-up sentence, so the same entry modifier is
        // applied to the preceding Meld effect.
        Effect::CopyTokenOf { .. } | Effect::Token { .. } | Effect::Meld { .. }
            if nom_primitives::scan_contains(&lower, "enters tapped and attacking")
                || nom_primitives::scan_contains(&lower, "enter tapped and attacking") =>
        {
            Some(ContinuationAst::EntersTappedAttacking {
                moved_filter: None,
                destination: entry_continuation_destination(&lower),
            })
        }
        // CR 707.9a + CR 707.9b: "Its equip cost is equal to its mana cost, and it
        // has \"<ability>\"" (The Miniaturizer) keeps defining the token copy.
        Effect::CopyTokenOf { .. }
            if let Some(modifications) =
                super::become_copy_except::parse_copy_exception_sentence(text) =>
        {
            Some(ContinuationAst::CopyTokenExceptions { modifications })
        }
        // CR 707.2 + CR 608.2c: "~ becomes a copy of that creature or planeswalker,
        // and that creature or planeswalker becomes a copy of ~" (Kallist Rhoka).
        // The caller admits it only when both halves are one sentence.
        Effect::BecomeCopy {
            target: TargetFilter::ParentTarget,
            recipient: CopyRecipient::Source,
            mana_value_limit: None,
            additional_modifications,
            ..
        } if additional_modifications.is_empty()
            && all_consuming(parse_copied_object_becomes_copy_of_self)
                .parse(lower.trim())
                .is_ok() =>
        {
            Some(ContinuationAst::BecomeCopyExchange)
        }
        // CR 508.4 / CR 614.1 / CR 614.12: the same followup after a ChangeZone,
        // but the riders may be gated on the MOVED object's type by a leading
        // "if that card is a/an <type>" (Summoner's Grimoire). Condition-aware so
        // the leading clause is no longer silently dropped (Swallow:Condition_If).
        Effect::ChangeZone { .. }
            if nom_primitives::scan_contains(&lower, "enters tapped and attacking")
                || nom_primitives::scan_contains(&lower, "enter tapped and attacking") =>
        {
            parse_change_zone_enters_tapped_attacking(&lower, ctx)
        }
        // CR 701.15a + CR 701.15b: "The token(s) (is|are) goaded [duration]" after token creation.
        // The token-creator set is `Effect::is_token_creator`'s; the detector runs only
        // for its members, and a miss falls through to the later arms.
        effect
            if let Some(continuation) = effect
                .is_token_creator()
                .then(|| try_parse_tokens_goaded_continuation(&lower))
                .flatten() =>
        {
            Some(continuation)
        }
        // CR 608.2c + CR 608.2d: "Each opponent/player gains control of the <object> for
        // which they were chosen" after a player choice. Guard-then-call: a declining
        // recognizer leaves every later arm reachable.
        Effect::Choose { choice_type, .. }
            if let Some(continuation) =
                try_parse_choice_assignment_gains_control(&lower, choice_type) =>
        {
            Some(continuation)
        }
        Effect::ControlNextTurn { .. }
            if nom_primitives::scan_contains(&lower, "after that turn")
                && nom_primitives::scan_contains(&lower, "takes an extra turn") =>
        {
            Some(ContinuationAst::GrantExtraTurnAfterControlledTurn)
        }
        // CR 701.19c + CR 608.2c: "Creatures/A creature destroyed this way
        // can't be regenerated" after any effect — including Token creation
        // (e.g. Kirtar's Wrath threshold: DestroyAll → Token → this clause).
        // Must be checked before the Effect::Token arm so a Token preceding
        // this phrase doesn't shadow the catch-all guard. The Destroy/DestroyAll
        // target is found by `apply_clause_continuation` walking backward.
        _ if nom_primitives::scan_contains(&lower, "destroyed this way can't be regenerated")
            || nom_primitives::scan_contains(
                &lower,
                "destroyed this way can\u{2019}t be regenerated",
            )
            || nom_primitives::scan_contains(
                &lower,
                "destroyed this way cannot be regenerated",
            ) =>
        {
            Some(ContinuationAst::CantRegenerate {
                scope: AnaphorNumber::Singular,
            })
        }
        // Token counter continuations. Two forms:
        //   * Declarative (CR 614.1c + CR 122.6a): "The token enters with X
        //     +1/+1 counters on it[, where X is ...]" or "It enters with X
        //     +1/+1 counters on it[, where X is ...]" → `TokenEntersWithCounters`,
        //     the token's entry counters.
        //   * Imperative followup (CR 608.2c + CR 122.1): "[and] put N [type]
        //     counter(s) on it" after a `create a [token]` clause (G'raha Tia,
        //     Fractal Anomaly, Fractal Tender, Berta — "it" is the just-created
        //     token) → `PutCountersOnLastCreated`, a later
        //     `PutCounter { target: LastCreated }` applied after the token enters.
        Effect::Token { .. } => parse_token_source_power_toughness_followup(&lower)
            .map(|(power, toughness)| ContinuationAst::TokenSourcePowerToughness {
                power,
                toughness,
            })
            .or_else(|| try_parse_token_enters_with_counters(&lower))
            .or_else(|| try_parse_put_counters_on_token_followup(&lower)),
        _ => None,
    }
}

/// CR 707.2: "that <type phrase> becomes a copy of <self>" — the second half of a
/// copy swap, whose subject is the object the first half copied.
fn parse_copied_object_becomes_copy_of_self(input: &str) -> OracleResult<'_, ()> {
    let (rest, _) = preceded(
        tag("that "),
        super::super::oracle_nom::target::parse_type_phrase,
    )
    .parse(input)?;
    value(
        (),
        (
            tag(" becomes a copy of "),
            verify(
                super::super::oracle_nom::target::parse_self_reference,
                |filter: &TargetFilter| matches!(filter, TargetFilter::SelfRef),
            ),
            opt(tag(".")),
        ),
    )
    .parse(rest)
}

/// CR 303.4f + CR 109.2: "only <permanents> can be enchanted this way[.]" — the
/// whole lowercase sentence. The type phrase must name permanents only (permanent
/// types or subtypes, optionally with a controller); a phrase with properties, a
/// negation, or a non-permanent type ("creature cards", "creatures with flying",
/// "nonlegendary creatures", "players") is not recognized and stays unimplemented.
fn parse_enchanted_this_way_host_restriction(lower: &str) -> Option<TargetFilter> {
    let (_, filter) = all_consuming(delimited(
        tag::<_, _, OracleError<'_>>("only "),
        super::super::oracle_nom::target::parse_type_phrase,
        pair(tag(" can be enchanted this way"), opt(tag("."))),
    ))
    .parse(lower)
    .ok()?;
    match &filter {
        TargetFilter::Typed(typed)
            if !typed.type_filters.is_empty()
                && typed.properties.is_empty()
                && typed.type_filters.iter().all(is_permanent_host_type) =>
        {
            Some(filter)
        }
        _ => None,
    }
}

/// CR 109.2: a type-line constraint only a permanent can satisfy as a host —
/// a permanent type, a subtype, or a disjunction of those.
fn is_permanent_host_type(type_filter: &TypeFilter) -> bool {
    match type_filter {
        TypeFilter::Creature
        | TypeFilter::Land
        | TypeFilter::Artifact
        | TypeFilter::Enchantment
        | TypeFilter::Planeswalker
        | TypeFilter::Battle
        | TypeFilter::Permanent
        | TypeFilter::Subtype(_) => true,
        TypeFilter::AnyOf(alternatives) => {
            !alternatives.is_empty() && alternatives.iter().all(is_permanent_host_type)
        }
        TypeFilter::Instant
        | TypeFilter::Sorcery
        | TypeFilter::Kindred
        | TypeFilter::Scheme
        | TypeFilter::Card
        | TypeFilter::Any
        | TypeFilter::Non(_) => false,
    }
}

fn is_reveal_until_rest_pile_clause_after_intervening_effect(lower: &str) -> bool {
    parse_reveal_until_rest_zone(lower).is_some()
        && (nom_primitives::scan_contains(lower, "that card")
            || nom_primitives::scan_contains(lower, "nonland card")
            || nom_primitives::scan_contains(lower, "revealed this way"))
}

fn parse_choose_and_sacrifice_rest_followup(lower: &str) -> Option<ContinuationAst> {
    type E<'a> = OracleError<'a>;
    let lower = lower.trim();

    all_consuming(terminated(
        preceded(
            opt(tag::<_, _, E>("then ")),
            alt((
                parse_bare_choose_and_sacrifice_rest_filter,
                parse_not_chosen_this_way_choose_and_sacrifice_rest_filter,
                parse_explicit_choose_and_sacrifice_rest_filter,
            )),
        ),
        opt(tag(".")),
    ))
    .parse(lower)
    .ok()
    .map(|(_, sacrifice_filter)| ContinuationAst::ChooseAndSacrificeRestFilter { sacrifice_filter })
}

fn parse_bare_choose_and_sacrifice_rest_filter(
    input: &str,
) -> Result<(&str, Option<TargetFilter>), nom::Err<OracleError<'_>>> {
    let (input, _) =
        alt((tag::<_, _, OracleError<'_>>("sacrifices"), tag("sacrifice"))).parse(input)?;
    let (input, _) = tag(" the rest").parse(input)?;
    Ok((input, None))
}

/// CR 608.2c: "[each player] sacrifice[s] all `<domain>` [they/you/that
/// player] control[s] not chosen this way" — a fully-explicit but
/// semantically bare sweep sentence (The Eternal Wanderer's −4: "Each player
/// sacrifices all creatures they control not chosen this way"). The trailing
/// "not chosen this way" anaphor names exactly the set `ChooseAndSacrificeRest`
/// already excludes (CR 608.2c: apply the rules of English — later text
/// clarifies, rather than overriding, earlier text), so this folds to the SAME
/// bare-sweep outcome (`None`) as "sacrifice the rest" — never a NEW filter
/// constraint. Sibling of [`parse_explicit_choose_and_sacrifice_rest_filter`]'s
/// "all other `<domain>`" shape: that arm requires "other" and narrows the
/// swept domain; this one requires "not chosen this way" and narrows nothing,
/// since "not chosen this way" is not a domain qualifier — it is a restatement
/// of the choose step's own membership test.
fn parse_not_chosen_this_way_choose_and_sacrifice_rest_filter(
    input: &str,
) -> Result<(&str, Option<TargetFilter>), nom::Err<OracleError<'_>>> {
    let (input, _) = opt(tag::<_, _, OracleError<'_>>("each player ")).parse(input)?;
    let (input, _) = alt((
        tag::<_, _, OracleError<'_>>("sacrifices all "),
        tag("sacrifice all "),
    ))
    .parse(input)?;
    let (input, _) = alt((parse_nonland_permanent_domain, parse_creature_domain)).parse(input)?;
    let (input, _) = preceded(tag(" "), parse_not_chosen_this_way).parse(input)?;
    Ok((input, None))
}

fn parse_explicit_choose_and_sacrifice_rest_filter(
    input: &str,
) -> Result<(&str, Option<TargetFilter>), nom::Err<OracleError<'_>>> {
    let (input, _) = opt(tag::<_, _, OracleError<'_>>("each player ")).parse(input)?;
    let (input, _) = alt((
        tag::<_, _, OracleError<'_>>("sacrifices "),
        tag("sacrifice "),
    ))
    .parse(input)?;
    let (input, _) = tag("all other ").parse(input)?;
    let (input, mut filter) =
        alt((parse_nonland_permanent_domain, parse_creature_domain)).parse(input)?;

    // CR 608.2c: an optional trailing relative qualifier narrows the sweep, e.g.
    // Winnowing's "that don't share a creature type with the chosen creature
    // they control". Reuse the shared-quality combinator (the anaphor "the
    // chosen creature" resolves to `ParentTarget`, which the resolver scopes to
    // each player's kept creature). The redundant trailing controller phrase on
    // the reference ("they control") is consumed so `all_consuming` succeeds.
    let (after_domain, _) = opt(tag::<_, _, OracleError<'_>>(" ")).parse(input)?;
    if let Ok((rest, prop)) = crate::parser::oracle_target::parse_shared_quality_clause(
        after_domain,
        &ParseContext::default(),
    ) {
        let (rest, _) = opt(preceded(
            tag::<_, _, OracleError<'_>>(" "),
            controller_phrase_among(CHOOSER_DOMAIN_CONTROLLERS),
        ))
        .parse(rest)?;
        if let TargetFilter::Typed(ref mut typed) = filter {
            typed.properties.push(prop);
        }
        return Ok((rest, Some(filter)));
    }

    Ok((input, Some(filter)))
}

/// CR 701.21a: Parse "creatures [they/you/that player] control[s]" — the sacrifice
/// domain for Slaughter the Strong's "sacrifices all other creatures they control".
fn parse_creature_domain(input: &str) -> Result<(&str, TargetFilter), nom::Err<OracleError<'_>>> {
    let (input, _) = tag::<_, _, OracleError<'_>>("creatures ").parse(input)?;
    let (input, _) = controller_phrase_among(CHOOSER_DOMAIN_CONTROLLERS).parse(input)?;
    Ok((input, TargetFilter::Typed(TypedFilter::creature())))
}

fn parse_nonland_permanent_domain(
    input: &str,
) -> Result<(&str, TargetFilter), nom::Err<OracleError<'_>>> {
    let (input, _) = tag::<_, _, OracleError<'_>>("nonland permanents ").parse(input)?;
    let (input, _) = controller_phrase_among(CHOOSER_DOMAIN_CONTROLLERS).parse(input)?;
    Ok((
        input,
        TargetFilter::Typed(
            TypedFilter::permanent().with_type(TypeFilter::Non(Box::new(TypeFilter::Land))),
        ),
    ))
}

/// CR 701.15a + CR 701.15b: Parse "the token(s) (is|are) goaded [duration]" after token creation.
/// Prefix stripping mirrors `rewrite_token_created_this_way_unimplemented` so the
/// predicate (`are goaded`) stays in the remainder for duration stripping.
fn try_parse_tokens_goaded_continuation(lower: &str) -> Option<ContinuationAst> {
    let lower = lower.trim().trim_end_matches('.');
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("the tokens created this way "),
        tag("the token created this way "),
        tag("the tokens "),
        tag("the token "),
    ))
    .parse(lower)
    .ok()?;
    let (mod_text, duration) = super::lower::strip_trailing_duration(rest.trim());
    let mods = crate::parser::oracle_static::parse_continuous_modifications(mod_text);
    if !mods.iter().any(|m| {
        matches!(
            m,
            ContinuousModification::AddStaticMode {
                mode: StaticMode::Goaded
            }
        )
    }) {
        return None;
    }
    Some(ContinuationAst::GoadLastCreated { duration })
}

/// CR 608.2c + CR 608.2d: "Each opponent gains control of the <object> for which
/// they were chosen" / "Each player gains control of …" after a choice of a
/// player. The singular "the <noun>" restates each repetition's own object and
/// "they" the player chosen for it, so the clause is the handoff of the
/// resolving ability's object→player assignment. The subject must agree with
/// the choice's player set. Scrambleverse's plural "of each permanent" is a
/// different grammar and declines at the singular determiner. Whether the
/// choice records an assignment is the caller's admission
/// (`oracle_effect::clause_records_choice_assignment`).
fn try_parse_choice_assignment_gains_control(
    lower: &str,
    choice_type: &ChoiceType,
) -> Option<ContinuationAst> {
    let (_, (subject, _, _, _, _, _, _)) = (
        alt((
            value(
                TargetFilter::Opponent,
                tag::<_, _, OracleError<'_>>("each opponent"),
            ),
            value(TargetFilter::Player, tag("each player")),
        )),
        tag(" gains control of the "),
        super::super::oracle_nom::target::parse_type_filter_word,
        tag(" for which they were chosen"),
        opt(tag(".")),
        multispace0,
        eof,
    )
        .parse(lower.trim())
        .ok()?;
    // The subject agrees with the choice's player set: an opponent choice with
    // "each opponent", a player choice with "each player".
    matches!(
        (&subject, choice_type),
        (TargetFilter::Opponent, ChoiceType::Opponent { .. })
            | (TargetFilter::Player, ChoiceType::Player { .. })
    )
    .then_some(ContinuationAst::ChoiceAssignmentGainsControl)
}

pub(super) fn source_token_power_value() -> PtValue {
    PtValue::Quantity(QuantityExpr::Ref {
        qty: QuantityRef::Power {
            scope: ObjectScope::Source,
            target_slot: crate::types::ability::PowerTargetSlot::Derived,
        },
    })
}

pub(super) fn source_token_toughness_value() -> PtValue {
    PtValue::Quantity(QuantityExpr::Ref {
        qty: QuantityRef::Toughness {
            scope: ObjectScope::Source,
        },
    })
}

pub(crate) fn parse_token_source_power_toughness_followup(
    text: &str,
) -> Option<(PtValue, PtValue)> {
    let lower = text.trim().to_ascii_lowercase();
    let mut parser = all_consuming(terminated(
        parse_token_source_power_toughness_clause,
        opt(tag(".")),
    ));
    parser.parse(lower.as_str()).ok().map(|(_, values)| values)
}

fn parse_token_source_power_toughness_clause(
    input: &str,
) -> Result<(&str, (PtValue, PtValue)), nom::Err<OracleError<'_>>> {
    let (input, _) = tag::<_, _, OracleError<'_>>("its power is equal to ").parse(input)?;
    let (input, power_text) = take_until(" and its toughness is equal to ").parse(input)?;
    let power = parse_token_followup_pt_value(power_text, TokenFollowupStat::Power)
        .ok_or_else(|| nom::Err::Error(OracleError::new(input, nom::error::ErrorKind::Tag)))?;
    let (input, _) = tag(" and its toughness is equal to ").parse(input)?;
    let (input, toughness_text) = alt((take_until("."), rest)).parse(input)?;
    let toughness = parse_token_followup_pt_value(toughness_text, TokenFollowupStat::Toughness)
        .ok_or_else(|| nom::Err::Error(OracleError::new(input, nom::error::ErrorKind::Tag)))?;
    Ok((input, (power, toughness)))
}

#[derive(Clone, Copy)]
enum TokenFollowupStat {
    Power,
    Toughness,
}

fn parse_token_followup_pt_value(input: &str, stat: TokenFollowupStat) -> Option<PtValue> {
    let input = input.trim();
    if all_consuming(|i| parse_source_pt_ref(i, stat))
        .parse(input)
        .is_ok()
    {
        return Some(match stat {
            TokenFollowupStat::Power => source_token_power_value(),
            TokenFollowupStat::Toughness => source_token_toughness_value(),
        });
    }
    let expr = parse_event_context_quantity(input).or_else(|| parse_cda_quantity(input))?;
    token_followup_pt_expr_is_allowed(&expr, stat).then_some(PtValue::Quantity(expr))
}

fn token_followup_pt_expr_is_allowed(expr: &QuantityExpr, stat: TokenFollowupStat) -> bool {
    let QuantityExpr::Ref { qty } = expr else {
        return false;
    };
    let scope = match (qty, stat) {
        (QuantityRef::Power { scope, .. }, TokenFollowupStat::Power)
        | (QuantityRef::Toughness { scope }, TokenFollowupStat::Toughness) => scope,
        _ => return false,
    };
    matches!(
        scope,
        ObjectScope::Source
            | ObjectScope::Demonstrative
            | ObjectScope::CostPaidObject
            | ObjectScope::EventSource
    )
}

fn parse_source_pt_ref(
    input: &str,
    stat: TokenFollowupStat,
) -> Result<(&str, ()), nom::Err<OracleError<'_>>> {
    let (input, _) = parse_source_possessive(input)?;
    let (input, _) = match stat {
        TokenFollowupStat::Power => tag("power").parse(input)?,
        TokenFollowupStat::Toughness => tag("toughness").parse(input)?,
    };
    Ok((input, ()))
}

fn parse_source_possessive(input: &str) -> Result<(&str, ()), nom::Err<OracleError<'_>>> {
    value(
        (),
        alt((
            tag::<_, _, OracleError<'_>>("this creature's "),
            tag("~'s "),
        )),
    )
    .parse(input)
}

/// CR 122.6a: Parse "the token/it enters with X [counter type] counter(s) on it[, where X is ...]".
/// Returns `TokenEntersWithCounters` continuation on success.
fn try_parse_token_enters_with_counters(lower: &str) -> Option<ContinuationAst> {
    // Match subject prefix: "the token enters with " / "it enters with "
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("the token enters with "),
        tag("it enters with "),
    ))
    .parse(lower)
    .ok()?;

    // Parse count: could be "x", a number, or "a number of"
    let (rest, count_prefix) = alt((
        // "x " — variable resolved later via "where X is"
        value(None, tag::<_, _, OracleError<'_>>("x ")),
        // "a number of " — dynamic count resolved via suffix
        value(None, tag("a number of ")),
    ))
    .parse(rest)
    .unwrap_or_else(|_: nom::Err<OracleError<'_>>| {
        // Try parsing a fixed number
        if let Ok((r, n)) = nom_primitives::parse_number(rest) {
            let r = r.trim_start();
            (r, Some(n))
        } else {
            (rest, None)
        }
    });

    // Parse counter type: "+1/+1 " is the most common
    let (rest, counter_type) = alt((
        value(
            CounterType::Plus1Plus1,
            tag::<_, _, OracleError<'_>>("+1/+1 "),
        ),
        value(CounterType::Minus1Minus1, tag("-1/-1 ")),
    ))
    .parse(rest)
    .ok()?;

    // Consume "counter(s) on it"
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("counters on it"),
        tag("counter on it"),
    ))
    .parse(rest)
    .ok()?;

    // Parse optional ", where x is [quantity]"
    let quantity = if let Ok((rest_where, _)) =
        tag::<_, _, OracleError<'_>>(", where x is ").parse(rest.trim_start_matches(['.', ' ']))
    {
        let qty_text = rest_where.trim().trim_end_matches('.');
        parse_cda_quantity(qty_text)
            .or_else(|| parse_quantity_ref(qty_text).map(|q| QuantityExpr::Ref { qty: q }))
    } else if let Ok((rest_equal, _)) =
        tag::<_, _, OracleError<'_>>("equal to ").parse(rest.trim_start_matches(['.', ' ']))
    {
        let qty_text = rest_equal.trim().trim_end_matches('.');
        parse_cda_quantity(qty_text)
            .or_else(|| parse_quantity_ref(qty_text).map(|q| QuantityExpr::Ref { qty: q }))
    } else {
        None
    };

    let count = if let Some(qty) = quantity {
        qty
    } else if let Some(n) = count_prefix {
        QuantityExpr::Fixed { value: n as i32 }
    } else {
        // X without "where X is" — variable resolved from spell payment at runtime
        QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        }
    };

    Some(ContinuationAst::TokenEntersWithCounters {
        counter_type,
        count,
    })
}

/// CR 301.5b: Returns true when the counter followup consumed the entire
/// clause. A trailing `"and attach …"` conjunct (Fractal Harness) must not be
/// absorbed here — the bare-and splitter needs to peel it into its own attach
/// clause.
fn token_counter_followup_tail_is_clean(rest: &str) -> bool {
    rest.trim().trim_start_matches(['.', ' ']).is_empty()
}

/// The count prefix of the imperative token-counter followup ("put <prefix> <type> counter(s) on it").
#[derive(Clone, Copy)]
enum CountPrefix {
    VariableX,
    Fixed(u32),
    ThatMany,
}

/// CR 608.2c + CR 122.1: Parse the imperative followup form
/// "put N [counter type] counter(s) on it[, where X is ...]" /
/// "put[s] a number of [counter type] counter(s) on it equal to <quantity>"
/// that follows a `create a [token]` clause. "It" refers to the token(s) that
/// clause just created; putting the counters on it is a separate, later
/// instruction applied after the token enters (CR 608.2c), not counters it
/// enters with (that is the declarative `try_parse_token_enters_with_counters`).
///
/// Verb axis: `put ` (imperative, "create a token and put …") or `puts `
/// (third-person, "Each player creates a token and puts …" — Oversimplify
/// class). The verb is a single `alt()` over the two conjugations — adding
/// a third form means extending the `alt()`, not duplicating the function.
///
/// Quantity axis: four forms in priority order —
///   1. `"a number of <type> counter(s) on it equal to <quantity>"` →
///      delegated to the shared `parse_dynamic_counter_suffix_body` building
///      block (single source of truth for "N counters equal to X"; also used
///      by `Effect::ChangeZone.enter_with_counters`).
///   2. `"N <type> counter(s) on it, where x is <quantity>"` → fixed N with
///      a deferred X-binding (Fractal Anomaly class).
///   3. `"N <type> counter(s) on it"` → fixed N.
///   4. `"that many <type> counter(s) on it"` → the `EventContextAmount`
///      placeholder, bound to the trigger gate's measured count at trigger
///      lowering (Zimone, All-Questioning); with no gate it stays the
///      placeholder.
///
/// Returns `PutCountersOnLastCreated`, which lowers to a `ContinuationStep`
/// `PutCounter { target: LastCreated }` directly under the `Token`.
fn try_parse_put_counters_on_token_followup(lower: &str) -> Option<ContinuationAst> {
    // Optional leading "and " (rare — usually consumed by the splitter),
    // then the verb. Both `put ` (imperative) and `puts ` (third-person,
    // "Each player … puts a number of counters on it …") feed the same
    // counter-suffix grammar — the verb is a single `alt()` axis.
    let (rest, _) = nom::combinator::opt(tag::<_, _, OracleError<'_>>("and "))
        .parse(lower)
        .ok()?;
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("puts "),
        tag::<_, _, OracleError<'_>>("put "),
    ))
    .parse(rest)
    .ok()?;

    // Form 1 (priority): dynamic "a number of <type> counters on it equal to
    // <quantity>". Delegates to the shared building block in `oracle_effect/
    // mod.rs`. The body consumes the full clause (including trailing period),
    // so on success we're done — emit the continuation directly.
    if let Ok((remainder, (counter_type, count))) =
        super::parse_dynamic_counter_suffix_body(rest.trim_end_matches('.').trim_end())
    {
        if !token_counter_followup_tail_is_clean(remainder) {
            return None;
        }
        return Some(ContinuationAst::PutCountersOnLastCreated {
            counter_type,
            count,
        });
    }

    // Forms 2 + 3 (fixed N with optional "where x is" rebind): the original
    // grammar, retained for the Fractal Anomaly / G'raha Tia class. Counter
    // count is `x` (deferred), "that many" (gate-bound), an article (1), or a
    // literal number.
    let (rest, count_prefix) = alt((
        // "x " — variable resolved later via "where X is" or by caller payment
        value(CountPrefix::VariableX, tag::<_, _, OracleError<'_>>("x ")),
        value(CountPrefix::ThatMany, tag("that many ")),
        value(CountPrefix::Fixed(1), tag("a ")),
        value(CountPrefix::Fixed(1), tag("an ")),
        map(
            terminated(nom_primitives::parse_number, multispace0),
            CountPrefix::Fixed,
        ),
    ))
    .parse(rest)
    .unwrap_or((rest, CountPrefix::VariableX));

    // Parse counter type: only +1/+1 and -1/-1 are common in token contexts
    // (matches the AST scope of the existing enters-with-counters helper).
    let (rest, counter_type) = alt((
        value(
            CounterType::Plus1Plus1,
            tag::<_, _, OracleError<'_>>("+1/+1 "),
        ),
        value(CounterType::Minus1Minus1, tag("-1/-1 ")),
    ))
    .parse(rest)
    .ok()?;

    // Consume "counter(s) on it" — the "on it" anaphor pinning the counters
    // to the just-created token.
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("counters on it"),
        tag("counter on it"),
    ))
    .parse(rest)
    .ok()?;

    // Optional ", where x is [quantity]" suffix (Fractal Anomaly). The
    // followup clause is already trimmed by the splitter, so no leading
    // punctuation cleanup is needed before the comma.
    let quantity =
        if let Ok((rest_where, _)) = tag::<_, _, OracleError<'_>>(", where x is ").parse(rest) {
            // allow-noncombinator: trailing-period cleanup on a pre-tokenized
            // suffix; not parsing dispatch.
            let qty_text = rest_where.trim().trim_end_matches('.');
            parse_cda_quantity(qty_text)
                .or_else(|| parse_quantity_ref(qty_text).map(|q| QuantityExpr::Ref { qty: q }))
        } else if let Ok((rest_equal, _)) =
            tag::<_, _, OracleError<'_>>("equal to ").parse(rest.trim_start_matches(['.', ' ']))
        {
            // CR 122.1: "put a number of counters on it equal to [qty]" — dynamic
            // counter count in the imperative followup form (Primo, the Unbounded).
            // allow-noncombinator: trailing-period cleanup on a pre-tokenized suffix.
            let qty_text = rest_equal.trim().trim_end_matches('.');
            parse_cda_quantity(qty_text)
                .or_else(|| parse_quantity_ref(qty_text).map(|q| QuantityExpr::Ref { qty: q }))
        } else {
            None
        };

    if quantity.is_none() && !token_counter_followup_tail_is_clean(rest) {
        return None;
    }

    let count = match (quantity, count_prefix) {
        (Some(qty), _) => qty,
        (None, CountPrefix::Fixed(n)) => QuantityExpr::Fixed { value: n as i32 },
        // CR 608.2h: "that many" placeholder; the count is determined as the effect is applied, bound to its antecedent at trigger lowering.
        (None, CountPrefix::ThatMany) => QuantityExpr::Ref {
            qty: QuantityRef::EventContextAmount,
        },
        // Bare X with no "where X is" — variable resolved from the enclosing
        // ability's payment (e.g., G'raha Tia: X is the spell's mana value
        // paid as life via the parent PayCost).
        (None, CountPrefix::VariableX) => QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        },
    };

    Some(ContinuationAst::PutCountersOnLastCreated {
        counter_type,
        count,
    })
}

/// Parse a keyword-list tail: one or more keyword names joined by `", "`,
/// `" and "`, or `", and "`, optionally terminated by `.`.
///
/// Composed from `parse_keyword_name` (the single keyword authority) +
/// `alt`-of-separators — one `alt()` call per axis of variation, never an
/// enumeration of full phrases. Unrecognized words abort the list, so the
/// combinator only accepts a clean, fully-keyword sequence.
fn parse_keyword_list(input: &str) -> nom::IResult<&str, Vec<Keyword>, OracleError<'_>> {
    let separator = |i| -> nom::IResult<&str, (), OracleError<'_>> {
        alt((
            value((), tag::<_, _, OracleError<'_>>(", and ")),
            value((), tag(", ")),
            value((), tag(" and ")),
        ))
        .parse(i)
    };
    // A single keyword: name → `Keyword`. `parse_keyword_name` only matches
    // evergreen-vocabulary words, so the `FromStr` parse below cannot fail.
    let one_keyword = |i| -> nom::IResult<&str, Keyword, OracleError<'_>> {
        let (rest, name) = parse_keyword_name(i)?;
        let keyword: Keyword = name
            .parse()
            .map_err(|_| nom::Err::Error(nom::error::Error::new(i, nom::error::ErrorKind::Fail)))?;
        Ok((rest, keyword))
    };
    let (mut rest, first) = one_keyword(input)?;
    let mut keywords = vec![first];
    while let Ok((after_sep, ())) = separator(rest) {
        let Ok((after_kw, keyword)) = one_keyword(after_sep) else {
            break;
        };
        keywords.push(keyword);
        rest = after_kw;
    }
    Ok((rest, keywords))
}

/// Parse a trailing evergreen keyword grant list (e.g. "deathtouch and lifelink").
/// The input must start at the first keyword; returns unconsumed tail.
pub(super) fn parse_keyword_grant_list(input: &str) -> Option<(Vec<Keyword>, &str)> {
    let (rest, keywords) = parse_keyword_list(input).ok()?;
    if keywords.is_empty() {
        return None;
    }
    Some((keywords, rest))
}

/// CR 702: Parse "The same is true for <keyword list>." — Odric, Lunarch
/// Marshal's follow-up sentence that extends the antecedent keyword grant to
/// each additional listed keyword.
///
/// Returns the parsed keyword list. The chunk loop wraps this in
/// `ClauseDisposition::ReplicatePerKeyword { kind: StaticGrant }`; lowering reads
/// the antecedent `GenericEffect` clause and clones its grant template once per
/// keyword.
/// Generalized over the whole evergreen-keyword vocabulary — covers every card
/// of this "the same is true for …" class, not Odric alone.
pub(crate) fn try_parse_same_is_true_continuation(text: &str) -> Option<Vec<Keyword>> {
    let lower = text.to_lowercase();
    let (keywords, rest) = nom_on_lower(text, &lower, |i| {
        let (i, _) = tag("the same is true for ").parse(i)?;
        parse_keyword_list(i)
    })?;
    // The sentence must be fully consumed by the keyword list (modulo a
    // trailing period) — a leftover tail means this is not a pure
    // same-is-true-for clause.
    if rest.trim().trim_end_matches('.').is_empty() {
        Some(keywords)
    } else {
        None
    }
}

/// CR 608.2c: Parse a counter-class keyword-list continuation —
/// "Repeat this process for <keyword list>." (Kathril, Aspect Warper) or
/// "Do the same for <keyword list>." (Super-Adaptoid). Returns the keyword
/// list; the chunk loop wraps it in
/// `ClauseDisposition::ReplicatePerKeyword { kind: CounterPlacement }` and
/// lowering replicates the antecedent conditional keyword-counter clause
/// once per keyword. Both phrasings are leaf-level variants of the same
/// "replicate the prior keyword-counter clause for each listed keyword"
/// directive, so they share one combinator and one `ReplicatePerKeyword`
/// disposition kind. Mirrors
/// `try_parse_same_is_true_continuation`; covers every card of this class, not
/// Kathril or Super-Adaptoid alone.
pub(super) fn try_parse_repeat_process_for_keywords(text: &str) -> Option<Vec<Keyword>> {
    let lower = text.to_lowercase();
    let (keywords, rest) = nom_on_lower(text, &lower, |i| {
        let (i, _) = alt((
            tag::<_, _, OracleError<'_>>("repeat this process for "),
            tag("do the same for "),
        ))
        .parse(i)?;
        parse_keyword_list(i)
    })?;
    // The sentence must be fully consumed by the keyword list (modulo a trailing
    // period) — a leftover tail means this is some other "repeat this process …"
    // form (e.g. "repeat this process any number of times") and must not match.
    if rest.trim().trim_end_matches('.').is_empty() {
        Some(keywords)
    } else {
        None
    }
}

/// CR 608.2c: Parse "[then] do the same for <type> cards/permanents." — an
/// effect-replication directive that repeats the immediately-preceding sibling
/// action for a DIFFERENT card type (Estrid, the Masked: "Return all non-Aura
/// enchantment cards from your graveyard to the battlefield, then do the same
/// for Aura cards."). Returns the replacement type filters; the chunk loop clones the
/// antecedent effect and swaps its `type_filters` for these — the same
/// antecedent-clone mechanic `try_parse_scoped_does_the_same` uses for the
/// player-scoped fanout, so no new disposition, effect variant, or resolver is
/// needed (both produce an ordinary sibling `Effect`).
///
/// Distinct from the two sibling forms: the keyword-list form
/// (`try_parse_repeat_process_for_keywords`, tried first, replicates per
/// keyword) and the target-opponent form (`try_parse_does_the_same_clause`,
/// deferred — the opponent acts on their OWN objects via a mid-chain target
/// slot). This form is the SAME action on the SAME zones for a sibling type, so
/// a straight clone-and-retype is rules-correct (CR 608.2c: the antecedent
/// action is replicated verbatim modulo the stated substitution). Covers the
/// class ("do the same for <type>"), not Estrid alone.
///
/// Combinators only: `opt`/`tag`/`alt` for the prefix, then the shared
/// `parse_type_phrase_folding` for the filter. Requires the phrase to be fully consumed
/// (modulo a trailing period) by a non-empty typed filter, so unrelated
/// "do/repeat …" tails fall through to normal dispatch rather than being
/// swallowed.
pub(super) fn try_parse_do_the_same_for_type(text: &str) -> Option<Vec<TypeFilter>> {
    let lower = text.to_lowercase();
    let ((), rest) = nom_on_lower(text, &lower, |i| {
        let (i, _) = opt(tag("then ")).parse(i)?;
        let (i, _) = tag::<_, _, OracleError<'_>>("do the same for ").parse(i)?;
        Ok((i, ()))
    })?;
    let (filter, remainder) = parse_type_phrase_folding(rest.trim().trim_end_matches('.').trim());
    if !remainder.trim().trim_end_matches('.').trim().is_empty() {
        return None;
    }
    // Only a PURE card-type substitution is modeled: the continuation swaps the
    // antecedent's `type_filters` wholesale (Estrid: non-Aura enchantment → Aura).
    // Reject any filter that also carries `FilterProp` predicates (Gruesome
    // Menagerie's "creature cards with mana value 2 and 3") or a `controller`
    // scope — those need a full replacement-filter/cardinality grammar and must
    // stay strict-failing until it lands (CR #1: a flagged gap beats a misparse).
    // The bare subtype list form (Grim Captain's Call's "Vampire, Dinosaur, and
    // Merfolk") is rejected by the non-empty `remainder` guard above and handled
    // by `try_parse_do_the_same_for_subtype_list`.
    pure_type_substitution(filter)
}

/// CR 608.2c: Parse "[then] do the same for A, B, and C." where the list is a
/// bare creature/permanent subtype enumeration (Grim Captain's Call: "Return a
/// Pirate card from your graveyard to your hand, then do the same for Vampire,
/// Dinosaur, and Merfolk."). Returns one `Subtype` filter per listed entry; the
/// chunk loop emits one clone-and-retype sibling of the antecedent per entry,
/// exactly as the single-type form does. The list needs at least two entries —
/// a lone type is the single-type form's job — and must consume the whole tail.
pub(super) fn try_parse_do_the_same_for_subtype_list(text: &str) -> Option<Vec<TypeFilter>> {
    let lower = text.to_lowercase();
    let (subtypes, _) = nom_on_lower(text, &lower, |i| {
        let (i, _) = opt(tag("then ")).parse(i)?;
        let (i, _) = tag::<_, _, OracleError<'_>>("do the same for ").parse(i)?;
        let (i, subtypes) = separated_list1(
            alt((
                tag(", and/or "),
                tag(", and "),
                tag(", or "),
                tag(" and/or "),
                tag(" and "),
                tag(" or "),
                tag(", "),
            )),
            parse_subtype_token,
        )
        .parse(i)?;
        let (i, _) = terminated(opt(tag(".")), eof).parse(i)?;
        Ok((i, subtypes))
    })?;
    (subtypes.len() >= 2).then(|| subtypes.into_iter().map(TypeFilter::Subtype).collect())
}

/// Nom adapter over `parse_subtype` (plural- and case-aware canonicalization).
fn parse_subtype_token(input: &str) -> OracleResult<'_, String> {
    let (subtype, consumed) = parse_subtype(input).ok_or_else(|| oracle_err(input))?;
    Ok((&input[consumed..], subtype))
}

/// Recognize a pure type-substitution segment when it is immediately followed
/// by another comma-"then" clause in the same sentence. The separator is parsed
/// as grammar, rather than manually slicing the sentence, so the terminal
/// recognizer remains strict about its complete input.
fn starts_do_the_same_for_type_before_then(text: &str) -> bool {
    let lower = text.to_lowercase();
    let Ok((_, type_text)) = preceded(
        tag::<_, _, OracleError<'_>>("do the same for "),
        terminated(take_until(", then "), tag(", then ")),
    )
    .parse(lower.as_str()) else {
        return false;
    };
    let (filter, remainder) = parse_type_phrase_folding(type_text.trim());
    remainder.trim().is_empty() && pure_type_substitution(filter).is_some()
}

/// The modeled continuation replaces exactly one card-type predicate. Richer
/// target predicates remain strict failures until their replacement grammar is
/// modeled end-to-end.
fn pure_type_substitution(filter: TargetFilter) -> Option<Vec<TypeFilter>> {
    match filter {
        TargetFilter::Typed(t)
            if !t.type_filters.is_empty() && t.properties.is_empty() && t.controller.is_none() =>
        {
            Some(t.type_filters)
        }
        _ => None,
    }
}

/// CR 608.2c + CR 601.2c: Parse "[then] target opponent does the same / does so."
/// — an effect-replication directive (The Wedding of River Song). The clause has
/// no effect of its own; it *would* replicate the immediately-preceding sibling
/// clause for a targeted opponent. NOT YET IMPLEMENTED: there is no
/// `DoesTheSame` clause disposition and no antecedent-cloning lowering. The
/// chunk loop instead emits a *documented* `Effect::Unimplemented` (keyed by
/// `does_the_same_unimplemented_name`) for a recognized match — a typed
/// strict-failure, never a silent misparse. The future fix (a `DoesTheSame`
/// disposition whose lowering clones the antecedent action and retargets it
/// onto the opponent's own objects, CR 608.2d) is tracked as backlog work; the
/// typed `DoesTheSameSubject` return is preserved so it can slot in cleanly.
///
/// Combinators only — `opt`/`value`/`tag`/`alt`. The whole chunk must be consumed
/// (modulo a trailing period) so unrelated phrases ("… at the same time", "does
/// the same for enchantment cards") fall through to normal dispatch rather than
/// being silently swallowed. The "each opponent … does the same" player-set
/// fanout is a deferred sibling of `DoesTheSameSubject` (see its doc comment).
pub(super) fn try_parse_does_the_same_clause(text: &str) -> Option<DoesTheSameSubject> {
    let lower = text.to_lowercase();
    let (subject, rest) = nom_on_lower(text, &lower, |i| {
        let (i, _) = opt(tag("then ")).parse(i)?;
        let (i, subject) =
            value(DoesTheSameSubject::TargetOpponent, tag("target opponent")).parse(i)?;
        // Prefix nesting (sum, not product): " do" + optional "es" +
        // (" the same" | " so") covers does/do × the-same/so.
        let (i, _) = tag(" do").parse(i)?;
        let (i, _) = opt(tag("es")).parse(i)?;
        let (i, _) = alt((tag(" the same"), tag(" so"))).parse(i)?;
        Ok((i, subject))
    })?;
    if rest.trim().trim_end_matches('.').trim().is_empty() {
        Some(subject)
    } else {
        None
    }
}

/// Stable `Effect::Unimplemented` name for a recognized-but-deferred "does the
/// same" subject. The replication's runtime needs cross-cutting engine targeting
/// work (mid-chain `TargetOnly` slot collection + opponent-choice routing), so
/// the clause is emitted as a *documented* strict-failure keyed on the typed
/// subject — never a silently-degenerate misparse.
pub(super) fn does_the_same_unimplemented_name(subject: DoesTheSameSubject) -> String {
    match subject {
        DoesTheSameSubject::TargetOpponent => "target_opponent_does_the_same".to_string(),
    }
}

/// CR 508.6 + CR 608.2c: Recognize a player-SCOPED "does the same / does so"
/// replication rider — "each opponent[ attacking that player] does the same"
/// (the Commander 2017 curse cycle: Curse of Opulence / Vitality / Verbosity /
/// Disturbance). Returns the affected `PlayerFilter` scope on a match.
///
/// Unlike the single targeted-opponent form (`try_parse_does_the_same_clause`,
/// which is deferred because the opponent acts on their OWN objects via a
/// mid-chain target slot), the scoped fan-out maps cleanly onto EXISTING engine
/// machinery: the caller clones the immediately-preceding sibling clause's
/// effect and stamps the returned scope as its `player_scope`. The runtime
/// `player_scope` driver rebinds the acting controller to each iterated player
/// (CR 608.2c: the antecedent action is replicated verbatim per player), so an
/// antecedent whose recipient is the controller (create a token, gain life,
/// draw a card) is performed by each such player for themselves — no new engine
/// variant, resolver, or scope is required.
///
/// The combat qualifier "attacking that player" (CR 508.6) belongs to the
/// subject, so `strip_each_player_subject` reads it and returns the narrowed
/// `OpponentAttackingEnchantedPlayer` scope; a plain "each opponent does the
/// same" (no qualifier) keeps the raw `Opponent` scope.
/// Combinators only; the clause must be fully consumed (modulo a trailing
/// period) or the rider stays an honest `Unimplemented` residual.
pub(super) fn try_parse_scoped_does_the_same(text: &str) -> Option<PlayerFilter> {
    // Single-authority scope recognition: reuse the canonical "each <scope>"
    // subject stripper. It consumes the whole subject, including the "attacking
    // that player" qualifier, and returns the predicate with its leading verb
    // deconjugated.
    // No chain context here (pure-text rider recognition); the target-anchored
    // "each of your other opponents" arm stays gated off. Curse riders never
    // carry that partitive, so behavior is unchanged.
    let (scope, rest) = super::lower::strip_each_player_subject(text, false);
    let scope = scope?;
    let rest_lower = rest.to_lowercase();
    let ((), remainder) = nom_on_lower(&rest, &rest_lower, |i| {
        // Prefix nesting (sum, not product): "do" + optional "es" +
        // (" the same" | " so") covers does/do × the-same/so.
        let (i, _) = tag("do").parse(i)?;
        let (i, _) = opt(tag("es")).parse(i)?;
        value((), alt((tag(" the same"), tag(" so")))).parse(i)
    })?;
    if !remainder.trim().trim_end_matches('.').trim().is_empty() {
        return None;
    }
    Some(scope)
}

#[cfg(test)]
mod tests {
    use super::super::parse_effect_chain;
    use super::*;
    use crate::types::ability::{QuantityExpr, SearchSelectionConstraint, ZoneChoiceChooser};

    #[test]
    fn choice_partition_destination_accepts_every_owner_possessive() {
        for possessive in [
            "your",
            "their",
            "its owner's",
            "the player's",
            "that player's",
        ] {
            for (word, zone) in [
                ("graveyard", Zone::Graveyard),
                ("hand", Zone::Hand),
                ("library", Zone::Library),
            ] {
                let text = format!(" into {possessive} {word}");
                assert_eq!(
                    parse_choice_partition_destination(&text).ok(),
                    Some(("", zone)),
                    "{text}"
                );
            }
            let bottom = format!(" on the bottom of {possessive} library");
            assert_eq!(
                parse_choice_partition_destination(&bottom).ok(),
                Some(("", Zone::Library)),
                "{bottom}"
            );
        }
        assert_eq!(
            parse_choice_partition_destination(" into exile").ok(),
            Some(("", Zone::Exile))
        );
        assert!(parse_choice_partition_destination(" into a player's graveyard").is_err());
        assert_eq!(
            parse_choice_partition_destination(" into the player's graveyard").ok(),
            Some(("", Zone::Graveyard))
        );
        // CR 400.3: the plural-owner graveyard form (Dance, Pathetic
        // Marionette) is its own arm, so it parses as `Graveyard` with no
        // remainder. The singular noun stays refused with the plural
        // possessive: "their owners' graveyard" names no single graveyard, and
        // letting it fall through to the shared possessive arm would silently
        // accept the mismatched pair.
        assert_eq!(
            parse_choice_partition_destination(" into their owners' graveyards").ok(),
            Some(("", Zone::Graveyard))
        );
        assert!(parse_choice_partition_destination(" into their owners' graveyard").is_err());
    }

    /// SHAPE — CR 608.2c: a conditional destination owns movement; this
    /// detector suppresses only the earlier search's synthesized default.
    #[test]
    fn conditional_search_destination_grammar_composes_independent_axes() {
        for verb in ["put", "puts"] {
            for referent in ["that card", "it", "them", "those cards"] {
                for tapped in ["", " tapped"] {
                    for subject in ["", "that player ", "each player ", "those players "] {
                        for (leading, trailing) in [
                            ("if an opponent controls more lands than you, ", ""),
                            ("", " if its mana value is 2 or less"),
                        ] {
                            let text = format!("search your library for an artifact card and reveal it. {leading}{subject}{verb} {referent} onto the battlefield{tapped}{trailing}. otherwise, put {referent} into your hand. then shuffle.");
                            assert!(has_conditional_search_result_destination(&text), "{text}");
                        }
                    }
                }
            }
        }
        assert!(has_conditional_search_result_destination(
            "search your library for a basic land card and reveal it. you may put that card onto the battlefield tapped if you control a land named wastes. otherwise, put that card into your hand. then shuffle."
        ), "optional put after the search is a destination, not an unconditional default");
        assert!(has_conditional_search_result_destination(
            "search your library for a creature or land card and reveal it. put it onto the battlefield tapped if it's a land card. then shuffle."
        ), "the existing trailing type tail does not require otherwise");
    }

    /// SHAPE: negatives have a real search head and a retained legitimate
    /// destination; a non-search otherwise pair cannot create a search intrinsic.
    #[test]
    fn conditional_search_destination_grammar_preserves_other_search_defaults() {
        for text in [
            "Search your library for an artifact card, reveal it, then shuffle. Put that card into your hand if you control an Assassin. Otherwise, put that card on top of your library.",
            "Search your library for a basic land card and put it onto the battlefield tapped. Then shuffle.",
            "Search your library for a card. Put it into your hand. Then shuffle.",
        ] {
            assert!(!has_conditional_search_result_destination(&text.to_ascii_lowercase()), "{text}");
            let parsed = super::super::parse_effect_chain(text, AbilityKind::Spell);
            assert!(matches!(parsed.effect.as_ref(), Effect::SearchLibrary { .. }));
            assert!(parsed.sub_ability.is_some(), "a legitimate destination/tail remains: {parsed:?}");
            assert!(!crate::parser::oracle::has_unimplemented(&parsed), "{parsed:?}");
        }
        for (text, destination) in [
            ("Search your library for a basic land card and put it onto the battlefield tapped. Then shuffle.", Zone::Battlefield),
            ("Search your library for a card. Put it into your hand. Then shuffle.", Zone::Hand),
        ] {
            let parsed = super::super::parse_effect_chain(text, AbilityKind::Spell);
            let default_put = parsed.sub_ability.as_deref().expect("ordinary search default");
            assert!(matches!(default_put.effect.as_ref(), Effect::ChangeZone {
                destination: actual, ..
            } if *actual == destination), "ordinary default remains: {parsed:?}");
        }
        for text in [
            "put a counter onto the battlefield. otherwise, put it into your hand",
            "put it into your hand. otherwise, put it into your hand",
            "otherwise, put it into your hand",
            "put the card onto the battlefield. otherwise, put the card into your hand",
        ] {
            assert!(!has_conditional_search_result_destination(text), "{text}");
        }
        let parsed = super::super::parse_effect_chain(
            "You gain 2 life. If you control a creature, draw a card. Otherwise, you lose 1 life.",
            AbilityKind::Spell,
        );
        assert!(matches!(parsed.effect.as_ref(), Effect::GainLife { .. }));
        assert!(matches!(
            parsed
                .sub_ability
                .as_deref()
                .expect("draw gate")
                .effect
                .as_ref(),
            Effect::Draw { .. }
        ));
        assert!(parse_intrinsic_continuation_ast(
            "You gain 2 life.",
            &parsed.effect,
            "You gain 2 life. If you control a creature, draw a card. Otherwise, you lose 1 life.",
            &ParseContext::default(),
        )
        .is_none());
    }

    /// SHAPE: the pure-result grammar consumes only the reveal instruction.
    #[test]
    fn search_result_reveal_grammar_is_composed_and_all_consuming() {
        for referent in ["that card", "those cards", "the card", "them", "it"] {
            for punctuation in ["", "."] {
                assert!(is_search_result_reveal_clause(&format!(
                    "reveal {referent}{punctuation}"
                )));
            }
        }
        for text in [
            "reveal a creature card",
            "reveal it and gain 2 life",
            "reveal it..",
            "reveal that card if you control a creature",
        ] {
            assert!(!is_search_result_reveal_clause(text), "{text}");
        }
        let search = super::super::parse_effect_chain(
            "Search your library for a basic land card.",
            AbilityKind::Spell,
        );
        assert!(matches!(*search.effect, Effect::SearchLibrary { .. }));
        assert_eq!(
            parse_followup_continuation_ast(
                "Reveal it.",
                &search.effect,
                &mut ParseContext::default()
            ),
            Some(ContinuationAst::SearchRevealResult)
        );
    }

    /// SHAPE: ClauseId ownership keeps independent searches separate; only
    /// declared FoldSearchIntoElse edges carry a common reveal to alternatives.
    #[test]
    fn search_result_reveal_owns_the_actual_intrinsic_and_fold_chain() {
        for (text, expected, folds) in [
            ("Search your library for a basic land card and put it onto the battlefield tapped. Search your library and graveyard for a card named Nissa, Nature's Artisan, reveal it, put it into your hand, then shuffle.", vec![false, true], 0),
            ("Search your library for a Plains card, an Island card, a Swamp card, and a Mountain card. Reveal those cards, put them into your hand, then shuffle.", vec![true], 0),
            ("Search your library for a basic land card. If evidence was collected, instead search your library for a creature or land card. Reveal that card, put it into your hand, then shuffle.", vec![true, true], 1),
            ("Search your library for a basic land card. If this spell was kicked, instead search your library for a basic land card and a Shrine card. Reveal those cards, put them into your hand, then shuffle. You gain 2 life.", vec![true, true], 1),
            ("Search your library for an artifact card. Search your library for a basic land card. Reveal it, put it into your hand, then shuffle.", vec![false, true], 0),
            ("Search your library for an artifact card. Search your library for a basic land card. If evidence was collected, instead search your library for a creature or land card. Reveal that card, put it into your hand, then shuffle.", vec![false, true, true], 1),
            ("Search your library for a basic land card. If evidence was collected, instead search your library for a creature or land card. If this spell was kicked, instead search your library for an artifact card. Reveal that card, put it into your hand, then shuffle.", vec![true, true, true], 2),
        ] {
            let ir = super::super::parse_effect_chain_ir(text, AbilityKind::Spell, &mut ParseContext::default());
            assert!(ir.clauses.iter().all(|c| !matches!(c.parsed.effect, Effect::Unimplemented { .. })), "{text}: {ir:?}");
            let searches: Vec<_> = ir.clauses.iter().filter(|c| matches!(c.parsed.effect, Effect::SearchLibrary { .. })).collect();
            assert_eq!(searches.len(), expected.len(), "{text}");
            assert_eq!(searches.iter().filter(|c| matches!(c.disposition, crate::parser::oracle_ir::effect_chain::ClauseDisposition::FoldSearchIntoElse { .. })).count(), folds, "{text}");
            for (clause, reveal_expected) in searches.iter().zip(expected) {
                let Some(ContinuationAst::SearchDestination { reveal, .. }) = clause.disposition.intrinsic() else { panic!("missing intrinsic: {clause:?}"); };
                assert_eq!(*reveal, reveal_expected, "owner {:?}: {text}", clause.id);
            }
        }
    }

    /// SHAPE: guarded and independently scoped riders must not become an
    /// unconditional modifier on an earlier search's intrinsic continuation.
    #[test]
    fn search_result_reveal_does_not_borrow_a_guarded_or_intervening_result() {
        for tail in [
            "If you control a creature, reveal it.",
            "You may reveal it.",
            "At the beginning of your next upkeep, reveal it.",
            "Each player reveals it.",
            "Draw a card. Reveal it.",
        ] {
            let text =
                format!("Search your library for a basic land card, put it into your hand. {tail}");
            let ir = super::super::parse_effect_chain_ir(
                &text,
                AbilityKind::Spell,
                &mut ParseContext::default(),
            );
            let search = ir
                .clauses
                .iter()
                .find(|c| matches!(c.parsed.effect, Effect::SearchLibrary { .. }))
                .expect("positive search head");
            let Some(ContinuationAst::SearchDestination { reveal, .. }) =
                search.disposition.intrinsic()
            else {
                panic!("positive intrinsic: {text}");
            };
            assert!(!reveal, "{text}: {ir:?}");
        }
        // CR 608.2c: the existing splitter separates this conjunction, so the
        // pure reveal may bind while its independent life-gain instruction stays.
        let ir = super::super::parse_effect_chain_ir(
            "Search your library for a basic land card, put it into your hand. Reveal it and gain 2 life.",
            AbilityKind::Spell,
            &mut ParseContext::default(),
        );
        assert_eq!(ir.clauses.len(), 3);
        assert!(matches!(
            ir.clauses[0].parsed.effect,
            Effect::SearchLibrary { .. }
        ));
        assert!(matches!(
            ir.clauses[0].disposition.intrinsic(),
            Some(ContinuationAst::SearchDestination { reveal: true, .. })
        ));
        assert!(matches!(
            ir.clauses[1].disposition.followup(),
            Some(ContinuationAst::SearchResultClauseHandled)
        ));
        assert!(matches!(
            ir.clauses[2].parsed.effect,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 2 },
                player: TargetFilter::Controller,
            }
        ));
    }

    /// The sacrifice-rest domains admit "they control", "you control" and "that
    /// player controls".
    const CHOOSER_DOMAIN: [&str; 3] = ["they control", "you control", "that player controls"];

    /// Controller phrases the sacrifice-rest domains decline.
    const NOT_CHOOSER_DOMAIN: [&str; 2] =
        ["controlled by that player", "the chosen player controls"];

    #[test]
    fn sacrifice_rest_trailing_qualifier_marker() {
        let text = |qualifier: &str| {
            format!(
                "each player sacrifices all other creatures they control that don't share a \
                 creature type with the chosen creature {qualifier}"
            )
        };
        for admitted in CHOOSER_DOMAIN {
            let Some(ContinuationAst::ChooseAndSacrificeRestFilter {
                sacrifice_filter: Some(TargetFilter::Typed(filter)),
            }) = parse_choose_and_sacrifice_rest_followup(&text(admitted))
            else {
                panic!("{admitted:?} must be admitted");
            };
            assert_eq!(filter.type_filters, vec![TypeFilter::Creature]);
            assert_eq!(filter.properties.len(), 1, "{admitted:?}");
        }
        for declined in NOT_CHOOSER_DOMAIN {
            let declined_text = text(declined);
            let (rest, filter) = parse_explicit_choose_and_sacrifice_rest_filter(&declined_text)
                .expect("the qualifier is optional");
            assert_eq!(rest, format!(" {declined}"), "{declined:?}");
            assert!(filter.is_some(), "{declined:?}");
            assert_eq!(
                parse_choose_and_sacrifice_rest_followup(&text(declined)),
                None,
                "{declined:?}"
            );
        }
    }

    #[test]
    fn sacrifice_rest_domain_marker() {
        let nonland =
            TypedFilter::permanent().with_type(TypeFilter::Non(Box::new(TypeFilter::Land)));
        for admitted in CHOOSER_DOMAIN {
            assert_eq!(
                parse_creature_domain(&format!("creatures {admitted} not chosen this way")).ok(),
                Some((
                    " not chosen this way",
                    TargetFilter::Typed(TypedFilter::creature())
                )),
                "creatures {admitted:?}"
            );
            assert_eq!(
                parse_nonland_permanent_domain(&format!(
                    "nonland permanents {admitted} not chosen this way"
                ))
                .ok(),
                Some((" not chosen this way", TargetFilter::Typed(nonland.clone()))),
                "nonland permanents {admitted:?}"
            );
            assert_eq!(
                parse_choose_and_sacrifice_rest_followup(&format!(
                    "each player sacrifices all other nonland permanents {admitted}."
                )),
                Some(ContinuationAst::ChooseAndSacrificeRestFilter {
                    sacrifice_filter: Some(TargetFilter::Typed(nonland.clone())),
                }),
                "{admitted:?}"
            );
        }
        for declined in NOT_CHOOSER_DOMAIN {
            assert!(
                parse_creature_domain(&format!("creatures {declined} not chosen this way"))
                    .is_err(),
                "creatures {declined:?}"
            );
            assert!(
                parse_nonland_permanent_domain(&format!(
                    "nonland permanents {declined} not chosen this way"
                ))
                .is_err(),
                "nonland permanents {declined:?}"
            );
            assert_eq!(
                parse_choose_and_sacrifice_rest_followup(&format!(
                    "each player sacrifices all creatures {declined} not chosen this way."
                )),
                None,
                "{declined:?}"
            );
        }
    }

    /// CR 701.20a + CR 608.2c: a subject-elided conjugated verb after an own-hand
    /// reveal is the revealing player's next instruction and splits off. A new
    /// subject, a bare noun conjunct, or another player's hand stays fused for the
    /// reveal's own continuation grammar.
    #[test]
    fn reveal_hand_splits_only_a_conjugated_conjunct() {
        for (text, head, tail) in [
            (
                "that player reveals their hand and exiles all cards with that name from their hand and graveyard",
                "that player reveals their hand",
                "exiles all cards with that name from their hand and graveyard",
            ),
            (
                "Target opponent reveals their hand and discards a creature card at random",
                "Target opponent reveals their hand",
                "discards a creature card at random",
            ),
        ] {
            let chunks = split_clause_sequence(text);
            assert_eq!(chunks.len(), 2, "{text}: {chunks:?}");
            assert_eq!(chunks[0].text, head, "{text}");
            assert_eq!(chunks[1].text, tail, "{text}");
        }
        // CR 608.2c: inside an "if you do, …" prefix clause the conjunct stays in
        // the clause's body (the conditional handler re-splits it there with the
        // gate and subject); the same body without the prefix splits as above.
        let gated = "if you do, choose a card name, then that player reveals their hand and discards a creature card at random";
        assert_eq!(split_clause_sequence(gated).len(), 1, "{gated}");
        let body = "choose a card name, then that player reveals their hand and discards a creature card at random";
        let body_chunks = split_clause_sequence(body);
        assert_eq!(body_chunks.len(), 3, "{body}: {body_chunks:?}");
        assert_eq!(body_chunks[2].text, "discards a creature card at random");
        for text in [
            "target opponent reveals their hand and you choose a nonland card from it",
            "Target player reveals their hand and the top card of their library",
        ] {
            let chunks = split_clause_sequence(text);
            assert_eq!(chunks.len(), 1, "{text}: {chunks:?}");
            assert_eq!(chunks[0].text, text);
        }
    }

    /// CR 603.7b + CR 608.2c: an inline delayed trigger keeps the following
    /// sentences of its effect in its own chunk (The Last Ronin III), but a
    /// sentence opening another trigger or restricting the activation stays
    /// separate; a chunk that isn't an inline delayed trigger splits as usual.
    #[test]
    fn inline_delayed_trigger_keeps_its_trailing_effect_sentences() {
        let ronin = "Whenever a creature you control attacks alone this turn, put three +1/+1 counters on it. It gains trample, lifelink, and indestructible until end of turn.";
        let chunks = split_clause_sequence(ronin);
        assert_eq!(chunks.len(), 1, "{chunks:?}");
        let davriel = "Until your next turn, whenever an opponent attacks you, they discard a card. If they can't, they sacrifice an attacking creature.";
        assert_eq!(split_clause_sequence(davriel).len(), 1, "{davriel}");
        let dagger = "Whenever target creature deals combat damage to a creature this turn, destroy that creature. When the targeted creature leaves the battlefield this turn, sacrifice this artifact.";
        assert_eq!(split_clause_sequence(dagger).len(), 2, "{dagger}");
        let boa = "Choose a color. Whenever this creature becomes blocked by a creature of that color this turn, destroy that creature. Activate only as a sorcery.";
        assert_eq!(split_clause_sequence(boa).len(), 3, "{boa}");
        let dalkovan = "Whenever you attack this turn, create two 1/1 red Warrior creature tokens that are tapped and attacking. Sacrifice them at the beginning of the next end step.";
        assert_eq!(split_clause_sequence(dalkovan).len(), 2, "{dalkovan}");
        let draught = "Until end of turn, whenever a creature an opponent controls blocks, draw a card. Draw a card.";
        assert_eq!(split_clause_sequence(draught).len(), 2, "{draught}");
        let waltz = "Until end of turn, whenever a creature you control dies, exile the top card of your library. You may play it until the end of your next turn.";
        assert_eq!(split_clause_sequence(waltz).len(), 2, "{waltz}");
        let plain = "Draw a card. It gains flying until end of turn.";
        assert_eq!(split_clause_sequence(plain).len(), 2, "{plain}");
    }

    /// CR 603.7a + CR 608.2c: a bare "and" past the head comma of a
    /// when/whenever-headed clause stays inside it — Heroic Sacrifice's draw
    /// belongs to the delayed payload. An "and" with no when head, or before
    /// the head comma, still splits.
    #[test]
    fn when_delayed_body_keeps_its_bare_and_conjuncts() {
        // Verbatim Heroic Sacrifice third sentence (Scryfall).
        let heroic = "When that creature dies this turn, put its counters on up to one target creature you control and draw a card.";
        let chunks = split_clause_sequence(heroic);
        assert_eq!(chunks.len(), 1, "{chunks:?}");
        assert_eq!(chunks[0].text, heroic.trim_end_matches('.'));
        // Nearest printed grammar: Cruel Celebrant ("Whenever this creature or
        // another creature or planeswalker you control dies, each opponent
        // loses 1 life and you gain 1 life.") — whenever-dies head with a
        // bare-and payload; the exile-and-gain verbs here are unmatched.
        let whenever = "Whenever a creature dies this turn, exile it and you gain 1 life.";
        assert_eq!(split_clause_sequence(whenever).len(), 1, "{whenever}");
        // No when head: still splits.
        let plain = "Put a +1/+1 counter on target creature you control and draw a card.";
        assert_eq!(split_clause_sequence(plain).len(), 2, "{plain}");
        // Before the head comma (inside the head itself): still splits.
        assert!(!is_inside_when_delayed_body(
            "when that creature dies this turn"
        ));
        assert!(!is_inside_when_delayed_body(
            "put a counter on target creature you control"
        ));
    }

    #[test]
    fn then_for_each_prefix_keeps_its_effect_body_together() {
        let text = "put a blight counter on it. Then for each blight counter on it, each opponent loses 4 life unless that player sacrifices a nonland permanent of their choice or discards a card.";
        let chunks = split_clause_sequence(text);
        assert_eq!(chunks.len(), 2, "{chunks:#?}");
        assert_eq!(
            chunks[1].text,
            "Then for each blight counter on it, each opponent loses 4 life unless that player sacrifices a nonland permanent of their choice or discards a card"
        );
    }

    #[test]
    fn source_pronoun_damage_boundaries_compose_pronoun_verb_and_connector() {
        for pronoun in ["he", "she"] {
            for verb in ["deal", "deals"] {
                for connector in [", and ", " and "] {
                    let tail = format!("{pronoun} {verb} 4 damage to each opponent");
                    assert!(starts_with_damage_clause(&tail), "{tail}");
                    let text = format!("put four +1/+1 counters on ~{connector}{tail}");
                    let chunks = split_clause_sequence(&text);
                    assert_eq!(chunks.len(), 2, "{text}: {chunks:?}");
                    assert_eq!(chunks[0].text, "put four +1/+1 counters on ~");
                    let raw_tail = if connector == ", and " {
                        format!("and {tail}")
                    } else {
                        tail.clone()
                    };
                    assert_eq!(chunks[1].text, raw_tail, "{text}");
                    assert_eq!(
                        super::super::lower::strip_leading_sequence_connector(&chunks[1].text)
                            .trim(),
                        tail,
                        "{text}"
                    );
                }
            }
        }
    }

    #[test]
    fn source_pronoun_damage_boundary_requires_an_immediate_whole_verb() {
        assert!(starts_with_damage_clause(
            "she deals 4 damage to each opponent"
        ));
        for tail in [
            "shell deals 4 damage to each opponent",
            "he dealing 4 damage to each opponent",
            "she eventually deals 4 damage to each opponent",
            "they deal 4 damage to each opponent",
        ] {
            assert!(!starts_with_damage_clause(tail), "{tail}");
            let text = format!("put four +1/+1 counters on ~ and {tail}");
            assert_eq!(split_clause_sequence(&text).len(), 1, "{text}");
        }
    }

    #[test]
    fn source_pronoun_damage_boundaries_do_not_escape_quoted_abilities() {
        let text = "target creature gains \"{T}: Put a +1/+1 counter on this creature and he deals 1 damage to each opponent.\" until end of turn";
        assert_eq!(split_clause_sequence(text).len(), 1);
        assert_eq!(
            split_clause_sequence(
                "put a +1/+1 counter on ~ and he deals 1 damage to each opponent"
            )
            .len(),
            2,
        );
    }

    // CR 401.4: unspecified library placement preserves the owner's choice;
    // explicit randomization and non-library destinations retain their modes.
    #[test]
    fn reveal_until_rest_order_distinguishes_default_from_randomization() {
        for (text, expected) in [
            (
                "put the rest on the bottom of your library",
                DigRestOrder::PlayerChoice,
            ),
            (
                "put the rest on the bottom of your library in any order",
                DigRestOrder::PlayerChoice,
            ),
            (
                "put the rest on the bottom of your library in a random order",
                DigRestOrder::Random,
            ),
            ("shuffle the rest into your library", DigRestOrder::Random),
            (
                "that player shuffles the rest into their library",
                DigRestOrder::Random,
            ),
            (
                "and the rest on the bottom of your library",
                DigRestOrder::PlayerChoice,
            ),
            ("put the rest into your graveyard", DigRestOrder::Preserve),
        ] {
            assert_eq!(
                parse_reveal_until_rest_zone_and_order(text).1,
                expected,
                "{text}"
            );
        }
    }

    fn creature_until_filter() -> TargetFilter {
        super::super::build_reveal_until_filter("creature")
    }

    /// CR 701.20a + CR 608.2c (T-C1): the until-filter's own phrase names the
    /// matched set; the zone phrase becomes the kept destination.
    #[test]
    fn matched_set_to_zone_accepts_the_until_filter() {
        for (text, zone) in [
            (
                "put all creature cards revealed this way onto the battlefield",
                Zone::Battlefield,
            ),
            (
                "then put all creature cards revealed this way into your graveyard.",
                Zone::Graveyard,
            ),
        ] {
            let (_, continuation) =
                parse_reveal_until_matched_set_to_zone(text, &creature_until_filter())
                    .unwrap_or_else(|err| panic!("{text}: {err:?}"));
            let ContinuationAst::RevealUntilKept {
                destination,
                any_number,
                rest_destination,
                rest_order,
                ..
            } = continuation
            else {
                panic!("{text}: expected RevealUntilKept, got {continuation:?}");
            };
            assert_eq!(destination, zone, "{text}");
            assert!(!any_number, "{text}: the matched set is kept whole");
            assert_eq!(rest_destination, None, "{text}");
            assert_eq!(rest_order, DigRestOrder::Preserve, "{text}");
        }
    }

    /// CR 701.20a (T-C2): a different filter is a different set.
    #[test]
    fn matched_set_to_zone_refuses_a_different_filter() {
        assert!(parse_reveal_until_matched_set_to_zone(
            "put all land cards revealed this way onto the battlefield",
            &creature_until_filter(),
        )
        .is_err());
    }

    /// CR 701.20a (T-C3): "all cards revealed this way" is the whole pile, owned
    /// by the all-to-zone continuation, not the matched set.
    #[test]
    fn matched_set_to_zone_leaves_the_whole_pile_to_all_to_zone() {
        let text = "put all cards revealed this way into your hand";
        assert!(parse_reveal_until_matched_set_to_zone(text, &creature_until_filter()).is_err());
        assert!(
            parse_reveal_until_all_to_zone_continuation(text).is_ok(),
            "reach guard: the whole-pile continuation owns this text"
        );
    }

    /// CR 701.20a: a phrase that builds to `TargetFilter::Any` is unparsed and
    /// cannot establish set identity — refused even against an until-filter that
    /// is itself `Any`. Paired positive: the same call shape with a typed phrase.
    #[test]
    fn matched_set_to_zone_refuses_a_phrase_building_to_any() {
        assert_eq!(
            super::super::build_reveal_until_filter("green"),
            TargetFilter::Any,
            "fixture precondition: the phrase builds to Any"
        );
        assert!(parse_reveal_until_matched_set_to_zone(
            "put all green cards revealed this way onto the battlefield",
            &TargetFilter::Any,
        )
        .is_err());
        assert!(
            parse_reveal_until_matched_set_to_zone(
                "put all creature cards revealed this way onto the battlefield",
                &creature_until_filter(),
            )
            .is_ok(),
            "reach guard: the same call shape accepts a typed matched-set phrase"
        );
    }

    /// CR 608.2c (T-C4): "all other cards revealed this way" is the rest pile —
    /// refused even against the until-filter "other" itself would build.
    /// Paired positive: the same call shape with the matched-set phrase.
    #[test]
    fn matched_set_to_zone_refuses_the_rest_subject() {
        let other_filter = super::super::build_reveal_until_filter("other");
        assert!(parse_reveal_until_matched_set_to_zone(
            "put all other cards revealed this way into your graveyard",
            &other_filter,
        )
        .is_err());
        assert!(
            parse_reveal_until_matched_set_to_zone(
                "put all creature cards revealed this way into your graveyard",
                &creature_until_filter(),
            )
            .is_ok(),
            "reach guard: the same call shape accepts the matched-set phrase"
        );
    }

    #[test]
    fn face_down_pile_is_dig_lookback_transparent() {
        let effect = Effect::ExileFaceDownPile {
            object: TargetFilter::TriggeringSource,
            player: TargetFilter::Controller,
            count: QuantityExpr::Fixed { value: 6 },
        };

        assert!(clause_is_dig_lookback_transparent(&effect));
    }

    // CR 608.2c + CR 601.2c: "target opponent does the same / does so" replicates
    // the preceding sibling effect for a targeted opponent. The recognizer must
    // accept the "does the same", "does so", and leading-"then" phrasings.
    #[test]
    fn does_the_same_recognizes_target_opponent_phrasings() {
        for phrasing in [
            "target opponent does the same",
            "Then target opponent does the same.",
            "then target opponent does so",
            "Target opponent does so.",
        ] {
            assert_eq!(
                try_parse_does_the_same_clause(phrasing),
                Some(DoesTheSameSubject::TargetOpponent),
                "should recognize {phrasing:?}"
            );
        }
    }

    // CR 611.2a + CR 111.3: a typed-group continuous sibling ("<type> you control
    // get/gain …") following a token's granted-ability quote is a fresh clause,
    // not an anaphor on the created object. The recognizer keys off a type/subtype
    // NOUN head plus a continuous predicate verb, so it fires for the group-pump /
    // group-grant class while leaving pronoun anaphors ("it …", "that creature …")
    // and bare imperatives ("draw …") to the other continuation gates.
    #[test]
    fn typed_group_continuous_continuation_recognizes_mass_pump_grant() {
        for remainder in [
            "creatures you control get +1/+1 and gain vigilance until end of turn.",
            "wizards you control get +1/+0 and gain lifelink until end of turn.",
            "zombies you control get +2/+1 until end of turn.",
            "artifacts you control gain hexproof until end of turn.",
        ] {
            assert!(
                starts_typed_group_continuous_continuation(remainder),
                "should recognize typed-group continuous sibling: {remainder:?}"
            );
        }
        // Anaphors on the created object stay attached (pronoun/determiner head).
        for remainder in [
            "it gains haste until end of turn.",
            "that creature gets +1/+1 until end of turn.",
            "those tokens gain flying.",
        ] {
            assert!(
                !starts_typed_group_continuous_continuation(remainder),
                "anaphoric continuation must NOT be treated as a typed-group sibling: {remainder:?}"
            );
        }
        // Non-typed / bare-imperative continuations are handled by the other gates.
        assert!(!starts_typed_group_continuous_continuation("draw a card."));
        assert!(!starts_typed_group_continuous_continuation(
            "you gain 2 life."
        ));
    }

    // CR 111.3 + CR 611.2a (Circle of Power class): a token created "with \"…\""
    // whose granted-ability quote ends a sentence must not swallow a following
    // typed-group continuous sibling. The sentence-ending close quote splits the
    // clause so the mass pump/grant reaches its own chunk instead of being folded
    // into the token-creation clause (which would drop it silently).
    #[test]
    fn quoted_token_ability_does_not_swallow_typed_group_sibling() {
        let text = "Create a 1/1 red Elf creature token with \"When this token dies, \
                    draw a card.\" Creatures you control get +1/+1 and gain vigilance \
                    until end of turn.";
        let chunks = split_clause_sequence(text);
        assert!(
            chunks.len() >= 2,
            "the quoted-ability token clause and the mass-pump sibling must be \
             separate chunks, got {chunks:?}"
        );
        let sibling_split = chunks.iter().any(|c| {
            // allow-noncombinator: test assertion on split_clause_sequence output, not parser dispatch
            c.text.starts_with("Creatures you control get")
        });
        assert!(
            sibling_split,
            "the mass-pump sibling must survive as its own chunk, got {chunks:?}"
        );

        // End-to-end: the pumped-group continuous effect must survive chain
        // assembly rather than being dropped when it follows the quoted token.
        let def = super::super::parse_effect_chain(text, AbilityKind::Spell);
        let mut node = Some(&def);
        let mut saw_group_continuous = false;
        while let Some(cur) = node {
            if matches!(
                &*cur.effect,
                Effect::GenericEffect { .. } | Effect::PumpAll { .. }
            ) {
                saw_group_continuous = true;
            }
            node = cur.sub_ability.as_deref();
        }
        assert!(
            saw_group_continuous,
            "the mass pump/grant sibling must survive chain assembly, got {def:?}"
        );
    }

    // CR 508.6 + CR 102.2 + CR 608.2c: the player-scoped "does the same"
    // recognizer maps the Commander 2017 curse-cycle rider to its affected
    // `PlayerFilter`. The "attacking that player" combat qualifier NARROWS the
    // opponent fan-out to only opponents attacking the enchanted player (so the
    // non-attacking defender is excluded — CR 508.6); a plain "each opponent
    // does the same" without the qualifier keeps the raw `Opponent` scope.
    #[test]
    fn scoped_does_the_same_recognizes_curse_cycle_riders() {
        for phrasing in [
            "Each opponent attacking that player does the same.",
            "each opponent attacking that player does the same",
            "Each opponent attacking that player does so.",
        ] {
            assert_eq!(
                try_parse_scoped_does_the_same(phrasing),
                Some(PlayerFilter::OpponentAttackingEnchantedPlayer),
                "the 'attacking that player' qualifier must narrow the scope to \
                 attackers of the enchanted player for {phrasing:?}"
            );
        }
        assert_eq!(
            try_parse_scoped_does_the_same("each opponent does the same"),
            Some(PlayerFilter::Opponent),
            "unqualified 'each opponent does the same' keeps the plain opponent scope"
        );
        assert_eq!(
            try_parse_scoped_does_the_same("each player does the same"),
            Some(PlayerFilter::All),
            "'each player' fans out over all players"
        );
    }

    // Guard: the scoped recognizer must NOT fire without a real "each <scope>"
    // subject, and must not swallow a trailing tail — those stay honest
    // residuals rather than a silent over-broad fan-out.
    #[test]
    fn scoped_does_the_same_rejects_non_scoped_or_trailing() {
        for phrasing in [
            "does the same.",
            "target opponent does the same",
            "each opponent attacking that player does the same for enchantment cards",
            "each opponent draws a card",
            // Synthetic. The nearest printed rider is Curse of Vitality's "Each
            // opponent attacking that player does the same.": the qualifier
            // narrows only "each opponent", and "you" is not the enchanted player.
            "each player attacking that player does the same",
            "each opponent attacking you does the same",
        ] {
            assert_eq!(
                try_parse_scoped_does_the_same(phrasing),
                None,
                "should reject {phrasing:?}"
            );
        }
    }

    // CR 608.2c: the "do the same for <type>" continuation recognizer accepts
    // ONLY a clean, whole card-type substitution (Estrid's "Aura cards") — the
    // chunk loop clones the antecedent effect and swaps just its `type_filters`.
    #[test]
    fn do_the_same_for_type_accepts_clean_type_substitution() {
        let type_filters = try_parse_do_the_same_for_type("then do the same for Aura cards.")
            .expect("expected a clean Aura type substitution");
        assert!(
            type_filters
                .iter()
                .any(|f| matches!(f, TypeFilter::Subtype(s) if s == "Aura")),
            "expected an Aura type substitution, got {type_filters:?}"
        );
        assert!(
            try_parse_do_the_same_for_type("do the same for creature cards").is_some(),
            "a bare creature-card substitution is also clean"
        );
    }

    // Guard: continuations carrying a `FilterProp` predicate, a multi-type list,
    // or the broader "repeat this process for" family are NOT modeled by the
    // type-substitution path and must be rejected, so they stay strict-failing
    // until the full replacement-filter/cardinality grammar lands (Gruesome
    // Menagerie, Firemind's Foresight) — CR #1: a flagged
    // gap beats a silent misparse.
    #[test]
    fn do_the_same_for_type_rejects_unmodeled_continuations() {
        for phrasing in [
            "do the same for creature cards with mana value 2 and 3",
            "do the same for creature cards with flying",
            "repeat this process for instant cards",
        ] {
            assert_eq!(
                try_parse_do_the_same_for_type(phrasing),
                None,
                "must reject the unmodeled continuation {phrasing:?}"
            );
        }
    }

    // CR 608.2c: a bare subtype enumeration yields one `Subtype` substitution per
    // entry, across comma / "and" / "and/or" list shapes.
    #[test]
    fn do_the_same_for_subtype_list_yields_one_filter_per_entry() {
        let expected: Vec<TypeFilter> = ["Vampire", "Dinosaur", "Merfolk"]
            .into_iter()
            .map(|s| TypeFilter::Subtype(s.to_string()))
            .collect();
        for phrasing in [
            "then do the same for Vampire, Dinosaur, and Merfolk.",
            "do the same for Vampires, Dinosaurs and Merfolk",
            "do the same for Vampire, Dinosaur, and/or Merfolk.",
        ] {
            assert_eq!(
                try_parse_do_the_same_for_subtype_list(phrasing),
                Some(expected.clone()),
                "phrasing {phrasing:?}"
            );
        }
        assert_eq!(
            try_parse_do_the_same_for_subtype_list("do the same for Vampire and Merfolk")
                .map(|v| v.len()),
            Some(2)
        );
    }

    // A lone type, a non-subtype list member, or trailing text is not this form.
    #[test]
    fn do_the_same_for_subtype_list_rejects_non_lists() {
        for phrasing in [
            "do the same for Aura cards",
            "do the same for Vampire",
            "do the same for Vampire, Dinosaur, and creature cards with flying",
            "do the same for Vampire, Dinosaur, and Merfolk, then shuffle",
        ] {
            assert_eq!(
                try_parse_do_the_same_for_subtype_list(phrasing),
                None,
                "must reject {phrasing:?}"
            );
        }
    }

    #[test]
    fn do_the_same_for_type_segment_before_following_then_is_strict() {
        assert!(
            starts_do_the_same_for_type_before_then(
                "do the same for Aura cards, then put the rest on the bottom of your library"
            ),
            "a pure Aura continuation may be followed by another then-clause"
        );
        assert!(
            !starts_do_the_same_for_type_before_then(
                "do the same for creature cards with mana value 2 and 3, then shuffle"
            ),
            "richer continuation must not gain support merely because another clause follows"
        );
    }

    // Guard: the recognizer must NOT swallow unrelated "same" phrases or a
    // "does the same for <category>" player-set/category fanout (deferred), so
    // they fall through to normal dispatch instead of being silently dropped.
    #[test]
    fn does_the_same_rejects_unrelated_phrases() {
        for phrasing in [
            "all changes happen at the same time",
            "target opponent does the same for enchantment cards",
            "each opponent does the same",
            "target opponent draws a card",
        ] {
            assert_eq!(
                try_parse_does_the_same_clause(phrasing),
                None,
                "should reject {phrasing:?}"
            );
        }
    }

    // CR 701.13 + CR 608.2c: verb-gapping in a conjoined exile — "exile a Human
    // you control and an artifact you control" splits into two clauses, the
    // second prefixed with the elided "exile " so both objects are exiled.
    // Building block for Fugitive of the Judoon III.
    #[test]
    fn conjoined_exile_restores_elided_verb() {
        let chunks = clause_texts("exile a Human you control and an artifact you control");
        assert_eq!(
            chunks,
            vec!["exile a Human you control", "exile an artifact you control"],
            "second conjunct must regain the elided exile verb"
        );
    }

    // Guard: the verb-gapping recognizer must NOT split a genuine single-object
    // noun-phrase continuation that is not an exile object ("... and an opponent
    // gains control of it" is a verb-headed clause handled elsewhere; a bare
    // noun continuation with no exile head stays one clause).
    #[test]
    fn exile_conjunct_prepend_rejects_non_object_continuation() {
        assert_eq!(
            exile_conjunct_prepend(
                "exile a creature you control",
                "an opponent gains control of it"
            ),
            None
        );
    }

    #[test]
    fn rest_cards_reference_matches_bare_the_other() {
        // 5a: bare "the other" (cultivate) must parse.
        let (rest, ()) =
            parse_rest_cards_reference("the other into your hand").expect("bare 'the other'");
        assert_eq!(rest, " into your hand");
        // Ordering guard: "the other cards" must still consume the full phrase
        // (longer form precedes so it is not shadowed by the bare "the other").
        let (rest, ()) =
            parse_rest_cards_reference("the other cards on the bottom").expect("'the other cards'");
        assert_eq!(rest, " on the bottom");
        // And "the rest" remains matched.
        let (rest, ()) = parse_rest_cards_reference("the rest into your hand").expect("'the rest'");
        assert_eq!(rest, " into your hand");
    }

    /// Helper: extract just the text fields from split_clause_sequence output.
    fn clause_texts(input: &str) -> Vec<String> {
        split_clause_sequence(input)
            .into_iter()
            .map(|c| c.text)
            .collect()
    }

    // CR 707.9a: a copy-effect except clause that ends in ", and has <keyword>"
    // must NOT be bisected at the comma. "has" deconjugates to the clause verb
    // "have", so without the `inside_except_clause` guard in the comma splitter
    // the trailing keyword body is orphaned (The Apprentice's Folly I/II:
    // "create a token that's a copy of it, except it isn't legendary, is a
    // Reflection in addition to its other types, and has haste").
    #[test]
    fn copy_except_comma_and_keyword_body_stays_one_chunk() {
        let chunks = clause_texts(
            "create a token that's a copy of it, except it isn't legendary, is a Reflection in addition to its other types, and has haste",
        );
        assert_eq!(
            chunks,
            vec![
                "create a token that's a copy of it, except it isn't legendary, is a Reflection in addition to its other types, and has haste"
            ],
            "the entire except clause must remain a single chunk so the trailing \", and has haste\" body reaches the except parser"
        );
    }

    /// CR 708.7: "..., then turn it face up" is its own clause (Yarus, Roar of
    /// the Old Gods). The face-toggle clause must split off so it lowers to a
    /// `TurnFaceUp` sub-ability. Reverting the `starts_turn_face_up_down_clause`
    /// starter leaves the tail glued to the return clause (one chunk).
    #[test]
    fn turn_face_up_toggle_splits_off_after_then() {
        let chunks = clause_texts("return it to the battlefield, then turn it face up");
        assert_eq!(
            chunks,
            vec!["return it to the battlefield", "turn it face up"],
            "the face-up toggle must split into its own clause"
        );
    }

    /// The "turn <object> face up|down" starter is narrow: it matches ONLY a
    /// complete toggle, never unrelated "turn" phrasings.
    #[test]
    fn turn_face_up_starter_is_narrow() {
        assert!(starts_turn_face_up_down_clause("turn it face up"));
        assert!(starts_turn_face_up_down_clause("turn it face down"));
        assert!(starts_turn_face_up_down_clause(
            "turn that creature face up"
        ));
        assert!(starts_turn_face_up_down_clause(
            "turn target permanent face down"
        ));
        // Negatives — no face toggle / no recognized subject / not clause-initial.
        assert!(!starts_turn_face_up_down_clause("turn it sideways"));
        assert!(!starts_turn_face_up_down_clause("each turn"));
        assert!(!starts_turn_face_up_down_clause("until your next turn"));
        assert!(!starts_turn_face_up_down_clause("turn face up"));
    }

    #[test]
    fn quoted_token_ability_boundary_splits_before_then_if() {
        let chunks = clause_texts(
            "create a tapped 0/1 black Wizard creature token with \"Whenever you cast a noncreature spell, this token deals 1 damage to each opponent.\" Then if you control four or more Wizards, transform ~.",
        );
        assert_eq!(
            chunks,
            vec![
                "create a tapped 0/1 black Wizard creature token with \"Whenever you cast a noncreature spell, this token deals 1 damage to each opponent.\"",
                "Then if you control four or more Wizards, transform ~",
            ]
        );
    }

    #[test]
    fn quoted_grant_splits_before_following_sentence() {
        // Requiem Monolith: period inside the granted trigger quote, then a new
        // optional sentence starting with an uppercase letter.
        let chunks = clause_texts(
            "Until end of turn, target creature gains \"Whenever this creature is dealt damage, you draw that many cards and lose that much life.\" That creature's controller may have this artifact deal 1 damage to it.",
        );
        assert_eq!(
            chunks,
            vec![
                "Until end of turn, target creature gains \"Whenever this creature is dealt damage, you draw that many cards and lose that much life.\"",
                "That creature's controller may have this artifact deal 1 damage to it",
            ]
        );
    }

    #[test]
    fn quoted_grant_keeps_nonrecognized_capitalized_continuation() {
        // CR 608.2c: a granted quote followed by a capitalized continuation that
        // is NOT a "may have" causative sentence ("The token is goaded …",
        // Nettling Nuisance-style) must stay a single chunk — the prior
        // uppercase-letter fallback over-split these.
        let chunks = clause_texts(
            "create a 1/1 red Goblin creature token with \"This creature attacks each combat if able.\" The token is goaded.",
        );
        assert_eq!(chunks.len(), 1, "unexpected split: {chunks:?}");
    }

    #[test]
    fn quoted_grant_splits_before_imperative_sibling_sentence() {
        // CR 111.3 + CR 608.2c (issue #5844): Alien Invasion — the token's quoted
        // ability ends the sentence (`able."`); the following IMPERATIVE sentence
        // ("Put a +1/+1 counter on it …") is a sibling effect and must split off.
        // Without the split the token-creation clause swallows it, mis-reading
        // "for each invasion counter" as the token COUNT and dropping the pump.
        let chunks = clause_texts(
            "create a 1/1 red Alien creature token with haste and \"This token attacks each combat if able.\" Put a +1/+1 counter on it for each invasion counter on this enchantment, then put an invasion counter on this enchantment.",
        );
        assert_eq!(
            chunks[0],
            "create a 1/1 red Alien creature token with haste and \"This token attacks each combat if able.\"",
            "the token + quoted ability must be its own chunk: {chunks:?}"
        );
        // allow-noncombinator: structural test assertion over the pre-tokenized chunk vector, not parser dispatch
        let counter_clause_split_off = chunks.len() >= 2
            && chunks[1].starts_with("Put a +1/+1 counter on it for each invasion counter"); // allow-noncombinator: same, on the `.starts_with` line
        assert!(
            counter_clause_split_off,
            "the imperative counter sentence must split into its own chunk: {chunks:?}"
        );
    }

    /// CR 608.2c (#5844 review): an INDEPENDENT subject-led continuation after a
    /// granted-ability quote — "You gain …", "Each opponent …", "All creatures …" —
    /// is a fresh sibling instruction, NOT an anaphor to the created token, so it
    /// must split off. `starts_clause_text_lower` already recognizes `you `,
    /// `each `/`each opponent `, and `all ` as clause starters; the anaphor guard
    /// must not reject them before that authority is consulted, or they stay glued
    /// to the token clause and are swallowed — the very bug class this PR fixes.
    #[test]
    fn quoted_grant_splits_before_independent_subject_continuation() {
        for (text, expected_head) in [
            (
                "create a 1/1 white Soldier creature token with \"This creature can't block.\" You gain 3 life.",
                "You gain 3 life",
            ),
            (
                "create a 1/1 white Soldier creature token with \"This creature can't block.\" Each opponent loses 2 life.",
                "Each opponent loses 2 life",
            ),
            (
                "create a 1/1 white Soldier creature token with \"This creature can't block.\" All creatures you control get +1/+1 until end of turn.",
                "All creatures you control get +1/+1 until end of turn",
            ),
        ] {
            let chunks = clause_texts(text);
            assert_eq!(
                chunks[0],
                "create a 1/1 white Soldier creature token with \"This creature can't block.\"",
                "the token + quoted ability must stay its own chunk: {chunks:?}"
            );
            assert_eq!(
                chunks.get(1).map(String::as_str),
                Some(expected_head),
                "an independent subject-led continuation must split into its own chunk: {chunks:?}"
            );
        }
    }

    #[test]
    fn quoted_grant_keeps_anaphoric_subject_continuation() {
        // The exclusion side of #5844: an anaphoric-SUBJECT continuation after a
        // token quote ("It gains …", "That creature gets …") refers back to the
        // CREATED object, not a fresh instruction, so it must stay attached — the
        // token-creation path resolves the anaphor inline.
        let chunks = clause_texts(
            "create a 1/1 white Soldier creature token with \"This creature can't block.\" It gains haste until end of turn.",
        );
        assert_eq!(
            chunks.len(),
            1,
            "anaphoric 'It gains …' must not split: {chunks:?}"
        );
    }

    // --- Bare " and " splitting: positive cases (should split) ---

    #[test]
    fn bare_and_splits_lose_life_and_create_token() {
        // Lotho: "you lose 1 life and create a Treasure token"
        let chunks = clause_texts("you lose 1 life and create a Treasure token");
        assert_eq!(chunks, vec!["you lose 1 life", "create a Treasure token"]);
    }

    #[test]
    fn bare_and_keeps_portal_lose_body_together() {
        // CR 705.2 + CR 608.2c: Negative Zone Portal's lose sentence holds
        // both conjuncts — splitting would sever the return from the branch
        // and it would resolve unconditionally. (Win-side holding is pinned
        // by coin_flip_outcome_sentence_stays_one_chunk.)
        let chunks =
            clause_texts("If you lose the flip, sacrifice ~ and return a card exiled with it at random to its owner's hand.");
        assert_eq!(
            chunks,
            vec!["If you lose the flip, sacrifice ~ and return a card exiled with it at random to its owner's hand"]
        );
    }

    #[test]
    fn bare_and_still_splits_outside_coin_flip_branches() {
        // The flip-branch hold is scoped to sentences opening with the
        // branch head: neighboring sentences keep splitting normally.
        let chunks = clause_texts(
            "Flip a coin. If you lose the flip, sacrifice ~ and draw a card. Untap all lands you control and draw a card.",
        );
        assert_eq!(
            chunks,
            vec![
                "Flip a coin",
                "If you lose the flip, sacrifice ~ and draw a card",
                "Untap all lands you control",
                "draw a card",
            ]
        );
    }

    #[test]
    fn bare_and_splits_lose_life_and_amass() {
        // CR 701.47a + CR 608.2c (issue #5341): Dreadhorde Invasion —
        // "you lose 1 life and amass Zombies 1". Without splitting the Amass
        // conjunct, LoseLife swallows the remainder and the Army never arrives.
        let chunks = clause_texts("you lose 1 life and amass Zombies 1");
        assert_eq!(chunks, vec!["you lose 1 life", "amass Zombies 1"]);
    }

    #[test]
    fn bare_and_splits_create_token_and_attach() {
        // Field-Tested Frying Pan (#835): "create a 1/1 white Halfling creature
        // token and attach this Equipment to it" — "attach " is an imperative game
        // action, so the conjunct must peel into its own clause and lower to a
        // Token -> Attach sibling. Without the split the attach is silently dropped.
        let chunks = clause_texts(
            "create a 1/1 white Halfling creature token and attach this Equipment to it",
        );
        assert_eq!(
            chunks,
            vec![
                "create a 1/1 white Halfling creature token",
                "attach this Equipment to it"
            ]
        );
    }

    #[test]
    fn bare_and_splits_source_attach_after_counters_and_token() {
        assert_eq!(
            clause_texts("Put X +1/+1 counters on it and attach ~ to it"),
            vec!["Put X +1/+1 counters on it", "attach ~ to it"]
        );
        assert_eq!(
            clause_texts("create a 2/2 colorless Robot artifact creature token and attach ~ to it"),
            vec![
                "create a 2/2 colorless Robot artifact creature token",
                "attach ~ to it"
            ]
        );
    }

    #[test]
    fn bare_and_keeps_chosen_name_search_exile_compound() {
        // CR 701.23a + CR 701.18a: "search ... with the chosen name and exile
        // them" is one search compound, not a SearchLibrary followed by a second
        // standalone ChangeZone.
        let chunks = clause_texts(
            "search target opponent's graveyard, hand, and library for any number of cards with the chosen name and exile them",
        );
        assert_eq!(chunks.len(), 1, "unexpected split: {chunks:?}");
    }

    #[test]
    fn bare_and_keeps_same_name_creature_search_exile_compound() {
        // CR 201.2 + CR 701.23a + CR 701.18a: Eradicate-class "same name as that
        // creature" must stay one compound so `MultiZoneSameNameExile` wins.
        let chunks = clause_texts(
            "search its controller's graveyard, hand, and library for all cards with the same name as that creature and exile them",
        );
        assert_eq!(chunks.len(), 1, "unexpected split: {chunks:?}");
    }

    #[test]
    fn bare_and_keeps_same_name_spell_search_exile_compound() {
        let chunks = clause_texts(
            "search its controller's graveyard, hand, and library for all cards with the same name as that spell and exile them",
        );
        assert_eq!(chunks.len(), 1, "unexpected split: {chunks:?}");
    }

    #[test]
    fn bare_and_keeps_same_name_land_search_exile_compound() {
        let chunks = clause_texts(
            "search its controller's graveyard, hand, and library for any number of cards with the same name as that land and exile them",
        );
        assert_eq!(chunks.len(), 1, "unexpected split: {chunks:?}");
    }

    #[test]
    fn bare_and_keeps_multi_zone_search_put_onto_battlefield_compound() {
        // CR 701.23a (issue #5977): The Hunger Tide Rises — "search your library
        // and/or graveyard for … and put it onto the battlefield" must stay one
        // compound so SearchDestination owns the put-step (origin: None).
        let chunks = clause_texts(
            "search your library and/or graveyard for a creature card with mana value less than or equal to the number of creatures sacrificed this way and put it onto the battlefield",
        );
        assert_eq!(chunks.len(), 1, "unexpected split: {chunks:?}");
    }

    #[test]
    fn search_result_put_restatement_covers_verb_pronoun_tapped_axes() {
        for phrase in [
            "put that card onto the battlefield",
            "put it onto the battlefield",
            "puts that card onto the battlefield",
            "puts it onto the battlefield",
            "put them onto the battlefield",
            "put those cards onto the battlefield",
            "put that card onto the battlefield tapped",
            "puts it onto the battlefield tapped",
        ] {
            assert!(
                is_search_result_put_onto_battlefield_restatement(phrase),
                "expected restatement match for {phrase:?}"
            );
        }
        for phrase in [
            "that player put it onto the battlefield",
            "those players put those cards onto the battlefield tapped",
            "each player puts them onto the battlefield",
        ] {
            assert!(
                is_search_result_put_onto_battlefield_restatement(phrase),
                "expected subject-stripped restatement match for {phrase:?}"
            );
        }
        for phrase in [
            "put it into your hand",
            "put that card on top of your library",
            "exile it",
        ] {
            assert!(
                !is_search_result_put_onto_battlefield_restatement(phrase),
                "must not match non-battlefield put restatement {phrase:?}"
            );
        }
    }

    #[test]
    fn search_result_put_restatement_parses_independent_axes() {
        let verbs = ["put ", "puts "];
        let pronouns = ["that card ", "it ", "them ", "those cards "];
        for verb in verbs {
            for pronoun in pronouns {
                for tapped in [false, true] {
                    let mut phrase = format!("{verb}{pronoun}onto the battlefield");
                    if tapped {
                        phrase.push_str(" tapped");
                    }
                    let (rest, _) = parse_search_result_put_onto_battlefield_restatement(&phrase)
                        .unwrap_or_else(|_| panic!("failed to parse {phrase:?}"));
                    assert!(
                        rest.is_empty(),
                        "parser must consume full restatement for {phrase:?}, leftover {rest:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn search_result_library_position_restatement_composes_all_grammar_axes() {
        let verbs = ["put ", "puts "];
        let referents = [
            "that card ",
            "it ",
            "the card ",
            "them ",
            "those cards ",
            "the chosen cards ",
        ];
        let positions = [
            ("on top", LibraryPosition::Top),
            ("third from the top", LibraryPosition::NthFromTop { n: 3 }),
        ];

        for verb in verbs {
            for referent in referents {
                for (position_text, expected_position) in &positions {
                    let phrase = format!("{verb}{referent}{position_text}");
                    let (rest, position) =
                        parse_search_result_library_position_restatement(&phrase)
                            .unwrap_or_else(|_| panic!("failed to parse {phrase:?}"));
                    assert!(
                        rest.is_empty(),
                        "parser must consume the positional production for {phrase:?}, leftover {rest:?}"
                    );
                    assert_eq!(
                        position,
                        expected_position.clone(),
                        "wrong position for {phrase:?}"
                    );
                }
            }
        }

        for phrase in [
            "that player puts that card on top",
            "that player puts that card third from the top of their library",
            "those players put those cards on top of their libraries",
            "each player puts them on top",
        ] {
            assert!(
                has_search_result_library_position_restatement(phrase),
                "expected subject-aware positional match for {phrase:?}"
            );
        }

        for phrase in [
            "put that card into your hand",
            "puts that card onto the battlefield",
            "put the rest on the bottom",
            "target player puts that card banana from the top",
        ] {
            assert!(
                !has_search_result_library_position_restatement(phrase),
                "must not match non-positional search result instruction {phrase:?}"
            );
        }
    }

    #[test]
    fn search_positional_destination_suppresses_only_the_default_hand_move() {
        use super::super::parse_effect_chain;

        fn effects_in_order(def: &AbilityDefinition) -> Vec<&Effect> {
            let mut effects = Vec::new();
            let mut node = Some(def);
            while let Some(current) = node {
                effects.push(current.effect.as_ref());
                node = current.sub_ability.as_deref();
            }
            effects
        }

        // SHAPE: Exact Varragoth effect text exercises third-person `puts`.
        // CR 701.24b + CR 608.2c requires Search -> Shuffle -> PutAt, with no
        // synthetic Library -> Hand move before the later positional instruction.
        let varragoth = parse_effect_chain(
            "Target player searches their library for a card, then shuffles and puts that card on top.",
            AbilityKind::Activated,
        );
        let effects = effects_in_order(&varragoth);
        assert_eq!(effects.len(), 3, "unexpected Varragoth chain: {effects:?}");
        assert!(matches!(effects[0], Effect::SearchLibrary { .. }));
        assert!(matches!(effects[1], Effect::Shuffle { .. }));
        assert!(matches!(
            effects[2],
            Effect::PutAtLibraryPosition {
                position: LibraryPosition::Top,
                ..
            }
        ));

        // Existing first-person sibling remains covered by the same grammar.
        let enlightened = parse_effect_chain(
            "Search your library for an artifact or enchantment card, reveal it, then shuffle and put that card on top.",
            AbilityKind::Spell,
        );
        let effects = effects_in_order(&enlightened);
        assert_eq!(
            effects.len(),
            3,
            "unexpected Enlightened Tutor chain: {effects:?}"
        );
        assert!(matches!(effects[0], Effect::SearchLibrary { .. }));
        assert!(matches!(effects[1], Effect::Shuffle { .. }));
        assert!(matches!(
            effects[2],
            Effect::PutAtLibraryPosition {
                position: LibraryPosition::Top,
                ..
            }
        ));

        // Third-person ordinal wording shares the same verb/referent grammar
        // as Varragoth's top placement and must not synthesize a hand move.
        let third_person_ordinal = parse_effect_chain(
            "Target player searches their library for a card, then shuffles and puts that card third from the top.",
            AbilityKind::Activated,
        );
        let effects = effects_in_order(&third_person_ordinal);
        assert_eq!(
            effects.len(),
            3,
            "unexpected third-person ordinal chain: {effects:?}"
        );
        assert!(matches!(effects[0], Effect::SearchLibrary { .. }));
        assert!(matches!(effects[1], Effect::Shuffle { .. }));
        assert!(matches!(
            effects[2],
            Effect::PutAtLibraryPosition {
                position: LibraryPosition::NthFromTop { n: 3 },
                ..
            }
        ));

        // Preserve the independent ordinal branch used by Long-Term Plans.
        let long_term_plans = parse_effect_chain(
            "Search your library for a card, then shuffle and put that card third from the top.",
            AbilityKind::Spell,
        );
        let effects = effects_in_order(&long_term_plans);
        assert_eq!(
            effects.len(),
            3,
            "unexpected Long-Term Plans chain: {effects:?}"
        );
        assert!(matches!(effects[0], Effect::SearchLibrary { .. }));
        assert!(matches!(effects[1], Effect::Shuffle { .. }));
        assert!(matches!(
            effects[2],
            Effect::PutAtLibraryPosition {
                position: LibraryPosition::NthFromTop { n: 3 },
                ..
            }
        ));

        // Positive reach guard for the negative grammar case: an ordinary
        // search still receives the intrinsic Library -> Hand destination.
        let ordinary = parse_effect_chain(
            "Search your library for a card and put it into your hand.",
            AbilityKind::Spell,
        );
        let effects = effects_in_order(&ordinary);
        assert_eq!(
            effects.len(),
            2,
            "unexpected ordinary tutor chain: {effects:?}"
        );
        assert!(matches!(effects[0], Effect::SearchLibrary { .. }));
        assert!(matches!(
            effects[1],
            Effect::ChangeZone {
                origin: Some(Zone::Library),
                destination: Zone::Hand,
                ..
            }
        ));
    }

    #[test]
    fn multi_zone_search_put_restatement_absorbed_after_origin_none_destination() {
        let previous = Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: None,
            destination: Zone::Battlefield,
            target: TargetFilter::Any,
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            enters_modified_if: None,
        };
        let result = parse_followup_continuation_ast(
            "put it onto the battlefield",
            &previous,
            &mut ParseContext::default(),
        );
        assert_eq!(result, Some(ContinuationAst::SearchResultClauseHandled));
    }

    #[test]
    fn search_exile_them_followup_is_absorbed_after_library_exile_destination() {
        let previous = Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: Some(Zone::Library),
            destination: Zone::Exile,
            target: TargetFilter::Any,
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            enters_modified_if: None,
        };
        let result =
            parse_followup_continuation_ast("exile them", &previous, &mut ParseContext::default());
        assert_eq!(result, Some(ContinuationAst::SearchResultClauseHandled));
    }

    #[test]
    fn search_exile_face_down_followup_uses_compositional_reference_grammar() {
        let previous = Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: Some(Zone::Library),
            destination: Zone::Exile,
            target: TargetFilter::Any,
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            enters_modified_if: None,
        };
        for phrase in [
            "exile it face down",
            "then exile it face down",
            "exile that card face down",
            "then exile that card face down",
            "exile them face down",
            "exile those cards face down",
        ] {
            assert_eq!(
                parse_followup_continuation_ast(phrase, &previous, &mut ParseContext::default()),
                Some(ContinuationAst::ExileSearchResultFaceDown),
                "expected face-down search continuation for {phrase:?}"
            );
        }
        assert_eq!(
            parse_followup_continuation_ast(
                "exile it face down with a hatching counter on it",
                &previous,
                &mut ParseContext::default()
            ),
            None,
            "a suffix-bearing clause must not be claimed by the plain face-down grammar"
        );
        assert_eq!(
            parse_followup_continuation_ast("exile it", &previous, &mut ParseContext::default()),
            Some(ContinuationAst::SearchResultClauseHandled)
        );
    }

    /// Each exile slot of a parsed chain, in chain order: `true` when the slot
    /// exiles face down (`ExileTop::face_down`, or the definition's
    /// `face_down_in_exile` for a `ChangeZone`/`ChangeZoneAll` into exile).
    fn exile_slot_faces(def: &AbilityDefinition) -> Vec<bool> {
        std::iter::successors(Some(def), |node| node.sub_ability.as_deref())
            .filter_map(|node| match &*node.effect {
                Effect::ExileTop { face_down, .. } => Some(*face_down),
                Effect::ChangeZone {
                    destination: Zone::Exile,
                    ..
                }
                | Effect::ChangeZoneAll {
                    destination: Zone::Exile,
                    ..
                } => Some(node.face_down_in_exile.is_face_down()),
                _ => None,
            })
            .collect()
    }

    /// CR 406.3 + CR 608.2c + CR 701.24a: an exile instruction printed "in a
    /// face-down pile" exiles every card it names face down — its head and each
    /// further list slot of the same verb — while a face-up pile or a plain exile
    /// stays public. Each row first proves the exile slots parsed (the expected
    /// vector is never empty), so a public verdict cannot pass on a failed parse.
    #[test]
    fn exile_in_face_down_pile_conceals_every_slot_of_the_instruction() {
        let cases: [(&str, &[bool]); 8] = [
            // Ghastly Conscription.
            (
                "Exile all creature cards from target player's graveyard in a face-down pile, shuffle that pile, then manifest those cards.",
                &[true],
            ),
            // Jeskai Infiltrator's trigger body.
            (
                "exile it and the top card of your library in a face-down pile, shuffle that pile, then manifest those cards.",
                &[true, true],
            ),
            // The Good Time Sleuth: a top-of-library head with a mass list slot.
            (
                "exile the top card of your library and each nontoken creature you control in a face-down pile, shuffle that pile, then manifest those cards.",
                &[true, true],
            ),
            // Hostile Negotiations' two piles ("another face-down pile").
            (
                "Exile the top three cards of your library in a face-down pile, then exile the top three cards of your library in another face-down pile.",
                &[true, true],
            ),
            // Abstract Performance: the face-up pile stays public.
            (
                "Exile the top four cards of your library in a face-down pile, then exile the top four cards of your library in a face-up pile.",
                &[true, false],
            ),
            // Mangara's Tome / Parallel Thoughts: the search-result exile is one
            // face-down move, not a second restated exile.
            (
                "search your library for five cards, exile them in a face-down pile, and shuffle that pile. Then shuffle your library.",
                &[true],
            ),
            ("Exile all creature cards from target player's graveyard.", &[false]),
            ("Exile target creature.", &[false]),
        ];
        for (text, expected) in cases {
            let def = parse_effect_chain(text, AbilityKind::Spell);
            assert_eq!(
                exile_slot_faces(&def),
                expected,
                "{text}: exile slots (true = face down) in {def:#?}"
            );
        }
    }

    #[test]
    fn multi_zone_search_face_down_exile_preserves_concealment_intent() {
        let def = super::super::parse_effect_chain(
            "search your graveyard, hand, and/or library for a card, then exile it face down",
            AbilityKind::Spell,
        );
        let mut node = Some(&def);
        let mut saw_multi_zone_search = false;
        let mut saw_originless_exile = false;
        let mut saw_face_down_intent = false;
        while let Some(current) = node {
            if let Effect::SearchLibrary { source_zones, .. } = &*current.effect {
                saw_multi_zone_search = source_zones.iter().any(|zone| *zone != Zone::Library);
            }
            if let Effect::ChangeZone {
                origin: None,
                destination: Zone::Exile,
                ..
            } = &*current.effect
            {
                saw_originless_exile = true;
            }
            saw_face_down_intent |= current.face_down_in_exile.is_face_down();
            node = current.sub_ability.as_deref();
        }
        assert!(
            saw_multi_zone_search,
            "the parser must retain the searched non-library zones"
        );
        assert!(
            saw_originless_exile,
            "multi-zone SearchDestination must use origin=None"
        );
        assert!(
            saw_face_down_intent,
            "the face-down exile continuation must mark the generated move"
        );
    }

    /// CR 701.23a + CR 701.18a (cluster 35 / Mana Severance): comma-split
    /// "search …, exile them, then shuffle" must lower to one SearchLibrary
    /// compound with a single library→exile destination and shuffle — not a
    /// duplicate ChangeZone from the redundant "exile them" restatement.
    #[test]
    fn mana_severance_search_any_number_lands_exile_then_shuffle() {
        use super::super::parse_effect_chain;

        let def = parse_effect_chain(
            "Search your library for any number of land cards, exile them, then shuffle.",
            AbilityKind::Spell,
        );

        let mut searches = 0usize;
        let mut library_exiles = 0usize;
        let mut shuffles = 0usize;
        let mut node = Some(&def);
        while let Some(d) = node {
            match &*d.effect {
                Effect::SearchLibrary { filter, count, .. } => {
                    searches += 1;
                    assert!(
                        matches!(count, QuantityExpr::UpTo { .. }),
                        "any-number search must be up-to bounded, got {count:?}"
                    );
                    assert!(
                        matches!(
                            filter,
                            TargetFilter::Typed(typed) if typed.type_filters.contains(&TypeFilter::Land)
                        ),
                        "expected land filter, got {filter:?}"
                    );
                }
                Effect::ChangeZone {
                    origin: Some(Zone::Library),
                    destination: Zone::Exile,
                    ..
                } => {
                    library_exiles += 1;
                }
                Effect::Shuffle { .. } => {
                    shuffles += 1;
                }
                _ => {}
            }
            node = d.sub_ability.as_deref();
        }

        assert_eq!(searches, 1, "expected exactly one SearchLibrary");
        assert_eq!(
            library_exiles, 1,
            "expected exactly one library→exile destination"
        );
        assert_eq!(shuffles, 1, "expected exactly one Shuffle");
    }

    #[test]
    fn bare_and_splits_draw_and_lose() {
        let chunks = clause_texts("draw a card and lose 1 life");
        assert_eq!(chunks, vec!["draw a card", "lose 1 life"]);
    }

    #[test]
    fn bare_and_preserves_tilde_possessive_controller_draw() {
        let chunks = clause_texts("~'s controller sacrifices it and draws a card");
        assert_eq!(
            chunks,
            vec!["~'s controller sacrifices it and draws a card"]
        );
    }

    /// Building block: the apostrophe classifier separates the three readings
    /// across its input range.
    #[test]
    fn classify_apostrophe_reads_self_reference_word_possessives_and_quote_marks() {
        // CR 201.5 + CR 201.5c: `~` is the object's normalized name.
        assert_eq!(
            classify_apostrophe("where X is ~", Some('s')),
            Apostrophe::SelfReferencePossessive
        );
        assert_eq!(
            classify_apostrophe("an opponent", Some('s')),
            Apostrophe::WordPossessive
        );
        assert_eq!(
            classify_apostrophe("can", Some('t')),
            Apostrophe::WordPossessive
        );
        assert_eq!(
            classify_apostrophe("your opponents", Some(' ')),
            Apostrophe::WordPossessive
        );
        assert_eq!(
            classify_apostrophe("a token with ", Some('W')),
            Apostrophe::QuoteMark
        );
        assert_eq!(classify_apostrophe("~", Some(' ')), Apostrophe::QuoteMark);
        assert_eq!(classify_apostrophe("~", None), Apostrophe::QuoteMark);
    }

    /// CR 608.2c + CR 701.24a: a self-reference possessive no longer hides the
    /// ", then shuffle" boundary (Rampant Rejuvenator's dies trigger; Sisay,
    /// Weatherlight Captain's activated ability).
    #[test]
    fn self_reference_possessive_keeps_later_comma_then_boundary() {
        assert_eq!(
            clause_texts(
                "search your library for up to X basic land cards, where X is ~'s power, put them onto the battlefield, then shuffle"
            ),
            vec![
                "search your library for up to X basic land cards, where X is ~'s power, put them onto the battlefield",
                "shuffle",
            ]
        );
        assert_eq!(
            clause_texts(
                "Search your library for a legendary permanent card with mana value less than ~'s power, put that card onto the battlefield, then shuffle"
            ),
            vec![
                "Search your library for a legendary permanent card with mana value less than ~'s power, put that card onto the battlefield",
                "shuffle",
            ]
        );
    }

    /// Parity control (Boundless Realms): the same search with no `~'s` has
    /// the same two-chunk shape.
    #[test]
    fn where_x_search_without_self_possessive_splits_then_shuffle() {
        assert_eq!(
            clause_texts(
                "Search your library for up to X basic land cards, where X is the number of lands you control, put them onto the battlefield tapped, then shuffle"
            ),
            vec![
                "Search your library for up to X basic land cards, where X is the number of lands you control, put them onto the battlefield tapped",
                "shuffle",
            ]
        );
    }

    /// Building block: double quotes after `~'s` are tracked, so a period
    /// inside a granted ability's quotes does not cut a stray `"` chunk. No
    /// printed card reaches the splitter with this shape: the created-token
    /// head span keeps the printed name in the nearest printed card, Tamiyo,
    /// Compleated Sage's −7 ("Create Tamiyo's Notebook, … with "Spells you
    /// cast cost {2} less to cast" and "{T}: Draw a card.""), and Volo,
    /// Itinerant Scholar's `~'s` sits inside a double-quoted grant.
    #[test]
    fn self_reference_possessive_keeps_double_quote_tracking() {
        let chunks = clause_texts(
            "Create ~'s Notebook, a legendary colorless Book artifact token with \"Spells you cast cost {2} less to cast\" and \"{T}: Draw a card.\"",
        );
        assert_eq!(chunks.len(), 1, "one token-creation chunk: {chunks:?}");
        assert_eq!(
            chunks[0],
            "Create ~'s Notebook, a legendary colorless Book artifact token with \"Spells you cast cost {2} less to cast\" and \"{T}: Draw a card.\""
        );
    }

    /// Digital-only Alchemy (no CR entry): the draft's destination rider stays
    /// in the draft chunk on the comma path too (Arms Scavenger, Tibalt,
    /// Wicked Tormentor), while a non-rider continuation still splits (Key to
    /// the Archive).
    #[test]
    fn spellbook_draft_then_exile_rider_stays_one_chunk() {
        assert_eq!(
            clause_texts("draft a card from ~'s spellbook, then exile it"),
            vec!["draft a card from ~'s spellbook, then exile it"]
        );
        assert_eq!(
            clause_texts("draft a card from ~'s spellbook, then discard a card"),
            vec!["draft a card from ~'s spellbook", "discard a card"]
        );
    }

    /// CR 608.2c: a ", then" continuation of a source-possessive player head
    /// stays glued to that head (Soul Ransom; Pendant of Prosperity).
    #[test]
    fn source_possessive_player_head_keeps_then_continuation() {
        assert_eq!(
            clause_texts("~'s controller sacrifices it, then draws two cards"),
            vec!["~'s controller sacrifices it, then draws two cards"]
        );
        assert_eq!(
            clause_texts(
                "~'s owner draws a card, then that player may put a land card from their hand onto the battlefield"
            ),
            vec![
                "~'s owner draws a card, then that player may put a land card from their hand onto the battlefield"
            ]
        );
    }

    /// CR 608.2c: a bare "and" in the chunk that holds `~'s` stays held
    /// (Sokrates, Athenian Teacher; Lesser Werewolf).
    #[test]
    fn self_reference_possessive_holds_bare_and_in_its_chunk() {
        assert_eq!(
            clause_texts(
                "~'s controller and that player each draw half that many cards, rounded down"
            ),
            vec!["~'s controller and that player each draw half that many cards, rounded down"]
        );
        assert_eq!(
            clause_texts(
                "if ~'s power is 1 or more, it gets -1/-0 until end of turn and put a -0/-1 counter on target creature blocking or blocked by ~"
            ),
            vec![
                "if ~'s power is 1 or more, it gets -1/-0 until end of turn and put a -0/-1 counter on target creature blocking or blocked by ~"
            ]
        );
    }

    #[test]
    fn bare_and_starts_attach_clause() {
        assert!(starts_bare_and_clause(
            "attach an Equipment that was attached to ~ to that creature"
        ));
    }

    #[test]
    fn control_continuation_splits_when_its_head_carries_the_subject() {
        let chunks = split_subject_elided_control_continuations(
            split_clause_sequence("that player untaps Karona and gains control of it."),
            // allow-noncombinator: test stub classifier, not parser dispatch.
            |head| head == "that player untaps Karona",
        );
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].text, "that player untaps Karona");
        assert_eq!(chunks[0].boundary_after, Some(ClauseBoundary::Comma));
        assert_eq!(chunks[1].text, "gains control of it");
        assert_eq!(chunks[1].boundary_after, Some(ClauseBoundary::Sentence));
    }

    #[test]
    fn control_continuation_stays_whole_when_its_head_carries_no_subject() {
        let chunks = split_subject_elided_control_continuations(
            split_clause_sequence("that player untaps Karona and gains control of it."),
            |_| false,
        );
        assert_eq!(chunks.len(), 1);
        assert_eq!(
            chunks[0].text,
            "that player untaps Karona and gains control of it"
        );
        assert_eq!(chunks[0].boundary_after, Some(ClauseBoundary::Sentence));
    }

    #[test]
    fn bare_and_starts_source_and_equipment_attachment_anaphors_but_not_other_attachment_forms() {
        for clause in [
            "attach ~ to it",
            "attach this Equipment to it",
            "attach that Equipment to it",
        ] {
            assert!(starts_bare_and_clause(clause), "must split: {clause}");
        }
        for clause in [
            "attach this Aura to it",
            "attach that Aura to it",
            "attach this Fortification to it",
            "attach that Fortification to it",
            "attach Fractal Harness to it",
        ] {
            assert!(
                !starts_bare_and_clause(clause),
                "must preserve specialized/non-Equipment route: {clause}"
            );
        }
    }

    #[test]
    fn bare_and_splits_zack_fair_counter_move_and_attach() {
        let chunks = clause_texts(
            "put ~'s counters on that creature and attach an Equipment that was attached to ~ to that creature",
        );
        assert_eq!(
            chunks,
            vec![
                "put ~'s counters on that creature",
                "attach an Equipment that was attached to ~ to that creature",
            ]
        );
    }

    #[test]
    fn bare_and_splits_draw_and_add_mana() {
        let chunks = clause_texts("draw that many cards and add that much {R}");
        assert_eq!(chunks, vec!["draw that many cards", "add that much {R}"]);
    }

    #[test]
    fn bare_and_splits_destroy_and_gain() {
        let chunks = clause_texts("destroy target creature and gain 3 life");
        assert_eq!(chunks, vec!["destroy target creature", "gain 3 life"]);
    }

    #[test]
    fn bare_and_splits_create_token_and_manifest() {
        let chunks = clause_texts(
            "create a Treasure token and manifest the top card of that player's library",
        );
        assert_eq!(
            chunks,
            vec![
                "create a Treasure token",
                "manifest the top card of that player's library"
            ]
        );
    }

    #[test]
    fn sentence_split_handles_plural_possessive_apostrophe() {
        let chunks = clause_texts(
            "return target artifacts to their owners' hands. you may cast a spell from your hand",
        );
        assert_eq!(
            chunks,
            vec![
                "return target artifacts to their owners' hands",
                "you may cast a spell from your hand"
            ]
        );
    }

    /// CR 701.27 + CR 701.28: "transform"/"convert" must split as clause-starts.
    /// Primal Amulet class: "remove those counters and transform it" reaches
    /// the dispatcher as two independent clauses so each parses cleanly.
    #[test]
    fn bare_and_splits_remove_and_transform() {
        let chunks = clause_texts("remove those counters and transform it");
        assert_eq!(chunks, vec!["remove those counters", "transform it"]);
    }

    #[test]
    fn bare_and_splits_remove_and_convert() {
        let chunks = clause_texts("remove all of them and convert this creature");
        assert_eq!(chunks, vec!["remove all of them", "convert this creature"]);
    }

    // --- Bare " and " splitting: negative cases (must NOT split) ---

    #[test]
    fn bare_and_preserves_chosen_rest_choice_partition() {
        let chunks =
            clause_texts("Put the chosen cards into your graveyard and the rest into your hand.");
        assert_eq!(
            chunks,
            vec!["Put the chosen cards into your graveyard and the rest into your hand"]
        );
    }

    #[test]
    fn bare_and_preserves_shuffle_chosen_rest_choice_partition() {
        let chunks = clause_texts(
            "Shuffle the chosen cards into your library and put the rest into your hand.",
        );
        assert_eq!(
            chunks,
            vec!["Shuffle the chosen cards into your library and put the rest into your hand"]
        );
    }

    #[test]
    fn bare_and_does_not_split_creature_and_all_other() {
        // Bile Blight: "target creature and all other creatures with the same name"
        let chunks = clause_texts("target creature and all other creatures with the same name");
        assert_eq!(
            chunks,
            vec!["target creature and all other creatures with the same name"]
        );
    }

    #[test]
    fn bare_and_does_not_split_each_opponent_and_each_creature() {
        // Goblin Chainwhirler: "each opponent and each creature and planeswalker they control"
        let chunks = clause_texts("each opponent and each creature and planeswalker they control");
        assert_eq!(
            chunks,
            vec!["each opponent and each creature and planeswalker they control"]
        );
    }

    #[test]
    fn bare_and_does_not_split_it_and_each_other() {
        let chunks = clause_texts("exile it and each other creature");
        assert_eq!(chunks, vec!["exile it and each other creature"]);
    }

    #[test]
    fn bare_and_does_not_split_targeted_put_counter_continuation() {
        let chunks =
            clause_texts("tap target creature an opponent controls and put a stun counter on it");
        assert_eq!(
            chunks,
            vec!["tap target creature an opponent controls and put a stun counter on it"]
        );
    }

    #[test]
    fn bare_and_does_not_split_power_and_toughness() {
        let chunks = clause_texts("power and toughness each equal to the number of cards");
        assert_eq!(
            chunks,
            vec!["power and toughness each equal to the number of cards"]
        );
    }

    /// CR 613.1d + CR 613.4b: Vedalken Humiliator — "lose all abilities and
    /// have base power and toughness 1/1 until end of turn" must stay as one
    /// chunk so `parse_continuous_modifications` produces a single GenericEffect
    /// with both RemoveAllAbilities and SetPower/SetToughness modifications on
    /// the same affected filter (opponents' creatures).
    #[test]
    fn bare_and_does_not_split_lose_abilities_and_have_base_pt() {
        let chunks = clause_texts(
            "creatures your opponents control lose all abilities and have base power and toughness 1/1 until end of turn",
        );
        assert_eq!(
            chunks,
            vec![
                "creatures your opponents control lose all abilities and have base power and toughness 1/1 until end of turn"
            ]
        );
    }

    /// CR 509.1b + CR 613.4b: Atomic Microsizer — "has" must suppress the bare-and
    /// split the same way "have" does when it introduces a base P/T conjunct.
    #[test]
    fn bare_and_does_not_split_cant_be_blocked_and_has_base_pt() {
        let chunks = clause_texts(
            "That creature can't be blocked this turn and has base power and toughness 1/1 until end of turn",
        );
        assert_eq!(
            chunks,
            vec![
                "That creature can't be blocked this turn and has base power and toughness 1/1 until end of turn"
            ]
        );
    }

    /// CR 613.1d + CR 613.4b: Curious Colossus — a comma-separated chain with
    /// additive type change and trailing "and has base power and toughness N/N"
    /// must stay one continuous-modification clause so the target/affected
    /// subject applies to every layer-4/6/7b modification.
    #[test]
    fn comma_and_does_not_split_type_change_and_has_base_pt() {
        let chunks = clause_texts(
            "each creature target opponent controls loses all abilities, becomes a Coward in addition to its other types, and has base power and toughness 1/1",
        );
        assert_eq!(
            chunks,
            vec![
                "each creature target opponent controls loses all abilities, becomes a Coward in addition to its other types, and has base power and toughness 1/1"
            ]
        );
    }

    /// CR 613.4b: the no-"and" sibling form ", has base power and toughness N/N"
    /// (the middle conjunct of e.g. "becomes a Spirit, has base power and
    /// toughness 1/1, and gains ...") must also stay attached — the bare-"and"
    /// guard above only covers the trailing ", and has ..." form.
    #[test]
    fn comma_no_and_does_not_split_has_base_pt() {
        let chunks =
            clause_texts("target creature loses all abilities, has base power and toughness 2/2");
        assert_eq!(
            chunks,
            vec!["target creature loses all abilities, has base power and toughness 2/2"]
        );
    }

    #[test]
    fn bare_and_does_not_split_you_and_target_opponent() {
        let chunks = clause_texts("you and target opponent each draw a card");
        assert_eq!(chunks, vec!["you and target opponent each draw a card"]);
    }

    // --- Comma-based splitting still works ---

    #[test]
    fn comma_then_clause_still_splits() {
        let chunks = clause_texts("draw a card, then discard a card");
        assert_eq!(chunks, vec!["draw a card", "discard a card"]);
    }

    #[test]
    fn comma_then_you_control_subject_predicate_splits() {
        let chunks = clause_texts(
            "create a 2/2 colorless Robot artifact creature token, then creatures you control get +1/+0 and gain haste until end of turn",
        );
        assert_eq!(
            chunks,
            vec![
                "create a 2/2 colorless Robot artifact creature token",
                "creatures you control get +1/+0 and gain haste until end of turn",
            ]
        );
    }

    #[test]
    fn static_modifier_conjunct_does_not_split() {
        let chunks =
            clause_texts("creatures you control get +1/+0 and gain haste until end of turn");
        assert_eq!(
            chunks,
            vec!["creatures you control get +1/+0 and gain haste until end of turn"]
        );
    }

    #[test]
    fn comma_then_its_controller_clause_splits() {
        let chunks = clause_texts(
            "exile the chosen creature, then its controller gains life equal to its mana value",
        );
        assert_eq!(
            chunks,
            vec![
                "exile the chosen creature",
                "its controller gains life equal to its mana value"
            ]
        );
    }

    #[test]
    fn comma_keyword_list_does_not_split_double_strike() {
        let chunks = clause_texts(
            "creatures you control gain flying, vigilance, and double strike until end of turn",
        );
        assert_eq!(
            chunks,
            vec![
                "creatures you control gain flying, vigilance, and double strike until end of turn"
            ]
        );
    }

    #[test]
    fn comma_keyword_list_does_not_split_double_team() {
        let chunks = clause_texts("creatures you control gain flying, and double team");
        assert_eq!(
            chunks,
            vec!["creatures you control gain flying, and double team"]
        );
    }

    #[test]
    fn sentence_boundary_still_splits() {
        let chunks = clause_texts("draw a card. Create a token");
        assert_eq!(chunks, vec!["draw a card", "Create a token"]);
    }

    #[test]
    fn earthbender_search_stays_together() {
        // The full effect text after stripping the trigger condition.
        // Period after "earthbend 2" should split into two sentences,
        // and the search clause must stay with "put it onto the battlefield tapped".
        // "then shuffle" correctly splits into its own clause.
        let chunks = clause_texts(
            "earthbend 2. Then search your library for a basic land card, put it onto the battlefield tapped, then shuffle",
        );
        assert_eq!(
            chunks,
            vec![
                "earthbend 2",
                "Then search your library for a basic land card, put it onto the battlefield tapped",
                "shuffle",
            ]
        );
    }

    #[test]
    fn bare_shuffle_at_end_of_sentence_splits() {
        let chunks = clause_texts("draw a card, then shuffle.");
        assert_eq!(chunks, vec!["draw a card", "shuffle"]);
    }

    #[test]
    fn intransitive_verbs_match_without_trailing_space() {
        // Intransitive verbs can appear bare at end-of-sentence (", then shuffle.")
        // They MUST match in starts_clause_text without a trailing space.
        let intransitive = ["shuffle", "explore", "investigate", "proliferate"];
        for verb in intransitive {
            assert!(
                starts_clause_text(verb),
                "Intransitive verb '{}' must match in starts_clause_text \
                 without trailing space — otherwise ', then {}.' fails to split",
                verb,
                verb,
            );
        }
    }

    #[test]
    fn conjugated_verb_splits_after_then() {
        // CR 608.2c: Third-person verb forms after ", then" must split.
        // "Each player discards their hand, then draws seven cards."
        let chunks = clause_texts("discards their hand, then draws seven cards");
        assert_eq!(chunks, vec!["discards their hand", "draws seven cards"]);
    }

    #[test]
    fn any_number_of_target_players_each_splits_after_then() {
        // #4783 Singularity Rupture: "Destroy all creatures, then any number of
        // target players each mill half their library, rounded down." The
        // subject-led "any number of target players each …" tail lowers to a
        // per-player Mill, so it must split off as its own clause after ", then"
        // rather than being dropped.
        let chunks = clause_texts(
            "destroy all creatures, then any number of target players each mill half their library, rounded down",
        );
        assert_eq!(
            chunks,
            vec![
                "destroy all creatures",
                "any number of target players each mill half their library, rounded down",
            ]
        );
    }

    #[test]
    fn starts_target_players_subject_clause_recognizes_distributive() {
        assert!(starts_target_players_subject_clause(
            "any number of target players each mill half their library"
        ));
        assert!(starts_target_players_subject_clause(
            "any number of target players mill two cards"
        ));
        // Not a player-subject distributive clause.
        assert!(!starts_target_players_subject_clause("draw a card"));
        assert!(!starts_target_players_subject_clause(
            "any number of target creatures"
        ));
    }

    #[test]
    fn conjugated_verb_puts_splits_after_then() {
        // "then puts that card on the bottom" should split
        let chunks = clause_texts("reveals the top card, then puts that card on the bottom");
        assert_eq!(
            chunks,
            vec!["reveals the top card", "puts that card on the bottom"]
        );
    }

    #[test]
    fn conjugated_verb_sacrifices_splits_after_then() {
        let chunks = clause_texts("creates a token, then sacrifices a creature");
        assert_eq!(chunks, vec!["creates a token", "sacrifices a creature"]);
    }

    #[test]
    fn comma_conjugated_player_predicates_split() {
        let chunks = clause_texts(
            "target opponent sacrifices a creature, discards a card, and loses 3 life",
        );
        assert_eq!(
            chunks,
            vec![
                "target opponent sacrifices a creature",
                "discards a card",
                "and loses 3 life"
            ]
        );
    }

    #[test]
    fn possessive_its_does_not_trigger_deconjugation() {
        // Bare "its" must NOT be deconjugated — it is a possessive pronoun.
        assert!(!starts_clause_text_or_conjugated("its power increases"));
        assert!(starts_clause_text_or_conjugated(
            "its controller gains life"
        ));
    }

    #[test]
    fn for_as_long_as_prefix_does_not_split_on_comma() {
        // CR 611.2b: "For as long as [condition], [effect]" must not split
        // at the internal comma separating the condition from the effect body.
        let chunks = split_clause_sequence(
            "For as long as this creature remains tapped, gain control of target creature",
        );
        assert_eq!(
            chunks.len(),
            1,
            "expected 1 chunk (unsplit), got {}: {:?}",
            chunks.len(),
            chunks.iter().map(|c| &c.text).collect::<Vec<_>>()
        );
    }

    // CR 601.2h: two independently mana-gated conjuncts split at
    // ", and" whatever the subject/verb of each half; a single gated clause with
    // an ungated ", and" conjunct is left alone.
    #[test]
    fn mana_spent_conjuncts_split_at_comma_and() {
        for (left, right) in [
            (
                "Creatures you control get +1/+0 until end of turn if {R} was spent to cast this spell",
                "and creatures your opponents control lose flying until end of turn if {G} was spent to cast this spell",
            ),
            (
                "Draw a card if {U} was spent to cast this spell",
                "and target player gains 2 life if {W} was spent to cast this spell",
            ),
        ] {
            let chunks = clause_texts(&format!("{left}, {right}"));
            assert_eq!(chunks, vec![left.to_string(), right.to_string()]);
        }
    }

    // CR 120.2b + CR 601.2h: a no-comma " and " between two mana-gated damage
    // conjuncts restores the elided "<source> deals" head on the second half.
    #[test]
    fn mana_spent_damage_conjunct_restores_elided_head() {
        let chunks = clause_texts(
            "~ deals 3 damage to each creature without flying if {R} was spent to cast this spell and 2 damage to each creature with flying if {G} was spent to cast this spell",
        );
        assert_eq!(
            chunks,
            vec![
                "~ deals 3 damage to each creature without flying if {R} was spent to cast this spell",
                "~ deals 2 damage to each creature with flying if {G} was spent to cast this spell",
            ]
        );
    }

    // CR 119.3 + CR 601.2h: the elided "<subject> <verb>" head is restored for a
    // gain-life conjunct too, not only for "deals".
    #[test]
    fn mana_spent_life_conjunct_restores_elided_head() {
        for (verb, first, second) in [
            ("gain", "You gain 2 life", "5 life"),
            ("lose", "You lose 2 life", "5 life"),
        ] {
            let chunks = clause_texts(&format!(
                "{first} if {{R}} was spent to cast this spell and {second} if {{G}} was spent to cast this spell"
            ));
            assert_eq!(
                chunks,
                vec![
                    format!("{first} if {{R}} was spent to cast this spell"),
                    format!("You {verb} {second} if {{G}} was spent to cast this spell"),
                ]
            );
        }
    }

    // CR 601.2h: a "was spent to cast" in a LATER sentence does not gate this
    // sentence's conjunct. Each negative is paired with the positive whose only
    // difference is that the conjunct carries its own gate.
    #[test]
    fn mana_spent_split_stops_at_sentence_boundary() {
        let later_sentence = "Draw a card if {G} was spent to cast this spell";
        // Comma-and conjunct (subject-led second half).
        let ungated = clause_texts(&format!(
            "Creatures you control get +1/+0 until end of turn if {{R}} was spent to cast this spell, and creatures you control gain haste until end of turn. {later_sentence}"
        ));
        assert_eq!(ungated.len(), 2, "{ungated:?}");
        let gated = clause_texts(&format!(
            "Creatures you control get +1/+0 until end of turn if {{R}} was spent to cast this spell, and creatures you control gain haste until end of turn if {{U}} was spent to cast this spell. {later_sentence}"
        ));
        assert_eq!(gated.len(), 3, "{gated:?}");
        // Elided-head conjunct.
        let ungated = clause_texts(&format!(
            "You gain 2 life if {{R}} was spent to cast this spell and 3 life. {later_sentence}"
        ));
        assert_eq!(ungated.len(), 2, "{ungated:?}");
        let gated = clause_texts(&format!(
            "You gain 2 life if {{R}} was spent to cast this spell and 3 life if {{U}} was spent to cast this spell. {later_sentence}"
        ));
        assert_eq!(gated.len(), 3, "{gated:?}");
    }

    #[test]
    fn mana_spent_condition_without_second_condition_does_not_force_split() {
        let chunks = clause_texts(
            "Creatures you control get +1/+0 until end of turn if {R} was spent to cast this spell, and creatures you control gain haste until end of turn",
        );
        assert_eq!(chunks.len(), 1);
    }

    // --- Bare " and " splitting: damage clause patterns ---

    #[test]
    fn bare_and_splits_sacrifice_and_it_deals_damage() {
        // Mogg Bombers: "sacrifice ~ and it deals 3 damage to target player"
        let chunks =
            clause_texts("sacrifice ~ and it deals 3 damage to target player or planeswalker");
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0], "sacrifice ~");
        assert!(chunks[1].starts_with("it deals 3 damage"));
    }

    #[test]
    fn bare_and_splits_sacrifice_and_open_attraction() {
        let chunks = clause_texts("sacrifice this Attraction and open an Attraction");
        assert_eq!(
            chunks,
            vec!["sacrifice this Attraction", "open an Attraction"]
        );
    }

    #[test]
    fn bare_and_splits_sacrifice_and_returns() {
        let chunks =
            clause_texts("that player simultaneously sacrifices the artifact and returns it");
        assert_eq!(
            chunks,
            vec![
                "that player simultaneously sacrifices the artifact",
                "returns it"
            ]
        );
    }

    #[test]
    fn bare_and_splits_search_and_cast() {
        let chunks = clause_texts(
            "search your library for an instant card with mana value 4 or less and cast that card without paying its mana cost",
        );
        assert_eq!(
            chunks,
            vec![
                "search your library for an instant card with mana value 4 or less",
                "cast that card without paying its mana cost"
            ]
        );
    }

    #[test]
    fn bare_and_splits_search_and_cloak() {
        let chunks = clause_texts("search your library for a nonland card and cloak it");
        assert_eq!(
            chunks,
            vec!["search your library for a nonland card", "cloak it"]
        );
    }

    #[test]
    fn bare_and_splits_gain_life_and_card_deals_damage() {
        // Axelrod Gunnarson: "you gain 1 life and ~ deals 1 damage to target player"
        let chunks =
            clause_texts("you gain 1 life and ~ deals 1 damage to target player or planeswalker");
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0], "you gain 1 life");
        assert!(chunks[1].starts_with("~ deals 1 damage"));
    }

    #[test]
    fn from_among_sacrifice_rest_splits_for_absorption() {
        let chunks = clause_texts(
            "each player chooses an artifact, a creature, an enchantment, and a planeswalker from among the nonland permanents they control, then sacrifices the rest.",
        );
        assert_eq!(chunks.len(), 2);
        assert_eq!(
            chunks[1], "sacrifices the rest",
            "sacrifice-rest continuation must be a separate chunk"
        );
    }

    #[test]
    fn choose_and_sacrifice_rest_followup_accepts_then_and_period() {
        let effect = Effect::ChooseAndSacrificeRest {
            categories: vec![crate::types::card_type::CoreType::Artifact],
            chooser_scope: crate::types::ability::CategoryChooserScope::EachPlayerSelf,
            choose_filter: TargetFilter::Typed(TypedFilter::permanent()),
            sacrifice_filter: TargetFilter::Typed(TypedFilter::permanent()),
            total_power_cap: None,
            keeper_constraint: None,
            keeper_counter: None,
        };
        assert_eq!(
            parse_followup_continuation_ast(
                "then sacrifices the rest.",
                &effect,
                &mut ParseContext::default(),
            ),
            Some(ContinuationAst::ChooseAndSacrificeRestFilter {
                sacrifice_filter: None,
            })
        );
    }

    /// CR 701.15b: plural "the tokens are goaded" after CreateToken.
    #[test]
    fn tokens_goaded_continuation_after_create_token() {
        let token_effect = Effect::Token {
            name: "Warrior".to_string(),
            power: PtValue::Fixed(1),
            toughness: PtValue::Fixed(1),
            types: vec!["Creature".to_string()],
            colors: vec![crate::types::mana::ManaColor::White],
            keywords: vec![],
            tapped: true,
            count: QuantityExpr::Fixed { value: 3 },
            owner: TargetFilter::Controller,
            attach_to: None,
            enters_attacking: false,
            attack_destination: crate::types::ability::TokenAttackDestination::ControllerChooses,
            enters_blocking: None,
            supertypes: vec![],
            static_abilities: vec![],
            enter_with_counters: vec![],
            additional_members: Vec::new(),
        };
        assert_eq!(
            parse_followup_continuation_ast(
                "the tokens are goaded for the rest of the game",
                &token_effect,
                &mut ParseContext::default(),
            ),
            Some(ContinuationAst::GoadLastCreated {
                duration: Some(Duration::Permanent),
            })
        );
    }

    /// CR 701.15b + CR 611.2b: Saga-scoped goad persists while the Saga
    /// remains — the presence-bound state reading, so a phase-out of the Saga
    /// ends it (CR 702.26f).
    #[test]
    fn tokens_goaded_continuation_after_create_token_while_host_on_battlefield() {
        let token_effect = Effect::Token {
            name: "Warrior".to_string(),
            power: PtValue::Fixed(1),
            toughness: PtValue::Fixed(1),
            types: vec!["Creature".to_string()],
            colors: vec![crate::types::mana::ManaColor::White],
            keywords: vec![],
            tapped: true,
            count: QuantityExpr::Fixed { value: 3 },
            owner: TargetFilter::Controller,
            attach_to: None,
            enters_attacking: false,
            attack_destination: crate::types::ability::TokenAttackDestination::ControllerChooses,
            enters_blocking: None,
            supertypes: vec![],
            static_abilities: vec![],
            enter_with_counters: vec![],
            additional_members: Vec::new(),
        };
        assert_eq!(
            parse_followup_continuation_ast(
                "the tokens are goaded for as long as this Saga remains on the battlefield",
                &token_effect,
                &mut ParseContext::default(),
            ),
            Some(ContinuationAst::GoadLastCreated {
                duration: Some(Duration::WhileHostOnBattlefield),
            })
        );
    }

    /// CR 701.15b: singular form must still recognize (Nettling Nuisance class).
    #[test]
    fn token_goaded_continuation_after_create_token() {
        let token_effect = Effect::Token {
            name: "Goblin".to_string(),
            power: PtValue::Fixed(1),
            toughness: PtValue::Fixed(1),
            types: vec!["Creature".to_string()],
            colors: vec![crate::types::mana::ManaColor::Red],
            keywords: vec![],
            tapped: false,
            count: QuantityExpr::Fixed { value: 1 },
            owner: TargetFilter::Controller,
            attach_to: None,
            enters_attacking: false,
            attack_destination: crate::types::ability::TokenAttackDestination::ControllerChooses,
            enters_blocking: None,
            supertypes: vec![],
            static_abilities: vec![],
            enter_with_counters: vec![],
            additional_members: Vec::new(),
        };
        assert_eq!(
            parse_followup_continuation_ast(
                "the token is goaded for the rest of the game",
                &token_effect,
                &mut ParseContext::default(),
            ),
            Some(ContinuationAst::GoadLastCreated {
                duration: Some(Duration::Permanent),
            })
        );
    }

    /// CR 701.15b: absorbed continuation grants permanent goad on LastCreated.
    #[test]
    fn create_tokens_then_goad_chain_has_no_effect_the_gap() {
        use super::super::parse_effect_chain;

        let def = parse_effect_chain(
            "each player creates three tapped 1/1 white Warrior creature tokens. the tokens are goaded for the rest of the game",
            AbilityKind::Spell,
        );
        let sub = def.sub_ability.as_ref().expect("goad sub_ability");
        match sub.effect.as_ref() {
            Effect::GenericEffect {
                static_abilities,
                duration,
                target,
                end_cost: _,
            } => {
                assert_eq!(*target, Some(TargetFilter::LastCreated));
                assert_eq!(*duration, Some(Duration::Permanent));
                assert!(static_abilities[0].modifications.iter().any(|m| matches!(
                    m,
                    ContinuousModification::AddStaticMode {
                        mode: StaticMode::Goaded
                    }
                )));
            }
            Effect::Unimplemented { name, .. } => {
                panic!("expected GenericEffect goad sub, got Unimplemented({name})")
            }
            other => panic!("expected GenericEffect goad sub, got {other:?}"),
        }
    }

    /// CR 701.15b + CR 611.2b: The War Games class keeps the Saga-scoped duration.
    #[test]
    fn create_tokens_then_saga_scoped_goad_chain_has_host_duration() {
        use super::super::parse_effect_chain;

        let def = parse_effect_chain(
            "each player creates three tapped 1/1 white Warrior creature tokens. the tokens are goaded for as long as this Saga remains on the battlefield",
            AbilityKind::Spell,
        );
        let sub = def.sub_ability.as_ref().expect("goad sub_ability");
        match sub.effect.as_ref() {
            Effect::GenericEffect {
                static_abilities,
                duration,
                target,
                end_cost: _,
            } => {
                assert_eq!(*target, Some(TargetFilter::LastCreated));
                assert_eq!(*duration, Some(Duration::WhileHostOnBattlefield));
                assert!(static_abilities[0].modifications.iter().any(|m| matches!(
                    m,
                    ContinuousModification::AddStaticMode {
                        mode: StaticMode::Goaded
                    }
                )));
            }
            other => panic!("expected GenericEffect goad sub, got {other:?}"),
        }
    }

    #[test]
    fn bare_and_splits_gain_life_and_get_energy() {
        let chunks = clause_texts("you gain 1 life and get {E} (an energy counter)");
        assert_eq!(
            chunks,
            vec!["you gain 1 life", "get {E} (an energy counter)"]
        );
    }

    #[test]
    fn bare_and_splits_that_creature_deals_damage() {
        // Form of the Dinosaur: "and that creature deals damage equal to its power to you"
        let chunks = clause_texts("~ deals 15 damage to target creature and that creature deals damage equal to its power to you");
        assert_eq!(chunks.len(), 2);
    }

    #[test]
    fn starts_with_damage_clause_positive() {
        assert!(starts_with_damage_clause("it deals 3 damage"));
        assert!(starts_with_damage_clause("this creature deals 1 damage"));
        assert!(starts_with_damage_clause("that creature deals damage"));
        assert!(starts_with_damage_clause("deals 5 damage"));
        assert!(starts_with_damage_clause("~ deals 2 damage"));
        assert!(starts_with_damage_clause("this enchantment deals 4 damage"));
    }

    #[test]
    fn starts_with_damage_clause_negative() {
        assert!(!starts_with_damage_clause("it and each other creature"));
        assert!(!starts_with_damage_clause("all creatures deal"));
        assert!(!starts_with_damage_clause("each player deals"));
        assert!(!starts_with_damage_clause("you lose 3 life"));
    }

    // --- CR 707.10c: copy-retarget clause recognition ---

    /// CR 707.10c: Bare ` and ` (no comma) inside an `if` clause must still split.
    /// Chain of Vapor's printed sentence: the retarget grant reaches followup
    /// absorption as its own chunk.
    #[test]
    fn if_clause_bare_and_copy_retarget_splits() {
        let text =
            "If the player does, they may copy this spell and may choose a new target for that copy";
        let chunks = clause_texts(text);
        assert_eq!(
            chunks,
            vec![
                "If the player does, they may copy this spell",
                "may choose a new target for that copy"
            ]
        );
    }

    /// CR 705 + CR 608.2c: a coin-flip branch head holds its whole sentence —
    /// the retarget conjunct stays inside the win branch for the fold to
    /// consume (no printed flip card uses this bare form; Krark's real comma
    /// form is pinned by krark_coin_flip_win_branch_stays_single_chunk).
    #[test]
    fn if_clause_bare_and_copy_retarget_stays_whole() {
        let text = "if you win the flip, copy that spell and may choose new targets for the copy";
        let chunks = clause_texts(text);
        assert_eq!(
            chunks,
            vec!["if you win the flip, copy that spell and may choose new targets for the copy"]
        );
    }

    /// CR 705.2 + CR 608.2c: an inline coin-flip outcome owns its whole sentence,
    /// so a bare " and " inside the outcome body never splits it (printed ability
    /// bodies, cost stripped).
    #[test]
    fn coin_flip_outcome_sentence_stays_one_chunk() {
        let frenetic_sliver = clause_texts(
            "If this permanent is on the battlefield, flip a coin. If you win the flip, exile \
             this permanent and return it to the battlefield under its owner's control at the \
             beginning of the next end step. If you lose the flip, sacrifice it.",
        );
        assert_eq!(
            frenetic_sliver.len(),
            3,
            "Frenetic Sliver: the gated flip and its two outcomes, got {frenetic_sliver:?}"
        );
        assert_eq!(
            frenetic_sliver[1],
            "If you win the flip, exile this permanent and return it to the battlefield under \
             its owner's control at the beginning of the next end step"
        );

        let goblin_archaeologist = clause_texts(
            "Flip a coin. If you win the flip, destroy target artifact and untap this creature. \
             If you lose the flip, sacrifice this creature.",
        );
        assert_eq!(
            goblin_archaeologist.len(),
            3,
            "Goblin Archaeologist: the flip and its two outcomes, got {goblin_archaeologist:?}"
        );
        assert_eq!(
            goblin_archaeologist[1],
            "If you win the flip, destroy target artifact and untap this creature"
        );

        let sorcerers_strongbox = clause_texts(
            "Flip a coin. If you win the flip, sacrifice this artifact and draw three cards.",
        );
        assert_eq!(
            sorcerers_strongbox.len(),
            2,
            "Sorcerer's Strongbox: the flip and its won outcome, got {sorcerers_strongbox:?}"
        );
        assert_eq!(
            sorcerers_strongbox[1],
            "If you win the flip, sacrifice this artifact and draw three cards"
        );
    }

    /// CR 608.2c: "this process" names the whole ability (Crooked Scales), so the
    /// terminal "repeat this process" directive still splits off a coin-flip
    /// outcome and stays a chain-level chunk.
    #[test]
    fn coin_flip_outcome_keeps_terminal_repeat_directive_at_chain_level() {
        let chunks = clause_texts(
            "Flip a coin. If you win the flip, destroy target creature an opponent controls. If \
             you lose the flip, destroy target creature you control unless you pay {3} and \
             repeat this process.",
        );
        assert_eq!(chunks.len(), 4, "got {chunks:?}");
        // Reach guard: the lose chunk opens with a coin-flip outcome head, so the
        // outcome guard saw it and the directive exclusion is what split it.
        let lose_lower = chunks[2].to_ascii_lowercase();
        let (body, result) = super::super::conditions::parse_coin_flip_branch_head(&lose_lower)
            .expect("the lose chunk opens with its outcome head");
        assert_eq!(result, crate::types::ability::CoinFlipResult::Lost);
        assert_eq!(
            body,
            "destroy target creature you control unless you pay {3}"
        );
        assert_eq!(chunks[3], "repeat this process");
    }

    /// CR 705 + CR 707.10c: Krark, the Thumbless — coin-flip win branch must not
    /// bare-`and` split off the copy-retarget grant.
    #[test]
    fn krark_coin_flip_win_branch_stays_single_chunk() {
        let text = "flip a coin. If you lose the flip, return that spell to its owner's hand. \
            If you win the flip, copy that spell, and you may choose new targets for the copy.";
        let chunks = clause_texts(text);
        assert_eq!(
            chunks.len(),
            3,
            "expected three sentence chunks, got {chunks:?}"
        );
        assert!(
            nom_primitives::scan_contains(&chunks[2].to_ascii_lowercase(), "choose new targets "),
            "win chunk must include retarget clause: {:?}",
            chunks[2]
        );
    }

    #[test]
    fn recognize_copy_retarget_clause_variants() {
        // Fork / Twincast — "You may choose new targets for the copy/copies."
        assert!(recognize_copy_retarget_clause(
            "you may choose new targets for the copy."
        ));
        assert!(recognize_copy_retarget_clause(
            "you may choose new targets for the copies"
        ));
        // The Chain cycle — "[and] may choose a new target for that copy"
        // (no "you" subject after clause-splitting; singular; "that copy").
        assert!(recognize_copy_retarget_clause(
            "may choose a new target for that copy"
        ));
        assert!(recognize_copy_retarget_clause(
            "you may choose a new target for that copy."
        ));
        // Negatives.
        assert!(recognize_copy_retarget_clause(
            "and you may choose new targets for the copy"
        ));
        assert!(!recognize_copy_retarget_clause("copy that spell"));
        assert!(!recognize_copy_retarget_clause(
            "may choose a new target for the creature"
        ));

        // CR 707.10c + CR 608.2c: the grant printed as the consequent of an
        // affirmative `If` continuation rather than as its own sentence (Spider-Verse's
        // "you may copy it. If you do, you may choose new targets for the copy.").
        // The gate is redundant on an already-optional copy — no copy, nothing to
        // retarget — so it folds into the same continuation.
        assert!(recognize_copy_retarget_clause(
            "if you do, you may choose new targets for the copy."
        ));
        // CR 603.12: literal `When` creates a reflexive trigger and cannot be
        // folded into an inline copy-retarget permission.
        assert!(!recognize_copy_retarget_clause(
            "when you do, you may choose new targets for the copies"
        ));
        assert_eq!(
            copy_retarget_clause_all_copies("if you do, you may choose new targets for the copies"),
            Some(true),
            "the gate must not disturb the plurality axis"
        );

        // A NEGATED reflexive gate must NOT be folded away. "if you don't" gates a
        // branch that runs precisely when the antecedent did NOT happen, so swallowing
        // it into an unconditional retarget permission would invert the clause. Only
        // the affirmative half of the connector set is accepted.
        assert!(!recognize_copy_retarget_clause(
            "if you don't, you may choose new targets for the copy"
        ));
        assert!(!recognize_copy_retarget_clause(
            "if they don't, you may choose new targets for the copy"
        ));
    }

    #[test]
    fn copy_retarget_followup_recognized_after_copy_spell() {
        let copy = Effect::CopySpell {
            target: TargetFilter::SelfRef,
            retarget: CopyRetargetPermission::KeepOriginalTargets,
            copier: None,
            additional_modifications: Vec::new(),
            starting_loyalty_from_casualty_sacrifice: false,
        };
        let result = parse_followup_continuation_ast(
            "may choose a new target for that copy",
            &copy,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::CopyMayRetarget { all_copies: false })
        );
    }

    /// CR 707.10c: `set_copy_retarget_in_ability` must descend the sub-ability
    /// chain — the Chain cycle nests the optional `CopySpell` under its parent.
    #[test]
    fn set_copy_retarget_descends_into_sub_ability() {
        let mut def = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Discard {
                count: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Player,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                unless_filter: None,
                filter: None,
                min_count: 0,
            },
        );
        def.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::CopySpell {
                target: TargetFilter::SelfRef,
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
        )));

        assert!(set_copy_retarget_in_ability(
            &mut def,
            &CopyRetargetPermission::MayChooseNewTargets,
            false
        ));
        let sub = def.sub_ability.as_ref().unwrap();
        assert!(matches!(
            *sub.effect,
            Effect::CopySpell {
                retarget: CopyRetargetPermission::MayChooseNewTargets,
                ..
            }
        ));
    }

    // --- parse_followup_continuation_ast: PutRest destination parsing ---

    fn make_dig_effect() -> Effect {
        Effect::Dig {
            player: TargetFilter::Controller,
            count: QuantityExpr::Fixed { value: 3 },
            destination: None,
            keep_count: None,
            keep_count_expr: None,
            up_to: false,
            filter: TargetFilter::Any,
            rest_destination: None,
            rest_remainder: crate::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: crate::types::ability::DigRestOrder::Preserve,
            reveal: false,
            enter_tapped: false,
            enters_attacking: false,
            source: DigSource::Library,
            enter_with_counters: vec![],
            second_keep: None,
            constraint: None,
        }
    }

    /// CR 608.2d + CR 107.1c: only an "or less" budget on an up-to keep of a
    /// literal count above zero is enforceable (the empty set is always legal);
    /// every other budgeted keep shape is refused, and a keep without a budget
    /// is never refused.
    #[test]
    fn budgeted_keep_shape_predicate_covers_its_input_range() {
        let total = |comparator: Comparator| ChooseFromZoneConstraint::TotalManaValue {
            comparator,
            value: 4,
        };

        for (label, constraint, up_to, keep) in [
            ("no budget", None, true, Some(2)),
            ("LE up to two", Some(total(Comparator::LE)), true, Some(2)),
            (
                "LE any number",
                Some(total(Comparator::LE)),
                true,
                Some(u32::MAX),
            ),
        ] {
            assert!(
                !unsupported_budgeted_keep(constraint.as_ref(), up_to, keep),
                "{label} is accepted"
            );
        }

        for (label, constraint, up_to, keep) in [
            ("LE up to zero", total(Comparator::LE), true, Some(0)),
            ("GE up to two", total(Comparator::GE), true, Some(2)),
            ("LE exactly two", total(Comparator::LE), false, Some(2)),
            ("LE dynamic count", total(Comparator::LE), true, None),
            (
                "distinct card types",
                ChooseFromZoneConstraint::DistinctCardTypes {
                    categories: vec![CoreType::Creature, CoreType::Land],
                },
                true,
                Some(2),
            ),
        ] {
            assert!(
                unsupported_budgeted_keep(Some(&constraint), up_to, keep),
                "{label} is refused"
            );
        }
    }

    #[test]
    fn reveal_until_ring_goes_south_followup_continuation() {
        use crate::types::ability::{
            RevealUntilDisposition, TargetFilter, TypeFilter, TypedFilter,
        };
        let reveal = Effect::RevealUntil {
            player: TargetFilter::Controller,
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Land],
                ..Default::default()
            }),
            count: QuantityExpr::Fixed { value: 1 },
            matched_disposition: RevealUntilDisposition::KeepEach,
            kept_destination: Zone::Hand,
            rest_destination: Zone::Library,
            rest_order: crate::types::ability::DigRestOrder::Random,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            kept_optional_to: None,
            enters_under: None,
            kept_destination_if: None,
        };
        let result = parse_followup_continuation_ast(
            "Put those land cards onto the battlefield tapped and the rest on the bottom of your library in a random order.",
            &reveal,
            &mut ParseContext::default(),
        );
        assert!(
            matches!(
                result,
                Some(ContinuationAst::RevealUntilKept {
                    destination: Zone::Battlefield,
                    enter_tapped: true,
                    rest_order: crate::types::ability::DigRestOrder::Random,
                    ..
                })
            ),
            "expected RevealUntilKept to battlefield tapped with random rest order, got {result:?}"
        );
    }

    #[test]
    fn put_rest_bottom_of_library_with_any_order() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Put the rest on the bottom of your library in any order.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::PutRest {
                destination: Zone::Library,
                reorder_all: false,
                rest_order: DigRestOrder::PlayerChoice,
                complement_of_put: None,
                rest_library_position: Some(Box::new(LibraryPosition::Bottom)),
            })
        );
    }

    #[test]
    fn put_rest_bottom_of_library_without_any_order() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Put the rest on the bottom of your library.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::PutRest {
                destination: Zone::Library,
                reorder_all: false,
                rest_order: DigRestOrder::Preserve,
                complement_of_put: None,
                rest_library_position: Some(Box::new(LibraryPosition::Bottom)),
            })
        );
    }

    #[test]
    fn put_rest_into_graveyard() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Put the rest into your graveyard.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::PutRest {
                destination: Zone::Graveyard,
                reorder_all: false,
                rest_order: DigRestOrder::Preserve,
                complement_of_put: None,
                rest_library_position: None,
            })
        );
    }

    #[test]
    fn put_rest_random_order_bottom() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Put the rest on the bottom of your library in a random order.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::PutRest {
                destination: Zone::Library,
                reorder_all: false,
                rest_order: DigRestOrder::Random,
                complement_of_put: None,
                rest_library_position: Some(Box::new(LibraryPosition::Bottom)),
            })
        );
    }

    #[test]
    fn put_them_back_any_order() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Put them back in any order.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::PutRest {
                destination: Zone::Library,
                reorder_all: true,
                rest_order: DigRestOrder::Preserve,
                complement_of_put: None,
                rest_library_position: None,
            })
        );
    }

    #[test]
    fn put_rest_into_hand() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Put the rest into your hand.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::PutRest {
                destination: Zone::Hand,
                reorder_all: false,
                rest_order: DigRestOrder::Preserve,
                complement_of_put: None,
                rest_library_position: None,
            })
        );
    }

    /// CR 608.2c: "put those cards …" names the whole looked-at set, not the
    /// remainder of a keep, so it is NOT a `PutRest` continuation of the Dig. It
    /// parses as its own placement over the tracked set (Stomping Slabs /
    /// Petals of Insight), which a zero-keep Dig would otherwise never apply.
    #[test]
    fn put_those_cards_on_bottom_is_not_a_dig_remainder() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Put those cards on the bottom of your library in any order.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(result, None);
    }

    // --- "all cards revealed this way that weren't put <zone>" remainder (#11793) ---

    /// Genesis Wave, verbatim Oracle text.
    const GENESIS_WAVE: &str = "Reveal the top X cards of your library. You may put any number of permanent cards with mana value X or less from among them onto the battlefield. Then put all cards revealed this way that weren't put onto the battlefield into your graveyard.";
    /// Genesis Storm's reveal paragraph (its second Oracle line), verbatim.
    const GENESIS_STORM_REVEAL: &str = "Reveal cards from the top of your library until you reveal a nonland permanent card. You may put that card onto the battlefield. Then put all cards revealed this way that weren't put onto the battlefield on the bottom of your library in a random order.";
    /// The remainder sentence of Genesis Wave and Saheeli's Directive, verbatim.
    const COMPLEMENT_TO_GRAVEYARD: &str = "Then put all cards revealed this way that weren't put onto the battlefield into your graveyard.";
    /// The remainder sentence of Knickknack Ouphe and Genesis Storm, verbatim.
    const COMPLEMENT_TO_RANDOM_BOTTOM: &str = "Then put all cards revealed this way that weren't put onto the battlefield on the bottom of your library in a random order.";

    /// Whether `def`'s chain carries the strict failure for an unbound complement.
    fn has_complement_gap(def: &AbilityDefinition) -> bool {
        std::iter::successors(Some(def), |d| d.sub_ability.as_deref()).any(|d| {
            matches!(
                &*d.effect,
                Effect::Unimplemented { name, .. } if name == REVEALED_PUT_COMPLEMENT_UNBOUND
            )
        })
    }

    /// Parses `text`, checks its `reach` guard, and asserts the strict failure
    /// for an unbound complement.
    fn refused_complement(text: &str, reach: fn(&Effect) -> bool) -> AbilityDefinition {
        let def = parse_effect_chain(text, AbilityKind::Spell);
        assert!(
            reach(&def.effect),
            "{text}: reach guard, got {:?}",
            def.effect
        );
        assert!(has_complement_gap(&def), "{text}: got {def:?}");
        def
    }

    /// CR 608.2c + CR 701.20a: the lowered public reveal routes its complement
    /// pile, with no stray sibling instruction and no strict failure.
    fn assert_dig_routes_complement(def: &AbilityDefinition, rest: Zone, order: DigRestOrder) {
        assert!(
            matches!(
                &*def.effect,
                Effect::Dig {
                    reveal: true,
                    destination: Some(Zone::Battlefield),
                    rest_destination: Some(rest_destination),
                    rest_remainder: DigRestRemainder::Route,
                    rest_order,
                    ..
                } if *rest_destination == rest && *rest_order == order
            ),
            "expected the Dig to route its rest pile to {rest:?} ({order:?}), got {:?}",
            def.effect
        );
        assert!(
            def.sub_ability.is_none(),
            "no stray sibling instruction, got {:?}",
            def.sub_ability
        );
        assert!(
            !crate::parser::oracle::has_unimplemented(def),
            "no strict failure in the chain, got {def:?}"
        );
    }

    /// CR 608.2c + CR 701.20a: the combinator reads the whole-pile subject, the
    /// "that weren't put <zone>" relative clause and the reused remainder
    /// destination; a library remainder needs an explicit random order (CR 400.5
    /// + CR 401.4), and the "other cards" rest subject belongs to another arm.
    #[test]
    fn revealed_not_put_remainder_combinator_reads_the_class_and_refuses_other_shapes() {
        fn parts(text: &str) -> Option<(&str, Zone, Zone, DigRestOrder)> {
            parse_revealed_not_put_remainder(text)
                .ok()
                .map(|(rest, parts)| (rest, parts.excluded, parts.destination, parts.rest_order))
        }
        let graveyard = Some((
            "",
            Zone::Battlefield,
            Zone::Graveyard,
            DigRestOrder::Preserve,
        ));
        for text in [
            "then put all cards revealed this way that weren't put onto the battlefield into your graveyard.",
            "put all cards revealed this way that weren't put onto the battlefield into your graveyard.",
            "then put all cards revealed this way that weren't put onto the battlefield into your graveyard",
            "then put all cards revealed this way that weren\u{2019}t put onto the battlefield into your graveyard.",
        ] {
            assert_eq!(parts(text), graveyard, "{text}");
        }
        assert_eq!(
            parts("then put all cards revealed this way that weren't put onto the battlefield on the bottom of your library in a random order."),
            Some(("", Zone::Battlefield, Zone::Library, DigRestOrder::Random))
        );

        // Refusals; the paired positives are the accepted shapes above.
        for text in [
            // CR 401.4: an owner-ordered library remainder has no prompt here
            // (Warp World's unstated order; Morphic Tide's "in any order").
            "then put all cards revealed this way that weren't put onto the battlefield on the bottom of your library.",
            "then put all cards revealed this way that weren't put onto the battlefield on the bottom of their library in any order.",
            // The rest subject is `parse_revealed_remainder_clause`'s.
            "then put all other cards revealed this way that weren't put onto the battlefield into your graveyard.",
        ] {
            assert_eq!(parts(text), None, "{text}");
        }
    }

    /// CR 608.2c + CR 701.20a: detection fires against the RAW reveal — the
    /// clause that puts cards onto the battlefield is absorbed and patches the
    /// reveal only at lowering, so the reveal seen here has no put zone yet. A
    /// private look publishes no "revealed this way" population and is refused.
    #[test]
    fn revealed_not_put_remainder_detects_against_the_raw_reveal() {
        let dig = parse_effect_chain(
            "Reveal the top X cards of your library.",
            AbilityKind::Spell,
        );
        assert!(
            matches!(
                &*dig.effect,
                Effect::Dig {
                    reveal: true,
                    destination: None,
                    ..
                }
            ),
            "precondition: an unpatched public reveal, got {:?}",
            dig.effect
        );
        assert_eq!(
            parse_followup_continuation_ast(
                COMPLEMENT_TO_GRAVEYARD,
                &dig.effect,
                &mut ParseContext::default()
            ),
            Some(ContinuationAst::PutRest {
                destination: Zone::Graveyard,
                reorder_all: false,
                rest_order: DigRestOrder::Preserve,
                complement_of_put: Some(Zone::Battlefield),
                rest_library_position: None,
            })
        );

        let reveal_until = parse_effect_chain(
            "Reveal cards from the top of your library until you reveal a nonland permanent card.",
            AbilityKind::Spell,
        );
        assert!(
            matches!(
                &*reveal_until.effect,
                Effect::RevealUntil {
                    kept_optional_to: None,
                    kept_destination: Zone::Hand,
                    ..
                }
            ),
            "precondition: an unpatched reveal-until, got {:?}",
            reveal_until.effect
        );
        assert_eq!(
            parse_followup_continuation_ast(
                COMPLEMENT_TO_RANDOM_BOTTOM,
                &reveal_until.effect,
                &mut ParseContext::default()
            ),
            Some(ContinuationAst::PutRest {
                destination: Zone::Library,
                reorder_all: false,
                rest_order: DigRestOrder::Random,
                complement_of_put: Some(Zone::Battlefield),
                rest_library_position: None,
            })
        );

        // Synthetic: no printed card follows a look with this sentence; nearest
        // printed card Genesis Wave. Paired positive: the reveal above.
        let look = parse_effect_chain(
            "Look at the top X cards of your library.",
            AbilityKind::Spell,
        );
        assert!(
            matches!(&*look.effect, Effect::Dig { reveal: false, .. }),
            "precondition: a private look, got {:?}",
            look.effect
        );
        let after_look = parse_followup_continuation_ast(
            COMPLEMENT_TO_GRAVEYARD,
            &look.effect,
            &mut ParseContext::default(),
        );
        assert!(
            !matches!(
                after_look,
                Some(ContinuationAst::PutRest {
                    complement_of_put: Some(_),
                    ..
                })
            ),
            "a private look has no revealed pile, got {after_look:?}"
        );
    }

    /// CR 608.2c + CR 701.20a: each printed Dig card lowers to ONE public reveal
    /// whose rest pile is the complement of its battlefield partition — the
    /// remainder is routed, not left in the library, and no second
    /// put-onto-the-battlefield instruction is emitted.
    #[test]
    fn revealed_not_put_remainder_lowers_onto_the_dig_cards() {
        let genesis_wave = crate::parser::oracle::parse_oracle_text(
            GENESIS_WAVE,
            "Genesis Wave",
            &[],
            &["Sorcery".to_string()],
            &[],
        );
        assert_dig_routes_complement(
            &genesis_wave.abilities[0],
            Zone::Graveyard,
            DigRestOrder::Preserve,
        );

        let saheelis_directive = crate::parser::oracle::parse_oracle_text(
            "Improvise (Each artifact you tap after you're done activating mana abilities pays for {1}.)\nReveal the top X cards of your library. You may put any number of artifact cards with mana value X or less from among them onto the battlefield. Then put all cards revealed this way that weren't put onto the battlefield into your graveyard.",
            "Saheeli's Directive",
            &["Improvise".to_string()],
            &["Sorcery".to_string()],
            &[],
        );
        assert_dig_routes_complement(
            &saheelis_directive.abilities[0],
            Zone::Graveyard,
            DigRestOrder::Preserve,
        );

        let knickknack_ouphe = crate::parser::oracle::parse_oracle_text(
            "This creature enters with X +1/+1 counters on it.\nWhen this creature enters, reveal the top X cards of your library. You may put any number of Aura cards with mana value X or less from among them onto the battlefield. Then put all cards revealed this way that weren't put onto the battlefield on the bottom of your library in a random order.",
            "Knickknack Ouphe",
            &[],
            &["Creature".to_string()],
            &["Ouphe".to_string()],
        );
        let execute = knickknack_ouphe.triggers[0]
            .execute
            .as_deref()
            .expect("the enters trigger has an effect");
        assert_dig_routes_complement(execute, Zone::Library, DigRestOrder::Random);
    }

    /// CR 608.2c + CR 701.20a: the complement names the reveal's rest pile only
    /// when the reveal's put partition went to the named zone. Otherwise the
    /// pile is unbound and lowering fails closed. Both shapes are synthetic (no
    /// printed card; nearest printed card Genesis Wave).
    #[test]
    fn revealed_not_put_remainder_refuses_a_dig_with_another_partition() {
        // Paired positive.
        assert_dig_routes_complement(
            &parse_effect_chain(GENESIS_WAVE, AbilityKind::Spell),
            Zone::Graveyard,
            DigRestOrder::Preserve,
        );

        // The kept cards go to the hand, not the battlefield.
        let to_hand = refused_complement(
            &format!(
                "Reveal the top X cards of your library. You may put any number of permanent cards with mana value X or less from among them into your hand. {COMPLEMENT_TO_GRAVEYARD}"
            ),
            |effect| {
                matches!(
                    effect,
                    Effect::Dig {
                        destination: Some(Zone::Hand),
                        ..
                    }
                )
            },
        );
        assert!(
            matches!(
                &*to_hand.effect,
                Effect::Dig {
                    rest_destination: None,
                    ..
                }
            ),
            "the unbound pile is not routed, got {:?}",
            to_hand.effect
        );

        // A second keep is another partition the complement would include
        // (Wakanda Forever!'s text with its last sentence replaced).
        refused_complement(
            &format!(
                "Reveal the top six cards of your library. You may put a permanent card from among them onto the battlefield with an indestructible counter on it. You may put a permanent card from among them into your hand. {COMPLEMENT_TO_GRAVEYARD}"
            ),
            |effect| {
                matches!(
                    effect,
                    Effect::Dig {
                        destination: Some(Zone::Battlefield),
                        second_keep: Some(_),
                        ..
                    }
                )
            },
        );
    }

    /// CR 608.2c + CR 701.20a: Genesis Storm's reveal paragraph lowers to ONE
    /// reveal-until whose declined hit joins the randomized rest pile. A
    /// reveal-until qualifies only as an optional battlefield put whose decline
    /// zone is the rest zone; every other shape fails closed. The refused shapes
    /// are synthetic (no printed card); nearest printed cards Genesis Storm and,
    /// for the set disposition, Aurora Awakener.
    #[test]
    fn genesis_storm_reveal_paragraph_lowers_to_one_reveal_until() {
        // Paired positive for every refusal below.
        let storm = parse_effect_chain(GENESIS_STORM_REVEAL, AbilityKind::Spell);
        assert!(
            matches!(
                &*storm.effect,
                Effect::RevealUntil {
                    kept_optional_to: Some(Zone::Battlefield),
                    kept_destination: Zone::Library,
                    rest_destination: Zone::Library,
                    rest_order: DigRestOrder::Random,
                    ..
                }
            ),
            "got {:?}",
            storm.effect
        );
        assert!(
            storm.sub_ability.is_none(),
            "no stray sibling instruction, got {:?}",
            storm.sub_ability
        );
        assert!(!crate::parser::oracle::has_unimplemented(&storm));

        let reveal =
            "Reveal cards from the top of your library until you reveal a nonland permanent card.";
        let not_routed_to_graveyard = |def: &AbilityDefinition| {
            !matches!(
                &*def.effect,
                Effect::RevealUntil {
                    rest_destination: Zone::Graveyard,
                    ..
                }
            )
        };

        // A mandatory battlefield put.
        let mandatory = refused_complement(
            &format!("{reveal} Put that card onto the battlefield. {COMPLEMENT_TO_GRAVEYARD}"),
            |effect| {
                matches!(
                    effect,
                    Effect::RevealUntil {
                        kept_optional_to: None,
                        kept_destination: Zone::Battlefield,
                        ..
                    }
                )
            },
        );
        assert!(not_routed_to_graveyard(&mandatory), "got {mandatory:?}");

        // An optional put whose decline zone (the library) is not the rest zone.
        let decline_elsewhere = refused_complement(
            &format!(
                "{reveal} You may put that card onto the battlefield. {COMPLEMENT_TO_GRAVEYARD}"
            ),
            |effect| {
                matches!(
                    effect,
                    Effect::RevealUntil {
                        kept_optional_to: Some(Zone::Battlefield),
                        kept_destination: Zone::Library,
                        ..
                    }
                )
            },
        );
        assert!(
            not_routed_to_graveyard(&decline_elsewhere),
            "got {decline_elsewhere:?}"
        );

        // A put into the hand.
        refused_complement(
            &format!("{reveal} Put that card into your hand. {COMPLEMENT_TO_GRAVEYARD}"),
            |effect| {
                matches!(
                    effect,
                    Effect::RevealUntil {
                        kept_destination: Zone::Hand,
                        ..
                    }
                )
            },
        );

        // A chosen subset of several hits.
        refused_complement(
            &format!(
                "Reveal cards from the top of your library until you reveal two permanent cards. Put any number of those permanent cards onto the battlefield. {COMPLEMENT_TO_RANDOM_BOTTOM}"
            ),
            |effect| {
                matches!(
                    effect,
                    Effect::RevealUntil {
                        matched_disposition: RevealUntilDisposition::ChooseAnyNumber,
                        ..
                    }
                )
            },
        );
    }

    // --- "put N of them" DigFromAmong continuation ---

    #[test]
    fn put_two_of_them_into_hand_with_rest_on_bottom() {
        // Stock Up / Dig Through Time pattern: keep count + rest destination in one clause.
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Put two of them into your hand and the rest on the bottom of your library in any order.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::DigFromAmong {
                constraint: None,
                quantity: PutCount::exactly(2),
                filter: TargetFilter::Any,
                destination: Some(Zone::Hand),
                rest_destination: Some(Zone::Library),
                rest_split_top_count: None,
                rest_order: DigRestOrder::PlayerChoice,
                rest_library_position: Some(Box::new(LibraryPosition::Bottom)),
                enters_under: None,
                face_down_profile: None,
                enter_tapped: false,
                enters_attacking: false,
                reveal_verb: false,
                caused_by: None,
                enter_with_counters: vec![],
            })
        );
    }

    #[test]
    fn put_one_of_them_into_hand_with_rest_on_bottom() {
        // Impulse / Anticipate pattern.
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Put one of them into your hand and the rest on the bottom of your library in any order.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::DigFromAmong {
                constraint: None,
                quantity: PutCount::exactly(1),
                filter: TargetFilter::Any,
                destination: Some(Zone::Hand),
                rest_destination: Some(Zone::Library),
                rest_split_top_count: None,
                rest_order: DigRestOrder::PlayerChoice,
                rest_library_position: Some(Box::new(LibraryPosition::Bottom)),
                enters_under: None,
                face_down_profile: None,
                enter_tapped: false,
                enters_attacking: false,
                reveal_verb: false,
                caused_by: None,
                enter_with_counters: vec![],
            })
        );
    }

    /// CR 401.1 + CR 401.4 + CR 701.20e: Sleight of Hand / Sea Gate Oracle /
    /// Sight Beyond Sight pattern. "Put one of them into your hand and the
    /// other on the bottom of your library." The anaphor "the other"
    /// (singular remainder of a count=2 look) must be recognized as
    /// equivalent to "the rest" (general remainder); both must yield
    /// `rest_destination: Some(Library)` — NOT the graveyard default.
    #[test]
    fn put_one_of_them_into_hand_with_other_on_bottom() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Put one of them into your hand and the other on the bottom of your library.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::DigFromAmong {
                constraint: None,
                quantity: PutCount::exactly(1),
                filter: TargetFilter::Any,
                destination: Some(Zone::Hand),
                rest_destination: Some(Zone::Library),
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                rest_library_position: Some(Box::new(LibraryPosition::Bottom)),
                enters_under: None,
                face_down_profile: None,
                enter_tapped: false,
                enters_attacking: false,
                reveal_verb: false,
                caused_by: None,
                enter_with_counters: vec![],
            })
        );
    }

    #[test]
    fn put_two_of_them_into_hand_rest_into_graveyard() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Put two of them into your hand and the rest into your graveyard.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::DigFromAmong {
                constraint: None,
                quantity: PutCount::exactly(2),
                filter: TargetFilter::Any,
                destination: Some(Zone::Hand),
                rest_destination: Some(Zone::Graveyard),
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                rest_library_position: None,
                enters_under: None,
                face_down_profile: None,
                enter_tapped: false,
                enters_attacking: false,
                reveal_verb: false,
                caused_by: None,
                enter_with_counters: vec![],
            })
        );
    }

    #[test]
    fn put_any_number_of_them_into_hand_is_uncapped() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Put any number of them into your hand and the rest on the bottom of your library in any order.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::DigFromAmong {
                constraint: None,
                quantity: PutCount::AnyNumber,
                filter: TargetFilter::Any,
                destination: Some(Zone::Hand),
                rest_destination: Some(Zone::Library),
                rest_split_top_count: None,
                rest_order: DigRestOrder::PlayerChoice,
                rest_library_position: Some(Box::new(LibraryPosition::Bottom)),
                enters_under: None,
                face_down_profile: None,
                enter_tapped: false,
                enters_attacking: false,
                reveal_verb: false,
                caused_by: None,
                enter_with_counters: vec![],
            })
        );
    }

    #[test]
    fn put_mass_of_them_into_hand_is_all() {
        for text in [
            "Put all of them into your hand.",
            "Put each of them into your hand.",
            "Put all of those cards into your hand.",
            "Put each of those cards into your hand.",
        ] {
            let dig = make_dig_effect();
            let result = parse_followup_continuation_ast(text, &dig, &mut ParseContext::default());
            assert_eq!(
                result,
                Some(ContinuationAst::DigFromAmong {
                    constraint: None,
                    quantity: PutCount::All,
                    filter: TargetFilter::Any,
                    destination: Some(Zone::Hand),
                    rest_destination: None,
                    rest_split_top_count: None,
                    rest_order: DigRestOrder::Preserve,
                    rest_library_position: None,
                    enters_under: None,
                    face_down_profile: None,
                    enter_tapped: false,
                    enters_attacking: false,
                    reveal_verb: false,
                    caused_by: None,
                    enter_with_counters: vec![],
                }),
                "{text}"
            );
        }
    }

    #[test]
    fn put_all_milled_cards_onto_battlefield_tapped_patches_enter_tapped() {
        let mill = Effect::Mill {
            count: QuantityExpr::Fixed { value: 3 },
            target: TargetFilter::Controller,
            destination: Zone::Graveyard,
            position: LibraryPosition::Top,
        };
        let result = parse_followup_continuation_ast(
            "Put all creature cards milled this way onto the battlefield tapped.",
            &mill,
            &mut ParseContext::default(),
        );
        let Some(ContinuationAst::DigFromAmong {
            destination,
            enter_tapped,
            ..
        }) = result
        else {
            panic!("expected DigFromAmong continuation, got {result:?}");
        };
        assert_eq!(destination, Some(Zone::Battlefield));
        assert!(
            enter_tapped,
            "enter_tapped must be true for tapped battlefield returns"
        );
    }

    #[test]
    fn fertile_thicket_reveal_basic_land_to_top_rest_on_bottom() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Reveal up to one basic land card from among them, then put that card on top of your library and the rest on the bottom in any order.",
            &dig,
            &mut ParseContext::default(),
        );
        let Some(ContinuationAst::DigFromAmong {
            quantity,
            filter,
            destination,
            rest_destination,
            reveal_verb,
            ..
        }) = result
        else {
            panic!("expected DigFromAmong continuation, got {result:?}");
        };
        assert_eq!(quantity, PutCount::up(1));
        // CR 401.4: kept card goes on TOP of the library; the rest go to the bottom.
        assert_eq!(destination, Some(Zone::Library));
        assert_eq!(rest_destination, Some(Zone::Library));
        // CR 701.20a vs 701.20e: "reveal ... from among them" is a public reveal,
        // so the Dig must be promoted to reveal:true even though the kept card
        // routes to a fixed library position.
        assert!(reveal_verb, "the 'reveal' verb must set reveal_verb");
        // The from-among filter restricts the kept card to a basic land card.
        let (expected_filter, _) = parse_target("basic land card");
        assert_eq!(filter, expected_filter);
    }

    #[test]
    fn from_among_enter_tapped_is_local_to_kept_destination() {
        assert_eq!(
            parse_dig_kept_destination(
                "put a land card from among them onto the battlefield tapped. put the rest on the bottom of your library.",
            ),
            (Some(Zone::Battlefield), true, false)
        );
        assert_eq!(
            parse_dig_kept_destination(
                "put a land card from among them onto the battlefield. put the rest onto the battlefield tapped.",
            ),
            (Some(Zone::Battlefield), false, false)
        );
    }

    #[test]
    fn from_among_battlefield_qualifiers_preserve_attacking() {
        assert_eq!(
            parse_dig_kept_destination(
                "put a human creature card from among them onto the battlefield tapped and attacking. put the rest on the bottom of your library in a random order.",
            ),
            (Some(Zone::Battlefield), true, true)
        );
        assert_eq!(
            parse_dig_kept_destination(
                "put a creature card from among them onto the battlefield attacking.",
            ),
            (Some(Zone::Battlefield), false, true)
        );
    }

    /// CR 701.17c + CR 608.2c: Dredger's Insight — "...You may put an
    /// artifact, creature, or land card from among the milled cards into your
    /// hand" after `Mill 4`. The continuation must fire for a preceding
    /// `Effect::Mill` (not just `Effect::Dig`) and recognize the
    /// "from among the milled cards" phrase.
    #[test]
    fn mill_from_among_milled_cards_emits_dig_from_among() {
        let mill = Effect::Mill {
            count: QuantityExpr::Fixed { value: 4 },
            target: TargetFilter::Controller,
            destination: Zone::Graveyard,
            position: LibraryPosition::Top,
        };
        let result = parse_followup_continuation_ast(
            "You may put an artifact, creature, or land card from among the milled cards into your hand.",
            &mill,
            &mut ParseContext::default(),
        );
        let Some(ContinuationAst::DigFromAmong {
            quantity,
            filter,
            destination,
            rest_destination,
            ..
        }) = result
        else {
            panic!("expected DigFromAmong continuation, got {result:?}");
        };
        assert_eq!(
            quantity,
            PutCount::up(1),
            "\"may put a\" is optional → up_to 1"
        );
        assert_eq!(destination, Some(Zone::Hand));
        assert_eq!(rest_destination, None);
        // The Or[Artifact, Creature, Land] filter is carried through verbatim.
        assert!(matches!(filter, TargetFilter::Or { .. }), "got {filter:?}");
    }

    /// CR 701.17c + CR 608.2c: Midnight Tilling uses the equivalent
    /// "return ... from among them to your hand" wording instead of
    /// "put ... from among the milled cards into your hand". It must still
    /// bind the follow-up choice to the just-milled tracked set.
    #[test]
    fn mill_return_from_among_them_to_hand_emits_dig_from_among() {
        let mill = Effect::Mill {
            count: QuantityExpr::Fixed { value: 4 },
            target: TargetFilter::Controller,
            destination: Zone::Graveyard,
            position: LibraryPosition::Top,
        };
        let result = parse_followup_continuation_ast(
            "You may return a permanent card from among them to your hand.",
            &mill,
            &mut ParseContext::default(),
        );
        let Some(ContinuationAst::DigFromAmong {
            quantity,
            filter,
            destination,
            rest_destination,
            ..
        }) = result
        else {
            panic!("expected DigFromAmong continuation, got {result:?}");
        };
        assert_eq!(quantity, PutCount::up(1));
        assert_eq!(destination, Some(Zone::Hand));
        assert_eq!(rest_destination, None);
        assert!(matches!(filter, TargetFilter::Typed(_)), "got {filter:?}");
    }

    /// CR 701.17c + CR 608.2c: Ripples of Undeath uses "a card milled this
    /// way" instead of "from among the milled cards". It must still bind the
    /// follow-up return to the cards moved by the preceding `Mill`.
    #[test]
    fn mill_return_card_milled_this_way_to_hand_emits_dig_from_among() {
        let mill = Effect::Mill {
            count: QuantityExpr::Fixed { value: 3 },
            target: TargetFilter::Controller,
            destination: Zone::Graveyard,
            position: LibraryPosition::Top,
        };
        let result = parse_followup_continuation_ast(
            "Return a card milled this way to your hand.",
            &mill,
            &mut ParseContext::default(),
        );
        let Some(ContinuationAst::DigFromAmong {
            quantity,
            filter,
            destination,
            rest_destination,
            ..
        }) = result
        else {
            panic!("expected DigFromAmong continuation, got {result:?}");
        };
        assert_eq!(
            quantity,
            PutCount::exactly(1),
            "after the optional payment is made, returning a card is not optional"
        );
        assert_eq!(filter, TargetFilter::Any);
        assert_eq!(destination, Some(Zone::Hand));
        assert_eq!(rest_destination, None);
    }

    #[test]
    fn mill_return_any_number_milled_this_way_is_uncapped() {
        let mill = Effect::Mill {
            count: QuantityExpr::Fixed { value: 6 },
            target: TargetFilter::Controller,
            destination: Zone::Graveyard,
            position: LibraryPosition::Top,
        };
        let result = parse_followup_continuation_ast(
            "Return any number of creature cards milled this way to your hand.",
            &mill,
            &mut ParseContext::default(),
        );
        let Some(ContinuationAst::DigFromAmong {
            quantity,
            filter,
            destination,
            ..
        }) = result
        else {
            panic!("expected DigFromAmong continuation, got {result:?}");
        };
        assert_eq!(quantity, PutCount::AnyNumber);
        assert!(matches!(filter, TargetFilter::Typed(_)), "got {filter:?}");
        assert_eq!(destination, Some(Zone::Hand));
    }

    #[test]
    fn from_among_any_number_is_uncapped() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Put any number of creature cards from among them into your hand.",
            &dig,
            &mut ParseContext::default(),
        );
        let Some(ContinuationAst::DigFromAmong {
            quantity,
            filter,
            destination,
            ..
        }) = result
        else {
            panic!("expected DigFromAmong continuation, got {result:?}");
        };
        assert_eq!(quantity, PutCount::AnyNumber);
        assert!(matches!(filter, TargetFilter::Typed(_)), "got {filter:?}");
        assert_eq!(destination, Some(Zone::Hand));
    }

    #[test]
    fn conjugated_puts_from_among_preserves_selection_cause() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Puts each creature card from among them into your hand.",
            &dig,
            &mut ParseContext::default(),
        );
        let Some(ContinuationAst::DigFromAmong {
            quantity,
            filter,
            destination,
            caused_by,
            ..
        }) = result
        else {
            panic!("expected DigFromAmong continuation, got {result:?}");
        };
        assert_eq!(quantity, PutCount::All);
        assert!(matches!(filter, TargetFilter::Typed(_)), "got {filter:?}");
        assert_eq!(destination, Some(Zone::Hand));
        assert_eq!(caused_by, None);
    }

    #[test]
    fn dig_any_number_from_among_lowers_to_up_to_all_seen_cards() {
        let mut defs = vec![AbilityDefinition::new(
            AbilityKind::Spell,
            make_dig_effect(),
        )];
        let mut env = crate::parser::oracle_effect::assembly::AssemblyEnv::default();
        env.observe(
            &defs,
            None,
            crate::parser::oracle_effect::assembly::NodeRole::Primary,
        );
        apply_clause_continuation(
            &mut defs,
            ContinuationAst::DigFromAmong {
                constraint: None,
                quantity: PutCount::AnyNumber,
                filter: TargetFilter::Any,
                destination: Some(Zone::Hand),
                rest_destination: Some(Zone::Library),
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                rest_library_position: None,
                enters_under: None,
                face_down_profile: None,
                enter_tapped: false,
                enters_attacking: false,
                reveal_verb: false,
                caused_by: None,
                enter_with_counters: vec![],
            },
            None,
            AbilityKind::Spell,
            &env,
        );

        let Effect::Dig {
            keep_count,
            up_to,
            destination,
            rest_destination,
            ..
        } = &*defs[0].effect
        else {
            panic!("expected patched Dig, got {:?}", defs[0].effect);
        };
        assert_eq!(*keep_count, Some(u32::MAX));
        assert!(*up_to);
        assert_eq!(*destination, Some(Zone::Hand));
        assert_eq!(*rest_destination, Some(Zone::Library));
    }

    /// CR 122.6 + CR 614.1c: a "with [N] [type] counter(s) on it" tail after
    /// "onto the battlefield" in a from-among keep clause lowers to entry
    /// counters — for keyword counters (indestructible), named counters
    /// (shield), and multi-count forms alike.
    #[test]
    fn dig_keep_entry_counters_reads_battlefield_tail() {
        use crate::types::keywords::KeywordKind;
        let counters = parse_dig_keep_entry_counters(
            "you may put a permanent card from among them onto the battlefield with an indestructible counter on it",
        );
        assert_eq!(counters.len(), 1);
        assert!(matches!(
            &counters[0],
            (CounterType::Keyword(kind), QuantityExpr::Fixed { value: 1 })
                if *kind == KeywordKind::Indestructible
        ));

        let counters = parse_dig_keep_entry_counters(
            "you may put a permanent card from among them onto the battlefield with a shield counter on it",
        );
        assert_eq!(counters.len(), 1);
        assert!(matches!(
            &counters[0],
            (CounterType::Shield, QuantityExpr::Fixed { value: 1 })
        ));

        let counters = parse_dig_keep_entry_counters(
            "put all creature cards from among them onto the battlefield with two +1/+1 counters on each of them",
        );
        // Distributive plural: each kept object enters with two.
        assert_eq!(counters.len(), 1);
        assert!(matches!(
            &counters[0],
            (CounterType::Plus1Plus1, QuantityExpr::Fixed { value: 2 })
        ));
    }

    /// CR 122.6: tail-scoping — a filter-side "with a +1/+1 counter" ("put a
    /// creature WITH a +1/+1 counter from among them onto the battlefield")
    /// selects WHICH cards to keep; it must never be misread as counters the
    /// kept cards enter with. Likewise a non-battlefield keep has no tail.
    #[test]
    fn dig_keep_entry_counters_ignores_filter_side_and_non_battlefield() {
        let counters = parse_dig_keep_entry_counters(
            "put a creature card with a +1/+1 counter on it from among them onto the battlefield",
        );
        assert!(
            counters.is_empty(),
            "filter-side counter must not read as entry counters, got {counters:?}"
        );

        let counters = parse_dig_keep_entry_counters(
            "you may put a permanent card from among them into your hand",
        );
        assert!(counters.is_empty());
    }

    fn dig_from_among_patch(destination: Option<Zone>, quantity: PutCount) -> ContinuationAst {
        ContinuationAst::DigFromAmong {
            constraint: None,
            quantity,
            filter: TargetFilter::Any,
            destination,
            rest_destination: None,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Preserve,
            rest_library_position: None,
            enters_under: None,
            face_down_profile: None,
            enter_tapped: false,
            enters_attacking: false,
            reveal_verb: false,
            caused_by: None,
            enter_with_counters: vec![],
        }
    }

    /// CR 608.2c: a SECOND from-among keep clause routes to the Dig's second
    /// keep — the first keep (destination, count, filter) is untouched.
    #[test]
    fn dig_second_from_among_keep_routes_to_second_keep() {
        let mut defs = vec![AbilityDefinition::new(
            AbilityKind::Spell,
            make_dig_effect(),
        )];
        let env = env_for(&defs);
        apply_clause_continuation(
            &mut defs,
            dig_from_among_patch(Some(Zone::Battlefield), PutCount::up(1)),
            None,
            AbilityKind::Spell,
            &env,
        );
        let env = env_for(&defs);
        apply_clause_continuation(
            &mut defs,
            dig_from_among_patch(Some(Zone::Hand), PutCount::up(1)),
            None,
            AbilityKind::Spell,
            &env,
        );

        let Effect::Dig {
            destination,
            keep_count,
            second_keep,
            ..
        } = &*defs[0].effect
        else {
            panic!("expected patched Dig, got {:?}", defs[0].effect);
        };
        assert_eq!(*destination, Some(Zone::Battlefield));
        assert_eq!(*keep_count, Some(1));
        let second = second_keep.as_ref().expect("second keep must be set");
        assert_eq!(second.destination, Some(Zone::Hand));
        assert_eq!(second.keep_count, Some(1));
        assert!(second.up_to);
    }

    /// CR 608.2c: a THIRD from-among keep clause fails closed — the whole Dig
    /// becomes an honest `Unimplemented` instead of silently dropping a
    /// selection. No printed card has three keeps.
    #[test]
    fn dig_third_from_among_keep_fails_closed() {
        let mut defs = vec![AbilityDefinition::new(
            AbilityKind::Spell,
            make_dig_effect(),
        )];
        for destination in [Some(Zone::Battlefield), Some(Zone::Hand), Some(Zone::Exile)] {
            let env = env_for(&defs);
            apply_clause_continuation(
                &mut defs,
                dig_from_among_patch(destination, PutCount::up(1)),
                None,
                AbilityKind::Spell,
                &env,
            );
        }

        assert!(
            matches!(&*defs[0].effect, Effect::Unimplemented { .. }),
            "third keep must fail closed, got {:?}",
            defs[0].effect
        );
        let Effect::Unimplemented { name, .. } = &*defs[0].effect else {
            panic!("third keep must fail closed, got {:?}", defs[0].effect);
        };
        assert_eq!(
            name, DOUBLE_KEEP_UNSUPPORTED_SHAPE,
            "third keep must mint the double-keep receipt"
        );
    }

    /// A second keep after a reorder-form first keep (kept back to the
    /// library — delivered inline with no remainder left) fails closed.
    #[test]
    fn dig_second_keep_after_library_first_keep_fails_closed() {
        let mut defs = vec![AbilityDefinition::new(
            AbilityKind::Spell,
            make_dig_effect(),
        )];
        let env = env_for(&defs);
        apply_clause_continuation(
            &mut defs,
            dig_from_among_patch(Some(Zone::Library), PutCount::up(1)),
            None,
            AbilityKind::Spell,
            &env,
        );
        let env = env_for(&defs);
        apply_clause_continuation(
            &mut defs,
            dig_from_among_patch(Some(Zone::Hand), PutCount::up(1)),
            None,
            AbilityKind::Spell,
            &env,
        );

        assert!(
            matches!(&*defs[0].effect, Effect::Unimplemented { .. }),
            "library-first second keep must fail closed, got {:?}",
            defs[0].effect
        );
    }

    /// CR 608.2c + CR 701.20e: a CONDITIONAL second keep fences to an explicit
    /// sibling receipt — the unconditional `second_keep` carrier stays `None`
    /// and the first keep is untouched. Both measured gate values (Planar's
    /// `Not{EffectOutcome}` and See the Truth's cast-origin And-wrap) fence
    /// identically: the fence reads only the gate's presence.
    #[test]
    fn dig_gated_second_keep_fences_to_sibling_receipt() {
        use crate::types::ability::EffectOutcomeSignal;
        let gates = [
            AbilityCondition::Not {
                condition: Box::new(AbilityCondition::EffectOutcome {
                    signal: EffectOutcomeSignal::OptionalEffectPerformed,
                }),
            },
            AbilityCondition::And {
                conditions: vec![
                    AbilityCondition::WasCast { zone: None },
                    AbilityCondition::Not {
                        condition: Box::new(AbilityCondition::WasCast {
                            zone: Some(Zone::Hand),
                        }),
                    },
                ],
            },
        ];
        for gate in &gates {
            let mut defs = vec![AbilityDefinition::new(
                AbilityKind::Spell,
                make_dig_effect(),
            )];
            let env = env_for(&defs);
            apply_clause_continuation(
                &mut defs,
                dig_from_among_patch(Some(Zone::Battlefield), PutCount::up(1)),
                None,
                AbilityKind::Spell,
                &env,
            );
            let env = env_for(&defs);
            apply_clause_continuation(
                &mut defs,
                dig_from_among_patch(Some(Zone::Hand), PutCount::up(1)),
                Some(gate),
                AbilityKind::Spell,
                &env,
            );

            assert_eq!(defs.len(), 2, "fence pushes a sibling, got {defs:?}");
            let Effect::Dig {
                destination,
                keep_count,
                second_keep,
                ..
            } = &*defs[0].effect
            else {
                panic!(
                    "expected the first-keep Dig to survive, got {:?}",
                    defs[0].effect
                );
            };
            assert_eq!(*destination, Some(Zone::Battlefield));
            assert_eq!(*keep_count, Some(1));
            assert!(
                second_keep.is_none(),
                "the conditional keep must not enter the unconditional carrier, got {second_keep:?}"
            );
            let Effect::Unimplemented { name, .. } = &*defs[1].effect else {
                panic!(
                    "sibling must be the fence receipt, got {:?}",
                    defs[1].effect
                );
            };
            assert_eq!(
                name, CONDITIONAL_SECOND_KEEP_UNSUPPORTED_SHAPE,
                "sibling must mint the conditional-second-keep receipt"
            );
        }
    }

    /// CR 608.2c: a gated FIRST keep still stores through existing handling —
    /// the fence only guards the second-keep carrier. (Birthing Ritual pin:
    /// its conditional "If you do, you may put ... from among those cards"
    /// first keep routes here; the known first-keep silent drop stays a filed
    /// follow-up.)
    #[test]
    fn dig_gated_first_keep_stores_unchanged() {
        use crate::types::ability::EffectOutcomeSignal;
        let gate = AbilityCondition::Not {
            condition: Box::new(AbilityCondition::EffectOutcome {
                signal: EffectOutcomeSignal::OptionalEffectPerformed,
            }),
        };
        let mut defs = vec![AbilityDefinition::new(
            AbilityKind::Spell,
            make_dig_effect(),
        )];
        let env = env_for(&defs);
        apply_clause_continuation(
            &mut defs,
            dig_from_among_patch(Some(Zone::Battlefield), PutCount::up(1)),
            Some(&gate),
            AbilityKind::Spell,
            &env,
        );

        assert_eq!(
            defs.len(),
            1,
            "no sibling on the first-keep path, got {defs:?}"
        );
        let Effect::Dig {
            destination,
            keep_count,
            second_keep,
            ..
        } = &*defs[0].effect
        else {
            panic!("expected patched Dig, got {:?}", defs[0].effect);
        };
        assert_eq!(*destination, Some(Zone::Battlefield));
        assert_eq!(*keep_count, Some(1));
        assert!(second_keep.is_none());
    }

    /// Parse one bare keep fragment through `parse_dig_from_among` and return
    /// its lowered quantity plus kept destination.
    fn bare_keep_quantity(fragment: &str) -> (PutCount, Option<Zone>) {
        let mut ctx = ParseContext::default();
        match parse_dig_from_among(fragment, fragment, &mut ctx) {
            Some(ContinuationAst::DigFromAmong {
                quantity,
                destination,
                ..
            }) => (quantity, destination),
            other => panic!("{fragment:?} must route to the bare arm, got {other:?}"),
        }
    }

    /// CR 608.2d + CR 701.20e: Choco's clause shape — the optional bare keep
    /// lowers to `Up(1)`.
    #[test]
    fn bare_dig_keep_you_may_put_maps_to_up() {
        let (quantity, destination) = bare_keep_quantity("you may put one of them into your hand");
        assert_eq!(destination, Some(Zone::Hand));
        assert_eq!(quantity, PutCount::up(1));
    }

    /// The mandatory sibling stays `Exactly(1)` (anti-overcorrection; nearest
    /// printed: See the Truth clause 1).
    #[test]
    fn bare_dig_keep_bare_put_maps_to_exactly() {
        let (quantity, destination) = bare_keep_quantity("put one of them into your hand");
        assert_eq!(destination, Some(Zone::Hand));
        assert_eq!(quantity, PutCount::exactly(1));
    }

    /// The up-to arm stays prefix-insensitive (synthetic; nearest printed:
    /// Shadow Prophecy's mandatory "up to two").
    #[test]
    fn bare_dig_keep_you_may_up_to_maps_to_up() {
        let (quantity, destination) =
            bare_keep_quantity("you may put up to two of them into your hand");
        assert_eq!(destination, Some(Zone::Hand));
        assert_eq!(quantity, PutCount::up(2));
    }

    /// The any-number arm is untouched (Blex clause shape).
    #[test]
    fn bare_dig_keep_any_number_maps_to_any_number() {
        let (quantity, destination) =
            bare_keep_quantity("you may put any number of them into your hand");
        assert_eq!(destination, Some(Zone::Hand));
        assert_eq!(quantity, PutCount::AnyNumber);
    }

    /// The all/each arm is untouched (synthetic; nearest printed: Search for
    /// Blex, the any-number sibling mass arm).
    #[test]
    fn bare_dig_keep_all_maps_to_all() {
        let (quantity, destination) = bare_keep_quantity("you may put all of them into your hand");
        assert_eq!(destination, Some(Zone::Hand));
        assert_eq!(quantity, PutCount::All);
    }

    /// CR 701.20a + CR 701.20e + CR 701.13a: every lead of the filtered
    /// "from among them" keep. "reveal" marks the keep public with or without
    /// "you may", "exile" sends it to exile, and "puts" is accepted only bare.
    /// A lead outside the vocabulary is left in the filter text, which then
    /// fails honestly.
    #[test]
    fn dig_from_among_keep_lead_vocabulary() {
        for (lead, reveal_verb, destination) in [
            ("you may reveal ", true, Zone::Hand),
            ("you may put ", false, Zone::Hand),
            ("you may return ", false, Zone::Hand),
            ("you may exile ", false, Zone::Exile),
            ("reveal ", true, Zone::Hand),
            ("put ", false, Zone::Hand),
            ("puts ", false, Zone::Hand),
            ("return ", false, Zone::Hand),
            ("exile ", false, Zone::Exile),
            ("", false, Zone::Hand),
        ] {
            let fragment = format!("{lead}a creature card from among them into your hand");
            let mut ctx = ParseContext::default();
            match parse_dig_from_among(&fragment, &fragment, &mut ctx) {
                Some(ContinuationAst::DigFromAmong {
                    reveal_verb: parsed_reveal,
                    destination: parsed_destination,
                    quantity,
                    ..
                }) => {
                    assert_eq!(parsed_reveal, reveal_verb, "{fragment:?}");
                    assert_eq!(parsed_destination, Some(destination), "{fragment:?}");
                    assert_eq!(quantity, PutCount::up(1), "{fragment:?}");
                }
                other => panic!("{fragment:?} must parse as a keep, got {other:?}"),
            }
        }
        for lead in ["you may puts ", "you may cast "] {
            let fragment = format!("{lead}a creature card from among them into your hand");
            let mut ctx = ParseContext::default();
            assert!(
                matches!(
                    parse_dig_from_among(&fragment, &fragment, &mut ctx),
                    Some(ContinuationAst::DigFromAmongFilterUnreadable { .. })
                ),
                "{fragment:?} must fail honestly"
            );
        }
    }

    /// CR 608.2d + CR 701.20e + CR 701.13a: every lead of the bare
    /// "N of them" keep. "you may" makes an explicit count optional, "exile"
    /// sends the keep to exile, and "puts" or an unknown verb is no keep.
    #[test]
    fn bare_dig_keep_lead_vocabulary() {
        for (lead, quantity, destination) in [
            ("you may put ", PutCount::up(2), Zone::Hand),
            ("put ", PutCount::exactly(2), Zone::Hand),
            ("you may reveal ", PutCount::up(2), Zone::Hand),
            ("reveal ", PutCount::exactly(2), Zone::Hand),
            ("you may return ", PutCount::up(2), Zone::Hand),
            ("return ", PutCount::exactly(2), Zone::Hand),
            ("you may exile ", PutCount::up(2), Zone::Exile),
            ("exile ", PutCount::exactly(2), Zone::Exile),
        ] {
            let fragment = format!("{lead}two of them into your hand");
            assert_eq!(
                bare_keep_quantity(&fragment),
                (quantity, Some(destination)),
                "{fragment:?}"
            );
        }
        for lead in ["puts ", "you may puts ", "you may cast ", ""] {
            let fragment = format!("{lead}two of them into your hand");
            let mut ctx = ParseContext::default();
            assert_eq!(
                parse_dig_from_among(&fragment, &fragment, &mut ctx),
                None,
                "{fragment:?} must not parse as a keep"
            );
        }
    }

    // ---- U20: the walk-back's ONLY witnesses -------------------------------
    //
    // `DamageDealer` and `DigLook` bind the nearest def OF THEIR ROLE, walking
    // PAST an intervening def that is not a member. That walk-back is the entire
    // reason they are roles and not `AntecedentSelector::LastEmitted`.
    //
    // The card pool cannot prove it. All 19 fires across the full pool (4 + 11 + 4,
    // measured) land at depth 0 with exactly one candidate, so `LastEmitted` would
    // be output-identical on every printed card TODAY. That makes the walk-back a
    // capability with no witness — and the first card to print an intervening
    // clause between the anchor and its rider would be its first-ever exercise, in
    // production, silently. These tests are that witness, synthetically: each
    // asserts the binding lands on index 0, which is the answer `LastEmitted` gets
    // WRONG. If someone later "simplifies" either role to `LastEmitted`, these go
    // red instead of a card going quietly wrong.

    /// The intervening def a lookback must see straight past: not a `DealDamage`,
    /// not a `Dig`, so a member of NEITHER role.
    fn non_member_def() -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Shuffle {
                target: TargetFilter::Controller,
            },
        )
    }

    fn env_for(defs: &[AbilityDefinition]) -> crate::parser::oracle_effect::assembly::AssemblyEnv {
        let mut env = crate::parser::oracle_effect::assembly::AssemblyEnv::default();
        env.observe(
            defs,
            None,
            crate::parser::oracle_effect::assembly::NodeRole::Primary,
        );
        env
    }

    /// CR 120.4a: the excess rider binds the `DealDamage`, not whatever happens to
    /// be the last def emitted.
    #[test]
    fn excess_damage_rider_binds_the_damage_dealer_past_an_intervening_def() {
        let mut defs = vec![
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::DealDamage {
                    amount: QuantityExpr::Fixed { value: 3 },
                    target: TargetFilter::Any,
                    damage_source: None,
                    excess: None,
                },
            ),
            non_member_def(),
        ];
        let env = env_for(&defs);
        apply_clause_continuation(
            &mut defs,
            ContinuationAst::ExcessDamageToController {
                source_keyword_condition: None,
            },
            None,
            AbilityKind::Spell,
            &env,
        );

        let Effect::DealDamage { excess, .. } = &*defs[0].effect else {
            panic!("expected DealDamage at index 0, got {:?}", defs[0].effect);
        };
        assert_eq!(
            *excess,
            Some(ExcessRecipient::TargetController {
                source_keyword: None
            }),
            "the rider must walk back to the DealDamage at index 0 — `LastEmitted` \
             would have bound the intervening def at index 1"
        );
        assert!(
            matches!(&*defs[1].effect, Effect::Shuffle { .. }),
            "the intervening def must be left untouched, got {:?}",
            defs[1].effect
        );
    }

    /// CR 702.75a: Hideaway's "exile one of them face down" binds the `Dig`, not
    /// the last def emitted. Exercises `DigLook` through its FIRST consumer.
    #[test]
    fn exile_one_of_them_face_down_binds_the_dig_past_an_intervening_def() {
        let mut defs = vec![
            AbilityDefinition::new(AbilityKind::Spell, make_dig_effect()),
            non_member_def(),
        ];
        let env = env_for(&defs);
        apply_clause_continuation(
            &mut defs,
            ContinuationAst::ExileLookedAtCardsFaceDown {
                count: 1,
                enter_with_counters: Vec::new(),
            },
            None,
            AbilityKind::Spell,
            &env,
        );

        let Effect::Dig {
            keep_count,
            up_to,
            destination,
            ..
        } = &*defs[0].effect
        else {
            panic!("expected patched Dig at index 0, got {:?}", defs[0].effect);
        };
        assert_eq!(*keep_count, Some(1));
        assert!(!*up_to);
        assert_eq!(
            *destination,
            Some(Zone::Exile),
            "the Hideaway patch must walk back to the Dig at index 0 — `LastEmitted` \
             would have bound the intervening def at index 1"
        );
        assert!(
            defs[0].sub_ability.is_some(),
            "the conceal sub-ability must be chained onto the bound Dig"
        );
        assert!(
            matches!(&*defs[1].effect, Effect::Shuffle { .. }),
            "the intervening def must be left untouched, got {:?}",
            defs[1].effect
        );
    }

    /// #5631 (The Dragon-Kami Reborn): the "... face down with a hatching
    /// counter on it" rider threads its counters into the fused exile as a
    /// `PutCounter { ParentTarget }` chained AFTER the conceal, so the CHOSEN
    /// dug card (not the trigger source) receives the counter.
    #[test]
    fn exile_one_of_them_face_down_counter_rider_appends_put_counter_after_conceal() {
        let mut defs = vec![AbilityDefinition::new(
            AbilityKind::Spell,
            make_dig_effect(),
        )];
        let env = env_for(&defs);
        let hatching = crate::types::counter::parse_counter_type("hatching");
        apply_clause_continuation(
            &mut defs,
            ContinuationAst::ExileLookedAtCardsFaceDown {
                count: 1,
                enter_with_counters: vec![(hatching.clone(), QuantityExpr::Fixed { value: 1 })],
            },
            None,
            AbilityKind::Spell,
            &env,
        );

        // The Dig is patched into the choose-one exile shape.
        let Effect::Dig {
            keep_count,
            destination,
            ..
        } = &*defs[0].effect
        else {
            panic!("expected patched Dig, got {:?}", defs[0].effect);
        };
        assert_eq!(*keep_count, Some(1));
        assert_eq!(*destination, Some(Zone::Exile));

        // Chain shape: Dig -> HideawayConceal(ParentTarget) -> PutCounter(ParentTarget).
        let conceal = defs[0]
            .sub_ability
            .as_ref()
            .expect("conceal sub-ability must be chained onto the Dig");
        assert!(
            matches!(
                &*conceal.effect,
                Effect::HideawayConceal {
                    target: TargetFilter::ParentTarget,
                    grantee: Some(PermissionGrantee::AbilityController),
                }
            ),
            "first sub must be the conceal, got {:?}",
            conceal.effect
        );
        let put_counter = conceal
            .sub_ability
            .as_ref()
            .expect("the counter rider must append a PutCounter after the conceal");
        match &*put_counter.effect {
            Effect::PutCounter {
                counter_type,
                count,
                target,
            } => {
                assert_eq!(*counter_type, hatching);
                assert_eq!(*count, QuantityExpr::Fixed { value: 1 });
                assert_eq!(
                    *target,
                    TargetFilter::ParentTarget,
                    "the counter must land on the chosen dug card (ParentTarget), \
                     inherited through the continuation chain"
                );
            }
            other => panic!("expected PutCounter after conceal, got {other:?}"),
        }
    }

    /// CR 406.3 + CR 701.20e: the Gonti impulse rewrite binds the same `Dig`.
    /// Exercises `DigLook` through its SECOND consumer — the two continuations
    /// share ONE role because their scan predicates were byte-identical, and this
    /// is what makes that shared binding empirical rather than asserted.
    #[test]
    fn exile_looked_at_card_binds_the_dig_past_an_intervening_def() {
        let mut defs = vec![
            AbilityDefinition::new(AbilityKind::Spell, make_dig_effect()),
            non_member_def(),
        ];
        let env = env_for(&defs);
        apply_clause_continuation(
            &mut defs,
            ContinuationAst::ExileLookedAtCard {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 1 },
                face_down: true,
            },
            None,
            AbilityKind::Spell,
            &env,
        );

        assert!(
            matches!(&*defs[0].effect, Effect::ExileTop { .. }),
            "the Dig at index 0 must be rewritten into an ExileTop — `LastEmitted` \
             would have bound the intervening def at index 1; got {:?}",
            defs[0].effect
        );
        assert!(
            matches!(&*defs[1].effect, Effect::Shuffle { .. }),
            "the intervening def must be left untouched, got {:?}",
            defs[1].effect
        );
    }

    /// CR 406.3: a face-down look-then-exile-all fold keeps the controller's
    /// look via a conceal on the just-published set; face-up exile (public)
    /// chains no conceal.
    #[test]
    fn exile_looked_at_card_face_down_chains_conceal_on_published_set() {
        for face_down in [true, false] {
            let mut defs = vec![AbilityDefinition::new(
                AbilityKind::Spell,
                make_dig_effect(),
            )];
            let env = env_for(&defs);
            apply_clause_continuation(
                &mut defs,
                ContinuationAst::ExileLookedAtCard {
                    player: TargetFilter::Controller,
                    count: QuantityExpr::Fixed { value: 3 },
                    face_down,
                },
                None,
                AbilityKind::Spell,
                &env,
            );
            assert!(
                matches!(
                    &*defs[0].effect,
                    Effect::ExileTop {
                        face_down: rewritten,
                        ..
                    } if *rewritten == face_down
                ),
                "the Dig must rewrite into an ExileTop carrying face_down={face_down}"
            );
            let conceal = defs[0].sub_ability.as_deref();
            if face_down {
                let conceal = conceal.expect("face-down fold must chain a conceal");
                assert!(
                    matches!(
                        &*conceal.effect,
                        Effect::HideawayConceal {
                            target: TargetFilter::TrackedSet { id },
                            grantee: Some(PermissionGrantee::ObjectExiler),
                        } if id.0 == 0
                    ),
                    "conceal binds the just-published set, got {:?}",
                    conceal.effect
                );
            } else {
                assert!(conceal.is_none(), "face-up fold chains no conceal");
            }
        }
    }

    #[test]
    fn dig_all_from_among_lowers_to_all_seen_cards() {
        let mut defs = vec![AbilityDefinition::new(
            AbilityKind::Spell,
            make_dig_effect(),
        )];
        let mut env = crate::parser::oracle_effect::assembly::AssemblyEnv::default();
        env.observe(
            &defs,
            None,
            crate::parser::oracle_effect::assembly::NodeRole::Primary,
        );
        apply_clause_continuation(
            &mut defs,
            ContinuationAst::DigFromAmong {
                constraint: None,
                quantity: PutCount::All,
                filter: TargetFilter::Typed(TypedFilter::creature()),
                destination: Some(Zone::Hand),
                rest_destination: None,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                rest_library_position: None,
                enters_under: None,
                face_down_profile: None,
                enter_tapped: false,
                enters_attacking: false,
                reveal_verb: false,
                caused_by: None,
                enter_with_counters: vec![],
            },
            None,
            AbilityKind::Spell,
            &env,
        );

        let Effect::Dig {
            keep_count,
            up_to,
            destination,
            filter,
            ..
        } = &*defs[0].effect
        else {
            panic!("expected patched Dig, got {:?}", defs[0].effect);
        };
        assert_eq!(*keep_count, Some(u32::MAX));
        assert!(!*up_to);
        assert_eq!(*destination, Some(Zone::Hand));
        assert!(matches!(filter, TargetFilter::Typed(_)), "got {filter:?}");
    }

    #[test]
    fn mill_any_number_milled_this_way_lowers_to_unlimited_resolution_choice() {
        let mut defs = vec![AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Mill {
                count: QuantityExpr::Fixed { value: 6 },
                target: TargetFilter::Controller,
                destination: Zone::Graveyard,
                position: LibraryPosition::Top,
            },
        )];
        let mut env = crate::parser::oracle_effect::assembly::AssemblyEnv::default();
        env.observe(
            &defs,
            None,
            crate::parser::oracle_effect::assembly::NodeRole::Primary,
        );
        apply_clause_continuation(
            &mut defs,
            ContinuationAst::DigFromAmong {
                constraint: None,
                quantity: PutCount::AnyNumber,
                filter: TargetFilter::Typed(TypedFilter::creature()),
                destination: Some(Zone::Hand),
                rest_destination: None,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                rest_library_position: None,
                enters_under: None,
                face_down_profile: None,
                enter_tapped: false,
                enters_attacking: false,
                reveal_verb: false,
                caused_by: None,
                enter_with_counters: vec![],
            },
            None,
            AbilityKind::Spell,
            &env,
        );

        assert_eq!(defs.len(), 2, "expected Mill + pushed ChangeZone");
        let pushed = &defs[1];
        let Effect::ChangeZone {
            target,
            up_to,
            destination,
            ..
        } = &*pushed.effect
        else {
            panic!("expected pushed ChangeZone, got {:?}", pushed.effect);
        };
        assert!(*up_to);
        assert_eq!(*destination, Zone::Hand);
        assert_eq!(pushed.multi_target, Some(MultiTargetSpec::unlimited(0)));
        assert_eq!(pushed.target_choice_timing, TargetChoiceTiming::Resolution);
        assert!(matches!(
            target,
            TargetFilter::TrackedSetFiltered {
                filter,
                ..
            } if matches!(filter.as_ref(), TargetFilter::Typed(_))
        ));
    }

    /// CR 701.17c: `apply_clause_continuation` must PUSH a `ChangeZone`
    /// sub-ability targeting `TrackedSetFiltered` when the preceding def is a
    /// `Mill` — scoping the zone-change to the milled cards rather than the
    /// raw `Or` filter (which would resolve against the battlefield).
    #[test]
    fn mill_from_among_pushes_tracked_set_filtered_change_zone() {
        let or_filter = TargetFilter::Or {
            filters: vec![
                TargetFilter::Typed(crate::types::ability::TypedFilter::default()),
                TargetFilter::Typed(crate::types::ability::TypedFilter::default()),
            ],
        };
        let mut defs = vec![AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Mill {
                count: QuantityExpr::Fixed { value: 4 },
                target: TargetFilter::Controller,
                destination: Zone::Graveyard,
                position: LibraryPosition::Top,
            },
        )];
        let mut env = crate::parser::oracle_effect::assembly::AssemblyEnv::default();
        env.observe(
            &defs,
            None,
            crate::parser::oracle_effect::assembly::NodeRole::Primary,
        );
        apply_clause_continuation(
            &mut defs,
            ContinuationAst::DigFromAmong {
                constraint: None,
                quantity: PutCount::up(1),
                filter: or_filter.clone(),
                destination: Some(Zone::Hand),
                rest_destination: None,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                rest_library_position: None,
                enters_under: None,
                face_down_profile: None,
                enter_tapped: false,
                enters_attacking: false,
                reveal_verb: false,
                caused_by: None,
                enter_with_counters: vec![],
            },
            None,
            AbilityKind::Spell,
            &env,
        );
        // The Mill is left intact; a new ChangeZone def is pushed.
        assert_eq!(defs.len(), 2, "expected Mill + pushed ChangeZone");
        assert!(matches!(&*defs[0].effect, Effect::Mill { .. }));
        let Effect::ChangeZone {
            origin,
            destination,
            target,
            up_to,
            ..
        } = &*defs[1].effect
        else {
            panic!("expected pushed ChangeZone, got {:?}", defs[1].effect);
        };
        assert_eq!(*origin, None);
        assert_eq!(*destination, Zone::Hand);
        assert!(*up_to);
        match target {
            TargetFilter::TrackedSetFiltered { id, filter, .. } => {
                assert_eq!(id.0, 0, "sentinel TrackedSetId(0) — resolved at runtime");
                assert_eq!(**filter, or_filter, "inner filter preserved");
            }
            other => panic!("expected TrackedSetFiltered target, got {other:?}"),
        }
    }

    /// CR 118.3 + CR 608.2c: A payment clause between the mill and "milled this
    /// way" return is lookback-transparent. The return must patch the earlier
    /// `Mill`, not bind `ParentTarget` to the payment/current source.
    #[test]
    fn mill_pay_then_return_milled_this_way_uses_tracked_set() {
        use super::super::parse_effect_chain;

        let def = parse_effect_chain(
            "Mill three cards. Then you may pay {1} and 3 life. If you do, return a card milled this way to your hand.",
            AbilityKind::Spell,
        );

        let mut effects: Vec<&AbilityDefinition> = Vec::new();
        let mut node = Some(&def);
        while let Some(d) = node {
            effects.push(d);
            node = d.sub_ability.as_deref();
        }

        assert!(matches!(&*effects[0].effect, Effect::Mill { .. }));
        assert!(matches!(&*effects[1].effect, Effect::PayCost { .. }));
        let Effect::ChangeZone {
            destination,
            target,
            ..
        } = &*effects[2].effect
        else {
            panic!("expected ChangeZone return, got {:?}", effects[2].effect);
        };
        assert_eq!(*destination, Zone::Hand);
        match target {
            TargetFilter::TrackedSetFiltered { id, filter, .. } => {
                assert_eq!(id.0, 0);
                assert_eq!(**filter, TargetFilter::Any);
            }
            other => panic!("expected TrackedSetFiltered target, got {other:?}"),
        }
    }

    /// CR 205.2a + CR 701.17c + CR 608.2c: Szarekh, the Silent King (#1537).
    /// "Mill three cards. You may put an artifact creature card or Vehicle card
    /// from among the cards milled this way into your hand." The disjunction
    /// "artifact creature card or Vehicle card" must parse into a
    /// `TrackedSetFiltered` whose inner filter ANDs `Artifact` with `Creature`
    /// on the left branch — dropping the trailing `Creature` would let any
    /// milled artifact (e.g. an Equipment, an artifact land) be moved to hand.
    ///
    /// End-to-end guard: the building-block fix lives in
    /// `parse_type_phrase_folding_with_ctx` (`oracle_target.rs`); this test pins the
    /// full Oracle-text → typed-AST contract for the milled-card retrieval
    /// path so future refactors to the dig-from-among lowering can't silently
    /// regress the AND-of-types semantics.
    #[test]
    fn szarekh_mill_artifact_creature_or_vehicle_filter() {
        use super::super::parse_effect_chain;
        use crate::types::ability::{TypeFilter, TypedFilter};

        let def = parse_effect_chain(
            "Mill three cards. You may put an artifact creature card or Vehicle card from among the cards milled this way into your hand.",
            AbilityKind::Spell,
        );

        let mut effects: Vec<&AbilityDefinition> = Vec::new();
        let mut node = Some(&def);
        while let Some(d) = node {
            effects.push(d);
            node = d.sub_ability.as_deref();
        }
        assert!(
            matches!(&*effects[0].effect, Effect::Mill { .. }),
            "first effect should be Mill, got {:?}",
            effects[0].effect
        );
        let Effect::ChangeZone {
            destination,
            target,
            up_to,
            ..
        } = &*effects[1].effect
        else {
            panic!("expected ChangeZone retrieval, got {:?}", effects[1].effect);
        };
        assert_eq!(*destination, Zone::Hand);
        assert!(*up_to, "\"you may put\" → up_to (optional)");
        let TargetFilter::TrackedSetFiltered { id, filter, .. } = target else {
            panic!("expected TrackedSetFiltered target, got {target:?}");
        };
        assert_eq!(id.0, 0, "sentinel TrackedSetId(0)");
        let TargetFilter::Or { filters } = filter.as_ref() else {
            panic!("expected Or filter for milled set, got {filter:?}");
        };
        assert_eq!(filters.len(), 2, "expected two disjuncts, got {filters:?}");

        // Left: artifact creature card → Typed must contain BOTH Artifact and Creature.
        let TargetFilter::Typed(left) = &filters[0] else {
            panic!("expected left Typed, got {:?}", filters[0]);
        };
        assert!(
            left.type_filters.contains(&TypeFilter::Artifact),
            "left branch missing Artifact: {left:?}",
        );
        assert!(
            left.type_filters.contains(&TypeFilter::Creature),
            "left branch missing Creature — Szarekh regression (#1537): {left:?}",
        );

        // Right: Vehicle card → subtype Vehicle (inferred core type may also
        // be added by normalization; only the subtype is load-bearing).
        let TargetFilter::Typed(right) = &filters[1] else {
            panic!("expected right Typed, got {:?}", filters[1]);
        };
        assert!(
            right
                .type_filters
                .contains(&TypeFilter::Subtype("Vehicle".into())),
            "right branch missing Vehicle subtype: {right:?}",
        );

        // Sanity: the left branch is strictly stricter than `Typed{Artifact}`.
        // Construct the buggy filter and confirm we don't match it.
        let buggy_left = TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact));
        assert_ne!(
            &filters[0], &buggy_left,
            "left branch parsed to the buggy filter shape (just Artifact) — \
             this is the exact #1537 regression",
        );
    }

    /// CR 708.2a + CR 205.1a: `parse_theyre_face_down_profile` building-block
    /// tests — Cyberman and a non-Cyberman sibling form must parse from parts.
    #[test]
    fn parse_theyre_face_down_profile_cyberman_and_sibling() {
        // Cyber-Controller: "They're 2/2 Cyberman artifact creatures."
        let cyber =
            parse_theyre_face_down_profile("they're 2/2 cyberman artifact creatures.").unwrap();
        assert_eq!(cyber.power, Some(2));
        assert_eq!(cyber.toughness, Some(2));
        assert_eq!(cyber.extra_core_types, vec![CoreType::Artifact]);
        assert_eq!(cyber.subtypes, vec!["Cyberman".to_string()]);

        // Sibling form with a different P/T and only a subtype (no extra core
        // type) — proves the building block is not Cyberman-specific.
        let spirit = parse_theyre_face_down_profile("they're 1/1 spirit creatures").unwrap();
        assert_eq!(spirit.power, Some(1));
        assert_eq!(spirit.toughness, Some(1));
        assert!(spirit.extra_core_types.is_empty());
        assert_eq!(spirit.subtypes, vec!["Spirit".to_string()]);

        // A no-P/T form ("they're artifacts") still parses with default P/T.
        let no_pt = parse_theyre_face_down_profile("they're artifact creatures").unwrap();
        assert_eq!(no_pt.power, None);
        assert_eq!(no_pt.toughness, None);
        assert_eq!(no_pt.extra_core_types, vec![CoreType::Artifact]);

        // Not a they're clause → None.
        assert!(parse_theyre_face_down_profile("draw a card.").is_none());
    }

    /// CR 708.2a + CR 205.1a: the singular "It's a/an ... <core-type>." face-down
    /// characteristic clause parses from parts for both non-creature (Yedora's
    /// "It's a Forest land.") and creature bodies — no card-named hardcode.
    #[test]
    fn parse_its_face_down_profile_forest_land_and_siblings() {
        // Yedora: "It's a Forest land." — a non-creature Land with the Forest
        // land type, no power/toughness.
        let forest = parse_its_face_down_profile("it's a forest land.").unwrap();
        assert_eq!(forest.body, FaceDownBody::Noncreature);
        assert_eq!(forest.extra_core_types, vec![CoreType::Land]);
        assert_eq!(forest.subtypes, vec!["Forest".to_string()]);
        assert_eq!(forest.power, None);
        assert_eq!(forest.toughness, None);

        // Sibling land type proves the class coverage (not Forest-specific).
        let island = parse_its_face_down_profile("it's an island land").unwrap();
        assert_eq!(island.body, FaceDownBody::Noncreature);
        assert_eq!(island.extra_core_types, vec![CoreType::Land]);
        assert_eq!(island.subtypes, vec!["Island".to_string()]);

        // Non-creature artifact body (no land type).
        let artifact = parse_its_face_down_profile("it's an artifact.").unwrap();
        assert_eq!(artifact.body, FaceDownBody::Noncreature);
        assert_eq!(artifact.extra_core_types, vec![CoreType::Artifact]);
        assert!(artifact.power.is_none() && artifact.toughness.is_none());

        // Singular creature body with P/T → creature body, explicit P/T override.
        let creature = parse_its_face_down_profile("it's a 3/3 creature.").unwrap();
        assert_eq!(creature.body, FaceDownBody::Creature);
        assert_eq!(creature.power, Some(3));
        assert_eq!(creature.toughness, Some(3));

        // CR 708.2a + CR 205.1a: Cyber Conversion's singular creature body with an
        // extra core type AND a subtype — "It's a 2/2 Cyberman artifact creature."
        // The non-terminal "artifact " modifier must be consumed before the
        // terminal "creature" noun; the subtype "Cyberman" is retained.
        let cyberman =
            parse_its_face_down_profile("it's a 2/2 cyberman artifact creature.").unwrap();
        assert_eq!(cyberman.body, FaceDownBody::Creature);
        assert_eq!(cyberman.power, Some(2));
        assert_eq!(cyberman.toughness, Some(2));
        assert_eq!(cyberman.extra_core_types, vec![CoreType::Artifact]);
        assert_eq!(cyberman.subtypes, vec!["Cyberman".to_string()]);

        // Sibling without an extra core type proves the reorder did not regress
        // the plain "<subtype> creature" form.
        let zombie = parse_its_face_down_profile("it's a 1/1 zombie creature").unwrap();
        assert_eq!(zombie.body, FaceDownBody::Creature);
        assert_eq!(zombie.power, Some(1));
        assert_eq!(zombie.toughness, Some(1));
        assert!(zombie.extra_core_types.is_empty());
        assert_eq!(zombie.subtypes, vec!["Zombie".to_string()]);

        // A non-creature body must reject a stray P/T ("It's a 2/2 land." is not
        // a valid characteristic line — lands have no power/toughness).
        assert!(parse_its_face_down_profile("it's a 2/2 land.").is_none());

        // CR 205.1a: the "It becomes a/an ..." copula (Mondassian Colony Ship)
        // sets the same characteristics as the "It's a ..." copula, so the same
        // Cyberman creature body parses from the "becomes" lead-in.
        let becomes_cyberman =
            parse_its_face_down_profile("it becomes a 2/2 cyberman artifact creature.").unwrap();
        assert_eq!(becomes_cyberman.body, FaceDownBody::Creature);
        assert_eq!(becomes_cyberman.power, Some(2));
        assert_eq!(becomes_cyberman.toughness, Some(2));
        assert_eq!(becomes_cyberman.extra_core_types, vec![CoreType::Artifact]);
        assert_eq!(becomes_cyberman.subtypes, vec!["Cyberman".to_string()]);
        // Sibling "becomes an" article proves class coverage, not Cyberman-specific.
        let becomes_artifact = parse_its_face_down_profile("it becomes an artifact.").unwrap();
        assert_eq!(becomes_artifact.body, FaceDownBody::Noncreature);
        assert_eq!(becomes_artifact.extra_core_types, vec![CoreType::Artifact]);

        // Not an it's-characteristics clause → None.
        assert!(parse_its_face_down_profile("draw a card.").is_none());
    }

    /// CR 708.2a + CR 708.3 + CR 110.2a: Cyber-Controller's full two-sentence
    /// put + characteristics clause, chained after a Mill, must assemble into a
    /// `ChangeZoneAll { target: TrackedSetFiltered{creature}, enters_under:
    /// You, face_down_profile: Some(2/2 Cyberman artifact), origin: Graveyard }`
    /// — NOT a singular `ChangeZone`, and with NO `Unimplemented { they're }`.
    #[test]
    fn cyber_controller_mill_put_all_face_down_chain() {
        use super::super::parse_effect_chain;

        let def = parse_effect_chain(
            "Each opponent mills three cards. Put all creature cards milled this way onto the battlefield face down under your control. They're 2/2 Cyberman artifact creatures.",
            AbilityKind::Spell,
        );

        let mut effects: Vec<&AbilityDefinition> = Vec::new();
        let mut node = Some(&def);
        while let Some(d) = node {
            effects.push(d);
            node = d.sub_ability.as_deref();
        }

        // Rename-proof negative, keyed on the recorded CLAUSE rather than on the gap's
        // name: once gaps are named by verdict, a name compare against the clause's old
        // first word can never be true and the guard stops guarding silently. The paired
        // positive reach-guard is the typed-effect lookup immediately below, which panics
        // if the chain never produced it.
        const THEYRE_PHRASE: &str = "they're 2/2 cyberman artifact creatures";
        for d in &effects {
            assert!(
                !d.effect
                    .unimplemented_description()
                    .is_some_and(|desc| desc.to_lowercase().contains(THEYRE_PHRASE)),
                "the 'They're ...' clause must not produce a gap node, got {:?}",
                d.effect
            );
        }

        // Find the mass put-step.
        let put = effects
            .iter()
            .find(|d| matches!(&*d.effect, Effect::ChangeZoneAll { .. }))
            .unwrap_or_else(|| {
                panic!(
                    "expected a ChangeZoneAll put-step, chain was {:?}",
                    effects.iter().map(|d| &d.effect).collect::<Vec<_>>()
                )
            });

        // It must NOT be a singular ChangeZone.
        assert!(
            !effects.iter().any(|d| matches!(
                &*d.effect,
                Effect::ChangeZone {
                    target: TargetFilter::TrackedSetFiltered { .. },
                    ..
                }
            )),
            "the mass 'put all' form must lower to ChangeZoneAll, not ChangeZone"
        );

        let Effect::ChangeZoneAll {
            origin,
            destination,
            target,
            enters_under,
            face_down_profile,
            ..
        } = &*put.effect
        else {
            unreachable!()
        };
        assert_eq!(
            *origin,
            Some(Zone::Graveyard),
            "BLOCKER 3: scan the milled zone"
        );
        assert_eq!(*destination, Zone::Battlefield);
        assert_eq!(*enters_under, Some(ControllerRef::You));
        match target {
            TargetFilter::TrackedSetFiltered { id, filter, .. } => {
                assert_eq!(id.0, 0, "sentinel TrackedSetId(0)");
                assert!(
                    matches!(&**filter, TargetFilter::Typed(_)),
                    "filter must restrict to creature cards, got {filter:?}"
                );
            }
            other => panic!("expected TrackedSetFiltered target, got {other:?}"),
        }
        let profile = face_down_profile
            .as_ref()
            .expect("face_down_profile must be set");
        assert_eq!(profile.power, Some(2));
        assert_eq!(profile.toughness, Some(2));
        assert_eq!(profile.extra_core_types, vec![CoreType::Artifact]);
        assert_eq!(profile.subtypes, vec!["Cyberman".to_string()]);
    }

    /// CR 400.7 + CR 608.2c + CR 110.2a + CR 205.1b: Breach the Multiverse's
    /// full four-clause text must assemble into a `Mill → ChooseFromZone{
    /// zone_owner: EachPlayer, filter: creature-or-planeswalker } →
    /// ChangeZoneAll{ origin: Graveyard, enters_under: You, target: tracked-set }
    /// → GenericEffect(AddSubtype("Phyrexian"))` chain — with NO `Unimplemented`.
    /// Clause 1 (Mill) already parsed before this fix; clauses 2-4 were dropped.
    #[test]
    fn breach_multiverse_assembles_per_player_reanimation_chain() {
        use super::super::parse_effect_chain;
        use crate::types::ability::{PerPlayerScope, ZoneOwner};

        let def = parse_effect_chain(
            "Each player mills ten cards. For each player, choose a creature or planeswalker card in that player's graveyard. Put those cards onto the battlefield under your control. Then each creature you control becomes a Phyrexian in addition to its other types.",
            AbilityKind::Spell,
        );

        let mut effects: Vec<&AbilityDefinition> = Vec::new();
        let mut node = Some(&def);
        while let Some(d) = node {
            effects.push(d);
            node = d.sub_ability.as_deref();
        }

        // No clause may fall through to Unimplemented.
        for d in &effects {
            assert!(
                !matches!(&*d.effect, Effect::Unimplemented { .. }),
                "no clause may be Unimplemented, got {:?}",
                d.effect
            );
        }

        // Clause 1: the ten-card mill survives untouched.
        assert!(
            effects
                .iter()
                .any(|d| matches!(&*d.effect, Effect::Mill { .. })),
            "clause 1 mill must remain in the chain, chain was {:?}",
            effects.iter().map(|d| &d.effect).collect::<Vec<_>>()
        );

        // Clause 2: per-player graveyard choice (controller chooses one
        // creature-or-planeswalker card from EACH player's graveyard).
        let choose = effects
            .iter()
            .find(|d| matches!(&*d.effect, Effect::ChooseFromZone { .. }))
            .unwrap_or_else(|| {
                panic!(
                    "clause 2 must lower to ChooseFromZone, chain was {:?}",
                    effects.iter().map(|d| &d.effect).collect::<Vec<_>>()
                )
            });
        let Effect::ChooseFromZone {
            count,
            zone,
            zone_owner,
            filter,
            chooser,
            ..
        } = &*choose.effect
        else {
            unreachable!()
        };
        assert_eq!(*count, 1, "one card per player");
        assert_eq!(*zone, Zone::Graveyard);
        assert_eq!(
            *zone_owner,
            ZoneOwner::Each(PerPlayerScope::AllPlayers),
            "BLOCKER: 'for each player ... in that player's graveyard' must iterate every player"
        );
        assert_eq!(
            *chooser,
            ZoneChoiceChooser::Controller,
            "the spell's controller chooses"
        );
        let filter = filter
            .as_ref()
            .expect("clause 2 filter must restrict to creature/planeswalker cards");
        // The filter must admit a creature AND a planeswalker (Or/Typed over both).
        assert!(
            matches!(filter, TargetFilter::Or { .. } | TargetFilter::Typed(_)),
            "filter must be a creature-or-planeswalker type filter, got {filter:?}"
        );

        // Clause 3: "put those cards onto the battlefield under your control"
        // must bind the tracked set from clause 2 and enter under the controller.
        let put = effects
            .iter()
            .find(|d| matches!(&*d.effect, Effect::ChangeZoneAll { .. }))
            .unwrap_or_else(|| {
                panic!(
                    "clause 3 must lower to ChangeZoneAll, chain was {:?}",
                    effects.iter().map(|d| &d.effect).collect::<Vec<_>>()
                )
            });
        let Effect::ChangeZoneAll {
            origin,
            destination,
            target,
            enters_under,
            ..
        } = &*put.effect
        else {
            unreachable!()
        };
        assert_eq!(*origin, Some(Zone::Graveyard), "scan the graveyards");
        assert_eq!(*destination, Zone::Battlefield);
        assert_eq!(*enters_under, Some(ControllerRef::You));
        assert!(
            matches!(
                target,
                TargetFilter::TrackedSet { .. } | TargetFilter::TrackedSetFiltered { .. }
            ),
            "'those cards' must bind the clause-2 tracked set, got {target:?}"
        );

        // Clause 4: "each creature you control becomes a Phyrexian in addition
        // to its other types" → GenericEffect granting AddSubtype("Phyrexian").
        let phyrexian = effects.iter().any(|d| match &*d.effect {
            Effect::GenericEffect {
                static_abilities, ..
            } => static_abilities.iter().any(|sa| {
                sa.modifications.iter().any(|m| {
                    matches!(
                        m,
                        ContinuousModification::AddSubtype { subtype } if subtype == "Phyrexian"
                    )
                })
            }),
            _ => false,
        });
        assert!(
            phyrexian,
            "clause 4 must grant AddSubtype(\"Phyrexian\"), chain was {:?}",
            effects.iter().map(|d| &d.effect).collect::<Vec<_>>()
        );
    }

    /// CR 708.2a: A bare "put all creature cards milled this way onto the
    /// battlefield face down." with no trailing characteristics sentence keeps
    /// the default vanilla 2/2 profile.
    #[test]
    fn mill_put_all_face_down_defaults_to_vanilla_profile() {
        let mill = Effect::Mill {
            count: QuantityExpr::Fixed { value: 3 },
            target: TargetFilter::Controller,
            destination: Zone::Graveyard,
            position: LibraryPosition::Top,
        };
        let result = parse_followup_continuation_ast(
            "Put all creature cards milled this way onto the battlefield face down.",
            &mill,
            &mut ParseContext::default(),
        );
        let Some(ContinuationAst::DigFromAmong {
            quantity,
            face_down_profile,
            ..
        }) = result
        else {
            panic!("expected DigFromAmong continuation, got {result:?}");
        };
        assert_eq!(quantity, PutCount::All);
        assert_eq!(face_down_profile, Some(FaceDownProfile::vanilla_2_2()));
    }

    /// CR 701.40a + CR 708.2a + CR 110.2a: Cybership's two-sentence body —
    /// "put the top two cards of [a player]'s library onto the battlefield face
    /// down under your control. They're 2/2 Cyberman artifact creatures." — must
    /// assemble into an `Effect::Manifest` whose `profile` is refined from the
    /// seeded vanilla 2/2 to the Cyberman characteristics by the back-walk
    /// patcher, and whose `enters_under` carries the controller override.
    #[test]
    fn cybership_put_top_face_down_manifest_profile_chain() {
        use super::super::parse_effect_chain;

        let def = parse_effect_chain(
            "Put the top two cards of your library onto the battlefield face down under your control. They're 2/2 Cyberman artifact creatures.",
            AbilityKind::Spell,
        );

        let mut effects: Vec<&AbilityDefinition> = Vec::new();
        let mut node = Some(&def);
        while let Some(d) = node {
            effects.push(d);
            node = d.sub_ability.as_deref();
        }

        // Rename-proof negative, keyed on the recorded CLAUSE rather than on the gap's
        // name: once gaps are named by verdict, a name compare against the clause's old
        // first word can never be true and the guard stops guarding silently. The paired
        // positive reach-guard is the typed-effect lookup immediately below, which panics
        // if the chain never produced it.
        const THEYRE_PHRASE: &str = "they're 2/2 cyberman artifact creatures";
        for d in &effects {
            assert!(
                !d.effect
                    .unimplemented_description()
                    .is_some_and(|desc| desc.to_lowercase().contains(THEYRE_PHRASE)),
                "the 'They're ...' clause must not produce a gap node, got {:?}",
                d.effect
            );
        }

        let manifest = effects
            .iter()
            .find(|d| matches!(&*d.effect, Effect::Manifest { .. }))
            .unwrap_or_else(|| {
                panic!(
                    "expected a Manifest effect, chain was {:?}",
                    effects.iter().map(|d| &d.effect).collect::<Vec<_>>()
                )
            });

        let Effect::Manifest {
            count,
            profile,
            enters_under,
            ..
        } = &*manifest.effect
        else {
            unreachable!()
        };
        assert_eq!(*count, QuantityExpr::Fixed { value: 2 }, "top TWO cards");
        assert_eq!(
            *enters_under,
            Some(ControllerRef::You),
            "under your control"
        );
        let profile = profile.as_ref().expect("manifest profile must be set");
        assert_eq!(profile.power, Some(2));
        assert_eq!(profile.toughness, Some(2));
        assert_eq!(profile.extra_core_types, vec![CoreType::Artifact]);
        assert_eq!(profile.subtypes, vec!["Cyberman".to_string()]);
    }

    /// Parser AST-shape test (issue #420 / issue #4273). Birthing Ritual's
    /// full triggered-ability effect text must assemble into:
    ///   Dig(look-only, count=7)
    ///     → Sacrifice(optional)
    ///       → Dig(from_prior_look, dest=Battlefield, filter=Creature+CmcLE(X+1),
    ///             condition: OptionalEffectPerformed,
    ///             else_ability: Dig(from_prior_look, keep_count=0, rest→Library))
    ///
    /// This ordering matches the Oracle text (CR 608.2c: follow written order):
    /// 1. look at top 7 (no player choice)
    /// 2. may sacrifice (interactive)
    /// 3. if you sacrificed: choose from among the looked-at cards (interactive)
    /// 4. put the rest on the bottom (unconditional cleanup — via rest_destination
    ///    in the choice Dig, or via the else_ability decline branch)
    ///
    /// Before the issue #4273 fix the Dig was assembled with dest=Battlefield and
    /// the full filter, presenting WaitingFor::DigChoice BEFORE the sacrifice.
    #[test]
    fn birthing_ritual_assembles_dig_battlefield_sacrifice_chain() {
        use super::super::parse_effect_chain;
        use crate::types::ability::{
            AbilityCondition, Comparator, FilterProp, ObjectScope, QuantityRef, TypeFilter,
            TypedFilter,
        };

        // Effect text of the triggered ability — everything after the
        // "At the beginning of your end step, if you control a creature, "
        // trigger/intervening-if prefix that `oracle_trigger` strips.
        let def = parse_effect_chain(
            "look at the top seven cards of your library. Then you may sacrifice a creature. \
             If you do, you may put a creature card with mana value X or less from among those \
             cards onto the battlefield, where X is 1 plus the sacrificed creature's mana value. \
             Put the rest on the bottom of your library in a random order.",
            AbilityKind::Spell,
        );

        // Collect the sub_ability chain.
        let mut chain_nodes: Vec<&crate::types::ability::AbilityDefinition> = Vec::new();
        let mut node = Some(&def);
        while let Some(d) = node {
            chain_nodes.push(d);
            node = d.sub_ability.as_deref();
        }
        let effects: Vec<&Effect> = chain_nodes.iter().map(|d| d.effect.as_ref()).collect();

        // Step 1: look-only Dig (stores private_look_ids, no player choice).
        let Effect::Dig {
            count,
            destination,
            keep_count,
            filter,
            rest_destination,
            source,
            ..
        } = effects[0]
        else {
            panic!(
                "expected look-only Dig as first effect, got {:?}",
                effects[0]
            );
        };
        assert!(
            matches!(
                count,
                QuantityExpr::Fixed { value: 7 }
                    | QuantityExpr::Ref {
                        qty: QuantityRef::Variable { .. }
                    }
            ),
            "look-only Dig should count 7 cards (or equivalent), got {count:?}"
        );
        assert_eq!(
            *keep_count,
            Some(0),
            "look-only Dig: no cards kept (pure peek)"
        );
        assert_eq!(*destination, None, "look-only Dig: no destination");
        // The PutRest continuation ("put the rest on the bottom …") is a
        // separate clause that patches this field after the DigFromAmong
        // restructuring. The resolver ignores rest_destination on a look-only
        // Dig (keep_count=0, reveal=false) because it takes an early return
        // after populating private_look_ids (the `raw_keep_count == 0` branch
        // of `dig::resolve`). Some(Library) here is correct and harmless.
        assert_eq!(
            *rest_destination,
            Some(Zone::Library),
            "look-only Dig: PutRest patches rest_destination (unused at runtime)"
        );
        assert!(
            matches!(filter, TargetFilter::Any),
            "look-only Dig: no filter on the peek"
        );
        assert_eq!(
            *source,
            DigSource::Library,
            "look-only Dig reads from library"
        );

        // Step 2: optional Sacrifice.
        let Effect::Sacrifice { .. } = effects[1] else {
            panic!("expected Sacrifice as second effect, got {:?}", effects[1]);
        };
        assert!(
            chain_nodes[1].optional,
            "Sacrifice must be optional (\"you may sacrifice\")"
        );

        // The PriorLook choice Dig is wired as Sacrifice.sub_ability.
        let sac_sub = chain_nodes[1]
            .sub_ability
            .as_deref()
            .expect("Sacrifice must have a sub_ability (the PriorLook choice Dig)");

        // Step 3: PriorLook choice Dig, gated on sacrifice performed.
        let Effect::Dig {
            destination: choice_dest,
            keep_count: choice_keep,
            up_to: choice_up_to,
            filter: choice_filter,
            rest_destination: choice_rest,
            rest_order: choice_rest_order,
            source: choice_src,
            reveal: choice_reveal,
            ..
        } = sac_sub.effect.as_ref()
        else {
            panic!(
                "Sacrifice.sub_ability must be a Dig, got {:?}",
                sac_sub.effect
            );
        };
        assert_eq!(
            *choice_src,
            DigSource::PriorLook,
            "choice Dig must be PriorLook"
        );
        assert_eq!(
            *choice_dest,
            Some(Zone::Battlefield),
            "choice Dig puts kept card on battlefield"
        );
        assert_eq!(*choice_keep, Some(1), "\"you may put\" → keep_count 1");
        assert!(*choice_up_to, "\"you may put\" → up_to");
        assert!(!*choice_reveal, "choice Dig is a private look, not reveal");
        assert_eq!(
            *choice_rest,
            Some(Zone::Library),
            "\"put the rest on the bottom\" → rest_destination Library"
        );
        // CR 608.2c + CR 701.20e: "in a random order" reaches the PriorLook
        // consumer that actually disposes of the looked-at set, not only the
        // look-only anchor (whose rest fields are never read at runtime).
        assert_eq!(
            *choice_rest_order,
            DigRestOrder::Random,
            "\"in a random order\" must patch the PriorLook choice Dig"
        );
        // Creature + mana-value-relative-to-sacrificed-creature filter.
        let TargetFilter::Typed(TypedFilter {
            type_filters,
            properties,
            ..
        }) = choice_filter
        else {
            panic!("expected Typed creature+cmc filter, got {choice_filter:?}");
        };
        assert!(
            type_filters.contains(&TypeFilter::Creature),
            "filter restricts to creature cards, got {type_filters:?}"
        );
        assert!(
            properties.iter().any(|p| matches!(
                p,
                FilterProp::Cmc {
                    comparator: Comparator::LE,
                    value: QuantityExpr::Offset { inner, offset: 1 },
                } if matches!(
                    **inner,
                    QuantityExpr::Ref {
                        qty: QuantityRef::ObjectManaValue {
                            scope: ObjectScope::CostPaidObject,
                        },
                    },
                ),
            )),
            "filter has Cmc <= (sacrificed creature MV + 1), got {properties:?}"
        );
        // Gate: choice Dig only fires if sacrifice was performed.
        assert_eq!(
            sac_sub.condition,
            Some(AbilityCondition::effect_performed()),
            "choice Dig must be gated on OptionalEffectPerformed"
        );
        // Decline branch: all looked-at cards go to library bottom.
        let else_ab = sac_sub
            .else_ability
            .as_deref()
            .expect("choice Dig must carry an else_ability (decline: all on bottom)");
        let Effect::Dig {
            keep_count: else_keep,
            rest_destination: else_rest,
            rest_order: else_rest_order,
            source: else_src,
            ..
        } = else_ab.effect.as_ref()
        else {
            panic!(
                "else_ability must be a Dig (put all on bottom), got {:?}",
                else_ab.effect
            );
        };
        assert_eq!(
            *else_src,
            DigSource::PriorLook,
            "else_ability Dig must be PriorLook"
        );
        assert_eq!(*else_keep, Some(0), "else_ability Dig keeps no cards");
        assert_eq!(
            *else_rest,
            Some(Zone::Library),
            "else_ability Dig routes all to library bottom"
        );
        assert_eq!(
            *else_rest_order,
            DigRestOrder::Random,
            "\"in a random order\" must patch the PriorLook decline Dig too"
        );

        // No stray `ChangeZone { target: ParentTarget }` from clause 3.
        assert!(
            !effects.iter().any(|e| matches!(
                e,
                Effect::ChangeZone {
                    target: TargetFilter::ParentTarget,
                    ..
                }
            )),
            "clause 3 must NOT emit a stray ChangeZone{{ParentTarget}}"
        );

        // No Unimplemented fallbacks in the main chain.
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::Unimplemented { .. })),
            "no clause should fall back to Unimplemented, got {effects:?}"
        );
    }

    /// Regression guard for the DigFromAmong intervening-cost restructure: with
    /// no trailing "put the rest … in a random order" clause (Preferred
    /// Selection's effect text), the PriorLook consumers keep the restructure's
    /// default `DigRestOrder::Preserve`. This input never reaches the PutRest
    /// arm, so it pins the restructure's default, not the PutRest fan-out.
    #[test]
    fn dig_from_among_after_optional_cost_without_rest_clause_keeps_preserve_order() {
        fn collect_prior_look_digs<'a>(
            def: &'a AbilityDefinition,
            out: &mut Vec<&'a AbilityDefinition>,
        ) {
            if matches!(
                def.effect.as_ref(),
                Effect::Dig {
                    source: DigSource::PriorLook,
                    ..
                }
            ) {
                out.push(def);
            }
            if let Some(sub) = def.sub_ability.as_deref() {
                collect_prior_look_digs(sub, out);
            }
            if let Some(else_def) = def.else_ability.as_deref() {
                collect_prior_look_digs(else_def, out);
            }
        }

        let def = parse_effect_chain(
            "look at the top two cards of your library. You may sacrifice this enchantment and \
             pay {2}{G}{G}. If you do, put one of those cards into your hand. If you don't, put \
             one of those cards on the bottom of your library.",
            AbilityKind::Spell,
        );

        // Positive reach guard: the restructure fired — a PriorLook Dig hangs
        // under the optional Sacrifice.
        let mut node = Some(&def);
        let mut sacrifice = None;
        while let Some(d) = node {
            if matches!(d.effect.as_ref(), Effect::Sacrifice { .. }) {
                sacrifice = Some(d);
                break;
            }
            node = d.sub_ability.as_deref();
        }
        let sacrifice = sacrifice.expect("chain must contain the optional Sacrifice");
        let mut prior_look_digs = Vec::new();
        if let Some(sub) = sacrifice.sub_ability.as_deref() {
            collect_prior_look_digs(sub, &mut prior_look_digs);
        }
        assert!(
            !prior_look_digs.is_empty(),
            "the restructure must wire a PriorLook Dig under the Sacrifice, got {:?}",
            sacrifice.sub_ability
        );

        for dig in prior_look_digs {
            let Effect::Dig { rest_order, .. } = dig.effect.as_ref() else {
                unreachable!("collected only Dig effects");
            };
            assert_eq!(
                *rest_order,
                DigRestOrder::Preserve,
                "no rest-order clause → PriorLook consumer keeps Preserve, got {:?}",
                dig.effect
            );
        }
    }

    #[test]
    fn mill_put_all_milled_cards_onto_battlefield_tapped_preserves_enter_tapped() {
        use super::super::parse_effect_chain;

        let def = parse_effect_chain(
            "Mill three cards. Put all creature cards milled this way onto the battlefield tapped.",
            AbilityKind::Spell,
        );

        let mut chain: Vec<&Effect> = vec![];
        let mut node = Some(&def);
        while let Some(d) = node {
            chain.push(d.effect.as_ref());
            node = d.sub_ability.as_deref();
        }

        let put = chain
            .iter()
            .find(|effect| matches!(***effect, Effect::ChangeZoneAll { .. }))
            .expect("expected a ChangeZoneAll effect");
        let put = *put;
        match put {
            Effect::ChangeZoneAll { enter_tapped, .. } => {
                assert!(
                    enter_tapped.is_tapped(),
                    "expected milled cards to enter tapped"
                );
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn test_petals_of_insight_parse() {
        let def = parse_effect_chain(
            "Look at the top three cards of your library. You may put those cards on the bottom of your library in any order. If you do, return ~ to its owner's hand. Otherwise, draw three cards.",
            AbilityKind::Spell,
        );
        let Effect::Dig {
            count,
            keep_count,
            destination,
            rest_destination,
            source,
            ..
        } = def.effect.as_ref()
        else {
            panic!("root must be Dig, got {:?}", def.effect);
        };
        assert_eq!(*count, QuantityExpr::Fixed { value: 3 });
        assert_eq!(*keep_count, Some(0), "pure peek keeps 0 cards");
        assert_eq!(*destination, None);
        assert_eq!(*rest_destination, None);
        assert_eq!(*source, DigSource::Library);

        let sub = def
            .sub_ability
            .as_deref()
            .expect("must have sub_ability for optional bottom placement");
        assert!(sub.optional, "must be optional choice");
        let Effect::Dig {
            count: sub_count,
            keep_count: sub_keep,
            rest_destination: sub_rest,
            rest_order: sub_rest_order,
            source: sub_src,
            ..
        } = sub.effect.as_ref()
        else {
            panic!(
                "sub_ability effect must be PriorLook Dig, got {:?}",
                sub.effect
            );
        };
        assert_eq!(*sub_count, QuantityExpr::Fixed { value: 0 });
        assert_eq!(*sub_keep, Some(0));
        assert_eq!(*sub_rest, Some(Zone::Library));
        assert_eq!(
            *sub_rest_order,
            crate::types::ability::DigRestOrder::PlayerChoice,
            "CR 401.4: Petals' \"in any order\" is the player's arrangement choice"
        );
        assert_eq!(*sub_src, DigSource::PriorLook);

        let if_you_do = sub
            .sub_ability
            .as_deref()
            .expect("must have if-you-do sub_ability");
        assert_eq!(
            if_you_do.condition,
            Some(AbilityCondition::effect_performed())
        );
        let Effect::Bounce { target, .. } = if_you_do.effect.as_ref() else {
            panic!(
                "if_you_do effect must be Bounce, got {:?}",
                if_you_do.effect
            );
        };
        assert_eq!(*target, TargetFilter::SelfRef);

        let otherwise = if_you_do
            .else_ability
            .as_deref()
            .expect("must have otherwise else_ability");
        let Effect::Draw {
            count: draw_count, ..
        } = otherwise.effect.as_ref()
        else {
            panic!("otherwise effect must be Draw, got {:?}", otherwise.effect);
        };
        assert_eq!(*draw_count, QuantityExpr::Fixed { value: 3 });
    }

    // SHAPE: The next three tests are synthetic perturbations for the private-look
    // binding mechanism (CR 608.2c: follow instructions in written order), not
    // support claims for additional cards. No printed card in the inspected
    // AtomicCards pool has these exact revealed-look, future-producer or
    // intervening-Draw sequences. The nearest printed card is Petals of Insight:
    // "Look at the top three cards of your library. You may put those cards on the
    // bottom of your library in any order. If you do, return Petals of Insight to
    // its owner's hand. Otherwise, draw three cards."
    #[test]
    fn revealed_look_does_not_bind_prior_look_bottom() {
        let def = parse_effect_chain(
            "Reveal the top three cards of your library. You may put those cards on the bottom of your library in any order.",
            AbilityKind::Spell,
        );
        let sub = def.sub_ability.as_deref().expect("must have sub_ability");
        assert!(
            !matches!(
                &*sub.effect,
                Effect::Dig {
                    source: DigSource::PriorLook,
                    ..
                }
            ),
            "revealed top cards must not bind to private PriorLook Dig, got {:?}",
            sub.effect
        );
    }

    #[test]
    fn competing_future_producer_does_not_rebind_prior_look_bottom() {
        let def = parse_effect_chain(
            "Look at the top three cards of target player's library. You may put those cards on the bottom of that player's library in any order. Look at the top five cards of your library.",
            AbilityKind::Spell,
        );
        let Effect::Dig {
            player: first_player,
            source: first_src,
            ..
        } = def.effect.as_ref()
        else {
            panic!("first effect must be Dig, got {:?}", def.effect);
        };
        assert_eq!(*first_src, DigSource::Library);
        assert_eq!(*first_player, TargetFilter::Player);

        let sub = def.sub_ability.as_deref().expect("must have sub_ability");
        let Effect::Dig {
            player: second_player,
            source: second_src,
            ..
        } = sub.effect.as_ref()
        else {
            panic!("second effect must be PriorLook Dig, got {:?}", sub.effect);
        };
        assert_eq!(*second_src, DigSource::PriorLook);
        assert_eq!(
            *second_player,
            TargetFilter::Player,
            "must bind preceding producer's target player, not future producer"
        );
    }

    #[test]
    fn intervening_nontransparent_clause_prevents_prior_look_binding() {
        let def = parse_effect_chain(
            "Look at the top three cards of your library. Draw a card. You may put those cards on the bottom of your library in any order.",
            AbilityKind::Spell,
        );
        let mut curr = Some(&def);
        let mut found_prior_look = false;
        while let Some(node) = curr {
            if matches!(
                &*node.effect,
                Effect::Dig {
                    source: DigSource::PriorLook,
                    ..
                }
            ) {
                found_prior_look = true;
                break;
            }
            curr = node.sub_ability.as_deref();
        }
        assert!(
            !found_prior_look,
            "intervening Draw clause must prevent PriorLook rewrite"
        );
    }

    #[test]
    fn choose_from_zone_partitions_chosen_and_rest_destinations() {
        let choose = Effect::ChooseFromZone {
            count: 2,
            zone: Zone::Exile,
            additional_zones: Vec::new(),
            zone_owner: crate::types::ability::ZoneOwner::Controller,
            filter: None,
            chooser: Chooser::Opponent.into(),
            candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
            reciprocal_role: None,
            gather_role: None,
            up_to: false,
            constraint: None,
            selection: crate::types::ability::CardSelectionMode::Chosen,
        };
        let result = parse_followup_continuation_ast(
            "Put the chosen cards into your graveyard and the rest into your hand.",
            &choose,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::ChoicePartitionDestinations {
                chosen_destination: Zone::Graveyard,
                rest_destination: Zone::Hand,
                rest_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            })
        );
    }

    #[test]
    fn choose_from_zone_partitions_shuffle_chosen_and_rest_destinations() {
        let choose = Effect::ChooseFromZone {
            count: 2,
            zone: Zone::Exile,
            additional_zones: Vec::new(),
            zone_owner: crate::types::ability::ZoneOwner::Controller,
            filter: None,
            chooser: Chooser::Opponent.into(),
            candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
            reciprocal_role: None,
            gather_role: None,
            up_to: false,
            constraint: None,
            selection: crate::types::ability::CardSelectionMode::Chosen,
        };
        let result = parse_followup_continuation_ast(
            "Shuffle the chosen cards into your library and put the rest into your hand.",
            &choose,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::ChoicePartitionDestinations {
                chosen_destination: Zone::Library,
                rest_destination: Zone::Hand,
                rest_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            })
        );
    }

    #[test]
    fn put_those_cards_on_top_parses_as_library_position_continuation() {
        let shuffle = Effect::Shuffle {
            target: TargetFilter::Controller,
        };
        let result = parse_followup_continuation_ast(
            "Put those cards on top in any order.",
            &shuffle,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::PutChosenCardsAtLibraryPosition {
                position: LibraryPosition::Top,
            })
        );
    }

    #[test]
    fn put_those_cards_on_top_owner_library_variant_parses() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Put those cards on top of their owner's library in any order.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::PutChosenCardsAtLibraryPosition {
                position: LibraryPosition::Top,
            })
        );
    }

    #[test]
    fn put_the_chosen_cards_on_top_parses_as_library_position_continuation() {
        let search = Effect::SearchLibrary {
            filter: TargetFilter::Any,
            count: QuantityExpr::Fixed { value: 5 },
            reveal: false,
            target_player: None,
            selection_constraint: SearchSelectionConstraint::None,
            split: None,
            source_zones: vec![Zone::Graveyard, Zone::Library],
        };
        let result = parse_followup_continuation_ast(
            "Put the chosen cards on top of your library in any order.",
            &search,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::PutChosenCardsAtLibraryPosition {
                position: LibraryPosition::Top,
            })
        );
    }

    #[test]
    fn exile_the_rest_after_multi_zone_search_excludes_selected_set() {
        let search = Effect::SearchLibrary {
            filter: TargetFilter::Any,
            count: QuantityExpr::Fixed { value: 5 },
            reveal: false,
            target_player: None,
            selection_constraint: SearchSelectionConstraint::None,
            split: None,
            source_zones: vec![Zone::Graveyard, Zone::Library],
        };
        let result = parse_followup_continuation_ast(
            "Exile the rest.",
            &search,
            &mut ParseContext::default(),
        );
        assert_eq!(result, Some(ContinuationAst::ExileSearchRemainder));
    }

    #[test]
    fn exile_the_rest_after_single_zone_search_is_not_recognized() {
        let search = Effect::SearchLibrary {
            filter: TargetFilter::Any,
            count: QuantityExpr::Fixed { value: 5 },
            reveal: false,
            target_player: None,
            selection_constraint: SearchSelectionConstraint::None,
            split: None,
            source_zones: vec![Zone::Library],
        };
        assert_eq!(
            parse_followup_continuation_ast(
                "Exile the rest.",
                &search,
                &mut ParseContext::default(),
            ),
            None,
            "a single-zone search must not exile its library remainder"
        );
    }

    /// CR 201.2 + CR 608.2c: Mitotic-Manipulation-style name-match selection
    /// after a Dig emits a `DigFromAmong` continuation that patches the
    /// preceding Dig with destination = Battlefield, keep_count = 1,
    /// up_to = true (the "may" / "if" optional selection), and a
    /// `NameMatchesAnyPermanent` filter.
    #[test]
    fn put_one_of_those_cards_onto_battlefield_if_same_name() {
        use crate::types::ability::{FilterProp, TypedFilter};
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "You may put one of those cards onto the battlefield if it has the same name as a permanent.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::DigFromAmong {
                constraint: None,
                quantity: PutCount::up(1),
                filter: TargetFilter::Typed(TypedFilter::default().properties(vec![
                    FilterProp::NameMatchesAnyPermanent { controller: None },
                ])),
                destination: Some(Zone::Battlefield),
                rest_destination: None,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                rest_library_position: None,
                enters_under: None,
                face_down_profile: None,
                enter_tapped: false,
                enters_attacking: false,
                reveal_verb: false,
                caused_by: None,
                enter_with_counters: vec![],
            })
        );
    }

    // --- Subject-prefixed "you [verb]" splitting ---

    #[test]
    fn bare_and_splits_discard_and_you_gain() {
        // Basilica Bell-Haunt pattern: "each opponent discards a card and you gain 3 life"
        let chunks = clause_texts("each opponent discards a card and you gain 3 life");
        assert_eq!(
            chunks,
            vec!["each opponent discards a card", "you gain 3 life"]
        );
    }

    /// CR 603.7a + CR 608.2c: every when/whenever-headed delayed body stays
    /// whole — the whenever parser lowers each kept body end to end (plural
    /// heads batch, "from your hand" binds origin Hand, "instead" raises an
    /// honest swallow warning), so the old singular-only keeper is subsumed.
    /// The same body without the event head still splits.
    /// Printed analogues: the Berserker line is verbatim Bloodsky Massacre II
    /// (Scryfall); the counter-and-haste line is verbatim The Naked Time II
    /// (Scryfall); the plural-entry line mirrors Raven's Warning II (one-or-more
    /// head with a bare-and payload, damage flavor unmatched); the from-hand
    /// line mirrors Thousand-Faced Shadow (the only printed "enters from your
    /// hand" head in Magic — self-head where the probe is an observer); the
    /// instead lines mirror Rumor Gatherer (trigger body with a trailing
    /// instead tail; closest compositional match). The singular-entry line is
    /// verbatim Thunder of Unity II and III. The synthetic per-player line
    /// combines that chapter body with Benediction of Moons' 'You gain 1 life
    /// for each player.'
    #[test]
    fn delayed_entry_life_bodies_stay_whole() {
        for kept in [
            "Whenever a creature you control enters this turn, each opponent loses 1 life and you gain 1 life.",
            "Whenever one or more creatures you control enter this turn, each opponent loses 1 life and you gain 1 life.",
            // Mirrors Thousand-Faced Shadow ("When this creature enters from
            // your hand, ...") — self-head where this probe is an observer.
            "Whenever a creature you control enters from your hand this turn, each opponent loses 1 life and you gain 1 life.",
            // Mirror Rumor Gatherer (trigger body with a trailing instead tail).
            "Whenever a creature you control enters this turn, each opponent loses 1 life instead and you gain 1 life.",
            "Whenever a creature you control enters this turn, each opponent loses 1 life and you gain 1 life instead.",
            "Whenever a creature you control enters this turn, each opponent loses 1 life and you gain 1 life for each player.",
            // Verbatim Bloodsky Massacre II (Scryfall).
            "Whenever a Berserker attacks this turn, you draw a card and you lose 1 life.",
            // Verbatim The Naked Time II (Scryfall).
            "Whenever a creature you control enters this turn, put a +1/+1 counter on it and it gains haste until end of turn.",
        ] {
            assert_eq!(split_clause_sequence(kept).len(), 1, "{kept}");
        }
        assert_eq!(
            split_clause_sequence("each opponent loses 1 life and you gain 1 life.").len(),
            2
        );
    }

    #[test]
    fn bare_and_splits_lose_and_you_gain() {
        // Blood Artist drain pattern: "target opponent loses 1 life and you gain 1 life"
        let chunks = clause_texts("target opponent loses 1 life and you gain 1 life");
        assert_eq!(
            chunks,
            vec!["target opponent loses 1 life", "you gain 1 life"]
        );
    }

    #[test]
    fn bare_and_splits_you_draw_clause() {
        let chunks = clause_texts("destroy target creature and you draw a card");
        assert_eq!(chunks, vec!["destroy target creature", "you draw a card"]);
    }

    #[test]
    fn bare_and_splits_you_may_clause() {
        let chunks = clause_texts("exile target creature and you may draw a card");
        assert_eq!(chunks, vec!["exile target creature", "you may draw a card"]);
    }

    #[test]
    fn bare_and_splits_its_controller_clause() {
        let chunks = clause_texts("destroy target creature and its controller loses 3 life");
        assert_eq!(
            chunks,
            vec!["destroy target creature", "its controller loses 3 life"]
        );
    }

    // --- B11: Temporal prefix suppresses bare "and" splitting ---

    #[test]
    fn temporal_prefix_suppresses_bare_and_split() {
        // CR 603.7a: "at the beginning of your next upkeep, draw a card and gain 3 life"
        // must NOT split at "and" — the compound inner effect is a single delayed trigger.
        let chunks =
            clause_texts("at the beginning of your next upkeep, draw a card and gain 3 life");
        assert_eq!(
            chunks,
            vec!["at the beginning of your next upkeep, draw a card and gain 3 life"]
        );
    }

    #[test]
    fn temporal_prefix_end_step_suppresses_bare_and_split() {
        let chunks =
            clause_texts("at the beginning of the next end step, return it and lose 2 life");
        assert_eq!(
            chunks,
            vec!["at the beginning of the next end step, return it and lose 2 life"]
        );
    }

    // --- Token enters with counters continuation ---

    /// The parser accepts both the "the token enters with " and "it enters with "
    /// prefixes in one `alt`; both must produce the same continuation. The `let …
    /// else` is load-bearing: a bare `if let` would let any other `ContinuationAst`
    /// variant pass without ever asserting the variant under test.
    #[test]
    fn token_enters_with_x_counters_where_x_is() {
        for text in [
            "the token enters with x +1/+1 counters on it, where x is the number of other creatures you control",
            "it enters with x +1/+1 counters on it, where x is the number of creatures you control",
        ] {
            let Some(ContinuationAst::TokenEntersWithCounters {
                counter_type,
                count,
            }) = try_parse_token_enters_with_counters(text)
            else {
                panic!("expected TokenEntersWithCounters for {text:?}");
            };
            assert_eq!(counter_type, CounterType::Plus1Plus1, "{text:?}");
            // An ObjectCount ref for the "where x is the number of …" tail.
            assert!(
                matches!(count, QuantityExpr::Ref { .. }),
                "{text:?} count should be a ref, got {count:?}"
            );
        }
    }

    #[test]
    fn token_enters_with_fixed_counters() {
        let result = try_parse_token_enters_with_counters(
            "the token enters with three +1/+1 counters on it",
        );
        assert!(result.is_some());
        if let Some(ContinuationAst::TokenEntersWithCounters {
            counter_type,
            count,
        }) = result
        {
            assert_eq!(counter_type, CounterType::Plus1Plus1);
            assert_eq!(count, QuantityExpr::Fixed { value: 3 });
        }
    }

    #[test]
    fn token_enters_with_counters_no_match() {
        // Should not match non-counter enters-with text
        let result = try_parse_token_enters_with_counters("the token enters tapped and attacking");
        assert!(result.is_none());
    }

    // --- "and put N counter(s) on it" imperative followup form ---

    #[test]
    fn put_counters_on_it_followup_x_variable() {
        // G'raha Tia: "create a 1/1 ... token and put X +1/+1 counters on it"
        // After clause splitting, the followup clause is "put x +1/+1 counters on it".
        let result = try_parse_put_counters_on_token_followup("put x +1/+1 counters on it");
        assert!(result.is_some());
        if let Some(ContinuationAst::PutCountersOnLastCreated {
            counter_type,
            count,
        }) = result
        {
            assert_eq!(counter_type, CounterType::Plus1Plus1);
            // Bare X without "where X is" — resolved from parent payment at runtime.
            assert!(matches!(
                count,
                QuantityExpr::Ref {
                    qty: QuantityRef::Variable { .. }
                }
            ));
        } else {
            panic!("expected PutCountersOnLastCreated");
        }
    }

    #[test]
    fn put_counters_on_it_followup_fixed_word() {
        // Fractal Tender: "... and put three +1/+1 counters on it"
        let result = try_parse_put_counters_on_token_followup("put three +1/+1 counters on it");
        assert!(result.is_some());
        if let Some(ContinuationAst::PutCountersOnLastCreated {
            counter_type,
            count,
        }) = result
        {
            assert_eq!(counter_type, CounterType::Plus1Plus1);
            assert_eq!(count, QuantityExpr::Fixed { value: 3 });
        } else {
            panic!("expected PutCountersOnLastCreated");
        }
    }

    #[test]
    fn put_counters_on_it_followup_singular_article() {
        // "and put a +1/+1 counter on it" — singular article form.
        let result = try_parse_put_counters_on_token_followup("put a +1/+1 counter on it");
        assert!(result.is_some());
        if let Some(ContinuationAst::PutCountersOnLastCreated {
            counter_type,
            count,
        }) = result
        {
            assert_eq!(counter_type, CounterType::Plus1Plus1);
            assert_eq!(count, QuantityExpr::Fixed { value: 1 });
        } else {
            panic!("expected PutCountersOnLastCreated");
        }
    }

    #[test]
    fn put_counters_on_it_followup_rejects_trailing_attach_conjunct() {
        assert!(
            try_parse_put_counters_on_token_followup(
                "put x +1/+1 counters on it and attach this equipment to it"
            )
            .is_none(),
            "trailing attach conjunct must split as its own clause (Fractal Harness)"
        );
    }

    #[test]
    fn put_counters_on_it_followup_where_x_is() {
        // Fractal Anomaly: "... put X +1/+1 counters on it, where X is the
        // number of cards you've drawn this turn"
        let result = try_parse_put_counters_on_token_followup(
            "put x +1/+1 counters on it, where x is the number of cards you've drawn this turn",
        );
        assert!(result.is_some());
        if let Some(ContinuationAst::PutCountersOnLastCreated { counter_type, .. }) = result {
            assert_eq!(counter_type, CounterType::Plus1Plus1);
        } else {
            panic!("expected PutCountersOnLastCreated");
        }
    }

    #[test]
    fn put_counters_on_token_followup_equal_to_damage_dealt() {
        // Primo, the Unbounded: "Put a number of +1/+1 counters on it equal to
        // the damage dealt." After sentence splitting the continuation sees:
        // "put a number of +1/+1 counters on it equal to the damage dealt"
        let result = try_parse_put_counters_on_token_followup(
            "put a number of +1/+1 counters on it equal to the damage dealt",
        );
        let Some(ContinuationAst::PutCountersOnLastCreated {
            counter_type,
            count,
        }) = result
        else {
            panic!("expected PutCountersOnLastCreated, got {result:?}");
        };
        assert_eq!(counter_type, CounterType::Plus1Plus1);
        assert_eq!(
            count,
            QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount
            },
            "count must be EventContextAmount (the damage dealt)"
        );
    }

    #[test]
    fn put_counters_on_it_followup_minus_counters() {
        // -1/-1 counter form (uncommon for tokens, but the helper supports it).
        let result = try_parse_put_counters_on_token_followup("put a -1/-1 counter on it");
        assert!(result.is_some());
        if let Some(ContinuationAst::PutCountersOnLastCreated { counter_type, .. }) = result {
            assert_eq!(counter_type, CounterType::Minus1Minus1);
        } else {
            panic!("expected PutCountersOnLastCreated");
        }
    }

    #[test]
    fn put_counters_on_it_followup_rejects_named_target() {
        // Rat King, Verminister: "... and put a +1/+1 counter on Rat King"
        // — "on Rat King" is NOT "on it"; must NOT match (the named target is
        // SelfRef = source card, not the just-created token).
        let result = try_parse_put_counters_on_token_followup("put a +1/+1 counter on rat king");
        assert!(result.is_none());
    }

    /// CR 608.2h: "that many" marks the `EventContextAmount` placeholder on
    /// both counter kinds; trigger lowering binds it to the gate's count.
    #[test]
    fn put_counters_on_it_followup_that_many_marks_the_count_anaphor() {
        let that_many = QuantityExpr::Ref {
            qty: QuantityRef::EventContextAmount,
        };
        for (text, expected_type) in [
            (
                "put that many +1/+1 counters on it",
                CounterType::Plus1Plus1,
            ),
            (
                "put that many -1/-1 counters on it",
                CounterType::Minus1Minus1,
            ),
        ] {
            match try_parse_put_counters_on_token_followup(text) {
                Some(ContinuationAst::PutCountersOnLastCreated {
                    counter_type,
                    count,
                }) => {
                    assert_eq!(counter_type, expected_type, "{text:?}");
                    assert_eq!(count, that_many, "{text:?}");
                }
                other => panic!("expected PutCountersOnLastCreated for {text:?}, got {other:?}"),
            }
        }
        // The recipient must still be the just-created token.
        assert!(try_parse_put_counters_on_token_followup(
            "put that many +1/+1 counters on target creature"
        )
        .is_none());
    }

    #[test]
    fn put_counters_on_it_followup_rejects_non_put_verb() {
        // Other verbs that happen to mention counters must not match.
        let result = try_parse_put_counters_on_token_followup("remove a +1/+1 counter on it");
        assert!(result.is_none());
    }

    /// The counter placement directly under a created-token definition, after
    /// asserting the imperative lowering: no entry counters on the token, and a
    /// `ContinuationStep`, `Spell`-kind `PutCounter { target: LastCreated }` sub.
    fn created_token_placement(def: &AbilityDefinition) -> (&CounterType, &QuantityExpr) {
        let Effect::Token {
            enter_with_counters,
            ..
        } = &*def.effect
        else {
            panic!("expected Token, got {:?}", def.effect);
        };
        assert!(
            enter_with_counters.is_empty(),
            "the token carries no entry counters: {enter_with_counters:?}"
        );
        let sub = def
            .sub_ability
            .as_deref()
            .expect("the counter placement is the token's direct sub");
        assert_eq!(sub.sub_link, SubAbilityLink::ContinuationStep);
        assert_eq!(sub.kind, AbilityKind::Spell);
        let Effect::PutCounter {
            counter_type,
            count,
            target: TargetFilter::LastCreated,
        } = &*sub.effect
        else {
            panic!(
                "expected PutCounter {{ LastCreated }}, got {:?}",
                sub.effect
            );
        };
        (counter_type, count)
    }

    /// CR 608.2c + CR 122.1: "create … token, then put N counters on it" — and
    /// its separate-sentence and third-person twins — lowers to the `Token`
    /// followed directly by a `ContinuationStep` `PutCounter { LastCreated }`:
    /// the token enters first, then receives the counters.
    #[test]
    fn created_token_counter_followup_lowers_to_last_created_placement() {
        // CR 608.2e: the placement carries the creating clause's player scope —
        // a scoped creation's "puts … on it" is the same players' second
        // action; an unscoped creation's stays unscoped.
        for (text, scope) in [
            (
                "create a 0/0 green and blue fractal creature token, then put three +1/+1 counters on it",
                None,
            ),
            (
                "create a 0/0 green and blue fractal creature token. put three +1/+1 counters on it",
                None,
            ),
            (
                "each player creates a 0/0 green and blue fractal creature token and puts three +1/+1 counters on it",
                Some(PlayerFilter::All),
            ),
        ] {
            let def = super::super::parse_effect_chain(text, AbilityKind::Spell);
            assert_eq!(
                created_token_placement(&def),
                (&CounterType::Plus1Plus1, &QuantityExpr::Fixed { value: 3 }),
                "{text:?}"
            );
            let sub = def.sub_ability.as_deref().expect("placement sub");
            assert_eq!(def.player_scope, scope, "{text:?}: creation scope");
            assert_eq!(sub.player_scope, def.player_scope, "{text:?}: co-scoped");
        }

        // An activated ability: the head keeps its kind; the sub is a `Spell`
        // resolution step.
        let def = super::super::parse_effect_chain(
            "create a 0/0 green and blue fractal creature token and put x +1/+1 counters on it",
            AbilityKind::Activated,
        );
        assert_eq!(def.kind, AbilityKind::Activated);
        let (counter_type, count) = created_token_placement(&def);
        assert_eq!(*counter_type, CounterType::Plus1Plus1);
        assert_eq!(
            *count,
            QuantityExpr::Ref {
                qty: QuantityRef::Variable {
                    name: "X".to_string(),
                },
            }
        );

        // Hostile: the declarative "enters with" form keeps entry counters and
        // has no placement step (CR 614.1c + CR 122.6a).
        let def = super::super::parse_effect_chain(
            "create a 0/0 green and blue fractal creature token. the token enters with x +1/+1 counters on it",
            AbilityKind::Spell,
        );
        let Effect::Token {
            enter_with_counters,
            ..
        } = &*def.effect
        else {
            panic!("expected Token, got {:?}", def.effect);
        };
        assert_eq!(enter_with_counters.len(), 1);
        assert!(def.sub_ability.is_none(), "{:?}", def.sub_ability);
    }

    /// The lowering fails closed when the antecedent is not a `Token`: the
    /// placement becomes an `Unimplemented` def instead of being dropped, and
    /// the antecedent is untouched. The `Token` twin is the test above.
    #[test]
    fn created_token_counter_placement_without_a_token_fails_closed() {
        let draw = Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        };
        let mut defs = vec![AbilityDefinition::new(AbilityKind::Spell, draw.clone())];
        let mut env = crate::parser::oracle_effect::assembly::AssemblyEnv::default();
        env.observe(
            &defs,
            None,
            crate::parser::oracle_effect::assembly::NodeRole::Primary,
        );
        apply_clause_continuation(
            &mut defs,
            ContinuationAst::PutCountersOnLastCreated {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 3 },
            },
            None,
            AbilityKind::Spell,
            &env,
        );
        assert_eq!(defs.len(), 2);
        assert_eq!(*defs[0].effect, draw);
        assert!(defs[0].sub_ability.is_none());
        assert_eq!(
            *defs[1].effect,
            Effect::unimplemented("created_token_counters_without_token", "put counters on it")
        );
    }

    #[test]
    fn source_power_toughness_token_followup_recognizes_source_refs() {
        assert_eq!(
            parse_token_source_power_toughness_followup(
                "Its power is equal to this creature's power and its toughness is equal to this creature's toughness."
            ),
            Some((source_token_power_value(), source_token_toughness_value()))
        );
        assert_eq!(
            parse_token_source_power_toughness_followup(
                "its power is equal to ~'s power and its toughness is equal to ~'s toughness"
            ),
            Some((source_token_power_value(), source_token_toughness_value()))
        );
        assert_eq!(
            parse_token_source_power_toughness_followup(
                "its power is equal to that card's power and its toughness is equal to that card's toughness"
            ),
            Some((
                PtValue::Quantity(QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Demonstrative, target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                }),
                PtValue::Quantity(QuantityExpr::Ref {
                    qty: QuantityRef::Toughness {
                        scope: ObjectScope::Demonstrative,
                    },
                }),
            ))
        );
        assert_eq!(
            parse_token_source_power_toughness_followup(
                "its power is equal to target creature's power and its toughness is equal to target creature's toughness"
            ),
            None
        );
        assert_eq!(
            parse_token_source_power_toughness_followup(
                "its power is equal to this creature's power and its toughness is equal to this creature's toughness and it has flying"
            ),
            None
        );
    }

    #[test]
    fn gemini_engine_construct_token_uses_source_power_toughness_followup() {
        use super::super::parse_effect_chain;
        use crate::types::ability::{
            AbilityKind, DelayedTriggerCondition, Effect, ObjectScope, PtValue, QuantityExpr,
            QuantityRef, TargetFilter,
        };
        use crate::types::phase::Phase;

        let def = parse_effect_chain(
            "create a colorless Construct artifact creature token named Twin that's attacking. \
             Its power is equal to this creature's power and its toughness is equal to this \
             creature's toughness. Sacrifice the token at end of combat.",
            AbilityKind::Spell,
        );

        let Effect::Token {
            name,
            power,
            toughness,
            types,
            enters_attacking,
            ..
        } = &*def.effect
        else {
            panic!("expected Gemini token effect, got {:?}", def.effect);
        };
        assert_eq!(name, "Twin");
        assert!(types.iter().any(|ty| ty == "Construct"));
        assert!(*enters_attacking);
        assert_eq!(
            power,
            &PtValue::Quantity(QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::Source,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                }
            })
        );
        assert_eq!(
            toughness,
            &PtValue::Quantity(QuantityExpr::Ref {
                qty: QuantityRef::Toughness {
                    scope: ObjectScope::Source
                }
            })
        );

        let Some(sub) = def.sub_ability.as_ref() else {
            panic!("expected end-of-combat sacrifice sub-ability");
        };
        let Effect::CreateDelayedTrigger {
            condition, effect, ..
        } = &*sub.effect
        else {
            panic!("expected delayed sacrifice, got {:?}", sub.effect);
        };
        assert_eq!(
            condition,
            &DelayedTriggerCondition::AtNextPhase {
                phase: Phase::EndCombat
            }
        );
        assert!(
            matches!(
                &*effect.effect,
                Effect::Sacrifice {
                    target: TargetFilter::LastCreated,
                    ..
                }
            ),
            "expected delayed sacrifice to target LastCreated, got {:?}",
            effect.effect
        );
    }

    #[test]
    fn ritual_of_the_returned_zombie_uses_demonstrative_card_power_toughness_followup() {
        use super::super::parse_effect_chain;
        use crate::types::ability::{
            AbilityKind, Effect, ObjectScope, PtValue, QuantityExpr, QuantityRef,
        };

        let def = parse_effect_chain(
            "exile target creature card from your graveyard. create a black Zombie creature token. \
             Its power is equal to that card's power and its toughness is equal to that card's toughness.",
            AbilityKind::Spell,
        );

        let Some(sub) = def.sub_ability.as_ref() else {
            panic!("expected token sub-ability after exile, got {def:?}");
        };
        let Effect::Token {
            name,
            power,
            toughness,
            types,
            ..
        } = &*sub.effect
        else {
            panic!("expected Zombie token effect, got {:?}", sub.effect);
        };
        assert_eq!(name, "Zombie");
        assert!(types.iter().any(|ty| ty == "Zombie"));
        assert_eq!(
            power,
            &PtValue::Quantity(QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::Demonstrative,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
            })
        );
        assert_eq!(
            toughness,
            &PtValue::Quantity(QuantityExpr::Ref {
                qty: QuantityRef::Toughness {
                    scope: ObjectScope::Demonstrative,
                },
            })
        );
    }

    #[test]
    fn source_power_toughness_token_requires_immediate_followup() {
        use super::super::parse_effect_chain;
        use crate::types::ability::{AbilityKind, Effect};

        let def = parse_effect_chain(
            "create a colorless Construct artifact creature token named Twin that's attacking.",
            AbilityKind::Spell,
        );

        assert!(
            matches!(&*def.effect, Effect::Unimplemented { .. }),
            "missing token P/T without the followup must remain unsupported, got {:?}",
            def.effect
        );
    }

    #[test]
    fn source_power_toughness_followup_does_not_license_multi_token_sequence() {
        use super::super::parse_effect_chain;
        use crate::types::ability::{AbilityKind, Effect};

        let def = parse_effect_chain(
            "create a colorless Construct artifact creature token named Twin and a colorless \
             Construct artifact creature token named Echo. Its power is equal to this creature's \
             power and its toughness is equal to this creature's toughness.",
            AbilityKind::Spell,
        );

        assert!(
            matches!(&*def.effect, Effect::Unimplemented { .. }),
            "a singular source-P/T followup must not fill multiple missing-P/T tokens, got {:?}",
            def.effect
        );
    }

    /// CR 122.1 + CR 608.2c + CR 607.2a: Oversimplify's third-person
    /// dynamic followup. "Each player creates ... and puts a number of +1/+1
    /// counters on it equal to the total power of creatures they controlled
    /// that were exiled this way." After clause splitting the followup is
    /// "puts a number of +1/+1 counters on it equal to <quantity>". Must
    /// lower to `PutCountersOnLastCreated{Plus1Plus1, Aggregate{Sum,Power,
    /// And[Typed{Creature,ScopedPlayer}, ExiledBySource]}}`.
    ///
    /// This is the building-block test for the "puts" (third-person) verb
    /// axis AND the dynamic "a number of … equal to …" quantity axis. Any
    /// future card with the same shape lights up through these axes; the
    /// test deliberately exercises both new axes simultaneously to lock in
    /// the Oversimplify-class repair.
    #[test]
    fn put_counters_on_it_followup_third_person_dynamic_quantity() {
        use crate::types::ability::{
            AggregateFunction, ControllerRef, ObjectProperty, QuantityRef, TargetFilter,
            TypedFilter,
        };

        let result = try_parse_put_counters_on_token_followup(
            "puts a number of +1/+1 counters on it equal to the total power of creatures they controlled that were exiled this way",
        )
        .expect("third-person dynamic followup must parse");
        let ContinuationAst::PutCountersOnLastCreated {
            counter_type,
            count,
        } = result
        else {
            panic!("expected PutCountersOnLastCreated, got {result:?}");
        };
        assert_eq!(counter_type, CounterType::Plus1Plus1);
        let expected_qty = QuantityExpr::Ref {
            qty: QuantityRef::PropertyAggregate(
                crate::types::ability::PropertyAggregate::new(
                    AggregateFunction::Sum,
                    ObjectProperty::Power,
                    crate::types::ability::CardTypeSetSource::Objects {
                        filter: TargetFilter::And {
                            filters: vec![
                                TargetFilter::Typed(
                                    TypedFilter::creature().controller(ControllerRef::ScopedPlayer),
                                ),
                                TargetFilter::ExiledBySource,
                            ],
                        },
                    },
                )
                .expect("statically valid property aggregate"),
            ),
        };
        assert_eq!(count, expected_qty);
    }

    /// CR 122.1 + CR 608.2c: The same dynamic-counter combinator also accepts
    /// the imperative "put a number of ..." form (no third-person -s). This
    /// guards the verb-axis `alt()` against future regressions.
    #[test]
    fn put_counters_on_it_followup_imperative_dynamic_quantity() {
        let result = try_parse_put_counters_on_token_followup(
            "put a number of +1/+1 counters on it equal to the number of creatures you control",
        )
        .expect("imperative dynamic followup must parse");
        let ContinuationAst::PutCountersOnLastCreated { counter_type, .. } = result else {
            panic!("expected PutCountersOnLastCreated, got {result:?}");
        };
        assert_eq!(counter_type, CounterType::Plus1Plus1);
    }

    #[test]
    fn bare_and_clause_starts_on_self_reference_continuous_subjects() {
        assert!(starts_bare_and_clause(
            "this creature gets +2/+0 until end of turn"
        ));
        assert!(starts_bare_and_clause("~ gets +2/+0 until end of turn"));
        assert!(starts_bare_and_clause("~ can't be blocked this turn"));
        assert!(starts_bare_and_clause(
            "this creature can't be blocked this turn"
        ));
    }

    /// CR 725.1 + CR 608.2c: "… and you become <designation>" is a subject +
    /// predicate clause, never a noun-phrase continuation. The splitter arm is
    /// deliberately VERB-level (`"you become "`), not designation-level, so
    /// `build_become_clause` (subject.rs) stays the single authority over which
    /// become is meant.
    #[test]
    fn bare_and_clause_starts_on_you_become_subject_predicate() {
        // The two real corpus lines this fixes (Heart-Shaped Herb, Fall from
        // Favor) both use the monarch designation.
        assert!(starts_bare_and_clause("you become the monarch"));
        assert!(starts_bare_and_clause("You become the Monarch"));

        // Generalization guard: the arm is designation-agnostic, so a future
        // non-monarch `become` conjunct is carried too. These are SYNTHETIC
        // inputs to the predicate — both phrases are real Oracle text, but
        // neither currently occurs after a bare " and ", so this is not an
        // end-to-end reachability claim. Downstream, `build_become_clause`
        // declines the monarch arm and falls through to the animation path,
        // which is the honest-defer route.
        assert!(starts_bare_and_clause("you become the starting player"));
        assert!(starts_bare_and_clause(
            "you become a card until you leave your library or that library is shuffled"
        ));

        // Negative: " and you control …" is a RELATIVE clause (22 corpus
        // lines), never a clause start. A blanket "you <PREDICATE_VERB>" rule
        // would have split these and changed unrelated cards.
        assert!(!starts_bare_and_clause("you control"));
        assert!(!starts_bare_and_clause("you control a Swamp"));
        assert!(!starts_bare_and_clause(
            "you control a legendary creature or planeswalker"
        ));
    }

    /// CR 725.1 + CR 608.2c: the bare-and split must peel the monarch conjunct
    /// off Heart-Shaped Herb's activated ability into its OWN chunk, and
    /// `push_clause_chunk`'s `trim_end_matches(['.', ','])` must strip the
    /// sentence-final period. The period is load-bearing: `build_become_clause`
    /// gates on the exact match `become_text.eq_ignore_ascii_case("the
    /// monarch")` (subject.rs), which a surviving "." would defeat, silently
    /// falling through to the animation path.
    #[test]
    fn you_become_monarch_conjunct_splits_without_trailing_period() {
        // Verbatim Oracle text (data/mtgjson/AtomicCards.json), effect body of
        // the "{2}, {T}, Sacrifice this artifact:" ability.
        let chunks = clause_texts(
            "return that card to the battlefield under its owner's control with three +1/+1 counters on it and you become the monarch.",
        );
        assert_eq!(
            chunks.last().map(String::as_str),
            Some("you become the monarch"),
            "monarch conjunct must be its own chunk with no trailing period, got {chunks:?}"
        );
        // Paired positive reach-guard: the leading return clause must survive
        // intact, so a passing split assertion cannot be an artifact of the
        // sentence being mangled.
        assert_eq!(
            chunks.first().map(String::as_str),
            Some(
                "return that card to the battlefield under its owner's control with three +1/+1 counters on it"
            ),
            "return clause must remain whole, got {chunks:?}"
        );
    }

    /// CR 608.2c: Anaphoric back-reference conjuncts. Nalia de'Arnise's third
    /// ability is the canonical exemplar — "put a +1/+1 counter on each
    /// creature you control and those creatures gain deathtouch until end of
    /// turn". Each plural / singular subject pair must split so the conjunct
    /// reaches the subject-predicate parser instead of falling through to the
    /// imperative-only path that produces `Effect::Unimplemented { name:
    /// "those", ... }`.
    #[test]
    fn bare_and_clause_starts_on_anaphoric_continuous_subjects() {
        assert!(starts_bare_and_clause(
            "those creatures gain deathtouch until end of turn"
        ));
        assert!(starts_bare_and_clause(
            "those creatures get +1/+1 until end of turn"
        ));
        assert!(starts_bare_and_clause("those creatures have flying"));
        assert!(starts_bare_and_clause("those creatures lose flying"));
        assert!(starts_bare_and_clause("those permanents gain hexproof"));
        assert!(starts_bare_and_clause(
            "that creature gains haste until end of turn"
        ));
        assert!(starts_bare_and_clause(
            "that creature gets +2/+2 until end of turn"
        ));
        assert!(starts_bare_and_clause("that creature has lifelink"));
        assert!(starts_bare_and_clause("that creature loses flying"));
        assert!(starts_bare_and_clause(
            "that permanent gains indestructible"
        ));
        assert!(starts_bare_and_clause(
            "that land gains indestructible until end of turn"
        ));
        // Token anaphors — "create N tokens. Those tokens gain haste."
        assert!(starts_bare_and_clause("those tokens gain haste"));
        assert!(starts_bare_and_clause(
            "those tokens get +1/+1 until end of turn"
        ));
        assert!(starts_bare_and_clause("those tokens have flying"));
        assert!(starts_bare_and_clause("those tokens lose flying"));
        assert!(starts_bare_and_clause("that token gains haste"));
        assert!(starts_bare_and_clause(
            "that token gets +1/+0 until end of turn"
        ));
        assert!(starts_bare_and_clause("that token has lifelink"));
        assert!(starts_bare_and_clause("that token loses flying"));
    }

    /// CR 608.2c + CR 611.2c: The bare plural pronoun "they" is a valid
    /// anaphoric continuous-clause subject after a bare " and ". Unbreakable
    /// Formation / Overseer of Vault 76 ("put a +1/+1 counter on each [of
    /// those] creature[s] and they gain vigilance until end of turn") and the
    /// multi-keyword list form must all split so the conjunct reaches the
    /// subject-predicate parser. A P/T `they [each] get ...` conjunct splits only
    /// as a complete predicate (Motivated Pony: "... and they get an additional
    /// +2/+2 until end of turn"); one that carries a rider (unless / for each /
    /// where X) stays unsplit, because the split would drop the rider. No printed card
    /// joins "they each get" or a pump with a rider by "and"; the nearest are the separate
    /// sentences of Synchronized Strike ("They each get +2/+2 until end of turn.") and
    /// Rhystic Shield ("They get an additional +0/+2 until end of turn unless any player
    /// pays {2}."). Nor does a printed card join the plain "they get +1/+1", "they get
    /// two poison counters" or "they get an emblem" by "and": the first is worded as in
    /// Savage Offensive's own sentence ("they get +1/+1 until end of turn"), the second
    /// as in That Which Was Compleated ("If you do, they get two poison counters."), and
    /// the emblem string is invented.
    #[test]
    fn bare_and_clause_starts_on_they_anaphoric_continuous_subject() {
        assert!(starts_bare_and_clause(
            "they gain vigilance until end of turn"
        ));
        assert!(starts_bare_and_clause(
            "they gain vigilance, indestructible, and haste until end of turn"
        ));
        assert!(starts_bare_and_clause("they have flying"));
        assert!(starts_bare_and_clause("they lose flying"));
        // Guard: a bare "they" noun-phrase continuation (no continuous verb)
        // must NOT split — e.g. "destroy target creature and they ..." never
        // occurs, but a non-continuous tail must stay un-split here.
        assert!(!starts_bare_and_clause("they attack this turn"));
        assert!(!starts_bare_and_clause("they lose 6 life"));

        // Complete P/T predicates split.
        assert!(starts_bare_and_clause("they get +1/+1 until end of turn"));
        assert!(starts_bare_and_clause(
            "they get an additional +2/+2 until end of turn"
        ));
        assert!(starts_bare_and_clause("they each get +2/+2"));
        // Guard: a rider after the P/T change keeps the conjunct whole.
        assert!(!starts_bare_and_clause(
            "they get +1/+1 until end of turn unless any player pays {2}"
        ));
        assert!(!starts_bare_and_clause(
            "they get +1/+1 for each creature you control"
        ));
        assert!(!starts_bare_and_clause(
            "they get +x/+x until end of turn, where x is the number of creatures you control"
        ));
        // Guard: "get" with a non-P/T object is not a pump predicate.
        assert!(!starts_bare_and_clause("they get two poison counters"));
        assert!(!starts_bare_and_clause("they get an emblem"));
    }

    /// CR 109.3 + CR 201.4b + CR 608.2k: a bare gendered pronoun ("he"/"she"),
    /// which in Oracle text refers to the card itself, followed by a conjugated
    /// continuous / restriction verb is a subject-predicate clause start — the
    /// same guarantee as the singular "it <verb>" arms. Machine Man, Model X-51:
    /// "put a +1/+1 counter on ~ and he gains flying until end of turn". Without
    /// the split the conjunct falls to the imperative-only path and fails closed
    /// to an unimplemented effect named for the pronoun. The verb set mirrors the
    /// singular "it" arms (continuous gains/gets/has/loses + restriction
    /// doesn't/can't/cannot), NOT the plural "they" arm (which admits P/T
    /// "get" only as a complete predicate with no rider).
    #[test]
    fn bare_and_clause_starts_on_gendered_pronoun_subjects() {
        assert!(starts_bare_and_clause("he gains flying until end of turn"));
        assert!(starts_bare_and_clause("she gains flying until end of turn"));
        assert!(starts_bare_and_clause("he gets +1/+1 until end of turn"));
        assert!(starts_bare_and_clause("she has lifelink"));
        assert!(starts_bare_and_clause(
            "he loses all abilities until end of turn"
        ));
        assert!(starts_bare_and_clause("he can't be blocked this turn"));
        assert!(starts_bare_and_clause(
            "she doesn't untap during her next untap step"
        ));
        // CR 608.2c: a source-pronoun damage instruction is its own clause
        // (Aang, Master of Elements: "... counters on him, and he deals 4
        // damage to each opponent").
        assert!(starts_bare_and_clause("she deals 2 damage to any target"));
        // Guard: a gendered pronoun WITHOUT a recognized continuous/restriction
        // or damage verb must NOT split (no false clause boundary).
        assert!(!starts_bare_and_clause("he attacks this turn"));
        assert!(!starts_bare_and_clause("she eventually deals 2 damage"));
    }

    /// CR 104.2b + CR 104.3e + CR 119.7 + CR 119.8: plural-player subject +
    /// "can't"/"cannot" restriction boundary. Admitted subjects are exactly
    /// the forms printed cards feed to this bare-and conjunct boundary:
    /// "players" (Everybody Lives!) and "your opponents" (Angel's Grace,
    /// Celestine Reef's chaos trigger, Courageous Resolve's fateful-hour
    /// list). Sibling player-subject forms must NOT match — no printed card
    /// reaches this boundary with them: bare "opponents can't" (The Bird
    /// Champion) and the Platinum Angel-class compounds are whole-line
    /// statics owned by the `is_cant_win_lose_compound` seam in `oracle.rs`;
    /// singular "your opponent can't" occurs only in stripped reminder text
    /// (Adventurer Beguiler); "each opponent"/"an opponent"/"their
    /// opponents" + "can't" appear in no Oracle text at all.
    #[test]
    fn bare_and_clause_plural_player_restriction_boundary() {
        // Admitted forms, verbatim from the cards that exercise them.
        assert!(starts_bare_and_clause(
            "players can't lose the game or win the game this turn"
        ));
        assert!(starts_bare_and_clause(
            "your opponents can't win the game this turn"
        ));
        assert!(starts_bare_and_clause("your opponents can't win the game"));
        // Excluded sibling subjects — must stay un-split at this boundary.
        assert!(!starts_bare_and_clause("opponents can't win the game"));
        assert!(!starts_bare_and_clause(
            "your opponent can't win the game this turn"
        ));
        assert!(!starts_bare_and_clause(
            "each opponent can't win the game this turn"
        ));
        assert!(!starts_bare_and_clause(
            "an opponent can't win the game this turn"
        ));
        assert!(!starts_bare_and_clause(
            "their opponents can't win the game this turn"
        ));
        // Possessive noun phrase is a continuation, not a player subject.
        assert!(!starts_bare_and_clause(
            "your opponents' creatures can't block this turn"
        ));
        // Admitted subject WITHOUT the restriction predicate must not split
        // via this arm.
        assert!(!starts_bare_and_clause("your opponents gain 2 life"));
    }

    /// CR 601.2c + CR 611.2c: A second `"target <noun>"` conjunct joined by a
    /// bare `" and "` is a fresh clause start (its own target + continuous
    /// modification), not a noun-phrase continuation of the first Pump.
    /// Skulduggery / Monoist Circuit-Feeder: "... target creature you control
    /// gets +1/+1 and target creature an opponent controls gets -1/-1". The
    /// conjugated CM verb (gets/gains/has/loses) after the subject is the
    /// discriminator; a bare noun continuation ("target land") has no such verb.
    #[test]
    fn bare_and_clause_starts_on_second_target_continuous_subject() {
        // Skulduggery's two conjuncts.
        assert!(starts_bare_and_clause(
            "target creature an opponent controls gets -1/-1"
        ));
        assert!(starts_bare_and_clause(
            "target creature you control gets +1/+1"
        ));
        // Monoist Circuit-Feeder's debuff conjunct (X distributes downstream).
        assert!(starts_bare_and_clause(
            "target creature an opponent controls gets -0/-x"
        ));
        // Verb-axis coverage: gains / has / loses.
        assert!(starts_bare_and_clause(
            "target creature an opponent controls gains flying"
        ));
        assert!(starts_bare_and_clause(
            "target creature an opponent controls has flying"
        ));
        assert!(starts_bare_and_clause(
            "target creature an opponent controls loses flying"
        ));
        // NO-REGRESSION negatives:
        // Anaphoric shared-target rider — no fresh "target", must NOT split.
        assert!(!starts_bare_and_clause("gains flying"));
        // Genuine noun-phrase continuation — "target land" with no CM verb.
        assert!(!starts_bare_and_clause("target land"));
        assert!(!starts_bare_and_clause("target creature you control"));
    }

    /// CR 601.2c + CR 115.6 — H-3a.1 (H-3 case map: COMMA JOIN + the
    /// "up to one other target" subject; the full case -> row table lives on
    /// `h3_case_map_comma_and_and_join_rider_and_duration` in
    /// `oracle_effect/tests.rs`).
    ///
    /// Each instance of the word "target" is a separate announced choice
    /// (CR 601.2c) and "up to one" admits zero (CR 115.6), so a comma before
    /// such a conjunct is a clause boundary, not a predicate-list comma.
    #[test]
    fn targeted_pt_conjunct_starts_after_comma() {
        assert_eq!(
            clause_texts("target creature gets +3/+3, up to one other target creature gets +2/+2"),
            vec![
                "target creature gets +3/+3".to_string(),
                "up to one other target creature gets +2/+2".to_string(),
            ],
            "CR 601.2c: the second `target` instance opens its own clause"
        );
    }

    /// CR 601.2c + CR 115.6 — H-3a.2 (H-3 case map: ", and" JOIN).
    #[test]
    fn targeted_pt_conjunct_starts_after_comma_and() {
        let chunks = clause_texts(
            "target creature gets +3/+3, up to one other target creature gets +2/+2, and up to one other target creature gets +1/+1",
        );
        assert_eq!(
            chunks.len(),
            3,
            "three announced target instances, three clauses: {chunks:?}"
        );
    }

    /// CR 601.2c + CR 115.6 — H-3a.3 (H-3 case map: bare " and " JOIN + the
    /// "another target" subject).
    #[test]
    fn another_target_pt_conjunct_starts_after_bare_and() {
        assert!(starts_bare_and_clause("another target creature gets -2/-0"));
        assert!(starts_bare_and_clause(
            "up to one other target creature gets +1/+1"
        ));
    }

    /// H-3a.N1 — HOSTILE NEIGHBOUR (Jump Scare). A predicate list hangs off ONE
    /// subject: "gains flying" and "becomes a Horror ..." announce no target of
    /// their own, so neither may open a targeted conjunct. The new recognizer
    /// declines them at its SUBJECT prefix.
    ///
    /// The row deliberately does NOT assert a chunk count, and does not assert
    /// anything about the ", and becomes ..." tail. MEASURED at PHASE_BASE:
    /// `split_clause_sequence` already bisects this sentence, and
    /// `starts_bare_and_clause("becomes a horror enchantment creature ...")` is
    /// already TRUE — the pre-existing carried-subject animation arm
    /// (CR 205.1b + CR 613.1d) admits it on purpose, and the chunks re-merge
    /// onto the carried subject downstream, so Jump Scare's export is ONE
    /// `GenericEffect` on both sides. Phase 6 neither creates nor removes that
    /// boundary, so asserting a count or that tail here would make the row a
    /// claim about someone else's arm. The one-node reading is asserted where
    /// it is actually a game fact — at the effect layer, by
    /// `jump_scare_predicate_list_announces_no_second_target` in
    /// `tests/integration/arm_the_cathars_conjunct_anaphor_p6.rs`.
    ///
    /// PAIR: **NONE — this row is NON-DISCRIMINATING, measured.** Its input
    /// carries no `"target "` subject, and EVERY arm of
    /// `starts_targeted_pt_conjunct_lower` requires that prefix before any
    /// later step is reached. So no recognizer-internal mutation can move this
    /// row: dropping the P/T-modifier requirement leaves it GREEN `[measured]`,
    /// and narrowing the segment bound cannot reach it either — both fail at
    /// the subject prefix first. It is kept as a guard against a future
    /// widening of that prefix, and must not be read as a strict row. The
    /// red-at-base POSITIVE for this function is
    /// `another_target_pt_conjunct_starts_after_bare_and` (H-3a.3), and the
    /// P/T-modifier discriminator lives on H-3a.N2.
    #[test]
    fn predicate_list_continuations_do_not_open_a_conjunct() {
        assert!(!starts_bare_and_clause("gains flying"));
    }

    /// H-3a.N2 — HOSTILE NEIGHBOUR, and the row that carries M-7's
    /// discriminator. The recognizer's discriminator is a P/T modifier right
    /// after THIS conjunct's " gets "; a conjunct that announces its own
    /// target but modifies something else is left un-split.
    ///
    /// PAIR: M-7 (`parse_pt_modifier` -> `nom::combinator::rest`). The second
    /// assertion is the one M-7 moves: " gets " IS present, so the search
    /// reaches the modifier step, and only the modifier step rejects it.
    #[test]
    fn keyword_conjunct_on_other_target_not_split() {
        assert!(!starts_bare_and_clause(
            "up to one other target creature gains flying"
        ));
        assert!(!starts_bare_and_clause(
            "up to one other target creature gets a +1/+1 counter"
        ));
    }

    /// H-3a.N3 — HOSTILE NEIGHBOUR (Joust). The search is bounded to THIS
    /// conjunct, so a LATER sentence's " gets " is never pulled back onto this
    /// subject and a two-target declaration is not bisected.
    ///
    /// PAIR: M-8 (remove `.` from the recognizer's `take_till` bound).
    #[test]
    fn later_sentence_gets_not_pulled_back() {
        assert!(!starts_bare_and_clause(
            "target creature you don\'t control. the creature you control gets +2/+1"
        ));
    }

    /// CR 102.2 + CR 119.3 + CR 121.1 + CR 608.2c: A second "each opponent"/"each
    /// player" conjunct joined by a bare " and " is a fresh player-scoped clause
    /// start when followed by a conjugated player-action verb. Slitherwisp ("you
    /// draw a card and each opponent loses 1 life"), Curry Favor, Disinformation
    /// Campaign, Bad Deal, Clockwork Fox. The conjugated verb immediately after
    /// the subject is the discriminator; a bare-noun continuation (Goblin
    /// Chainwhirler's "and each creature you control") has no such verb.
    #[test]
    fn bare_and_clause_starts_on_each_player_predicate_subject() {
        // Verb-axis coverage for "each opponent".
        assert!(starts_bare_and_clause("each opponent loses 1 life"));
        assert!(starts_bare_and_clause("each opponent discards a card"));
        assert!(starts_bare_and_clause("each opponent discards two cards"));
        assert!(starts_bare_and_clause("each opponent draws a card"));
        assert!(starts_bare_and_clause("each opponent loses x life"));
        // "each player" subject.
        assert!(starts_bare_and_clause("each player loses 2 life"));
        // NO-REGRESSION negatives:
        // Bare-noun continuation — no conjugated player-action verb.
        assert!(!starts_bare_and_clause("each creature you control"));
        // Goblin Chainwhirler — "each opponent" with no verb before "and each
        // creature ...": immediate-tag cannot match a downstream verb.
        assert!(!starts_bare_and_clause(
            "each opponent and each creature you control"
        ));
        // Possessive noun phrase — not a predicate clause.
        assert!(!starts_bare_and_clause("each opponent's creatures"));
    }

    /// CR 608.2c + CR 122.1: a bare "remove <quantity> <type> counter[s] …"
    /// conjunct is an independent clause start (Amy Pond's "choose a suspended
    /// card you own and remove that many time counters from it"). The "counter"
    /// token within the conjunct is the discriminator; a non-counter "remove …"
    /// continuation (Gustcloak's "remove it from combat") is left un-split.
    #[test]
    fn bare_and_clause_starts_on_remove_counter() {
        assert!(starts_bare_and_clause(
            "remove that many time counters from it"
        ));
        assert!(starts_bare_and_clause("remove a +1/+1 counter"));
        assert!(starts_bare_and_clause("remove two time counters from it"));
        // NO-REGRESSION negatives: non-counter "remove …" conjuncts stay un-split.
        assert!(!starts_bare_and_clause("remove it from combat"));
        assert!(!starts_bare_and_clause(
            "remove that creature from the game"
        ));
        // The counter token must be in THIS conjunct, not a later one: a
        // non-counter "remove" segment whose downstream conjunct mentions a
        // "counter" must not false-split.
        assert!(!starts_bare_and_clause(
            "remove it from combat and counter target spell"
        ));
    }

    /// Regression evidence for the four cards flagged in the §C parse-diff
    /// report (Magma Pummeler, Midnight Oil, Ventifact Bottle, Jumbo Imp).
    /// Each card's "and remove … counter" conjunct IS a genuine independent
    /// instruction in the Oracle text, so splitting it is semantically correct
    /// and improves coverage — the pre-PR parse silently dropped the counter
    /// removal from all four. These asserts document the INTENDED behavior and
    /// serve as evidence that the drift is expected, not a regression.
    #[test]
    fn remove_counter_split_expected_drift_cards() {
        // Magma Pummeler: "prevent that damage and remove that many +1/+1
        // counters from it" — conjunct passed to starts_bare_and_clause.
        assert!(starts_bare_and_clause(
            "remove that many +1/+1 counters from it"
        ));
        // Midnight Oil: "draw an additional card and remove two hour counters
        // from this enchantment" — counter-removal is a separate instruction.
        assert!(starts_bare_and_clause(
            "remove two hour counters from this enchantment"
        ));
        // Ventifact Bottle: "tap it and remove all charge counters from it".
        assert!(starts_bare_and_clause("remove all charge counters from it"));
        // Jumbo Imp: "roll a six-sided die and remove a number of +1/+1
        // counters from this creature equal to the result".
        assert!(starts_bare_and_clause(
            "remove a number of +1/+1 counters from this creature equal to the result"
        ));
    }

    /// CR 122.1 + CR 109.5 (issue #4733): a bare "gets a/an/N <kind> counter[s]"
    /// conjunct is a carried-subject player-counter clause that must split so it
    /// inherits the prior conjunct's `player_scope` (Vraska's Fall: "Each opponent
    /// sacrifices … and gets a poison counter"). The split predicate reuses
    /// `try_parse_player_counter`, so it accepts exactly the lowerer's set
    /// (poison/experience/rad/ticket) and rejects energy (→ GainEnergy), object
    /// P/T counters, and non-player "charge" counters — the split set can't
    /// diverge from what the chunk parser will accept.
    #[test]
    fn gets_player_counter_clause_splits() {
        // Player counters the lowerer accepts → split so the scope carries.
        assert!(starts_bare_and_clause("gets a poison counter"));
        assert!(starts_bare_and_clause("gets three experience counters"));
        assert!(starts_bare_and_clause("gets a rad counter"));
        assert!(starts_bare_and_clause("gets a ticket counter"));
        // Energy is NOT a player counter (lowers to GainEnergy) → must not split.
        assert!(!starts_bare_and_clause("gets an energy counter"));
        // Object counters must not split.
        assert!(!starts_bare_and_clause("gets a +1/+1 counter"));
        assert!(!starts_bare_and_clause("gets a charge counter"));
        // Bare pump → no counter token at all.
        assert!(!starts_bare_and_clause("gets +2/+0 until end of turn"));
    }

    /// CR 122.1 + CR 109.5 (issue #4733): end-to-end — Vraska's Fall's "and gets a
    /// poison counter" conjunct must carry the "each opponent" `player_scope`, so
    /// the counter is given to each opponent (not the source's controller).
    #[test]
    fn vraska_fall_poison_scoped_to_each_opponent() {
        use crate::types::ability::{Effect, PlayerFilter};
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Each opponent sacrifices a creature or planeswalker of their choice and gets a poison counter.",
            "Vraska's Fall",
            &[],
            &["Instant".to_string()],
            &[],
        );
        let root = &parsed.abilities[0];
        assert!(
            matches!(*root.effect, Effect::Sacrifice { .. }),
            "root should be the sacrifice, got {:?}",
            root.effect
        );
        assert_eq!(root.player_scope, Some(PlayerFilter::Opponent));
        let sub = root
            .sub_ability
            .as_ref()
            .expect("poison counter must be a sub_ability of the sacrifice");
        assert!(
            matches!(*sub.effect, Effect::GivePlayerCounter { .. }),
            "sub should give a player counter, got {:?}",
            sub.effect
        );
        assert_eq!(
            sub.player_scope,
            Some(PlayerFilter::Opponent),
            "the poison sub must carry player_scope: Opponent so each opponent (not the controller) gets the counter"
        );
    }

    /// CR 102.2 + CR 608.2c: end-to-end chunk split. The "you draw ... and each
    /// opponent <verb> ..." compound must split into TWO chunks (previously the
    /// player-scoped conjunct was swallowed by the first effect and dropped).
    /// Goblin Chainwhirler's bare-noun "and each creature you control" must stay
    /// ONE chunk (no conjugated verb → no split).
    #[test]
    fn bare_and_splits_each_player_predicate_conjunct() {
        assert_eq!(
            clause_texts("you draw a card and each opponent loses 1 life"),
            vec!["you draw a card", "each opponent loses 1 life"]
        );
        assert_eq!(
            clause_texts("you draw two cards and each opponent discards two cards"),
            vec!["you draw two cards", "each opponent discards two cards"]
        );
        // No-regression: Goblin Chainwhirler stays a single DamageAll chunk.
        assert_eq!(
            clause_texts("deals 1 damage to each opponent and each creature you control"),
            vec!["deals 1 damage to each opponent and each creature you control"]
        );
    }

    /// CR 602.5 + CR 611.2c: Skulduggery — symmetric dual-target pump. The
    /// bare `" and "` between the two `"target creature ... gets +/-"` conjuncts
    /// must split so BOTH Pumps survive; previously the second (opponent-debuff)
    /// conjunct was swallowed by the first Pump and dropped. Conjunct 2's
    /// "an opponent controls" resolves the target's controller to
    /// `ControllerRef::Opponent`. Pump carries no duration field — the leading
    /// "Until end of turn," applies at resolution (Pump defaults to until end of
    /// turn), so this test asserts only the two Pump shapes + controllers.
    #[test]
    fn skulduggery_parses_both_pump_targets() {
        use super::super::parse_effect_chain;

        // Real Oracle text (AtomicCards.json), leading "Until end of turn,".
        let def = parse_effect_chain(
            "Until end of turn, target creature you control gets +1/+1 and target creature an opponent controls gets -1/-1.",
            AbilityKind::Spell,
        );

        let mut pumps: Vec<(&PtValue, &PtValue, &TargetFilter)> = Vec::new();
        let mut node = Some(&def);
        while let Some(d) = node {
            if let Effect::Pump {
                power,
                toughness,
                target,
            } = &*d.effect
            {
                pumps.push((power, toughness, target));
            }
            node = d.sub_ability.as_deref();
        }

        assert_eq!(
            pumps.len(),
            2,
            "Skulduggery must produce TWO Pumps (second conjunct was dropped before the fix); got {pumps:?}"
        );

        // Conjunct 1: +1/+1 on a creature you control.
        let (p0, t0, tgt0) = pumps[0];
        assert_eq!(*p0, PtValue::Fixed(1));
        assert_eq!(*t0, PtValue::Fixed(1));
        let TargetFilter::Typed(f0) = tgt0 else {
            panic!("conjunct 1 target should be Typed, got {tgt0:?}");
        };
        assert_eq!(f0.controller, Some(ControllerRef::You));

        // Conjunct 2: -1/-1 on a creature an opponent controls (the dropped one).
        let (p1, t1, tgt1) = pumps[1];
        assert_eq!(*p1, PtValue::Fixed(-1));
        assert_eq!(*t1, PtValue::Fixed(-1));
        let TargetFilter::Typed(f1) = tgt1 else {
            panic!("conjunct 2 target should be Typed, got {tgt1:?}");
        };
        assert_eq!(
            f1.controller,
            Some(ControllerRef::Opponent),
            "conjunct 2 must target an opponent's creature"
        );
    }

    /// CR 102.2 + CR 119.3 + CR 121.1 + CR 608.2c: full-card discriminating gate
    /// for the bare-and "each opponent/player <verb>" split. Slitherwisp ("you
    /// draw a card and each opponent loses 1 life"), Curry Favor (where-X bound to
    /// BOTH conjuncts), Bad Deal (each-opponent discards two). Before the fix the
    /// second conjunct was swallowed by the first effect and the player-scoped
    /// half (life loss / discard) was dropped entirely.
    #[test]
    fn each_player_predicate_conjunct_parses_end_to_end() {
        use super::super::parse_effect_chain;
        use crate::types::ability::PlayerFilter;

        // --- Slitherwisp: Draw (controller) + LoseLife (opponent, amount 1). ---
        let def = parse_effect_chain(
            "You draw a card and each opponent loses 1 life.",
            AbilityKind::Spell,
        );
        let mut nodes: Vec<&AbilityDefinition> = Vec::new();
        let mut node = Some(&def);
        while let Some(d) = node {
            nodes.push(d);
            node = d.sub_ability.as_deref();
        }
        let has_draw = nodes
            .iter()
            .any(|d| matches!(&*d.effect, Effect::Draw { .. }));
        assert!(
            has_draw,
            "Slitherwisp must keep the controller Draw: {nodes:?}"
        );
        let lose = nodes
            .iter()
            .find(|d| matches!(&*d.effect, Effect::LoseLife { .. }))
            .expect("Slitherwisp's each-opponent LoseLife conjunct was dropped before the fix");
        assert_eq!(
            lose.player_scope,
            Some(PlayerFilter::Opponent),
            "life loss is scoped to each opponent"
        );
        let Effect::LoseLife { amount, .. } = &*lose.effect else {
            unreachable!()
        };
        assert_eq!(*amount, QuantityExpr::Fixed { value: 1 });

        // --- Curry Favor: GainLife{Knights} + LoseLife{opponent, X=Knights}. ---
        let def = parse_effect_chain(
            "You gain X life and each opponent loses X life, where X is the number of Knights you control.",
            AbilityKind::Spell,
        );
        let mut nodes: Vec<&AbilityDefinition> = Vec::new();
        let mut node = Some(&def);
        while let Some(d) = node {
            nodes.push(d);
            node = d.sub_ability.as_deref();
        }
        let gain = nodes
            .iter()
            .find(|d| matches!(&*d.effect, Effect::GainLife { .. }))
            .expect("Curry Favor must keep the controller GainLife conjunct");
        let lose = nodes
            .iter()
            .find(|d| matches!(&*d.effect, Effect::LoseLife { .. }))
            .expect("Curry Favor's each-opponent LoseLife conjunct was dropped before the fix");
        assert_eq!(
            lose.player_scope,
            Some(PlayerFilter::Opponent),
            "life loss is scoped to each opponent"
        );
        // where-X binds to BOTH conjuncts: neither amount is a bare Fixed(0).
        let Effect::GainLife {
            amount: gain_amt, ..
        } = &*gain.effect
        else {
            unreachable!()
        };
        let Effect::LoseLife {
            amount: lose_amt, ..
        } = &*lose.effect
        else {
            unreachable!()
        };
        assert_ne!(
            *gain_amt,
            QuantityExpr::Fixed { value: 0 },
            "X must bind on the gain conjunct (got {gain_amt:?})"
        );
        assert_ne!(
            *lose_amt,
            QuantityExpr::Fixed { value: 0 },
            "X must bind on the loss conjunct (got {lose_amt:?})"
        );
        assert_eq!(
            gain_amt, lose_amt,
            "both conjuncts share the same where-X quantity"
        );

        // --- Bad Deal: each-opponent Discard (count 2, opponent scope) present. ---
        let def = parse_effect_chain(
            "You draw two cards and each opponent discards two cards. You lose 2 life and each opponent loses 4 life.",
            AbilityKind::Spell,
        );
        let mut nodes: Vec<&AbilityDefinition> = Vec::new();
        let mut node = Some(&def);
        while let Some(d) = node {
            nodes.push(d);
            node = d.sub_ability.as_deref();
        }
        let discard = nodes
            .iter()
            .find(|d| matches!(&*d.effect, Effect::Discard { .. }))
            .expect("Bad Deal's each-opponent Discard conjunct was dropped before the fix");
        assert_eq!(
            discard.player_scope,
            Some(PlayerFilter::Opponent),
            "discard is scoped to each opponent"
        );
        let Effect::Discard { count, .. } = &*discard.effect else {
            unreachable!()
        };
        assert_eq!(*count, QuantityExpr::Fixed { value: 2 });
    }

    /// CR 611.2c: No-regression guard for the shared-target rider shape. A
    /// "gets +1/+1 and gains <kw>" rider with NO second "target" must stay a
    /// SINGLE shared-target continuous effect — one `GenericEffect` whose one
    /// target (Typed Creature you control) carries both the P/T and keyword
    /// modifications — and must NOT be split into a second targeted clause. The
    /// new `starts_target_continuous_clause_lower` arm only fires on a fresh
    /// "target <noun>" after the bare " and "; this rider's "gains flying ..."
    /// remainder has no such "target", so the arm must leave it un-split.
    #[test]
    fn shared_target_pump_then_keyword_rider_is_not_split() {
        use super::super::parse_effect_chain;

        let def = parse_effect_chain(
            "Target creature you control gets +1/+1 and gains flying until end of turn.",
            AbilityKind::Spell,
        );

        // Exactly one effect node — not split into two targeted clauses.
        let mut effects: Vec<&AbilityDefinition> = Vec::new();
        let mut node = Some(&def);
        while let Some(d) = node {
            effects.push(d);
            node = d.sub_ability.as_deref();
        }
        assert_eq!(
            effects.len(),
            1,
            "rider must stay a single shared-target clause, got {effects:?}"
        );

        let Effect::GenericEffect {
            static_abilities,
            target,
            ..
        } = &*effects[0].effect
        else {
            panic!(
                "rider should lower to one GenericEffect, got {:?}",
                effects[0].effect
            );
        };

        // ONE shared target — Typed Creature you control (not a second target).
        let Some(TargetFilter::Typed(f)) = target else {
            panic!("rider target should be a single Typed filter, got {target:?}");
        };
        assert_eq!(f.controller, Some(ControllerRef::You));

        // The single target carries BOTH the P/T pump and the keyword grant.
        assert_eq!(static_abilities.len(), 1);
        let mods = &static_abilities[0].modifications;
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::AddPower { value: 1 })),
            "missing +1 power on shared target: {mods:?}"
        );
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::AddKeyword { keyword } if *keyword == Keyword::Flying)),
            "missing flying keyword on shared target: {mods:?}"
        );
    }

    /// CR 702: "The same is true for <keyword list>." — Odric, Lunarch
    /// Marshal's exact 12-keyword continuation sentence parses into the full
    /// keyword list (Oxford-comma form with a trailing "and").
    #[test]
    fn same_is_true_continuation_parses_full_keyword_list() {
        let keywords = try_parse_same_is_true_continuation(
            "The same is true for flying, deathtouch, double strike, haste, hexproof, \
             indestructible, lifelink, menace, reach, skulk, trample, and vigilance.",
        )
        .expect("Odric continuation must parse");
        assert_eq!(keywords.len(), 12);
        assert_eq!(keywords[0], Keyword::Flying);
        assert_eq!(keywords[2], Keyword::DoubleStrike);
        assert_eq!(keywords[9], Keyword::Skulk);
        assert_eq!(keywords[11], Keyword::Vigilance);
    }

    /// A two-keyword "X and Y" form (no comma) parses both.
    #[test]
    fn same_is_true_continuation_parses_two_keyword_and_form() {
        let keywords =
            try_parse_same_is_true_continuation("The same is true for flying and trample.")
                .expect("two-keyword form must parse");
        assert_eq!(keywords, vec![Keyword::Flying, Keyword::Trample]);
    }

    /// A sentence that is not a "the same is true for" clause must not match.
    #[test]
    fn same_is_true_continuation_rejects_unrelated_sentence() {
        assert!(try_parse_same_is_true_continuation("Draw a card.").is_none());
    }

    /// A trailing non-keyword tail aborts the match — the clause must be a
    /// pure keyword list.
    #[test]
    fn same_is_true_continuation_rejects_trailing_non_keyword() {
        assert!(try_parse_same_is_true_continuation(
            "The same is true for flying when you attack."
        )
        .is_none());
    }

    // --- combat_requirement_conjunct_prepend: anchor-start arm (CR 508.1d / 509.1c) ---

    /// A chunk that BEGINS with the gain/get verb at offset 0 (subject already
    /// lifted by the enclosing compound-subject distribution) yields an empty
    /// prepend so the trailing combat-requirement conjunct still splits.
    #[test]
    fn combat_requirement_anchor_start_gain_haste() {
        assert_eq!(
            combat_requirement_conjunct_prepend(
                "gain haste until end of turn",
                "attack this turn if able"
            ),
            Some(String::new())
        );
    }

    /// Anchor-start with a "gains"-conjugated verb and a "must be blocked"
    /// standalone combat requirement remainder.
    #[test]
    fn combat_requirement_anchor_start_gains_must_be_blocked() {
        assert_eq!(
            combat_requirement_conjunct_prepend(
                "gains lifelink until end of turn",
                "must be blocked this turn"
            ),
            Some(String::new())
        );
    }

    /// Regression: a leading-space subject case still returns a non-empty
    /// prepend (targeted subject → anaphor "it ").
    #[test]
    fn combat_requirement_leading_space_subject_unchanged() {
        assert_eq!(
            combat_requirement_conjunct_prepend(
                "target creature gets +1/+1",
                "attacks this turn if able"
            ),
            Some("it ".to_string())
        );
    }

    /// Negative: a non-gain/get verb head with a combat-requirement remainder
    /// does not match (no continuous predicate to anchor on).
    #[test]
    fn combat_requirement_anchor_start_rejects_non_pump_verb() {
        assert_eq!(
            combat_requirement_conjunct_prepend("draw a card", "attack this turn if able"),
            None
        );
    }

    // --- split_clause_sequence: compound-subject-each sticky suppression (CR 109.5 / 115.1) ---

    /// The object-axis compound subject "~ and that creature each <body>" stays
    /// as a SINGLE chunk even though the body has internal " and "s.
    #[test]
    fn compound_subject_each_object_axis_one_chunk() {
        let input = "~ and that creature each get +2/+0 and gain haste until end of turn and attack this turn if able";
        let chunks = clause_texts(input);
        assert_eq!(chunks.len(), 1, "expected one chunk, got {chunks:?}");
        assert_eq!(chunks[0], input);
    }

    /// Negative control: a normal "you <verb> ... and <verb> ..." compound where
    /// the remainder does NOT start with a "<noun> each " distribution head must
    /// still split at the bare " and " — the sticky suppression must not engage.
    #[test]
    fn compound_subject_each_negative_control_splits() {
        let chunks = clause_texts("you draw a card and create a Treasure token");
        assert!(
            chunks.len() > 1,
            "expected a split (sticky must not engage), got single chunk: {chunks:?}"
        );
    }

    /// CR 603.12 + CR 115.1: an object-axis compound subject introduced by an
    /// "if you do," reflexive connector still stays one chunk — the
    /// sticky-detection strips the leading connector before the subject test.
    #[test]
    fn compound_subject_each_reflexive_connector_object_axis_one_chunk() {
        let input = "if you do, ~ and that creature each get +2/+0 and gain haste until end of turn and attack this turn if able";
        let chunks = clause_texts(input);
        assert_eq!(chunks.len(), 1, "expected one chunk, got {chunks:?}");
        assert_eq!(chunks[0], input);
    }

    /// CR 603.12 + CR 109.5: a player-axis compound subject introduced by a
    /// "when you do," connector stays one chunk despite the internal " and ".
    #[test]
    fn compound_subject_each_reflexive_connector_player_axis_one_chunk() {
        let input = "when you do, you and that player each draw a card and lose 1 life";
        let chunks = clause_texts(input);
        assert_eq!(chunks.len(), 1, "expected one chunk, got {chunks:?}");
        assert_eq!(chunks[0], input);
    }

    /// Negative: a reflexive "if you do," frame whose body is NOT a compound
    /// subject distribution still splits at the bare " and " — the connector
    /// strip must not spuriously engage the sticky suppression.
    #[test]
    fn compound_subject_each_reflexive_connector_negative_splits() {
        let chunks = clause_texts("if you do, draw a card and create a Treasure token");
        assert!(
            chunks.len() > 1,
            "expected a split (sticky must not engage), got single chunk: {chunks:?}"
        );
    }

    /// Build a private-look (`reveal: false`) peek `Dig` matching the shape a
    /// "look at the top N cards" clause lowers to before any exile follow-on.
    fn make_peek_dig() -> Effect {
        Effect::Dig {
            player: TargetFilter::Controller,
            count: QuantityExpr::Fixed { value: 4 },
            destination: None,
            keep_count: None,
            keep_count_expr: None,
            up_to: false,
            filter: TargetFilter::Any,
            rest_destination: None,
            rest_remainder: crate::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Preserve,
            reveal: false,
            enter_tapped: false,
            enters_attacking: false,
            source: DigSource::Library,
            enter_with_counters: vec![],
            second_keep: None,
            constraint: None,
        }
    }

    /// #1146: "exile one of them face down" after a private `Dig` is recognized
    /// as the Gonti-class continuation (not the wholesale impulse `ExileTop`).
    #[test]
    fn exile_one_of_them_face_down_recognized_after_peek_dig() {
        let dig = make_peek_dig();
        let result = parse_followup_continuation_ast(
            "Exile one of them face down.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::ExileLookedAtCardsFaceDown {
                count: 1,
                enter_with_counters: Vec::new(),
            }),
            "the Gonti-class exile-the-dug-card clause must be recognized"
        );
    }

    /// #1146: the variant phrasing "exile one of those cards face down" maps to
    /// the same continuation.
    #[test]
    fn exile_one_of_those_cards_face_down_recognized_after_peek_dig() {
        let dig = make_peek_dig();
        let result = parse_followup_continuation_ast(
            "Exile one of those cards face down.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::ExileLookedAtCardsFaceDown {
                count: 1,
                enter_with_counters: Vec::new(),
            })
        );
    }

    /// #5631 (The Dragon-Kami Reborn): a CR 122.1 counter rider between "face
    /// down" and the clause end is accepted, and its counter is captured so the
    /// fusion can place it on the CHOSEN dug card. Before this, the counter
    /// rider made the recognizer decline and the clause silently exiled the
    /// trigger source itself (the #1146 shape).
    #[test]
    fn exile_one_of_them_face_down_with_counter_rider_captures_counters() {
        let (count, entries) = parse_exile_n_of_them_face_down(
            "exile one of them face down with a hatching counter on it",
        )
        .expect("the counter-rider form must still be recognized");
        assert_eq!(count, 1);
        assert_eq!(
            entries,
            vec![(
                crate::types::counter::parse_counter_type("hatching"),
                QuantityExpr::Fixed { value: 1 }
            )],
            "the hatching-counter rider must be captured for the fusion to thread"
        );
    }

    /// The bare Gonti form recognizes with NO counters — a match with an empty
    /// rider list, distinct from a decline.
    #[test]
    fn exile_one_of_them_face_down_bare_form_has_no_counters() {
        assert_eq!(
            parse_exile_n_of_them_face_down("exile one of them face down"),
            Some((1, Vec::new())),
            "the bare form is a match with no counter rider"
        );
    }

    /// CR 400.3: the owner possessive does not decide whether "in a random order" is read.
    #[test]
    fn put_the_rest_on_the_bottom_reads_random_order_for_every_library_possessive() {
        for text in [
            "put the rest on the bottom of your library in a random order",
            "put the rest on the bottom of their library in a random order",
            "put the rest on the bottom of that library in a random order.",
            "put the rest on the bottom of that player's library in a random order",
            "put the rest of the cards on the bottom of your library in a random order.",
            "put the rest of those cards on the bottom of your library in a random order.",
            "put the rest of the cards revealed this way on the bottom of your library in a random order",
        ] {
            assert_eq!(
                parse_put_rest_on_bottom_line(text)
                    .ok()
                    .map(|(_, order)| order),
                Some(DigRestOrder::Random),
                "{text}"
            );
        }
        assert_eq!(
            parse_put_rest_on_bottom_line("put the rest on the bottom of their library")
                .ok()
                .map(|(_, order)| order),
            Some(DigRestOrder::Preserve)
        );
        // "of the revealed cards" names another pile; the same line without the
        // qualifier parses.
        assert!(parse_put_rest_on_bottom_line(
            "put the rest of the revealed cards on the bottom of your library in a random order"
        )
        .is_err());
        assert!(parse_put_rest_on_bottom_line(
            "put the rest on the bottom of your library in a random order"
        )
        .is_ok());
    }

    /// CR 401.4: "in any order" is the owner's arrangement instruction on the
    /// whole-line continuation combinator itself, and stays distinct from the
    /// randomized "in a random order" mapping pinned above.
    #[test]
    fn put_the_rest_on_the_bottom_reads_any_order_as_player_choice() {
        for text in [
            "put the rest on the bottom of your library in any order",
            "put the rest on the bottom of their library in any order",
            "put the rest on the bottom of that library in any order.",
            "put the rest on the bottom of that player's library in any order",
            "put the rest of the cards on the bottom of your library in any order",
            "put the rest of those cards on the bottom of your library in any order",
            "put the rest of the cards revealed this way on the bottom of your library in any order.",
        ] {
            assert_eq!(
                parse_put_rest_on_bottom_line(text)
                    .ok()
                    .map(|(_, order)| order),
                Some(DigRestOrder::PlayerChoice),
                "{text}"
            );
        }
    }

    /// CR 608.2c: an instruction about the kept card alone does not hide the
    /// Dig from a later "put the rest"; the same effect about anything else does.
    #[test]
    fn dig_lookback_skips_only_instructions_about_the_kept_card() {
        let effect_of = |text: &str| {
            *super::super::parse_effect_chain(text, AbilityKind::Spell)
                .effect
                .clone()
        };
        let grant = |affected: TargetFilter| {
            // Withstand Death.
            let mut effect = effect_of("Target creature gains indestructible until end of turn.");
            let Effect::GenericEffect {
                static_abilities,
                target,
                ..
            } = &mut effect
            else {
                panic!("expected a keyword grant");
            };
            *target = Some(affected.clone());
            for def in static_abilities.iter_mut() {
                def.affected = Some(affected.clone());
            }
            effect
        };

        assert!(clause_is_dig_lookback_transparent(&grant(
            TargetFilter::ParentTarget
        )));
        assert!(clause_is_dig_lookback_transparent(&Effect::Transform {
            target: TargetFilter::ParentTarget,
            scope: EffectScope::Single,
        }));
        // Magnetic Theft.
        let mut attach = effect_of("Attach target Equipment to target creature.");
        let Effect::Attach { attachment, .. } = &mut attach else {
            panic!("expected an attach");
        };
        *attachment = TargetFilter::ParentTarget;
        assert!(clause_is_dig_lookback_transparent(&attach));

        assert!(!clause_is_dig_lookback_transparent(&grant(
            TargetFilter::SelfRef
        )));
        assert!(!clause_is_dig_lookback_transparent(&effect_of(
            "You gain 3 life."
        )));

        // Ellywick Tumblestrum: the life gain keeps the bottom move its own step.
        let ellywick = super::super::parse_effect_chain(
            "Look at the top six cards of your library. You may reveal a creature card from \
             among them and put it into your hand. If it's legendary, you gain 3 life. Put the \
             rest on the bottom of your library in a random order.",
            AbilityKind::Spell,
        );
        assert!(
            matches!(
                *ellywick.effect,
                Effect::Dig {
                    destination: Some(Zone::Hand),
                    ..
                }
            ),
            "{ellywick:#?}"
        );
        let mut tail = &ellywick;
        while let Some(sub) = tail.sub_ability.as_deref() {
            tail = sub;
        }
        assert!(
            matches!(*tail.effect, Effect::PutAtLibraryPosition { .. }),
            "{ellywick:#?}"
        );
    }

    /// Black Cat, Cunning Thief: the number axis is the shared `parse_number`, so "two"
    /// recognizes with count 2 — and a zero count is not an exile instruction.
    #[test]
    fn exile_two_of_them_face_down_captures_the_count() {
        assert_eq!(
            parse_exile_n_of_them_face_down("exile two of them face down"),
            Some((2, Vec::new()))
        );
        assert_eq!(
            parse_exile_n_of_them_face_down("exile three of those cards face down"),
            Some((3, Vec::new()))
        );
        assert!(parse_exile_n_of_them_face_down("exile 0 of them face down").is_none());
    }

    /// Black Cat: "exile two of them face down" after a private `Dig` is the plural
    /// continuation, carrying its count.
    #[test]
    fn exile_two_of_them_face_down_recognized_after_peek_dig() {
        let dig = make_peek_dig();
        let result = parse_followup_continuation_ast(
            "Exile two of them face down.",
            &dig,
            &mut ParseContext::default(),
        );
        assert_eq!(
            result,
            Some(ContinuationAst::ExileLookedAtCardsFaceDown {
                count: 2,
                enter_with_counters: Vec::new(),
            })
        );
    }

    /// Black Cat: applying the plural continuation keeps `count` cards, not one.
    #[test]
    fn exile_two_of_them_face_down_patches_keep_count_two() {
        let mut defs = vec![AbilityDefinition::new(
            AbilityKind::Spell,
            make_dig_effect(),
        )];
        let env = env_for(&defs);
        apply_clause_continuation(
            &mut defs,
            ContinuationAst::ExileLookedAtCardsFaceDown {
                count: 2,
                enter_with_counters: Vec::new(),
            },
            None,
            AbilityKind::Spell,
            &env,
        );
        let Effect::Dig {
            keep_count,
            up_to,
            destination,
            ..
        } = &*defs[0].effect
        else {
            panic!("expected patched Dig, got {:?}", defs[0].effect);
        };
        assert_eq!(*keep_count, Some(2));
        assert!(!*up_to, "\"exile two\" is exactly two, not up to two");
        assert_eq!(*destination, Some(Zone::Exile));
        assert!(matches!(
            defs[0].sub_ability.as_deref().map(|d| &*d.effect),
            Some(Effect::HideawayConceal { .. })
        ));
    }

    /// #1146 scope guard: the recognizer requires the "face down" CR 406.3
    /// marker — a "one of them" clause WITHOUT it is NOT this continuation, so a
    /// card with different selection semantics is not mis-fused.
    #[test]
    fn exile_one_of_them_without_face_down_is_not_gonti_continuation() {
        assert!(
            parse_exile_n_of_them_face_down("exile one of them").is_none(),
            "without the 'face down' marker this is not the Gonti look-and-exile class"
        );
    }

    /// #1146 regression guard: a genuine pure-peek `Dig` with NO exile clause
    /// (the Delver of Secrets idiom — "look at the top card … you may reveal it")
    /// must NOT lower to the Gonti exile-the-dug-card continuation, so it stays a
    /// `keep_count: 0` peek and never surfaces a `DigChoice`.
    #[test]
    fn delver_pure_peek_is_not_gonti_continuation() {
        let dig = make_peek_dig();
        let result = parse_followup_continuation_ast(
            "You may reveal it.",
            &dig,
            &mut ParseContext::default(),
        );
        assert!(
            !matches!(
                result,
                Some(ContinuationAst::ExileLookedAtCardsFaceDown { .. })
            ),
            "a pure-peek 'you may reveal it' must not be fused into the Gonti exile continuation"
        );
    }

    #[test]
    fn from_among_any_number_equipment_not_misrouted_as_of_them() {
        use crate::types::ability::{TypeFilter, TypedFilter};

        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "You may put any number of Equipment cards from among them onto the battlefield.",
            &dig,
            &mut ParseContext::default(),
        );
        let Some(ContinuationAst::DigFromAmong {
            quantity,
            filter,
            destination,
            ..
        }) = result
        else {
            panic!("expected DigFromAmong continuation, got {result:?}");
        };
        assert_eq!(quantity, PutCount::AnyNumber);
        assert!(
            matches!(
                filter,
                TargetFilter::Typed(TypedFilter {
                    ref type_filters,
                    ..
                }) if type_filters.iter().any(
                    |f| matches!(f, TypeFilter::Subtype(s) if s.eq_ignore_ascii_case("Equipment"))
                )
            ),
            "expected Equipment filter, got {filter:?}"
        );
        assert_eq!(destination, Some(Zone::Battlefield));
    }

    #[test]
    fn put_two_of_them_into_hand_still_uses_of_them_arm() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "Put two of them into your hand.",
            &dig,
            &mut ParseContext::default(),
        );
        assert!(
            matches!(
                result,
                Some(ContinuationAst::DigFromAmong {
                    quantity: PutCount::Exactly(QuantityExpr::Fixed { value: 2 }),
                    filter: TargetFilter::Any,
                    destination: Some(Zone::Hand),
                    ..
                })
            ),
            "expected bare of-them DigFromAmong, got {result:?}"
        );
    }

    #[test]
    fn search_attach_host_that_creature_is_parent_target() {
        use crate::types::ability::TypedFilter;
        assert_eq!(
            super::parse_search_attach_host(
                "put it onto the battlefield attached to that creature, then shuffle"
            )
            .map(|(host, _)| host),
            Some(TargetFilter::ParentTarget)
        );
        assert_eq!(
            super::parse_search_attach_host(
                "put it onto the battlefield attached to target creature. if you search your library this way, shuffle"
            )
            .map(|(host, _)| host),
            Some(TargetFilter::Typed(TypedFilter::creature()))
        );
        assert_eq!(
            super::parse_search_attach_host(
                "put it onto the battlefield attached to target player, then shuffle"
            )
            .map(|(host, _)| host),
            Some(TargetFilter::Player)
        );
        assert_eq!(
            super::parse_search_attach_host(
                "put that card onto the battlefield attached to ~, then shuffle"
            )
            .map(|(host, _)| host),
            Some(TargetFilter::SelfRef)
        );
    }

    #[test]
    fn search_attach_host_preserves_continuation_remainder() {
        // Cass, Hand of Vengeance: host phrase ends at the comma; ", then attach …"
        // must remain for continuation parsing.
        let (host, rem) = super::parse_search_attach_host(
            "attached to target creature, then attach any number of Equipment that were attached to it to that creature",
        )
        .expect("attach host");
        assert_eq!(
            host,
            TargetFilter::Typed(crate::types::ability::TypedFilter::creature())
        );
        assert_eq!(
            rem.trim(),
            "then attach any number of Equipment that were attached to it to that creature",
            "Cass continuation must survive attach-host parse"
        );

        // Storm Herald: host phrase ends at the period; exile delayed clause must remain.
        let (host, rem) = super::parse_search_attach_host(
            "attached to creatures you control. Exile those Auras at the beginning of your next end step.",
        )
        .expect("attach host");
        assert!(
            matches!(host, TargetFilter::Typed(_)),
            "Storm Herald host must parse as typed filter, got {host:?}"
        );
        assert_eq!(
            rem.trim(),
            "Exile those Auras at the beginning of your next end step.",
            "Storm Herald exile clause must survive attach-host parse"
        );
    }

    #[test]
    fn attach_one_of_them_reflexive_gate_is_not_dig_from_among() {
        let dig = make_dig_effect();
        let result = parse_followup_continuation_ast(
            "When you put one or more Equipment onto the battlefield this way, you may attach one of them to a Samurai you control.",
            &dig,
            &mut ParseContext::default(),
        );
        assert!(
            result.is_none(),
            "reflexive attach gate must not re-patch the Dig, got {result:?}"
        );
    }

    /// CR 614.1c + CR 614.12 (V-L7): the swallow recognizer accepts the
    /// anaphoric entry-counter voices the guard conversion represents, a
    /// multi-type gate among them (an any-of entry gate), keeps the existing
    /// voices, and rejects the "put" instruction, which the conversion does not
    /// represent whatever its type list.
    #[test]
    fn entry_counters_clause_recognizes_anaphoric_voices() {
        for represented in [
            "It enters with two additional +1/+1 counters on it if it's a creature.",
            "If it's an artifact, it enters with an additional +1/+1 counter on it.",
            "It enters with two additional +1/+1 counters on it if it's an artifact or creature.",
            "If it's an artifact or creature, it enters with two additional +1/+1 counters on it.",
            "If a Hero enters this way, it enters with two additional +1/+1 counters on it.",
            "If you put an artifact onto the battlefield this way, put two +1/+1 counters on it.",
        ] {
            assert!(
                is_moved_object_entry_this_way_counters_clause(represented),
                "{represented}"
            );
        }
        for unrepresented in [
            "Put two +1/+1 counters on it if it's a creature.",
            "Put two +1/+1 counters on it if it's an artifact or creature.",
        ] {
            assert!(
                !is_moved_object_entry_this_way_counters_clause(unrepresented),
                "{unrepresented}"
            );
        }
    }
}

#[cfg(test)]
mod choice_assignment_gains_control_tests {
    use super::*;
    use crate::types::ability::PlayerChoiceDistinctness;

    const OPPONENT_SENTENCE: &str =
        "each opponent gains control of the permanent for which they were chosen.";
    const PLAYER_SENTENCE: &str =
        "each player gains control of the permanent for which they were chosen.";

    fn opponent_choice() -> ChoiceType {
        ChoiceType::Opponent {
            restriction: None,
            distinctness: PlayerChoiceDistinctness::DistinctFromPriorChoices,
        }
    }

    fn player_choice() -> ChoiceType {
        ChoiceType::Player {
            distinctness: PlayerChoiceDistinctness::DistinctFromPriorChoices,
        }
    }

    /// A3.2 (SHAPE): CR 608.2c + CR 608.2d — the handoff after an opponent
    /// choice ("each opponent") and after a player choice ("each player") is
    /// the assignment handoff.
    #[test]
    fn agreeing_subject_recognizes_the_assignment_handoff() {
        assert_eq!(
            try_parse_choice_assignment_gains_control(OPPONENT_SENTENCE, &opponent_choice()),
            Some(ContinuationAst::ChoiceAssignmentGainsControl)
        );
        assert_eq!(
            try_parse_choice_assignment_gains_control(PLAYER_SENTENCE, &player_choice()),
            Some(ContinuationAst::ChoiceAssignmentGainsControl)
        );
    }

    /// A3.2 (SHAPE, synthetic pair): Scrambleverse's plural "of each permanent"
    /// is not this grammar and declines at the singular determiner. Paired
    /// reach-guard: the singular "of the permanent" after the same player
    /// choice is recognized.
    #[test]
    fn each_permanent_grammar_declines_and_the_permanent_is_recognized() {
        assert_eq!(
            try_parse_choice_assignment_gains_control(
                "each player gains control of each permanent for which they were chosen.",
                &player_choice(),
            ),
            None
        );
        assert_eq!(
            try_parse_choice_assignment_gains_control(PLAYER_SENTENCE, &player_choice()),
            Some(ContinuationAst::ChoiceAssignmentGainsControl)
        );
    }

    /// A3.2: the subject must agree with the choice's player set. Reach-guard:
    /// the agreeing subject after the same player choice is recognized.
    #[test]
    fn mismatched_subject_declines() {
        assert_eq!(
            try_parse_choice_assignment_gains_control(OPPONENT_SENTENCE, &player_choice()),
            None,
            "an opponent subject after a player choice"
        );
        assert_eq!(
            try_parse_choice_assignment_gains_control(PLAYER_SENTENCE, &player_choice()),
            Some(ContinuationAst::ChoiceAssignmentGainsControl)
        );
    }

    /// A3.2: a trailing conjunct is not swallowed. Reach-guard: the plain
    /// sentence is recognized.
    #[test]
    fn trailing_conjunct_declines() {
        assert_eq!(
            try_parse_choice_assignment_gains_control(
                "each opponent gains control of the permanent for which they were chosen and \
                 draws a card.",
                &opponent_choice(),
            ),
            None,
            "a trailing conjunct is not swallowed"
        );
        assert_eq!(
            try_parse_choice_assignment_gains_control(OPPONENT_SENTENCE, &opponent_choice()),
            Some(ContinuationAst::ChoiceAssignmentGainsControl)
        );
    }
}

#[cfg(test)]
mod leading_duration_guard_tests_7923 {
    use super::*;

    /// **V-U2d unit half — `[NEW-UNIT]`.** CR 608.2c.
    ///
    /// Anchored against MISCLASSIFICATION of a new helper, not against BASE_SHA
    /// (the helper does not exist there). It pins guard 1's ACTUAL property —
    /// "leading token is a conjugated third-person form of a recognized
    /// clause-starting verb" — and, crucially, pins that IMPERATIVES ARE ADMITTED,
    /// so the doc comment cannot drift into claiming a general "has no subject" test.
    #[test]
    fn recovered_conjunct_continuation_guard() {
        // TRUE — conjugated continuations. Both are Aurelia's, the card the guard
        // exists for ("that creature gets +2/+0, gains trample if it's red, and
        // gains vigilance if it's white").
        let declines = [
            "gains trample if it's red",
            "and gains vigilance if it's white",
        ];
        assert!(!declines.is_empty(), "the table must be non-empty");
        for t in declines {
            assert!(
                recovered_conjunct_continues_prior_subject(t),
                "{t:?} is a conjugated continuation and must be declined"
            );
        }

        // FALSE — a SUBJECT token. Opportunistic Dragon's recovered conjunct.
        assert!(
            !recovered_conjunct_continues_prior_subject("it loses all abilities"),
            "a conjunct with its own subject token must be admitted"
        );

        // FALSE — an IMPERATIVE. Giant Oyster's. It carries no subject either, and
        // is ADMITTED HERE ON PURPOSE: guard 1 is not a subject test. Giant Oyster
        // is declined by `head_ends_with_dangling_phase_trigger` instead.
        assert!(
            !recovered_conjunct_continues_prior_subject("put a -1/-1 counter on that creature"),
            "imperatives are ADMITTED by guard 1 — this pins the guard's real property"
        );

        // The leading sequence connector is normalized away first.
        assert!(recovered_conjunct_continues_prior_subject(
            "and gains trample if it's red"
        ));
    }

    /// **V-U2j unit half — `[NEW-UNIT]`.** No CR annotation, deliberately: the guard
    /// states what the PARSER'S OWN OUTPUT is not evidence for, not a game rule.
    ///
    /// Anchored against misclassification. The negative rows are the five recovered
    /// conjuncts of the four boundaries the design ACCEPTS — if any of them scored
    /// `true`, its card would stop splitting and the acceptance gate's 10-card set
    /// would shrink.
    #[test]
    fn recovered_conjunct_unparsed_guard() {
        let ctx = ParseContext::default();

        // TRUE — The Belligerent's recovered conjunct. Its parse is a bare
        // `Unimplemented{play, "play lands"}` with `sub_ability: None`.
        assert!(
            recovered_conjunct_is_unparsed("and you may play lands", &ctx),
            "the generic clause detector does not understand this conjunct"
        );

        // TRUE for an unrelated unparseable conjunct — proving the guard keys on the
        // VARIANT and never on `Unimplemented`'s `name`/`description`. A guard keyed
        // on "play lands" would be a single-card carve-out; this one admits every
        // future card of the same class.
        assert!(
            recovered_conjunct_is_unparsed("and glorptify the frobnicator thrice", &ctx),
            "guard 3 is effect-shaped, not text-shaped"
        );

        // FALSE — every conjunct that MUST still split. All five measured.
        let must_split = [
            "and all creatures able to block it this turn do so", // Revenge of the Hunted
            "it loses all abilities",                             // Opportunistic Dragon (1 of 2)
            "and it can't attack or block",                       // Opportunistic Dragon (2 of 2)
            "and they can't play cards from their hand",          // Memory Vessel
            "and you may spend mana as though it were mana of any color to cast it", // Prisoners
        ];
        assert_eq!(
            must_split.len(),
            5,
            "the table must be non-empty and complete"
        );
        for t in must_split {
            assert!(
                !recovered_conjunct_is_unparsed(t, &ctx),
                "{t:?} is understood (generic detector, or the concession exception) and must still split"
            );
        }
    }

    /// **V-U2f unit half — `[NEW-UNIT]`.** CR 603.1 + CR 603.7.
    ///
    /// G8: the negative here is UNIT-LEVEL, not a production boundary — corpus-wide
    /// exactly ONE head reaching guard 2 contains "at the beginning of" (Giant
    /// Oyster's), so the production boundary has no second member today.
    ///
    /// The `eof` anchor is the whole point and is what the two REJECT rows pin: a
    /// head containing a COMPLETE trigger ("…, draw a card") is a genuine conjunct
    /// boundary and must still split.
    #[test]
    fn dangling_phase_trigger_head_combinator() {
        use crate::parser::oracle_trigger::parse_dangling_phase_trigger_head;

        let accept = [
            "at the beginning of each of your draw steps", // Giant Oyster — the corpus member
            "at the beginning of your upkeep",
            "at the beginning of the next end step",
            "at the beginning of your next end step", // G7's newly reachable case
            "at the beginning of each opponent's next upkeep", // and its opponent mirror
            "at the beginning of each opponent's upkeep",
            "at the beginning of combat on your turn",
            "at the beginning of each end step",
        ];
        assert_eq!(accept.len(), 8, "the table must be non-empty");
        for t in accept {
            assert!(
                parse_dangling_phase_trigger_head(t).is_ok(),
                "{t:?} is a dangling phase-trigger head and must be consumed WHOLE"
            );
        }

        let reject = [
            "at the beginning of your upkeep, draw a card",
            "at the beginning of your end step, you lose 1 life",
        ];
        for t in reject {
            assert!(
                parse_dangling_phase_trigger_head(t).is_err(),
                "{t:?} contains a COMPLETE trigger — the eof anchor must reject it"
            );
        }

        // The production guard scans at word boundaries, so a head that ENDS with a
        // dangling head fires even with a long prefix (Giant Oyster's real head).
        assert!(head_ends_with_dangling_phase_trigger(
            "target tapped creature doesn't untap during its controller's untap step, \
             and at the beginning of each of your draw steps"
        ));
        assert!(!head_ends_with_dangling_phase_trigger(
            "target tapped creature doesn't untap during its controller's untap step"
        ));
    }

    /// CR 608.2c: ", and <noun phrase> perpetually get(s) <P/T>" opens a new
    /// clause whatever the verb number or the subject's shape.
    #[test]
    fn comma_and_perpetual_subject_conjunct_opens_a_clause() {
        let subjects = [
            "the top creature card of your library",
            "the topmost creature card in your library",
            "target creature card in your hand",
        ];
        for subject in subjects {
            for verb in ["gets", "get"] {
                let text = format!("You gain 3 life, and {subject} perpetually {verb} +1/+1");
                assert_eq!(
                    split_clause_sequence(&text).len(),
                    2,
                    "{text:?} must split into the life gain and the perpetual edit"
                );
            }
        }
    }

    /// CR 608.2c: a compound subject joined by a bare "and" is one noun phrase,
    /// and only the ", and" that follows a sibling instruction is a boundary.
    #[test]
    fn perpetual_compound_subject_is_not_split() {
        assert_eq!(
            split_clause_sequence(
                "Creatures you control and creature cards in your hand perpetually get +1/+1"
            )
            .len(),
            1
        );
        assert_eq!(
            split_clause_sequence(
                "Draw a card, and creatures you control and creature cards in your hand \
                 perpetually get +1/+1"
            )
            .len(),
            2
        );
    }

    /// CR 608.2c: a ", and" conjunct without "perpetually get(s)" gains no
    /// boundary from this rule, and a later sentence's "perpetually" cannot
    /// promote an earlier conjunct.
    #[test]
    fn perpetual_conjunct_boundary_is_bound_to_its_own_sentence() {
        assert!(!starts_perpetual_subject_conjunct(
            "and the top creature card of your library gets +1/+1"
        ));
        assert!(starts_perpetual_subject_conjunct(
            "and the top creature card of your library perpetually gets +1/+1"
        ));
        assert!(!starts_perpetual_subject_conjunct(
            "and draw a card. target creature perpetually gets +1/+1"
        ));
        assert!(!starts_perpetual_subject_conjunct(
            "and draw a card, then target creature perpetually gets +1/+1"
        ));
    }

    /// CR 608.2c: the last element of a serial list ("…in your hand, library,
    /// and graveyard perpetually get +1/+1", Arming Gala) is not a subject, so
    /// its ", and" is no clause boundary. The paired positive rows show the
    /// same rule still opens a clause at a real noun-phrase subject, so the
    /// negative cannot pass by the splitter having stopped firing.
    #[test]
    fn perpetual_conjunct_boundary_ignores_a_list_element() {
        assert!(starts_perpetual_subject_conjunct(
            "and the topmost creature card in your library perpetually gets +X/+X"
        ));
        assert!(starts_perpetual_subject_conjunct(
            "and creature cards in your hand perpetually get +1/+1"
        ));
        assert!(!starts_perpetual_subject_conjunct(
            "and graveyard perpetually get +1/+1"
        ));
        assert_eq!(
            split_clause_sequence(
                "Creatures you control and creature cards in your hand, library, and graveyard \
                 perpetually get +1/+1"
            )
            .len(),
            1,
            "a serial-list subject is one clause"
        );
    }
}

/// CR 608.2c + CR 107.7: a loyalty symbol written in effect text ("[−2]") starts a
/// clause of its own, so "..., then [−2]." splits into the instruction and the
/// symbol and the instruction's amount is read before the counters are removed.
#[cfg(test)]
mod loyalty_symbol_clause_start_tests {
    use super::super::parse_effect_chain;
    use super::*;

    /// The face-4/5 row of Comet, Stellar Pup with the name normalized.
    const DAMAGE_THEN_SYMBOL: &str = "~ deals damage equal to the number of loyalty counters on him to a creature or player, then [\u{2212}2].";

    /// The symbol starts a clause; the notation that is not the symbol does not.
    /// The first assertion is the reach-guard: the verb lexicon still answers.
    #[test]
    fn a_loyalty_symbol_starts_a_clause_and_only_the_symbol_does() {
        assert!(starts_clause_text("create a token"), "reach-guard");
        for symbol in [
            "[\u{2212}2]",
            "[\u{2212}2].",
            "[+1], and you may activate ~'s loyalty ability two more times this turn.",
            "[-1]",
        ] {
            assert!(starts_clause_text(symbol), "{symbol:?}");
        }
        for not_a_clause in [
            "[0]",
            "[1]",
            "[+x]",
            "[",
            "[]",
            "plus [\u{2212}2]",
            "(\u{2212}2)",
        ] {
            assert!(!starts_clause_text(not_a_clause), "{not_a_clause:?}");
        }
    }

    /// ", then [−2]" is a clause boundary: the damage clause and the symbol are two
    /// chunks. The paired positive is the same sentence ending in a verb clause,
    /// which splits the same way, so the symbol is no special case of the splitter.
    #[test]
    fn then_a_loyalty_symbol_is_its_own_chunk() {
        let verb = split_clause_sequence(
            "~ deals damage equal to the number of loyalty counters on him to a creature or player, then draw a card.",
        );
        assert_eq!(verb.len(), 2, "reach-guard: {verb:?}");

        let symbol = split_clause_sequence(DAMAGE_THEN_SYMBOL);
        assert_eq!(symbol.len(), 2, "{symbol:?}");
    }

    /// The face-4/5 chain: the damage reads Comet's loyalty when it is applied and
    /// the `[−2]` that follows is the next node (CR 608.2c + CR 608.2h), removing
    /// exactly two (never the "remove all" sentinel).
    #[test]
    fn the_damage_clause_is_followed_by_the_symbol_as_its_sub_ability() {
        let def = parse_effect_chain(DAMAGE_THEN_SYMBOL, AbilityKind::Spell);
        assert!(
            matches!(&*def.effect, Effect::DealDamage { .. }),
            "{def:#?}"
        );
        let removal = def
            .sub_ability
            .as_deref()
            .expect("the symbol is its own clause");
        assert!(
            matches!(
                &*removal.effect,
                Effect::RemoveCounter {
                    counter_type: Some(CounterType::Loyalty),
                    count: QuantityExpr::Fixed { value: 2 },
                    target: TargetFilter::SelfRef,
                    scope: crate::types::ability::CounterRemovalScope::Single,
                }
            ),
            "{def:#?}"
        );
        assert!(removal.sub_ability.is_none(), "{def:#?}");
    }

    /// CR 608.2c: "draft a card from the Planets Spellbook and put it onto the battlefield tapped"
    /// (Brood Astronomer) must NOT be bisected at bare ` and ` into a draft node and a separate
    /// put-onto-battlefield node. The draft destination rider belongs to the draft effect.
    #[test]
    fn spellbook_draft_destination_rider_is_not_bisected_at_bare_and() {
        // Brood Astronomer (un-apostrophized spellbook name, tapped rider)
        let astronomer = split_clause_sequence(
            "If you do, draft a card from the Planets Spellbook and put it onto the battlefield tapped.",
        );
        assert_eq!(
            astronomer.len(),
            1,
            "draft and put tapped must stay one chunk: {astronomer:?}"
        );

        // Adaptive Armorer / Dragon Typhoon (put onto battlefield without tapped)
        let armorer = split_clause_sequence(
            "draft a card from Adaptive Armorer's spellbook and put it onto the battlefield.",
        );
        assert_eq!(
            armorer.len(),
            1,
            "draft and put must stay one chunk: {armorer:?}"
        );

        // Kayla's Kindling (" and exile it")
        let kindling =
            split_clause_sequence("draft a card from this creature's spellbook and exile it.");
        assert_eq!(
            kindling.len(),
            1,
            "draft and exile it must stay one chunk: {kindling:?}"
        );

        // Negative reach-guard: an unmodeled rider like "face down" is NOT suppressed.
        let face_down = split_clause_sequence(
            "draft a card from this creature's spellbook and exile it face down.",
        );
        assert_eq!(
            face_down.len(),
            2,
            "unmodeled rider must split: {face_down:?}"
        );
    }

    /// CR 701.23a + CR 608.2c: `is_search_result_put_destination_rider` accepts
    /// every (subject × verb × referent × hand/battlefield × terminator)
    /// combination and rejects trailing unrelated clauses or unknown destinations.
    #[test]
    fn is_search_result_put_destination_rider_covers_matrix_and_rejects_trailing_clauses() {
        for subject in ["", "that player ", "those players ", "each player "] {
            for verb in ["put ", "puts "] {
                for referent in ["that card ", "it ", "them ", "those cards "] {
                    for dest in [
                        "into your hand",
                        "into their hand",
                        "onto the battlefield",
                        "onto the battlefield tapped",
                    ] {
                        for terminator in ["", ".", ", then shuffle.", "; shuffle."] {
                            let sample = format!("{subject}{verb}{referent}{dest}{terminator}");
                            assert!(
                                is_search_result_put_destination_rider(&sample),
                                "expected destination rider match for: {sample:?}"
                            );
                        }
                    }
                }
            }
        }

        // Negative cases: trailing coordinated action or non-hand/battlefield zone.
        for rejected in [
            "put those cards into your hand and draw a card.",
            "put it into your hand with a counter.",
            "put that card into your graveyard.",
            "put those cards onto the battlefield tapped under your control.",
            "draw two cards.",
        ] {
            assert!(
                !is_search_result_put_destination_rider(rejected),
                "expected destination rider rejection for: {rejected:?}"
            );
        }
    }
}
