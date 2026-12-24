//! CR 700.3 + CR 608: Pile-separation parser.
//!
//! Recognises the three-sentence Make-an-Example shape:
//!
//! ```text
//! Each opponent separates the creatures they control into two piles.
//! For each opponent, you choose one of their piles.
//! Each opponent sacrifices the creatures in their chosen pile.
//! ```
//!
//! Output: a single `Effect::SeparateIntoPiles` whose `chosen_pile_effect`
//! is the trailing-sentence sub-effect (a `Sacrifice` for Make an Example).
//! Replaces the prior `Unimplemented{name:"separate"} → Unimplemented{name:"choose"}
//! → Sacrifice` chain plus the spurious `repeat_for` sub-ability.
//!
//! Architectural rules:
//! * Nom combinators for ALL dispatch — never `find` / `contains` /
//!   `split_once` / `starts_with` for parsing.
//! * Builds for the *class* of cards (any "each opponent separates ... into
//!   two piles. For each opponent, you choose ... Each opponent <effect> ...
//!   their chosen pile" card), not just Make an Example. The trailing
//!   sub-effect is parsed by the existing imperative chain parser so future
//!   variants (mill, exile, return-to-hand) come for free.

use nom::branch::alt;
use nom::bytes::complete::{tag, tag_no_case};
use nom::combinator::{opt, value};
use nom::sequence::{preceded, terminated};
use nom::Parser;

use crate::parser::oracle_nom::error::{OracleError, OracleResult};
use crate::parser::oracle_nom::primitives::parse_number;
use crate::parser::oracle_nom::target::{controller_phrase_among_mixed_case, ControllerPhrase};
use crate::types::ability::{
    AbilityDefinition, AbilityKind, ControllerRef, Effect, LibraryPosition, LibraryTopDisclosure,
    PileChooser, PileFaceAssignment, PileSeparator, PileSource, PlayerScope, QuantityExpr,
    TargetFilter, TypeFilter, TypedFilter, VoterScope,
};
use crate::types::zones::{EtbTapState, Zone};

use super::oracle_effect::parse_effect_chain_with_context_and_provenance;
use super::oracle_ir::context::ParseContext;
use super::oracle_ir::history_provenance::{InstructionStep, PendingHistory, PileDisposition};
use super::oracle_ir::trigger::PileIr;

/// CR 700.3: Detect and parse the full pile-separation block into typed trigger
/// IR, or return `None` if the input doesn't match.
///
/// The input is the joined effect-body text (multi-sentence). The dispatcher
/// in `parser/oracle.rs` calls this BEFORE generic chain parsing so the
/// three-sentence chain is consumed as a single unit rather than parsed into
/// three Unimplemented chunks.
///
/// Supports battlefield partitions, public library reveals, and private library looks:
/// 1. **Battlefield partition** (Make an Example): "Each opponent separates the
///    creatures they control into two piles. For each opponent, you choose one
///    of their piles. Each opponent sacrifices the creatures in their chosen pile."
/// 2. **Reveal-from-library** (Fact or Fiction): "Reveal the top N cards of your
///    library. An opponent separates those cards into two piles. Put one pile
///    into your hand and the other into your graveyard." The disposition seam
///    also accepts the sibling wording "the rest".
/// 3. **Private library look** with an optional tail after the disposition.
pub(crate) fn parse_separate_into_piles_ir<'a>(
    text: &'a str,
    kind: AbilityKind,
    ctx: &ParseContext,
) -> Option<(PileIr, &'a str)> {
    if let Ok((tail, effect)) = parse_private_library_piles(text, kind) {
        let source = text[..text.len() - tail.len()].trim_end();
        return Some((
            PileIr::new(effect).with_source(source).with_context(ctx),
            tail,
        ));
    }
    // Try the reveal-from-library shape first (Fact or Fiction family).
    let mut history = Vec::new();
    let effect = try_parse_reveal_separate(text, kind).or_else(|| {
        // Fall through to the battlefield partition shape (Make an Example family).
        let (rest, partition_subject) = parse_separates_line(text)?;
        let (rest, chooser) = parse_choose_line(rest)?;
        let trailing = rest.trim_start();
        if trailing.is_empty() {
            return None;
        }
        // Parse the trailing sentence (the per-pile sub-effect) through the
        // standard imperative chain parser. For Make an Example this yields a
        // `Sacrifice { target: ParentTarget }` chain — the runtime resolver
        // re-binds `controller` to each subject before applying it.
        //
        // CR 700.3b: the pile is not an object — the sub-effect's target is
        // wired by the resolver per-object, not via the parsed `target_filter`.
        // CR 608.2c: this continues the partition/choice instruction; it is
        // applied per selected object, not placed on the stack as a new ability.
        let parsed = parse_effect_chain_with_context_and_provenance(
            trailing,
            kind,
            &mut ParseContext::default(),
        );
        // Reject if the trailing sentence didn't yield a real effect (the parser
        // returns an Unimplemented stub on failure).
        if matches!(*parsed.value.effect, Effect::Unimplemented { .. }) {
            return None;
        }
        // CR 700.3 + CR 608.2c: Build a sub-effect with a generic ParentTarget
        // filter so the runtime's per-object loop in `apply_pile_effect` sets
        // the target via `TargetRef::Object`. Force-rewrite the sub-effect's
        // target filter to `ParentTarget` so the per-object pipeline routes
        // through the standard sacrifice handler unambiguously.
        history = parsed
            .history
            .into_iter()
            .map(|record| {
                PendingHistory::nested(record, InstructionStep::Pile(PileDisposition::Chosen))
            })
            .collect();
        let mut sub_def = parsed.value;
        rewrite_sub_effect_target_to_parent(&mut sub_def.effect);

        Some(Effect::SeparateIntoPiles {
            partition_subject,
            separator: None,
            pile_chooser: None,
            pile_faces: None,
            // CR 700.3: Make an Example partitions creatures specifically;
            // the Liliana −6 follow-up will pass a wider filter. Defaulting
            // to the parsed subject filter is a future extension — for now
            // we hardcode Creature, which is the only printed shape.
            object_filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)),
            chooser,
            chosen_pile_effect: Box::new(sub_def),
            pile_source: crate::types::ability::PileSource::Battlefield,
            unchosen_pile_effect: None,
        })
    })?;

    Some((
        PileIr::new(effect)
            .with_history(history)
            .with_source(text)
            .with_context(ctx),
        "",
    ))
}

/// CR 700.3 + CR 700.3a: Consume the "Each opponent separates the creatures
/// they control into two piles." opener. Returns the remainder and the
/// `VoterScope` for the partitioning subject. Currently supports the
/// "each opponent" shape; "target player separates ..." (Liliana −6) is a
/// leaf extension on `VoterScope` and slots in here as another `alt()`
/// branch.
fn parse_separates_line(input: &str) -> Option<(&str, VoterScope)> {
    let res: nom::IResult<&str, VoterScope, OracleError<'_>> = value(
        VoterScope::EachOpponent,
        tag_no_case("each opponent separates "),
    )
    .parse(input);
    let (rest, scope) = res.ok()?;
    // Consume "the creatures they control " — the subject filter is fixed
    // for the current shape (see comment in caller about Creature default).
    let rest = consume_creatures_they_control(rest)?;
    let res: nom::IResult<&str, (), OracleError<'_>> =
        value((), tag_no_case("into two piles")).parse(rest);
    let (rest, ()) = res.ok()?;
    // Optional trailing period and whitespace.
    let rest = rest.trim_start_matches('.').trim_start();
    Some((rest, scope))
}

fn consume_creatures_they_control(input: &str) -> Option<&str> {
    // Two variants: "the creatures they control " and the rarer "creatures
    // they control " (no article), so the article is optional.
    let res: nom::IResult<&str, (), OracleError<'_>> = value(
        (),
        (
            opt(tag_no_case("the ")),
            tag_no_case("creatures "),
            controller_phrase_among_mixed_case(&[ControllerPhrase::THEY_CONTROL]),
            tag(" "),
        ),
    )
    .parse(input);
    res.ok().map(|(rest, ())| rest)
}

/// CR 700.3 + CR 608.2c: Consume "For each opponent, you choose one of their
/// piles." (or the bare "You choose one of their piles."). Returns the
/// remainder and the chooser scope.
fn parse_choose_line(input: &str) -> Option<(&str, PlayerScope)> {
    let res: nom::IResult<&str, (), OracleError<'_>> = value(
        (),
        alt((
            tag_no_case("for each opponent, you choose "),
            tag_no_case("you choose "),
        )),
    )
    .parse(input);
    let (rest, ()) = res.ok()?;
    let res: nom::IResult<&str, (), OracleError<'_>> = value(
        (),
        alt((tag_no_case("one of their piles"), tag_no_case("one pile"))),
    )
    .parse(rest);
    let (rest, ()) = res.ok()?;
    let rest = rest.trim_start_matches('.').trim_start();
    Some((rest, PlayerScope::Controller))
}

/// Rewrite the sub-effect's primary target filter to `TargetFilter::ParentTarget`
/// so the runtime per-object loop in `effects/separate_piles::apply_pile_effect`
/// can pass each pile object through `targets[0]` and have the standard
/// sacrifice/exile/bounce handler pick it up. Currently only `Effect::Sacrifice`
/// is exercised; extend with new effect arms as new pile-effect shapes ship.
fn rewrite_sub_effect_target_to_parent(effect: &mut Effect) {
    if let Effect::Sacrifice { target, count, .. } = effect {
        // `SeparateIntoPiles` applies this sub-effect once per object in the
        // chosen pile. Keep the sub-effect canonical as "sacrifice this one
        // parent target"; the parsed "all" cardinality belongs to the pile loop.
        *target = TargetFilter::ParentTarget;
        *count = QuantityExpr::Fixed { value: 1 }.into();
    }
}

/// CR 700.3 + CR 701.20e: Look privately, partition, then dispose of the two piles.
/// Returns the first instruction after the disposition.
pub(super) fn parse_private_library_piles(
    input: &str,
    kind: AbilityKind,
) -> OracleResult<'_, Effect> {
    let (rest, separator) = parse_private_pile_separator_head(input)?;
    let rest = match separator {
        PileSeparator::ElectedOpponent => {
            preceded(pile_sentence_boundary, tag_no_case("they look at the top "))
                .parse(rest)?
                .0
        }
        PileSeparator::Controller | PileSeparator::TargetOpponent { .. } => rest,
    };
    let (rest, count) = parse_number(rest)?;
    let (rest, _) = (
        alt((tag_no_case(" cards"), tag_no_case(" card"))),
        tag_no_case(" of your library and separate"),
    )
        .parse(rest)?;
    let (rest, _) = match separator {
        PileSeparator::TargetOpponent { .. } => tag_no_case("s").parse(rest)?,
        PileSeparator::Controller | PileSeparator::ElectedOpponent => (rest, ""),
    };
    let (rest, _) = terminated(
        tag_no_case(" them into a face-down pile and a face-up pile"),
        pile_sentence_boundary,
    )
    .parse(rest)?;

    let (rest, (chooser, other_effect)) = match separator {
        PileSeparator::Controller => {
            let (rest, _) = terminated(
                (
                    tag_no_case("an opponent chooses one of "),
                    alt((tag_no_case("the"), tag_no_case("those"))),
                    tag_no_case(" piles"),
                ),
                pile_sentence_boundary,
            )
            .parse(rest)?;
            let (rest, effect) = preceded(
                (
                    tag_no_case("put "),
                    alt((
                        tag_no_case("the cards in that pile"),
                        tag_no_case("that pile"),
                    )),
                    tag_no_case(" into your hand and "),
                ),
                alt((
                    value(
                        make_change_zone_effect(Zone::Graveyard),
                        tag_no_case("the other into your graveyard"),
                    ),
                    // CR 401.4: The library owner arranges the bottom pile.
                    value(
                        Effect::PutAtLibraryPosition {
                            target: TargetFilter::ParentTarget,
                            count: QuantityExpr::Fixed { value: 1 },
                            position: LibraryPosition::Bottom,
                            arranger: None,
                        },
                        tag_no_case("the rest on the bottom of your library in any order"),
                    ),
                )),
            )
            .parse(rest)?;
            (rest, (PileChooser::ElectedOpponent, effect))
        }
        PileSeparator::ElectedOpponent | PileSeparator::TargetOpponent { .. } => {
            let (rest, _) = (
                tag_no_case("put one pile into your hand and "),
                tag_no_case("the other into your graveyard"),
            )
                .parse(rest)?;
            (
                rest,
                (
                    PileChooser::Controller,
                    make_change_zone_effect(Zone::Graveyard),
                ),
            )
        }
    };
    let (tail, _) = alt((pile_sentence_boundary, nom::combinator::eof)).parse(rest)?;
    Ok((
        tail,
        Effect::SeparateIntoPiles {
            partition_subject: VoterScope::AnOpponent,
            separator: Some(separator),
            pile_chooser: Some(chooser),
            pile_faces: Some(PileFaceAssignment::FaceDownFirst),
            object_filter: TargetFilter::Any,
            chooser: PlayerScope::Controller,
            chosen_pile_effect: Box::new(AbilityDefinition::new(
                kind,
                make_change_zone_effect(Zone::Hand),
            )),
            pile_source: PileSource::RevealedFromLibraryTop {
                count,
                disclosure: LibraryTopDisclosure::LookedAtBySeparator,
            },
            unchosen_pile_effect: Some(Box::new(AbilityDefinition::new(kind, other_effect))),
        },
    ))
}

pub(super) fn parse_private_pile_separator_head(input: &str) -> OracleResult<'_, PileSeparator> {
    alt((
        value(PileSeparator::Controller, tag_no_case("look at the top ")),
        value(
            PileSeparator::TargetOpponent {
                target: TargetFilter::Opponent,
            },
            tag_no_case("target opponent looks at the top "),
        ),
        value(
            PileSeparator::ElectedOpponent,
            tag_no_case("choose an opponent"),
        ),
    ))
    .parse(input)
}

fn pile_sentence_boundary(input: &str) -> OracleResult<'_, &str> {
    preceded(tag("."), nom::character::complete::multispace0).parse(input)
}

/// CR 700.3 + CR 701.20a: Parse the "Reveal the top N cards ... An opponent
/// separates ... Put one pile into [zone] and the other into [zone]" shape.
/// Builds for the class: any reveal-top-N → opponent-separates → zone-routing
/// card with a FIXED reveal count (Fact or Fiction, Steam Augury, etc.).
/// `PileSource::RevealedFromLibraryTop { count: u32 }` holds a fixed count, so
/// variable-count members like Epiphany at the Drownyard ("top X cards") are
/// not representable here yet.
fn try_parse_reveal_separate(text: &str, kind: AbilityKind) -> Option<Effect> {
    // Sentence 1: "Reveal the top N cards of your library."
    let (rest, count) = parse_reveal_top_sentence(text)?;
    // Sentence 2: "An opponent separates those cards into two piles."
    let (rest, partition_subject) = parse_opponent_separates_sentence(rest)?;
    // Sentence 3: "Put one pile into your hand and the other into your graveyard."
    let rest = rest.trim_start();
    let (chosen_zone, unchosen_zone) = parse_pile_disposition_sentence(rest)?;

    // CR 700.3b: Build sub-effects for chosen and unchosen piles.
    // The resolver applies these per-object via `TargetFilter::ParentTarget`.
    let chosen_pile_effect = Box::new(AbilityDefinition::new(
        kind,
        make_change_zone_effect(chosen_zone),
    ));
    let unchosen_pile_effect = Some(Box::new(AbilityDefinition::new(
        kind,
        make_change_zone_effect(unchosen_zone),
    )));

    Some(Effect::SeparateIntoPiles {
        partition_subject,
        separator: None,
        pile_chooser: None,
        pile_faces: None,
        // CR 700.3: revealed cards are the objects being separated —
        // no battlefield filter applies.
        object_filter: TargetFilter::Any,
        chooser: PlayerScope::Controller,
        chosen_pile_effect,
        pile_source: PileSource::RevealedFromLibraryTop {
            count,
            disclosure: LibraryTopDisclosure::Revealed,
        },
        unchosen_pile_effect,
    })
}

/// Parse "Reveal the top N cards of your library." — returns remainder and count.
fn parse_reveal_top_sentence(input: &str) -> Option<(&str, u32)> {
    // CR 701.20a: "Reveal" is a keyword action.
    let res: nom::IResult<&str, &str, OracleError<'_>> =
        tag_no_case("reveal the top ").parse(input);
    let (rest, _) = res.ok()?;
    // Parse the count ("five", "7", etc.) using the shared number combinator.
    let (rest, count) = parse_number(rest).ok()?;
    // Consume " cards of your library" (with optional plural).
    let res: nom::IResult<&str, (), OracleError<'_>> = value(
        (),
        alt((
            tag_no_case(" cards of your library"),
            tag_no_case(" card of your library"),
        )),
    )
    .parse(rest);
    let (rest, ()) = res.ok()?;
    let rest = rest.trim_start_matches('.').trim_start();
    Some((rest, count))
}

/// Parse "An opponent separates those cards into two piles." — returns remainder
/// and the `VoterScope` for the partitioner.
fn parse_opponent_separates_sentence(input: &str) -> Option<(&str, VoterScope)> {
    // CR 700.3a: "An opponent" or "target opponent" separates.
    let res: nom::IResult<&str, VoterScope, OracleError<'_>> = alt((
        value(
            VoterScope::AnOpponent,
            tag_no_case("an opponent separates "),
        ),
        value(
            VoterScope::AnOpponent,
            tag_no_case("target opponent separates "),
        ),
    ))
    .parse(input);
    let (rest, scope) = res.ok()?;
    // Consume "those cards into two piles" or "them into two piles".
    let res: nom::IResult<&str, (), OracleError<'_>> = value(
        (),
        alt((
            tag_no_case("those cards into two piles"),
            tag_no_case("them into two piles"),
        )),
    )
    .parse(rest);
    let (rest, ()) = res.ok()?;
    let rest = rest.trim_start_matches('.').trim_start();
    Some((rest, scope))
}

/// Parse "Put one pile into your hand and the other into your graveyard." —
/// returns (chosen_zone, unchosen_zone). Also accepts "the rest" and handles
/// both zone orderings.
fn parse_pile_disposition_sentence(input: &str) -> Option<(Zone, Zone)> {
    // CR 700.3 + card text: the pile the controller selects is put into their
    // chosen zone (hand), the unchosen pile into the other named zone.
    let res: nom::IResult<&str, (), OracleError<'_>> =
        value((), tag_no_case("put one pile into your ")).parse(input);
    let (rest, ()) = res.ok()?;
    let (rest, chosen_zone) = parse_zone_name(rest)?;
    // Consume the independently varying unchosen-pile reference and prefix.
    let res: nom::IResult<&str, (), OracleError<'_>> = value((), tag_no_case(" and ")).parse(rest);
    let (rest, ()) = res.ok()?;
    let res: nom::IResult<&str, (), OracleError<'_>> =
        value((), alt((tag_no_case("the other"), tag_no_case("the rest")))).parse(rest);
    let (rest, ()) = res.ok()?;
    let res: nom::IResult<&str, (), OracleError<'_>> =
        value((), tag_no_case(" into your ")).parse(rest);
    let (rest, ()) = res.ok()?;
    let (rest, unchosen_zone) = parse_zone_name(rest)?;
    // Only allow optional trailing period/whitespace then EOF; reject any
    // remaining rules text so cards with riders are not marked supported.
    let rest = rest.trim_start_matches('.');
    let rest = rest.trim();
    if !rest.is_empty() {
        return None;
    }
    Some((chosen_zone, unchosen_zone))
}

/// Parse a zone name from Oracle text ("hand", "graveyard", "library").
fn parse_zone_name(input: &str) -> Option<(&str, Zone)> {
    let res: nom::IResult<&str, Zone, OracleError<'_>> = alt((
        value(Zone::Hand, tag_no_case("hand")),
        value(Zone::Graveyard, tag_no_case("graveyard")),
        value(Zone::Library, tag_no_case("library")),
        value(Zone::Exile, tag_no_case("exile")),
    ))
    .parse(input);
    res.ok()
}

/// Build a minimal `Effect::ChangeZone` for pile sub-effects. The target is
/// `ParentTarget` because the runtime resolver applies this per-object.
fn make_change_zone_effect(destination: Zone) -> Effect {
    Effect::ChangeZone {
        actor: crate::types::ability::LibraryInstructionActor::Controller,
        library_shuffle: Default::default(),
        origin: None,
        destination,
        target: TargetFilter::ParentTarget,
        owner_library: false,
        enter_transformed: false,
        enters_under: None,
        enter_tapped: EtbTapState::Unspecified,
        enters_attacking: false,
        up_to: false,
        enter_with_counters: vec![],
        conditional_enter_with_counters: vec![],
        face_down_profile: None,
        enters_modified_if: None,
    }
}

/// CR 700.3 + CR 608.2c: Mid-chain pile-separation recognizer for the
/// "An opponent separates those cards into two piles. Put all cards from
/// the pile of your choice onto the battlefield under your control and
/// the rest into their owners' graveyards." shape (Boneyard Parley).
///
/// Called from the chunk loop in `parse_effect_chain_ir` when a chunk
/// starts with "an opponent separates". Takes the joined text from that
/// chunk onward and returns a synthesized `AbilityDefinition` wrapping
/// `Effect::SeparateIntoPiles { pile_source: ExiledThisWay, .. }`.
pub(crate) fn try_parse_mid_chain_opponent_separates(
    text: &str,
    kind: AbilityKind,
) -> Option<AbilityDefinition> {
    // Sentence 1: "An opponent separates those cards into two piles."
    let (rest, partition_subject) = parse_opponent_separates_sentence(text)?;
    // Sentence 2: pile disposition — must parse the Boneyard Parley shape
    // ("Put all cards from the pile of your choice onto the battlefield
    // under your control and the rest into their owners' graveyards.")
    // as well as the simpler Fact-or-Fiction-like shapes.
    let rest = rest.trim_start();
    if rest.is_empty() {
        return None;
    }
    // Try the extended disposition (Boneyard Parley shape) first.
    if let Some((chosen_effect, unchosen_effect)) = parse_exiled_pile_disposition(rest, kind) {
        return Some(AbilityDefinition::new(
            kind,
            Effect::SeparateIntoPiles {
                partition_subject,
                separator: None,
                pile_chooser: None,
                pile_faces: None,
                object_filter: TargetFilter::Any,
                chooser: PlayerScope::Controller,
                chosen_pile_effect: Box::new(chosen_effect),
                pile_source: PileSource::ExiledThisWay,
                unchosen_pile_effect: Some(Box::new(unchosen_effect)),
            },
        ));
    }
    // Fall back to the standard "Put one pile into your [zone] and the
    // other into your [zone]." disposition (shared with Fact or Fiction).
    if let Some((chosen_zone, unchosen_zone)) = parse_pile_disposition_sentence(rest) {
        let chosen_pile_effect = Box::new(AbilityDefinition::new(
            kind,
            make_change_zone_effect(chosen_zone),
        ));
        let unchosen_pile_effect = Some(Box::new(AbilityDefinition::new(
            kind,
            make_change_zone_effect(unchosen_zone),
        )));
        return Some(AbilityDefinition::new(
            kind,
            Effect::SeparateIntoPiles {
                partition_subject,
                separator: None,
                pile_chooser: None,
                pile_faces: None,
                object_filter: TargetFilter::Any,
                chooser: PlayerScope::Controller,
                chosen_pile_effect,
                pile_source: PileSource::ExiledThisWay,
                unchosen_pile_effect,
            },
        ));
    }
    None
}

/// CR 700.3 + CR 608.2c: Parse the Boneyard Parley disposition:
/// "Put all cards from the pile of your choice onto the battlefield under
/// your control and the rest into their owners' graveyards."
///
/// Returns (chosen_pile_effect, unchosen_pile_effect) as `AbilityDefinition`s.
fn parse_exiled_pile_disposition(
    input: &str,
    kind: AbilityKind,
) -> Option<(AbilityDefinition, AbilityDefinition)> {
    // "Put all cards from the pile of your choice onto the battlefield
    //  under your control and the rest into their owners' graveyards."
    let res: nom::IResult<&str, (), OracleError<'_>> = value(
        (),
        alt((
            tag_no_case("put all cards from the pile of your choice "),
            tag_no_case("put the cards in the pile of your choice "),
            tag_no_case("put the pile of your choice "),
        )),
    )
    .parse(input);
    let (rest, ()) = res.ok()?;

    // Parse chosen destination directly to (Zone, Option<ControllerRef>).
    let res: nom::IResult<&str, (Zone, Option<ControllerRef>), OracleError<'_>> = alt((
        value(
            (Zone::Battlefield, Some(ControllerRef::You)),
            tag_no_case("onto the battlefield under your control"),
        ),
        value((Zone::Hand, None), tag_no_case("into your hand")),
        value((Zone::Graveyard, None), tag_no_case("into your graveyard")),
    ))
    .parse(rest);
    let (rest, (chosen_zone, chosen_enters_under)) = res.ok()?;

    // Consume " and the rest " or " and put the rest "
    let res: nom::IResult<&str, (), OracleError<'_>> = value(
        (),
        alt((
            tag_no_case(" and the rest "),
            tag_no_case(" and put the rest "),
            tag_no_case(". put the rest "),
        )),
    )
    .parse(rest);
    let (rest, ()) = res.ok()?;

    // Parse unchosen destination.
    let res: nom::IResult<&str, Zone, OracleError<'_>> = alt((
        value(
            Zone::Graveyard,
            tag_no_case("into their owners' graveyards"),
        ),
        value(Zone::Graveyard, tag_no_case("into their owner's graveyard")),
        value(Zone::Graveyard, tag_no_case("into your graveyard")),
        value(Zone::Hand, tag_no_case("into your hand")),
        value(Zone::Exile, tag_no_case("into exile")),
    ))
    .parse(rest);
    let (rest, unchosen_zone) = res.ok()?;

    // Only allow trailing period/whitespace.
    let rest = rest.trim_start_matches('.');
    let rest = rest.trim();
    if !rest.is_empty() {
        return None;
    }

    // Build chosen pile sub-effect.
    let chosen_effect = AbilityDefinition::new(
        kind,
        Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: None,
            destination: chosen_zone,
            target: TargetFilter::ParentTarget,
            owner_library: false,
            enter_transformed: false,
            enters_under: chosen_enters_under,
            enter_tapped: EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            enters_modified_if: None,
        },
    );

    // Build unchosen pile sub-effect.
    let unchosen_effect = AbilityDefinition::new(kind, make_change_zone_effect(unchosen_zone));

    Some((chosen_effect, unchosen_effect))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creatures_they_control_marker() {
        for head in ["the creatures", "creatures"] {
            assert_eq!(
                consume_creatures_they_control(&format!("{head} they control into two piles")),
                Some("into two piles"),
                "{head:?}"
            );
            for declined in [
                "you control",
                "that player controls",
                "controlled by that player",
                "the chosen player controls",
            ] {
                assert_eq!(
                    consume_creatures_they_control(&format!("{head} {declined} into two piles")),
                    None,
                    "{head:?} {declined:?}"
                );
            }
        }
    }

    /// The pile line keeps its original case, so a capitalized controller phrase
    /// is consumed exactly as its lowercase spelling is.
    #[test]
    fn creatures_they_control_marker_mixed_case() {
        for head in ["The Creatures", "Creatures"] {
            assert_eq!(
                consume_creatures_they_control(&format!("{head} They Control into two piles")),
                Some("into two piles"),
                "{head:?}"
            );
        }
    }

    const PRIVATE_PARTITION: &str = " at the top four cards of your library and separate";
    const PRIVATE_FACES: &str = " them into a face-down pile and a face-up pile.";
    const CONTROLLER_DISPOSITION: &str =
        " Put one pile into your hand and the other into your graveyard.";
    const OPPONENT_DISPOSITION: &str =
        " An opponent chooses one of the piles. Put that pile into your hand and the other into your graveyard.";
    const BOTTOM_DISPOSITION: &str =
        " An opponent chooses one of those piles. Put the cards in that pile into your hand and the rest on the bottom of your library in any order.";
    const RING: &str = "The Ring tempts you.";

    #[test]
    fn parses_private_library_pile_roles_and_destinations() {
        for (opener, verb_suffix, disposition, separator, chooser, bottom) in [
            (
                "Target opponent looks",
                "s",
                CONTROLLER_DISPOSITION,
                PileSeparator::TargetOpponent {
                    target: TargetFilter::Opponent,
                },
                PileChooser::Controller,
                false,
            ),
            (
                "Choose an opponent. They look",
                "",
                CONTROLLER_DISPOSITION,
                PileSeparator::ElectedOpponent,
                PileChooser::Controller,
                false,
            ),
            (
                "Look",
                "",
                OPPONENT_DISPOSITION,
                PileSeparator::Controller,
                PileChooser::ElectedOpponent,
                false,
            ),
            (
                "Look",
                "",
                BOTTOM_DISPOSITION,
                PileSeparator::Controller,
                PileChooser::ElectedOpponent,
                true,
            ),
        ] {
            let text =
                format!("{opener}{PRIVATE_PARTITION}{verb_suffix}{PRIVATE_FACES}{disposition}");
            let (pile, tail) =
                parse_separate_into_piles_ir(&text, AbilityKind::Spell, &ParseContext::default())
                    .unwrap_or_else(|| panic!("{text}"));
            assert!(tail.is_empty());
            let chain = pile.effect_chain(AbilityKind::Spell);
            let effect = &chain.clauses[0].parsed.effect;
            assert_eq!(
                effect.target_filter(),
                match &separator {
                    PileSeparator::TargetOpponent { target } => Some(target),
                    PileSeparator::Controller | PileSeparator::ElectedOpponent => None,
                },
            );
            let Effect::SeparateIntoPiles {
                separator: actual_separator,
                pile_chooser,
                pile_faces,
                pile_source,
                chosen_pile_effect,
                unchosen_pile_effect,
                ..
            } = effect
            else {
                panic!("{effect:?}")
            };
            assert_eq!(actual_separator.as_ref(), Some(&separator));
            assert_eq!(*pile_chooser, Some(chooser));
            assert_eq!(*pile_faces, Some(PileFaceAssignment::FaceDownFirst));
            assert_eq!(
                *pile_source,
                PileSource::RevealedFromLibraryTop {
                    count: 4,
                    disclosure: LibraryTopDisclosure::LookedAtBySeparator,
                },
            );
            assert!(matches!(
                chosen_pile_effect.effect.as_ref(),
                Effect::ChangeZone {
                    destination: Zone::Hand,
                    target: TargetFilter::ParentTarget,
                    ..
                }
            ));
            let other = unchosen_pile_effect.as_ref().unwrap().effect.as_ref();
            if bottom {
                assert!(matches!(
                    other,
                    Effect::PutAtLibraryPosition {
                        position: LibraryPosition::Bottom,
                        ..
                    }
                ));
            } else {
                assert!(matches!(
                    other,
                    Effect::ChangeZone {
                        destination: Zone::Graveyard,
                        ..
                    }
                ));
            }
        }
    }

    #[test]
    fn declines_out_of_scope_private_pile_grammar() {
        let base = format!(
            "Target opponent looks{PRIVATE_PARTITION}s{PRIVATE_FACES}{CONTROLLER_DISPOSITION}"
        );
        for (old, new) in [
            ("Target opponent looks", "An opponent looks"),
            ("Target opponent looks", "They look"),
            ("top four", "top X"),
            ("separates them", "separate them"),
            (
                "a face-down pile and a face-up pile",
                "a face-up pile and a face-down pile",
            ),
            ("your graveyard.", "your exile."),
            ("your graveyard.", "your graveyard and draw a card."),
        ] {
            let text = base.replace(old, new);
            assert!(
                parse_separate_into_piles_ir(&text, AbilityKind::Spell, &ParseContext::default())
                    .is_none(),
                "{text}",
            );
        }
    }

    #[test]
    fn private_piles_leave_ring_tail_for_spell_and_trigger_chains() {
        use crate::parser::oracle::parse_oracle_text;
        use crate::types::ability::SubAbilityLink;

        let body = format!(
            "Choose an opponent. They look{PRIVATE_PARTITION}{PRIVATE_FACES}{CONTROLLER_DISPOSITION} {RING}"
        );
        let (_, tail) =
            parse_separate_into_piles_ir(&body, AbilityKind::Spell, &ParseContext::default())
                .expect("pile prefix");
        assert_eq!(tail, RING);

        for (text, card_type, is_trigger) in [
            (body.clone(), "Instant", false),
            (
                format!("When this creature enters, {body}"),
                "Creature",
                true,
            ),
            (format!("Draw a card. {body}"), "Instant", false),
        ] {
            let parsed = parse_oracle_text(&text, "Pile test", &[], &[card_type.into()], &[]);
            let first = if is_trigger {
                parsed.triggers[0]
                    .execute
                    .as_deref()
                    .expect("trigger effect")
            } else {
                &parsed.abilities[0]
            };
            let pile = if matches!(first.effect.as_ref(), Effect::Draw { .. }) {
                first.sub_ability.as_deref().expect("pile after draw")
            } else {
                first
            };
            assert!(
                matches!(
                    pile.effect.as_ref(),
                    Effect::SeparateIntoPiles {
                        separator: Some(PileSeparator::ElectedOpponent),
                        ..
                    }
                ),
                "{text}: {first:?}"
            );
            let ring = pile.sub_ability.as_deref().expect("Ring sibling");
            assert_eq!(ring.sub_link, SubAbilityLink::SequentialSibling, "{text}");
            assert!(
                matches!(ring.effect.as_ref(), Effect::RingTemptsYou),
                "{text}: {ring:?}"
            );
            assert!(ring.sub_ability.is_none(), "{text}");
        }
    }

    #[test]
    fn private_pile_targets_and_bottom_disposition_survive_public_parser_entries() {
        use crate::parser::oracle::parse_oracle_text;
        use crate::types::ability::extract_target_filter_from_effect;

        let targeted = format!(
            "Target opponent looks{PRIVATE_PARTITION}s{PRIVATE_FACES}{CONTROLLER_DISPOSITION}"
        );
        let spell = parse_oracle_text(&targeted, "Fortune's Favor", &[], &["Instant".into()], &[]);
        let etb = parse_oracle_text(
            &format!("When this creature enters, {targeted}"),
            "Pile test",
            &[],
            &["Creature".into()],
            &[],
        );
        for effect in [
            spell.abilities[0].effect.as_ref(),
            etb.triggers[0].execute.as_deref().unwrap().effect.as_ref(),
        ] {
            assert!(matches!(effect, Effect::SeparateIntoPiles { .. }));
            assert_eq!(
                extract_target_filter_from_effect(effect),
                Some(&TargetFilter::Opponent)
            );
        }

        let scheme = parse_oracle_text(
            &format!("When you set this scheme in motion, look{PRIVATE_PARTITION}{PRIVATE_FACES}{BOTTOM_DISPOSITION}"),
            "Choose Your Demise", &[], &["Scheme".into()], &[],
        );
        let effect = scheme.triggers[0]
            .execute
            .as_deref()
            .unwrap()
            .effect
            .as_ref();
        let Effect::SeparateIntoPiles {
            unchosen_pile_effect: Some(bottom),
            ..
        } = effect
        else {
            panic!("{effect:?}");
        };
        assert!(matches!(
            bottom.effect.as_ref(),
            Effect::PutAtLibraryPosition {
                position: LibraryPosition::Bottom,
                ..
            }
        ));
        assert!(extract_target_filter_from_effect(effect).is_none());
    }

    #[test]
    fn legacy_library_disclosure_round_trips_without_new_fields() {
        let source = r#"{"type":"RevealedFromLibraryTop","data":{"count":5}}"#;
        let decoded: PileSource = serde_json::from_str(source).unwrap();
        assert_eq!(serde_json::to_string(&decoded).unwrap(), source);
    }

    /// CR 700.3: Make-an-Example body parses to a single
    /// `Effect::SeparateIntoPiles` with `EachOpponent` partition,
    /// `Controller` chooser, and a Sacrifice sub-effect.
    #[test]
    fn parses_make_an_example_body() {
        let text = "Each opponent separates the creatures they control into two piles. \
                    For each opponent, you choose one of their piles. \
                    Each opponent sacrifices the creatures in their chosen pile.";
        let (pile, _) =
            parse_separate_into_piles_ir(text, AbilityKind::Spell, &ParseContext::default())
                .expect("Make an Example body parses");
        let chain = pile.effect_chain(AbilityKind::Spell);
        match &chain.clauses[0].parsed.effect {
            Effect::SeparateIntoPiles {
                partition_subject,
                chooser,
                chosen_pile_effect,
                ..
            } => {
                assert!(matches!(partition_subject, VoterScope::EachOpponent));
                assert!(matches!(chooser, PlayerScope::Controller));
                assert!(
                    matches!(*chosen_pile_effect.effect, Effect::Sacrifice { .. }),
                    "expected Sacrifice sub-effect, got {:?}",
                    chosen_pile_effect.effect
                );
            }
            other => panic!("expected SeparateIntoPiles, got {other:?}"),
        }
    }

    /// CR 700.3 + CR 701.20a: Fact or Fiction Oracle text parses to a
    /// `SeparateIntoPiles` with `RevealedFromLibraryTop { count: 5 }`,
    /// `AnOpponent` partition, `Controller` chooser, ChangeZone(Hand)
    /// chosen sub-effect, and ChangeZone(Graveyard) unchosen sub-effect.
    #[test]
    fn parses_fact_or_fiction_body() {
        let text = "Reveal the top five cards of your library. \
                    An opponent separates those cards into two piles. \
                    Put one pile into your hand and the other into your graveyard.";
        let (pile, _) =
            parse_separate_into_piles_ir(text, AbilityKind::Spell, &ParseContext::default())
                .expect("Fact or Fiction body parses");
        let chain = pile.effect_chain(AbilityKind::Spell);
        match &chain.clauses[0].parsed.effect {
            Effect::SeparateIntoPiles {
                partition_subject,
                chooser,
                chosen_pile_effect,
                pile_source,
                unchosen_pile_effect,
                ..
            } => {
                assert!(
                    matches!(partition_subject, VoterScope::AnOpponent),
                    "expected AnOpponent, got {partition_subject:?}"
                );
                assert!(matches!(chooser, PlayerScope::Controller));
                assert!(
                    matches!(
                        pile_source,
                        PileSource::RevealedFromLibraryTop {
                            count: 5,
                            disclosure: LibraryTopDisclosure::Revealed
                        }
                    ),
                    "expected RevealedFromLibraryTop {{ count: 5 }}, got {pile_source:?}"
                );
                assert!(
                    matches!(
                        &*chosen_pile_effect.effect,
                        Effect::ChangeZone {
                            destination: Zone::Hand,
                            target: TargetFilter::ParentTarget,
                            ..
                        }
                    ),
                    "expected ChangeZone to Hand, got {:?}",
                    chosen_pile_effect.effect
                );
                let unchosen = unchosen_pile_effect
                    .as_ref()
                    .expect("unchosen_pile_effect should be Some");
                assert!(
                    matches!(
                        &*unchosen.effect,
                        Effect::ChangeZone {
                            destination: Zone::Graveyard,
                            target: TargetFilter::ParentTarget,
                            ..
                        }
                    ),
                    "expected ChangeZone to Graveyard, got {:?}",
                    unchosen.effect
                );
            }
            other => panic!("expected SeparateIntoPiles, got {other:?}"),
        }
    }

    #[test]
    fn parses_the_rest_pile_disposition_sibling() {
        let result = parse_pile_disposition_sentence(
            "Put one pile into your hand and the rest into your graveyard.",
        );
        assert_eq!(result, Some((Zone::Hand, Zone::Graveyard)));
    }

    #[test]
    fn rejects_trailing_pile_disposition_rider() {
        let rider_free = "Put one pile into your hand and the other into your graveyard.";
        assert_eq!(
            parse_pile_disposition_sentence(rider_free),
            Some((Zone::Hand, Zone::Graveyard))
        );

        let with_rider = "Put one pile into your hand and the other into your graveyard. \
                          Then shuffle your graveyard into your library.";
        assert!(parse_pile_disposition_sentence(with_rider).is_none());
    }

    /// Non-matching body returns None — the dispatcher must fall back to
    /// generic chain parsing.
    #[test]
    fn rejects_non_pile_body() {
        let text = "Destroy target creature. Draw a card.";
        assert!(
            parse_separate_into_piles_ir(text, AbilityKind::Spell, &ParseContext::default())
                .is_none()
        );
    }

    /// CR 700.3 + CR 608.2c: Boneyard Parley mid-chain shape parses to
    /// `SeparateIntoPiles` with `ExiledThisWay` source, battlefield chosen
    /// destination (under your control), and graveyard unchosen destination.
    #[test]
    fn parses_boneyard_parley_mid_chain() {
        let text = "An opponent separates those cards into two piles. \
                    Put all cards from the pile of your choice onto the battlefield \
                    under your control and the rest into their owners' graveyards.";
        let def = try_parse_mid_chain_opponent_separates(text, AbilityKind::Spell)
            .expect("Boneyard Parley mid-chain parses");
        match &*def.effect {
            Effect::SeparateIntoPiles {
                partition_subject,
                chooser,
                chosen_pile_effect,
                pile_source,
                unchosen_pile_effect,
                ..
            } => {
                assert!(
                    matches!(partition_subject, VoterScope::AnOpponent),
                    "expected AnOpponent, got {partition_subject:?}"
                );
                assert!(matches!(chooser, PlayerScope::Controller));
                assert!(
                    matches!(pile_source, PileSource::ExiledThisWay),
                    "expected ExiledThisWay, got {pile_source:?}"
                );
                assert!(
                    matches!(
                        &*chosen_pile_effect.effect,
                        Effect::ChangeZone {
                            destination: Zone::Battlefield,
                            target: TargetFilter::ParentTarget,
                            enters_under: Some(ControllerRef::You),
                            ..
                        }
                    ),
                    "expected ChangeZone to Battlefield under your control, got {:?}",
                    chosen_pile_effect.effect
                );
                let unchosen = unchosen_pile_effect
                    .as_ref()
                    .expect("unchosen_pile_effect should be Some");
                assert!(
                    matches!(
                        &*unchosen.effect,
                        Effect::ChangeZone {
                            destination: Zone::Graveyard,
                            target: TargetFilter::ParentTarget,
                            ..
                        }
                    ),
                    "expected ChangeZone to Graveyard, got {:?}",
                    unchosen.effect
                );
            }
            other => panic!("expected SeparateIntoPiles, got {other:?}"),
        }
    }

    /// Mid-chain parser returns None for non-matching text.
    #[test]
    fn mid_chain_rejects_non_matching() {
        let text = "Destroy target creature.";
        assert!(try_parse_mid_chain_opponent_separates(text, AbilityKind::Spell).is_none());
    }
}

#[cfg(test)]
mod parent_controller_population_tests {
    use super::*;
    use crate::types::ability::FilterProp;

    #[test]
    fn chosen_pile_parent_controller_population_keeps_permission_disabled() {
        for population in [
            "each creature",
            "each other creature with the same controller",
        ] {
            let text = format!("Each opponent separates the creatures they control into two piles. For each opponent, you choose one of their piles. ~ deals 2 damage to target creature and 1 damage to {population}.");
            let (pile, _) =
                parse_separate_into_piles_ir(&text, AbilityKind::Spell, &ParseContext::default())
                    .expect("partition's trailing-body entry");
            let chain = pile.effect_chain(AbilityKind::Spell);
            let Effect::SeparateIntoPiles {
                chosen_pile_effect, ..
            } = &chain.clauses[0].parsed.effect
            else {
                panic!("{chain:?}");
            };
            let tail = chosen_pile_effect
                .sub_ability
                .as_deref()
                .expect("population");
            let Effect::DamageAll {
                target: TargetFilter::Typed(filter),
                ..
            } = tail.effect.as_ref()
            else {
                panic!("{tail:?}");
            };
            assert_eq!(filter.type_filters, vec![TypeFilter::Creature]);
            assert_ne!(
                filter.controller,
                Some(ControllerRef::ParentTargetController)
            );
            assert!(!filter.properties.iter().any(|property| matches!(
                property, FilterProp::DistinctFrom { reference }
                    if reference.as_ref() == &TargetFilter::ParentTarget
            )));
        }
    }
}
