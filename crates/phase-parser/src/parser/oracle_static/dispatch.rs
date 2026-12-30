// CR 604 — `parse_static_line_inner` category dispatch.
use super::super::oracle_nom::error::oracle_err;
#[allow(unused_imports)]
use super::prelude::*;
#[allow(unused_imports)]
use super::support::*;
use super::{
    anthem::*, cda::*, coin_flip::*, cost_mod::*, evasion::*, keyword_grant::*, loyalty::*,
    mana_transform::*, restriction::*, same_is_true::*, type_change::*,
};
use crate::parser::oracle_nom::target::{controller_phrase_among, ControllerPhrase};
use crate::types::ability::{CombatDamageScope, Designation, ParitySource};
use crate::types::statics::{DamageResultKeyword, ProhibitionScope};
use nom::combinator::{all_consuming, peek};

/// CR 201.5: Consume a self-reference subject — `~` (produced by
/// `normalize_card_name_refs` for "text that refers to the object it's on by
/// name") or a typed self-reference phrase ("this creature", "this permanent",
/// …). Used by dynamic referent parsing where the subject is the static's own
/// source ("where X is ~'s power").
fn parse_self_reference_subject(input: &str) -> OracleResult<'_, ()> {
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("~").parse(input) {
        return Ok((rest, ()));
    }
    for phrase in SELF_REF_TYPE_PHRASES {
        if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>(*phrase).parse(input) {
            return Ok((rest, ()));
        }
    }
    Err(oracle_err(input))
}

/// CR 611.3a: Keep a self-referential restriction and its accompanying
/// continuous modifications under the same leading condition.
fn try_parse_inverted_self_restriction(
    split: &InvertedSplit,
    description: &str,
) -> Option<StaticDefinition> {
    let lower = split.effect_text.to_lowercase();
    let ((), predicate) = nom_on_lower(&split.effect_text, &lower, |input| {
        terminated(
            parse_self_reference_subject,
            (space1, peek(alt((tag("can't "), tag("cannot "))))),
        )
        .parse(input)
    })?;
    let condition = parse_static_condition(&split.condition_text)?;
    // Every restriction the gate recognizes must survive into the emitted
    // static; only grant-propagated modes do (`parse_continuous_modifications`).
    let (modes, continuation) = split_leading_restriction(predicate)?;
    if !modes.iter().all(static_mode_needs_grant_propagation)
        || parse_continuous_modifications(continuation).is_empty()
    {
        return None;
    }

    let mut def = StaticDefinition::continuous()
        .affected(TargetFilter::SelfRef)
        .modifications(parse_continuous_modifications(predicate))
        .description(description.to_string());
    attach_leading_condition(&mut def, condition);
    Some(def)
}

/// CR 613.1f + CR 611.3a: a self-referential keyword grant with a trailing
/// "as long as" gate — `"<self-ref> has <keyword> as long as <condition>"`.
/// Returns `(keyword_text, condition_text)`, both slices of `input`.
///
/// Replaces a hand-rolled arm that located the first `" has "` and the first
/// `" as long as "` by raw substring search, and reproduces its accepted-input
/// set for every line that actually reaches it. The legacy code sliced the span
/// BETWEEN those two markers, discarded everything before it, and hardcoded
/// `TargetFilter::SelfRef`.
///
/// **The subject peel is not optional and is what makes the arm honest.**
/// Requiring the pre-verb span to be exactly a self-reference does three things
/// the legacy slice did not:
///   * it justifies the `SelfRef` the arm emits, instead of asserting it;
///   * it keeps the keyword span free of a subject that `map_keyword` could
///     never map (which would make the empty-modification decline fire on the
///     very lines this arm exists to serve);
///   * it declines a line whose pre-verb span is an ANIMATION clause. Such a
///     line is one animation (CR 613.1d type + CR 613.4b base P/T + CR 613.1f
///     keyword), not a keyword grant with an unusually long subject, and it
///     must reach `parse_pronoun_becomes_type_static` intact. `~` and the
///     `SELF_REF_TYPE_PHRASES` entries are the whole subject vocabulary here, so
///     no animation clause can satisfy this peel — the decline is structural
///     rather than a separate test that could drift out of agreement with it.
///
/// **Case.** `condition_text` is returned as a slice of whatever `input` was
/// given. The caller runs this on lowered text and MUST recover the matching
/// suffix of the original before handing it to `parse_static_condition`, which
/// received original casing under the legacy arm.
fn parse_self_keyword_as_long_as(input: &str) -> OracleResult<'_, (&str, &str)> {
    let (input, ()) = parse_self_reference_subject(input)?;
    let (input, _) = tag(" has ").parse(input)?;
    let (input, keyword_text) = take_until(" as long as ").parse(input)?;
    let (condition_text, _) = tag(" as long as ").parse(input)?;
    Ok(("", (keyword_text.trim(), condition_text)))
}

/// CR 707.2c + CR 613.1a + CR 303.4: "Enchanted <subject> is a copy of the
/// chosen <type>." — Metamorphic Alteration's companion static. Emits the
/// parse-time `ContinuousModification::CopyChosen` MARKER affecting the
/// enchanted host. The marker is a Layer-1 no-op at apply time: the real copy
/// is installed as a `CopyValues` transient continuous effect when the
/// `Effect::ChoosePermanent` as-enters choice is answered (per CR 707.2c the
/// copiable values are fixed only when the effect first starts to apply).
/// Emitting the static keeps the printed line "supported" and documents the
/// copy layer on the card. The donor type after "the chosen" is informational
/// (the concrete copy source is picked at entry), so it is required to parse
/// but is not otherwise threaded.
fn parse_enchanted_is_copy_of_chosen(tp: &TextPair, text: &str) -> Option<StaticDefinition> {
    let rest = nom_tag_tp(tp, "enchanted ")?;
    // Subject type of the enchanted host (creature / permanent). Trim the
    // trailing period first so the donor phrase parses to an empty remainder.
    let subject_lower = rest.lower.trim_end_matches('.').trim();
    let (subject_filter, after_subject) = parse_type_phrase_folding(subject_lower);
    let TargetFilter::Typed(mut subject) = subject_filter else {
        return None;
    };
    let (donor_lower, _) = tag::<_, _, OracleError<'_>>(" is a copy of the chosen ")
        .parse(after_subject)
        .ok()?;
    // The donor type ("creature" / "permanent") must parse and fully consume the
    // remainder — a trailing rider (e.g. "except it has flying") is not modeled
    // by the marker, so bail rather than silently drop it.
    let (_donor_filter, donor_rest) = parse_type_phrase_folding(donor_lower);
    if !donor_rest.trim().is_empty() {
        return None;
    }
    // CR 303.4 + CR 613.1: the static affects the enchanted host.
    subject.properties.push(FilterProp::EnchantedBy);
    Some(
        StaticDefinition::continuous()
            .affected(TargetFilter::Typed(subject))
            .modifications(vec![ContinuousModification::CopyChosen])
            .description(text.to_string()),
    )
}

/// CR 208.1 + CR 113.7: Parse the dynamic referent of a "{X} … less to activate,
/// where X is [source]'s {power|toughness|mana value}" activated-ability cost
/// reduction (Agatha of the Vile Cauldron — "where X is Agatha's power", which
/// `normalize_card_name_refs` rewrites to "where X is ~'s power"). Returns the
/// typed `QuantityRef` scoped to the static's source object (`ObjectScope::Source`),
/// so the reduction reads the source's post-layer characteristic at
/// cost-determination time (CR 113.7).
fn parse_where_x_is_self_stat(input: &str) -> OracleResult<'_, QuantityRef> {
    let (input, _) = tag(", where x is ").parse(input)?;
    let (input, _) = parse_self_reference_subject(input)?;
    alt((
        value(
            QuantityRef::Power {
                scope: ObjectScope::Source,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
            tag("'s power"),
        ),
        value(
            QuantityRef::Toughness {
                scope: ObjectScope::Source,
            },
            tag("'s toughness"),
        ),
        value(
            QuantityRef::ObjectManaValue {
                scope: ObjectScope::Source,
            },
            tag("'s mana value"),
        ),
    ))
    .parse(input)
}

/// Whether the inverted `"As long as <cond>, <effect>"` detector may fire.
///
/// Used as a one-way recursion gate: the outer call runs with `Allow`; when the
/// detector rewrites the line into canonical form `"<effect> as long as <cond>"`
/// and re-invokes `parse_static_line_inner`, it passes `Skip` so the detector
/// cannot re-enter. Any call path that does not originate from the inverted-form
/// rewrite uses `Allow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InvertedAsLongAs {
    Allow,
    Skip,
}

/// Single authority for recognizing the speed-cap-lift sentence
/// "Your speed can increase beyond 4" (with or without the trailing period).
///
/// CR 702.179d–e: a player's speed normally tops out at 4 (the inherent
/// speed trigger stops at "less than 4", and "max speed" means exactly 4);
/// this static lifts that cap. The routing call sites in `oracle.rs` and the
/// semantic parse in [`parse_static_line_inner`] all delegate here — never
/// re-encode the phrase as a string literal elsewhere.
pub(crate) fn is_speed_unlock_sentence(lower: &str) -> bool {
    all_consuming(terminated(
        tag::<_, _, OracleError<'_>>("your speed can increase beyond 4"),
        opt(tag(".")),
    ))
    .parse(lower)
    .is_ok()
}

/// CR 609.4b + CR 109.5: Match an unqualified "[you|players] may spend mana as
/// though it were mana of any color" static, with no activation-source or
/// spell-class qualifier tail, and return whom it affects: "you" is the source's
/// controller (Chromatic Orrery), "players" is everyone (Mycosynth Lattice /
/// Mycosynthwave). The tailed forms ("... to activate abilities of
/// X", "... to cast it") are consumed by earlier arms and never reach here.
fn parse_board_wide_spend_any_color(lower: &str) -> Option<TargetFilter> {
    all_consuming(terminated(
        terminated(
            parse_mana_static_subject,
            tag("may spend mana as though it were mana of any color"),
        ),
        opt(tag(".")),
    ))
    .parse(lower)
    .ok()
    .map(|(_, affected)| affected)
}

/// CR 305.2: static land-play permissions with an explicit additional-drop
/// count greater than the ordinary +1 grant. `u8::MAX` represents "any
/// number"; runtime summing saturates so it stays effectively unbounded when
/// combined with ordinary extra drops.
fn parse_static_additional_land_drop_count(input: &str) -> OracleResult<'_, u8> {
    all_consuming(terminated(
        preceded(
            (opt(tag("you may ")), tag("play ")),
            alt((
                value(u8::MAX, tag("any number of lands")),
                value(2, tag("two additional lands")),
            )),
        ),
        (
            opt((
                space1,
                alt((
                    tag("on each of your turns"),
                    tag("on each of their turns"),
                    tag("during each of your turns"),
                    tag("during each of their turns"),
                )),
            )),
            opt(tag(".")),
            space0,
        ),
    ))
    .parse(input)
}

/// CR 502.3: Trailing "during their untap step(s)" clause of the
/// max-untap restriction (Smoke / Damping Field / Winter Orb class). The
/// canonical printing uses the plural possessive "their untap steps", but the
/// apostrophe and the singular form are admitted so the combinator covers
/// reprints and the "during each player's untap step" wording without a flat
/// alt of full sentences.
fn parse_during_their_untap_step_suffix(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        all_consuming((
            space1,
            tag("during "),
            alt((
                tag("their"),
                tag("each player's"),
                tag("each player\u{2019}s"),
            )),
            space1,
            tag("untap step"),
            opt(tag("s")),
            opt(tag(".")),
            space0,
        )),
    )
    .parse(input)
}

/// CR 611.3a: AND a split leading "As long as" gate with any gate the effect
/// parser already set, so neither is lost.
fn attach_leading_condition(def: &mut StaticDefinition, leading: StaticCondition) {
    def.condition = Some(match def.condition.take() {
        Some(existing) => StaticCondition::And {
            conditions: vec![leading, existing],
        },
        None => leading,
    });
}

/// CR 502.3 + CR 611.3a + CR 604.1: "[As long as <condition>, ]players can't
/// untap more than <N> <type> during their untap steps[ as long as
/// <condition>]." — the Smoke / Damping Field / Imi Statue / Stoic Angel
/// (unconditional) family plus Winter Orb / Static Orb (conditional on "as
/// long as this artifact is untapped") sharing one cap shape. CR 611.3a: "a
/// continuous effect generated by a static ability isn't 'locked in'; it
/// applies at any given moment to whatever its text indicates" — so the
/// condition must gate whether the cap CURRENTLY applies, re-evaluated on
/// every read (CR 604.1: static abilities "are simply true" whenever their
/// condition holds).
///
/// The leading-condition orientation ("As long as X, <effect>") is already
/// normalized to this function's trailing form by
/// `try_split_inverted_as_long_as` before `parse_static_line_inner` ever
/// re-dispatches here (see the `InvertedAsLongAs` gate above); this function
/// only needs to tolerate the CANONICAL trailing " as long as <condition>"
/// shape. This mirrors `parse_continuous_gets_has`'s own internal
/// " as long as " splitter (anthem.rs) — the established precedent for giving
/// a leaf effect-parser trailing-condition tolerance, reused here rather than
/// a one-off string check.
fn parse_max_untap_per_type_static(tp: &TextPair<'_>, text: &str) -> Option<StaticDefinition> {
    if let Some((before_cond, after_cond)) = tp.split_around(" as long as ") {
        let condition_text = after_cond.original.trim().trim_end_matches('.');
        let mut def = parse_max_untap_per_type_static(&before_cond, text)?;
        // CR 611.3a: MaxUntapPerType has no attached-subject ("enchanted
        // creature") variant — a singular "it" in its condition is a state
        // check on the cap's own source, so the self-pronoun rewrite always
        // applies (unlike parse_continuous_gets_has's SelfRef-only guard).
        // The printed subject is the players, not the source, so the subject
        // is `PrintedSubject::Other`: the singular "it" arms still run, but a
        // plural "they" names the players and must not become the source's
        // damage-history gate.
        let condition = parse_static_condition(&rewrite_self_pronoun_subject(
            condition_text,
            PrintedSubject::Other,
        ))
        .unwrap_or_else(|| {
            unparsed_gate_condition(condition_text, ConditionGatePolarity::Positive)
        });
        def.condition = Some(condition);
        return Some(def);
    }

    let rest = nom_tag_tp(tp, "players can't untap more than ")?;
    let (after_count, count) = nom_primitives::parse_number(rest.lower).ok()?;
    let (filter, remainder) = parse_type_phrase_folding(after_count.trim_start());
    parse_during_their_untap_step_suffix(remainder).ok()?;
    // Require a real permanent-type filter (parse_type_phrase_folding returns a typed
    // filter for "creature"/"artifact"/"permanent"/"nonbasic land"); a bare
    // unrecognized subject would over-broaden the cap.
    if !matches!(&filter, TargetFilter::Typed(_)) {
        return None;
    }
    Some(
        StaticDefinition::new(StaticMode::MaxUntapPerType { filter, max: count })
            .description(text.to_string()),
    )
}

/// CR 102.2 + CR 102.3: the step owner of a Seedborn-class grant — "each other
/// player's" or "each opponent's". A grant never covers its controller's own
/// step (the runtime enforces that), so "each other player's" needs no gate;
/// "each opponent's" also excludes a teammate's step, which is the typed
/// `StaticCondition::DuringOpponentsTurn` gate the grant carries.
fn parse_each_other_step_owner(input: &str) -> OracleResult<'_, Option<StaticCondition>> {
    preceded(
        tag("each "),
        terminated(
            alt((
                value(None, tag("other player")),
                value(Some(StaticCondition::DuringOpponentsTurn), tag("opponent")),
            )),
            alt((tag("'s"), tag("\u{2019}s"))),
        ),
    )
    .parse(input)
}

/// CR 502.3: "during each other player's|opponent's untap step" to the end of
/// the line, preceded by the subject's trailing space. Yields the scope gate.
fn parse_each_other_players_untap_step_suffix(
    input: &str,
) -> OracleResult<'_, Option<StaticCondition>> {
    all_consuming((
        space1,
        tag("during "),
        parse_each_other_step_owner,
        tag(" untap step"),
        opt(tag(".")),
        space0,
    ))
    .map(|(_, _, gate, _, _, _)| gate)
    .parse(input)
}

/// CR 504.1: "during each other player's|opponent's draw step" to the end of
/// the line (word-boundary-anchored by `scan_preceded`). Yields the scope gate.
fn parse_each_other_players_draw_step_suffix(
    input: &str,
) -> OracleResult<'_, Option<StaticCondition>> {
    all_consuming((
        tag("during "),
        parse_each_other_step_owner,
        tag(" draw step"),
        opt(tag(".")),
        space0,
    ))
    .map(|(_, gate, _, _, _)| gate)
    .parse(input)
}

/// CR 504.1 + CR 113.6 + CR 604.1: "<draw instruction> during each other
/// player's|opponent's draw step" — Teferi, Who Slows the Sunset's emblem ("You
/// draw a card during each opponent's draw step."). The instruction is parsed
/// by the shared effect-clause grammar and the timing clause by the step-owner
/// grammar above; the static carries the owner's scope gate.
///
/// `DrawsDuringEachOtherPlayersDrawStep` is one mandatory draw by the
/// controller per step, so only a bare one-card controller draw without
/// optionality, conditions, or chained sub-abilities lowers to it; any other
/// shape falls through and stays a visible coverage gap. Runtime integration
/// lives in `turns::execute_draw`.
fn parse_draws_during_each_other_players_draw_step(
    tp: &TextPair<'_>,
    description: &str,
) -> Option<StaticDefinition> {
    let (instruction, gate, _) =
        nom_primitives::scan_preceded(tp.lower, parse_each_other_players_draw_step_suffix)?;
    let mut ctx = crate::parser::oracle_nom::context::ParseContext::default();
    let clause =
        crate::parser::oracle_effect::parse_effect_clause(instruction.trim_end(), &mut ctx);
    let is_plain_single_controller_draw = !clause.optional
        && clause.sub_ability.is_none()
        && clause.condition.is_none()
        && clause.unless_pay.is_none()
        && clause.unlowered_guard.is_none()
        && clause.duration.is_none()
        && clause.multi_target.is_none()
        && clause.distribute.is_none()
        && matches!(
            clause.effect,
            crate::types::ability::Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            }
        );
    if !is_plain_single_controller_draw {
        return None;
    }
    let mut def = StaticDefinition::new(StaticMode::DrawsDuringEachOtherPlayersDrawStep)
        .description(description.to_string());
    def.condition = gate;
    Some(def)
}

/// CR 502.3 + CR 611.3a: Single authority for the Seedborn-class untap static —
/// "untap <subject> during each other player's|opponent's untap step". Handles
/// both the "untap all <permanents> you control" form (Seedborn Muse; Teferi,
/// Who Slows the Sunset's emblem), also for a union of types or colors
/// (Prophet of Kruphix; Murkfiend Liege), and the self-referential "untap this
/// <permanent>" form (Bender's Waterskin). Both lower to
/// `StaticMode::UntapsDuringEachOtherPlayersUntapStep`; the `affected` filter
/// distinguishes the class untapped ("permanents/creatures you control") from
/// the source itself (`SelfRef`), and the step owner's scope gate (CR 102.3:
/// `DuringOpponentsTurn` for "each opponent's") becomes the condition. Every
/// member of the "all" form's subject must be controlled by "you" — rules
/// variations outside this ("each player's permanents") aren't Seedborn
/// semantics and fall through. Runtime integration lives in
/// `turns::untap_permanents`, which folds the grants into the single untap.
///
/// `description` is applied verbatim so callers own the human-readable text:
/// standalone consumers pass the whole line; the inverted-as-long-as wiring
/// passes the original pre-split line, not the isolated effect slice.
fn parse_untaps_during_each_other_players_untap_step(
    tp: &TextPair<'_>,
    description: &str,
) -> Option<StaticDefinition> {
    // "Untap all/each <subject> you control during each other player's untap
    // step." — Seedborn Muse prints "all"; Prop Room and Ivorytusk Fortress
    // print "each" for the same subject shape, so both tags share this arm.
    // Delegate the subject to `parse_type_phrase_folding`, which handles the full
    // range of type + controller + property phrases and reads a union ("creatures
    // and lands", "green and/or blue creatures") as an `Or`.
    if let Some(rest) = nom_tag_tp(tp, "untap all ").or_else(|| nom_tag_tp(tp, "untap each ")) {
        let (filter, remainder) = parse_type_phrase_folding(rest.original);
        let remainder_lower = remainder.to_lowercase();
        let gate = nom_on_lower(
            remainder,
            &remainder_lower,
            parse_each_other_players_untap_step_suffix,
        );
        if let (Some((gate, _)), true) = (gate, filter_is_controller_you(&filter)) {
            let mut def = StaticDefinition::new(StaticMode::UntapsDuringEachOtherPlayersUntapStep)
                .affected(filter)
                .description(description.to_string());
            def.condition = gate;
            return Some(def);
        }
    }

    // "Untap this <permanent> during each other player's untap step." (Bender's
    // Waterskin). Ordered after the "untap all" arm — the typed "you control"
    // subject and these self-reference subjects are disjoint, so neither shadows
    // the other.
    if let Some(rest) = nom_tag_tp(tp, "untap ") {
        let self_subject =
            nom_on_lower(rest.original, rest.lower, nom_target::parse_self_reference);
        if let Some((TargetFilter::SelfRef, remainder)) = self_subject {
            let remainder_lower = remainder.to_lowercase();
            if let Some((gate, _)) = nom_on_lower(
                remainder,
                &remainder_lower,
                parse_each_other_players_untap_step_suffix,
            ) {
                let mut def =
                    StaticDefinition::new(StaticMode::UntapsDuringEachOtherPlayersUntapStep)
                        .affected(TargetFilter::SelfRef)
                        .description(description.to_string());
                def.condition = gate;
                return Some(def);
            }
        }
    }

    None
}

#[derive(Clone, Copy)]
enum AllPlayerStepSkipSubject {
    Players,
    EachPlayer,
}

fn parse_all_player_step_skip_subject(input: &str) -> OracleResult<'_, AllPlayerStepSkipSubject> {
    alt((
        value(AllPlayerStepSkipSubject::Players, tag("players")),
        value(AllPlayerStepSkipSubject::EachPlayer, tag("each player")),
    ))
    .parse(input)
}

fn parse_all_player_step_skip_verb(
    subject: AllPlayerStepSkipSubject,
    input: &str,
) -> OracleResult<'_, ()> {
    match subject {
        AllPlayerStepSkipSubject::Players => value((), tag("skip")).parse(input),
        AllPlayerStepSkipSubject::EachPlayer => value((), tag("skips")).parse(input),
    }
}

fn parse_all_player_skip_step(input: &str) -> OracleResult<'_, Phase> {
    let (input, subject) = parse_all_player_step_skip_subject(input)?;
    let (input, _) = space1.parse(input)?;
    let (input, _) = parse_all_player_step_skip_verb(subject, input)?;
    let (input, _) = space1.parse(input)?;
    let (input, _) = tag("their").parse(input)?;
    let (input, _) = space1.parse(input)?;
    let (input, step) = parse_step_name_nom(input)?;
    let (input, _) = opt(tag("s")).parse(input)?;
    Ok((input, step))
}

fn parse_skip_step_static(tp: &TextPair<'_>, text: &str) -> Option<StaticDefinition> {
    // CR 614.1b + CR 614.10: continuous static replacement effects that
    // replace a named step with nothing. Keep the subject axis explicit so
    // controller-scoped "your" and all-player "players/their" text share the
    // same StaticMode without over-broadening either one.
    let (_, (affected, step)) = all_consuming(terminated(
        alt((
            map(
                preceded(
                    tag::<_, _, OracleError<'_>>("skip your "),
                    parse_step_name_nom,
                ),
                |step| (TargetFilter::Controller, step),
            ),
            map(parse_all_player_skip_step, |step| {
                (TargetFilter::Player, step)
            }),
        )),
        opt(tag(".")),
    ))
    .parse(tp.lower)
    .ok()?;

    Some(
        StaticDefinition::new(StaticMode::SkipStep { step })
            .affected(affected)
            .description(text.to_string()),
    )
}

#[derive(Clone, Copy)]
enum RevealHandSubject {
    Opponents,
    Players,
    AllPlayers,
    EachPlayer,
    Controller,
}

fn parse_reveal_hand_subject(input: &str) -> OracleResult<'_, RevealHandSubject> {
    alt((
        value(RevealHandSubject::Opponents, tag("your opponents")),
        value(RevealHandSubject::AllPlayers, tag("all players")),
        value(RevealHandSubject::Players, tag("players")),
        value(RevealHandSubject::EachPlayer, tag("each player")),
        map(opt(tag("you")), |_| RevealHandSubject::Controller),
    ))
    .parse(input)
}

fn parse_reveal_hand_verb(subject: RevealHandSubject, input: &str) -> OracleResult<'_, ()> {
    match subject {
        RevealHandSubject::Opponents
        | RevealHandSubject::Players
        | RevealHandSubject::AllPlayers
        | RevealHandSubject::Controller => value((), tag("play with")).parse(input),
        RevealHandSubject::EachPlayer => value((), tag("plays with")).parse(input),
    }
}

fn parse_reveal_hand_possessive(subject: RevealHandSubject, input: &str) -> OracleResult<'_, ()> {
    match subject {
        RevealHandSubject::Controller => value((), tag("your")).parse(input),
        RevealHandSubject::Opponents
        | RevealHandSubject::Players
        | RevealHandSubject::AllPlayers
        | RevealHandSubject::EachPlayer => value((), tag("their")).parse(input),
    }
}

fn reveal_hand_scope(subject: RevealHandSubject) -> ProhibitionScope {
    match subject {
        RevealHandSubject::Opponents => ProhibitionScope::Opponents,
        RevealHandSubject::Players
        | RevealHandSubject::AllPlayers
        | RevealHandSubject::EachPlayer => ProhibitionScope::AllPlayers,
        RevealHandSubject::Controller => ProhibitionScope::Controller,
    }
}

fn parse_reveal_hand_scope(input: &str) -> OracleResult<'_, ProhibitionScope> {
    let (input, subject) = parse_reveal_hand_subject(input)?;
    let (input, _) = space0(input)?;
    let (input, _) = parse_reveal_hand_verb(subject, input)?;
    let (input, _) = space1(input)?;
    let (input, _) = parse_reveal_hand_possessive(subject, input)?;
    let (input, _) = space1(input)?;
    let (input, _) = alt((tag("hands"), tag("hand"))).parse(input)?;
    let (input, _) = space1(input)?;
    let (input, _) = tag("revealed").parse(input)?;
    Ok((input, reveal_hand_scope(subject)))
}

fn parse_reveal_hand_static(tp: &TextPair<'_>, text: &str) -> Option<StaticDefinition> {
    let (_, who) = all_consuming(terminated(parse_reveal_hand_scope, (opt(tag(".")), space0)))
        .parse(tp.lower)
        .ok()?;

    Some(
        StaticDefinition::new(StaticMode::RevealHand { who })
            .affected(TargetFilter::SelfRef)
            .description(text.to_string()),
    )
}

/// CR 708.5: Single authority for the "[you may ]look at face-down [permanents]
/// [you don't control | your opponents control] any time" permission phrase.
/// Strips an optional `"you may "` prefix (the static-line surface form carries
/// it; the activated-ability effect form arrives already peeled of "you may " by
/// the clause shell) and the required `"look at "` verb, parses the subject via
/// the shared `parse_target` (so both controller-scope wordings route through one
/// handler), and returns the affected filter only when it carries
/// `FilterProp::FaceDown` and the trailing clause is exactly `"any time"`. Shared
/// by the static-line builder (Found Footage's continuous permission) and the
/// activated-ability effect intercept (Lumbering Laundry's `Until end of turn`
/// grant), so the two surface forms never re-encode the grammar independently.
pub(crate) fn parse_may_look_at_face_down_filter(
    original: &str,
    lower: &str,
) -> Option<TargetFilter> {
    let tp = TextPair::new(original, lower);
    // "you may " is optional: the static line keeps it ("You may look at …"),
    // while the activated-ability clause shell already peeled it.
    let tp = nom_tag_tp(&tp, "you may ").unwrap_or(tp);
    let rest = nom_tag_tp(&tp, "look at ")?;
    // `parse_target` consumes the original-cased subject phrase that the
    // lowercase tag matched past.
    let (filter, remainder) = parse_target(rest.original);
    // The subject must carry the face-down property; "any time" is the only
    // permitted trailing clause for this permission.
    let has_face_down = matches!(
        &filter,
        TargetFilter::Typed(t) if t.properties.iter().any(|p| matches!(p, FilterProp::FaceDown))
    );
    if !has_face_down {
        return None;
    }
    let tail = remainder.trim().trim_end_matches('.').trim();
    if !tail.eq_ignore_ascii_case("any time") {
        return None;
    }
    Some(filter)
}

/// CR 708.5: "You may look at face-down creatures [you don't control | your
/// opponents control] any time." (Found Footage). Builds a
/// `StaticMode::MayLookAtFaceDown` whose `affected` filter is the subject phrase
/// (carrying `FilterProp::FaceDown` plus the controller scope), parsed via the
/// shared [`parse_may_look_at_face_down_filter`] so both scope wordings — and
/// the activated-ability duration-bound form — route through one handler.
fn parse_may_look_at_face_down_static(tp: &TextPair<'_>) -> Option<StaticDefinition> {
    let filter = parse_may_look_at_face_down_filter(tp.original, tp.lower)?;
    Some(
        StaticDefinition::new(StaticMode::MayLookAtFaceDown)
            .affected(filter)
            .description(tp.original.to_string()),
    )
}

/// CR 116.2b + CR 708.7: "[subject] can't be turned face up [during your turn]."
/// (Karlov Watchdog). Builds a `StaticMode::CantBeTurnedFaceUp` whose `affected`
/// filter is the subject phrase and whose optional timing rides on `condition`.
/// The subject is parsed with `parse_target` so any permanent-scope wording
/// ("permanents your opponents control", "creatures you control", `~`) is
/// covered, not just one card.
fn parse_cant_be_turned_face_up_static(tp: &TextPair<'_>) -> Option<StaticDefinition> {
    // Split the line on the prohibition predicate via a nom combinator. The
    // combinator consumes "<subject> can't be turned face up" and yields the
    // subject's byte length; the remainder (original case) is the timing window.
    let (subject_len, tail_original) = nom_on_lower(tp.original, tp.lower, |i| {
        let (i, subject) =
            take_until::<_, _, OracleError<'_>>("can't be turned face up").parse(i)?;
        let subject_len = subject.len();
        let (i, _) = tag("can't be turned face up").parse(i)?;
        Ok((i, subject_len))
    })?;
    let subject = tp.original.get(..subject_len)?.trim();
    let affected = if subject.is_empty() {
        TargetFilter::SelfRef
    } else {
        let (filter, remainder) = parse_target(subject);
        if matches!(filter, TargetFilter::None) || !remainder.trim().is_empty() {
            return None;
        }
        filter
    };

    // Trailing timing window after the predicate. Only "during your turn" is
    // modeled today; a bare prohibition (no timing) leaves `condition` None.
    let tail = tail_original
        .trim()
        .trim_end_matches('.')
        .trim()
        .to_ascii_lowercase();
    let mut def = StaticDefinition::new(StaticMode::CantBeTurnedFaceUp)
        .affected(affected)
        .description(tp.original.to_string());
    if tail.is_empty() {
        // Unconditional prohibition (no timing window).
    } else if tail == "during your turn" {
        def = def.condition(StaticCondition::DuringYourTurn);
    } else {
        // An unmodeled timing window — fail rather than silently drop it.
        return None;
    }
    Some(def)
}

/// CR 514.2: "Damage isn't removed from [subject] during cleanup steps."
/// Builds a `StaticMode::DamageNotRemovedDuringCleanup` static whose `affected`
/// filter is the subject — `~`/`this creature`/`this permanent` map to SelfRef
/// (Ancient Adamantoise, Uthgardt Fury), and any other subject ("creatures",
/// "creatures your opponents control") is parsed as a typed filter (Patient
/// Zero, Case of the Market Melee). The cleanup turn-based action skips removing
/// damage from permanents matching an active such static.
pub(crate) fn parse_damage_not_removed_during_cleanup(
    tp: &TextPair,
    text: &str,
) -> Option<StaticDefinition> {
    // Composed grammar (CR 514.2):
    //   "damage isn't removed from " <subject> " during cleanup steps" [.] EOF
    // where <subject> is a self-reference or a type phrase. The cleanup-step
    // suffix is anchored at end-of-sentence (nothing but an optional period may
    // follow), so a sentence that merely mentions "cleanup" later is rejected
    // and the subject must parse to completion.
    let body = nom_tag_lower(tp.lower, tp.lower, "damage isn't removed from ")?;

    let (affected, after_subject) = if let Some(rest) = nom_tag_lower(body, body, "~")
        .or_else(|| nom_tag_lower(body, body, "this creature"))
        .or_else(|| nom_tag_lower(body, body, "this permanent"))
    {
        (TargetFilter::SelfRef, rest)
    } else {
        let (filter, rest) = parse_type_phrase_folding(body);
        if matches!(&filter, TargetFilter::Any) {
            return None;
        }
        (filter, rest)
    };

    let tail = nom_tag_lower(after_subject, after_subject, " during cleanup steps")?;
    if !tail.trim_end_matches('.').trim().is_empty() {
        return None;
    }

    Some(
        StaticDefinition::new(StaticMode::DamageNotRemovedDuringCleanup)
            .affected(affected)
            .description(text.to_string()),
    )
}

/// CR 120.6 + CR 704.5g: "Lethal damage dealt to <subject> is determined by their power rather
/// than their toughness." (Zilortha, Strength Incarnate). Exact grammar on purpose: only the
/// power-for-toughness substitution is modelled, so any other shape keeps its honest
/// `Unimplemented`.
fn parse_lethal_damage_determined_by_power(input: &str) -> OracleResult<'_, TargetFilter> {
    let (input, _) = tag("lethal damage dealt to ").parse(input)?;
    let (input, affected) = nom_target::parse_type_phrase(input)?;
    let (input, _) = tag(" is determined by ").parse(input)?;
    let (input, _) = nom_filter::parse_pt_possessive(input)?;
    let (input, _) = tag("power rather than ").parse(input)?;
    let (input, _) = nom_filter::parse_pt_possessive(input)?;
    let (input, _) = tag("toughness").parse(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    eof(input)?;
    Ok((input, affected))
}

pub(crate) fn is_lethal_damage_determined_by_power_static(lower: &str) -> bool {
    parse_lethal_damage_determined_by_power(lower).is_ok()
}

pub(crate) fn try_parse_lethal_damage_determined_by_power_static(
    text: &str,
    lower: &str,
) -> Option<StaticDefinition> {
    nom_on_lower(text, lower, parse_lethal_damage_determined_by_power).map(|(affected, _)| {
        StaticDefinition::new(StaticMode::LethalDamageDeterminedByPower)
            .affected(affected)
            .description(text.to_string())
    })
}

/// CR 609.4 + CR 120.3d: A damage result rule for all recipients.
fn parse_global_damage_result_keyword(input: &str) -> OracleResult<'_, DamageResultKeyword> {
    let (input, _) = tag("all damage is dealt as though its source had ").parse(input)?;
    let (input, keyword) = value(DamageResultKeyword::Wither, tag("wither")).parse(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    eof(input)?;
    Ok((input, keyword))
}

pub(crate) fn is_global_damage_result_static(lower: &str) -> bool {
    parse_global_damage_result_keyword(lower).is_ok()
}

/// CR 509.1b: "Creatures with power <comparison> <quantity> can't
/// block this creature." — a can't-be-blocked-by restriction whose blocker
/// filter gates on a power threshold that may be DYNAMIC (Kraken of the Straits:
/// "Creatures with power less than the number of Islands you control can't block
/// this creature."). Sibling of the general "<subject> can't block <object>"
/// production in `parse_subject_combat_rule_static`, which owns every FILTERED
/// object but declines a self-referential one; this arm covers exactly that
/// declined case. It accepts any `parse_target` power-comparison filter —
/// including a dynamic `ObjectCount` threshold — and targets the source
/// itself, keeping `affected` tight. Without it the
/// subject-first "creatures with power … can't block this creature" wording
/// mis-dispatches to a bare `CantBlock { SelfRef }` (source can't block), which
/// is the inverse of the intended restriction.
fn parse_power_threshold_block_restriction(text: &str) -> Option<StaticDefinition> {
    // allow-noncombinator: split on the fixed clause anchor, not parsing dispatch.
    let (filter_text, after) = text.split_once(" can't block ")?;
    // CR 509.1b: the restriction is on blocking the SOURCE ("this creature"/"~").
    let after = after.trim().trim_end_matches('.').trim().to_lowercase();
    if after != "this creature" && after != "~" {
        return None;
    }
    // Reuse the shared filter grammar so the power comparison + dynamic threshold
    // ("less than the number of Islands you control") lower through one authority.
    //
    // Deliberately NOT routed through `parse_block_filter_phrase`'s union fold
    // (issue #10364): the all-consuming `remainder` guard immediately below
    // already FAILS CLOSED on any unread tail, union leg included, so a dropped
    // disjunct here declines to an honest gap rather than a narrower filter.
    let (filter, remainder) = parse_target(filter_text.trim());
    if !remainder.trim().is_empty()
        || matches!(filter, TargetFilter::Any)
        || !target_filter_has_power_comparison(&filter)
    {
        return None;
    }
    Some(
        StaticDefinition::new(StaticMode::CantBeBlockedBy { filter })
            .affected(TargetFilter::SelfRef)
            .description(text.to_string()),
    )
}

fn target_filter_has_power_comparison(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(typed) => typed
            .properties
            .iter()
            .any(filter_prop_has_power_comparison),
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().any(target_filter_has_power_comparison)
        }
        TargetFilter::Not { filter } => target_filter_has_power_comparison(filter),
        _ => false,
    }
}

fn filter_prop_has_power_comparison(prop: &FilterProp) -> bool {
    match prop {
        FilterProp::PtComparison {
            stat: PtStat::Power,
            ..
        } => true,
        FilterProp::AnyOf { props } => props.iter().any(filter_prop_has_power_comparison),
        _ => false,
    }
}

/// CR 508.1b + CR 303.4b + CR 613.1: Parse the `"[all ]creatures attacking
/// <scope> "` prefix of an attacker-scoped continuous static, returning the
/// remaining predicate text (original case) and the defending-player
/// [`ControllerRef`]. The defender scope is the sole varying axis, so it is a
/// single `alt` rather than one dispatch arm per scope: controller (`you`), any
/// opponent (`your opponents`, whose `and/or planeswalkers they control` long
/// form collapses to the same `Opponent` scope), the enchanted player
/// (`enchanted player`), or the source's persisted chosen player (`the last
/// chosen player` / `the chosen player`; Triarch Stalker, Beckoning
/// Will-o'-Wisp — a combat trigger `choose an opponent` persists a
/// `ChosenAttribute::Player` that this static reads via
/// `ControllerRef::SourceChosenPlayer`). The trailing space in each phrase
/// enforces a word boundary — `"you "` never swallows the `"your"` of
/// `"your opponents"`.
fn parse_attacking_defender_scope<'a>(tp: &TextPair<'a>) -> Option<(&'a str, ControllerRef)> {
    let rest = nom_tag_tp(tp, "all creatures attacking ")
        .or_else(|| nom_tag_tp(tp, "creatures attacking "))?;
    // The "your opponents and/or …" long form is tried before the bare
    // "your opponents " row; "you " cannot match "your".
    if let Some((_, original_rest)) = nom_tag_tp(&rest, "your opponents and/or planeswalkers ")
        .and_then(|after| {
            nom_on_lower(after.original, after.lower, |i| {
                terminated(
                    controller_phrase_among(&[ControllerPhrase::THEY_CONTROL]),
                    tag(" "),
                )
                .parse(i)
            })
        })
    {
        return Some((original_rest, ControllerRef::Opponent));
    }
    // Longest-first so "the last chosen player " wins before the shorter
    // "the chosen player ".
    for (phrase, defender) in [
        ("you ", ControllerRef::You),
        ("your opponents ", ControllerRef::Opponent),
        ("enchanted player ", ControllerRef::EnchantedPlayer),
        ("the last chosen player ", ControllerRef::SourceChosenPlayer),
        ("the chosen player ", ControllerRef::SourceChosenPlayer),
    ] {
        if let Some(after) = nom_tag_tp(&rest, phrase) {
            return Some((after.original, defender));
        }
    }
    None
}

/// CR 604.1 + CR 611.3a + CR 613.1: a recursed static may carry a composed
/// leading timing window only when its runtime consult will actually honor it.
///
/// `StaticMode::Continuous` is the mode whose `condition` is evaluated by
/// `game::layers::gather_active_continuous_effects` → `evaluate_condition`, so
/// it is the mode where a composed window is guaranteed to be enforced.
///
/// This is CONSERVATIVE, not necessary: several non-`Continuous` enforcement
/// points DO evaluate `condition` (`game::combat` for `CantBlock`/`CantAttack`
/// via `layers::evaluate_condition_with_recipient`; `game::casting` for
/// `CastWithKeyword` via `layers::evaluate_condition`). Widening is per-mode
/// work: each admitted mode needs its own runtime discriminating test proving
/// its enforcement point honors the window.
///
/// Admitted so far beyond `Continuous`: a tagged
/// `StaticMode::ActivateAsInstant` permission (CR 602.5e + CR 702.6a, Forge
/// Anew's "During your turn, you may activate equip abilities any time you
/// could cast an instant"). Its consult, `game::restrictions`'
/// `has_activate_as_instant_permission`, scans condition-filtered active
/// statics, and `forge_anew_equip_timing` proves the window holds. The
/// untagged loyalty form stays out: no printed card puts it behind a window.
///
/// The non-empty check is the fail-closed half, and it is load-bearing:
/// measured, Elvish Refueler's remainder parses to a `Continuous` static with an
/// `Unrecognized` condition and ZERO modifications. Accepting it would replace
/// an honest `Effect::Unimplemented` with a silent no-op that reports as
/// supported — a lying green. Mirrors the fail-closed acceptance bar on
/// `parse_extra_blockers_static` below.
/// The last conjunct closes the remaining half of the same hazard. A remainder
/// can parse to a static whose condition tree carries
/// `StaticCondition::Unrecognized` (an unparsed `as long as …` clause).
/// `game::layers::evaluate_condition` maps `Unrecognized` to `true`, so
/// composing the window onto it would apply the static for the whole of the
/// controller's turn while silently discarding the printed condition — wrong
/// game behavior, not merely missing behavior. `contains_unrecognized`
/// (`types/ability.rs`) is the single authority for that test and already
/// recurses through `And`/`Or`/`Not`; `game::coverage` uses the same helper to
/// keep such a static out of the supported set, so refusing here keeps the
/// parser and the coverage report telling the same story.
fn can_compose_leading_turn_scope(def: &StaticDefinition) -> bool {
    // Reject empty continuous definitions and unread conditions so the turn
    // window cannot turn an unsupported remainder into a supported static.
    (matches!(def.mode, StaticMode::Continuous) && !def.modifications.is_empty()
        || matches!(
            def.mode,
            StaticMode::ActivateAsInstant {
                keyword: Some(_),
                ..
            }
        ))
        && !def
            .condition
            .as_ref()
            .is_some_and(StaticCondition::contains_unrecognized)
}

/// The subject of "<subject>'s activated abilities …": `None` when the line prints
/// no possessive subject, `Some(None)` when it prints one the shared rule-static
/// subject parser cannot type.
fn possessive_subject_filter(tp: &TextPair<'_>) -> Option<Option<TargetFilter>> {
    let (_, before) = alt((
        take_until::<_, _, OracleError<'_>>("'s activated abilities"),
        take_until("\u{2019}s activated abilities"),
    ))
    .parse(tp.lower)
    .ok()?;
    Some(
        tp.original
            .get(..before.len())
            .and_then(|subject| super::shared::parse_rule_static_subject_filter(subject.trim())),
    )
}

/// CR 509.1b + CR 303.4b: the host named by "enchanted creature can't block if …"
/// (Hobble). Only a bare predicate followed by its gate qualifies: an object
/// phrase ("can't block creatures with …") is a different restriction.
fn gated_attached_cant_block_subject(tp: &TextPair<'_>) -> Option<TargetFilter> {
    let (filter, predicate) = super::shared::attached_subject_filter(tp)?;
    let lower = predicate.to_lowercase();
    let gated = preceded(
        alt((
            tag::<_, _, OracleError<'_>>("can't block"),
            tag("can\u{2019}t block"),
        )),
        alt((tag(" if "), tag(" as long as "))),
    )
    .parse(lower.as_str())
    .is_ok();
    gated.then_some(filter)
}

/// CR 109.2a + CR 115.1: the subject a targeting prohibition ("<subject> can't be
/// the target of ...") binds to, typed by the shared rule-static subject parser.
/// `None` when the text before the prohibition is not a subject that parser
/// types, so callers never default an unread subject to the source.
fn cant_be_targeted_subject(tp: &TextPair<'_>) -> Option<TargetFilter> {
    let (before, _, _) = nom_primitives::scan_preceded(tp.lower, |i: &str| {
        alt((
            tag("can't be the target"),
            tag("can’t be the target"),
            tag("cannot be the target"),
            tag("can't be targeted"),
            tag("can’t be targeted"),
            tag("cannot be targeted"),
        ))
        .parse(i)
    })?;
    let subject = tp.original.get(..before.len())?.trim();
    super::shared::parse_rule_static_subject_filter(subject)
}

/// Inert, coverage-visible gap for a targeting prohibition the engine cannot
/// model (source-qualified, or a subject no building block types). Never
/// defaults `affected` to the source for an unread subject.
fn cant_be_targeted_gap(subject: Option<TargetFilter>, original: &str) -> StaticDefinition {
    match subject {
        Some(filter) => super::evasion::source_qualified_cant_be_targeted_gap(filter, original),
        None => StaticDefinition::new(StaticMode::Other(original.to_string()))
            .description(original.to_string()),
    }
}

/// CR 615.12: An ongoing prohibition can qualify damage by kind and source.
pub(crate) fn parse_damage_prevention_disabled_static(
    input: &str,
) -> OracleResult<'_, (Option<CombatDamageScope>, Option<TargetFilter>)> {
    use crate::parser::oracle_nom::target::{parse_self_reference, parse_type_phrase};

    all_consuming(terminated(
        (
            opt(value(CombatDamageScope::CombatOnly, tag("combat "))),
            preceded(
                tag("damage"),
                opt(preceded(
                    tag(" that would be dealt by "),
                    alt((parse_self_reference, parse_type_phrase)),
                )),
            ),
        ),
        (
            alt((tag(" can't"), tag(" cannot"))),
            tag(" be prevented"),
            opt(tag(".")),
        ),
    ))
    .parse(input)
}

pub(crate) fn parse_static_line_inner(
    text: &str,
    inverted: InvertedAsLongAs,
) -> Option<StaticDefinition> {
    let raw_lower = text.to_lowercase();
    let text = strip_reminder_text(text);
    // CR 602.1 + CR 604.1: "[Cost]: [Effect]" is an activated ability, not a static
    // ability, so the static-line authority declines it. Callers that own activated
    // abilities then claim it: the document router via `find_activated_colon`
    // (oracle.rs Priority 4), the level preprocessor via `oracle_level.rs`, a
    // token's quoted grant via `push_parsed_statics` → `classify_quoted_inner` →
    // `parse_quoted_ability`, and the runtime token catalog via
    // `catalog_rules_text_abilities` → `classify_quoted_inner`.
    // Evaluated on the REMINDER-STRIPPED text so a
    // parenthetical cost ("Equipped creature gets +2/+2. ({2}: Attach to target
    // creature you control. Equip only as a sorcery.)") is not mistaken for one, and
    // on the quote-masked text so a granted inner ability
    // ("… have \"{T}: Add {G}.\"") is not either.
    if super::grammar::unquoted_cost_separator(&text).is_some() {
        return None;
    }
    let lower = text.to_lowercase();
    let tp = TextPair::new(&text, &lower);

    // A line with an ordinal cast subject ("the first spell you cast each
    // turn") belongs to the readers below. A line they refuse stays unparsed: every
    // later arm would drop the ordinal or its qualifier.
    if !matches!(
        parse_nth_qualified_spell_filter(tp.lower),
        NthQualifiedSpell::NotApplicable
    ) {
        return parse_conditional_static(&text)
            .or_else(|| parse_spells_have_keyword(&tp, &text))
            .or_else(|| try_parse_cost_modification(&text, &lower, None))
            .or_else(|| parse_cast_as_though_flash_static(&tp, &text));
    }

    if let Ok((_, (combat_scope, source_filter))) =
        parse_damage_prevention_disabled_static(lower.trim())
    {
        let mut definition =
            StaticDefinition::new(StaticMode::DamagePreventionDisabled { combat_scope })
                .description(text);
        if let Some(filter) = source_filter {
            definition = definition.affected(filter);
        }
        return Some(definition);
    }

    if let Some(def) = parse_same_is_true_type_static(&text, &lower) {
        return Some(def);
    }
    if is_same_is_true_type_static_candidate(&text, &lower) {
        // The dedicated all-consuming parser recognized this as a malformed
        // continuation. Fail closed so a battlefield-only legacy parser cannot
        // silently drop the unmodeled tail; the document dispatcher will retain
        // the full line as an honest `Unimplemented` residual.
        return None;
    }
    if let Some(def) = parse_compound_owned_card_type_static(&text, &lower) {
        return Some(def);
    }
    if let Some(def) = parse_inverted_base_pt_type_grant(&text, &raw_lower) {
        return Some(def);
    }

    if let Some(def) = parse_arcane_adaptation_chosen_type_static(&tp, &text) {
        return Some(def);
    }
    // CR 611.3 + CR 607.2d + CR 205.1b: compound-subject sibling — "X you control
    // and Y you control are the chosen type in addition to their other creature
    // types" (Rukarumel, Biologist). Runs after the single-subject handler above
    // (which declines Rukarumel's compound subject) and only claims a genuine `Or`
    // of 2+ subjects, so single-subject lines are unaffected.
    if let Some(def) = parse_compound_you_control_chosen_type_static(&tp, &text) {
        return Some(def);
    }
    // CR 305.6 + CR 607.2d: land-axis counterpart — "Lands you control are the
    // chosen type in addition to their other types" (Realmwright).
    if let Some(def) = parse_chosen_land_type_static(&tp, &text) {
        return Some(def);
    }
    // CR 514.2: "Damage isn't removed from [subject] during cleanup steps."
    if let Some(def) = parse_damage_not_removed_during_cleanup(&tp, &text) {
        return Some(def);
    }
    // CR 510.1a + CR 101.1: "If ~'s power is negative, <pronoun> assigns
    // combat damage as though <poss> power were positive" / "~ assigns combat
    // damage as though <poss> power were positive" (Loot, the Anomaly; Zimone
    // the Calculating). Runs before the generic leading-if continuous parser so
    // the self-scoped rule modification is not reduced to an unknown gate.
    if let Some(def) = super::evasion::parse_assigns_damage_as_though_power_positive(&tp, &text) {
        return Some(def);
    }
    if let Some((keyword, _)) = nom_on_lower(&text, &lower, parse_global_damage_result_keyword) {
        return Some(
            StaticDefinition::new(StaticMode::DamageAsThoughSourceHad { keyword })
                .affected(TargetFilter::Any)
                .description(text.to_string()),
        );
    }
    // CR 120.6 + CR 704.5g: "Lethal damage dealt to [subject] is determined by their power
    // rather than their toughness." (Zilortha, Strength Incarnate).
    if let Some(def) = try_parse_lethal_damage_determined_by_power_static(&text, &lower) {
        return Some(def);
    }
    // CR 101.2 + CR 109.5: "Each opponent who [did X] this turn can't [Y]" —
    // per-affected-player conditional prohibition (Angelic Arbiter). Must run
    // BEFORE the generic "can't attack" arm and the `parse_cant_cast_type_spells`
    // dispatch so the per-player predicate is preserved and the attack clause is
    // not misparsed as a SelfRef restriction.
    if let Some(def) = parse_per_player_conditional_prohibition(&tp, &text) {
        return Some(def);
    }
    // A leading-if combat restriction whose subject is not the controller is
    // not owned by the generic subject-combat parser. Decline it here so a
    // failed subject parse cannot turn a conditional printed clause into an
    // unconditional SelfRef restriction (Unstickerify is the printed witness).
    let (leading_condition, leading_body) = split_leading_if_gate(&tp);
    if leading_condition.is_some()
        && (nom_primitives::scan_contains(leading_body.lower, "can't attack")
            || nom_primitives::scan_contains(leading_body.lower, "can't block"))
    {
        return None;
    }
    if let Some(def) = parse_every_creature_type_static(&tp, &text) {
        return Some(def);
    }
    if let Some(def) = parse_collection_counter_play_permission_static(&tp, &text) {
        return Some(def);
    }

    // CR 601.2f + CR 118.8: Static-imposed additional non-mana costs must dispatch
    // before generic cost-mod and restriction arms that share "cost"/"spells" tokens.
    // Use word-boundary scans only on phrases that start a token; numeric life amounts
    // sit immediately before "life" without a leading space ("3 life to cast").
    if nom_primitives::scan_contains(tp.lower, "cost an additional")
        && nom_primitives::scan_contains(tp.lower, "life to cast")
    {
        if let Some(def) = try_parse_impose_additional_cost(&text, &lower) {
            return Some(def);
        }
    }

    if let Some(mode) = parse_max_combat_creatures_static(&lower) {
        return Some(StaticDefinition::new(mode).description(text.to_string()));
    }

    // CR 508.1c: The directional attack restriction (Pramikon, Sky Rampart;
    // Mystic Barrier; Teyo, Geometric Tactician).
    if let Some(mode) = parse_attack_only_neighbor_static(&lower) {
        return Some(StaticDefinition::new(mode).description(text.to_string()));
    }

    if let Some(defs) = parse_cost_payment_prohibition_statics(&tp, &text) {
        return defs.into_iter().next();
    }

    // CR 701.21a: "You can't sacrifice Treasure tokens." (Quark, Humble Proprietor).
    if let Some(def) = parse_cant_sacrifice_static(&tp, &text) {
        return Some(def);
    }

    if let Some(def) = parse_loyalty_activation_timing_permission(&tp, &text) {
        return Some(def);
    }

    // CR 606.3 + CR 304.5: "You may activate [the] loyalty abilities of
    // <subject> [on any player's turn] any time you could cast an instant"
    // (Teferi, Master of Time / Teferi's Talent's emblem). Sibling of the
    // conditional timing permission above, with the "of <subject>" axis the
    // limit static below shares; the three shapes are pairwise disjoint
    // (distinct tails), so order among them is load-free.
    if let Some(def) = parse_loyalty_timing_permission_of_subject(&tp, &text) {
        return Some(def);
    }

    if let Some(def) = parse_tagged_ability_activation_timing_permission(&tp, &text) {
        return Some(def);
    }

    // CR 606.3: "You may activate [the] loyalty abilities of <subject> <count>
    // each turn rather than only once" (Oath of Teferi / Urza, Planeswalker).
    // Earliest point whose earlier arms provably return None on this shape, so
    // it takes precedence over the later branches below.
    if let Some(def) = parse_loyalty_activation_limit_static(&tp, &text) {
        return Some(def);
    }

    // CR 510.1a + CR 101.1: Attached-object conditional variants must precede the generic
    // inverted "As long as ..." rewrite so the condition binds to the
    // enchanted/equipped creature rather than becoming an unrecognized SelfRef
    // condition.
    if let Some(def) = parse_attached_assigns_damage_from_toughness(&tp, &text) {
        return Some(def);
    }

    if let Some(def) = parse_soulbond_paired_static(&tp, &text) {
        return Some(def);
    }

    // CR 509.1b + CR 609.4 + CR 702.14c + CR 702.14d: "Creatures with <X>walk can
    // be blocked as though they didn't have <X>walk." Global landwalk-restriction
    // canceller (Ur-Drago class). Must run before the inverted "As long as" rewrite
    // so the full literal sentence is detected before any structural rewriting.
    if let Some(def) = try_parse_ignore_landwalk_for_blocking(&tp, &text) {
        return Some(def);
    }

    // CR 509.1b + CR 609.4 + CR 702.28b: "<subject> can block creatures with shadow
    // as though they didn't have shadow" / "... as though it had shadow" — per-source
    // permission to block shadow attackers (Heartwood Dryad, Wall of Diffusion).
    if let Some(def) = parse_block_shadow_as_though(&tp, &text) {
        return Some(def);
    }

    // CR 509.1a + CR 609.4: "Tapped <creatures> can block[ as though they were
    // untapped]" (Masako the Humorless, Siege Elemental).
    if let Some(def) = parse_can_block_while_tapped(&tp, &text) {
        return Some(def);
    }

    // CR 510.1c + CR 609.4 + CR 611.3a: "[As long as <cond>, ]for each <creature class>
    // you control, you may have that creature assign its combat damage as though it
    // weren't blocked" (Siege Behemoth, Zilortha, Ruxa). Must run before the inverted
    // "As long as" split below, which would otherwise cut the line at the first
    // effect-subject comma and leave an `Unrecognized` gate.
    if let Some(def) = parse_for_each_assign_damage_as_though_unblocked(&tp, &text) {
        return Some(def);
    }

    // CR 611.3a: An inverted static of the form "As long as <condition>, <effect>"
    // is semantically equivalent to the canonical "<effect> as long as <condition>".
    // Rewrite to canonical form and re-dispatch so the existing conditional-continuous
    // pipeline (parse_enchanted_equipped_predicate → parse_continuous_gets_has at the
    // " as long as " splitter, plus parse_static_condition) handles both orientations
    // uniformly. The `Allow`/`Skip` gate makes recursion re-entry architecturally
    // impossible: the rewrite target cannot begin with "as long as ".
    if matches!(inverted, InvertedAsLongAs::Allow) {
        if let Some(split) = try_split_inverted_as_long_as(&tp) {
            if let Some(def) = try_parse_inverted_self_restriction(&split, &text) {
                return Some(def);
            }
            if let Some(def) = try_parse_inverted_attached_subject_grant(&split, &text) {
                return Some(def);
            }
            // CR 611.3a + CR 607.2a: the persistent exile-cast permission reads
            // its own leading gate (`strip_leading_permission_condition`) — "As
            // long as <condition>, you may cast the exiled card, and mana of any
            // type can be spent to cast that spell" (Null Summoner). The canonical
            // rewrite below would put the gate after the concession conjunct,
            // where no permission grammar reads it, and the generic fallback
            // would keep only the gate.
            if let Some(def) = try_parse_persistent_exile_play_permission(&text, &lower) {
                return Some(def);
            }
            // CR 508.1c + CR 611.3a: Read the combat cap and its gate separately.
            if let Some(mode) = parse_max_combat_creatures_static(&split.effect_text.to_lowercase())
            {
                let condition = parse_static_condition(&split.condition_text).unwrap_or(
                    StaticCondition::Unrecognized {
                        text: split.condition_text,
                    },
                );
                let mut def = StaticDefinition::new(mode).description(text.to_string());
                attach_leading_condition(&mut def, condition);
                return Some(def);
            }
            // CR 400.2 + CR 701.20a: "As long as <condition>, all players
            // play with their hands revealed." The generic continuous fallback
            // can otherwise accept the canonical rewrite before this data-
            // carrying static sees the isolated effect clause.
            {
                let effect_lower = split.effect_text.to_lowercase();
                let tp_effect = TextPair::new(&split.effect_text, &effect_lower);
                if let Some(mut def) = parse_reveal_hand_static(&tp_effect, &split.effect_text) {
                    let condition = parse_static_condition(&split.condition_text).unwrap_or(
                        StaticCondition::Unrecognized {
                            text: split.condition_text.clone(),
                        },
                    );
                    attach_leading_condition(&mut def, condition);
                    def.description = Some(text.to_string());
                    return Some(def);
                }
            }
            // CR 502.3 + CR 611.3a: Inverted Seedborn-class conditional:
            // "As long as <condition>, untap all creatures you control during
            // each other player's untap step." (Quest for Renewal). The recursed
            // call below fails because `parse_each_other_players_untap_step_suffix`
            // is `all_consuming` (EOF-anchored) and the canonical rewrite carries
            // a trailing condition clause. Try the untap detector against the
            // isolated effect slice; on success, attach the split condition and
            // keep the full original line as the description.
            {
                let effect_lower = split.effect_text.to_lowercase();
                let tp_effect = TextPair::new(&split.effect_text, &effect_lower);
                if let Some(mut def) =
                    parse_untaps_during_each_other_players_untap_step(&tp_effect, &text)
                {
                    let condition = parse_static_condition(&split.condition_text).unwrap_or(
                        StaticCondition::Unrecognized {
                            text: split.condition_text.clone(),
                        },
                    );
                    attach_leading_condition(&mut def, condition);
                    def.description = Some(text.to_string());
                    return Some(def);
                }
            }
            if let Some(mut def) = parse_static_line_inner(&split.canonical, InvertedAsLongAs::Skip)
            {
                // CR 611.3a: the split stripped the "as long as <condition>" gate
                // from the canonical rewrite, so the recursed effect parser (e.g.
                // DoubleTriggers, which carries no condition of its own) never sees
                // it. Re-attach the split condition whenever the recursed def
                // didn't derive one itself — this restores the gate for the whole
                // class of split inverted-as-long-as statics, not just Cloud.
                if def.condition.is_none() {
                    if let Some(condition) = parse_static_condition(&split.condition_text) {
                        def.condition = Some(condition);
                    }
                }
                return Some(def.description(text.to_string()));
            }
            // CR 601.3b + CR 702.8a: Inverted flash-grant conditional:
            // "As long as X, you may cast [type] spells as though they had flash."
            // The recursed call above fails because `parse_cast_as_though_flash_static`
            // uses `eof` and the canonical form carries a trailing condition clause.
            // Try the flash parser against the isolated effect slice; if it succeeds,
            // attach the condition from the split.
            {
                let effect_lower = split.effect_text.to_lowercase();
                let tp_effect = TextPair::new(&split.effect_text, &effect_lower);
                if let Some(mut def) =
                    parse_cast_as_though_flash_static(&tp_effect, &split.effect_text)
                {
                    let condition = parse_static_condition(&split.condition_text).unwrap_or(
                        StaticCondition::Unrecognized {
                            text: split.condition_text.clone(),
                        },
                    );
                    attach_leading_condition(&mut def, condition);
                    def.description = Some(text.to_string());
                    return Some(def);
                }
            }
            // CR 509.1b + CR 604.1 (#7454): the symmetric conjunction "<subject>
            // can't block or be blocked by <object>" under a LEADING gate. ONE
            // printed object serves TWO opposite-direction restrictions, which one
            // `StaticDefinition` cannot carry, so the shape is owned by
            // `parse_symmetric_block_conjunction_static` on the multi-static path
            // (it binds one condition-gated definition per direction) and this
            // single-return path must DECLINE. Reaching the generic fallback below
            // instead produced mode `Continuous`, `modifications: []`, `affected:
            // SelfRef` and only the gate — every printed semantic dropped, yet
            // indistinguishable from a supported line to any consumer that counts
            // statics, so a card in this class could allow illegal blocks while
            // reading as parsed.
            //
            // Scoped to the SPLIT EFFECT CLAUSE via the shared marker, never to the
            // whole line: the other printed lines that legitimately reach this
            // fallback do not carry the marker in their effect clause, so their
            // exact prior lowering is untouched.
            if nom_primitives::scan_preceded(
                &split.effect_text.to_lowercase(),
                parse_cant_block_or_be_blocked_by_marker,
            )
            .is_some()
            {
                return None;
            }
            // Rewrite succeeded (we cleanly separated condition from effect), but the
            // recursed parser could not model the effect clause. Produce a generic
            // Continuous static whose condition is typed via `parse_static_condition`
            // (the same helper `parse_continuous_gets_has` uses at the " as long as "
            // splitter). Fall back to `Unrecognized` only when that helper cannot type
            // the text. Recursion safety: `parse_static_condition` delegates to
            // `nom_condition::parse_inner_condition` which never re-enters this parser.
            let condition = parse_static_condition(&split.condition_text).unwrap_or(
                StaticCondition::Unrecognized {
                    text: split.condition_text,
                },
            );
            return Some(
                StaticDefinition::continuous()
                    .affected(TargetFilter::SelfRef)
                    .condition(condition)
                    .description(text.to_string()),
            );
        }
    }

    // --- "[Type] spells you cast [from zone] have [keyword]" (CR 702.51a) ---
    // Dispatch before generic "has/have" continuous parsing; spell keyword
    // grants function during casting, not as battlefield continuous grants.
    if let Some(def) = parse_spells_have_keyword(&tp, &text) {
        return Some(def);
    }

    if is_speed_unlock_sentence(tp.lower) {
        return Some(
            StaticDefinition::new(StaticMode::SpeedCanIncreaseBeyondFour)
                .affected(TargetFilter::Player)
                .description(text.to_string()),
        );
    }

    // CR 701.38d: "While voting, you may vote an additional time." (Tivit,
    // Seller of Secrets and the Council's-dilemma extra-vote family.) Built
    // for the class — covers any phrasing where the controller gets one
    // additional vote per session. Dispatched via nom so future variants
    // ("two additional times", "while voting on a Council's dilemma you cast")
    // can be added as new combinator arms rather than as additional
    // string-equality checks.
    {
        let lower_trim = tp.lower.trim_end_matches('.').trim();
        // The optional comma after "while voting" is a single `opt` axis rather
        // than two flat full-sentence permutations (CLAUDE.md: compose
        // combinators, don't enumerate permutations).
        let res: nom::IResult<&str, (), OracleError<'_>> = nom::combinator::value(
            (),
            (
                nom::bytes::complete::tag("while voting"),
                nom::combinator::opt(nom::bytes::complete::tag(",")),
                nom::bytes::complete::tag(" you may vote an additional time"),
            ),
        )
        .parse(lower_trim);
        if res.is_ok() {
            return Some(
                StaticDefinition::new(StaticMode::GrantsExtraVote)
                    .affected(TargetFilter::Player)
                    .description(text.to_string()),
            );
        }
    }

    // CR 701.55c: "If an opponent would face a villainous choice, they face that
    // choice an additional time." (The Valeyard) — an extra-instance replacement
    // static, the structural twin of `GrantsExtraVote` (CR 701.38d). `affected`
    // is `Player` (mirroring `GrantsExtraVote`); the opponent-of-the-facing-
    // player scoping is owned by the resolver
    // (`choose_one_of::villainous_extra_instances_for`), which counts only
    // sources controlled by an opponent of the facing player — `affected` here is
    // a coverage/semantic marker, not the scope authority. Reminder text "(They
    // can make the same or different choices.)" is already stripped above by
    // `strip_reminder_text`. Comma/no-comma variants are alt arms, not flat
    // The optional comma after "choice" is a single `opt` axis rather than two
    // flat full-sentence permutations (CLAUDE.md: compose combinators, don't
    // enumerate permutations).
    {
        let lower_trim = tp.lower.trim_end_matches('.').trim();
        let res: nom::IResult<&str, (), OracleError<'_>> = nom::combinator::value(
            (),
            (
                nom::bytes::complete::tag("if an opponent would face a villainous choice"),
                nom::combinator::opt(nom::bytes::complete::tag(",")),
                nom::bytes::complete::tag(" they face that choice an additional time"),
            ),
        )
        .parse(lower_trim);
        if res.is_ok() {
            return Some(
                StaticDefinition::new(StaticMode::GrantsExtraVillainousChoice)
                    .affected(TargetFilter::Player)
                    .description(text.to_string()),
            );
        }
    }

    // CR 702.170f: "You may plot [filter] cards from the top of your library."
    // Plot-from-library permission (Fblthp, Lost on the Range). Dispatched
    // BEFORE the cast-permission arm so plot lines are claimed by the plot
    // parser. The cast arm anchors on "you may play"/"you may cast" while this
    // anchors on "you may plot", so there is no real collision — ordering
    // documents intent and guards against future drift. Plot is a CR 702.170
    // special action (Library → Exile, later Exile → Stack), categorically
    // distinct from the cast permission's CR 601.2a Library → Stack cast.
    if let Some(result) = try_parse_top_of_library_plot_permission(&text, &lower) {
        return Some(result);
    }

    // CR 702.170f + CR 702.170a: "The top card of your library has plot[. The
    // plot cost is equal to its mana cost]." Mechanic-establishing plot grant
    // for the top library card (Fblthp). Also claimed ahead of the cast arm.
    if let Some(result) = try_parse_top_of_library_has_plot(&text, &lower) {
        return Some(result);
    }

    // CR 401.5 + CR 118.9 + CR 601.2a: "You may [play|cast] [filter] from the
    // top of your library [rider]." Top-of-library cast permission class
    // (Realmwalker, Future Sight, Bolas's Citadel, Magus of the Future, Vivien
    // on the Hunt static). Dispatched ahead of the graveyard helper because
    // both anchor on "you may [play|cast]"; the library helper's anchor
    // (" from the top of your library") is unique so there is no overlap, but
    // ordering keeps the flow readable.
    if let Some(result) = try_parse_top_of_library_cast_permission(&text, &lower) {
        return Some(result);
    }

    // CR 604.3 + CR 601.2a: "Once during each of your turns, you may cast [filter] from your graveyard."
    if let Some(result) = try_parse_graveyard_cast_permission(&text, &lower) {
        return Some(result);
    }

    // CR 122.2 + CR 113.6b: "Counters remain on ~ as it moves to any zone other
    // than [zone list]." Counter-persistence override (Me, the Immortal;
    // Skullbriar, the Walking Grave).
    if let Some(result) = try_parse_counters_persist_across_zones(&text, &lower) {
        return Some(result);
    }

    // CR 601.2a + CR 113.6b + CR 118.9: "Once each turn, you may cast [filter]
    // from among cards exiled with ~ this turn [without paying its mana cost]."
    // Maralen, Fae Ascendant is the type specimen; the handler accepts the
    // wider class (any frequency, any mana-value comparator) so future
    // printings slot in without parser changes.
    if let Some(result) = try_parse_exile_cast_permission(&text, &lower) {
        return Some(result);
    }

    // CR 113.6b + CR 305.1 + CR 406.6 + CR 117.1c: Persistent, name-anchored
    // exile-play permission — "[During your turn, ]you may play lands and cast
    // spells from among cards exiled with ~." (The Matrix of Time) and the
    // "you may look at cards exiled with ~, and you may play lands and cast
    // spells from among those cards." variant (Prosper/Tibalt impulse-commander
    // class). Lowers to `ExileCastPermission { pool: Persistent, play_mode:
    // Play, frequency: Unlimited }` reading the lifetime `exile_links` set,
    // distinct from the Maralen "this turn" rolling-pool handler above.
    if let Some(result) = try_parse_persistent_exile_play_permission(&text, &lower) {
        return Some(result);
    }

    // CR 406.2 + CR 122.1 + CR 611.3a: Counter-linked exile-play permission —
    // "[During your turn, ]you may play|cast <filter> with <counter> counters
    // on them from exile" (Tinybones, Bauble Burglar). Lowers to
    // `ExileCastPermission { pool: CounterLinked }`. Runs after the
    // once-per-turn provenance-gated collection arm above (Evelyn keeps its
    // marker: this constructor declines that line's prefix regardless), and
    // after the source-anchored persistent arm (disjoint anchors).
    if let Some(result) = try_parse_counter_linked_exile_play_permission(&text, &lower) {
        return Some(result);
    }

    // CR 118.9 + CR 601.2b: "[Once during each of your turns, ]you may cast
    // [filter] by paying life equal to its mana value rather than paying its
    // mana cost." Demon of Fate's Design class. Must precede the free-cast
    // handler below because both match "you may cast" prefix, but this shape
    // has "by paying" (alternative cost) not "without paying" (free cast).
    if let Some(result) = parse_cast_by_paying_life_alt_cost(&text) {
        return Some(result);
    }

    // CR 601.2b + CR 118.9a + CR 601.2: Omniscience-class restricted free-cast
    // static. Optional " from your hand" zone qualifier — Dracogenesis's
    // "you may cast Dragon spells without paying their mana costs" relies on
    // CR 601.2's implicit hand zone.
    if let Some(result) = try_parse_cast_free_permission(&text, &lower) {
        return Some(result);
    }

    if let Some(result) = try_parse_unspent_mana_loss_causes_life_loss_static(&text, &lower) {
        return Some(result);
    }

    // CR 705.3: Edgar's "the first time you flip one or more coins each turn,
    // those coins come up heads and you win those flips."
    if let Some(result) = try_parse_win_first_coin_flip_set_each_turn_static(&text, &lower) {
        return Some(result);
    }

    if let Some(result) = try_parse_retain_unspent_mana_static(&text, &lower) {
        return Some(result);
    }

    if let Some(result) = try_parse_transform_unspent_mana_static(&text, &lower) {
        return Some(result);
    }

    // CR 609.4b: "You may spend mana as though it were mana of any color to
    // activate abilities of <subject>." (Agatha's Soul Cauldron / Joiner Adept).
    if let Some(def) = try_parse_spend_any_color_to_activate_abilities(&text, &tp) {
        return Some(def);
    }

    // CR 609.4b + CR 109.5: "[You|Players] may spend mana as though it were mana
    // of any color." The cost is unqualified (no activation-source or spell-class
    // tail); the printed subject decides who gets the concession. The runtime
    // reads `affected: Controller` as the source's controller and `Player` as
    // every player (`check_static_ability`).
    if let Some(affected) = parse_board_wide_spend_any_color(tp.lower) {
        return Some(
            StaticDefinition::new(StaticMode::SpendManaAsAnyColor {
                spell_filter: None,
                activation_source_filter: None,
                input_type: None,
                concession: crate::types::ability::ManaSpendPermission::AnyColor,
            })
            .affected(affected)
            .description(text.to_string()),
        );
    }

    // CR 609.4b: Spell-class-filtered any-type-mana spend —
    // "You may/can spend mana of any type to cast <spell-filter> spells."
    // (Vizier of the Menagerie: "creature spells"). Scoped to the matching
    // spell class via `spell_filter`, so off-color mana never helps a spell
    // outside the class.
    if let Some(def) = try_parse_filtered_spend_any_type_to_cast(&text, tp.lower) {
        return Some(def);
    }

    // CR 107.4f: K'rrik-class life-for-color payment substitution —
    // "For each {C} in a cost, you may pay 2 life rather than pay that mana."
    // Combinator parses `{C}` directly from the original text (mana symbols are
    // case-preserved in Oracle text); lowercase tail matching on the rest of
    // the sentence is fine because Oracle text outside the braces is normalized.
    if let Some(def) = parse_pay_life_as_colored_mana(&text) {
        return Some(def);
    }

    if nom_tag_tp(&tp, "you may choose not to untap ").is_some()
        && nom_primitives::scan_contains(tp.lower, "during your untap step")
    {
        return Some(
            StaticDefinition::new(StaticMode::MayChooseNotToUntap)
                .affected(TargetFilter::SelfRef)
                .description(text.to_string()),
        );
    }

    // --- "[As long as <condition>, ]players can't untap more than <N> <type>
    // during their untap steps[ as long as <condition>]." ---
    // CR 502.3: Smoke / Damping Field / Imi Statue / Stoic Angel
    // (unconditional) / Winter Orb / Static Orb (conditional on the cap
    // source's own tap-state, CR 611.3a) class — a global cap on the untap
    // turn-based action. The cap rides inline on `StaticMode::MaxUntapPerType`
    // because the restriction applies to whoever is the active player, not
    // the source's controller. See `parse_max_untap_per_type_static` for the
    // trailing-condition tolerance shared with `parse_continuous_gets_has`.
    if let Some(def) = parse_max_untap_per_type_static(&tp, text.as_str()) {
        return Some(def);
    }

    // --- Seedborn-class untap statics ---
    // CR 502.3 + CR 611.3a: "untap <subject> during each other player's|
    // opponent's untap step" — Seedborn Muse ("untap all <type> you control
    // ..."), Bender's Waterskin ("untap this <permanent> ...") and Teferi, Who
    // Slows the Sunset's emblem (CR 102.3: "each opponent's" carries the
    // `DuringOpponentsTurn` gate). All forms are detected by the single
    // authority `parse_untaps_during_each_other_players_untap_step`.
    // Runtime integration lives in `turns::untap_permanents`.
    if let Some(def) = parse_untaps_during_each_other_players_untap_step(&tp, &text) {
        return Some(def);
    }

    // --- Draw-step draw grants ---
    // CR 504.1 + CR 113.6: "you draw a card during each opponent's draw step"
    // (Teferi, Who Slows the Sunset emblem).
    // Runtime integration lives in `turns::execute_draw`.
    if let Some(def) = parse_draws_during_each_other_players_draw_step(&tp, &text) {
        return Some(def);
    }

    // --- "Play with the top card of your library revealed" ---
    // CR 400.2: Continuous effect making top card public information.
    if nom_primitives::scan_contains(tp.lower, "play with the top card") {
        if has_unconsumed_conditional(tp.lower) {
            tracing::warn!(
                text = text,
                "Unconsumed conditional in 'play with the top card' catch-all — parser may need extension"
            );
        } else {
            let all_players = nom_primitives::scan_contains(tp.lower, "their libraries")
                || nom_primitives::scan_contains(tp.lower, "each player");
            return Some(
                StaticDefinition::new(StaticMode::RevealTopOfLibrary { all_players })
                    .affected(TargetFilter::SelfRef)
                    .description(text.to_string()),
            );
        }
    }

    // --- "Your opponents/Players play with their hands revealed" ---
    // CR 400.2 + CR 701.20a: continuous effect making hand cards public.
    if let Some(def) = parse_reveal_hand_static(&tp, &text) {
        return Some(def);
    }

    // --- "Skip your [step] step" / "Players skip their [step] steps" ---
    if let Some(def) = parse_skip_step_static(&tp, &text) {
        return Some(def);
    }

    // CR 402.2 + CR 514.1: Maximum hand size modification.
    if let Some(result) = try_parse_max_hand_size(&tp, &text) {
        return Some(result);
    }

    // --- "You control enchanted creature/permanent/land/artifact" (Control Magic pattern) ---
    // CR 303.4e + CR 613.2: Aura-based continuous control-changing effects.
    if let Some(type_word) = nom_tag_lower(
        tp.lower.trim_end_matches('.'),
        tp.lower.trim_end_matches('.'),
        "you control enchanted ",
    ) {
        let (type_filter, remainder) = parse_type_phrase_folding(type_word);
        if remainder.is_empty() {
            if let TargetFilter::Typed(mut tf) = type_filter {
                tf.properties.push(FilterProp::EnchantedBy);
                return Some(
                    StaticDefinition::continuous()
                        .affected(TargetFilter::Typed(tf))
                        .modifications(vec![ContinuousModification::ChangeController])
                        .description(text.to_string()),
                );
            }
        }
    }

    // --- "The monarch controls enchanted creature" (Fealty to the Realm pattern) ---
    // CR 303.4e + CR 613.1b + CR 726.5: Aura-based DESIGNATION-anchored
    // control. Structural twin of the Control Magic arm above — same affected
    // filter (`parse_type_phrase_folding` + `EnchantedBy`, so any future
    // "monarch controls enchanted X" printing parses with no new code), but
    // the controller source is the live monarch
    // (`ChangeControllerToDesignation`), not the Aura's controller.
    // Fail-closed: a non-empty remainder (extra clause after the type phrase)
    // falls through to honest-Unimplemented, never a partial control grant.
    if let Some(type_word) = nom_tag_lower(
        tp.lower.trim_end_matches('.'),
        tp.lower.trim_end_matches('.'),
        "the monarch controls enchanted ",
    ) {
        let (type_filter, remainder) = parse_type_phrase_folding(type_word);
        if remainder.is_empty() {
            if let TargetFilter::Typed(mut tf) = type_filter {
                tf.properties.push(FilterProp::EnchantedBy);
                return Some(
                    StaticDefinition::continuous()
                        .affected(TargetFilter::Typed(tf))
                        .modifications(vec![
                            ContinuousModification::ChangeControllerToDesignation {
                                designation: Designation::Monarch,
                            },
                        ])
                        .description(text.to_string()),
                );
            }
        }
    }

    // CR 205.1a + CR 613.1f: Imprisoned-in-the-Moon — "Enchanted <subject> is a
    // colorless [<subtype>...] <type> with "<ability>" and loses all other card
    // types and abilities." Must precede parse_enchanted_is_type, whose base-P/T
    // split does not model the with-"<ability>" clause (issue #4770).
    if let Some(def) = parse_enchanted_becomes_type_with_ability(&tp, &text) {
        return Some(def);
    }
    // CR 205.1a + CR 702.6: "Each <subject> is an Equipment with equip {N} and
    // "<ability>"" — the become-Equipment anthem (Bram, Bludgeon Brawl). Grants
    // the Equipment subtype + Equip keyword + the quoted static ability.
    if let Some(def) = parse_becomes_equipment_with_ability(&tp, &text) {
        return Some(def);
    }
    // CR 707.2c + CR 613.1a + CR 303.4: "Enchanted <subject> is a copy of the
    // chosen <type>" — Metamorphic Alteration's companion static. Must precede
    // `parse_enchanted_is_type`, whose "is a <type>" copula would otherwise try
    // (and fail) to read "copy" as a card type.
    if let Some(def) = parse_enchanted_is_copy_of_chosen(&tp, &text) {
        return Some(def);
    }

    // CR 613.1d + CR 205.1a: "Enchanted [permanent-type] is a [type] [with base P/T N/N]
    // [in addition to its other types]" — type-changing aura effects.
    // Must come before the basic-land-type handler which is a subset of this pattern.
    if let Some(def) = parse_enchanted_is_type(&tp, &text) {
        return Some(def);
    }

    // CR 613.1d (Layer 4) + CR 205.1b: "[Enchanted|Equipped] <subject> isn't a
    // <type> and is a <type> in addition to its other types" — attached-permanent
    // type SWAP (Luxior: equipped planeswalker loses Planeswalker, gains
    // Creature). Placed after `parse_enchanted_is_type` (whose "is a" copula
    // parse rejects the "isn't a ..." lead) and before the generic
    // enchanted/equipped predicate arms so the type-removal clause is preserved.
    if let Some(def) = parse_attached_isnt_and_is_type(&tp, &text) {
        return Some(def);
    }

    // --- "Enchanted creature gets +N/+M" or "has {keyword}" ---
    if let Some(rest) = nom_tag_tp(&tp, "enchanted creature ") {
        let filter =
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::EnchantedBy]));
        // A COMPOSED pair (permission + companion) cannot be represented by this
        // single-return caller, and taking `.next()` would silently drop the
        // second definition — reintroducing the partial-prefix defect one layer
        // up. Decline instead: `parse_static_line_multi` owns those lines.
        let defs = parse_enchanted_equipped_predicate(rest.original, filter, &text);
        if defs.len() > 1 {
            return None;
        }
        if let Some(def) = defs.into_iter().next() {
            return Some(def);
        }
    }

    // --- "Enchanted permanent gets/has ..." ---
    if let Some(rest) = nom_tag_tp(&tp, "enchanted permanent ") {
        let filter =
            TargetFilter::Typed(TypedFilter::permanent().properties(vec![FilterProp::EnchantedBy]));
        // A COMPOSED pair (permission + companion) cannot be represented by this
        // single-return caller, and taking `.next()` would silently drop the
        // second definition — reintroducing the partial-prefix defect one layer
        // up. Decline instead: `parse_static_line_multi` owns those lines.
        let defs = parse_enchanted_equipped_predicate(rest.original, filter, &text);
        if defs.len() > 1 {
            return None;
        }
        if let Some(def) = defs.into_iter().next() {
            return Some(def);
        }
    }

    // CR 305.7 + CR 305.6: "Enchanted land is the chosen type" — Aura sets the
    // enchanted land's subtype to the basic land type chosen as the Aura entered.
    if let Some(def) = parse_enchanted_land_chosen_type_static(&tp, &text) {
        return Some(def);
    }

    // CR 305.7: "Enchanted land is a [type]" — must be before general "enchanted land" handler.
    if let Some(rest) = nom_tag_tp(&tp, "enchanted land is a ") {
        let rest = rest.trim_end_matches('.');
        // "in addition to its other types" → AddSubtype (not replacement)
        // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        if let Some(land_name) = rest.strip_suffix(" in addition to its other types") {
            // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
            if let Some(basic_type) = parse_basic_land_type(land_name.lower) {
                return Some(
                    StaticDefinition::continuous()
                        .affected(TargetFilter::Typed(
                            TypedFilter::land().properties(vec![FilterProp::EnchantedBy]),
                        ))
                        .modifications(vec![ContinuousModification::AddSubtype {
                            subtype: basic_type.as_subtype_str().to_string(),
                        }])
                        .description(text.to_string()),
                );
            }
        }
        // Default: replacement semantics per CR 305.7
        if let Some(basic_type) = parse_basic_land_type(rest.lower.trim()) {
            return Some(
                StaticDefinition::continuous()
                    .affected(TargetFilter::Typed(
                        TypedFilter::land().properties(vec![FilterProp::EnchantedBy]),
                    ))
                    .modifications(vec![ContinuousModification::SetBasicLandType {
                        land_type: basic_type,
                    }])
                    .description(text.to_string()),
            );
        }
    }

    if let Some(rest) = nom_tag_tp(&tp, "enchanted land ") {
        let filter =
            TargetFilter::Typed(TypedFilter::land().properties(vec![FilterProp::EnchantedBy]));
        // A COMPOSED pair (permission + companion) cannot be represented by this
        // single-return caller, and taking `.next()` would silently drop the
        // second definition — reintroducing the partial-prefix defect one layer
        // up. Decline instead: `parse_static_line_multi` owns those lines.
        let defs = parse_enchanted_equipped_predicate(rest.original, filter, &text);
        if defs.len() > 1 {
            return None;
        }
        if let Some(def) = defs.into_iter().next() {
            return Some(def);
        }
    }

    // --- "Equipped creature gets +N/+M" ---
    if let Some(rest) = nom_tag_tp(&tp, "equipped creature ") {
        let filter =
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::EquippedBy]));
        // A COMPOSED pair (permission + companion) cannot be represented by this
        // single-return caller, and taking `.next()` would silently drop the
        // second definition — reintroducing the partial-prefix defect one layer
        // up. Decline instead: `parse_static_line_multi` owns those lines.
        let defs = parse_enchanted_equipped_predicate(rest.original, filter, &text);
        if defs.len() > 1 {
            return None;
        }
        if let Some(def) = defs.into_iter().next() {
            return Some(def);
        }
    }

    // CR 508.1b + CR 303.4b: preserve the defending-player subject used by
    // Boarded Window: "Creatures attacking you get -1/-0."
    // Blast-Furnace Hellkite:
    // "Creatures attacking your opponents have double strike."
    // Curse of Hospitality:
    // "Creatures attacking enchanted player have trample."
    // Watchdog: "As long as this creature is untapped, all creatures attacking
    // you get -1/-0." — the "all creatures attacking" form that must reach this
    // typed defending-player scope before the generic all-creatures arm below.
    // Oracle lines verified in MTGJSON. This dedicated subject parser precedes
    // the generic all-creatures subject dispatch below.
    if let Some((rest, defender)) = parse_attacking_defender_scope(&tp) {
        let filter =
            TargetFilter::Typed(
                TypedFilter::creature().properties(vec![FilterProp::Attacking {
                    scope: Default::default(),
                    defender: Some(defender),
                }]),
            );
        if let Some(def) = parse_continuous_gets_has(rest, filter, &text, PrintedSubject::Other) {
            return Some(def);
        }
    }

    // CR 205.3m + CR 613.1: "Each creature you control that's a <Subtype>[ or a <Subtype>] <predicate>"
    // Example (Auriok Steelshaper): "each creature you control that's a Soldier or a Knight gets +1/+1"
    // Consumes a capitalized-subtype list joined by " or a " / " and a " / " or " / " and ",
    // stopping at the first non-capitalized word (start of the predicate). Reuses
    // `typed_filter_for_subtype` + `parse_subtype` (plural normalization) for the filter
    // construction and `TargetFilter::Or` for the union case.
    if let Some(rest) = nom_tag_tp(&tp, "each creature you control that's a ") {
        if let Some((filter, predicate)) = try_parse_thats_a_subtype_list(rest.original) {
            if let Some(def) =
                parse_continuous_gets_has(predicate, filter, &text, PrintedSubject::Other)
            {
                return Some(def);
            }
        }
    }

    // --- "All creatures [<qualifier>] get/have ..." ---
    if let Some(rest) = nom_tag_tp(&tp, "all creatures ") {
        // CR 105.2 + CR 613.1f: "All creatures are [color] and <keyword|pump>"
        // (Onakke Catacomb: "... are black and have deathtouch") is a color-
        // defining static composed with modifications — route it to the color
        // path first, which peels the color and composes the trailing keyword/
        // pump. `parse_continuous_gets_has` would match only the "have <keyword>"
        // tail and silently drop the color. A bare gets/has line (no leading
        // color) leaves the color path declining, so it still resolves below.
        if let Some(def) = parse_all_subject_are_color(&tp, &text) {
            return Some(def);
        }
        // Engineered Plague (MTGJSON):
        // "All creatures of the chosen type get -1/-1."
        // CR 611.3a + CR 205.3m + CR 607.2d: preserve the creature-type restriction
        // linked to this source's choice by parsing the complete subject.
        // If the subject authority returns None, do not substitute a bare creature
        // filter. This does not strengthen that authority's trailing-text validation.
        // Humility (MTGJSON):
        // "All creatures lose all abilities and have base power and toughness 1/1."
        // Its leading predicate retains the bare subject (CR 611.3a).
        match nom_primitives::scan_split_at_phrase(rest.lower, parse_continuous_predicate_verb) {
            Some((qualifier, _)) if !qualifier.is_empty() => {
                let subject_len = tp.lower.len() - rest.lower.len() + qualifier.len();
                let (subject, predicate) = tp.split_at(subject_len);
                if let Some(affected) = parse_continuous_subject_filter(subject.original) {
                    if let Some(def) = parse_continuous_gets_has(
                        predicate.original,
                        affected,
                        &text,
                        PrintedSubject::Other,
                    ) {
                        return Some(def);
                    }
                }
            }
            Some(_) | None => {
                if let Some(def) = parse_continuous_gets_has(
                    rest.original,
                    TargetFilter::Typed(TypedFilter::creature()),
                    &text,
                    PrintedSubject::Other,
                ) {
                    return Some(def);
                }
            }
        }
    }

    // CR 205.1a: "All permanents are [type] in addition to their other types."
    // Global type-addition effect (e.g., Mycosynth Lattice, Enchanted Evening).
    if let Some(def) = parse_all_permanents_are_type(&tp, &text) {
        return Some(def);
    }

    // CR 611.3 + CR 105.3 + CR 613.1e: multi-zone Oxford compound color static —
    // "All cards that aren't on the battlefield, spells, and permanents are
    // <color predicate>" (Painter's Servant / Mycosynth Lattice). Must precede
    // `parse_all_subject_are_color` / `parse_subject_is_color` so the Oxford
    // subject is never partial-claimed by the single-subject color paths.
    if let Some(def) = parse_compound_multi_zone_color_static(&tp, &text) {
        return Some(def);
    }

    // CR 613.1e + CR 105.1 / CR 105.2c / CR 105.3: "All [subject] are [color(s)]."
    // — a global color-defining static (Layer 5) that sets every matching object
    // to a new color or to colorless. Covers Darkest Hour, Thran Lens, Ghostflame
    // Sliver, and the wider class of "All X are Y" color-setting cards. Must
    // dispatch AFTER the "are [type] in addition..." branch (that is a
    // type-addition, not a color set) and AFTER `parse_continuous_gets_has`-driven
    // branches (those require a verb like "gets"/"has", so they cleanly return
    // None for "are black" predicates). Must dispatch BEFORE
    // `parse_land_type_change` — color-rejected "All lands are Plains."-shaped
    // lines fall through to that branch correctly.
    if let Some(def) = parse_all_subject_are_color(&tp, &text) {
        return Some(def);
    }

    // CR 205.4b + CR 613.1d (Layer 4): "[subject] is/are [no longer] [supertype]"
    // — supertype sibling of the color path (Leyline of Singularity "All nonland
    // permanents are legendary", Melting "All lands are no longer snow"). The
    // supertype predicate (legendary/basic/snow) is disjoint from color and
    // land-type words, so this is order-safe here; it precedes `parse_land_type_change`
    // so "All lands are basic" (supertype) is not probed as a land-type line.
    if let Some(def) = parse_subject_is_supertype(&tp, &text) {
        return Some(def);
    }

    // CR 508.1d + CR 604.1: "<subject> attacks <player-class> each combat if able
    // [unless ...]" — a static attack requirement whose required defender is a
    // live-evaluated player class (Galactus: "an opponent with the most life among
    // your opponents ... unless you control a creature named ..."). Richer than the
    // bare scoped must-attack below: the selector form is disjoint (returns None
    // without a defender phrase), and the wrapper's flavor-label strip is a
    // retry-on-failure (never fires when the body already parses), so ordering
    // before `try_parse_scoped_must_attack_block` is safe.
    if let Some(def) = parse_forced_attack_defender_static(&text) {
        return Some(def);
    }

    // CR 508.1d / CR 509.1c: Subject-scoped "attack/block each combat if able" patterns.
    // These apply MustAttack/MustBlock to a class of creatures (not just self).
    // Compound forms ("attacks or blocks") produce multiple statics; return the first here.
    // Use `parse_static_line_multi()` for callers that need all results.
    if let Some(defs) = try_parse_scoped_must_attack_block(&lower, &text) {
        return defs.into_iter().next();
    }

    // CR 702.3b + CR 611.3a: "<subject> can attack as though <pronoun>
    // didn't have defender [as long as <condition>]" — conditional or
    // unconditional grant of CanAttackWithDefender to a subject class.
    // Handles ~, "this creature", core-type filter subjects ("Creatures
    // you control", "Modified creatures you control"), and the
    // "each creature you control with defender" pattern. Enchanted/Equipped
    // subjects are handled by parse_enchanted_equipped_predicate; this
    // branch covers non-attached-subject forms.
    //
    // The helper returns None when the phrase is absent or when the subject
    // cannot be resolved to a known filter — both cases fall through to
    // subsequent dispatch branches.
    if let Some(def) = parse_can_attack_despite_defender(&tp, &text) {
        return Some(def);
    }

    // CR 602.5a: "[You may ]activate abilities of <subject> as though those
    // creatures had haste" — lifts the summoning-sickness gate on {T}/{Q}
    // activated abilities for a subject class (Tyvar, Jubilant Brawler).
    // Returns None when the phrase is absent or the subject is unresolved.
    if let Some(def) = parse_activate_abilities_as_though_haste(&tp, &text) {
        return Some(def);
    }

    // --- "Each creature you control [with condition] assigns combat damage equal to its toughness" ---
    // CR 510.1a + CR 101.1: Doran-class effects that cause creatures to use toughness for combat damage.
    if let Some(rest_tp) = nom_tag_tp(&tp, "during your turn, ") {
        if let Some(def) = parse_assigns_damage_from_toughness(rest_tp.lower, rest_tp.original) {
            return Some(
                def.condition(StaticCondition::DuringYourTurn)
                    .description(text.to_string()),
            );
        }
    }
    if let Some(def) = parse_assigns_damage_from_toughness(&lower, &text) {
        return Some(def);
    }

    // --- "You may have this creature assign its combat damage as though it weren't blocked." ---
    // CR 510.1c: Thorn Elemental-class self static.
    if let Some(def) = parse_assign_damage_as_though_unblocked(&lower, &text) {
        return Some(def);
    }

    // --- "Enchanted/Equipped creature's controller may have it assign..." ---
    if let Some(def) = parse_attached_creature_assign_damage_as_though_unblocked(&tp, &text) {
        return Some(def);
    }

    if let Some(def) = parse_contextual_continuous_subject_static(&tp, &text) {
        return Some(def);
    }

    // CR 614.1c + CR 122.1: "[scope] creatures you control enter with an
    // additional +1/+1 counter on them." Continuous "enters with" replacement
    // static (Kalain, Bard Class, Gorma the Gullet, Master Chef). The verb here
    // is "enter", not "get"/"has", so it must dispatch BEFORE the anthem
    // "creatures you control ..." branches below (which route to
    // parse_continuous_gets_has and only recognize get/has verbs).
    if let Some(def) = parse_enters_with_additional_counters(&tp, &text) {
        return Some(def);
    }

    // --- "Creatures you control [with counter condition] get/have ..." ---
    // Must come BEFORE parse_typed_you_control to prevent core type words like
    // "Creatures" from falling through to the subtype path (A1 fix: 162+ cards).
    if let Some(rest_tp) = nom_tag_tp(&tp, "creatures you control ") {
        let after_prefix = rest_tp.original;
        let (filter, predicate_text) = if let Some((properties, predicate)) =
            parse_attachment_static_boundary(&rest_tp).ok()?
        {
            (
                TargetFilter::Typed(
                    TypedFilter::creature()
                        .controller(ControllerRef::You)
                        .properties(properties),
                ),
                predicate,
            )
        } else if let Some((owned_prop, rest)) = strip_negated_ownership_qualifier(after_prefix) {
            // CR 108.3 + CR 109.4: "Creatures you control but don't own …"
            // (Laughing Jasper Flint). Preserve the negated-ownership axis the
            // controller-prefix arm would otherwise drop.
            (
                TargetFilter::Typed(
                    TypedFilter::creature()
                        .controller(ControllerRef::You)
                        .properties(vec![owned_prop]),
                ),
                rest,
            )
        } else if let Some((props, rest)) = strip_with_qualifier_prefix(after_prefix) {
            (
                TargetFilter::Typed(
                    TypedFilter::creature()
                        .controller(ControllerRef::You)
                        .properties(props),
                ),
                rest,
            )
        // CR 613.1: "Creatures you control that are [property] get/have ..."
        } else if let Some(that_rest_tp) = nom_tag_tp(&rest_tp, "that are ") {
            if let Some((filter, predicate_text)) =
                parse_creatures_you_control_that_clause(after_prefix, rest_tp.lower, false)
            {
                (filter, predicate_text)
            } else if let Some((prop, prop_rest_original)) = nom_on_lower(
                that_rest_tp.original,
                that_rest_tp.lower,
                nom_filter::parse_property_filter,
            ) {
                (
                    TargetFilter::Typed(
                        TypedFilter::creature()
                            .controller(ControllerRef::You)
                            .properties(vec![prop]),
                    ),
                    prop_rest_original.trim_start(),
                )
            } else if let Some((color, color_rest_original)) = nom_on_lower(
                that_rest_tp.original,
                that_rest_tp.lower,
                nom_primitives::parse_color,
            ) {
                (
                    TargetFilter::Typed(
                        TypedFilter::creature()
                            .controller(ControllerRef::You)
                            .properties(vec![FilterProp::HasColor { color }]),
                    ),
                    color_rest_original.trim_start(),
                )
            } else {
                // CR 111.1 + CR 205.3m + CR 611.3a: the shared subject authority
                // reads the remaining clauses (On Wings of Gold: "Creatures you
                // control that are Zombies and/or tokens get +1/+1 and have
                // flying."). A clause it cannot read declines the line, so the
                // qualifier is never dropped.
                let (subject, _) = nom_primitives::scan_split_at_phrase(
                    tp.lower,
                    parse_continuous_predicate_verb,
                )?;
                let (subject, predicate) = tp.split_at(subject.len());
                (
                    parse_continuous_subject_filter(subject.original)?,
                    predicate.original,
                )
            }
        } else if let Some((filter, predicate_text)) = parse_qualified_creatures_you_control_suffix(
            "Creatures you control",
            after_prefix,
            rest_tp.lower,
        ) {
            (filter, predicate_text)
        } else {
            (
                TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
                after_prefix,
            )
        };
        if let Some(def) =
            parse_continuous_gets_has(predicate_text, filter, &text, PrintedSubject::Other)
        {
            return Some(def);
        }
    }

    // --- "Other creatures you control [with counter condition] get/have ..." ---
    // CR 611.3a: "Other" excludes the source permanent itself via FilterProp::Another.
    if let Some(rest_tp) = nom_tag_tp(&tp, "other creatures you control ") {
        let after_prefix = rest_tp.original;
        let (filter, predicate_text) = if let Some((mut properties, predicate)) =
            parse_attachment_static_boundary(&rest_tp).ok()?
        {
            properties.push(FilterProp::Another);
            (
                TargetFilter::Typed(
                    TypedFilter::creature()
                        .controller(ControllerRef::You)
                        .properties(properties),
                ),
                predicate,
            )
        } else if let Some((mut props, rest)) = strip_with_qualifier_prefix(after_prefix) {
            props.push(FilterProp::Another);
            (
                TargetFilter::Typed(
                    TypedFilter::creature()
                        .controller(ControllerRef::You)
                        .properties(props),
                ),
                rest,
            )
        // CR 613.1: "Other creatures you control that are [property] get/have ..."
        } else if let Some(that_rest_tp) = nom_tag_tp(&rest_tp, "that are ") {
            if let Some((filter, predicate_text)) =
                parse_creatures_you_control_that_clause(after_prefix, rest_tp.lower, true)
            {
                (filter, predicate_text)
            } else if let Some((prop, prop_rest_original)) = nom_on_lower(
                that_rest_tp.original,
                that_rest_tp.lower,
                nom_filter::parse_property_filter,
            ) {
                (
                    TargetFilter::Typed(
                        TypedFilter::creature()
                            .controller(ControllerRef::You)
                            .properties(vec![prop, FilterProp::Another]),
                    ),
                    prop_rest_original.trim_start(),
                )
            } else if let Some((color, color_rest_original)) = nom_on_lower(
                that_rest_tp.original,
                that_rest_tp.lower,
                nom_primitives::parse_color,
            ) {
                (
                    TargetFilter::Typed(
                        TypedFilter::creature()
                            .controller(ControllerRef::You)
                            .properties(vec![FilterProp::HasColor { color }, FilterProp::Another]),
                    ),
                    color_rest_original.trim_start(),
                )
            } else {
                (
                    TargetFilter::Typed(
                        TypedFilter::creature()
                            .controller(ControllerRef::You)
                            .properties(vec![FilterProp::Another]),
                    ),
                    after_prefix,
                )
            }
        } else if let Some((filter, predicate_text)) = parse_qualified_creatures_you_control_suffix(
            "Other creatures you control",
            after_prefix,
            rest_tp.lower,
        ) {
            (filter, predicate_text)
        } else {
            (
                TargetFilter::Typed(
                    TypedFilter::creature()
                        .controller(ControllerRef::You)
                        .properties(vec![FilterProp::Another]),
                ),
                after_prefix,
            )
        };
        if let Some(def) =
            parse_continuous_gets_has(predicate_text, filter, &text, PrintedSubject::Other)
        {
            return Some(def);
        }
    }

    // --- "Other [Subtype] creatures you control get/have..." ---
    // e.g. "Other Zombies you control get +1/+1"
    if let Some(rest_tp) = nom_tag_tp(&tp, "other ") {
        if let Some(result) = parse_typed_you_control(rest_tp.original, rest_tp.lower, true) {
            return Some(result);
        }
    }

    // --- "[Subtype] creatures you control get/have..." ---
    // e.g. "Elf creatures you control get +1/+1"
    // Skip for "other" prefix — already handled above with is_other=true.
    if nom_tag_tp(&tp, "other ").is_none() {
        if let Some(result) = parse_typed_you_control(tp.original, tp.lower, false) {
            return Some(result);
        }
    }

    // CR 611.3 + CR 613.1 + CR 613.4b: "All <X> and all <Y> are <predicate>" —
    // a compound-subject animation where one predicate applies to every object
    // matching either subject (Life and Limb). Must precede parse_land_animation
    // (which splits on "are" and would claim only the first subject with an
    // incomplete predicate); the " and all " conjunction + Or-subject guard keep
    // single-subject animation lines falling through to parse_land_animation.
    if let Some(def) = parse_compound_all_subjects_type_change(&tp, &text) {
        return Some(def);
    }

    // CR 611.3 + CR 205.1a + CR 613.4b: non-additive compound-subject animation
    // ("All Elves and all Goblins are 2/2 Zombie creatures") — replacement
    // subtype semantics via animation_modifications_with_replacement. Must follow
    // the additive compound handler so the CR 205.1b gate stays authoritative.
    if let Some(def) = parse_compound_all_subjects_type_replacement(&tp, &text) {
        return Some(def);
    }

    // CR 611.3 + CR 305.7: "All <X> and all <Y> are <basic land type>" — compound-
    // subject land type replacement/addition. Must follow the animation compound
    // handlers (creature-gated) and precede parse_land_animation /
    // parse_land_type_change, which only resolve single-subject land filters.
    if let Some(def) = parse_compound_all_subjects_land_type_change(&tp, &text) {
        return Some(def);
    }

    // CR 613.1d + CR 613.4b: "[Subject] lands are [P/T] creatures that are still
    // lands" — continuous land animation (Living Plane, Nature's Revolt). Must
    // come before parse_land_type_change: both split on "are", but the land
    // animation form carries a creature descriptor the type-change parser can't
    // claim. The "creature" guard lets land *type* lines fall through.
    if let Some(def) = parse_land_animation(&tp, &text) {
        return Some(def);
    }

    // CR 305.7: "[Subject] lands are [type]" — land type-changing statics.
    // Must come before parse_subject_continuous_static (which splits on "gets/has/gains"
    // verbs and would not match "are" predicates).
    if let Some(def) = parse_land_type_change(&tp, &text) {
        return Some(def);
    }

    // CR 702.73a + CR 205.3 + CR 604.3: "[Subject] {is|are} every creature
    // type" — sibling of the land type-change dispatcher for the
    // Changeling-class type grant. Self-reference subjects (`~`) lower to a
    // CDA that functions in all zones (Mistform Ultimus, Dr. Julius
    // Jumblemorph). Filter subjects ("Creatures you control are every
    // creature type" — Maskwood Nexus) are mostly handled upstream by the
    // `parse_continuous_gets_has` path via `parse_continuous_modifications`;
    // this is the residual dispatcher that catches the shapes those code
    // paths don't strip — primarily self-references.
    if let Some(def) = parse_all_creature_types_grant(&tp, &text) {
        return Some(def);
    }

    // CR 702.16k: Player-subject protection ("You have protection from <X>")
    // must be claimed before the permanent-subject continuous path, which would
    // otherwise grant the protection keyword to permanents you control instead
    // of to you (the player). Distinguishes the player subject from the
    // permanent subject — the permanent path is left untouched.
    if let Some(def) = parse_player_protection_static(&text, &lower) {
        return Some(def);
    }

    if let Some(def) = parse_subject_continuous_static(&text) {
        return Some(def);
    }

    // --- "Lands you control have '[type]'" ---
    if let Some(rest_tp) = nom_tag_tp(&tp, "lands you control have ") {
        let rest_cleaned = rest_tp
            .original
            .trim()
            .trim_end_matches('.')
            .trim_matches(|c: char| c == '\'' || c == '"');
        return Some(
            StaticDefinition::continuous()
                .affected(TargetFilter::Typed(
                    TypedFilter::land().controller(ControllerRef::You),
                ))
                .modifications(vec![ContinuousModification::AddSubtype {
                    subtype: rest_cleaned.to_string(),
                }])
                .description(text.to_string()),
        );
    }

    // --- "During your turn, as long as ~ has [counters], [pronoun]'s a [P/T] [types] and has [keyword]" ---
    // Compound condition: DuringYourTurn + HasCounters → animation pattern (Kaito, Gideon, etc.)
    if let Some(def) = parse_compound_turn_counter_animation(tp.lower, tp.original) {
        return Some(def);
    }

    // --- "During your turn, [subject] has/gets ..." ---
    // --- "During turns other than yours, [subject] has/gets ..." ---
    let (turn_rest_tp, turn_condition) =
        if let Some(rest_tp) = nom_tag_tp(&tp, "during your turn, ") {
            (Some(rest_tp), Some(StaticCondition::DuringYourTurn))
        } else if let Some(rest_tp) = nom_tag_tp(&tp, "during turns other than yours, ") {
            (
                Some(rest_tp),
                Some(StaticCondition::Not {
                    condition: Box::new(StaticCondition::DuringYourTurn),
                }),
            )
        } else {
            (None, None)
        };
    if let (Some(rest_tp), Some(condition)) = (turn_rest_tp, turn_condition) {
        if let Some(subject_end) = find_continuous_predicate_start(rest_tp.lower) {
            let subject = rest_tp.original[..subject_end].trim();
            let predicate = rest_tp.original[subject_end + 1..].trim();
            if let Some(affected) = parse_continuous_subject_filter(subject) {
                let modifications = parse_continuous_modifications(predicate);
                if !modifications.is_empty() {
                    return Some(
                        StaticDefinition::continuous()
                            .affected(affected)
                            .modifications(modifications)
                            .condition(condition)
                            .description(text.to_string()),
                    );
                }
            }
        }
    }

    if let Some(def) = parse_subject_rule_static(&text) {
        return Some(def);
    }

    // --- "~ is the chosen type in addition to its other types" ---
    // Distinguish creature type (Metallic Mimic / Roaming Throne) vs land-type forms.
    if let Ok((_, kind)) = parse_self_chosen_type_static(tp.lower) {
        let modification = ContinuousModification::AddChosenSubtype { kind };
        return Some(
            StaticDefinition::continuous()
                .affected(TargetFilter::SelfRef)
                .modifications(vec![modification])
                .description(text.to_string()),
        );
    }

    // CR 205.3 + CR 700.8: "~ is also a <subtype>(, <subtype>)*[, [and|or] <subtype>]"
    // Continuous self-static that adds creature subtypes to the source. Used by
    // party-tribal cards so the source counts itself toward the controller's
    // party (CR 700.8a) regardless of its printed subtypes.
    // Anchored on `~` so it cannot collide with attached-object grants
    // ("Enchanted land is a Mountain") which retain their dedicated path.
    if let Some(modifications) = try_parse_self_is_also_subtypes(&tp) {
        return Some(
            StaticDefinition::continuous()
                .affected(TargetFilter::SelfRef)
                .modifications(modifications)
                .description(text.to_string()),
        );
    }

    // CR 604.3 + CR 604.3a + CR 105.2c + CR 613.1e: Self-scoped
    // characteristic-defining color line ("~ is colorless.",
    // "~ is white and blue."). CDAs function in all zones and define the
    // source object's own color characteristic.
    if let Some(def) = parse_self_subject_is_color_cda(&tp, &text) {
        return Some(def);
    }

    // CR 613.1e + CR 105.2 / CR 105.3: "[subject] is/are [color expression]" for
    // an ARBITRARY filter subject — Leyline of the Guildpact ("Each nonland
    // permanent you control is all colors"), Shimmerwilds Growth ("Enchanted land
    // is the chosen color"). Generalizes `parse_all_subject_are_color` (the "All
    // ..." quantifier) and adds the "the chosen color" reading. Dispatched AFTER
    // the specialized color branches so they keep ownership of their cases: the
    // "All ..." fast path (`parse_all_subject_are_color`, which routes
    // artifact/land subtypes through `typed_filter_for_subtype`) and the
    // self-referential color CDA (`parse_self_subject_is_color_cda`, which
    // marks `~ is colorless` characteristic-defining and declines raw card
    // names). This branch only claims the residual general-filter subjects those
    // two leave unparsed.
    if let Some(def) = parse_subject_is_color(&tp, &text) {
        return Some(def);
    }

    // --- CDA: "~'s power is equal to the number of card types among cards in all graveyards
    //     and its toughness is equal to that number plus 1" (Tarmogoyf) ---
    if let Some(def) = parse_cda_pt_equality(tp.lower, tp.original) {
        return Some(def);
    }

    if let Some(def) = parse_conditional_static(&text) {
        return Some(def);
    }

    if let Some(def) = parse_contextual_continuous_subject_static(&tp, &text) {
        return Some(def);
    }

    // --- "<self-ref> has [keyword] as long as ..." (must be before generic self-ref "has") ---
    //
    // CR 613.1f + CR 611.3a: a self-referential keyword grant gated by an
    // "as long as" condition. A line whose pre-verb span is an animation clause
    // is one animation (CR 613.1d + CR 613.4b), not a keyword grant with a long
    // subject — `parse_self_keyword_as_long_as` declines it so the animation
    // authority (`parse_pronoun_becomes_type_static`, below) owns it.
    if let Ok((_, (keyword_text, condition_lower))) = parse_self_keyword_as_long_as(tp.lower) {
        // CASE PRESERVATION: `parse_static_condition` received ORIGINAL casing
        // under the legacy arm, which sliced the condition out of `text` while
        // taking the keyword out of `tp.lower`. `condition_lower` is a suffix of
        // `tp.lower`, so the equal-length suffix of `text` is the same span in
        // original case. Lowercasing it here would silently change how
        // conditions like "you control a Forest" parse.
        let condition_text = text[text.len() - condition_lower.len()..]
            .trim()
            .trim_end_matches('.');
        // The keyword MUST map. The legacy arm returned `Some` with an empty
        // `modifications` vec when it did not — a static that claims support and
        // does nothing, with no `Effect::Unimplemented` to mark the gap. Decline
        // instead, so the line reaches an authority that can model it or is
        // surfaced honestly as unimplemented.
        // CR 205.3 + CR 613.1d: "all creature types" is a layer-4 type grant,
        // not a keyword.
        let granted = if is_all_creature_types_phrase(keyword_text) {
            Some(ContinuousModification::AddAllCreatureTypes)
        } else {
            map_keyword(keyword_text).map(|keyword| ContinuousModification::AddKeyword { keyword })
        };
        if let Some(modification) = granted {
            let condition = parse_static_condition(condition_text).unwrap_or_else(|| {
                unparsed_gate_condition(condition_text, ConditionGatePolarity::Positive)
            });
            return Some(
                StaticDefinition::continuous()
                    .affected(TargetFilter::SelfRef)
                    .modifications(vec![modification])
                    .condition(condition)
                    .description(text.to_string()),
            );
        }
    }

    // --- "<self> has <kw> if <cond>" single-pair conditional keyword grant ---
    // CR 613.1f + CR 611.3a + CR 702.11b: A self-referential keyword grant gated
    // on a typed source-state condition (Palladia-Mors, the Ruiner; Karakyk
    // Guardian: "has hexproof if it hasn't dealt damage yet"). The MULTI-pair list
    // (Multiclass Baldric) is owned by the attached-grant path
    // (`parse_conditional_keyword_list`'s `len() > 1` gate); the SELF single-pair
    // case has no other handler, so it is parsed here. `parse_self_reference`
    // consumes every self-subject form ("~", "this creature", "this permanent",
    // "it", ...) uniformly — including the "this creature" forms the generic
    // `has`/`gets` arm below excludes via its `scan_contains(subject, "creature")`
    // guard. Full consumption + the mandatory " if " in
    // `parse_conditional_keyword_list` mean it cannot steal "has flying as long
    // as", "has base power and toughness X", or "has all activated abilities".
    // Placed BEFORE the generic `has`/`gets` arm so it owns the `if`-gated form
    // first. Calls `parse_conditional_keyword_list` DIRECTLY so the multi-pair
    // gate there is untouched.
    if let Some((TargetFilter::SelfRef, after_subject)) =
        nom_on_lower(&text, &lower, nom_target::parse_self_reference)
    {
        if let Some(after_has) = nom_tag_lower(after_subject, after_subject, " has ") {
            let after_has_lower = after_has.to_lowercase();
            if let Ok((rest, pairs)) = parse_conditional_keyword_list(&after_has_lower) {
                if rest.trim().trim_end_matches('.').is_empty() && pairs.len() == 1 {
                    if let Some((keyword, condition)) = pairs.into_iter().next() {
                        return Some(
                            StaticDefinition::continuous()
                                .affected(TargetFilter::SelfRef)
                                .modifications(vec![ContinuousModification::AddKeyword { keyword }])
                                .condition(condition)
                                .description(text.to_string()),
                        );
                    }
                }
            }
        }
    }

    // --- "~ has/gets ..." (self-referential) ---
    // Match lines like "CARDNAME has deathtouch" or "CARDNAME gets +1/+1"
    if let Some(pos) = tp
        .find(" has ") // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        .or_else(|| tp.find(" gets ")) // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        .or_else(|| tp.find(" get "))
    // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
    {
        let verb_slice = &tp.lower[pos..];
        let (verb_len, verb_prefix) = if nom_tag_lower(verb_slice, verb_slice, " has ").is_some() {
            (5, "has ")
        } else if nom_tag_lower(verb_slice, verb_slice, " gets ").is_some() {
            (6, "gets ")
        } else {
            (5, "gets ") // " get " maps to "gets " for continuous parsing
        };
        let subject = &tp.lower[..pos];
        // Only match if the subject doesn't look like a known prefix we handle elsewhere
        if !nom_primitives::scan_contains(subject, "creature")
            && !nom_primitives::scan_contains(subject, "permanent")
            && !nom_primitives::scan_contains(subject, "land")
            && nom_tag_lower(subject, subject, "all ").is_none()
            && nom_tag_lower(subject, subject, "other ").is_none()
        {
            let after = &tp.original[pos + verb_len..];
            let predicate = format!("{}{}", verb_prefix, after);

            // CR 604.1: Strip suffix turn conditions from the ORIGINAL-case
            // predicate so a granted ability's serialized `description` keeps its
            // printed case (issue #5599) — "has first strike during your turn" →
            // condition + "has first strike".
            let (effective_predicate, suffix_condition) = strip_suffix_turn_condition(&predicate);

            // CR 611.3a: `affected` is hardcoded `SelfRef` while the subject
            // check above is only a negative list ("Enchanted artifact", "Each
            // artifact", "It" all pass it), so the gate's pronoun scope comes
            // from the printed subject of the host line, not from `affected`.
            if let Some(mut def) = parse_continuous_gets_has(
                &effective_predicate,
                TargetFilter::SelfRef,
                tp.original,
                printed_subject(&tp),
            ) {
                if let Some(cond) = suffix_condition {
                    def.condition = Some(cond);
                }
                return Some(def);
            }
        }
    }

    // --- "~ isn't a [type] [as long as <cond>]" (layer-4 type removal) ---
    // CR 613.1d: Layer 4 type-changing effects. The clause splitter upstream
    // (`try_split_inverted_as_long_as`) rewrites "As long as <cond>, ~ isn't
    // a <type>." into canonical "~ isn't a <type> as long as <cond>"; both
    // orientations must produce non-empty modifications plus an attached
    // condition (CR 611.3a).
    //
    // The "isn't a <type>" type-removal modification must come from the
    // EFFECT clause. In the canonical inverted form "<effect> as long as
    // <condition>", an "isn't a" inside the condition (Animate Artifact's
    // "as long as enchanted artifact isn't a creature") is NOT the
    // modification — that card removes nothing and instead animates. Scope the
    // scan to the pre-condition slice so the condition body cannot drive it.
    let (effect_slice_tp, trailing_condition_tp) = match tp.split_around(" as long as ") {
        Some((before, after)) => (before, Some(after)),
        None => (tp, None),
    };
    if let Ok((_, (_, type_rest))) =
        nom_primitives::split_once_on(effect_slice_tp.lower, "isn't a ")
    {
        // type_rest is a suffix of effect_slice_tp.lower; original/lower have
        // equal byte lengths, so the original-case slice is recovered by
        // offsetting from effect_slice_tp.original (NOT tp.original — after
        // scoping the scan the suffix no longer belongs to tp.lower).
        let type_rest_original =
            &effect_slice_tp.original[effect_slice_tp.original.len() - type_rest.len()..];
        let type_text_tp = TextPair::new(type_rest_original, type_rest);
        // The condition is already isolated as `trailing_condition_tp`; no
        // inner " as long as " strip is needed.
        let condition_tp = trailing_condition_tp;
        let type_name = type_text_tp.lower.trim().trim_end_matches('.');
        // Pre-anchored slice — `split_once_on("isn't a ")` over the
        // condition-free effect slice consumed everything up to and including
        // "isn't a ". What remains is the type word plus an optional trailing
        // period, so a literal `match` on the five core types is idiomatic
        // enum-conversion (not parsing dispatch).
        let core_type = match type_name {
            "creature" => Some(CoreType::Creature), // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
            "artifact" => Some(CoreType::Artifact), // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
            "enchantment" => Some(CoreType::Enchantment), // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
            "land" => Some(CoreType::Land), // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
            "planeswalker" => Some(CoreType::Planeswalker), // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
            _ => None,
        };
        if let Some(ct) = core_type {
            let mut def = StaticDefinition::continuous()
                .affected(TargetFilter::SelfRef)
                .modifications(vec![ContinuousModification::RemoveType { core_type: ct }])
                .description(text.to_string());
            if let Some(cond_tp) = condition_tp {
                let cond_text = cond_tp.original.trim().trim_end_matches('.');
                let condition = parse_static_condition(cond_text).unwrap_or_else(|| {
                    unparsed_gate_condition(cond_text, ConditionGatePolarity::Positive)
                });
                def = def.condition(condition);
            }
            return Some(def);
        }
    }

    // --- "[pronoun]'s a/an <types> with <P/T clause> [as long as <cond>]" ---
    // CR 613.1d + CR 613.1g: self-referential conditional animation static
    // (Animate Artifact). Dispatched after the `isn't a` type-removal block so
    // the condition-is-`isn't a creature` case (this card) reaches it.
    if let Some(def) = parse_pronoun_becomes_type_static(&tp, &text) {
        return Some(def);
    }

    // CR 205.2 + CR 613.1d + CR 613.4b: class-wide animation static for
    // "Each noncreature <T> ..." subjects (March of the Machines, Karn).
    // Opalescence ("Each other non-Aura enchantment ...") starts with
    // "Each other" and is handled by a different arm. The affirmative-type
    // token is artifact or enchantment; the dynamic-P/T tail is delegated
    // to the existing helper.
    if let Some(def) = parse_each_noncreature_subject_is_creature_with_pt_mv(&tp, &text) {
        return Some(def);
    }

    // CR 611.3 + CR 613.4b + CR 205.1b: compound-subject animation whose
    // subject is a heterogeneous union of negated-type legs ("each non-X Y
    // and non-Z W ... is a [P/T] [type] creature in addition to its other
    // types and has [keywords/granted ability]" — Bello, Bard of the
    // Brambles). Delegates the subject to the general target-phrase grammar
    // (see the function doc comment), so it does not need to precede any
    // sibling here — a single-subject line simply fails its 2+-leg `Or` guard
    // and falls through unchanged.
    if let Some(def) = parse_each_compound_subject_type_change(&tp, &text) {
        return Some(def);
    }

    // --- "~ can't be blocked [by filter] [as long as condition]" ---
    // CR 509.1b: Handles unconditional, conditional, and filter-based "can't be blocked".
    // "except by" patterns are handled separately by CantBeBlockedExceptBy.
    if nom_primitives::scan_contains(tp.lower, "can't be blocked")
        && !nom_primitives::scan_contains(tp.lower, "except by")
    {
        // Find text after "can't be blocked" and try to parse a condition or filter
        if let Some((_, blocked_rest)) =
            nom_primitives::scan_split_at_phrase(tp.lower, |i| tag("can't be blocked").parse(i))
        {
            let after_blocked = blocked_rest["can't be blocked".len()..]
                .trim()
                .trim_end_matches('.');

            // CR 509.1b: "can't be blocked by more than N creature(s)" — a
            // per-creature blocker MAXIMUM (Stalking Tiger). Must be tried before
            // the generic "by <filter>" branch below, which would otherwise read
            // "more than one creature" as a blocker quality filter.
            if let Ok((rest, _)) =
                tag::<_, _, OracleError<'_>>("by more than ").parse(after_blocked)
            {
                if let Ok((rest, max)) = nom_primitives::parse_number(rest) {
                    if let Ok((rest, _)) =
                        alt((tag::<_, _, OracleError<'_>>(" creatures"), tag(" creature")))
                            .parse(rest)
                    {
                        if rest.trim().is_empty() {
                            return Some(
                                StaticDefinition::new(StaticMode::CantBeBlockedByMoreThan { max })
                                    .affected(TargetFilter::SelfRef)
                                    .description(text.to_string()),
                            );
                        }
                    }
                }
            }

            // CR 509.1b: "can't be blocked by <filter>" — extract blocker restriction filter.
            if let Ok((by_rest, _)) = tag::<_, _, OracleError<'_>>("by ").parse(after_blocked) {
                // CR 105.4 + CR 608.2c (issue #327): Try the chosen-qualifier
                // parser first so "creatures of that color" / "creatures of
                // the chosen color" produces a filter with
                // `FilterProp::IsChosenColor`. Falls back to `parse_type_phrase_folding`
                // for non-anaphor filter shapes.
                let by_rest_tp = TextPair::new(by_rest, by_rest);
                // CR 509.1b + CR 608.2c (issue #10364): fold the filter's union
                // legs - a leg's own trailing suffix ("creatures with power 2 or
                // less and/or Walls") closes the leg before the leg grammar's
                // early union loop can see the separator.
                let phrase = match parse_chosen_qualifier_subject(&by_rest_tp) {
                    Some(chosen) => BlockFilterPhrase::from_whole_phrase_filter(chosen),
                    None => parse_block_filter_phrase(by_rest),
                };
                // Coverage honesty, and it MUST be a `return`, not a skipped arm:
                // this block ends in a blanket `CantBeBlocked` fallback below, so
                // falling through on a half-read filter would publish total
                // unblockability - wider than print, not narrower.
                if matches!(phrase, BlockFilterPhrase::DroppedDisjunct) {
                    return None;
                }
                if let BlockFilterPhrase::Filter {
                    filter,
                    tail: remainder,
                } = phrase
                {
                    let mut def = StaticDefinition::new(StaticMode::CantBeBlockedBy { filter })
                        .affected(TargetFilter::SelfRef)
                        .description(text.to_string());
                    // Check for trailing condition after the filter (e.g., "as long as...")
                    let trailing = remainder.trim().trim_end_matches('.');
                    if !trailing.is_empty() {
                        if let Some(condition) = nom_condition::parse_condition(trailing)
                            .ok()
                            .and_then(|(r, c)| r.trim().is_empty().then_some(c))
                        {
                            def.condition = Some(condition);
                        }
                    }
                    return Some(def);
                }
            }

            // CR 509.1b + CR 604.1 + CR 611.3a: an evasion restriction's trailing
            // gate is the SAME grammar as the attack/block restrictions' ("can't
            // attack" / "can't block", below) — "unless <cond>" / "as long as
            // <cond>" / "if <cond>". CR 509.1b is the rule that governs it: it
            // names evasion abilities explicitly ("A restriction may be created by
            // an evasion ability (a static ability an attacking creature has that
            // restricts what can block it)"). The check happens when blockers are
            // declared; CR 509.1b adds that an attacking creature gaining or losing
            // an evasion ability AFTER a legal block has been declared does not
            // affect that block.
            //
            // This branch is the FALLBACK in a two-authority series:
            // `parse_subject_rule_static` (dispatch.rs, above → evasion.rs's
            // `cant_be_blocked_mode`) classifies the same grammar first, and
            // control only arrives here when that declines — either because the
            // subject did not parse (a flavor-word prefix) or because the gate did
            // not type under `nom_condition::parse_condition`. Route the fallback
            // through the shared trio rather than calling `parse_condition` a
            // second time, so the branch that catches what the cheap authority
            // drops inherits (a) every arm `parse_static_condition` adds over
            // `parse_inner_condition`, (b) the affected-scoped source-anaphor
            // binding, and (c) the ONE `unless` polarity rule
            // (`nom_condition::parse_unless_condition`). Calling `parse_condition`
            // here previously dropped the `unless` negation on failure, leaving a
            // bare `Unrecognized` that evaluates TRUE — making the restriction
            // unconditional (CR 604.1: a static is "simply true", and an `unless`
            // static is simply true precisely when its condition is FALSE).
            // Graxiplon was permanently unblockable.
            let self_ref = TargetFilter::SelfRef;
            let gate_affected = Some(&self_ref);
            let condition = parse_unless_static_condition(&tp, gate_affected)
                .or_else(|| parse_as_long_as_static_condition(&tp, gate_affected))
                .or_else(|| parse_if_static_condition(&tp, gate_affected))
                .or_else(|| {
                    // The trio all declined. A non-empty tail is an honest gap and
                    // must keep its `Unrecognized` marker; an EMPTY tail means the
                    // line is a bare "<subject> can't be blocked." that reached
                    // this fallback only because its subject did not parse upstream
                    // (a flavor-word prefix: Canoptek Wraith's "Wraith Form — ",
                    // Ghost, Spectral Saboteur's "Intangibility — ", Wraith,
                    // Vicious Vigilante's "Fear Gas — "). Those rows have NO gate,
                    // so emitting `Unrecognized{""}` would invent a condition — and
                    // under the layer system's fail-open arm it would read as an
                    // always-true gate on a restriction that is unconditional by
                    // print. Keep `None`.
                    (!after_blocked.is_empty()).then(|| StaticCondition::Unrecognized {
                        text: after_blocked.to_string(),
                    })
                });
            let mut def = StaticDefinition::new(StaticMode::CantBeBlocked)
                .affected(TargetFilter::SelfRef)
                .description(text.to_string());
            if let Some(c) = condition {
                // CR 509.1b + CR 118.12a: this fallback reaches the SAME
                // `CantBeBlocked` mode as the evasion route above, so it must
                // clear the same enforcement-point bar. `parse_unless_static_
                // condition` passes an `UnlessPay` leaf through RAW, and no
                // payment is ever offered at block declaration against an evasion
                // static (CR 509.1c's tax is offered only for `CantAttack` /
                // `CantBlock` / `CantAttackOrBlock`; see
                // `combat::combat_tax_mode_matches`). Assigning `def.condition`
                // directly here would report such a gate as fully supported while
                // no player can satisfy it, so route it through the single
                // acceptance authority like every other gated site.
                attach_gated_condition(&mut def, c, after_blocked);
            }
            return Some(def);
        }
    }

    // --- "Creatures can't attack [you | you or planeswalkers you control] unless
    //     their controller pays {N} [for each of those creatures]" ---
    // CR 508.1d + CR 508.1h + CR 118.12a: Attack-tax static family
    // (Ghostly Prison, Propaganda, Sphere of Safety, Windborn Muse, Archangel of
    // Tithes, Baird, etc.). Produces a typed UnlessPay condition with
    // per-affected-creature scaling, so the runtime can aggregate across every
    // declared attacker covered by the filter.
    //
    // Also covers the block side ("Creatures can't block unless...") via a
    // shared combinator, and the "Enchanted creature can't attack unless its
    // controller pays {N}" aura variant (Brainwash) via `~ can't attack`
    // below — the aura variant already yields `TargetFilter::SelfRef` and
    // `StaticMode::CantAttack`, so only the unless-scaling needs to flow
    // through.
    if let Some(def) = parse_combat_tax_static(&tp, &text) {
        return Some(def);
    }

    // CR 109.5 + CR 509.1b: "your opponents can't block with ..." restricts
    // the opposing players' blockers, not the source or a class of attackers.
    // Once recognized, never let an incomplete filter fall through to SelfRef.
    if let Some((ProhibitionScope::Opponents, predicate)) =
        strip_casting_prohibition_subject(tp.lower)
    {
        if let Some(rest) = nom_tag_lower(predicate, predicate, "can't block with ") {
            let suffix = nom_tag_lower(rest, rest, "creatures ")?;
            // CR 202.3: test the prospective blocker's mana value.
            let (prop, consumed) = parse_mana_value_suffix(suffix, &mut ParseContext::default())?;
            let FilterProp::ManaValueParity {
                parity: ParitySource::Fixed(_),
            } = prop
            else {
                return None;
            };
            all_consuming(opt(tag::<_, _, OracleError<'_>>(".")))
                .parse(suffix[consumed..].trim())
                .ok()?;
            return Some(lower_rule_static(
                RuleStaticPredicate::CantBlock,
                None,
                TargetFilter::Typed(
                    TypedFilter::creature()
                        .controller(ControllerRef::Opponent)
                        .properties(vec![prop]),
                ),
                &text,
            ));
        }
    }

    if let Some(def) = parse_subject_combat_rule_static(&text) {
        return Some(def);
    }

    // CR 702.122a / 702.171a / 702.184c: crew/saddle/station power-contribution
    // modifier (Reckoner Bankbuster, Giant Ox, Stoic Star-Captain).
    if let Some(def) = parse_crew_contribution_static(&text) {
        return Some(def);
    }

    if let Some(def) = parse_power_threshold_block_restriction(&text) {
        return Some(def);
    }

    // CR 506.5 + CR 508.1c: "~ can only attack alone" — CombatAlone(Attack, MustBeSole).
    // The creature may attack only if it is the sole attacker (Master of Cruelties).
    // Must precede the generic "can't attack" arm to avoid mis-dispatch.
    if let Some((_, _, rest)) = nom_primitives::scan_preceded(tp.lower, |i: &str| {
        let (i, _) = tag::<_, _, OracleError<'_>>("can only attack alone").parse(i)?;
        let (i, _) = opt(tag::<_, _, OracleError<'_>>(".")).parse(i)?;
        Ok((i, ()))
    }) {
        if rest.trim().is_empty() {
            return Some(
                StaticDefinition::new(StaticMode::CombatAlone {
                    action: CombatAloneAction::Attack,
                    requirement: CombatAloneRequirement::MustBeSole,
                })
                .affected(TargetFilter::SelfRef)
                .description(text.to_string()),
            );
        }
    }

    // CR 506.5 + CR 508.1a + CR 509.1b: "~ can't attack alone" / "~ can't
    // block alone" / "~ can't attack or block alone".
    // Must precede the generic "can't block" / "can't attack" arms below, which
    // would otherwise swallow these as a blanket CantBlock / CantAttack. The
    // compound "attack or block alone" emits the attack half here so the
    // single-return path is non-None; `parse_static_line_multi` emits both halves.
    if let Some((_, restriction, rest)) =
        nom_primitives::scan_preceded(tp.lower, parse_alone_combat_restriction)
    {
        if rest.trim().is_empty() {
            let action = match restriction {
                AloneCombatRestriction::Attack | AloneCombatRestriction::AttackOrBlock => {
                    CombatAloneAction::Attack
                }
                AloneCombatRestriction::Block => CombatAloneAction::Block,
            };
            return Some(
                StaticDefinition::new(StaticMode::CombatAlone {
                    action,
                    requirement: CombatAloneRequirement::NeedsCompanion,
                })
                .affected(TargetFilter::SelfRef)
                .description(text.to_string()),
            );
        }
    }

    // --- "~ can't block" ---
    if nom_primitives::scan_contains(tp.lower, "can't block")
        && !nom_primitives::scan_contains(tp.lower, "can't be blocked")
    {
        // CR 509.1b: the symmetric conjunction "<subject> can't block or be
        // blocked by <object>" is TWO opposite-direction restrictions sharing one
        // printed object; a single `StaticDefinition` cannot carry both. It is
        // owned by `parse_symmetric_block_conjunction_static` on the multi-static
        // path (`shared.rs`). Decline here — on the PHRASE alone, via the shared
        // marker, so an object that grammar cannot yet express ALSO declines —
        // rather than lowering the inverse blanket restriction, which both invents
        // a restriction the card lacks and drops the one it has. Mirrors the
        // subject-scoped defer in the "can't attack" arm below.
        //
        // This guard covers only the lines that REACH this arm. The other
        // single-return production that consumes a bare `can't block` as its own
        // predicate — `parse_subject_combat_rule_static`, dispatched above at the
        // combat-rule family — carries its own positional copy of this decline,
        // because its trailing-`unless` fallback accepts a failed object parse and
        // would emit the inverse restriction before ever reaching here (#7454
        // round 2). Both guards are load-bearing; see the marker's doc comment for
        // why this one may scan the whole line and that one may not.
        if nom_primitives::scan_preceded(tp.lower, parse_cant_block_or_be_blocked_by_marker)
            .is_some()
        {
            return None;
        }
        let mut def = StaticDefinition::new(StaticMode::CantBlock)
            .affected(TargetFilter::SelfRef)
            .description(text.to_string());
        if let Some(host) = gated_attached_cant_block_subject(&tp) {
            def.affected = Some(host);
        }
        // CR 509.1b + CR 611.3a: a trailing "unless [cost]", "as long as
        // [board-state]", or "if [board-state]" clause scopes the restriction;
        // attach whichever is present. "as long as" is tried before "if" to match
        // `split_trailing_gate_condition`'s precedence. (CR 509.1b is the block
        // *restriction* rule — "a creature can't block" — not 509.1c, which is
        // block *requirements*.) Whichever branch produced the condition, an
        // unenforceable one is deferred to the inert gap marker
        // (`static_helpers::unenforceable_gate_marker`), so the restriction is
        // never switched on by a gate the engine cannot evaluate.
        if let Some(condition) = parse_trailing_gate_condition(&tp, def.affected.as_ref()) {
            attach_gated_condition(&mut def, condition, tp.original);
        }
        return Some(def);
    }

    // --- "~ can't attack" ---
    if nom_primitives::scan_contains(tp.lower, "can't attack") {
        // A leading-if restriction is owned by the typed per-player prohibition
        // parser above. If that parser declines an unsupported gate or tail,
        // fail closed here instead of turning the line into unconditional
        // `CantAttack(SelfRef)`; ordinary unconditional attack restrictions
        // still use the generic fallback below.
        if split_leading_if_gate(&tp).0.is_some() {
            return None;
        }
        // CR 508.1d: Subject-led lines ("Each creature ... can't attack you") must not
        // collapse to SelfRef — `parse_subject_combat_rule_static` handles them above.
        if let Some((subject_lower, _, rest)) =
            nom_primitives::scan_preceded(tp.lower, parse_cant_attack_rule_static_predicate_nom)
        {
            let rest = match opt(tag::<_, _, OracleError<'_>>(".")).parse(rest) {
                Ok((r, _)) => r,
                Err(_) => rest,
            };
            // Only defer when the line is a fully consumed scoped cant-attack
            // (Eriette). Trailing "unless"/"if" clauses must still use SelfRef.
            if rest.trim().is_empty() {
                let subject = tp.original[..subject_lower.len()].trim();
                let subject_lower = subject.to_lowercase();
                if !subject.is_empty()
                    && subject_lower != "~"
                    && subject_lower != "it"
                    && subject_lower != "this"
                    && !SELF_REF_PARSE_ONLY_PHRASES.contains(&subject_lower.as_str())
                {
                    return None;
                }
            }
        }
        let mode = if nom_primitives::scan_contains(tp.lower, "can't attack or block") {
            StaticMode::CantAttackOrBlock
        } else {
            StaticMode::CantAttack
        };
        let mut def = StaticDefinition::new(mode)
            .affected(TargetFilter::SelfRef)
            .description(text.to_string());
        // CR 508.1 + CR 611.3a: a trailing "unless [cost]", "as long as
        // [board-state]", or "if [board-state]" clause scopes the restriction;
        // attach whichever is present. "as long as" is tried before "if" to match
        // `split_trailing_gate_condition`'s precedence (Seer of the Bright Side:
        // "... can't attack or block as long as it has a stun counter on it.").
        if let Some(condition) = parse_trailing_gate_condition(&tp, def.affected.as_ref()) {
            attach_gated_condition(&mut def, condition, tp.original);
        }
        return Some(def);
    }

    // --- "Activated abilities of <type-list> [your opponents control|you control] can't be activated" ---
    // CR 602.5 + CR 603.2a: Global filter-scoped activation prohibition — Clarion Conqueror,
    // Karn the Great Creator. Opponent-ness rides on the TargetFilter's `ControllerRef`,
    // NOT on the activator scope (`who = AllPlayers`) — per CR 602.5, the prohibition is
    // on the ability itself, not a specific activator.
    if let Some(def) = parse_filter_scoped_cant_be_activated(&tp, &text) {
        return Some(def);
    }

    // --- "<subject> can't activate <type>s' loyalty abilities" ---
    // CR 602.5 + CR 606.2: The Immortal Sun — subject-first loyalty-activation
    // prohibition. Distinct prefix from the "activated abilities of <filter>"
    // form above; narrows to loyalty abilities via `kind = Some(Loyalty)`.
    if let Some(def) = parse_subject_cant_activate_loyalty(&tp, &text) {
        return Some(def);
    }

    // --- "~ can be attached only to {filter}" ---
    // CR 301.5 + CR 303.4 + CR 701.3a: Positive attachment restriction on an
    // Aura/Equipment — the source can only attach to a host matching the parsed
    // `TargetFilter` (O-Naginata, Gate Smasher, Konda's Banner). Enforced in
    // game/effects/attach.rs::attachment_illegality.
    if let Some(def) = parse_attach_only_restriction(&tp, &text) {
        return Some(def);
    }

    // --- "Spells and abilities <scope> can't cause their controller to search their library" ---
    // CR 701.23 + CR 101.2: Ashiok, Dream Render's first static. Subject-scoped
    // prohibition — the "can't" effect takes precedence over any effect directing
    // a search — where `cause` identifies whose spells/abilities are muzzled.
    if let Some(def) = parse_cant_search_library(&tp, &text) {
        return Some(def);
    }

    // CR 724.1a + CR 724.5: search-scoped player control is a non-layer static;
    // its runtime consumer snapshots the newest applicable authority when the
    // search begins.
    if let Some(def) = parse_control_players_during_own_library_search(&tp, &text) {
        return Some(def);
    }

    // --- "If an opponent/a player would search a library, that player searches the top N cards ... instead" ---
    // CR 701.23f + CR 614.1a: Aven Mindcensor class. Replaces a SEARCHER-scoped
    // library search with a top-N search. `who` scopes which searcher is
    // restricted; `count` is the visible portion. Runtime enforcement is in
    // game/effects/search_library.rs::library_search_top_limit.
    if let Some(def) = parse_restrict_search_to_top(&tp, &text) {
        return Some(def);
    }

    // --- "Triggered abilities <scope> can't cause you to sacrifice or exile <affected>" ---
    // CR 603.2 + CR 101.2: The Master, Multiplied class. Subject-scoped prohibition
    // — the "can't" effect takes precedence over the triggered ability directing the
    // action — where `cause` identifies whose triggered abilities are muzzled and
    // `affected` identifies the protected objects.
    if let Some(def) = parse_cant_cause_sacrifice_or_exile(&tp, &text) {
        return Some(def);
    }

    // --- "Spells and abilities <scope> can't cause you to <action list>" ---
    // CR 701.9a + CR 701.21a + CR 609.3: Sigarda, Host of Herons / Tajuru
    // Preserver (sacrifice permanents) / Tamiyo, Collector of Tales (discard
    // cards or sacrifice permanents) class. Player-level protection — unlike
    // the triggered-only, object-filtered form above, this covers ANY spell
    // or ability and is not filtered by which permanent/card is affected.
    if let Some(def) = parse_cant_cause_forced_action(&tp, &text) {
        return Some(def);
    }

    // --- "Creatures entering [the battlefield] [and dying] don't cause abilities to trigger" ---
    // CR 603.2g + CR 603.6a + CR 700.4: Torpor Orb (ETB only), Hushbringer (ETB + Dies).
    if let Some(def) = parse_suppress_triggers(&tp, &text) {
        return Some(def);
    }

    // --- "its activated abilities can't be activated" / "activated abilities can't be activated" ---
    // CR 602.5 + CR 603.2a: Prevents activated abilities of the affected permanent from
    // being activated. The self-reference case: `who = AllPlayers, source_filter = SelfRef`.
    // Global filter-scoped variants (Clarion/Karn) are handled by parse_filter_scoped_cant_be_activated
    // which runs earlier via the "activated abilities of " prefix dispatch.
    if super::shared::contains_activated_abilities_cant_be_activated(tp.lower) {
        let exemption = parse_cant_be_activated_exemption_in_text(tp.lower);
        // CR 303.4b: "enchanted creature's activated abilities …" binds to the
        // host, not to the Aura that prints it.
        // A possessive subject the shared grammar cannot type declines the line
        // rather than silencing the source instead.
        let subject = match possessive_subject_filter(&tp) {
            None => TargetFilter::SelfRef,
            Some(typed) => typed?,
        };
        let mut def = StaticDefinition::new(StaticMode::CantBeActivated {
            who: ProhibitionScope::AllPlayers,
            source_filter: subject.clone(),
            exemption,
            // CR 606.2: this form blocks any activated ability.
            kind: None,
        })
        .affected(subject)
        .description(text.to_string());
        if let Some(condition) = parse_unless_static_condition(&tp, def.affected.as_ref()) {
            // CR 602.5 + CR 118.12a: the prohibition is enforced when a player
            // "can't begin to activate an ability that's prohibited from being
            // activated" — a legality check at activation, which runs no
            // CR 118.12a payment round-trip. So an `UnlessPay` gate here is
            // deferred rather than accepted (see `attach_gated_condition`).
            attach_gated_condition(&mut def, condition, tp.original);
        }
        return Some(def);
    }

    // --- "this spell can't be copied" ---
    // CR 707.10: Self-referential uncopyability, attached to the spell's
    // GameObject at cast time via the static pipeline. Runtime enforcement
    // lives in effects/copy_spell.rs. "this spell" is in SELF_REF_PARSE_ONLY_PHRASES
    // (not normalized to `~`), so match it literally.
    if nom_primitives::scan_contains(tp.lower, "can't be copied") {
        return Some(
            StaticDefinition::new(StaticMode::CantBeCopied)
                .affected(TargetFilter::SelfRef)
                .description(text.to_string()),
        );
    }

    // --- "can't be countered" ---
    // CR 101.2: "Can't" effects override "can" effects.
    if nom_primitives::scan_contains(tp.lower, "can't be countered") {
        if has_unconsumed_conditional(tp.lower) {
            tracing::warn!(
                text = text,
                "Unconsumed conditional in 'can't be countered' catch-all — parser may need extension"
            );
        } else {
            // CR 101.2 + CR 604.1: a leading "if <cond>," gates the whole static
            // (Dragonlord's Prerogative, Banefire). A typed condition is attached
            // through the single gate authority. A condition the static grammar
            // does not type, or a line with text beyond "<subject> can't be
            // countered" (Banefire's "and the damage can't be prevented"), keeps the
            // static but gates it on the always-inert, coverage-visible marker, so
            // the card reads as an unsupported gap instead of an unconditional
            // "can't be countered".
            let (gate_text, body) = split_leading_if_gate(&tp);
            let mut def = StaticDefinition::new(StaticMode::CantBeCountered)
                .affected(parse_cant_be_countered_subject(&body))
                .description(text.to_string());
            if let Some(gate_text) = gate_text {
                match parse_static_condition(gate_text)
                    .filter(|_| is_bare_cant_be_countered_clause(body.lower))
                {
                    Some(condition) => attach_gated_condition(&mut def, condition, gate_text),
                    None => def.condition = Some(unenforceable_gate_marker(gate_text)),
                }
            }
            return Some(def);
        }
    }

    // --- "<subject> can't be the target" or "<subject> can't be targeted" ---
    // CR 109.2a + CR 115.1: the prohibition binds the subject it names, not the
    // source: `affected` is the parsed subject (`~` / "this creature" -> SelfRef,
    // "creatures you control" -> its typed filter). A subject no existing
    // building block types (Tomik's two-zone "lands on the battlefield and land
    // cards in graveyards") makes the line an explicit, inert coverage gap rather
    // than a prohibition stamped on the source.
    if nom_primitives::scan_contains(tp.lower, "be the target")
        || nom_primitives::scan_contains(tp.lower, "be targeted")
    {
        let subject = cant_be_targeted_subject(&tp);
        // CR 115.1: a source-kind / source-quality qualifier ("of spells", "of black
        // or red spells your opponents control") is not expressible by
        // `CantBeTargeted { who }`; fail closed rather than emit a blanket mode.
        if crate::parser::oracle_keyword::is_source_qualified_cant_be_targeted(tp.lower) {
            return Some(cant_be_targeted_gap(subject, &text));
        }
        // CR 702.18a / CR 702.11b / CR 109.5: Descriptive targeting prohibition.
        if let Some(scope) = crate::parser::oracle_keyword::classify_cant_be_targeted(tp.lower) {
            let Some(affected) = subject else {
                return Some(cant_be_targeted_gap(None, &text));
            };
            let who = match scope {
                crate::parser::oracle_keyword::CantBeTargetedScope::OpponentsOnly => {
                    crate::types::statics::ProhibitionScope::Opponents
                }
                crate::parser::oracle_keyword::CantBeTargetedScope::AnyPlayer => {
                    crate::types::statics::ProhibitionScope::AllPlayers
                }
            };
            return Some(
                StaticDefinition::new(StaticMode::CantBeTargeted { who })
                    .affected(affected)
                    .description(text.to_string()),
            );
        }
    }

    // --- "~ can't be sacrificed" (CR 701.21) ---
    // Self-referential prohibition on sacrifice. Runtime enforcement lives in
    // `game::sacrifice` via `object_has_static_other(state, id, "CantBeSacrificed")`.
    if nom_primitives::scan_contains(tp.lower, "can't be sacrificed") {
        return Some(
            StaticDefinition::new(StaticMode::Other("CantBeSacrificed".to_string()))
                .affected(TargetFilter::SelfRef)
                .description(text.to_string()),
        );
    }

    // --- "~ can't be equipped or enchanted" (CR 701.3 + CR 702.5 + CR 702.6) ---
    // Compound attach prohibition. MUST be scanned BEFORE the solo "can't be enchanted"
    // and "can't be equipped" blocks below, otherwise the compound phrase falls through
    // and only a single definition is emitted here (losing one half of the prohibition).
    // The full two-definition form is produced by `parse_static_line_multi` so callers
    // that iterate all statics on a line get both. Here we return the first mode so
    // `parse_static_line` has a non-None answer for the self-ref case.
    if nom_primitives::scan_contains(tp.lower, "can't be equipped or enchanted") {
        return Some(
            StaticDefinition::new(StaticMode::Other("CantBeEquipped".to_string()))
                .affected(TargetFilter::SelfRef)
                .description(text.to_string()),
        );
    }

    // --- "~ can't be enchanted [by other auras]" (CR 702.5) ---
    if nom_primitives::scan_contains(tp.lower, "can't be enchanted") {
        return Some(
            StaticDefinition::new(StaticMode::Other("CantBeEnchanted".to_string()))
                .affected(TargetFilter::SelfRef)
                .description(text.to_string()),
        );
    }

    // --- "~ can't be equipped" (CR 702.6) ---
    if nom_primitives::scan_contains(tp.lower, "can't be equipped") {
        return Some(
            StaticDefinition::new(StaticMode::Other("CantBeEquipped".to_string()))
                .affected(TargetFilter::SelfRef)
                .description(text.to_string()),
        );
    }

    // --- "~ can't transform" (CR 701.27) ---
    // Self-referential transform prohibition (e.g., Immerwolf for non-Human Werewolves).
    // Runtime enforcement lives in `game::transform` via
    // `object_has_static_other(state, id, "CantTransform")`.
    if nom_primitives::scan_contains(tp.lower, "can't transform") {
        return Some(
            StaticDefinition::new(StaticMode::Other("CantTransform".to_string()))
                .affected(TargetFilter::SelfRef)
                .description(text.to_string()),
        );
    }

    // --- CR 604.3: "[type] cards in [zones] can't enter the battlefield" ---
    // e.g., Grafdigger's Cage: "Creature cards in graveyards and libraries can't enter the battlefield."
    if nom_primitives::scan_contains(tp.lower, "can't enter the battlefield") {
        let affected = parse_cant_enter_battlefield_subject(&tp);
        return Some(
            StaticDefinition::new(StaticMode::CantEnterBattlefieldFrom)
                .affected(affected)
                .description(text.to_string()),
        );
    }

    // --- CR 101.2 + CR 604.1: Per-turn casting limits ---
    // e.g., Rule of Law: "Each player can't cast more than one spell each turn."
    // e.g., Deafening Silence: "Each player can't cast more than one noncreature spell each turn."
    // e.g., Fires of Invention: "You can cast no more than two spells each turn."
    // Must be checked before CantCastDuring/CantCastFrom to avoid false matches.
    if let Some(def) = parse_per_turn_cast_limit(tp.lower, &text) {
        return Some(def);
    }

    // --- CR 117.1a + CR 604.1: "[subject] can cast spells only during {your | their own} turn(s)" ---
    // E.g., Fires of Invention: "You can cast spells only during your turn." → SourceRelative
    // E.g., Dosan, the Falling Leaf: "Players can cast spells only during their own turns." → PerAffected
    //
    // Must be checked AFTER PerTurnCastLimit (which handles "no more than N" in compound
    // clauses) and BEFORE the generic CantCastDuring block (which matches "can't cast
    // spells during"). Guard: exclude compound lines containing "each turn" — those are
    // split at the oracle.rs level so CantCastDuring and PerTurnCastLimit emit independently.
    if nom_primitives::scan_contains(tp.lower, "can cast spells only during")
        && !nom_primitives::scan_contains(tp.lower, "each turn")
    {
        // Subject → scope, via the shared building block.
        let (who, after_subject) = strip_casting_prohibition_subject(tp.lower)
            .unwrap_or((ProhibitionScope::Controller, tp.lower));
        // Predicate must be exactly "can cast spells " + parse_when_clause.
        fn parse_predicate(i: &str) -> OracleResult<'_, WhenKind> {
            let (i, _) = tag::<_, _, OracleError<'_>>("can cast spells ").parse(i)?;
            let (i, kind) = parse_when_clause(i)?;
            Ok((i, kind))
        }
        if let Ok((rest, kind)) = parse_predicate(after_subject) {
            if rest.trim().is_empty() {
                return Some(
                    StaticDefinition::new(StaticMode::CantCastDuring {
                        who,
                        when: when_kind_to_condition(kind),
                    })
                    .description(text.to_string()),
                );
            }
        }
    }

    // CR 117.1: "can cast spells only any time they could cast a sorcery"
    // E.g., Teferi, Time Raveler; Teferi, Mage of Zhalfir.
    if nom_primitives::scan_contains(
        tp.lower,
        "can cast spells only any time they could cast a sorcery",
    ) {
        let who = strip_casting_prohibition_subject(tp.lower)
            .map(|(scope, _)| scope)
            .unwrap_or(ProhibitionScope::Opponents);
        return Some(
            StaticDefinition::new(StaticMode::CantCastDuring {
                who,
                when: CastingProhibitionCondition::NotSorcerySpeed,
            })
            .description(text.to_string()),
        );
    }

    // --- CR 101.2: Temporal-prefix casting prohibitions ---
    // Cast-only fallback ("During [time], [subject] can't cast [type] spells.").
    // Compound cast+activate lines are handled by `parse_static_line_multi_dispatch`
    // and declined here so single-return `parse_static_line` never drops the
    // activation half.
    if let Some(def) = parse_temporal_prefix_cant_cast(&tp, &text) {
        return Some(def);
    }

    // --- CR 101.2: Turn/phase-scoped casting prohibitions ---
    // e.g., Teferi, Time Raveler: "Your opponents can't cast spells during your turn."
    // e.g., "Players can't cast spells during combat."
    // Must be checked before CantCastFrom to avoid false matches on "can't cast spells".
    if nom_primitives::scan_contains(tp.lower, "can't cast spells during") {
        let who = strip_casting_prohibition_subject(tp.lower)
            .map(|(scope, _)| scope)
            .unwrap_or(ProhibitionScope::AllPlayers);
        let when = if nom_primitives::scan_contains(tp.lower, "during your turn") {
            CastingProhibitionCondition::DuringYourTurn
        } else if nom_primitives::scan_contains(tp.lower, "during combat") {
            CastingProhibitionCondition::DuringCombat
        } else {
            // Fallback: treat unknown conditions as combat-scoped
            CastingProhibitionCondition::DuringCombat
        };
        return Some(
            StaticDefinition::new(StaticMode::CantCastDuring { who, when })
                .description(text.to_string()),
        );
    }

    // --- CR 601.3 + CR 101.2 + CR 109.5: "[subject] can't cast spells from [zones]" ---
    // Two phrasings collapse here, discriminated by the zone clause:
    // - Explicit list (Grafdigger's Cage): "Players can't cast spells from
    //   graveyards or libraries." → prohibited = the listed zones.
    // - Inverse "anywhere other than" (Drannith Magistrate): "Your opponents
    //   can't cast spells from anywhere other than their hands." → prohibited =
    //   every cast-capable zone except the named allowed zone.
    // The subject prefix rides the `who` scope axis via the shared building block.
    if nom_primitives::scan_contains(tp.lower, "can't cast spells from") {
        let who = strip_casting_prohibition_subject(tp.lower)
            .map(|(scope, _)| scope)
            .unwrap_or(ProhibitionScope::AllPlayers);
        // CR 601.2a: Prefer the "anywhere other than" complement; fall back to the
        // explicit zone list. An empty list (no recognized zone) yields no static —
        // returning `TargetFilter::Any` here would over-block every zone.
        let zones = parse_cast_from_anywhere_other_than_tp(&tp)
            .unwrap_or_else(|| parse_zone_names_from_tp(&tp));
        if !zones.is_empty() {
            let affected = TargetFilter::Typed(TypedFilter {
                properties: vec![FilterProp::InAnyZone { zones }],
                ..TypedFilter::default()
            });
            return Some(
                StaticDefinition::new(StaticMode::CantCastFrom { who })
                    .affected(affected)
                    .description(text.to_string()),
            );
        }
    }

    // --- CR 101.2: Blanket casting prohibition ("can't cast [type] spells") ---
    // e.g., Steel Golem: "You can't cast creature spells."
    // e.g., Hymn of the Wilds: "You can't cast instant or sorcery spells."
    // Excludes lines handled by PerTurnCastLimit ("can't cast more than"),
    // CantCastDuring ("can't cast spells during"), and CantCastFrom ("can't cast spells from").
    if let Some(def) = parse_cant_cast_type_spells(tp.lower, &text, &raw_lower) {
        return Some(def);
    }

    // --- CR 101.2: Per-turn draw limit ("can't draw more than N card(s) each turn") ---
    // e.g., Spirit of the Labyrinth: "Each player can't draw more than one card each turn."
    // e.g., Narset, Parter of Veils: "Each opponent can't draw more than one card each turn."
    if let Some(def) = parse_per_turn_draw_limit(tp.lower, &text) {
        return Some(def);
    }

    // --- CR 101.2 / CR 121.3: Blanket draw prohibition ("can't draw cards") ---
    // e.g., Omen Machine: "Players can't draw cards."
    // e.g., Maralen of the Mornsong: "Players can't draw cards."
    if let Some(def) = parse_cant_draw_cards(tp.lower, &text) {
        return Some(def);
    }

    // --- CR 121.1 / CR 613.11: Draw-source redirection ("draw cards from the
    // bottom of your library rather than the top") — River Song, "Meet in
    // Reverse". ---
    if let Some(def) = parse_draw_from_bottom(tp.lower, &text) {
        return Some(def);
    }

    // --- "~ doesn't untap during your untap step [as long as / if condition]" ---
    // CR 502.3: Effects can keep permanents from untapping during the untap step.
    if nom_primitives::scan_contains(tp.lower, "doesn't untap during")
        || nom_primitives::scan_contains(tp.lower, "doesn\u{2019}t untap during")
    {
        // Check for trailing condition after the untap-step phrase
        let condition = extract_cant_untap_condition(tp.lower);
        let mut def = StaticDefinition::new(StaticMode::CantUntap)
            .affected(TargetFilter::SelfRef)
            .description(text.to_string());
        if let Some(cond) = condition {
            def.condition = Some(cond);
        }
        return Some(def);
    }

    // --- "You may look at the top card of your library any time." ---
    if nom_tag_tp(&tp, "you may look at the top card of your library").is_some() {
        return Some(
            StaticDefinition::new(StaticMode::MayLookAtTopOfLibrary {
                library: crate::types::ability::ControllerRef::You,
            })
            .affected(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::You),
            ))
            .description(text.to_string()),
        );
    }

    // CR 708.5: "You may look at face-down creatures [you don't control | your
    // opponents control] any time." (Found Footage). The default rule lets you
    // look only at face-down permanents you control; this static lifts that for
    // the permanents named by the subject phrase. The affected filter (carrying
    // FilterProp::FaceDown plus the controller scope) is parsed via
    // `parse_target` so the same handler covers both scope wordings.
    if let Some(def) = parse_may_look_at_face_down_static(&tp) {
        return Some(def);
    }

    // CR 116.2b + CR 708.7: "Permanents your opponents control can't be turned
    // face up during your turn." (Karlov Watchdog) — turn-face-up prohibition.
    if let Some(def) = parse_cant_be_turned_face_up_static(&tp) {
        return Some(def);
    }

    // CR 122.1d + CR 101.2: "<Counter> counters can't be removed from <subject>."
    // (Fear of Sleep Paralysis) — counter-removal prohibition.
    if let Some(def) = parse_counters_cant_be_removed_static(&tp, &text) {
        return Some(def);
    }

    // NOTE: "enters with N counters" patterns are now handled by oracle_replacement.rs
    // as proper Moved replacement effects (paralleling the "enters tapped" pattern).

    // --- CR 702.142b: "[Filter] can boast N times ... rather than once" ---
    // Birgi, God of Storytelling: modifies per-turn activation limit for boast abilities.
    if let Some((new_limit, _)) = nom_on_lower(tp.original, tp.lower, |i| {
        let (i, _) = take_until("can boast ").parse(i)?;
        let (i, _) = tag("can boast ").parse(i)?;
        // "twice" / "thrice" are multiplicative adverbs; "[N] times" is cardinal.
        let (i, n) = alt((
            value(2u32, tag("twice")),
            value(3u32, tag("thrice")),
            terminated(nom_primitives::parse_number, tag(" times")),
        ))
        .parse(i)?;
        let (i, _) = take_until("rather than once").parse(i)?;
        let (i, _) = tag("rather than once").parse(i)?;
        Ok((i, n as u8))
    }) {
        // Parse the affected filter from the beginning of the text (before "can boast")
        let (affected, _) = parse_type_phrase_folding(tp.original);
        return Some(
            StaticDefinition::new(StaticMode::ModifyActivationLimit {
                keyword: "boast".to_string(),
                new_limit,
            })
            .affected(affected)
            .description(text.to_string()),
        );
    }

    // --- "{Ability} abilities you activate cost {N} less to activate" ---
    // CR 601.2f: Ability-type-specific cost reduction (e.g., Silver-Fur Master, Fluctuator).
    if nom_primitives::scan_contains(tp.lower, "abilities you activate")
        && nom_primitives::scan_contains(tp.lower, "less to activate")
    {
        // Extract keyword name and amount via nom combinators
        if let Some(((keyword, source, targets, amount), remainder)) =
            nom_on_lower(tp.original, tp.lower, |i| {
                let (i, kw) = terminated(
                    nom::bytes::complete::take_until(" abilities you activate"),
                    tag(" abilities you activate"),
                )
                .parse(i)?;
                let (i, target_text) = take_until(" cost ").parse(i)?;
                let (_, (source, targets)) =
                    split_ability_source_and_target_restriction(target_text)?;
                let (i, _) = tag(" cost ").parse(i)?;
                let (i, amt) =
                    nom::sequence::delimited(tag("{"), nom_primitives::parse_number, tag("}"))
                        .parse(i)?;
                let (i, _) = tag(" less to activate").parse(i)?;
                Ok((i, (kw.to_string(), source, targets, amt)))
            })
            .filter(|((keyword, _, _, _), _)| !keyword.trim().is_empty())
        {
            // CR 601.2f: Extract optional "for each [X]" dynamic count clause from remainder.
            let remainder_lower = remainder.to_lowercase();
            let dynamic_count: Option<QuantityRef> = tag::<_, _, OracleError<'_>>(" for each ")
                .parse(remainder_lower.as_str())
                .ok()
                .and_then(|(for_each_rest, _)| {
                    crate::parser::oracle_quantity::parse_for_each_clause_expr(for_each_rest)
                })
                .map(|expr| match expr {
                    QuantityExpr::Ref { qty } => qty,
                    _ => QuantityRef::ObjectCount {
                        filter: TargetFilter::Typed(TypedFilter::card()),
                    },
                });
            // CR 602.2: "abilities you activate" is ACTIVATOR-scoped — the discount
            // keys off who activates the ability (the static's controller, "you"),
            // not who controls the ability's source. Emit the activator axis rather
            // than a `controller(You)` source filter, which mis-scoped abilities on
            // permanents another player controls but this player may activate.
            // CR 602.2: an "of <sources>" qualifier additionally scopes WHICH
            // abilities by their source ("of other Equipment").
            let mut def = StaticDefinition::new(StaticMode::ReduceAbilityCost {
                mode: CostModifyMode::Reduce,
                keyword: keyword.trim().to_string(),
                amount,
                minimum_mana: parse_activated_cost_reduction_minimum_mana(tp.lower),
                dynamic_count,
                exemption: ActivationExemption::None,
                activator: Some(PlayerFilter::Controller),
                targets,
                frequency: None,
            })
            .description(text.to_string());
            if let Some(source) = source {
                def = def.affected(source);
            }
            return Some(def);
        }
    }

    // --- "The first activated ability [of <subject>] you activate ... that targets <X> costs {N} less to activate" ---
    // CR 118.7 + CR 602.2b: once-per-turn activation-cost discount. The
    // frequency applies to the turn's first QUALIFYING activation (including
    // any target gate), read from the turn's activation journal (CR 611.3a:
    // activations made before this source existed count too).
    //
    // CR 605.1a: admitted ONLY when the line carries a target restriction. A
    // mana ability "doesn't require a target", so a target-restricted ability can
    // never be a mana ability. Without a target restriction a mana ability can be
    // the turn's first activation (Tezzeret, Betrayer of Flesh's own ruling: the
    // discount "does not exclude mana abilities"), and the mana-ability path
    // applies no `ReduceAbilityCost`, so the discount would go unapplied to it: a
    // misprice. Such lines (Tezzeret) decline here and stay a strict parse
    // failure until the mana-ability path prices activations.
    if let Some(((affected, timing, targets, amount), _)) =
        nom_on_lower(tp.original, tp.lower, |i| {
            let (i, _) = tag("the first activated ability ").parse(i)?;
            let (i, subject) = alt((
                map(
                    preceded(
                        tag::<_, _, OracleError<'_>>("of "),
                        terminated(
                            take_until::<_, _, OracleError<'_>>(" you activate "),
                            tag(" you activate "),
                        ),
                    ),
                    Some,
                ),
                value(None, tag("you activate ")),
            ))
            .parse(i)?;
            // CR 602.2: an "of <sources>" subject must be consumed whole; one the
            // grammar can't read declines the line rather than widening the
            // discount to every activated ability.
            let affected = subject
                .map(|subject| parse_ability_source_subject(subject.trim()).map(|(_, f)| f))
                .transpose()?;
            let (i, timing) = alt((
                value(
                    Some(StaticCondition::DuringYourTurn),
                    tag("during your turn"),
                ),
                value(None, tag("each turn")),
            ))
            .parse(i)?;
            let (i, target_text) = take_until(" costs {").parse(i)?;
            let (_, targets) = split_bare_ability_target_restriction(target_text)?;
            let (i, _) = tag(" costs {").parse(i)?;
            let (i, amount) = nom_primitives::parse_number(i)?;
            let (i, _) = tag("} less to activate").parse(i)?;
            Ok((i, (affected, timing, targets, amount)))
        })
        .filter(|((_, _, targets, _), _)| targets.is_some())
    {
        let mut def = StaticDefinition::new(StaticMode::ReduceAbilityCost {
            mode: CostModifyMode::Reduce,
            keyword: "activated".to_string(),
            amount,
            minimum_mana: parse_activated_cost_reduction_minimum_mana(tp.lower),
            dynamic_count: None,
            exemption: ActivationExemption::None,
            activator: Some(PlayerFilter::Controller),
            targets,
            // CR 118.7 + CR 602.2b: "the FIRST … you activate [during your turn |
            // each turn]" — the turn's first qualifying activation, whatever
            // its source and whenever this static's source entered (CR 611.3a).
            // The relative clause restricts the counting set, so it is the first
            // activation that satisfies the target gate, not the first
            // activation of any kind (Hojo's own ruling).
            frequency: Some(CastFrequency::OncePerTurn),
        })
        .description(text.to_string());
        if let Some(affected) = affected {
            def = def.affected(affected);
        }
        if let Some(condition) = timing {
            def = def.condition(condition);
        }
        return Some(def);
    }

    // --- "<Keyword> abilities of [subject] cost {N} less to activate" ---
    // CR 601.2f: Class-scoped keyword-ability activation cost reduction keyed on
    // a tagged activated keyword (CR 602.1). The keyword is the ability tag
    // ("power-up", "exhaust", "boast", "outlast"); the static runtime gate
    // (`apply_static_activated_ability_cost_reduction`) matches the activating
    // ability's `AbilityTag::keyword_str()`. The `<subject>` filter is routed
    // through `parse_ability_source_subject`, which handles the "other"
    // self-exclusion and declines a subject it can't consume whole (CR 602.2: an
    // unread qualifier must not widen the modifier to every such ability).
    //   - Hulk / Gamma Goliath: "Power-up abilities of other creatures you control…"
    //   - Boom Scholar: "Exhaust abilities of other permanents you control…"
    if let Some(((keyword, affected, targets, amount), _)) =
        nom_on_lower(tp.original, tp.lower, |i| {
            let (i, keyword) = parse_taggable_ability_keyword(i)?;
            let (i, _) = tag(" abilities of ").parse(i)?;
            let (i, subject) = take_until(" cost ").parse(i)?;
            let (_, (subject, targets)) = split_ability_target_restriction(subject)?;
            let (_, affected) = parse_ability_source_subject(subject.trim())?;
            let (i, _) = tag(" cost ").parse(i)?;
            let (i, amount) =
                nom::sequence::delimited(tag("{"), nom_primitives::parse_number, tag("}"))
                    .parse(i)?;
            let (i, _) = tag(" less to activate").parse(i)?;
            Ok((i, (keyword, affected, targets, amount)))
        })
    {
        return Some(
            StaticDefinition::new(StaticMode::ReduceAbilityCost {
                mode: CostModifyMode::Reduce,
                keyword: keyword.to_string(),
                amount,
                minimum_mana: parse_activated_cost_reduction_minimum_mana(tp.lower),
                dynamic_count: None,
                exemption: ActivationExemption::None,
                // Source-scoped ("abilities of <subject>"): scope is the `affected`
                // filter below; no activator gate.
                activator: None,
                targets,
                frequency: None,
            })
            .affected(affected)
            .description(text.to_string()),
        );
    }

    // --- "[Subject]'s <keyword> abilities cost {N} less/more to activate" ---
    // CR 602.1 + CR 601.2f + CR 118.7 + CR 702.6a: Possessive keyword-ability cost
    // modifier keyed on a tagged activated keyword. Firion, Wild Rose Warrior's
    // granted ability "This Equipment's equip abilities cost {2} less to activate"
    // (keyword = "equip", subject = SelfRef). Distinct from the "<keyword>
    // abilities of [subject]" form above by its possessive ("'s") grammar.
    if let Some(((subject, keyword, amount, mode), _)) = nom_on_lower(tp.original, tp.lower, |i| {
        let (i, subject) = take_until("'s ").parse(i)?;
        let (i, _) = tag("'s ").parse(i)?;
        let (i, keyword) = parse_taggable_ability_keyword(i)?;
        let (i, _) = tag(" abilities cost ").parse(i)?;
        let (i, amount) =
            nom::sequence::delimited(tag("{"), nom_primitives::parse_number, tag("}")).parse(i)?;
        let (i, _) = tag(" ").parse(i)?;
        let (i, mode) = alt((
            value(CostModifyMode::Reduce, tag("less to activate")),
            value(CostModifyMode::Raise, tag("more to activate")),
        ))
        .parse(i)?;
        Ok((i, (subject.to_string(), keyword, amount, mode)))
    }) {
        // CR 109.5: "This Equipment's …" (and other "this <type>" possessives)
        // self-reference the source permanent → SelfRef, so the static affects
        // only this object's equip ability — not every Equipment. Mirrors the
        // self-reference dispatch in `evasion.rs`.
        let subject_lower = subject.to_lowercase();
        let affected = if subject == "~" || SELF_REF_TYPE_PHRASES.contains(&subject_lower.as_str())
        {
            TargetFilter::SelfRef
        } else {
            parse_type_phrase_folding(&subject).0
        };
        let minimum_mana = matches!(mode, CostModifyMode::Reduce)
            .then(|| parse_activated_cost_reduction_minimum_mana(tp.lower))
            .flatten();
        return Some(
            StaticDefinition::new(StaticMode::ReduceAbilityCost {
                mode,
                keyword: keyword.to_string(),
                amount,
                minimum_mana,
                dynamic_count: None,
                exemption: ActivationExemption::None,
                // Source-scoped ("<subject>'s <keyword> abilities"): scope is the
                // `affected` filter below; no activator gate.
                activator: None,
                targets: None,
                frequency: None,
            })
            .affected(affected)
            .description(text.to_string()),
        );
    }

    // --- "Each power-up ability of [subject] can be activated an additional time" ---
    // CR 602.5b: Class-scoped power-up activation-limit raise (Wonder
    // Man / Hollywood Hero). Power-up's base limit is once-per-game; "an additional
    // time" with no per-turn qualifier raises the per-game cap to 2.
    if let Some((subject, _)) = nom_on_lower(tp.original, tp.lower, |i| {
        let (i, _) = tag("each power-up ability of ").parse(i)?;
        let (i, subject) = take_until(" can be activated an additional time").parse(i)?;
        let (i, _) = tag(" can be activated an additional time").parse(i)?;
        Ok((i, subject.to_string()))
    }) {
        let (affected, _rest) = parse_type_phrase_folding(&subject);
        return Some(
            StaticDefinition::new(StaticMode::ModifyActivationLimit {
                keyword: "power-up".to_string(),
                new_limit: 2,
            })
            .affected(affected)
            .description(text.to_string()),
        );
    }

    // --- "[Enchanted/Equipped] [type]'s activated abilities cost {N} less to activate" ---
    // CR 303.4 + CR 602.1 + CR 601.2f: Aura/Equipment-granted activated ability
    // cost reduction for the attached object (Power Artifact).
    if let Some(((prefix, filter_part, amount), _)) = nom_on_lower(tp.original, tp.lower, |i| {
        let (i, prefix) = alt((
            value("enchanted ", tag::<_, _, OracleError<'_>>("enchanted ")),
            value("equipped ", tag::<_, _, OracleError<'_>>("equipped ")),
        ))
        .parse(i)?;
        let (i, filter_part) = take_until("'s activated abilities cost ").parse(i)?;
        let (i, _) = tag("'s activated abilities cost ").parse(i)?;
        let (i, amount) =
            nom::sequence::delimited(tag("{"), nom_primitives::parse_number, tag("}")).parse(i)?;
        let (i, _) = tag(" less to activate").parse(i)?;
        Ok((i, (prefix, filter_part.to_string(), amount)))
    }) {
        let filter_text = format!("{prefix}{filter_part}");
        let (affected, _rest) = parse_type_phrase_folding(&filter_text);
        return Some(
            StaticDefinition::new(StaticMode::ReduceAbilityCost {
                mode: CostModifyMode::Reduce,
                keyword: "activated".to_string(),
                amount,
                minimum_mana: parse_activated_cost_reduction_minimum_mana(tp.lower),
                dynamic_count: None,
                exemption: ActivationExemption::None,
                // Source-scoped ("[Enchanted/Equipped] <type>'s activated
                // abilities"): scope is the `affected` filter below; no activator gate.
                activator: None,
                targets: None,
                frequency: None,
            })
            .affected(affected)
            .description(text.to_string()),
        );
    }

    // --- "Activated/Loyalty abilities of [filter] cost {N} less/more to activate" ---
    // CR 602.1 + CR 601.2f + CR 118.7: Generic activated-ability cost modifier,
    // directional. Reduce (Training Grounds: "Activated abilities of creatures you
    // control cost {2} less to activate") and Raise (Skyseer's Chariot: "Activated
    // abilities of sources with the chosen name cost {2} more to activate").
    // CR 606.1: Loyalty abilities are activated abilities, so the same shape covers
    // "Loyalty abilities of planeswalkers your opponents control cost {1} more to
    // activate" (Eidolon of Obstruction) — the leading noun is the only axis that
    // varies, so it is a single `alt` that sets the matched `keyword` tag; the
    // runtime gate matches `keyword == "loyalty"` against a loyalty ability's cost.
    // Combinator: prefix → subject → " cost {N} " → direction. The subject is
    // either the chosen-name source phrase (→ HasChosenName) or a type phrase.
    if let Some((
        (amount_n, is_x, mode, subject_filter, dynamic_count, keyword, exemption, targets),
        _,
    )) = nom_on_lower(tp.original, tp.lower, |i| {
        // CR 601.2f + CR 606.1: shared grammar head (also used by the transient
        // this-turn form, which lowers to a `GenericEffect` carrying this same
        // `ReduceAbilityCost` static) — "<activated|loyalty> abilities of
        // <subject> cost {N|X} <less|more> to activate".
        let (i, head) = super::cost_mod::parse_activated_ability_cost_head(i)?;
        let super::cost_mod::ActivatedAbilityCostHead {
            keyword,
            subject,
            targets,
            amount: amount_n,
            is_x,
            mode,
        } = head;
        // CR 208.1 + CR 113.7: optional dynamic referent for `{X}`
        // ("where X is ~'s power", Agatha).
        let (i, dynamic_count) = opt(parse_where_x_is_self_stat).parse(i)?;
        // CR 605.1a: consume the optional mana-ability carve-out at the
        // source-scoped grammar boundary, accepting both apostrophe forms.
        let (i, exemption) = opt(super::shared::parse_mana_ability_exemption_suffix).parse(i)?;
        Ok((
            i,
            (
                amount_n,
                is_x,
                mode,
                subject.to_string(),
                dynamic_count,
                keyword,
                exemption,
                targets,
            ),
        ))
    }) {
        // CR 601.2f: A fixed `{N}` reduces by exactly `N`; a `{X}` reduces by
        // `1 × resolve_quantity(dynamic_count)` (Agatha: X = ~'s power). A bare
        // `{X}` with no recognized referent is unresolvable — leave it for a
        // later branch (ultimately unsupported) rather than emit a wrong amount.
        let resolved: Option<(u32, Option<QuantityRef>)> = if is_x {
            dynamic_count.map(|qty| (1u32, Some(qty)))
        } else {
            Some((amount_n, None))
        };
        if let Some((amount, dynamic_count)) = resolved {
            // CR 113.6 + CR 201.2: "sources with the chosen name" → HasChosenName,
            // shared with the CantBeActivated name-picker class. Otherwise a type phrase.
            let affected = parse_chosen_name_source_filter(&subject_filter)
                .unwrap_or_else(|| parse_type_phrase_folding(&subject_filter).0);
            // CR 118.7: a one-mana floor only applies to reductions.
            let minimum_mana = matches!(mode, CostModifyMode::Reduce)
                .then(|| parse_activated_cost_reduction_minimum_mana(tp.lower))
                .flatten();
            return Some(
                StaticDefinition::new(StaticMode::ReduceAbilityCost {
                    mode,
                    keyword: keyword.to_string(),
                    amount,
                    minimum_mana,
                    dynamic_count,
                    exemption: if exemption.is_some() {
                        ActivationExemption::ManaAbilities
                    } else {
                        ActivationExemption::None
                    },
                    // Source-scoped ("Activated/Loyalty abilities of <filter>"):
                    // scope is the `affected` filter below; no activator gate.
                    activator: None,
                    targets,
                    frequency: None,
                })
                .affected(affected)
                .description(text.to_string()),
            );
        }
    }

    // --- "Activated abilities cost {N} less/more to activate [unless they're mana abilities]" (global)
    // --- "Abilities [you|your opponents] activate [that aren't mana abilities] cost {N} less/more to activate" (activator) ---
    // CR 601.2f + CR 118.7 + CR 605.1a + CR 602.2: Unscoped (Suppression Field:
    // "Activated abilities cost {2} more to activate unless they're mana
    // abilities"), controller-activator (Zirda, the Dawnwaker: "Abilities you
    // activate that aren't mana abilities cost {2} less to activate"), or
    // opponent-activator (Tithe Taker: "abilities your opponents activate cost
    // {1} more to activate unless they're mana abilities") activated-ability cost
    // modifier.
    // The scoped "Activated abilities OF <subject>" form is owned by the branch
    // above; this handles the two subjects that carry no "of <subject>" filter.
    // `keyword == "activated"` matches every activated ability at runtime; the
    // optional mana-ability exemption (prefix "that aren't mana abilities" or
    // suffix "unless they're mana abilities") is enforced there via
    // `ActivationExemption::ManaAbilities`. CR 602.2: the global form (Suppression
    // Field) leaves both scopes open (`activator = None`, `affected = None`); the
    // "abilities you activate" form is ACTIVATOR-scoped, not source-scoped, so it
    // sets `activator = Some(PlayerFilter::Controller)` ("you" = the static's
    // controller) and leaves `affected = None` — the discount keys off who
    // activates the ability, never who controls its source.
    if let Some(((activator, targets, exemption, amount, mode), _)) =
        nom_on_lower(tp.original, tp.lower, |i| {
            let (i, (activator, prefix_exempt)) = alt((
                // CR 602.2: opponent-activator scope — "abilities your opponents
                // activate" (Tithe Taker) keys the adjustment off an OPPONENT of
                // the static's controller activating the ability, not the
                // controller. The runtime resolves `PlayerFilter::Opponent`
                // against the static's controller (`is_opponent`) in
                // `apply_one_reduce_ability_cost`. Ordered before the "you
                // activate" arm so the longer, more specific subject is tried
                // first. The target-restricted sibling (Kopala, Warden of Waves:
                // "…activate that target a Merfolk you control cost {2}…") is NOT
                // covered here — its intervening target clause breaks " cost {"
                // and the branch declines (fail-closed); modeling that filter on
                // `ReduceAbilityCost` is a separate runtime change.
                map(
                    (
                        tag("abilities your opponents activate"),
                        opt(tag(" that aren't mana abilities")),
                    ),
                    |(_, exempt): (&str, Option<&str>)| {
                        (Some(PlayerFilter::Opponent), exempt.is_some())
                    },
                ),
                map(
                    (
                        tag("abilities you activate"),
                        opt(tag(" that aren't mana abilities")),
                    ),
                    |(_, exempt): (&str, Option<&str>)| {
                        (Some(PlayerFilter::Controller), exempt.is_some())
                    },
                ),
                value((None::<PlayerFilter>, false), tag("activated abilities")),
            ))
            .parse(i)?;
            let (i, target_text) = take_until(" cost {").parse(i)?;
            let (_, targets) = split_bare_ability_target_restriction(target_text)?;
            let (i, _) = tag(" cost {").parse(i)?;
            let (i, amount) = nom_primitives::parse_number(i)?;
            let (i, _) = tag("} ").parse(i)?;
            let (i, mode) = alt((
                value(CostModifyMode::Reduce, tag("less to activate")),
                value(CostModifyMode::Raise, tag("more to activate")),
            ))
            .parse(i)?;
            // CR 605.1a: dual-apostrophe exemption suffix (Suppression Field class).
            let (i, suffix_exempt) =
                opt(super::shared::parse_mana_ability_exemption_suffix).parse(i)?;
            let exemption = if prefix_exempt || suffix_exempt.is_some() {
                ActivationExemption::ManaAbilities
            } else {
                ActivationExemption::None
            };
            Ok((i, (activator, targets, exemption, amount, mode)))
        })
    {
        // CR 118.7: a one-mana floor only applies to reductions.
        let minimum_mana = matches!(mode, CostModifyMode::Reduce)
            .then(|| parse_activated_cost_reduction_minimum_mana(tp.lower))
            .flatten();
        return Some(
            StaticDefinition::new(StaticMode::ReduceAbilityCost {
                mode,
                keyword: "activated".to_string(),
                amount,
                minimum_mana,
                dynamic_count: None,
                exemption,
                activator,
                targets,
                frequency: None,
            })
            .description(text.to_string()),
        );
    }

    // --- CR 116.2 + CR 118.7a: special-action (plot/unlock) cost reduction ---
    // "Plotting cards from your hand costs {N} less" (Doc Aurlock, CR 116.2k) /
    // "Unlock costs you pay cost {N} less" (Inquisitive Glimmer, CR 116.2m). A
    // dedicated `SpecialAction` axis, NOT the generic activated-ability reducer
    // above — plot/unlock payments carry no `AbilityTag`, so routing them
    // through `ReduceAbilityCost { keyword: "activated" }` would never fire and
    // would wrongly let "activated abilities cost less" reduce plot costs.
    if let Some(def) = parse_action_cost_reduction(&text, &lower) {
        return Some(def);
    }

    // --- CR 601.2f: Cost-floor statics (Trinisphere class) ---
    // Pattern: "each spell that would cost less than {N} mana to cast costs {N} mana to cast"
    // Dispatched BEFORE the additive cost modifier branch because the floor's "less than"
    // would otherwise be misclassified as a ReduceCost shape.
    if let Some(def) = try_parse_cost_floor(&text, &lower) {
        return Some(def);
    }

    // --- CR 601.2f: Cost modification statics ---
    // Patterns: "[Type] spells [you/your opponents] cast cost {N} less/more to cast"
    // Also: "Noncreature spells cost {1} more to cast" (Thalia, no "you cast")
    if nom_primitives::scan_contains(tp.lower, "cost")
        && nom_primitives::scan_contains(tp.lower, "spell")
        && (nom_primitives::scan_contains(tp.lower, "less")
            || nom_primitives::scan_contains(tp.lower, "more"))
    {
        if let Some(def) = try_parse_cost_modification(&text, &lower, None) {
            return Some(def);
        }
    }

    // --- "must be blocked [by <quality>] if able" (CR 509.1c) ---
    if nom_primitives::scan_contains(tp.lower, "must be blocked") {
        // CR 509.1c: classify the OPTIONAL "by <quality>" conjunct so a present
        // quality is never silently weakened to the bare "any blocker" (None)
        // requirement. Mirrors the attached-grant paths (grammar.rs / shared.rs)
        // which distinguish the same three cases via the shared conjunct helper:
        //   * Recognized quality   → typed `MustBeBlocked { by: Some(filter) }`.
        //   * Unrecognized quality → leave the line Unimplemented (`return None`);
        //     emitting `by: None` here would force a block by ANY creature and
        //     drop the quality restriction. Falling through surfaces the gap to
        //     coverage instead of weakening the requirement.
        //   * No quality (bare "must be blocked if able") → `by: None`.
        match extract_must_be_blocked_by_conjunct(tp.lower) {
            Some(MustBeBlockedByConjunct::Recognized(filter)) => {
                return Some(
                    StaticDefinition::new(StaticMode::MustBeBlocked { by: Some(filter) })
                        .affected(TargetFilter::SelfRef)
                        .description(text.to_string()),
                );
            }
            Some(MustBeBlockedByConjunct::Unrecognized(_)) => return None,
            None => {
                return Some(
                    StaticDefinition::new(StaticMode::MustBeBlocked { by: None })
                        .affected(TargetFilter::SelfRef)
                        .description(text.to_string()),
                );
            }
        }
    }

    // --- "can't gain life" (CR 119.7) ---
    if nom_primitives::scan_contains(tp.lower, "can't gain life") {
        let affected = parse_player_scope_filter(&tp);
        return Some(
            StaticDefinition::new(StaticMode::CantGainLife)
                .affected(affected)
                .description(text.to_string()),
        );
    }

    // --- "can't play lands" (CR 305.1) ---
    // CR 305.1: A player may play a land card from their hand during a main phase
    // of their turn when the stack is empty. Static effects can prohibit this.
    // Runtime enforcement lives via `player_has_static_other(state, pid, "CantPlayLand")`.
    if nom_primitives::scan_contains(tp.lower, "can't play lands")
        || nom_primitives::scan_contains(tp.lower, "cannot play lands")
    {
        let affected = parse_player_scope_filter(&tp);
        let def = StaticDefinition::new(StaticMode::Other("CantPlayLand".to_string()))
            .affected(affected)
            .description(text.to_string());
        // CR 611.3a: a trailing "as long as <condition>" (Limited Resources:
        // "... as long as ten or more lands are on the battlefield") or "if
        // <condition>" (Rock Jockey: "... if this creature was cast this turn")
        // gates the restriction. If the rider is present but its condition is
        // NOT recognized, leave the whole line unsupported (return None) rather
        // than marking it a CantPlayLand enforced unconditionally.
        // CR 118.12a: an unenforceable gate declines the same way an unparsed
        // one does — `accept_enforceable_condition` is the fail-closed sibling
        // of the deferral gate, for exactly this "positive gap marker would
        // enforce unconditionally" reason.
        return match split_trailing_gate_condition(tp.lower) {
            Some(condition_text) => {
                let condition = parse_static_condition(condition_text)?;
                let condition = accept_enforceable_condition(&def.mode, condition)?;
                Some(def.condition(condition))
            }
            None => Some(def),
        };
    }

    // --- "can't win the game" / "can't lose the game" (CR 104.3a/b) ---
    if nom_primitives::scan_contains(tp.lower, "can't win the game") {
        let affected = parse_player_scope_filter(&tp);
        return Some(
            StaticDefinition::new(StaticMode::CantWinTheGame)
                .affected(affected)
                .description(text.to_string()),
        );
    }
    if nom_primitives::scan_contains(tp.lower, "can't lose the game") {
        let affected = parse_player_scope_filter(&tp);
        return Some(
            StaticDefinition::new(StaticMode::CantLoseTheGame)
                .affected(affected)
                .description(text.to_string()),
        );
    }

    // --- "the \"legend rule\" doesn't apply [to <scope> you control]" (CR 704.5j) ---
    // Mirror Gallery (global), Sakashima of a Thousand Faces / Mirror Box
    // ("permanents you control"), Sliver Gravemother / Spider-Verse (subtype).
    if let Some(def) = parse_legend_rule_exemption(&tp, &text) {
        return Some(def);
    }

    // --- "Planeswalkers you control aren't put into their owners' graveyards
    // for having 0 loyalty." (CR 704.5i) ---
    // Sanctum Lurker: the controller-scoped affected filter is checked
    // per-permanent by the zero-loyalty SBA.
    if let Some(def) = parse_zero_loyalty_exemption(&tp, &text) {
        return Some(def);
    }

    // --- "You don't lose the game for having 0 or less life." (CR 704.5a /
    // CR 704.5b) ---
    // This path returns one definition, so it takes the bare form only;
    // `parse_static_line_multi` owns the "no maximum hand size" conjunct form.
    if let Some(Ok([def])) =
        parse_loss_exemption_statics(&text, tp.lower).map(<[StaticDefinition; 1]>::try_from)
    {
        return Some(def);
    }

    // --- "You may cast [type] spells as though they had flash" (CR 601.3b / CR 702.8a) ---
    // Emits `CastWithFlash` with the spell-type filter, a timing permission read
    // by `spell_has_effective_flash` that preserves the "creature spells" restriction.
    if let Some(def) = parse_cast_as_though_flash_static(&tp, &text) {
        return Some(def);
    }

    // --- "[Type] spells you cast [from zone] have [keyword]" (CR 702.51a) ---
    // E.g., "Creature spells you cast have convoke."
    // Also: "Creature cards you own that aren't on the battlefield have flash."
    if let Some(def) = parse_spells_have_keyword(&tp, &text) {
        return Some(def);
    }

    // --- "<type> cards in your hand [without <kw>] have <kw>. Its <kw> cost is
    // equal to its mana cost reduced by {N}." (CR 702.143d + CR 702 alt-cost
    // off-zone family) — Singing Towers of Darillium grants foretell with a
    // per-recipient derived cost.
    if let Some(def) = parse_hand_cards_have_derived_cost_keyword(&text) {
        return Some(def);
    }

    // --- "can block an additional creature [as long as|if <cond>]" / "can block any number" ---
    // CR 509.1c + CR 611.3a: an extra-blocker grant may carry a trailing "as long
    // as <cond>" / "if <cond>" gate (Entourage of Trest: "This creature can block
    // an additional creature each combat as long as you're the monarch"). The bare
    // form is parsed directly; a trailing gate is peeled via the shared gate
    // authority (`split_trailing_gate_condition_with_body`, which owns the
    // `as long as` > last-valid-`if` > `as if`-exclusion rules) so the
    // condition-free body reaches `parse_extra_blockers_static`, then the parsed
    // condition attaches. CR 611.3a: fail CLOSED — an unrecognized condition leaves
    // the whole line unsupported (`parse_static_condition` returns `None` → `?`)
    // rather than enforcing the extra-block grant unconditionally (an `Unrecognized`
    // gate evaluates as always-true in the layer system).
    if let Some(def) = parse_extra_blockers_static(&text) {
        return Some(def);
    }
    if let Some((body, condition_text)) = split_trailing_gate_condition_with_body(&tp) {
        if let Some(mut def) = parse_extra_blockers_static(body) {
            // CR 118.12a: same fail-closed acceptance bar as the `CantPlayLand`
            // arm above — a gate this mode's enforcement point can never satisfy
            // declines the line rather than granting the extra block behind an
            // always-true marker.
            let condition = parse_static_condition(condition_text)?;
            def.condition = Some(accept_enforceable_condition(&def.mode, condition)?);
            return Some(def);
        }
    }

    // --- CR 509.1c: "All creatures able to block <self/enchanted creature> do so"
    // — printed permanent forced-block ("lure") static (Ochran Assassin, Breaker
    // of Armies, Prized Unicorn, Lure). The one-shot "… target creature this turn
    // do so" spell form is left to `try_parse_mass_forced_block` in the effect
    // parser. ---
    if let Some(def) = parse_forced_block_static(&text) {
        return Some(def);
    }

    // --- "play any number of lands" / counted additional land-drop grants ---
    // The ordinary +1 phrase ("play an additional land") is handled by the
    // rule-static subject/predicate shell so embedded subjects such as
    // "Each player who last chose green anchor ..." keep their affected filter.
    if let Ok((_, count)) = parse_static_additional_land_drop_count(tp.lower) {
        return Some(
            StaticDefinition::new(StaticMode::AdditionalLandDrop { count })
                .affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                ))
                .description(text.to_string()),
        );
    }

    // --- "As long as ..." (generic conditional static, no comma separator) ---
    // CR 604.1 + CR 611.3a: a static's "as long as" gate is simply true or false
    // at any moment, so the condition must be TYPED whenever the parser can type
    // it. `StaticCondition::Unrecognized` is evaluated as always-true by the
    // layer system, silently converting a conditional static into an
    // unconditional one — reserve it for text the condition authority genuinely
    // cannot decompose. Delegate to `parse_static_condition` (→
    // `nom_condition::parse_inner_condition`, the single authority for
    // game-state conditions) exactly as the four sibling arms above do.
    // Recursion safety unchanged: `parse_inner_condition` never re-enters this
    // parser. `parse_static_condition` enforces full consumption, so this can
    // only NARROW the set of lines that end up `Unrecognized`, never widen it.
    if let Some(rest_tp) = nom_tag_tp(&tp, "as long as ") {
        let condition_text = rest_tp.original.trim_end_matches('.');
        let condition = parse_static_condition(condition_text).unwrap_or_else(|| {
            unparsed_gate_condition(condition_text, ConditionGatePolarity::Positive)
        });
        return Some(
            StaticDefinition::continuous()
                .affected(TargetFilter::SelfRef)
                .condition(condition)
                .description(text.to_string()),
        );
    }

    // CR 309.4c: Hama Pashar — "Room abilities of dungeons you own trigger
    // an additional time." Parsed with composed nom tags (not scan_contains).
    if parse_room_ability_doubling_phrase(tp.lower) {
        return Some(
            StaticDefinition::new(StaticMode::DoubleTriggers {
                cause: TriggerCause::RoomEntered,
            })
            .description(text.to_string()),
        );
    }

    // CR 603.2d: Trigger doubling — "triggers/trigger an additional time".
    // Cause classification is the shared
    // `oracle_trigger_cause::classify_trigger_cause` (see its doc for the
    // phrasing table); a `None` there declines the line to a flagged gap.
    // The doubler's `affected` filter below narrows which source's triggers
    // qualify.
    if nom_primitives::scan_contains(tp.lower, "triggers an additional time")
        || nom_primitives::scan_contains(tp.lower, "trigger an additional time")
    {
        let cause = crate::parser::oracle_trigger_cause::classify_trigger_cause(tp.lower)?;
        // CR 603.2d: Narrow the doubler to triggers from a specific source when
        // the text names one ("a triggered ability of a Ninja creature you
        // control"). Without this the `affected` filter is `None` and
        // `apply_trigger_doubling` doubles every controlled permanent's
        // triggers, not just the named source's (Splinter, Roaming Throne).
        let mut def = StaticDefinition::new(StaticMode::DoubleTriggers { cause })
            .description(text.to_string());
        if let Some(filter) = parse_doubler_source_filter(tp.lower) {
            def = def.affected(filter);
        }
        // CR 603.2d + CR 604.1: "…triggers while <condition>, that ability triggers
        // an additional time" (Sanctum of All: "while you control six or more
        // Shrines") gates the doubling on a game-state condition, evaluated live
        // by `active_static_definitions`. `parse_static_condition` delegates to
        // `parse_inner_condition`, the single condition authority.
        if nom_primitives::scan_contains(tp.lower, "triggers while ") {
            // A printed gate whose continuation is not the doubler's own must not
            // degrade to an unconditional doubler: decline so the line stays a
            // flagged gap.
            let (_, condition_text, _) = nom_primitives::scan_preceded(tp.lower, |i| {
                preceded(
                    tag::<_, _, OracleError<'_>>("triggers while "),
                    // Anchor on the doubler's own continuation so a condition that
                    // itself contains a comma is not cut at its first ", ".
                    terminated(
                        take_until(", that ability trigger"),
                        tag(", that ability trigger"),
                    ),
                )
                .parse(i)
            })?;
            def.condition = Some(parse_static_condition(condition_text)?);
        }
        return Some(def);
    }

    // --- TERMINAL: "During your turn, <static>" / "During turns other than
    //     yours, <static>" — leading timing-window composition. ---
    //
    // CR 604.1: a static ability's statement is simply true, so a printed
    // timing clause is an intrinsic gate on the WHOLE statement, not part of
    // its subject. CR 102.1 + CR 109.5: "your turn" binds to the source
    // object's controller, which is exactly what `StaticCondition::DuringYourTurn`
    // means to `game::layers::evaluate_condition`. CR 611.3a: the composed gate
    // is re-evaluated live, never locked in.
    //
    // WHY THIS IS TERMINAL, and why it must never move earlier. Many sites
    // under `crates/phase-parser/src/parser/` peel this same prefix internally
    // (regenerate the list with:
    //   grep -rn '"during your turn, "\|"during turns other than yours, "' \
    //     crates/phase-parser/src/parser/ | grep -v tests
    // ). Each is MORE SPECIFIC than the general subject-static path, and several
    // are dispatched AFTER it. Running the peel before those parsers have
    // refused the FULL line would hand a specific line's remainder to the
    // general path and change which authority owns it: measured, Bello, Bard of
    // the Brambles' remainder is claimed by `anthem::parse_subject_continuous_static`
    // and emits the same modification SET in a different ORDER than its rightful
    // owner `type_change::parse_each_compound_subject_type_change`. Placing the
    // peel LAST makes it a pure addition — it can only claim lines this entire
    // dispatcher has already refused, so no card that parses today can change.
    //
    // The composition mirrors `anthem::parse_leading_condition_peel` (which owns
    // the compound "During your turn, as long as <cond>, " form): compose with
    // any condition the recursed static already carries via `StaticCondition::And`
    // rather than dropping one.
    //
    // `nom_on_lower` (not a raw tag on `tp.lower`) is required so the remainder
    // keeps its ORIGINAL case: a granted quoted ability's mana symbols must
    // reach the cost parser un-lowercased (issue #5599).
    if let Some((turn_condition, remainder)) =
        nom_on_lower(tp.original, tp.lower, super::parse_leading_turn_scope)
    {
        if let Some(mut def) = parse_static_line_inner(remainder.trim(), inverted) {
            if can_compose_leading_turn_scope(&def) {
                // CR 611.3a: both gates survive.
                def.condition = Some(match def.condition.take() {
                    Some(existing) => StaticCondition::And {
                        conditions: vec![turn_condition, existing],
                    },
                    None => turn_condition,
                });
                // The description is the FULL line as this function sees it —
                // i.e. the REMINDER-STRIPPED line, because `text` is shadowed by
                // `strip_reminder_text(text)` at the top of
                // `parse_static_line_inner` and every sibling arm's `description`
                // is that same shadowed `text`. Never the peeled remainder
                // (matches `parse_leading_condition_peel`).
                def.description = Some(text.to_string());
                return Some(def);
            }
        }
    }

    None
}

/// CR 309.4c: "Room abilities of dungeons you own trigger(s) an additional time."
fn parse_room_ability_doubling_phrase(lower: &str) -> bool {
    all_consuming((
        tag::<_, _, OracleError<'_>>("room abilities of "),
        tag("dungeons you own "),
        alt((tag("trigger "), tag("triggers "))),
        tag("an additional time"),
        opt(tag(".")),
    ))
    .parse(lower)
    .is_ok()
}

/// CR 614.1c + CR 122.1: Parse a continuous "enters with an additional counter"
/// replacement static.
///
/// Grammar (combinator-composed, one `alt()` per axis of variation):
/// ```text
/// <subject> " enter[s] with an additional " <counter> " counter on " <pronoun>
/// ```
/// where `<subject>` is a controller-scoped creature phrase
/// ("[Other|Legendary|Nontoken|Token ]creatures you control"), `<counter>` is a
/// recognized counter type (currently +1/+1 in shipping printings, but the
/// strict counter-type combinator admits any recognized type so the class is not
/// special-cased to one counter), and `<pronoun>` is "them"/"it".
///
/// The affected-permanent scope rides on `StaticDefinition::affected` exactly
/// like the anthem statics — reuse `parse_continuous_subject_filter` so every
/// Other/Legendary/Nontoken/Token qualifier is handled by the shared subject
/// parser rather than re-enumerated here. The filter MUST anchor to
/// `ControllerRef::You` (CR 109.5: "you control"); subjects without that anchor
/// fall through to leave the line Unimplemented.
///
/// FIXED-count form only: a dynamic count (Gev, "for each opponent who lost
/// life") produces no fixed `<counter>` token and so fails the combinator,
/// leaving the line Unimplemented until a dynamic-count axis exists.
fn parse_enters_with_additional_counters(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<StaticDefinition> {
    // Split the subject from the predicate at the " enter[s] with an additional "
    // verb phrase, scanned at word boundaries so any controlled-creature subject
    // length is handled.
    let (subject_lower, predicate_lower) = nom_primitives::scan_split_at_phrase(tp.lower, |i| {
        alt((
            tag::<_, _, OracleError<'_>>("enter with an additional "),
            tag("enters with an additional "),
        ))
        .parse(i)
    })?;

    // Parse the predicate: verb phrase, counter type, " counter on ", pronoun.
    fn parse_predicate(i: &str) -> OracleResult<'_, crate::types::counter::CounterType> {
        let (i, _) = alt((
            tag::<_, _, OracleError<'_>>("enter with an additional "),
            tag("enters with an additional "),
        ))
        .parse(i)?;
        let (i, counter_type) = nom_primitives::parse_strict_counter_type(i)?;
        let (i, _) = tag(" counter on ").parse(i)?;
        let (i, _) = alt((tag("them"), tag("it"))).parse(i)?;
        let (i, _) = opt(tag(".")).parse(i)?;
        Ok((i, counter_type))
    }
    let (_rest, counter_type) = all_consuming(parse_predicate)
        .parse(predicate_lower.trim_end())
        .ok()?;

    // CR 109.5: the subject must be a controller-scoped ("you control") creature
    // phrase. Recover the original-case slice so the shared subject parser sees
    // the printed capitalization (subtypes/supertypes are capitalized in Oracle).
    let subject_original = tp.original[..subject_lower.len()].trim();
    let affected = parse_continuous_subject_filter(subject_original)?;
    if !filter_is_controller_you(&affected) {
        return None;
    }

    Some(
        StaticDefinition::new(StaticMode::EntersWithAdditionalCounters {
            counter_type,
            count: 1,
        })
        .affected(affected)
        .description(text.to_string()),
    )
}

/// Parses the Odyssey Burst-cycle graveyard name-aliasing static:
/// "If ~ is in a graveyard, effects from spells named X count it as
/// a card named X." — Odyssey Burst cycle (Diligent Farmhand, Pardic Firecat,
/// Nantuko Blightcutter, etc.).
///
/// Accepts both `"if ~ is in a graveyard, ..."` (test fixtures) and
/// `"if this card is in a graveyard, ..."` (production pipeline — `"this card"`
/// is in `SELF_REF_PARSE_ONLY_PHRASES` and is NOT normalized to `~`).
///
/// No general CR governs this Odyssey-specific templating; the name-matching
/// semantics rely on CR 201.2a ("two or more objects have the same name if
/// they have at least one name in common").
///
/// Returns a `StaticDefinition` with `StaticMode::CountsAsNamed { name }` and
/// `active_zones = [Graveyard]`.
pub(crate) fn try_parse_counts_as_named_static(text: &str) -> Option<StaticDefinition> {
    use super::prelude::*;
    // allow-noncombinator: punctuation cleanup on pre-tokenized input (char arg)
    let stripped = text.trim_end_matches('.').trim();
    let lower = stripped.to_lowercase();
    // Parse the self-reference prefix — accept both "~" (test fixtures) and
    // "this card" (production pipeline, not normalized by `normalize_card_name_refs`).
    let (prefix_rest, _) = alt((
        tag::<_, _, OracleError<'_>>("if ~ is in a graveyard, "),
        tag::<_, _, OracleError<'_>>("if this card is in a graveyard, "),
    ))
    .parse(lower.as_str())
    .ok()?;
    let prefix_consumed = lower.len() - prefix_rest.len();
    let (rest_lower, _) = tag::<_, _, OracleError<'_>>("effects from spells named ")
        .parse(prefix_rest)
        .ok()?;
    let effects_consumed = prefix_rest.len() - rest_lower.len();
    // Split on " count it as a card named " to extract the spell name and alias.
    let (alias_lower, spell_lower) = terminated(
        take_until::<_, _, OracleError<'_>>(" count it as a card named "),
        tag(" count it as a card named "),
    )
    .parse(rest_lower)
    .ok()?;
    // Both names should match (the card counts as the spell that references it).
    if !spell_lower.eq_ignore_ascii_case(alias_lower) {
        return None;
    }
    // Slice the name from the original-case input to preserve correct casing
    // (avoids title-case reconstruction issues with hyphens, articles, accents).
    let name_start = prefix_consumed + effects_consumed;
    let name_end = name_start + spell_lower.len();
    let name = stripped[name_start..name_end].to_string();
    Some(
        StaticDefinition::new(StaticMode::CountsAsNamed { name })
            .active_zones(vec![Zone::Graveyard])
            .description(text.to_string()),
    )
}

/// CR 122.1d + CR 101.2: "<Counter> counters can't be removed from <subject>."
/// (Fear of Sleep Paralysis) — counter-removal prohibition. Parses the Oracle
/// text pattern and builds a `StaticMode::CountersCantBeRemoved` static whose
/// `affected` filter scopes the protected permanents.
fn parse_counters_cant_be_removed_static(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<StaticDefinition> {
    // Composed grammar (CR 122.1d + CR 101.2):
    //   <counter_type> " counters can't be removed from " <subject> [.] EOF
    // Uses nom combinators for the counter-type prefix and the fixed anchor,
    // then parse_type_phrase_folding for the subject (same pattern as
    // parse_damage_not_removed_during_cleanup).

    // Step 1: Parse the counter type from the start of the lowercase text.
    let (after_counter, counter_type) = nom_primitives::parse_strict_counter_type(tp.lower).ok()?;

    // Step 2: Consume the fixed anchor via nom_tag_lower.
    let body = nom_tag_lower(
        after_counter,
        after_counter,
        " counters can't be removed from ",
    )?;

    // Step 3: Parse the subject from the original-case text at the same byte
    // offset as `body` within `tp.lower`.
    let consumed = tp.lower.len() - body.len();
    let subject_original = tp.original[consumed..].trim_end_matches('.').trim();
    let (filter, remainder) = parse_type_phrase_folding(subject_original);
    if matches!(&filter, TargetFilter::Any) || !remainder.trim().is_empty() {
        return None;
    }

    Some(
        StaticDefinition::new(StaticMode::CountersCantBeRemoved { counter_type })
            .affected(filter)
            .description(text.to_string()),
    )
}

/// Structural-marker site: "your opponents and/or planeswalkers they control"
/// reads "they control" as a marker; the defender is the opponents either way.
#[cfg(test)]
mod structural_marker_tests {
    use super::*;

    /// Synthetic line: no printed permanent joins a targeting restriction to a
    /// grant under this condition. The nearest printed cards are The Aetherspark
    /// (the conditional shape) and Karplusan Strider ("This creature can't be the
    /// target of blue or black spells."). It pins that an unparsed restriction
    /// declines the whole line instead of keeping only the grants after it.
    #[test]
    fn inverted_self_restriction_declines_unsupported_prefix_before_quoted_grant() {
        let continuation = r#"has "{T}: Draw a card." and is goaded."#;
        let prefix = "can't be the target of blue spells";
        assert!(parse_restriction_modes(prefix).is_none());
        assert!(parse_continuous_modifications(continuation)
            .iter()
            .any(|modification| matches!(
                modification,
                ContinuousModification::GrantAbility { .. }
            )));

        let text = format!("As long as ~ is attached to a creature, ~ {prefix} and {continuation}");
        let lower = text.to_lowercase();
        let split = try_split_inverted_as_long_as(&TextPair::new(&text, &lower))
            .expect("expected an inverted conditional");
        // The old count-based gate could use the unrelated goad modification.
        assert!(try_parse_inverted_self_restriction(&split, &text).is_none());
    }

    /// Synthetic line: no printed permanent joins a sacrifice restriction to a
    /// grant under this condition. The nearest printed cards are The Aetherspark
    /// (the conditional shape) and Assault Suit ("Equipped creature gets +2/+2,
    /// has haste, can't attack you or planeswalkers you control, and can't be
    /// sacrificed.").
    #[test]
    fn inverted_self_restriction_declines_a_restriction_it_cannot_carry() {
        // `CantBeSacrificed` is not grant-propagated, so the shared modification
        // parser would drop it; the branch must decline rather than keep only
        // the flying grant.
        let text = "As long as ~ is attached to a creature, ~ can't be sacrificed and has flying.";
        let lower = text.to_lowercase();
        let split = try_split_inverted_as_long_as(&TextPair::new(text, &lower))
            .expect("expected an inverted conditional");
        assert!(try_parse_inverted_self_restriction(&split, text).is_none());
    }

    #[test]
    fn attacking_defender_scope_marker() {
        let parse = |controller: &str| {
            let text = format!(
                "Creatures attacking your opponents and/or planeswalkers {controller} get +1/+0."
            );
            let lower = text.to_lowercase();
            parse_attacking_defender_scope(&TextPair::new(&text, &lower))
                .map(|(rest, defender)| (rest.to_string(), defender))
        };
        assert_eq!(
            parse("they control"),
            Some(("get +1/+0.".to_string(), ControllerRef::Opponent))
        );
        // A declined controller phrase falls through to the bare "your opponents "
        // row, which leaves "and/or planeswalkers …" unconsumed.
        for declined in [
            "you control",
            "that player controls",
            "controlled by that player",
            "the chosen player controls",
        ] {
            assert_eq!(
                parse(declined),
                Some((
                    format!("and/or planeswalkers {declined} get +1/+0."),
                    ControllerRef::Opponent
                )),
                "{declined:?}"
            );
        }
    }
}
