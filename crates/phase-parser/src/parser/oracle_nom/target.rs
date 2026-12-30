//! Target phrase combinators for Oracle text parsing.
//!
//! Parses "target creature", "target creature or planeswalker you control", etc.
//! into typed `TargetFilter` values using nom 8.0 combinators.

use nom::branch::alt;
use nom::bytes::complete::tag;
use nom::character::complete::{one_of, satisfy, space0, space1};
use nom::combinator::{all_consuming, eof, map, map_opt, not, opt, peek, success, value, verify};
use nom::multi::separated_list1;
use nom::sequence::{preceded, terminated};
use nom::Parser;

use super::bridge::nom_on_lower;
use super::error::{oracle_err, OracleError, OracleResult};
use super::primitives::{parse_article, parse_color, parse_number, scan_preceded};
use crate::parser::oracle_target::{parse_commander_relative_clause, parse_type_phrase_folding};
use crate::parser::oracle_util::GRANTING_SELF_PLACEHOLDER;
use crate::types::ability::AttackRelationReading;
use crate::types::ability::{
    Comparator, ControllerRef, FilterProp, StackAbilityKind, TargetFilter, TypeFilter, TypedFilter,
};
use crate::types::card_type::Supertype;
use crate::types::mana::ManaColor;
use crate::types::zones::Zone;

pub(crate) use crate::types::text_grammar::parse_non_prefix;
pub use crate::types::text_grammar::{
    parse_supertype_prefix, parse_supertype_word, parse_type_filter_word,
};

/// Parse the Oracle prefixes that declare a target slot.
///
/// Keeps callers that distinguish stack-time targeting from resolution-time
/// selection aligned on the full grammatical family rather than checking only
/// the literal `"target "` sibling.
pub fn parse_declared_target_prefix(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((tag("another target "), tag("other target "), tag("target "))),
    )
    .parse(input)
}

/// Parse a type phrase into a `TargetFilter`.
///
/// Handles: optional "non" prefix, optional supertype, optional color prefix,
/// core type(s) joined by " or ", and optional controller suffix.
///
/// Not a drop-in for `crate::parser::oracle_target::parse_type_phrase_folding`,
/// which reads the same grammatical slot with a wider grammar and an infallible
/// return. The measured differences are tabulated on the private
/// `TypePhraseGrammar` enum in `oracle_nom/quantity.rs`, which selects between
/// the two as an explicit typed parameter; this reader is its `Strict` arm, and
/// reports an unrecognized phrase as `Err`.
pub fn parse_type_phrase(input: &str) -> OracleResult<'_, TargetFilter> {
    // Optional "non" prefix (consumed separately from type negation)
    let (rest, non_prefix) = opt(parse_non_prefix).parse(input)?;

    // Optional supertype prefix ("legendary", "basic", "snow")
    let (rest, supertype_opt) = opt(parse_supertype_prefix).parse(rest)?;

    // Optional color-quality prefix ("colorless ", "monocolored ", "multicolored ")
    let (rest, color_quality_opt) = opt(parse_color_quality_prefix).parse(rest)?;

    // Optional WUBRG color prefix (mutually exclusive with color-quality)
    let (rest, color_opt) = if color_quality_opt.is_some() {
        (rest, None)
    } else {
        opt(parse_color_prefix).parse(rest)?
    };

    // Core type(s) joined by " or "
    let (rest, types) = parse_type_list(rest)?;

    // Optional controller suffix
    let (rest, controller) = opt(preceded(space1, parse_controller_suffix)).parse(rest)?;

    let mut filter = build_type_filter(types, color_opt, supertype_opt, controller);

    if let Some(prop) = color_quality_opt {
        if let TargetFilter::Typed(ref mut tf) = filter {
            tf.properties.push(prop);
        }
    }

    // Wrap in Non if "non" prefix was present
    if non_prefix.is_some() {
        filter = match filter {
            TargetFilter::Typed(tf) => {
                if tf.type_filters.len() == 1 {
                    // Wrap the single type in Non
                    TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Non(Box::new(
                            tf.type_filters.into_iter().next().unwrap(),
                        ))],
                        controller: tf.controller,
                        properties: tf.properties,
                    })
                } else {
                    // Wrap the AnyOf in Non
                    TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Non(Box::new(TypeFilter::AnyOf(
                            tf.type_filters,
                        )))],
                        controller: tf.controller,
                        properties: tf.properties,
                    })
                }
            }
            other => other,
        };
    }

    Ok((rest, filter))
}

/// Parse a demonstrative that names the attacking object of a trigger event.
///
/// This intentionally accepts only creature-compatible type phrases: "that
/// creature" and "that Wolf" can refer to an attacker, while "that artifact"
/// cannot be silently treated as the event attacker. Callers still own the
/// surrounding trigger-context gate; this combinator owns the typed noun phrase
/// and its required separator before the following grammar production.
pub fn parse_demonstrative_attacker_referent(input: &str) -> OracleResult<'_, TargetFilter> {
    let (rest, _) = tag("that ").parse(input)?;
    let (rest, filter) = parse_type_phrase(rest)?;
    if !target_filter_can_name_attacker(&filter) {
        return Err(oracle_err(input));
    }
    let (rest, _) = space1.parse(rest)?;
    Ok((rest, filter))
}

/// CR 506.3: an attacking object must be a creature. A printed creature
/// subtype ("Wolf") is creature-compatible even when the noun phrase omits
/// the word "creature".
fn target_filter_can_name_attacker(filter: &TargetFilter) -> bool {
    let TargetFilter::Typed(typed) = filter else {
        return false;
    };
    typed.type_filters.iter().any(type_filter_can_name_attacker)
}

fn type_filter_can_name_attacker(filter: &TypeFilter) -> bool {
    match filter {
        TypeFilter::Creature | TypeFilter::Subtype(_) => true,
        TypeFilter::AnyOf(filters) => filters.iter().any(type_filter_can_name_attacker),
        TypeFilter::Land
        | TypeFilter::Artifact
        | TypeFilter::Enchantment
        | TypeFilter::Instant
        | TypeFilter::Sorcery
        | TypeFilter::Planeswalker
        | TypeFilter::Battle
        | TypeFilter::Kindred
        // CR 314.1: schemes can't attack (not permanents, not on the battlefield).
        | TypeFilter::Scheme
        | TypeFilter::Permanent
        | TypeFilter::Card
        | TypeFilter::Any
        | TypeFilter::Non(_) => false,
    }
}

/// Parse color-quality adjective prefixes: "colorless ", "monocolored ",
/// "multicolored ".
fn parse_color_quality_prefix(input: &str) -> OracleResult<'_, FilterProp> {
    alt((
        value(
            FilterProp::ColorCount {
                comparator: Comparator::EQ,
                count: 0,
            },
            tag("colorless "),
        ),
        value(
            FilterProp::ColorCount {
                comparator: Comparator::EQ,
                count: 1,
            },
            tag("monocolored "),
        ),
        value(
            FilterProp::ColorCount {
                comparator: Comparator::GE,
                count: 2,
            },
            tag("multicolored "),
        ),
    ))
    .parse(input)
}

/// Parse a color word followed by a space, consuming both.
fn parse_color_prefix(input: &str) -> OracleResult<'_, ManaColor> {
    let (rest, c) = parse_color(input)?;
    let (rest, _) = space1.parse(rest)?;
    Ok((rest, c))
}

/// Tense of a controller phrase's verb.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControllerTense {
    /// "controls" / "control": names current control.
    Present,
    /// "controlled": a look-back at past control.
    Past,
}

/// A player pronoun or demonstrative whose referent was introduced earlier in
/// the ability. The grammar never resolves it; `bind_controller_phrase`
/// (`oracle_ir/context.rs`) does, from the parse context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlayerAnaphor {
    /// "that player".
    ThatPlayer,
    /// "that opponent", with no context-free controller seed.
    ThatOpponent,
    /// "they".
    They,
    /// "its controller" / "their controller".
    ItsController,
}

/// Who a controller phrase names: a player the phrase itself identifies, or an
/// anaphor that must be bound against the parse context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ControllerSubject {
    Direct(ControllerRef),
    Anaphoric(PlayerAnaphor),
}

/// The clause shape the grammar matched: the subject's grammatical number for
/// an active clause, else the negated or passive construction. Several phrases
/// share one `ControllerRef` ("an opponent controls", "your opponents control"
/// and "you don't control" are all `Opponent`), so a projection that admits
/// only some of them keys on this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControllerForm {
    Singular,
    Plural,
    Negated,
    Passive,
}

/// A parsed controller phrase: "you control", "that player controlled",
/// "controlled by that player", "its controller controls", ….
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ControllerPhrase {
    pub subject: ControllerSubject,
    pub form: ControllerForm,
    pub tense: ControllerTense,
}

/// " controls" / " controlled" after a singular subject.
fn controller_verb_singular(input: &str) -> OracleResult<'_, ControllerTense> {
    preceded(
        tag(" control"),
        alt((
            value(ControllerTense::Present, tag("s")),
            value(ControllerTense::Past, tag("led")),
        )),
    )
    .parse(input)
}

/// " control" / " controlled" after a plural subject.
fn controller_verb_plural(input: &str) -> OracleResult<'_, ControllerTense> {
    preceded(
        tag(" control"),
        alt((
            value(ControllerTense::Past, tag("led")),
            value(ControllerTense::Present, success(())),
        )),
    )
    .parse(input)
}

fn demonstrative_controller_subject(input: &str) -> OracleResult<'_, ControllerSubject> {
    map(
        preceded(
            tag("that "),
            alt((
                value(PlayerAnaphor::ThatPlayer, tag("player")),
                value(PlayerAnaphor::ThatOpponent, tag("opponent")),
            )),
        ),
        ControllerSubject::Anaphoric,
    )
    .parse(input)
}

fn singular_controller_subject(input: &str) -> OracleResult<'_, ControllerSubject> {
    alt((
        value(
            ControllerSubject::Direct(ControllerRef::Opponent),
            tag("an opponent"),
        ),
        // CR 102.2 / CR 102.3: Opponents exclude the ability controller
        // and, in team games, that player's teammates.
        value(
            ControllerSubject::Direct(ControllerRef::Opponent),
            tag("each opponent"),
        ),
        // CR 109.4 + CR 115.1: "target player controls" names the player chosen
        // as a target of the enclosing ability; the consumer surfaces a
        // companion `TargetFilter::Player` slot (`collect_target_slots` in
        // `game/ability_utils.rs`). "target opponent" is the opponent-constrained
        // form (CR 102.2 / CR 102.3).
        preceded(
            tag("target "),
            alt((
                value(
                    ControllerSubject::Direct(ControllerRef::TargetPlayer),
                    tag("player"),
                ),
                value(
                    ControllerSubject::Direct(ControllerRef::TargetOpponent),
                    tag("opponent"),
                ),
            )),
        ),
        // CR 508.5 / CR 508.5a: the defending player the attacking creature is
        // attacking, resolved per attacker by
        // `combat::defending_player_for_attacker`.
        value(
            ControllerSubject::Direct(ControllerRef::DefendingPlayer {
                reading: AttackRelationReading::Current,
            }),
            tag("defending player"),
        ),
        // CR 303.4b + CR 702.5a: the player the source Aura is attached to
        // (the Curse cycle).
        value(
            ControllerSubject::Direct(ControllerRef::EnchantedPlayer),
            tag("enchanted player"),
        ),
        preceded(
            tag("the "),
            alt((
                // CR 102.1: the turn player.
                value(
                    ControllerSubject::Direct(ControllerRef::ActivePlayer),
                    tag("active player"),
                ),
                value(
                    ControllerSubject::Direct(ControllerRef::SourceChosenPlayer),
                    tag("chosen player"),
                ),
            )),
        ),
        demonstrative_controller_subject,
        value(
            ControllerSubject::Anaphoric(PlayerAnaphor::ItsController),
            terminated(alt((tag("its"), tag("their"))), tag(" controller")),
        ),
    ))
    .parse(input)
}

fn plural_controller_subject(input: &str) -> OracleResult<'_, ControllerSubject> {
    alt((
        // Before "you": "you" is a prefix of "your".
        value(
            ControllerSubject::Direct(ControllerRef::Opponent),
            tag("your opponents"),
        ),
        value(ControllerSubject::Direct(ControllerRef::You), tag("you")),
        value(
            ControllerSubject::Anaphoric(PlayerAnaphor::They),
            tag("they"),
        ),
    ))
    .parse(input)
}

/// The single grammar for a phrase naming an object's controller, direct or
/// anaphoric, present or past. It recognizes; it never binds an anaphor (see
/// `bind_controller_phrase` in `oracle_ir/context.rs`). Each reader admits the
/// subset it can resolve by projecting this result (`map_opt` / `verify`).
///
/// CR 608.2c: "that player", "they" and "its controller" refer back to a player
/// introduced earlier in the ability, so they are returned as anaphors.
/// CR 608.2i: a past-tense "controlled" is a look-back at past control, and the
/// trailing word boundary keeps a present-tense arm from consuming its prefix.
/// "controlled by that player" names current control, so it is present tense.
pub(crate) fn parse_controller_phrase(input: &str) -> OracleResult<'_, ControllerPhrase> {
    terminated(
        alt((
            // "you don't control": every player other than you. `Opponent` is
            // evaluated as "not the source's controller" (game/filter.rs), which
            // covers it outside team play.
            value(
                ControllerPhrase {
                    subject: ControllerSubject::Direct(ControllerRef::Opponent),
                    form: ControllerForm::Negated,
                    tense: ControllerTense::Present,
                },
                tag("you don't control"),
            ),
            map(
                preceded(tag("controlled by "), demonstrative_controller_subject),
                |subject| ControllerPhrase {
                    subject,
                    form: ControllerForm::Passive,
                    tense: ControllerTense::Present,
                },
            ),
            map(
                (plural_controller_subject, controller_verb_plural),
                |(subject, tense)| ControllerPhrase {
                    subject,
                    form: ControllerForm::Plural,
                    tense,
                },
            ),
            map(
                (singular_controller_subject, controller_verb_singular),
                |(subject, tense)| ControllerPhrase {
                    subject,
                    form: ControllerForm::Singular,
                    tense,
                },
            ),
        )),
        not(satisfy(char::is_alphanumeric)),
    )
    .parse(input)
}

impl ControllerPhrase {
    /// "you control".
    pub(crate) const YOU_CONTROL: Self = Self {
        subject: ControllerSubject::Direct(ControllerRef::You),
        form: ControllerForm::Plural,
        tense: ControllerTense::Present,
    };
    /// "they control".
    pub(crate) const THEY_CONTROL: Self = Self {
        subject: ControllerSubject::Anaphoric(PlayerAnaphor::They),
        form: ControllerForm::Plural,
        tense: ControllerTense::Present,
    };
    /// "that player controls".
    pub(crate) const THAT_PLAYER_CONTROLS: Self = Self {
        subject: ControllerSubject::Anaphoric(PlayerAnaphor::ThatPlayer),
        form: ControllerForm::Singular,
        tense: ControllerTense::Present,
    };
    /// "controlled by that player".
    pub(crate) const CONTROLLED_BY_THAT_PLAYER: Self = Self {
        subject: ControllerSubject::Anaphoric(PlayerAnaphor::ThatPlayer),
        form: ControllerForm::Passive,
        tense: ControllerTense::Present,
    };
    /// "the chosen player controls".
    pub(crate) const THE_CHOSEN_PLAYER_CONTROLS: Self = Self {
        subject: ControllerSubject::Direct(ControllerRef::SourceChosenPlayer),
        form: ControllerForm::Singular,
        tense: ControllerTense::Present,
    };
}

/// Recognize-only projection of [`parse_controller_phrase`] for a structural-marker
/// site: consumes a controller phrase that is one of `admitted` and binds nothing,
/// because the enclosing construct, not the phrase, fixes whose objects are meant.
pub(crate) fn controller_phrase_among<'a>(
    admitted: &'static [ControllerPhrase],
) -> impl Parser<&'a str, Output = (), Error = OracleError<'a>> {
    value(
        (),
        verify(parse_controller_phrase, move |phrase: &ControllerPhrase| {
            admitted.contains(phrase)
        }),
    )
}

/// [`controller_phrase_among`] for a structural-marker site that reads
/// original-case text (a `tag_no_case` construct). The lowercase grammar runs
/// through the mixed-case bridge [`nom_on_lower`], and the remainder is mapped
/// back onto the original-case input.
pub(crate) fn controller_phrase_among_mixed_case<'a>(
    admitted: &'static [ControllerPhrase],
) -> impl Parser<&'a str, Output = (), Error = OracleError<'a>> {
    move |input: &'a str| {
        // ASCII lowercasing keeps byte offsets aligned with `input`.
        let lower = input.to_ascii_lowercase();
        nom_on_lower(input, &lower, |i| {
            controller_phrase_among(admitted).parse(i)
        })
        .map(|((), rest)| (rest, ()))
        .ok_or_else(|| oracle_err(input))
    }
}

/// Parse a present-tense direct controller suffix for a type phrase: "you
/// control", "an opponent controls", "you don't control", "target player
/// controls", "defending player controls", ….
///
/// Anaphors are declined: they need the parse context to bind, which this
/// context-free combinator does not have.
pub fn parse_controller_suffix(input: &str) -> OracleResult<'_, ControllerRef> {
    map_opt(parse_controller_phrase, |phrase| match phrase {
        ControllerPhrase {
            subject: ControllerSubject::Direct(controller),
            tense: ControllerTense::Present,
            ..
        } => admits_suffix_controller(&controller).then_some(controller),
        ControllerPhrase {
            subject: ControllerSubject::Direct(_),
            tense: ControllerTense::Past,
            ..
        }
        | ControllerPhrase {
            subject: ControllerSubject::Anaphoric(_),
            ..
        } => None,
    })
    .parse(input)
}

/// The direct controllers the type-phrase suffix admits: the shared
/// direct-present set, plus the chosen player. CR 607.2d: schemes choose an
/// opponent as they are set in motion, so the persisted choice IS populated
/// for the Archenemy cards that read it here (Bow to My Command, Imprison
/// This Insolent Wretch). This combinator's callers carry no chosen-player
/// arm of their own, so the extension only converts failures into successes;
/// the folding path keeps declining via `admits_type_phrase_controller`
/// because its remainder-coupled callers own the trailing scope themselves.
fn admits_suffix_controller(controller: &ControllerRef) -> bool {
    admits_type_phrase_controller(controller)
        || matches!(controller, ControllerRef::SourceChosenPlayer)
}

/// The direct controllers a type phrase's present-tense controller suffix
/// admits.
pub(crate) fn admits_type_phrase_controller(controller: &ControllerRef) -> bool {
    match controller {
        ControllerRef::You
        | ControllerRef::Opponent
        | ControllerRef::TargetPlayer
        | ControllerRef::TargetOpponent
        | ControllerRef::DefendingPlayer { .. }
        | ControllerRef::EnchantedPlayer
        | ControllerRef::ActivePlayer => true,
        // The chosen player is excluded from the SHARED set: the folding
        // path's remainder-coupled callers (the quantity "the number of"
        // path, static subjects) own their trailing controller scope via
        // their own chosen-player arms, and consuming the suffix here would
        // strand them. The type-phrase suffix extends this set with the
        // chosen player for its own callers (CR 607.2d); see
        // `admits_suffix_controller`.
        ControllerRef::SourceChosenPlayer => false,
        // The grammar never yields these as a direct subject.
        ControllerRef::ScopedPlayer
        | ControllerRef::ParentTargetController
        | ControllerRef::EventTargetController
        | ControllerRef::ParentTargetOwner
        | ControllerRef::ChosenPlayer { .. }
        | ControllerRef::TriggeringPlayer
        | ControllerRef::SpecificPlayer { .. }
        | ControllerRef::DeclaredPlayer { .. } => false,
    }
}

/// Parse a list of type filters joined by " or ".
fn parse_type_list(input: &str) -> OracleResult<'_, Vec<TypeFilter>> {
    let (rest, first) = parse_type_filter_word(input)?;
    let mut types = vec![first];

    let mut remaining = rest;
    loop {
        if let Ok((r, _)) = tag::<_, _, OracleError<'_>>(" or ").parse(remaining) {
            if let Ok((r2, t)) = parse_type_filter_word(r) {
                types.push(t);
                remaining = r2;
                continue;
            }
        }
        break;
    }

    Ok((remaining, types))
}

/// Parse a self-reference from Oracle text: "~", "it", "itself",
/// "this creature", "this permanent", "this spell", "this enchantment",
/// "this artifact".
///
/// Returns `TargetFilter::SelfRef` when a self-reference is recognized.
///
/// CR 201.5a: a granted body's by-name reference to its GRANTING object is
/// masked to [`GRANTING_SELF_PLACEHOLDER`] by `normalize_card_name_refs` and
/// recognized here (first alt) as `TargetFilter::GrantingObject` — distinct
/// from the host `SelfRef`. This single edit covers the effect-target channel
/// (`parse_target` → here) for "Return/Destroy/gains control of <self>".
pub fn parse_self_reference(input: &str) -> OracleResult<'_, TargetFilter> {
    alt((
        parse_granting_object_ref,
        value(TargetFilter::SelfRef, tag("~")),
        parse_it_self_reference,
        // CR 201.5: "itself" is a self-reference to the object the ability is on.
        parse_itself_self_reference,
        value(TargetFilter::SelfRef, tag("this creature")),
        value(TargetFilter::SelfRef, tag("this permanent")),
        value(TargetFilter::SelfRef, tag("this spell")),
        value(TargetFilter::SelfRef, tag("this card")),
        value(TargetFilter::SelfRef, tag("this enchantment")),
        value(TargetFilter::SelfRef, tag("this aura")),
        value(TargetFilter::SelfRef, tag("this artifact")),
        value(TargetFilter::SelfRef, tag("this land")),
        value(TargetFilter::SelfRef, tag("this attraction")),
        value(TargetFilter::SelfRef, tag("this source")),
    ))
    .parse(input)
}

/// CR 201.5a: Single recognition authority for the granting-object by-name
/// self-reference placeholder emitted by the quote masker in
/// `normalize_card_name_refs`. Used as the first alt in both
/// [`parse_self_reference`] (effect-target channel) and
/// [`parse_cost_self_reference`] (cost channel).
pub fn parse_granting_object_ref(input: &str) -> OracleResult<'_, TargetFilter> {
    value(
        TargetFilter::GrantingObject { bound: None },
        tag(GRANTING_SELF_PLACEHOLDER),
    )
    .parse(input)
}

/// CR 201.5 / CR 201.5a: Shared self-reference combinator for *cost* positions
/// ("Sacrifice <self>", "Exile <self>", "Return <self> to its owner's hand").
/// Recognizes the granter placeholder → `GrantingObject` and the host tokens
/// (`~`, "cardname") → `SelfRef`, in one authority so every cost site routes
/// through the same logic instead of an ad-hoc per-site `tag("~")` copy.
///
/// This channel-free combinator does not recognize the bare object pronoun
/// "it"; [`parse_cost_self_reference_for`] owns that, because what "it" names
/// depends on the [`CostChannel`] the cost text was written on.
pub fn parse_cost_self_reference(input: &str) -> OracleResult<'_, TargetFilter> {
    alt((
        parse_granting_object_ref,
        value(TargetFilter::SelfRef, tag("~")),
        value(TargetFilter::SelfRef, tag("cardname")),
    ))
    .parse(input)
}

/// Which grammar position a cost phrase was written in. The same words name
/// different objects depending on the owner, so the cost grammar takes the
/// channel as an explicit parameter instead of guessing from the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CostChannel {
    /// Everything before the colon of an activated ability (CR 602.1a).
    /// A variable "Exile X <type> cards from your graveyard" leg is the
    /// announced-X marker `EXILE_COST_X` (CR 107.3a + CR 601.2b), here and on
    /// [`Self::SpellAdditionalCost`].
    ActivatedAbility,
    /// The source's additional, alternative, and keyword costs.
    /// This and `ActivatedAbility` share the source-relative reading of bare
    /// "it". A bare "it" leg appears in 21 printed source costs:
    /// the 16 pre-colon lines (13 "… and sacrifice it", 2 "… and exile it",
    /// Magosi, the Waterveil's "… and return it to its owner's hand"), each of
    /// which names the source first, and CR 113.7 makes that object the
    /// ability's source, so the following "it" names the source; and the five
    /// "behold <quality> and exile it" additional costs, whose "it" is the
    /// beheld card and which `parse_behold_cost` consumes whole before any leg
    /// arm runs (see [`parse_cost_self_reference_for`]). The five behold lines
    /// are also the source's additional cost: `parse_additional_cost_line`
    /// reads them on [`Self::SpellAdditionalCost`], which shares this channel's
    /// pronoun rule.
    SourceCost,
    /// A cost the source's own text imposes as an *additional cost to cast a
    /// spell* (CR 118.8): the body of an "As an additional cost to cast this
    /// spell, …" line, read by `oracle_casting::parse_additional_cost_line`.
    /// Its "Exile X <type> cards from your graveyard" leg announces X as an
    /// activation's does. Sacrifice costs on this channel can carry a positive
    /// minimum (CR 118.8).
    /// Every pronoun rule is identical to `SourceCost` and `ActivatedAbility`.
    SpellAdditionalCost,
    /// An optional payment a resolving ability's own instruction offers
    /// (CR 118.12), including the reflexive form "you may <cost>. When you do,
    /// …" (CR 603.12). Callers:
    /// `oracle_modal`'s `MayPay` arm and
    /// `oracle_trigger::split_reflexive_optional_payment` /
    /// `::is_unsupported_disjunctive_reflexive_optional_payment`. A bare "it"
    /// there names an object the trigger introduced (CR 608.2c) — Gorbag of
    /// Minas Morgul's "you may sacrifice it" is whichever Goblin or Orc dealt
    /// the damage, Gorbag himself or another — and the cost grammar cannot know
    /// that antecedent, so the sacrifice and self-exile legs do not bind the
    /// pronoun on this channel. The return-to-hand leg is not channel-aware:
    /// the count-one fallback in `try_parse_return_to_hand_cost` lowers a bare
    /// "return it to its owner's hand" / "return it to your hand" to `SelfRef`
    /// on both channels, as at base. The one printed optional resolution payment
    /// of that shape, Circus of the Sun's "you may return it to your hand. If
    /// you do, …" (whose "it" is the creature that dealt the damage), is refused
    /// by `split_reflexive_optional_payment`'s payability filter, which admits
    /// no `ReturnToHand`, so no cost is lowered from it.
    ResolutionPayment,
}

/// [`parse_cost_self_reference`] plus the channel-dependent bare pronoun "it".
///
/// On [`CostChannel::SourceCost`], [`CostChannel::ActivatedAbility`], and
/// [`CostChannel::SpellAdditionalCost`] a bare "it" → `SelfRef`: "Remove three
/// quest counters from this enchantment and sacrifice **it**" (Ior Ruin
/// Expedition) and "Remove X time counters from this artifact and exile **it**"
/// (Hourglass of the Lost) name the source, then say "it". The class is named
/// by predicate, not by count: a printed cost leg whose object phrase is the
/// bare pronoun `it` — `\b(sacrifice|exile)\s+it\b` in the pre-colon cost
/// clause.
/// On [`CostChannel::ResolutionPayment`] the pronoun is not recognized, so the
/// phrase falls through exactly as it did before the channel existed. The
/// granter placeholder is tried first on every channel (CR 201.5a).
///
/// Out of scope — `behold <quality> and exile it` (Champion of the Clachan,
/// Champion of the Path, Champion of the Weird, Champions of the Perfect,
/// Champions of the Shoal): the pronoun there is the BEHELD card, and
/// `oracle_casting::parse_additional_cost_line` passes the whole clause to
/// `parse_single_cost_in` on [`CostChannel::SpellAdditionalCost`], whose
/// `parse_behold_cost` arm consumes it as `BeholdCostAction::ExileChosen`
/// before any leg arm runs, so this combinator never sees it.
pub(crate) fn parse_cost_self_reference_for(
    input: &str,
    channel: CostChannel,
) -> OracleResult<'_, TargetFilter> {
    match channel {
        CostChannel::SourceCost
        | CostChannel::ActivatedAbility
        | CostChannel::SpellAdditionalCost => {
            alt((parse_cost_self_reference, parse_it_self_reference)).parse(input)
        }
        CostChannel::ResolutionPayment => parse_cost_self_reference(input),
    }
}

/// Grammatical number a hand-destination possessive imposes on the returned
/// object phrase. "your hand" is number-neutral.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnedObjectNumber {
    Singular,
    Plural,
    Unmarked,
}

/// CR 400.3: an object put into a hand goes to its owner's hand. The owner
/// possessive forms, each with the grammatical number it marks. Single source
/// of these literals for costs and zone-change triggers.
pub fn parse_owner_hand_possessive(input: &str) -> OracleResult<'_, ReturnedObjectNumber> {
    alt((
        value(ReturnedObjectNumber::Singular, tag("its owner's hand")),
        value(ReturnedObjectNumber::Plural, tag("their owner's hand")),
        value(ReturnedObjectNumber::Plural, tag("their owners' hands")),
    ))
    .parse(input)
}

/// "to <owner possessive>" | "to your hand".
pub fn parse_return_to_hand_destination(input: &str) -> OracleResult<'_, ReturnedObjectNumber> {
    preceded(
        tag("to "),
        alt((
            parse_owner_hand_possessive,
            value(ReturnedObjectNumber::Unmarked, tag("your hand")),
        )),
    )
    .parse(input)
}

/// A counted return-to-hand object phrase split from its hand destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountedReturnObject<'a> {
    /// How many objects the phrase names (an article counts as one).
    pub count: u32,
    /// The object phrase with the count token removed.
    pub object: &'a str,
    /// Text after the destination, left to the caller.
    pub trailing: &'a str,
}

/// CR 601.2h: splits "[count] <object> to <hand destination>…" (the count is
/// part of the total cost). A plural destination with no count token, or an
/// object phrase led by a non-count quantity ("X lands …", "any number of …")
/// on any destination, is declined rather than read as one (an 'up to N'
/// phrase is not declined here; no printed cost carries one). Lowercase input.
pub fn split_counted_return_to_hand_object(input: &str) -> Option<CountedReturnObject<'_>> {
    let (before, number, trailing) = scan_preceded(input, parse_return_to_hand_destination)?;
    let object = before.trim_end();
    let (object, count) = opt(terminated(
        verify(parse_number, |n: &u32| *n >= 1),
        tag(" "),
    ))
    .parse(object)
    .ok()?;
    // "one or more …" / "two or fewer …": a count token followed by a range
    // tail is a quantifier, not the exact count the token alone would read as.
    if count.is_some() && parse_count_range_tail(object).is_ok() {
        return None;
    }
    // "x …" and "any number of …" are quantities, not a count token; on the
    // number-neutral "your hand" destination they would otherwise read as one.
    if count.is_none() && parse_non_count_quantity(object).is_ok() {
        return None;
    }
    let count = match (count, number) {
        (None, ReturnedObjectNumber::Plural) => return None,
        (None, ReturnedObjectNumber::Singular | ReturnedObjectNumber::Unmarked) => 1,
        (Some(n), _) => n,
    };
    if object.is_empty() {
        return None;
    }
    Some(CountedReturnObject {
        count,
        object,
        trailing,
    })
}

/// A range tail that follows a count token ("or more ", "or fewer ").
fn parse_count_range_tail(input: &str) -> OracleResult<'_, &str> {
    alt((tag("or more "), tag("or fewer "))).parse(input)
}

/// A leading quantity that is not a fixed count ("x ", "any number of ").
fn parse_non_count_quantity(input: &str) -> OracleResult<'_, &str> {
    alt((tag("x "), tag("any number of "))).parse(input)
}

/// Parse "it" as a self-reference, requiring a word boundary after "it"
/// to prevent false matches on words like "item", "iterate".
///
/// Shared by [`parse_self_reference`] and [`parse_cost_self_reference_for`]
/// (`SourceCost` only, where the clause names its own source before the
/// pronoun). `parse_target` resolves a bare pronoun through
/// `resolve_pronoun_target` before it reaches `parse_self_reference`. The
/// boundary set below is what keeps `item`, `iterate` and `itself` out;
/// `test_parse_self_reference_it_word_boundary` pins `item`/`iterate` and
/// `test_cost_self_reference_binds_bare_it_only_on_the_source_channel` pins
/// `itself`.
fn parse_it_self_reference(input: &str) -> OracleResult<'_, TargetFilter> {
    let (rest, _) = tag("it").parse(input)?;
    match rest.chars().next() {
        None | Some(' ' | ',' | ';' | '.' | ':' | ')' | '/' | '\'' | '"') => {
            Ok((rest, TargetFilter::SelfRef))
        }
        _ => Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        ))),
    }
}

/// Parse "itself" as a self-reference, requiring a word boundary after "itself"
/// to prevent false matches on words like "itselfless".
fn parse_itself_self_reference(input: &str) -> OracleResult<'_, TargetFilter> {
    let (rest, _) = tag("itself").parse(input)?;
    match rest.chars().next() {
        None => Ok((rest, TargetFilter::SelfRef)),
        Some(c) if !c.is_alphanumeric() => Ok((rest, TargetFilter::SelfRef)),
        _ => Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        ))),
    }
}

/// Parse an event context reference from Oracle text.
///
/// CR 506.2: "that attacking player" — the player who declared
/// attackers in the triggering `AttackersDeclared` event (Ellie, Brick Master;
/// Breena, the Demagogue).
pub fn parse_attacking_player_event_ref(input: &str) -> OracleResult<'_, TargetFilter> {
    value(TargetFilter::TriggeringPlayer, tag("that attacking player")).parse(input)
}

/// CR 506.3d + CR 508.1: "that opponent" inside an attack trigger's effect —
/// the opponent being attacked in the triggering event.
pub fn parse_attacked_opponent_event_ref(input: &str) -> OracleResult<'_, TargetFilter> {
    value(
        TargetFilter::DefendingPlayer {
            reading: AttackRelationReading::Current,
        },
        tag("that opponent"),
    )
    .parse(input)
}

/// CR 506.3 + CR 115.10a: "the player or planeswalker it's attacking" and its
/// "that creature is attacking" form: the player or planeswalker the referred-to
/// attacking creature is attacking, read at resolution (never a declared target).
///
/// One `alt` per axis of variation: the copula ("it's" / "it is" / "that creature
/// is"), then the fixed "attacking". The trailing `not(alphanumeric)` keeps
/// "attacking" a whole word. Only the printed kind is accepted: an attack-target
/// SETTER ("also attacks the player or planeswalker ...") never reaches this
/// combinator, and "target player or planeswalker" keeps its "target" slot.
pub fn parse_attacked_player_or_planeswalker(input: &str) -> OracleResult<'_, TargetFilter> {
    value(
        TargetFilter::AttackedPlayerOrPlaneswalker,
        terminated(
            preceded(
                tag("the player or planeswalker "),
                terminated(
                    alt((tag("it's"), tag("it is"), tag("that creature is"))),
                    tag(" attacking"),
                ),
            ),
            not(satisfy(char::is_alphanumeric)),
        ),
    )
    .parse(input)
}

/// Matches "that spell", "that player", "that creature", "defending player",
/// "the defending player", "that card", "that permanent".
/// Returns a `TargetFilter` for the referenced entity.
pub fn parse_event_context_ref(input: &str) -> OracleResult<'_, TargetFilter> {
    alt((
        // Longest-match-first: "that spell's controller" before "that spell"
        value(
            TargetFilter::TriggeringSpellController,
            tag("that spell's controller"),
        ),
        value(
            TargetFilter::TriggeringSpellOwner,
            tag("that spell's owner"),
        ),
        value(TargetFilter::TriggeringSource, tag("that spell")),
        value(TargetFilter::TriggeringSource, tag("that creature")),
        value(
            TargetFilter::TriggeringSource,
            terminated(
                tag("that permanent"),
                not(preceded(
                    tag(" "),
                    alt((tag("or player"), tag("or a player"))),
                )),
            ),
        ),
        value(TargetFilter::TriggeringSource, tag("that card")),
        parse_attacking_player_event_ref,
        // CR 506.3d: "that opponent" before the shorter "that player" arm.
        parse_attacked_opponent_event_ref,
        value(TargetFilter::TriggeringPlayer, tag("that player")),
        // CR 506.3d: "defending player" / "the defending player"
        value(
            TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::Current,
            },
            tag("the defending player"),
        ),
        value(
            TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::Current,
            },
            tag("defending player"),
        ),
        // CR 506.2 + CR 109.4: "the attacking player" on a DamageReceived
        // trigger — the controller of the creature that dealt combat damage
        // (Contested Game Ball). Distinct from "that attacking player" (an
        // attack-declared referent → TriggeringPlayer): the wanted player here
        // is the controller of the triggering damage *source*, not the
        // damaged player. Ordered before the bare "the player" arm.
        value(
            TargetFilter::TriggeringSourceController,
            tag("the attacking player"),
        ),
        // CR 608.2c: "the player" in trigger context is synonymous with
        // "that player" — anaphoric reference to the triggering player.
        // Ordered after "the defending player" so longest-match-first is
        // preserved for the specific defending-player phrasing.
        parse_the_player_anaphor,
    ))
    .parse(input)
}

/// Matches "the player" as the anaphor for the player a trigger names.
pub fn parse_the_player_anaphor(input: &str) -> OracleResult<'_, TargetFilter> {
    value(TargetFilter::TriggeringPlayer, tag("the player")).parse(input)
}

/// CR 608.2c: a clause-final "the player" damage recipient inside a triggered
/// ability is the anaphor for the player the trigger named; a longer phrase
/// ("the player or planeswalker …", "the player who …") is a different noun
/// phrase and is left to its own parser.
pub fn parse_the_player_recipient(input: &str) -> OracleResult<'_, TargetFilter> {
    terminated(
        parse_the_player_anaphor,
        peek(alt((value((), eof), value((), one_of(".,;"))))),
    )
    .parse(input)
}

/// Parse a "stack-object" target phrase — the disjunction of spells and/or
/// activated/triggered abilities currently on the stack that a counter effect
/// (or a retarget effect) can name as a target.
///
/// CR 701.6a: "To counter a spell or ability means to cancel it…" — the legal
/// target set of a counter effect is one of: spells on the stack, abilities on
/// the stack, or both. CR 113.3b/113.3c: activated and triggered abilities are
/// the two kinds of ability that exist as objects on the stack and can be
/// countered. CR 115.1: the target is chosen from the legal set the effect
/// defines, so the parser must reproduce that legal set faithfully — including
/// any type restriction on the spell disjunct ("noncreature spell").
///
/// Handles the full three-way disjunction "activated ability, triggered
/// ability, or noncreature spell" (Louisoix's Sacrifice) by composing two
/// independent axes:
///   1. the ability-kind phrase — "activated ability, triggered ability",
///      "activated or triggered ability", or "activated ability"; and
///   2. an optional ", or <type> spell" / "or <type> spell" tail describing a
///      restricted spell disjunct (e.g. "noncreature spell").
///
/// Also recognizes the "spell or ability" / "spell and/or ability" /
/// "ability or spell" form used by other counter cards →
/// `Or{StackSpell, StackAbility}`.
///
/// Deliberately does NOT match a phrase that is purely a spell type
/// restriction with no ability disjunct ("noncreature spell", "artifact or
/// enchantment spell", plain "spell"): those are already handled by
/// `parse_target` + `constrain_filter_to_stack`. This combinator only fires for
/// the cases bare `parse_target` cannot — an "activated/triggered ability"
/// disjunct. It returns a nom `Err` otherwise so callers fall back cleanly.
///
/// A trailing controller phrase ("an opponent controls") and/or "that targets
/// [only] …" clause is consumed and conjoined onto every leg.
/// "from a[n] <description> source" restricts an ability-only phrase (CR 113.7).
pub fn parse_stack_object_target(input: &str) -> OracleResult<'_, TargetFilter> {
    let (rest, mut legs) = parse_stack_object_legs(input)?;
    let (rest, controller) = opt(preceded(tag(" "), parse_controller_suffix)).parse(rest)?;
    let ability_legs_only = legs
        .iter()
        .all(|leg| matches!(leg, TargetFilter::StackAbility { .. }));
    let (rest, source) = opt(verify(parse_ability_source_qualifier, |_| {
        ability_legs_only
    }))
    .parse(rest)?;
    let mut properties = Vec::from_iter(source);
    let rest = match crate::parser::oracle_target::parse_that_clause_suffix(rest, None) {
        Some((that_clause, consumed)) => {
            properties.extend(that_clause);
            &rest[consumed..]
        }
        None => rest,
    };
    if controller.is_some() || !properties.is_empty() {
        // CR 115.1 + CR 115.9b + CR 113.8 / CR 405.4: a trailing controller phrase and/or
        // "that targets …" clause restricts every leg; each leg stays a top-level
        // `Or` branch because legal-target enumeration dispatches per branch.
        let qualifier = TargetFilter::Typed(TypedFilter {
            type_filters: Vec::new(),
            controller,
            properties,
        });
        legs = legs
            .into_iter()
            .map(|leg| TargetFilter::And {
                filters: vec![leg, qualifier.clone()],
            })
            .collect();
    }
    let filter = match <[TargetFilter; 1]>::try_from(legs) {
        Ok([leg]) => leg,
        Err(filters) => TargetFilter::Or { filters },
    };
    Ok((rest, filter))
}

/// CR 109.2c + CR 113.7: " from a[n]/another <description> source" after a
/// stack-ability phrase. "Another" stays in the description as `Another`.
pub(crate) fn parse_ability_source_qualifier(input: &str) -> OracleResult<'_, FilterProp> {
    let (rest, _) = (tag(" from "), opt(parse_article)).parse(input)?;
    let (mut filter, rest) = parse_type_phrase_folding(rest);
    // The folding reader is infallible: an unread description is an empty filter.
    let described = match &filter {
        TargetFilter::Any => false,
        TargetFilter::Typed(typed) => *typed != TypedFilter::default(),
        _ => true,
    };
    if !described {
        return Err(oracle_err(input));
    }
    let (mut rest, _) = (
        space0,
        tag("source"),
        peek(not(satisfy(char::is_alphanumeric))),
    )
        .parse(rest)?;
    if let TargetFilter::Typed(typed) = &mut filter {
        let (after, commander) = opt(parse_commander_relative_clause).parse(rest)?;
        typed.properties.extend(commander);
        rest = after;
    }
    Ok((
        rest,
        FilterProp::AbilitySource {
            filter: Box::new(filter),
        },
    ))
}

/// The disjunct legs of a stack-object phrase, in source order (never empty).
fn parse_stack_object_legs(input: &str) -> OracleResult<'_, Vec<TargetFilter>> {
    alt((
        // "spell or ability" / "spell and/or ability" → both spells and abilities.
        // This literal arm stays FIRST so the simple two-word form keeps its
        // canonical `Or { StackSpell, StackAbility }` shape (asserted by
        // `test_stack_object_spell_or_ability`). The general driver below would
        // otherwise emit a `Typed { [Card], InZone{Stack} }` bare-spell leg for
        // the same phrase — runtime-equivalent for legality (CR 112.1; see
        // `parse_ability_spell_disjunction`), but the literal arm preserves the
        // asserted canonical shape with zero risk.
        value(
            vec![
                TargetFilter::StackSpell,
                TargetFilter::StackAbility {
                    controller: None,
                    tag: None,
                    kind: None,
                },
            ],
            alt((
                tag("spell or ability"),
                tag("spell and/or ability"),
                tag("ability or spell"),
            )),
        ),
        // Order-free disjunction of any mix of (type-restricted) spell legs and
        // activated/triggered-ability legs. Each leg kind is composed as one
        // axis and tried at every list position, so leg order is free.
        parse_ability_spell_disjunction,
    ))
    .parse(input)
}

/// Parse the ability-kind spelling axis of a stack-object phrase.
///
/// CR 113.3b / CR 113.3c: activated and triggered abilities are the two kinds
/// of ability that exist as objects on the stack. A lone "triggered ability" /
/// "activated ability" spelling narrows the legal set to that one kind
/// (CR 115.1: the target is chosen from the set the effect's text defines);
/// a combined spelling accepts both, which is `None`.
///
/// SINGLE AUTHORITY for this axis. Every consumer delegates here:
///   * `parse_ability_kind_leg` — counter / disjunction
///   * `oracle_effect::imperative::parse_copy_stack_ability_target` — copy,
///     composed with the controller axis
///   * `oracle_static::static_helpers::parse_it_targets_that_targets_spell_filter`
///     — cost condition, composed with an article prefix
///   * `oracle_static::static_helpers::is_nested_stack_target_condition` — the
///     structural gate guarding that cost condition
///
/// The change-targets path does NOT call this directly — it delegates to
/// [`parse_stack_object_target`] (the whole grammar) so it can compose ability
/// legs with spell legs.
///
/// Do NOT re-spell these tags at a call site. Three call sites previously kept
/// private, divergent lists and silently dropped the narrowing, so every
/// "copy target triggered ability you control" card could illegally copy an
/// ACTIVATED ability and Reroute could illegally retarget a TRIGGERED one.
///
/// Do NOT add a bare "ability" arm here. This combinator feeds
/// `parse_ability_kind_leg` → `parse_ability_spell_disjunction`, where a
/// kindless leg would over-match any phrase containing the word "ability" and
/// would start stealing the canonical "spell or ability" shape. The one place
/// that needs the bare article form ("it targets an ability that targets …")
/// keeps a LOCAL literal for it (`oracle_static/static_helpers.rs`).
///
/// `alt` ORDER IS LOAD-BEARING. The invariant the correctness argument relies
/// on is: EVERY COMBINED SPELLING PRECEDES EVERY BARE SPELLING. Ordering the
/// arms by descending tag length is the mechanical rule that guarantees it
/// (same discipline as the list connectors in
/// `parse_ability_spell_disjunction`). It matters because this combinator has
/// ANCHORED callers with no disjunction driver behind them to merge a partial
/// match: on "activated ability or triggered ability you control", a bare-first
/// ordering would consume only "activated ability", strand " or triggered
/// ability you control", and drop the phrase.
pub fn parse_ability_kind(input: &str) -> OracleResult<'_, Option<StackAbilityKind>> {
    alt((
        // Combined spellings — both kinds legal. Keep this before the single
        // kind arm so anchored callers consume the full phrase.
        value(None, parse_combined_ability_kind),
        // Single-kind spellings — narrowing.
        map(parse_ability_kind_phrase, Some),
    ))
    .parse(input)
}

/// Parse one ability-kind word without its shared `ability` noun.
fn parse_ability_kind_word(input: &str) -> OracleResult<'_, StackAbilityKind> {
    alt((
        value(StackAbilityKind::Triggered, tag("triggered")),
        value(StackAbilityKind::Activated, tag("activated")),
    ))
    .parse(input)
}

/// Parse one complete ability-kind phrase such as "triggered ability".
fn parse_ability_kind_phrase(input: &str) -> OracleResult<'_, StackAbilityKind> {
    terminated(parse_ability_kind_word, tag(" ability")).parse(input)
}

/// Parse the two independent combined-kind grammar axes: kind order and
/// connector/noun placement. Either order names both kinds, so the caller
/// receives `None` for an unrestricted stack-ability kind.
fn parse_combined_ability_kind(input: &str) -> OracleResult<'_, ()> {
    alt((
        parse_distinct_ability_kind_phrases,
        parse_distinct_ability_kind_words_with_shared_noun,
    ))
    .parse(input)
}

/// Parse `activated ability, triggered ability` (or either supported
/// connector) while rejecting a duplicated kind that would incorrectly widen
/// a one-kind phrase.
fn parse_distinct_ability_kind_phrases(input: &str) -> OracleResult<'_, ()> {
    let (rest, first) = parse_ability_kind_phrase(input)?;
    let (rest, _) = alt((tag(" or "), tag(", "))).parse(rest)?;
    let (rest, second) = parse_ability_kind_phrase(rest)?;
    if first == second {
        Err(oracle_err(input))
    } else {
        Ok((rest, ()))
    }
}

/// Parse `activated or triggered ability` with its final noun shared across
/// both kind words, again requiring that the two kinds differ.
fn parse_distinct_ability_kind_words_with_shared_noun(input: &str) -> OracleResult<'_, ()> {
    let (rest, first) = parse_ability_kind_word(input)?;
    let (rest, _) = tag(" or ").parse(rest)?;
    let (rest, second) = parse_ability_kind_word(rest)?;
    let (rest, _) = tag(" ability").parse(rest)?;
    if first == second {
        Err(oracle_err(input))
    } else {
        Ok((rest, ()))
    }
}

/// Parse a single ability-kind leg of a stack-object phrase as a filter.
///
/// CR 113.3b/113.3c: thin `map` over [`parse_ability_kind`] — the leg
/// contributes only the kind axis; `controller` and `tag` are supplied by the
/// enclosing phrase, not by the leg.
fn parse_ability_kind_leg(input: &str) -> OracleResult<'_, TargetFilter> {
    map(parse_ability_kind, |kind| TargetFilter::StackAbility {
        controller: None,
        tag: None,
        kind,
    })
    .parse(input)
}

/// Parse an order-free disjunction of stack-object legs — any mix of
/// (type-restricted) spell phrases and activated/triggered-ability phrases,
/// joined by commas and a final "or" / "and/or".
///
/// CR 701.6a: the legal target set of a counter effect is one of spells and/or
/// abilities on the stack. CR 112.1: a "spell" is a card on the stack.
/// CR 113.3b/113.3c: activated and triggered abilities are the two ability
/// kinds that exist as objects on the stack. CR 115.1: the target is chosen
/// from the legal set the effect defines, so each listed leg (including each
/// spell-type restriction) must be reproduced faithfully.
///
/// Covers Spider-Sense ("instant spell, sorcery spell, or triggered ability"),
/// the 3-way "spell, activated ability, or triggered ability" (Disallow /
/// Voidslime / Overcharged Amalgam / Ertai Resurrected), the 4-way "instant
/// spell, sorcery spell, activated ability, or triggered ability", and
/// Louisoix's Sacrifice ("activated ability, triggered ability, or noncreature
/// spell") — in any leg order, with any number of spell legs.
///
/// Ability-kind legs fold into a single `StackAbility` (CR 113.3b/113.3c: both
/// kinds are just abilities on the stack). Spell legs accumulate as distinct
/// stack-pinned `Typed` legs. A bare "spell" leg becomes
/// `Typed { [TypeFilter::Card], InZone{Stack} }`, which is runtime-equivalent
/// to `StackSpell` for legality: a spell stack entry's id is registered in
/// `state.objects`, while an ability stack entry's id is not (its entry id is
/// allocated fresh and never inserted as an object), so a stack-residency-gated
/// `TypeFilter::Card` predicate matches spells but never abilities. CR 112.1
/// (a spell is a card on the stack) + CR 113.3b/113.3c (abilities on the stack
/// are not card-backed objects) justify the encoding.
///
/// Legs are assembled in source-encounter order, with all ability-kind legs
/// folded into the FIRST ability slot seen, so an ability-first phrasing yields
/// `[StackAbility, <spell legs…>]` (preserving the exact Louisoix AST shape).
///
/// CONTRACT (preserved): returns `Err` unless at least one ABILITY leg is
/// present. A purely-spell phrase ("noncreature spell", "instant or sorcery
/// spell", "spell") is owned by `parse_target` + `constrain_filter_to_stack`;
/// this combinator only fires for what bare `parse_target` cannot represent —
/// an ability disjunct.
fn parse_ability_spell_disjunction(input: &str) -> OracleResult<'_, Vec<TargetFilter>> {
    enum StackLeg {
        Spell(TargetFilter),
        Ability(TargetFilter),
    }

    fn parse_leg(input: &str) -> OracleResult<'_, StackLeg> {
        // Ability-kind leg tried first: "spell" is a prefix of nothing the
        // ability combinator matches, and an ability phrase is never a valid
        // spell phrase, so the two leg kinds are disjoint and the order is for
        // determinism only.
        alt((
            map(parse_ability_kind_leg, StackLeg::Ability),
            map(parse_restricted_spell, StackLeg::Spell),
        ))
        .parse(input)
    }

    fn merge_ability_kind(
        existing: Option<crate::types::ability::StackAbilityKind>,
        incoming: Option<crate::types::ability::StackAbilityKind>,
    ) -> Option<crate::types::ability::StackAbilityKind> {
        match (existing, incoming) {
            (None, k) | (k, None) => k,
            (Some(a), Some(b)) if a == b => Some(a),
            _ => None,
        }
    }

    // Source-encounter-ordered assembly. Ability legs fold into the first
    // ability slot: push a single `StackAbility` marker at the position it is
    // first seen, and merge later ability legs (widening `kind` when mixed).
    fn push_leg(
        filters: &mut Vec<TargetFilter>,
        ability_slot: &mut Option<usize>,
        ability_kind: &mut Option<crate::types::ability::StackAbilityKind>,
        leg: StackLeg,
    ) {
        match leg {
            StackLeg::Spell(f) => filters.push(f),
            StackLeg::Ability(ability_filter) => {
                let TargetFilter::StackAbility { kind, .. } = ability_filter else {
                    return;
                };
                if let Some(slot) = ability_slot {
                    *ability_kind = merge_ability_kind(*ability_kind, kind);
                    if let TargetFilter::StackAbility {
                        kind: slot_kind, ..
                    } = &mut filters[*slot]
                    {
                        *slot_kind = *ability_kind;
                    }
                } else {
                    *ability_slot = Some(filters.len());
                    *ability_kind = kind;
                    filters.push(ability_filter);
                }
            }
        }
    }

    // First leg is mandatory.
    let (mut rest, first) = parse_leg(input)?;
    let mut filters: Vec<TargetFilter> = Vec::new();
    let mut ability_slot = None;
    let mut ability_kind = None;
    push_leg(&mut filters, &mut ability_slot, &mut ability_kind, first);

    // Subsequent legs joined by a list connector. Longest-match-first so
    // ", or " / ", and/or " win over the bare ", " separator.
    loop {
        let connector = alt((
            tag(", or "),
            tag(", and/or "),
            tag(" and/or "),
            tag(" or "),
            tag(", "),
        ));
        match opt(preceded(connector, parse_leg)).parse(rest)? {
            (next, Some(leg)) => {
                rest = next;
                push_leg(&mut filters, &mut ability_slot, &mut ability_kind, leg);
            }
            (next, None) => {
                rest = next;
                break;
            }
        }
    }

    // CONTRACT: an ability disjunct is required — pure-spell phrases go to
    // `parse_target` so the existing single-leg contracts hold.
    if ability_slot.is_none() {
        return Err(oracle_err(input));
    }

    Ok((rest, filters))
}

/// Parse a (possibly type-restricted) spell phrase into a stack-constrained
/// `Typed` filter.
///
/// CR 112.1: a "spell" is a card (or copy of a card) on the stack. The leading
/// type phrase ("noncreature", "instant or sorcery", a bare "spell") is parsed
/// with the shared `parse_type_phrase` combinator, then the result is pinned to
/// the stack with an `InZone { Stack }` property so the runtime resolves it
/// against stack objects rather than the battlefield.
fn parse_restricted_spell(input: &str) -> OracleResult<'_, TargetFilter> {
    // `parse_type_phrase` consumes the leading type words. The phrase MUST
    // describe a spell: either it ends in an explicit " spell" noun (e.g.
    // "noncreature spell", "instant or sorcery spell") or `parse_type_phrase`
    // mapped a bare "spell" → `TypeFilter::Card`. Requiring this prevents the
    // combinator from swallowing battlefield type phrases ("creature you
    // control") as if they were stack spells.
    let (rest, filter) = parse_type_phrase(input)?;
    let is_bare_spell = matches!(
        &filter,
        TargetFilter::Typed(TypedFilter { type_filters, .. })
            if type_filters.as_slice() == [TypeFilter::Card]
    );
    let rest = match tag::<_, _, OracleError<'_>>(" spell").parse(rest) {
        Ok((r, _)) => r,
        Err(e) => {
            if is_bare_spell {
                // Phrase was just "spell" — already a spell, nothing to consume.
                rest
            } else {
                // A type phrase with no "spell" noun is not a spell phrase.
                return Err(e);
            }
        }
    };
    Ok((rest, constrain_typed_to_stack(filter)))
}

/// Add an `InZone { Stack }` property to a `Typed` filter so it resolves
/// against stack objects. Mirrors `oracle_effect::constrain_filter_to_stack`
/// but operates on the `oracle_nom` layer for the stack-object combinator.
fn constrain_typed_to_stack(filter: TargetFilter) -> TargetFilter {
    match filter {
        TargetFilter::Typed(TypedFilter {
            type_filters,
            controller,
            mut properties,
        }) => {
            if !properties
                .iter()
                .any(|p| matches!(p, FilterProp::InZone { zone: Zone::Stack }))
            {
                properties.push(FilterProp::InZone { zone: Zone::Stack });
            }
            TargetFilter::Typed(TypedFilter {
                type_filters,
                controller,
                properties,
            })
        }
        other => other,
    }
}

/// Build a `TargetFilter` from parsed components.
fn build_type_filter(
    types: Vec<TypeFilter>,
    color: Option<ManaColor>,
    supertype: Option<Supertype>,
    controller: Option<ControllerRef>,
) -> TargetFilter {
    let type_filters: Vec<TypeFilter> = if types.len() == 1 {
        types
    } else {
        vec![TypeFilter::AnyOf(types)]
    };

    let mut properties = Vec::new();
    if let Some(c) = color {
        properties.push(FilterProp::HasColor { color: c });
    }
    if let Some(st) = supertype {
        properties.push(FilterProp::HasSupertype { value: st });
    }

    TargetFilter::Typed(TypedFilter {
        type_filters,
        controller,
        properties,
    })
}

/// CR 607.2d + CR 608.2c: Parse the object-axis chosen-value reader "the chosen
/// &lt;battlefield object noun&gt;" into [`TargetFilter::ChosenCard`] — the shared reader
/// atom for the trigger-subject arm (`oracle_trigger`), the exclusion-list item
/// (`oracle_effect/subject.rs`), and the chain reader scan
/// ([`chain_text_mentions_chosen_object`]) that gates the durability reconcile.
///
/// Only SINGULAR battlefield-object nouns are accepted. The word-boundary peek
/// refuses the plural forms ("the chosen creatures"), the possessive
/// ("the chosen creature's"), and every non-battlefield-or-player axis
/// ("the chosen card"/"player"/"color"/"name") — those are other CR 607.2d
/// choice axes (choice types, players, labels) read through other typed
/// carriers, never a remembered battlefield object.
///
/// Input must already be lowercase (the caller's chunk/subject text is).
pub fn parse_chosen_object_reference(input: &str) -> OracleResult<'_, TargetFilter> {
    value(
        TargetFilter::ChosenCard,
        preceded(
            tag("the chosen "),
            terminated(
                alt((
                    // Longest-first to keep the boundary peek meaningful.
                    tag("nonland permanent"),
                    tag("artifact"),
                    tag("creature"),
                    tag("enchantment"),
                    tag("land"),
                    tag("permanent"),
                    tag("planeswalker"),
                )),
                peek(alt((
                    value((), eof),
                    value(
                        (),
                        satisfy(|c| !c.is_alphanumeric() && c != '\'' && c != '\u{2019}'),
                    ),
                ))),
            ),
        ),
    )
    .parse(input)
}

/// CR 607.2d: Word-boundary scan for any "the chosen &lt;battlefield object&gt;" reader
/// in an already-lowercase text. Tries [`parse_chosen_object_reference`] at every
/// word boundary via the shared [`super::primitives::scan_at_word_boundaries`]
/// primitive, so a phrase that merely CONTAINS the words (a longer noun phrase,
/// a possessive, a plural) does not count — the same scanning discipline as
/// `scan_timing_restrictions`/`scan_for_phase`.
///
/// This is the single reader-scan authority shared by Gate A (the parse-time
/// chain gate in `imperative.rs`) and Gate B (the assembly-time IR-fragment
/// gate), so the two consideration sets can never drift.
pub(crate) fn chain_text_mentions_chosen_object(input_lower: &str) -> bool {
    super::primitives::scan_at_word_boundaries(input_lower, parse_chosen_object_reference).is_some()
}

/// CR 608.2c: One item of an "other than ‹ref› and ‹ref›" exclusion list on a
/// bare-plural subject. `Source` is the ability's own object ("~"), excludable
/// via [`FilterProp::Another`]; `ChosenObject` is the remembered CR 607.2d
/// object, excludable via [`TargetFilter::Not`] over [`TargetFilter::ChosenCard`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObjectExclusion {
    Source,
    ChosenObject,
}

/// CR 608.2c: Parse a complete "‹ref› and ‹ref›" exclusion list. Each item is
/// either a self-reference (the `~` normalization of the source's own name, the
/// same atom [`parse_self_reference`] provides for every other channel) or the
/// chosen-object reader ([`parse_chosen_object_reference`]). `all_consuming` +
/// `separated_list1` is deliberate: a list with any unparsed item
/// ("enchanted creature", "those that attacked this turn") is refused whole, so
/// the caller's existing single-referent path keeps charge of every form it
/// already consumes. CR 201.5a: a granter reference is not the source, so a list
/// naming it is refused.
pub(crate) fn parse_object_exclusion_list(input: &str) -> OracleResult<'_, Vec<ObjectExclusion>> {
    all_consuming(separated_list1(
        tag(" and "),
        alt((
            preceded(
                not(parse_granting_object_ref),
                map(parse_self_reference, |_| ObjectExclusion::Source),
            ),
            map(parse_chosen_object_reference, |_| {
                ObjectExclusion::ChosenObject
            }),
        )),
    ))
    .parse(input)
}

#[cfg(test)]
mod tests {
    #[test]
    fn attacked_player_or_planeswalker_family() {
        use super::parse_attacked_player_or_planeswalker as parse;
        for text in [
            "the player or planeswalker it's attacking",
            "the player or planeswalker it is attacking",
            "the player or planeswalker that creature is attacking",
        ] {
            assert_eq!(
                parse(text).unwrap(),
                ("", TargetFilter::AttackedPlayerOrPlaneswalker),
                "{text}"
            );
        }
        // The remainder is left to the caller.
        assert_eq!(
            parse("the player or planeswalker it's attacking equal to the number of artifacts")
                .unwrap(),
            (
                " equal to the number of artifacts",
                TargetFilter::AttackedPlayerOrPlaneswalker
            )
        );
        assert!(TargetFilter::AttackedPlayerOrPlaneswalker.is_context_ref());
        // Siblings: the combinator is not an anaphor, a slot, a setter or a defender.
        for text in [
            "the player",
            "the player or planeswalker",
            "the player or planeswalker it's attackingly",
            "target player or planeswalker it's attacking",
            "defending player",
            "the player or planeswalker that creature is attacked by",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    use super::*;

    /// Each constant is the grammar's reading of its phrase, and the
    /// recognize-only projection admits exactly its slice: a phrase sharing the
    /// subject in a different form or tense is declined.
    #[test]
    fn controller_phrase_constants_and_marker() {
        for (text, constant) in [
            ("you control", ControllerPhrase::YOU_CONTROL),
            ("they control", ControllerPhrase::THEY_CONTROL),
            (
                "that player controls",
                ControllerPhrase::THAT_PLAYER_CONTROLS,
            ),
            (
                "controlled by that player",
                ControllerPhrase::CONTROLLED_BY_THAT_PLAYER,
            ),
            (
                "the chosen player controls",
                ControllerPhrase::THE_CHOSEN_PLAYER_CONTROLS,
            ),
        ] {
            assert_eq!(
                parse_controller_phrase(text).ok(),
                Some(("", constant)),
                "{text:?}"
            );
        }

        let mut they_control = controller_phrase_among(&[ControllerPhrase::THEY_CONTROL]);
        assert_eq!(they_control.parse("they control").ok(), Some(("", ())));
        for declined in [
            "that player controls",
            "controlled by that player",
            "they controlled",
        ] {
            assert!(they_control.parse(declined).is_err(), "{declined:?}");
        }
    }

    /// The mixed-case projection admits the same phrases as the lowercase one
    /// in any casing, and returns the remainder in the input's original case.
    #[test]
    fn controller_phrase_among_mixed_case_bridges_original_case() {
        let mut they_control =
            controller_phrase_among_mixed_case(&[ControllerPhrase::THEY_CONTROL]);
        for text in [
            "they control Into",
            "They Control Into",
            "THEY CONTROL Into",
        ] {
            assert_eq!(
                they_control.parse(text).ok(),
                Some((" Into", ())),
                "{text:?}"
            );
        }
        for declined in [
            "That Player Controls",
            "Controlled By That Player",
            "They Controlled",
        ] {
            assert!(they_control.parse(declined).is_err(), "{declined:?}");
        }
    }

    #[test]
    fn object_exclusion_list_refuses_a_granter_reference() {
        assert!(parse_object_exclusion_list(&format!(
            "{GRANTING_SELF_PLACEHOLDER} and the chosen creature"
        ))
        .is_err());
        assert_eq!(
            parse_object_exclusion_list("~ and the chosen creature")
                .unwrap()
                .1,
            vec![ObjectExclusion::Source, ObjectExclusion::ChosenObject]
        );
    }

    #[test]
    fn return_to_hand_destination_numbers() {
        assert_eq!(
            parse_return_to_hand_destination("to its owner's hand"),
            Ok(("", ReturnedObjectNumber::Singular))
        );
        assert_eq!(
            parse_return_to_hand_destination("to their owner's hand."),
            Ok((".", ReturnedObjectNumber::Plural))
        );
        assert_eq!(
            parse_return_to_hand_destination("to their owners' hands"),
            Ok(("", ReturnedObjectNumber::Plural))
        );
        assert_eq!(
            parse_return_to_hand_destination("to your hand"),
            Ok(("", ReturnedObjectNumber::Unmarked))
        );
        assert!(parse_return_to_hand_destination("to a hand").is_err());
        assert!(parse_return_to_hand_destination("into its owner's hand").is_err());
    }

    #[test]
    fn split_counted_return_to_hand_object_agreement() {
        // Counted plural.
        assert_eq!(
            split_counted_return_to_hand_object("two islands you control to their owner's hand."),
            Some(CountedReturnObject {
                count: 2,
                object: "islands you control",
                trailing: ".",
            })
        );
        // Plural destination without a count token declines (reach guard: the
        // count-2 positive above uses the same destination).
        assert_eq!(
            split_counted_return_to_hand_object("x lands you control to their owner's hand"),
            None
        );
        assert_eq!(
            split_counted_return_to_hand_object(
                "any number of lands you control to their owners' hands"
            ),
            None
        );
        // "your hand" is number-neutral: a non-count quantity declines there
        // too (reach guard: the same destination with an article parses).
        assert_eq!(
            split_counted_return_to_hand_object("a creature card from your graveyard to your hand"),
            Some(CountedReturnObject {
                count: 1,
                object: "creature card from your graveyard",
                trailing: "",
            })
        );
        assert_eq!(
            split_counted_return_to_hand_object(
                "x creature cards from your graveyard to your hand"
            ),
            None
        );
        assert_eq!(
            split_counted_return_to_hand_object(
                "any number of creature cards from your graveyard to your hand"
            ),
            None
        );
        // Article is a parsed count token.
        assert_eq!(
            split_counted_return_to_hand_object("a land you control to their owner's hand"),
            Some(CountedReturnObject {
                count: 1,
                object: "land you control",
                trailing: "",
            })
        );
        // "another" is not the article "an".
        assert_eq!(
            split_counted_return_to_hand_object("another creature you control to its owner's hand"),
            Some(CountedReturnObject {
                count: 1,
                object: "another creature you control",
                trailing: "",
            })
        );
        // A hyphenated word is not a count.
        assert_eq!(
            split_counted_return_to_hand_object("two-headed giant to its owner's hand"),
            Some(CountedReturnObject {
                count: 1,
                object: "two-headed giant",
                trailing: "",
            })
        );
        // Word boundary: "into" is not "to" (reach guard: "to" matches).
        assert_eq!(
            split_counted_return_to_hand_object("card into its owner's hand"),
            None
        );
        assert!(split_counted_return_to_hand_object("card to its owner's hand").is_some());
        // No destination.
        assert_eq!(
            split_counted_return_to_hand_object("two islands you control"),
            None
        );
    }

    #[test]
    fn split_counted_return_to_hand_object_declines_range_quantifiers() {
        // Reach guards: the exact counts of the same destinations split.
        assert_eq!(
            split_counted_return_to_hand_object("two lands you control to their owner's hand"),
            Some(CountedReturnObject {
                count: 2,
                object: "lands you control",
                trailing: "",
            })
        );
        assert_eq!(
            split_counted_return_to_hand_object("a land you control to its owner's hand"),
            Some(CountedReturnObject {
                count: 1,
                object: "land you control",
                trailing: "",
            })
        );
        for input in [
            "one or more lands you control to their owner's hand",
            "two or more lands you control to their owner's hand",
            "2 or more lands you control to their owner's hand",
            "one or fewer lands you control to their owner's hand",
            "three or fewer lands you control to their owner's hand",
            "one or more lands you control to your hand",
            "one or more creature cards from your graveyard to your hand",
        ] {
            assert_eq!(
                split_counted_return_to_hand_object(input),
                None,
                "{input:?} must decline"
            );
        }
    }

    #[test]
    fn test_parse_type_phrase_creature() {
        let (rest, filter) = parse_type_phrase("creature with power").unwrap();
        assert_eq!(rest, " with power");
        match filter {
            TargetFilter::Typed(tf) => {
                assert_eq!(tf.type_filters, vec![TypeFilter::Creature]);
            }
            _ => panic!("expected Typed filter"),
        }
    }

    #[test]
    fn test_parse_type_phrase_artifact_or_enchantment() {
        let (rest, filter) = parse_type_phrase("artifact or enchantment you control").unwrap();
        assert_eq!(rest, "");
        match filter {
            TargetFilter::Typed(tf) => {
                assert_eq!(
                    tf.type_filters,
                    vec![TypeFilter::AnyOf(vec![
                        TypeFilter::Artifact,
                        TypeFilter::Enchantment
                    ])]
                );
                assert_eq!(tf.controller, Some(ControllerRef::You));
            }
            _ => panic!("expected Typed filter"),
        }
    }

    #[test]
    fn test_parse_controller_suffix() {
        let (rest, c) = parse_controller_suffix("you control stuff").unwrap();
        assert_eq!(c, ControllerRef::You);
        assert_eq!(rest, " stuff");

        let (rest2, c2) = parse_controller_suffix("an opponent controls").unwrap();
        assert_eq!(c2, ControllerRef::Opponent);
        assert_eq!(rest2, "");

        let (rest3, c3) = parse_controller_suffix("each opponent controls").unwrap();
        assert_eq!(c3, ControllerRef::Opponent);
        assert_eq!(rest3, "");
    }

    /// The type-phrase suffix is the direct, present-tense projection of
    /// `parse_controller_phrase`: it admits the direct present phrases plus
    /// the chosen player (CR 607.2d: populated by schemes as they are set in
    /// motion; see `admits_suffix_controller`), declines every anaphor (no
    /// context to bind it), and stops at a word boundary so a past-tense
    /// look-back is not half-consumed.
    #[test]
    fn parse_controller_suffix_is_the_direct_present_projection() {
        // Positive guard: the projection is reached and keeps the remainder.
        let (rest, c) = parse_controller_suffix("you control stuff").unwrap();
        assert_eq!(c, ControllerRef::You);
        assert_eq!(rest, " stuff");

        // CR 608.2i: a past-tense look-back is not a present-tense "you control".
        assert!(parse_controller_suffix("you controlled").is_err());

        for (text, expected, expected_rest) in [
            ("you don't control", ControllerRef::Opponent, ""),
            (
                "defending player controls",
                ControllerRef::DefendingPlayer {
                    reading: AttackRelationReading::Current,
                },
                "",
            ),
            (
                "defending player controls and ",
                ControllerRef::DefendingPlayer {
                    reading: AttackRelationReading::Current,
                },
                " and ",
            ),
            (
                "enchanted player controls",
                ControllerRef::EnchantedPlayer,
                "",
            ),
            (
                "the active player controls",
                ControllerRef::ActivePlayer,
                "",
            ),
            // CR 607.2d: scheme statics (Bow to My Command, Imprison This
            // Insolent Wretch) scope to the opponent chosen as the scheme
            // was set in motion.
            (
                "the chosen player controls",
                ControllerRef::SourceChosenPlayer,
                "",
            ),
            ("your opponents control", ControllerRef::Opponent, ""),
            ("target player controls", ControllerRef::TargetPlayer, ""),
            (
                "target opponent controls",
                ControllerRef::TargetOpponent,
                "",
            ),
        ] {
            let (rest, c) = parse_controller_suffix(text)
                .unwrap_or_else(|e| panic!("{text:?} should project: {e:?}"));
            assert_eq!(c, expected, "{text:?}");
            assert_eq!(rest, expected_rest, "{text:?}");
        }

        for declined in [
            "that player controls",
            "they control",
            "its controller controls",
        ] {
            assert!(
                parse_controller_suffix(declined).is_err(),
                "{declined:?} must be declined by the type-phrase projection"
            );
        }
    }

    #[test]
    fn controller_phrase_table() {
        use ControllerForm::{Negated, Passive, Plural, Singular};
        use ControllerTense::{Past, Present};
        let direct = |c: ControllerRef, form, tense| ControllerPhrase {
            subject: ControllerSubject::Direct(c),
            form,
            tense,
        };
        let anaphor = |a: PlayerAnaphor, form, tense| ControllerPhrase {
            subject: ControllerSubject::Anaphoric(a),
            form,
            tense,
        };
        let rows = [
            ("you control", direct(ControllerRef::You, Plural, Present)),
            (
                "you don't control",
                direct(ControllerRef::Opponent, Negated, Present),
            ),
            (
                "your opponents control",
                direct(ControllerRef::Opponent, Plural, Present),
            ),
            (
                "an opponent controls",
                direct(ControllerRef::Opponent, Singular, Present),
            ),
            (
                "each opponent controls",
                direct(ControllerRef::Opponent, Singular, Present),
            ),
            (
                "target player controls",
                direct(ControllerRef::TargetPlayer, Singular, Present),
            ),
            (
                "target opponent controls",
                direct(ControllerRef::TargetOpponent, Singular, Present),
            ),
            (
                "defending player controls",
                direct(
                    ControllerRef::DefendingPlayer {
                        reading: AttackRelationReading::Current,
                    },
                    Singular,
                    Present,
                ),
            ),
            (
                "enchanted player controls",
                direct(ControllerRef::EnchantedPlayer, Singular, Present),
            ),
            (
                "the active player controls",
                direct(ControllerRef::ActivePlayer, Singular, Present),
            ),
            (
                "the chosen player controls",
                direct(ControllerRef::SourceChosenPlayer, Singular, Present),
            ),
            ("you controlled", direct(ControllerRef::You, Plural, Past)),
            (
                "an opponent controlled",
                direct(ControllerRef::Opponent, Singular, Past),
            ),
            (
                "your opponents controlled",
                direct(ControllerRef::Opponent, Plural, Past),
            ),
            (
                "the active player controlled",
                direct(ControllerRef::ActivePlayer, Singular, Past),
            ),
            (
                "target player controlled",
                direct(ControllerRef::TargetPlayer, Singular, Past),
            ),
            (
                "that player controls",
                anaphor(PlayerAnaphor::ThatPlayer, Singular, Present),
            ),
            (
                "they control",
                anaphor(PlayerAnaphor::They, Plural, Present),
            ),
            (
                "that player controlled",
                anaphor(PlayerAnaphor::ThatPlayer, Singular, Past),
            ),
            (
                "they controlled",
                anaphor(PlayerAnaphor::They, Plural, Past),
            ),
            (
                "controlled by that player",
                anaphor(PlayerAnaphor::ThatPlayer, Passive, Present),
            ),
            (
                "its controller controls",
                anaphor(PlayerAnaphor::ItsController, Singular, Present),
            ),
            (
                "their controller controls",
                anaphor(PlayerAnaphor::ItsController, Singular, Present),
            ),
        ];
        for (text, expected) in rows {
            let (rest, phrase) = parse_controller_phrase(text)
                .unwrap_or_else(|e| panic!("{text:?} should parse: {e:?}"));
            assert_eq!(phrase, expected, "{text:?}");
            assert_eq!(rest, "", "{text:?}");
        }

        // Remainder is preserved after the word boundary.
        let (rest, _) = parse_controller_phrase("you control stuff").unwrap();
        assert_eq!(rest, " stuff");
        let (rest, _) = parse_controller_phrase("that player controls,").unwrap();
        assert_eq!(rest, ",");

        // "you controlled" is never read as present tense.
        let (_, phrase) = parse_controller_phrase("you controlled").unwrap();
        assert_eq!(phrase.tense, Past);

        for rejected in [
            // Not a controller verb form.
            "you controlling",
            // Subject-verb agreement.
            "they controls",
            "that player control",
            // Not a recognized subject.
            "your opponent controls",
        ] {
            assert!(
                parse_controller_phrase(rejected).is_err(),
                "{rejected:?} must not parse"
            );
        }
    }

    #[test]
    fn test_parse_type_phrase_single() {
        let (rest, filter) = parse_type_phrase("creature you control").unwrap();
        assert_eq!(rest, "");
        match filter {
            TargetFilter::Typed(tf) => {
                assert_eq!(tf.type_filters, vec![TypeFilter::Creature]);
                assert_eq!(tf.controller, Some(ControllerRef::You));
            }
            _ => panic!("expected Typed filter"),
        }
    }

    #[test]
    fn test_parse_type_phrase_multi() {
        let (rest, filter) = parse_type_phrase("instant or sorcery").unwrap();
        assert_eq!(rest, "");
        match filter {
            TargetFilter::Typed(tf) => {
                assert_eq!(
                    tf.type_filters,
                    vec![TypeFilter::AnyOf(vec![
                        TypeFilter::Instant,
                        TypeFilter::Sorcery
                    ])]
                );
            }
            _ => panic!("expected Typed filter"),
        }
    }

    #[test]
    fn test_parse_type_phrase_with_color() {
        let (rest, filter) = parse_type_phrase("white creature").unwrap();
        assert_eq!(rest, "");
        match filter {
            TargetFilter::Typed(tf) => {
                assert_eq!(tf.type_filters, vec![TypeFilter::Creature]);
                assert!(tf.properties.contains(&FilterProp::HasColor {
                    color: ManaColor::White
                }));
            }
            _ => panic!("expected Typed filter"),
        }
    }

    #[test]
    fn test_parse_type_phrase_with_supertype() {
        let (rest, filter) = parse_type_phrase("legendary creature").unwrap();
        assert_eq!(rest, "");
        match filter {
            TargetFilter::Typed(tf) => {
                assert_eq!(tf.type_filters, vec![TypeFilter::Creature]);
                assert!(tf.properties.contains(&FilterProp::HasSupertype {
                    value: Supertype::Legendary
                }));
            }
            _ => panic!("expected Typed filter"),
        }
    }

    /// CR 205.4a: the shared supertype-word recognizer is the building block for
    /// every CR 205.4a supertype the engine `Supertype` enum models. World and
    /// Ongoing were previously missing, so the "general" supertype-grant path
    /// silently dropped them; this pins that the recognizer now maps all five
    /// (Host is set-supplemental and intentionally excluded). None of the five
    /// words is a prefix of another, so the `alt` order is boundary-safe.
    #[test]
    fn test_parse_supertype_word_covers_world_and_ongoing() {
        assert_eq!(parse_supertype_word("world").unwrap().1, Supertype::World);
        assert_eq!(
            parse_supertype_word("ongoing").unwrap().1,
            Supertype::Ongoing
        );
        // pre-existing arms remain recognized (no regression).
        assert_eq!(
            parse_supertype_word("legendary").unwrap().1,
            Supertype::Legendary
        );
        assert_eq!(parse_supertype_word("basic").unwrap().1, Supertype::Basic);
        assert_eq!(parse_supertype_word("snow").unwrap().1, Supertype::Snow);
        // Host is NOT a CR 205.4a word here, so the recognizer must reject it.
        assert!(parse_supertype_word("host").is_err());
    }

    #[test]
    fn test_parse_type_phrase_nonland() {
        // "nonland" → Non(Land) with trailing text unconsumed
        let (rest, filter) = parse_type_phrase("nonland permanent").unwrap();
        // The parser reads "non" prefix, then "land" as type, leaving " permanent"
        // It wraps the parsed type in Non
        match filter {
            TargetFilter::Typed(tf) => {
                assert_eq!(
                    tf.type_filters,
                    vec![TypeFilter::Non(Box::new(TypeFilter::Land))]
                );
            }
            _ => panic!("expected Typed filter"),
        }
        assert_eq!(rest, " permanent");
    }

    #[test]
    fn test_parse_self_reference() {
        let (rest, f) = parse_self_reference("~ gets").unwrap();
        assert_eq!(rest, " gets");
        assert_eq!(f, TargetFilter::SelfRef);

        let (rest2, f2) = parse_self_reference("it deals").unwrap();
        assert_eq!(rest2, " deals");
        assert_eq!(f2, TargetFilter::SelfRef);

        let (rest3, f3) = parse_self_reference("this creature gets").unwrap();
        assert_eq!(rest3, " gets");
        assert_eq!(f3, TargetFilter::SelfRef);

        // "this card" used when the ability source is in a non-battlefield zone
        // (e.g. Ichorid: "other than this card from your graveyard").
        let (rest4, f4) = parse_self_reference("this card from your graveyard").unwrap();
        assert_eq!(rest4, " from your graveyard");
        assert_eq!(f4, TargetFilter::SelfRef);

        let (rest5, f5) = parse_self_reference("this source this turn").unwrap();
        assert_eq!(rest5, " this turn");
        assert_eq!(f5, TargetFilter::SelfRef);
    }

    #[test]
    fn test_cost_self_reference_binds_bare_it_only_on_the_source_channel() {
        // A printed cost leg's bare object pronoun "it" names the source the
        // same clause named first ("… from this enchantment and sacrifice it:"
        // / "… from this artifact and exile it:").
        let (rest, f) = parse_cost_self_reference_for("it", CostChannel::SourceCost).unwrap();
        assert_eq!(rest, "");
        assert_eq!(f, TargetFilter::SelfRef);

        // On the resolution-time payment channel the antecedent is an object
        // the trigger introduced, which the cost grammar cannot know.
        assert!(parse_cost_self_reference_for("it", CostChannel::ResolutionPayment).is_err());
        // The channel-free combinator never recognizes the bare pronoun.
        assert!(parse_cost_self_reference("it").is_err());

        // CR 201.5a: the granter placeholder still wins on both channels.
        for channel in [CostChannel::SourceCost, CostChannel::ResolutionPayment] {
            assert_eq!(
                parse_cost_self_reference_for(GRANTING_SELF_PLACEHOLDER, channel)
                    .unwrap()
                    .1,
                TargetFilter::GrantingObject { bound: None }
            );
        }

        // Reach-guard: the host token binds on the resolution channel, so the
        // pronoun rejection above is the pronoun arm, not a dead combinator.
        assert_eq!(
            parse_cost_self_reference_for("~", CostChannel::ResolutionPayment)
                .unwrap()
                .1,
            TargetFilter::SelfRef
        );

        // The word boundary keeps "item"/"itself" out of the source channel too.
        assert!(parse_cost_self_reference_for("item", CostChannel::SourceCost).is_err());
        assert!(parse_cost_self_reference_for("itself", CostChannel::SourceCost).is_err());
    }

    #[test]
    fn test_parse_self_reference_it_word_boundary() {
        // "item" should NOT match as "it" self-reference
        assert!(parse_self_reference("item").is_err());
        assert!(parse_self_reference("iterate").is_err());

        // "it" at end of input should match
        let (rest, f) = parse_self_reference("it").unwrap();
        assert_eq!(rest, "");
        assert_eq!(f, TargetFilter::SelfRef);
    }

    #[test]
    fn test_parse_self_reference_itself() {
        // "itself" at end of input should match
        let (rest, f) = parse_self_reference("itself").unwrap();
        assert_eq!(rest, "");
        assert_eq!(f, TargetFilter::SelfRef);

        // "itself" followed by word boundary should match
        let (rest2, f2) = parse_self_reference("itself.").unwrap();
        assert_eq!(rest2, ".");
        assert_eq!(f2, TargetFilter::SelfRef);

        let (rest3, f3) = parse_self_reference("itself-damage").unwrap();
        assert_eq!(rest3, "-damage");
        assert_eq!(f3, TargetFilter::SelfRef);

        // "itselfless" should NOT match as an "itself" self-reference.
        assert!(parse_self_reference("itselfless").is_err());
    }

    #[test]
    fn test_parse_event_context_ref() {
        let (rest, f) = parse_event_context_ref("that spell's controller gains").unwrap();
        assert_eq!(rest, " gains");
        assert_eq!(f, TargetFilter::TriggeringSpellController);

        let (rest2, f2) = parse_event_context_ref("that player loses").unwrap();
        assert_eq!(rest2, " loses");
        assert_eq!(f2, TargetFilter::TriggeringPlayer);

        let (rest3, f3) = parse_event_context_ref("defending player").unwrap();
        assert_eq!(rest3, "");
        assert_eq!(
            f3,
            TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::Current
            }
        );

        let (rest4, f4) = parse_event_context_ref("that spell is countered").unwrap();
        assert_eq!(rest4, " is countered");
        assert_eq!(f4, TargetFilter::TriggeringSource);

        // CR 608.2k: "the player" in trigger context is anaphoric to
        // the triggering player (synonym for "that player").
        let (rest5, f5) = parse_event_context_ref("the player loses").unwrap();
        assert_eq!(rest5, " loses");
        assert_eq!(f5, TargetFilter::TriggeringPlayer);

        // "the defending player" still wins over "the player" (longest-match).
        let (rest6, f6) = parse_event_context_ref("the defending player gains").unwrap();
        assert_eq!(rest6, " gains");
        assert_eq!(
            f6,
            TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::Current
            }
        );

        // CR 506.2: attack-trigger actor anaphor (Ellie, Breena).
        let (rest7, f7) = parse_event_context_ref("that attacking player creates").unwrap();
        assert_eq!(rest7, " creates");
        assert_eq!(f7, TargetFilter::TriggeringPlayer);

        // CR 506.3d: attacked opponent anaphor in token-enter-attacking clauses.
        let (rest8, f8) = parse_event_context_ref("that opponent.").unwrap();
        assert_eq!(rest8, ".");
        assert_eq!(
            f8,
            TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::Current
            }
        );

        let (rest9, f9) = parse_event_context_ref("that permanent").unwrap();
        assert_eq!(rest9, "");
        assert_eq!(f9, TargetFilter::TriggeringSource);

        assert!(parse_event_context_ref("that permanent or player").is_err());
        assert!(parse_event_context_ref("that permanent or a player").is_err());
    }

    /// CR 608.2c: the clause-final "the player" recipient accepts the bare
    /// anaphor at a clause boundary and declines a longer noun phrase that
    /// merely starts with it.
    #[test]
    fn the_player_recipient_is_clause_final() {
        for (text, rest) in [
            ("the player", ""),
            ("the player.", "."),
            (
                "the player, where X is the number of Islands",
                ", where X is the number of Islands",
            ),
        ] {
            assert_eq!(
                parse_the_player_recipient(text).unwrap(),
                (rest, TargetFilter::TriggeringPlayer),
                "{text}"
            );
        }
        for text in [
            "the player or planeswalker it's attacking",
            "the player who cast it",
        ] {
            assert!(parse_the_player_recipient(text).is_err(), "{text}");
        }
    }

    #[test]
    fn test_parse_type_filter_word_plurals() {
        let r = parse_type_filter_word("creatures you");
        assert!(r.is_ok());
        let (rest, _t) = r.unwrap();
        assert_eq!(rest, " you");
    }

    #[test]
    fn test_parse_type_filter_word_spell() {
        // CR 112.1: a spell is a card on the stack — "spell" maps to Card.
        let (rest, t) = parse_type_filter_word("spell").unwrap();
        assert!(matches!(t, TypeFilter::Card), "expected Card for spell");
        assert_eq!(rest, "");
    }

    /// CR 700.12: the expected outlaw disjunction (Assassin, Mercenary, Pirate,
    /// Rogue, Warlock) produced by the "outlaw[s]" head noun.
    fn outlaw_any_of() -> TypeFilter {
        TypeFilter::AnyOf(
            ["Assassin", "Mercenary", "Pirate", "Rogue", "Warlock"]
                .iter()
                .map(|s| TypeFilter::Subtype((*s).to_string()))
                .collect(),
        )
    }

    #[test]
    fn test_parse_type_filter_word_outlaws() {
        // CR 700.12: "outlaws" expands to the five outlaw creature types.
        let (rest, t) = parse_type_filter_word("outlaws you control").unwrap();
        assert_eq!(t, outlaw_any_of());
        assert_eq!(rest, " you control");
    }

    #[test]
    fn test_parse_type_filter_word_outlaw_singular() {
        let (rest, t) = parse_type_filter_word("outlaw").unwrap();
        assert_eq!(t, outlaw_any_of());
        assert_eq!(rest, "");
    }

    #[test]
    fn test_parse_type_filter_word_outlawry_does_not_match_outlaw() {
        // Word-boundary guard: "outlawry" must NOT match the "outlaw" head noun.
        // An `Err` is also acceptable — "outlawry" is not a type word at all.
        if let Ok((_, tf)) = parse_type_filter_word("outlawry") {
            assert_ne!(
                tf,
                outlaw_any_of(),
                "outlawry must not parse as the outlaw disjunction"
            );
        }
    }

    // --- TYPE_WORDS word-boundary guard (the head-noun-prefix class) ---
    //
    // Without the boundary guard on the TYPE_WORDS scan, a head-noun entry like
    // "land" or "spell" strip_prefix-matches longer subtypes ("lander",
    // "spellshaper") and returns the wrong card-type filter instead of falling
    // through to the boundary-guarded subtype table. "Plan" itself is an
    // enchantment subtype (CR 205.3h), so it resolves via that subtype table.

    #[test]
    fn test_type_word_plant_is_subtype_not_plan() {
        // The "plant" head noun resolves to the Plant subtype; no head-noun
        // TYPE_WORD prefix shadows it.
        let (rest, tf) = parse_type_filter_word("plant").unwrap();
        assert_eq!(tf, TypeFilter::Subtype("Plant".to_string()));
        assert_eq!(rest, "");
    }

    #[test]
    fn test_type_word_plants_is_subtype_not_plan() {
        // Regular plural: "plants" must resolve to the Plant subtype, not Plan.
        let (rest, tf) = parse_type_filter_word("plants").unwrap();
        assert_eq!(tf, TypeFilter::Subtype("Plant".to_string()));
        assert_eq!(rest, "");
    }

    #[test]
    fn test_type_word_planet_is_subtype_not_plan() {
        // "planet" is a land subtype; the "plan" prefix must not shadow it.
        let (rest, tf) = parse_type_filter_word("planet").unwrap();
        assert_eq!(tf, TypeFilter::Subtype("Planet".to_string()));
        assert_eq!(rest, "");
    }

    #[test]
    fn test_type_word_power_plant_never_plan() {
        // "power-plant" is a land subtype (Power-Plant). The hyphenated form must
        // resolve as a subtype.
        let (_, tf) = parse_type_filter_word("power-plant").unwrap();
        assert!(
            matches!(tf, TypeFilter::Subtype(_)),
            "power-plant must be a Subtype, got {tf:?}"
        );
    }

    #[test]
    fn test_type_word_power_space_plant_never_plan() {
        // The space-separated "power plant" head noun must never classify as the
        // "Plan" subtype. Either it fails to parse or it resolves to a non-Plan
        // filter — both are acceptable; "Plan" is the prohibited result.
        if let Ok((_, tf)) = parse_type_filter_word("power plant") {
            assert_ne!(
                tf,
                TypeFilter::Subtype("Plan".to_string()),
                "power plant must never be the Plan subtype"
            );
        }
    }

    #[test]
    fn test_type_word_plan_still_plan() {
        // "Plan" is an enchantment subtype (CR 205.3h): bare "plan" resolves to
        // Subtype("Plan") via the subtype table.
        let (rest, tf) = parse_type_filter_word("plan").unwrap();
        assert_eq!(tf, TypeFilter::Subtype("Plan".to_string()));
        assert_eq!(rest, "");
    }

    #[test]
    fn test_type_word_plan_trailing_space_still_plan() {
        // "plan" followed by a space boundary resolves to the Plan subtype and
        // leaves the trailing context unconsumed.
        let (rest, tf) = parse_type_filter_word("plan you control").unwrap();
        assert_eq!(tf, TypeFilter::Subtype("Plan".to_string()));
        assert_eq!(rest, " you control");
    }

    #[test]
    fn test_type_word_spellshaper_is_subtype_not_card() {
        // Class-lock: pre-fix the "spell" entry (→ Card) eats "spellshaper".
        // Post-fix the boundary guard lets the subtype table resolve Spellshaper.
        let (rest, tf) = parse_type_filter_word("spellshaper").unwrap();
        assert_ne!(tf, TypeFilter::Card, "spellshaper must not be Card");
        assert_eq!(tf, TypeFilter::Subtype("Spellshaper".to_string()));
        assert_eq!(rest, "");
    }

    #[test]
    fn test_type_word_lander_is_subtype_not_land() {
        // Class-lock: pre-fix the "land" entry (→ Land) eats "lander".
        // Post-fix the boundary guard lets the subtype table resolve Lander.
        let (_, tf) = parse_type_filter_word("lander").unwrap();
        assert_ne!(tf, TypeFilter::Land, "lander must not be Land");
        assert!(
            matches!(tf, TypeFilter::Subtype(_)),
            "lander must be a Subtype, got {tf:?}"
        );
    }

    #[test]
    fn test_type_word_battles_is_battle() {
        // Regression guard for the word-boundary fix: "battle" is the only
        // TYPE_WORDS entry that was missing its plural sibling. The boundary
        // guard rejects "battle" + trailing 's', and BATTLE_SUBTYPES has no
        // "Battle" entry, so parse_subtype cannot recover it — without the
        // explicit "battles" TYPE_WORDS entry this returns Err.
        let (rest, tf) = parse_type_filter_word("battles").unwrap();
        assert_eq!(tf, TypeFilter::Battle);
        assert_eq!(rest, "");
    }

    #[test]
    fn test_type_word_battles_trailing_context() {
        // Regression guard for the word-boundary fix: "battles you control" is a
        // supported head-noun phrase (see oracle_static grammar/type_change/
        // restriction). The "battles" plural entry must classify as Battle and
        // leave the trailing context unconsumed.
        let (rest, tf) = parse_type_filter_word("battles you control").unwrap();
        assert_eq!(tf, TypeFilter::Battle);
        assert_eq!(rest, " you control");
    }

    // --- parse_stack_object_target (CR 701.6a + CR 115.1) ---

    /// The noncreature-spell disjunct: a stack-pinned `Typed` filter that
    /// excludes creature spells via `TypeFilter::Non(Creature)`.
    fn noncreature_spell_leg() -> TargetFilter {
        TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Non(Box::new(TypeFilter::Creature))],
            controller: None,
            properties: vec![FilterProp::InZone { zone: Zone::Stack }],
        })
    }

    #[test]
    fn test_stack_object_three_way_disjunction() {
        // The full three-way disjunction accepts either ordering of the two
        // ability kinds before continuing through the spell-leg driver.
        for phrase in [
            "activated ability, triggered ability, or noncreature spell",
            "triggered ability, activated ability, or noncreature spell",
        ] {
            let (rest, filter) = parse_stack_object_target(phrase).unwrap();
            assert_eq!(rest, "", "must consume every stack-object leg: {phrase}");
            assert_eq!(
                filter,
                TargetFilter::Or {
                    filters: vec![
                        TargetFilter::StackAbility {
                            controller: None,
                            tag: None,
                            kind: None,
                        },
                        noncreature_spell_leg(),
                    ],
                },
                "both ability-kind orders name the same legal set: {phrase}"
            );
        }
    }

    #[test]
    fn test_stack_object_noncreature_excludes_creature_spell() {
        // The noncreature restriction must be carried as a typed `Non` leg —
        // a creature spell is NOT a member of the legal target set.
        let (_, filter) =
            parse_stack_object_target("activated ability, triggered ability, or noncreature spell")
                .unwrap();
        let TargetFilter::Or { filters } = &filter else {
            panic!("expected Or filter");
        };
        let spell_leg = &filters[1];
        let TargetFilter::Typed(tf) = spell_leg else {
            panic!("expected Typed spell leg");
        };
        assert_eq!(
            tf.type_filters,
            vec![TypeFilter::Non(Box::new(TypeFilter::Creature))],
            "creature spells must be excluded by the noncreature restriction"
        );
        assert!(
            tf.properties
                .contains(&FilterProp::InZone { zone: Zone::Stack }),
            "the spell leg must be pinned to the stack zone"
        );
    }

    #[test]
    fn test_stack_object_activated_or_triggered_ability() {
        // Ability-only counter (e.g. Stifle / Disallow's ability disjunct).
        let (rest, filter) = parse_stack_object_target("activated or triggered ability").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            filter,
            TargetFilter::StackAbility {
                controller: None,
                tag: None,
                kind: None,
            }
        );
    }

    #[test]
    fn test_stack_object_activated_ability_only() {
        let (rest, filter) = parse_stack_object_target("activated ability").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            filter,
            TargetFilter::StackAbility {
                controller: None,
                tag: None,
                kind: Some(crate::types::ability::StackAbilityKind::Activated),
            }
        );
    }

    #[test]
    fn test_stack_object_triggered_ability_only() {
        let (rest, filter) = parse_stack_object_target("triggered ability").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            filter,
            TargetFilter::StackAbility {
                controller: None,
                tag: None,
                kind: Some(crate::types::ability::StackAbilityKind::Triggered),
            }
        );
    }

    #[test]
    fn test_stack_object_triggered_ability_or_colorless_spell() {
        let (rest, filter) =
            parse_stack_object_target("triggered ability or colorless spell").unwrap();
        assert_eq!(rest, "");
        assert!(matches!(
            filter,
            TargetFilter::Or {
                filters: legs
            } if legs.len() == 2
                && matches!(
                    &legs[0],
                    TargetFilter::StackAbility {
                        kind: Some(crate::types::ability::StackAbilityKind::Triggered),
                        ..
                    }
                )
                && matches!(&legs[1], TargetFilter::Typed(_))
        ));
    }

    #[test]
    fn test_stack_object_spell_or_ability() {
        // Disallow / Voidslime — "counter target spell, activated ability, or
        // triggered ability" reduces (in the simple two-way form) to the
        // "spell or ability" phrasing.
        let (rest, filter) = parse_stack_object_target("spell or ability").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            filter,
            TargetFilter::Or {
                filters: vec![
                    TargetFilter::StackSpell,
                    TargetFilter::StackAbility {
                        controller: None,
                        tag: None,
                        kind: None,
                    },
                ],
            }
        );
    }

    fn stack_ability_leg() -> TargetFilter {
        TargetFilter::StackAbility {
            controller: None,
            tag: None,
            kind: None,
        }
    }

    fn qualified_spell_or_ability(
        controller: Option<ControllerRef>,
        property: FilterProp,
    ) -> TargetFilter {
        let qualifier = TargetFilter::Typed(TypedFilter {
            type_filters: vec![],
            controller,
            properties: vec![property],
        });
        TargetFilter::Or {
            filters: vec![
                TargetFilter::And {
                    filters: vec![TargetFilter::StackSpell, qualifier.clone()],
                },
                TargetFilter::And {
                    filters: vec![stack_ability_leg(), qualifier],
                },
            ],
        }
    }

    #[test]
    fn test_stack_object_qualifier_conjoined_onto_each_leg() {
        let targets = |filter: TypedFilter| FilterProp::Targets {
            filter: Box::new(TargetFilter::Typed(filter)),
        };
        for (phrase, expected) in [
            (
                "spell or ability that targets a permanent you control",
                qualified_spell_or_ability(
                    None,
                    targets(TypedFilter::permanent().controller(ControllerRef::You)),
                ),
            ),
            (
                "spell or ability that targets a creature",
                qualified_spell_or_ability(None, targets(TypedFilter::creature())),
            ),
            (
                "spell or ability an opponent controls that targets a land you control",
                qualified_spell_or_ability(
                    Some(ControllerRef::Opponent),
                    targets(TypedFilter::land().controller(ControllerRef::You)),
                ),
            ),
            (
                "spell or ability that targets only ~",
                qualified_spell_or_ability(
                    None,
                    FilterProp::TargetsOnly {
                        filter: Box::new(TargetFilter::SelfRef),
                    },
                ),
            ),
            (
                "activated or triggered ability you don't control",
                TargetFilter::And {
                    filters: vec![
                        stack_ability_leg(),
                        TargetFilter::Typed(TypedFilter {
                            type_filters: vec![],
                            controller: Some(ControllerRef::Opponent),
                            properties: vec![],
                        }),
                    ],
                },
            ),
        ] {
            assert_eq!(
                parse_stack_object_target(phrase).unwrap(),
                ("", expected),
                "{phrase}"
            );
        }
    }

    /// CR 109.2c + CR 113.7: "from a[n]/another <description> source" conjoins a
    /// source restriction onto the ability leg, in every printed form.
    #[test]
    fn test_stack_object_ability_source_qualifier() {
        use crate::types::ability::StackAbilityKind::Activated;

        let typed = |filter: TypedFilter| TargetFilter::Typed(filter);
        let artifact = || typed(TypedFilter::new(TypeFilter::Artifact));
        let property = |prop: FilterProp| typed(TypedFilter::default().properties(vec![prop]));
        let you = Some(ControllerRef::You);
        for (phrase, kind, controller, source, remainder) in [
            (
                // Abstruse Archaic
                "activated or triggered ability you control from a colorless source.",
                None,
                you.clone(),
                property(FilterProp::ColorCount {
                    comparator: Comparator::EQ,
                    count: 0,
                }),
                ".",
            ),
            (
                // Echo, Perceptive Prodigy
                "activated or triggered ability you control from a creature source.",
                None,
                you.clone(),
                typed(TypedFilter::creature()),
                ".",
            ),
            (
                // Scientist Supreme of A.I.M.; Tawnos, Urza's Apprentice
                "activated or triggered ability you control from an artifact source.",
                None,
                you.clone(),
                artifact(),
                ".",
            ),
            (
                // Weaver of Harmony
                "activated or triggered ability you control from an enchantment source.",
                None,
                you.clone(),
                typed(TypedFilter::new(TypeFilter::Enchantment)),
                ".",
            ),
            (
                // The Peregrine Dynamo
                "activated or triggered ability you control from another legendary source that's not a commander.",
                None,
                you,
                typed(TypedFilter::default().properties(vec![
                    FilterProp::Another,
                    FilterProp::HasSupertype {
                        value: Supertype::Legendary,
                    },
                    FilterProp::Not {
                        prop: Box::new(FilterProp::IsCommander),
                    },
                ])),
                ".",
            ),
            (
                // Rust; Brown Ouphe
                "activated ability from an artifact source.",
                Some(Activated),
                None,
                artifact(),
                ".",
            ),
            (
                // Ayesha Tanaka
                "activated ability from an artifact source unless that ability's controller pays {w}.",
                Some(Activated),
                None,
                artifact(),
                " unless that ability's controller pays {w}.",
            ),
            (
                // Dissonant Wave
                "activated or triggered ability from a noncreature source.",
                None,
                None,
                typed(TypedFilter::new(TypeFilter::Non(Box::new(
                    TypeFilter::Creature,
                )))),
                ".",
            ),
            (
                // Green Slime
                "activated or triggered ability from an artifact or enchantment source.",
                None,
                None,
                TargetFilter::Or {
                    filters: vec![
                        artifact(),
                        typed(TypedFilter::new(TypeFilter::Enchantment)),
                    ],
                },
                ".",
            ),
            (
                // Ouphe Vandals
                "activated ability from an artifact source and destroy that artifact if it's on the battlefield.",
                Some(Activated),
                None,
                artifact(),
                " and destroy that artifact if it's on the battlefield.",
            ),
        ] {
            let expected = TargetFilter::And {
                filters: vec![
                    TargetFilter::StackAbility {
                        controller: None,
                        tag: None,
                        kind,
                    },
                    TargetFilter::Typed(TypedFilter {
                        type_filters: vec![],
                        controller,
                        properties: vec![FilterProp::AbilitySource {
                            filter: Box::new(source),
                        }],
                    }),
                ],
            };
            assert_eq!(
                parse_stack_object_target(phrase).unwrap(),
                (remainder, expected),
                "{phrase}"
            );
        }

        // Neither phrase is printed. The plural is the form of Artifact Ward's
        // "can't be the target of abilities from artifact sources", and a spell has
        // no source for the qualifier to describe.
        for (phrase, remainder) in [
            (
                "activated ability from artifact sources",
                " from artifact sources",
            ),
            (
                "spell or ability from an artifact source",
                " from an artifact source",
            ),
        ] {
            let (rest, filter) = parse_stack_object_target(phrase).unwrap();
            assert_eq!(rest, remainder);
            assert!(!crate::types::ability::filter_contains_filter_prop(
                &filter,
                &|prop| matches!(prop, FilterProp::AbilitySource { .. })
            ));
        }
    }

    #[test]
    fn test_stack_object_player_or_creature_qualifier() {
        // Siren Stormtamer: "you or a creature you control".
        let (rest, filter) = parse_stack_object_target(
            "spell or ability that targets you or a creature you control",
        )
        .unwrap();
        assert_eq!(rest, "");
        let TargetFilter::Or { filters } = filter else {
            panic!("expected per-leg Or, got {filter:?}");
        };
        let legs: Vec<_> = filters
            .iter()
            .map(|leg| match leg {
                TargetFilter::And { filters } => match filters.as_slice() {
                    [leg, TargetFilter::Typed(TypedFilter {
                        type_filters,
                        controller: None,
                        properties,
                    })] if type_filters.is_empty()
                        && matches!(properties.as_slice(), [FilterProp::Targets { .. }]) =>
                    {
                        leg.clone()
                    }
                    other => panic!("expected [leg, Targets qualifier], got {other:?}"),
                },
                other => panic!("expected qualified leg, got {other:?}"),
            })
            .collect();
        assert_eq!(legs, vec![TargetFilter::StackSpell, stack_ability_leg()]);
    }

    #[test]
    fn test_stack_object_non_qualifier_tail_left_unconsumed() {
        // Mirrorshell Crab: an "unless" tail is not a qualifier.
        let (rest, filter) =
            parse_stack_object_target("spell or ability unless its controller pays {3}").unwrap();
        assert_eq!(rest, " unless its controller pays {3}");
        assert_eq!(
            filter,
            TargetFilter::Or {
                filters: vec![TargetFilter::StackSpell, stack_ability_leg()],
            }
        );
    }

    #[test]
    fn test_stack_object_rejects_pure_spell_phrase() {
        // A phrase that is purely a spell type restriction (no ability
        // disjunct) must NOT be matched — `parse_target` handles those.
        assert!(parse_stack_object_target("noncreature spell").is_err());
        // The inner " or " of "artifact or enchantment spell" is consumed whole
        // by `parse_type_phrase` BEFORE the connector loop runs, so it is never
        // mistaken for a leg connector and the phrase stays a single (rejected)
        // spell leg.
        assert!(parse_stack_object_target("artifact or enchantment spell").is_err());
        assert!(parse_stack_object_target("spell").is_err());
        // A battlefield type phrase must likewise not be swallowed.
        assert!(parse_stack_object_target("creature you control").is_err());
        assert!(parse_stack_object_target("permanent").is_err());
        // A multi-spell phrase with NO ability leg is still pure-spell and must
        // be rejected — the ability-disjunct contract guards the spell-first
        // path too, not just the single-leg one.
        assert!(parse_stack_object_target("instant spell, or sorcery spell").is_err());
    }

    /// A single typed spell leg with its `InZone{Stack}` constraint — the shape
    /// each accumulated spell leg takes for a concrete card type.
    fn typed_spell_leg(ty: TypeFilter) -> TargetFilter {
        TargetFilter::Typed(TypedFilter {
            type_filters: vec![ty],
            controller: None,
            properties: vec![FilterProp::InZone { zone: Zone::Stack }],
        })
    }

    #[test]
    fn test_stack_object_spell_first_disjunction() {
        // Spider-Sense — spell-first phrasing. Legs appear in source-encounter
        // order: instant spell, sorcery spell, then the folded ability.
        let (rest, filter) =
            parse_stack_object_target("instant spell, sorcery spell, or triggered ability")
                .unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            filter,
            TargetFilter::Or {
                filters: vec![
                    typed_spell_leg(TypeFilter::Instant),
                    typed_spell_leg(TypeFilter::Sorcery),
                    TargetFilter::StackAbility {
                        controller: None,
                        tag: None,
                        kind: Some(crate::types::ability::StackAbilityKind::Triggered),
                    },
                ],
            }
        );
    }

    #[test]
    fn test_stack_object_four_way_disjunction() {
        // Two spell legs + two ability spellings → the two ability legs fold
        // into exactly ONE `StackAbility`.
        let (rest, filter) = parse_stack_object_target(
            "instant spell, sorcery spell, activated ability, or triggered ability",
        )
        .unwrap();
        assert_eq!(rest, "");
        let TargetFilter::Or { filters } = &filter else {
            panic!("expected Or filter, got {filter:?}");
        };
        assert!(
            filters.contains(&typed_spell_leg(TypeFilter::Instant)),
            "missing instant spell leg: {filters:?}"
        );
        assert!(
            filters.contains(&typed_spell_leg(TypeFilter::Sorcery)),
            "missing sorcery spell leg: {filters:?}"
        );
        assert_eq!(
            filters
                .iter()
                .filter(|f| matches!(f, TargetFilter::StackAbility { .. }))
                .count(),
            1,
            "the two ability spellings must fold to exactly one StackAbility: {filters:?}"
        );
    }

    #[test]
    fn test_stack_object_spell_first_three_way() {
        // Disallow's phrasing — bare "spell" first, then both ability spellings.
        let (rest, filter) =
            parse_stack_object_target("spell, activated ability, or triggered ability").unwrap();
        assert_eq!(rest, "");
        let TargetFilter::Or { filters } = &filter else {
            panic!("expected Or filter, got {filter:?}");
        };
        // First leg is the bare-spell stack-pinned `Typed { [Card], Stack }`.
        assert_eq!(
            filters.first(),
            Some(&typed_spell_leg(TypeFilter::Card)),
            "first leg must be the stack-pinned bare-spell Typed leg: {filters:?}"
        );
        assert_eq!(
            filters
                .iter()
                .filter(|f| matches!(f, TargetFilter::StackAbility { .. }))
                .count(),
            1,
            "both ability spellings must fold to exactly one StackAbility: {filters:?}"
        );
    }

    #[test]
    fn demonstrative_attacker_referent_is_typed_and_creature_compatible() {
        let (rest, wolf) = parse_demonstrative_attacker_referent("that Wolf this combat if able")
            .expect("creature subtype can name an attacker");
        assert_eq!(rest, "this combat if able");
        assert!(matches!(wolf, TargetFilter::Typed(_)));
        assert!(
            parse_demonstrative_attacker_referent("that artifact this combat if able").is_err(),
            "a noncreature noun cannot become an event attacker"
        );
    }
}
