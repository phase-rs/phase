//! CR 102.2 + CR 608.2c + CR 608.2d: the reader rule for a per-opponent
//! battlefield choice ("For each opponent, choose an artifact or land that
//! player controls. Destroy the chosen permanents." — Ultimate Magic: Meteor).
//!
//! The choice publishes the chosen permanents as the chain's tracked set and
//! writes no targets. One follow-up is supported: the chain's final clause,
//! immediately after the choice, either destroying the whole chosen set or
//! creating a token copy of one of the chosen permanents ("Create a token
//! that's a copy of one of those creatures, except …" — Benthic Anomaly). Every
//! other clause after the choice is an honest gap. The rule is positional on
//! purpose: it never has to recognize which later clause "reads" the chosen
//! objects, so no reader shape can slip past it.

use nom::branch::alt;
use nom::bytes::complete::tag;
use nom::character::complete::{alphanumeric1, space0};
use nom::combinator::{all_consuming, map, not, opt, value};
use nom::sequence::{delimited, preceded, terminated};
use nom::Parser;

use super::become_copy_except;
use super::imperative::{parse_local_choice, LocalChoiceError};
use crate::parser::oracle_ir::context::ParseContext;
use crate::parser::oracle_ir::effect_chain::{ClauseDisposition, ClausePlacement, EffectChainIr};
use crate::parser::oracle_nom::error::OracleError;
use crate::types::ability::{
    ChoiceRepetition, ChoiceResultSide, ContinuousModification, ControllerRef, CopyChooseScope,
    Effect, InstructionResultRead, PerPlayerScope, PlayerFilter, RelativeTurnOrderAnchor,
    TargetFilter, TurnOrderAnchor, TypeFilter, ZoneChoiceCandidateSource, ZoneChoiceChooser,
    ZoneOwner,
};
use crate::types::identifiers::TrackedSetId;
use crate::types::zones::Zone;

/// The type a chosen-set reference names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChosenSetNoun {
    Permanent,
    Creature,
    Artifact,
    Land,
    Enchantment,
    Planeswalker,
    Card,
}

/// How a reference quantifies the chosen set. Only `Whole` can name every
/// permanent chosen for every opponent; a singular definite ("the chosen
/// artifact") names one object, which a per-opponent choice of several does not
/// supply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChosenSetQuantity {
    Whole,
    SingularDefinite,
}

type E<'a> = OracleError<'a>;

impl ChosenSetNoun {
    /// The type word this noun restates.
    fn type_filter(self) -> TypeFilter {
        match self {
            ChosenSetNoun::Permanent => TypeFilter::Permanent,
            ChosenSetNoun::Creature => TypeFilter::Creature,
            ChosenSetNoun::Artifact => TypeFilter::Artifact,
            ChosenSetNoun::Land => TypeFilter::Land,
            ChosenSetNoun::Enchantment => TypeFilter::Enchantment,
            ChosenSetNoun::Planeswalker => TypeFilter::Planeswalker,
            ChosenSetNoun::Card => TypeFilter::Card,
        }
    }
}

fn plural_noun(input: &str) -> nom::IResult<&str, ChosenSetNoun, E<'_>> {
    terminated(
        alt((
            value(ChosenSetNoun::Permanent, tag("permanents")),
            value(ChosenSetNoun::Creature, tag("creatures")),
            value(ChosenSetNoun::Artifact, tag("artifacts")),
            value(ChosenSetNoun::Land, tag("lands")),
            value(ChosenSetNoun::Enchantment, tag("enchantments")),
            value(ChosenSetNoun::Planeswalker, tag("planeswalkers")),
            value(ChosenSetNoun::Card, tag("cards")),
        )),
        not(alphanumeric1),
    )
    .parse(input)
}

fn singular_noun(input: &str) -> nom::IResult<&str, ChosenSetNoun, E<'_>> {
    terminated(
        alt((
            value(ChosenSetNoun::Permanent, tag("permanent")),
            value(ChosenSetNoun::Creature, tag("creature")),
            value(ChosenSetNoun::Artifact, tag("artifact")),
            value(ChosenSetNoun::Land, tag("land")),
            value(ChosenSetNoun::Enchantment, tag("enchantment")),
            value(ChosenSetNoun::Planeswalker, tag("planeswalker")),
            value(ChosenSetNoun::Card, tag("card")),
        )),
        not(alphanumeric1),
    )
    .parse(input)
}

/// A reference to the chosen set, with its grammatical quantity:
/// - whole (plural): "the chosen X", "those X", "each of the chosen X",
///   "each of those X", "[the] X chosen this way";
/// - whole (distributive singular): "each X chosen this way" (Druid of
///   Purification's wording);
/// - singular definite: "the chosen X", "that X", "the X chosen this way".
fn chosen_set_reference(
    input: &str,
) -> nom::IResult<&str, (ChosenSetQuantity, ChosenSetNoun), E<'_>> {
    let chosen_this_way = |i| tag::<_, _, E>(" chosen this way").parse(i);
    alt((
        // Plural heads.
        (
            value(
                ChosenSetQuantity::Whole,
                alt((
                    tag("the chosen "),
                    tag("those "),
                    tag("each of the chosen "),
                    tag("each of those "),
                )),
            ),
            plural_noun,
        ),
        terminated(
            (
                value(ChosenSetQuantity::Whole, opt(tag("the "))),
                plural_noun,
            ),
            chosen_this_way,
        ),
        // Distributive singular.
        terminated(
            (value(ChosenSetQuantity::Whole, tag("each ")), singular_noun),
            chosen_this_way,
        ),
        // Singular definite heads: recognized only to be classified.
        terminated(
            (
                value(ChosenSetQuantity::SingularDefinite, tag("the ")),
                singular_noun,
            ),
            chosen_this_way,
        ),
        (
            value(
                ChosenSetQuantity::SingularDefinite,
                alt((tag("the chosen "), tag("that "))),
            ),
            singular_noun,
        ),
    ))
    .parse(input)
}

/// "destroy <whole-set reference>" and nothing after it but terminal punctuation.
fn destroy_chosen_set(lower: &str) -> Option<(ChosenSetQuantity, ChosenSetNoun)> {
    all_consuming(terminated(
        nom::sequence::preceded(tag::<_, _, E>("destroy "), chosen_set_reference),
        (space0, opt(tag(".")), space0),
    ))
    .parse(lower.trim())
    .ok()
    .map(|(_, reference)| reference)
}

/// "create a token that's a copy of one of those <plural noun>[, except
/// <bodies>]" and nothing after it but terminal punctuation. The exception must
/// read in full ([`become_copy_except::parse_except_clause_exact`]): a body the
/// grammar skips would otherwise vanish from a clause this rule supports.
fn copy_one_of_chosen_set(lower: &str) -> Option<(ChosenSetNoun, Vec<ContinuousModification>)> {
    let (rest, noun) = nom::sequence::preceded(
        (
            tag::<_, _, E>("create a token that"),
            alt((tag("'s"), tag("\u{2019}s"))),
            tag(" a copy of one of those "),
        ),
        plural_noun,
    )
    .parse(lower.trim())
    .ok()?;
    // CR 608.2c: "those <noun>" in the exceptions names the chosen set too.
    let ctx = ParseContext {
        chosen_set_population: Some(noun.type_filter()),
        ..ParseContext::default()
    };
    let (rest, copy_modifications) =
        become_copy_except::parse_except_clause_exact(rest, "", &ctx).unwrap_or((rest, Vec::new()));
    all_consuming((space0, opt(tag::<_, _, E>(".")), space0))
        .parse(rest)
        .ok()?;
    Some((noun, copy_modifications))
}

/// The follow-up this rule supports after a per-opponent choice.
enum ChosenSetContinuation {
    /// CR 701.8a: destroy every chosen permanent.
    DestroyAll,
    /// CR 608.2d + CR 707.2: the controller chooses one chosen permanent and
    /// creates a token copy of it, with these copy exceptions.
    CopyOne {
        copy_modifications: Vec<ContinuousModification>,
    },
}

/// Read a final clause's printed text as a supported continuation whose noun
/// the choice's filter implies.
fn supported_continuation(
    lower: &str,
    choice_filter: Option<&TargetFilter>,
) -> Option<ChosenSetContinuation> {
    let implied = |noun| choice_filter.is_some_and(|filter| choice_filter_implies(filter, noun));
    if let Some((quantity, noun)) = destroy_chosen_set(lower) {
        return (quantity == ChosenSetQuantity::Whole && implied(noun))
            .then_some(ChosenSetContinuation::DestroyAll);
    }
    let (noun, copy_modifications) = copy_one_of_chosen_set(lower)?;
    implied(noun).then_some(ChosenSetContinuation::CopyOne { copy_modifications })
}

/// Does every permanent `filter` admits have the noun's type? `Permanent` is
/// implied by any battlefield choice; a `Card` never is (the choice picks
/// permanents on the battlefield).
fn choice_filter_implies(filter: &TargetFilter, noun: ChosenSetNoun) -> bool {
    let required = match noun {
        ChosenSetNoun::Permanent => return true,
        ChosenSetNoun::Card => return false,
        ChosenSetNoun::Creature => TypeFilter::Creature,
        ChosenSetNoun::Artifact => TypeFilter::Artifact,
        ChosenSetNoun::Land => TypeFilter::Land,
        ChosenSetNoun::Enchantment => TypeFilter::Enchantment,
        ChosenSetNoun::Planeswalker => TypeFilter::Planeswalker,
    };
    match filter {
        TargetFilter::Typed(typed) => typed.type_filters.contains(&required),
        TargetFilter::Or { filters } => filters.iter().all(|f| choice_filter_implies(f, noun)),
        TargetFilter::And { filters } => filters.iter().any(|f| choice_filter_implies(f, noun)),
        // Any other filter shape proves nothing about the chosen permanents'
        // types, so the narrower noun is not implied (fail closed).
        _ => false,
    }
}

/// A selected-set action with its printed reference. Parse the destination
/// before claiming a put instruction: complement returns have other readers.
enum LocalAction {
    Exile,
    Destroy,
    GainControl,
    Return,
}

fn local_reader(
    input: &str,
) -> nom::IResult<&str, (LocalAction, (ChosenSetQuantity, ChosenSetNoun)), E<'_>> {
    alt((
        map(preceded(tag("exile "), chosen_set_reference), |r| {
            (LocalAction::Exile, r)
        }),
        map(preceded(tag("destroy "), chosen_set_reference), |r| {
            (LocalAction::Destroy, r)
        }),
        map(
            preceded(tag("you gain control of "), chosen_set_reference),
            |r| (LocalAction::GainControl, r),
        ),
        map(
            terminated(
                alt((
                    delimited(tag("put "), chosen_set_reference, tag(" onto")),
                    delimited(tag("return "), chosen_set_reference, tag(" to")),
                )),
                tag(" the battlefield"),
            ),
            |r| (LocalAction::Return, r),
        ),
    ))
    .parse(input)
}

enum LocalChoicePair {
    Bound(Box<[Effect; 2]>),
    Unbound,
}

/// Only claim the two instructions together. A foreign reader leaves both
/// available to their ordinary grammar.
fn local_pair(head: &str, tail: &str, ctx: &ParseContext) -> Option<LocalChoicePair> {
    let (remaining, (action, (quantity, noun))) = local_reader(tail).ok()?;
    let (guard, body) = super::strip_leading_general_conditional(head, &mut ctx.clone());
    let choice = match parse_local_choice(&body, ctx) {
        Err(LocalChoiceError::Foreign) => return None,
        Err(LocalChoiceError::Unsupported) => return Some(LocalChoicePair::Unbound),
        Ok(_) if guard.is_some() => return Some(LocalChoicePair::Unbound),
        Ok(choice) => choice,
    };
    let pair = || {
        let Effect::ChooseFromZone {
            zone,
            filter: Some(filter),
            ..
        } = &choice
        else {
            return None;
        };
        let end = match action {
            LocalAction::Destroy | LocalAction::Exile | LocalAction::GainControl => {
                if *zone != Zone::Battlefield || !choice_filter_implies(filter, noun) {
                    return None;
                }
                remaining
            }
            LocalAction::Return => {
                if *zone != Zone::Graveyard || noun != ChosenSetNoun::Card {
                    return None;
                }
                tag::<_, _, E>(" under your control")
                    .parse(remaining)
                    .ok()?
                    .0
            }
        };
        if quantity != ChosenSetQuantity::Whole
            || !super::imperative::terminal_punctuation_only(end)
        {
            return None;
        }
        let target = TargetFilter::TrackedSet {
            id: TrackedSetId(0),
        };
        let change_zone = |destination, enters_under, target| Effect::ChangeZoneAll {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            origin: Some(*zone),
            destination,
            target,
            enters_under,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            library_position: None,
            library_shuffle: Default::default(),
            random_order: false,
            host_restriction: None,
        };
        let reader = match action {
            LocalAction::Destroy => Effect::DestroyAll {
                target,
                cant_regenerate: false,
            },
            LocalAction::Exile => change_zone(Zone::Exile, None, target),
            LocalAction::GainControl => Effect::GainControlAll { target },
            LocalAction::Return => change_zone(Zone::Battlefield, Some(ControllerRef::You), target),
        };
        Some([choice, reader])
    };
    Some(match pair() {
        Some(effects) => LocalChoicePair::Bound(Box::new(effects)),
        None => LocalChoicePair::Unbound,
    })
}

/// CR 608.2c + CR 608.2d: emit a chooser and its immediate reader together.
/// Keep their owned effects and clause builders off the recursive chain parser's
/// stack when it parses unrelated instructions.
#[inline(never)]
pub(super) fn push_local_pair(
    builder: &mut super::ClauseIrBuilder,
    [head, tail]: [&super::ClauseChunk; 2],
    normalized_head: &str,
    starting_with: Option<&TurnOrderAnchor>,
    is_terminal: bool,
    ctx: &ParseContext,
) -> bool {
    let Some(pair) = local_pair(
        &normalized_head.to_ascii_lowercase(),
        &tail.text.to_ascii_lowercase(),
        ctx,
    ) else {
        return false;
    };
    match pair {
        LocalChoicePair::Bound(effects)
            if head.boundary_after == Some(super::ClauseBoundary::Sentence)
                && is_terminal
                && admits_choice_anchor(&effects[0], starting_with)
                && head.leading_duration.is_none()
                && tail.leading_duration.is_none() =>
        {
            let mut anchor = starting_with.cloned();
            for (part, effect) in [head, tail].into_iter().zip(*effects) {
                builder
                    .clause(
                        &part.text,
                        super::parsed_clause(effect),
                        part.boundary_after,
                        ClauseDisposition::Emit {
                            followup: None,
                            intrinsic: None,
                        },
                    )
                    .starting_with(anchor.take())
                    .push();
            }
        }
        LocalChoicePair::Unbound | LocalChoicePair::Bound(_) => {
            for part in [head, tail] {
                super::unimplemented_clause(
                    builder,
                    LOCAL_PAIR_GAP,
                    &part.text,
                    part.boundary_after,
                );
                builder
                    .clauses_mut()
                    .last_mut()
                    .expect("just pushed")
                    .replace_with_gap(LOCAL_PAIR_GAP);
            }
        }
    }
    true
}

/// CR 608.2c: The distributed collector owns both legs of its disposition.
#[inline(never)]
pub(super) fn push_revealed_choice_pair(
    builder: &mut super::ClauseIrBuilder,
    [head, tail]: [&super::ClauseChunk; 2],
    normalized_head: &str,
    starting_with: Option<&TurnOrderAnchor>,
    ctx: &ParseContext,
) -> bool {
    if starting_with != Some(&TurnOrderAnchor::NEXT_OPPONENT)
        || head.boundary_after != Some(super::ClauseBoundary::Sentence)
        || head.leading_duration.is_some()
        || tail.leading_duration.is_some()
    {
        return false;
    }
    let Ok(choice) =
        super::imperative::parse_local_choice(&normalized_head.to_ascii_lowercase(), ctx)
    else {
        return false;
    };
    if !is_revealed_collector(&choice) {
        return false;
    }
    let lower = tail.text.to_ascii_lowercase();
    let disposition = all_consuming((
        tag::<_, _, E>("put "),
        tag("the chosen cards "),
        tag("into your hand"),
        tag(" and the rest "),
        super::parse_rest_library_position,
        tag(" of your library"),
        opt(tag(" in a random order")),
        opt(tag(".")),
    ))
    .parse(lower.trim());
    let Ok((_, (_, _, _, _, position, _, random, _))) = disposition else {
        if (tag::<_, _, E>("put "), tag("the chosen "))
            .parse(lower.trim())
            .is_ok()
        {
            for part in [head, tail] {
                super::unimplemented_clause(
                    builder,
                    LOCAL_PAIR_GAP,
                    &part.text,
                    part.boundary_after,
                );
                builder
                    .clauses_mut()
                    .last_mut()
                    .expect("just pushed")
                    .replace_with_gap(LOCAL_PAIR_GAP);
            }
            return true;
        }
        return false;
    };
    let random = random.is_some();

    let move_cards = |destination, position, random_order| Effect::ChangeZoneAll {
        actor: crate::types::ability::LibraryInstructionActor::Controller,
        origin: Some(Zone::Library),
        destination,
        target: TargetFilter::ChoiceResult,
        enters_under: None,
        enter_tapped: Default::default(),
        enters_attacking: false,
        enter_with_counters: vec![],
        conditional_enter_with_counters: vec![],
        face_down_profile: None,
        library_position: position,
        library_shuffle: Default::default(),
        random_order,
        host_restriction: None,
    };
    for (text, boundary, anchor, effect) in [
        (
            head.text.as_str(),
            head.boundary_after,
            starting_with.cloned(),
            choice,
        ),
        (
            tail.text.as_str(),
            None,
            None,
            move_cards(Zone::Hand, None, false),
        ),
        (
            tail.text.as_str(),
            tail.boundary_after,
            None,
            move_cards(Zone::Library, Some(position), random),
        ),
    ] {
        builder
            .clause(
                text,
                super::parsed_clause(effect),
                boundary,
                ClauseDisposition::Emit {
                    followup: None,
                    intrinsic: None,
                },
            )
            .starting_with(anchor)
            .push();
    }
    true
}

fn is_revealed_collector(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::ChooseFromZone {
            chooser: ZoneChoiceChooser::Each(choice),
            candidate_source: ZoneChoiceCandidateSource::Tracked,
            zone: Zone::Library,
            zone_owner: ZoneOwner::Controller,
            count: 1,
            up_to: false,
            filter: Some(TargetFilter::Typed(_)),
            ..
        } if choice.scope() == PerPlayerScope::Opponents
            && choice.repetition() == ChoiceRepetition::Distinct
    )
}

fn is_choice_result_reader(effect: &Effect, destination: Zone) -> bool {
    matches!(effect, Effect::ChangeZoneAll {
        origin: Some(Zone::Library),
        target: TargetFilter::ChoiceResult,
        destination: actual,
        library_position,
        ..
    } if *actual == destination && library_position.is_some() == (destination == Zone::Library))
}

/// CR 701.20a: A plain fixed-count reveal initially lowers to a provisional
/// Dig. Assembly turns it into RevealTop after this final IR admission pass.
fn is_controller_library_reveal(effect: &Effect) -> bool {
    use crate::types::ability::{DigRestOrder, DigSource, QuantityExpr};

    match effect {
        Effect::RevealTop {
            player: TargetFilter::Controller,
            ..
        } => true,
        Effect::Dig {
            player: TargetFilter::Controller,
            count: QuantityExpr::Fixed { value },
            destination: None,
            keep_count: None,
            keep_count_expr: None,
            up_to: false,
            filter: TargetFilter::Any,
            rest_destination: None,
            rest_remainder: _,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Preserve,
            reveal: true,
            enter_tapped: false,
            enters_attacking: false,
            source: DigSource::Library,
            enter_with_counters,
            second_keep: None,
            constraint: None,
        } => *value >= 0 && enter_with_counters.is_empty(),
        _ => false,
    }
}

/// CR 608.2c: Validate producer and consumers after nested IR has been absorbed.
/// Mint references here so they use the enclosing chain's clause identifiers.
fn enforce_revealed_choice_pair(ir: &mut EffectChainIr) {
    let mut bound = None;
    if let [prefix @ .., reveal, choice, hand, rest] = &ir.clauses[..] {
        let is_plain = |c: &super::ClauseIr| {
            super::is_plain_effect_clause(c)
                && c.placement == ClausePlacement::Sibling
                && matches!(
                    c.disposition,
                    ClauseDisposition::Emit {
                        followup: None,
                        intrinsic: None
                    }
                )
        };
        if [reveal, choice, hand, rest].into_iter().all(is_plain)
            && [reveal, hand, rest]
                .into_iter()
                .all(|c| c.starting_with.is_none())
            && is_controller_library_reveal(&reveal.parsed.effect)
            && choice.starting_with == Some(TurnOrderAnchor::NEXT_OPPONENT)
            && is_revealed_collector(&choice.parsed.effect)
            && is_choice_result_reader(&hand.parsed.effect, Zone::Hand)
            && is_choice_result_reader(&rest.parsed.effect, Zone::Library)
        {
            bound = Some((prefix.len() + 1, choice.id));
        }
    }
    for (index, clause) in ir.clauses.iter_mut().enumerate() {
        let is_reader = matches!(
            clause.parsed.effect,
            Effect::ChangeZoneAll {
                target: TargetFilter::ChoiceResult,
                ..
            }
        );
        match bound {
            Some((choice, _)) if index == choice => {}
            Some((choice, id)) if index == choice + 1 || index == choice + 2 => {
                let side = if index == choice + 1 {
                    ChoiceResultSide::Chosen
                } else {
                    ChoiceResultSide::Unchosen
                };
                clause.reads_return_result = Some((id, InstructionResultRead::Choice { side }));
            }
            _ if is_reader || is_revealed_collector(&clause.parsed.effect) => {
                clause.replace_with_gap(LOCAL_PAIR_GAP)
            }
            _ => {}
        }
    }
}

fn admits_choice_anchor(effect: &Effect, anchor: Option<&TurnOrderAnchor>) -> bool {
    let Effect::ChooseFromZone {
        chooser: ZoneChoiceChooser::Each(choice),
        zone_owner,
        zone,
        ..
    } = effect
    else {
        return false;
    };
    match anchor {
        None => *zone_owner != ZoneOwner::Controller,
        Some(TurnOrderAnchor::Player(ControllerRef::You)) => {
            choice.scope() == PerPlayerScope::AllPlayers
                && *zone_owner == ZoneOwner::AllOwners
                && *zone == Zone::Battlefield
        }
        Some(TurnOrderAnchor::Relative(RelativeTurnOrderAnchor::NextOpponentAfterController)) => {
            matches!(
                (choice.scope(), zone_owner, zone),
                (
                    PerPlayerScope::AllPlayers,
                    ZoneOwner::AllOwners,
                    Zone::Battlefield
                ) | (
                    PerPlayerScope::Opponents,
                    ZoneOwner::Controller,
                    Zone::Graveyard
                )
            )
        }
        Some(TurnOrderAnchor::Player(
            ControllerRef::SpecificPlayer { .. }
            | ControllerRef::Opponent
            | ControllerRef::ScopedPlayer
            | ControllerRef::TargetPlayer
            | ControllerRef::TargetOpponent
            | ControllerRef::DeclaredPlayer { .. }
            | ControllerRef::ParentTargetController
            | ControllerRef::EventTargetController
            | ControllerRef::ParentTargetOwner
            | ControllerRef::DefendingPlayer { .. }
            | ControllerRef::SourceChosenPlayer
            | ControllerRef::ChosenPlayer { .. }
            | ControllerRef::TriggeringPlayer
            | ControllerRef::EnchantedPlayer
            | ControllerRef::ActivePlayer,
        )) => false,
    }
}

pub(super) const LOCAL_PAIR_GAP: &str = "unbound_local_choice";

/// A nested body's instructions may acquire gates or followers when absorbed
/// into their parent. Revalidate the pair in its final chain (CR 608.2c).
pub(super) fn enforce_local_pairs(ir: &mut EffectChainIr) {
    enforce_revealed_choice_pair(ir);
    for i in 0..ir.clauses.len() {
        if !matches!(
            ir.clauses[i].parsed.effect,
            Effect::ChooseFromZone {
                chooser: crate::types::ability::ZoneChoiceChooser::Each(_),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Direct,
                ..
            }
        ) {
            continue;
        }
        let tail = &mut ir.clauses[i..];
        let valid = matches!(&*tail, [head, reader] if
            head.boundary == Some(crate::parser::oracle_ir::ast::ClauseBoundary::Sentence)
            && admits_choice_anchor(&head.parsed.effect, head.starting_with.as_ref()) && reader.starting_with.is_none()
            && [head, reader].into_iter().all(|c|
                super::is_plain_effect_clause(c) && c.placement == ClausePlacement::Sibling &&
                matches!(c.disposition, ClauseDisposition::Emit {followup: None, intrinsic: None}))
            && matches!(reader.parsed.effect,
                Effect::DestroyAll {..} | Effect::ChangeZoneAll {..} | Effect::GainControlAll {..}));
        if !valid {
            for c in tail.iter_mut().take(2) {
                c.replace_with_gap(LOCAL_PAIR_GAP);
            }
        }
    }
}

/// The producer this rule governs: a per-opponent choice of battlefield
/// permanents, the only shape `parse_for_each_opponent_choose_controlled`
/// emits. Every other per-player population and zone is left as it was.
fn per_opponent_battlefield_choice_filter(effect: &Effect) -> Option<Option<&TargetFilter>> {
    match effect {
        Effect::ChooseFromZone {
            chooser: crate::types::ability::ZoneChoiceChooser::Controller,
            candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
            zone_owner: ZoneOwner::Each(PerPlayerScope::Opponents),
            zone: Zone::Battlefield,
            filter,
            ..
        } => Some(filter.as_ref()),
        _ => None,
    }
}

/// CR 608.2c + CR 608.2d: apply the reader rule to one chain's IR.
///
/// Find the FIRST per-opponent battlefield choice. The only supported
/// continuation is exactly one more clause — the chain's last — with a noun the
/// choice's filter implies, reading either "destroy <whole-set reference>"
/// (that clause becomes `DestroyAll { TrackedSet(0) }`) or "create a token
/// that's a copy of one of those <noun>[, except …]" (that clause becomes the
/// controller's `EachPlayerCopyChosen` pick from `TrackedSet(0)`, any
/// controller's permanent eligible). Every other clause after
/// the choice (including a second choice) is replaced by an honest gap carrying
/// its printed text, and loses any patch it would have made to an earlier
/// clause. Clauses before the choice are untouched.
///
/// Runs on every `EffectChainIr` `parse_effect_chain_ir` returns. A conditional
/// body is parsed as its own chain and then absorbed flat into the enclosing
/// chain, so the enclosing pass sees the choice together with every later
/// clause. Re-running the pass is safe: a clause it already rejected carries
/// the gap and is never upgraded to supported, and a bound destroy or copy is
/// re-derived from its printed text. Separate abilities, modes and trigger
/// bodies are separate chains and never see another chain's choice.
///
/// A rejected clause is reset through `ClauseIr::replace_with_gap`, so it
/// keeps no optional gate, unless-payment, repeat count or other executable
/// metadata: it prompts no one and does nothing.
pub(super) fn enforce_per_opponent_choice_tail(ir: &mut EffectChainIr) {
    let Some(p) = ir
        .clauses
        .iter()
        .position(|clause| per_opponent_battlefield_choice_filter(&clause.parsed.effect).is_some())
    else {
        return;
    };
    let choice_filter = per_opponent_battlefield_choice_filter(&ir.clauses[p].parsed.effect)
        .flatten()
        .cloned();

    let tail = &mut ir.clauses[p + 1..];
    // A clause this pass already turned into a gap (a nested body's pass, whose
    // clauses the enclosing chain then absorbs) never becomes supported again:
    // the gap is irreversible on re-entry.
    let already_rejected = tail.iter().any(|clause| {
        matches!(
            &clause.parsed.effect,
            Effect::Unimplemented { name, .. } if name == TRAILING_CLAUSE_GAP
        )
    });
    let continuation = match tail {
        [clause]
            if !already_rejected
                && clause.parsed.sub_ability.is_none()
                && matches!(
                    clause.disposition,
                    ClauseDisposition::Emit {
                        followup: None,
                        intrinsic: None
                    }
                ) =>
        {
            let lower = clause
                .source
                .fragment()
                .map(str::to_lowercase)
                .unwrap_or_default();
            supported_continuation(&lower, choice_filter.as_ref())
        }
        _ => None,
    };

    match continuation {
        Some(ChosenSetContinuation::DestroyAll) => {
            // CR 701.8a: destroy every permanent chosen for every opponent at once.
            tail[0].parsed.effect = Effect::DestroyAll {
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                cant_regenerate: false,
            };
        }
        Some(ChosenSetContinuation::CopyOne { copy_modifications }) => {
            // CR 608.2d + CR 707.2: the controller picks one permanent from the
            // chosen set, whoever controls it, and creates a token copy of it.
            // The exceptions read the chosen set while it is still the chain's
            // tracked set ("the total power of those creatures").
            let clause = &mut tail[0];
            clause.reset_with_effect(Effect::EachPlayerCopyChosen {
                choose_filter: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                min: 1,
                max: 1,
                copy_modifications,
                scale: None,
                choose_scope: CopyChooseScope::Any,
            });
            clause.player_scope = Some(PlayerFilter::Controller);
        }
        None => {
            for clause in tail.iter_mut() {
                clause.replace_with_gap(TRAILING_CLAUSE_GAP);
            }
        }
    }
}

/// The gap name every clause this rule rejects carries.
const TRAILING_CLAUSE_GAP: &str = "per_opponent_choice_trailing_clause";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::AbilityKind;
    use serde_json::{json, Value};

    #[test]
    fn whole_set_references_parse_with_their_quantity() {
        for (text, quantity, noun) in [
            (
                "destroy the chosen permanents.",
                ChosenSetQuantity::Whole,
                ChosenSetNoun::Permanent,
            ),
            (
                "destroy those creatures.",
                ChosenSetQuantity::Whole,
                ChosenSetNoun::Creature,
            ),
            (
                "destroy each of the chosen lands",
                ChosenSetQuantity::Whole,
                ChosenSetNoun::Land,
            ),
            (
                "destroy each permanent chosen this way.",
                ChosenSetQuantity::Whole,
                ChosenSetNoun::Permanent,
            ),
            (
                "destroy the artifacts chosen this way.",
                ChosenSetQuantity::Whole,
                ChosenSetNoun::Artifact,
            ),
            (
                "destroy the chosen artifact.",
                ChosenSetQuantity::SingularDefinite,
                ChosenSetNoun::Artifact,
            ),
            (
                "destroy that artifact.",
                ChosenSetQuantity::SingularDefinite,
                ChosenSetNoun::Artifact,
            ),
            (
                "destroy the permanent chosen this way.",
                ChosenSetQuantity::SingularDefinite,
                ChosenSetNoun::Permanent,
            ),
        ] {
            assert_eq!(destroy_chosen_set(text), Some((quantity, noun)), "{text}");
        }
        for text in [
            "destroy them.",
            "destroy it.",
            "destroy one of them.",
            "destroy the chosen permanents and draw a card.",
            "destroy the chosen permanentsx.",
        ] {
            assert_eq!(destroy_chosen_set(text), None, "{text}");
        }
    }

    /// Re-entry: a clause the pass rejected stays rejected when a later pass
    /// sees it as the chain's only trailing clause (the shape an enclosing
    /// chain's pass meets after absorbing a nested body whose own pass already
    /// ran). Hand-built from a parsed chain: after the first pass rejects both
    /// trailing clauses, drop the last one so the rejected "destroy the chosen
    /// permanents" is now the only, final clause after the choice, and run the
    /// pass again.
    #[test]
    fn a_rejected_clause_is_never_upgraded_on_re_entry() {
        let mut ir = super::super::parse_effect_chain_ir(
            "For each opponent, choose an artifact that player controls. Destroy the chosen permanents. You gain 1 life.",
            crate::types::ability::AbilityKind::Spell,
            &mut crate::parser::oracle_ir::context::ParseContext::default(),
        );
        let is_gap = |effect: &Effect| matches!(effect, Effect::Unimplemented { name, .. } if name == TRAILING_CLAUSE_GAP);
        assert_eq!(ir.clauses.len(), 3, "reach: choice + two trailing clauses");
        assert!(ir.clauses[1..].iter().all(|c| is_gap(&c.parsed.effect)));

        ir.clauses.truncate(2);
        enforce_per_opponent_choice_tail(&mut ir);
        assert!(
            is_gap(&ir.clauses[1].parsed.effect),
            "the rejected destroy stays a gap: {:?}",
            ir.clauses[1].parsed.effect
        );
    }

    /// A rejected clause keeps no executable metadata: an optional "you may"
    /// or an unless-payment would otherwise still prompt at runtime.
    #[test]
    fn a_rejected_clause_keeps_no_executable_metadata() {
        for text in [
            "For each opponent, choose an artifact that player controls. You may draw a card.",
            "For each opponent, choose an artifact that player controls. You gain 1 life unless you pay {2}.",
        ] {
            let ir = super::super::parse_effect_chain_ir(
                text,
                crate::types::ability::AbilityKind::Spell,
                &mut crate::parser::oracle_ir::context::ParseContext::default(),
            );
            let tail = ir.clauses.last().expect("trailing clause");
            assert!(
                matches!(&tail.parsed.effect, Effect::Unimplemented { name, .. } if name == TRAILING_CLAUSE_GAP),
                "{text}: {:?}",
                tail.parsed.effect
            );
            assert!(!tail.is_optional && !tail.parsed.optional, "{text}");
            assert!(tail.unless_pay.is_none() && tail.parsed.unless_pay.is_none(), "{text}");
            assert!(tail.repeat_for.is_none() && tail.player_scope.is_none(), "{text}");
            assert!(tail.condition.is_none() && tail.parsed.sub_ability.is_none(), "{text}");
        }
    }

    #[test]
    fn printed_chooser_local_pairs_and_their_four_neighbor_faces() {
        type Face<'a> = (
            &'a str,
            &'a str,
            &'a [&'a str],
            &'a [&'a str],
            &'a [&'a str],
        );
        let faces: &[Face<'_>] = &[
        ("Consuming Tide", "Each player chooses a nonland permanent they control. Return all nonland permanents not chosen this way to their owners' hands. Then you draw a card for each opponent who has more cards in their hand than you.", &[], &["Sorcery"], &[]),
        ("Divine Reckoning", "Each player chooses a creature they control. Destroy the rest.\nFlashback {5}{W}{W} (You may cast this card from your graveyard for its flashback cost. Then exile it.)", &["Flashback"], &["Sorcery"], &[]),
        ("Dredge the Mire", "Each opponent chooses a creature card in their graveyard. Put those cards onto the battlefield under your control.", &[], &["Sorcery"], &[]),
        ("Fell Beast's Shriek", "Each opponent chooses a creature they control. Tap and goad the chosen creatures. (Until your next turn, those creatures attack each combat if able and attack a player other than you if able.)\nSplice onto instant or sorcery {2}{U}{R} (As you cast an instant or sorcery spell, you may reveal this card from your hand and pay its splice cost. If you do, add this card's effects to that spell.)", &["Goad","Splice"], &["Sorcery"], &[]),
        ("Riches", "Aftermath (Cast this spell only from your graveyard. Then exile it.)\nEach opponent chooses a creature they control. You gain control of those creatures.", &["Aftermath"], &["Sorcery"], &[]),
        ("Summon: Valefor", "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after IV.)\nI — Sonic Wings — Each opponent chooses a creature with the greatest mana value among creatures they control. Return those creatures to their owners' hands.\nII, III, IV — Tap up to one target creature and put a stun counter on it.\nFlying", &["Flying"], &["Enchantment","Creature"], &["Saga","Drake"]),
        ("sAnS mERcY", "wHeN YoU pLAnESWalK tO tHIs pLAnE, eACh pLAyER cHoOSeS a nOnBlACk cREaTuRE tHEy cONtrOl. dEsTRoy tHOsE cREatUReS.\nwHeNEveR cHoAS EnSUEs, pERfoRm tHe foLLowiNG pROceSs X tiMEs, wHErE X iS tHe nUmBEr oF tImeS yOU'vE roLLeD tHe PlaNAr diE tHIs tuRN. eAcH oPPonENt LOseS 3 LiFE uNLeSs tHAt pLAyEr sAcRiFicEs A nOnLaND pErManENt OR diSCaRds a cArD.", &[], &["pLAnE"], &["sECreT","LaIR"])
        ];
        let strings = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        for &(name, text, keywords, types, subtypes) in faces {
            let parsed = json!(crate::parser::oracle::parse_oracle_text(
                text,
                name,
                &strings(keywords),
                &strings(types),
                &strings(subtypes)
            ));
            let mut node = if parsed["abilities"][0].is_object() {
                &parsed["abilities"][0]
            } else {
                &parsed["triggers"][0]["execute"]
            };
            let positive = matches!(name, "Dredge the Mire" | "Riches" | "sAnS mERcY");
            let mut effects = Vec::new();
            while node.is_object() {
                effects.push(node["effect"].clone());
                if positive {
                    assert!(
                        node["player_scope"].is_null()
                            && node["multi_target"].is_null()
                            && node["target_prompt"].is_null(),
                        "{name}: {node}"
                    );
                    assert_eq!(node["optional"], false);
                }
                node = &node["sub_ability"];
                if node.is_object() && positive {
                    assert_eq!(node["sub_link"], "SequentialSibling");
                }
            }
            if positive {
                assert_eq!(effects.len(), 2);
                let (scope, zone) = if name == "Dredge the Mire" {
                    ("Opponents", "Graveyard")
                } else if name == "sAnS mERcY" {
                    ("AllPlayers", "Battlefield")
                } else {
                    ("Opponents", "Battlefield")
                };
                let head = &effects[0];
                assert_eq!(head["type"], "ChooseFromZone");
                assert_eq!(head["chooser"], json!({"Each":scope}));
                assert_eq!(head["zone_owner"], json!({"Each":scope}));
                assert_eq!(head["zone"], zone);
                assert_eq!(head["candidate_source"], "Direct");
                assert_eq!(head["count"], 1);
                assert_eq!(head["up_to"], false);
                assert!(head["random"].is_null());
                assert_eq!(head["filter"]["type_filters"], json!(["Creature"]));
                assert_eq!(effects[1]["target"], json!({"type":"TrackedSet","id":0}));
                if name == "Riches" {
                    assert_eq!(effects[1]["type"], "GainControlAll");
                } else if zone == "Graveyard" {
                    assert_eq!(effects[1]["type"], "ChangeZoneAll");
                    assert_eq!(effects[1]["origin"], "Graveyard");
                    assert_eq!(effects[1]["destination"], "Battlefield");
                    assert_eq!(effects[1]["enters_under"], "You");
                } else {
                    assert_eq!(
                        head["filter"]["properties"],
                        json!([{"type":"NotColor","color":"Black"}])
                    );
                    assert_eq!(effects[1]["type"], "DestroyAll");
                    assert_eq!(effects[1]["cant_regenerate"], false);
                    assert_eq!(
                        parsed["triggers"][0]["mode"],
                        json!({"Planeswalked":{"role":"To"}})
                    );
                    assert_eq!(
                        parsed["triggers"][1]["execute"]["effect"]["name"],
                        "where_x_binding"
                    );
                }
                continue;
            }
            let expected = [
                ("Consuming Tide", json!([{"target":{"controller":"ScopedPlayer","properties":[],"type":"Typed","type_filters":["Permanent",{"Non":"Land"}]},"type":"TargetOnly"},{"description":"Return all nonland permanents not chosen this way to their owners' hands","name":"unparsed_verb_arguments","type":"Unimplemented"},{"count":{"qty":{"filter":{"attr":{"player":{"type":"ScopedPlayer"},"type":"HandSize"},"comparator":"GT","relation":{"type":"Opponent"},"type":"PlayerAttribute","value":{"qty":{"player":{"type":"Controller"},"type":"HandSize"},"type":"Ref"}},"type":"PlayerCount"},"type":"Ref"},"target":{"type":"Controller"},"type":"Draw"}])),
                ("Divine Reckoning", json!([{"target":{"controller":"ScopedPlayer","properties":[],"type":"Typed","type_filters":["Creature"]},"type":"TargetOnly"},{"cant_regenerate":false,"target":{"id":0,"type":"TrackedSet"},"type":"Destroy"}])),
                ("Fell Beast's Shriek", json!([{"target":{"controller":"ScopedPlayer","properties":[],"type":"Typed","type_filters":["Creature"]},"type":"TargetOnly"},{"scope":{"type":"Single"},"state":{"type":"Tap"},"target":{"type":"ParentTarget"},"type":"SetTapState"},{"target":{"type":"ParentTarget"},"type":"Goad"}])),
                ("Summon: Valefor", json!([{"target":{"controller":null,"properties":[{"comparator":"EQ","type":"Cmc","value":{"qty":{"function":"Max","property":"ManaValue","source":{"filter":{"controller":"ScopedPlayer","properties":[],"type":"Typed","type_filters":["Creature"]},"type":"Objects"},"type":"PropertyAggregate"},"type":"Ref"}}],"type":"Typed","type_filters":["Creature"]},"type":"TargetOnly"},{"destination":null,"target":{"id":0,"type":"TrackedSet"},"type":"Bounce"}])),
            ].into_iter().find_map(|(face, baseline)| (face == name).then_some(baseline)).expect("neighbor baseline");
            assert_eq!(Value::Array(effects), expected, "{name}");
            if name == "Divine Reckoning" {
                assert_eq!(
                    parsed["extractedKeywords"][0]["Flashback"]["data"]["generic"],
                    5
                );
            }
            if name == "Summon: Valefor" {
                for chapter in 2..=4 {
                    let trigger = &parsed["triggers"][chapter - 1];
                    assert_eq!(trigger["saga_chapter"], chapter);
                    assert_eq!(trigger["execute"]["effect"]["type"], "SetTapState");
                    assert_eq!(
                        trigger["execute"]["sub_ability"]["effect"]["counter_type"],
                        "stun"
                    );
                }
            }
        }
    }

    #[test]
    fn local_gain_control_with_a_duration_declines_both_instructions() {
        let ability = super::super::parse_effect_chain(
            "Each opponent chooses a creature they control. You gain control of those creatures until end of turn.",
            AbilityKind::Spell,
        );
        for (ability, fragment) in [
            (&ability, "Each opponent chooses a creature they control"),
            (
                ability.sub_ability.as_deref().expect("second instruction"),
                "You gain control of those creatures until end of turn",
            ),
        ] {
            assert!(
                matches!(ability.effect.as_ref(), Effect::Unimplemented { name, description }
                    if name == LOCAL_PAIR_GAP && description.as_deref() == Some(fragment)),
                "{:?}",
                ability.effect
            );
        }
    }

    #[test]
    fn printed_choices_from_other_players_permanents_keep_their_full_original_abilities() {
        // Whole-face spell chains from the production export, with Sadistic Shell
        // Game updated to its distributed-choice parse.
        let faces: serde_json::Value = serde_json::from_str(include_str!(
            "snapshots/foreign_per_player_choice_faces.json"
        ))
        .unwrap();
        for face in faces.as_array().unwrap() {
            let name = face["name"].as_str().unwrap();
            let parsed = crate::parser::oracle::parse_oracle_text(
                face["oracle"].as_str().unwrap(),
                name,
                &[],
                &["Sorcery".into()],
                &[],
            );
            assert_eq!(
                serde_json::json!(parsed.abilities),
                face["abilities"],
                "{name}"
            );
            assert!(
                parsed.triggers.is_empty()
                    && parsed.statics.is_empty()
                    && parsed.replacements.is_empty(),
                "{name}"
            );
        }
    }

    #[test]
    fn malformed_chooser_local_pairs_leave_only_the_dependent_instructions_as_gaps() {
        for text in [
            "Starting with you, each player chooses a creature. Destroy that creature.",
            "Starting with you, each player chooses a creature. Destroy those cards.",
            "Starting with you, each player chooses a target creature. Destroy those creatures.",
            "Starting with you, each player chooses up to one permanent with mana value 3 or greater from among permanents your opponents controlled. Exile those permanents.",
            "Starting with you, each player chooses up to one permanent with mana value 3 or greater from among permanents you control. Exile those permanents.",
            "Each opponent chooses a target creature card in their graveyard. Put those cards onto the battlefield under your control.",
            "Each opponent chooses a creature card in their graveyard. Put those cards onto the battlefield under your control tapped.",
            "Each opponent chooses a creature card in their graveyard. Put those cards onto the battlefield under their owners' control.",
            "Each player chooses a nonblack creature they control. Destroy that creature.",
            "If you control a creature, each player chooses a nonblack creature they control. Destroy those creatures.",
        ] {
            for (body, clause_count) in [(text.to_owned(), 2), (format!("{text} Draw a card."), 3)] {
                let ir = chain(&body);
                assert_eq!(ir.clauses.len(), clause_count, "{body}");
                for c in &ir.clauses[..2] {
                    assert!(matches!(&c.parsed.effect, Effect::Unimplemented {name,..} if name == LOCAL_PAIR_GAP),
                        "{text}: {:?}", c.parsed.effect);
                    assert!(c.condition.is_none() && c.player_scope.is_none() && c.multi_target.is_none() && !c.is_optional);
                }
                if let Some(draw) = ir.clauses.get(2) {
                    assert!(matches!(draw.parsed.effect, Effect::Draw {..}));
                }
            }
        }
    }

    #[test]
    fn shared_selection_preserves_printed_threshold_and_refuses_unconditional_reader_after_guard() {
        let bound=chain("Starting with you, each player chooses up to one permanent with mana value 5 or less from among permanents your opponents control. Exile those permanents.");
        let Effect::ChooseFromZone {
            filter: Some(TargetFilter::Typed(filter)),
            ..
        } = &bound.clauses[0].parsed.effect
        else {
            panic!("threshold choice")
        };
        assert_eq!(
            serde_json::json!(filter.properties),
            serde_json::json!([{"type":"Cmc","comparator":"LE","value":{"type":"Fixed","value":5}}])
        );
        let invalid=chain("Mill three cards. If you control a creature, each player chooses a creature. Destroy those creatures.");
        assert_eq!(invalid.clauses.len(), 3);
        assert!(matches!(
            invalid.clauses[0].parsed.effect,
            Effect::Mill { .. }
        ));
        assert!(invalid.clauses[1..].iter().all(
            |c| matches!(&c.parsed.effect,Effect::Unimplemented{name,..} if name==LOCAL_PAIR_GAP)
        ));
    }

    fn chain(text: &str) -> EffectChainIr {
        super::super::parse_effect_chain_ir(
            text,
            crate::types::ability::AbilityKind::Spell,
            &mut crate::parser::oracle_ir::context::ParseContext::default(),
        )
    }

    /// CR 608.2d + CR 707.2: a final "create a token that's a copy of one of
    /// those creatures[, except …]" becomes the controller's pick from the
    /// chosen set, any controller's creature eligible, with the exceptions
    /// carried onto the copy (Benthic Anomaly).
    #[test]
    fn a_final_copy_of_one_of_the_chosen_set_is_the_controllers_pick() {
        let ir = chain(
            "For each opponent, choose a creature that player controls. Create a token that's a copy of one of those creatures, except its power is equal to the total power of those creatures, its toughness is equal to the total toughness of those creatures, and it's a colorless Eldrazi creature.",
        );
        let tail = ir.clauses.last().expect("trailing clause");
        let Effect::EachPlayerCopyChosen {
            choose_filter,
            min: 1,
            max: 1,
            copy_modifications,
            scale: None,
            choose_scope: CopyChooseScope::Any,
        } = &tail.parsed.effect
        else {
            panic!("the controller's copy pick: {:?}", tail.parsed.effect);
        };
        assert_eq!(
            choose_filter,
            &TargetFilter::TrackedSet {
                id: TrackedSetId(0)
            }
        );
        assert_eq!(tail.player_scope, Some(PlayerFilter::Controller));
        assert!(copy_modifications
            .iter()
            .any(|m| matches!(m, ContinuousModification::SetPowerDynamic { .. })));
        assert!(copy_modifications
            .iter()
            .any(|m| matches!(m, ContinuousModification::SetToughnessDynamic { .. })));
        assert!(copy_modifications.contains(&ContinuousModification::SetColor { colors: vec![] }));
    }

    /// The copy continuation is fail-closed like the destroy one: a noun the
    /// choice doesn't imply, an exception body the grammar can't read, or
    /// another clause after it each leave the honest gap.
    /// Synthetic inputs: no printed card has these exact clauses. Nearest printed
    /// card: Benthic Anomaly.
    #[test]
    fn an_unsupported_copy_continuation_stays_a_gap() {
        for text in [
            "For each opponent, choose an artifact that player controls. Create a token that's a copy of one of those creatures.",
            "For each opponent, choose a creature that player controls. Create a token that's a copy of one of those creatures, except its color is blue.",
            "For each opponent, choose a creature that player controls. Create a token that's a copy of one of those creatures. You gain 1 life.",
        ] {
            let ir = chain(text);
            let tail = ir.clauses.last().expect("trailing clause");
            assert!(
                matches!(&tail.parsed.effect, Effect::Unimplemented { name, .. } if name == TRAILING_CLAUSE_GAP),
                "{text}: {:?}",
                tail.parsed.effect
            );
            assert!(tail.player_scope.is_none(), "{text}");
        }
    }

    /// Meteor's cast-from-exile body is one chunk, so its choice is the
    /// conditional chunk's own clause in the enclosing chain (the nested-body
    /// path, which parses a multi-chunk body as its own chain and absorbs it,
    /// is not taken). Pinned so a splitter change that routes it through the
    /// nested path is seen here first.
    #[test]
    fn meteor_conditional_body_is_a_single_chunk() {
        let chunks = super::super::sequence::split_clause_sequence(
            "for each opponent, choose an artifact or land that player controls",
        );
        assert_eq!(chunks.len(), 1, "{chunks:?}");
    }
}

#[cfg(test)]
mod revealed_choice_tests {
    use super::*;
    use crate::types::ability::{
        AbilityKind, ChooseFromZoneConstraint, Comparator, DigRestOrder, DigRestRemainder,
        DigSource, InstructionResultDeclaration, LibraryPosition, QuantityExpr,
    };

    const REVEAL: &str = "Reveal the top ten cards of your library.";
    const CHOICE: &str = "Starting with the next opponent in turn order, each opponent chooses a different nonland card from among them.";
    const DISPOSITION: &str = "Put the chosen cards into your hand and the rest on the bottom of your library in a random order.";

    /// CR 701.20a: a constrained Dig is never the plain-reveal shape, so the
    /// revealed-choice pairing never binds to it.
    #[test]
    fn constrained_dig_is_not_a_controller_library_reveal() {
        let dig = |constraint| Effect::Dig {
            player: TargetFilter::Controller,
            count: QuantityExpr::Fixed { value: 3 },
            destination: None,
            keep_count: None,
            keep_count_expr: None,
            up_to: false,
            filter: TargetFilter::Any,
            rest_destination: None,
            rest_remainder: DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Preserve,
            reveal: true,
            enter_tapped: false,
            enters_attacking: false,
            source: DigSource::Library,
            enter_with_counters: vec![],
            second_keep: None,
            constraint,
        };

        assert!(is_controller_library_reveal(&dig(None)));
        assert!(!is_controller_library_reveal(&dig(Some(
            ChooseFromZoneConstraint::TotalManaValue {
                comparator: Comparator::LE,
                value: 4,
            }
        ))));
    }

    #[test]
    fn per_opponent_choice_binds_both_disposition_legs_to_the_reveal_collector() {
        let chain = super::super::parse_effect_chain(
            &format!("{REVEAL} {CHOICE} {DISPOSITION}"),
            AbilityKind::Spell,
        );
        assert!(matches!(*chain.effect, Effect::RevealTop { count: 10, .. }));
        let collector = chain.sub_ability.as_deref().expect("collector");
        assert_eq!(
            collector.starting_with,
            Some(TurnOrderAnchor::NEXT_OPPONENT)
        );
        assert!(is_revealed_collector(&collector.effect));
        let Some(InstructionResultDeclaration::Choice { id }) = collector.declares_return_result
        else {
            panic!("expected a choice declaration, got {collector:#?}");
        };
        let hand = collector.sub_ability.as_deref().expect("chosen cards leg");
        let remainder = hand.sub_ability.as_deref().expect("remainder leg");
        assert!(is_choice_result_reader(&hand.effect, Zone::Hand));
        assert!(matches!(
            &*remainder.effect,
            Effect::ChangeZoneAll {
                origin: Some(Zone::Library),
                destination: Zone::Library,
                target: TargetFilter::ChoiceResult,
                library_position: Some(LibraryPosition::Bottom),
                random_order: true,
                ..
            }
        ));
        assert_eq!(
            hand.reads_return_result,
            Some((
                id,
                InstructionResultRead::Choice {
                    side: ChoiceResultSide::Chosen
                }
            ))
        );
        assert_eq!(
            remainder.reads_return_result,
            Some((
                id,
                InstructionResultRead::Choice {
                    side: ChoiceResultSide::Unchosen
                }
            ))
        );
        assert!(remainder.sub_ability.is_none());
    }

    #[test]
    fn per_opponent_choice_rejects_unbound_reveal_dispositions() {
        for text in [
            format!("{REVEAL} Draw a card. {CHOICE} {DISPOSITION}"),
            format!("Look at the top ten cards of your library. {CHOICE} {DISPOSITION}"),
            format!("{REVEAL} {CHOICE}"),
            format!("{REVEAL} {CHOICE} Put the chosen cards into your hand."),
            format!("{REVEAL} {CHOICE} {DISPOSITION} Draw a card."),
        ] {
            let chain = super::super::parse_effect_chain(&text, AbilityKind::Spell);
            let nodes: Vec<_> =
                std::iter::successors(Some(&chain), |node| node.sub_ability.as_deref()).collect();
            assert!(nodes.iter().any(|node| matches!(&*node.effect, Effect::Unimplemented { name, .. } if name == LOCAL_PAIR_GAP)), "{text}");
            assert!(
                nodes.iter().all(|node| !is_revealed_collector(&node.effect)
                    && node.reads_return_result.is_none()),
                "{text}"
            );
        }
    }
}
