use crate::parser::oracle_nom::error::OracleError;
use crate::parser::oracle_nom::target::PlayerAnaphor;
use nom::branch::alt;
use nom::bytes::complete::{tag, take_till, take_till1, take_until};
use nom::character::complete::{anychar, multispace0, one_of};
use nom::combinator::{all_consuming, eof, map, not, opt, peek, recognize, rest, value, verify};
use nom::multi::{many_till, separated_list1};
use nom::sequence::{delimited, pair, preceded, terminated};
use nom::Parser;

use super::animation::{
    animation_modifications_with_replacement, core_type_from_animation_word,
    has_in_addition_to_other_colors, has_in_addition_to_other_types, parse_animation_spec,
    split_in_addition_tail,
};
use super::imperative;
use super::lower::BOUNDED_TARGET_CARDINALITIES;
use super::{
    positive_parent_quality, rebind_object_scope_amount, resolve_it_pronoun, ParseContext,
    SourceRefRebind,
};
use crate::parser::oracle_ir::ast::*;
use crate::parser::oracle_ir::context::{
    bind_player_anaphor, DamageRecipientBinding, DeclaredSlotRegistry, PluralDamageSourceAntecedent,
};
use crate::types::ability::AttackRelationReading;
use crate::types::ability::{
    filter_references_target_player, AbilityDefinition, AbilityKind, ChooseOneOfKind,
    ChosenSubtypeKind, ColorChangeMode, ContinuousEffectOnset, ContinuousModification,
    ControllerRef, CopyRecipient, DamageSource, Duration, EachDamageRecipient, Effect, EffectScope,
    FilterProp, MultiTargetSpec, ObjectScope, PlayerFilter, PlayerRelation, PlayerScope, PtValue,
    QuantityExpr, SharedQuality, StaticCondition, StaticDefinition, TargetFilter, ThisWayCause,
    TypeFilter, TypedFilter,
};
use crate::types::game_state_kinds::DayNight;
use crate::types::identifiers::TrackedSetId;
use crate::types::keywords::Keyword;
use crate::types::phase::Phase;
use crate::types::statics::{ProhibitionScope, StaticMode};

use super::super::oracle_keyword::parse_granted_keyword_fragment;
use super::super::oracle_nom::bridge::nom_on_lower;
use super::super::oracle_nom::condition as nom_condition;
use super::super::oracle_nom::defender_exception;
use super::super::oracle_nom::duration::parse_duration;
use super::super::oracle_nom::error::{oracle_err, OracleResult};
use super::super::oracle_nom::primitives as nom_primitives;
use super::super::oracle_nom::quantity as nom_quantity;
use super::super::oracle_nom::target::{
    parse_declared_target_prefix, parse_event_context_ref, parse_object_exclusion_list,
    parse_supertype_word, parse_type_filter_word, ObjectExclusion,
};
use super::super::oracle_quantity;
use super::super::oracle_static::{
    cant_block_object_mode, classify_block_exception, parse_additive_type_clause_modifications,
    parse_block_object_filter, parse_cant_attack_defended_scope_nom,
    parse_cant_be_activated_exemption_in_text, parse_chosen_qualifier_subject,
    parse_continuous_modifications, parse_continuous_subject_filter,
    parse_recipient_qualified_grants, parse_replacement_type_with_quoted_ability,
    parse_static_line, parse_static_line_multi, parse_targeting_bypass_tail,
    peel_compound_all_quantified_conjuncts, recipient_qualified_definitions,
    source_cant_be_blocked_by_population,
};
use super::super::oracle_target::{
    bare_pronoun_names_ability_source, exclude_parent_target_from_others,
    parse_block_filter_phrase, parse_target, parse_target_with_ctx, parse_target_with_syntax,
    parse_type_phrase_folding, parse_type_phrase_folding_with_ctx, BlockFilterPhrase, TargetSyntax,
};
use super::super::oracle_util::{
    merge_or_filters, parse_number, TextPair, SELF_REF_PARSE_ONLY_PHRASES, SELF_REF_TYPE_PHRASES,
};

/// CR 608.2c + CR 109.4: qualify a chosen-target reader by the controller
/// phrase that follows it. ParentTarget supplies the announced chosen group;
/// the typed controller leg selects the subset the instruction names.
pub(super) fn parse_chosen_controller_target(lower: &str) -> Option<TargetFilter> {
    let input = lower.trim_end_matches('.');
    let (rest, _) = preceded(
        tag::<_, _, OracleError<'_>>("the chosen "),
        alt((
            tag("artifacts"),
            tag("artifact"),
            tag("cards"),
            tag("card"),
            tag("creatures"),
            tag("creature"),
            tag("enchantments"),
            tag("enchantment"),
            tag("lands"),
            tag("land"),
            tag("permanents"),
            tag("permanent"),
            tag("players"),
            tag("player"),
        )),
    )
    .parse(input)
    .ok()?;
    let (rest, controller) = alt((
        value(
            ControllerRef::You,
            tag::<_, _, OracleError<'_>>(" you control"),
        ),
        value(
            ControllerRef::Opponent,
            tag::<_, _, OracleError<'_>>(" you don't control"),
        ),
    ))
    .parse(rest)
    .ok()?;
    rest.is_empty().then_some(TargetFilter::And {
        filters: vec![
            TargetFilter::ParentTarget,
            TargetFilter::Typed(TypedFilter::default().controller(controller)),
        ],
    })
}

/// Coverage category key for "this sentence printed a subject, and the subject
/// grammar could not bind it".
///
/// **Recorded decision (issue #6965).** The two subject-predicate sites that
/// re-derive a subject phrase used to substitute
///
/// ```text
/// SubjectApplication { affected: TargetFilter::Any, .. }
/// ```
///
/// when [`parse_subject_application`] returned `None`. `TargetFilter::Any`
/// matches unconditionally (`game/filter.rs`), so a parse FAILURE produced a
/// BOARD-WIDE effect: the grant landed on every permanent, lands and artifacts
/// included, while coverage still reported the card as supported. That is a
/// fail-open default in a rules engine, and it was unbounded — every phrasing
/// the subject grammar does not yet cover inherited it.
///
/// The chosen replacement is `Effect::unimplemented` (issue #6965 option 1),
/// the repo's single authority for "the parser couldn't handle this". The card
/// then reports as unsupported, which is TRUE, rather than supported-but-wrong.
/// Deliberately NOT chosen:
///   - a silent no-op (conservative, but it still fabricates a successful parse
///     and hides the gap from coverage);
///   - a per-call-site permissive default (nothing in this parser has a
///     legitimate need to broadcast an unbound subject).
///
/// The state itself is carried by [`SubjectPhraseAst::affected`] being `None`,
/// so the fail-open cannot be reintroduced by adding another call site; the
/// gap effect is emitted at the single consumer that applies the filter
/// (`lower_subject_predicate_ast`).
///
/// CR 608.2c ("read the whole text and apply the rules of English to the
/// text") is the rules-side statement of the same rule: a printed subject the
/// parser cannot bind must not be silently widened.
pub(super) const UNBOUND_SUBJECT_GAP: &str = "unbound_subject";

/// Build the IR subject phrase from an optional [`SubjectApplication`],
/// propagating "the subject grammar could not bind this phrase" as
/// [`SubjectPhraseAst::affected`] `== None` (issue #6965) rather than as a
/// fabricated filter.
fn subject_phrase_ast(application: Option<SubjectApplication>) -> SubjectPhraseAst {
    match application {
        Some(application) => SubjectPhraseAst {
            affected: Some(application.affected),
            target: application.target,
            multi_target: application.multi_target,
            inherits_parent: application.inherits_parent,
            is_optional: application.is_optional,
            player_anaphor: application.player_anaphor,
        },
        None => SubjectPhraseAst {
            affected: None,
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        },
    }
}

/// CR 121.1 + CR 701.21a + CR 608.2c: the may-axis player-action verbs for a
/// `target opponent may <verb>` clause whose actor is the announced target
/// opponent. The axis is the corpus-proven `draw` (Tataru Taru, Kuroki, Thief of
/// Talents, Phelddagrif, Questing Phelddagrif, Soldevi Heretic) and `sacrifice`
/// (Braids's Frightful Return; Rakdos, Patron of Chaos), both of which lower on
/// the subject path to the announced actor: `Sacrifice` carries
/// `ControllerRef::TargetOpponent` (CR 701.21a), and `Draw` keeps its announced
/// `Typed { controller: Opponent }` player target. The causative
/// `may have <you | ~> …` is routed by the classifier's causative arm
/// (`parse_causative_head`), not by this axis. The remaining corpus
/// `target opponent may <verb>` shapes (`may choose …`, `may pay …`,
/// `may exile …`, …) keep the base `player_scope: Opponent` fan-out (Gravestorm
/// still fans its `may exile` out to every opponent). Widening the axis further
/// requires a real card AND a verified subject-path lowering for its actor. Its
/// other reader, the bare-`and` splitter in `sequence.rs`
/// (`starts_targeted_opponent_predicate_clause_lower`), splits on the same
/// announced-actor verbs.
pub(crate) fn parse_player_action_verb(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((tag::<_, _, OracleError<'_>>("draw"), tag("sacrifice"))),
    )
    .parse(input)
}

/// CR 608.2d + CR 115.1: the two "target opponent may …" forms whose decider is
/// the announced target opponent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetedOpponentMay {
    /// "target opponent may draw / sacrifice …": the targeted opponent decides
    /// and acts.
    AnnouncedActor,
    /// "target opponent may have <you | ~> <predicate>": the targeted opponent
    /// decides; the causee (the controller or the source) acts.
    Causative,
}

/// CR 608.2d + CR 109.5: the causative head "have <causee> ": the causee is the
/// controller ("you", CR 109.5) or the source's self-reference. The bare "it" is
/// excluded: in "may have it …" it can name another object.
pub(crate) fn parse_causative_head(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            tag("have "),
            alt((
                value((), tag("you")),
                crate::parser::oracle_nom::duration::parse_self_reference_subject,
            )),
            tag(" "),
        ),
    )
    .parse(input)
}

/// CR 608.2d + CR 115.1: classify a lowercase clause that begins with a
/// "target opponent may …" form whose decider is the announced target opponent,
/// or `None` for every other clause (including shape 3, "target opponent may
/// exile / pay / choose …", which keeps its `player_scope` fan-out). The
/// single authority for its four readers, so they cannot drift:
/// - the clause-shell peel (`clause_shell::try_peel_opponent_may_prefix`),
/// - the subject witness in `try_parse_subject_predicate_ast`,
/// - the causative lowering in `lower_subject_predicate_ast_body`,
/// - the `optional_player` stamp in `assembly::assemble_effect_chain`
///   (`DeclaredPlayer { group }` when the clause declares one, else `Opponent`,
///   which the prompt resolver reads back as the announced target).
pub(crate) fn classify_targeted_opponent_may(lower: &str) -> Option<TargetedOpponentMay> {
    preceded(
        tag::<_, _, OracleError<'_>>("target opponent may "),
        alt((
            value(
                TargetedOpponentMay::AnnouncedActor,
                parse_player_action_verb,
            ),
            value(TargetedOpponentMay::Causative, parse_causative_head),
        )),
    )
    .parse(lower)
    .ok()
    .map(|(_, form)| form)
}

pub(super) fn try_parse_subject_predicate_ast(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ClauseAst> {
    if try_parse_targeted_controller_gain_life(text, ctx).is_some() {
        return None;
    }

    // CR 724.1 / CR 724.2: "you control [target] during [possessive] next turn /
    // next combat phase" (Mindslaver / Secret of Bloodbending) is a
    // `ControlNextTurn` imperative, not a subject-predicate grant. The imperative
    // path owns the window axis; without this deferral the subject grammar
    // mis-parses the trailing "combat phase" into an `Unimplemented` remnant.
    if matches!(
        imperative::parse_targeted_action_ast(
            text,
            &text.to_lowercase(),
            &mut ParseContext::default()
        ),
        Some(crate::parser::oracle_ir::ast::TargetedImperativeAst::ControlNextTurn { .. })
    ) {
        return None;
    }

    // CR 120.1 + CR 115.1d: defer the "up to two target creatures you control each
    // deal damage equal to their power to target creature" shape to the imperative
    // path, which preserves both the targeted source set and the recipient as
    // independent targets. Splitting it into subject + imperative-fallback here
    // would drop the per-source damage semantics. (The team-scope variant fails
    // closed to `Unimplemented` earlier, in `parse_effect_clause_inner`.)
    if try_parse_each_deals_damage_equal_to_power(text).is_some() {
        return None;
    }

    // CR 702.3b: "can attack [this turn] as though it didn't have defender" —
    // must intercept before continuous clause parsing which would incorrectly
    // extract "defender" as an AddKeyword from "didn't have defender".
    if let Some(clause) = try_parse_can_attack_with_defender(text, ctx) {
        return Some(subject_predicate_ast_from_clause(
            text,
            clause,
            |effect, duration, sub_ability, _onset| PredicateAst::Restriction {
                effect,
                duration,
                sub_ability,
            },
            ctx,
        ));
    }

    // CR 702.11e + CR 702.18a: "[subject] can be the target[s] of spells and
    // abilities [you control] as though it/they didn't have hexproof/shroud" —
    // must intercept before continuous clause parsing, which would extract the
    // quality word as an `AddKeyword` from "didn't have hexproof" and grant the
    // very keyword the clause says to ignore.
    if let Some(clause) = try_parse_targeting_bypass_clause(text) {
        return Some(subject_predicate_ast_from_clause(
            text,
            clause,
            |effect, duration, sub_ability, _onset| PredicateAst::Restriction {
                effect,
                duration,
                sub_ability,
            },
            ctx,
        ));
    }

    // CR 509.1a + CR 509.1b: "can block an additional creature [this turn]" —
    // must intercept before continuous clause parsing which cannot produce the
    // ExtraBlockers static mode from the predicate text.
    if let Some(clause) = try_parse_can_block_additional(text, ctx) {
        return Some(subject_predicate_ast_from_clause(
            text,
            clause,
            |effect, duration, sub_ability, _onset| PredicateAst::Restriction {
                effect,
                duration,
                sub_ability,
            },
            ctx,
        ));
    }

    // CR 701.15a: "it's goaded [duration]" / "it is goaded [duration]" — copula +
    // past-participle state assignment. The contraction "it's" fuses subject +
    // copula and cannot be split by `find_predicate_start`, so intercept the
    // pattern early. With a stated duration, "it" naming the chain's object
    // (Jon Irenicus) and the plural "they" (Dack Fayden, Helping Hand) lower to
    // the `Goaded` graft over the anaphor; any other "it" lowers to
    // `Effect::Goad` with the pronoun-resolved target (Vislor Turlough). Covers
    // any future card that sets the goaded state via copula rather than the
    // imperative "goad it".
    if let Some(clause) = try_parse_copula_goaded_clause(text, ctx) {
        return Some(subject_predicate_ast_from_clause(
            text,
            clause,
            // CR 701.15b: goaded is a designation, not a characteristic (CR 109.3),
            // so the copula here states no CR 611.2e "is [characteristic]" onset.
            |effect, duration, _sub_ability, _onset| PredicateAst::Continuous {
                effect,
                duration,
                sub_ability: None,
                onset: ContinuousEffectOnset::WhenFollowed,
            },
            ctx,
        ));
    }

    // CR 608.2c: keep both subjects of a shared P/T change before the generic
    // continuous clause takes only the first conjunct (issue #4727).
    if let Some(clause) = try_parse_target_and_relative_pump_clause(text, ctx) {
        return Some(clause);
    }

    if let Some(clause) = try_parse_subject_additive_type_clause(text, ctx) {
        return Some(clause);
    }

    // Runs before the continuous arm, which would otherwise take "your life total"
    // as a subject and harvest a later conjunct's keywords onto it.
    if let Some(clause) = try_parse_life_lock_clause(text, ctx) {
        return Some(subject_predicate_ast_from_clause(
            text,
            clause,
            |effect, duration, sub_ability, _onset| PredicateAst::Restriction {
                effect,
                duration,
                sub_ability,
            },
            ctx,
        ));
    }

    if let Some(clause) = try_parse_subject_continuous_clause(text, ctx) {
        return Some(subject_predicate_ast_from_clause(
            text,
            clause,
            |effect, duration, sub_ability, onset| PredicateAst::Continuous {
                effect,
                duration,
                sub_ability,
                onset,
            },
            ctx,
        ));
    }

    // CR 613.4b + CR 613.1f: "[subject]'s base power and toughness become N/M and
    // (it/they) gain(s) <keywords>" — set-base-P/T + keyword grant on the
    // possessor, no type change. Must run before `try_parse_subject_become_clause`
    // (which assumes the verb "become" acts on the permanent's type, not its P/T).
    // Returns a fully-built `ClauseAst` because the possessive subject ("~'s base
    // power and toughness") cannot be re-derived by `find_predicate_start`.
    if let Some(clause) = try_parse_subject_base_pt_set_clause_ast(text, ctx) {
        return Some(clause);
    }

    // CR 611.3 + CR 105.2 + CR 305.7: "all <X> become <P> and all <Y> become <Q>"
    // — a compound-quantified dual-subject become effect (Nightcreep: "all
    // creatures become black and all lands become Swamps"). Each conjunct carries
    // its own subject and predicate; must run before `try_parse_subject_become_clause`,
    // which would claim only the first conjunct and drop the second into the
    // static description. Sibling of the compound-subject static handlers in
    // `oracle_static/type_change.rs` (#5219 class).
    if let Some(clause) = try_parse_compound_all_subjects_become_clause(text, ctx) {
        return Some(subject_predicate_ast_from_clause(
            text,
            clause,
            |effect, duration, sub_ability, onset| PredicateAst::Become {
                effect,
                duration,
                sub_ability,
                onset,
            },
            ctx,
        ));
    }

    if let Some(clause) = try_parse_subject_become_clause(text, ctx) {
        return Some(subject_predicate_ast_from_clause(
            text,
            clause,
            |effect, duration, sub_ability, onset| PredicateAst::Become {
                effect,
                duration,
                sub_ability,
                onset,
            },
            ctx,
        ));
    }

    // CR 205.4b + CR 611.2a: one-shot supertype removal — "target <filter> isn't
    // / is not / is no longer <supertype>", the RemoveSupertype sibling of the
    // "becomes <supertype>" AddSupertype one-shot above (Arcum's Weathervane,
    // Thermal Flux). Runs after the become arm because its subject is always
    // targeted, never a carried-over conjunct.
    if let Some(ast) = try_parse_subject_supertype_removal_clause(text, ctx) {
        return Some(ast);
    }

    // CR 509.1b + CR 611.2c: "<source> and up to N other target creature(s) can't
    // be blocked this turn" (Martha Jones) — conjoined-subject evasion grant.
    // Builds its own ClauseAst (with the source as the primary subject and the
    // targeted creature as a sub_ability) so the secondary target/multi_target
    // does not leak onto the source grant. Must run before the generic
    // restriction split, which can't resolve the compound subject.
    if let Some(ast) = try_parse_source_and_other_restriction_clause(text, ctx) {
        return Some(ast);
    }

    if let Some(clause) = try_parse_subject_restriction_clause(text, ctx) {
        return Some(subject_predicate_ast_from_clause(
            text,
            clause,
            |effect, duration, sub_ability, _onset| PredicateAst::Restriction {
                effect,
                duration,
                sub_ability,
            },
            ctx,
        ));
    }

    if let Some(stripped) = strip_subject_clause(text) {
        let subject_text = extract_subject_text(text)?;
        // Issue #6965: an unbindable subject stays UNBOUND. It used to become
        // `TargetFilter::Any` here, which broadcast the predicate over every
        // permanent; see `SubjectPhraseAst::affected`. This is the arm that
        // matters — `ImperativeFallback` is the only predicate kind that applies
        // the subject filter, so it is the one that fails closed on `None`.
        let mut application =
            parse_attachment_host_possessor_sacrifice(&subject_text, &stripped, ctx)
                .or_else(|| parse_subject_application(&subject_text, ctx));
        // CR 608.2d + CR 115.1: "target opponent may <action>" and the causative
        // "target opponent may have <you | ~> …" both make this clause optional
        // for the announced target opponent (CR 608.2d). The subject text alone
        // cannot tell either from shape 3 ("target opponent may exile …"),
        // since all present the identical subject `"target opponent may"` to
        // `parse_subject_application`, so the witness reads the WHOLE printed
        // clause through the shared `classify_targeted_opponent_may` authority.
        // `is_optional` is only ever raised here, never cleared, so a
        // pre-existing optional subject stays optional.
        if classify_targeted_opponent_may(&text.to_lowercase()).is_some() {
            if let Some(application) = application.as_mut() {
                application.is_optional = true;
            }
        }
        // Diagnostics: when the subject is unbound the whole clause is the gap,
        // so carry the WHOLE printed clause as the fragment. The stripped
        // predicate alone would hide the subject that actually failed, which is
        // the one thing a reader of the coverage report needs to see.
        let predicate_text = if application.is_some() {
            stripped
        } else {
            text.to_string()
        };
        return Some(ClauseAst::SubjectPredicate {
            subject: Box::new(subject_phrase_ast(application)),
            predicate: Box::new(PredicateAst::ImperativeFallback {
                text: predicate_text,
            }),
        });
    }

    None
}

/// CR 303.4b + CR 301.5f: "enchanted/equipped <type>'s controller sacrifices
/// it". The host is the attached permanent, which is no target (CR 115.10a);
/// its controller acts on it. Every other predicate declines.
fn parse_attachment_host_possessor_sacrifice(
    subject: &str,
    predicate: &str,
    ctx: &ParseContext,
) -> Option<SubjectApplication> {
    let predicate_lower = predicate.to_lowercase();
    all_consuming((
        alt((tag::<_, _, OracleError<'_>>("sacrifices"), tag("sacrifice"))),
        tag(" "),
        nom_primitives::parse_object_recipient_pronoun,
        opt(tag(".")),
    ))
    .parse(predicate_lower.as_str())
    .ok()?;
    // The noun is split off first: `parse_target` reads "enchanted permanent's
    // controller" whole, as a player.
    let lower = subject.to_lowercase();
    let (_, noun) = all_consuming(alt((
        terminated(
            take_until::<_, _, OracleError<'_>>("'s controller"),
            tag("'s controller"),
        ),
        terminated(
            take_until("\u{2019}s controller"),
            tag("\u{2019}s controller"),
        ),
    )))
    .parse(lower.as_str())
    .ok()?;
    let (host, remainder) =
        parse_target_with_ctx(subject.get(..noun.len())?, &mut ctx.clone_throwaway());
    (remainder.trim().is_empty() && host.contains_source_attachment_host()).then_some(
        SubjectApplication {
            affected: TargetFilter::ParentTargetController,
            target: Some(host),
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        },
    )
}

fn subject_predicate_ast_from_clause<F>(
    text: &str,
    clause: ParsedEffectClause,
    build_predicate: F,
    ctx: &mut ParseContext,
) -> ClauseAst
where
    F: FnOnce(
        Effect,
        Option<Duration>,
        Option<Box<AbilityDefinition>>,
        ContinuousEffectOnset,
    ) -> PredicateAst,
{
    // Issue #6965: an unbindable subject stays UNBOUND (see
    // `SubjectPhraseAst::affected`); it used to become `TargetFilter::Any`.
    // Both halves can fail: `extract_subject_text` returns `None` when
    // `find_predicate_start` found no verb at all, and the previous
    // `.unwrap_or_default()` then handed `parse_subject_application` an EMPTY
    // string, which it rejects — so that path reached the same fabricated
    // filter by a second route.
    //
    // `build_predicate` here only ever produces `Continuous` / `Become` /
    // `Restriction` (every caller in this module does), and those three lower
    // the effect their own clause parser already built — they never read
    // `affected`. So `None` is inert on this path rather than a new gap; the
    // point of carrying it is that a future predicate kind which DOES read the
    // filter cannot silently inherit a permissive default.
    let application = extract_subject_text(text).and_then(|subject_text| {
        parse_subject_application_for(&subject_text, ctx, AnaphorConsumer::AffectedObject)
    });

    ClauseAst::SubjectPredicate {
        subject: Box::new(subject_phrase_ast(application)),
        predicate: Box::new(build_predicate(
            clause.effect,
            clause.duration,
            clause.sub_ability,
            clause.entry_onset,
        )),
    }
}

fn extract_subject_text(text: &str) -> Option<String> {
    let verb_start = find_predicate_start(text)?;
    // CR 608.2c: drop the additive "also" connector (see
    // `strip_trailing_additive_adverb`) so the re-extracted subject phrase used
    // by `subject_predicate_ast_from_clause` matches the one parsed inside
    // `try_parse_subject_continuous_clause`. Without this the AST subject falls
    // back to `TargetFilter::Any` (broadcasting the grant to every permanent).
    let subject = strip_trailing_additive_adverb(text[..verb_start].trim());
    if subject.is_empty() {
        None
    } else {
        Some(subject.to_string())
    }
}

fn try_parse_subject_additive_type_clause(text: &str, ctx: &mut ParseContext) -> Option<ClauseAst> {
    type VE<'a> = OracleError<'a>;

    if let Some(clause) = try_parse_contracted_subject_additive_type_clause(text, ctx) {
        return Some(clause);
    }
    if let Some(clause) = try_parse_plural_arrival_type_clause(text, ctx) {
        return Some(clause);
    }

    let lower = text.to_lowercase();
    let (subject_lower, predicate_lower) = nom_primitives::scan_split_at_phrase(&lower, |i| {
        alt((tag::<_, _, VE>("are "), tag::<_, _, VE>("is "))).parse(i)
    })?;
    let subject_text = text[..subject_lower.len()].trim();
    if subject_text.eq_ignore_ascii_case("you") {
        return None;
    }
    let predicate = &text[text.len() - predicate_lower.len()..];
    let application = additive_type_subject_application(subject_text, ctx)?;
    let clause = build_additive_type_continuous_clause(&application, predicate)?;

    Some(ClauseAst::SubjectPredicate {
        subject: Box::new(SubjectPhraseAst {
            affected: Some(application.affected),
            target: application.target,
            multi_target: application.multi_target,
            inherits_parent: application.inherits_parent,
            is_optional: application.is_optional,
            player_anaphor: application.player_anaphor,
        }),
        predicate: Box::new(PredicateAst::Continuous {
            effect: clause.effect,
            duration: clause.duration,
            sub_ability: clause.sub_ability,
            // CR 611.2e: the copula "is/are … in addition" applies with the entry.
            onset: predicate_onset(predicate_lower),
        }),
    })
}

fn try_parse_plural_arrival_type_clause(text: &str, ctx: &ParseContext) -> Option<ClauseAst> {
    let affected = ctx.prior_battlefield_arrivals.clone()?;
    let lower = text.to_lowercase();
    let (_, descriptor) = nom_on_lower(text, &lower, |input| {
        value(
            (),
            (
                tag("they"),
                alt((
                    tag(" are "),
                    preceded(nom_condition::parse_apostrophe, tag("re ")),
                )),
                not(alt((tag("a "), tag("an ")))),
            ),
        )
        .parse(input)
    })?;
    let application = subject_filter_application(affected, false)?;
    let predicate = format!("are {descriptor}");
    let clause = build_additive_type_continuous_clause(&application, &predicate).or_else(|| {
        let modifications = parse_replacement_type_with_quoted_ability(descriptor)?;
        Some(build_permanent_subject_clause(
            &application,
            &predicate,
            modifications,
        ))
    })?;

    Some(ClauseAst::SubjectPredicate {
        subject: Box::new(subject_phrase_ast(Some(application))),
        predicate: Box::new(PredicateAst::Continuous {
            effect: clause.effect,
            duration: clause.duration,
            sub_ability: clause.sub_ability,
            // CR 400.7j + CR 611.2e: the copula describes only the arrivals, with entry.
            onset: ContinuousEffectOnset::WithEntry,
        }),
    })
}

fn try_parse_contracted_subject_additive_type_clause(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ClauseAst> {
    let lower = text.to_lowercase();
    let ((pronoun, article), descriptor) = nom_on_lower(text, &lower, |input| {
        let (input, pronoun) = alt((
            value(ContractedSubjectPronoun::It, tag("it")),
            value(ContractedSubjectPronoun::He, tag("he")),
            value(ContractedSubjectPronoun::She, tag("she")),
        ))
        .parse(input)?;
        let (input, _) = alt((tag("'"), tag("’"))).parse(input)?;
        let (input, _) = tag("s ").parse(input)?;
        let (input, article) =
            alt((value("an ", tag("an ")), value("a ", tag("a ")))).parse(input)?;
        Ok((input, (pronoun, article)))
    })?;
    let subject_text = match pronoun {
        ContractedSubjectPronoun::It => "it",
        ContractedSubjectPronoun::He => "he",
        ContractedSubjectPronoun::She => "she",
    };
    let rest_original = format!("{article}{descriptor}");
    let predicate = format!("is {rest_original}");
    let application = additive_type_subject_application(subject_text, ctx)?;

    // CR 205.1a + CR 205.1b + CR 613.1d + CR 611.2a + CR 400.7 + CR 603.6:
    // type-REPLACEMENT copula — "It's a Treasure artifact with '<ability>', and it
    // loses all other card types" (Vraska, the Silencer). The "loses all other card
    // types" tail (kept attached to the copula by the sequence splitter) routes this
    // to the shared `SetCardTypes` + subtype + granted-ability builder — the same
    // modifications the copy path already emits (Shelob) — reused here on the
    // subject-copula path. Tried BEFORE the additive form because the replacement
    // tail must win over the type-addition reading (mirrors the copy-path ordering
    // in `parse_except_body`). Like the animation arm below, this anaphor names the
    // object the PRECEDING clause returned (a reanimated card), never the source
    // permanent, so gate on a real prior referent (`ParentTarget`, or the
    // `TriggeringSource` that was returned by a dies-trigger reanimate) and decline
    // `SelfRef` so a source-permanent misbind honest-defers instead. Installed as an
    // indefinite continuous effect that ends when the returned object leaves play
    // (CR 611.2a: no stated duration; CR 400.7: a new object on re-entry is not the
    // same object — mirrors `install_aura_continuous_effect`).
    if let Some((_, modifications)) =
        super::become_copy_except::parse_its_a_type_loses_others(&lower)
    {
        let affected = static_affected_for_application(&application);
        if matches!(
            affected,
            TargetFilter::ParentTarget | TargetFilter::TriggeringSource
        ) {
            return Some(ClauseAst::SubjectPredicate {
                subject: Box::new(SubjectPhraseAst {
                    affected: Some(application.affected.clone()),
                    target: application.target.clone(),
                    multi_target: application.multi_target.clone(),
                    inherits_parent: application.inherits_parent,
                    is_optional: application.is_optional,
                    player_anaphor: application.player_anaphor,
                }),
                predicate: Box::new(PredicateAst::Become {
                    effect: Effect::GenericEffect {
                        static_abilities: vec![StaticDefinition::continuous()
                            .affected(affected)
                            .modifications(modifications)
                            .description(predicate.clone())],
                        duration: Some(Duration::UntilHostLeavesPlay),
                        target: application.target.clone(),
                        end_cost: None,
                    },
                    duration: Some(Duration::UntilHostLeavesPlay),
                    sub_ability: None,
                    // CR 611.2e: the contracted copula "it's a …" is an "is" statement.
                    onset: ContinuousEffectOnset::WithEntry,
                }),
            });
        }
    }

    // CR 205.1b: additive form first — "it's a [type] in addition to its other
    // types" retains prior types (AddType/AddSubtype only).
    if has_in_addition_to_other_types(&predicate) {
        if let Some(clause) = build_additive_type_continuous_clause(&application, &predicate) {
            return Some(ClauseAst::SubjectPredicate {
                subject: Box::new(SubjectPhraseAst {
                    affected: Some(application.affected),
                    target: application.target,
                    multi_target: application.multi_target,
                    inherits_parent: application.inherits_parent,
                    is_optional: application.is_optional,
                    player_anaphor: application.player_anaphor,
                }),
                predicate: Box::new(PredicateAst::Continuous {
                    effect: clause.effect,
                    duration: clause.duration,
                    sub_ability: clause.sub_ability,
                    // CR 611.2e: the contracted copula "it's a …" is an "is" statement.
                    onset: ContinuousEffectOnset::WithEntry,
                }),
            });
        }
    }

    // CR 205.1a + CR 613.1d: non-additive animation — "it's a 3/3 Robot artifact
    // creature with flying" sets the referenced permanent's base P/T, card types,
    // and keywords. The copula "is" form is equivalent to the verb "become" here,
    // so reuse the shared animation builder rather than re-deriving the spec.
    // Routes through `build_become_clause`, which delegates to
    // `parse_animation_spec`/`animation_modifications`.
    //
    // Honest-bind gate: a non-additive animation joined by "and it's a …" /
    // ". It's a …" is an anaphor to the permanent the *preceding* clause acted
    // on (a returned/created object), never the source permanent itself. Only
    // emit when the subject application resolves to a real prior referent
    // (`ParentTarget` — set when the chain carries a typed referent the
    // `parent_target_available` ctx propagates onto the "it" anaphor). If it
    // would bind to `SelfRef` (no prior typed referent in scope — e.g. the
    // anaphoric "Return it … and it's a 3/3 …" or modal-else branch), decline so
    // the clause honest-defers to `Effect::unimplemented` rather than silently
    // animating the wrong object. The additive "… in addition to its other
    // types" form above is unaffected (it is a type *addition* and stays on the
    // referenced subject regardless).
    let affected = static_affected_for_application(&application);
    let binds_honestly = match pronoun {
        ContractedSubjectPronoun::It => matches!(affected, TargetFilter::ParentTarget),
        ContractedSubjectPronoun::He | ContractedSubjectPronoun::She => {
            matches!(affected, TargetFilter::SelfRef)
        }
    };
    if !binds_honestly {
        return None;
    }
    let become_predicate = format!("becomes {rest_original}");
    let mut clause = build_become_clause(application.clone(), &become_predicate, ctx)?;
    // CR 205.1a: an explicit gendered contracted copula is a type-setting
    // instruction, not an additive animation shorthand. Preserve supertypes
    // such as Legendary, but replace the core card-type set ("She's a land" ->
    // Land, not Creature Land). A written card type is already set by the
    // animation builder; this loop also covers an inferred Creature, which the
    // context-sensitive `it's` branch leaves additive (Sauron, Dino Devotee).
    // Explicit "in addition" returned above for every pronoun.
    if matches!(
        pronoun,
        ContractedSubjectPronoun::He | ContractedSubjectPronoun::She
    ) {
        if let Effect::GenericEffect {
            static_abilities, ..
        } = &mut clause.effect
        {
            for definition in static_abilities {
                let mut core_types = Vec::new();
                let mut first_core_type_index = None;
                for (index, modification) in definition.modifications.iter().enumerate() {
                    if let ContinuousModification::AddType { core_type } = modification {
                        first_core_type_index.get_or_insert(index);
                        core_types.push(*core_type);
                    }
                }
                if let Some(index) = first_core_type_index {
                    definition.modifications.retain(|modification| {
                        !matches!(modification, ContinuousModification::AddType { .. })
                    });
                    definition.modifications.insert(
                        index.min(definition.modifications.len()),
                        ContinuousModification::SetCardTypes { core_types },
                    );
                }
            }
        }
    }
    Some(ClauseAst::SubjectPredicate {
        subject: Box::new(SubjectPhraseAst {
            affected: Some(application.affected),
            target: application.target,
            multi_target: application.multi_target,
            inherits_parent: application.inherits_parent,
            is_optional: application.is_optional,
            player_anaphor: application.player_anaphor,
        }),
        predicate: Box::new(PredicateAst::Become {
            effect: clause.effect,
            duration: clause.duration,
            sub_ability: clause.sub_ability,
            // CR 611.2e: the contracted copula ("it's a 3/3 …", "she's a land …") is an
            // "is" statement, so it applies with the entry even though it lowers through
            // the shared "becomes" animation builder.
            onset: ContinuousEffectOnset::WithEntry,
        }),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContractedSubjectPronoun {
    It,
    He,
    She,
}

fn try_parse_subject_continuous_clause(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    let verb_start = find_predicate_start(text)?;
    // CR 608.2c: An additive "also" sitting between a filter subject and its
    // continuous verb ("Kithkin creatures you control *also* gain first strike
    // until end of turn") is a natural-language connector with no semantic
    // weight — it chains this grant onto a preceding effect (the pump in
    // "creatures you control get +1/+0 ... . <subtype> creatures you control
    // also gain <keyword> ..."). Strip it so the residual filter subject routes
    // through the standard subject grammar; without the strip the trailing
    // "also" leaks into `parse_target`, which rejects the subject and drops the
    // whole grant to `Effect::Unimplemented`. Mirrors the self-ref additive
    // strip in `parse_effect_clause_inner` ("~ also gains ...").
    let subject = strip_trailing_additive_adverb(text[..verb_start].trim());
    let predicate = text[verb_start..].trim();
    // CR 109.5: "you" as a player subject never participates in continuous-
    // clause parsing — the predicate is always an imperative effect (draw,
    // gain life, get an emblem with, phase out, …). Routing "you" through
    // the continuous arm misclassifies imperatives like "you get an emblem
    // with \"…\"" as `get +X/+X`-style P/T modifications.
    if subject.eq_ignore_ascii_case("you") {
        return None;
    }
    // CR 611.2e: the predicate's verb form ("is/has" vs "gains/gets") decides when the
    // clause's continuous effect starts relative to an entry of the same resolution.
    let onset = predicate_onset(&predicate.to_lowercase());
    if let Some(mut clause) = try_parse_additive_type_continuous_clause(subject, predicate, ctx) {
        clause.entry_onset = onset;
        return Some(clause);
    }
    let application = parse_subject_application_for(subject, ctx, AnaphorConsumer::AffectedObject)?;
    let mut clause = build_continuous_clause(
        application,
        predicate,
        ctx,
        clause_names_deferred_parser(text),
    )?;
    clause.entry_onset = onset;
    Some(clause)
}

/// CR 611.2e + CR 205.1b: the onset a subject-predicate continuous clause states. `WithEntry` when
/// any conjunct of the predicate opens with the "is/has" form (is, are, has, have, isn't, aren't,
/// is not, is no longer, doesn't have, don't have, does not have, do not have) — at the predicate
/// start, after "and ", or after a word that ends with ", " (optionally followed by "and ") —
/// outside double-quoted ability text; the "still a [type]" retention qualifier (CR 205.1b) and
/// the goaded designation (CR 701.15b) are not such statements. Otherwise `WhenFollowed`. A clause
/// mixing an "is/has" conjunct with a "gains/gets" conjunct is `WithEntry`: it lowers to one
/// instruction with one observation point, and the "is/has" part must apply with the entry. Enter
/// observers then also see the "gains" part; that over-exposure is a known limitation of having one
/// observation point per instruction.
///
/// Also the authority for the token-anaphor rewrite in `lower.rs`
/// (`rewrite_populated_anaphor_in_def`), which reads the verb phrase that follows "the token(s)".
pub(super) fn predicate_onset(predicate_lower: &str) -> ContinuousEffectOnset {
    let text = nom_primitives::strip_double_quoted_spans(predicate_lower);
    let leading = copular_conjunct_verb(&text).is_ok();
    if leading || nom_primitives::scan_at_word_boundaries(&text, conjunct_copula).is_some() {
        ContinuousEffectOnset::WithEntry
    } else {
        ContinuousEffectOnset::WhenFollowed
    }
}

/// CR 611.2e: the "is/has" verb that opens a conjunct ("is", "has", "doesn't have", …), not
/// followed by the CR 205.1b "still" retention qualifier or the CR 701.15b goaded designation.
fn copular_conjunct_verb(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        terminated(
            alt((
                tag("is no longer "),
                tag("is not "),
                recognize((nom_condition::parse_isnt, tag(" "))),
                recognize((tag("aren"), nom_condition::parse_apostrophe, tag("t "))),
                tag("is "),
                tag("are "),
                recognize((nom_condition::parse_doesnt, tag(" have "))),
                tag("does not have "),
                recognize((nom_condition::parse_dont, tag(" have "))),
                tag("do not have "),
                tag("has "),
                tag("have "),
            )),
            not(alt((tag("still "), tag("goaded")))),
        ),
    )
    .parse(input)
}

/// A later conjunct of a predicate that opens with an "is/has" verb: after "and ", or after a
/// word ending in ", " (optionally followed by "and ") — "gains haste, has base power …".
fn conjunct_copula(input: &str) -> OracleResult<'_, ()> {
    alt((
        preceded(tag("and "), copular_conjunct_verb),
        preceded(
            (
                take_till1(|c: char| c == ' ' || c == ','),
                tag(", "),
                opt(tag("and ")),
            ),
            copular_conjunct_verb,
        ),
    ))
    .parse(input)
}

/// CR 611.3a + CR 702.16: A multi-clause conditional protection grant
/// ("creatures you control gain protection from white if you control a Plains,
/// from blue if you control an Island, ..., and from green if you control a
/// Forest" — Dominaria's Judgment). Must be tried on the FULL clause text before
/// the generic suffix-condition strip, which would peel only the final clause's
/// condition and collapse the rest. Splits subject from predicate and emits one
/// conditionally-gated grant per color.
pub(super) fn try_parse_conditional_protection_grant_clause(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    // CR 611.2a: "Until end of turn, creatures you control gain ..." carries a
    // leading duration ahead of the subject; peel it (propagating the duration)
    // so the subject grammar sees a bare "creatures you control" subject.
    let (text, leading_duration) = strip_leading_duration(text);
    let verb_start = find_predicate_start(text)?;
    let subject = text[..verb_start].trim();
    let predicate = text[verb_start..].trim();
    if subject.eq_ignore_ascii_case("you") {
        return None;
    }
    let application = parse_subject_application_for(subject, ctx, AnaphorConsumer::AffectedObject)?;
    build_conditional_protection_grant_clause(&application, predicate, leading_duration)
}

/// CR 611.3a + CR 702.16: Build one conditional continuous protection grant per
/// "from `<color>` if you control a `<land>`" clause (Dominaria's Judgment), so
/// each color's protection is gated on its own land condition rather than the
/// whole grant sharing only the final clause's condition.
fn build_conditional_protection_grant_clause(
    application: &SubjectApplication,
    predicate: &str,
    leading_duration: Option<Duration>,
) -> Option<ParsedEffectClause> {
    let (without_duration, trailing_duration) = super::strip_trailing_duration(predicate);
    let grants =
        crate::parser::oracle_static::parse_conditional_protection_grant_list(without_duration)?;
    let duration = leading_duration.or(trailing_duration);
    let affected = static_affected_for_application(application);
    let static_abilities = grants
        .into_iter()
        .map(|(target, condition)| {
            let def = StaticDefinition::continuous()
                .affected(affected.clone())
                .modifications(vec![ContinuousModification::AddKeyword {
                    keyword: crate::types::keywords::Keyword::Protection(target),
                }]);
            // The final grant's condition may have been peeled one layer up and
            // is re-applied to it after this clause returns; emit it unconditioned.
            match condition {
                Some(cond) => def.condition(cond),
                None => def,
            }
        })
        .collect();
    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::GenericEffect {
            static_abilities,
            duration: duration.clone(),
            target: application.target.clone(),
            end_cost: None,
        },
        duration,
        sub_ability: None,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

fn additive_type_subject_application(
    subject: &str,
    ctx: &mut ParseContext,
) -> Option<SubjectApplication> {
    let (parsed_subject, rest) =
        parse_target_with_ctx(subject, &mut ctx.clone_player_antecedents());
    if rest.trim().is_empty()
        && matches!(
            parsed_subject,
            TargetFilter::TrackedSet { .. } | TargetFilter::TrackedSetFiltered { .. }
        )
    {
        return subject_filter_application(parsed_subject, false);
    }

    parse_subject_application_for(subject, ctx, AnaphorConsumer::AffectedObject)
}

fn try_parse_additive_type_continuous_clause(
    subject: &str,
    predicate: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    let application = additive_type_subject_application(subject, ctx)?;
    build_additive_type_continuous_clause(&application, predicate)
}

/// CR 205.1b + CR 613.1d: the continuous clause of a predicate that grants types "in addition to"
/// the subject's others. The additive-type reader decides whether the predicate is such a grant and
/// reads it from its copula on ("is a Wall in addition to its other creature types and has
/// defender"). A predicate led by another verb ("has flying and is an Angel in addition to its other
/// types") also grants what precedes the copula, so the whole-predicate reader reads that one.
fn build_additive_type_continuous_clause(
    application: &SubjectApplication,
    predicate: &str,
) -> Option<ParsedEffectClause> {
    // CR 707.9: A copy's `, except <body>` clause (Sarkhan, Soul Aflame — "become
    // a copy of it until end of turn, except its name is ~ and it's legendary in
    // addition to its other types") owns any "in addition to its other types"
    // tail. That supertype belongs in the `BecomeCopy` additional_modifications
    // produced by `become_copy_except`, not a standalone additive-type static —
    // so decline here (letting the copy parser win) rather than let the scanned
    // `is` inside "its name is ~" be read as this clause's copula verb.
    let predicate_lower = predicate.to_lowercase();
    if nom_primitives::split_once_on(&predicate_lower, ", except").is_ok() {
        return None;
    }
    // CR 205.1b + CR 613.1d: this read decides whether the clause is an additive type grant.
    let additive = parse_additive_type_clause_modifications(predicate)?;
    let copula_led = alt((tag::<_, _, OracleError<'_>>("are "), tag("is ")))
        .parse(predicate_lower.as_str())
        .is_ok();
    // CR 613.1f + CR 613.4c: that reader starts at the copula, so a predicate led by another verb
    // ("has flying and is an Angel in addition to …") goes to the whole-predicate reader, which
    // reads each conjunct once, the type words included.
    let modifications = if copula_led {
        additive
    } else {
        parse_continuous_modifications(predicate)
    };
    if modifications.is_empty() {
        return None;
    }
    Some(build_permanent_subject_clause(
        application,
        predicate,
        modifications,
    ))
}

/// CR 611.2a + CR 611.2c: an unstated duration lasts indefinitely for the
/// objects bound when the effect begins.
fn build_permanent_subject_clause(
    application: &SubjectApplication,
    predicate: &str,
    modifications: Vec<ContinuousModification>,
) -> ParsedEffectClause {
    let affected = static_affected_for_application(application);

    ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::continuous()
                .affected(affected)
                .modifications(modifications)
                .description(predicate.to_string())],
            duration: Some(Duration::Permanent),
            target: application.target.clone(),
            end_cost: None,
        },
        duration: Some(Duration::Permanent),
        sub_ability: None,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    }
}

/// CR 611.3 + CR 105.2 + CR 305.7: "all `<X>` become `<P>` and all `<Y>` become
/// `<Q>`" — compound-quantified dual-subject become. Nightcreep is the exemplar:
/// each conjunct applies its own subject-specific transformation (creatures →
/// black, lands → Swamp). Declines when fewer than two conjuncts resolve, when
/// any conjunct lacks a become verb, or when subjects share one predicate
/// ("all creatures and all lands become Swamps").
fn try_parse_compound_all_subjects_become_clause(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    let conjuncts = peel_compound_all_quantified_conjuncts(text)?;
    let mut static_abilities = Vec::new();
    let mut merged_duration = None;
    let mut merged_target = None;

    for conjunct in conjuncts {
        let conjunct_lower = conjunct.to_lowercase();
        let tp = TextPair::new(&conjunct, &conjunct_lower);
        let (subject_tp, predicate_tp) = tp
            .split_around(" becomes ")
            .or_else(|| tp.split_around(" become "))?;
        let predicate_with_verb = if nom_primitives::scan_contains(&conjunct_lower, " becomes ") {
            format!("becomes {}", predicate_tp.original.trim())
        } else {
            format!("become {}", predicate_tp.original.trim())
        };
        let predicate_lower = predicate_with_verb.to_lowercase();
        alt((tag::<_, _, OracleError<'_>>("become "), tag("becomes ")))
            .parse(predicate_lower.as_str())
            .ok()?;
        let affected = parse_continuous_subject_filter(subject_tp.original.trim())?;
        let application = SubjectApplication {
            affected,
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        };
        let clause = build_become_clause(application, &predicate_with_verb, ctx)?;
        let Effect::GenericEffect {
            static_abilities: mut defs,
            duration,
            target,
            ..
        } = clause.effect
        else {
            return None;
        };
        if merged_duration.is_none() {
            merged_duration = duration.or(clause.duration);
        }
        if merged_target.is_none() {
            merged_target = target;
        }
        static_abilities.append(&mut defs);
    }

    if static_abilities.len() < 2 {
        return None;
    }

    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::GenericEffect {
            static_abilities,
            duration: merged_duration.clone(),
            target: merged_target,
            end_cost: None,
        },
        duration: merged_duration,
        sub_ability: None,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

fn try_parse_subject_become_clause(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    let verb_start = find_predicate_start(text)?;
    let subject = text[..verb_start].trim();
    let predicate = deconjugate_verb(text[verb_start..].trim());
    let predicate_lower = predicate.to_lowercase();
    tag::<_, _, OracleError<'_>>("become ")
        .parse(predicate_lower.as_str())
        .ok()?;
    // CR 608.2c: a bare "becomes <descriptor>" conjunct (no leading subject) is
    // the second half of a compound-become instruction whose subject carried over
    // from the prior conjunct — Alacrian Armory's "that permanent becomes saddled
    // if it's a Mount and becomes an artifact creature if it's a Vehicle", where
    // the sequence splitter peels "becomes an artifact creature …" off as its own
    // chunk. Resolve the empty subject through the same context-dependent "it"
    // anaphor the explicit "it becomes …" form uses (parent target / triggering
    // source), so the second animation binds to the same object as the first.
    let application = if subject.is_empty() {
        parse_subject_application_for("it", ctx, AnaphorConsumer::AffectedObject)?
    } else {
        parse_subject_application_for(subject, ctx, AnaphorConsumer::AffectedObject)?
    };
    // CR 608.2c: "becomes a Construct ... and creatures you control gain trample" names a
    // second subject; only the first conjunct animates.
    if let Some(split) = split_new_subject_conjunct(&predicate, ctx) {
        let compound =
            build_become_clause(application.clone(), &split.head, ctx).and_then(|head| {
                attach_new_subject_conjunct(
                    head,
                    &application,
                    split,
                    ctx,
                    clause_names_deferred_parser(text),
                )
            });
        if compound.is_some() {
            return compound;
        }
    }
    build_become_clause(application, &predicate, ctx)
}

/// CR 205.4b + CR 611.2a: One-shot supertype REMOVAL on a targeted permanent —
/// "target <filter> isn't / is not / is no longer <supertype> [until end of
/// turn]". This is the inverse of the "target <filter> becomes <supertype>"
/// one-shot that [`build_become_clause`] already lowers (it emits
/// [`ContinuousModification::AddSupertype`]); this arm emits the sibling
/// [`ContinuousModification::RemoveSupertype`] into the SAME targeted
/// [`Effect::GenericEffect`] continuous grant, which `game/layers.rs` already
/// applies in both directions (CR 205.4 layer 4). Parser-only: no new effect
/// variant and no resolver path.
///
/// Anchored on the AddSupertype sibling that ships on the very same cards:
///   * Arcum's Weathervane pairs "{2}, {T}: Target snow land is no longer snow."
///     (this arm) with "{2}, {T}: Target nonsnow basic land becomes snow."
///     (already supported).
///   * Thermal Flux pairs the "isn't snow until end of turn" mode with the
///     already-supported "becomes snow until end of turn" mode.
///
/// Scoped strictly to the five CR 205.4a supertype words via `all_consuming`, so
/// the copula-negation core-type removal path ("target creature isn't a creature
/// until end of turn" -> `RemoveType`) is never claimed here, and gated on an
/// explicit target so anaphoric / self-referential copy-exception forms
/// ("it isn't legendary") do not match.
fn try_parse_subject_supertype_removal_clause(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ClauseAst> {
    let lower = text.to_lowercase();
    // The copula-negation seam. Keep recognition in the nom grammar and map the
    // remainder back to original case through `nom_on_lower`; the three copulas
    // are independent alternatives, not a full-string permutation list.
    let (subject_lower, predicate) = nom_on_lower(text, &lower, |input| {
        map(
            alt((
                terminated(
                    take_until::<_, _, OracleError<'_>>(" isn't "),
                    tag(" isn't "),
                ),
                terminated(
                    take_until::<_, _, OracleError<'_>>(" is no longer "),
                    tag(" is no longer "),
                ),
                terminated(
                    take_until::<_, _, OracleError<'_>>(" is not "),
                    tag(" is not "),
                ),
            )),
            str::to_owned,
        )
        .parse(input)
    })?;
    let subject = text[..subject_lower.len()].trim();
    if subject.is_empty() {
        return None;
    }
    // Peel a trailing duration ("until end of turn"); CR 611.2a: a one-shot type
    // change with no explicit duration is permanent.
    let (supertype_text, duration) = super::strip_trailing_duration(predicate.trim());
    let supertype_lower = supertype_text
        .trim()
        .trim_end_matches('.')
        .trim()
        .to_lowercase();
    let (_, supertype) = all_consuming(parse_supertype_word)
        .parse(supertype_lower.as_str())
        .ok()?;

    // Only a genuinely targeted subject reaches the shared AddSupertype runtime
    // as `ParentTarget`; decline anaphoric / self-referential subjects (no
    // target) so an out-of-context "it isn't legendary" cannot animate here.
    let application = parse_subject_application_for(subject, ctx, AnaphorConsumer::AffectedObject)?;
    application.target.as_ref()?;
    let affected = static_affected_for_application(&application);
    let duration = duration.or(Some(Duration::Permanent));
    let effect = Effect::GenericEffect {
        static_abilities: vec![StaticDefinition::continuous()
            .affected(affected)
            .modifications(vec![ContinuousModification::RemoveSupertype { supertype }])
            .description(text.to_string())],
        duration: duration.clone(),
        target: application.target.clone(),
        end_cost: None,
    };
    Some(ClauseAst::SubjectPredicate {
        subject: Box::new(SubjectPhraseAst {
            affected: Some(application.affected),
            target: application.target,
            multi_target: application.multi_target,
            inherits_parent: application.inherits_parent,
            is_optional: application.is_optional,
            player_anaphor: application.player_anaphor,
        }),
        predicate: Box::new(PredicateAst::Become {
            effect,
            duration,
            sub_ability: None,
            // CR 611.2e: "isn't / is not / is no longer <supertype>" states the permanent
            // doesn't have a characteristic, so it applies with the entry.
            onset: ContinuousEffectOnset::WithEntry,
        }),
    })
}

/// CR 208.1: which base characteristic(s) a "base power [and toughness] become"
/// clause overwrites. `set_power`/`set_toughness` are independent so the
/// power-only axis (Pupu UFO) and the both-axes axis (Moon Girl, Porcelain
/// Gallery, Sita Varma) share one parser rather than proliferating arms.
struct BasePtSetAxes {
    set_power: bool,
    set_toughness: bool,
}

/// CR 208.1: Parse the "base power [and [base] toughness]" characteristic axes
/// after the possessive marker, returning the axes and the remainder positioned
/// at the "become[s] " copula. Factored per the nom mandate so the optional
/// "base " on the second noun and the optional "and toughness" conjunct are each
/// a single combinator.
fn parse_base_pt_axes(input: &str) -> OracleResult<'_, BasePtSetAxes> {
    // CR 208.1: "base toughness" alone (toughness-only, symmetric with the
    // power-only axis) — Sentinel / Wall of Tombstones set base toughness without
    // touching base power. Tried first; it cannot shadow the both-axes form,
    // which always opens with "base power" ("base power and base toughness").
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("base toughness").parse(input) {
        return Ok((
            rest,
            BasePtSetAxes {
                set_power: false,
                set_toughness: true,
            },
        ));
    }
    let (input, _) = tag("base power").parse(input)?;
    let (input, toughness) =
        opt(alt((tag(" and base toughness"), tag(" and toughness")))).parse(input)?;
    Ok((
        input,
        BasePtSetAxes {
            set_power: true,
            set_toughness: toughness.is_some(),
        },
    ))
}

/// CR 208.4a + CR 613.4b: The dynamic-or-fixed value side of a "base power …
/// become[s] <value>" clause, resolved into per-axis layer-7b modifications.
enum BasePtSetValue {
    /// Fixed "N/M" — `SetPower`/`SetToughness`.
    Fixed { power: i32, toughness: i32 },
    /// Dynamic "[each] equal to <quantity>" — `SetPowerDynamic`/`SetToughnessDynamic`.
    Dynamic(QuantityExpr),
    /// Split dynamic values per axis — Amplifire ("becomes twice that card's power
    /// and its base toughness becomes twice that card's toughness").
    SplitDynamic {
        power: QuantityExpr,
        toughness: QuantityExpr,
    },
}

/// CR 208.4a + CR 613.4b: Parse the value following the "become[s] " copula of a base-P/T-set
/// clause. Tries the fixed "N/M" form first (so "6/6" is not mis-routed through
/// the quantity grammar), then a paired "<X>'s power and toughness" referent
/// (splitting into independent per-axis quantities reading the same object —
/// Galion, Elvenking's Butler: "Its base power and toughness become equal to
/// ~'s power and toughness"), then the single-quantity dynamic "[each] equal to
/// <quantity>" form, which routes through the shared CDA quantity grammar so
/// every recognized count/aggregate/possessive-power phrase composes ("the
/// number of Towns you control", "~'s power", …).
fn parse_base_pt_set_value(remainder: &str) -> Option<(BasePtSetValue, &str)> {
    if let Some((power, toughness, after_pt)) =
        super::animation::parse_fixed_become_pt_prefix(remainder)
    {
        return Some((BasePtSetValue::Fixed { power, toughness }, after_pt));
    }
    // CR 208.4a + CR 613.4b: "[each] equal to <quantity>" dynamic value. "each equal to" and
    // "equal to" are the two surface forms (each/each-not are not independent
    // axes here — the optional "each " is the only variation).
    let lower = remainder.to_lowercase();
    // Return `()` (owned) from the closure so its result does not borrow the
    // temporary `lower`; `nom_on_lower` hands back the post-match remainder in
    // original case.
    let (_, after_copula) = nom_on_lower(remainder, &lower, |i| {
        let (i, _) = opt(tag::<_, _, OracleError<'_>>("each ")).parse(i)?;
        value((), tag::<_, _, OracleError<'_>>("equal to ")).parse(i)
    })?;
    let tail = after_copula.trim().trim_end_matches('.').trim();
    // CR 208.4a + CR 613.4b: a paired referent ("<X>'s power and toughness" / "the power and
    // toughness of <X>") splits into independent per-axis quantities reading
    // the same object — shares the transitive "change ... to" frame's building
    // block (`parse_pt_pair_referent`) rather than re-deriving the
    // possessive/inverted-genitive referent grammar for the copula frame.
    if let Some((power, toughness)) = parse_pt_pair_referent(tail) {
        return Some((BasePtSetValue::SplitDynamic { power, toughness }, ""));
    }
    let expr = oracle_quantity::parse_cda_quantity(tail)
        .or_else(|| oracle_quantity::parse_event_context_quantity(tail))?;
    Some((BasePtSetValue::Dynamic(expr), ""))
}

/// CR 208.4a + CR 613.4b: Parse the copula that separates a base-P/T subject from
/// its value. The intransitive "become[s] " form and the transitive
/// "change … to " form (Riptide Mangler, Shape Stealer, Halfdane) share one
/// downstream value/emission path; `is_change` selects the token so the two
/// surface verbs are a single parameterized copula rather than duplicated arms.
fn parse_base_pt_copula(input: &str, is_change: bool) -> OracleResult<'_, ()> {
    if is_change {
        value((), tag(" to ")).parse(input)
    } else {
        value((), (tag(" become"), opt(tag("s")), tag(" "))).parse(input)
    }
}

/// CR 208.4a + CR 613.4b: value side of the transitive "change <subject>'s base
/// power [and toughness] to <value>" frame. Unlike the "become[s] equal to"
/// copula, the "change … to" frame introduces the value with a bare " to ", so
/// the value is a fixed "N/M" (Brine Hag), a paired "<X>'s power and toughness"
/// referent (Shape Stealer, Halfdane), or a bare single-axis quantity (Riptide
/// Mangler). Each form routes to the exact same building block the copula form
/// uses — no value grammar is duplicated.
fn parse_change_base_pt_value(remainder: &str) -> Option<(BasePtSetValue, &str)> {
    if let Some((power, toughness, after)) =
        super::animation::parse_fixed_become_pt_prefix(remainder)
    {
        return Some((BasePtSetValue::Fixed { power, toughness }, after));
    }
    if let Some((power, toughness)) = parse_pt_pair_referent(remainder) {
        return Some((BasePtSetValue::SplitDynamic { power, toughness }, ""));
    }
    let tail = remainder.trim().trim_end_matches('.').trim();
    let expr = parse_base_pt_axis_quantity(tail)?;
    Some((BasePtSetValue::Dynamic(expr), ""))
}

/// CR 208.4a + CR 613.4b: Resolve a paired "<X>'s power and toughness" / "the power and
/// toughness of <X>" referent into its two single-axis quantities, both reading
/// the same object `X` (its power feeds base power, its toughness feeds base
/// toughness). Rather than duplicate the referent-scope grammar (event-context
/// "that creature", "target creature", source), each axis is resolved by feeding
/// the reconstructed single-axis phrase back through `parse_base_pt_axis_quantity`
/// — the same combinator the copula form already uses — so every recognized
/// referent scope composes automatically.
fn parse_pt_pair_referent(tail: &str) -> Option<(QuantityExpr, QuantityExpr)> {
    let trimmed = tail.trim().trim_end_matches('.').trim();
    let lower = trimmed.to_lowercase();

    // Possessive: "<X>'s power and toughness" (ASCII or Unicode apostrophe).
    // Capture the possessor with nom `take_until` up to the "'s power and
    // toughness" tail (prefix-oriented, mirroring the possessive subject
    // grammar), requiring the tail to consume the remainder so only a genuine
    // suffix matches. `apostrophe` re-attaches the possessive marker when
    // reconstructing each single-axis referent.
    for (marker, apostrophe) in [
        ("'s power and toughness", "'s"),
        ("\u{2019}s power and toughness", "\u{2019}s"),
    ] {
        if let Ok((rest_lower, possessor_lower)) =
            (take_until::<_, _, OracleError<'_>>(marker), tag(marker))
                .map(|(possessor, _)| possessor)
                .parse(lower.as_str())
        {
            if !rest_lower.is_empty() {
                continue;
            }
            let possessor = &trimmed[..possessor_lower.len()];
            let power = parse_base_pt_axis_quantity(&format!("{possessor}{apostrophe} power"))?;
            let toughness =
                parse_base_pt_axis_quantity(&format!("{possessor}{apostrophe} toughness"))?;
            return Some((power, toughness));
        }
    }

    // Inverted genitive: "the power and toughness of <X>".
    if let Ok((rest, _)) =
        tag::<_, _, OracleError<'_>>("the power and toughness of ").parse(lower.as_str())
    {
        let object = &trimmed[trimmed.len() - rest.len()..];
        let power = parse_base_pt_axis_quantity(&format!("the power of {object}"))?;
        let toughness = parse_base_pt_axis_quantity(&format!("the toughness of {object}"))?;
        return Some((power, toughness));
    }

    None
}

/// Parse a single-axis base-P/T quantity tail, including "twice that card's power"
/// where the inner referent is event-context scoped (Amplifire).
fn parse_base_pt_axis_quantity(tail: &str) -> Option<QuantityExpr> {
    type VE<'a> = OracleError<'a>;
    if let Some(qty) = oracle_quantity::parse_cda_quantity(tail)
        .or_else(|| oracle_quantity::parse_event_context_quantity(tail))
    {
        return Some(qty);
    }
    let lower = tail.to_lowercase();
    let Ok((rest_lower, factor)) = alt((
        value(2i32, tag::<_, _, VE>("twice ")),
        value(3, tag("three times ")),
    ))
    .parse(lower.as_str()) else {
        return None;
    };
    let inner_text = tail[tail.len() - rest_lower.len()..].trim();
    let inner = oracle_quantity::parse_event_context_quantity(inner_text)?;
    Some(QuantityExpr::Multiply {
        factor,
        inner: Box::new(inner),
    })
}

/// CR 208.4a + CR 613.4b + CR 608.2c: "<power-expr> and its base toughness becomes <toughness-expr>"
/// when power and toughness each carry independent dynamic quantities (Amplifire).
fn parse_split_base_pt_dynamic_values(
    remainder: &str,
) -> Option<(QuantityExpr, QuantityExpr, &str)> {
    const TOUGHNESS_INTRO: &str = " and its base toughness becomes ";
    let (power_part, rest) = nom_primitives::split_once_on(remainder, TOUGHNESS_INTRO)
        .ok()?
        .1;
    let power_tail = power_part.trim().trim_end_matches('.').trim();
    let tough_tail = rest.trim().trim_end_matches('.').trim();
    let power = parse_base_pt_axis_quantity(power_tail)?;
    let toughness = parse_base_pt_axis_quantity(tough_tail)?;
    Some((power, toughness, ""))
}

/// CR 613.4b + CR 613.1f: "[subject]'s base power [and toughness] become[s]
/// <value> [and (it/they) gain(s)/has/have <keywords>]" — a set-base-P/T plus
/// keyword-grant continuous effect on the possessor, with NO type/subtype
/// change. Also handles the inverted-genitive surface form "the base power and
/// toughness of [subject] become[s] <value>" (Sita Varma).
///
/// This differs grammatically from the `becomes a [type] with base power and
/// toughness N/M` animation form (handled by `parse_animation_spec`): here the
/// grammatical subject is the *possessive* "[subject]'s base power and
/// toughness", and the verb "become" acts on the P/T characteristics, not on the
/// permanent's card type. So it produces a `GenericEffect` carrying
/// `SetPower`/`SetToughness` (fixed) or `SetPowerDynamic`/`SetToughnessDynamic`
/// (dynamic, Layer 7b, CR 613.4b) and `AddKeyword` (Layer 6, CR 613.1f)
/// modifications, without any `AddType`/`AddSubtype`. Covers Moon Girl and Devil
/// Dinosaur ("~'s base power and toughness become 6/6 and they gain trample"),
/// Pupu UFO ("this creature's base power becomes equal to the number of Towns you
/// control"), Sita Varma ("the base power and toughness of each other creature
/// you control become equal to ~'s power"), and the broader class of
/// "<permanent>'s base power [and toughness] become[s] <value> …" effects.
fn try_parse_subject_base_pt_set_clause_ast(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ClauseAst> {
    type VE<'a> = OracleError<'a>;

    // CR 611.2a: A standalone effect line may carry a *leading* duration
    // ("Until end of turn, ~'s base power and toughness become 6/6 …"). Strip it
    // here and thread it onto the clause; inside a trigger the sequence layer has
    // already stripped it, so this is a no-op in that path.
    let (body, leading_duration) = strip_leading_duration(text);

    let lower = body.to_lowercase();

    // CR 613.4b: two verb surface forms set base P/T with no type change:
    //   (a) the intransitive "become[s] <value>" copula (Moon Girl, Pupu, Sita
    //       Varma), and
    //   (b) the transitive "change <subject>'s base power [and toughness] to
    //       <value>" frame (Riptide Mangler, Shape Stealer, Halfdane, Eldrazi
    //       Mimic).
    // Strip the optional "change"/"you may change" verb so the shared possessive
    // subject/axes grammar below applies to both forms; the copula token is then
    // " to " (transitive) instead of " become[s] ", and the value side is bare
    // (no "equal to" lead-in). Only the possessive subject form takes the
    // transitive verb — the inverted-genitive "the base power and toughness of
    // <subject>" would read the value through " to ", which collides with a
    // " to " inside the subject (Brine Hag: "creatures that dealt damage to it"),
    // so the inverted form stays copula-only.
    let (parse_lower, is_change) = match alt((
        tag::<_, _, VE>("you may change "),
        tag::<_, _, VE>("change "),
    ))
    .parse(lower.as_str())
    {
        Ok((rest, _)) => (rest, true),
        Err(_) => (lower.as_str(), false),
    };
    // Recover the original-case body at the same offset (the verb prefix, if
    // any, is ASCII so the byte length delta is identical in `body`).
    let parse_body = &body[body.len() - parse_lower.len()..];

    // Two surface forms, each yielding `(subject_text, axes, value_remainder)`:
    //   1. Possessive:  "<subject>'s base power [and toughness] <copula> <value>"
    //   2. Inverted:    "the base power and toughness of <subject> become[s] <value>"
    // The possessive marker may be ASCII `'s` or the Unicode right single quote
    // `\u{2019}s`. `to_lowercase` preserves byte length/offsets for this text
    // (ASCII letters, apostrophes, digits, slashes), so a span taken from
    // `parse_lower` indexes the same bytes in `parse_body`.
    let inverted = if is_change {
        // The inverted genitive is copula-only (see the `is_change` note above).
        None
    } else {
        // Inverted genitive: "the base power and toughness of <subject> become[s] "
        (
            preceded(tag::<_, _, VE>("the "), parse_base_pt_axes),
            tag(" of "),
            take_until::<_, _, VE>(" become"),
            tag(" become"),
            opt(tag("s")),
            tag(" "),
        )
            .parse(parse_lower)
            .ok()
    };
    let targeted_inverted = if is_change {
        // Transitive inverted genitive: "change the base power [and toughness]
        // of target <subject> to <value>" (Exuberant Wolfbear). The subject is
        // a target phrase rather than a possessive, so retain its syntax: only
        // the explicit `target` keyword creates a target slot on the effect.
        // Parse the grammatical prefix before delegating the subject phrase to
        // the shared target parser; then consume the transitive copula from
        // that parser's exact remainder so a `to` inside the subject cannot be
        // mistaken for the value boundary.
        preceded(
            tag::<_, _, VE>("the "),
            terminated(parse_base_pt_axes, tag(" of ")),
        )
        .parse(parse_lower)
        .ok()
        .and_then(|(after_of_lower, axes)| {
            let target_text = &parse_body[parse_body.len() - after_of_lower.len()..];
            let (filter, target_remainder, syntax) = parse_target_with_syntax(target_text, ctx);
            if !matches!(syntax, TargetSyntax::TargetKeyword) {
                // Durationless inverted-transitive descriptor effects (such as
                // Brine Hag) need duration provenance the existing
                // `GenericEffect` representation cannot yet express. Keep
                // them unsupported rather than lowering them incorrectly as
                // until-end-of-turn effects; this targeted arm is for cards
                // such as Exuberant Wolfbear with an explicit duration.
                return None;
            }
            let target_remainder_lower = target_remainder.to_lowercase();
            let (after_to_lower, _) = tag::<_, _, VE>(" to ")
                .parse(target_remainder_lower.as_str())
                .ok()?;
            let remainder = &target_remainder[target_remainder.len() - after_to_lower.len()..];
            let application = subject_filter_application(filter, true)?;
            Some((axes, remainder, application))
        })
    } else {
        None
    };
    let (subject, axes, remainder, target_application) =
        if let Some((axes, remainder, application)) = targeted_inverted {
            ("", axes, remainder, Some(application))
        } else if let Some((rest_lower, (axes, _, subject_lower, _, _, _))) = inverted {
            // `subject_lower` is a sub-slice of `parse_lower`; its byte offset is
            // the pointer delta. Recover original case at the same span.
            let subject_start = subject_lower.as_ptr() as usize - parse_lower.as_ptr() as usize;
            let subject = parse_body
                .get(subject_start..subject_start + subject_lower.len())?
                .trim();
            let remainder = &parse_body[parse_body.len() - rest_lower.len()..];
            (subject, axes, remainder, None)
        } else {
            // Possessive: "<subject>'s base power [and toughness]" followed by the
            // copula (" to " for the transitive "change" frame, else "become[s] ").
            // Anchor on "'s base " (not "'s base power") so the toughness-only
            // axis ("~'s base toughness") reaches `parse_base_pt_axes`, which
            // classifies the specific characteristic word.
            let (rest_lower, (subject_lower, axes)) = alt((
                (
                    take_until::<_, _, VE>("'s base "),
                    tag("'s "),
                    parse_base_pt_axes,
                )
                    .map(|(subject, _, axes)| (subject, axes)),
                (
                    take_until::<_, _, VE>("\u{2019}s base "),
                    tag("\u{2019}s "),
                    parse_base_pt_axes,
                )
                    .map(|(subject, _, axes)| (subject, axes)),
                // CR 608.2c: bare possessive pronoun "its base power [and
                // toughness]" (Galion, Elvenking's Butler: "Its base power and
                // toughness become equal to ~'s power and toughness"). Unlike
                // the named-possessor forms above, "its" already IS the
                // possessive marker — there is no separate "'s" suffix to
                // anchor on — so it needs its own arm rather than a
                // `take_until("'s base ")` scan. The synthetic subject text
                // "it" is handed to the shared bare-pronoun resolver in
                // `parse_subject_application`, which already threads
                // `ParentTarget` (a referent introduced earlier in the same
                // effect chain, e.g. a preceding "choose ... target creature")
                // vs. `TriggeringSource`/`SelfRef` — the same resolution "it
                // connives" and "it gets +1/+1 until end of turn" use
                // elsewhere.
                preceded(tag::<_, _, VE>("its "), parse_base_pt_axes).map(|axes| ("it", axes)),
            ))
            .parse(parse_lower)
            .ok()?;
            let (rest_lower, ()) = parse_base_pt_copula(rest_lower, is_change).ok()?;
            let subject = if subject_lower == "it" {
                "it"
            } else {
                parse_body[..subject_lower.len()].trim()
            };
            let remainder = &parse_body[parse_body.len() - rest_lower.len()..];
            (subject, axes, remainder, None)
        };

    // Parse the value side. The transitive "change … to" frame carries a bare
    // value (fixed, paired referent, or single-axis quantity); the copula form
    // carries "[each] equal to <quantity>" or an Amplifire-style per-axis split.
    let (value, after_pt) = if is_change {
        parse_change_base_pt_value(remainder)?
    } else {
        parse_base_pt_set_value(remainder).or_else(|| {
            parse_split_base_pt_dynamic_values(remainder).map(|(power, toughness, after)| {
                (BasePtSetValue::SplitDynamic { power, toughness }, after)
            })
        })?
    };

    // Parse the optional trailing grant conjunct ("and they gain trample").
    let grants = parse_base_pt_set_trailing_grants(after_pt);

    let application = target_application
        .or_else(|| parse_subject_application_for(subject, ctx, AnaphorConsumer::AffectedObject))?;
    let affected = static_affected_for_application(&application);

    // CR 208.4a + CR 613.4b: emit per-axis layer-7b set modifications. Fixed
    // values stay `SetPower`/`SetToughness`; dynamic values use the
    // `SetPowerDynamic`/`SetToughnessDynamic` variants the layer system
    // re-evaluates each tick.
    let mut modifications = Vec::new();
    match value {
        BasePtSetValue::Fixed { power, toughness } => {
            if axes.set_power {
                modifications.push(ContinuousModification::SetPower { value: power });
            }
            if axes.set_toughness {
                modifications.push(ContinuousModification::SetToughness { value: toughness });
            }
        }
        BasePtSetValue::Dynamic(expr) => {
            if axes.set_power {
                modifications.push(ContinuousModification::SetPowerDynamic {
                    value: expr.clone(),
                });
            }
            if axes.set_toughness {
                modifications.push(ContinuousModification::SetToughnessDynamic { value: expr });
            }
        }
        BasePtSetValue::SplitDynamic { power, toughness } => {
            modifications.push(ContinuousModification::SetPowerDynamic { value: power });
            modifications.push(ContinuousModification::SetToughnessDynamic { value: toughness });
        }
    }
    if modifications.is_empty() {
        return None;
    }
    modifications.extend(grants.iter().map(AnimationGrant::modification));

    // CR 611.2a: no stated duration means this base-P/T set lasts indefinitely.
    // Permanent remains the unset sentinel for an enclosing clause duration.
    let duration = leading_duration.or(Some(Duration::Permanent));
    let effect = Effect::GenericEffect {
        static_abilities: vec![StaticDefinition::continuous()
            .affected(affected)
            .modifications(modifications)
            .description(body.trim_end_matches('.').to_string())],
        duration: duration.clone(),
        target: application.target.clone(),
        end_cost: None,
    };

    Some(ClauseAst::SubjectPredicate {
        subject: Box::new(SubjectPhraseAst {
            affected: Some(application.affected),
            target: application.target,
            multi_target: application.multi_target,
            inherits_parent: application.inherits_parent,
            is_optional: application.is_optional,
            player_anaphor: application.player_anaphor,
        }),
        predicate: Box::new(PredicateAst::Continuous {
            effect,
            duration,
            sub_ability: None,
            // CR 611.2e: "base power and toughness become" applies after the entry.
            onset: ContinuousEffectOnset::WhenFollowed,
        }),
    })
}

/// CR 613.4b + CR 608.2c: Does this chunk's text open with the bare
/// possessive-pronoun base-P/T-set grammar ("its base power [and toughness]
/// become[s] ..." or the transitive "[you may] change its base power [and
/// toughness] to ...") — the class Galion, Elvenking's Butler's "Its base
/// power and toughness become equal to ~'s power and toughness" belongs to?
///
/// This mirrors ONLY the bare-pronoun arm of `try_parse_subject_base_pt_set_clause_ast`
/// (`preceded(tag("its "), parse_base_pt_axes)` + `parse_base_pt_copula`), reusing
/// those exact combinators so the gate can never drift from the grammar it exists
/// to scope. It deliberately does NOT match the named-possessor ("~'s base
/// power ...") or inverted-genitive ("the base power ... of ~") forms — those
/// bind a *named* subject, not the bare pronoun "it", so they never reach the
/// `parse_subject_application` bare-"it" branch this gate exists to constrain.
///
/// Call site: `parse_effect_chain_ir`'s `prior_typed_referent` chunk-subject
/// rebind (oracle_effect/mod.rs) must fire ONLY for this class of clause — an
/// earlier sibling's chosen typed target outranking a trigger's watched-source
/// default is correct here because CR 608.2c reads "its" as referring to
/// the target just chosen two words earlier, but the same rebind applied to an
/// unrelated clause shape (`DealDamage`, `CantUntap`, `Discard`, `GiveControl`,
/// `Shuffle`, ...) would silently reassign THEIR bare "it"/"its" subject too,
/// with no card-by-card proof that rebinding is correct for those classes.
pub(super) fn is_bare_pronoun_base_pt_possessive_clause(text: &str) -> bool {
    type VE<'a> = OracleError<'a>;
    let (body, _) = strip_leading_duration(text);
    let lower = body.to_lowercase();
    let parse_lower = match alt((
        tag::<_, _, VE>("you may change "),
        tag::<_, _, VE>("change "),
    ))
    .parse(lower.as_str())
    {
        Ok((rest, _)) => rest,
        Err(_) => lower.as_str(),
    };
    let Ok((rest, _axes)) =
        preceded(tag::<_, _, VE>("its "), parse_base_pt_axes).parse(parse_lower)
    else {
        return false;
    };
    // Either copula surface form (intransitive "become[s]" or transitive " to ")
    // counts — the gate only needs to recognize the subject/axes shape, not
    // which verb frame introduced it.
    parse_base_pt_copula(rest, false).is_ok() || parse_base_pt_copula(rest, true).is_ok()
}

/// Strip a leading duration phrase ("Until end of turn, " / "This turn, ") off a
/// standalone effect line, returning `(remaining_body, duration)`. When no
/// leading duration is present, returns `(text, None)` so the caller is a no-op.
fn strip_leading_duration(text: &str) -> (&str, Option<Duration>) {
    type VE<'a> = OracleError<'a>;
    let lower = text.to_lowercase();

    let parsed = (
        parse_duration,
        opt(tag::<_, _, VE>(",")),
        nom::character::complete::multispace1,
    )
        .parse(lower.as_str());
    let Ok((rest_lower, (duration, _, _))) = parsed else {
        return (text, None);
    };
    let body = &text[text.len() - rest_lower.len()..];
    (body, Some(duration))
}

/// Parse the trailing "[, ] and [it/they] gain(s)/has/have <grant list>"
/// conjunct after a "base power and toughness become N/M" clause. Returns the
/// recognized members (empty when no trailing conjunct or no member parses),
/// classified by the shared animation grant classifier so "all creature types"
/// is the layer-4 type grant (CR 613.1d), not a keyword.
fn parse_base_pt_set_trailing_grants(after_pt: &str) -> Vec<AnimationGrant> {
    type VE<'a> = OracleError<'a>;

    let lower = after_pt.to_lowercase();
    let intro = (
        opt(tag::<_, _, VE>(",")),
        multispace0,
        tag("and "),
        opt(alt((tag("it "), tag("they "), tag("he "), tag("she ")))),
        alt((tag("gains "), tag("gain "), tag("has "), tag("have "))),
    );
    let Ok((rest, _)) = value((), intro).parse(lower.as_str()) else {
        return Vec::new();
    };

    let raw = rest.trim().trim_end_matches('.');
    super::token::split_token_keyword_list(raw)
        .into_iter()
        .filter_map(super::animation::classify_animation_grant)
        .collect()
}

/// CR 508.1d + CR 508.1h: "[creatures] can't attack [you] unless [player] pays
/// {N} [for each of those creatures]" as a resolving effect (Forbidding Spirit,
/// Summon: Yojimbo, War Tax). The static-side `parse_combat_tax_static`
/// authority lowers the UnlessPay payload; the controller of the resolving
/// ability holds it. The surrounding "until your next turn" / "this turn"
/// clause supplies the duration.
///
/// CR 611.2a: the effect lasts as long as the ability states. CR 611.2c, second
/// sentence: it modifies the rules of the game, not the characteristics of
/// objects, so it also applies to creatures that appear later. CR 113.7a: it
/// exists independently of its source. CR 109.5: "you" stays the ability's
/// controller.
fn try_parse_combat_tax_effect_clause(text: &str) -> Option<ParsedEffectClause> {
    let static_def = parse_static_line(text)?;
    if !matches!(
        static_def.condition,
        Some(StaticCondition::UnlessPay { .. })
    ) {
        return None;
    }
    Some(super::player_held_static_grant(static_def, None))
}

/// CR 509.1b + CR 611.2c: "<source> and up to N other target creature(s) can't
/// be blocked [this turn]" — a conjoined-subject evasion grant (Martha Jones:
/// "Martha Jones and up to one other target creature can't be blocked this
/// turn."). The subject is a conjunction of the source (self-ref) and a
/// separately-targeted creature; the single predicate applies to BOTH conjuncts.
///
/// Each conjunct is granted the SAME restriction through the ordinary
/// single-subject builder ([`build_restriction_clause`]): the source grant is the
/// primary effect, and the targeted grant rides as a `sub_ability` continuation
/// carrying its own `multi_target` so the "up to one" optional creature is
/// selected independently of the source. Scoped to the can't-be-blocked class —
/// other "<X> and <Y> can't …" compounds fall through to the generic split. This
/// builds the class of "<self> and up to N other target creature(s) can't be
/// blocked" riders, not a single card.
///
/// Returns a fully-built [`ClauseAst`] (not routed through
/// `subject_predicate_ast_from_clause`) because that helper re-derives the
/// subject from the full text — it cannot split the compound back into a clean
/// primary subject, and would leak the secondary's `multi_target` onto the
/// primary grant. The primary `SubjectPhraseAst` is the source conjunct alone
/// (no target/multi_target); the secondary rides in the predicate's `sub_ability`.
fn try_parse_source_and_other_restriction_clause(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ClauseAst> {
    let lower = text.to_lowercase();

    // Use nom `take_until + alt` to locate the " can't " / " cannot " predicate
    // boundary. Per the nom-combinator mandate, parsing recognition is expressed
    // with combinators on first write — `take_until` finds the predicate marker
    // without string-method dispatch.
    let ((), predicate_with_space) = nom_on_lower(text, &lower, |input| {
        alt((
            value((), take_until::<_, _, OracleError<'_>>(" can't ")),
            value((), take_until::<_, _, OracleError<'_>>(" cannot ")),
        ))
        .parse(input)
    })?;
    let subject = text[..text.len() - predicate_with_space.len()].trim();
    let predicate = predicate_with_space.trim_start();

    // Class gate: only the can't-be-blocked evasion grant participates.
    if !is_cant_be_blocked_restriction_predicate(&predicate.to_lowercase()) {
        return None;
    }

    let mut tentative = ctx.clone();
    let subject_lower = subject.to_lowercase();
    let (primary_application, secondary_application) =
        parse_source_and_target_subjects(TextPair::new(subject, &subject_lower), &mut tentative)?;
    let secondary_multi = secondary_application.multi_target.clone();

    let primary_clause = build_restriction_clause(primary_application.clone(), predicate)?;
    let mut secondary_clause = build_restriction_clause(secondary_application, predicate)?;
    secondary_clause.multi_target = secondary_multi;
    let (secondary_def, history) =
        super::ability_definition_from_clause(AbilityKind::Spell, secondary_clause);
    // This recognizer constructs restriction clauses directly, before history capture.
    assert!(
        history.is_empty(),
        "constructed restriction has no captured history"
    );
    *ctx = tentative;

    Some(ClauseAst::SubjectPredicate {
        subject: Box::new(SubjectPhraseAst {
            affected: Some(primary_application.affected),
            target: primary_application.target,
            multi_target: None,
            inherits_parent: primary_application.inherits_parent,
            is_optional: primary_application.is_optional,
            player_anaphor: primary_application.player_anaphor,
        }),
        predicate: Box::new(PredicateAst::Restriction {
            effect: primary_clause.effect,
            duration: primary_clause.duration,
            sub_ability: Some(Box::new(secondary_def)),
        }),
    })
}

/// Two independently bound conjuncts: an untargeted subject and an announced
/// object. Callers commit their tentative context only after the predicate fits.
fn parse_source_and_target_subjects(
    subject: TextPair<'_>,
    ctx: &mut ParseContext,
) -> Option<(SubjectApplication, SubjectApplication)> {
    let (primary_tp, secondary_tp) = subject.split_around(" and ")?;
    let (declared_text, _) = super::strip_optional_target_prefix(secondary_tp.lower.trim());
    parse_declared_target_prefix.parse(declared_text).ok()?;
    let primary_application = parse_subject_application_for(
        primary_tp.original.trim(),
        ctx,
        AnaphorConsumer::AffectedObject,
    )?;
    let secondary_application = parse_subject_application_for(
        secondary_tp.original.trim(),
        ctx,
        AnaphorConsumer::AffectedObject,
    )?;
    // The secondary conjunct must carry its own target slot ("up to one other
    // target creature"); a bare conjunction with no second target is not this
    // class and is left to the generic subject split. The primary conjunct, by
    // contrast, must NOT introduce its own target slot — its grant rides as a
    // direct (self-ref/anaphor) static, with the predicate's multi_target empty.
    secondary_application.target.as_ref()?;
    if primary_application.target.is_some() || primary_application.multi_target.is_some() {
        return None;
    }
    Some((primary_application, secondary_application))
}

/// CR 702.26h: resolve source-plus-object phasing in one batch so attachments
/// phase indirectly with their host. CR 115.10a: an event-context subject is
/// not a target; only a declared second subject uses an announced target slot.
pub(super) fn try_parse_source_and_target_phase_out(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    let predicate_start = find_predicate_start(text)?;
    let predicate = text[predicate_start..].trim();
    let lower = predicate.to_lowercase();
    all_consuming(terminated(
        alt((tag::<_, _, OracleError<'_>>("phase out"), tag("phases out"))),
        opt(tag(".")),
    ))
    .parse(lower.as_str())
    .ok()?;
    let mut tentative = ctx.clone();
    let subject = text[..predicate_start].trim();
    let subject_lower = subject.to_lowercase();
    let Some((source, selected)) =
        parse_source_and_target_subjects(TextPair::new(subject, &subject_lower), &mut tentative)
    else {
        // The declared-target grammar deliberately declines contextual anaphors.
        // Reuse the subject authority without routing the event through ParentTarget.
        let (source, partner) = TextPair::new(subject, &subject_lower).split_around(" and ")?;
        let mut contextual = ctx.clone();
        let source = parse_subject_application(source.original.trim(), &mut contextual)?;
        let partner = parse_subject_application(partner.original.trim(), &mut contextual)?;
        if source.affected != TargetFilter::SelfRef
            || source.target.is_some()
            || source.multi_target.is_some()
            || partner.target != Some(TargetFilter::TriggeringSource)
            || partner.multi_target.is_some()
        {
            return None;
        }
        let clause = super::parsed_clause(Effect::PhaseOut {
            target: TargetFilter::Or {
                filters: vec![TargetFilter::SelfRef, TargetFilter::TriggeringSource],
            },
            scope: EffectScope::Single,
        });
        *ctx = contextual;
        return Some(clause);
    };
    if source.affected != TargetFilter::SelfRef
        || super::target_filter_can_target_player(&selected.affected)
    {
        return None;
    }
    let ImperativeFamilyAst::GainKeyword(Effect::PhaseOut { .. }) =
        imperative::parse_imperative_family_ast(predicate, &lower, &mut tentative)?
    else {
        return None;
    };
    let mut clause = super::parsed_clause(Effect::TargetOnly {
        target: selected.target?,
    });
    clause.multi_target = selected.multi_target;
    clause.sub_ability = Some(Box::new(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::PhaseOut {
            target: TargetFilter::Or {
                filters: vec![TargetFilter::SelfRef, TargetFilter::ParentTarget],
            },
            scope: EffectScope::Single,
        },
    )));
    *ctx = tentative;
    Some(clause)
}

/// CR 115.1a + CR 115.10a + CR 608.2c: only the first conjunct declares a
/// target. Apply the same P/T change to the other creatures sharing its name
/// (Bile Blight, Echoing Decay, Echoing Courage) or a color (Wojek Siren).
/// The mass filter must exclude the creature already covered by `Pump`.
fn try_parse_target_and_relative_pump_clause(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ClauseAst> {
    let lower = text.to_lowercase();

    // Locate the pump predicate boundary (" gets " / " get ") with nom take_until
    // (nom-combinator dispatch, not string methods).
    let ((), predicate_with_space) = nom_on_lower(text, &lower, |input| {
        alt((
            value((), take_until::<_, _, OracleError<'_>>(" gets ")),
            value((), take_until::<_, _, OracleError<'_>>(" get ")),
        ))
        .parse(input)
    })?;
    let subject = text[..text.len() - predicate_with_space.len()].trim();
    let predicate = predicate_with_space.trim_start();

    // Class gate: the predicate must be a P/T pump ("get -3/-3 until end of turn").
    // Non-pump predicates fall through to the generic subject grammar.
    let (power, toughness, duration) =
        super::lower::parse_pump_clause_with_context(predicate, ctx)?;

    // Split the announced target from the population described relative to it.
    let subject_lower = subject.to_lowercase();
    let subject_pair = TextPair::new(subject, &subject_lower);
    let (primary_tp, secondary_tp) = subject_pair.split_around(" and ")?;

    // Primary conjunct must announce a target ("target creature") — this is what
    // carries the CR 115.1 target slot the mass sub-ability inherits.
    let primary = parse_subject_application_for(
        primary_tp.original.trim(),
        ctx,
        AnaphorConsumer::AffectedObject,
    )?;
    let target = primary.target.as_ref()?;

    // CR 608.2c: "it" names the first conjunct only within this descriptor.
    let (mut secondary_filter, rest, syntax) = ctx
        .clone_player_antecedents()
        .with_object_pronoun_ref(TargetFilter::ParentTarget, |ctx| {
            parse_target_with_syntax(secondary_tp.original.trim(), ctx)
        });
    if !rest.trim().is_empty() {
        return None;
    }

    let mass_target = if filter_carries_same_name_as_parent_target(&secondary_filter) {
        // CR 201.2a + CR 608.2c: keep the same-name predicate and exclude the target.
        TargetFilter::And {
            filters: vec![
                secondary_filter,
                TargetFilter::Not {
                    filter: Box::new(TargetFilter::ParentTarget),
                },
            ],
        }
    } else {
        // CR 115.1a + CR 115.10a: one required creature target, followed by
        // "each other creature", never another declared target.
        parse_declared_target_prefix
            .parse(primary_tp.lower.trim())
            .ok()?;
        let TargetFilter::Typed(head) = target else {
            return None;
        };
        if primary.is_optional
            || primary.inherits_parent
            || primary.multi_target.is_some()
            || !head.type_filters.contains(&TypeFilter::Creature)
            || syntax != TargetSyntax::Descriptor
        {
            return None;
        }
        let (_, TypeFilter::Creature) = preceded(tag("each other "), parse_type_filter_word)
            .parse(secondary_tp.lower.trim())
            .ok()?
        else {
            return None;
        };
        let TargetFilter::Typed(typed) = &secondary_filter else {
            return None;
        };
        // CR 109.2 + CR 608.2c: use the population's own creature constraints;
        // both "other" and the positive color comparison refer to the target.
        if !typed.type_filters.contains(&TypeFilter::Creature)
            || !typed.properties.contains(&FilterProp::Another)
            || !typed
                .properties
                .iter()
                .filter_map(positive_parent_quality)
                .any(|quality| quality == &SharedQuality::Color)
        {
            return None;
        }
        exclude_parent_target_from_others(&mut secondary_filter);
        secondary_filter
    };

    let primary_effect = build_pump_effect(&primary, power.clone(), toughness.clone());
    let mass_clause = ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::PumpAll {
            power,
            toughness,
            target: mass_target,
        },
        // CR 611.2a: emit the parsed window VERBATIM. This link states no window
        // of its own unless its own predicate printed one, and `None` is the only
        // value that says so: an injected `UntilEndOfTurn` is byte-identical to a
        // printed one, so neither the sentence-window distribution
        // (`oracle_ir::ast::with_clause_chain_duration`,
        // `oracle_effect::assembly`'s sentence-scoped stamp) nor the resolver would
        // be able to tell that this link printed nothing. The end-of-turn fallback
        // for a windowless link already exists downstream and is the single
        // authority for it (`game/effects/pump.rs`'s `.unwrap_or`). Measured
        // corpus-neutral: no card reaching this recognizer prints a window that
        // this site had been overriding — see issue #7962.
        duration: duration.clone(),
        sub_ability: None,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    };
    let (mass_def, history) =
        super::ability_definition_from_clause(AbilityKind::Spell, mass_clause);
    // The mass clause is constructed above with empty parser provenance.
    assert!(
        history.is_empty(),
        "constructed pump has no captured history"
    );

    Some(ClauseAst::SubjectPredicate {
        subject: Box::new(SubjectPhraseAst {
            affected: Some(primary.affected),
            target: primary.target,
            multi_target: None,
            inherits_parent: primary.inherits_parent,
            is_optional: primary.is_optional,
            player_anaphor: primary.player_anaphor,
        }),
        predicate: Box::new(PredicateAst::Continuous {
            effect: primary_effect,
            // CR 611.2a: verbatim, for the reason stated on the mass link above.
            duration,
            sub_ability: Some(Box::new(mass_def)),
            // CR 608.2c: "get -N/-M" is not an "is/has" statement.
            onset: ContinuousEffectOnset::WhenFollowed,
        }),
    })
}

/// Walks a `TargetFilter` for `FilterProp::SameNameAsParentTarget` (parser-side
/// mirror of the runtime `filter_refs_same_name_as_parent_target`).
fn filter_carries_same_name_as_parent_target(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(typed) => typed
            .properties
            .iter()
            .any(|p| matches!(p, FilterProp::SameNameAsParentTarget)),
        TargetFilter::And { filters } | TargetFilter::Or { filters } => filters
            .iter()
            .any(filter_carries_same_name_as_parent_target),
        TargetFilter::Not { filter } => filter_carries_same_name_as_parent_target(filter),
        _ => false,
    }
}

/// CR 611.2b + CR 110.5: Recognize a trailing "for as long as &lt;target
/// anaphor&gt; remains tapped" duration on a `CantBeActivated` grant (Braided
/// Net: "Its activated abilities can't be activated for as long as it remains
/// tapped."). The anaphoric subject ("it" / "that creature" / …) co-refers with
/// the grant's target, which the arm binds to `ParentTarget`, so the tapped
/// gate is `IsTapped { scope: Target }` — NOT the standalone duration
/// combinator's source-scoped `SourceIsTapped`
/// (`oracle_nom::duration::parse_remains_tapped`), which has no clause subject
/// to disambiguate and defaults to the source. Returns the tapped-bound
/// `Duration` when the clause is present, `None` otherwise (caller keeps the
/// default `UntilEndOfTurn`, so suffix-free prohibitions are unchanged).
fn tapped_bound_prohibition_duration(lower: &str) -> Option<Duration> {
    nom_primitives::scan_at_word_boundaries(lower, |input: &str| {
        let (input, _) = tag::<_, _, OracleError<'_>>("for as long as ").parse(input)?;
        let (input, _) = alt((
            tag("it"),
            tag("that creature"),
            tag("that permanent"),
            tag("that artifact"),
            tag("~"),
        ))
        .parse(input)?;
        let (input, _) = tag(" remains tapped").parse(input)?;
        Ok((input, ()))
    })
    .map(|()| Duration::ForAsLongAs {
        condition: StaticCondition::IsTapped {
            scope: crate::types::ability::ObjectScope::Target,
        },
    })
}

fn try_parse_subject_restriction_clause(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    if let Some(clause) = try_parse_combat_tax_effect_clause(text) {
        return Some(clause);
    }

    let lower = text.to_lowercase();

    // CR 509.1c: "Target creature must be blocked [this turn] [if able]"
    // Handled separately because "must be blocked" isn't a "can't X" restriction pattern
    // and needs AddStaticMode for transient effect propagation through the layer system.
    let tp = TextPair::new(text, &lower);

    // CR 119.7 + CR 608.2c + CR 104.1: Screaming Nemesis's rider — "If a player
    // is dealt damage this way, they can't gain life for the rest of the game."
    // This sentence chains after the redirect sub-ability ("it deals that much
    // damage to any other target"); its anaphor ("a player ... this way" /
    // "they") refers to that redirect's TARGET, but CR 119.7 governs only
    // players, not creatures/planeswalkers. Bind the restriction's `affected`
    // to `ParentTarget`: at resolution `register_transient_effect` maps a
    // parent `TargetRef::Player` to a `SpecificPlayer` TCE (locking that
    // player) and a `TargetRef::Object` to a `SpecificObject` TCE — which the
    // player-scoped `player_has_cant_gain_life` query never reads — so the lock
    // correctly no-ops when the redirect struck a creature or planeswalker.
    // The recognizer consumes the anaphoric head; the residual "can't gain
    // life for the rest of the game" predicate (CR 104.1 permanence via "for
    // the rest of the game") flows into the shared restriction builder.
    if let Some(rest) = strip_dealt_damage_this_way_player_anaphor(&lower) {
        let offset = lower.len() - rest.len();
        let predicate = text[offset..].trim();
        let application = SubjectApplication {
            affected: TargetFilter::ParentTarget,
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        };
        return build_restriction_clause(application, predicate);
    }

    if let Some((before, _)) = tp.split_around(" must be blocked") {
        let subject = before.original.trim();
        let application =
            parse_subject_application_for(subject, ctx, AnaphorConsumer::AffectedObject)?;
        let affected = static_affected_for_application(&application);
        return Some(ParsedEffectClause {
            history: Vec::new(),
            damage_source_subject: None,
            head_text: None,
            optional_targeting: false,
            unlowered_guard: None,
            linked_exile_return: None,
            effect: Effect::GenericEffect {
                static_abilities: vec![StaticDefinition::new(StaticMode::MustBeBlocked {
                    by: None,
                })
                .affected(affected)
                .modifications(vec![ContinuousModification::AddStaticMode {
                    mode: StaticMode::MustBeBlocked { by: None },
                }])],
                duration: Some(Duration::UntilEndOfTurn),
                target: application.target,
                end_cost: None,
            },
            distribute: None,
            multi_target: None,
            duration: Some(Duration::UntilEndOfTurn),
            sub_ability: None,
            condition: None,
            optional: false,
            unless_pay: None,
            entry_onset: ContinuousEffectOnset::WhenFollowed,
        });
    }

    // CR 508.1d (must-attack declaration) + CR 608.2c (one-shot anaphora binding)
    // + CR 611.2c (continuous effect affected-set) — mirrors the " must be blocked"
    // subject form (CR 509.1c). "[subject] attacks/attack this turn/combat if able"
    // for a targeted or set subject (Boiling Blood, Heckling Fiends, Incite, …):
    // the bare imperative recognizer drops the subject (target: None, affected:
    // None), silently un-binding the MustAttack requirement. Split off the subject
    // here and re-bind: target = the typed/targeted subject, static affected =
    // ParentTarget so `register_transient_effect` produces a per-target
    // SpecificObject TCE. Use `find_predicate_start`/`deconjugate_verb` (NOT
    // `split_around`, which consumes the "attack" needle and leaves a tail the
    // recognizer rejects) to yield subject + deconjugated "attack … if able"
    // predicate, exactly as `try_parse_subject_become_clause` does.
    if let Some(verb_start) = find_predicate_start(text) {
        let subject = text[..verb_start].trim();
        let predicate = deconjugate_verb(text[verb_start..].trim());
        // CR 508.1d + CR 509.1c: "[subject] attacks or blocks this turn/combat if
        // able" (Hustle) — the combined requirement re-binds BOTH MustAttack and
        // MustBlock statics to the subject. Tried before the plain attack
        // recognizer since both share the "attacks" verb prefix; the combined
        // form is the strict superset and must win.
        if let Some(ImperativeFamilyAst::GainKeyword(Effect::GenericEffect { duration, .. })) =
            imperative::try_parse_attack_or_block_if_able(&predicate)
        {
            let application =
                parse_subject_application_for(subject, ctx, AnaphorConsumer::AffectedObject)?;
            let affected = static_affected_for_application(&application);
            let static_abilities = imperative::must_attack_or_block_static_definitions()
                .into_iter()
                .map(|def| def.affected(affected.clone()))
                .collect();
            return Some(ParsedEffectClause {
                history: Vec::new(),
                damage_source_subject: None,
                head_text: None,
                optional_targeting: false,
                unlowered_guard: None,
                linked_exile_return: None,
                effect: Effect::GenericEffect {
                    static_abilities,
                    duration: duration.clone(),
                    target: application.target,
                    end_cost: None,
                },
                distribute: None,
                multi_target: application.multi_target,
                duration,
                sub_ability: None,
                condition: None,
                optional: application.is_optional,
                unless_pay: None,
                entry_onset: ContinuousEffectOnset::WhenFollowed,
            });
        }
        // CR 508.1d + CR 701.15b + CR 611.2c: "[subject] attacks each combat if
        // able and attacks a player other than you if able" is the goad
        // *requirement pair* printed in full (Kardur, Doomscourge; Maximum
        // Carnage chapter I). CR 701.15a: only a spell or ability that *goads*
        // makes a creature goaded, so this lowers to combat requirements and NOT
        // to the goad mechanic — official Maximum Carnage ruling (2025-09-19):
        // "that ability doesn't cause any creatures to become goaded. Effects
        // that refer to 'goaded creatures' won't apply."
        // Tried before the plain attack recognizer since the compound is the
        // strict superset. `duration: None` — the stated duration ("Until your
        // next turn,") arrives on `ability.duration` and wins in
        // `effects/effect.rs::resolve`.
        if imperative::try_parse_attack_away_requirement(&predicate) {
            let application =
                parse_subject_application_for(subject, ctx, AnaphorConsumer::AffectedObject)?;
            let affected = static_affected_for_application(&application);
            return Some(ParsedEffectClause {
                history: Vec::new(),
                damage_source_subject: None,
                head_text: None,
                optional_targeting: false,
                unlowered_guard: None,
                linked_exile_return: None,
                effect: Effect::GenericEffect {
                    static_abilities: vec![
                        imperative::must_attack_away_static_definition().affected(affected)
                    ],
                    duration: None,
                    target: application.target,
                    end_cost: None,
                },
                distribute: None,
                multi_target: application.multi_target,
                duration: None,
                sub_ability: None,
                condition: None,
                optional: application.is_optional,
                unless_pay: None,
                entry_onset: ContinuousEffectOnset::WhenFollowed,
            });
        }
        // CR 508.1d + CR 506.3 + CR 611.2c: the defender-bound `ForceAttack` form
        // with a BROADCAST subject — "creatures that player controls attack ~ if
        // able" (Gideon Jura).
        //
        // ONLY the broadcast form is captured here. A chosen-target subject
        // ("Target creature attacks you this combat if able") keeps its existing
        // route through the imperative path's own target injection, which binds
        // the declared target rather than the subject filter; capturing it here
        // would rewrite that target to `ParentTarget` and change what the
        // pre-existing lure cards resolve against. The `else` below re-runs the
        // recognizer for the bare `MustAttack` form, exactly as before.
        //
        // Binding the subject as the effect's `target` filter — rather than
        // freezing it to the objects matching it right now — is what keeps the
        // affected set dynamic per CR 611.2c; `force_attack::resolve` installs
        // the filter intact. Gideon Jura's ruling requires exactly that: the
        // "+2" "doesn't lock in what it applies to."
        if let Some(ImperativeFamilyAst::ForceAttack {
            duration,
            required_defender,
        }) = imperative::try_parse_attack_if_able(&predicate, ctx.relative_player_scope.as_ref())
        {
            // CR 115.1: a genuine broadcast POPULATION is enumerated at
            // resolution and never targeted, so `EffectScope::All` keeps
            // `collect_target_slots` from building a spurious creature slot —
            // which would both over-target the ability and make it fizzle when
            // that creature became an illegal target.
            //
            // A subject that names ONE specific object is NOT this form, whether
            // it was declared as a target or is a self/inherited reference
            // (`~ attacks that player this combat if able` — Knight Rampager).
            // `is_broadcast_population_filter` is the single authority for that
            // distinction; re-deriving it as "did a target get declared" would
            // misclassify every `SelfRef` subject.
            let broadcast =
                parse_subject_application_for(subject, ctx, AnaphorConsumer::AffectedObject)
                    .filter(|application| {
                        application.target.is_none()
                            && !application.inherits_parent
                            && super::is_broadcast_population_filter(
                                &static_affected_for_application(application),
                            )
                    });
            if let Some(application) = broadcast {
                return Some(ParsedEffectClause {
                    history: Vec::new(),
                    damage_source_subject: None,
                    head_text: None,
                    optional_targeting: false,
                    unlowered_guard: None,
                    linked_exile_return: None,
                    effect: Effect::ForceAttack {
                        target: static_affected_for_application(&application),
                        required_defender,
                        scope: EffectScope::All,
                        // CR 611.2a: a windowless predicate states no span of its
                        // own; the enclosing clause's duration is applied by
                        // `with_clause_duration` and arrives on `duration` below.
                        duration: duration.clone().unwrap_or(Duration::UntilEndOfTurn),
                    },
                    distribute: None,
                    multi_target: application.multi_target,
                    duration,
                    sub_ability: None,
                    condition: None,
                    optional: application.is_optional,
                    unless_pay: None,
                    entry_onset: ContinuousEffectOnset::WhenFollowed,
                });
            }
        }
        // CR 108.3 + CR 508.1d + CR 608.2c: owner-relative `ForceAttack`
        // with an inherited (non-broadcast) subject — "Each of them attacks
        // its owner" / "Each of those creatures attacks its owner", whose
        // subject lowers to `ParentTarget`. The broadcast site above excludes
        // `ParentTarget` subjects, so without this they fall to
        // `Unimplemented`. Gated on the `AffectedObjectOwner` marker: no
        // other defender kind takes this path, so every existing routing is
        // unchanged. Scope All (no targeting slots); the resolver enumerates
        // the inherited members per object and pins each requirement to that
        // member's owner.
        match imperative::try_parse_attack_if_able(&predicate, ctx.relative_player_scope.as_ref()) {
            Some(ImperativeFamilyAst::ForceAttack {
                duration,
                required_defender,
            }) if matches!(required_defender, TargetFilter::AffectedObjectOwner) => {
                let application =
                    parse_subject_application_for(subject, ctx, AnaphorConsumer::AffectedObject)?;
                if matches!(
                    static_affected_for_application(&application),
                    TargetFilter::ParentTarget
                ) {
                    return Some(ParsedEffectClause {
                        history: Vec::new(),
                        damage_source_subject: None,
                        head_text: None,
                        optional_targeting: false,
                        unlowered_guard: None,
                        linked_exile_return: None,
                        entry_onset: ContinuousEffectOnset::WhenFollowed,
                        effect: Effect::ForceAttack {
                            target: TargetFilter::ParentTarget,
                            required_defender,
                            scope: EffectScope::All,
                            duration: duration.clone().unwrap_or(Duration::UntilEndOfTurn),
                        },
                        distribute: None,
                        multi_target: application.multi_target,
                        duration,
                        sub_ability: None,
                        condition: None,
                        optional: application.is_optional,
                        unless_pay: None,
                    });
                }
            }
            // Any other predicate shape falls through to the recognizers below.
            _ => {}
        }
        // Classify via the existing recognizer. Only the bare GenericEffect form
        // (MustAttack) is re-bound here.
        if let Some(ImperativeFamilyAst::GainKeyword(Effect::GenericEffect { duration, .. })) =
            imperative::try_parse_attack_if_able(&predicate, ctx.relative_player_scope.as_ref())
        {
            // `?` here makes a bare/source-granted "attacks this turn if able"
            // (empty subject, granted ability) fall through to None, preserving
            // the existing target:None behavior for that class.
            let application =
                parse_subject_application_for(subject, ctx, AnaphorConsumer::AffectedObject)?;
            let affected = static_affected_for_application(&application);
            return Some(ParsedEffectClause {
                history: Vec::new(),
                damage_source_subject: None,
                head_text: None,
                optional_targeting: false,
                unlowered_guard: None,
                linked_exile_return: None,
                effect: Effect::GenericEffect {
                    static_abilities: vec![
                        imperative::must_attack_static_definition().affected(affected)
                    ],
                    duration: duration.clone(),
                    target: application.target,
                    end_cost: None,
                },
                distribute: None,
                multi_target: application.multi_target,
                duration,
                sub_ability: None,
                condition: None,
                optional: application.is_optional,
                unless_pay: None,
                entry_onset: ContinuousEffectOnset::WhenFollowed,
            });
        }
    }

    // CR 602.5 + CR 603.2a: "[subject] activated abilities can't be activated" —
    // the EFFECT/predicate form (Dovin Baan, Xathrid Gorgon, Braided Net), mirror
    // of the static dispatch in `oracle_static/dispatch.rs` (`StaticMode::CantBeActivated`).
    // Splits the same way as the `must be blocked` arm: `before` is the subject
    // ("its", "that creature", "target creature", "~"). Bare possessive/pronoun
    // anaphors ("its"/"it"/"their"/"that creature"/"~") refer back to a previously
    // targeted permanent in the same conjunction (Dovin Baan: "up to one target
    // creature gets -3/-0 and its activated abilities can't be activated"), so they
    // bind to `ParentTarget`; `parse_subject_application` resolves the typed-subject
    // forms ("target creature's", "each creature you control").
    // CR 605.1a: split on the predicate with either apostrophe glyph so a U+2019
    // effect clause ("target creature's activated abilities can't be activated
    // unless they're mana abilities") still reaches the shared exemption scan.
    if let Some((before, _)) = tp
        .split_around(" activated abilities can't be activated")
        .or_else(|| tp.split_around(" activated abilities can\u{2019}t be activated"))
    {
        let subject = before.original.trim();
        let application = subject_application_for_cant_be_activated(subject, ctx)?;
        let affected = static_affected_for_application(&application);
        // CR 605.1a: "unless they're mana abilities" exemption rides on the mode.
        let exemption = parse_cant_be_activated_exemption_in_text(&lower);
        // CR 611.2b + CR 110.5: "for as long as it remains tapped" (Braided Net)
        // ties the prohibition to the target's tap state. Without that suffix the
        // window is UNSTATED here, and it must stay `None`.
        //
        // CR 611.2a: this value lands on BOTH the embedded `GenericEffect.duration`
        // and the clause CARRIER below, so an injected `UntilEndOfTurn` default made
        // both indistinguishable from a printed window and
        // `with_clause_chain_duration` / `apply_duration_to_effect` declined to
        // distribute the enclosing sentence's window into either. Measured: Dovin
        // Baan, Edifice of Authority and Mythos of Vadrok print "until your next turn"
        // on the head and had this prohibition end a full turn early. Emitting
        // verbatim lets the head window reach it; the resolver
        // (`game/effects/effect.rs`) remains the single authority for the fallback
        // when nothing is printed anywhere.
        let duration = tapped_bound_prohibition_duration(&lower);
        let mode = StaticMode::CantBeActivated {
            who: ProhibitionScope::AllPlayers,
            source_filter: TargetFilter::SelfRef,
            exemption,
            // CR 606.2: "<subject>'s activated abilities can't be activated"
            // (Dovin Baan, Xathrid Gorgon) is not kind-narrowed.
            kind: None,
        };
        return Some(ParsedEffectClause {
            history: Vec::new(),
            damage_source_subject: None,
            head_text: None,
            optional_targeting: false,
            unlowered_guard: None,
            linked_exile_return: None,
            effect: Effect::GenericEffect {
                static_abilities: vec![StaticDefinition::new(mode.clone())
                    .affected(affected)
                    .modifications(vec![ContinuousModification::AddStaticMode { mode }])],
                duration: duration.clone(),
                target: application.target,
                end_cost: None,
            },
            distribute: None,
            multi_target: None,
            duration,
            sub_ability: None,
            condition: None,
            optional: false,
            unless_pay: None,
            entry_onset: ContinuousEffectOnset::WhenFollowed,
        });
    }

    // CR 701.19c: "[subject] can't be regenerated [this turn]" — the standalone,
    // until-end-of-turn form (Hurr Jackal, Furnace Brood, Lim-Dûl's Cohort).
    // Marks the subject so regeneration shields are not applied the next time it
    // would be destroyed. Splits the same way as the `must be blocked` /
    // `activated abilities can't be activated` arms: `before` is the subject
    // ("target creature", "that creature", "it", "~"). Bare pronoun/anaphor
    // subjects bind to `ParentTarget` via `subject_application_for_cant_be_activated`
    // (Lim-Dûl's Cohort: "Destroy target creature ... That creature can't be
    // regenerated this turn." → "that creature" → ParentTarget), while
    // "target creature" routes through the full subject grammar. The predicate
    // itself is an anchored nom production that absorbs the optional "this turn"
    // suffix; the duration is encoded directly as `UntilEndOfTurn`.
    if let Some((before_lower, (), _)) =
        nom_primitives::scan_preceded(&lower, parse_cant_be_regenerated_predicate)
    {
        let subject = text[..before_lower.len()].trim();
        // CR 608.2c + CR 701.19c: the DAMAGE-form anaphor ("a creature/creatures/
        // a permanent dealt damage this way") binds to the preceding damage
        // clause's published set (`TrackedSet`) rather than a fresh target.
        // Tried first so it pre-empts the generic subject resolution; non-damage
        // subjects (Hurr Jackal, Lim-Dûl's Cohort) return None here and fall
        // through to `subject_application_for_cant_be_activated`.
        let application = subject_application_for_cant_be_regenerated(subject)
            .or_else(|| subject_application_for_cant_be_activated(subject, ctx))?;
        let affected = static_affected_for_application(&application);
        let mode = StaticMode::CantBeRegenerated;
        return Some(ParsedEffectClause {
            history: Vec::new(),
            damage_source_subject: None,
            head_text: None,
            optional_targeting: false,
            unlowered_guard: None,
            linked_exile_return: None,
            effect: Effect::GenericEffect {
                static_abilities: vec![StaticDefinition::new(mode.clone())
                    .affected(affected)
                    .modifications(vec![ContinuousModification::AddStaticMode { mode }])],
                duration: Some(Duration::UntilEndOfTurn),
                target: application.target,
                end_cost: None,
            },
            distribute: None,
            multi_target: None,
            duration: Some(Duration::UntilEndOfTurn),
            sub_ability: None,
            condition: None,
            optional: false,
            unless_pay: None,
            entry_onset: ContinuousEffectOnset::WhenFollowed,
        });
    }

    // CR 510.1a: "[subject] assigns no combat damage [this turn/this combat]"
    // Transient rule modification that prevents combat damage assignment.
    if let Some((before, after)) = tp.split_around(" assigns no combat damage") {
        let subject = before.original.trim();
        let application =
            parse_subject_application_for(subject, ctx, AnaphorConsumer::AffectedObject)?;
        // CR 514.2: "this combat" → UntilEndOfCombat; default "this turn" → UntilEndOfTurn.
        let after_lower = after.lower.trim_start();
        let duration = if after_lower.starts_with("this combat") {
            Duration::UntilEndOfCombat
        } else {
            Duration::UntilEndOfTurn
        };
        let affected = static_affected_for_application(&application);
        return Some(ParsedEffectClause {
            history: Vec::new(),
            damage_source_subject: None,
            head_text: None,
            optional_targeting: false,
            unlowered_guard: None,
            linked_exile_return: None,
            effect: Effect::GenericEffect {
                static_abilities: vec![StaticDefinition::new(StaticMode::AssignNoCombatDamage)
                    .affected(affected)
                    .modifications(vec![ContinuousModification::AssignNoCombatDamage])],
                duration: Some(duration.clone()),
                target: application.target,
                end_cost: None,
            },
            distribute: None,
            multi_target: None,
            duration: Some(duration),
            sub_ability: None,
            condition: None,
            optional: false,
            unless_pay: None,
            entry_onset: ContinuousEffectOnset::WhenFollowed,
        });
    }

    let (subject, predicate) = if let Some(pos) = tp.find(" can't ") {
        let (before, after) = tp.split_at(pos);
        (before.original.trim(), after.original[1..].trim())
    } else if let Some(pos) = tp.find(" cannot ") {
        let (before, after) = tp.split_at(pos);
        (before.original.trim(), after.original[1..].trim())
    } else if let Some(pos) = tp.find(" doesn't untap") {
        // CR 302.6: "doesn't untap during [controller's] untap step"
        let (before, after) = tp.split_at(pos);
        (before.original.trim(), after.original[1..].trim())
    } else {
        let pos = tp.find(" don't untap")?;
        let (before, after) = tp.split_at(pos);
        (before.original.trim(), after.original[1..].trim())
    };
    // A conditional combat clause must retain its leading condition instead of
    // allowing this subject-effect path to parse only the terminal
    // "can't attack or block" predicate. The static-line dispatcher owns the
    // Prahv-shaped controller clauses; other subjects (Unstickerify is the
    // printed witness) remain an honest unsupported effect rather than an
    // unconditional SelfRef restriction. The leading "if " parse is a nom
    // combinator so this guard cannot accept a substring later in the subject.
    let subject_lower = subject.to_lowercase();
    if tag::<_, _, OracleError<'_>>("if ")
        .parse(subject_lower.as_str())
        .is_ok()
    {
        return None;
    }
    let application = parse_subject_application_for(subject, ctx, AnaphorConsumer::AffectedObject)?;
    let mut clause = build_restriction_clause(application, predicate)?;
    // CR 611.2a: "this turn" on the cast-relative subject also bounds the
    // resolved rule effect; it is not an indefinite grant over future turns.
    if clause.duration.is_none() {
        if let Ok((_, (_, Some(duration)))) = parse_spell_subject(&subject.to_lowercase()) {
            clause.duration = Some(duration.clone());
            if let Effect::GenericEffect {
                duration: effect_duration,
                ..
            } = &mut clause.effect
            {
                *effect_duration = Some(duration);
            }
        }
    }
    Some(clause)
}

/// CR 702.3b: "[subject] can attack [<segment>] as though it/they didn't have defender"
/// Produces a GenericEffect with CanAttackWithDefender static mode.
fn try_parse_can_attack_with_defender(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    let lower = text.to_lowercase();
    // The all-consuming policy is (c)'s base behaviour and it is NOT respelled
    // here: `split_defender_exception_predicate_all_consuming` applies the module's
    // single `all_consuming_defender_tail`, the same policy
    // `is_can_attack_despite_defender_predicate` applies. Before this change (c)
    // likewise carried no policy of its own — it shared that predicate — so this
    // preserves base's topology rather than adding a second spelling. Dropping the
    // all-consuming entry point here in favour of the bare adapter lets (c) claim a
    // clause the continuous compound must have; guarded by
    // `walking_bulwark_comma_compound_carries_the_anchored_condition`.
    // This also REPLACES base's `TextPair` lookup of
    // `" can attack"`, a non-combinator dispatch, with a word-boundary
    // combinator scan.
    let (subject_lower, segment) =
        defender_exception::split_defender_exception_predicate_all_consuming(&lower)?;
    // ASCII lowercasing preserves byte lengths, so the LOWER prefix's length
    // indexes the original-case text.
    let subject = text[..subject_lower.len()].trim();
    let application = parse_subject_application_for(subject, ctx, AnaphorConsumer::AffectedObject)?;
    // CR 611.2a: the permission's duration comes from the RECOGNIZED
    // defender-exception segment, never from the whole clause. Base derived it
    // from a bare whole-clause substring test for the words "this turn", which
    // cannot tell a duration adverbial
    // on the PERMISSION ("can attack this turn as though …") from a "this turn"
    // that qualifies the SUBJECT ("target creature that was dealt damage this
    // turn …"). The latter is a damage-history filter on which creature is
    // selected; it says nothing about when the permission ends, and reading it
    // as `UntilEndOfTurn` published a permission that silently expired.
    //
    // The shared recognizer has already classified the segment, so the answer is
    // a total function of that classification. Exhaustive per CLAUDE.md: a new
    // terminal must force a decision here rather than inherit `None`.
    //
    // Guarded in both directions by
    // `defender_exception_duration_comes_from_the_segment_not_the_subject`:
    // the subject-carried fixture reds if this widens back to the whole clause,
    // and the permission-duration control reds if it narrows to always-`None`.
    let duration = match &segment {
        defender_exception::DefenderExceptionSegment::DurationAdverbial => {
            Some(Duration::UntilEndOfTurn)
        }
        defender_exception::DefenderExceptionSegment::Unrestricted
        | defender_exception::DefenderExceptionSegment::AnchoredClass(_)
        | defender_exception::DefenderExceptionSegment::UnanchorableClass { .. }
        | defender_exception::DefenderExceptionSegment::UnrecognizedClass { .. } => None,
    };
    let affected = static_affected_for_application(&application);
    let mut def = StaticDefinition::new(StaticMode::CanAttackWithDefender)
        .affected(affected)
        .modifications(vec![ContinuousModification::AddStaticMode {
            mode: StaticMode::CanAttackWithDefender,
        }])
        .description(text.to_string());
    // NEVER an unconditioned CanAttackWithDefender for an interposed line — that is
    // the issue #8785 defect shape. Guarded by
    // `interposed_class_is_supported_on_the_effect_production`.
    if let Some(condition) = segment.permission_condition() {
        def = def.condition(condition);
    }
    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::GenericEffect {
            static_abilities: vec![def],
            duration: duration.clone(),
            target: application.target,
            end_cost: None,
        },
        duration,
        sub_ability: None,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

/// CR 702.11e + CR 702.18a + CR 609.4: "[Duration,] [subject] can be the target[s]
/// of spells and abilities [you control] as though it/they didn't have
/// hexproof/shroud".
///
/// FAILS CLOSED for every beneficiary/quality combination. The only runtime
/// hook is the player-scoped `StaticMode::IgnoreHexproof` grant
/// (`player_ignores_hexproof`), which carries no subject filter: it would widen
/// "creatures your opponents control with hexproof" to every hexproof permanent
/// an opponent controls, and `player_cannot_be_targeted_by` never consults it, so
/// it cannot reach "your opponents" (Detection Tower). Until the grant can carry
/// the subject filter and reach player hexproof, the clause is surfaced as a
/// named gap so the card does not count as supported while wrong. The STATIC
/// form ("… can be the target of … as though …") is parsed separately in
/// `oracle_static` and is unaffected.
fn try_parse_targeting_bypass_clause(text: &str) -> Option<ParsedEffectClause> {
    let (text, duration) = strip_leading_duration(text);
    let lower = text.to_lowercase();
    let (tail, _subject_lower) = take_until::<_, _, OracleError<'_>>(" can be the target")
        .parse(lower.as_str())
        .ok()?;
    let (rest, _) = terminated(
        parse_targeting_bypass_tail,
        opt(tag::<_, _, OracleError<'_>>(".")),
    )
    .parse(tail)
    .ok()?;
    if !rest.is_empty() {
        return None;
    }
    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::unimplemented("targeting_bypass_unmodeled", text),
        duration,
        sub_ability: None,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

/// CR 509.1a + CR 509.1b: "[subject] can block an additional creature [this turn]"
/// Produces a GenericEffect with ExtraBlockers { count: Some(1) } static mode.
/// Mirrors the static-ability parser in `oracle_static.rs` but for activated/triggered
/// effect text where the grant is transient (until end of turn).
fn try_parse_can_block_additional(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    let lower = text.to_lowercase();
    let (subject_lower, predicate_lower) =
        nom_primitives::scan_split_at_phrase(&lower, |i| tag("can block ").parse(i))?;
    let subject_text = &text[..subject_lower.len()];
    let application = if subject_text.trim().is_empty() {
        SubjectApplication {
            affected: TargetFilter::ParentTarget,
            target: Some(TargetFilter::ParentTarget),
            multi_target: None,
            inherits_parent: true,
            is_optional: false,
            player_anaphor: None,
        }
    } else {
        parse_subject_application_for(subject_text.trim(), ctx, AnaphorConsumer::AffectedObject)?
    };

    let (_rest, (_, _, _, _, _, count, duration, _)) = all_consuming((
        tag("can"),
        tag(" "),
        tag("block"),
        tag(" "),
        opt(tag("up to ")),
        parse_extra_blockers_count,
        parse_block_grant_duration,
        opt(tag(".")),
    ))
    .parse(predicate_lower)
    .ok()?;
    // CR 611.2a: the parsed window stands alone — a suffix-free grant (the
    // subjectless, inherited-subject form) states NO window and must stay `None`
    // so an enclosing printed window can distribute onto it. The end-of-turn
    // fallback for a genuinely windowless grant lives in the resolver
    // (`game/effects/effect.rs`), which already applies `.unwrap_or`.
    let mode = StaticMode::ExtraBlockers { count };
    let affected = static_affected_for_application(&application);
    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::new(mode.clone())
                .affected(affected)
                .modifications(vec![ContinuousModification::AddStaticMode { mode }])],
            duration: duration.clone(),
            target: application.target,
            end_cost: None,
        },
        duration,
        sub_ability: None,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

pub(super) fn is_can_block_extra_predicate(lower: &str) -> bool {
    all_consuming((
        tag::<_, _, OracleError<'_>>("can"),
        tag(" "),
        tag("block"),
        tag(" "),
        opt(tag("up to ")),
        parse_extra_blockers_count,
        parse_block_grant_duration,
        opt(tag(".")),
    ))
    .parse(lower.trim())
    .is_ok()
}

/// CR 702.3b: predicate-only "can attack [<segment>] as though [it|they]
/// didn't have defender" — the subjectless conjunct left after the sequence
/// splitter peels it off a "<subject> gets +N/-M ... and ..." compound. Mirrors
/// `is_can_block_extra_predicate`; used by `combat_requirement_conjunct_prepend`
/// to re-attach the subject so `try_parse_can_attack_with_defender` can fire.
///
/// Delegates to the ONE shared recognizer
/// (`oracle_nom::defender_exception`), so this predicate and every production
/// that emits a `CanAttackWithDefender` agree about the grammar.
///
/// Widening this predicate widens its TWO remaining consumers at this candidate:
/// `build_defender_attack_continuous_compound`'s GATE (the loop below that gate
/// calls `defender_exception_predicate_all_consuming` directly, as its own separate
/// application of the same policy) and
/// `sequence::combat_requirement_conjunct_prepend` (unedited). Before this change
/// there were three; `try_parse_can_attack_with_defender` moved to
/// `split_defender_exception_predicate_all_consuming` in this same commit.
/// Every grammar site that EMITS a `CanAttackWithDefender` must carry the
/// interposed class's condition onto it — an unconditioned one on an interposed
/// line is the issue #8785 defect shape reappearing on a sibling grammar.
/// Re-materialize either figure with
/// `grep -rn "is_can_attack_despite_defender_predicate" crates/ --include=*.rs`;
/// the count is a command's output, not a remembered list.
pub(super) fn is_can_attack_despite_defender_predicate(lower: &str) -> bool {
    // `lower.trim()` is BASE's own trim, preserved verbatim: base was
    // `all_consuming(..).parse(lower.trim())`. The classifier module does NOT
    // trim on the caller's behalf.
    //
    // The choice of `defender_exception_predicate_all_consuming` over the bare
    // `parse_defender_exception_predicate` IS this line's retained all-consuming
    // policy. Drop it and the continuous compound's gate OPENS for a defender
    // segment carrying trailing text, pushing an unconditioned
    // `CanAttackWithDefender`. Guarded by
    // `defender_segment_with_trailing_text_is_refused_by_the_shared_all_consuming_policy`.
    defender_exception::defender_exception_predicate_all_consuming(lower.trim()).is_some()
}

/// CR 509.1b: predicate-only "can't be blocked [this turn] [except by … | by …]"
/// conjunct left after the sequence splitter peels a trailing evasion restriction
/// off a keyword/P/T grant ("gain haste until end of turn and can't be blocked
/// this turn except by creatures with haste"). Used by
/// `combat_requirement_conjunct_prepend` to re-attach the subject.
pub(super) fn is_cant_be_blocked_restriction_predicate(lower: &str) -> bool {
    let trimmed = lower.trim().trim_end_matches('.').trim();
    parse_cant_be_blocked_restriction_predicate(trimmed).is_ok()
        || parse_restriction_modes(trimmed).is_some_and(|modes| {
            modes.iter().any(|mode| {
                matches!(
                    mode,
                    StaticMode::CantBeBlocked
                        | StaticMode::CantBeBlockedBy { .. }
                        | StaticMode::CantBeBlockedExceptBy { .. }
                )
            })
        })
}

fn parse_cant_be_blocked_restriction_predicate(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = alt((
        tag::<_, _, OracleError<'_>>("can't be blocked"),
        tag("cannot be blocked"),
    ))
    .parse(input)?;
    let (input, _) = opt(alt((tag(" this turn"), tag(" this combat")))).parse(input)?;
    if input.is_empty() {
        return Ok((input, ()));
    }
    let (input, _) = (tag(" "), alt((tag("except by "), tag("by "))), rest).parse(input)?;
    Ok((input, ()))
}

fn parse_extra_blockers_count(input: &str) -> OracleResult<'_, Option<u32>> {
    alt((
        map(
            (
                nom_primitives::parse_number,
                tag(" additional creature"),
                opt(tag("s")),
            ),
            |(count, _, _)| Some(count),
        ),
        value(
            None,
            (
                tag("any"),
                tag(" "),
                tag("number"),
                tag(" "),
                tag("of"),
                tag(" "),
                tag("creatures"),
            ),
        ),
    ))
    .parse(input)
}

fn parse_block_grant_duration(input: &str) -> OracleResult<'_, Option<Duration>> {
    // The phrase→`Duration` mapping is owned by the single duration grammar
    // (`oracle_nom/duration.rs`); this adapter owns only the slot's leading
    // space and optionality.
    opt(preceded(tag(" "), parse_duration)).parse(input)
}

/// CR 303.4b: The `EnchantedPlayer` relative-player scope — produced
/// by an "attack[s] enchanted player" trigger condition
/// (`relative_player_scope_for_condition`, oracle_trigger.rs) — resolves a bare
/// player anaphor ("that player" / "them" / "they") in the effect body to the
/// enchanted player the attack was declared against, via
/// `TargetFilter::DefendingPlayer { reading: AsDeclared }` (CR 508.7a: a reselection does not change it).
///
/// Single authority for the scope→filter binding, consulted by all three parallel
/// "that player"/"them" anaphor resolvers — `parse_subject_application` (this
/// module), `that_player_library_filter` (imperative.rs), and
/// `resolve_player_anaphor_damage_recipient` (lower.rs) — so the scope value the
/// trigger layer emits has ONE mapping every consumer honors, rather than a
/// binding only the subject-application verb forms understand. Covers the whole
/// "attack enchanted player" curse class (Archnemesis + the Curse cycle),
/// including future bodies that mill/damage "that player"/"them".
pub(super) fn enchanted_player_anaphor_filter(
    scope: Option<&ControllerRef>,
) -> Option<TargetFilter> {
    // CR 303.4b + CR 508.7a: "that player" is the enchanted player the attack
    // named as declared.
    matches!(scope, Some(ControllerRef::EnchantedPlayer)).then_some(TargetFilter::DefendingPlayer {
        reading: AttackRelationReading::AsDeclared,
    })
}

/// CR 608.2c + CR 109.4: single authority for "the player a `Choose(Player)`
/// clause earlier in this chain selected" as a `TargetFilter`.
///
/// A resolution-time chosen player has no dedicated `TargetFilter` variant — it
/// is expressed as a player-only `Typed` filter whose `controller` carries the
/// `ChosenPlayer { index }` scope, which is what the runtime filter evaluates
/// against `ability.chosen_players`. Every anaphor that can name that player
/// ("they" as a subject, "them" as a damage recipient) must produce the SAME
/// filter, so the construction lives here rather than being rebuilt per site.
pub(super) fn chosen_player_anaphor_filter(scope: Option<&ControllerRef>) -> Option<TargetFilter> {
    let scope @ ControllerRef::ChosenPlayer { .. } = scope? else {
        return None;
    };
    Some(TargetFilter::Typed(crate::types::ability::TypedFilter {
        controller: Some(scope.clone()),
        ..Default::default()
    }))
}

/// CR 115.1 + CR 109.4 + CR 608.2c: The single player a subject phrase
/// introduces as the antecedent of a "that player" / "they" in its own
/// predicate. A declared player subject ("target player", "target opponent")
/// names itself; an object subject names its controller. A subject declaring
/// several players ("any number of target opponents each …") names no single
/// player: each member is the antecedent in turn, so no declared slot can stand
/// for it.
pub(super) fn subject_player_antecedent(subject: &SubjectPhraseAst) -> Option<ControllerRef> {
    if let Some((actor, _)) = declared_owner_subject_seed(
        subject.affected.as_ref(),
        subject.target.as_ref(),
        subject.multi_target.as_ref(),
    ) {
        return Some(actor);
    }
    if subject.multi_target.is_some() {
        return None;
    }
    let target = subject.target.as_ref()?;
    if let Some(declared) = super::declared_player_controller_ref(target) {
        return Some(declared);
    }
    match target {
        TargetFilter::Typed(tf) if !tf.type_filters.is_empty() => match tf.controller.as_ref()? {
            // "target creature you control": the caster is not a third-person
            // "that player" / "they" antecedent, so the subject seeds nothing.
            ControllerRef::You => None,
            // "target creature an opponent controls": the targeted object's
            // controller.
            ControllerRef::Opponent => Some(ControllerRef::ParentTargetController),
            other @ (ControllerRef::ScopedPlayer
            | ControllerRef::TargetPlayer
            | ControllerRef::TargetOpponent
            | ControllerRef::ParentTargetController
            | ControllerRef::EventTargetController
            | ControllerRef::ParentTargetOwner
            | ControllerRef::DefendingPlayer { .. }
            | ControllerRef::ChosenPlayer { .. }
            | ControllerRef::DeclaredPlayer { .. }
            | ControllerRef::SourceChosenPlayer
            | ControllerRef::TriggeringPlayer
            | ControllerRef::EnchantedPlayer
            | ControllerRef::ActivePlayer
            | ControllerRef::SpecificPlayer { .. }) => Some(other.clone()),
        },
        _ => None,
    }
}

/// CR 608.2c + CR 608.2k + CR 109.4 / CR 108.3: The single OBJECT a subject
/// phrase introduces as the antecedent of a bare object pronoun ("it", "them")
/// in its own predicate.
///
/// A POSSESSIVE-PLAYER subject names a player only by way of an object that
/// player controls or owns, so the possessor is still in scope for the
/// predicate and is the nearest antecedent its pronoun has. The printed shape
/// is `"<determiner> <noun>'s controller|owner <verb>s it"` — "that creature's
/// controller sacrifices IT at end of combat" (Basalt Golem), "its controller
/// may sacrifice IT" (Star Athlete), "that creature's owner shuffles IT into
/// their library" (Weeping Angel), "Target creature's owner shuffles IT into
/// their library" (Ominous Cemetery), "That creature's owner puts IT on their
/// choice of the top or bottom of their library" (Tolarian Contempt). The new
/// authority covers all of them on the typed AST; one card's lowering actually
/// MOVES, because the rest are already claimed or already bound (below).
/// CR 608.2c is the authorizing rule — "read the whole text and apply the rules
/// of English to the text" — and CR 608.2k is what lets that untargeted
/// reference keep naming the same object once the effect applies.
///
/// `ParentTargetController` (CR 109.4) and `ParentTargetOwner` (CR 108.3) are
/// the actor filters this grammar's possessor produces, so the pronoun names
/// `ParentTarget` — the same referent those two actors resolve through at
/// runtime (`ability_utils::parent_target_controller` / `parent_target_owner`).
///
/// An explicitly declared single-object owner subject is projected first by
/// `declared_owner_subject_seed`. Its declared slot proves the pin, including
/// zero-to-one cardinality; it does not need the controller-anaphor proxy below.
/// The following conditions govern every other possessive route.
///
/// # Two conditions, and the second is a safety property, not a nicety
///
/// The subject must resolve to one of those two actor filters AND must carry
/// `PlayerAnaphor::ItsController`, the discriminant the four subject arms that
/// print the possessive anaphor stamp ("its controller", "their controller",
/// "[the|that] `<noun>`'s controller", plus their `may` forms). The
/// chain-spanning antecedent in `oracle_effect::mod`'s chunk loop shares that
/// rung — deliberately, so the two seams agree on the shapes they both see —
/// but the predicates are NOT equal: the arming rung additionally admits any
/// `is_optional` subject (a base behaviour it must not narrow) and never
/// admits `ParentTargetOwner`, which has its own single-shot local.
///
/// The discriminant is a PROXY, and the thing it stands for is what makes the
/// pin sound: every subject it accepts must resolve to a referent that carries
/// a currency guard. `only_a_pinned_referents_possessor_is_pinnable` is the
/// tripwire for the day that proxy stops holding — read it before widening
/// this predicate.
///
/// Requiring the discriminant is what keeps this pin off referents that carry
/// no CR 400.7 guard. `ParentTarget` resolves through a ladder
/// (`targeting::resolved_targets`) whose last rung, for an ability that pinned
/// no target, falls back to the ability's own source object WITHOUT the
/// self-reference currency check the `SelfRef` arm of that same function
/// applies. Pinning a possessive subject whose runtime referent degrades to
/// that rung therefore converts a CR 400.7-correct no-op into an action on a
/// source that left and returned under the same storage id. An attachment-host
/// possessor ("enchanted permanent's controller sacrifices it") carries the host
/// filter as its `target` instead of the discriminant; the host is bound and
/// pinned at resolution, so it is admitted. Basalt Golem's DELAYED
/// ability snapshots the blocker into `ability.targets`, so its referent is
/// pin-checked against `ResolvedAbility::target_incarnations` — for a
/// single-object pin the early return at `effects/sacrifice.rs`'s
/// `pinned_object_targets_all_stale` fires first, and
/// `ResolvedAbility::live_object_targets` applies the same
/// `target_pin_is_current` on the paths that reach it.
///
/// # Why the measured blast radius is one card (Basalt Golem)
///
/// Every other printed member of the shape is claimed by a DEDICATED
/// WHOLE-CLAUSE recognizer that runs before `parse_clause_ast` and derives the
/// moved object from the possessor text itself, so it never reaches this
/// function at all: `try_parse_owner_of_target_shuffle` (Ominous Cemetery,
/// Watery Grasp, Cerulean Sphinx, and Weeping Angel's prevention rider) and
/// `try_parse_put_on_top_or_bottom` (Tolarian Contempt). Animate Dead and
/// Dance of the Dead are built by `try_parse_reanimator_aura_etb_effect_ir`,
/// which hard-codes `Sacrifice { ParentTarget }` in `build_aura_attach_clause`;
/// Necromancy prints the same sentence but is NOT claimed by that recognizer's
/// grant-shape sibling — its whole ETB line is a `granter_reference_unreached`
/// gap at base and at head, so its possessive never reaches this seam either.
/// Two further rungs would reach the same `ParentTarget` value if a card
/// arrived through them, which is why the pin is idempotent rather than
/// additive — an earlier clause's declared referent via `prior_typed_referent`,
/// and `oracle_replacement::rewrite_parent_target_to_post_replacement_damage_target`.
///
/// # What the discriminant requirement excludes
///
/// * A SOURCE-possessive subject ("~'s controller sacrifices it" — Soul Ransom)
///   produces `TargetFilter::SourceController`, never either parent-target
///   actor, so it cannot reach this function at all: its possessor IS the
///   ability's own source.
/// * The BARE player anaphors — "that player" / "the player", which stamp
///   `PlayerAnaphor::ThatPlayer`, and "they" / "they may" / "they each", whose
///   arm stamps nothing — print no possessor. They RE-STATE an antecedent an
///   earlier clause introduced rather than introducing one, so pinning their
///   predicate's pronoun would override a nearer binding the trigger condition
///   or the chain already established. Both are refused by the positive
///   requirement above; neither needed a blacklist entry, which is why the
///   predicate reads one variant instead of enumerating the rest.
/// * Three routes print a possessor, or none, while stamping no discriminant,
///   and are excluded with it: the generic `subject_filter_application` route a
///   `parse_target`-recognized possessor takes, the
///   "`<noun>'s controller or that player`" disjunct (Acorn Catapult), and the
///   attacking-player anaphor, which prints no possessor and reaches
///   `ParentTargetController` whenever no nearer player scope is live. The one
///   printed attacking-player subject with a bare object pronoun in its
///   predicate (Contested Game Ball, "the attacking player gains control of
///   this artifact and untaps it") answers with its event-context filter and is
///   measured unchanged base-to-head.
///
/// The owner half of the grammar is reachable in principle but not in practice:
/// the four `its owner` / `[the|that] <noun>'s owner` subject arms stamp
/// `player_anaphor: None` where their controller counterparts stamp
/// `ItsController`. That asymmetry is pre-existing and is left alone here;
/// `ParentTargetOwner` stays in the accepted set because it is the same printed
/// grammar, and a future card arriving with the discriminant should bind.
///
/// Outside the declared-owner projection, declines a multi-target subject for the same reason
/// [`subject_player_antecedent`] does: each announced object is the antecedent
/// in turn, so no single `ParentTarget` can stand for them. No route that
/// yields either actor filter builds a `multi_target` today, so that guard
/// mirrors the sibling rather than gating a reachable shape.
///
/// NOT a field-for-field sibling of [`subject_player_antecedent`], which keys
/// on `subject.target` and returns `None` whenever it is absent. This keys on
/// `subject.affected`, because a possessive-player subject announces no object
/// target of its own — the possessor is the referent its ACTOR filter resolves
/// through, which is what `affected` carries.
pub(super) fn subject_possessive_object_antecedent(
    subject: &SubjectPhraseAst,
) -> Option<TargetFilter> {
    if let Some((_, object)) = declared_owner_subject_seed(
        subject.affected.as_ref(),
        subject.target.as_ref(),
        subject.multi_target.as_ref(),
    ) {
        return Some(object);
    }
    if subject.multi_target.is_some() {
        return None;
    }
    // CR 303.4b: a host possessor names the attached permanent itself.
    if subject.affected == Some(TargetFilter::ParentTargetController)
        && subject
            .target
            .as_ref()
            .is_some_and(TargetFilter::contains_source_attachment_host)
    {
        return Some(TargetFilter::ParentTarget);
    }
    if !matches!(subject.player_anaphor, Some(PlayerAnaphor::ItsController)) {
        return None;
    }
    matches!(
        subject.affected,
        Some(TargetFilter::ParentTargetController | TargetFilter::ParentTargetOwner)
    )
    .then_some(TargetFilter::ParentTarget)
}

/// CR 108.3 + CR 608.2c: an explicitly declared single object's owner is the
/// actor, and that same object is the predicate's object antecedent. Optional
/// one still declares a slot; plural and unpinned possessors do not prove one.
pub(super) fn declared_owner_subject_seed(
    affected: Option<&TargetFilter>,
    target: Option<&TargetFilter>,
    multi_target: Option<&MultiTargetSpec>,
) -> Option<(ControllerRef, TargetFilter)> {
    if affected != Some(&TargetFilter::ParentTargetOwner) {
        return None;
    }
    let target = target?;
    if super::target_filter_can_target_player(target) || matches!(target, TargetFilter::Any) {
        return None;
    }
    if let Some(multi) = multi_target {
        if !matches!(multi.min, QuantityExpr::Fixed { value: 0 | 1 })
            || !matches!(multi.max, Some(QuantityExpr::Fixed { value: 1 }))
        {
            return None;
        }
    }
    Some((ControllerRef::ParentTargetOwner, TargetFilter::ParentTarget))
}

/// CR 115.1 + CR 608.2c: an owner anaphor can also name the object declared
/// by the preceding instruction. Owner wording alone is not an object pin.
pub(super) fn owner_subject_seed(
    subject: &SubjectPhraseAst,
    ctx: &ParseContext,
) -> Option<(ControllerRef, TargetFilter)> {
    declared_owner_subject_seed(
        subject.affected.as_ref(),
        subject.target.as_ref(),
        subject.multi_target.as_ref(),
    )
    .or_else(|| {
        if subject.affected != Some(TargetFilter::ParentTargetOwner)
            || subject.target.is_some()
            || subject.multi_target.is_some()
            || ctx.token_created_in_chain
        {
            return None;
        }
        if let Some(target) = &ctx.chain_declared_object_target {
            if !matches!(target, TargetFilter::Typed(_))
                || super::target_filter_can_target_player(target)
            {
                return None;
            }
        } else {
            // CR 115.1 + CR 608.2c: a disjunction in one declared slot gives
            // both pronouns the same object. The pending resolution-time bare
            // choice admits only a single Typed filter, never this Or.
            let target @ TargetFilter::Or { filters } = ctx.chain_prior_chosen_target.as_ref()?
            else {
                return None;
            };
            if filters.is_empty()
                || !filters.iter().all(|filter| {
                    matches!(filter, TargetFilter::Typed(_))
                        && !super::target_filter_can_target_player(filter)
                })
                || ctx
                    .object_pronoun_ref
                    .as_ref()
                    .is_some_and(|target| *target != TargetFilter::ParentTarget)
            {
                return None;
            }
            let DeclaredSlotRegistry::Known(entries) = &ctx.chain_declared_slots else {
                return None;
            };
            let [slot] = entries.as_slice() else {
                return None;
            };
            if slot.index != Some(0) || &slot.filter != target {
                return None;
            }
        }
        Some((ControllerRef::ParentTargetOwner, TargetFilter::ParentTarget))
    })
}

/// Which player-subject anaphor a standalone "that/the player" clause names.
///
/// Both forms resolve to an event-context `TargetFilter` via
/// `parse_event_context_ref`, and they diverge in exactly one place: on a
/// player-attached Aura/Curse (`relative_player_scope == EnchantedPlayer`), a
/// bare `Player` anaphor rebinds to the attack event's defender, while an
/// `AttackingPlayer` anaphor always names the attacker
/// (CR 506.2) and must keep its event-context filter. Carrying the
/// distinction as a typed discriminant lets the enchanted-player guard branch on
/// the parsed kind instead of re-matching the subject's text label.
#[derive(Clone, Copy)]
enum PlayerSubjectAnaphor {
    /// "that player" / "the player".
    Player,
    /// "that attacking player" / "the attacking player".
    AttackingPlayer,
}

/// CR 608.2c: which consumer reads a subject's "that [type]" anaphor.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AnaphorConsumer {
    /// The affected object of a continuous grant, restriction or type/P&T change
    /// ("That creature can't be blocked this turn"): an anaphor naming the chain's
    /// declared object target binds that target (CR 601.2c), and nothing when the
    /// optional target was declined (CR 115.6). A bare "they" in this position
    /// whose nearest earlier clause acted on an object set names that set, not an
    /// iterated-player frame (`resolve_they_pronoun`).
    AffectedObject,
    /// Every other reader (the imperative fallback, damage source and recipient
    /// stamps): keeps the trigger-source stamp.
    Other,
}

/// CR 108.3 + CR 608.2c: the owner-subject roles this parser recognizes,
/// classified ONCE through the typed subject authority so the source-owner
/// shuffle branch and the selected-owner placement route cannot drift.
pub(super) enum OwnerSubject {
    /// "~'s owner" names the ability source's owner (Cerulean Sphinx); it
    /// declares no target.
    Source,
    /// "the owner of target X" / "target X's owner" carries the announced
    /// object whose owner acts.
    Selected(TargetFilter),
    /// "that creature's owner" / "Enchanted creature's owner" is a possessive
    /// noun anaphor: no declared target, and the moved object is the printed
    /// noun phrase.
    Anaphoric(TargetFilter),
}

pub(super) fn parse_owner_subject(subject: &str, ctx: &mut ParseContext) -> Option<OwnerSubject> {
    let mut trial = ctx.clone();
    if let Some(application) = parse_subject_application(subject, &mut trial) {
        if application.multi_target.is_none() {
            if application.affected == TargetFilter::Owner && application.target.is_none() {
                *ctx = trial;
                return Some(OwnerSubject::Source);
            }
            if application.affected == TargetFilter::ParentTargetOwner {
                if let Some(target) = application.target {
                    *ctx = trial;
                    return Some(OwnerSubject::Selected(target));
                }
            }
        }
    }
    // A possessive-anaphor actor declares no target of its own; the moved
    // object is the printed noun phrase, parsed through the shared type-phrase
    // entry point so attached-host and parent-anaphor nouns keep their filters.
    let idx = subject
        .find("'s owner") // allow-noncombinator: possessive boundary scan on an already-tokenized subject
        .or_else(|| subject.find("\u{2019}s owner"))?; // allow-noncombinator: the same scan for the typographic apostrophe
    let noun = subject[..idx].trim();
    if nom_primitives::scan_contains(&noun.to_ascii_lowercase(), "target ") {
        return None;
    }
    let (filter, remainder) = ctx.with_player_antecedents(|scoped| {
        crate::parser::oracle_target::parse_target_with_ctx(noun, scoped)
    });
    if !remainder.trim().is_empty() {
        return None;
    }
    Some(OwnerSubject::Anaphoric(filter))
}

pub(super) fn parse_subject_application(
    subject: &str,
    ctx: &mut ParseContext,
) -> Option<SubjectApplication> {
    parse_subject_application_for(subject, ctx, AnaphorConsumer::Other)
}

/// CR 601.2i + CR 109.5: spell subjects distinguish the caster's journal
/// from the current controller. Each optional qualifier uses the shared grammar.
fn parse_spell_subject(input: &str) -> OracleResult<'_, (TargetFilter, Option<Duration>)> {
    enum SpellQualifier {
        Type(TypeFilter),
        Property(FilterProp),
    }
    let (input, other) = opt(tag("other ")).parse(input)?;
    // CR 105.1 + CR 205.2a: color and card-type adjectives qualify the spells.
    let (input, qualifiers) = nom::multi::many0(terminated(
        alt((
            map(nom_primitives::parse_core_type, |core| {
                SpellQualifier::Type(super::conditions::core_type_to_type_filter(core))
            }),
            map(
                crate::types::text_grammar::parse_color_property,
                SpellQualifier::Property,
            ),
        )),
        tag(" "),
    ))
    .parse(input)?;
    let (input, _) = tag("spells you ").parse(input)?;
    let (input, cast_this_turn) = alt((
        value(false, tag("control")),
        value(true, tag("cast this turn")),
    ))
    .parse(input)?;
    let (input, _) = eof(input)?;
    let mut type_filters = Vec::new();
    let mut properties = Vec::new();
    for qualifier in qualifiers {
        match qualifier {
            SpellQualifier::Type(type_filter) => type_filters.push(type_filter),
            SpellQualifier::Property(property) => properties.push(property),
        }
    }
    if other.is_some() {
        properties.push(FilterProp::Another);
    }
    if cast_this_turn {
        properties.push(FilterProp::CastThisTurn {
            caster: ControllerRef::You,
        });
    }
    Ok((
        input,
        (
            TargetFilter::And {
                filters: vec![
                    TargetFilter::StackSpell,
                    TargetFilter::Typed(TypedFilter {
                        type_filters,
                        controller: (!cast_this_turn).then_some(ControllerRef::You),
                        properties,
                    }),
                ],
            },
            cast_this_turn.then_some(Duration::UntilEndOfTurn),
        ),
    ))
}

fn parse_subject_application_for(
    subject: &str,
    ctx: &mut ParseContext,
    consumer: AnaphorConsumer,
) -> Option<SubjectApplication> {
    if subject.trim().is_empty() {
        return None;
    }

    // CR 608.2c: A trailing "also" adverb is a natural-language additive
    // connector ("it also has …", "that creature also gains …") with no
    // semantic weight on the subject — it modifies the verb, not the
    // referent. `find_predicate_start` leaves it on the subject side because
    // it is not a predicate verb, so strip it here so the bare anaphor/typed
    // subject resolves identically to its non-"also" form. Mirrors the
    // self-ref "also" strip in `oracle_effect/mod.rs` (Expressive Firedancer),
    // generalized to every subject the subject-predicate parser accepts.
    let subject = subject
        .trim()
        // allow-noncombinator: structural adverb cleanup on already-isolated subject text (not parsing dispatch); mirrors the self-ref "also" strip in oracle_effect/mod.rs (PATTERNS.md §9)
        .strip_suffix(" also")
        .map(str::trim_end)
        .unwrap_or(subject);
    if subject.trim().is_empty() {
        return None;
    }

    let lower = subject.to_lowercase();

    if let Ok((_, (filter, _))) = parse_spell_subject(&lower) {
        return Some(SubjectApplication {
            affected: filter,
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        });
    }

    // CR 108.3 + CR 115.1: the owner is the actor, while the printed object
    // (including its optional cardinality) is the only announced target.
    if let Some(((), object_text)) = nom_on_lower(subject, &lower, |i| {
        value((), tag::<_, _, OracleError<'_>>("the owner of ")).parse(i)
    }) {
        let (object_text, multi_target) = super::strip_optional_target_prefix(object_text);
        let object_lower = object_text.to_lowercase();
        parse_declared_target_prefix
            .parse(object_lower.as_str())
            .ok()?;
        let mut trial = ctx.clone();
        let (filter, remainder) = parse_target_with_ctx(object_text, &mut trial);
        if !remainder.trim().is_empty()
            || super::target_filter_can_target_player(&filter)
            || matches!(filter, TargetFilter::Any)
        {
            return None;
        }
        *ctx = trial;
        return Some(SubjectApplication {
            affected: TargetFilter::ParentTargetOwner,
            target: Some(filter),
            multi_target,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        });
    }

    // NOTE (issue #6965): the literal `"you" + " and " + "permanents you
    // control"` arm that used to sit here is now handled by the general
    // `parse_conjoined_subject_application` union arm at the end of this
    // function, which parses each conjunct with this same grammar instead of
    // matching one printed phrase.

    // CR 115.10a: "another target X" — target with Another filter property,
    // excluding the source object from legal targets.
    if tag::<_, _, OracleError<'_>>("another target ")
        .parse(lower.as_str())
        .is_ok()
    {
        let (filter, _) = parse_target_with_ctx(&subject["another ".len()..], ctx);
        let mut filter = filter;
        imperative::add_another_to_filter_recursive(&mut filter);
        return subject_filter_application(filter, true);
    }
    if tag::<_, _, OracleError<'_>>("target ")
        .parse(lower.as_str())
        .is_ok()
    {
        // CR 109.4 + CR 115.1 + CR 603.2: thread the parse context so that
        // controller-suffix resolution inside `parse_target` (notably the
        // "that player controls" relative reference) can see the enclosing
        // trigger's `relative_player_scope` and emit
        // `ControllerRef::TargetPlayer` for the attacked / damaged player
        // instead of falling back to `You`. Without `ctx`, the subject-form
        // path of "target creature that player controls becomes …" (Gornog,
        // the Red Reaper) silently bound the target to the trigger
        // controller's own creatures.
        let (filter, rest) = parse_target_with_ctx(subject, ctx);
        // CR 608.2c + CR 109.4: "target <filter>'s controller/owner <verb>s it"
        // (Arcum Dagsson, Mercy Killing) — the ability TARGETS <filter>; its
        // controller/owner performs the verb on it ("it" = that target). Preserve
        // <filter> as the ability's object target while shifting the acting
        // subject to the target's controller/owner, so the imperative lowering
        // declares a `TargetOnly{<filter>}` slot (see `lower_subject_predicate_ast`)
        // against which `ParentTarget`/`ParentTargetController` resolve. Only the
        // exact possessive-controller/owner suffix (nothing else) qualifies.
        if let Ok((_, actor)) = all_consuming(alt((
            value(
                TargetFilter::ParentTargetController,
                alt((
                    tag::<_, _, OracleError<'_>>("'s controller"),
                    tag("\u{2019}s controller"),
                )),
            ),
            value(
                TargetFilter::ParentTargetOwner,
                alt((tag("'s owner"), tag("\u{2019}s owner"))),
            ),
        )))
        .parse(rest.trim())
        {
            return Some(SubjectApplication {
                affected: actor,
                target: Some(filter),
                multi_target: None,
                inherits_parent: false,
                is_optional: false,
                player_anaphor: None,
            });
        }
        // CR 115.1 (#8057/F2, mirroring the #8581 multi-arm guard below):
        // "target player/opponent other than ..." (Crown of Doom: "Target
        // player other than this artifact's owner") cannot be expressed — no
        // player-scoped counterpart to `FilterProp::Another` exists — so fail
        // closed (return None) instead of reporting a bare player filter as
        // fully supported. The possessive "'s controller/owner" suffix above
        // is the only supported trailing shape in this arm; it is checked
        // first and unchanged. Lowercase tag mirrors #8581 (Oracle prints
        // "other than" lowercase); object filters are untouched (pre-existing,
        // out of scope).
        if super::target_filter_can_target_player(&filter)
            && (multispace0, tag::<_, _, OracleError<'_>>("other than "))
                .parse(rest)
                .is_ok()
        {
            return None;
        }
        return subject_filter_application(filter, true);
    }
    if tag::<_, _, OracleError<'_>>("up to ")
        .parse(lower.as_str())
        .is_ok()
    {
        let (target_text, multi_target) = super::strip_optional_target_prefix(subject);
        if multi_target.is_some() {
            let (filter, _) = parse_target_with_ctx(target_text, ctx);
            let mut application = subject_filter_application(filter, true)?;
            application.multi_target = multi_target;
            return Some(application);
        }
    }
    if let Some((count, target_text)) = super::strip_exact_target_prefix(lower.as_str()) {
        let consumed = lower.len() - target_text.len();
        let target_text = &subject[consumed..];
        let (filter, _) = parse_target_with_ctx(target_text, ctx);
        let mut application = subject_filter_application(filter, false)?;
        application.multi_target = Some(MultiTargetSpec::exact(count));
        return Some(application);
    }
    // CR 107.1c + CR 115.1: "any number of [other|another] target X" —
    // variable-count targeting with a zero minimum and no upper bound, for any
    // spell or ability kind.
    // `strip_optional_target_prefix` is the single authority for the quantifier
    // and its target-article guard; it leaves `target_text` at "target …" /
    // "other target …" / "another target …" so `parse_target_with_ctx` adds
    // `FilterProp::Another` for the "other" forms (Guardian of Faith: "any
    // number of other target creatures you control").
    if tag::<_, _, OracleError<'_>>("any number of ")
        .parse(lower.as_str())
        .is_ok()
    {
        let (target_text, multi_target) = super::strip_optional_target_prefix(subject);
        if multi_target.is_some() {
            let (filter, rest) = parse_target_with_ctx(target_text, ctx);
            // CR 115.1d (issue #8581): "any number of target players other
            // than that player" (Curse of Surveillance) is not silently
            // dropped here. The plural-noun coordinated-player arm inside
            // `parse_target_with_ctx` matches the singular "player" tag
            // against "players", so `rest` routinely carries a benign
            // leftover "s" even on the fully-supported "any number of target
            // players"/"target creatures" shapes (see
            // `parse_subject_any_number_of_target_players`) -- a bare
            // non-empty-rest guard would fail those too. The actual signal
            // for an unexpressed exclusion is that leftover, once the "s"
            // pluralization artifact is stripped, starting with "other than
            // " -- the one shape this arm cannot express (no player-scoped
            // counterpart to `FilterProp::Another` exists yet). Failing
            // closed here (returning None) sends the caller back to
            // Effect::unimplemented instead of reporting a bare
            // target=player as fully supported. The general "exclude the
            // enchanted/reference player from a player-targeted count" shape
            // is tracked separately (issue #8581); this guard only refuses to
            // fabricate a wrong AST for it.
            if (
                opt(nom::character::complete::char::<_, OracleError<'_>>('s')),
                multispace0,
                tag("other than "),
            )
                .parse(rest)
                .is_ok()
            {
                return None;
            }
            let mut application = subject_filter_application(filter, true)?;
            application.multi_target = multi_target;
            return Some(application);
        }
    }
    // CR 115.1 + CR 115.1d: "one or more target X" — variable-count targeting
    // with a minimum of 1 and no upper bound (Dwarven Song / Heaven's Gate /
    // Sea Kings' Blessing / Sylvan Paradise / Touch of Darkness:
    // "One or more target creatures become <color> until end of turn"). Mirrors
    // the unbounded "any number of target" branch above; the only axis of
    // variation is the minimum count (1 here vs. 0 there).
    if let Ok((after_prefix, _)) =
        tag::<_, _, OracleError<'_>>("one or more ").parse(lower.as_str())
    {
        if tag::<_, _, OracleError<'_>>("target ")
            .parse(after_prefix)
            .is_ok()
        {
            let consumed = lower.len() - after_prefix.len();
            let target_text = &subject[consumed..];
            let (filter, _) = parse_target_with_ctx(target_text, ctx);
            let mut application = subject_filter_application(filter, true)?;
            application.multi_target = Some(MultiTargetSpec::unlimited(1));
            return Some(application);
        }
    }
    // CR 115.1d: "one or two target X" / "one, two, or three target X" —
    // bounded-count targeting with a minimum of 1 (Scrollboost:
    // "One or two target creatures each get +2/+2 until end of turn"). Mirrors
    // the "any number of target" branch above; the only axis of variation is
    // the min/max pair bound by the phrase.
    for (prefix, min, max) in [
        ("one or two ", 1usize, 2usize),
        ("one, two, or three ", 1, 3),
    ] {
        if let Ok((after_prefix, _)) = tag::<_, _, OracleError<'_>>(prefix).parse(lower.as_str()) {
            if tag::<_, _, OracleError<'_>>("target ")
                .parse(after_prefix)
                .is_ok()
            {
                let consumed = lower.len() - after_prefix.len();
                let target_text = &subject[consumed..];
                let (filter, _) = parse_target_with_ctx(target_text, ctx);
                let mut application = subject_filter_application(filter, true)?;
                application.multi_target = Some(MultiTargetSpec::fixed(min, max));
                return Some(application);
            }
        }
    }
    // "each of your opponents" / "each of those creatures" / "each of them" — variant of
    // "each" with an interposed "of" that parse_target doesn't handle directly.
    // Must check before "each " to avoid the generic "each" path swallowing "each of".
    if let Ok((remainder, _)) = tag::<_, _, OracleError<'_>>("each of ").parse(lower.as_str()) {
        if let Ok((after_opponents, _)) = alt((
            tag::<_, _, OracleError<'_>>("your opponents"),
            tag("your opponent"),
        ))
        .parse(remainder)
        {
            // CR 608.2c: an unmodelled "who …" restriction stays unbound, as
            // in the "each <player> who" arm below.
            if tag::<_, _, OracleError<'_>>(" who ")
                .parse(after_opponents)
                .is_ok()
            {
                return None;
            }
            return subject_filter_application(
                TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent)),
                false,
            );
        }
        // "each of those [creatures/players/...]" / "each of them" — anaphoric reference
        // to the targets declared in the parent ability's sub_ability chain.
        if alt((tag::<_, _, OracleError<'_>>("those "), tag("them")))
            .parse(remainder)
            .is_ok()
        {
            return subject_filter_application(TargetFilter::ParentTarget, false);
        }
        // CR 115.1d: "each of one or two targets" — bounded multi-target selection
        // where the effect applies to each chosen target (Prismari Charm).
        for &(stem, min, max) in BOUNDED_TARGET_CARDINALITIES {
            if (tag::<_, _, OracleError<'_>>(stem), tag(" targets"))
                .parse(remainder)
                .is_ok()
            {
                let mut application = subject_filter_application(TargetFilter::Any, true)?;
                application.multi_target = Some(MultiTargetSpec::fixed(min, max));
                return Some(application);
            }
        }
        // Fallback: strip "of " and re-route through parse_target as "each <remainder>"
        let normalized = format!("each {remainder}");
        let (filter, _) =
            ctx.with_player_antecedents(|scoped| parse_target_with_ctx(&normalized, scoped));
        return subject_filter_application(filter, false);
    }
    // CR 119.5: "each player's life total" / "all players' life
    // total(s)" is a non-targeted ALL-players scope (Worldfire — issue #2882).
    // This must precede the generic "each "/"all " branch below: that branch
    // strips the quantifier and routes "player's life total" through
    // `parse_target`, yielding an empty (targetable) filter that wrongly
    // prompts the controller to pick a single player.
    if alt((
        tag::<_, _, OracleError<'_>>("each player's life totals"),
        tag("each player's life total"),
        tag("all players' life totals"),
        tag("all players' life total"),
    ))
    .parse(lower.as_str())
    .is_ok()
    {
        return subject_filter_application(TargetFilter::AllPlayers, false);
    }
    if let Ok((rest_lower, _)) =
        alt((tag::<_, _, OracleError<'_>>("all "), tag("each "))).parse(lower.as_str())
    {
        // CR 608.2c: a player population restricted by a relative clause no
        // arm here models ("each opponent who lost life this turn" — Papalymo
        // Totolymo) is not that population: the type-phrase reader below
        // would drop the clause, leaving a subject-less effect its controller
        // performs. Leave it unbound so the clause fails closed
        // (`UNBOUND_SUBJECT_GAP`).
        if (
            alt((
                tag::<_, _, OracleError<'_>>("other players"),
                tag("other player"),
                tag("players"),
                tag("player"),
                tag("opponents"),
                tag("opponent"),
            )),
            tag(" who "),
        )
            .parse(rest_lower)
            .is_ok()
        {
            return None;
        }
        let consumed = lower.len() - rest_lower.len();
        let phrase = &subject[consumed..];
        // CR 509.1g + CR 608.2k: the sub-parse drops object anaphors, so carry
        // the one binding it can express. A postnominal "blocking it" names the
        // source only when a nearer pinned antecedent does not outrank it
        // (Plague Wight, but not "... target creature. Each creature blocking
        // it ...").
        let source_subject =
            bare_pronoun_names_ability_source(ctx).then_some(TargetFilter::SelfRef);
        let (filter, rest) = ctx.with_player_antecedents(|scoped| {
            scoped.subject = source_subject;
            parse_type_phrase_folding_with_ctx(phrase, scoped)
        });
        let rest = rest.trim();
        // CR 608.2c: blockers of an antecedent `BlockingSource` cannot express
        // (Bob the Claymore's equipped creature) are not every creature. Leave
        // the subject unbound rather than dropping the clause.
        if tag::<_, _, OracleError<'_>>("blocking ")
            .parse(rest)
            .is_ok()
        {
            return None;
        }
        // CR 608.2c: "each creature you control other than the chosen creature"
        // (Loki, Lord of Misrule) leaves out the object the chain already chose.
        let excludes_chosen = ctx.chain_declared_object_target.is_some()
            && parse_other_than_the_chosen_object(&rest.to_lowercase()).is_ok();
        let mut filter = merge_partial_type_phrase_filter(filter, rest);
        if excludes_chosen {
            if let TargetFilter::Typed(typed) = &mut filter {
                typed.properties.push(FilterProp::DistinctFrom {
                    reference: Box::new(TargetFilter::ParentTarget),
                });
            }
        }
        // CR 608.2c: an instant or sorcery is never a member of a population of
        // permanents, so its "each other <X>" excludes the object the chain
        // already targeted, not the spell ("Target creature you control gets
        // +2/+1 …. Each other creature you control gets +1/+1 …").
        if ctx.source_is_instant_or_sorcery() && ctx.chain_declared_object_target.is_some() {
            crate::parser::oracle_target::exclude_parent_target_from_others(&mut filter);
        }
        return subject_filter_application(filter, false);
    }
    if alt((
        tag::<_, _, OracleError<'_>>("enchanted creature"),
        tag("enchanted permanent"),
        tag("equipped creature"),
    ))
    .parse(lower.as_str())
    .is_ok()
    {
        let (filter, _) =
            ctx.with_player_antecedents(|scoped| parse_target_with_ctx(subject, scoped));
        return Some(SubjectApplication {
            affected: filter,
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        });
    }
    // CR 303.4b + CR 303.4m + CR 702.5a (issues #5947, #5271): "enchanted
    // player" / "enchanted opponent" name the Aura's attached player host —
    // `AttachedTo`, not a Typed EnchantedBy filter (which is object-only).
    // The opponent qualifier constrains attachment when the Aura enters; its
    // later anaphoric subject is still the attached player. Used by curse bodies
    // such as Fraying Sanity's "enchanted player mills X cards" and
    // Overencumbered's token trigger.
    if all_consuming(alt((
        tag::<_, _, OracleError<'_>>("enchanted player"),
        tag("enchanted opponent"),
    )))
    .parse(lower.as_str())
    .is_ok()
    {
        return subject_filter_application(TargetFilter::AttachedTo, false);
    }
    // "those creatures" / "those lands" — anaphoric reference to previous
    // targets. Maps to ParentTarget so the restriction applies to the same
    // objects.
    if let Ok((_, _)) = tag::<_, _, OracleError<'_>>("those ").parse(lower.as_str()) {
        return subject_filter_application(TargetFilter::ParentTarget, false);
    }
    if let Some(filter) = parse_chosen_controller_target(&lower) {
        return subject_filter_application(filter, false);
    }
    if all_consuming(preceded(
        tag::<_, _, OracleError<'_>>("the chosen "),
        alt((
            tag("artifacts"),
            tag("artifact"),
            tag("cards"),
            tag("card"),
            tag("creatures"),
            tag("creature"),
            tag("enchantments"),
            tag("enchantment"),
            tag("lands"),
            tag("land"),
            tag("permanents"),
            tag("permanent"),
            tag("players"),
            tag("player"),
        )),
    ))
    .parse(lower.as_str())
    .is_ok()
    {
        return subject_filter_application(TargetFilter::ParentTarget, false);
    }

    // CR 608.2c + CR 607.2d: "creatures other than ~ and the chosen creature" —
    // a bare-plural population subject carrying a multi-item exclusion list.
    // Must precede the bare-plural arm below (which would consume "creatures"
    // and silently drop the exclusions) while declining every form that arm or
    // `parse_other_than_exclusion` already consumes: the list must parse whole
    // (all_consuming) and contain at least one chosen-object item, and the base
    // must be an unquantified bare plural.
    if let Some(application) = try_parse_exclusion_list_subject(lower.as_str(), ctx) {
        return Some(application);
    }

    // Bare plural noun phrase subjects ("creatures you control", "other creatures you control")
    // are implicit "all X" forms — strip any "other " prefix and route through parse_target.
    let (had_other, noun_subject) =
        if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("other ").parse(lower.as_str()) {
            (true, rest)
        } else {
            (false, lower.as_str())
        };
    if alt((
        tag::<_, _, OracleError<'_>>("target "),
        tag("all "),
        tag("each "),
    ))
    .parse(noun_subject)
    .is_err()
    {
        let normalized = format!("all {noun_subject}");
        // CR 109.4 + CR 608.2c: thread the parse context for the same reason the
        // "target " arm above does — controller-suffix resolution inside
        // `parse_target` needs the enclosing relative-player scope to bind a
        // "that player controls" anaphor. A bare-plural subject takes that
        // anaphor just as readily as a targeted one ("creatures that player
        // controls attack ~ if able" — Gideon Jura); without `ctx` it silently
        // fell back to `ControllerRef::You`, scoping the clause to the WRONG
        // player's creatures.
        let (filter, rest) = parse_target_with_ctx(&normalized, ctx);
        if rest.trim().is_empty() {
            let mut filter = filter;
            if had_other {
                imperative::add_another_to_filter_recursive(&mut filter);
            }
            return subject_filter_application(filter, false);
        }
    }
    // CR 119.7: "players" as bare plural subject (e.g., "players can't gain life")
    if lower == "players" {
        return Some(SubjectApplication {
            affected: TargetFilter::Typed(TypedFilter::default()),
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        });
    }
    // CR 102.1 + CR 103.1: "the player to your right/left" as subject — a
    // seating-relative neighbor (Bucknard's Everfull Purse: "The player to your
    // right gains control of this artifact"). Delegate to `parse_target`, which
    // is the single authority for the `Neighbor` mapping. Must precede the bare
    // "the player" anaphor arm below so the longer seating phrase wins, and the
    // GainControl→GiveControl rewrite receives `recipient: Neighbor` rather than
    // a generic `Any`/`TriggeringPlayer`.
    {
        let (neighbor_filter, rest) =
            parse_target_with_ctx(subject, &mut ctx.clone_player_antecedents());
        if rest.trim().is_empty() && matches!(neighbor_filter, TargetFilter::Neighbor { .. }) {
            return subject_filter_application(neighbor_filter, false);
        }
    }
    // CR 102.1 + CR 608.2c: "the player with the most <property>" / "the
    // player who has the most <property>" as an effect SUBJECT — a live
    // per-candidate predicate, not an anaphor. Structural sibling of the
    // seating-neighbor arm above: a definite-article player subject resolved
    // to a concrete `TargetFilter` and handed to `subject_filter_application`,
    // from which the GainControl -> GiveControl rewrite takes `recipient`.
    //
    // On the three corpus cards a tie among equally-qualifying players CANNOT
    // occur when the ability resolves, because U1's CR 603.4 intervening-if
    // rechecks uniqueness on resolution and removes the ability from the
    // stack otherwise — a tie means multiple players satisfy the superlative,
    // not a choice the effect offers the controller. This coupling is why U1
    // and U2 must ship together, and it is also why the engine's fail-closed
    // `unique_recipient_from_filter` (game/effects/gain_control.rs,
    // "ambiguous GiveControl recipient") is never reached on these cards.
    //
    // Placement here (before the bare "the player"/"that player" anaphor
    // `alt` below) mirrors the seating-neighbor convention for locality, but
    // is not load-bearing: both this arm and the bare anaphor below are
    // `all_consuming` over lexically disjoint inputs ("the player" exactly,
    // versus "the player with/who has the most <property>"), so neither can
    // shadow the other at any position. The `all_consuming` wrapper IS
    // load-bearing — it makes an unrecognized tail fall through to the
    // existing failure rather than binding a prefix.
    //
    // The head-noun tags MUST carry their own trailing space:
    // `parse_most_property_tail` opens with `tag("with the most ")` /
    // `tag("who has the most ")`, so a bare `tag("the player")` would leave
    // " with the most life" behind and the tail could never match. The
    // `oracle_target.rs` target-position seam and U2.1's
    // `parse_opponent_most_life_restriction` caller each peel that space
    // themselves before calling; this site has no one to peel it for it, so
    // the tag owns it. `value()` also carries the relation off the same arm.
    {
        let mut superlative_player_subject = all_consuming(pair(
            alt((
                value(
                    PlayerRelation::All,
                    tag::<_, _, OracleError<'_>>("the player "),
                ),
                value(PlayerRelation::Opponent, tag("the opponent ")),
            )),
            super::parse_most_property_tail,
        ));
        if let Ok((_, (relation, property))) = superlative_player_subject.parse(lower.as_str()) {
            if let Some(player) = nom_quantity::player_property_leader_filter(property, relation) {
                return subject_filter_application(
                    TargetFilter::PlayerMatching {
                        player: Box::new(player),
                    },
                    false,
                );
            }
        }
    }
    // CR 608.2c + CR 117.3a: "that player" / "the player" as subject,
    // optionally carrying a "may" modal ("that player may pay {2}").
    // In trigger context (`ctx.subject` is Some — set exclusively by
    // `oracle_trigger.rs::parse_trigger_line` via
    // `extract_trigger_subject_for_context`; non-trigger parse entry points
    // leave it as None), the phrase refers anaphorically to the player from the
    // triggering event (damaged player, casting player, etc.) regardless of
    // whether the trigger subject itself is SelfRef ("~ deals damage to a
    // player") or a typed object. Delegate to the single-authority
    // event-context combinator for the mapping.
    // Outside trigger context, "that player" is the CR 608.2c anaphor to the
    // controller of the object/player target referenced earlier in the same
    // instruction — resolve to TargetFilter::ParentTargetController.
    //
    // Dispatch via the single-authority event-context combinator —
    // `parse_event_context_ref` already recognizes both "that player" and
    // "the player" as TriggeringPlayer. `all_consuming` restricts the match
    // to standalone subject phrases (no trailing text) and restricts the
    // TriggeringPlayer branch here to the two player-referencing forms.
    let player_subject = all_consuming(alt((
        value(
            (
                "that attacking player",
                true,
                PlayerSubjectAnaphor::AttackingPlayer,
            ),
            tag::<_, _, OracleError<'_>>("that attacking player may"),
        ),
        // CR 506.2 + CR 109.4: "the attacking player" on a DamageReceived trigger — the
        // controller of the creature that dealt combat damage (Contested Game
        // Ball). Longest-match before "the player".
        value(
            (
                "the attacking player",
                true,
                PlayerSubjectAnaphor::AttackingPlayer,
            ),
            tag("the attacking player may"),
        ),
        value(
            ("that player", true, PlayerSubjectAnaphor::Player),
            tag::<_, _, OracleError<'_>>("that player may"),
        ),
        // CR 608.2c: "that opponent" is the same anaphoric back-reference as
        // "that player" with the noun narrowed — `parse_event_context_ref` already
        // maps it (via `parse_attacked_opponent_event_ref`), and the
        // `relative_player_scope` dispatch below resolves it exactly as it does
        // "that player" (e.g. to `ScopedPlayer` inside a villainous choice,
        // Sycorax Commander's "That opponent discards all the cards in their
        // hand"). Longest-match: the `may` form precedes the bare one.
        value(
            ("that opponent", true, PlayerSubjectAnaphor::Player),
            tag("that opponent may"),
        ),
        value(
            ("the player", true, PlayerSubjectAnaphor::Player),
            tag("the player may"),
        ),
        value(
            (
                "that attacking player",
                false,
                PlayerSubjectAnaphor::AttackingPlayer,
            ),
            tag("that attacking player"),
        ),
        value(
            (
                "the attacking player",
                false,
                PlayerSubjectAnaphor::AttackingPlayer,
            ),
            tag("the attacking player"),
        ),
        value(
            ("that player", false, PlayerSubjectAnaphor::Player),
            tag("that player"),
        ),
        value(
            ("the player", false, PlayerSubjectAnaphor::Player),
            tag("the player"),
        ),
        value(
            ("that opponent", false, PlayerSubjectAnaphor::Player),
            tag("that opponent"),
        ),
    )))
    .parse(lower.as_str());
    if let Ok((_, (subject_lower, is_optional, subject_anaphor))) = player_subject {
        let Ok((_, ctx_filter)) = all_consuming(parse_event_context_ref).parse(subject_lower)
        else {
            return None;
        };
        if matches!(
            ctx_filter,
            TargetFilter::TriggeringPlayer
                | TargetFilter::DefendingPlayer { .. }
                | TargetFilter::TriggeringSourceController
                | TargetFilter::EventTargetController
        ) {
            // CR 608.2c + CR 109.4 (issue #534): "That player" after a
            // `Choose(Player)`/`Choose(Opponent)` clause binds to the
            // just-chosen player — mirrors the `resolve_they_pronoun`
            // `ChosenPlayer` branch so the "That player <verb>" and "They
            // <verb>" sentence forms produce the same AST (Skullwinder
            // exercises the "That player" form; Gluntch exercises "They").
            let affected = if let Some(scope @ ControllerRef::ChosenPlayer { .. }) =
                &ctx.relative_player_scope
            {
                TargetFilter::Typed(crate::types::ability::TypedFilter {
                    controller: Some(scope.clone()),
                    ..Default::default()
                })
            } else if matches!(ctx.relative_player_scope, Some(ControllerRef::ScopedPlayer)) {
                TargetFilter::ScopedPlayer
            } else if matches!(
                ctx.relative_player_scope,
                Some(ControllerRef::SourceChosenPlayer)
            ) {
                TargetFilter::SourceChosenPlayer
            } else if matches!(
                ctx.relative_player_scope,
                Some(ControllerRef::ParentTargetController)
            ) {
                TargetFilter::ParentTargetController
            } else if matches!(
                ctx.relative_player_scope,
                Some(ControllerRef::ParentTargetOwner)
            ) && matches!(subject_anaphor, PlayerSubjectAnaphor::Player)
            {
                // CR 400.3 + CR 608.2c: an owner-keyed head ("put into an opponent's /
                // a player's graveyard") makes the graveyard's owner, i.e. the moving
                // card's owner, the antecedent of "that player"; mirrors
                // `resolve_they_pronoun`'s arm for the same scope. The `Player`
                // discriminant keeps "that attacking player" on its event-context ref.
                TargetFilter::ParentTargetOwner
            } else if matches!(
                ctx.relative_player_scope,
                Some(ControllerRef::TriggeringPlayer | ControllerRef::DefendingPlayer { .. })
            ) {
                // CR 608.2c: a plain demonstrative follows the player named by
                // the head. Explicit attacking-player phrases keep their own ref.
                match subject_anaphor {
                    PlayerSubjectAnaphor::Player => {
                        match (&ctx.relative_player_scope, &ctx_filter) {
                            (
                                Some(ControllerRef::TriggeringPlayer),
                                TargetFilter::DefendingPlayer { .. },
                            ) => TargetFilter::TriggeringPlayer,
                            (
                                Some(ControllerRef::DefendingPlayer { reading }),
                                TargetFilter::TriggeringPlayer,
                            ) => TargetFilter::DefendingPlayer { reading: *reading },
                            _ => ctx_filter,
                        }
                    }
                    // CR 506.2 + CR 508.3d: after an attack head, "the
                    // attacking player" is the player who declared the
                    // attack, read from the declaration record — not a
                    // stolen attacker's live controller (Norn's Decree).
                    // Other heads keep the event-context reading.
                    PlayerSubjectAnaphor::AttackingPlayer => {
                        ctx.attacking_player_ref.clone().unwrap_or(ctx_filter)
                    }
                }
            } else if let Some(filter) =
                enchanted_player_anaphor_filter(ctx.relative_player_scope.as_ref())
                    .filter(|_| matches!(subject_anaphor, PlayerSubjectAnaphor::Player))
            {
                // A bare "that player"/"the player" anaphor in an effect body whose
                // trigger condition names "attack enchanted player" refers to the
                // player the attack was declared against (CR 508.7a), resolved via
                // `DefendingPlayer { reading: AsDeclared }` (the shared
                // `enchanted_player_anaphor_filter` binding). The explicit "that/the
                // attacking player" phrases name the attacker instead, so the
                // `PlayerSubjectAnaphor::AttackingPlayer` discriminant excludes them
                // here and they keep their event-context `ctx_filter`
                // (`TriggeringPlayer` for "that attacking player",
                // `TriggeringSourceController` for "the attacking player") via the
                // `ctx.subject.is_some()` fallback below (Archnemesis vs. the Curse
                // cycle).
                filter
            } else if ctx.chain_prior_targeted_player
                && ctx.subject.is_some()
                && matches!(subject_anaphor, PlayerSubjectAnaphor::Player)
            {
                // CR 608.2c + CR 109.4 + CR 115.1: "that player" / "the player"
                // / "that opponent" after a targeted `Choose` ("target opponent
                // chooses self or others") or a player-typed `TargetOnly` names
                // the ANNOUNCED target — the most recent player mention — not
                // the trigger event's player. Narrowed to the plain `Player`
                // anaphor: "that/the attacking player" keeps its event-context
                // binding. Placed after the explicit `relative_player_scope`
                // pins (which win) and before the trigger-context default.
                // Trigger context only: outside a trigger the announced-target
                // reading is `ParentTargetController` (the `else` below), whose
                // player-denoting shape the physical-contest binder and the
                // other static subject checks require; `ParentTarget` here
                // would strand them on an object-typed back-reference.
                //
                // CR 115.1 (R1/R2 proof channel): the announced player target
                // is PROVEN here, so inherit it (`inherits_parent`, the Din
                // of the Fireherd `Declared`-carry shape). The injection
                // mints `TargetPlayer` for an inherited unit `ParentTarget`
                // and fails an uninherited one closed; `target` stays `None`
                // so no `TargetOnly` wrapper is minted for a target the head
                // clause already announced. With two or more declared player
                // slots the singular anaphor is ambiguous, so it keeps the
                // pre-change bare shape (and fails closed downstream on
                // scope-bearing verbs) instead of binding one slot.
                let singular = declared_player_slot_indexes(ctx).len() < 2;
                return Some(SubjectApplication {
                    affected: TargetFilter::ParentTarget,
                    target: None,
                    multi_target: None,
                    inherits_parent: singular,
                    player_anaphor: None,
                    is_optional,
                });
            } else if ctx.subject.is_some() {
                // CR 608.2c: in a trigger effect, "that player" names the player
                // the effect itself declared before the trigger event's player —
                // "look at target opponent's hand. … that player exiles that card"
                // (Salt Vampire). `declared_player_scope` is the chain walk the
                // carried subject and "that player controls" already read.
                match &ctx.declared_player_scope {
                    Some(ControllerRef::DeclaredPlayer { group })
                        if matches!(subject_anaphor, PlayerSubjectAnaphor::Player) =>
                    {
                        TargetFilter::DeclaredPlayer { group: *group }
                    }
                    _ => ctx_filter,
                }
            } else {
                // CR 608.2c + CR 109.4: Outside trigger context, a bare "that player"
                // subject is an anaphor to the controller of the object/player target
                // referenced earlier in the same instruction (e.g. Volatile Fault's
                // destroyed nonbasic land). Resolve to the parent target's controller,
                // not a generic player. `parent_target_controller` matches
                // TargetRef::Player and TargetRef::Object symmetrically, so
                // player-target cards still resolve to the chosen player.
                TargetFilter::ParentTargetController
            };
            return Some(SubjectApplication {
                affected,
                target: None,
                multi_target: None,
                inherits_parent: false,
                is_optional,
                player_anaphor: matches!(subject_anaphor, PlayerSubjectAnaphor::Player)
                    .then_some(PlayerAnaphor::ThatPlayer),
            });
        }
    }
    // CR 109.5 "you" / "your" — the spell or ability's controller. Used as a
    // bare player subject (e.g., "you phase out", "you draw a card"). The
    // imperative resolvers map `TargetFilter::Controller` → the ability's
    // controller player at resolution time.
    //
    // The "you may " form is the CONTROLLER's own permission grant
    // ("you may cast sorcery spells as though they had flash" — Teferi, Time
    // Raveler [+1]; "you may look at face-down creatures you don't control any
    // time" — Lumbering Laundry). It completes the may-modal family that
    // already covers every OTHER player subject ("that player may", "they may",
    // "its controller may", "its owner may", "<noun>'s controller may").
    //
    // Unlike those siblings this does NOT set `is_optional` (CR 608.2d, the
    // "effect offers a choice" rule, does not apply): the permission itself IS
    // the opt-in — the granted static is what the player may later use — so
    // marking the ability optional would prompt a redundant yes/no before a
    // grant that asks nothing of its controller. `swallow_check`'s
    // `Optional_YouMay` exemption records the same reading.
    if all_consuming(alt((tag::<_, _, OracleError<'_>>("you may"), tag("you"))))
        .parse(lower.as_str())
        .is_ok()
    {
        return Some(SubjectApplication {
            affected: TargetFilter::Controller,
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        });
    }
    // "an opponent" as subject — single opponent (two-player: equivalent to "each opponent").
    if tag::<_, _, OracleError<'_>>("an opponent")
        .parse(lower.as_str())
        .is_ok()
    {
        return subject_filter_application(
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent)),
            false,
        );
    }
    // CR 102.2: In a two-player game, a player's opponent is the other player.
    // Parse both singular/plural bare subject forms via combinators and require
    // full consumption so possessive/modal tails don't get coerced.
    let mut your_opponent_subject = map(
        all_consuming(preceded(
            tag("your "),
            alt((tag("opponents"), tag::<_, _, OracleError<'_>>("opponent"))),
        )),
        |_| TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent)),
    );
    if let Ok((_, filter)) = your_opponent_subject.parse(lower.as_str()) {
        return subject_filter_application(filter, false);
    }
    // CR 506.3d: "defending player" as subject — resolves from combat state.
    if lower == "defending player" {
        return Some(SubjectApplication {
            affected: TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::Current,
            },
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        });
    }
    if lower == "that controller" {
        return Some(SubjectApplication {
            affected: TargetFilter::Controller,
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        });
    }
    // CR 608.2c + CR 113.7a: "~'s controller" names the controller of the
    // ability's source object, not the controller of the resolving ability.
    // This matters when another player activates the source's ability (Xantcha,
    // Sleeper Agent class). Keep it distinct from the anaphoric "its controller"
    // branch below, which refers to a parent target.
    if let Ok((after_head, _)) =
        tag::<_, _, OracleError<'_>>("~'s controller may").parse(lower.as_str())
    {
        if after_head.trim().is_empty() {
            return Some(SubjectApplication {
                affected: TargetFilter::SourceController,
                target: None,
                multi_target: None,
                inherits_parent: false,
                is_optional: true,
                player_anaphor: None,
            });
        }
    }
    if tag::<_, _, OracleError<'_>>("~'s controller")
        .parse(lower.as_str())
        .is_ok_and(|(rest, _)| rest.trim().is_empty())
    {
        return Some(SubjectApplication {
            affected: TargetFilter::SourceController,
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        });
    }
    // CR 108.3: "~'s owner" names the owner of the ability's SOURCE object
    // (Cerulean Sphinx, Etrata, Fblthp), the owner-side sibling of "~'s
    // controller" above. Distinct from the anaphoric "its owner" / "[the|that]
    // <noun>'s owner", which resolve to the PARENT TARGET's owner
    // (`TargetFilter::ParentTargetOwner`). Lowered to `TargetFilter::Owner`,
    // whose resolver reads the owner of the object referenced by the source id
    // — the same filter the source-owner shuffle/put recognizers emit. Modeling
    // it here keeps the source-owner and selected-object-owner subject grammar
    // on one typed authority instead of a text-tagged branch beside it.
    if tag::<_, _, OracleError<'_>>("~'s owner")
        .parse(lower.as_str())
        .is_ok_and(|(rest, _)| rest.trim().is_empty())
    {
        return Some(SubjectApplication {
            affected: TargetFilter::Owner,
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        });
    }
    // CR 608.2c + CR 608.2d: "its controller" / "their controller" as anaphoric
    // subject, optionally carrying a "may" modal ("its controller may search
    // their library" — Assassin's Trophy, Path to Exile, Oblation, etc.). When
    // "may" is present, the resulting ability is marked optional so the acting
    // player is offered a yes/no prompt before the effect resolves.
    //
    // Only fires for the subject phrase "its controller may" — bare "its
    // controller" / "their controller" falls through to the RevealUntil-family
    // recognizers in `lower_subject_predicate_ast` (Polymorph, Balustrade Spy,
    // etc.) which already handle the subject-ignorant "reveals cards from the
    // top of their library until …" pattern as RevealUntil.
    if let Ok((after_head, _)) = alt((
        tag::<_, _, OracleError<'_>>("its controller may"),
        tag("their controller may"),
    ))
    .parse(lower.as_str())
    {
        if after_head.trim().is_empty() {
            return Some(SubjectApplication {
                affected: TargetFilter::ParentTargetController,
                target: None,
                multi_target: None,
                inherits_parent: false,
                is_optional: true,
                player_anaphor: Some(PlayerAnaphor::ItsController),
            });
        }
    }
    if lower == "its controller" || lower == "their controller" {
        return Some(SubjectApplication {
            affected: TargetFilter::ParentTargetController,
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: Some(PlayerAnaphor::ItsController),
        });
    }
    // CR 608.2c + CR 608.2d: "its owner may" / "their owner may" — owner-of-target
    // subject carrying a "may" modal (mirrors the "its controller may" arm above).
    if let Ok((after_head, _)) = alt((
        tag::<_, _, OracleError<'_>>("its owner may"),
        tag("their owner may"),
    ))
    .parse(lower.as_str())
    {
        if after_head.trim().is_empty() {
            return Some(SubjectApplication {
                affected: TargetFilter::ParentTargetOwner,
                target: None,
                multi_target: None,
                inherits_parent: false,
                is_optional: true,
                player_anaphor: None,
            });
        }
    }
    // CR 108.3 + CR 608.2c: bare "its owner" / "their owner" — owner of the parent
    // target (distinct from its controller; "destroy target creature, its owner
    // gains 4 life" pays the OWNER, not the controller of the destroy ability).
    if lower == "its owner" || lower == "their owner" {
        return Some(SubjectApplication {
            affected: TargetFilter::ParentTargetOwner,
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        });
    }
    // CR 115.1 + CR 608.2c: "[that|the] <noun>'s controller or that player" —
    // the disjunctive restatement of a damage recipient (Acorn Catapult: "That
    // permanent's controller or that player creates a 1/1 green Squirrel
    // creature token"). Both arms name one player — the parent target's
    // controller for a permanent target (CR 109.4: only objects on the stack
    // or battlefield have a controller), the target itself for a player
    // target — which is exactly what `TargetFilter::ParentTargetController`
    // resolves to (`parent_target_controller` matches both `TargetRef` kinds).
    // Mirrors the unless-payer arm in `parse_resolution_unless_payer`
    // (oracle_effect/mod.rs), which collapses the same phrase for Rhystic
    // Lightning's "unless … pays" clause.
    if all_consuming((
        alt((tag::<_, _, OracleError<'_>>("that "), tag("the "))),
        take_until("'s controller or that player"),
        tag("'s controller or that player"),
    ))
    .parse(lower.as_str())
    .is_ok()
    {
        return Some(SubjectApplication {
            affected: TargetFilter::ParentTargetController,
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        });
    }
    // CR 608.2c: Definite/anaphoric "[the|that] <noun>'s controller" /
    // "[the|that] <noun>'s owner" — the parent target's controller/owner.
    // Mirrors the generic "the <noun>'s controller" path in `parse_target`
    // (oracle_target.rs) but as a subject-phrase entry-point so subject-shifted
    // clauses like "That creature's controller reveals…" (Proteus Staff,
    // Transmogrify) route to ParentTargetController. Uses nom dispatch on the
    // determiner; the noun-then-suffix structure is verified by a structural
    // `ends_with` check on the remainder (post-tokenization classification, not
    // parsing dispatch).
    if let Ok((after_det, _)) =
        alt((tag::<_, _, OracleError<'_>>("that "), tag("the "))).parse(lower.as_str())
    {
        // structural: not dispatch — the nom `alt(tag(...))` above is the dispatch
        // step that consumes the determiner; this `ends_with` is a post-tokenization
        // structural check that the remaining tail is `<noun>'s controller` /
        // `<noun>'s owner`, mirroring the existing `parse_target` path that uses
        // `find("'s controller")` for the same purpose.
        // allow-noncombinator: post-tokenized subject suffix classification
        if after_det.ends_with("'s controller may") {
            return Some(SubjectApplication {
                affected: TargetFilter::ParentTargetController,
                target: None,
                multi_target: None,
                inherits_parent: false,
                is_optional: true,
                player_anaphor: Some(PlayerAnaphor::ItsController),
            });
        }
        // CR 108.3: "[the|that] <noun>'s owner may" — owner of the parent target.
        // allow-noncombinator: post-tokenized subject suffix classification
        if after_det.ends_with("'s owner may") {
            return Some(SubjectApplication {
                affected: TargetFilter::ParentTargetOwner,
                target: None,
                multi_target: None,
                inherits_parent: false,
                is_optional: true,
                player_anaphor: None,
            });
        }
        // allow-noncombinator: post-tokenized subject suffix classification
        if after_det.ends_with("'s controller") {
            return Some(SubjectApplication {
                affected: TargetFilter::ParentTargetController,
                target: None,
                multi_target: None,
                inherits_parent: false,
                is_optional: false,
                player_anaphor: Some(PlayerAnaphor::ItsController),
            });
        }
        // CR 108.3: "[the|that] <noun>'s owner" — owner of the parent target
        // (The Matrix of Time "that card's owner loses 3 life", Thieving Amalgam).
        // allow-noncombinator: post-tokenized subject suffix classification
        if after_det.ends_with("'s owner") {
            return Some(SubjectApplication {
                affected: TargetFilter::ParentTargetOwner,
                target: None,
                multi_target: None,
                inherits_parent: false,
                is_optional: false,
                player_anaphor: None,
            });
        }
    }
    // Explicit self-reference — always SelfRef.
    // CR 109.3 + CR 201.4b: Gendered pronouns ("he", "she") used as a subject
    // in a card's Oracle text refer to the card itself (modern TMNT/UB cards
    // and legacy flip/legendary cards use humanoid pronouns in place of "it").
    if matches!(lower.as_str(), "~" | "this" | "he" | "she")
        || SELF_REF_PARSE_ONLY_PHRASES.iter().any(|p| lower == *p)
        || SELF_REF_TYPE_PHRASES.iter().any(|p| lower == *p)
    {
        return Some(SubjectApplication {
            affected: TargetFilter::SelfRef,
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        });
    }
    // CR 608.2k: Bare pronoun "it" — context-dependent. In trigger context,
    // `ctx.subject` identifies the triggering subject. In effect-chain context,
    // `parent_target_available` records that a previous chunk introduced a real
    // typed object referent. Standalone clause parsing leaves it false, so
    // "it connives" remains self-referential instead of inventing ParentTarget.
    //
    // `ctx.subject` is deliberately authoritative over `parent_target_available`
    // here: the chunk-loop caller (`oracle_effect/mod.rs`) already resolves the
    // precedence between a sibling clause's chosen typed target and the
    // trigger's own watched subject BEFORE this function is reached — it clears
    // `ctx.subject` to `None` for exactly the case where a sibling clause's
    // target should win (Galion, Elvenking's Butler's "choose ... target
    // creature ... Its base power ..."), while leaving `ctx.subject` populated
    // (e.g. via an "if you do" anchor to the source) when that anchor is
    // itself the correct nearest antecedent (The Irencrag's "you may have ~
    // become ... . If you do, it gains ..." — "it" must stay bound to ~, not
    // be reinterpreted as some unrelated typed referent). See
    // `chunk_subject`/`prior_typed_referent` in `parse_effect_chain_ir`.
    if lower == "it" {
        // CR 608.2c + CR 601.2c: a bare "it" whose nearest antecedent in this
        // ability is an earlier declared object target (or that target's own bound
        // anaphor) names that target when it is the affected object of a grant,
        // restriction or type/P&T change; nothing when the optional target was
        // declined (CR 115.6). `chain_declared_object_target` stops at a
        // self-reference, a non-target event object and any non-reflexive
        // condition, and a nearer object this chain created is excluded below,
        // so those antecedents keep the stamps below.
        if consumer == AnaphorConsumer::AffectedObject
            && matches!(ctx.chain_declared_object_target, Some(TargetFilter::Typed(_)))
            // CR 608.2c + CR 111.1 + CR 707.2: an object this chain created (a token, a
            // copy of the declared target included) is the nearer antecedent, so "it"
            // keeps the created-object stamp.
            && !ctx.token_created_in_chain
        {
            if ctx.seeded_outcome_target {
                ctx.bound_outcome_target = true;
            }
            return Some(SubjectApplication {
                affected: TargetFilter::ParentTarget,
                target: None,
                multi_target: None,
                inherits_parent: true,
                is_optional: false,
                player_anaphor: None,
            });
        }
        if ctx.subject.is_none() && ctx.parent_target_available {
            return Some(SubjectApplication {
                affected: TargetFilter::ParentTarget,
                target: None,
                multi_target: None,
                inherits_parent: true,
                is_optional: false,
                player_anaphor: None,
            });
        }
        // CR 608.2c: the nearest instruction tapped or untapped a population as a
        // whole ("tap each creature …"); the singular "it" of the affected object
        // agrees with that distributive head and names each object it selected,
        // which the runtime publishes to the grant on `ParentTarget`.
        if consumer == AnaphorConsumer::AffectedObject
            && ctx.chain_prior_mass_tap_selection.is_some()
        {
            return Some(SubjectApplication {
                affected: TargetFilter::ParentTarget,
                target: None,
                multi_target: None,
                inherits_parent: false,
                is_optional: false,
                player_anaphor: None,
            });
        }
        return Some(SubjectApplication {
            affected: if consumer == AnaphorConsumer::Other
                && ctx.object_pronoun_role
                    == crate::parser::oracle_ir::context::ObjectPronounRole::ObjectOnly
            {
                super::resolve_subject_only_it_pronoun(ctx)
            } else {
                resolve_it_pronoun(ctx)
            },
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        });
    }
    // CR 608.2k: Bare pronoun "they" — context-dependent.
    // In trigger effects: "they" refers to the triggering player (for player-type
    // subjects like "an opponent") or the triggering source (for object subjects).
    // Outside trigger context: anaphoric reference to previously mentioned objects.
    // CR 608.2d: an optional "may" modal parallels the "that player may " /
    // "the player may " forms above — "they may pay {2}" (Wandering Archaic,
    // Umbilicus) is the pronoun-subject counterpart of "that player may pay
    // {2}" (Smothering Tithe, Mind Whip); both must set `is_optional` so
    // `lower_subject_predicate_ast` marks the lowered ability optional and
    // `resolve_they_pronoun`'s existing player/object dispatch is unchanged.
    // CR 608.2k: a trailing distributive "each" on an already-plural pronoun
    // ("They each deal damage equal to their power to target creature an
    // opponent controls") is emphasis, not a second axis — the predicate grammar
    // owns the per-object application. Same reading as
    // `oracle_static/anthem.rs::strip_trailing_distributive_each` takes for
    // multi-subject static lists. Longest form first.
    if let Ok((_, is_optional)) = all_consuming(alt((
        value(true, tag::<_, _, OracleError<'_>>("they may")),
        value(false, tag("they each")),
        value(false, tag("they")),
    )))
    .parse(lower.as_str())
    {
        // CR 608.2c + CR 111.3: after a clause that created tokens, "they" as the object of a
        // grant is those tokens — the sentence defines what the tokens have.
        let names_created_tokens = consumer == AnaphorConsumer::AffectedObject
            && ctx.token_created_in_chain
            && ctx.chain_prior_mass_population.is_none();
        let affected = if names_created_tokens {
            TargetFilter::LastCreated
        } else {
            resolve_they_pronoun(ctx, consumer)
        };
        // CR 115.1 + CR 608.2c (R1/R2 proof channel): a subject-position
        // "they" resolving to the bare anaphor while the chain proves an
        // announced player target (Teferi, Temporal Pilgrim's −12: "Target
        // opponent chooses a permanent … Then they shuffle …") names that
        // announced player — inherit it, the `Declared`-carry shape.
        // Restricted to subject position (a grant-object "they" keeps its
        // object binding), to the bare-anaphor shape (a scope-bound or
        // slot-bound `affected` already names its referent), to unset
        // scope (a nearer seeded scope — e.g. an "its controller" guard —
        // wins, mirroring the "that player" arm's ordering below), and to
        // fewer than two declared player slots (see below).
        // `target` stays `None`: the head clause already announced the
        // target, so no `TargetOnly` wrapper may be minted here.
        //
        // CR 608.2c distributive plural: with two or more declared player
        // slots ("two target players … They each …" — Parker Luck), "they"
        // names the announced players distributively — proven as a group,
        // unbindable as a single. Mark it with a `ParentTarget` target
        // (a context-ref, so no `TargetOnly` wrapper is minted) and no
        // inheritance: the injection neither stamps a singular scope nor
        // gap-marks, preserving the per-target fan-out exactly.
        let multi_distributive = consumer == AnaphorConsumer::Other
            && affected == TargetFilter::ParentTarget
            && declared_player_slot_indexes(ctx).len() >= 2;
        let proven_player = consumer == AnaphorConsumer::Other
            && affected == TargetFilter::ParentTarget
            && ctx.relative_player_scope.is_none()
            && ctx.chain_prior_targeted_player
            && !multi_distributive;
        return Some(SubjectApplication {
            affected,
            target: multi_distributive.then_some(TargetFilter::ParentTarget),
            multi_target: None,
            inherits_parent: proven_player,
            is_optional,
            player_anaphor: None,
        });
    }

    // CR 608.2k + CR 509.1/509.3d: "the other creature" — the creature on the
    // opposite side of a compound blocks-or-becomes-blocked pairing (Mammoth
    // Harness, Venom). Unconditionally ParentTarget (unlike "that creature"):
    // the antecedent flips per-firing-orientation, which
    // `blocked_attacker_from_event` already disambiguates from the resolved
    // event shape, regardless of ctx.subject.
    if let Ok((rest_subject, _)) = tag::<_, _, OracleError<'_>>("the other ").parse(lower.as_str())
    {
        let consumed = lower.len() - rest_subject.len();
        let original_rest = &subject[consumed..];
        let (filter, rem) =
            parse_type_phrase_folding_with_ctx(original_rest, &mut ctx.clone_player_antecedents());
        if rem.trim().is_empty() && !matches!(filter, TargetFilter::Any) {
            return Some(SubjectApplication {
                affected: TargetFilter::ParentTarget,
                target: Some(TargetFilter::ParentTarget),
                multi_target: None,
                inherits_parent: true,
                is_optional: false,
                player_anaphor: None,
            });
        }
    }

    // CR 608.2c: "that creature/permanent/land" — anaphoric back-reference to a
    // previously mentioned object in the same effect sequence. Strip "that " and parse
    // the remainder as a type phrase. Covers all "that [type]" patterns generically.
    if let Ok((rest_subject, _)) = tag::<_, _, OracleError<'_>>("that ").parse(lower.as_str()) {
        // CR 608.2c: "that creature/permanent/land" — anaphoric back-reference to a
        // previously mentioned object in the same effect sequence. Strip "that " and parse
        // the remainder as a type phrase. Covers all "that [type]" patterns generically.
        let consumed = lower.len() - rest_subject.len();
        let original_rest = &subject[consumed..];
        let (filter, rem) =
            parse_type_phrase_folding_with_ctx(original_rest, &mut ctx.clone_player_antecedents());
        if rem.trim().is_empty() && !matches!(filter, TargetFilter::Any) {
            // CR 608.2k + CR 608.2c: Inside a trigger effect, "that [type]" is an
            // anaphoric back-reference to the triggering event's subject object (the
            // land that was tapped, the creature that was blocked, etc.) — NOT a
            // broadcast over all matching permanents. Set `target: TriggeringSource`
            // so the resolver (extract_event_context_filter in effects/mod.rs) binds
            // the transient effect to the specific triggering object via SpecificObject.
            // Outside triggers, fall back to the type filter (anaphor resolves via
            // `inherits_parent` + ParentTarget at the call site).
            // CR 608.2c: "that [type]" names an earlier instruction's declared target
            // when that target's filter carries every type the anaphor names; an
            // affected-object consumer then binds the declared object (nothing when the
            // optional target was declined, CR 115.6). Any other antecedent or consumer
            // keeps the trigger-source stamp (Spiked Ripsaw's attacker; "that creature
            // deals damage", phase 5).
            let names_declared_target = matches!(
                (ctx.chain_declared_object_target.as_ref(), &filter),
                (Some(TargetFilter::Typed(antecedent)), TargetFilter::Typed(anaphor))
                    if !anaphor.type_filters.is_empty()
                        && anaphor
                            .type_filters
                            .iter()
                            .all(|t| antecedent.type_filters.contains(t))
            );
            let binds_declared_target =
                consumer == AnaphorConsumer::AffectedObject && names_declared_target;
            // CR 608.2c: an earlier "exile cards … until you exile a <type> card"
            // loop of this chain introduces the card it found as the antecedent of
            // a later "that <type> card" (Q, Stacking the Deck: "That nonland card
            // gains …"), which the runtime hands to the next instruction as its
            // targets. The anaphor names that card, never the trigger source, when
            // every type it names is one the loop's stop filter requires.
            let names_exile_until_hit = matches!(
                (ctx.chain_prior_exile_until_match.as_ref(), &filter),
                (Some(TargetFilter::Typed(found)), TargetFilter::Typed(anaphor))
                    if anaphor
                        .type_filters
                        .iter()
                        .any(|t| !matches!(t, TypeFilter::Card))
                        && anaphor
                            .type_filters
                            .iter()
                            .all(|t| matches!(t, TypeFilter::Card) || found.type_filters.contains(t))
            );
            if ctx.subject.is_some() && !binds_declared_target && !names_exile_until_hit {
                return Some(SubjectApplication {
                    affected: filter,
                    target: Some(TargetFilter::TriggeringSource),
                    multi_target: None,
                    inherits_parent: true,
                    is_optional: false,
                    player_anaphor: None,
                });
            }
            return Some(SubjectApplication {
                affected: filter,
                target: None,
                multi_target: None,
                inherits_parent: true,
                is_optional: false,
                player_anaphor: None,
            });
        }
    }

    let (filter, rest) =
        parse_type_phrase_folding_with_ctx(subject, &mut ctx.clone_player_antecedents());
    if rest.trim().is_empty() {
        return subject_filter_application(filter, false);
    }

    // CR 119.5: Life-total possessive subjects — "your life total",
    // "each player's life total", etc. Map to the player filter so that
    // try_parse_set_life_total can produce the correct SetLifeTotal target.
    if alt((
        tag::<_, _, OracleError<'_>>("your life total"),
        tag("your life totals"),
    ))
    .parse(lower.as_str())
    .is_ok()
    {
        return subject_filter_application(TargetFilter::Controller, false);
    }
    if alt((
        tag::<_, _, OracleError<'_>>("each player's life total"),
        tag("all players' life totals"),
        tag("all players' life total"),
        tag("each player's life totals"),
    ))
    .parse(lower.as_str())
    .is_ok()
    {
        return subject_filter_application(TargetFilter::Any, false);
    }
    if alt((
        tag::<_, _, OracleError<'_>>("that player's life total"),
        tag("the player's life total"),
        tag("their life total"),
    ))
    .parse(lower.as_str())
    .is_ok()
    {
        // CR 608.2c + CR 508.5: "that player" is the player the trigger's own
        // condition named, so bind the possessive through the shared
        // condition-anaphor authority. An attack trigger ("attacks a player",
        // Master of Cruelties) names the DEFENDING player: the bare
        // `ParentTarget` default resolved to the trigger event's attacker — the
        // ATTACKING player — and set the wrong player's life total. A condition
        // that names no player (or no trigger context at all) keeps the CR 608.2c
        // "previously named target" reading.
        let affected =
            relative_player_scope_anaphor_filter(ctx).unwrap_or(TargetFilter::ParentTarget);
        return subject_filter_application(affected, false);
    }

    // CR 611.2c: a single effect may name SEVERAL subjects sharing one
    // predicate. Runs LAST: every conjunct phrasing that reaches here has
    // already declined every single-subject arm above, so this arm only ever
    // converts a `None` (which issue #6965 used to widen to `TargetFilter::Any`)
    // into a bound union.
    parse_conjoined_subject_application(TextPair::new(subject, lower.as_str()), ctx)
}

/// CR 611.2c: parse `"<subject> and <subject> [and <subject> …]"` into the
/// UNION of its conjuncts.
///
/// CR 611.2c settles the semantics — "If a single continuous effect has parts
/// that modify the characteristics or changes the controller of any objects and
/// other parts that don't, the set of objects each part applies to is determined
/// independently" — so a shared predicate applies to each named subject on its
/// own terms. `TargetFilter::Or` is that union, and it is the same shape
/// `oracle_static/anthem.rs` already emits for the static-ability form of this
/// construction (Sylvan Advocate → `Or[SelfRef, Typed(Creature+Land, You)]`).
///
/// Each conjunct is parsed by [`parse_subject_application`] itself, so the
/// conjunct grammar IS the single-subject grammar — no phrase list, no per-card
/// arm — and recursion on the right-hand side gives N-ary lists for free.
/// Covers "it and Zombies you control" (Wand of Orcus), "you and planeswalkers
/// you control" (Eon Frolicker), "you and each permanent you control" (Faith's
/// Shield), and the "you and permanents you control" form that previously had
/// its own hardcoded literal arm.
///
/// Fails closed unless EVERY conjunct is a plain, non-targeting subject filter
/// (see [`conjunct_subject_filter`]). Distributive lists ("you and target
/// opponent EACH draw a card") decline by construction: the trailing "each …"
/// leaves the last conjunct unparseable. Their per-player semantics are not a
/// union and belong to the distributive grammar, not here.
fn parse_conjoined_subject_application(
    subject: TextPair<'_>,
    ctx: &mut ParseContext,
) -> Option<SubjectApplication> {
    // Word-boundary scan for the conjunction, so "and" inside a conjunct's own
    // noun phrase cannot split mid-word.
    let (before, _, after) = nom_primitives::scan_preceded(subject.lower, |input| {
        value((), tag::<_, _, OracleError<'_>>("and ")).parse(input)
    })?;
    // `scan_preceded` hands back the post-match remainder, so the conjunction
    // itself is already consumed by the combinator — the two offsets below just
    // project its result onto the paired original-case view.
    let left = subject.split_at(before.len()).0.trim_end();
    let right = subject
        .split_at(subject.lower.len() - after.len())
        .1
        .trim_start();
    if left.is_empty() || right.is_empty() {
        return None;
    }

    // Parse the conjuncts against a TENTATIVE context and commit it only on
    // success. `parse_subject_application` takes `&mut ParseContext` and several
    // of its arms record state on it (pronoun antecedents, relative player
    // scope); leaking those from a conjunct probe that then DECLINES would
    // silently change how the caller re-parses the same clause. Mirrors
    // `try_parse_multi_target_damage_chain`'s tentative-context discipline.
    let mut tentative = ctx.clone();
    let left_filter = conjunct_subject_filter(left, &mut tentative)?;
    // Recurse first so "A and B and C" unions all three; fall back to treating
    // the whole remainder as one conjunct ("Zombies you control").
    let right_filter = parse_conjoined_subject_application(right, &mut tentative)
        .map(|application| application.affected)
        .or_else(|| conjunct_subject_filter(right, &mut tentative))?;
    *ctx = tentative;

    Some(SubjectApplication {
        // `merge_or_filters` flattens, so a three-way list is one `Or` of three
        // filters rather than an `Or` nested inside an `Or`.
        affected: merge_or_filters(left_filter, right_filter),
        target: None,
        multi_target: None,
        inherits_parent: false,
        is_optional: false,
        player_anaphor: None,
    })
}

/// The filter for one conjunct of a compound subject, or `None` when that
/// conjunct is not a plain non-targeting subject.
///
/// Rejected, deliberately (issue #6965 — these must fail closed rather than
/// widen):
///   * a conjunct that TARGETS ("you and target opponent …") needs its own
///     target slot, which one shared subject phrase cannot express;
///   * a conjunct carrying a cardinality or a `may` modal belongs to the
///     targeting grammar for the same reason;
///   * a conjunct that is not UNIONABLE — see [`filter_is_unionable`].
fn conjunct_subject_filter(conjunct: TextPair<'_>, ctx: &mut ParseContext) -> Option<TargetFilter> {
    let application = parse_subject_application(conjunct.original, ctx)?;
    let plain = application.target.is_none()
        && application.multi_target.is_none()
        && !application.is_optional
        && filter_is_unionable(&application.affected);
    plain.then_some(application.affected)
}

/// Issue #6965: true when `filter` is a self-contained subject DESCRIPTION —
/// one the runtime evaluates by matching an object or player against it, which
/// is the only channel a `TargetFilter::Or` union has.
///
/// Deliberately an allowlist with a fail-CLOSED wildcard, so a future
/// `TargetFilter` variant is rejected from unions until someone decides it
/// belongs. Two classes are excluded, for two different reasons:
///
///   * **Non-discriminating filters.** `TargetFilter::Any` matches
///     unconditionally (`game/filter.rs`), and a fully default `TypedFilter`
///     is what the type-phrase parsers hand back when they recognised nothing
///     in particular. Both are legitimate results for a WHOLE subject
///     elsewhere (the bare-"players" arm above deliberately yields the default
///     `TypedFilter`), but as a CONJUNCT they are indistinguishable from a
///     failed parse — unioning one re-widens the whole subject, reproducing
///     the pre-fix fail-open inside an `Or` wrapper. Model of Unity ("you and
///     each opponent WHO VOTED FOR A CHOICE YOU VOTED FOR may scry 2") is the
///     worked example: its restrictive relative clause is not modelled, so the
///     conjunct collapses to the default filter and `Or[Controller, <default>]`
///     would let every player scry.
///
///   * **Event-context anaphors** (`TriggeringSource`, `ParentTarget`, …).
///     These resolve through the TARGET/binding channel, not by object
///     matching — `game/filter.rs::filter_inner_for_object` maps every one of
///     them to `false` by design. Unioning one produces an `Or` whose branch is
///     inert, so the effect silently applies to only PART of the printed
///     subject. Wand of Orcus ("it and Zombies you control gain deathtouch")
///     is exactly this: the Zombies branch applies and the equipped creature's
///     does not. That is still a misparse, so it fails closed here. Carrying an
///     anaphor conjunct correctly needs the primary-subject + chained
///     `sub_ability` split that
///     `try_parse_source_and_other_restriction_clause` already uses for
///     "<source> and up to N other target creatures", not a filter union.
fn filter_is_unionable(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(typed) => *typed != TypedFilter::default(),
        // Static player scopes (CR 109.5 / CR 102.2): "you", "an opponent",
        // "each player".
        TargetFilter::Controller | TargetFilter::Opponent | TargetFilter::AllPlayers => true,
        // A nested union is already made of unionable conjuncts by construction.
        TargetFilter::Or { .. } => true,
        _ => false,
    }
}

/// CR 608.2c: The distributive adverb closes the subject of a coordinated
/// player predicate. The subject application supplies the announced count.
pub(super) fn has_distributive_player_subject(text: &str) -> bool {
    extract_subject_text(text).is_some_and(|subject| {
        let subject = subject.to_ascii_lowercase();
        nom_primitives::scan_at_word_boundaries(&subject, |input| {
            all_consuming(tag::<_, _, OracleError<'_>>("each")).parse(input)
        })
        .is_some()
    })
}

pub(super) fn parse_leading_subject_application(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<SubjectApplication> {
    let subject_text = extract_subject_text(text)?;
    parse_subject_application(&subject_text, ctx)
}

/// CR 608.2c: the singular anaphor "a creature / a permanent dealt damage this
/// way" — a back-reference to the objects the preceding damage instruction struck
/// ("this way"), not a fresh target. The single authority for these tags, shared
/// by the die-exile rider (`oracle_effect/mod.rs::try_parse_die_exile_rider` and
/// `bind_die_exile_rider_antecedent`) and the regen rider
/// ([`subject_application_for_cant_be_regenerated`]). Prefix match on already
/// lowercased text; callers decide what must follow.
///
/// Returns the card-type noun the anaphor names. CR 109.2: a card type or subtype
/// word on its own describes a permanent of that type, so "a creature dealt damage
/// this way" is only a creature; CR 110.1: "a permanent" is anything on the
/// battlefield and adds no type restriction (`TypeFilter::Permanent`).
pub(super) fn parse_dealt_damage_this_way_subject(i: &str) -> OracleResult<'_, TypeFilter> {
    alt((
        value(
            TypeFilter::Creature,
            tag("a creature dealt damage this way"),
        ),
        value(
            TypeFilter::Permanent,
            tag("a permanent dealt damage this way"),
        ),
    ))
    .parse(i)
}

/// CR 608.2c + CR 701.19c: Resolve the subject of a DAMAGE-form
/// "[noun] dealt damage this way can't be regenerated [this turn]" clause.
///
/// The three clean cards (Incinerate, Flamebreak, Jaya Ballard, Task Mage)
/// print this regen prohibition as a separate sentence following a damage
/// clause. The subject is the anaphor "a creature/creatures/a permanent dealt
/// damage this way" — a back-reference (CR 608.2c "this way") to the set of
/// objects the preceding damage effect struck, NOT a fresh target. It resolves
/// to the most recently published tracked set (`TrackedSetId(0)` sentinel),
/// which the parent damage clause publishes once this rider is attached as its
/// sub-ability (the `target: Some(TrackedSet)` trips
/// `next_sub_needs_tracked_set`, and `affected_objects_from_events`' DealDamage
/// arm collects the damaged object ids). The anaphor tag set mirrors the
/// die-exile rider's (`oracle_effect/mod.rs::try_parse_die_exile_rider`) plus
/// the plural "creatures dealt damage this way" for the DamageAll form
/// (Flamebreak). Returns `None` for every non-damage subject so the other
/// "can't be regenerated" clauses (Hurr Jackal, Lim-Dûl's Cohort) fall through
/// to `subject_application_for_cant_be_activated` unchanged.
fn subject_application_for_cant_be_regenerated(subject: &str) -> Option<SubjectApplication> {
    let lower = subject.to_lowercase();
    let matched = all_consuming(alt((
        value((), parse_dealt_damage_this_way_subject),
        value(
            (),
            tag::<_, _, OracleError<'_>>("creatures dealt damage this way"),
        ),
    )))
    .parse(lower.as_str())
    .is_ok();
    if !matched {
        return None;
    }
    Some(cant_be_regenerated_tracked_set_application())
}

/// CR 608.2c + CR 701.19c: The `SubjectApplication` for a regen rider that binds
/// to the preceding damage clause's published set via the `TrackedSetId(0)`
/// sentinel. `target: Some(TrackedSet)` trips `next_sub_needs_tracked_set` on the
/// parent damage clause so it publishes the struck-object ids; the rider does not
/// inherit the parent's chosen targets. Shared by the unconditional anaphor form
/// and the conditional ("if it's a creature, it") damage-form so both bind the
/// CantBeRegenerated static to exactly the same set.
pub(super) fn cant_be_regenerated_tracked_set_application() -> SubjectApplication {
    let tracked = TargetFilter::TrackedSet {
        id: crate::types::identifiers::TrackedSetId(0),
    };
    SubjectApplication {
        affected: tracked.clone(),
        target: Some(tracked),
        multi_target: None,
        inherits_parent: false,
        is_optional: false,
        player_anaphor: None,
    }
}

/// CR 608.2c + CR 701.19c: Build the separate-sentence regen rider attached to a
/// preceding damage clause. Recognizes the full "[noun] dealt damage this way
/// can't be regenerated [this turn]" sentence (the three clean cards print it as
/// its own sentence) and returns an `AbilityDefinition` carrying the
/// `GenericEffect{CantBeRegenerated}` whose `target: TrackedSet(0)` binds to the
/// damage clause's published set. Mirrors `static_affected_for_application`'s
/// `target.is_some() → ParentTarget` convention so the static's `affected` is the
/// runtime-bound `ParentTarget` (which the GenericEffect resolver reads against
/// `chain_tracked_set_id`). Returns `None` for any other "can't be regenerated"
/// subject (the targeted/anaphor forms keep their existing in-chain dispatch).
pub(super) fn try_parse_cant_be_regenerated_damage_rider(
    text: &str,
    kind: AbilityKind,
) -> Option<AbilityDefinition> {
    let lower = text.to_lowercase();
    let (before_lower, (), _) =
        nom_primitives::scan_preceded(&lower, parse_cant_be_regenerated_predicate)?;
    let subject = text[..before_lower.len()].trim();
    let application = subject_application_for_cant_be_regenerated(subject)?;
    Some(build_cant_be_regenerated_rider(kind, &application))
}

/// CR 701.19c + CR 614.8: Build the `CantBeRegenerated` rider `AbilityDefinition`
/// shared by the unconditional damage-anaphor form ("a creature dealt damage this
/// way can't be regenerated") and the conditional damage-form (Disintegrate /
/// Carbonize, gated on "if it's a creature, it"). The rider is a
/// `GenericEffect{CantBeRegenerated}` whose `target`/`affected` bind to the
/// preceding damage clause's published set via `SubjectApplication`
/// (`static_affected_for_application` maps `target.is_some()` → `ParentTarget`,
/// the runtime-bound back-reference the GenericEffect resolver reads against the
/// chain's tracked set). Factored out so both call sites construct the identical
/// def; the conditional caller additionally stamps `def.condition` to gate it.
pub(super) fn build_cant_be_regenerated_rider(
    kind: AbilityKind,
    application: &SubjectApplication,
) -> AbilityDefinition {
    let affected = static_affected_for_application(application);
    let mode = StaticMode::CantBeRegenerated;
    AbilityDefinition::new(
        kind,
        Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::new(mode.clone())
                .affected(affected)
                .modifications(vec![ContinuousModification::AddStaticMode { mode }])],
            duration: Some(Duration::UntilEndOfTurn),
            target: application.target.clone(),
            end_cost: None,
        },
    )
    .duration(Duration::UntilEndOfTurn)
}

/// CR 602.5 + CR 603.2a + CR 608.2c: Resolve the subject of an EFFECT-form
/// "[subject] activated abilities can't be activated" clause.
///
/// The predicate is grammatically a possessive ("its activated abilities"), so
/// the subject is the *possessor* of the abilities, not a standalone noun
/// phrase. `parse_subject_application` does not recognize the bare possessive
/// anaphors "its"/"their" (it handles "it" but not its possessive form). These
/// anaphors back-reference a permanent targeted earlier in the same conjunction
/// (Dovin Baan: "up to one target creature gets -3/-0 and its activated
/// abilities can't be activated") — so they resolve to `ParentTarget`, the same
/// chosen object the sibling pump conjunct targets. This mirrors how the
/// must-be-blocked / extra-blockers conjuncts thread `ParentTarget` onto the
/// trailing combat-requirement clause. Typed subjects ("target creature's",
/// "each creature you control") and the explicit self-reference "~" delegate to
/// `parse_subject_application` for the full grammar.
fn subject_application_for_cant_be_activated(
    subject: &str,
    ctx: &mut ParseContext,
) -> Option<SubjectApplication> {
    let lower = subject.to_lowercase();
    if matches!(
        lower.as_str(),
        "its" | "it" | "their" | "that creature" | "that permanent"
    ) {
        return Some(SubjectApplication {
            affected: TargetFilter::ParentTarget,
            target: Some(TargetFilter::ParentTarget),
            multi_target: None,
            inherits_parent: true,
            is_optional: false,
            player_anaphor: None,
        });
    }
    // Typed possessor noun phrases carry a trailing "'s" ("target creature's",
    // "~'s", "each creature you control's"). Strip the possessive marker so the
    // remaining noun phrase routes through the full subject grammar.
    let possessor = strip_possessive_subject_suffix(subject);
    parse_subject_application_for(possessor, ctx, AnaphorConsumer::AffectedObject)
}

fn strip_possessive_subject_suffix(subject: &str) -> &str {
    type VE<'a> = OracleError<'a>;

    let mut parser = alt((
        all_consuming(terminated(take_until::<_, _, VE>("'s"), tag("'s"))),
        all_consuming(terminated(
            take_until::<_, _, VE>("\u{2019}s"),
            tag("\u{2019}s"),
        )),
    ));

    parser
        .parse(subject)
        .map(|(_, possessor)| possessor.trim())
        .unwrap_or(subject)
}

/// CR 608.2k: Resolve bare pronoun "they" based on parser context.
/// In trigger effects where the subject is a player (e.g., "an opponent"),
/// "they" refers to the triggering player (`TriggeringPlayer`). A player-type
/// trigger subject is identified by having no `type_filters` but a `controller`
/// ref (e.g., `controller: Opponent`). For object-type subjects, "they" refers
/// to the triggering source. Without trigger context, "they" is an anaphoric
/// reference to previously mentioned objects (`ParentTarget`).
/// Declared player-typed target slot indexes ("two target players").
/// Shared by the unique-slot binder in `resolve_they_pronoun` (exactly one
/// binds `ParentTargetSlot`) and the "they" application site (two or more
/// marks the distributive multi shape, which names the announced players
/// without binding — or gap-marking — any single one).
fn declared_player_slot_indexes(ctx: &ParseContext) -> Vec<usize> {
    ctx.declared_target_slots
        .iter()
        .enumerate()
        .filter_map(|(index, slot)| {
            let is_player = match slot {
                TargetFilter::Player | TargetFilter::Opponent => true,
                filter => filter.is_player_scope(),
            };
            is_player.then_some(index)
        })
        .collect()
}

/// CR 608.2c + CR 109.4: the single exhaustive mapper from a contextual
/// `ControllerRef` to the player-scoped `TargetFilter` it names. Shared by the
/// relative-player scope readers (`relative_player_scope_anaphor_filter`) and
/// the possessive life-lock possessor resolver so every player anaphor maps
/// identically. `None` when the ref has no player-filter form (fail closed); no
/// wildcard arm over `ControllerRef`.
fn controller_ref_player_filter(scope: &ControllerRef) -> Option<TargetFilter> {
    match scope {
        // CR 506.2 + CR 508.5: an attack trigger's player is the DEFENDING player
        // — the player (or the attacked planeswalker's controller) the source is
        // attacking — not the attacking player carried by the attack event.
        // CR 508.7a: after an attack-declaration head ("Whenever you attack a
        // player, ... that player ..."), the player the attack was declared
        // against; a reselection does not change it.
        ControllerRef::DefendingPlayer { reading } => {
            Some(TargetFilter::DefendingPlayer { reading: *reading })
        }
        // CR 120.3: the damaged / acting player the trigger event
        // carries ("deals [combat] damage to a player", Unstoppable Slasher).
        ControllerRef::TargetPlayer | ControllerRef::TriggeringPlayer => {
            Some(TargetFilter::TriggeringPlayer)
        }
        // CR 608.2c: the iterating player of an each-player / each-upkeep frame.
        ControllerRef::ScopedPlayer => Some(TargetFilter::ScopedPlayer),
        // CR 115.1d + CR 608.2c: the parent instruction's named target.
        ControllerRef::ParentTargetController => Some(TargetFilter::ParentTargetController),
        ControllerRef::ParentTargetOwner => Some(TargetFilter::ParentTargetOwner),
        // CR 608.2c + CR 109.4: "that player" after a `Choose(Player)` clause
        // refers to the chosen player — a player-only `Typed` filter carrying the
        // chosen scope (Gluntch's "choose a player. They put two +1/+1 counters …").
        scope @ ControllerRef::ChosenPlayer { .. } => chosen_player_anaphor_filter(Some(scope)),
        // CR 608.2c + CR 115.1a: a chain-declared player target names its group.
        ControllerRef::DeclaredPlayer { group } => {
            Some(TargetFilter::DeclaredPlayer { group: *group })
        }
        ControllerRef::You
        | ControllerRef::Opponent
        | ControllerRef::TargetOpponent
        | ControllerRef::EventTargetController
        | ControllerRef::SourceChosenPlayer
        | ControllerRef::EnchantedPlayer
        | ControllerRef::ActivePlayer
        | ControllerRef::SpecificPlayer { .. } => None,
    }
}

/// CR 608.2c + CR 109.4: Share the existing bare-player pronoun grammar's
/// supported scope bindings with possessive life-total subjects.
///
/// `None` when no relative-player scope is present or its binding is not
/// handled here; callers retain their established fallback. `ScopedPlayer` is
/// the each-player / iterated frame; its continuous-modification escape
/// (`resolve_they_pronoun`'s object-set rule) remains owned by that caller.
fn relative_player_scope_anaphor_filter(ctx: &ParseContext) -> Option<TargetFilter> {
    controller_ref_player_filter(ctx.relative_player_scope.as_ref()?)
}

/// CR 608.2c: True when the trigger subject names a player rather than an
/// object — bare `Player` ("Whenever a player attacks you") or a typed filter
/// with no type filters but a controller ref ("Whenever an opponent …"). A
/// player anaphor in that trigger's body names the triggering player. Single
/// authority shared by the "they" pronoun, the "that player's library" filter,
/// and the attach-recipient anaphor.
pub(super) fn trigger_subject_is_player(ctx: &ParseContext) -> bool {
    match &ctx.subject {
        Some(TargetFilter::Typed(tf)) => tf.type_filters.is_empty() && tf.controller.is_some(),
        Some(TargetFilter::Player) => true,
        _ => false,
    }
}

/// CR 608.2c + CR 702.5d: The player an attach recipient "that player" names
/// ("Whenever a player attacks you, you may attach this Aura to that player",
/// Archnemesis). The relative-player scope binding comes first; otherwise a
/// player trigger subject names the triggering player.
///
/// Returns only `TriggeringPlayer`, the one player host the attach resolver
/// reads from the resolving trigger; every other binding yields `None` so the
/// caller keeps its established recipient parse.
pub(super) fn attach_player_anaphor(ctx: &ParseContext) -> Option<TargetFilter> {
    let anaphor = relative_player_scope_anaphor_filter(ctx)
        .or_else(|| trigger_subject_is_player(ctx).then_some(TargetFilter::TriggeringPlayer))?;
    matches!(anaphor, TargetFilter::TriggeringPlayer).then_some(anaphor)
}

fn resolve_they_pronoun(ctx: &mut ParseContext, consumer: AnaphorConsumer) -> TargetFilter {
    // CR 608.2c + CR 611.2c: an iterated-player frame (a fan-out vote body, an
    // each-player or each-upkeep scope) is the referent of a bare "they" unless
    // the nearest earlier clause acted on an object set and "they" is the affected
    // object of a continuous modification. Then the frame yields and the object
    // rules below read "they" as they do in a frameless body: with no trigger
    // subject that is ParentTarget, which binds the set (Seize the Spotlight:
    // "Untap those creatures and they gain haste until end of turn"); an object
    // trigger subject still takes precedence, as it does without a frame. A player
    // action keeps the frame whatever precedes it, and so does a modification
    // with no object antecedent (Champions of Minas Tirith: "If they don't, they
    // can't attack you this combat").
    if matches!(ctx.relative_player_scope, Some(ControllerRef::ScopedPlayer)) {
        match consumer {
            AnaphorConsumer::AffectedObject if ctx.chain_prior_object_set.is_some() => {}
            AnaphorConsumer::AffectedObject | AnaphorConsumer::Other => {
                return TargetFilter::ScopedPlayer;
            }
        }
    } else if let Some(anaphor) = relative_player_scope_anaphor_filter(ctx) {
        // CR 608.2c + CR 109.4 (issue #1670, #3659): "they" after a body "its
        // controller may … if they do, they draw" names that creature's
        // controller; an attack trigger's names the DEFENDING player (Smart
        // Ass); a damage trigger's names the damaged player (Unstoppable
        // Slasher). The condition→anaphor binding is the shared authority, so
        // the possessive subject grammar ("that player's life total") binds the
        // same player instead of falling through to `ParentTarget`, which has
        // no player referent to inherit.
        return anaphor;
    }
    // CR 608.2c: after a multi-target declaration, a bare "They" can name the
    // unique earlier player slot even when a later object slot intervenes.
    // Bind by the declared slot's typed player shape, never by card text or
    // position alone; zero or multiple player slots remain ambiguous and fall
    // through to the established pronoun rules below (multiple slots take
    // the distributive shape at the application site).
    if let [index] = declared_player_slot_indexes(ctx).as_slice() {
        return TargetFilter::ParentTargetSlot { index: *index };
    }
    match &ctx.subject {
        // Player-type trigger subject: no type_filters, has controller ref
        _ if trigger_subject_is_player(ctx) => TargetFilter::TriggeringPlayer,
        // Object-type trigger subject: the trigger's SOURCE is "they" only when no
        // nearer antecedent exists.
        //
        // CR 608.2c (issue #5985): a mass ("each …") effect in an earlier clause of
        // the same chain establishes an object population, and that population is
        // the nearer antecedent — Ardbert, Warrior of Darkness: "Whenever you cast a
        // white spell, put a +1/+1 counter on each legendary creature you control.
        // They gain vigilance until end of turn." "They" is those creatures, not the
        // cast spell. Binding to the spell granted the keyword to an object on the
        // stack, so the grant half silently did nothing while the counters landed.
        //
        // A mass effect chooses no target, so `ParentTarget` cannot express this
        // (see `has_typed_target_widened`'s single-target whitelist); the anaphor
        // inherits the population FILTER itself.
        Some(subject) if !matches!(subject, TargetFilter::SelfRef | TargetFilter::Any) => {
            // CR 608.2c: a nearer clause that operated on the chain's tracked
            // set is the nearer antecedent ("Untap those permanents. They gain
            // haste" — "They" is those permanents). The mass-population filter
            // below describes the head's pre-move selection, which is stale
            // once the head moved them (My Crushing Masterstroke: seized
            // permanents are no longer opponent-controlled, so the filter
            // matches nothing at resolution).
            if let Some(set) = ctx.chain_prior_object_set.clone() {
                set
            } else {
                ctx.chain_prior_mass_population
                    .clone()
                    .unwrap_or(TargetFilter::TriggeringSource)
            }
        }
        // CR 608.2c: the nearest earlier clause announced a player; "they" is that
        // player, spelled as "that player" is.
        _ if ctx.prior_player_declaration => TargetFilter::ParentTargetController,
        // CR 608.2c: no trigger context, but an earlier same-chain mass
        // ("each …") clause established an object population (Call for Aid's
        // "Gain control of all creatures … . … . They gain haste"). "They"
        // names that frozen population — the same `TrackedSet{0}` sentinel
        // the object-position grammar emits for "those creatures"
        // (`parse_target`'s tracked-set dispatch), resolved at runtime
        // against the chain's published set (`resolve_tracked_set_sentinel`).
        // A live filter is wrong here: the population may have crossed the
        // filter boundary at resolution (stolen creatures are no longer
        // "creatures target opponent controls"). `ParentTarget` cannot carry
        // this either: a triggerless grant declares no target, so it would
        // resolve to the controller and the grant would silently misfire.
        //
        // When that population is itself a tracked-set read ("put a +1/+1
        // counter on each of those creatures"), this chain did not establish
        // it, so the bare anaphor below stays for whatever binds that set; for
        // a cross-paragraph rider that is the document relation pass
        // (`CrossItemMassPopulationAnaphor`, Unbreakable Formation's addendum).
        _ if ctx
            .chain_prior_mass_population
            .as_ref()
            .is_some_and(|population| !population.is_tracked_set_population()) =>
        {
            TargetFilter::TrackedSet {
                id: crate::types::identifiers::TrackedSetId(0),
            }
        }
        // No trigger context — anaphoric reference to previously mentioned objects
        _ => TargetFilter::ParentTarget,
    }
}

/// CR 608.2c + CR 607.2d: Subject form "‹bare plural base› other than ‹ref›
/// [and ‹ref›]" — a population subject whose exclusion list names the ability
/// source ("~") and/or the remembered chosen object ("the chosen creature").
///
/// Recognition only; composition is [`apply_object_exclusions`]. Deliberately
/// declines every form the existing single-referent `parse_other_than_exclusion`
/// path already consumes (P1–P7: "other than ~", "other than enchanted
/// creature") and the target/all/each bases with their own grammar (Loki's
/// "each creature you control other than the chosen creature" is read by the
/// "all "/"each " arm, [`parse_other_than_the_chosen_object`]), because the list `all_consuming` parse refuses any item that
/// is not a self-reference or a chosen-object reader.
fn try_parse_exclusion_list_subject(
    lower: &str,
    ctx: &mut ParseContext,
) -> Option<SubjectApplication> {
    let (_, (base, list)) = nom_primitives::split_once_on(lower, " other than ").ok()?;
    let base = base.trim_end();
    if base.is_empty() || list.trim().is_empty() {
        return None;
    }
    // Scope gate mirroring the bare-plural arm below: "target "/"all "/"each "
    // subjects are handled by their own grammar, never silently re-scoped here.
    if alt((
        tag::<_, _, OracleError<'_>>("target "),
        tag("all "),
        tag("each "),
    ))
    .parse(base)
    .is_ok()
    {
        return None;
    }
    let (_, exclusions) = parse_object_exclusion_list(list.trim()).ok()?;
    if !exclusions.contains(&ObjectExclusion::ChosenObject) {
        return None;
    }
    // The base is a bare plural ("creatures") — normalize to its implicit
    // "all ‹base›" form, exactly as the bare-plural arm below does, and thread
    // `ctx` for the same controller-suffix reason (a "that player controls"
    // relative suffix must bind the enclosing scope, not default to `You`).
    let normalized = format!("all {base}");
    let (filter, rest) = parse_target_with_ctx(&normalized, ctx);
    if !rest.trim().is_empty() {
        return None;
    }
    subject_filter_application(apply_object_exclusions(filter, &exclusions), false)
}

/// CR 608.2c + CR 607.2d: Compose an "other than ‹ref› [and ‹ref›]" exclusion
/// list onto the base population filter. The source item reuses the shared
/// `FilterProp::Another` composition — the recursion-aware
/// `imperative::add_another_to_filter_recursive`, so every typed leg of a
/// composite base ("creatures and planeswalkers") excludes the source; the
/// chosen object is `Not { ChosenCard }` — the shared CR 607.2d
/// remembered-object reader.
fn apply_object_exclusions(
    mut filter: TargetFilter,
    exclusions: &[ObjectExclusion],
) -> TargetFilter {
    if exclusions.contains(&ObjectExclusion::Source) {
        imperative::add_another_to_filter_recursive(&mut filter);
    }
    if exclusions.contains(&ObjectExclusion::ChosenObject) {
        TargetFilter::And {
            filters: vec![
                filter,
                TargetFilter::Not {
                    filter: Box::new(TargetFilter::ChosenCard),
                },
            ],
        }
    } else {
        filter
    }
}

fn subject_filter_application(filter: TargetFilter, targeted: bool) -> Option<SubjectApplication> {
    Some(SubjectApplication {
        target: targeted.then_some(filter.clone()),
        affected: filter,
        multi_target: None,
        inherits_parent: false,
        is_optional: false,
        player_anaphor: None,
    })
}

/// CR 113.3 + CR 611.2: When a `GenericEffect` carries a target slot
/// (`target: Some(...)`), the embedded static's `affected` filter is the
/// *application* spec, not the *selection* spec. The runtime resolver
/// (`game/effects/effect.rs`) short-circuits on `ability.targets` and binds
/// each transient continuous effect to the chosen object via
/// `SpecificObject`, so the typed selection filter is dead code on that
/// path. Encoding `ParentTarget` here makes the parser output
/// self-documenting and matches the convention used by sibling counter
/// sub_abilities (`PutCounter { target: ParentTarget }`) and the
/// `LastCreated` rewrite for token anaphors.
///
/// CR 608.2c + CR 502.3: also bind to the inherited target when the subject is
/// an anaphor to a previously-mentioned single object (`inherits_parent`,
/// e.g. spell-form "Tap target land. That land doesn't untap" — Chandra's
/// Revolution, Glacial Grasp). Without this, the static's `affected` would
/// broadcast the CantUntap lock over every matching permanent. The
/// transient-effect resolver already binds `ParentTarget` to the inherited
/// (immediately-preceding) object target, so this resolves to exactly the one
/// tapped object. Mirrors `build_pump_effect`, which honors `inherits_parent`
/// the same way for the Pump family.
pub(super) fn static_affected_for_application(application: &SubjectApplication) -> TargetFilter {
    if application.target.is_some() || application.inherits_parent {
        TargetFilter::ParentTarget
    } else {
        application.affected.clone()
    }
}

/// CR 115.10a + CR 723.3a + CR 723.3b: the `(target, scope)` of "<subject>
/// becomes (un)prepared", read from the shape of the already-parsed subject.
///
/// Like `BecomeSaddled`, the effect's `target` IS the selection slot, and a
/// designation of one object is [`EffectScope::Single`]:
/// - CR 115.1c/115.1d + CR 601.2c/602.2b: a DECLARED target ("target creature
///   becomes prepared" — Skycoach Waypoint, Biblioplex Tomekeeper; "target
///   creature that attacked this turn" — Hexhaven Dueling Arena) keeps its
///   typed filter, so `build_target_slots` surfaces a slot chosen at
///   announcement and the filter's restrictions are enforced.
/// - A context-ref `target` keeps its own referent, because it already names
///   an antecedent: `TriggeringSource` for "that creature" in a triggered
///   ability (CR 608.2k: the object the trigger condition referred to, read
///   from the trigger event at resolution), `ParentTarget` for "the other
///   creature". Being context refs, neither builds a target slot (CR 115.10a).
/// - `ParentTarget` is used only for an `inherits_parent` subject with no
///   target of its own ("it becomes unprepared" after a prior instruction's
///   object, CR 608.2c).
/// - An untargeted subject that is a context reference (`SelfRef` for "this
///   creature" — Stensian Sanguinist, `TriggeringSource`, `LastCreated`, ...)
///   uses the subject's own `affected` filter and names one object.
/// - An untargeted noun phrase that names an enumerable population ("each
///   creature you control") is not a target (CR 115.10a), so the filter is
///   kept and read at resolution under `All`.
///
/// The `All` reading is positive and fail-closed: it requires
/// [`TargetFilter::names_enumerable_population`], because `Any` and a
/// contentless `Typed` match every object and an `All` sweep over them would
/// (un)prepare both players' battlefields. A subject that is neither a context
/// reference nor an enumerable population keeps its filter under `Single`.
pub(super) fn prepared_designation_subject(
    application: &SubjectApplication,
) -> (TargetFilter, EffectScope) {
    match application.target.as_ref() {
        // The subject carries its own referent: a declared selection slot (typed
        // filter), or a context ref that already names an antecedent
        // (`TriggeringSource` for "that creature" in a trigger, `ParentTarget`
        // for "the other creature"). Keep it verbatim.
        Some(target) => return (target.clone(), EffectScope::Single),
        None if application.inherits_parent => {
            return (TargetFilter::ParentTarget, EffectScope::Single);
        }
        None => {}
    }
    let affected = &application.affected;
    (affected.clone(), population_scope(affected))
}

/// CR 115.10a: the scope an untargeted noun phrase earns. `All` only for a
/// filter that names an enumerable population; a context reference or an
/// attachment host ("enchanted creature", CR 303.4b) names one object.
pub(super) fn population_scope(filter: &TargetFilter) -> EffectScope {
    if !filter.is_context_ref()
        && filter.names_enumerable_population()
        && !filter.contains_source_attachment_host()
    {
        EffectScope::All
    } else {
        EffectScope::Single
    }
}

/// CR 115.10a: a leading "each" / "all" quantifier. "each of ..." distributes
/// over objects named elsewhere, so it is not a population.
pub(super) fn population_quantifier(input: &str) -> OracleResult<'_, &str> {
    preceded(
        not(tag::<_, _, OracleError<'_>>("each of ")),
        alt((tag("each "), tag("all "))),
    )
    .parse(input)
}

/// CR 707.2 + CR 115.1 + CR 611.2c: map a parsed "<subject> become[s] a copy /
/// copies of …" subject onto [`CopyRecipient`] — WHO becomes the copy.
///
/// Single authority for both the singular ("a copy of") and plural ("copies
/// of") arms of [`build_become_clause`]. They disagreed before: the singular arm
/// hardcoded the source and discarded the subject entirely, so every card whose
/// recipient is NOT the source silently copied onto the wrong permanent and
/// announced one target too few (Shuri, Wakandan Inventor; True Polymorph;
/// Shapesharer; Saheeli, Sublime Artificer; The Animus; Mirrorweave; Mirrorform;
/// Reflection Net).
///
/// The three readings come straight off `SubjectApplication`:
///
/// - CR 115.1 — a DECLARED target subject ("**Target** artifact you control
///   becomes a copy of …") is announced, so it becomes
///   [`crate::types::ability::CopyRecipient::Target`]. Declared first in printed order, hence first in
///   target-declaration order (CR 601.2c).
/// - CR 707.2 — a self subject (`~`, or an anaphoric "it"/"this creature"
///   naming the source) is [`crate::types::ability::CopyRecipient::Source`]. This is the incumbent
///   path for every already-shipping self-copy card and must stay
///   byte-identical.
/// - CR 611.2c — any other subject ("**Each other** creature", "Shards you
///   control", an `AttachedTo` host) names an untargeted set determined as the
///   effect resolves, so it becomes [`crate::types::ability::CopyRecipient::Untargeted`].
///
/// `static_affected_for_application` supplies the non-targeted filter so the
/// anaphor/`inherits_parent` rewrite stays in one place.
///
/// **Invariant.** A `Target(..)` filter must never be a context ref. Six
/// authorities key off `crate::types::ability::CopyRecipient::announced_filter`,
/// which is unconditional for `Target`: both slot builders, both target
/// assigners, the chain target-sink predicate, and the resolver's copy-source
/// index. A context-ref `Target` would therefore collapse the recipient and the
/// copy source onto the same declared object. `CopyRecipient::targeted` owns
/// that decision — here and on deserialization — so the divergence is
/// unrepresentable rather than merely unlikely.
///
/// **Why the copy source gates the announced reading.** An announced recipient
/// claims declared-target slot 0, which shifts the copy source to slot 1 (see
/// `become_copy_copy_source_target_index`). That shift is only sound when the
/// copy source ITSELF claims a declared slot. Two filter shapes claim none, and
/// this predicate must mirror BOTH arms of the runtime authority
/// (`types::ability::extract_target_filter_from_effect`) or the invariant is
/// weaker than it reads:
///
/// - a context ref — Cytoshape's and Polymorphous Rush's `ParentTarget` ("that
///   creature", naming a creature chosen by an earlier clause), The Myriad
///   Pools' and Kaya's `TriggeringSource` — is resolved from chain/event
///   context;
/// - `TargetFilter::Any`, which on every effect except the damage family is the
///   "broadcast at resolution, no declared target" sentinel.
///
/// In either case slot 1 does not exist and the resolver would find no copy
/// source at all. Those cards keep the pre-existing `Source` reading: they were
/// already an honest gap before this axis existed, and silently converting that
/// gap into a resolution-time failure would be strictly worse (CLAUDE.md: an
/// unreadable shape must stay visible, not be consumed). Sizing the change to
/// exactly the class it fixes also keeps its blast radius equal to its claim.
fn copy_recipient_for_application(
    application: &SubjectApplication,
    copy_source: &TargetFilter,
) -> CopyRecipient {
    if let Some(target) = application.target.clone() {
        if !copy_source_claims_a_declared_slot(copy_source) {
            return crate::types::ability::CopyRecipient::Source;
        }
        return crate::types::ability::CopyRecipient::targeted(target);
    }
    match static_affected_for_application(application) {
        TargetFilter::SelfRef => crate::types::ability::CopyRecipient::Source,
        filter => crate::types::ability::CopyRecipient::Untargeted(filter),
    }
}

/// CR 115.1: does a `BecomeCopy` copy-source filter claim a declared target slot?
///
/// Mirrors the two suppression arms `extract_target_filter_from_effect` applies
/// to this effect: the `Any` broadcast sentinel (whose damage-family exception
/// cannot reach `BecomeCopy`) and any context ref. Keep in lockstep with that
/// function — if it ever suppresses a third shape for `BecomeCopy`, an announced
/// recipient would again shift the copy source onto a slot that does not exist.
fn copy_source_claims_a_declared_slot(copy_source: &TargetFilter) -> bool {
    !matches!(copy_source, TargetFilter::Any) && !copy_source.is_context_ref()
}

/// CR 608.2c: the whole suffix "other than the chosen <object>", which names the
/// object an earlier instruction of the chain chose.
fn parse_other_than_the_chosen_object(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        all_consuming((
            tag("other than the chosen "),
            alt((tag("creature"), tag("permanent"), tag("token"))),
        )),
    )
    .parse(input)
}

fn merge_partial_type_phrase_filter(filter: TargetFilter, remainder: &str) -> TargetFilter {
    if remainder.is_empty() {
        return filter;
    }

    let TargetFilter::Typed(mut left) = filter else {
        return filter;
    };
    let (suffix_filter, suffix_remainder) = parse_type_phrase_folding(remainder);
    let TargetFilter::Typed(right) = suffix_filter else {
        return TargetFilter::Typed(left);
    };
    if !suffix_remainder.trim().is_empty() {
        return TargetFilter::Typed(left);
    }

    for type_filter in right.type_filters {
        if !left.type_filters.contains(&type_filter) {
            left.type_filters.push(type_filter);
        }
    }
    if left.controller.is_none() {
        left.controller = right.controller;
    }
    for property in right.properties {
        if !left.properties.contains(&property) {
            left.properties.push(property);
        }
    }
    TargetFilter::Typed(left)
}

/// Build a Pump or PumpAll effect from a subject application and P/T values.
///
/// CR 608.2c: Single-object subject references (`SelfRef`, `TriggeringSource`,
/// `AttachedTo`, `ParentTarget`) identify one specific permanent and must
/// lower to `Effect::Pump`. Only class filters (e.g., `Typed { Creature, You }`)
/// that match multiple permanents lower to `Effect::PumpAll`.
fn build_pump_effect(
    application: &SubjectApplication,
    power: PtValue,
    toughness: PtValue,
) -> Effect {
    if let Some(target) = application.target.clone() {
        return Effect::Pump {
            power,
            toughness,
            target,
        };
    }
    if application.inherits_parent {
        return Effect::Pump {
            power,
            toughness,
            target: TargetFilter::ParentTarget,
        };
    }
    if is_single_object_ref(&application.affected) {
        return Effect::Pump {
            power,
            toughness,
            target: application.affected.clone(),
        };
    }
    Effect::PumpAll {
        power,
        toughness,
        target: application.affected.clone(),
    }
}

/// Returns `true` when a `TargetFilter` refers to exactly one object at
/// resolution time (not a class filter). Used by `build_pump_effect` and other
/// builders that must distinguish single-target from class-targeting effects.
pub(super) fn is_single_object_ref(filter: &TargetFilter) -> bool {
    matches!(
        filter,
        TargetFilter::SelfRef
            | TargetFilter::TriggeringSource
            | TargetFilter::AttachedTo
            | TargetFilter::ParentTarget
    )
}

/// A compound continuous predicate cut at its second subject by
/// [`split_new_subject_conjunct`].
#[derive(Debug, Clone, PartialEq)]
struct NewSubjectSplit {
    /// The first conjunct's predicate ("get +2/+1").
    head: String,
    /// The second conjunct's subject ("creatures you control").
    tail_application: SubjectApplication,
    /// The second conjunct's predicate without its trailing duration ("gain haste").
    tail_predicate: String,
    /// The duration printed after the second conjunct.
    tail_duration: Option<Duration>,
}

/// CR 608.2c: whether a clause is led by a subject that refers back to an object already
/// named. "He" and "she" are matched here because the shared readers do not take them.
fn starts_with_subject_anaphor(lower: &str) -> bool {
    super::starts_with_plural_subject_anaphor(lower)
        || super::starts_with_singular_subject_anaphor(lower)
        || alt((tag::<_, _, OracleError<'_>>("he "), tag("she ")))
            .parse(lower.trim_start())
            .is_ok()
}

/// CR 608.2c: find where a one-shot continuous predicate turns to a second subject
/// ("get +2/+1 and creatures you control gain haste"), so that each predicate is applied
/// to the subject it was printed with. `predicate` starts at its deconjugated verb.
///
/// Fail-closed: `None` leaves the caller on its single-subject path. The tail must be a
/// `get`/`gain` predicate over a plain untargeted population or the ability's source. A
/// back-reference ("and it gains haste") is not a second subject, and a head that prints
/// its own duration is left to the caller's other splits.
fn split_new_subject_conjunct(predicate: &str, ctx: &ParseContext) -> Option<NewSubjectSplit> {
    let masked = nom_primitives::mask_double_quoted_spans_preserving_len(predicate);
    let masked_lower = masked.to_lowercase();
    // A "where X is" clause that both conjuncts could share is not distributed.
    let (_, where_x) = super::strip_trailing_where_x(TextPair::new(&masked, &masked_lower));
    if where_x.is_some() {
        return None;
    }
    // ASCII folding keeps byte offsets valid in `predicate`.
    let scan_text = masked.to_ascii_lowercase();
    nom_primitives::scan_preceded(&scan_text, |input| {
        let (rest, _) = tag("and ").parse(input)?;
        let head_end = scan_text.len() - input.len();
        let tail_start = scan_text.len() - rest.len();
        // CR 707.9a: an "except" body is part of the copy effect, so a conjunct after it
        // stays with that effect.
        if nom_primitives::scan_contains(&scan_text[..head_end], "except ") {
            return Err(oracle_err(input));
        }
        new_subject_split_at(&predicate[..head_end], &predicate[tail_start..], ctx)
            .map(|split| (rest, split))
            .ok_or_else(|| oracle_err(input))
    })
    .map(|(_, split, _)| split)
}

/// Whether the text before and after one "and" is a continuous predicate followed by a
/// second subject with its own; see [`split_new_subject_conjunct`].
fn new_subject_split_at(head: &str, tail: &str, ctx: &ParseContext) -> Option<NewSubjectSplit> {
    let head = head.trim().trim_end_matches(',').trim_end();
    if super::strip_trailing_duration(head).1.is_some() {
        return None;
    }
    let head_lower = head.to_lowercase();
    let is_become = tag::<_, _, OracleError<'_>>("become ")
        .parse(head_lower.as_str())
        .is_ok();
    if !is_become && parse_continuous_modifications(head).is_empty() {
        return None;
    }

    let verb_start = find_predicate_start(tail).filter(|start| *start > 0)?;
    let tail_predicate = deconjugate_verb(&tail[verb_start..]);
    let tail_lower = tail_predicate.to_lowercase();
    alt((tag::<_, _, OracleError<'_>>("get "), tag("gain ")))
        .parse(tail_lower.as_str())
        .ok()?;
    if starts_with_subject_anaphor(&tail.to_lowercase()) {
        return None;
    }
    let subject = tail[..verb_start].trim();
    let tail_application =
        parse_subject_application_for(subject, &mut ctx.clone(), AnaphorConsumer::AffectedObject)?;
    if tail_application.target.is_some()
        || tail_application.multi_target.is_some()
        || tail_application.inherits_parent
        || tail_application.is_optional
    {
        return None;
    }
    match &tail_application.affected {
        TargetFilter::SelfRef => {}
        TargetFilter::Typed(typed) if *typed != TypedFilter::default() => {}
        _ => return None,
    }

    let (tail_predicate, tail_duration) = super::strip_trailing_duration(&tail_predicate);
    if parse_continuous_modifications(tail_predicate).is_empty() {
        return None;
    }
    Some(NewSubjectSplit {
        head: head.to_string(),
        tail_application,
        tail_predicate: tail_predicate.to_string(),
        tail_duration,
    })
}

/// CR 608.2c: chain the second conjunct of a [`NewSubjectSplit`] after its already-built
/// first conjunct, as the next instruction of the same ability. The link keeps the default
/// `ContinuationStep`, so a condition or payment on the first conjunct governs both.
///
/// CR 611.2c: each conjunct's affected set is determined when its own effect begins.
fn attach_new_subject_conjunct(
    mut head: ParsedEffectClause,
    head_application: &SubjectApplication,
    split: NewSubjectSplit,
    ctx: &ParseContext,
    names_deferred: bool,
) -> Option<ParsedEffectClause> {
    if head.sub_ability.is_some() {
        return None;
    }
    let NewSubjectSplit {
        head: head_text,
        mut tail_application,
        tail_predicate,
        tail_duration,
    } = split;
    // CR 608.2c + CR 115.10a: after a targeted first conjunct, "other creatures you
    // control" means other than that target, and is not itself a target.
    if head_application.target.is_some() || head_application.inherits_parent {
        exclude_parent_target_from_others(&mut tail_application.affected);
    }
    // CR 611.2a: the sentence states one duration, before or after both conjuncts. The tail
    // is stamped directly because the chain walk of `with_clause_chain_duration` leaves
    // `Pump`/`PumpAll` links alone (`duration_governs`).
    let duration = tail_duration.or_else(|| ctx.stated_clause_duration.clone());
    let tail_ctx = ParseContext {
        stated_clause_duration: duration.clone(),
        ..ctx.clone()
    };
    // CR 613.4c + CR 613.1f: the tail is its own power/toughness or ability-adding effect.
    let mut tail =
        build_continuous_clause(tail_application, &tail_predicate, &tail_ctx, names_deferred)?;
    if let Some(duration) = duration.clone() {
        tail = with_clause_duration(tail, duration);
    }
    let (tail_def, history) = super::ability_definition_from_clause(AbilityKind::Spell, tail);
    super::carry_nested_clause_history(
        &mut head.history,
        history,
        crate::parser::oracle_ir::history_provenance::InstructionStep::SubAbility,
    );
    head.head_text = Some(head_text);
    head.sub_ability = Some(Box::new(tail_def));
    Some(match duration {
        Some(duration) => with_clause_duration(head, duration),
        None => head,
    })
}

/// Split compound predicates like "get +1/+1 until end of turn and you gain 1 life"
/// into a pump clause with the remainder chained as a sub_ability.
fn try_split_pump_compound(
    normalized: &str,
    application: &SubjectApplication,
    ctx: &ParseContext,
    names_deferred: bool,
) -> Option<ParsedEffectClause> {
    let lower = normalized.to_lowercase();
    // Find " and " that separates two independent clauses after a pump+duration.
    let tp = TextPair::new(normalized, &lower);
    let (pump_tp, remainder_tp) = tp.split_around(" and ")?;
    let pump_part = pump_tp.original;
    let remainder = remainder_tp.original.trim();

    // Parse the pump clause first to check whether it carries its own duration.
    let (power, toughness, mut duration) =
        super::lower::parse_pump_clause_with_context(pump_part, ctx)?;

    // Guard: when the pump part has NO duration (e.g., "get +2/+2 and gain flying
    // until end of turn"), the trailing duration is shared across both clauses.
    // Splitting would lose the duration on the pump half, so reject the split and let
    // the continuous-modification fallthrough in build_continuous_clause handle it.
    // When the pump part HAS a duration (e.g., "get +2/+2 until end of turn and gain
    // flying"), the " and " genuinely separates independent clauses, so the split is
    // valid regardless of whether the remainder is a keyword grant.
    if duration.is_none() {
        let (remainder_without_duration, _) = super::strip_trailing_duration(remainder);
        if !parse_continuous_modifications(remainder_without_duration).is_empty() {
            return None;
        }
    }

    let effect = build_pump_effect(application, power, toughness);

    // CR 608.2d: a pump compounded with a modal keyword grant --
    // "gets +1/+1 and gains your choice of deathtouch or lifelink" (Alchemist's
    // Gift) -- has a grant half that is an N-branch player choice (two or more
    // options, e.g. Golem Artisan's "flying, trample, or haste"), so it cannot
    // collapse into a single `ContinuousModification` the way a fixed "and gains
    // trample" does (which the guard above routes to `build_continuous_clause`'s
    // coalescing path). Route the choice through the same
    // `parse_keyword_choice` / `keyword_choice_branch` builders the
    // standalone modal grant uses (`build_keyword_choice_clause`), riding the
    // pump as a `ChooseOneOf` sub_ability keyed to the pumped creature
    // (`ParentTarget`). Non-modal remainders ("you gain 1 life") fall back to
    // the general effect-chain parse.
    let mut history = Vec::new();
    let sub_ability = if remainder.is_empty() {
        None
    } else if let Some((choice, choice_duration)) =
        build_keyword_choice_sub_ability(application, remainder, ctx, names_deferred)
    {
        duration = duration.or(choice_duration);
        Some(Box::new(choice))
    } else if let Some(sub) = build_restriction_remainder_sub_ability(application, remainder, ctx) {
        Some(Box::new(sub))
    } else {
        let lowered = super::parse_effect_chain_with_provenance(remainder, AbilityKind::Spell);
        history.extend(lowered.history.into_iter().map(|record| {
            crate::parser::oracle_ir::history_provenance::PendingHistory::nested(
                record,
                crate::parser::oracle_ir::history_provenance::InstructionStep::SubAbility,
            )
        }));
        Some(Box::new(lowered.value))
    };
    Some(ParsedEffectClause {
        history,
        damage_source_subject: None,
        head_text: Some(pump_part.to_string()),
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect,
        duration,
        sub_ability,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

/// CR 608.2d: build the modal keyword-grant half of a pump
/// compound ("gets +1/+1 AND gains your choice of X, Y, or Z") as a `ChooseOneOf`
/// sub_ability. Reuses the same `parse_keyword_choice` /
/// `keyword_choice_branch` builders as the standalone `build_keyword_choice_clause`,
/// keyed to the pumped creature via `static_affected_for_application`
/// (`ParentTarget` for a targeted application). Returns `None` for a non-modal
/// remainder so the caller falls back to the general effect-chain parse.
fn build_keyword_choice_sub_ability(
    application: &SubjectApplication,
    remainder: &str,
    ctx: &ParseContext,
    names_deferred: bool,
) -> Option<(AbilityDefinition, Option<Duration>)> {
    // The split remainder keeps its conjugated verb ("gains ..."):
    // `deconjugate_verb` in `build_continuous_clause` only normalizes the
    // compound's leading verb ("gets"), so the second clause arrives as
    // "gains your choice of ...". `parse_keyword_choice` anchors on the
    // bare "gain ..." form, so deconjugate the remainder here first.
    let normalized = deconjugate_verb(remainder);
    let (operation, keywords, inline) = parse_keyword_choice(&normalized)?;
    let outer = ctx.stated_clause_duration.clone();
    let duration = resolve_choice_grant_duration(inline, outer, names_deferred);
    let affected = static_affected_for_application(application);
    let choice_duration = duration.clone();
    let branches = keywords
        .into_iter()
        .map(|kw| keyword_choice_branch(kw, operation, affected.clone(), None, duration.clone()))
        .collect();
    Some((
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChooseOneOf {
                chooser: PlayerFilter::Controller,
                branches,
                kind: ChooseOneOfKind::Ordinary,
            },
        ),
        choice_duration,
    ))
}

/// CR 608.2c + CR 611.2c: build the restriction-predicate half of a pump
/// compound ("gets +1/+0 until end of turn AND can't be blocked this turn")
/// as a sub-ability bound to the pumped subject. Routes through the shared
/// `build_restriction_clause` authority (which fails closed with `None` on a
/// non-restriction remainder, sending the caller to the general chain parse)
/// instead of parsing the remainder subject-less — a subject-less
/// `GenericEffect` carries target None + affected None and installs nothing
/// at runtime (Distortion Strike, Invisible Woman).
///
/// The sub inherits the head's declared target (the Emergent Growth
/// `target: ParentTarget` precedent): a declared slot becomes the
/// inherited-target anaphor so no second slot is announced, while an
/// untargeted subject keeps its own binding (broadcast population, SelfRef).
/// Context-ref targets (TriggeringSource, …) decline — their chain bindings
/// are not settled here — and fall back to the general chain parse.
///
/// CR 611.2a duration recovery: the shell peels the sentence-final duration
/// before this split runs, so the remainder arrives window-less; the stated
/// duration is reapplied through the single chain-distribution authority
/// (`stamp_governed_chain_duration`), which yields to a window the remainder
/// stated itself.
fn build_restriction_remainder_sub_ability(
    application: &SubjectApplication,
    remainder: &str,
    ctx: &ParseContext,
) -> Option<AbilityDefinition> {
    if !matches!(application.target, None | Some(TargetFilter::Typed(_))) {
        return None;
    }
    let clause = build_restriction_clause(application.clone(), remainder)?;
    let (mut def, _) =
        super::ability_definition_from_clause(crate::types::ability::AbilityKind::Spell, clause);
    if let Effect::GenericEffect { target, .. } = def.effect.as_mut() {
        if target.is_some() {
            *target = Some(TargetFilter::ParentTarget);
        }
    }
    if let Some(stated) = ctx.stated_clause_duration.as_ref() {
        crate::parser::oracle_ir::ast::stamp_governed_chain_duration(&mut def, stated);
    }
    Some(def)
}

/// True when the full clause text names a parser that declines the grant and
/// leaves a fallback duration behind — the `perpetually` arms in
/// `oracle_effect/mod.rs` (Smogbelcher Chariot, Putrefying Rotboar, Putrid
/// Hexhag, Kami of Mourning) and the emblem parser (`gets an emblem with`,
/// declined: Garruk Apex Predator, Ob Nixilis Reignited, Rowan Kenrith, Will
/// Kenrith; mixed-held You Compleat Me and Tend to the Kiln). Quoted spans are
/// masked first (CR 113.1a, mirroring `strip_trailing_duration`) so a word
/// inside a granted ability's quotes cannot trip the flag.
/// FOLLOW-UP: make the dropping subject arms honest instead of flagging them.
fn clause_names_deferred_parser(clause: &str) -> bool {
    let masked = nom_primitives::mask_double_quoted_spans_preserving_len(clause);
    nom_primitives::scan_contains(&masked, "perpetual")
        || nom_primitives::scan_contains(&masked, "emblem")
}

/// CR 611.2a: true when a resolving clause sets characteristics: it removes all abilities,
/// replaces card types, sets base power or toughness, or grants every creature type. With no
/// stated duration such an effect lasts until the end of the game.
///
/// Keyword and rule-restriction grants are left out on purpose. Some of those clauses still
/// reach here with a printed window the parser dropped (Lockjaw, Slobbering Teleporter:
/// "can't be blocked this turn"), and the resolver's end-of-turn fallback is what ends them.
fn modifications_set_characteristics(modifications: &[ContinuousModification]) -> bool {
    modifications.iter().any(|m| {
        matches!(
            m,
            ContinuousModification::RemoveAllAbilities
                | ContinuousModification::SetCardTypes { .. }
                | ContinuousModification::AddAllCreatureTypes
                | ContinuousModification::SetPower { .. }
                | ContinuousModification::SetToughness { .. }
                | ContinuousModification::SetPowerDynamic { .. }
                | ContinuousModification::SetToughnessDynamic { .. }
        )
    })
}

/// CR 611.2a precedence for keyword/protection-choice grants: an inline
/// trailing duration wins, then the outer (leading/trailing) clause duration,
/// then — when the card states none — Permanent. The `names_deferred` flag
/// preserves the legacy end-of-turn stamp byte-identically for clauses naming
/// a declining parser (see `clause_names_deferred_parser`), whose fallback
/// duration must survive until that follow-up lands.
fn resolve_choice_grant_duration(
    inline: Option<Duration>,
    outer: Option<Duration>,
    names_deferred: bool,
) -> Option<Duration> {
    if let Some(duration) = inline.or(outer) {
        return Some(duration);
    }
    if names_deferred {
        return Some(Duration::UntilEndOfTurn);
    }
    Some(Duration::Permanent)
}

#[derive(Clone, Copy)]
enum KeywordChoiceOperation {
    Add,
    Remove,
}

/// CR 608.2d + CR 613.1f: parse a resolving choice between keyword
/// modifications. Both "gains your choice of ..." and "loses your choice of
/// ..." offer the choice as the effect resolves; the latter is a removal in
/// layer 6, not a read-back of a previously persisted choice.
fn parse_keyword_choice(
    predicate: &str,
) -> Option<(KeywordChoiceOperation, Vec<Keyword>, Option<Duration>)> {
    let lower = predicate.to_lowercase();

    // Shape 1: "gain/lose your choice of X, Y, or Z" — an explicit
    // keyword-modification menu of two OR MORE options. Reuse the nom-based
    // `split_choice_list_items` splitter (shared with the counter-choice and
    // "from among" paths) so an Oxford-comma N-ary list parses without manual
    // byte slicing.
    if let Ok((choice_text, operation)) = alt((
        value(
            KeywordChoiceOperation::Add,
            tag::<_, _, OracleError<'_>>("gain your choice of "),
        ),
        value(KeywordChoiceOperation::Remove, tag("lose your choice of ")),
    ))
    .parse(lower.as_str())
    {
        let (keyword_text, duration) = super::strip_trailing_duration(choice_text);
        let items = super::split_choice_list_items(keyword_text.trim())?;
        // `separated_list1` succeeds on a single item when there is no separator
        // at all; require ≥2 so a lone keyword is not mistaken for a "choice".
        if items.len() < 2 {
            return None;
        }
        let keywords: Vec<Keyword> = items
            .iter()
            .map(|item| parse_granted_keyword_fragment(item.trim()))
            .collect::<Option<Vec<Keyword>>>()?;
        // The inline duration is returned raw; the caller resolves the
        // inline → outer → Permanent precedence via
        // `resolve_choice_grant_duration`.
        return Some((operation, keywords, duration));
    }

    // Shape 2: "gain/have protection from X or from the color of your choice"
    // (Angelic Intervention, Apostle's Blessing, Giver of Runes, Jeweled Spirit,
    // Razor Barrier). The predicate arrives DECONJUGATED (gains→gain, has→have),
    // so anchor on the bare forms — never "gains"/"has".
    // CR 608.2d: a choice offered by a resolving ability is announced as the
    // effect is applied (choose one protection).
    // CR 702.16a: protection from [quality] (color, colorless, or card type).
    let (remainder, _) = alt((
        tag::<_, _, OracleError<'_>>("gain protection from "),
        tag("have protection from "),
    ))
    .parse(lower.as_str())
    .ok()?;
    let (quality_text, duration) = super::strip_trailing_duration(remainder);
    // GUARDRAIL: split on the literal " or from " (NOT " or "). Splitting on
    // " or " would leave the right half as "from the color of your choice",
    // which parse_protection_target's `from `-prefix arm routes to Quality —
    // silently killing the color choice. When there is no " or from " this is a
    // single protection grant, so return None and fall through to the existing
    // continuous-clause behavior.
    let (_, (left, right)) =
        nom_primitives::split_once_on(quality_text.trim(), " or from ").ok()?;
    // The halves are bare qualities (the "protection from " prefix is already
    // stripped), so map each with parse_protection_target — NOT
    // parse_granted_keyword_fragment, which expects the full "protection from …" form.
    let first = Keyword::Protection(crate::types::keywords::parse_protection_target(left.trim()));
    let second = Keyword::Protection(crate::types::keywords::parse_protection_target(
        right.trim(),
    ));
    // Raw inline duration; precedence resolved by the caller (see above).
    Some((KeywordChoiceOperation::Add, vec![first, second], duration))
}

fn keyword_choice_branch(
    keyword: Keyword,
    operation: KeywordChoiceOperation,
    affected: TargetFilter,
    target: Option<TargetFilter>,
    duration: Option<Duration>,
) -> AbilityDefinition {
    let description = match operation {
        KeywordChoiceOperation::Add => format!("gain {keyword}"),
        KeywordChoiceOperation::Remove => format!("lose {keyword}"),
    };
    let modification = match operation {
        KeywordChoiceOperation::Add => ContinuousModification::AddKeyword { keyword },
        KeywordChoiceOperation::Remove => ContinuousModification::RemoveKeyword { keyword },
    };
    let mut branch = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::continuous()
                .affected(affected)
                .modifications(vec![modification])
                .description(description.clone())],
            duration: duration.clone(),
            target,
            end_cost: None,
        },
    );
    branch.duration = duration;
    branch.description = Some(description);
    branch
}

fn build_keyword_choice_clause(
    application: &SubjectApplication,
    predicate: &str,
    ctx: &ParseContext,
    names_deferred: bool,
) -> Option<ParsedEffectClause> {
    let (operation, keywords, inline) = parse_keyword_choice(predicate)?;
    let outer = ctx.stated_clause_duration.clone();
    let duration = resolve_choice_grant_duration(inline, outer, names_deferred);
    let affected = static_affected_for_application(application);
    let branches = keywords
        .into_iter()
        .map(|kw| keyword_choice_branch(kw, operation, affected.clone(), None, duration.clone()))
        .collect();

    let choose_effect = Effect::ChooseOneOf {
        chooser: PlayerFilter::Controller,
        branches,
        kind: ChooseOneOfKind::Ordinary,
    };
    let (effect, sub_ability) = if let Some(target) = application.target.clone() {
        let choose = AbilityDefinition::new(AbilityKind::Spell, choose_effect);
        (Effect::TargetOnly { target }, Some(Box::new(choose)))
    } else {
        (choose_effect, None)
    };

    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect,
        duration: None,
        sub_ability,
        distribute: None,
        multi_target: application.multi_target.clone(),
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

/// One alternative of a disjunctive P/T-modification grant.
struct PtChoiceAlternative {
    /// The item exactly as printed ("+1/-1"), used verbatim as the branch label.
    phrase: String,
    power: PtValue,
    toughness: PtValue,
}

/// CR 608.2d + CR 613.4c: recognize a disjunctive P/T-modification grant —
/// "get[s] <P/T> or <P/T>" — and return its alternative Layer 7c modifications.
///
/// EIGHT cards print this shape (an X-AWARE corpus scan for `get[s] `, a
/// `[+-]?[0-9X]+/[+-]?[0-9X]+` token, an `or`, and a second such token). Seven
/// are Morphling-class shapeshifters whose two alternatives are exact inverse
/// literals: Brightling, Endling, Greater Morphling, Shorecrasher Elemental,
/// Multiform Wonder, Pemmin's Aura, Shaper Parasite. The eighth is Liliana of
/// the Dark Realms, whose alternatives are the VARIABLE pair "+X/+X or -X/-X"
/// under a "where X is the number of Swamps you control" binding — the earlier
/// digit-only scan could not see it, and the arm has to keep X bound (the
/// binding is applied downstream by `lower::apply_where_x_effect_expression`,
/// which walks into `ChooseOneOf` branches for exactly this reason).
///
/// Brightling's Oracle ruling states the timing outright — "you don't choose
/// whether Brightling gets +1/-1 or -1/+1 until that ability resolves" — which
/// is CR 608.2d: a choice offered by a resolving ability is announced while the
/// effect is applied, not when the ability is activated.
///
/// Reuses [`super::split_bare_disjunctive_choice_list_items`], the shared
/// counter-choice splitter, so the whole N-ary class is covered by one arm and
/// the "final top-level separator must be `or`" rule — what makes a list a
/// choice rather than a conjunction — is not restated here. Each item must then
/// be a complete [`super::lower::parse_pump_modifier_phrase`] with nothing left
/// over, so a list carrying extra prose (a "chosen at random" tail, a keyword
/// branch) declines and is reported honestly downstream instead of being
/// silently collapsed to its first alternative.
///
/// ROOT CAUSE, DELIBERATELY LEFT ALONE: `oracle_static::grammar::parse_pt_mod`
/// binds the nom remainder to `_`, so " or -1/+1" evaporates inside it and the
/// keyword-grant "gets " arm goes on to reassemble a clean, confident, WRONG
/// single `Effect::Pump`. Rejecting a non-empty remainder there would fix the
/// discard at its source, but `parse_pt_mod`'s other callers depend on the
/// remainder by design — `oracle_static::anthem`'s base-P/T path parses "3/4
/// ninja creature" and re-slices the tail itself — and the strict variant was
/// measured at 155 failing library tests. This arm intercepts the disjunction
/// upstream of that path instead.
///
/// STILL OPEN, MEASURED AND DECLINED: an ANCHORED list this arm does not claim
/// still collapses to its first alternative rather than reporting a gap. Probe:
/// "This creature gets +0/+0, +1/+0 or +2/+0 until end of turn chosen at random"
/// — the "chosen at random" tail makes every item fail `all_consuming`, this arm
/// declines (correctly: CR 608.2d's choice is a PLAYER's, and a random pick is
/// not), and the line then falls through to `parse_pt_mod`, which discards its
/// remainder and emits `Pump { Fixed(0), Fixed(0) }`. No corpus card prints that
/// shape today — Rainbow Knights, the only random P/T list, has no "get[s] "
/// anchor at all and stays honestly `Unimplemented`.
///
/// Closing it at the one call site that feeds this path
/// (`oracle_static::keyword_grant`'s "gets " arm, switched to
/// `grammar::parse_pt_mod_with_remainder` and declining on a non-empty
/// remainder) was MEASURED over the corpus and REJECTED: of the 5,652 cards
/// whose text contains a `get[s] <P/T>` token, 2,181 change — 763 gain an
/// `Unimplemented` and 1,418 change with NO new gap node, i.e. they silently
/// lose the P/T grant while their keyword conjuncts survive. Both halves are
/// worse than the hole. The casualties are the ordinary anthem and attached-grant
/// population, not an exotic tail: "Enchanted creature gets +1/+1." (A-Most
/// Wanted) becomes a gap on its trailing period alone, "Equipped creature gets
/// +0/+3 and has vigilance" (Accorder's Shield) and "Target creature gets +2/+2
/// and gains indestructible until end of turn" (Adamant Will) silently drop the
/// pump. The remainder that arm discards is load-bearing for those conjuncts,
/// which other scanners in the same function re-read; rejecting it there is not a
/// tightening but a different parse.
fn parse_pt_choice_grant(predicate: &str) -> Option<Vec<PtChoiceAlternative>> {
    let lower = predicate.to_lowercase();
    // The predicate normally arrives DECONJUGATED (gets -> get); accept the
    // printed form too, matching the `alt` the single-pump path already uses.
    let (rest, _) = alt((tag::<_, _, OracleError<'_>>("get "), tag("gets ")))
        .parse(lower.as_str())
        .ok()?;
    // NO duration strip here. The predicate reaching `build_continuous_clause`
    // has already had its trailing duration peeled by `clause_shell::peel_clause`
    // — a `strip_trailing_duration` call at this seam returned `None` for every
    // corpus card, measured with a sentinel value. The printed window is read
    // from `ParseContext::stated_clause_duration` by the caller instead.
    let items = super::split_bare_disjunctive_choice_list_items(rest.trim())?;
    let alternatives = items
        .iter()
        .map(|item| {
            let item = item.trim();
            let (_, (power, toughness)) = all_consuming(super::lower::parse_pump_modifier_phrase)
                .parse(item)
                .ok()?;
            Some(PtChoiceAlternative {
                phrase: item.to_string(),
                power,
                toughness,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    // The splitter already requires a final `or`, so fewer than two items cannot
    // occur; the guard keeps that invariant checkable at this seam.
    (alternatives.len() >= 2).then_some(alternatives)
}

/// CR 608.2d + CR 613.4c: lower a "gets <P/T> or <P/T>" grant onto
/// `Effect::ChooseOneOf` over one `Pump`/`PumpAll` branch per alternative.
///
/// Structural twin of [`build_keyword_choice_clause`]: the branch set is flat,
/// the chooser is the controller, and a DECLARED target is announced by an outer
/// `Effect::TargetOnly` whose `sub_ability` carries the choice, so the branch's
/// `ParentTarget` resolves to the announced object. CR 601.2c (reached for an
/// activated ability by CR 602.2b and for Shaper Parasite's triggered one by CR
/// 603.3d) puts the target choice at the moment the ability goes on the stack,
/// while CR 608.2d puts the modification choice at resolution — two choices at
/// two different times, which is exactly why the target cannot live inside the
/// branches. Mirrors `game::effects::choose_counter_adjustment`, which builds
/// the same flat `ChooseOneOf` for the sibling "choose one of two adjustments"
/// shape.
///
/// CR 611.2a — WHERE THE DURATION GOES. "A continuous effect generated by the
/// resolution of a spell or ability lasts as long as stated by the spell or
/// ability creating it"; the effect here is the one the CHOSEN BRANCH creates,
/// and `choose_one_of::resolve_branch` builds that branch through
/// `build_resolved_from_def`, which reads the duration off the branch and off
/// nothing else. So the printed window has to be ON the branch — the enclosing
/// clause's own `duration`, which `with_clause_duration` fills in after this
/// function returns, never reaches it. The window is not in `predicate` by then
/// either (`clause_shell::peel_clause` peeled it), so it is read from
/// `ParseContext::stated_clause_duration`, the channel that publishes the peeled
/// value to the body parse. `None` there means the clause printed no window and
/// the branch keeps `None`, which `pump::resolve` reads as until end of turn.
fn build_pt_choice_clause(
    application: &SubjectApplication,
    predicate: &str,
    ctx: &ParseContext,
) -> Option<ParsedEffectClause> {
    let alternatives = parse_pt_choice_grant(predicate)?;

    // Every branch pumps the SAME subject; only the modification differs. Routing
    // through `static_affected_for_application` + `build_pump_effect` — the pair
    // the single-modification path already uses — makes each branch byte-identical
    // to the effect this engine ships for the same subject WITHOUT the
    // disjunction. Measured across the three shapes the corpus prints:
    // `Pump { target: SelfRef }` for "This creature" (Brightling, Endling,
    // Greater Morphling, Shorecrasher Elemental, Multiform Wonder),
    // `PumpAll { Typed[Creature, EnchantedBy] }` for "Enchanted creature"
    // (Pemmin's Aura), and `Pump { target: ParentTarget }` for a declared target
    // (Shaper Parasite). Any other subject reaches the same builder, so no fourth
    // code path exists to drift.
    let branch_application = SubjectApplication {
        affected: static_affected_for_application(application),
        target: None,
        multi_target: None,
        inherits_parent: false,
        is_optional: false,
        player_anaphor: None,
    };

    let branches = alternatives
        .into_iter()
        .map(|alternative| {
            let mut branch = AbilityDefinition::new(
                AbilityKind::Spell,
                build_pump_effect(
                    &branch_application,
                    alternative.power,
                    alternative.toughness,
                ),
            );
            // CR 611.2a: the clause's PRINTED window, carried onto the branch
            // because the branch is the definition `build_resolved_from_def`
            // reads a duration from. See this function's doc.
            branch.duration = ctx.stated_clause_duration.clone();
            branch.description = Some(format!("gets {}", alternative.phrase));
            branch
        })
        .collect();

    let choose_effect = Effect::ChooseOneOf {
        chooser: PlayerFilter::Controller,
        branches,
        kind: ChooseOneOfKind::Ordinary,
    };
    let (effect, sub_ability) = if let Some(target) = application.target.clone() {
        let choose = AbilityDefinition::new(AbilityKind::Spell, choose_effect);
        (Effect::TargetOnly { target }, Some(Box::new(choose)))
    } else {
        (choose_effect, None)
    };

    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect,
        duration: None,
        sub_ability,
        distribute: None,
        multi_target: application.multi_target.clone(),
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

/// CR 205.1a + CR 612.1: True when the predicate states a type-set EXCLUSION
/// (`"… instead of a <card type>"`) that `parse_continuous_modifications` does
/// not perform.
///
/// CR 205.1a: "Some effects set an object's card type. In most such cases, the
/// new card type(s) replaces any existing card types." The continuous-modification
/// grammar emits `SetCardTypes` over only the types it RECOGNIZED in the
/// predicate, so an explicitly excluded type survives the animation. Flanking
/// Licid — "becomes a creature enchantment that reads \"Enchanted creature gains
/// flanking\" INSTEAD OF A CREATURE" — lowered to
/// `SetCardTypes{[Creature, Enchantment]}`, keeping the very type the clause
/// excludes. Its `that reads "…"` half is a CR 612.1 text-changing effect — "some
/// continuous effects change an object's text … such an effect is a
/// text-changing effect" — and the engine has no `ContinuousModification` for
/// one at all, so that half is unmodelled too. (CR 612.1 only DEFINES the
/// category; it is cited here for the classification, not for any claim about
/// what the replacement does.)
///
/// Consumed by exactly one caller: `build_continuous_clause` strips
/// `RemoveSourceAbility` from such a clause.
///
/// Keyed on the grammatical exclusion — the `instead of a[n]` qualifier plus a
/// `CoreType` word recognized by the shared animation type vocabulary — never on
/// any card's sentence. One corpus card reaches it today (Flanking Licid).
///
/// # Death condition
///
/// This helper and the strip it feeds must be DELETED with the gap they
/// proxy. `flanking_licid_type_exclusion_gap_tripwire`
/// (`oracle_effect/tests.rs`) asserts the GAP itself — that the lowering still
/// keeps the excluded type — so it FAILS the moment the
/// `becomes <type> … instead of a <type>` lowering lands. That failure is the
/// signal to remove both, and is why this guard cannot outlive its gap
/// silently.
fn predicate_states_unmodeled_type_exclusion(predicate: &str) -> bool {
    let lower = predicate.to_ascii_lowercase();
    nom_primitives::scan_at_word_boundaries(lower.as_str(), |input| {
        value(
            (),
            preceded(
                (tag("instead of a"), opt(tag("n")), tag(" ")),
                verify(
                    alt((take_till1(|c: char| !c.is_ascii_alphabetic()), rest)),
                    |word: &str| core_type_from_animation_word(word).is_some(),
                ),
            ),
        )
        .parse(input)
    })
    .is_some()
}

/// "<population> get|have|gain <G0> if it has <quality 0>, …" as a resolving effect
/// (Akroma, Vision of Ixidor): one definition per grant, its quality in the affected
/// filter.
///
/// CR 608.2h + CR 611.2c: each recipient's qualities are read once, as the ability
/// resolves, and the set of objects each definition affects is fixed then.
///
/// Declines a chosen target or a pronoun subject: those name one object, where the
/// quality is a condition on the ability rather than a population filter.
fn build_recipient_qualified_grant_clause(
    application: &SubjectApplication,
    predicate: &str,
) -> Option<ParsedEffectClause> {
    if application.target.is_some()
        || application.inherits_parent
        || !matches!(application.affected, TargetFilter::Typed(_))
    {
        return None;
    }
    let lower = predicate.to_lowercase();
    let (_, grants) = all_consuming(preceded(
        alt((
            tag::<_, _, OracleError<'_>>("get "),
            tag("have "),
            tag("gain "),
        )),
        terminated(parse_recipient_qualified_grants, opt(tag("."))),
    ))
    .parse(lower.trim())
    .ok()?;
    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::GenericEffect {
            static_abilities: recipient_qualified_definitions(
                &application.affected,
                grants,
                predicate,
            ),
            duration: None,
            target: None,
            end_cost: None,
        },
        duration: None,
        sub_ability: None,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

/// Continuous-clause builder. Unstated durations default to Permanent for
/// Suspend grants, "loses this ability" on the source itself (CR 113.10),
/// in-addition-to-types grants, Licid attachable subtypes, clauses that set
/// characteristics (`modifications_set_characteristics`), and grants made up of
/// quoted triggers and quoted statics another object gains (CR 611.2a).
fn build_continuous_clause(
    application: SubjectApplication,
    predicate: &str,
    ctx: &ParseContext,
    names_deferred: bool,
) -> Option<ParsedEffectClause> {
    let normalized = deconjugate_verb(predicate);

    // B15: Guard against "becomes" predicates routing through continuous clause parsing.
    // Creature-land animations ("becomes a 3/3 Dinosaur creature with trample") must
    // fall through to try_parse_subject_become_clause for correct animation handling.
    if alt((tag::<_, _, OracleError<'_>>("become "), tag("become\n")))
        .parse(normalized.as_str())
        .is_ok()
    {
        return None;
    }
    if tag::<_, _, OracleError<'_>>("create ")
        .parse(normalized.as_str())
        .is_ok()
    {
        return None;
    }

    if let Some(clause) = build_recipient_qualified_grant_clause(&application, &normalized) {
        return Some(clause);
    }

    // Try the full predicate first (simple pump with no compound).
    if let Some((power, toughness, duration)) =
        super::lower::parse_pump_clause_with_context(&normalized, ctx)
    {
        let effect = build_pump_effect(&application, power, toughness);
        return Some(ParsedEffectClause {
            history: Vec::new(),
            damage_source_subject: None,
            head_text: None,
            optional_targeting: false,
            unlowered_guard: None,
            linked_exile_return: None,
            effect,
            duration,
            sub_ability: None,
            distribute: None,
            multi_target: None,
            condition: None,
            optional: false,
            unless_pay: None,
            entry_onset: ContinuousEffectOnset::WhenFollowed,
        });
    }

    // CR 608.2c: "get +2/+1 and creatures you control gain haste" names a second subject;
    // each conjunct is built on its own.
    if let Some(split) = split_new_subject_conjunct(&normalized, ctx) {
        let compound =
            build_continuous_clause(application.clone(), &split.head, ctx, names_deferred)
                .and_then(|head| {
                    attach_new_subject_conjunct(head, &application, split, ctx, names_deferred)
                });
        if compound.is_some() {
            return compound;
        }
    }

    // Compound: "get +1/+1 until end of turn and you gain 1 life"
    // Split on " and " that follows a duration marker, producing a pump
    // with a chained sub_ability for the remainder.
    if let Some(clause) = try_split_pump_compound(&normalized, &application, ctx, names_deferred) {
        return Some(clause);
    }

    if let Some(clause) =
        build_keyword_choice_clause(&application, &normalized, ctx, names_deferred)
    {
        return Some(clause);
    }

    // CR 608.2d + CR 613.4c: "<subject> gets <P/T> or <P/T>" — two alternative
    // Layer 7c modifications, exactly one of which is chosen as the ability
    // resolves. The position is load-bearing: it sits after
    // `parse_pump_clause_with_context` (which declines because its `eof` leaves
    // the " or …" tail unconsumed) and after `build_keyword_choice_clause`, so
    // the arm can only see lines both already rejected. Without it the line falls
    // through to `parse_continuous_modifications` -> `extract_pump_modifiers`
    // below, where `parse_pt_mod`'s discarded nom remainder has already thrown the
    // second alternative away and a single, wrong `Effect::Pump` is emitted.
    if let Some(clause) = build_pt_choice_clause(&application, &normalized, ctx) {
        return Some(clause);
    }

    // Strip "where X is..." and "for each..." suffixes before extracting duration,
    // so "until end of turn" is found even when followed by these clauses.
    // The full normalized text is still passed to parse_continuous_modifications
    // which handles "where X is" and "for each" internally.
    let norm_lower = normalized.to_lowercase();
    let norm_tp = TextPair::new(&normalized, &norm_lower);
    let (without_where, _) = super::strip_trailing_where_x(norm_tp);
    let duration_source = strip_for_each_for_duration(without_where.original);
    let (_, duration) = super::strip_trailing_duration(duration_source);

    let (predicate_text, fallback_duration) = super::strip_trailing_duration(&normalized);
    let duration = duration.or(fallback_duration);

    if let Some(static_abilities) =
        build_defender_attack_continuous_compound(&application, predicate_text)
    {
        return Some(ParsedEffectClause {
            history: Vec::new(),
            damage_source_subject: None,
            head_text: None,
            optional_targeting: false,
            unlowered_guard: None,
            linked_exile_return: None,
            effect: Effect::GenericEffect {
                static_abilities,
                duration: duration.clone(),
                target: application.target,
                end_cost: None,
            },
            duration,
            sub_ability: None,
            distribute: None,
            multi_target: None,
            condition: None,
            optional: false,
            unless_pay: None,
            entry_onset: ContinuousEffectOnset::WhenFollowed,
        });
    }

    let mut modifications = parse_continuous_modifications(predicate_text);
    // A clause whose CR 205.1a type exclusion is not modelled gets no ability removal.
    if predicate_states_unmodeled_type_exclusion(predicate_text) {
        modifications.retain(|m| !matches!(m, ContinuousModification::RemoveSourceAbility { .. }));
    }
    if modifications.is_empty() {
        return None;
    }

    let affected = static_affected_for_application(&application);

    // CR 702.62b + CR 611.2a + CR 611.2c: A "gains suspend" grant onto an exiled
    // card has no turn-scoped expiry — a card stays suspended (exiled, has suspend,
    // has a time counter) until its last time counter is removed (CR 702.62b). CR
    // 611.2a: a continuous effect with no stated duration lasts until end of game.
    // Unlike an ordinary "gains <keyword>" combat trick (correctly UntilEndOfTurn
    // via the chain default in effect.rs), the suspend grant's lifetime is owned by
    // the suspend mechanic, so its parsed duration is Permanent. Keyed on the typed
    // Keyword::Suspend variant — never a string. Mirrors the build_become_clause
    // precedent (CR 611.2b default-permanent).
    let duration = if matches!(
        modifications.as_slice(),
        [ContinuousModification::AddKeyword {
            keyword: crate::types::keywords::Keyword::Suspend { .. },
        }]
    ) {
        Some(Duration::Permanent)
    } else {
        duration
    };

    // CR 113.10 + CR 611.2a: "<object> loses this ability" states no duration,
    // and a continuous effect with no stated duration lasts until the end of
    // the game. Left at `None` it would flip to `UntilEndOfTurn` in
    // `effect.rs::resolve` and the removed ability would come back at cleanup —
    // Great Fang Chroniclers' activated ability would be reusable next turn,
    // and a Licid would regain the ability it is printed to lose while still an
    // Aura. Only fires when NO duration was parsed, so an explicit turn-scoped
    // loss would keep its stated duration. Mirrors the Suspend precedent above
    // and the `build_become_clause` (CR 611.2a) default-permanent rule rather
    // than flipping the global `effect.rs` fallback.
    //
    // Gated on the affected set being the SOURCE ITSELF, exactly like the
    // animate-then-attach rule below: `RemoveSourceAbility`'s index is the
    // source's printed slot (CR 602.1), so `layers.rs` refuses to apply it to
    // any other object. A clause that names some other affected set
    // ("enchanted creature loses this ability") therefore removes nothing, and
    // promoting the rest of its grant to `Permanent` on the strength of a
    // removal that never happens would be wrong. No corpus card has that shape.
    let duration = if duration.is_none()
        && matches!(
            static_affected_for_application(&application),
            TargetFilter::SelfRef
        )
        && modifications
            .iter()
            .any(|m| matches!(m, ContinuousModification::RemoveSourceAbility { .. }))
    {
        Some(Duration::Permanent)
    } else {
        duration
    };

    // CR 205.1b + CR 611.2a: an additive type grant — "becomes a <type> in
    // addition to its other [creature] types" (Sensei Golden-Tail's training
    // grant: "gains bushido 1 and becomes a Samurai in addition to its other
    // creature types") — states no duration and therefore lasts until end of
    // game: the granted type/keyword is added for as long as the affected object
    // exists. Without this the unstated `None` duration flips to UntilEndOfTurn in
    // `effect.rs::resolve` and the grant is swept by `prune_end_of_turn_effects`,
    // so it wrongly "wears off" after the turn. Only fires when NO duration was
    // parsed, so an explicit "... in addition to its other types until end of
    // turn" keeps its stated turn-scoped duration. Mirrors the Suspend and
    // `build_become_clause` (CR 611.2b) default-permanent precedents.
    let duration = if duration.is_none() && has_in_addition_to_other_types(predicate_text) {
        Some(Duration::Permanent)
    } else {
        duration
    };

    // CR 611.2a + CR 301.5 + CR 303.4: an animate-then-attach grant — the source
    // itself "becomes an Aura enchantment with enchant creature" (all 12 Licids)
    // or an Equipment — states no duration, and CR 611.2a says a continuous
    // effect with no stated duration lasts until the end of the game. Left at
    // `None` it would flip to `UntilEndOfTurn` in `effect.rs::resolve`, and at
    // cleanup the source would stop being an Aura while STAYING attached. That
    // is now cleaned up by `sba::check_illegal_attachment_unattach` (CR 704.5p
    // sentence 1: a reverted Licid is a Creature, so it unattaches), but the
    // permanent duration is still the CR 611.2a-correct model — the SBA is a
    // safety net for an illegal state, not a licence to create one. The source's
    // "Enchanted creature can't attack" static keys purely on `attached_to`, so
    // relying on the wrong duration would also leave a one-SBA-check window in
    // which the victim is locked down. Gated on the affected set
    // being the source itself, so an Aura that grants the Aura/Equipment subtype
    // to some OTHER permanent keeps its parsed/default duration. Mirrors the
    // Suspend and "in addition to its other types" default-permanent precedents
    // above rather than flipping the global `effect.rs` fallback, which is
    // deliberately overloaded at that seam.
    let duration = if duration.is_none()
        && matches!(
            static_affected_for_application(&application),
            TargetFilter::SelfRef
        )
        && super::modifications_grant_attachable_subtype(&modifications)
    {
        Some(Duration::Permanent)
    } else {
        duration
    };

    // CR 611.2a: a pure quoted-trigger grant stating no duration ("it gains
    // 'When this creature enters, ...'" — Bloodrage Alpha's boon body) lasts
    // until end of game. Mirrors the GrantReplacement promotion's mixed-def
    // line in `effect.rs`: any other modification keeps the parsed
    // duration. The `stated_clause_duration` guard keeps single-clause leading
    // durations load-bearing — they still overwrite via `with_clause_duration`,
    // whose `Some(Permanent)` sentinel treatment is documented in `ast.rs` —
    // and the flag preserves the emblem/perpetual-fallback shapes
    // byte-identically until their follow-up lands.
    //
    // A clause that sets characteristics (Oko, Thief of Crowns) is permanent as a
    // whole, under the same guards: its conjuncts share one sentence and one
    // (absent) duration.
    //
    // CR 611.2a covers a quoted static another object gains too (Jon Irenicus). "It has ..."
    // on a created token is the token's own text (CR 111.3), so only "gain" qualifies.
    // A self-grant keeps its unset duration: the Saga pass reads it
    // (`oracle_saga.rs::promote_duration_free_grants`).
    let is_gained_by_another = !matches!(affected, TargetFilter::SelfRef)
        && tag::<_, _, OracleError<'_>>("gain ")
            .parse(normalized.as_str())
            .is_ok();
    let duration = if duration.is_none()
        && ctx.stated_clause_duration.is_none()
        && !names_deferred
        && (modifications_set_characteristics(&modifications)
            || (!modifications.is_empty()
                && modifications.iter().all(|m| {
                    matches!(m, ContinuousModification::GrantTrigger { .. })
                        || (is_gained_by_another
                            && matches!(m, ContinuousModification::GrantStaticAbility { .. }))
                }))) {
        Some(Duration::Permanent)
    } else {
        duration
    };

    if let Some((power, toughness)) = extract_pump_modifiers(&modifications) {
        let effect = build_pump_effect(&application, power, toughness);
        return Some(ParsedEffectClause {
            history: Vec::new(),
            damage_source_subject: None,
            head_text: None,
            optional_targeting: false,
            unlowered_guard: None,
            linked_exile_return: None,
            effect,
            duration,
            sub_ability: None,
            distribute: None,
            multi_target: None,
            condition: None,
            optional: false,
            unless_pay: None,
            entry_onset: ContinuousEffectOnset::WhenFollowed,
        });
    }

    let static_abilities =
        if nom_primitives::scan_contains(&predicate_text.to_lowercase(), "if able") {
            let synthetic_line = format!("Creatures {}.", predicate_text.trim_end_matches('.'));
            let mut split_defs = parse_static_line_multi(&synthetic_line);
            if split_defs.len() > 1 {
                for def in &mut split_defs {
                    def.affected = Some(affected.clone());
                    def.description = Some(predicate_text.to_string());
                }
                split_defs
            } else {
                vec![StaticDefinition::continuous()
                    .affected(affected)
                    .modifications(modifications)
                    .description(predicate_text.to_string())]
            }
        } else {
            vec![StaticDefinition::continuous()
                .affected(affected)
                .modifications(modifications)
                .description(predicate_text.to_string())]
        };

    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::GenericEffect {
            static_abilities,
            duration: duration.clone(),
            target: application.target,
            end_cost: None,
        },
        duration,
        sub_ability: None,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

/// CR 702.62a + CR 702.62b + CR 611.2a + CR 608.2c: Recognize the plural,
/// set-referencing "cards exiled this way gain <kw>" continuous keyword grant.
/// This is the plural / relative-clause sibling of the singular "If it doesn't
/// have suspend, it gains suspend" grant (Jhoira of the Ghitu, The Tenth
/// Doctor): the subject "cards exiled this way" is a back-reference (CR 608.2c
/// "this way") to the chain's tracked set, which the `GenericEffect` resolver
/// broadcasts the grant to via `ParentTarget`.
///
/// Parameterized on the keyword (never Suspend-hardcoded) so it covers the whole
/// "cards exiled this way gain <kw>" class (only the "exiled this way" head is
/// matched today — no "affected this way" arm). The produced clause is
/// byte-for-byte the Jhoira/Tenth suspend-grant shape.
///
/// The optional "that don't have <kw>" restrictive clause (CR 702.62a) is
/// recognised by the parser but results in a strict-failure (`None`), because it
/// is a PER-MEMBER predicate over a whole tracked set and no existing condition
/// variant expresses that. The SINGULAR anaphor ("if it doesn't have <kw>") is
/// covered — it lowers to `AbilityCondition::TargetMatchesFilter` with
/// `FilterProp::WithoutKeywordKind`, re-anchored to
/// `CostPaidObjectMatchesFilter` by clause context (see
/// `rewrite_keyword_anaphor_for_cost_paid_parent`) — but both of those test ONE
/// subject: the ability's first object target, or the single cost-paid snapshot.
/// `AbilityCondition::ZoneChangedThisWay` covers the set, yet only as an
/// EXISTENTIAL ("some card exiled this way matches"), which answers a different
/// question than "exclude each member that already has the keyword".
///
/// Attaching any of the three therefore produces an unconditional overgrant for
/// the plural form — already-<kw> cards would still receive a redundant grant,
/// clobbering their printed parameters. Until a per-member predicate over a
/// tracked set exists, "cards exiled this way that don't have <kw> gain <kw>"
/// stays a documented strict-failure deferred to `Unimplemented`.
///
/// Returns `None` (strict-failure to `Unimplemented`) when the restrictive
/// clause is present or when the predicate is not a recognised "gain <kw>"
/// keyword grant.
pub(super) fn try_parse_exiled_this_way_keyword_grant(
    text: &str,
    ctx: &ParseContext,
) -> Option<ParsedEffectClause> {
    let lower = text.to_lowercase();
    // Strip the set-referencing subject head ("cards exiled this way") — a
    // back-reference (CR 608.2c) to the chain's exiled-card tracked set.
    let (_, after_head) = nom_on_lower(text, &lower, |i| {
        value(
            (),
            alt((
                tag("the cards exiled this way"),
                tag("a card exiled this way"),
                tag("cards exiled this way"),
            )),
        )
        .parse(i)
    })?;

    // Detect the restrictive "that don't have <kw>" clause (CR 702.62a).
    // When present, strict-fail: a PER-MEMBER predicate over the exiled tracked
    // set is not yet expressible. The singular anaphor's two lowerings each test
    // one subject and `ZoneChangedThisWay` is a set existential, so attaching any
    // of them here would silently overgrant — see the fn doc for the full
    // explanation.
    let after_head_lower = after_head.to_lowercase();
    let has_restrictive = nom_on_lower(after_head, &after_head_lower, |i| {
        let (i, _) = tag(" that do").parse(i)?;
        let (i, _) = opt(tag("es")).parse(i)?;
        let (i, _) = alt((tag("n't"), tag(" not"))).parse(i)?;
        let (i, _) = tag(" have ").parse(i)?;
        let (i, _) = take_until(" gain").parse(i)?;
        Ok((i, ()))
    });
    if has_restrictive.is_some() {
        return None;
    }

    // The predicate must be a "gain <kw>" continuous keyword grant; reuse the
    // shared `build_continuous_clause` machinery (which applies the keyword-driven
    // `Suspend → Permanent` duration rule per CR 611.2a). `target.is_some()` maps
    // `affected` to the runtime-bound `ParentTarget` back-reference.
    let application = SubjectApplication {
        affected: TargetFilter::ParentTarget,
        target: Some(TargetFilter::ParentTarget),
        multi_target: None,
        inherits_parent: false,
        is_optional: false,
        player_anaphor: None,
    };
    build_continuous_clause(
        application,
        after_head.trim(),
        ctx,
        clause_names_deferred_parser(text),
    )
}

/// Strip "for each [clause]" suffix from text so that duration extraction can find
/// "until end of turn" that precedes it. Returns the text up to "for each" (or the
/// original text if "for each" is not present). Only used for duration extraction —
/// the full text is still passed to `parse_continuous_modifications` which handles
/// "for each" clauses internally.
fn strip_for_each_for_duration(text: &str) -> &str {
    let lower = text.to_lowercase();
    // Find " for each " — must have space before to avoid matching "before each"
    if let Some(pos) = lower.find(" for each ") {
        text[..pos].trim()
    } else {
        text
    }
}

/// CR 611.2b + CR 707.9: Strip a duration phrase that appears immediately
/// before a `, except` clause (Sarkhan, Soul Aflame:
/// `"a copy of it until end of turn, except its name is ~ ..."`).
///
/// `strip_trailing_duration` only matches end-of-string durations; this helper
/// fills the gap for the BecomeCopy class where the except clause shifts the
/// duration away from the suffix. Returns `(rebuilt_text_without_duration,
/// Some(d))` (head + ", except <body>") when a recognised duration is found
/// between an object phrase and ", except"; otherwise returns
/// `(text.to_string(), None)` so callers can fall back to the prior duration.
fn strip_pre_except_duration(text: &str) -> (String, Option<Duration>) {
    use nom::combinator::eof;
    let lower = text.to_lowercase();
    // Locate the `, except` boundary via the canonical nom-built primitive.
    // Returns `(head_lower, ", except<...>")` with `head_lower` containing
    // everything before the boundary. When no boundary exists the text has
    // no except clause and there's nothing to do.
    let Ok((_, (head_lower, _))) = nom_primitives::split_once_on(&lower, ", except") else {
        return (text.to_string(), None);
    };
    let except_pos = head_lower.len();
    // Each duration phrase is a leaf-level `tag` on the lowercase suffix.
    // The duration "ends at" the comma exactly when the tag, followed by
    // `eof`, consumes the head text from some byte offset. Scan forward at
    // word boundaries inside `head_lower` and try the tag-then-eof
    // combinator at each — the first match wins.
    let duration_alt = |i| -> nom::IResult<&str, Duration, OracleError<'_>> {
        alt((
            value(Duration::UntilEndOfTurn, tag(" until end of turn")),
            value(Duration::UntilEndOfTurn, tag(" this turn")),
            // CR 514.2: "until the end of your next turn" persists through
            // that turn's cleanup step.
            value(
                Duration::UntilEndOfNextTurnOf {
                    player: PlayerScope::Controller,
                },
                tag(" until the end of your next turn"),
            ),
            value(
                Duration::UntilNextTurnOf {
                    player: PlayerScope::Controller,
                },
                tag(" until your next turn"),
            ),
            // CR 514.2: third-person next-turn duration in granted-effect
            // clauses follows the same controller/grantee binding.
            value(
                Duration::UntilEndOfNextTurnOf {
                    player: PlayerScope::Controller,
                },
                tag(" until the end of their next turn"),
            ),
            value(
                Duration::UntilNextTurnOf {
                    player: PlayerScope::Controller,
                },
                tag(" until their next turn"),
            ),
        ))
        .parse(i)
    };
    for (idx, byte) in head_lower.bytes().enumerate() {
        if byte != b' ' {
            continue;
        }
        if let Ok((rest, duration)) = duration_alt(&head_lower[idx..]) {
            if eof::<_, OracleError<'_>>(rest).is_ok() {
                let head = text[..idx].trim_end();
                let tail = &text[except_pos..];
                return (format!("{head}{tail}"), Some(duration));
            }
        }
    }
    (text.to_string(), None)
}

/// CR 305.7 + CR 305.6 + CR 205.1b (Layer 4): Lower a "become[s] [a[n]] `<basic
/// land type>`" predicate to its land-subtype modification(s). Non-additive
/// replaces the object's land subtypes (`SetBasicLandType`, CR 305.7 — the land
/// gains only the named type's intrinsic mana ability); the "in addition to
/// {their|its} other types" form retains existing land types and adds the subtype
/// (`AddSubtype`, CR 205.1b). Composed along its axes — optional article, the
/// basic-land-type word (singular or plural via `parse_basic_land_type_plural`),
/// and the optional additive marker. Declines any predicate that does not name
/// exactly a basic land type (optionally with the additive marker), so non-land
/// becomes fall through to `parse_animation_spec`.
fn try_parse_become_basic_land_type_modifications(
    become_text: &str,
) -> Option<Vec<ContinuousModification>> {
    type VE<'a> = OracleError<'a>;
    let lower = become_text
        .trim()
        .trim_end_matches('.')
        .trim()
        .to_lowercase();
    let (rest, _) = opt(alt((tag::<_, _, VE>("a "), tag::<_, _, VE>("an "))))
        .parse(lower.as_str())
        .ok()?;
    // Extract the candidate basic-land word with a nom combinator (not manual
    // scanning), then classify it via the shared `parse_basic_land_type_plural`.
    let (after, word) = nom::character::complete::alpha1::<_, VE>(rest).ok()?;
    let land_type = crate::parser::oracle_static::parse_basic_land_type_plural(word)?;
    let after = after.trim();
    // CR 205.1b: only a bare type word (replacement) or the "in addition to their/
    // its other types" additive marker may follow; anything else is a mixed
    // predicate that must fall through to the animation parser.
    let additive = if after.is_empty() {
        false
    } else if nom_primitives::scan_contains(after, "in addition to") {
        true
    } else {
        return None;
    };
    Some(if additive {
        vec![ContinuousModification::AddSubtype {
            subtype: land_type.as_subtype_str().to_string(),
        }]
    } else {
        vec![ContinuousModification::SetBasicLandType { land_type }]
    })
}

/// CR 726.1 + CR 109.5: map the parsed subject of "`<subject>` become[s] the
/// monarch" onto [`Effect::BecomeMonarch`]'s `target` axis.
///
/// - a TARGETED PLAYER subject keeps its own parsed filter (CR 115.1) — that is
///   what makes `collect_target_slots` declare a target slot whose legality is
///   the printed restriction, so "target OPPONENT becomes the monarch" cannot be
///   answered with the controller's own seat
/// - an untargeted subject is [`TargetFilter::Controller`], CR 109.5's "you".
///   Deliberately permissive: this is the pre-axis behaviour for every
///   already-shipping "you become the monarch" card, so a stricter
///   `affected == Controller` test would regress them for no gain. `Controller`
///   is a context ref, so it surfaces no target slot.
/// - a targeted NON-player subject has no reading at all under CR 726.3 (only a
///   player can hold the designation), so it declines and the caller emits an
///   honest gap
fn monarch_subject_target(application: &SubjectApplication) -> Option<TargetFilter> {
    match &application.target {
        Some(filter) => filter.is_player_scope().then(|| filter.clone()),
        None => Some(TargetFilter::Controller),
    }
}

fn build_become_clause(
    application: SubjectApplication,
    predicate: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    let normalized = deconjugate_verb(predicate);
    let (predicate, stated_duration) = super::strip_trailing_duration(&normalized);
    // CR 726.1: "become the monarch" sets the monarch designation, not an animation.
    let predicate_lower = predicate.to_lowercase();
    let (become_rest, _) = tag::<_, _, OracleError<'_>>("become ")
        .parse(predicate_lower.as_str())
        .ok()?;
    let consumed = predicate_lower.len() - become_rest.len();
    let become_text = predicate[consumed..].trim();
    if become_text.eq_ignore_ascii_case("the monarch") {
        // CR 726.1 + CR 109.5: the designation's SUBJECT is the parsed subject
        // phrase, not the ability's controller. Dropping it made every
        // "target opponent becomes the monarch" card (M'Baku, Jabari Chieftain;
        // Garland, Royal Kidnapper; Jared Carthalion, True Heir) crown its own
        // controller — the exact player the clause was written to deny.
        return Some(match monarch_subject_target(&application) {
            Some(target) => super::parsed_clause(Effect::BecomeMonarch { target }),
            // A subject the axis cannot express must stay a visible gap rather
            // than silently default to the controller.
            None => super::parsed_clause(Effect::unimplemented(
                "become_monarch_subject",
                predicate.trim(),
            )),
        });
    }
    // CR 611.2a: a continuous effect with no stated duration lasts until the end
    // of the game, so an undurated "becomes" is permanent. (611.2b governs "for
    // as long as …" windows, which is a different clause of the same rule and
    // is what the attachment rewrite in `oracle_ir::ast` keys off.)
    let duration = stated_duration.clone().or(Some(Duration::Permanent));

    // CR 119.5: "life total becomes N" — set life total to a specific number.
    // Must intercept before parse_animation_spec which tokenizes each word as a subtype.
    if let Some(clause) = try_parse_set_life_total(become_text, &application, ctx) {
        return Some(clause);
    }

    // CR 732.1: "it becomes night" / "it becomes day" — set game day/night designation.
    // Must intercept before parse_animation_spec which produces AddSubtype("Night"/"Day").
    if let Some(clause) = try_parse_set_day_night(become_text) {
        return Some(clause);
    }

    // CR 205.3 / CR 305.7: "become the [type] of your choice" — player chooses a subtype.
    // Must intercept before parse_animation_spec which rejects "of your choice" patterns.
    if let Some(clause) = try_parse_become_choice(become_text, &application, stated_duration, ctx) {
        return Some(clause);
    }

    // CR 105.2 + CR 105.3 + CR 613.1e (Layer 5): "becomes all colors" (Tam,
    // Mindful First-Year) and "becomes the chosen color" (Puca's Eye) set the
    // affected object's color. "All colors" maps to the full WUBRG set
    // (CR 105.2: a multicolored object can be each of the five colors); "the
    // chosen color" reads the source's `ChosenAttribute::Color` chosen upstream
    // (preceding `Effect::Choose { ChoiceType::Color }`) via `AddChosenColor`.
    // Both are non-additive (CR 105.3: a new color replaces all previous
    // colors) — the additive "in addition to its other colors" form is handled
    // by the animation path below. Must intercept before `parse_animation_spec`,
    // which bails on " all colors" and would mis-tokenize "chosen"/"color" as a
    // subtype.
    if let Some(modification) = try_parse_become_color_modification(become_text) {
        let affected = static_affected_for_application(&application);
        let effect = Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::continuous()
                .affected(affected)
                .modifications(vec![modification])
                .description(become_text.to_string())],
            duration: duration.clone(),
            target: application.target.clone(),
            end_cost: None,
        };
        return Some(ParsedEffectClause {
            history: Vec::new(),
            damage_source_subject: None,
            head_text: None,
            optional_targeting: false,
            unlowered_guard: None,
            linked_exile_return: None,
            effect,
            duration,
            sub_ability: None,
            distribute: None,
            multi_target: None,
            condition: None,
            optional: false,
            unless_pay: None,
            entry_onset: ContinuousEffectOnset::WhenFollowed,
        });
    }

    // CR 305.7 + CR 305.6 + CR 205.1b (Layer 4): "become[s] [a] <basic land type>"
    // (Nightcreep's "all lands become Swamps") is a LAND-subtype change, not a
    // creature subtype. `parse_animation_spec` below mis-tokenizes the basic-land
    // word — notably the plural "Swamps" — as a creature subtype (`AddSubtype` +
    // `RemoveAllSubtypes{Creature}`), so the land never gains the type's intrinsic
    // mana ability. Intercept it here and emit the correct land-type modification.
    if let Some(modifications) = try_parse_become_basic_land_type_modifications(become_text) {
        let affected = static_affected_for_application(&application);
        let effect = Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::continuous()
                .affected(affected)
                .modifications(modifications)
                .description(become_text.to_string())],
            duration: duration.clone(),
            target: application.target.clone(),
            end_cost: None,
        };
        return Some(ParsedEffectClause {
            history: Vec::new(),
            damage_source_subject: None,
            head_text: None,
            optional_targeting: false,
            unlowered_guard: None,
            linked_exile_return: None,
            effect,
            duration,
            sub_ability: None,
            distribute: None,
            multi_target: None,
            condition: None,
            optional: false,
            unless_pay: None,
            entry_onset: ContinuousEffectOnset::WhenFollowed,
        });
    }

    // CR 608.2c + CR 608.2d: "becomes that type" consumes a choice made by an
    // earlier instruction in this effect chain. CR 205.3e: the producer's
    // domain, not the recipient's card type, determines which subtype is chosen.
    // Emit only the application; the existing transient-effect snapshot binds
    // this resolution's choice even when the source was sacrificed as a cost.
    // Intercept before animation parsing can mistake "that type" for subtypes.
    let become_lower = become_text.trim().to_lowercase();
    if all_consuming(tag::<_, _, OracleError<'_>>("that type"))
        .parse(become_lower.as_str())
        .is_ok()
    {
        let modifications = match ctx.pending_choice_type.as_ref() {
            // CR 305.7 + CR 305.6: setting a basic land type replaces land
            // subtypes and rules-text abilities, then supplies intrinsic mana.
            Some(crate::types::ability::ChoiceType::BasicLandType) => {
                vec![ContinuousModification::SetChosenBasicLandType]
            }
            // CR 205.1a: a bare subtype change replaces its own subtype set.
            Some(crate::types::ability::ChoiceType::CreatureType { .. }) => vec![
                ContinuousModification::RemoveAllSubtypes {
                    set: crate::types::card_type::SubtypeSet::Creature,
                },
                ContinuousModification::AddChosenSubtype {
                    kind: ChosenSubtypeKind::CreatureType,
                },
            ],
            _ => {
                return Some(super::parsed_clause(Effect::unimplemented(
                    "chosen_subtype_context",
                    predicate.trim(),
                )));
            }
        };
        let affected = static_affected_for_application(&application);
        let effect = Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::continuous()
                .affected(affected)
                .modifications(modifications)
                .description(become_text.to_string())],
            duration: duration.clone(),
            target: application.target.clone(),
            end_cost: None,
        };
        return Some(ParsedEffectClause {
            history: Vec::new(),
            damage_source_subject: None,
            head_text: None,
            optional_targeting: false,
            unlowered_guard: None,
            linked_exile_return: None,
            effect,
            duration,
            sub_ability: None,
            distribute: None,
            multi_target: None,
            condition: None,
            optional: false,
            unless_pay: None,
            entry_onset: ContinuousEffectOnset::WhenFollowed,
        });
    }

    // CR 723.3a + CR 723.3b: Prepare — "becomes prepared" / "becomes
    // unprepared" gives or removes the prepared designation. Must
    // intercept before parse_animation_spec which would try to classify
    // "prepared" / "unprepared" as a subtype. `all_consuming` enforces that
    // the matched tag covers the full `become_text` trailer; longer-match
    // alternative is listed first so "unprepared" doesn't get shadowed by
    // "prepared".
    #[derive(Clone, Copy)]
    enum PreparedKind {
        Prepared,
        Unprepared,
    }
    if let Ok((_, kind)) = all_consuming(alt((
        value(
            PreparedKind::Unprepared,
            tag::<_, _, OracleError<'_>>("unprepared"),
        ),
        value(PreparedKind::Prepared, tag("prepared")),
    )))
    .parse(become_lower.as_str())
    {
        // CR 723.3a + CR 723.3b: Resolve the prepare/unprepare target and its
        // scope from the subject (`prepared_designation_subject`). Like
        // `BecomeSaddled` below, a declared target keeps its typed filter as
        // the selection slot; an anaphor, self reference, or untargeted
        // population keeps its own filter, and only an untargeted enumerable
        // population ("each creature you control" — Codie, Ravenous Codex) is
        // `All`.
        let (target, scope) = prepared_designation_subject(&application);
        let effect = match kind {
            PreparedKind::Prepared => Effect::BecomePrepared { target, scope },
            PreparedKind::Unprepared => Effect::BecomeUnprepared { target, scope },
        };
        return Some(super::parsed_clause(effect));
    }

    // CR 702.171b: "becomes saddled" toggles the saddled designation on the
    // target permanent. Must intercept before parse_animation_spec which would
    // mis-classify "saddled" as a subtype. The designation always clears at end
    // of turn / when the permanent leaves the battlefield (handled by the
    // engine's cleanup pass), so the trailing "until end of turn" duration that
    // `strip_trailing_duration` already peeled is not re-attached — the effect
    // carries no duration. Unlike a `GenericEffect` animation (whose typed
    // selection filter lives on the effect's `target` field and whose static's
    // `affected` is `ParentTarget`), `BecomeSaddled` is a single targeted effect
    // whose `target` IS the selection slot: a "Target Mount you control"
    // subject (Guidelight Matrix) carries its real `Typed(Mount, You)` filter so
    // `build_target_slots` surfaces a target slot; an anaphoric subject ("it
    // becomes saddled" — Kolodin's Mount-enters trigger lowers "it" to a
    // `TriggeringSource` context ref) carries `affected`, which the resolver
    // resolves from event context.
    if all_consuming(tag::<_, _, OracleError<'_>>("saddled"))
        .parse(become_lower.as_str())
        .is_ok()
    {
        let target = application
            .target
            .clone()
            .unwrap_or_else(|| application.affected.clone());
        return Some(super::parsed_clause(Effect::BecomeSaddled { target }));
    }

    // CR 509.1h: "becomes blocked" makes the target attacking creature a blocked
    // creature with no blockers assigned (Dazzling Beauty: "Target unblocked
    // attacking creature becomes blocked."). Mirrors the saddled idiom: a real
    // "Target ... creature" subject carries its `Typed` filter as the target slot;
    // an anaphoric subject falls back to `affected`.
    if all_consuming(tag::<_, _, OracleError<'_>>("blocked"))
        .parse(become_lower.as_str())
        .is_ok()
    {
        let target = application
            .target
            .clone()
            .unwrap_or_else(|| application.affected.clone());
        return Some(super::parsed_clause(Effect::BecomeBlocked { target }));
    }

    // CR 707.2 / CR 613.1a: "become a copy of [target]" — copy copiable characteristics.
    // Must intercept before parse_animation_spec which rejects "copy of" patterns.
    //
    // Mirrors `parse_clone_replacement` in `oracle_replacement.rs` but for the
    // triggered / spell-effect form. Both paths produce `Effect::BecomeCopy`
    // with the same `additional_modifications` shape; the only grammatical
    // difference is the trigger frame ("Irma becomes a copy of …") vs the
    // replacement frame ("you may have ~ enter as a copy of …"). The shared
    // `, except <body>` clause parser (CR 707.9) lives in the
    // `become_copy_except` module so the trigger and replacement paths
    // contribute to the same building block.
    if let Ok((after_copy, _)) =
        tag::<_, _, OracleError<'_>>("a copy of ").parse(become_lower.as_str())
    {
        // CR 611.2b + CR 707.9: Sarkhan-class triggers carry a mid-sentence
        // duration directly before the optional ", except <body>" clause
        // ("become a copy of it **until end of turn**, except its name is ~ ...").
        // `strip_trailing_duration` at the start of `build_become_clause`
        // only strips end-of-string durations; here we extract the duration
        // from the position just before `, except`. Any duration found
        // overrides the default `Permanent` so the copy effect expires
        // correctly. Falls through to (text.to_string(), None) when no
        // mid-sentence duration is present (Irma class).
        let (after_copy_owned, mid_sentence_duration) = strip_pre_except_duration(after_copy);
        let duration = mid_sentence_duration.map(Some).unwrap_or(duration);

        // `parse_target` lower-cases internally; pass it the lowercase tail so
        // its returned remainder is also lowercase (we'll feed that to
        // `parse_except_clause` whose tags are lowercase).
        let (target, remainder) =
            ctx.with_player_antecedents(|scoped| parse_target_with_ctx(&after_copy_owned, scoped));
        // CR 707.9: optional `, except <body> [and <body>]*`. The card name
        // for any SetName override comes from the parse context (set by
        // `parse_oracle_text`). When `ctx.card_name` is `None` or empty
        // (e.g. a test calling the chain parser without threading a card
        // name), the body parser's `parse_name_override` arm declines —
        // emitting `SetName { name: "" }` would silently set `obj.name = ""`
        // at Layer 1, strictly worse than dropping the override entirely.
        let card_name = ctx.card_name.as_deref().unwrap_or("");
        let additional_modifications =
            super::become_copy_except::parse_except_clause(remainder, card_name, ctx)
                .map(|(_, mods)| mods)
                .unwrap_or_default();
        let recipient = copy_recipient_for_application(&application, &target);
        return Some(ParsedEffectClause {
            history: Vec::new(),
            damage_source_subject: None,
            head_text: None,
            optional_targeting: false,
            unlowered_guard: None,
            linked_exile_return: None,
            effect: Effect::BecomeCopy {
                target,
                recipient,
                duration: duration.clone(),
                mana_value_limit: None,
                additional_modifications,
            },
            duration,
            sub_ability: None,
            distribute: None,
            multi_target: None,
            condition: None,
            optional: false,
            unless_pay: None,
            entry_onset: ContinuousEffectOnset::WhenFollowed,
        });
    }

    // CR 707.2 + CR 611.2c: "become copies of [donor]" — a MASS become-copy
    // (Niko, Light of Hope: "Shards you control become copies of it"). Every
    // member of the subject's recipient set becomes a copy of the single donor,
    // locked to the members present at resolution. Mirrors the singular "a copy
    // of" arm; the recipient set is the subject filter
    // (`static_affected_for_application`) and the donor is the single "of" object.
    // Additive: "copies of it" fell through to Unimplemented before this arm.
    if let Ok((after_copies, _)) =
        tag::<_, _, OracleError<'_>>("copies of ").parse(become_lower.as_str())
    {
        let (after_copies_owned, mid_sentence_duration) = strip_pre_except_duration(after_copies);
        let duration = mid_sentence_duration.map(Some).unwrap_or(duration);
        let (target, remainder) = ctx
            .with_player_antecedents(|scoped| parse_target_with_ctx(&after_copies_owned, scoped));
        let card_name = ctx.card_name.as_deref().unwrap_or("");
        let additional_modifications =
            super::become_copy_except::parse_except_clause(remainder, card_name, ctx)
                .map(|(_, mods)| mods)
                .unwrap_or_default();
        let recipient = copy_recipient_for_application(&application, &target);
        return Some(ParsedEffectClause {
            history: Vec::new(),
            damage_source_subject: None,
            head_text: None,
            optional_targeting: false,
            unlowered_guard: None,
            linked_exile_return: None,
            effect: Effect::BecomeCopy {
                target,
                recipient,
                duration: duration.clone(),
                mana_value_limit: None,
                additional_modifications,
            },
            duration,
            sub_ability: None,
            distribute: None,
            multi_target: None,
            condition: None,
            optional: false,
            unless_pay: None,
            entry_onset: ContinuousEffectOnset::WhenFollowed,
        });
    }

    if let Some(clause) = try_parse_become_and_attack_if_able(&application, become_text, ctx) {
        return Some(clause);
    }

    // CR 205.1a + CR 613.1d + CR 613.1f + CR 613.8a: "becomes a <type> [with
    // \"<ability>\"] and loses all other card types and abilities" — full
    // card-type replacement plus ability wipe plus optional ability grant
    // (Vraska, Betrayal's Sting [-2]). Must intercept before parse_animation_spec,
    // which bails on the " loses all other card types " tail and would drop both
    // the type replacement and the granted ability.
    if let Some(modifications) =
        super::become_copy_except::parse_becomes_type_loses_all(become_text)
    {
        let affected = static_affected_for_application(&application);
        let effect = Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::continuous()
                .affected(affected)
                .modifications(modifications)
                .description(become_text.to_string())],
            duration: duration.clone(),
            target: application.target.clone(),
            end_cost: None,
        };
        return Some(ParsedEffectClause {
            history: Vec::new(),
            damage_source_subject: None,
            head_text: None,
            optional_targeting: false,
            unlowered_guard: None,
            linked_exile_return: None,
            effect,
            duration,
            sub_ability: None,
            distribute: None,
            multi_target: None,
            condition: None,
            optional: false,
            unless_pay: None,
            entry_onset: ContinuousEffectOnset::WhenFollowed,
        });
    }

    // CR 611.2a + CR 611.2c + CR 509.1b: the animation and the restriction
    // share a subject, but each continuous effect takes its own duration.
    let restriction = split_become_restriction(&normalized).and_then(|(head, tail)| {
        let rider = build_restriction_remainder_sub_ability(&application, tail, ctx)?;
        Some((head, Box::new(rider)))
    });
    let (predicate, become_text, duration, sub_ability) = match restriction {
        Some((head, rider)) => {
            let (head, duration) = super::strip_trailing_duration(head);
            (
                head,
                head[consumed..].trim(),
                duration.or(Some(Duration::Permanent)),
                Some(rider),
            )
        }
        None => (predicate, become_text, duration, None),
    };
    let (become_text, name_override) = strip_become_name_override(become_text);
    let animation = parse_animation_spec(&become_text, ctx)?;
    // CR 205.1a vs CR 205.1b: a "becomes a [type]" effect REPLACES the creature's
    // subtypes (so e.g. a Human Soldier that becomes a Frog is only a Frog) unless
    // it says "in addition to its other types", which stays additive. Mirrors the
    // static type-change path's suffix detection.
    let is_additive = has_in_addition_to_other_types(&become_text);
    let mut modifications = animation_modifications_with_replacement(&animation, is_additive);
    // CR 105.3: "in addition to its other colors" makes the granted color
    // ADDITIVE — Possessed Goat "becomes a black Demon in addition to its other
    // colors and types". The animation path emits `SetColor` (the CR 105.3
    // replacement default); convert it to one `AddColor` per color so the
    // existing colors are preserved.
    if has_in_addition_to_other_colors(&become_text) {
        modifications = modifications
            .into_iter()
            .flat_map(|m| match m {
                ContinuousModification::SetColor { colors } => colors
                    .into_iter()
                    .map(|color| ContinuousModification::AddColor { color })
                    .collect::<Vec<_>>(),
                other => vec![other],
            })
            .collect();
    }
    for modification in parse_continuous_modifications(predicate) {
        if !modifications.contains(&modification) {
            modifications.push(modification);
        }
    }
    let modifications = if let Some(name) = name_override {
        let mut with_name = Vec::with_capacity(modifications.len() + 1);
        // CR 612.8 + CR 613.1c: a resolving non-copy effect that assigns a
        // name is a text-changing effect in Layer 3. Copy exceptions continue
        // to use `SetName` in the copy-effect payload.
        with_name.push(ContinuousModification::SetTextName { name });
        with_name.extend(modifications);
        with_name
    } else {
        modifications
    };
    if modifications.is_empty() {
        return None;
    }

    let affected = static_affected_for_application(&application);
    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::continuous()
                .affected(affected)
                .modifications(modifications)
                .description(predicate.to_string())],
            duration: duration.clone(),
            target: application.target,
            end_cost: None,
        },
        duration,
        sub_ability,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

/// Split only a complete, unqualified restriction tail. A closing quote
/// leaves unconsumed input, so a restriction inside a quoted grant fails.
fn split_become_restriction(text: &str) -> Option<(&str, &str)> {
    let lower = text.to_ascii_lowercase();
    let (head, tail_len, _) = nom_primitives::scan_preceded(&lower, |input| {
        let (tail, _) = tag("and ").parse(input)?;
        // A "by <source>" qualifier ("can't be enchanted by other auras")
        // narrows the prohibition, which the bare mode drops; such tails keep
        // the existing path.
        let (rest, _) = all_consuming(terminated(
            verify(parse_bare_restriction_modes, |_: &Vec<StaticMode>| {
                !nom_primitives::scan_contains(tail, "by ")
            }),
            opt(tag(".")),
        ))
        .parse(tail)?;
        Ok((rest, tail.len()))
    })?;
    Some((
        text[..head.len()].trim_end(),
        &text[text.len() - tail_len..],
    ))
}

/// Capture a card name following `" named "`, terminating at a trailing
/// conjunction or sentence break. "becomes … named Fenric and loses all
/// abilities" yields the name `"Fenric"` (not `"Fenric and loses all
/// abilities"`); the residual `"and loses all abilities"` is recovered
/// independently by `parse_continuous_modifications` on the full predicate.
fn strip_become_name_override(text: &str) -> (String, Option<String>) {
    let lower = text.to_lowercase();
    let masked_lower = nom_primitives::mask_double_quoted_spans_preserving_len(&lower);
    // The masked view is deliberately not byte-for-byte lowercase text, but it
    // preserves byte length. Construct the lockstep slices directly so quoted
    // `named` tokens stay invisible while all original-text slicing remains
    // aligned.
    let tp = TextPair {
        original: text,
        lower: masked_lower.as_ref(),
    };
    let Some((before, after)) = tp.split_around(" named ") else {
        return (text.to_string(), None);
    };
    // The name extends up to a trailing " and <clause-verb>" conjunction that
    // introduces a FURTHER modification ("named Fenric and loses all abilities").
    // Commas are NOT terminators — names legitimately contain them ("Everflame,
    // Heroes' Legacy"). The trailing period is handled by `trim_end_matches('.')`.
    let after_lower = after.lower;
    let name_len = take_until_name_terminator(after_lower)
        .map(|(_, captured)| captured.len())
        .unwrap_or(after_lower.len());
    let name = after.original[..name_len]
        .trim()
        .trim_end_matches('.')
        .to_string();
    if name.is_empty() {
        (before.original.trim().to_string(), None)
    } else {
        (before.original.trim().to_string(), Some(name))
    }
}

/// Capture the name text up to (but not including) a trailing `" and <verb>"`
/// conjunction that begins a further modification clause (`" and loses all
/// abilities"`, `" and has flying"`). Commas and other punctuation are NOT
/// terminators — a card name may legitimately contain a comma ("Everflame,
/// Heroes' Legacy"). Returns the captured name slice; on no terminator the
/// caller falls back to the full remainder (trailing period stripped there).
fn take_until_name_terminator(input: &str) -> OracleResult<'_, &str> {
    // The terminator is the word "and" introducing a continuous-modification
    // clause verb ("and loses all abilities", "and has flying"). A bare "and"
    // inside a name ("Trial and Error") is NOT followed by a clause verb and is
    // kept. The scan starts each candidate at a word boundary, so "and" is the
    // first token of the slice (no leading space).
    fn and_clause_verb(i: &str) -> OracleResult<'_, ()> {
        let (i, _) = tag("and ").parse(i)?;
        value(
            (),
            alt((
                tag("loses "),
                tag("lose "),
                tag("gains "),
                tag("gain "),
                tag("has "),
                tag("have "),
                tag("is "),
                tag("are "),
                tag("becomes "),
                tag("can't "),
                tag("gets "),
            )),
        )
        .parse(i)
    }
    // UTF-8-safe word-boundary scan: never indexes mid-codepoint, unlike a raw
    // byte-increment loop. The captured prefix includes the trailing space
    // before "and" (e.g. "Fenric "); the caller trims it.
    nom_primitives::scan_split_at_phrase(input, and_clause_verb)
        .map(|(name, rest)| (rest, name))
        .ok_or_else(|| nom::Err::Error(OracleError::new(input, nom::error::ErrorKind::TakeUntil)))
}

fn try_parse_become_and_attack_if_able(
    application: &SubjectApplication,
    become_text: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    let lower = become_text.to_lowercase();
    let (before_attack, attack_duration, rest) = nom_primitives::scan_preceded(&lower, |i| {
        preceded(
            tag::<_, _, OracleError<'_>>("and "),
            parse_attack_if_able_duration,
        )
        .parse(i)
    })?;
    if !rest.trim().trim_end_matches('.').is_empty() {
        return None;
    }

    let animation_text = become_text[..before_attack.trim_end().len()].trim();
    let (animation_text, animation_duration) = super::strip_trailing_duration(animation_text);
    let animation_duration = animation_duration?;
    let animation = parse_animation_spec(animation_text, ctx)?;
    // CR 205.1a: non-additive "becomes a [type]" replaces subtypes.
    let is_additive = has_in_addition_to_other_types(animation_text);
    let modifications = animation_modifications_with_replacement(&animation, is_additive);
    if modifications.is_empty() {
        return None;
    }

    let affected = static_affected_for_application(application);
    let attack_effect = Effect::GenericEffect {
        static_abilities: vec![StaticDefinition::new(StaticMode::MustAttack)
            .affected(affected.clone())
            .description("attacks if able".to_string())],
        duration: Some(attack_duration.clone()),
        target: application.target.clone(),
        end_cost: None,
    };

    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::continuous()
                .affected(affected)
                .modifications(modifications)
                .description(animation_text.to_string())],
            duration: Some(animation_duration.clone()),
            target: application.target.clone(),
            end_cost: None,
        },
        duration: Some(animation_duration),
        sub_ability: Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            attack_effect,
        ))),
        distribute: None,
        multi_target: application.multi_target.clone(),
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

fn parse_attack_if_able_duration(input: &str) -> OracleResult<'_, Duration> {
    // verb axis × phase axis (PATTERNS.md §8b): factor "attack(s)" out front;
    // the phase clause maps through the single duration grammar
    // (`oracle_nom/duration.rs`: "this turn" → end of turn, "this/that
    // combat" → end of combat).
    let (rest, _) = alt((tag("attacks"), tag("attack"))).parse(input)?;
    delimited(tag(" "), parse_duration, tag(" if able")).parse(rest)
}

/// CR 119.5: Parse "life total becomes N" into SetLifeTotal effect.
/// Handles: "half that player's starting life total", numeric amounts,
/// "their starting life total", and any other quantity the general quantity
/// parser recognizes (e.g. "the highest/lowest life total among all players").
fn try_parse_set_life_total(
    become_text: &str,
    application: &SubjectApplication,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    let full_lower = become_text.to_lowercase();
    // CR 119.5: "life total becomes equal to <quantity>" — strip the optional
    // "equal to" connector via a nom combinator so the quantity parser below
    // sees the bare quantity ("equal to your starting life total" → "your
    // starting life total"; Oketra's Last Mercy, Resolute Archangel). Forms
    // without the connector ("becomes half ...", "becomes 10") pass through
    // unchanged because `opt` never fails.
    let lower = opt(tag::<_, _, OracleError<'_>>("equal to "))
        .parse(full_lower.as_str())
        .map_or(full_lower.as_str(), |(rest, _)| rest)
        .trim();

    let amount = if nom_primitives::scan_contains(lower, "starting life total") {
        let amount_text = lower.trim().trim_end_matches('.');
        let (rest, amount) = nom_quantity::parse_quantity(amount_text).ok()?;
        if !rest.trim().is_empty() {
            return None;
        }
        amount
    } else if let Some((n, rest)) = parse_number(lower) {
        // Guard: reject if substantial text remains after the number.
        // "a 3/3 red goblin creature" matches "a" as 1 but the rest
        // "3/3 red goblin creature" indicates this is an animation, not
        // a life total. Genuine life total patterns: "10", "1", bare numbers.
        let rest_trimmed = rest.trim().trim_end_matches('.');
        if !rest_trimmed.is_empty() {
            return None;
        }
        QuantityExpr::Fixed { value: n as i32 }
    } else {
        // CR 119.5: the new life total may be a dynamic quantity rather than a
        // fixed number — e.g. "the highest/lowest life total among all players"
        // (Repay in Kind, Arbiter of Knollridge, Mortal Flesh Is Weak). Route
        // the whole RHS through the general quantity parser so every
        // "life total becomes <quantity>" card composes. `parse_cda_quantity`
        // returns `Some` only when it fully consumes the phrase, so an
        // unrecognized trailer yields `None` here — no false positives.
        //
        // CR 119.5 + CR 109.5: the untargeted "each player's life total becomes
        // the number of [X] THEY control" form (Biorhythm, Shaman of Forgotten
        // Ways) resolves per player — the third-person "they" binds to the
        // iterating player, not the caster. Thread `ScopedPlayer` so the count's
        // controller resolves per-recipient. Gate strictly to the AllPlayers
        // each-player form: the targeted form ("target player's life total",
        // `application.target = Some`), the cross-player extremum (Repay in Kind
        // → `LifeTotal{AllPlayers{Min/Max}}`, which carries no "they control"
        // count to rebind), "your life total" (Controller), and the numeric arm
        // (Worldfire) are all left at the default controller scope.
        if application.target.is_none() && matches!(application.affected, TargetFilter::AllPlayers)
        {
            ctx.with_player_scope(ControllerRef::ScopedPlayer, |c| {
                oracle_quantity::parse_cda_quantity_with_context(lower, c)
            })?
        } else {
            oracle_quantity::parse_cda_quantity_with_context(lower, ctx)?
        }
    };

    // CR 119.5: Use the parsed target if targeted ("target player's life total"),
    // otherwise fall back to the subject's affected filter ("each player's life total"
    // → affected=Any which correctly targets all players for a life-setting effect).
    let target = application
        .target
        .clone()
        .unwrap_or_else(|| application.affected.clone());
    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::SetLifeTotal { target, amount },
        duration: None,
        sub_ability: None,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

/// CR 732.1: Parse "night" / "day" after "becomes" into SetDayNight effect.
/// Accepts a trailing "as ~ enters" timing qualifier and ignores it.
fn try_parse_set_day_night(become_text: &str) -> Option<ParsedEffectClause> {
    let lower = become_text.to_lowercase();
    let (_, to) = alt((
        value(DayNight::Night, tag::<_, _, OracleError<'_>>("night")),
        value(DayNight::Day, tag::<_, _, OracleError<'_>>("day")),
    ))
    .parse(lower.trim_start())
    .ok()?;

    Some(super::parsed_clause(Effect::SetDayNight { to }))
}

/// CR 105.2 + CR 105.3 + CR 613.1e (Layer 5): map a "becomes [color]" predicate
/// to its color-setting `ContinuousModification`, for the forms that do NOT
/// prompt the controller for a choice. Two cases:
///
/// - "all colors" / "every color" → `SetColor(WUBRG)` (CR 105.2: a multicolored
///   object can be each of the five colors). The new color set replaces all
///   previous colors (CR 105.3).
/// - "the chosen color" / "that color" → `AddChosenColor`, reading the source's
///   `ChosenAttribute::Color`. For "the chosen color" the color is bound by a
///   preceding `Effect::Choose` in the same ability (Puca's Eye: "draw a card,
///   then choose a color. This artifact becomes the chosen color"). For "that
///   color" (CR 106.1a + CR 202.2) the color is bound by the mana produced
///   earlier in the SAME activated mana ability ("Add one mana of any color.
///   This creature becomes that color", Foraging Wickermaw) — the mana producer
///   records it as `ChosenAttribute::Color` on the source
///   (`produce_mana_from_ability`), and this `AddChosenColor` reads it live at
///   Layer 5 with [`ColorChangeMode::Set`] (CR 105.3 / CR 613.1e) — "becomes
///   that color" replaces prior colors unless an "in addition" retain-suffix
///   selected [`ColorChangeMode::Add`].
///
/// Returns `None` for any other predicate so the caller falls through to the
/// fixed-color animation path (which already handles single named colors) and to
/// `try_parse_become_choice` (the prompting "of your choice" form).
fn try_parse_become_color_modification(become_text: &str) -> Option<ContinuousModification> {
    let lower = become_text.trim().to_lowercase();
    if let Ok((rest, _)) = all_consuming(alt((
        tag::<_, _, OracleError<'_>>("all colors"),
        tag("every color"),
    )))
    .parse(lower.as_str())
    {
        let _ = rest;
        return Some(ContinuousModification::SetColor {
            colors: crate::types::mana::ManaColor::ALL.to_vec(),
        });
    }
    if all_consuming(alt((
        tag::<_, _, OracleError<'_>>("the chosen color"),
        tag("the color chosen this way"),
        tag("that color"),
    )))
    .parse(lower.as_str())
    .is_ok()
    {
        return Some(ContinuousModification::AddChosenColor {
            mode: ColorChangeMode::Set,
        });
    }
    None
}

/// True when `lower` ends with the "of your choice" anchor. Pattern 2 (whole
/// input parsed, trailing fixed phrase consumed last): `take_until` skips to the
/// final occurrence and `all_consuming` requires the suffix to terminate the
/// input. Replaces a bare `ends_with` so the dispatch stays combinator-driven.
/// CR 701.32a + CR 904.9: strip a trailing "that turn" anaphoric extra-turn
/// window, returning the head. Pattern 2: `take_until` skips to the marker
/// and `all_consuming` requires the suffix to terminate the input, so an
/// interior "that turn" never matches. Replaces a bare `ends_with` + slicing
/// so the dispatch stays combinator-driven.
fn ends_with_that_turn_window(lower: &str) -> Option<&str> {
    let (_, head) = all_consuming(terminated(
        take_until::<_, _, OracleError<'_>>(" that turn"),
        tag(" that turn"),
    ))
    .parse(lower)
    .ok()?;
    Some(head)
}

fn ends_with_of_your_choice(lower: &str) -> bool {
    all_consuming(terminated(
        take_until::<_, _, OracleError<'_>>("of your choice"),
        tag("of your choice"),
    ))
    .parse(lower)
    .is_ok()
}

/// CR 205.3 / CR 305.7 / CR 105.3: Parse "become the [creature type / basic land
/// type / color] of your choice [in addition to its other types] [and
/// <keyword grant>]" into a Choose → GenericEffect(apply) chain.
///
/// The optional trailing "and <keyword grant>" clause (Mondo Gecko: "becomes the
/// color of your choice and gains hexproof from that color") composes the chosen
/// attribute with one or more keyword grants on the same recipient. The keyword
/// clause is parsed by the shared `parse_continuous_modifications` building block,
/// which resolves "hexproof from that color" to `HexproofFrom(ChosenColor)`
/// (CR 702.11d) — the same `ChosenAttribute::Color` the `AddChosenColor`
/// modification reads, so the protection tracks the chosen color.
///
/// The optional "in addition to its other types" retention marker (Navigator's
/// Compass: "becomes the basic land type of your choice in addition to its
/// other types") is peeled off via the shared `split_in_addition_tail` splitter
/// — the same one `build_become_clause`'s fixed-value fallback already uses for
/// the non-choice "becomes a `<type>`" form (Possessed Goat). Previously this
/// function anchored on the choice phrase literally ending in "of your choice",
/// so any trailing marker text made the whole predicate fall through unparsed.
/// The marker selects the modification: without it the chosen creature type
/// replaces the object's creature types (CR 205.1a) and the chosen basic land
/// type sets the land's type (CR 305.7); with it the chosen subtype is added
/// (CR 205.1b, CR 305.7).
///
/// CR 611.2a + CR 608.2c — WHERE THE DURATION GOES. "A continuous effect
/// generated by the resolution of a spell or ability lasts as long as stated by
/// the spell or ability creating it"; the effect here is the one the APPLY HALF
/// creates, and `effect::resolve` reads that half's window off its own
/// `AbilityDefinition::duration` before the `GenericEffect`'s embedded one, so
/// the printed window has to be ON the apply half (Mistform Stalker's "until end
/// of turn" otherwise installs a permanent effect). The leading-prefix seams
/// already walk this function's `sub_ability` chain through
/// `with_clause_chain_duration`, but the trailing peel seams
/// (`clause_shell::peel_clause`, `lower_imperative_clause`) stamp the `Choose`
/// head alone through `with_clause_duration`. So this recognizer, which builds
/// its own chain, stamps its window through the single chain-distributing
/// authority `with_clause_chain_duration` itself: the head carrier, the apply
/// half's definition, and the `GenericEffect`'s embedded `Permanent` sentinel.
/// The window is usually not in `become_text` by then (the peel seams removed
/// it), so `stated_duration` — what `build_become_clause` stripped itself —
/// falls back to `ParseContext::stated_clause_duration`, the channel that
/// publishes the peeled value to the body parse. Twin of
/// [`build_pt_choice_clause`], which hand-writes its window instead because
/// `with_clause_chain_duration` does not walk `ChooseOneOf` branches. With
/// neither, the clause printed no window: the definition keeps `None` and the
/// embedded duration keeps the CR 611.2a `Permanent` default.
fn try_parse_become_choice(
    become_text: &str,
    application: &SubjectApplication,
    stated_duration: Option<Duration>,
    ctx: &ParseContext,
) -> Option<ParsedEffectClause> {
    use crate::types::ability::{ChoiceType, ChosenSubtypeKind, ContinuousModification};

    // CR 608.2c: split off a trailing "and <continuous-modification clause>" so
    // the "of your choice" anchor below sees only the choice phrase. The residual
    // (e.g. "gains hexproof from that color") is reparsed as continuous
    // modifications and appended to the apply-half. A subject like "the color of
    // your choice and gains hexproof from that color" splits at " and " into the
    // choice phrase and the grant phrase; absent the conjunction the whole text
    // is the choice phrase and there is no grant. The choice phrase is anchored
    // by the "of your choice" suffix combinator (Pattern 2: whole input parsed,
    // fixed suffix consumed last).
    let lower_full = become_text.to_lowercase();
    let tp = TextPair::new(become_text, &lower_full);
    let (choice_text, grant_text) = match tp.split_around(" and ") {
        Some((before, after)) if ends_with_of_your_choice(before.lower) => {
            (before.original.trim(), Some(after.original.trim()))
        }
        _ => (become_text.trim(), None),
    };

    // CR 205.1b: the choice phrase may itself carry the "in addition to its
    // other types" retention marker (Navigator's Compass: "becomes the basic
    // land type of your choice in addition to its other types") — the same
    // marker the fixed-value sibling path already recognizes via
    // `has_in_addition_to_other_types` (see `build_become_clause`'s
    // `parse_animation_spec` fallback). Peel it off with the shared
    // `split_in_addition_tail` splitter before the "of your choice" anchor
    // check below, so the choice phrase underneath is still recognized instead
    // of the whole predicate falling through unparsed. The marker selects
    // retain semantics (CR 205.1b); its absence selects set semantics
    // (CR 205.1a for a creature type, CR 305.7 for a basic land type).
    let retained = split_in_addition_tail(choice_text);
    let choice_text = retained.map_or(choice_text, |(prefix, _matched)| prefix.trim());

    let lower = choice_text.to_lowercase();
    if !ends_with_of_your_choice(lower.as_str()) {
        return None;
    }

    let (choice_type, mut modifications) = if nom_primitives::scan_contains(&lower, "creature type")
    {
        // CR 205.1b: with the marker the chosen creature type is added and the
        // object keeps its other creature types. CR 205.1a + CR 613.1d: without
        // it the chosen type replaces them — `RemoveAllSubtypes` then
        // `AddChosenSubtype`, applied in the order written (the same pairing the
        // bare "are the chosen type" static form emits).
        let modifications = if retained.is_some() {
            vec![ContinuousModification::AddChosenSubtype {
                kind: ChosenSubtypeKind::CreatureType,
            }]
        } else {
            vec![
                ContinuousModification::RemoveAllSubtypes {
                    set: crate::types::card_type::SubtypeSet::Creature,
                },
                ContinuousModification::AddChosenSubtype {
                    kind: ChosenSubtypeKind::CreatureType,
                },
            ]
        };
        (ChoiceType::creature_type(), modifications)
    } else if nom_primitives::scan_contains(&lower, "basic land type") {
        // CR 305.7: a land that becomes a basic land type without the marker
        // loses its old land types (and the mana abilities they grant) —
        // `SetChosenBasicLandType`, as the "enchanted land is the chosen type"
        // static form emits. CR 305.7 (last sentence): with the marker it keeps
        // its other types and gains the chosen one — `AddChosenSubtype`.
        let modification = if retained.is_some() {
            ContinuousModification::AddChosenSubtype {
                kind: ChosenSubtypeKind::BasicLandType,
            }
        } else {
            ContinuousModification::SetChosenBasicLandType
        };
        (ChoiceType::BasicLandType, vec![modification])
    } else if nom_primitives::scan_contains(&lower, "color") {
        // CR 105.3: "become the color of your choice" — player chooses a color.
        // No printed card pairs this with the "in addition to its other colors"
        // marker (unlike the land/creature-type axes), so this stays the
        // CR 105.3 replacement default; the marker-strip above still lets such a
        // line parse instead of falling through, should one ever be printed.
        (
            ChoiceType::color(),
            vec![ContinuousModification::AddChosenColor {
                mode: ColorChangeMode::Set,
            }],
        )
    } else {
        return None;
    };

    // CR 608.2c + CR 702.11d: append any trailing keyword grant ("and gains
    // hexproof from that color") onto the apply-half. `parse_continuous_modifications`
    // is the shared keyword-grant building block; it maps "gains hexproof from
    // that color" → `AddKeyword(HexproofFrom(ChosenColor))`.
    if let Some(grant) = grant_text {
        modifications.extend(parse_continuous_modifications(grant));
    }

    // Two-step: Choose (prompts player) → GenericEffect (applies chosen subtype).
    // Both carriers start at the unset sentinels; a printed window is stamped
    // below through the chain-distributing authority.
    let affected = static_affected_for_application(application);
    let apply_effect = Effect::GenericEffect {
        static_abilities: vec![StaticDefinition::continuous()
            .affected(affected)
            .modifications(modifications)
            .description(become_text.to_string())],
        duration: Some(Duration::Permanent),
        target: application.target.clone(),
        end_cost: None,
    };
    let sub_ability = Some(Box::new(AbilityDefinition::new(
        AbilityKind::Spell,
        apply_effect,
    )));

    let clause = ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::Choose {
            chooser: crate::types::ability::ControllerRef::You,
            choice_type,
            persist: false,
            selection: crate::types::ability::TargetSelectionMode::Chosen,
        },
        duration: Some(Duration::Permanent),
        sub_ability,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    };

    // CR 611.2a: the clause's PRINTED window — stripped here, or peeled upstream
    // and published on the context — reaches the apply half through
    // `with_clause_chain_duration`. See this function's doc.
    Some(
        match stated_duration.or_else(|| ctx.stated_clause_duration.clone()) {
            Some(d) => with_clause_chain_duration(clause, d),
            None => clause,
        },
    )
}

/// CR 608.2c: the typed possessor of a "[possessor] life total(s) can't/cannot
/// change" clause, AS WRITTEN. A syntax type only: the resolver binds it to a
/// player scope from the parse context (or the legacy class scope).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LifeLockPossessor {
    Your,
    Their,
    ThatPlayer,
    ThatOpponent,
    TargetPlayer,
    TargetOpponent,
    AnOpponent,
    EachOpponent,
    Opponent,
    YourOpponent,
    EachPlayer,
    YourOpponents,
    Opponents,
    Players,
}

/// CR 608.2c: possessive life-lock subject grammar. Marked stems (`'s`/`’s`
/// singular, `'`/`’` plural) run longest-first so a longer possessive subject
/// is never short-matched by a prefix arm (`your opponents'` before `your
/// opponent's` before unmarked `your`; `opponents'` before `opponent's`) —
/// nom's `alt` does not re-enter once the outer `terminated` commits on a
/// prefix match. Bare-apostrophe arms use the strict plural view and can never
/// match `'s`/`’s`.
fn parse_life_lock_possessor(input: &str) -> OracleResult<'_, LifeLockPossessor> {
    use LifeLockPossessor::*;
    alt((
        value(
            YourOpponents,
            terminated(
                tag::<_, _, OracleError<'_>>("your opponents"),
                nom_primitives::parse_plural_possessive_mark,
            ),
        ),
        value(
            YourOpponent,
            terminated(
                tag("your opponent"),
                nom_primitives::parse_singular_possessive_mark,
            ),
        ),
        value(
            ThatPlayer,
            terminated(
                tag("that player"),
                nom_primitives::parse_singular_possessive_mark,
            ),
        ),
        value(
            ThatOpponent,
            terminated(
                tag("that opponent"),
                nom_primitives::parse_singular_possessive_mark,
            ),
        ),
        value(
            TargetPlayer,
            terminated(
                tag("target player"),
                nom_primitives::parse_singular_possessive_mark,
            ),
        ),
        value(
            TargetOpponent,
            terminated(
                tag("target opponent"),
                nom_primitives::parse_singular_possessive_mark,
            ),
        ),
        value(
            EachOpponent,
            terminated(
                tag("each opponent"),
                nom_primitives::parse_singular_possessive_mark,
            ),
        ),
        value(
            EachPlayer,
            terminated(
                tag("each player"),
                nom_primitives::parse_singular_possessive_mark,
            ),
        ),
        value(
            AnOpponent,
            terminated(
                tag("an opponent"),
                nom_primitives::parse_singular_possessive_mark,
            ),
        ),
        value(
            Opponents,
            terminated(
                tag("opponents"),
                nom_primitives::parse_plural_possessive_mark,
            ),
        ),
        value(
            Opponent,
            terminated(
                tag("opponent"),
                nom_primitives::parse_singular_possessive_mark,
            ),
        ),
        value(
            Players,
            terminated(tag("players"), nom_primitives::parse_plural_possessive_mark),
        ),
        value(Your, tag("your")),
        value(Their, tag("their")),
    ))
    .parse(input)
}

/// CR 119.7 + CR 119.8 + CR 608.2c: the single life-lock clause head
/// recognizer shared by `starts_life_lock_clause` (splitter boundary) and
/// `try_parse_life_lock_clause` (whole-clause parse). Consumes through
/// `can't/cannot change` and peeks a clause boundary (`eof` or `.;,`) without
/// consuming the punctuation.
fn parse_life_lock_clause_head(input: &str) -> OracleResult<'_, LifeLockPossessor> {
    terminated(
        parse_life_lock_possessor,
        (
            tag(" life total"),
            opt(tag("s")),
            tag(" "),
            alt((
                tag::<_, _, OracleError<'_>>("can't change"),
                tag("cannot change"),
            )),
            peek(alt((value((), eof), value((), one_of(".;,"))))),
        ),
    )
    .parse(input)
}

/// CR 119.7 + CR 119.8 + CR 608.2c: true when already-lowercase `input` opens
/// with a complete "<possessor> life total(s) can't/cannot change" clause head.
/// Backed by the same combinator as `try_parse_life_lock_clause` so the
/// bare-`and` splitter and the clause parser cannot drift.
pub(super) fn starts_life_lock_clause(input: &str) -> bool {
    parse_life_lock_clause_head(input).is_ok()
}

/// CR 119.7 + CR 119.8 + CR 608.2c: True when `text` is exactly one complete
/// "<possessor> life total(s) can't/cannot change" clause (optional trailing
/// `.`). Backed by the same all-consuming parser as the clause path so a
/// leading-duration body whose head is a complete life lock can be split
/// without weakening the direct clause rejection of trailing instructions.
pub(super) fn is_complete_life_lock_clause(text: &str, ctx: &ParseContext) -> bool {
    try_parse_life_lock_clause(text, ctx).is_some()
}

/// CR 119.7 + CR 119.8 + CR 608.2c: "[possessor] life total(s) can't change" —
/// bidirectional life-lock for the named player (Teferi's Protection: "your
/// life total can't change"). The whole clause must be consumed (optional
/// trailing `.`), so trailing instructions or tokens are never swallowed into
/// the lock. An anaphoric possessor with no antecedent fails closed (CR 608.2c).
fn try_parse_life_lock_clause(text: &str, ctx: &ParseContext) -> Option<ParsedEffectClause> {
    let lower = text.to_lowercase();
    let (_, possessor) = all_consuming(terminated(parse_life_lock_clause_head, opt(tag("."))))
        .parse(lower.as_str())
        .ok()?;
    let (scope_filter, target) = resolve_life_lock_possessor(possessor, ctx)?;
    Some(build_life_lock_clause(scope_filter, target))
}

/// CR 608.2c: bind a parsed life-lock possessor to the `TargetFilter` on its
/// statics and the optional effect target. CR 115.1 + CR 115.1a:
/// `target player's` / `target opponent's` announce a player target and affect
/// the parent target; the other possessors are class-wide or resolve through
/// the declared/relative antecedent. Exhaustive over `LifeLockPossessor`;
/// `None` means fail closed (an anaphor with no antecedent, or a controller ref
/// with no player filter).
fn resolve_life_lock_possessor(
    possessor: LifeLockPossessor,
    ctx: &ParseContext,
) -> Option<(TargetFilter, Option<TargetFilter>)> {
    match possessor {
        // CR 109.5: "your" names the resolving player.
        LifeLockPossessor::Your => Some((
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You)),
            None,
        )),
        // CR 608.2c: third-person possessors read the declared/relative
        // antecedent through the shared player-anaphor binder; no antecedent
        // fails closed instead of falling back to an all-player lock.
        LifeLockPossessor::Their => {
            let controller = bind_player_anaphor(PlayerAnaphor::They, &ctx.player_antecedents())?;
            Some((controller_ref_player_filter(&controller)?, None))
        }
        LifeLockPossessor::ThatPlayer => {
            let controller =
                bind_player_anaphor(PlayerAnaphor::ThatPlayer, &ctx.player_antecedents())?;
            Some((controller_ref_player_filter(&controller)?, None))
        }
        LifeLockPossessor::ThatOpponent => {
            let controller =
                bind_player_anaphor(PlayerAnaphor::ThatOpponent, &ctx.player_antecedents())?;
            Some((controller_ref_player_filter(&controller)?, None))
        }
        // CR 115.1 + CR 115.1a: "target player's"/"target opponent's" announce
        // a player target; the life-lock statics affect that parent target.
        LifeLockPossessor::TargetPlayer => {
            Some((TargetFilter::ParentTarget, Some(TargetFilter::Player)))
        }
        LifeLockPossessor::TargetOpponent => Some((
            TargetFilter::ParentTarget,
            Some(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::Opponent),
            )),
        )),
        // CR 102.2 + CR 102.3: class-wide opponent possessors lock every opponent.
        LifeLockPossessor::AnOpponent
        | LifeLockPossessor::EachOpponent
        | LifeLockPossessor::Opponent
        | LifeLockPossessor::YourOpponent
        | LifeLockPossessor::YourOpponents
        | LifeLockPossessor::Opponents => Some((
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent)),
            None,
        )),
        // CR 102.1: class-wide player possessors lock every player.
        LifeLockPossessor::EachPlayer | LifeLockPossessor::Players => {
            Some((TargetFilter::Typed(TypedFilter::default()), None))
        }
    }
}

/// CR 119.7 + CR 119.8: Build a `GenericEffect` carrying both `CantGainLife`
/// and `CantLoseLife` statics for a "[possessor] life total can't change"
/// clause. The `AddStaticMode` modifications mirror the `CantUntap` pattern
/// in `build_restriction_clause` so duration-scoped life-lock propagates
/// through transient continuous effects (essential for Teferi's Protection,
/// which is an instant rather than a permanent).
///
/// CR 611.2a: `duration: None` on both the clause and the `GenericEffect` is
/// deliberate — the sentence/leading duration is stamped by the enclosing chain
/// / assembly path. CR 115.1 + CR 115.1a: `target` is `Some(..)` only for the
/// targeted possessive forms (`target player's` / `target opponent's`).
fn build_life_lock_clause(
    scope_filter: TargetFilter,
    target: Option<TargetFilter>,
) -> ParsedEffectClause {
    let make_static = |mode: StaticMode| -> StaticDefinition {
        StaticDefinition::new(mode.clone())
            .affected(scope_filter.clone())
            .modifications(vec![ContinuousModification::AddStaticMode { mode }])
    };
    ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::GenericEffect {
            static_abilities: vec![
                make_static(StaticMode::CantGainLife),
                make_static(StaticMode::CantLoseLife),
            ],
            // CR 611.2a: left unset — the parent chain parser injects the shared
            // "Until your next turn" duration when the clause appears under a
            // leading "Until X, A, B, and C." sentence. Permanents (Platinum
            // Emperion-style) take the bare-static path in `oracle_static.rs`
            // instead and don't reach this function.
            duration: None,
            target,
            end_cost: None,
        },
        distribute: None,
        multi_target: None,
        duration: None,
        sub_ability: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    }
}

/// CR 611.2 + CR 514.2: Recover a duration phrase embedded mid-predicate (not at
/// the trailing edge `strip_trailing_duration` scans). Granted combat
/// restrictions place the timing phrase before the restriction body —
/// "can't be blocked this turn except by <filter>" — so the marker is interior.
/// Scanned at word boundaries via a nom combinator so "this turn"/"this combat"
/// matches a complete phrase, never an arbitrary substring. Returns `None` when
/// no recognized interior duration phrase is present.
fn embedded_restriction_duration(lower: &str) -> Option<Duration> {
    // The phrase→`Duration` mapping is owned by the single duration grammar
    // (`oracle_nom/duration.rs`); this helper owns only the interior
    // word-boundary scan position.
    let (_, duration, _) = nom_primitives::scan_preceded(lower, parse_duration)?;
    Some(duration)
}

fn build_restriction_clause(
    application: SubjectApplication,
    predicate: &str,
) -> Option<ParsedEffectClause> {
    let normalized = deconjugate_verb(predicate);
    let (predicate, duration) = super::strip_trailing_duration(&normalized);
    // CR 701.32a + CR 904.9 + CR 608.2c + CR 611.2a: a trailing "that
    // turn" on a restriction predicate is the anaphoric extra-turn window
    // (All in Good Time: "Schemes can't be set in motion that turn"). The
    // generic duration table has no bare-"that turn" production — it would
    // amputate "Skip the untap step of that turn" — so the restriction path
    // resolves it here, where the corpus holds exactly one shape. The window
    // binds the granted turn at resolve (the anaphor's antecedent is this
    // chain's grant) instead of arming on the controller's next untap.
    let deperioded = predicate.trim_end_matches('.');
    let (predicate, duration) = match duration {
        Some(_) => (predicate, duration),
        None => {
            let lower_candidate = deperioded.to_lowercase();
            match ends_with_that_turn_window(&lower_candidate) {
                Some(_) => (
                    deperioded[..deperioded.len() - " that turn".len()].trim_end(),
                    Some(Duration::UntilEndOfGrantedTurn { turn: None }),
                ),
                None => (predicate, None),
            }
        }
    };
    let lower = predicate.to_lowercase();

    // CR 702.18a + CR 109.5: a duration-scoped "can't be the target [of ...]"
    // grant on a subject/target (Vines of Vastwood: "target creature can't be the
    // target of spells or abilities your opponents control this turn"). See
    // `cant_be_targeted_effect_grant` for why the opponent-scoped form is not
    // Hexproof.
    if let Some(scope) = crate::parser::oracle_keyword::classify_cant_be_targeted(&lower) {
        let static_def = StaticDefinition::continuous()
            .affected(static_affected_for_application(&application))
            .modifications(vec![cant_be_targeted_effect_grant(scope)])
            .description(predicate.to_string());
        return Some(ParsedEffectClause {
            history: Vec::new(),
            damage_source_subject: None,
            head_text: None,
            optional_targeting: false,
            unlowered_guard: None,
            linked_exile_return: None,
            effect: Effect::GenericEffect {
                static_abilities: vec![static_def],
                duration: duration.clone(),
                target: application.target,
                end_cost: None,
            },
            duration,
            sub_ability: None,
            distribute: None,
            multi_target: None,
            condition: None,
            optional: false,
            unless_pay: None,
            entry_onset: ContinuousEffectOnset::WhenFollowed,
        });
    }

    // CR 508.1c + CR 109.5 + CR 611.2 + CR 608.2c: "<subject> can't attack you[
    // or planeswalkers you control]" — a recipient-local, CONTROLLER-RELATIVE
    // attack prohibition. `parse_restriction_modes` declines it, because its
    // `all_consuming` mode list has no production for the defended-scope tail,
    // so without this branch the whole clause becomes `Effect::Unimplemented`.
    //
    // Which half of CR 109.5 authorizes the latch: its FIRST sentence ("you"
    // refers to the object's controller) is the operative one. Its "For a
    // static ability, this is the current controller of the object it's on"
    // sentence is INAPPLICABLE here, because the continuous effect this clause
    // becomes is generated by the resolution of a spell (CR 611.2) rather than
    // by a static ability printed on the recipient. That distinction is the
    // whole reason "you" latches to the player who resolved the spell instead
    // of tracking each recipient's current controller; the stamp site that
    // performs the latch is `game/effects/effect.rs::resolve`, annotated there
    // as CR 109.5 + CR 508.1c + CR 611.2c. The row that discriminates the two
    // readings is
    // `promise_of_loyalty.rs::keeper_still_cannot_attack_original_caster_after_control_change`:
    // forcing that stamp's guard false makes it fail.
    //
    // The general rule this encodes, not the card: a recipient-local
    // prohibition whose defended scope is controller-relative must be emitted
    // as a nested `GrantStaticAbility { affected: SelfRef }`, because that is
    // the only shape with a per-recipient slot for CR 109.5's "you". The
    // resolution-time stamp in `game/effects/effect.rs` latches "you" to the
    // installing player, and its six conjuncts (`source_controller.is_none()`,
    // `affected == Some(SelfRef)`, `condition.is_none()`,
    // `modifications.is_empty()`, `attack_defended` satisfying
    // `defended_scope_uses_source_controller_anchor`, and `mode` in
    // {`CantAttack`, `CantAttackOrBlock`}) are satisfied only by this shape.
    // `ContinuousModification::AddStaticMode` manufactures a `SelfRef` static
    // against the recipient with no slot to carry a per-recipient "you".
    //
    // The mandatory `eof` is load-bearing twice: refusing a `None` defended
    // scope leaves the bare "can't attack" to `parse_restriction_modes`, and
    // refusing trailing text this grant shape cannot express declines the
    // "… unless their controller pays" rider (Sivitri, Dragon Master). A
    // trailing "… this turn" / "… this combat" duration is NOT one of the
    // riders `eof` rejects — `strip_trailing_duration` above already peels it
    // before this branch runs, so `eof` never sees it and the grant claims
    // the duration-scoped form too (CR 611.2a: the effect lasts as long as
    // the spell states). See
    // `tests.rs::keeper_dispose_sentence_two_requires_a_bare_defended_scope`'s
    // `DURATION_SCOPED` probe, which measures this directly.
    if let Ok((_, Some(defended))) = terminated(
        preceded(
            tag::<_, _, OracleError<'_>>("can't attack"),
            parse_cant_attack_defended_scope_nom,
        ),
        eof,
    )
    .parse(lower.as_str())
    {
        let affected = static_affected_for_application(&application);
        // Exhaustive on the subject filter's kind, with NO wildcard, so a new
        // `TargetFilter` variant forces an explicit fixed-vs-live adjudication
        // here rather than silently joining whichever side it was listed under.
        let subject_set_is_fixed = match &affected {
            // CR 608.2c: an anaphorically- or specifically-fixed subject names
            // a set the preceding instruction determined; CR 611.2c's FIRST
            // sentence then applies, because an ability grant IS a
            // characteristic modification (CR 613.1f, layer 6). Freezing the
            // set is correct here, and is what delivers Promise of Loyalty's
            // "a vow counter moved to another creature does not bind it".
            //
            // `ParentTarget` is listed first because it is what this seam
            // receives: `static_affected_for_application` returns
            // `TargetFilter::ParentTarget` only when
            // `application.target.is_some() || application.inherits_parent`,
            // and for an "Each of those <type>" subject both are false, so it
            // returns `application.affected` — which the subject parser has
            // already set to `ParentTarget`. The `TrackedSet` form appears only
            // when a prior clause satisfied
            // `oracle_effect::publishes_tracked_set_from_resolution` and the
            // chain assembler rewrote the anaphor. Both install identically at
            // runtime: `register_transient_effect`'s
            // `Some(ParentTarget) if ability.targets.is_empty()` arm reads
            // `state.chain_tracked_set_id` directly, and the `TrackedSet` form
            // reaches the same members through `resolve_tracked_set_sentinel`.
            TargetFilter::ParentTarget
            | TargetFilter::TrackedSet { .. }
            | TargetFilter::SelfRef
            // CR 108.3 + CR 508.1d: per-member owner anchor — no subject
            // grammar emits it, but if one ever did, its set would be the
            // fixed anaphoric set, consistent with the per-member grafts
            // `force_attack::resolve` installs.
            | TargetFilter::AffectedObjectOwner
            | TargetFilter::SpecificObject { .. } => true,

            // DEFERRED — broadcast subject, whose affected set must stay LIVE.
            // CR 611.2c's SECOND sentence: an effect that grants no ability
            // "modifies the rules of the game, so it can affect objects that
            // weren't affected when that continuous effect began", which is
            // exactly what Chronomantic Escape's printed ruling says. The grant
            // shape above would FREEZE the set and ship a rules-incorrect fix.
            // The engine's mechanism for this axis exists — the
            // `MustAttackAwayFromSource` branch of `register_transient_effect`
            // keeps the filter intact on ONE transient effect — but extending
            // it to `CantAttack` is `game/effects/effect.rs` work for a
            // different issue. Cards: Chronomantic Escape, Web of Inertia; both
            // keep their `Effect::Unimplemented` and stay honestly uncovered.
            TargetFilter::Typed(_) => false,

            // DEFERRED — player-scoped subject. "…they can't attack you this
            // combat" restricts a PLAYER (CR 508.1c), not objects, and an
            // object-local `StaticMode::CantAttack` cannot express it. Card:
            // Champions of Minas Tirith. Most of the remaining variants are
            // player references or event/replacement references with no
            // fixed object set at parse time, but not all — `AttachedTo`,
            // `AmassedArmy`, `ChosenCard`, `ExiledBySource`, `LastCreated`,
            // `TrackedSetFiltered`, and `ChoiceAssignment { side: Objects }`
            // are fixed object references whose fixed-vs-live adjudication
            // for THIS branch has not been made (`TrackedSetFiltered`'s sibling `TrackedSet` sits in the fixed
            // arm above and `additive_type_subject_application` treats the two
            // identically as an anaphoric subject kind, but that does not by
            // itself settle whether this branch's freeze-vs-broadcast choice
            // is correct for `TrackedSetFiltered` too). Fail-closed keeps this
            // honest: every one of these declines to `Effect::Unimplemented`
            // rather than silently landing on the wrong side.
            TargetFilter::None
            | TargetFilter::Any
            | TargetFilter::Player
            | TargetFilter::Controller
            | TargetFilter::SourceController
            | TargetFilter::ControllerAndControlledPermanents { .. }
            | TargetFilter::Opponent
            | TargetFilter::GrantingObject { .. }
            | TargetFilter::SourceOrPaired
            | TargetFilter::Not { .. }
            | TargetFilter::Or { .. }
            | TargetFilter::And { .. }
            | TargetFilter::StackAbility { .. }
            | TargetFilter::StackSpell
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
            | TargetFilter::ParentTargetSlot { .. }
            | TargetFilter::DeclaredPlayer { .. }
            | TargetFilter::ParentTargetController
            | TargetFilter::ParentTargetOwner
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
        };
        if subject_set_is_fixed {
            // CR 613.1f: the grant is an ability-adding effect, applied in
            // layer 6. CR 611.2a/611.2b: the outer definition carries the
            // peeled duration, so a "for as long as it has a vow counter on it"
            // phrase keeps being re-evaluated per counter edit.
            let granted = StaticDefinition::new(StaticMode::CantAttack)
                .affected(TargetFilter::SelfRef)
                .attack_defended(Some(defended))
                .resolution_installed();
            let installer = StaticDefinition::continuous()
                .affected(affected)
                .modifications(vec![ContinuousModification::GrantStaticAbility {
                    definition: Box::new(granted),
                }])
                .description(predicate.to_string());
            return Some(ParsedEffectClause {
                history: Vec::new(),
                damage_source_subject: None,
                head_text: None,
                optional_targeting: false,
                unlowered_guard: None,
                linked_exile_return: None,
                effect: Effect::GenericEffect {
                    static_abilities: vec![installer],
                    duration: duration.clone(),
                    // Passed through, not re-decided: both sibling emissions in
                    // this function do the same. For an "Each of those <type>"
                    // subject it is measured `None`; for an inherited or
                    // targeted subject — which reaches the `ParentTarget` arm
                    // above through `static_affected_for_application` — it is
                    // the declaration `transient_bound_filters` binds against.
                    target: application.target,
                    end_cost: None,
                },
                duration,
                sub_ability: None,
                distribute: None,
                multi_target: None,
                condition: None,
                optional: false,
                unless_pay: None,
                entry_onset: ContinuousEffectOnset::WhenFollowed,
            });
        }
    }

    // CR 508.1d / CR 509.1a: Restriction predicates for attack/block/target.
    // Compound restrictions ("can't attack or block") produce multiple StaticDefinition entries.
    let modes = parse_restriction_modes(&lower)?;

    // CR 502.3: "doesn't untap during its controller's next untap step" —
    // override duration to UntilControllerNextUntapStep when the predicate
    // contains "next untap step". Also inject AddStaticMode modification so
    // the transient continuous effect system can enforce it.
    let has_next_untap = normalized.to_lowercase().contains("next untap step")
        || predicate.to_lowercase().contains("next untap step");
    let affected = static_affected_for_application(&application);
    let duration = if has_next_untap && modes.iter().any(|m| matches!(m, StaticMode::CantUntap)) {
        // CR 502.3 + CR 611.2a: over a population the declared player controls
        // ("creatures and lands target opponent controls"), "their" / "that
        // player's" names that player, so the untap step is theirs.
        let player = if filter_references_target_player(&affected) {
            PlayerScope::Target
        } else {
            PlayerScope::Controller
        };
        Some(Duration::UntilNextStepOf {
            step: Phase::Untap,
            player,
        })
    } else {
        duration
    };

    // CR 611.2 + CR 509.1b: A duration phrase can sit mid-predicate rather than
    // trailing — "can't be blocked this turn except by <filter>" (Fast //
    // Furious) — so `strip_trailing_duration` (which only matches a suffix) left
    // `duration` as None. Recover the embedded "this turn"/"this combat" marker
    // so the granted restriction is correctly scoped; without it the static
    // would persist indefinitely. Only fills an unset duration, so a trailing
    // phrase the strip already captured is never overridden.
    let duration = duration.or_else(|| embedded_restriction_duration(&lower));

    // CR 508.1b/c: CantBeAttacked is a restriction on a permanent destination.
    // Player-scoped protection ("you", or the bare "Players" subject's
    // unscoped `Typed(empty)` form) requires its own rule handling.
    if modes.contains(&StaticMode::CantBeAttacked) {
        let subject = application.target.as_ref().unwrap_or(&application.affected);
        let bare_players = matches!(
            subject,
            TargetFilter::Typed(t)
                if t.type_filters.is_empty() && t.controller.is_none() && t.properties.is_empty()
        );
        if bare_players || subject.is_player_scope() {
            return None;
        }
    }
    // CR 119.7 + CR 119.8 + CR 104.2b + CR 104.3b + CR 305.1: Player-scoped
    // life, game-state, and land-play restriction modes (Everybody Lives!:
    // "Players can't lose life this turn and players can't lose the game or
    // win the game this turn."; Pardic Miner's activated form is target-
    // scoped and routes through the `target.is_some()` branch — but the
    // bare-subject sentence form "Players can't play lands" still needs
    // player-fan-out, so `CantPlayLand` participates here too.) These modes
    // must bind to actual players, not be broadcast over battlefield
    // permanents. Rewrite an unscoped `Typed(empty)` affected filter — the
    // canonical form produced by the bare "Players" subject — to
    // `TargetFilter::Player` so `register_transient_effect` fans the modes
    // out as per-player TCEs.  Controller-scoped subjects ("you") already
    // produce `TargetFilter::Controller`, which the resolver routes to
    // `SpecificPlayer { id: controller }` without further intervention.
    let all_modes_are_player_scoped =
        !modes.is_empty() && modes.iter().all(StaticMode::is_player_restriction);
    let affected = if all_modes_are_player_scoped {
        match &affected {
            TargetFilter::Typed(t) if t.type_filters.is_empty() && t.controller.is_none() => {
                TargetFilter::Player
            }
            _ => affected,
        }
    } else {
        affected
    };
    let static_abilities = modes
        .into_iter()
        .map(|mode| {
            // CR 509.1b + CR 611.2c: a population that can't block the source is
            // carried by the source, so later creatures are covered.
            let (mode, affected) = match source_cant_be_blocked_by_population(&mode, &affected) {
                Some(dual) => (dual, TargetFilter::SelfRef),
                None => (mode, affected.clone()),
            };
            let mut def = StaticDefinition::new(mode.clone())
                .affected(affected)
                .description(predicate.to_string());
            // CR 613.2 layer 6 + CR 509.1b (issue #327): Combat/untap restriction
            // modes granted to a target need AddStaticMode so the layer system
            // propagates them onto the granted creature's `static_definitions`
            // — without it, the transient continuous effect carries empty
            // modifications and the runtime block / attack check never sees
            // the rule. Unconditional on duration: a leading "Until your
            // next turn, ..." clause is duration-stripped by `peel_clause`
            // before `build_restriction_clause` runs, so `duration` here can
            // be `None` even when the restriction is duration-scoped — the
            // peeled duration is reapplied via `with_clause_duration` on the
            // outer clause. The injection is intrinsic to the mode, not the
            // duration: intrinsic statics never reach this grant path
            // (`build_restriction_clause` is the subject-predicate route).
            if static_mode_needs_grant_propagation(&mode) {
                def = def.modifications(vec![ContinuousModification::AddStaticMode {
                    mode: mode.clone(),
                }]);
            }
            def
        })
        .collect();

    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::GenericEffect {
            static_abilities,
            duration: duration.clone(),
            target: application.target,
            end_cost: None,
        },
        duration,
        sub_ability: None,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

fn build_defender_attack_continuous_compound(
    application: &SubjectApplication,
    predicate_text: &str,
) -> Option<Vec<StaticDefinition>> {
    // CR 702.3b + CR 510.1a + CR 101.1 + CR 611.2c: A resolved ability can grant one
    // targeted creature multiple continuous pieces at once: characteristics
    // (haste), a defender attack rule exception, and toughness-based damage
    // assignment. Split only the grammar that contains the defender exception so
    // ordinary keyword lists continue through the shared continuous parser.
    let segments = split_continuous_compound_segments(predicate_text);
    if segments.len() < 2
        || !segments
            .iter()
            .any(|segment| is_can_attack_despite_defender_predicate(&segment.to_lowercase()))
    {
        return None;
    }

    let affected = static_affected_for_application(application);
    let mut static_abilities = Vec::new();

    for segment in segments {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        let lower = segment.to_lowercase();
        // THE CALL-SITE CHOICE. This calls the ALL-CONSUMING entry point, not the
        // bare `parse_defender_exception_predicate`. Revert it to the bare adapter
        // and this loop pushes an unconditioned `CanAttackWithDefender` for a
        // segment carrying trailing text — the issue #8785 defect shape on this
        // production. Guarded by
        // `two_defender_segments_in_one_compound_keep_the_all_consuming_policy_at_the_loop`,
        // which is a SEPARATE test from the gate's because the GATE above runs
        // `is_can_attack_despite_defender_predicate`, a DIFFERENT call site of a
        // DIFFERENT function: mutating this loop leaves the gate's test green.
        //
        // The branch is not an optimization: the fallback below is
        // `parse_continuous_modifications`, which for this exact grammar returns
        // `[AddKeyword(Defender)]` — the INVERSE of the printed clause.
        if let Some(class) = defender_exception::defender_exception_predicate_all_consuming(&lower)
        {
            let mut def = StaticDefinition::new(StaticMode::CanAttackWithDefender)
                .affected(affected.clone())
                .modifications(vec![ContinuousModification::AddStaticMode {
                    mode: StaticMode::CanAttackWithDefender,
                }])
                .description(segment.to_string());
            // NEVER an unconditioned CanAttackWithDefender for an interposed line —
            // that is the issue #8785 defect shape. The CONDITION comes from the
            // classification of the SAME string the `description` carries. Guarded by
            // `walking_bulwark_comma_compound_carries_the_anchored_condition`.
            if let Some(condition) = class.permission_condition() {
                def = def.condition(condition);
            }
            static_abilities.push(def);
            continue;
        }

        let modifications = parse_continuous_modifications(segment);
        if modifications.is_empty() {
            return None;
        }
        static_abilities.push(
            StaticDefinition::continuous()
                .affected(affected.clone())
                .modifications(modifications)
                .description(segment.to_string()),
        );
    }

    (!static_abilities.is_empty()).then_some(static_abilities)
}

fn split_continuous_compound_segments(predicate_text: &str) -> Vec<&str> {
    predicate_text
        .trim()
        .trim_end_matches('.')
        .split(',')
        .map(|segment| strip_leading_conjunction(segment.trim()))
        .collect()
}

fn strip_leading_conjunction(segment: &str) -> &str {
    let lower = segment.to_lowercase();
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("and ").parse(lower.as_str()) {
        let consumed = lower.len() - rest.len();
        return segment[consumed..].trim_start();
    }
    segment
}

/// CR 702.18a + CR 109.5 + CR 611.2: the modification a resolving effect grants
/// for "<subject> can't be the target of spells or abilities [your opponents
/// control]".
///
/// The blanket form is Shroud (CR 702.18a). The opponent-scoped form is NOT
/// Hexproof: Hexproof is the permanent's own ability, so its "your" is the
/// permanent's controller (CR 702.11b), whereas the effect's "your" is the
/// controller of the spell or ability that created it (CR 109.5). Vines of
/// Vastwood's ruling: cast on an opponent's creature, that player can't target
/// their own creature. The scoped `CantBeTargeted` is grafted onto the
/// recipient anchored to the granting controller (`layers.rs`
/// `static_mode_needs_source_controller_anchor`).
pub(crate) fn cant_be_targeted_effect_grant(
    scope: crate::parser::oracle_keyword::CantBeTargetedScope,
) -> ContinuousModification {
    match scope {
        crate::parser::oracle_keyword::CantBeTargetedScope::AnyPlayer => {
            ContinuousModification::AddKeyword {
                keyword: crate::types::keywords::Keyword::Shroud,
            }
        }
        crate::parser::oracle_keyword::CantBeTargetedScope::OpponentsOnly => {
            ContinuousModification::AddStaticMode {
                mode: StaticMode::CantBeTargeted {
                    who: crate::types::statics::ProhibitionScope::Opponents,
                },
            }
        }
    }
}

// CR 613.2 layer 6 + CR 509.1b: Combat / untap restriction modes granted
// to a target need `AddStaticMode` so the layer system propagates them
// onto the granted creature's `static_definitions`.
// CR 119.7 + CR 119.8 + CR 104.2b + CR 104.3b: Player-scoped life and
// game-state restriction modes (Everybody Lives!, Skullcrack, Teferi's
// Protection-style life locks scoped at the spell layer) must also carry
// `AddStaticMode` so the transient continuous effect system propagates
// them through to runtime queries — without this, the resolver creates a
// TCE with empty modifications and `player_has_cant_lose` /
// `player_has_cant_gain_life` never see it.
pub(crate) fn static_mode_needs_grant_propagation(mode: &StaticMode) -> bool {
    // CR 305.1 + CR 611.1: Player-scoped land-play prohibition (Pardic Miner,
    // Turf Wound, Solfatara, Moonhold: "Target player can't play lands this
    // turn"). Without `AddStaticMode`, the resolver registers a transient
    // continuous effect with empty modifications and
    // `player_has_static_other(..., "CantPlayLand")` never observes it.
    // Mirrors the player-scoped life/game prohibitions below for the
    // named-string ("Other") family. Other `Other(...)` modes (CantBeSacrificed,
    // CantBeEnchanted, etc.) intentionally remain object-scoped and are
    // checked via `object_has_static_other` rather than transient TCEs.
    if matches!(mode, StaticMode::Other(name) if name == "CantPlayLand") {
        return true;
    }
    matches!(
        mode,
        StaticMode::CantBlock
            | StaticMode::CantAttack
            | StaticMode::CantAttackOrBlock
            | StaticMode::CantCrew
            // CR 702.122a / CR 702.171a / CR 702.184c: a granted crew/saddle/station power modifier (e.g. Stoic
            // Star-Captain's "Each creature you control crews … as though its power
            // were 2 greater") must propagate onto the affected creatures so the
            // crew/saddle power summation observes it via active_static_definitions.
            | StaticMode::CrewContribution { .. }
            | StaticMode::CantBeAttacked
            | StaticMode::CantBeBlocked
            | StaticMode::CantBeBlockedBy { .. }
            | StaticMode::CantBeBlockedExceptBy { .. }
            | StaticMode::CantUntap
            // CR 702.26a + CR 101.2: the phase-in lock is granted to the parent
            // ability's chosen target ("It can't phase in …"), so it must
            // propagate onto that permanent's `static_definitions` as a
            // `SpecificObject` transient grant — without `AddStaticMode` the TCE
            // carries empty modifications and the phase-in gate never sees it.
            | StaticMode::CantPhaseIn
            | StaticMode::CantGainLife
            | StaticMode::CantLoseLife
            | StaticMode::CantLoseTheGame
            | StaticMode::CantWinTheGame
            // CR 701.19c: CantBeRegenerated is granted to a target/anaphor creature
            // and must propagate onto its `static_definitions` so the regen-shield
            // bypass in replacement.rs::destroy_applier observes it via
            // active_static_definitions.
            | StaticMode::CantBeRegenerated
            // CR 701.32a + CR 904.9: CantSetSchemeInMotion is granted to the
            // scheme subject and must propagate onto its `static_definitions`
            // as an `AddStaticMode` transient grant — without it the TCE
            // carries empty modifications and the archenemy gate never sees it.
            | StaticMode::CantSetSchemeInMotion
            // CR 702.18a / CR 702.11b / CR 109.5: CantBeTargeted is granted to
            // a subject/target creature and must propagate onto its
            // `static_definitions` so the targeting check in `targeting.rs::can_target`
            // observes it via active_static_definitions.
            | StaticMode::CantBeTargeted { .. }
            // CR 509.1b: a granted "can't block <object>" whitelist must
            // propagate onto the recipient's static_definitions, or the
            // declaration check never sees it (a resolving effect's grant, e.g.
            // Immortal Obligation; printed attached restrictions are hosted on
            // their source instead).
            | StaticMode::BlockRestriction { .. }
            // CR 611.2c + CR 101.2: a resolved "can't be countered" grant is
            // read live off the transient effect by the counter resolvers, so
            // the TCE must carry the mode as a modification.
            | StaticMode::CantBeCountered
    )
}

/// One verb-phrase atom of a "can't …" restriction list, mapped to the
/// `StaticMode`(s) it denies.
///
/// The negation prefix and list separators are owned by
/// [`parse_restriction_modes`]; atoms never re-encode "can't". Compound
/// Oracle wordings ("can't attack, block, or crew Vehicles" — Bound in Gold;
/// "can't block or be blocked"; "can't be equipped or enchanted") are list
/// compositions of these atoms, never enumerated permutations — each
/// compound emits exactly its members' modes (so "equipped or enchanted"
/// does NOT collapse to a CantBeAttached superset; Fortifications are
/// excluded by the Oracle wording).
fn parse_restriction_list_atom(input: &str) -> OracleResult<'_, Vec<StaticMode>> {
    alt((
        // CR 508.1d: attack restriction.
        value(vec![StaticMode::CantAttack], tag("attack")),
        // CR 509.1b: "block this creature" / "block ~" / "block it" restricts
        // the subject against one attacker, the source. `SelfRef` is the source
        // of the ability; `snapshot_transient_modifications` pins it at
        // resolution. Must precede the bare "block" atom.
        value(
            vec![cant_block_object_mode(TargetFilter::SelfRef)],
            (
                tag("block "),
                alt((tag("this creature"), tag("~"), tag("it"))),
            ),
        ),
        // CR 509.1a: block restriction.
        value(vec![StaticMode::CantBlock], tag("block")),
        // CR 509.1a: "be blocked [this turn]". Followed-by-filter forms
        // ("… except by <filter>", "… by <filter>") fail the outer
        // all_consuming list and fall through to their dedicated arms.
        value(
            vec![StaticMode::CantBeBlocked],
            (tag("be blocked"), opt(tag(" this turn"))),
        ),
        // CR 508.1b/c: an attack destination restriction. Qualified forms
        // leave a remainder and fail the outer all_consuming list.
        value(vec![StaticMode::CantBeAttacked], tag("be attacked")),
        // CR 701.21: sacrifice prohibition.
        value(
            vec![StaticMode::Other("CantBeSacrificed".to_string())],
            tag("be sacrificed"),
        ),
        // CR 702.5: aura attachment prohibition. The bare "enchanted"
        // alternate covers the elided-"be" second leg of "can't be equipped
        // or enchanted" (the negation and "be" distribute over the list).
        value(
            vec![StaticMode::Other("CantBeEnchanted".to_string())],
            (
                alt((tag("be enchanted"), tag("enchanted"))),
                opt(tag(" by other auras")),
            ),
        ),
        // CR 702.6: equipment attachment prohibition.
        value(
            vec![StaticMode::Other("CantBeEquipped".to_string())],
            tag("be equipped"),
        ),
        // CR 101.2: "be countered" overrides counterspell effects; the
        // subject path owns the "spells you control" / "green spells you
        // control" grammar.
        value(vec![StaticMode::CantBeCountered], tag("be countered")),
        // CR 701.27: transform prohibition (e.g., Immerwolf).
        value(
            vec![StaticMode::Other("CantTransform".to_string())],
            tag("transform"),
        ),
        // CR 702.122d: "crew [Vehicles]".
        value(
            vec![StaticMode::CantCrew],
            (tag("crew"), opt(tag(" vehicles"))),
        ),
        // CR 702.26a + CR 101.2: "phase in" prohibition (The Pandorica: "It
        // can't phase in for as long as ~ remains tapped"). The negation prefix
        // and any trailing "for as long as …" duration are owned by the caller
        // (`parse_restriction_modes` / `strip_trailing_duration`); this atom
        // matches only the bare verb phrase.
        value(vec![StaticMode::CantPhaseIn], tag("phase in")),
    ))
    .parse(input)
}

/// CR 509.1b: the "can't block <object>" predicate — negation, then the object
/// read by the single block-object authority. Self-object forms ("block
/// ~/this creature/it") are owned by [`parse_restriction_list_atom`], which
/// runs first and lowers them to `Not(SelfRef)`; the object authority leaves
/// self-object rejection to its callers and currently returns `Err` for each of
/// these forms, which `parse_restriction_modes_cant_block_object_declines` pins.
/// A trailing rider is left for the caller's all_consuming.
fn parse_cant_block_object_predicate(input: &str) -> OracleResult<'_, TargetFilter> {
    preceded(
        alt((tag("can't block "), tag("cannot block "))),
        parse_block_object_filter,
    )
    .parse(input)
}

/// The negation applies to the entire comma/or-separated list.
fn parse_bare_restriction_modes(input: &str) -> OracleResult<'_, Vec<StaticMode>> {
    map(
        preceded(
            alt((tag("can't "), tag("cannot "))),
            separated_list1(
                alt((tag(", or "), tag(", "), tag(" or "))),
                parse_restriction_list_atom,
            ),
        ),
        |modes| modes.concat(),
    )
    .parse(input)
}

/// Parse restriction predicates into one or more `StaticMode` variants.
/// Handles simple ("can't block") and compound ("can't attack or block") patterns.
pub(crate) fn parse_restriction_modes(lower: &str) -> Option<Vec<StaticMode>> {
    // Qualified predicates leave a remainder and reach their dedicated arms.
    if let Ok((_, modes)) =
        all_consuming(terminated(parse_bare_restriction_modes, opt(tag(".")))).parse(lower)
    {
        return Some(modes);
    }
    // CR 701.19c: "~ can't be regenerated" — marks the subject so regeneration
    // shields are not applied. Backstop for the "cannot" phrasing and any caller
    // that routes through the generic " can't " / " cannot " split before
    // reaching the dedicated arm in `try_parse_subject_restriction_clause`.
    // Kept outside the atom list: it tolerates a trailing period.
    if parse_cant_be_regenerated_predicate(lower.trim()).is_ok() {
        return Some(vec![StaticMode::CantBeRegenerated]);
    }
    // CR 509.1b + CR 611.2: "can't be blocked [this turn] except by <filter>" —
    // granted evasion restriction (Fast // Furious: "It can't be blocked this turn
    // except by Vehicles or by creatures with haste."). The duration phrase can
    // sit mid-predicate ("blocked this turn except by …"), so it is not removed by
    // the trailing-duration strip; absorb the optional " this turn" here between
    // "blocked" and "except by". The filter is classified by the same
    // `classify_block_exception` authority the printed/static evasion path uses, so
    // "Vehicles or by creatures with haste" lowers to the full quality `Or`.
    if let Ok((except_text, _)) = (
        alt((
            tag::<_, _, OracleError<'_>>("can't be blocked"),
            tag("cannot be blocked"),
        )),
        opt(tag::<_, _, OracleError<'_>>(" this turn")),
        tag(" except by "),
    )
        .parse(lower)
    {
        // Fail closed on a dropped disjunct (see `classify_block_exception`):
        // `None` here declines the whole predicate rather than publishing a
        // whitelist narrower than the printed one.
        return Some(vec![StaticMode::CantBeBlockedExceptBy {
            kind: classify_block_exception(except_text)?,
        }]);
    }
    // CR 509.1b: "can't be blocked by <filter>" — blocker restriction
    if let Ok((by_rest, _)) = alt((
        tag::<_, _, OracleError<'_>>("can't be blocked by "),
        tag("cannot be blocked by "),
    ))
    .parse(lower)
    {
        let filter_text = by_rest.trim_end_matches('.').trim_end_matches(" this turn");
        // CR 105.4 + CR 608.2c (issue #327): Try the "of the chosen / of that"
        // qualifier parser first so "creatures of that color" lowers to a
        // typed filter with `FilterProp::IsChosenColor`. The plain
        // `parse_type_phrase_folding` would silently drop the trailing qualifier and
        // leave the filter as a bare-creature match, making the restriction
        // accept ALL creatures rather than only those of the chosen color.
        let filter_tp = TextPair::new(filter_text, filter_text);
        // CR 509.1b + CR 608.2c (issue #10364): the whole tail after "by " is the
        // blocker filter, so read it with the union-folding reader - "creatures
        // with power 2 or less and/or Walls" (Doorman) closes its first leg on
        // the power suffix, which the leg grammar's own early union loop runs
        // before and therefore never folds.
        let phrase = match parse_chosen_qualifier_subject(&filter_tp) {
            Some(chosen) => BlockFilterPhrase::from_whole_phrase_filter(chosen),
            None => parse_block_filter_phrase(filter_text),
        };
        match phrase {
            BlockFilterPhrase::Filter { filter, .. } => {
                return Some(vec![StaticMode::CantBeBlockedBy { filter }]);
            }
            // Coverage honesty: a printed disjunct no leg grammar could read.
            // Declining the whole predicate routes the clause to the
            // Unimplemented/gap fallback instead of publishing a restriction
            // narrower than the printed one.
            BlockFilterPhrase::DroppedDisjunct => return None,
            // Pre-existing fall-through: the tail after "by " named no filter at
            // all, so the later arms get their try at this predicate.
            BlockFilterPhrase::Unconstrained => {}
        }
    }
    // CR 509.1b: "<subject> can't block <object>" is the whitelist "can block
    // only attackers that are not <object>", for every caller of this shared
    // function — a source-hosted attached restriction (Burden of Proof's
    // "can't block Detectives", peeled by `split_trailing_restriction_conjunct`)
    // and a resolving effect's grant alike. Whole phrase or decline: a
    // trailing rider ("unless …") or the symmetric "or be blocked by"
    // conjunction leaves the arm.
    if let Ok((_, object)) =
        all_consuming(terminated(parse_cant_block_object_predicate, opt(tag(".")))).parse(lower)
    {
        return Some(vec![cant_block_object_mode(object)]);
    }
    // CR 702.18a / CR 702.11b / CR 109.5: "can't be the target of spells or abilities [your opponents control]"
    // is modeled as `CantBeTargeted { who }` (propagated onto the subject via `AddStaticMode`
    // and enforced in `can_target`).
    if let Some(scope) = crate::parser::oracle_keyword::classify_cant_be_targeted(lower) {
        let who = match scope {
            crate::parser::oracle_keyword::CantBeTargetedScope::AnyPlayer => {
                crate::types::statics::ProhibitionScope::AllPlayers
            }
            crate::parser::oracle_keyword::CantBeTargetedScope::OpponentsOnly => {
                crate::types::statics::ProhibitionScope::Opponents
            }
        };
        return Some(vec![StaticMode::CantBeTargeted { who }]);
    }
    // CR 119.7: "can't gain life" — a player can't make their life total increase.
    if all_consuming(alt((
        tag::<_, _, OracleError<'_>>("can't gain life"),
        tag("cannot gain life"),
    )))
    .parse(lower)
    .is_ok()
    {
        return Some(vec![StaticMode::CantGainLife]);
    }
    // CR 701.32a + CR 904.9: "can't be set in motion" — schemes can't be set
    // in motion (All in Good Time). Runs on the duration-stripped predicate;
    // the "that turn" tail is resolved to the extra-turn window by the
    // anaphoric-window branch in `build_restriction_clause` before this.
    if all_consuming(alt((
        tag::<_, _, OracleError<'_>>("can't be set in motion"),
        tag("cannot be set in motion"),
    )))
    .parse(lower)
    .is_ok()
    {
        return Some(vec![StaticMode::CantSetSchemeInMotion]);
    }
    // CR 305.1 + CR 611.1: "can't play lands" — a player can't take the land-play
    // special action (CR 305.1). This is the player-scoped prohibition shared by
    // the static form ("Players can't play lands", Worms of the Earth — CR 113.3d)
    // and the one-shot continuous-effect form ("Target player can't play lands
    // this turn", Pardic Miner — CR 611.1 + CR 611.2c, generated by an activated
    // ability's resolution rather than a static). The runtime gate lives in
    // `handle_play_land` via `player_has_static_other(state, pid, "CantPlayLand")`.
    //
    // Decomposed into independent negation × verb-phrase axes (CLAUDE.md
    // "Compose nom combinators, don't enumerate permutations") so future
    // related prohibitions can reuse the same negation prefix without
    // re-enumerating the cross-product.
    if all_consuming((
        alt((tag::<_, _, OracleError<'_>>("can't "), tag("cannot "))),
        alt((tag("play lands"), tag("play land cards"))),
    ))
    .parse(lower)
    .is_ok()
    {
        return Some(vec![StaticMode::Other("CantPlayLand".to_string())]);
    }
    // CR 119.8: "can't lose life" — life-loss events are prevented.
    if all_consuming(alt((
        tag::<_, _, OracleError<'_>>("can't lose life"),
        tag("cannot lose life"),
    )))
    .parse(lower)
    .is_ok()
    {
        return Some(vec![StaticMode::CantLoseLife]);
    }
    // CR 104.2b + CR 104.3e + CR 104.3f: "can't lose the game" / "can't win
    // the game" prohibitions. CR 104.2b ("An effect may state that a player
    // wins the game") and CR 104.3e ("An effect may state that a player loses
    // the game") are the rules these restrictions override; CR 104.3f handles
    // the simultaneous-win-and-lose case that Everybody Lives! creates by
    // blocking both outcomes at once. Compound "can't lose the game or win
    // the game" (and the symmetric "win or lose") must be checked before the
    // bare forms — Everybody Lives! prints the compound shape with the
    // negation elided over the conjunction ("can't (lose the game or win the
    // game)"), so the second leg is a bare verb phrase without its own
    // "can't" prefix. The bare "can't lose the game" tag would otherwise
    // short-circuit before the win-leg is recognized.
    {
        let negation = || alt((tag::<_, _, OracleError<'_>>("can't "), tag("cannot ")));
        let lose_the_game = || tag::<_, _, OracleError<'_>>("lose the game");
        let win_the_game = || tag::<_, _, OracleError<'_>>("win the game");
        // Compound: "{neg} lose the game or win the game" or the symmetric
        // "{neg} win the game or lose the game". The negation applies once
        // and distributes over both verbs (English ellipsis).
        if all_consuming(alt((
            (negation(), lose_the_game(), tag(" or "), win_the_game()),
            (negation(), win_the_game(), tag(" or "), lose_the_game()),
        )))
        .parse(lower)
        .is_ok()
        {
            return Some(vec![
                StaticMode::CantLoseTheGame,
                StaticMode::CantWinTheGame,
            ]);
        }
        if all_consuming((negation(), lose_the_game()))
            .parse(lower)
            .is_ok()
        {
            return Some(vec![StaticMode::CantLoseTheGame]);
        }
        if all_consuming((negation(), win_the_game()))
            .parse(lower)
            .is_ok()
        {
            return Some(vec![StaticMode::CantWinTheGame]);
        }
    }
    // CR 302.6: "doesn't untap during [controller's] untap step"
    if alt((
        tag::<_, _, OracleError<'_>>("doesn't untap"),
        tag("don't untap"),
    ))
    .parse(lower)
    .is_ok()
    {
        return Some(vec![StaticMode::CantUntap]);
    }

    None
}

pub(super) fn parse_cant_be_regenerated_predicate(input: &str) -> OracleResult<'_, ()> {
    all_consuming(value(
        (),
        (
            alt((
                tag::<_, _, OracleError<'_>>("can't"),
                tag::<_, _, OracleError<'_>>("can\u{2019}t"),
                tag::<_, _, OracleError<'_>>("cannot"),
            )),
            tag(" be regenerated"),
            opt(tag(" this turn")),
            opt(tag(".")),
        ),
    ))
    .parse(input)
}

/// CR 608.2c + CR 509.1b: recognize a conditional combat restriction whose
/// subject is the bare anaphor `it`. The effect parser may already have peeled
/// the leading condition by the time the subject parser sees the body, so this
/// helper is used at the condition/guard seam to reject an unbound anaphor
/// instead of lowering only its terminal predicate as an unconditional
/// SelfRef restriction. A proven parent target is the authority that makes the
/// same body meaningful, so callers supply that fact rather than guessing from
/// the text.
pub(crate) fn is_unbound_conditional_combat_restriction(text: &str) -> bool {
    let lower = text.to_lowercase();
    let Ok((predicate, _)) = tag::<_, _, OracleError<'_>>("it ").parse(lower.as_str()) else {
        return false;
    };
    let Some(modes) = parse_restriction_modes(predicate.trim()) else {
        return false;
    };
    modes
        .iter()
        .any(|mode| matches!(mode, StaticMode::CantAttack | StaticMode::CantBlock))
}

/// CR 608.2c + CR 119.7: Recognize the anaphoric head of Screaming Nemesis's
/// life-lock rider — "if a player is dealt damage this way, they " — and
/// return the residual predicate ("can't gain life for the rest of the game")
/// for the shared restriction builder. Decomposed into independent pieces per
/// the combinator rule: the leading "if" glue, the "a/any player ... dealt
/// damage this way" anaphor (CR 608.2c "this way" back-reference to the
/// redirect's damage event), and the trailing "they " pronoun. Returns `None`
/// when the head is absent, so the caller falls through to the generic
/// subject/predicate split. The returned slice borrows from `lower`.
fn strip_dealt_damage_this_way_player_anaphor(lower: &str) -> Option<&str> {
    let (rest, _) = (
        tag::<_, _, OracleError<'_>>("if "),
        alt((tag("a player"), tag("any player"))),
        tag(" is dealt damage this way, "),
        tag("they "),
    )
        .parse(lower)
        .ok()?;
    Some(rest)
}

fn extract_pump_modifiers(
    modifications: &[crate::types::ability::ContinuousModification],
) -> Option<(PtValue, PtValue)> {
    let mut power = None;
    let mut toughness = None;

    for modification in modifications {
        match modification {
            crate::types::ability::ContinuousModification::AddPower { value } => {
                power = Some(PtValue::Fixed(*value));
            }
            crate::types::ability::ContinuousModification::AddToughness { value } => {
                toughness = Some(PtValue::Fixed(*value));
            }
            _ => return None,
        }
    }

    Some((power?, toughness?))
}

/// CR 701.15b + CR 611.2a: the goad designation a resolving effect installs
/// on its affected objects. The goader is the installing effect's controller,
/// and the designation lasts for the duration the effect carries.
fn goaded_designation_installer(affected: TargetFilter) -> StaticDefinition {
    StaticDefinition::continuous()
        .affected(affected)
        .modifications(vec![ContinuousModification::AddStaticMode {
            mode: StaticMode::Goaded,
        }])
        .description("goaded".to_string())
}

/// CR 701.15a + CR 611.2a: a goad with a stated duration lasts that long, not until the
/// goader's next turn, so it is installed as the designation instead of `Effect::Goad`.
fn goaded_for_stated_duration(
    affected: TargetFilter,
    duration: Duration,
) -> (Effect, Option<Duration>) {
    let effect = Effect::GenericEffect {
        static_abilities: vec![goaded_designation_installer(affected)],
        duration: Some(duration.clone()),
        target: None,
        end_cost: None,
    };
    (effect, Some(duration))
}

/// The negation that opens a restriction predicate ("can't" / "cannot").
fn restriction_negation(input: &str) -> OracleResult<'_, &str> {
    alt((tag("can't "), tag("cannot "))).parse(input)
}

/// A list separator between two restriction predicates: a join only counts
/// when another negation follows it.
fn restriction_list_join(input: &str) -> OracleResult<'_, &str> {
    terminated(
        alt((tag(", and "), tag(", "), tag(" and "))),
        peek(restriction_negation),
    )
    .parse(input)
}

/// CR 608.2c: a list of whole "can't …" predicates sharing one subject ("it is
/// goaded, can't attack …, and can't block …"); a join requires a following
/// negation, so a conjunction inside a predicate stays in it, and each item
/// keeps its own object grammar for `build_restriction_clause`.
fn parse_restriction_predicate_list(input: &str) -> OracleResult<'_, Vec<&str>> {
    separated_list1(
        restriction_list_join,
        recognize(preceded(
            restriction_negation,
            many_till(anychar, peek(alt((recognize(restriction_list_join), eof)))),
        )),
    )
    .parse(input)
}

/// CR 701.15a: Parse "it's goaded [duration]" / "it is goaded [duration]" copula
/// state-setting clauses. The contraction "it's" fuses the subject pronoun with
/// the copula "is", so `find_predicate_start` cannot split subject from predicate.
/// This helper catches the pattern early and lowers it to `Effect::Goad` with the
/// pronoun-resolved target and an optional trailing duration. When "it" is the
/// chain's object (`ParentTarget`) and a duration is stated, it lowers to the
/// `Goaded` graft for that duration instead.
///
/// The plural copula ("they're goaded <duration>" / "they are goaded
/// <duration>") is the same state assignment over every member of the anaphor's
/// population: it lowers to the `Goaded` graft over `ParentTarget`, and only
/// with a stated duration. After an admitted population producer, the chain
/// parser's grant-narrowing hook (`parse_effect_chain_ir_body`) lowers that
/// `ParentTarget` to the producer's population form (a reveal-until's kept
/// permanents).
///
/// Covers: Jon Irenicus, Shattered One ("it's goaded for the rest of the game"),
/// Vislor Turlough ("it's goaded for as long as they control it"), the
/// non-contracted form ("it is goaded"), Dack Fayden, Helping Hand
/// (plural: "They're goaded for the rest of the game"), and Immortal
/// Obligation (singular, with restrictions: "it is goaded, can't attack you or
/// a permanent you control, and can't block creatures you control" under the
/// chain's stated "for as long as" duration).
fn try_parse_copula_goaded_clause(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    let lower = text.to_lowercase();
    // Strip subject + copula: "it's goaded ..." / "it is goaded ..." /
    // "they're goaded ..." / "they are goaded ...". The pronoun's grammatical
    // number selects the lowering below.
    let (after_subject, number) = terminated(
        alt((
            value(
                AnaphorNumber::Singular,
                alt((tag::<_, _, OracleError<'_>>("it's "), tag("it is "))),
            ),
            value(
                AnaphorNumber::Plural,
                alt((tag("they're "), tag("they\u{2019}re "), tag("they are "))),
            ),
        )),
        tag("goaded"),
    )
    .parse(lower.as_str())
    .ok()?;
    let remainder = after_subject.trim_start().trim_end_matches('.').trim();
    if matches!(number, AnaphorNumber::Singular) {
        if let Ok((_, predicates)) = all_consuming(preceded(
            tag::<_, _, OracleError<'_>>(", "),
            parse_restriction_predicate_list,
        ))
        .parse(remainder)
        {
            return build_goaded_restriction_clause(ctx, predicates);
        }
    }
    // Parse optional trailing duration ("for the rest of the game", "for as long as ...").
    let inline_duration = if remainder.is_empty() {
        // CR 701.15a: Default goad duration is until the goading player's next turn.
        None
    } else {
        // The trailing text must be a *complete*, clause-final duration with
        // nothing left over. A clause like "it's goaded for the rest of the
        // game and draws a card" carries a further conjunct that this helper
        // does not lower — declining (rather than silently dropping the
        // remainder) avoids dishonest coverage and lets the compound fall
        // through to the chained-clause parser.
        let (rest, d) = parse_duration(remainder).ok()?;
        if !rest.trim().is_empty() {
            return None;
        }
        Some(d)
    };
    // The clause shell usually peels the stated duration into the context first.
    let stated_duration = inline_duration
        .clone()
        .or_else(|| ctx.stated_clause_duration.clone());
    let (effect, duration) = match number {
        AnaphorNumber::Singular => {
            let target = resolve_it_pronoun(ctx);
            match stated_duration {
                // CR 608.2c: like the plural arm, only the chain's object anaphor.
                Some(duration) if matches!(target, TargetFilter::ParentTarget) => {
                    goaded_for_stated_duration(target, duration)
                }
                Some(_) | None => (Effect::Goad { target }, inline_duration),
            }
        }
        AnaphorNumber::Plural => {
            // CR 701.15a: a plural copula with no stated duration has no printed
            // card; decline (honest red) rather than guess the default-duration
            // lowering.
            let duration = stated_duration?;
            let application =
                parse_subject_application_for("they", ctx, AnaphorConsumer::AffectedObject)?;
            let affected = static_affected_for_application(&application);
            // CR 608.2c: bind only the population anaphor (ParentTarget); any
            // other referent declines.
            if !matches!(affected, TargetFilter::ParentTarget) {
                return None;
            }
            // CR 701.15a + CR 701.15b + CR 611.2a: "they're goaded <duration>" —
            // the plural copula designates every member of the anaphor's
            // population, goaded by the ability's controller, for the stated
            // duration (CR 101.1: the card's duration overrides the CR 701.15a
            // default).
            goaded_for_stated_duration(affected, duration)
        }
    };
    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect,
        duration,
        sub_ability: None,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

/// CR 701.15b + CR 508.1c + CR 509.1b + CR 611.2b: "it is goaded, can't attack
/// …, and can't block …" is one continuous effect whose parts share the stated
/// duration (Immortal Obligation); the goader and each restriction's "you" are
/// the spell's controller. Declines (honest red) without a stated duration,
/// when "it" is not the chain's object anaphor, or when any conjunct is not a
/// whole restriction `build_restriction_clause` lowers.
fn build_goaded_restriction_clause(
    ctx: &mut ParseContext,
    predicates: Vec<&str>,
) -> Option<ParsedEffectClause> {
    // CR 611.2a + CR 611.2b: decline rather than guess a duration.
    let duration = ctx.stated_clause_duration.clone()?;
    let application = parse_subject_application_for("it", ctx, AnaphorConsumer::AffectedObject)?;
    let affected = static_affected_for_application(&application);
    // CR 608.2c: bind only the chain's object anaphor (ParentTarget).
    if !matches!(affected, TargetFilter::ParentTarget) {
        return None;
    }
    let mut static_abilities = vec![goaded_designation_installer(affected)];
    for predicate in predicates {
        let clause = build_restriction_clause(application.clone(), predicate)?;
        // A conjunct carrying its own duration is not this shape.
        if clause.duration.is_some() {
            return None;
        }
        let Effect::GenericEffect {
            static_abilities: parts,
            ..
        } = clause.effect
        else {
            return None;
        };
        static_abilities.extend(parts);
    }
    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        optional_targeting: false,
        unlowered_guard: None,
        linked_exile_return: None,
        effect: Effect::GenericEffect {
            static_abilities,
            duration: Some(duration.clone()),
            target: application.target,
            end_cost: None,
        },
        duration: Some(duration),
        sub_ability: None,
        distribute: None,
        multi_target: None,
        condition: None,
        optional: false,
        unless_pay: None,
        entry_onset: ContinuousEffectOnset::WhenFollowed,
    })
}

/// Detect "its controller gains life equal to its power" and similar patterns where
/// the targeted permanent's controller (or owner) gains life based on the permanent's stats.
///
/// Despite the historical name, this also handles the owner-of-target phrasing
/// ("its owner gains 4 life" — Misfortune's Gain, Path of Peace). The subject
/// alt yields the resolved player `TargetFilter` (controller vs. owner) which is
/// threaded into the emitted `GainLife.player`. CR 108.3 distinguishes owner
/// from controller (CR 109.4); they differ when the spell controller doesn't own
/// the targeted permanent.
pub(super) fn try_parse_targeted_controller_gain_life(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    let lower = text.to_lowercase();
    let (after_prefix, _) = opt(tag::<_, _, OracleError<'_>>("then "))
        .parse(lower.as_str())
        .ok()?;
    // "That creature's controller gains life" (Solitude) and "its controller
    // gains life" are both controller-of-target phrasing — route to
    // ParentTargetController.
    fn parse_det_noun_ctrl(i: &str) -> OracleResult<'_, ()> {
        let (i, _) = alt((tag("that "), tag("the "))).parse(i)?;
        let (i, _) = take_until("'s controller ").parse(i)?;
        let (i, _) = tag("'s controller ").parse(i)?;
        Ok((i, ()))
    }
    // CR 108.3: "[that|the] <noun>'s owner gains life" — owner-of-target phrasing.
    fn parse_det_noun_owner(i: &str) -> OracleResult<'_, ()> {
        let (i, _) = alt((tag("that "), tag("the "))).parse(i)?;
        let (i, _) = take_until("'s owner ").parse(i)?;
        let (i, _) = tag("'s owner ").parse(i)?;
        Ok((i, ()))
    }
    let (after_subject, player_filter) = alt((
        map(tag::<_, _, OracleError<'_>>("its controller "), |_| {
            TargetFilter::ParentTargetController
        }),
        map(parse_det_noun_ctrl, |_| {
            TargetFilter::ParentTargetController
        }),
        map(tag("its owner "), |_| TargetFilter::ParentTargetOwner),
        map(parse_det_noun_owner, |_| TargetFilter::ParentTargetOwner),
    ))
    .parse(after_prefix)
    .ok()?;
    let (count_text, _) = alt((tag::<_, _, OracleError<'_>>("gains "), tag("gain ")))
        .parse(after_subject)
        .ok()?;
    // CR 119.3: the life amount is the shared count position ("4 life", "life
    // equal to its power", "that much life").
    let mut amount = super::parse_verb_count_slot(&text[text.len() - count_text.len()..], ctx)
        .filter(|slot| super::imperative::is_life_noun(slot.noun))?
        .count;
    // CR 608.2b: "its" is the parent target; reading it from the target keeps
    // the illegal-target information rule on the count.
    super::rebind_anaphoric_object_scope(&mut amount, ObjectScope::Target);
    Some(parsed_clause(Effect::GainLife {
        amount,
        player: player_filter,
    }))
}

/// CR 120.1 + CR 120.3 + CR 115.1d: "Up to two target creatures you control each
/// deal damage equal to their power to target creature [restriction]." (Band
/// Together, Allies at Last, Combo Attack, Friendly Rivalry, Graceful Takedown.)
///
/// The subject ("[up to two|two|one or two] target creatures you control" /
/// "two target creatures your team controls") is a TARGETED source set — its
/// count bound becomes the ability's `multi_target` spec and its per-object
/// legality the `sources` filter. The "to <target creature>" tail is the single
/// recipient. Produces `Effect::EachDealsDamageEqualToPower { sources, recipient }`
/// with the count spec carried on the returned clause's `multi_target`.
///
/// Subject preservation matters: the sources are not the ability source (the
/// spell), and the recipient is a second, independent target — so this must be
/// recognized before generic subject stripping flattens the sentence.
pub(super) fn try_parse_each_deals_damage_equal_to_power(text: &str) -> Option<ParsedEffectClause> {
    let lower = text.to_lowercase();
    // CR 115.1d: the source-count quantifier. "two" → exactly 2; "up to two" →
    // 0..=2; "one or two" → 1..=2. Each axis is one `tag()` alternative.
    let (after_count, multi_target) = parse_each_deals_source_count(lower.as_str())?;

    // CR 115.1: the source set, as a TARGETED creature filter. "your team
    // controls" (Two-Headed Giant team scope, CR 810) is intentionally NOT
    // collapsed to "you control": a team is not the caster's controller, so a
    // card that uses it (Combo Attack) must fail closed rather than mis-target a
    // single player's creatures. `parse_target` does not consume the non-standard
    // "your team controls" controller phrase, so it stays in `after_sources` and
    // the verb-phrase `tag` below rejects the line (-> Unimplemented).
    let (sources, after_sources) = parse_target(after_count);
    if !target_filter_is_targeted_creature(&sources) {
        return None;
    }

    // CR 115.4 + CR 601.2c: optional group B — "and up to one other target
    // creature you control" (Graceful Takedown). Parsed BEFORE the verb tag; a
    // single-group card's remainder starts "each …", so `tag("and ")` fails and
    // `extra_source` stays None (byte-identical to the pre-group-B behavior).
    let after_sources_trimmed = after_sources.trim_start();
    let (extra_source, after_group_b) = match parse_extra_other_source(after_sources_trimmed) {
        Some((f, rest)) => (Some(f), rest.trim_start()),
        None => (None, after_sources_trimmed),
    };

    // CR 120.1: the verb phrase. Each chosen source deals damage equal to its own
    // power. `parse()` returns `(remaining, output)` — bind the remaining text.
    let after_verb = match tag::<_, _, OracleError<'_>>("each deal damage equal to their power to ")
        .parse(after_group_b)
    {
        Ok((rest, _)) => rest,
        // CR 810: the team-up shape carrying an unmodelable "your team controls"
        // source scope (Combo Attack). `parse_target` leaves "your team controls
        // …" in the remainder, so the verb tag above misses. Fail CLOSED to a
        // DETERMINISTIC `Unimplemented` rather than returning `None`: `None` would
        // let a generic target-only fallback non-deterministically accept the
        // leading "two target creatures …" as a bare `TargetOnly` clause (the
        // fallback order is HashMap-seed dependent).
        Err(_)
            if tag::<_, _, OracleError<'_>>(
                "your team controls each deal damage equal to their power to ",
            )
            .parse(after_sources_trimmed)
            .is_ok() =>
        {
            return Some(super::parsed_clause(Effect::unimplemented("deal", text)));
        }
        Err(_) => return None,
    };

    // CR 115.1: the single recipient creature ("target creature", "target
    // creature an opponent controls", "another target creature", "target
    // creature you don't control").
    let (recipient, _rest) = parse_target(after_verb);
    if !target_filter_is_targeted_creature(&recipient) {
        return None;
    }

    // SINGLE-CONSTRUCTION-SITE INVARIANT: this is the sole place
    // `EachDealsDamageEqualToPower` is built. `extra_source` is a parse-time
    // filter carried by `#[derive(Clone)]`, never a resolved target, so no
    // copy/retarget/control-change arm can drop it (retarget's `target_filter()`
    // returns None for this effect → no-op) and the resolver reads only the flat
    // `ability.targets` vector, never `extra_source`.
    Some(ParsedEffectClause {
        history: Vec::new(),
        damage_source_subject: None,
        head_text: None,
        multi_target: Some(multi_target),
        ..super::parsed_clause(Effect::EachDealsDamageEqualToPower {
            sources,
            recipient,
            extra_source,
        })
    })
}

/// CR 115.4 + CR 601.2c: optional second source group of a compound each-deals
/// line — "and up to one OTHER target creature you control". The "other" marker
/// (`FilterProp::Another`) is REQUIRED: "and up to one target ..." (no "other")
/// returns None → the caller's verb tag then misses → the whole line falls
/// through (no false green). Returns the group-B `TargetFilter` and the
/// remaining text after it.
///
// ponytail: "up to one" is the only attested cardinality; a future "up to N
// other" extends here via `parse_number`, not proliferation.
fn parse_extra_other_source(input: &str) -> Option<(TargetFilter, &str)> {
    let (after_and, _) = tag::<_, _, OracleError<'_>>("and ").parse(input).ok()?;
    let (after_qty, _) = tag::<_, _, OracleError<'_>>("up to one ")
        .parse(after_and)
        .ok()?;
    let (filter, rest) = parse_target(after_qty);
    let has_other = matches!(&filter, TargetFilter::Typed(tf)
        if tf.properties.iter().any(|p| matches!(p, FilterProp::Another)));
    if !target_filter_is_targeted_creature(&filter) || !has_other {
        return None;
    }
    Some((filter, rest))
}

/// CR 120.1 + CR 608.2c: "each <object-class filter> [you control] deals N damage
/// to <recipient>" — every matching object is its OWN damage source. Produces
/// `Effect::EachSourceDealsDamage` so per-source iteration survives, instead of the
/// generic `strip_subject_clause` path which flattens the source class into a
/// single ability-sourced `DealDamage`.
///
/// Dispatched in `parse_effect_clause_inner` immediately after the
/// `EachDealsDamageEqualToPower` intercept, ahead of every `strip_subject_clause`
/// site, so all nested contexts (trigger bodies, `ChooseOneOf` branches,
/// `sub_ability` chains) are caught.
pub(super) fn try_parse_each_source_deals_damage(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    let lower = text.to_lowercase();
    // CR 120.1: require a genuine UNIVERSAL/class quantifier subject ("each <X>").
    // This is what makes every match its own damage source. It deliberately
    // EXCLUDES singular anaphoric/targeted subjects that denote ONE source — "that
    // creature" (TriggeringSource), "it"/"this creature" (SelfRef), "enchanted
    // creature" (AttachedTo), "target creature you control" (a chosen target) — all
    // of which `parse_subject_application` would otherwise hand back as a bare
    // `Typed` class filter, wrongly broadcasting one source's damage across the
    // whole class.
    if tag::<_, _, OracleError<'_>>("each ")
        .parse(lower.as_str())
        .is_err()
    {
        return None;
    }
    // CR 608.2c: split subject vs predicate at the "deals"/"deal" verb. "attach"
    // is not a PREDICATE_VERB, so "each Aura attached to a creature deals …" splits
    // at "deals", not at "attached".
    let verb_start = find_predicate_start(text)?;
    let subject = text[..verb_start].trim();
    let predicate = text[verb_start..].trim();
    let predicate_lower = predicate.to_lowercase();

    // CR 120.1: the damage verb must be the clause's MAIN verb — the predicate
    // begins with "deals"/"deal". `find_predicate_start` splits at the FIRST
    // predicate verb, so a granted ability ("each creature you control gains
    // \"{T}: This creature deals 1 damage…\"" — Stensia) splits at "gains" and is
    // declined here, never mistaking the quoted "deals" for the main action.
    if alt((
        tag::<_, _, OracleError<'_>>("deals "),
        tag::<_, _, OracleError<'_>>("deal "),
    ))
    .parse(predicate_lower.as_str())
    .is_err()
    {
        return None;
    }

    // The recipient phrase: everything after the "deals N damage to " marker.
    let recipient_phrase = damage_recipient_phrase(&predicate_lower);

    // CR 120.1 + CR 608.2c (DEFERRED §9): an unrepresentable rider shape the
    // filter model cannot express, which would otherwise SILENTLY DEGRADE to a
    // supported-but-wrong `EachSourceDealsDamage`: a damage predicate carrying
    // "random" — "another random creature that player controls" (Season's
    // Beatings) degrades to `Typed{Another}` with the random selection AND the
    // "that player controls" scope dropped. Fail CLOSED to an honest
    // `Unimplemented` — the same precedent as the Aura-Barbs attached-host
    // check below. Detection is structural (word-boundary scan), never
    // substring dispatch. A "<verb> this way" source subject ("Each Wolf
    // tapped this way", Master of the Wild Hunt) is typed below as the chain
    // tracked set (CR 608.2c + CR 701.26a), and fails closed there when its
    // population is untypable or its verb is off the verb axis.
    // The random scan is on the whole damage predicate (not `damage_recipient_phrase`,
    // which only fires on the fixed-"N damage to" form — the own-power recipient is
    // introduced by "to " after the amount, so no clean recipient slice exists); the
    // own-power each-source grammar is the only predicate kind that reaches here, and
    // "random" never appears in a supported damage amount, so a word-boundary match is
    // always a random RECIPIENT.
    if nom_primitives::scan_contains(&predicate_lower, "random") {
        return Some(super::parsed_clause(Effect::unimplemented(
            "each_source_unrepresentable_rider",
            text,
        )));
    }

    // CR 303.4 (DEFERRED §9): "...to the creature/permanent it's attached to" — a
    // per-attachment host recipient not yet modeled. Fail CLOSED to an honest
    // `Unimplemented` BEFORE the subject-parse requirement, so the clause never
    // mis-deals regardless of how the attachment subject parses (Aura Barbs clause
    // 2). Clause 1 ("its controller") does not match this phrase.
    if recipient_phrase.is_some_and(is_attached_host_recipient) {
        return Some(super::parsed_clause(Effect::unimplemented(
            "each_source_attached_damage",
            text,
        )));
    }

    // CR 608.2c + CR 701.26a: "each <type> <verb> this way" — the sources are
    // exactly the chain tracked set's members stamped with that producer action
    // (Master of the Wild Hunt: "Each Wolf tapped this way"). An untypable
    // this-way population fails CLOSED rather than degrading to a bare class.
    let subject_lower = subject.to_lowercase();
    let (sources, pairwise_filters) = match split_each_this_way_subject(&subject_lower) {
        Some((type_phrase, cause)) => match this_way_tracked_sources(type_phrase, cause) {
            Some(tracked) => (tracked, None),
            None => {
                return Some(super::parsed_clause(Effect::unimplemented(
                    "each_source_unrepresentable_rider",
                    text,
                )))
            }
        },
        None => {
            // CR 608.2c: a "<verb> this way" subject whose verb is off the verb
            // axis ("each Wolf untapped this way") names a population we cannot
            // type — fail CLOSED rather than let `parse_subject_application`
            // drop the rider to a bare class. End-anchored, so an interior
            // "tapped this way you control" is untouched (Pattern 2).
            if all_consuming(terminated(
                take_until::<_, _, OracleError<'_>>(" this way"),
                tag(" this way"),
            ))
            .parse(subject_lower.as_str())
            .is_ok()
            {
                return Some(super::parsed_clause(Effect::unimplemented(
                    "each_source_unrepresentable_rider",
                    text,
                )));
            }
            // Require a usable non-player object-class source. The one context-set
            // exception is an exact pairwise relation: "each of those ... to the
            // other" reads the previously announced object pair through ParentTarget.
            // Only `TwoTargets` publishes this two-slot registry; a single multi-target
            // producer therefore fails closed without typed per-member provenance.
            let mut sources = parse_subject_application(subject, ctx)?.affected;
            let pairwise_filters = match (&sources, ctx.declared_target_slots.as_slice()) {
                (TargetFilter::ParentTarget, [first, second])
                    if has_pairwise_other_recipient(&predicate_lower)
                        && matches!(first, TargetFilter::Typed(typed)
                            if !typed.type_filters.is_empty() || !typed.properties.is_empty())
                        && matches!(second, TargetFilter::Typed(typed)
                            if !typed.type_filters.is_empty() || !typed.properties.is_empty()) =>
                {
                    Some([Box::new(first.clone()), Box::new(second.clone())])
                }
                _ => None,
            };
            if pairwise_filters.is_none() && sources == TargetFilter::ParentTarget {
                if !is_anaphoric_object_group_subject(&subject_lower) {
                    return None;
                }
                match ctx.chain_plural_damage_source {
                    Some(PluralDamageSourceAntecedent::MassDamageTrackedSet) => {
                        sources = TargetFilter::TrackedSet {
                            id: TrackedSetId(0),
                        };
                    }
                    Some(PluralDamageSourceAntecedent::AnnouncedObjectTargets) => {}
                    None => return None,
                }
            } else if !is_object_class_source(&sources) && pairwise_filters.is_none() {
                return None;
            }
            (sources, pairwise_filters)
        }
    };

    // Delegate the predicate to the shared damage parser so the amount and the
    // recipient anaphora (`ParentTarget`, `TriggeringSource`, `Any`) resolve
    // identically to the `DealDamage` the misparse produced — no re-implementation.
    let previous_binding = ctx.damage_recipient_binding;
    ctx.damage_recipient_binding = DamageRecipientBinding::PreferDeclaredSlot;
    let parsed_damage = super::lower::try_parse_damage(&predicate_lower, predicate, ctx);
    ctx.damage_recipient_binding = previous_binding;
    let (mut amount, target, damage_source) = match parsed_damage? {
        Effect::DealDamage {
            amount,
            target,
            damage_source,
            ..
        } => (amount, target, damage_source),
        _ => return None,
    };
    // CR 120.1 + CR 120.3: "itself" under a group subject names each source
    // ("each creature deals damage to itself equal to its power" — Solar Blaze,
    // Wave of Reckoning, The Akroan War chapter III). The shared damage parser
    // only sees the predicate, so it lowers "itself" to the subject-bound
    // `ParentTarget` + `DamageSource::Target` shape and reads "its power" off
    // that target. Under an "each" subject there is no declared target: each
    // matching object is the source of its own damage AND its recipient, and
    // "its" is that same object, so the amount is rebound to `BatchSource`.
    let is_self_recipient = pairwise_filters.is_none() && has_itself_recipient(&predicate_lower);
    if is_self_recipient {
        if target != TargetFilter::ParentTarget || damage_source != Some(DamageSource::Target) {
            return None;
        }
        rebind_object_scope_amount(
            &mut amount,
            ObjectScope::Target,
            ObjectScope::BatchSource,
            SourceRefRebind::AllObjectRefs,
        );
    } else if damage_source.is_some() {
        // The source set comes from the filter, never a `Target` damage source.
        return None;
    }
    // CR 120.1 + CR 608.2: a per-source amount ("deals damage equal to its
    // power") reads each source OBJECT's own characteristic. "its power"
    // parses to `QuantityExpr::Ref { Power { scope: Anaphoric } }`; the
    // "each <filter>" clause subject establishes the per-source antecedent
    // (CR 120.1: each matching object is the source of its own damage), so
    // rebind the deferred pronoun to the per-batch-source scope. Structurally
    // detected (recursion, no string matching): a composed amount ("twice its
    // power") rebinds through every wrapper via
    // `rebind_anaphoric_object_scope`. A uniform dynamic amount (no anaphoric
    // pronoun) stays on the prior `None` path — fail-closed unchanged.
    if crate::types::ability::quantity_expr_contains_scope(&amount, ObjectScope::Anaphoric) {
        super::rebind_anaphoric_object_scope(&mut amount, ObjectScope::BatchSource);
    } else if !matches!(amount, QuantityExpr::Fixed { .. })
        && !crate::types::ability::quantity_expr_contains_scope(&amount, ObjectScope::BatchSource)
    {
        return None;
    }

    // CR 608.2c + CR 115.1: when the source group is `ParentTarget` (announced
    // multi-target creatures), a shared recipient must resolve independently of
    // `ability.targets` in `deal_damage::resolve_effect_recipients` (ahead of its
    // `if !ability.targets.is_empty()` fallback and without reading
    // `ability.targets[0]`):
    // - bare `ParentTarget` or context refs not handled ahead of
    //   `ability.targets` (`TriggeringSource`, `AttachedTo`, `EventTarget`,
    //   `LastCreated`, `SourceController`, `Owner`, `TriggeringSourceController`,
    //   `TrackedSet`, ...) would fall through to `ability.targets` and alias the
    //   source set itself;
    // - `ParentTargetController` / `ParentTargetOwner` read `ability.targets[0]`;
    // - a target-declaring recipient (`Typed`, `Any`, ...) would overwrite
    //   `sub.targets` with the recipient's target, making `sources: ParentTarget`
    //   resolve to the recipient instead of the parent's targets.
    // Fail closed rather than misbind.
    if pairwise_filters.is_none()
        && sources == TargetFilter::ParentTarget
        && !is_self_recipient
        && !recipient_phrase.is_some_and(is_its_controller_recipient)
        && !shared_recipient_is_independent_of_parent_targets(&target)
    {
        return None;
    }

    // CR 109.4 + CR 120.3a: "its controller" is a per-source recipient. Every other
    // recipient is the shared announced/context target produced above.
    let recipient = if let Some(source_filters) = pairwise_filters {
        EachDamageRecipient::OtherBatchSource { source_filters }
    } else if is_self_recipient {
        EachDamageRecipient::Itself
    } else if recipient_phrase.is_some_and(is_its_controller_recipient) {
        EachDamageRecipient::EachController
    } else {
        EachDamageRecipient::Shared(target)
    };

    Some(super::parsed_clause(Effect::EachSourceDealsDamage {
        sources,
        amount,
        recipient,
    }))
}

/// CR 608.2c + CR 120.1: Returns `true` iff `deal_damage::resolve_effect_recipients`
/// unconditionally returns for `target` ahead of its `if !ability.targets.is_empty()`
/// fallback without reading `ability.targets[0]` (and never returns `None` from
/// `player_context_target`).
///
/// Mirrors `resolve_effect_recipients` + `player_context_target` 1:1 for
/// guaranteed non-fallthrough variants — excluding `ParentTargetController` and
/// `ParentTargetOwner` (which read `ability.targets[0]`) as well as
/// `SourceChosenPlayer`, `EventTargetController`, `TriggeringPlayer`, and
/// `DefendingPlayer { reading: AttackRelationReading::Current }` (which can
/// return `None` from `player_context_target` when absent/eliminated and fall
/// through to `ability.targets`). Used when `EachSourceDealsDamage` reads its
/// source batch from `ParentTarget` (`AnnouncedObjectTargets`) so any aliasing,
/// target-declaring, or fallthrough `Shared` recipient fails closed instead of
/// misbinding.
fn shared_recipient_is_independent_of_parent_targets(target: &TargetFilter) -> bool {
    matches!(
        target,
        TargetFilter::SelfRef
            | TargetFilter::PostReplacementDamageSource
            | TargetFilter::ParentTargetSlot { .. }
            | TargetFilter::DeclaredPlayer { .. }
            | TargetFilter::SpecificPlayer { .. }
            | TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::AsDeclared
            }
            | TargetFilter::AttackedPlayerOrPlaneswalker
            | TargetFilter::Controller
            | TargetFilter::OriginalController
            | TargetFilter::ScopedPlayer
            | TargetFilter::TriggeringSpellController
            | TargetFilter::TriggeringSpellOwner
            | TargetFilter::PostReplacementSourceController
            | TargetFilter::PostReplacementDamageTargetOwner
    )
}

/// CR 608.2c: recognizes bare, unnarrowed plural anaphoric object-group
/// subjects (`"each of them"`, `"each of those creatures"`, `"each of those
/// permanents"`, `"each of those cards"` — mirroring `oracle_target.rs`'s bare
/// anaphoric tracked-set nouns). Qualified or narrowed subjects (`"each of
/// those creatures you control"`, `"each of those tapped creatures"`, `"each
/// of those creatures with flying"`, `"each of those Vampires"`) and player
/// subjects (`"each of those players"`) return `false` so controller,
/// property, and subtype restrictions are never silently dropped. Pure nom
/// combinators.
fn is_anaphoric_object_group_subject(subject_lower: &str) -> bool {
    all_consuming(preceded(
        tag::<_, _, OracleError<'_>>("each of "),
        alt((
            value((), tag("them")),
            value(
                (),
                preceded(
                    tag("those "),
                    alt((tag("creatures"), tag("permanents"), tag("cards"))),
                ),
            ),
        )),
    ))
    .parse(subject_lower)
    .is_ok()
}

/// Return the recipient phrase of a "deals N damage to <recipient>" predicate —
/// the slice after the `" damage to "` marker, trimmed of a trailing period.
fn damage_recipient_phrase(predicate_lower: &str) -> Option<&str> {
    let (_rest, (_before, after)) =
        nom_primitives::split_once_on(predicate_lower, " damage to ").ok()?;
    Some(after.trim_end_matches('.').trim())
}

/// CR 608.2c + CR 701.26a: the keyword-action verb of a "<verb> this way"
/// each-source subject rider, mapped to the producer-action cause the chain
/// tracked set stamps on its members. This is the verb axis's single
/// authority; "tapped" is the only verb attested on an each-source damage
/// subject. A newly attested verb is one more `value(ThisWayCause::X,
/// tag("<verb>"))` arm under an `alt(..)`.
fn parse_this_way_verb(input: &str) -> OracleResult<'_, ThisWayCause> {
    value(ThisWayCause::Tapped, tag("tapped")).parse(input)
}

/// Pattern 2 (`oracle_nom/PATTERNS.md`): "<verb> this way" consumed as the
/// END of the subject via `all_consuming`, so an interior rider ("each
/// creature tapped this way you control") never matches.
fn parse_this_way_rider_suffix(input: &str) -> OracleResult<'_, ThisWayCause> {
    all_consuming(terminated(parse_this_way_verb, tag(" this way"))).parse(input)
}

/// CR 608.2c: split "each <type phrase> <verb> this way" into the type
/// phrase and the producer cause. `None` when the subject does not end in a
/// this-way rider on the verb axis (the caller's ordinary each-source subject
/// path, behind its generic "this way" fail-closed, applies).
fn split_each_this_way_subject(subject_lower: &str) -> Option<(&str, ThisWayCause)> {
    let (body, _) = tag::<_, _, OracleError<'_>>("each ")
        .parse(subject_lower)
        .ok()?;
    let (type_phrase, cause, _) = nom_primitives::scan_preceded(body, parse_this_way_rider_suffix)?;
    Some((type_phrase.trim_end(), cause))
}

/// CR 120.1 + CR 608.2c: type the this-way population as the chain tracked
/// set restricted to `cause` members. `None` when the type phrase is empty,
/// does not fully consume, or is not an object class. The caller then fails
/// CLOSED instead of degrading to an unrestricted source class.
fn this_way_tracked_sources(type_phrase: &str, cause: ThisWayCause) -> Option<TargetFilter> {
    let (filter, remainder) = parse_type_phrase_folding(type_phrase);
    let typed_nonempty = filter != TargetFilter::Typed(TypedFilter::default());
    (remainder.trim().is_empty() && typed_nonempty && is_object_class_source(&filter)).then(|| {
        TargetFilter::TrackedSetFiltered {
            id: TrackedSetId(0),
            filter: Box::new(filter),
            caused_by: Some(cause),
        }
    })
}

/// CR 109.4 + CR 120.3a: the recipient phrase is exactly "its controller".
fn is_its_controller_recipient(recipient_phrase: &str) -> bool {
    all_consuming(tag::<_, _, OracleError<'_>>("its controller"))
        .parse(recipient_phrase)
        .is_ok()
}

/// CR 120.3: the recipient of a damage predicate is "itself", in both fixed
/// damage ("deals 2 damage to itself") and characteristic damage ("deals damage
/// to itself equal to its power"). Pattern 2: the recipient word must be
/// followed by end of text, a period, or the " equal to" amount tail, so
/// "itself and each other creature" never matches.
fn has_itself_recipient(predicate_lower: &str) -> bool {
    let Some(recipient_phrase) = damage_recipient_phrase(predicate_lower) else {
        return false;
    };
    all_consuming((
        tag::<_, _, OracleError<'_>>("itself"),
        opt(preceded(tag(" equal to "), rest)),
    ))
    .parse(recipient_phrase)
    .is_ok()
}

/// CR 120.3: exact pairwise recipient phrase used after a two-object anaphoric
/// source set. Full consumption keeps "the other player/permanent" out.
fn is_the_other_recipient(recipient_phrase: &str) -> bool {
    all_consuming(tag::<_, _, OracleError<'_>>("the other"))
        .parse(recipient_phrase)
        .is_ok()
}

/// CR 120.3: recognize the pairwise recipient in both fixed damage
/// ("deals N damage to the other") and characteristic damage ("deals damage
/// equal to its toughness to the other"). The latter has no `" damage to "`
/// delimiter, so Pattern 2 consumes the suffix last and requires EOF.
fn has_pairwise_other_recipient(predicate_lower: &str) -> bool {
    damage_recipient_phrase(predicate_lower).is_some_and(is_the_other_recipient)
        || all_consuming((
            take_until::<_, _, OracleError<'_>>(" to the other"),
            tag(" to the other"),
            opt(tag(".")),
        ))
        .parse(predicate_lower)
        .is_ok()
}

/// CR 303.4 (DEFERRED §9): the recipient phrase is "the creature/permanent it's
/// attached to" (straight + typographic apostrophe), an unmodeled per-attachment
/// host recipient.
fn is_attached_host_recipient(recipient_phrase: &str) -> bool {
    all_consuming(alt((
        tag::<_, _, OracleError<'_>>("the creature it's attached to"),
        tag("the creature it\u{2019}s attached to"),
        tag("the permanent it's attached to"),
        tag("the permanent it\u{2019}s attached to"),
    )))
    .parse(recipient_phrase)
    .is_ok()
}

/// CR 120.1: True when `filter` selects game OBJECTS by type/subtype (a valid
/// `EachSourceDealsDamage` source class), not players.
fn is_object_class_source(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(_) => true,
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            !filters.is_empty() && filters.iter().all(is_object_class_source)
        }
        TargetFilter::Not { filter } => is_object_class_source(filter),
        _ => false,
    }
}

/// CR 115.1d: Parse the leading source-count quantifier of the team-up damage
/// line and return the remaining text plus the `MultiTargetSpec` it encodes.
/// "up to two" → 0..=2, "one or two" → 1..=2, "two" → exactly 2, "any number
/// of" → 0..unbounded. A bare singular "target …" (no quantifier) → exactly 1.
fn parse_each_deals_source_count(lower: &str) -> Option<(&str, MultiTargetSpec)> {
    alt((
        map(tag::<_, _, OracleError<'_>>("up to two "), |_| {
            MultiTargetSpec::fixed(0, 2)
        }),
        map(tag("one or two "), |_| MultiTargetSpec::fixed(1, 2)),
        map(tag("two "), |_| MultiTargetSpec::fixed(2, 2)),
        // CR 115.1d: unbounded group-A quantifier ("any number of target
        // enchanted creatures you control", Graceful Takedown) → 0..unbounded.
        map(tag("any number of "), |_| MultiTargetSpec::unlimited(0)),
        // CR 115.1: singular group A with NO quantifier ("Target creature you
        // control and up to one other target legendary creature …", Friendly
        // Rivalry) → exactly one. `peek` leaves "target " unconsumed so
        // `parse_target` reads the keyword exactly as the quantified arms do.
        // Must be LAST — the quantified prefixes above never start with "target".
        map(peek(tag::<_, _, OracleError<'_>>("target ")), |_| {
            MultiTargetSpec::fixed(1, 1)
        }),
    ))
    .parse(lower)
    .ok()
}

/// CR 115.1: True when `filter` is a "target creature" object filter (the
/// `target` keyword present, restricted to creatures). Guards both the source
/// set and the recipient of the team-up damage line so non-creature or
/// non-targeted phrases fall through to the generic parser.
fn target_filter_is_targeted_creature(filter: &TargetFilter) -> bool {
    matches!(filter, TargetFilter::Typed(tf)
    if tf.type_filters.iter().any(|t| matches!(
        t,
        crate::types::ability::TypeFilter::Creature
    )))
}

/// Parse `~ <predicate-verb>` at the start of input, succeeding only when the
/// first word after `~ ` deconjugates to a registered [`PREDICATE_VERBS`]
/// entry. Used as the single authority for validating the tilde-subject form
/// from both `starts_with_subject_prefix` (dispatch guard) and
/// `strip_subject_clause` (the same check is subsumed by `starts_with_*`).
///
/// CR 201.4b: after `parse_oracle_text` normalizes self-references, lines
/// like `~ phases out` / `~ gains haste` reach subject-stripping with `~` as
/// the subject token. Without the predicate-verb guard, `find_predicate_start`
/// would scan past non-predicate tokens (e.g. `~ enters with a token copy of
/// Pacifism attached to it.`) and match a later PREDICATE_VERB, stripping the
/// wrong clause.
fn parse_tilde_subject_with_predicate(input: &str) -> nom::IResult<&str, (), OracleError<'_>> {
    verify(
        preceded(tag("~ "), take_till(|c: char| c == ' ')),
        |first_word: &str| {
            let normalized = super::normalize_verb_token(first_word);
            PREDICATE_VERBS.contains(&normalized.as_str())
        },
    )
    .parse(input)
    .map(|(rest, _)| (rest, ()))
}

pub(super) fn strip_subject_clause(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    if !starts_with_subject_prefix(&lower) {
        return None;
    }

    let verb_start = find_predicate_start(text)?;
    let predicate = text[verb_start..].trim();
    if predicate.is_empty() {
        return None;
    }

    Some(deconjugate_verb(predicate))
}

/// Strip a leading *controller* subject ("you may " / "you ") from `text`,
/// returning the imperative remainder in original case; `None` for every other
/// leading subject.
///
/// This is the controller-only counterpart to [`strip_subject_clause`]. It
/// exists for the token "create … for each X" fallback in
/// `oracle_effect/mod.rs`, which delegates to `token::try_parse_token`. That
/// path defaults `Effect::Token.owner` to `TargetFilter::Controller`
/// (CR 109.5: an unqualified "you" is the controller of the source) and — via
/// the early return in `try_parse_for_each_effect` — does NOT run the
/// subject→owner rebinding that the numeric/targeted for-each arms use. So
/// stripping a *non-controller* subject there ("each player", "each opponent",
/// "target player/opponent", "its controller", "that player", …) would
/// silently mis-own the created token to the source controller
/// (CR 111.11: a token is created under a specific player's control). Only the
/// controller subject may be stripped in that fallback; any other leading
/// subject returns `None` so the clause honestly falls through to unsupported.
pub(super) fn strip_controller_subject_clause(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    // Longest-match first: "you may " before the bare "you " so the optional
    // permission word is consumed rather than stranded on the remainder.
    let ((), remainder) = nom_on_lower(text, &lower, |i| {
        value(
            (),
            alt((
                tag::<_, _, OracleError<'_>>("you may "),
                tag::<_, _, OracleError<'_>>("you "),
            )),
        )
        .parse(i)
    })?;
    let remainder = remainder.trim();
    if remainder.is_empty() {
        return None;
    }
    Some(remainder.to_string())
}

/// Strip third-person 's' from the first word: "discards a card" → "discard a card".
pub(super) fn deconjugate_verb(text: &str) -> String {
    let text = text.trim();
    let first_space = text.find(' ').unwrap_or(text.len());
    let verb = &text[..first_space];
    let rest = &text[first_space..];
    let base = super::normalize_verb_token(verb);
    format!("{}{}", base, rest)
}

pub(crate) fn starts_with_subject_prefix(lower: &str) -> bool {
    alt((
        alt((
            value((), tag::<_, _, OracleError<'_>>("all ")),
            value((), tag("an opponent ")),
            value((), tag("your opponent ")),
            value((), tag("your opponents ")),
            value((), tag("any number of ")),
            value((), tag("defending player ")),
            value((), tag("each of ")),
            value((), tag("each opponent ")),
            value((), tag("each player ")),
            value((), tag("each ")),
            value((), tag("enchanted ")),
            value((), tag("equipped ")),
            value((), tag("it ")),
            value((), tag("its controller ")),
            // CR 115.1 + CR 115.1d: "one or more target X" variable-count
            // subject (Dwarven Song et al.). Dispatched to the multi-target
            // branch in `parse_subject_application`.
            value((), tag("one or more ")),
        )),
        alt((
            value((), tag::<_, _, OracleError<'_>>("its owner ")),
            value((), tag("~'s owner ")),
            // CR 608.2c + CR 113.7a: The source object's controller is a
            // player subject, so it must enter the subject-predicate path
            // before the following action is lowered.
            value((), tag("~'s controller ")),
            // CR 115.1 + CR 109.1: "another target X" declares a target, and
            // the downstream Another property identifies an object distinct from
            // the source. Without this arm, an imperative predicate on an
            // "another target ..." subject (for example, "another target nonland
            // permanent phases out") is not subject-stripped and falls through
            // to first-word dispatch on "another", lowering to Unimplemented
            // instead of reaching the existing effect.
            value((), tag("another target ")),
            value((), tag("target ")),
            value((), tag("that ")),
            value((), tag("the chosen ")),
            // CR 506.2 + CR 109.4: "the attacking player" as a control-handoff
            // subject on a DamageReceived trigger (Contested Game Ball) — the
            // controller of the creature that dealt combat damage. Longest-match
            // before the bare "the player " arm.
            value((), tag("the attacking player ")),
            value((), tag("the player ")),
            value((), tag("the owner of ")),
            // CR 102.2 + CR 608.2c: "the opponent with/who has the most
            // <property>" as an effect subject — the sibling of the "the
            // player " superlative arm above, routed through the same
            // `strip_subject_clause` -> `parse_subject_application` seam so
            // `superlative_player_subject`'s `PlayerRelation::Opponent` arm
            // (this file, `parse_subject_application`) becomes reachable
            // from `parse_effect_clause`. Lexically disjoint from "the
            // player " (distinct second word), so ordering relative to it
            // is not load-bearing.
            value((), tag("the opponent ")),
            // CR 609.7 + CR 615.5: "the source's controller" / "the source's
            // owner" as a subject in a damage-prevention follow-up (Swans of
            // Bryn Argoll, Eye for an Eye class). The "that source's …" form
            // is already covered by the bare `tag("that ")` arm above.
            // `parse_subject_application` recognizes the full phrase via the
            // generic "[the|that] <noun>'s controller" path and emits
            // `TargetFilter::ParentTargetController`; the prevention call site
            // then rewrites that to `PostReplacementSourceController`.
            value((), tag("the source's controller ")),
            value((), tag("the source's owner ")),
            value((), tag("they ")),
            value((), tag("this ")),
            value((), tag("those ")),
            value((), tag("up to ")),
            value((), tag("you ")),
            // CR 109.3: Gendered self-ref pronouns (e.g., Metalhead's
            // "He gains menace and haste"). Always resolve to SelfRef in
            // `parse_subject_application`.
            value((), tag("he ")),
            value((), tag("she ")),
            // CR 201.4b: After `parse_oracle_text` normalizes self-references
            // to `~`, predicates like "~ phases out" / "~ gains haste" reach
            // here with `~` as the subject token. Only dispatch as a subject
            // prefix when the next word is a recognized predicate verb —
            // otherwise lines like "~ enters with a token copy of Pacifism..."
            // would be falsely subject-stripped, scanning forward to an
            // unrelated verb and mis-matching the clause.
            parse_tilde_subject_with_predicate,
        )),
    ))
    .parse(lower)
    .is_ok()
}

/// Verbs recognized for subject-predicate splitting in Oracle text.
/// Also read by `gap_diagnosis::is_clause_head_verb` to diagnose clause gaps.
pub(crate) const PREDICATE_VERBS: &[&str] = &[
    "add",
    // CR 701.47a: Amass — "its controller amasses Goblins X" (Azog, Moria's
    // Ruin). Subject-shifted amass clauses route through the
    // PredicateAst::ImperativeFallback arm in `lower_subject_predicate_ast`,
    // mirroring "manifest" below.
    "amass",
    "attack",
    "become",
    "block",
    "can",
    "cast",
    "choose",
    "connive",
    "copy",
    "assign",
    // NOTE: "counter" intentionally omitted from this list. The verb "counter"
    // (as in counter-a-spell, CR 701.5) only appears at the absolute start of
    // an imperative sentence, where first-word dispatch in
    // `parse_counter_ast` handles it. Every occurrence of "counter" / "counters"
    // *after* a subject is the noun form (CR 122.1) — "a +1/+1 counter on it",
    // "page counter on this artifact", "hit counters on them". Including it
    // here caused subject-stripped clauses to be misparsed as counter-spell
    // effects (e.g., Diary of Dreams' cost-reduction sentence, Wildgrowth
    // Archaic's "that creature enters with X additional +1/+1 counters on it",
    // Retto's "that creature enters with two +1/+1 counters on it").
    "create",
    "deal",
    "discard",
    "draw",
    // CR 701.63: Endure — "it endures N" / "this creature endures N" /
    // "~ endures N" / "<cardname> endures N". The self-referential subject is
    // stripped here so the deconjugated predicate ("endure N") re-dispatches
    // through the imperative path to `Effect::Endure`. The endure resolver acts
    // on the ability source, so no subject target injection is required.
    "endure",
    "exile",
    "explore",
    "fight",
    // CR 705.1: Coin flips — "you flip a coin" / "that player flips a coin" /
    // "each player flips a coin". The self/player subject is stripped here so the
    // deconjugated predicate ("flip a coin") re-dispatches through the imperative
    // path to `Effect::FlipCoins`. The flip arm in `imperative.rs` requires the
    // literal "a coin", so the Kamigawa "flip <permanent>" flip-card mechanic
    // ("flip ~" / "flip it", CR 710.4) is never mis-routed to a coin flip.
    "flip",
    "gain",
    "get",
    "have",
    "look",
    "lose",
    "investigate",
    // CR 701.53a: "if they do, you incubate N" (Assimilate Essence). The
    // subject prefix is stripped so the existing imperative lowerer owns the
    // keyword action and retains the resolving ability's controller.
    "incubate",
    "learn",
    // CR 701.40a: Manifest — "its controller manifests the top card of their
    // library" (Reality Shift). Subject-shifted manifest clauses route through
    // the PredicateAst::ImperativeFallback arm in `lower_subject_predicate_ast`.
    "manifest",
    "mill",
    "pay",
    "phase",
    "populate",
    "put",
    "proliferate",
    "regenerate",
    // CR 701.70a: "you recruit" (Queen of Dale) re-dispatches to the
    // existing Recruit lowering after the controller subject is stripped.
    "recruit",
    "reveal",
    "return",
    "sacrifice",
    "scry",
    "search",
    "shuffle",
    "surveil",
    // CR 727.1: "take the initiative" / CR 500.7: "take an extra turn" — the
    // subject layer must recognize "take" so subject-prefixed forms ("you take
    // the initiative", "they take an extra turn") split correctly; the bare
    // imperative is already handled by first-word dispatch in imperative.rs.
    "take",
    "tap",
    "transform",
    "convert",
    "untap",
    "win",
];

/// CR 608.2c: Strip a trailing additive "also" connector from a filter-subject
/// phrase. In a chained grant ("<subject> also gain <keyword> ...") the "also"
/// is the additive adverb linking this continuous effect to a sibling clause and
/// carries no selection semantics. `find_predicate_start` lands the verb split
/// after the "also", so the residual subject is "<filter> also"; left intact the
/// trailing word leaks into `parse_target` and fails the subject match. Returns
/// the subject unchanged when no additive "also" is present, or when the head is
/// empty (a bare "also" has no filter to grant against).
///
/// Pattern 2a (`oracle_nom/PATTERNS.md`): the whole subject is parsed and the
/// fixed suffix is consumed last. `all_consuming` anchors " also" to the END, so
/// a non-terminal "also" (e.g. "also creatures you control") is not matched. The
/// lowercase head's byte length maps 1:1 onto `subject` for case preservation.
fn strip_trailing_additive_adverb(subject: &str) -> &str {
    let lower = subject.to_lowercase();
    // Return the head's byte length (not a borrow of the temporary `lower`) so the
    // closure result is owned; map it back onto `subject` for case preservation.
    let parsed = nom_on_lower(subject, &lower, |input| {
        all_consuming(terminated(
            map(take_until::<_, _, OracleError<'_>>(" also"), str::len),
            tag(" also"),
        ))
        .parse(input)
    });
    match parsed {
        Some((head_len, _)) if !subject[..head_len].trim_end().is_empty() => {
            subject[..head_len].trim_end()
        }
        _ => subject,
    }
}

fn is_copula_negation(token: &str) -> bool {
    matches!(token, "isn't" | "isn\u{2019}t" | "aren't" | "aren\u{2019}t")
}

fn is_restriction_predicate_verb(token: &str) -> bool {
    // CR 613.1d: "isn't"/"aren't" head a layer-4 type-removal predicate ("~ isn't
    // a creature until end of turn", Blink's Alien Angel token). Recognizing the
    // copula-negation here lets `find_predicate_start` split subject from
    // predicate so the continuous-clause path produces a `RemoveType`
    // modification (via `parse_continuous_modifications`).
    is_copula_negation(token) || matches!(token, "can't" | "can\u{2019}t" | "cannot")
}

fn token_starts_predicate(token: &str) -> bool {
    is_restriction_predicate_verb(token)
        || PREDICATE_VERBS.contains(&super::normalize_verb_token(token).as_str())
}

/// CR 102.1 + CR 608.2c: "who has the most `<property>`" (U2.3's superlative
/// player-subject copula, e.g. "the player who has the most cards in hand
/// gains control of ~") is a RELATIVE CLAUSE embedded inside the subject noun
/// phrase, not the sentence's own predicate. Without this guard,
/// `find_predicate_start`'s token scan mistakes the copula's own "has" —
/// which deconjugates to the registered `PREDICATE_VERBS` entry "have" — for
/// the sentence's real predicate verb, truncating the subject at "the player
/// who " and leaving "has the most cards in hand gains control of ~" as a
/// bogus predicate. This is why Sokenzan Renegade's HandSize-axis subject
/// ("who has the most cards in hand") failed to bind while Ghazbán Ogre's
/// Life-axis "with the most life" (no embedded verb in the copula) did not —
/// measured via the U2 integration suite. The guard is deliberately narrowed
/// to exactly `has`/`have` followed by `"the most "`, not to every `who
/// <verb>` predicate: the broader corpus's other `who <verb>` forms bind
/// through the filter-subject path and must not be disturbed, so this covers
/// only the superlative shape U2.3 introduces, not relative clauses in
/// general.
fn is_embedded_who_has_the_most(prev_token: Option<&str>, token: &str, rest_after: &str) -> bool {
    matches!(token, "has" | "have")
        && prev_token == Some("who")
        && preceded(multispace0, tag::<_, _, OracleError<'_>>("the most "))
            .parse(rest_after)
            .is_ok()
}

/// A copula negation introduced by a relative pronoun
/// ("creatures **that aren't** of the chosen type get -3/-3", Crippling Fear)
/// is the relative clause of the subject noun phrase, not the sentence's own
/// predicate. `is_restriction_predicate_verb` accepts "isn't"/"aren't" as a
/// predicate head for the layer-4 type-removal form ("~ isn't a creature until
/// end of turn", where nothing relative precedes it), so without this guard
/// the subject is truncated at "creatures that" and the qualifier plus the real
/// verb collapse into a bogus predicate over an unrestricted target. Only the
/// relative-pronoun + copula-negation shape is excluded; every other predicate
/// verb keeps splitting the subject exactly as before.
fn is_embedded_relative_copula_negation(prev_token: Option<&str>, token: &str) -> bool {
    matches!(prev_token, Some("that" | "who" | "which")) && is_copula_negation(token)
}

/// Whether `token` at a predicate-verb position sits inside a relative clause
/// of the subject noun phrase and therefore must not end the subject.
fn is_embedded_relative_clause_verb(
    prev_token: Option<&str>,
    token: &str,
    rest_after: &str,
) -> bool {
    is_embedded_who_has_the_most(prev_token, token, rest_after)
        || is_embedded_relative_copula_negation(prev_token, token)
}

pub(super) fn find_predicate_start(text: &str) -> Option<usize> {
    let lower = text.to_lowercase();
    let mut word_start = None;
    let mut prev_token: Option<&str> = None;

    for (idx, ch) in lower.char_indices() {
        if ch.is_whitespace() {
            if let Some(start) = word_start.take() {
                let token = &lower[start..idx];
                if !is_embedded_relative_clause_verb(prev_token, token, &lower[idx..])
                    && token_starts_predicate(token)
                {
                    return Some(start);
                }
                prev_token = Some(token);
            }
            continue;
        }

        if word_start.is_none() {
            word_start = Some(idx);
        }
    }

    if let Some(start) = word_start {
        let token = &lower[start..];
        if !is_embedded_relative_clause_verb(prev_token, token, "") && token_starts_predicate(token)
        {
            return Some(start);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn become_restriction_requires_a_complete_unqualified_tail() {
        // Dimir Keyrune's printed animation effect.
        assert_eq!(
            split_become_restriction(
                "This artifact becomes a 2/2 blue and black Horror artifact creature until end of turn and can't be blocked this turn."
            ),
            Some((
                "This artifact becomes a 2/2 blue and black Horror artifact creature until end of turn",
                "can't be blocked this turn.",
            ))
        );
        for text in [
            // Rhonas's Stalwart and Consecrate Land, respectively. The split
            // helper validates the tail independently of the preceding effect.
            "it gets +1/+1 until end of turn and can't be blocked by creatures with power 2 or less this turn.",
            "Enchanted land has indestructible and can't be enchanted by other Auras.",
            // Incite's conjoined attack instruction is a different grammar.
            "Target creature becomes red until end of turn and attacks this turn if able.",
            // Dimir Keyrune ends at the restriction and cannot exercise a
            // recognized restriction followed by another instruction.
            "This artifact becomes a 2/2 blue and black Horror artifact creature until end of turn and can't be blocked this turn and gains flying.",
        ] {
            assert_eq!(split_become_restriction(text), None, "{text}");
        }
    }

    #[test]
    fn become_restriction_rejects_unconsumed_closing_quote() {
        // Vronos, Masked Inquisitor grants "This creature can't be blocked."
        // Its quoted ability has no inner "and" to present the scanner with a
        // valid restriction prefix followed by a closing quote.
        let text = r#"This artifact becomes a 2/2 artifact creature with "This creature attacks each combat if able and can't be blocked this turn.""#;
        assert_eq!(split_become_restriction(text), None);
    }

    /// CR 613.1d + CR 613.1f: the "and gain(s) …" list after a base power and
    /// toughness set classifies each member with the shared animation grant
    /// classifier: "all creature types" is the type grant, not Changeling.
    #[test]
    fn base_pt_set_trailing_list_classifies_the_type_grant() {
        // Each tail is the printed text after "base power and toughness N/N".
        for (source, tail, expected) in [
            // "Until end of turn, that creature has base power and toughness
            // 4/4 and gains all creature types."
            (
                "Glamer Gifter",
                " and gains all creature types.",
                vec![AnimationGrant::AllCreatureTypes],
            ),
            // "{X}: Until end of turn, creatures you control have base power and
            // toughness X/X and gain all creature types."
            (
                "Mirror Entity",
                " and gain all creature types.",
                vec![AnimationGrant::AllCreatureTypes],
            ),
            // "As long as there are no cards in your library, this creature has
            // base power and toughness 10/10 and has flying and vigilance."
            (
                "Living Conundrum",
                " and has flying and vigilance.",
                vec![
                    AnimationGrant::Keyword(Keyword::Flying),
                    AnimationGrant::Keyword(Keyword::Vigilance),
                ],
            ),
        ] {
            assert_eq!(
                parse_base_pt_set_trailing_grants(tail),
                expected,
                "{source}: {tail}"
            );
        }
    }

    #[test]
    fn plural_arrival_replacement_type_grants_ability_with_entry() {
        let text =
            r#"They are Food artifacts with "{2}, {T}, Sacrifice this artifact: You gain 3 life.""#;
        let unbound = ParseContext::default();
        assert!(try_parse_plural_arrival_type_clause(text, &unbound).is_none());
        let ctx = ParseContext {
            prior_battlefield_arrivals: Some(TargetFilter::ParentTarget),
            ..ParseContext::default()
        };
        let Some(ClauseAst::SubjectPredicate { subject, predicate }) =
            try_parse_plural_arrival_type_clause(text, &ctx)
        else {
            panic!("expected a bound arrival predicate");
        };
        assert_eq!(subject.affected, Some(TargetFilter::ParentTarget));
        let PredicateAst::Continuous {
            effect: Effect::GenericEffect {
                static_abilities, ..
            },
            duration: Some(Duration::Permanent),
            onset: ContinuousEffectOnset::WithEntry,
            ..
        } = predicate.as_ref()
        else {
            panic!("expected an indefinite with-entry effect: {predicate:?}");
        };
        assert!(matches!(
            static_abilities[0].modifications.as_slice(),
            [
                ContinuousModification::SetCardTypes { .. },
                ContinuousModification::RemoveAllSubtypes { .. },
                ContinuousModification::AddSubtype { subtype },
                ContinuousModification::GrantAbility { .. }
            ] if subtype == "Food"
        ));
        assert!(try_parse_plural_arrival_type_clause(&format!("{text} extra"), &ctx).is_none());
    }

    #[test]
    fn r2_owner_anaphor_requires_prior_object_declaration() {
        let app = parse_subject_application("its owner", &mut ParseContext::default())
            .expect("owner subject");
        let subject = subject_phrase_ast(Some(app));
        let mut ctx = ParseContext::default();
        assert_eq!(owner_subject_seed(&subject, &ctx), None);
        ctx.chain_declared_object_target = Some(TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Card],
            ..Default::default()
        }));
        assert_eq!(
            owner_subject_seed(&subject, &ctx),
            Some((ControllerRef::ParentTargetOwner, TargetFilter::ParentTarget))
        );
        ctx.token_created_in_chain = true;
        assert_eq!(owner_subject_seed(&subject, &ctx), None);
        ctx.token_created_in_chain = false;
        ctx.chain_declared_object_target = Some(TargetFilter::Player);
        assert_eq!(owner_subject_seed(&subject, &ctx), None);
    }

    #[test]
    fn owner_anaphor_requires_one_numbered_object_disjunction() {
        use crate::parser::oracle_ir::context::DeclaredSlotEntry;
        use crate::types::ability::TargetChoiceTiming;

        let app = parse_subject_application("its owner", &mut ParseContext::default())
            .expect("owner subject");
        let subject = subject_phrase_ast(Some(app));
        let (target, rest) = parse_target_with_ctx(
            "creature or planeswalker an opponent controls",
            &mut ParseContext::default(),
        );
        assert!(rest.is_empty());
        assert!(matches!(&target, TargetFilter::Or { filters } if filters.len() == 2));
        let slot = DeclaredSlotEntry {
            index: Some(0),
            filter: target.clone(),
        };
        let ctx = ParseContext {
            chain_prior_chosen_target: Some(target),
            chain_declared_slots: DeclaredSlotRegistry::Known(vec![slot.clone()]),
            ..ParseContext::default()
        };
        assert_eq!(
            owner_subject_seed(&subject, &ctx),
            Some((ControllerRef::ParentTargetOwner, TargetFilter::ParentTarget))
        );

        let mixed = TargetFilter::Or {
            filters: vec![
                parse_target_with_ctx("creature", &mut ParseContext::default()).0,
                TargetFilter::Player,
            ],
        };
        let bare = "choose a creature you control";
        let mut bare_ctx = ParseContext::default();
        let Some(ChooseImperativeAst::TargetOnly {
            target: bare_target,
        }) = imperative::parse_choose_ast(bare, bare, &mut bare_ctx)
        else {
            panic!("bare choice must reach the TargetOnly producer");
        };
        assert_eq!(
            bare_ctx.declared_target_choice_timing,
            Some(TargetChoiceTiming::Resolution)
        );
        for (label, target) in [
            ("player alternative", mixed),
            ("pending bare choice", bare_target),
        ] {
            let adverse = ParseContext {
                chain_prior_chosen_target: Some(target.clone()),
                chain_declared_slots: DeclaredSlotRegistry::Known(vec![DeclaredSlotEntry {
                    filter: target,
                    ..slot.clone()
                }]),
                ..ctx.clone()
            };
            assert_eq!(owner_subject_seed(&subject, &adverse), None, "{label}");
        }

        for registry in [
            DeclaredSlotRegistry::Known(vec![]),
            DeclaredSlotRegistry::Known(vec![DeclaredSlotEntry {
                index: None,
                ..slot.clone()
            }]),
            DeclaredSlotRegistry::Known(vec![
                slot.clone(),
                DeclaredSlotEntry {
                    index: Some(1),
                    ..slot
                },
            ]),
            DeclaredSlotRegistry::Indeterminate,
        ] {
            let adverse = ParseContext {
                chain_declared_slots: registry,
                ..ctx.clone()
            };
            assert_eq!(
                owner_subject_seed(&subject, &adverse),
                None,
                "{:?}",
                adverse.chain_declared_slots
            );
        }
        for adverse in [
            ParseContext {
                chain_prior_chosen_target: None,
                ..ctx.clone()
            },
            ParseContext {
                token_created_in_chain: true,
                ..ctx.clone()
            },
            ParseContext {
                object_pronoun_ref: Some(TargetFilter::SelfRef),
                ..ctx
            },
        ] {
            assert_eq!(owner_subject_seed(&subject, &adverse), None);
        }
    }

    /// SHAPE: a printed disjunction declares one stack target and its owner
    /// uses that exact object in the move and terminal shuffle.
    #[test]
    fn disjunctive_owner_shuffle_keeps_one_stack_target() {
        use crate::types::ability::{
            LibraryInstructionActor, LibraryShuffleMode, TargetChoiceTiming,
        };
        use crate::types::zones::Zone;

        const SPELL: &str =
            "Choose target artifact or enchantment. Its owner shuffles it into their library.";
        let living_library_types = ["Artifact".to_string(), "Creature".to_string()];
        let living_library_subtypes = ["Book".to_string(), "Illusion".to_string()];
        let instant_types = ["Instant".to_string()];
        for (name, oracle, card_types, subtypes, expected_kind, types, controller) in [
            (
                "Living Library",
                "{6}, Sacrifice this creature: Choose target creature or planeswalker an opponent controls. Its owner shuffles it into their library.",
                living_library_types.as_slice(),
                living_library_subtypes.as_slice(),
                AbilityKind::Activated,
                [TypeFilter::Creature, TypeFilter::Planeswalker],
                Some(ControllerRef::Opponent),
            ),
            (
                "Deglamer",
                SPELL,
                instant_types.as_slice(),
                &[],
                AbilityKind::Spell,
                [TypeFilter::Artifact, TypeFilter::Enchantment],
                None,
            ),
            (
                "Unravel the Aether",
                SPELL,
                instant_types.as_slice(),
                &[],
                AbilityKind::Spell,
                [TypeFilter::Artifact, TypeFilter::Enchantment],
                None,
            ),
        ] {
            let face = crate::parser::oracle::parse_oracle_text(oracle, name, &[], card_types, subtypes);
            let [def] = face.abilities.as_slice() else {
                panic!("expected one ability: {:?}", face.abilities);
            };
            assert_eq!(def.kind, expected_kind);
            assert_eq!(def.target_choice_timing, TargetChoiceTiming::Stack);
            assert!(!def.optional_targeting);
            assert!(def.multi_target.is_none());
            assert_eq!(
                *def.effect,
                Effect::TargetOnly {
                    target: TargetFilter::Or {
                        filters: types.into_iter().map(|ty| TargetFilter::Typed(TypedFilter {
                            type_filters: vec![ty],
                            controller: controller.clone(),
                            ..TypedFilter::default()
                        })).collect(),
                    },
                }
            );
            let movement = def.sub_ability.as_deref().expect("selected object move");
            assert!(matches!(*movement.effect, Effect::ChangeZoneAll {
                actor: LibraryInstructionActor::Player { player: TargetFilter::ParentTargetOwner },
                destination: Zone::Library,
                target: TargetFilter::ParentTarget,
                library_shuffle: LibraryShuffleMode::TerminalShuffle,
                ..
            }), "{movement:?}");
            let shuffle = movement.sub_ability.as_deref().expect("owner's terminal shuffle");
            assert_eq!(*shuffle.effect, Effect::Shuffle { target: TargetFilter::ScopedPlayer });
            assert_eq!(shuffle.player_scope, Some(imperative::owner_library_shuffle_scope()));
            assert!(shuffle.sub_ability.is_none());
        }
    }

    /// SHAPE: owner actor, object exclusion, and optional count are independent
    /// axes of the declared-target subject grammar.
    #[test]
    fn declared_owner_subject_seed_accepts_only_one_pinned_object() {
        for (phrase, expected_multi, another) in [
            ("the owner of target creature", None, false),
            (
                "the owner of up to one target creature",
                Some(MultiTargetSpec::fixed(0, 1)),
                false,
            ),
            (
                "the owner of up to one other target nonland permanent",
                Some(MultiTargetSpec::fixed(0, 1)),
                true,
            ),
            ("the owner of another target creature", None, true),
            ("target creature's owner", None, false),
        ] {
            let app =
                parse_subject_application(phrase, &mut ParseContext::default()).expect(phrase);
            assert_eq!(app.affected, TargetFilter::ParentTargetOwner);
            assert_eq!(app.player_anaphor, None);
            assert_eq!(app.multi_target, expected_multi, "{phrase}");
            let Some(TargetFilter::Typed(filter)) = app.target.as_ref() else {
                panic!("{phrase}: expected a typed object target: {:?}", app.target);
            };
            assert_eq!(
                filter.properties.contains(&FilterProp::Another),
                another,
                "{phrase}"
            );
            let mut subject = subject_phrase_ast(Some(app));
            assert_eq!(
                subject_player_antecedent(&subject),
                Some(ControllerRef::ParentTargetOwner)
            );
            assert_eq!(
                subject_possessive_object_antecedent(&subject),
                Some(TargetFilter::ParentTarget)
            );
            for multi in [
                MultiTargetSpec::fixed(0, 0),
                MultiTargetSpec::fixed(0, 2),
                MultiTargetSpec::fixed(2, 1),
                MultiTargetSpec::unlimited(0),
                MultiTargetSpec::up_to(QuantityExpr::Ref {
                    qty: crate::types::ability::QuantityRef::Power {
                        scope: ObjectScope::Source,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                }),
            ] {
                subject.multi_target = Some(multi);
                assert_eq!(subject_player_antecedent(&subject), None);
                assert_eq!(subject_possessive_object_antecedent(&subject), None);
            }
        }
        for phrase in [
            "the owner of target player",
            "the owner of up to one other target player",
            "the owner of target creature nonsense",
            "the owner of another target creature nonsense",
            "the owner of target",
            "the owner of any target",
        ] {
            assert!(
                parse_subject_application(phrase, &mut ParseContext::default()).is_none(),
                "{phrase}"
            );
        }
    }

    #[test]
    fn compound_phase_out_has_one_target_slot_and_one_batch() {
        let mut ctx = ParseContext::default();
        let clause = try_parse_source_and_target_phase_out(
            "~ and up to one target creature you control phase out.",
            &mut ctx,
        )
        .expect("compound subject");
        assert!(matches!(clause.effect, Effect::TargetOnly { .. }));
        assert_eq!(clause.multi_target, Some(MultiTargetSpec::fixed(0, 1)));
        let child = clause.sub_ability.expect("one phasing batch");
        assert_eq!(
            *child.effect,
            Effect::PhaseOut {
                target: TargetFilter::Or {
                    filters: vec![TargetFilter::SelfRef, TargetFilter::ParentTarget]
                },
                scope: EffectScope::Single,
            }
        );
        assert!(child.multi_target.is_none() && child.sub_ability.is_none());
        for text in [
            "~ and target creature phase out and draw a card",
            "target creature and target creature phase out",
            "~ and target player phase out",
        ] {
            assert!(
                try_parse_source_and_target_phase_out(text, &mut ctx).is_none(),
                "{text}"
            );
        }
    }

    #[test]
    fn compound_phase_out_preserves_event_context_instead_of_declaring_it() {
        for secondary in [
            "target creature",
            "up to one target creature",
            "up to one other target creature",
            "another target creature",
        ] {
            let text = format!("~ and {secondary} phase out.");
            assert!(
                try_parse_source_and_target_phase_out(&text, &mut ParseContext::default())
                    .is_some(),
                "{text}"
            );
        }

        let mut ctx = ParseContext {
            subject: Some(TargetFilter::SelfRef),
            ..ParseContext::default()
        };
        let application =
            parse_subject_application("that creature", &mut ctx).expect("event-context creature");
        assert_eq!(application.target, Some(TargetFilter::TriggeringSource));
        assert!(
            parse_source_and_target_subjects(
                TextPair::new("~ and that creature", "~ and that creature"),
                &mut ctx,
            )
            .is_none(),
            "an event-context binding is not an announced target"
        );
        let clause = super::super::parse_effect_clause("~ and that creature phase out.", &mut ctx);
        assert_eq!(
            clause.effect,
            Effect::PhaseOut {
                target: TargetFilter::Or {
                    filters: vec![TargetFilter::SelfRef, TargetFilter::TriggeringSource],
                },
                scope: EffectScope::Single,
            },
            "declining the declared-target route must retain both contextual subjects"
        );
        assert!(clause.multi_target.is_none());
        assert!(clause.sub_ability.is_none());
    }
    use crate::types::ability::{
        AbilityKind, BasicLandType, ChoiceType, Comparator, ContinuousModification, ControllerRef,
        Effect, PtStat, PtValueScope, QuantityRef, TypeFilter,
    };
    use crate::types::ability::{AttackerBlockStatus, ThisWayCause};
    use crate::types::card_type::{CoreType, SubtypeSet, Supertype};
    use crate::types::identifiers::TrackedSetId;
    use crate::types::statics::BlockExceptionKind;

    /// A possessive-player subject phrase as the four printed-possessive arms
    /// build it: the actor filter plus the `ItsController` discriminant the pin
    /// requires.
    fn subject_phrase_with(affected: TargetFilter) -> SubjectPhraseAst {
        SubjectPhraseAst {
            affected: Some(affected),
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: Some(PlayerAnaphor::ItsController),
        }
    }

    /// CR 400.7 + CR 608.2c: TRIPWIRE for the safety property
    /// [`subject_possessive_object_antecedent`] rests on.
    ///
    /// The pin is sound only because every subject phrase it accepts resolves to
    /// a referent that carries a currency guard. It enforces that by requiring
    /// `PlayerAnaphor::ItsController`, which is a PROXY: the real property is
    /// "this possessor's runtime referent is pinned, not the unguarded
    /// source-fallback rung of `targeting::resolved_targets`".
    ///
    /// An attachment host is admitted separately, because it is carried as the
    /// subject's `target` and pinned at resolution (Reality Acid). The bare
    /// attached-host route (Strangling Grasp) carries no host and stamps no
    /// discriminant, so it must stay unpinnable.
    ///
    /// Asserted over PARSED phrases, not hand-built fixtures, because the
    /// coupling lives in which arm claims each phrase.
    #[test]
    fn only_a_pinned_referents_possessor_is_pinnable() {
        // Every phrase here resolves to the same actor filter; what differs is
        // whether the arm that claimed it printed the possessive anaphor.
        for (phrase, pinnable) in [
            // Printed possessive anaphors, referent pinned by the chain.
            ("its controller", true),
            ("their controller", true),
            ("that creature's controller", true),
            ("the permanent's controller", true),
            // Prints a possessor, but this route carries no host to pin.
            ("enchanted permanent's controller", false),
            // Bare player anaphors: print no possessor at all.
            ("that player", false),
            ("they", false),
        ] {
            let mut ctx = ParseContext {
                relative_player_scope: Some(ControllerRef::ParentTargetController),
                ..ParseContext::default()
            };
            let application = parse_subject_application(phrase, &mut ctx)
                .unwrap_or_else(|| panic!("{phrase:?} is a player subject"));
            // Reach guard: the distinction is real — every phrase here lands on
            // the same actor filter, so `affected` alone cannot separate them.
            assert_eq!(
                application.affected,
                TargetFilter::ParentTargetController,
                "{phrase:?} must reach the actor filter for this row to mean anything"
            );
            let antecedent = subject_possessive_object_antecedent(&SubjectPhraseAst {
                affected: Some(application.affected.clone()),
                target: application.target.clone(),
                multi_target: application.multi_target.clone(),
                inherits_parent: application.inherits_parent,
                is_optional: application.is_optional,
                player_anaphor: application.player_anaphor,
            });
            assert_eq!(
                antecedent.is_some(),
                pinnable,
                "{phrase:?}: pinnable should be {pinnable}, got {antecedent:?} \
                 (player_anaphor = {:?})",
                application.player_anaphor
            );
            if pinnable {
                assert_eq!(antecedent, Some(TargetFilter::ParentTarget));
            }
        }
        // With the host carried as the subject's object, the possessor is pinnable.
        let host = parse_attachment_host_possessor_sacrifice(
            "enchanted permanent's controller",
            "sacrifice it",
            &ParseContext::default(),
        )
        .expect("an attachment-host possessor");
        assert_eq!(
            subject_possessive_object_antecedent(&subject_phrase_ast(Some(host))),
            Some(TargetFilter::ParentTarget)
        );
    }

    /// CR 608.2c + CR 608.2k: the possessor of a PRINTED-possessive
    /// parent-target subject is the antecedent its predicate's bare object
    /// pronoun names. A source-possessive or non-possessive actor introduces
    /// none; a multi-target subject names no single object; and a subject that
    /// resolves to the same actor filter WITHOUT printing the possessive
    /// anaphor is refused, which is what keeps the pin off referents that carry
    /// no CR 400.7 currency guard (the bare attached-host route, Strangling Grasp).
    #[test]
    fn a_parent_target_possessive_subject_names_its_possessor() {
        for actor in [
            TargetFilter::ParentTargetController,
            TargetFilter::ParentTargetOwner,
        ] {
            assert_eq!(
                subject_possessive_object_antecedent(&subject_phrase_with(actor.clone())),
                Some(TargetFilter::ParentTarget),
                "{actor:?} is derived from a parent-target possessor"
            );
        }
        for other in [
            // "~'s controller sacrifices it" (Soul Ransom) — the possessor is
            // the ability's own source.
            TargetFilter::SourceController,
            TargetFilter::Controller,
            TargetFilter::TriggeringPlayer,
            TargetFilter::Player,
            TargetFilter::SelfRef,
        ] {
            assert_eq!(
                subject_possessive_object_antecedent(&subject_phrase_with(other.clone())),
                None,
                "{other:?} is not a parent-target possessive actor"
            );
        }
        assert_eq!(
            subject_possessive_object_antecedent(&SubjectPhraseAst {
                affected: None,
                ..subject_phrase_with(TargetFilter::ParentTargetController)
            }),
            None,
            "an unbound subject introduces no antecedent"
        );
        assert_eq!(
            subject_possessive_object_antecedent(&SubjectPhraseAst {
                multi_target: Some(MultiTargetSpec::exact(QuantityExpr::Fixed { value: 2 })),
                ..subject_phrase_with(TargetFilter::ParentTargetController)
            }),
            None,
            "CR 608.2c: each announced object is the antecedent in turn, so no single \
             ParentTarget can stand for them"
        );
        // Every non-`ItsController` variant is refused, whether a subject arm
        // stamps it today (`ThatPlayer`) or not (`They`).
        for pronoun in [PlayerAnaphor::ThatPlayer, PlayerAnaphor::They] {
            assert_eq!(
                subject_possessive_object_antecedent(&SubjectPhraseAst {
                    player_anaphor: Some(pronoun),
                    ..subject_phrase_with(TargetFilter::ParentTargetController)
                }),
                None,
                "{pronoun:?} prints no possessor — it re-states an antecedent an earlier \
                 clause introduced, so its predicate's pronoun keeps the nearer binding"
            );
        }
        // CR 400.7: a subject that reaches the actor filter without printing
        // the possessive anaphor is refused. `parse_target`'s attached-host
        // recognizer and the "`<noun>'s controller or that player`" disjunct
        // both land here without a host, so a `ParentTarget` pin could degrade
        // to the unguarded source-fallback rung of `targeting::resolved_targets`.
        assert_eq!(
            subject_possessive_object_antecedent(&SubjectPhraseAst {
                player_anaphor: None,
                ..subject_phrase_with(TargetFilter::ParentTargetController)
            }),
            None,
            "an undiscriminated route to the same actor filter must not be pinned"
        );
    }

    /// CR 613.1d: "isn't"/"aren't" head a type-removal predicate only when no
    /// relative pronoun introduces them. After "that"/"who"/"which" the copula
    /// negation belongs to the subject's relative clause and the real predicate
    /// verb that follows is where the subject ends.
    #[test]
    fn find_predicate_start_keeps_relative_clause_copula_negation_in_the_subject() {
        for (text, predicate) in [
            (
                "creatures that aren't of the chosen type get -3/-3 until end of turn",
                "get -3/-3 until end of turn",
            ),
            (
                "creatures that aren't elves get -1/-1 until end of turn",
                "get -1/-1 until end of turn",
            ),
            ("players who aren't you lose 1 life", "lose 1 life"),
            // Reach-guards for the unchanged splits: a copula negation with no
            // relative pronoun before it still heads the predicate, and an
            // earlier predicate verb still wins over a later relative clause.
            (
                "~ isn't a creature until end of turn",
                "isn't a creature until end of turn",
            ),
            (
                "that player can't activate abilities that aren't mana abilities",
                "can't activate abilities that aren't mana abilities",
            ),
        ] {
            let start = find_predicate_start(text)
                .unwrap_or_else(|| panic!("no predicate start found in {text:?}"));
            assert_eq!(&text[start..], predicate, "predicate split of {text:?}");
        }
    }

    #[test]
    fn they_ignores_controllerless_empty_typed_target_slot() {
        let mut only_empty = ParseContext {
            declared_target_slots: vec![TargetFilter::Typed(TypedFilter::default())],
            ..Default::default()
        };
        assert_eq!(
            resolve_they_pronoun(&mut only_empty, AnaphorConsumer::Other),
            TargetFilter::ParentTarget,
            "an empty object filter must not masquerade as a player slot"
        );

        let mut with_opponent = ParseContext {
            declared_target_slots: vec![
                TargetFilter::Typed(TypedFilter::default()),
                TargetFilter::Opponent,
            ],
            ..Default::default()
        };
        assert_eq!(
            resolve_they_pronoun(&mut with_opponent, AnaphorConsumer::Other),
            TargetFilter::ParentTargetSlot { index: 1 },
            "the sole genuine player slot must remain unambiguous"
        );
    }

    /// CR 608.2c: "they" after a declared player is that player, but every scope and
    /// trigger reading of "they" keeps its own value.
    #[test]
    fn they_after_a_declared_player_yields_to_scope_and_trigger_readings() {
        let they = |scope: Option<ControllerRef>, subject: Option<TargetFilter>, declared| {
            resolve_they_pronoun(
                &mut ParseContext {
                    prior_player_declaration: declared,
                    relative_player_scope: scope,
                    subject,
                    ..Default::default()
                },
                AnaphorConsumer::Other,
            )
        };
        assert_eq!(they(None, None, true), TargetFilter::ParentTargetController);
        assert_eq!(they(None, None, false), TargetFilter::ParentTarget);
        for (scope, expected) in [
            (ControllerRef::ScopedPlayer, TargetFilter::ScopedPlayer),
            (
                ControllerRef::ParentTargetOwner,
                TargetFilter::ParentTargetOwner,
            ),
            (
                ControllerRef::DefendingPlayer {
                    reading: AttackRelationReading::Current,
                },
                TargetFilter::DefendingPlayer {
                    reading: AttackRelationReading::Current,
                },
            ),
            (
                ControllerRef::DefendingPlayer {
                    reading: AttackRelationReading::AsDeclared,
                },
                TargetFilter::DefendingPlayer {
                    reading: AttackRelationReading::AsDeclared,
                },
            ),
            (
                ControllerRef::TriggeringPlayer,
                TargetFilter::TriggeringPlayer,
            ),
        ] {
            assert_eq!(they(Some(scope), None, true), expected);
        }
        assert_eq!(
            they(None, Some(TargetFilter::Player), true),
            TargetFilter::TriggeringPlayer
        );
    }

    /// CR 608.2c: triggerless "they" after a same-chain mass ("each …")
    /// clause names the frozen published set — the `TrackedSet{0}` sentinel
    /// the object-position grammar emits for "those creatures" — never the
    /// controller a bare `ParentTarget` would resolve to. Every earlier
    /// reading keeps precedence: trigger subject, player declaration, and
    /// combat/event scopes all win over the population. `AffectedObject` is
    /// the faithful consumer for the grant witness ("They gain haste");
    /// frameless, the consumer is unobservable.
    #[test]
    fn they_after_mass_population_binds_frozen_set_last() {
        let population = TargetFilter::Typed(TypedFilter::creature());
        let they = |scope: Option<ControllerRef>,
                    subject: Option<TargetFilter>,
                    declared: bool,
                    mass: Option<TargetFilter>| {
            resolve_they_pronoun(
                &mut ParseContext {
                    prior_player_declaration: declared,
                    relative_player_scope: scope,
                    subject,
                    chain_prior_mass_population: mass,
                    ..Default::default()
                },
                AnaphorConsumer::AffectedObject,
            )
        };
        assert_eq!(
            they(None, None, false, Some(population.clone())),
            TargetFilter::TrackedSet {
                id: TrackedSetId(0)
            },
            "triggerless 'they' with a prior mass population binds the frozen set"
        );
        assert_eq!(
            they(None, None, false, None),
            TargetFilter::ParentTarget,
            "without a population the bare fallback stands"
        );
        assert_eq!(
            they(
                None,
                None,
                false,
                Some(TargetFilter::TrackedSet {
                    id: TrackedSetId(0)
                })
            ),
            TargetFilter::ParentTarget,
            "a population read from the tracked set was not established by this \
             chain, so the bare anaphor stays for the cross-item relation pass"
        );
        assert_eq!(
            they(None, None, true, Some(population.clone())),
            TargetFilter::ParentTargetController,
            "a player declaration still wins over the population"
        );
        assert_eq!(
            they(
                Some(ControllerRef::DefendingPlayer {
                    reading: AttackRelationReading::Current
                }),
                None,
                false,
                Some(population.clone())
            ),
            TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::Current
            },
            "combat scope still wins over the population"
        );
        assert_eq!(
            they(
                None,
                Some(TargetFilter::TriggeringSource),
                false,
                Some(population.clone())
            ),
            population,
            "an object trigger subject reads the live population filter (Ardbert), not the sentinel"
        );
    }

    /// CR 608.2c + CR 611.2c: under an iterated-player frame, a bare "they" names
    /// the frame's player unless it is the affected object of a modification AND
    /// the nearest earlier clause acted on an object set; then the frameless
    /// object rules read it.
    #[test]
    fn they_names_an_iterated_player_unless_it_is_an_affected_object_set() {
        let object_set = Some(TargetFilter::TrackedSet {
            id: TrackedSetId(0),
        });
        let framed = |chain_prior_object_set: Option<TargetFilter>| ParseContext {
            relative_player_scope: Some(ControllerRef::ScopedPlayer),
            chain_prior_object_set,
            ..Default::default()
        };

        // (1) A player action keeps the frame even after an object set.
        assert_eq!(
            resolve_they_pronoun(&mut framed(object_set.clone()), AnaphorConsumer::Other),
            TargetFilter::ScopedPlayer,
        );
        // (2) The affected object after an object set names that set.
        assert_eq!(
            resolve_they_pronoun(
                &mut framed(object_set.clone()),
                AnaphorConsumer::AffectedObject
            ),
            TargetFilter::ParentTarget,
        );
        // (3) Once the frame yields, the nearer tracked-set operand beats the
        // farther mass population: `chain_prior_object_set` reads ONLY the
        // nearest clause, so `Some` proves the set clause is nearer than any
        // mass clause ("Untap those permanents. They gain haste" — "They" is
        // those permanents, not the head's pre-move population filter).
        let population =
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You));
        assert_eq!(
            resolve_they_pronoun(
                &mut ParseContext {
                    subject: Some(TargetFilter::Typed(TypedFilter::creature())),
                    chain_prior_mass_population: Some(population.clone()),
                    ..framed(object_set.clone())
                },
                AnaphorConsumer::AffectedObject,
            ),
            TargetFilter::TrackedSet {
                id: TrackedSetId(0)
            },
        );
        // (3b) With no nearer set operand, the mass population still wins
        // (Ardbert: "… on each legendary creature you control. They gain
        // vigilance until end of turn").
        assert_eq!(
            resolve_they_pronoun(
                &mut ParseContext {
                    subject: Some(TargetFilter::Typed(TypedFilter::creature())),
                    chain_prior_mass_population: Some(population.clone()),
                    ..Default::default()
                },
                AnaphorConsumer::AffectedObject,
            ),
            population,
        );
        // (4) ... and a declared player still reads as "that player".
        assert_eq!(
            resolve_they_pronoun(
                &mut ParseContext {
                    prior_player_declaration: true,
                    ..framed(object_set)
                },
                AnaphorConsumer::AffectedObject,
            ),
            TargetFilter::ParentTargetController,
        );
        // (5) With no object antecedent, the affected "they" is the frame's player
        // (Champions of Minas Tirith: "they can't attack you this combat").
        assert_eq!(
            resolve_they_pronoun(&mut framed(None), AnaphorConsumer::AffectedObject),
            TargetFilter::ScopedPlayer,
        );
    }

    /// CR 105.3 + CR 106.1a: "becomes that color" (Foraging Wickermaw) maps to the
    /// same `AddChosenColor` reader as "the chosen color" (Puca's Eye) — only the
    /// upstream writer differs (mana production vs `Effect::Choose`). Regression-
    /// guards the sibling arms so a future edit can't drop them.
    #[test]
    fn become_that_color_maps_to_add_chosen_color() {
        assert!(matches!(
            try_parse_become_color_modification("that color"),
            Some(ContinuousModification::AddChosenColor {
                mode: ColorChangeMode::Set
            })
        ));
        assert!(matches!(
            try_parse_become_color_modification("the chosen color"),
            Some(ContinuousModification::AddChosenColor {
                mode: ColorChangeMode::Set
            })
        ));
        assert!(matches!(
            try_parse_become_color_modification("all colors"),
            Some(ContinuousModification::SetColor { .. })
        ));
        // Unrelated predicates still fall through (the animation path handles them).
        assert!(try_parse_become_color_modification("a giant lizard").is_none());
        assert_eq!(
            try_parse_become_basic_land_type_modifications("Swamps"),
            Some(vec![ContinuousModification::SetBasicLandType {
                land_type: BasicLandType::Swamp,
            }])
        );
        assert!(try_parse_become_basic_land_type_modifications("black").is_none());
    }

    // CR 702.62a + CR 702.62b + CR 611.2a: "Cards exiled this way gain suspend"
    // (unconditional form — no "that don't have" clause) must produce the
    // GenericEffect{AddKeyword(Suspend), ParentTarget, Permanent} shape that
    // matches the singular Jhoira/Tenth suspend-grant, with no condition set.
    #[test]
    fn exiled_this_way_suspend_grant_matches_singular_shape() {
        use crate::types::keywords::Keyword;
        let ctx = ParseContext::default();
        let clause =
            try_parse_exiled_this_way_keyword_grant("Cards exiled this way gain suspend", &ctx)
                .expect("should recognize the unconditional set-referencing suspend grant");
        assert_eq!(clause.duration, Some(Duration::Permanent));
        // No condition on the unconditional form.
        assert_eq!(clause.condition, None);
        let Effect::GenericEffect {
            static_abilities,
            duration,
            target,
            end_cost: _,
        } = &clause.effect
        else {
            panic!("expected GenericEffect, got {:?}", clause.effect);
        };
        assert_eq!(*duration, Some(Duration::Permanent));
        assert_eq!(*target, Some(TargetFilter::ParentTarget));
        assert_eq!(static_abilities.len(), 1);
        assert!(static_abilities[0].modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::AddKeyword {
                keyword: Keyword::Suspend { .. }
            }
        )));
    }

    // Building-block proof: the recognizer is parameterized on the keyword, not
    // Suspend-hardcoded. A synthetic "cards exiled this way gain flying" must
    // produce an AddKeyword(Flying) grant with no condition.
    #[test]
    fn exiled_this_way_grant_is_keyword_parameterized() {
        use crate::types::keywords::Keyword;
        let ctx = ParseContext::default();
        let clause =
            try_parse_exiled_this_way_keyword_grant("Cards exiled this way gain flying", &ctx)
                .expect("should recognize a keyword-parameterized set grant");
        assert_eq!(clause.condition, None);
        let Effect::GenericEffect {
            static_abilities, ..
        } = &clause.effect
        else {
            panic!("expected GenericEffect, got {:?}", clause.effect);
        };
        assert!(static_abilities[0].modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::AddKeyword {
                keyword: Keyword::Flying
            }
        )));
    }

    // Strict-failure guard: the "that don't have <kw>" restrictive clause
    // produces a documented strict-failure (None) because the correct per-card
    // object-scoped condition is not yet implemented. Both keyword variants must
    // be rejected so the chunk falls through to Unimplemented.
    #[test]
    fn exiled_this_way_with_restrictive_clause_is_strict_failure() {
        let ctx = ParseContext::default();
        assert!(
            try_parse_exiled_this_way_keyword_grant(
                "Cards exiled this way that don't have suspend gain suspend",
                &ctx,
            )
            .is_none(),
            "suspend restrictive clause must strict-fail"
        );
        assert!(
            try_parse_exiled_this_way_keyword_grant(
                "Cards exiled this way that don't have flying gain flying",
                &ctx,
            )
            .is_none(),
            "flying restrictive clause must strict-fail"
        );
    }

    // Strict-failure guard: a non-"gain <kw>" predicate after the subject head
    // must decline (return None) so the chunk falls through to normal dispatch
    // rather than producing a wrong continuous grant.
    #[test]
    fn exiled_this_way_grant_declines_non_keyword_predicate() {
        let ctx = ParseContext::default();
        assert!(try_parse_exiled_this_way_keyword_grant(
            "Cards exiled this way are put into their owner's graveyard",
            &ctx,
        )
        .is_none());
    }

    // CR 608.2c: The Wedding of River Song — full spell chain. Both Defect B
    // ("then target opponent does the same") and Defect C ("cards exiled this
    // way that don't have suspend gain suspend") are documented strict-failures
    // (`Unimplemented`): Defect B pending cross-cutting opponent-choice routing,
    // Defect C pending an object-scoped condition variant that applies per
    // exiled card rather than per spell source (see
    // try_parse_exiled_this_way_keyword_grant). Neither should degenerate into
    // the prior silent `ChangeZone{empty, Opponent}` misparse.
    #[test]
    fn wedding_of_river_song_chain_strict_failures_are_documented() {
        let def = super::super::parse_effect_chain(
            "Draw two cards, then you may exile a nonland card from your hand with a \
             number of time counters on it equal to its mana value. Then target \
             opponent does the same. Cards exiled this way that don't have suspend \
             gain suspend.\nTime travel.",
            AbilityKind::Spell,
        );

        // Walk the whole def + sub_ability tree collecting every effect.
        fn collect<'a>(def: &'a AbilityDefinition, out: &mut Vec<&'a Effect>) {
            out.push(&def.effect);
            if let Some(sub) = &def.sub_ability {
                collect(sub, out);
            }
            if let Some(els) = &def.else_ability {
                collect(els, out);
            }
        }
        let mut effects = Vec::new();
        collect(&def, &mut effects);

        // Defect B: "does the same" lowers to a DOCUMENTED strict-failure keyed on
        // the typed subject — never the degenerate `ChangeZone{empty, Opponent}`.
        assert!(
            effects.iter().any(|e| matches!(
                e,
                // allow-noncombinator: test assertion on the stable snake_case Unimplemented pattern-class key, not parser dispatch
                Effect::Unimplemented { name, .. } if name == "target_opponent_does_the_same"
            )),
            "expected the documented 'does the same' strict-failure, got {effects:#?}"
        );
        assert!(
            !effects.iter().any(|e| matches!(
                e,
                Effect::ChangeZone {
                    destination: crate::types::zones::Zone::Exile,
                    target: TargetFilter::Typed(tf),
                    ..
                } if tf.controller == Some(ControllerRef::Opponent) && tf.type_filters.is_empty()
            )),
            "the degenerate empty-Opponent exile misparse must be gone"
        );

        // Defect C: "cards exiled this way that don't have suspend gain suspend"
        // must NOT produce a GenericEffect suspend grant. The "that don't have"
        // restrictive clause strict-fails until an object-scoped condition exists.
        fn chain_has_suspend_grant(def: &AbilityDefinition) -> bool {
            use crate::types::keywords::Keyword;
            let here = matches!(
                &*def.effect,
                Effect::GenericEffect { static_abilities, .. }
                    if static_abilities.iter().any(|s| s.modifications.iter().any(|m| matches!(
                        m,
                        ContinuousModification::AddKeyword { keyword: Keyword::Suspend { .. } }
                    )))
            );
            here || def
                .sub_ability
                .as_ref()
                .is_some_and(|s| chain_has_suspend_grant(s))
        }
        assert!(
            !chain_has_suspend_grant(&def),
            "Defect C must not produce a GenericEffect suspend grant (strict-failure expected)"
        );
    }

    // CR 611.3a + CR 702.16: Dominaria's Judgment — "creatures you control gain
    // protection from white if you control a Plains, from blue if you control an
    // Island, ..., and from green if you control a Forest" must emit one
    // conditionally-gated grant PER color, each gated on its own land. The prior
    // generic path collapsed the list into a single static keeping only the final
    // (Forest) condition and left the other colors as raw `CardType` strings.
    #[test]
    fn conditional_protection_grant_list_gates_each_color_on_its_own_land() {
        use crate::types::ability::StaticCondition;
        use crate::types::keywords::{Keyword, ProtectionTarget};
        use crate::types::mana::ManaColor;

        let def = super::super::parse_effect_chain(
            "Until end of turn, creatures you control gain protection from white if \
             you control a Plains, from blue if you control an Island, from black if \
             you control a Swamp, from red if you control a Mountain, and from green \
             if you control a Forest.",
            AbilityKind::Spell,
        );
        let Effect::GenericEffect {
            static_abilities, ..
        } = &*def.effect
        else {
            panic!("expected GenericEffect, got {:?}", def.effect);
        };
        assert_eq!(
            static_abilities.len(),
            5,
            "one conditional grant per color, got {static_abilities:?}"
        );

        // Each color must be gated on its matching basic land type.
        let expected = [
            (ManaColor::White, "Plains"),
            (ManaColor::Blue, "Island"),
            (ManaColor::Black, "Swamp"),
            (ManaColor::Red, "Mountain"),
            (ManaColor::Green, "Forest"),
        ];
        for (color, land) in expected {
            let found = static_abilities.iter().any(|sd| {
                let grants_color = sd
                    .modifications
                    .contains(&ContinuousModification::AddKeyword {
                        keyword: Keyword::Protection(ProtectionTarget::Color(color)),
                    });
                let gated_on_land = matches!(
                    &sd.condition,
                    Some(StaticCondition::IsPresent { filter })
                        if format!("{filter:?}").contains(land)
                );
                grants_color && gated_on_land
            });
            assert!(
                found,
                "expected protection from {color:?} gated on controlling a {land}, \
                 got {static_abilities:?}"
            );
        }
    }

    // CR 613.1d: "~ isn't a <core type>" must lower to a one-shot continuous
    // effect that REMOVES the type (RemoveType modification on SelfRef). Building
    // block for Blink's Alien Angel token ("this token isn't a creature until end
    // of turn"); exercised here on the normalized self-ref form.
    #[test]
    fn self_ref_isnt_a_creature_removes_type() {
        let effect = super::super::parse_effect("~ isn't a creature");
        let Effect::GenericEffect {
            static_abilities, ..
        } = effect
        else {
            panic!("expected GenericEffect, got {effect:?}");
        };
        assert!(
            static_abilities[0].modifications.iter().any(|m| matches!(
                m,
                ContinuousModification::RemoveType {
                    core_type: crate::types::card_type::CoreType::Creature
                }
            )),
            "expected RemoveType(Creature), got {:?}",
            static_abilities[0].modifications
        );
    }

    // CR 120.1 + CR 608.2c: "each <object class> [you control] deals N damage to
    // <recipient>" parses to `EachSourceDealsDamage` (per-source iteration), NOT a
    // single ability-sourced `DealDamage`. Building-block tests, one per cluster
    // recipient shape, fed the full clause text via `parse_effect`.
    #[test]
    fn each_source_deals_damage_parent_target_recipient() {
        // Missy branch[0]: in a standalone clause with no chain registry, "that
        // <recipient>" falls back to the parent target → Shared(ParentTarget).
        // A full card whose earlier clause declares a matching slot binds that
        // slot instead (e.g. Case of the Gateway Express's chosen creature).
        let effect = super::super::parse_effect(
            "each artifact creature you control deals 1 damage to that opponent",
        );
        let Effect::EachSourceDealsDamage {
            sources,
            amount,
            recipient,
        } = effect
        else {
            panic!("expected EachSourceDealsDamage, got {effect:?}");
        };
        assert!(matches!(sources, TargetFilter::Typed(_)), "got {sources:?}");
        assert_eq!(amount, QuantityExpr::Fixed { value: 1 });
        assert_eq!(
            recipient,
            EachDamageRecipient::Shared(TargetFilter::ParentTarget)
        );
    }

    #[test]
    fn each_source_deals_damage_triggering_source_recipient() {
        // Sarkhan the Masterless: "that creature" = the attacker that triggered the
        // ability → Shared(TriggeringSource).
        let effect =
            super::super::parse_effect("each Dragon you control deals 1 damage to that creature");
        let Effect::EachSourceDealsDamage { recipient, .. } = effect else {
            panic!("expected EachSourceDealsDamage, got {effect:?}");
        };
        assert_eq!(
            recipient,
            EachDamageRecipient::Shared(TargetFilter::TriggeringSource)
        );
    }

    #[test]
    fn each_source_deals_damage_any_target_recipient() {
        // Princess Snowfall: "any target" → Shared(Any).
        let effect =
            super::super::parse_effect("each Dwarf you control deals 1 damage to any target");
        let Effect::EachSourceDealsDamage { recipient, .. } = effect else {
            panic!("expected EachSourceDealsDamage, got {effect:?}");
        };
        assert_eq!(recipient, EachDamageRecipient::Shared(TargetFilter::Any));
    }

    #[test]
    fn each_source_deals_damage_each_controller_recipient() {
        // Rakdos Charm mode 3: "its controller" → EachController (per-source).
        let effect = super::super::parse_effect("each creature deals 1 damage to its controller");
        let Effect::EachSourceDealsDamage {
            sources,
            amount,
            recipient,
        } = effect
        else {
            panic!("expected EachSourceDealsDamage, got {effect:?}");
        };
        assert!(matches!(sources, TargetFilter::Typed(_)), "got {sources:?}");
        assert_eq!(amount, QuantityExpr::Fixed { value: 1 });
        assert_eq!(recipient, EachDamageRecipient::EachController);
    }

    #[test]
    fn each_of_those_deals_to_the_other_is_pairwise_damage() {
        let text = "each of those creatures deals damage equal to its toughness to the other";
        let mut ctx = ParseContext {
            declared_target_slots: vec![
                TargetFilter::Typed(TypedFilter::creature()),
                TargetFilter::Typed(TypedFilter::creature()),
            ],
            ..Default::default()
        };
        let effect = try_parse_each_source_deals_damage(text, &mut ctx)
            .expect("declared object pair parses")
            .effect;
        let Effect::EachSourceDealsDamage {
            sources,
            amount,
            recipient,
        } = effect
        else {
            panic!("expected pairwise EachSourceDealsDamage, got {effect:?}");
        };
        assert_eq!(sources, TargetFilter::ParentTarget);
        assert!(crate::types::ability::quantity_expr_contains_scope(
            &amount,
            ObjectScope::BatchSource,
        ));
        assert!(matches!(
            recipient,
            EachDamageRecipient::OtherBatchSource { source_filters }
                if source_filters.iter().all(|filter| matches!(
                    filter.as_ref(),
                    TargetFilter::Typed(typed)
                        if typed.type_filters.contains(&TypeFilter::Creature)
                ))
        ));
        assert!(!is_the_other_recipient("the other player"));
        assert!(!has_pairwise_other_recipient(
            "deals damage equal to its toughness to the other player"
        ));
        assert!(try_parse_each_source_deals_damage(text, &mut ParseContext::default()).is_none());
    }

    /// CR 120.3: `has_itself_recipient` accepts "itself" only as the whole recipient
    /// phrase, optionally followed by the " equal to …" amount tail. The positive
    /// control is the printed predicate of Solar Blaze, Wave of Reckoning and The
    /// Akroan War III ("deals damage to itself equal to its power."); those three are
    /// the only printings of the group self-damage shape. The compound recipient
    /// below is synthetic (nearest printing: Solar Blaze) and pins the Pattern 2 end
    /// anchor: dropping `all_consuming` would let "itself and …" lower to a
    /// per-source self hit. "its controller" is Rakdos Charm's printed recipient and
    /// pins the sibling recipient grammar.
    #[test]
    fn has_itself_recipient_requires_the_whole_recipient_phrase() {
        assert!(has_itself_recipient(
            "deals damage to itself equal to its power."
        ));
        assert!(!has_itself_recipient(
            "deals 1 damage to itself and each other creature."
        ));
        assert!(!has_itself_recipient("deals 1 damage to its controller."));
    }

    #[test]
    fn each_enchantment_deals_to_its_controller_each_controller() {
        // Aura Barbs clause 1, exact text → EachController with amount 2.
        let effect =
            super::super::parse_effect("each enchantment deals 2 damage to its controller");
        let Effect::EachSourceDealsDamage {
            amount, recipient, ..
        } = effect
        else {
            panic!("expected EachSourceDealsDamage, got {effect:?}");
        };
        assert_eq!(amount, QuantityExpr::Fixed { value: 2 });
        assert_eq!(recipient, EachDamageRecipient::EachController);
    }

    // CR 303.4 (DEFERRED §9): the per-attachment host recipient is not yet modeled —
    // the clause must fail CLOSED to `Unimplemented` (replacing today's live
    // `DealDamage{Fixed 2, ParentTarget}` misparse). Asserts the §6 step-1 reorder
    // fires BEFORE the subject-parse requirement (Aura Barbs clause 2).
    #[test]
    fn each_aura_attached_damage_defers_to_unimplemented() {
        let effect = super::super::parse_effect(
            "each Aura attached to a creature deals 2 damage to the creature it's attached to",
        );
        assert!(
            matches!(effect, Effect::Unimplemented { .. }),
            "expected Unimplemented, got {effect:?}"
        );
    }

    // Negative: a player-shaped subject must NOT be captured — it falls through so
    // "each player ..." keeps its existing per-player handling.
    #[test]
    fn each_player_subject_is_not_each_source_deals_damage() {
        let effect = super::super::parse_effect("each player draws a card");
        assert!(
            !matches!(effect, Effect::EachSourceDealsDamage { .. }),
            "player subject wrongly captured: {effect:?}"
        );
    }

    // Negative: a self-source broadcast ("~ deals N damage to each creature",
    // DamageAll) is NOT a per-source class — it must fall through.
    #[test]
    fn self_source_damage_each_creature_is_not_each_source_deals_damage() {
        let effect = super::super::parse_effect("~ deals 1 damage to each creature");
        assert!(
            !matches!(effect, Effect::EachSourceDealsDamage { .. }),
            "self-source broadcast wrongly captured: {effect:?}"
        );
    }

    // Negative: a SINGULAR anaphoric source ("that creature" = TriggeringSource,
    // Flametongue Kavu Avatar) denotes ONE source, not a class — must NOT be
    // captured (it would wrongly broadcast across all creatures).
    #[test]
    fn singular_that_creature_source_is_not_each_source_deals_damage() {
        let effect = super::super::parse_effect("that creature deals 1 damage to target creature");
        assert!(
            !matches!(effect, Effect::EachSourceDealsDamage { .. }),
            "singular anaphoric source wrongly captured: {effect:?}"
        );
    }

    // Negative: an Aura's "enchanted creature deals 1 damage to its owner" (Enslave)
    // is a single AttachedTo source — must NOT be captured as a class.
    #[test]
    fn enchanted_creature_source_is_not_each_source_deals_damage() {
        let effect = super::super::parse_effect("enchanted creature deals 1 damage to its owner");
        assert!(
            !matches!(effect, Effect::EachSourceDealsDamage { .. }),
            "enchanted-creature source wrongly captured: {effect:?}"
        );
    }

    // Negative: damage nested inside a GRANTED ability ("each creature you control
    // gains '{T}: This creature deals 1 damage to target player...'", Stensia) is
    // not a direct per-source damage — the predicate's main verb is "gains", so it
    // must NOT be captured.
    #[test]
    fn granted_ability_damage_is_not_each_source_deals_damage() {
        let effect = super::super::parse_effect(
            "each creature you control gains \"{T}: This creature deals 1 damage to target player or planeswalker\" until end of turn",
        );
        assert!(
            !matches!(effect, Effect::EachSourceDealsDamage { .. }),
            "granted-ability damage wrongly captured: {effect:?}"
        );
    }

    // CR 120.1 + CR 608.2: a per-source OWN-power amount ("each creature you
    // control deals damage equal to its power") now parses to
    // `EachSourceDealsDamage` with the deferred pronoun rebound to the
    // per-batch-source scope — the per-source resolver reads each batch
    // member's OWN power (the filter-source own-power class). The guard change
    // captures a 10-card class — Bartz and Boko, Judgment of
    // Alexander, Kamahl's Will, Master of the Wild Hunt, Moonlight Hunt, Nissa's
    // Judgment, Sarkhan the Mad, Season's Beatings, Signature Slam, and The Bears
    // of Littjara. Master of the Wild Hunt's "tapped this way" source rider now
    // parses with `TrackedSetFiltered{Wolf, caused_by: Some(Tapped)}` sources
    // (see `each_tapped_this_way_subject_parses_tracked_set_sources`), leaving
    // Season's Beatings' "random" recipient as the only rider the filter model
    // cannot express, pinned to fail CLOSED as `Unimplemented` (see
    // `each_seasons_beatings_random_recipient_fails_closed`). EIGHT members are
    // clean filter-class BatchSource members; the tests below pin each distinct source-filter shape
    // (own-power "any target", "each other", composed amount, union subtype,
    // +1/+1-counter property). The "any target" recipient
    // stays `Shared(Any)` (pinned by `each_source_deals_damage_any_target_recipient`
    // for the fixed-amount form; this flips the own-power form to the same
    // shape).
    #[test]
    fn each_source_own_power_amount_is_each_source_deals_damage() {
        let effect = super::super::parse_effect(
            "each creature you control deals damage equal to its power to any target",
        );
        assert!(
            matches!(
                effect,
                Effect::EachSourceDealsDamage {
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::Power { scope: ObjectScope::BatchSource, .. }
                    },
                    ..
                }
            ),
            "own-power amount must now parse as EachSourceDealsDamage with BatchSource scope: {effect:?}"
        );
        let Effect::EachSourceDealsDamage { recipient, .. } = effect else {
            unreachable!("matched above");
        };
        assert_eq!(
            recipient,
            EachDamageRecipient::Shared(TargetFilter::Any),
            "own-power 'any target' recipient must stay Shared(Any)"
        );
    }

    // CR 120.1 + CR 608.2: Bartz and Boko's ETB trigger BODY — verbatim Oracle.
    // The "each other Bird you control" subject binds the "its power" pronoun to
    // the per-batch-source scope, and the "other" exclusion is preserved on the
    // source filter.
    #[test]
    fn bartz_trigger_each_other_bird_own_power_is_each_source_deals_damage() {
        let effect = super::super::parse_effect(
            "each other Bird you control deals damage equal to its power to target creature an opponent controls",
        );
        let Effect::EachSourceDealsDamage {
            sources,
            amount,
            recipient,
        } = effect
        else {
            panic!("expected EachSourceDealsDamage, got {effect:?}");
        };
        assert!(
            matches!(
                amount,
                QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::BatchSource,
                        ..
                    }
                }
            ),
            "Bartz amount must be Ref(Power{{BatchSource}}), got {amount:?}"
        );
        let TargetFilter::Typed(filter) = sources else {
            panic!("expected a Typed source filter, got {sources:?}");
        };
        assert!(
            filter
                .properties
                .iter()
                .any(|p| matches!(p, FilterProp::Another)),
            "Bartz 'each other Bird' must carry FilterProp::Another, got {filter:?}"
        );
        assert_eq!(filter.controller, Some(ControllerRef::You));
        assert!(
            filter
                .type_filters
                .iter()
                .any(|tf| matches!(tf, TypeFilter::Subtype(s) if s == "Bird")),
            "expected a Bird subtype, got {filter:?}"
        );
        assert_eq!(
            recipient,
            EachDamageRecipient::Shared(TargetFilter::Typed(
                TypedFilter::new(TypeFilter::Creature).controller(ControllerRef::Opponent)
            )),
            "Bartz recipient is a creature an opponent controls"
        );
    }

    // CR 120.1 + CR 608.2: Judgment of Alexander's delayed-trigger BODY — verbatim
    // Oracle. "that creature" (the prevented-damage source) resolves to
    // `TriggeringSource`, unchanged.
    #[test]
    fn judgment_of_alexander_each_commander_own_power_is_each_source_deals_damage() {
        let effect = super::super::parse_effect(
            "each commander creature you control deals damage equal to its power to that creature",
        );
        let Effect::EachSourceDealsDamage {
            amount, recipient, ..
        } = effect
        else {
            panic!("expected EachSourceDealsDamage, got {effect:?}");
        };
        assert!(
            matches!(
                amount,
                QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::BatchSource,
                        ..
                    }
                }
            ),
            "Judgment of Alexander amount must be Ref(Power{{BatchSource}}), got {amount:?}"
        );
        assert_eq!(
            recipient,
            EachDamageRecipient::Shared(TargetFilter::TriggeringSource),
            "Judgment of Alexander 'that creature' recipient is TriggeringSource"
        );
    }

    // CR 120.1 + CR 608.2: Signature Slam's spell-chain clause — verbatim Oracle.
    #[test]
    fn signature_slam_each_modified_own_power_is_each_source_deals_damage() {
        let effect = super::super::parse_effect(
            "each modified creature you control deals damage equal to its power to target creature you don't control",
        );
        let Effect::EachSourceDealsDamage {
            amount, recipient, ..
        } = effect
        else {
            panic!("expected EachSourceDealsDamage, got {effect:?}");
        };
        assert!(
            matches!(
                amount,
                QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::BatchSource,
                        ..
                    }
                }
            ),
            "Signature Slam amount must be Ref(Power{{BatchSource}}), got {amount:?}"
        );
        assert_eq!(
            recipient,
            EachDamageRecipient::Shared(TargetFilter::Typed(
                TypedFilter::new(TypeFilter::Creature).controller(ControllerRef::Opponent)
            )),
            "Signature Slam recipient is a creature you don't control"
        );
    }

    // CR 120.1 + CR 608.2: a COMPOSED per-source amount rebinds the pronoun
    // through every wrapper — "its power plus its toughness" →
    // Sum{Power{BatchSource}, Toughness{BatchSource}} (both leaves rebound).
    //
    // The composed rebind is exercised with the "plus" sum rather than
    // "twice its power": the shared amount parser binds the "its" in "twice
    // its power" to `ObjectScope::Source` before the anaphoric guard ever
    // runs (pre-existing parser behavior; only DIRECT "its power" / "its
    // toughness" and the "plus" sum preserve the deferred `Anaphoric`
    // scope). The Sum fixture proves the identical mechanism — rebind
    // through composition — with a form that genuinely keeps the pronoun
    // deferred.
    #[test]
    fn composed_per_source_amount_rebinds_through_wrappers() {
        let effect = super::super::parse_effect(
            "each Bird you control deals damage equal to its power plus its toughness to target creature",
        );
        let Effect::EachSourceDealsDamage { amount, .. } = effect else {
            panic!("expected EachSourceDealsDamage, got {effect:?}");
        };
        assert_eq!(
            amount,
            QuantityExpr::Sum {
                exprs: vec![
                    QuantityExpr::Ref {
                        qty: QuantityRef::Power {
                            scope: ObjectScope::BatchSource,
                            target_slot: crate::types::ability::PowerTargetSlot::Derived,
                        }
                    },
                    QuantityExpr::Ref {
                        qty: QuantityRef::Toughness {
                            scope: ObjectScope::BatchSource
                        }
                    },
                ],
            },
            "composed per-source amount must rebind both inner pronouns to BatchSource: {amount:?}"
        );
    }

    // Regression: the FIXED-amount form is unchanged.
    #[test]
    fn each_source_deals_damage_fixed_amount_regression() {
        let effect =
            super::super::parse_effect("each Dwarf you control deals 1 damage to any target");
        let Effect::EachSourceDealsDamage { amount, .. } = effect else {
            panic!("expected EachSourceDealsDamage, got {effect:?}");
        };
        assert_eq!(amount, QuantityExpr::Fixed { value: 1 });
    }

    // Negative + reach-guard pair: a UNIFORM dynamic amount ("equal to the number
    // of artifacts you control") has no anaphoric pronoun, so it stays on the
    // prior rejection path — NOT captured. The positive control (same input minus
    // nothing, with the "its power" pronoun) parses to `EachSourceDealsDamage` in
    // the SAME test, so if the guard were wrongly loosened to accept every
    // non-Fixed, the positive still parses and the negative fails — the negative
    // is not vacuous (the only delta is the pronoun).
    #[test]
    fn uniform_dynamic_amount_rejected_with_pronoun_positive_reach_guard() {
        let negative = super::super::parse_effect(
            "each Bird you control deals damage equal to the number of artifacts you control to target creature",
        );
        assert!(
            !matches!(negative, Effect::EachSourceDealsDamage { .. }),
            "uniform dynamic amount must NOT be captured (non-anaphoric): {negative:?}"
        );
        let positive = super::super::parse_effect(
            "each Bird you control deals damage equal to its power to target creature",
        );
        assert!(
            matches!(
                positive,
                Effect::EachSourceDealsDamage {
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::Power { scope: ObjectScope::BatchSource, .. }
                    },
                    ..
                }
            ),
            "reach-guard: the pronoun form must still parse as EachSourceDealsDamage(BatchSource): {positive:?}"
        );
    }

    // CR 120.1 + CR 608.2: Moonlight Hunt — verbatim Oracle clause parsed as a
    // standalone fragment (empty chain registry). The source filter carries the
    // Wolf-or-Werewolf subtype UNION (TypeFilter::AnyOf) with controller You,
    // the own-power amount is Ref(Power{BatchSource}), and without an earlier
    // declared slot the "that creature" recipient falls back to TriggeringSource.
    // On the full card, "Choose target creature you don't control" declares slot
    // 0, which the each-source recipient binds instead. Distinct source-filter
    // shape from Bartz's "other Bird" and the composed-amount tests.
    #[test]
    fn moonlight_hunt_union_subtype_own_power_is_each_source_deals_damage() {
        let effect = super::super::parse_effect(
            "Each creature you control that's a Wolf or a Werewolf deals damage equal to its power to that creature",
        );
        let Effect::EachSourceDealsDamage {
            sources,
            amount,
            recipient,
        } = effect
        else {
            panic!("expected EachSourceDealsDamage, got {effect:?}");
        };
        assert_eq!(
            sources,
            TargetFilter::Typed(TypedFilter {
                type_filters: vec![
                    TypeFilter::AnyOf(vec![
                        TypeFilter::Subtype("Wolf".to_string()),
                        TypeFilter::Subtype("Werewolf".to_string()),
                    ]),
                    TypeFilter::Creature,
                ],
                controller: Some(ControllerRef::You),
                ..Default::default()
            }),
            "Moonlight Hunt source must carry the Wolf-or-Werewolf union, got {sources:?}"
        );
        assert_eq!(
            amount,
            QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::BatchSource,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                }
            },
            "Moonlight Hunt amount must be Ref(Power{{BatchSource}}), got {amount:?}"
        );
        assert_eq!(
            recipient,
            EachDamageRecipient::Shared(TargetFilter::TriggeringSource),
            "standalone Moonlight Hunt fragment falls back to TriggeringSource"
        );
    }

    // CR 120.1 + CR 608.2: Nissa's Judgment — verbatim Oracle clause. The source
    // filter carries the +1/+1-counter property (`FilterProp::Counters { OfType(P1P1),
    // GE, 1 }`) — a distinct source-filter shape from the union-subtype and
    // "other"-property pins above.
    #[test]
    fn nissas_judgment_counter_property_own_power_is_each_source_deals_damage() {
        use crate::types::ability::{Comparator, FilterProp};
        use crate::types::counter::{CounterMatch, CounterType};
        let effect = super::super::parse_effect(
            "Each creature you control with a +1/+1 counter on it deals damage equal to its power to that creature",
        );
        let Effect::EachSourceDealsDamage {
            sources,
            amount,
            recipient,
        } = effect
        else {
            panic!("expected EachSourceDealsDamage, got {effect:?}");
        };
        assert_eq!(
            sources,
            TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                controller: Some(ControllerRef::You),
                properties: vec![FilterProp::Counters {
                    counters: CounterMatch::OfType(CounterType::Plus1Plus1),
                    comparator: Comparator::GE,
                    count: QuantityExpr::Fixed { value: 1 },
                }],
            }),
            "Nissa's Judgment source must carry the +1/+1-counter property, got {sources:?}"
        );
        assert_eq!(
            amount,
            QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::BatchSource,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                }
            },
            "Nissa's Judgment amount must be Ref(Power{{BatchSource}}), got {amount:?}"
        );
        assert_eq!(
            recipient,
            EachDamageRecipient::Shared(TargetFilter::TriggeringSource),
            "Nissa's Judgment 'that creature' recipient is TriggeringSource"
        );
    }

    // CR 120.1 + CR 608.2c (DEFERRED §9): Season's Beatings' "random" recipient
    // ("another random creature that player controls") is an unmodeled random
    // selection — fail CLOSED to `Unimplemented` rather than degrade the recipient
    // to `Typed{Another}` (which drops both "random" and the controller scope).
    #[test]
    fn each_seasons_beatings_random_recipient_fails_closed() {
        let effect = super::super::parse_effect(
            "Each creature target player controls deals damage equal to its power to another random creature that player controls",
        );
        const RIDER_KEY: &str = "each_source_unrepresentable_rider";
        match &effect {
            Effect::Unimplemented { name, .. } if name.as_str() == RIDER_KEY => {}
            other => panic!(
                "Season's Beatings random-recipient rider must fail closed to \
                 each_source_unrepresentable_rider (random recipient is an unmodeled \
                 per-source rider, not a degradation to Typed{{Another}}), got {other:?}"
            ),
        }
    }

    // CR 608.2c + CR 701.26a + CR 120.1: Master of the Wild Hunt clause 2 — the
    // sources are the chain tracked set's Tapped-cause Wolves, each dealing its
    // own power to the announced target creature.
    #[test]
    fn each_tapped_this_way_subject_parses_tracked_set_sources() {
        let effect = super::super::parse_effect(
            "Each Wolf tapped this way deals damage equal to its power to target creature",
        );
        let Effect::EachSourceDealsDamage {
            sources,
            amount,
            recipient,
        } = effect
        else {
            panic!("expected EachSourceDealsDamage, got {effect:?}");
        };
        assert_eq!(
            sources,
            TargetFilter::TrackedSetFiltered {
                id: crate::types::identifiers::TrackedSetId(0),
                filter: Box::new(TargetFilter::Typed(
                    TypedFilter::default().subtype("Wolf".to_string())
                )),
                caused_by: Some(crate::types::ability::ThisWayCause::Tapped),
            }
        );
        assert_eq!(
            amount,
            QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::BatchSource,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                }
            }
        );
        assert!(
            matches!(
                &recipient,
                EachDamageRecipient::Shared(TargetFilter::Typed(t))
                    if t.type_filters == vec![crate::types::ability::TypeFilter::Creature]
            ),
            "recipient must be the announced target creature, got {recipient:?}"
        );
    }

    // Building-block rows for the splitter (verb axis + end anchor).
    #[test]
    fn each_this_way_subject_splitter_rows() {
        assert_eq!(
            split_each_this_way_subject("each wolf tapped this way"),
            Some(("wolf", ThisWayCause::Tapped))
        );
        assert_eq!(
            split_each_this_way_subject("each creature you control tapped this way"),
            Some(("creature you control", ThisWayCause::Tapped))
        );
        assert_eq!(split_each_this_way_subject("each wolf"), None);
        assert_eq!(
            split_each_this_way_subject("each creature tapped this way you control"),
            None
        );
        assert_eq!(
            split_each_this_way_subject("each wolf untapped this way"),
            None
        );
        assert_eq!(split_each_this_way_subject("wolf tapped this way"), None);
    }

    // Negative (c): an untypable this-way population fails CLOSED.
    #[test]
    fn each_untypable_this_way_subject_fails_closed() {
        let effect = super::super::parse_effect(
            "Each of them tapped this way deals damage equal to its power to target creature",
        );
        const RIDER_KEY: &str = "each_source_unrepresentable_rider";
        assert!(
            matches!(&effect, Effect::Unimplemented { name, .. }
                if name.as_str() == RIDER_KEY),
            "got {effect:?}"
        );
    }

    // Negative (e): an off-axis this-way verb keeps BASE's fail-closed — the
    // splitter returns None ("untapped" is not on the verb axis), and the
    // generic end-anchored " this way" guard in the None branch catches it.
    #[test]
    fn each_off_axis_this_way_verb_fails_closed() {
        let effect = super::super::parse_effect(
            "Each Wolf untapped this way deals damage equal to its power to target creature",
        );
        const RIDER_KEY: &str = "each_source_unrepresentable_rider";
        assert!(
            matches!(&effect, Effect::Unimplemented { name, .. }
                if name.as_str() == RIDER_KEY),
            "got {effect:?}"
        );
    }

    // Negative (b): an interior (non-terminal) rider never yields tracked sources.
    #[test]
    fn interior_tapped_this_way_is_not_tracked_source() {
        let effect = super::super::parse_effect(
            "each creature tapped this way you control deals 1 damage to target creature",
        );
        assert!(
            !matches!(
                &effect,
                Effect::EachSourceDealsDamage {
                    sources: TargetFilter::TrackedSetFiltered { .. },
                    ..
                }
            ),
            "got {effect:?}"
        );
    }

    // Negative (a): the random rider still fails closed on a this-way subject.
    #[test]
    fn tapped_this_way_random_recipient_still_fails_closed() {
        let effect = super::super::parse_effect(
            "Each Wolf tapped this way deals 2 damage to another random creature",
        );
        const RIDER_KEY: &str = "each_source_unrepresentable_rider";
        assert!(
            matches!(&effect, Effect::Unimplemented { name, .. }
                if name.as_str() == RIDER_KEY),
            "got {effect:?}"
        );
    }

    // Negative (d): the plain each-source sibling keeps ordinary typed sources.
    #[test]
    fn plain_each_source_subject_keeps_typed_sources() {
        let effect = super::super::parse_effect(
            "each creature you control deals 1 damage to target creature",
        );
        assert!(
            matches!(
                &effect,
                Effect::EachSourceDealsDamage {
                    sources: TargetFilter::Typed(_),
                    ..
                }
            ),
            "got {effect:?}"
        );
    }

    // Negative: the targeted own-power team-up shape still routes to
    // `EachDealsDamageEqualToPower`, never `EachSourceDealsDamage`.
    #[test]
    fn each_power_team_up_is_not_each_source_deals_damage() {
        let effect = super::super::parse_effect(
            "up to two target creatures you control each deal damage equal to their power to another target creature",
        );
        assert!(
            !matches!(effect, Effect::EachSourceDealsDamage { .. }),
            "own-power team-up wrongly captured: {effect:?}"
        );
    }

    // A "named X" outer assigned name terminates at the first
    // conjunction — "becomes … named Fenric and loses all abilities" yields
    // name "Fenric", not "Fenric and loses all abilities". The residual "loses
    // all abilities" is recovered independently as RemoveAllAbilities. Building
    // block for The Curse of Fenric II.
    #[test]
    fn become_named_terminates_at_conjunction() {
        let (before, name) = strip_become_name_override(
            "becomes a 6/6 Horror creature named Fenric and loses all abilities",
        );
        assert_eq!(name.as_deref(), Some("Fenric"));
        assert_eq!(
            before, "becomes a 6/6 Horror creature",
            "the ' named ...' clause must be removed from the residual"
        );
    }

    // Regression: a plain "named X" with no trailing conjunction still captures
    // the full name token.
    #[test]
    fn become_named_plain_captures_full_name() {
        let (_, name) = strip_become_name_override("becomes a creature named Serra Angel");
        assert_eq!(name.as_deref(), Some("Serra Angel"));
    }

    fn clause_modifications(text: &str, ctx: &mut ParseContext) -> Vec<ContinuousModification> {
        let ability = crate::parser::oracle_effect::parse_effect_chain_with_context(
            text,
            AbilityKind::Spell,
            ctx,
        );
        let Effect::GenericEffect {
            static_abilities, ..
        } = ability.effect.as_ref()
        else {
            panic!(
                "expected GenericEffect for {text:?}, got {:?}",
                ability.effect
            );
        };
        static_abilities[0].modifications.clone()
    }

    #[test]
    fn gendered_contracted_copulas_bind_self_and_preserve_original_name_case() {
        for text in ["She's a land named Moon", "She’s a land named Moon"] {
            let modifications = clause_modifications(text, &mut ParseContext::default());
            assert!(
                modifications.iter().any(|modification| matches!(
                    modification,
                    ContinuousModification::SetCardTypes { core_types }
                        if core_types == &vec![CoreType::Land]
                )),
                "missing land replacement in {modifications:?}"
            );
            assert!(modifications.iter().any(|modification| matches!(
                modification,
                ContinuousModification::SetTextName { name } if name == "Moon"
            )));
            assert!(!modifications.iter().any(|modification| matches!(
                modification,
                ContinuousModification::SetName { .. }
            )));
        }

        let fang = clause_modifications(
            "He's a Spirit in addition to his other types",
            &mut ParseContext::default(),
        );
        assert!(fang.iter().any(|modification| matches!(
            modification,
            ContinuousModification::AddSubtype { subtype } if subtype == "Spirit"
        )));
        assert!(!fang.iter().any(|modification| matches!(
            modification,
            ContinuousModification::SetCardTypes { .. }
        )));
    }

    #[test]
    fn outer_assigned_names_are_text_changes_but_quoted_named_is_opaque() {
        for (text, expected_name) in [
            (
                "It becomes a legendary 0/0 Elemental creature with haste named Vitu-Ghazi",
                "Vitu-Ghazi",
            ),
            (
                "it becomes a legendary creature named Mileva, the Stalwart, it has base power and toughness 5/5",
                "Mileva, the Stalwart",
            ),
            (
                "Target nontoken creature becomes a 6/6 legendary Horror creature named Fenric and loses all abilities",
                "Fenric",
            ),
            (
                "have The Irencrag become a legendary Equipment artifact named Everflame, Heroes' Legacy",
                "Everflame, Heroes' Legacy",
            ),
        ] {
            let mut ctx = ParseContext {
                card_name: Some("The Irencrag".to_string()),
                ..Default::default()
            };
            let modifications = clause_modifications(text, &mut ctx);
            assert!(modifications.iter().any(|modification| matches!(
                modification,
                ContinuousModification::SetTextName { name } if name == expected_name
            )), "missing SetTextName({expected_name:?}) in {modifications:?}");
            assert!(!modifications.iter().any(|modification| matches!(
                modification,
                ContinuousModification::SetName { .. }
            )), "non-copy outer name must not use SetName: {modifications:?}");
        }

        let (_, name) = strip_become_name_override(
            "become 0/0 Elemental creatures with reach, haste, and \"When this creature leaves the battlefield, conjure a card named Forest onto the battlefield tapped.\" They're still lands",
        );
        assert_eq!(
            name, None,
            "quoted named token is not an outer assigned name"
        );
    }

    /// CR 608.2c: the additive-"also" strip is a building block — it removes the
    /// trailing connector for any filter subject, is case-insensitive, leaves
    /// non-additive subjects untouched, and refuses to strip a bare "also" that
    /// would leave no filter.
    #[test]
    fn strip_trailing_additive_adverb_building_block() {
        // Trailing additive "also" is stripped, original case preserved.
        assert_eq!(
            strip_trailing_additive_adverb("Kithkin creatures you control also"),
            "Kithkin creatures you control"
        );
        // Case-insensitive on the connector.
        assert_eq!(
            strip_trailing_additive_adverb("Goblins you control ALSO"),
            "Goblins you control"
        );
        // No trailing "also" → unchanged.
        assert_eq!(
            strip_trailing_additive_adverb("creatures you control"),
            "creatures you control"
        );
        // A non-terminal "also" is not a trailing connector → unchanged.
        assert_eq!(
            strip_trailing_additive_adverb("also creatures you control"),
            "also creatures you control"
        );
        // Bare "also" has no filter to grant against → not stripped to empty.
        assert_eq!(strip_trailing_additive_adverb("also"), "also");
    }

    /// CR 509.1c (issue #4233): "Each creature your opponents control blocks this
    /// turn if able" (Predatory Rampage) is a non-targeted mass requirement — it
    /// must lower to a `ForceBlock` whose `target` filter selects every opponent
    /// creature, with NO target prompt (so it does not ask the caster to pick one
    /// creature). The resolver then expands the filter at resolution.
    #[test]
    fn each_opponent_creature_blocks_if_able_is_non_targeted_mass_force_block() {
        let def = crate::parser::oracle_effect::parse_effect_chain(
            "Each creature your opponents control blocks this turn if able.",
            AbilityKind::Spell,
        );
        assert!(
            def.target_prompt.is_none(),
            "mass force-block must not request a target, got {:?}",
            def.target_prompt
        );
        let Effect::ForceBlock {
            target,
            attacker,
            duration,
        } = &*def.effect
        else {
            panic!("expected ForceBlock, got {:?}", def.effect);
        };
        let TargetFilter::Typed(filter) = target else {
            panic!("expected a typed mass filter, got {target:?}");
        };
        assert_eq!(filter.controller, Some(ControllerRef::Opponent));
        assert!(filter.type_filters.contains(&TypeFilter::Creature));
        assert_eq!(*attacker, None);
        assert_eq!(*duration, Duration::UntilEndOfTurn);
    }

    /// CR 702.3b: the subjectless conjunct recognizer accepts every grammatical
    /// shape the sequence splitter can leave behind ("this turn" optional, both
    /// "it"/"they" pronoun forms, optional trailing period) and rejects unrelated
    /// combat predicates so it only re-attaches subjects for genuine
    /// can-attack-despite-defender grants.
    #[test]
    fn is_can_attack_despite_defender_predicate_matches() {
        assert!(is_can_attack_despite_defender_predicate(
            "can attack this turn as though it didn't have defender"
        ));
        assert!(is_can_attack_despite_defender_predicate(
            "can attack as though they didn't have defender"
        ));
        assert!(is_can_attack_despite_defender_predicate(
            "can attack this turn as though it didn't have defender."
        ));
        // Negative: a bare "can attack" with no defender clause must not match.
        assert!(!is_can_attack_despite_defender_predicate("can attack"));
        // Negative: an extra-blocker grant belongs to the can-block predicate.
        assert!(!is_can_attack_despite_defender_predicate(
            "can block an additional creature"
        ));
    }

    /// CR 707.9 + CR 611.2b: Sarkhan, Soul Aflame's "have ~ become a copy of
    /// it until end of turn, except its name is ~ and it's legendary in
    /// addition to its other types" routes through `try_parse_have_redirection`
    /// → `try_parse_subject_become_clause` → `build_become_clause` →
    /// `try_parse_become_copy` block. The mid-sentence "until end of turn"
    /// lives between the target and the except clause; `strip_pre_except_duration`
    /// is the seam that pulls the duration through.
    #[test]
    fn sarkhan_soul_aflame_have_become_copy() {
        let mut ctx = ParseContext {
            card_name: Some("Sarkhan, Soul Aflame".to_string()),
            ..Default::default()
        };
        let ability = crate::parser::oracle_effect::parse_effect_chain_with_context(
            "have ~ become a copy of it until end of turn, except its name is ~ and it's legendary in addition to its other types",
            AbilityKind::Spell,
            &mut ctx,
        );
        match &*ability.effect {
            Effect::BecomeCopy {
                duration,
                additional_modifications,
                ..
            } => {
                assert_eq!(
                    duration,
                    &Some(crate::types::ability::Duration::UntilEndOfTurn),
                    "mid-sentence duration must be extracted"
                );
                assert!(
                    additional_modifications
                        .iter()
                        .any(|m| matches!(m, ContinuousModification::SetName { name } if name == "Sarkhan, Soul Aflame")),
                    "SetName missing in {additional_modifications:?}"
                );
                assert!(
                    additional_modifications.iter().any(|m| matches!(
                        m,
                        ContinuousModification::AddSupertype {
                            supertype: Supertype::Legendary
                        }
                    )),
                    "AddSupertype(Legendary) missing in {additional_modifications:?}"
                );
            }
            other => panic!("expected BecomeCopy, got {other:?}"),
        }
    }

    /// CR 707.2 + CR 611.2a: Shifting Woodland's Delirium activated ability —
    /// "becomes a copy of target permanent card in your graveyard until end of
    /// turn" must extract `UntilEndOfTurn`, not default to `Permanent`.
    #[test]
    fn parse_effect_chain_ir_woodland_become_copy() {
        let mut ctx = ParseContext {
            card_name: Some("Shifting Woodland".to_string()),
            ..Default::default()
        };
        let ir = crate::parser::oracle_effect::parse_effect_chain_ir(
            "This land becomes a copy of target permanent card in your graveyard until end of turn.",
            AbilityKind::Activated,
            &mut ctx,
        );
        let def = crate::parser::oracle_effect::lower_effect_chain_ir(&ir);
        match &*def.effect {
            Effect::BecomeCopy { duration, .. } => {
                assert_eq!(
                    duration,
                    &Some(crate::types::ability::Duration::UntilEndOfTurn),
                    "effect-chain IR must preserve until-end-of-turn duration"
                );
            }
            other => panic!("expected BecomeCopy, got {other:?}"),
        }
    }

    #[test]
    fn shifting_woodland_become_copy_until_end_of_turn() {
        let mut ctx = ParseContext {
            card_name: Some("Shifting Woodland".to_string()),
            ..Default::default()
        };
        let ability = crate::parser::oracle_effect::parse_effect_chain_with_context(
            "This land becomes a copy of target permanent card in your graveyard until end of turn.",
            AbilityKind::Activated,
            &mut ctx,
        );
        match &*ability.effect {
            Effect::BecomeCopy { duration, .. } => {
                assert_eq!(
                    duration,
                    &Some(crate::types::ability::Duration::UntilEndOfTurn),
                    "graveyard-target copy must expire at end of turn"
                );
            }
            other => panic!("expected BecomeCopy, got {other:?}"),
        }
    }

    /// CR 727.1: "you take the initiative" (Seasoned Dungeoneer's ETB). The
    /// "you" subject must split off so the predicate "take the initiative"
    /// reaches the imperative dispatcher — this requires "take" in
    /// PREDICATE_VERBS. Without it, the whole clause falls to Unimplemented.
    #[test]
    fn you_take_the_initiative_subject_prefixed() {
        let mut ctx = ParseContext::default();
        let ability = crate::parser::oracle_effect::parse_effect_chain_with_context(
            "you take the initiative",
            AbilityKind::Spell,
            &mut ctx,
        );
        assert!(
            matches!(&*ability.effect, Effect::TakeTheInitiative),
            "expected TakeTheInitiative, got {:?}",
            ability.effect
        );
    }

    #[test]
    fn subject_prefixed_recruit_and_incubate_reach_existing_imperatives() {
        for (text, predicate) in [("you recruit", "recruit"), ("you incubate 2", "incubate 2")] {
            let stripped = strip_subject_clause(text)
                .unwrap_or_else(|| panic!("{text:?} must reach subject stripping"));
            assert_eq!(stripped, predicate, "wrong predicate for {text:?}");
            let ability =
                crate::parser::oracle_effect::parse_effect_chain(text, AbilityKind::Spell);
            if predicate == "incubate 2" {
                assert!(matches!(
                    ability.effect.as_ref(),
                    Effect::Incubate {
                        count: QuantityExpr::Fixed { value: 2 }
                    }
                ));
            } else {
                assert!(matches!(
                    ability.effect.as_ref(),
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        ..
                    }
                ));
                let discard = ability
                    .sub_ability
                    .as_deref()
                    .expect("Recruit must discard");
                assert!(matches!(
                    discard.effect.as_ref(),
                    Effect::Discard {
                        count: QuantityExpr::Fixed { value: 1 },
                        ..
                    }
                ));
                let token = discard
                    .sub_ability
                    .as_deref()
                    .expect("Recruit must create a token");
                assert!(matches!(
                    token.effect.as_ref(),
                    Effect::Token {
                        power: PtValue::Fixed(1),
                        toughness: PtValue::Fixed(1),
                        ..
                    }
                ));
                assert!(matches!(
                    token.condition.as_ref(),
                    Some(
                        crate::types::ability::AbilityCondition::DiscardedCardMatchesFilter {
                            filter: TargetFilter::Not { .. }
                        }
                    )
                ));
            }
        }
    }

    #[test]
    fn set_life_total_becomes_equal_to_starting_life_total() {
        for (text, expected) in [
            (
                // Oketra's Last Mercy, Resolute Archangel.
                "Your life total becomes equal to your starting life total.",
                QuantityExpr::Ref {
                    qty: QuantityRef::StartingLifeTotal {
                        player: PlayerScope::Controller,
                    },
                },
            ),
            (
                "Your life total becomes equal to 10.",
                QuantityExpr::Fixed { value: 10 },
            ),
        ] {
            let ability =
                crate::parser::oracle_effect::parse_effect_chain(text, AbilityKind::Spell);
            let Effect::SetLifeTotal { amount, .. } = &*ability.effect else {
                panic!(
                    "expected SetLifeTotal for {text:?}, got {:?}",
                    ability.effect
                );
            };
            assert_eq!(amount, &expected, "wrong amount for {text:?}");
        }
    }

    #[test]
    fn each_players_life_total_becomes_n_targets_all_players() {
        // CR 119.5 + issue #2882: Worldfire — "Each player's life total becomes 1"
        // must lower to an all-players (non-targeted) SetLifeTotal, not `Any`
        // (which prompts the controller to pick one player).
        // Worldfire's exact wording.
        let text = "Each player's life total becomes 1.";
        let ability = crate::parser::oracle_effect::parse_effect_chain(text, AbilityKind::Spell);
        let Effect::SetLifeTotal { target, amount } = &*ability.effect else {
            panic!(
                "expected SetLifeTotal for {text:?}, got {:?}",
                ability.effect
            );
        };
        assert_eq!(
            target,
            &TargetFilter::AllPlayers,
            "expected AllPlayers target, got {target:?}"
        );
        assert_eq!(amount, &QuantityExpr::Fixed { value: 1 });
    }

    #[test]
    fn life_total_becomes_half_starting_life_total_rounded_up() {
        let mut ctx = ParseContext::default();
        let ability = crate::parser::oracle_effect::parse_effect_chain_with_context(
            "your life total becomes half your starting life total, rounded up",
            AbilityKind::Spell,
            &mut ctx,
        );
        let Effect::SetLifeTotal { amount, .. } = &*ability.effect else {
            panic!("expected SetLifeTotal, got {:?}", ability.effect);
        };
        assert!(matches!(
            amount,
            QuantityExpr::DivideRounded {
                rounding: crate::types::ability::RoundingMode::Up,
                ..
            }
        ));
    }

    /// CR 119.5: "<player>'s life total becomes <dynamic>" routes the RHS through
    /// the general quantity parser, so a cross-player life extremum (CR 119.1 /
    /// CR 102.1, parsed by `parse_cross_player_life_extremum`) resolves to a
    /// dynamic `QuantityExpr::Ref(LifeTotal{..})` rather than collapsing to
    /// `Effect::Unimplemented`. Covers the class shared by Repay in Kind,
    /// Arbiter of Knollridge, and Mortal Flesh Is Weak.
    #[test]
    fn life_total_becomes_cross_player_extremum() {
        use crate::types::ability::AggregateFunction;

        for (text, expected_player) in [
            (
                "each player's life total becomes the highest life total among all players",
                PlayerScope::AllPlayers {
                    aggregate: AggregateFunction::Max,
                    exclude: None,
                },
            ),
            (
                "each player's life total becomes the lowest life total among all players",
                PlayerScope::AllPlayers {
                    aggregate: AggregateFunction::Min,
                    exclude: None,
                },
            ),
            (
                "each opponent's life total becomes the lowest life total among your opponents",
                PlayerScope::Opponent {
                    aggregate: AggregateFunction::Min,
                },
            ),
        ] {
            let mut ctx = ParseContext::default();
            let ability = crate::parser::oracle_effect::parse_effect_chain_with_context(
                text,
                AbilityKind::Spell,
                &mut ctx,
            );
            let Effect::SetLifeTotal { amount, .. } = &*ability.effect else {
                panic!(
                    "expected SetLifeTotal for {text:?}, got {:?}",
                    ability.effect
                );
            };
            assert_eq!(
                amount,
                &QuantityExpr::Ref {
                    qty: QuantityRef::LifeTotal {
                        player: expected_player,
                    },
                },
                "wrong amount for {text:?}",
            );
        }
    }

    #[test]
    fn have_card_name_become_named_equipment_and_lose_other_abilities() {
        let mut ctx = ParseContext {
            card_name: Some("The Irencrag".to_string()),
            ..Default::default()
        };
        let ability = crate::parser::oracle_effect::parse_effect_chain_with_context(
            "have The Irencrag become a legendary Equipment artifact named Everflame, Heroes' Legacy. If you do, it gains equip {3} and \"Equipped creature gets +3/+3\" and loses all other abilities.",
            AbilityKind::Spell,
            &mut ctx,
        );

        let Effect::GenericEffect {
            static_abilities, ..
        } = &*ability.effect
        else {
            panic!("expected GenericEffect, got {:?}", ability.effect);
        };
        let modifications = &static_abilities[0].modifications;
        assert!(
            modifications.iter().any(|modification| matches!(
                modification,
                // allow-noncombinator: semantic test assertion on the exact parsed assigned name, not parser dispatch
                ContinuousModification::SetTextName { name } if name == "Everflame, Heroes' Legacy"
            )),
            "expected SetTextName in {modifications:?}",
        );
        assert!(!modifications
            .iter()
            .any(|modification| matches!(modification, ContinuousModification::SetName { .. })));
        assert!(
            modifications.iter().any(|modification| matches!(
                modification,
                ContinuousModification::AddSubtype { subtype } if subtype == "Equipment"
            )),
            "expected AddSubtype(Equipment) in {modifications:?}",
        );

        let sub_ability = ability.sub_ability.as_ref().expect("If you do sub-ability");
        assert!(sub_ability
            .condition
            .as_ref()
            .is_some_and(crate::types::ability::AbilityCondition::is_optional_effect_performed));
        let Effect::GenericEffect {
            static_abilities, ..
        } = &*sub_ability.effect
        else {
            panic!(
                "expected GenericEffect sub-ability, got {:?}",
                sub_ability.effect
            );
        };
        let sub_modifications = &static_abilities[0].modifications;
        assert!(
            sub_modifications.iter().any(|modification| matches!(
                modification,
                ContinuousModification::RemoveAllAbilities
            )),
            "expected RemoveAllAbilities in {sub_modifications:?}",
        );
    }

    #[test]
    fn starts_with_subject_prefix_each_of() {
        assert!(starts_with_subject_prefix("each of your opponents"));
        assert!(starts_with_subject_prefix("each of those creatures"));
        assert!(starts_with_subject_prefix("each of them"));
    }

    #[test]
    fn starts_with_subject_prefix_an_opponent() {
        assert!(starts_with_subject_prefix("an opponent discards a card"));
        assert!(starts_with_subject_prefix(
            "an opponent sacrifices a creature"
        ));
    }

    #[test]
    fn starts_with_subject_prefix_your_opponents() {
        assert!(starts_with_subject_prefix(
            "your opponents can't gain life this turn"
        ));
        assert!(starts_with_subject_prefix("your opponent discards a card"));
    }

    #[test]
    fn starts_with_subject_prefix_the_player() {
        assert!(starts_with_subject_prefix("the player draws a card"));
    }

    #[test]
    fn parse_subject_each_of_your_opponents() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("each of your opponents", &mut ctx);
        assert!(result.is_some());
        let app = result.unwrap();
        assert_eq!(
            app.affected,
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent))
        );
        assert!(
            app.target.is_none(),
            "each of your opponents is non-targeted"
        );
    }

    #[test]
    fn parse_subject_each_of_them() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("each of them", &mut ctx);
        assert!(result.is_some());
        let app = result.unwrap();
        assert_eq!(app.affected, TargetFilter::ParentTarget);
    }

    #[test]
    fn parse_subject_each_of_those_creatures() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("each of those creatures", &mut ctx);
        assert!(result.is_some());
        let app = result.unwrap();
        assert_eq!(app.affected, TargetFilter::ParentTarget);
    }

    #[test]
    fn parse_subject_the_chosen_creature() {
        for subject in [
            "the chosen artifact",
            "the chosen card",
            "the chosen creature",
            "the chosen creatures",
            "the chosen land",
            "the chosen permanent",
            "the chosen player",
        ] {
            let mut ctx = ParseContext::default();
            let result = parse_subject_application(subject, &mut ctx);
            let app = result.expect("should recognize selected subject");
            assert_eq!(app.affected, TargetFilter::ParentTarget);
            assert!(
                app.target.is_none(),
                "chosen object is an anaphoric parent target, not a new target"
            );
        }
    }

    #[test]
    fn combat_tax_effect_clause_yojimbo_chapter() {
        use crate::types::ability::{ContinuousModification, StaticCondition};
        use crate::types::statics::StaticMode;

        let mut ctx = ParseContext::default();
        let clause = try_parse_subject_restriction_clause(
            "Creatures can't attack you unless their controller pays {2} for each of those creatures.",
            &mut ctx,
        )
        .expect("Yojimbo chapter combat tax should parse");

        let Effect::GenericEffect {
            static_abilities,
            target,
            ..
        } = clause.effect
        else {
            panic!("expected GenericEffect combat tax grant");
        };
        assert_eq!(target, None);
        assert_eq!(static_abilities.len(), 1);
        assert_eq!(static_abilities[0].affected, Some(TargetFilter::Controller));
        let mods = &static_abilities[0].modifications;
        let ContinuousModification::GrantStaticAbility { definition } = &mods[0] else {
            panic!("combat tax effect must grant a static ability to the player");
        };
        assert!(matches!(definition.mode, StaticMode::CantAttack));
        assert!(matches!(
            definition.condition,
            Some(StaticCondition::UnlessPay { .. })
        ));
    }

    /// CR 502.3 + CR 611.2a: whose next untap step ends the restriction. A
    /// population the declared player controls names that player; every other
    /// subject keeps the controller-relative deadline.
    #[test]
    fn next_untap_step_duration_names_the_player_whose_permanents_are_held() {
        for (text, player) in [
            // Exhaustion
            (
                "Creatures and lands target opponent controls don't untap during their next untap step.",
                PlayerScope::Target,
            ),
            // Mana Vapors
            (
                "Lands target player controls don't untap during their next untap step.",
                PlayerScope::Target,
            ),
            // Misstep
            (
                "Creatures target player controls don't untap during that player's next untap step.",
                PlayerScope::Target,
            ),
            // Icebreaker Kraken
            (
                "artifacts and creatures target opponent controls don't untap during that player's next untap step.",
                PlayerScope::Target,
            ),
            // Bontu's Last Reckoning
            (
                "Lands you control don't untap during your next untap step.",
                PlayerScope::Controller,
            ),
            // Chandra's Revolution
            (
                "That land doesn't untap during its controller's next untap step.",
                PlayerScope::Controller,
            ),
        ] {
            let clause =
                try_parse_subject_restriction_clause(text, &mut ParseContext::default())
                    .unwrap_or_else(|| panic!("should parse: {text}"));
            let expected = Some(Duration::UntilNextStepOf {
                step: Phase::Untap,
                player,
            });
            assert_eq!(clause.duration, expected, "{text}");
            let Effect::GenericEffect {
                static_abilities,
                duration,
                ..
            } = clause.effect
            else {
                panic!("expected GenericEffect for {text}, got {:?}", clause.effect);
            };
            assert_eq!(duration, expected, "{text}");
            assert_eq!(static_abilities.len(), 1, "{text}");
            assert_eq!(static_abilities[0].mode, StaticMode::CantUntap, "{text}");
        }
    }

    #[test]
    fn chosen_creature_doesnt_untap_builds_cant_untap_restriction() {
        let mut ctx = ParseContext::default();
        let clause = try_parse_subject_restriction_clause(
            "The chosen creature doesn't untap during its controller's next untap step.",
            &mut ctx,
        )
        .expect("chosen object untap restriction should parse");

        let Effect::GenericEffect {
            static_abilities,
            duration,
            target,
            end_cost: _,
        } = clause.effect
        else {
            panic!(
                "expected GenericEffect restriction, got {:?}",
                clause.effect
            );
        };

        assert_eq!(target, None);
        assert_eq!(
            duration,
            Some(Duration::UntilNextStepOf {
                step: Phase::Untap,
                player: PlayerScope::Controller,
            })
        );
        assert_eq!(static_abilities.len(), 1);
        assert_eq!(static_abilities[0].mode, StaticMode::CantUntap);
        assert_eq!(
            static_abilities[0].affected,
            Some(TargetFilter::ParentTarget)
        );
        assert!(static_abilities[0].modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::AddStaticMode {
                mode: StaticMode::CantUntap
            }
        )));
    }

    /// CR 702.26a + CR 101.2 + CR 611.2b: "It can't phase in for as long as ~
    /// remains tapped" (The Pandorica) lowers to a `CantPhaseIn` continuous
    /// restriction — NOT an `Effect::PhaseIn` (locks the dispatch-priority
    /// finding: the ` can't ` subject split wins before imperative "phase in").
    /// The `ForAsLongAs { SourceIsTapped }` duration is preserved and the
    /// restriction propagates via `AddStaticMode` so it registers as a
    /// `SpecificObject` transient grant on the parent target.
    #[test]
    fn cant_phase_in_builds_restriction_not_phase_in() {
        // Mark a prior typed object referent so the "It" anaphor binds to the
        // parent target, mirroring the activated-ability chain.
        let mut ctx = ParseContext {
            parent_target_available: true,
            ..ParseContext::default()
        };
        let clause = try_parse_subject_restriction_clause(
            "It can't phase in for as long as ~ remains tapped",
            &mut ctx,
        )
        .expect("phase-in restriction should parse");

        let Effect::GenericEffect {
            static_abilities,
            duration,
            ..
        } = &clause.effect
        else {
            panic!(
                "expected GenericEffect restriction, not PhaseIn, got {:?}",
                clause.effect
            );
        };
        assert!(
            !matches!(clause.effect, Effect::PhaseIn { .. }),
            "must not be an Effect::PhaseIn"
        );
        assert_eq!(static_abilities.len(), 1);
        assert_eq!(static_abilities[0].mode, StaticMode::CantPhaseIn);
        assert_eq!(
            duration,
            &Some(Duration::ForAsLongAs {
                condition: crate::types::ability::StaticCondition::SourceIsTapped,
            })
        );
        assert!(static_abilities[0].modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::AddStaticMode {
                mode: StaticMode::CantPhaseIn
            }
        )));
    }

    /// CR 702.26a + CR 101.2: the restriction grammar maps the "phase in" atom
    /// to `CantPhaseIn` for any subject, proving the building block covers the
    /// class (not one card). The negation/duration are owned by the caller.
    #[test]
    fn parse_restriction_modes_phase_in_atom() {
        assert_eq!(
            parse_restriction_modes("can't phase in"),
            Some(vec![StaticMode::CantPhaseIn])
        );
    }

    /// CR 102.1 + CR 103.1: "the player to your right" as a subject resolves to
    /// the seating-relative `Neighbor` filter (untargeted), so the
    /// GainControl→GiveControl rewrite gets `recipient: Neighbor { Right }`
    /// rather than a generic `Any`. Regression for Bucknard's Everfull Purse.
    #[test]
    fn parse_subject_the_player_to_your_right_is_neighbor() {
        use crate::types::ability::SeatDirection;
        let mut ctx = ParseContext::default();
        let app = parse_subject_application("the player to your right", &mut ctx)
            .expect("seating-neighbor subject should parse");
        assert_eq!(
            app.affected,
            TargetFilter::Neighbor {
                direction: SeatDirection::Right
            }
        );
        assert!(
            app.target.is_none(),
            "neighbor recipient is computed, not a chosen target slot"
        );
    }

    #[test]
    fn parse_subject_an_opponent() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("an opponent", &mut ctx);
        assert!(result.is_some());
        let app = result.unwrap();
        assert_eq!(
            app.affected,
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent))
        );
    }

    #[test]
    fn parse_subject_your_opponents() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("your opponents", &mut ctx);
        assert!(result.is_some());
        let app = result.unwrap();
        assert_eq!(
            app.affected,
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent))
        );
        assert!(app.target.is_none());
    }

    #[test]
    fn parse_subject_your_opponents_possessive_is_not_bare_opponent_scope() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("your opponents' creatures", &mut ctx);
        if let Some(app) = result {
            assert_ne!(
                app.affected,
                TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent))
            );
        }
    }

    #[test]
    fn parse_subject_your_opponent_may_is_not_treated_as_bare_subject() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("your opponent may", &mut ctx);
        assert!(result.is_none());
    }

    #[test]
    fn your_opponents_cant_gain_life_builds_restriction() {
        let mut ctx = ParseContext::default();
        let clause = try_parse_subject_restriction_clause(
            "Your opponents can't gain life this turn",
            &mut ctx,
        )
        .expect("your opponents life-lock should parse");

        let Effect::GenericEffect {
            static_abilities,
            duration,
            target,
            end_cost: _,
        } = clause.effect
        else {
            panic!(
                "expected GenericEffect restriction, got {:?}",
                clause.effect
            );
        };

        assert_eq!(target, None);
        assert_eq!(duration, Some(Duration::UntilEndOfTurn));
        assert_eq!(static_abilities.len(), 1);
        let def = &static_abilities[0];
        assert_eq!(def.mode, StaticMode::CantGainLife);
        assert_eq!(
            def.affected,
            Some(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::Opponent)
            ))
        );
        assert!(def.modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::AddStaticMode {
                mode: StaticMode::CantGainLife
            }
        )));
    }

    /// CR 701.32a + CR 904.9 + CR 608.2c + CR 611.2a: All in Good Time's
    /// tail. "Schemes can't be set in motion that turn" builds a
    /// `GenericEffect` carrying `CantSetSchemeInMotion` over the scheme-typed
    /// subject, with the trailing "that turn" resolved to the granted-turn
    /// window (the grant in the preceding sentence) — not `UntilEndOfTurn`,
    /// which would expire before the extra turn begins. The `AddStaticMode`
    /// grant propagation is what the archenemy set-in-motion gate queries at
    /// runtime.
    #[test]
    fn schemes_cant_be_set_in_motion_that_turn_builds_granted_turn_restriction() {
        for text in [
            "Schemes can't be set in motion that turn",
            "Schemes cannot be set in motion that turn",
        ] {
            let mut ctx = ParseContext::default();
            let clause = try_parse_subject_restriction_clause(text, &mut ctx)
                .expect("scheme prohibition should parse");

            let Effect::GenericEffect {
                static_abilities,
                duration,
                target,
                end_cost: _,
            } = clause.effect
            else {
                panic!(
                    "expected GenericEffect restriction, got {:?}",
                    clause.effect
                );
            };

            assert_eq!(target, None, "{text}");
            assert_eq!(
                duration,
                Some(Duration::UntilEndOfGrantedTurn { turn: None }),
                "{text}"
            );
            assert_eq!(static_abilities.len(), 1, "{text}");
            let def = &static_abilities[0];
            assert_eq!(def.mode, StaticMode::CantSetSchemeInMotion, "{text}");
            assert_eq!(
                def.affected,
                Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Scheme))),
                "{text}"
            );
            assert!(
                def.modifications.iter().any(|m| matches!(
                    m,
                    ContinuousModification::AddStaticMode {
                        mode: StaticMode::CantSetSchemeInMotion
                    }
                )),
                "{text}"
            );
        }
    }

    /// CR 119.7 + CR 608.2c + CR 104.1: Screaming Nemesis's rider. The
    /// anaphoric head ("If a player is dealt damage this way, they") binds the
    /// `can't gain life for the rest of the game` restriction to the redirect's
    /// parent target via `ParentTarget` (so it no-ops for non-player targets),
    /// with permanent duration and the `AddStaticMode` grant propagation that
    /// the runtime `player_has_cant_gain_life` query relies on.
    #[test]
    fn dealt_damage_this_way_player_cant_gain_life_builds_permanent_restriction() {
        let mut ctx = ParseContext::default();
        let clause = try_parse_subject_restriction_clause(
            "If a player is dealt damage this way, they can't gain life for the rest of the game",
            &mut ctx,
        )
        .expect("dealt-damage-this-way life-lock rider should parse");

        let Effect::GenericEffect {
            static_abilities,
            duration,
            target,
            end_cost: _,
        } = clause.effect
        else {
            panic!(
                "expected GenericEffect restriction, got {:?}",
                clause.effect
            );
        };

        // No new target slot: the rider reuses the redirect's target anaphorically.
        assert_eq!(target, None);
        // CR 104.1: "for the rest of the game" -> Permanent.
        assert_eq!(duration, Some(Duration::Permanent));
        assert_eq!(static_abilities.len(), 1);
        let def = &static_abilities[0];
        assert_eq!(def.mode, StaticMode::CantGainLife);
        // CR 119.7 player-gating: ParentTarget binds Player->SpecificPlayer and
        // Object->SpecificObject at resolution, so a creature/planeswalker hit
        // never locks a player.
        assert_eq!(def.affected, Some(TargetFilter::ParentTarget));
        assert!(def.modifications.iter().any(|m| matches!(
            m,
            ContinuousModification::AddStaticMode {
                mode: StaticMode::CantGainLife
            }
        )));
    }

    #[test]
    fn parse_subject_the_player() {
        // CR 608.2c: a bare non-trigger "the player" subject is the same anaphor
        // class as "that player" — it resolves to the controller of the target
        // referenced earlier in the same instruction.
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("the player", &mut ctx);
        assert!(result.is_some());
        let app = result.unwrap();
        assert_eq!(app.affected, TargetFilter::ParentTargetController);
    }

    // CR 608.2c + CR 117.3a: "its/their controller [may]" anaphoric player subject.
    #[test]
    fn parse_subject_its_controller_bare() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("its controller", &mut ctx);
        let app = result.expect("should recognize 'its controller'");
        assert_eq!(app.affected, TargetFilter::ParentTargetController);
        assert!(!app.is_optional, "no 'may' modal → not optional");
    }

    #[test]
    fn parse_subject_their_controller_bare() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("their controller", &mut ctx);
        let app = result.expect("should recognize 'their controller'");
        assert_eq!(app.affected, TargetFilter::ParentTargetController);
        assert!(!app.is_optional);
    }

    #[test]
    fn parse_subject_its_controller_may() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("its controller may", &mut ctx);
        let app = result.expect("should recognize 'its controller may'");
        assert_eq!(app.affected, TargetFilter::ParentTargetController);
        assert!(
            app.is_optional,
            "'may' modal must mark the subject as optional"
        );
    }

    #[test]
    fn targeted_controller_gains_life_equal_to_target_toughness() {
        let clause = try_parse_targeted_controller_gain_life(
            "Its controller gains life equal to its toughness.",
            &mut ParseContext::default(),
        )
        .expect("targeted controller gain life clause");

        assert!(matches!(
            clause.effect,
            Effect::GainLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Toughness {
                        scope: crate::types::ability::ObjectScope::Target
                    }
                },
                player: TargetFilter::ParentTargetController
            }
        ));
    }

    #[test]
    fn targeted_controller_gains_life_equal_to_target_mana_value() {
        let clause = try_parse_targeted_controller_gain_life(
            "Its controller gains life equal to its mana value.",
            &mut ParseContext::default(),
        )
        .expect("targeted controller mana value gain life clause");

        assert!(matches!(
            clause.effect,
            Effect::GainLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectManaValue {
                        scope: crate::types::ability::ObjectScope::Target
                    }
                },
                player: TargetFilter::ParentTargetController
            }
        ));
    }

    #[test]
    fn targeted_controller_gain_life_accepts_then_prefix() {
        let clause = try_parse_targeted_controller_gain_life(
            "Then its controller gains life equal to its mana value.",
            &mut ParseContext::default(),
        )
        .expect("chained targeted controller mana value gain life clause");

        assert!(matches!(
            clause.effect,
            Effect::GainLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectManaValue {
                        scope: crate::types::ability::ObjectScope::Target
                    }
                },
                player: TargetFilter::ParentTargetController
            }
        ));
    }

    #[test]
    fn targeted_controller_gains_fixed_life_still_parses() {
        let clause = try_parse_targeted_controller_gain_life(
            "Its controller gains 3 life.",
            &mut ParseContext::default(),
        )
        .expect("targeted controller fixed gain life clause");

        assert!(matches!(
            clause.effect,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 3 },
                player: TargetFilter::ParentTargetController
            }
        ));
    }

    // CR 108.3 + CR 608.2c: "its owner"/"<noun>'s owner" life-change subject must
    // route to the OBJECT'S OWNER (ParentTargetOwner), NOT the spell controller
    // (ParentTargetController). Issue #3351 — Misfortune's Gain / Path of Peace /
    // Thieving Amalgam / The Matrix of Time.
    #[test]
    fn parse_subject_its_owner_bare_routes_to_owner() {
        let mut ctx = ParseContext::default();
        let app =
            parse_subject_application("its owner", &mut ctx).expect("should recognize 'its owner'");
        assert_eq!(app.affected, TargetFilter::ParentTargetOwner);
        assert!(!app.is_optional, "no 'may' modal → not optional");
    }

    // CR 108.3: "~'s owner" is the SOURCE's owner, not the parent target's
    // owner — the shared typed subject authority models it as
    // `TargetFilter::Owner` so the source-owner shuffle recognizer no longer
    // needs a text-tagged route beside it.
    #[test]
    fn parse_subject_source_owner_routes_to_source_owner_filter() {
        let mut ctx = ParseContext::default();
        let app = parse_subject_application("~'s owner", &mut ctx)
            .expect("should recognize \"~'s owner\"");
        assert_eq!(app.affected, TargetFilter::Owner);
        assert_eq!(app.target, None);
        assert!(!app.is_optional);
    }

    #[test]
    fn parse_subject_their_owner_bare_routes_to_owner() {
        let mut ctx = ParseContext::default();
        let app = parse_subject_application("their owner", &mut ctx)
            .expect("should recognize 'their owner'");
        assert_eq!(app.affected, TargetFilter::ParentTargetOwner);
        assert!(!app.is_optional);
    }

    #[test]
    fn parse_subject_its_owner_may_is_optional() {
        let mut ctx = ParseContext::default();
        let app = parse_subject_application("its owner may", &mut ctx)
            .expect("should recognize 'its owner may'");
        assert_eq!(app.affected, TargetFilter::ParentTargetOwner);
        assert!(
            app.is_optional,
            "'may' modal must mark the subject optional"
        );
    }

    #[test]
    fn parse_subject_that_card_owner_routes_to_owner() {
        // The Matrix of Time: "that card's owner loses 3 life" — the det-suffix
        // owner arm must route to ParentTargetOwner, not ParentTargetController.
        let mut ctx = ParseContext::default();
        let app = parse_subject_application("that card's owner", &mut ctx)
            .expect("should recognize \"that card's owner\"");
        assert_eq!(app.affected, TargetFilter::ParentTargetOwner);
        assert!(!app.is_optional);
    }

    #[test]
    fn parse_subject_that_noun_controller_still_routes_to_controller() {
        // No-regression: the controller det-suffix arm is unchanged by the owner
        // split (literals are mutually exclusive).
        let mut ctx = ParseContext::default();
        let app = parse_subject_application("that creature's controller", &mut ctx)
            .expect("should recognize \"that creature's controller\"");
        assert_eq!(app.affected, TargetFilter::ParentTargetController);
    }

    #[test]
    fn targeted_owner_gains_fixed_life_routes_to_owner() {
        // Misfortune's Gain / Path of Peace: "Its owner gains 4 life." The
        // GainLife player slot must be ParentTargetOwner, not the default
        // Controller. Reverting the fix makes this ParentTargetController.
        let clause = try_parse_targeted_controller_gain_life(
            "Its owner gains 4 life.",
            &mut ParseContext::default(),
        )
        .expect("targeted owner fixed gain life clause");

        assert!(matches!(
            clause.effect,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 4 },
                player: TargetFilter::ParentTargetOwner
            }
        ));
    }

    #[test]
    fn targeted_owner_gains_life_that_noun_phrasing_routes_to_owner() {
        // "That creature's owner gains life equal to its power." — det-noun owner
        // combinator (parse_det_noun_owner) yields ParentTargetOwner.
        let clause = try_parse_targeted_controller_gain_life(
            "That creature's owner gains life equal to its power.",
            &mut ParseContext::default(),
        )
        .expect("'that noun's owner' phrasing should route to ParentTargetOwner");

        assert!(matches!(
            clause.effect,
            Effect::GainLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: crate::types::ability::ObjectScope::Target,
                        ..
                    }
                },
                player: TargetFilter::ParentTargetOwner
            }
        ));
    }

    #[test]
    fn targeted_controller_gains_fixed_life_still_routes_to_controller_after_owner_split() {
        // No-regression: the controller arm of the same alt is unaffected.
        let clause = try_parse_targeted_controller_gain_life(
            "Its controller gains 4 life.",
            &mut ParseContext::default(),
        )
        .expect("controller gain life still parses");
        assert!(matches!(
            clause.effect,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 4 },
                player: TargetFilter::ParentTargetController
            }
        ));
    }

    #[test]
    fn targeted_controller_gains_life_that_noun_phrasing() {
        // Solitude: "That creature's controller gains life equal to its power."
        let clause = try_parse_targeted_controller_gain_life(
            "That creature's controller gains life equal to its power.",
            &mut ParseContext::default(),
        )
        .expect("'that noun's controller' phrasing should route to ParentTargetController");

        assert!(matches!(
            clause.effect,
            Effect::GainLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: crate::types::ability::ObjectScope::Target,
                        ..
                    }
                },
                player: TargetFilter::ParentTargetController
            }
        ));
    }

    #[test]
    fn targeted_controller_gains_life_the_noun_phrasing() {
        // "The permanent's controller gains life equal to its toughness."
        let clause = try_parse_targeted_controller_gain_life(
            "The permanent's controller gains life equal to its toughness.",
            &mut ParseContext::default(),
        )
        .expect("'the noun's controller' phrasing should route to ParentTargetController");

        assert!(matches!(
            clause.effect,
            Effect::GainLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Toughness {
                        scope: crate::types::ability::ObjectScope::Target
                    }
                },
                player: TargetFilter::ParentTargetController
            }
        ));
    }

    #[test]
    fn parse_subject_their_controller_may() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("their controller may", &mut ctx);
        let app = result.expect("should recognize 'their controller may'");
        assert_eq!(app.affected, TargetFilter::ParentTargetController);
        assert!(app.is_optional);
    }

    // CR 608.2c: "that [type]" anaphoric back-references
    #[test]
    fn parse_subject_that_creature() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("That creature", &mut ctx);
        assert!(result.is_some(), "should recognize 'That creature'");
        let app = result.unwrap();
        assert!(
            matches!(app.affected, TargetFilter::Typed(ref t) if t.type_filters.contains(&TypeFilter::Creature)),
            "affected should be Creature filter, got {:?}",
            app.affected
        );
        assert!(app.target.is_none(), "anaphoric ref is non-targeted");
    }

    #[test]
    fn parse_subject_that_land() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("that land", &mut ctx);
        assert!(result.is_some(), "should recognize 'that land'");
        let app = result.unwrap();
        assert!(
            matches!(app.affected, TargetFilter::Typed(ref t) if t.type_filters.contains(&TypeFilter::Land)),
            "affected should be Land filter, got {:?}",
            app.affected
        );
    }

    #[test]
    fn parse_subject_that_permanent() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("that permanent", &mut ctx);
        assert!(result.is_some(), "should recognize 'that permanent'");
        let app = result.unwrap();
        assert!(
            matches!(app.affected, TargetFilter::Typed(ref t) if t.type_filters.contains(&TypeFilter::Permanent)),
            "affected should be Permanent filter, got {:?}",
            app.affected
        );
    }

    #[test]
    fn parse_subject_that_player_resolves_parent_target_controller() {
        // CR 608.2c: outside trigger context, a bare "that player" subject is an
        // anaphor to the controller of the target referenced earlier in the same
        // instruction (e.g. Volatile Fault's destroyed nonbasic land). It resolves
        // to ParentTargetController, not a generic Player.
        let mut ctx = ParseContext::default();
        assert!(ctx.subject.is_none(), "non-trigger context");
        let result = parse_subject_application("that player", &mut ctx);
        assert!(result.is_some());
        assert_eq!(
            result.unwrap().affected,
            TargetFilter::ParentTargetController
        );
    }

    #[test]
    fn parse_subject_that_player_trigger_context_is_triggering_player() {
        // In trigger context (ctx.subject is Some), "that player" refers
        // anaphorically to the player from the triggering event.
        let mut ctx = ParseContext {
            subject: Some(TargetFilter::SelfRef),
            ..ParseContext::default()
        };
        let result = parse_subject_application("that player", &mut ctx);
        assert!(result.is_some());
        assert_eq!(result.unwrap().affected, TargetFilter::TriggeringPlayer);
    }

    /// CR 508.5 + CR 119.5: an attack trigger's "that player's life total" is
    /// the DEFENDING player. Issue #8082: the possessive bound the bare
    /// `ParentTarget` anaphor, which resolved to the trigger event's attacker —
    /// the attacking player — so Master of Cruelties set its own controller's
    /// life total to 1.
    #[test]
    fn parse_subject_that_player_life_total_binds_attack_defender() {
        let mut ctx = ParseContext {
            subject: Some(TargetFilter::SelfRef),
            relative_player_scope: Some(ControllerRef::DefendingPlayer {
                reading: AttackRelationReading::Current,
            }),
            ..ParseContext::default()
        };
        let application = parse_subject_application("that player's life total", &mut ctx)
            .expect("the possessive life-total subject must parse");
        assert_eq!(
            application.affected,
            TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::Current
            },
            "the attacked player's life total, not the trigger event's attacker"
        );
    }

    /// Sibling scope: a damage trigger's "their life total" is the damaged player
    /// carried by the trigger event, through the same condition→anaphor authority.
    #[test]
    fn parse_subject_their_life_total_binds_triggering_player() {
        let mut ctx = ParseContext {
            subject: Some(TargetFilter::SelfRef),
            relative_player_scope: Some(ControllerRef::TriggeringPlayer),
            ..ParseContext::default()
        };
        let application = parse_subject_application("their life total", &mut ctx)
            .expect("the possessive life-total subject must parse");
        assert_eq!(application.affected, TargetFilter::TriggeringPlayer);
    }

    /// Control: with no relative player established by the condition (and no
    /// trigger context at all) the possessive keeps its CR 608.2c reading — a
    /// previously named target — so the fix widens nothing outside trigger bodies.
    #[test]
    fn parse_subject_that_player_life_total_without_scope_stays_parent_target() {
        let mut ctx = ParseContext::default();
        let application = parse_subject_application("that player's life total", &mut ctx)
            .expect("the possessive life-total subject must parse");
        assert_eq!(application.affected, TargetFilter::ParentTarget);
    }

    #[test]
    fn parse_subject_that_attacking_player_trigger_context_is_triggering_player() {
        // Issue #1325: "that attacking player" is synonymous with the attack
        // event's declaring player (CR 506.2).
        let mut ctx = ParseContext {
            subject: Some(TargetFilter::Player),
            relative_player_scope: Some(ControllerRef::DefendingPlayer {
                reading: AttackRelationReading::Current,
            }),
            card_name: Some("Ellie, Brick Master".to_string()),
            ..ParseContext::default()
        };
        let result = parse_subject_application("that attacking player", &mut ctx);
        assert!(result.is_some());
        assert_eq!(
            result.unwrap().affected,
            TargetFilter::TriggeringPlayer,
            "that attacking player must bind to TriggeringPlayer in trigger context"
        );
    }

    #[test]
    fn parse_subject_predicate_that_attacking_player_creates_token() {
        use crate::parser::oracle_effect::parse_effect_clause;
        use crate::types::ability::Effect;

        let mut ctx = ParseContext {
            subject: Some(TargetFilter::Player),
            relative_player_scope: Some(ControllerRef::DefendingPlayer {
                reading: AttackRelationReading::Current,
            }),
            card_name: Some("Ellie, Brick Master".to_string()),
            ..ParseContext::default()
        };
        let clause = parse_effect_clause(
            "that attacking player creates a tapped 1/1 black Fungus Zombie creature token named Cordyceps Infected that's attacking that opponent",
            &mut ctx,
        );
        let Effect::Token {
            owner,
            name,
            tapped,
            enters_attacking,
            ..
        } = &clause.effect
        else {
            panic!("expected Token effect, got {:?}", clause.effect);
        };
        assert_eq!(*owner, TargetFilter::TriggeringPlayer);
        assert_eq!(name, "Cordyceps Infected");
        assert!(*tapped);
        assert!(*enters_attacking);
    }

    /// CR 303.4b + CR 111.2 + CR 608.2c: An Aura's "enchanted opponent"
    /// subject is its attached player, and that same player creates every token
    /// in a shared-verb sequence rather than only its first item.
    #[test]
    fn enchanted_opponent_owns_each_shared_token_sequence_item() {
        use crate::parser::oracle_effect::parse_effect_clause;
        use crate::types::ability::Effect;

        let mut ctx = ParseContext::default();
        let clause = parse_effect_clause(
            "enchanted opponent creates a Clue token, a Food token, and a Junk token",
            &mut ctx,
        );

        assert!(clause.sub_ability.is_none());
        let Effect::Token {
            name,
            owner,
            additional_members,
            ..
        } = &clause.effect
        else {
            panic!("expected shared token creation, got {:?}", clause.effect);
        };
        assert_eq!(owner, &TargetFilter::AttachedTo);
        let names: Vec<_> = std::iter::once(name.as_str())
            .chain(additional_members.iter().map(|member| {
                let Effect::Token { name, .. } = member.effect() else {
                    unreachable!("a token member holds a token effect");
                };
                name.as_str()
            }))
            .collect();
        assert_eq!(names, ["Clue", "Food", "Junk"]);
    }

    #[test]
    fn parse_subject_that_player_trigger_context_honors_parent_target_controller_scope() {
        let mut ctx = ParseContext {
            subject: Some(TargetFilter::SelfRef),
            relative_player_scope: Some(ControllerRef::ParentTargetController),
            ..ParseContext::default()
        };
        let result = parse_subject_application("that player", &mut ctx);

        assert!(result.is_some());
        assert_eq!(
            result.unwrap().affected,
            TargetFilter::ParentTargetController
        );
    }

    /// CR 400.3 + CR 608.2c: an owner-keyed trigger head ("put into an opponent's / a
    /// player's graveyard") scopes "that player" to the graveyard's owner, read from
    /// the zone-change record as `ParentTargetOwner`. The `Player` anaphors ("that
    /// player", "that opponent") honour it; "that attacking player" names the attacker
    /// and keeps its event-context ref, and with no scope "that player" stays the
    /// triggering player.
    #[test]
    fn parse_subject_that_player_honors_parent_target_owner_scope() {
        let subject_for = |text: &str, scope: Option<ControllerRef>| {
            let mut ctx = ParseContext {
                subject: Some(TargetFilter::Typed(TypedFilter::default())),
                relative_player_scope: scope,
                ..ParseContext::default()
            };
            parse_subject_application(text, &mut ctx)
                .unwrap_or_else(|| panic!("{text:?} must parse as a player subject"))
                .affected
        };
        let owner = Some(ControllerRef::ParentTargetOwner);

        assert_eq!(
            subject_for("that player", owner.clone()),
            TargetFilter::ParentTargetOwner
        );
        assert_eq!(
            subject_for("that opponent", owner.clone()),
            TargetFilter::ParentTargetOwner
        );
        assert_eq!(
            subject_for("that attacking player", owner),
            TargetFilter::TriggeringPlayer
        );
        assert_eq!(
            subject_for("that player", None),
            TargetFilter::TriggeringPlayer
        );
    }

    // CR 115.1d: "any number of target" subject prefix tests
    #[test]
    fn parse_subject_any_number_of_target_creatures() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("any number of target creatures", &mut ctx);
        assert!(result.is_some());
        let app = result.unwrap();
        assert!(
            matches!(app.affected, TargetFilter::Typed(ref t) if t.type_filters.contains(&TypeFilter::Creature)),
            "should parse creature filter, got {:?}",
            app.affected
        );
        assert!(app.target.is_some(), "should be targeted");
        assert_eq!(
            app.multi_target,
            Some(MultiTargetSpec::unlimited(0)),
            "should have unlimited multi_target"
        );
    }

    #[test]
    fn parse_subject_any_number_of_target_creatures_you_control() {
        let mut ctx = ParseContext::default();
        let result =
            parse_subject_application("any number of target creatures you control", &mut ctx);
        assert!(result.is_some());
        let app = result.unwrap();
        assert!(
            matches!(app.affected, TargetFilter::Typed(ref t)
                if t.type_filters.contains(&TypeFilter::Creature)
                && t.controller == Some(ControllerRef::You)),
            "should parse creature + controller, got {:?}",
            app.affected
        );
        assert_eq!(app.multi_target, Some(MultiTargetSpec::unlimited(0)),);
    }

    #[test]
    fn parse_subject_another_target_honors_relative_player_scope() {
        let mut ctx = ParseContext {
            relative_player_scope: Some(ControllerRef::TargetPlayer),
            ..ParseContext::default()
        };
        let result =
            parse_subject_application("another target creature that player controls", &mut ctx);
        assert!(result.is_some());
        let app = result.unwrap();
        assert!(
            matches!(app.affected, TargetFilter::Typed(ref t)
                if t.type_filters.contains(&TypeFilter::Creature)
                && t.controller == Some(ControllerRef::TargetPlayer)
                && t.properties.iter().any(|prop| matches!(prop, FilterProp::Another))),
            "should parse another creature controlled by target player, got {:?}",
            app.affected
        );
    }

    /// CR 608.2c: the "each <type phrase>" arm binds "that player" to the
    /// caller's player antecedent; a literal "you" stays the controller
    /// (CR 109.5).
    #[test]
    fn parse_subject_each_type_phrase_binds_that_player_to_relative_scope() {
        for (text, expected) in [
            (
                "each creature that player controls",
                ControllerRef::TargetPlayer,
            ),
            ("each creature you control", ControllerRef::You),
        ] {
            let mut ctx = ParseContext {
                relative_player_scope: Some(ControllerRef::TargetPlayer),
                ..ParseContext::default()
            };
            let app = parse_subject_application(text, &mut ctx).expect(text);
            let TargetFilter::Typed(typed) = &app.affected else {
                panic!("{text}: expected a typed filter, got {:?}", app.affected);
            };
            assert!(typed.type_filters.contains(&TypeFilter::Creature), "{text}");
            assert_eq!(typed.controller, Some(expected), "{text}");
        }
    }

    /// "another target A or B you control" excludes the source from
    /// every leg of the union, not just a single-type filter.
    #[test]
    fn parse_subject_another_target_distributes_over_union() {
        for text in [
            "another target Wolf or Werewolf you control",
            "another target Elf, Goblin, or Wizard you control",
        ] {
            let mut ctx = ParseContext::default();
            let app = parse_subject_application(text, &mut ctx).expect(text);
            let TargetFilter::Or { filters } = app.affected else {
                panic!("{text}: expected Or, got {:?}", app.affected);
            };
            assert!(filters.len() >= 2, "{text}");
            for leg in &filters {
                assert!(
                    matches!(leg, TargetFilter::Typed(t)
                        if t.properties.iter().any(|p| matches!(p, FilterProp::Another))),
                    "{text}: leg lacks Another: {leg:?}"
                );
            }
        }
    }

    #[test]
    fn parse_subject_up_to_one_target_honors_relative_player_scope() {
        let mut ctx = ParseContext {
            relative_player_scope: Some(ControllerRef::TargetPlayer),
            ..ParseContext::default()
        };
        let result =
            parse_subject_application("up to one target creature that player controls", &mut ctx);
        assert!(result.is_some());
        let app = result.unwrap();
        assert!(
            matches!(app.affected, TargetFilter::Typed(ref t)
                if t.type_filters.contains(&TypeFilter::Creature)
                && t.controller == Some(ControllerRef::TargetPlayer)),
            "should parse creature controlled by target player, got {:?}",
            app.affected
        );
        assert_eq!(
            app.multi_target,
            Some(MultiTargetSpec::up_to(QuantityExpr::Fixed { value: 1 }))
        );
    }

    #[test]
    fn parse_subject_any_number_of_target_players() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("any number of target players", &mut ctx);
        assert!(result.is_some());
        let app = result.unwrap();
        assert_eq!(app.multi_target, Some(MultiTargetSpec::unlimited(0)),);
    }

    #[test]
    fn starts_with_subject_prefix_any_number_of() {
        assert!(starts_with_subject_prefix(
            "any number of target creatures each get +1/+1"
        ));
    }

    #[test]
    fn any_number_of_other_target_produces_multi_target() {
        // CR 115.1d: Guardian of Faith — "any number of other target creatures"
        // must produce multi_target and a filter with FilterProp::Another.
        let mut ctx = ParseContext::default();
        let app =
            parse_subject_application("any number of other target creatures you control", &mut ctx)
                .expect("should parse");
        assert!(app.multi_target.is_some(), "multi_target must be set");
        assert!(app.target.is_some(), "must be a targeted form");
        if let Some(TargetFilter::Typed(ref tf)) = app.target {
            assert!(
                tf.properties
                    .iter()
                    .any(|p| matches!(p, FilterProp::Another)),
                "filter must have FilterProp::Another for 'other'"
            );
        }
    }

    #[test]
    fn any_number_of_target_without_other_still_works() {
        // Regression: "any number of target creatures" (no "other") still parses.
        let mut ctx = ParseContext::default();
        let app = parse_subject_application("any number of target creatures", &mut ctx)
            .expect("should parse");
        assert!(app.multi_target.is_some(), "multi_target must be set");
    }

    /// CR 107.1c + CR 115.1: the subject "any number of" arm delegates to
    /// `strip_optional_target_prefix`, so it accepts every target article that
    /// helper does — including "another target".
    #[test]
    fn any_number_of_another_target_produces_multi_target() {
        let mut ctx = ParseContext::default();
        let app = parse_subject_application("any number of another target creature", &mut ctx)
            .expect("should parse");
        assert_eq!(app.multi_target, Some(MultiTargetSpec::unlimited(0)));
        assert!(
            matches!(app.target, Some(TargetFilter::Typed(ref tf))
                if tf.properties.iter().any(|p| matches!(p, FilterProp::Another))),
            "filter must have FilterProp::Another for 'another', got {:?}",
            app.target
        );
    }

    // CR 115.1 + CR 115.1d: "one or more target X" variable-count subject tests.
    // The minimum is 1 (unlike "any number of", min 0); the maximum is unbounded.
    #[test]
    fn parse_subject_one_or_more_target_creatures() {
        let mut ctx = ParseContext::default();
        let result = parse_subject_application("one or more target creatures", &mut ctx);
        assert!(result.is_some());
        let app = result.unwrap();
        assert!(
            matches!(app.affected, TargetFilter::Typed(ref t) if t.type_filters.contains(&TypeFilter::Creature)),
            "should parse creature filter, got {:?}",
            app.affected
        );
        assert!(app.target.is_some(), "should be targeted");
        assert_eq!(
            app.multi_target,
            Some(MultiTargetSpec::unlimited(1)),
            "should have unlimited multi_target with min 1"
        );
    }

    #[test]
    fn parse_subject_one_or_more_target_creatures_you_control() {
        let mut ctx = ParseContext::default();
        let result =
            parse_subject_application("one or more target creatures you control", &mut ctx);
        assert!(result.is_some());
        let app = result.unwrap();
        assert!(
            matches!(app.affected, TargetFilter::Typed(ref t)
                if t.type_filters.contains(&TypeFilter::Creature)
                && t.controller == Some(ControllerRef::You)),
            "should parse creature + controller, got {:?}",
            app.affected
        );
        assert_eq!(app.multi_target, Some(MultiTargetSpec::unlimited(1)));
    }

    #[test]
    fn starts_with_subject_prefix_one_or_more() {
        assert!(starts_with_subject_prefix(
            "one or more target creatures become red until end of turn"
        ));
    }

    // CR 105.1 + CR 115.1 + CR 613.1e: end-to-end — the "one or more target
    // creatures become <color>" class (Dwarven Song / Heaven's Gate / Sea Kings'
    // Blessing / Sylvan Paradise / Touch of Darkness) parses to a multi-target
    // (min 1, unbounded) Layer-5 SetColor continuous modification, NOT
    // Effect::Unimplemented.
    #[test]
    fn one_or_more_target_become_color_parses_to_multi_target_setcolor() {
        use crate::types::mana::ManaColor;

        let cases = [
            ("Dwarven Song", "red", ManaColor::Red),
            ("Heaven's Gate", "white", ManaColor::White),
            ("Sea Kings' Blessing", "blue", ManaColor::Blue),
            ("Sylvan Paradise", "green", ManaColor::Green),
            ("Touch of Darkness", "black", ManaColor::Black),
        ];

        // All five cards are Sorceries; the priority-10 imperative effect-chain
        // path is gated on the Instant/Sorcery card type in `parse_oracle_ir`.
        let types = vec!["Sorcery".to_string()];
        for (card_name, color_word, color) in cases {
            let text =
                format!("One or more target creatures become {color_word} until end of turn.");
            let parsed =
                crate::parser::oracle::parse_oracle_text(&text, card_name, &[], &types, &[]);
            let ability = parsed
                .abilities
                .iter()
                .find(|a| {
                    matches!(
                        &*a.effect,
                        Effect::GenericEffect { static_abilities, .. }
                            if static_abilities.iter().any(|s| s
                                .modifications
                                .contains(&ContinuousModification::SetColor {
                                    colors: vec![color],
                                }))
                    )
                })
                .unwrap_or_else(|| {
                    panic!("{card_name}: expected SetColor GenericEffect, got {parsed:?}")
                });
            assert!(
                !matches!(&*ability.effect, Effect::Unimplemented { .. }),
                "{card_name}: must not be Unimplemented"
            );
            assert_eq!(
                ability.multi_target,
                Some(MultiTargetSpec::unlimited(1)),
                "{card_name}: must carry unbounded min-1 multi-target"
            );
        }
    }

    // --- Group: prohibition-family restriction predicates ---
    // Each test proves `parse_restriction_modes` emits the canonical
    // `StaticMode::Other("...")` name(s) for the given predicate after
    // subject stripping (e.g., "Creatures you control can't be sacrificed"
    // reduces to the "can't be sacrificed" predicate here).

    #[test]
    fn parse_restriction_modes_cant_be_sacrificed() {
        assert_eq!(
            parse_restriction_modes("can't be sacrificed"),
            Some(vec![StaticMode::Other("CantBeSacrificed".to_string())])
        );
    }

    #[test]
    fn parse_restriction_modes_cant_be_enchanted_variants() {
        assert_eq!(
            parse_restriction_modes("can't be enchanted"),
            Some(vec![StaticMode::Other("CantBeEnchanted".to_string())])
        );
        assert_eq!(
            parse_restriction_modes("can't be enchanted by other auras"),
            Some(vec![StaticMode::Other("CantBeEnchanted".to_string())])
        );
    }

    #[test]
    fn parse_restriction_modes_cant_be_equipped() {
        assert_eq!(
            parse_restriction_modes("can't be equipped"),
            Some(vec![StaticMode::Other("CantBeEquipped".to_string())])
        );
    }

    #[test]
    fn parse_restriction_modes_cant_be_equipped_or_enchanted_compound() {
        // Compound phrase emits BOTH CantBeEquipped and CantBeEnchanted, in that order.
        // CantBeAttached is intentionally NOT emitted (it includes Fortifications).
        assert_eq!(
            parse_restriction_modes("can't be equipped or enchanted"),
            Some(vec![
                StaticMode::Other("CantBeEquipped".to_string()),
                StaticMode::Other("CantBeEnchanted".to_string()),
            ])
        );
    }

    #[test]
    fn parse_restriction_modes_cant_transform() {
        assert_eq!(
            parse_restriction_modes("can't transform"),
            Some(vec![StaticMode::Other("CantTransform".to_string())])
        );
    }

    /// CR 509.1b + CR 608.2c (issue #10364): the blocker filter is a union of
    /// legs even when the separator follows a leg's own trailing suffix
    /// (Doorman). The power suffix must stay bound to the leg it follows — a
    /// `Wall` disjunct carries NO power constraint.
    #[test]
    fn parse_restriction_modes_cant_be_blocked_by_suffix_then_union() {
        let creature_power_2_or_less = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: None,
            properties: vec![FilterProp::PtComparison {
                stat: PtStat::Power,
                scope: PtValueScope::Current,
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 2 },
            }],
        });
        let walls = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Subtype("Wall".to_string())],
            controller: None,
            properties: vec![],
        });
        for predicate in [
            "can't be blocked by creatures with power 2 or less and/or walls",
            "can't be blocked by creatures with power 2 or less or walls",
            "can't be blocked by creatures with power 2 or less and walls",
        ] {
            assert_eq!(
                parse_restriction_modes(predicate),
                Some(vec![StaticMode::CantBeBlockedBy {
                    filter: TargetFilter::Or {
                        filters: vec![creature_power_2_or_less.clone(), walls.clone()],
                    },
                }]),
                "{predicate}"
            );
        }
    }

    /// Coverage honesty (issue #10364): an "and/or" disjunct the filter grammar
    /// cannot read must DECLINE rather than publish a restriction narrower than
    /// the printed one. The positive case above is the reach-guard proving this
    /// `None` is a remainder rejection and not a dead arm: the same predicate
    /// with a READABLE second disjunct returns the two-leg union.
    #[test]
    fn parse_restriction_modes_cant_be_blocked_by_declines_unreadable_disjunct() {
        assert_eq!(
            parse_restriction_modes(
                "can't be blocked by creatures with power 2 or less and/or your commander"
            ),
            None
        );
        assert!(
            parse_restriction_modes(
                "can't be blocked by creatures with power 2 or less and/or walls"
            )
            .is_some(),
            "reach guard: the arm is live — a readable disjunct still parses"
        );
    }

    fn detective_filter() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::default().subtype("Detective".to_string()))
    }

    fn cant_block(object: TargetFilter) -> Option<Vec<StaticMode>> {
        Some(vec![StaticMode::BlockRestriction {
            filter: TargetFilter::Not {
                filter: Box::new(object),
            },
        }])
    }

    /// CR 509.1b: "<subject> can't block <object>" is the whitelist "can block
    /// only attackers that are not <object>" in the shared restriction grammar,
    /// and a granted `BlockRestriction` propagates onto the recipient.
    #[test]
    fn parse_restriction_modes_cant_block_object_is_a_whitelist() {
        // Burden of Proof's fragment exactly as `split_trailing_restriction_conjunct`
        // passes it, and its sentence with the terminal period.
        assert_eq!(
            parse_restriction_modes("can't block detectives"),
            cant_block(detective_filter())
        );
        assert_eq!(
            parse_restriction_modes("can't block detectives."),
            cant_block(detective_filter())
        );
        // No printed Oracle text uses "cannot block"; nearest printed card Burden
        // of Proof, whose verbatim fragment this alters in the negation only. Kept
        // because the arm shares the negation axis of the list grammar, which
        // accepts "cannot" for every atom.
        assert_eq!(
            parse_restriction_modes("cannot block detectives"),
            cant_block(detective_filter())
        );
        // Immortal Obligation's and Spectral Grasp's wording: the structural
        // assertion for the controller-relative case (its runtime reading
        // relative to the installing player is DEFERRED(phase 2)).
        assert_eq!(
            parse_restriction_modes("can't block creatures you control"),
            cant_block(TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::You)
            ))
        );
        // Positive breadth over real cards' object grammar: Hinterland Drake
        // ("This creature can't block artifact creatures.") and Craterous Stomp's
        // quoted "This creature can't block Giants or Warriors."
        assert_eq!(
            parse_restriction_modes("can't block artifact creatures"),
            cant_block(TargetFilter::Typed(
                TypedFilter::new(TypeFilter::Artifact).with_type(TypeFilter::Creature)
            ))
        );
        assert_eq!(
            parse_restriction_modes("can't block giants or warriors"),
            cant_block(TargetFilter::Or {
                filters: vec![
                    TargetFilter::Typed(TypedFilter::default().subtype("Giant".to_string())),
                    TargetFilter::Typed(TypedFilter::default().subtype("Warrior".to_string())),
                ],
            })
        );
        // CR 509.1b: the granted whitelist must reach the recipient's
        // static_definitions through `AddStaticMode`.
        assert!(static_mode_needs_grant_propagation(
            &StaticMode::BlockRestriction {
                filter: TargetFilter::Not {
                    filter: Box::new(detective_filter()),
                },
            }
        ));
    }

    /// The "can't block <object>" arm reads the whole phrase or declines. Every
    /// negative is paired with a reach-guard in the same test proving the
    /// decline comes from the asserted cause, not a dead arm.
    #[test]
    fn parse_restriction_modes_cant_block_object_declines() {
        // (a) Self-object. "can't block this creature" is printed (Screeching
        // Griffin, Kozilek's Pathfinder: "Target creature can't block this
        // creature this turn."). "can't block it" is printed too (Battering
        // Wurm: "Creatures with power less than this creature's power can't
        // block it."). "can't block ~" is not printed anywhere (nearest printed
        // card: Screeching Griffin); kept because `parse_restriction_list_atom`
        // already owns these forms, and this pins that the object arm does not
        // take them. CR 509.1b: the atom restricts the subject against the
        // source alone, never against every attacker.
        assert!(
            parse_cant_block_object_predicate("can't block detectives").is_ok(),
            "reach guard: the combinator is live"
        );
        for self_object in [
            "can't block ~",
            "can't block this creature",
            "can't block it",
        ] {
            assert!(
                parse_cant_block_object_predicate(self_object).is_err(),
                "{self_object:?}: a self-object is not a block object"
            );
            assert_eq!(
                parse_restriction_modes(self_object),
                cant_block(TargetFilter::SelfRef),
                "{self_object:?}: only the source is excluded"
            );
        }
        // Control: with no object the prohibition is still unqualified.
        assert_eq!(
            parse_restriction_modes("can't block"),
            Some(vec![StaticMode::CantBlock])
        );

        // (b) Rider, Heat Wave's verbatim rider lowercased ("Nonblue creatures
        // can't block creatures you control unless their controller pays 1 life
        // for each blocking creature they control.").
        let rider = "can't block creatures you control unless their controller pays 1 life for each blocking creature they control";
        let (rest, object) =
            parse_cant_block_object_predicate(rider).expect("reach guard: the object parses");
        assert_eq!(
            rest, " unless their controller pays 1 life for each blocking creature they control",
            "reach guard: the combinator leaves the rider, so the decline is all_consuming's"
        );
        assert_eq!(
            object,
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You))
        );
        assert_eq!(parse_restriction_modes(rider), None);

        // (c) Symmetric conjunction, Lost in the Spirit World's quoted token
        // text ("This token can't block or be blocked by non-Spirit creatures.").
        let symmetric = "can't block or be blocked by non-spirit creatures";
        assert!(parse_cant_block_object_predicate(symmetric).is_err());
        assert_eq!(parse_restriction_modes(symmetric), None);
        // Reach guard: no printed card has this text (nearest printed card Lost in
        // the Spirit World, whose quoted token text it alters by removing "or be
        // blocked by" only), so the decline comes from "or be blocked by", not
        // the object.
        assert_eq!(
            parse_restriction_modes("can't block non-spirit creatures"),
            cant_block(TargetFilter::Typed(TypedFilter::creature().with_type(
                TypeFilter::Non(Box::new(TypeFilter::Subtype("Spirit".to_string())))
            )))
        );
    }

    /// The one `GenericEffect` of a creature's only activated ability.
    fn activated_restriction(
        oracle: &str,
        name: &str,
    ) -> (StaticDefinition, Option<TargetFilter>, Option<Duration>) {
        let parsed =
            crate::parser::oracle::parse_oracle_text(oracle, name, &[], &["Creature".into()], &[]);
        let [ability] = parsed.abilities.as_slice() else {
            panic!("{name}: expected one ability, got {:?}", parsed.abilities);
        };
        let Effect::GenericEffect {
            static_abilities,
            duration,
            target,
            ..
        } = ability.effect.as_ref()
        else {
            panic!(
                "{name}: expected a granted static, got {:?}",
                ability.effect
            );
        };
        let [definition] = static_abilities.as_slice() else {
            panic!("{name}: expected one static, got {static_abilities:?}");
        };
        (definition.clone(), target.clone(), duration.clone())
    }

    /// CR 509.1b (SHAPE): Spin Engine's target carries a restriction against the
    /// source alone.
    #[test]
    fn targeted_cant_block_this_creature_restricts_the_target_against_the_source() {
        let (definition, target, duration) = activated_restriction(
            "{R}: Target creature can't block this creature this turn.",
            "Spin Engine",
        );
        let mode = cant_block_object_mode(TargetFilter::SelfRef);
        assert_eq!(definition.mode, mode);
        assert_eq!(definition.affected, Some(TargetFilter::ParentTarget));
        assert_eq!(
            definition.modifications,
            vec![ContinuousModification::AddStaticMode { mode }]
        );
        assert_eq!(target, Some(TargetFilter::Typed(TypedFilter::creature())));
        assert_eq!(duration, Some(Duration::UntilEndOfTurn));
    }

    /// CR 509.1b + CR 611.2c (SHAPE): Sabertooth Alley Cat's population is read
    /// from the source, so nothing is chosen or enumerated at resolution.
    #[test]
    fn population_cant_block_this_creature_is_carried_by_the_source() {
        let (definition, target, duration) = activated_restriction(
            "This creature attacks each combat if able.\n{1}{R}: Creatures without defender can't block this creature this turn.",
            "Sabertooth Alley Cat",
        );
        let mode = StaticMode::CantBeBlockedBy {
            filter: TargetFilter::Typed(TypedFilter::creature().properties(vec![
                FilterProp::WithoutKeyword {
                    value: Keyword::Defender,
                },
            ])),
        };
        assert_eq!(definition.mode, mode);
        assert_eq!(definition.affected, Some(TargetFilter::SelfRef));
        assert_eq!(
            definition.modifications,
            vec![ContinuousModification::AddStaticMode { mode }]
        );
        assert_eq!(target, None);
        assert_eq!(duration, Some(Duration::UntilEndOfTurn));
    }

    /// CR 509.1b: only a population restricted against the source has the
    /// attacker-side reading.
    #[test]
    fn source_cant_be_blocked_by_population_needs_a_population_and_the_source() {
        let population = TargetFilter::Typed(TypedFilter::creature());
        let against_source = cant_block_object_mode(TargetFilter::SelfRef);
        assert_eq!(
            source_cant_be_blocked_by_population(&against_source, &population),
            Some(StaticMode::CantBeBlockedBy {
                filter: population.clone()
            })
        );
        assert_eq!(
            source_cant_be_blocked_by_population(&against_source, &TargetFilter::ParentTarget),
            None
        );
        assert_eq!(
            source_cant_be_blocked_by_population(
                &cant_block_object_mode(detective_filter()),
                &population
            ),
            None
        );
        assert_eq!(
            source_cant_be_blocked_by_population(&StaticMode::CantBlock, &population),
            None
        );
    }

    #[test]
    fn parse_restriction_modes_cant_crew_variants() {
        assert_eq!(
            parse_restriction_modes("can't crew"),
            Some(vec![StaticMode::CantCrew])
        );
        assert_eq!(
            parse_restriction_modes("cannot crew vehicles"),
            Some(vec![StaticMode::CantCrew])
        );
    }

    #[test]
    fn parse_restriction_modes_cant_attack_block_or_crew_vehicles_compound() {
        assert_eq!(
            parse_restriction_modes("can't attack, block, or crew vehicles"),
            Some(vec![
                StaticMode::CantAttack,
                StaticMode::CantBlock,
                StaticMode::CantCrew,
            ])
        );
    }

    #[test]
    fn parse_restriction_modes_tolerates_trailing_period() {
        // A static line's terminal period can reach `parse_restriction_modes`
        // (e.g. via `try_parse_subject_restriction_clause`, whose predicate keeps
        // the period when no trailing duration strips it). The compound atom-list
        // grammar must tolerate it, matching the dedicated `can't be regenerated`
        // arm which already does.
        assert_eq!(
            parse_restriction_modes("can't attack or block."),
            Some(vec![StaticMode::CantAttack, StaticMode::CantBlock])
        );
    }

    #[test]
    fn cant_attack_or_block_with_trailing_period_builds_both_modes() {
        let mut ctx = ParseContext::default();
        let clause = try_parse_subject_restriction_clause(
            "Creatures you control can't attack or block.",
            &mut ctx,
        )
        .expect("compound restriction with a trailing period should parse");
        let Effect::GenericEffect {
            static_abilities, ..
        } = clause.effect
        else {
            panic!(
                "expected GenericEffect restriction, got {:?}",
                clause.effect
            );
        };
        let modes: Vec<_> = static_abilities.iter().map(|s| s.mode.clone()).collect();
        assert_eq!(modes, vec![StaticMode::CantAttack, StaticMode::CantBlock]);
    }

    #[test]
    fn parse_restriction_modes_cant_be_regenerated_variants() {
        let expected = Some(vec![StaticMode::CantBeRegenerated]);
        assert_eq!(parse_restriction_modes("can't be regenerated"), expected);
        assert_eq!(parse_restriction_modes("cannot be regenerated"), expected);
        assert_eq!(
            parse_restriction_modes("can't be regenerated this turn"),
            expected
        );
        assert_eq!(
            parse_restriction_modes("cannot be regenerated this turn."),
            expected
        );
    }

    // CR 119.8: "can't lose life" predicate emits `CantLoseLife`. Players-subject
    // and you-subject share this same predicate after subject stripping.
    #[test]
    fn parse_restriction_modes_cant_lose_life() {
        assert_eq!(
            parse_restriction_modes("can't lose life"),
            Some(vec![StaticMode::CantLoseLife])
        );
        assert_eq!(
            parse_restriction_modes("cannot lose life"),
            Some(vec![StaticMode::CantLoseLife])
        );
    }

    // CR 305.1: "can't play lands" and "can't play land cards" are the same
    // land-play special-action prohibition after subject stripping.
    #[test]
    fn parse_restriction_modes_cant_play_land_variants() {
        let expected = Some(vec![StaticMode::Other("CantPlayLand".to_string())]);
        assert_eq!(parse_restriction_modes("can't play lands"), expected);
        assert_eq!(parse_restriction_modes("cannot play lands"), expected);
        assert_eq!(parse_restriction_modes("can't play land cards"), expected);
        assert_eq!(parse_restriction_modes("cannot play land cards"), expected);
    }

    // CR 104.3 + CR 704.5: "can't lose the game" predicate emits `CantLoseTheGame`.
    #[test]
    fn parse_restriction_modes_cant_lose_the_game() {
        assert_eq!(
            parse_restriction_modes("can't lose the game"),
            Some(vec![StaticMode::CantLoseTheGame])
        );
        assert_eq!(
            parse_restriction_modes("cannot lose the game"),
            Some(vec![StaticMode::CantLoseTheGame])
        );
    }

    // CR 104.2b: "can't win the game" predicate emits `CantWinTheGame`.
    #[test]
    fn parse_restriction_modes_cant_win_the_game() {
        assert_eq!(
            parse_restriction_modes("can't win the game"),
            Some(vec![StaticMode::CantWinTheGame])
        );
    }

    // CR 104.2b + CR 104.3e + CR 104.3f: Compound "can't lose the game or
    // win the game" (Everybody Lives! prints this shape) emits BOTH
    // `CantLoseTheGame` and `CantWinTheGame`. The compound check fires
    // before the bare-"can't lose the game" arm so we never short-circuit
    // and drop the win-leg.
    #[test]
    fn parse_restriction_modes_cant_lose_or_win_the_game_compound() {
        assert_eq!(
            parse_restriction_modes("can't lose the game or win the game"),
            Some(vec![
                StaticMode::CantLoseTheGame,
                StaticMode::CantWinTheGame
            ])
        );
        assert_eq!(
            parse_restriction_modes("can't win the game or lose the game"),
            Some(vec![
                StaticMode::CantLoseTheGame,
                StaticMode::CantWinTheGame
            ])
        );
    }

    /// CR 509.1a + CR 509.1b: Activated ability "~ can block an additional creature
    /// this turn" produces a transient GenericEffect granting ExtraBlockers { count: Some(1) }
    /// via AddStaticMode. Validates the `try_parse_can_block_additional` handler.
    #[test]
    fn can_block_additional_creature_this_turn_effect() {
        let mut ctx = ParseContext {
            card_name: Some("Luminous Guardian".to_string()),
            ..Default::default()
        };
        let ability = crate::parser::oracle_effect::parse_effect_chain_with_context(
            "~ can block an additional creature this turn.",
            AbilityKind::Activated,
            &mut ctx,
        );
        match &*ability.effect {
            Effect::GenericEffect {
                static_abilities,
                duration,
                ..
            } => {
                assert_eq!(
                    duration,
                    &Some(Duration::UntilEndOfTurn),
                    "duration must be UntilEndOfTurn"
                );
                assert_eq!(static_abilities.len(), 1);
                let sd = &static_abilities[0];
                assert_eq!(
                    sd.mode,
                    StaticMode::ExtraBlockers { count: Some(1) },
                    "mode must be ExtraBlockers(1)"
                );
                assert!(
                    sd.modifications.iter().any(|m| matches!(
                        m,
                        ContinuousModification::AddStaticMode {
                            mode: StaticMode::ExtraBlockers { count: Some(1) }
                        }
                    )),
                    "must have AddStaticMode(ExtraBlockers(1)) modification"
                );
            }
            other => panic!("expected GenericEffect, got {other:?}"),
        }
    }

    /// CR 509.1a: "~ can block any number of creatures this turn" produces
    /// ExtraBlockers { count: None } via the same handler.
    #[test]
    fn can_block_any_number_this_turn_effect() {
        let mut ctx = ParseContext {
            card_name: Some("Test Card".to_string()),
            ..Default::default()
        };
        let ability = crate::parser::oracle_effect::parse_effect_chain_with_context(
            "~ can block any number of creatures this turn.",
            AbilityKind::Activated,
            &mut ctx,
        );
        match &*ability.effect {
            Effect::GenericEffect {
                static_abilities,
                duration,
                ..
            } => {
                assert_eq!(
                    duration,
                    &Some(Duration::UntilEndOfTurn),
                    "duration must be UntilEndOfTurn"
                );
                assert_eq!(static_abilities.len(), 1);
                let sd = &static_abilities[0];
                assert_eq!(
                    sd.mode,
                    StaticMode::ExtraBlockers { count: None },
                    "mode must be ExtraBlockers(None)"
                );
            }
            other => panic!("expected GenericEffect, got {other:?}"),
        }
    }

    /// CR 509.1a + CR 509.1b: combat-scoped blocking permissions expire at
    /// end of combat, and numeric counts are parsed through the shared number
    /// combinator rather than a one-card string branch.
    #[test]
    fn can_block_two_additional_creatures_this_combat_effect() {
        let mut ctx = ParseContext {
            card_name: Some("Test Card".to_string()),
            ..Default::default()
        };
        let ability = crate::parser::oracle_effect::parse_effect_chain_with_context(
            "~ can block two additional creatures this combat.",
            AbilityKind::Activated,
            &mut ctx,
        );
        match &*ability.effect {
            Effect::GenericEffect {
                static_abilities,
                duration,
                ..
            } => {
                assert_eq!(
                    duration,
                    &Some(Duration::UntilEndOfCombat),
                    "duration must be UntilEndOfCombat"
                );
                assert_eq!(static_abilities.len(), 1);
                let sd = &static_abilities[0];
                assert_eq!(
                    sd.mode,
                    StaticMode::ExtraBlockers { count: Some(2) },
                    "mode must be ExtraBlockers(2)"
                );
            }
            other => panic!("expected GenericEffect, got {other:?}"),
        }
    }

    /// Yare — "That creature can block up to two additional creatures this turn."
    /// The optional "up to" prefix must not swallow the extra-block grant.
    #[test]
    fn yare_spell_extra_blockers_up_to_two_this_turn() {
        let def = crate::parser::oracle_effect::parse_effect_chain(
            "Target creature defending player controls gets +3/+0 until end of turn. That creature can block up to two additional creatures this turn.",
            AbilityKind::Spell,
        );
        let sub = def
            .sub_ability
            .as_ref()
            .expect("Yare extra-block clause must be a sub-ability");
        assert!(
            !matches!(*sub.effect, Effect::Unimplemented { .. }),
            "Yare extra-block clause must parse, got {:?}",
            sub.effect
        );
        let Effect::GenericEffect {
            static_abilities,
            duration,
            ..
        } = &*sub.effect
        else {
            panic!("expected GenericEffect, got {:?}", sub.effect);
        };
        assert_eq!(duration, &Some(Duration::UntilEndOfTurn));
        assert_eq!(
            static_abilities[0].mode,
            StaticMode::ExtraBlockers { count: Some(2) }
        );
    }

    /// CR 509.1b + CR 611.2: A granted "can't be blocked [this turn] except by
    /// <filter>" clause (Fast // Furious's second sentence) must lower to a real
    /// `CantBeBlockedExceptBy` evasion static on the anaphoric "It" subject —
    /// previously the whole clause fell through to `Effect::Unimplemented`,
    /// flipping the card unsupported and inflating the swallowed-clause gate.
    ///
    /// Asserts the building-block shape: the granted static carries
    /// `CantBeBlockedExceptBy { kind: Quality(<filter>) }` propagated via
    /// `AddStaticMode`, the duration is `UntilEndOfTurn` (the mid-predicate "this
    /// turn"), and the quality filter is an `Or` whose disjuncts cover the Vehicle
    /// subtype and a has-haste creature.
    #[test]
    fn granted_cant_be_blocked_except_by_filter_is_supported() {
        use crate::parser::oracle_effect::parse_effect_chain;

        let def = parse_effect_chain(
            "Target creature gains haste until end of turn. It can't be blocked this turn except by Vehicles or by creatures with haste.",
            AbilityKind::Spell,
        );

        let sub = def
            .sub_ability
            .expect("the can't-be-blocked clause must be a supported sub-ability");
        assert!(
            !matches!(*sub.effect, Effect::Unimplemented { .. }),
            "the evasion clause must not be swallowed as Unimplemented, got {:?}",
            sub.effect
        );

        let Effect::GenericEffect {
            static_abilities,
            duration,
            target,
            end_cost: _,
        } = &*sub.effect
        else {
            panic!("expected GenericEffect, got {:?}", sub.effect);
        };

        // The anaphoric "It" binds to the previously-targeted creature.
        assert_eq!(*target, Some(TargetFilter::ParentTarget));
        // CR 611.2: the mid-predicate "this turn" sets the granted duration.
        assert_eq!(*duration, Some(Duration::UntilEndOfTurn));

        let def = static_abilities
            .iter()
            .find_map(|sd| match &sd.modifications[..] {
                [ContinuousModification::AddStaticMode {
                    mode: StaticMode::CantBeBlockedExceptBy { kind },
                }] => Some(kind.clone()),
                _ => None,
            })
            .expect("granted static must carry AddStaticMode(CantBeBlockedExceptBy)");

        let BlockExceptionKind::Quality(filter) = def else {
            panic!("expected a quality block-exception filter, got {def:?}");
        };
        let TargetFilter::Or { filters } = filter else {
            panic!("expected an Or of Vehicle/has-haste disjuncts, got {filter:?}");
        };
        // The union must cover the Vehicle subtype and a has-haste creature; the
        // repeated "by" ("Vehicles or by creatures with haste") must not truncate
        // the second disjunct.
        assert!(
            filters.iter().any(|f| matches!(
                f,
                TargetFilter::Typed(t)
                    if t.type_filters.contains(&TypeFilter::Subtype("Vehicle".into()))
            )),
            "filter union must include the Vehicle subtype, got {filters:?}"
        );
        assert!(
            filters.iter().any(|f| matches!(
                f,
                TargetFilter::Typed(t)
                    if t.properties.contains(&FilterProp::WithKeyword { value: Keyword::Haste })
            )),
            "filter union must include a has-haste creature, got {filters:?}"
        );
    }

    /// CR 509.1b: `classify_block_exception` is the single authority for the
    /// "except by <filter>" grammar shared by the printed/static and granted
    /// evasion paths. The evasion wording repeats the "by" preposition before
    /// each disjunct ("Vehicles or by creatures with haste"); the redundant "by"
    /// must be stripped so the full union parses, not just its first disjunct.
    #[test]
    fn classify_block_exception_strips_redundant_by() {
        let kind = classify_block_exception("vehicles or by creatures with haste")
            .expect("a readable exception union must classify");
        let BlockExceptionKind::Quality(TargetFilter::Or { filters }) = kind else {
            panic!("expected a quality Or filter, got {kind:?}");
        };
        assert!(
            filters.iter().any(|f| matches!(
                f,
                TargetFilter::Typed(t)
                    if t.type_filters.contains(&TypeFilter::Subtype("Vehicle".into()))
            )),
            "first disjunct (Vehicle) missing: {filters:?}"
        );
        assert!(
            filters.iter().any(|f| matches!(
                f,
                TargetFilter::Typed(t)
                    if t.properties.contains(&FilterProp::WithKeyword { value: Keyword::Haste })
            )),
            "second disjunct (has-haste) dropped by repeated 'by': {filters:?}"
        );
    }

    /// CR 613.4b + CR 613.1f: the possessive base-P/T-set + keyword-grant clause
    /// builds a `GenericEffect` with `SetPower`/`SetToughness` and `AddKeyword`,
    /// across the trigger-body form ("~'s …, they gain …"), the singular pronoun
    /// ("it gains"), the multi-keyword conjunct, and the standalone form with a
    /// leading "Until end of turn," duration (which exercises
    /// `strip_leading_duration`).
    fn base_pt_set_mods(text: &str) -> (Vec<ContinuousModification>, Option<Duration>) {
        let mut ctx = ParseContext::default();
        let ast = try_parse_subject_base_pt_set_clause_ast(text, &mut ctx)
            .unwrap_or_else(|| panic!("clause did not parse: {text:?}"));
        let ClauseAst::SubjectPredicate { predicate, .. } = ast else {
            panic!("expected SubjectPredicate");
        };
        let PredicateAst::Continuous {
            effect, duration, ..
        } = *predicate
        else {
            panic!("expected Continuous predicate");
        };
        let Effect::GenericEffect {
            static_abilities, ..
        } = effect
        else {
            panic!("expected GenericEffect");
        };
        (static_abilities[0].modifications.clone(), duration)
    }

    #[test]
    fn base_pt_set_clause_trigger_body_form() {
        // Moon Girl's trigger-body form (leading duration already stripped
        // upstream). "they gain trample" plural pronoun.
        let (mods, duration) =
            base_pt_set_mods("~'s base power and toughness become 6/6 and they gain trample");
        assert!(mods.contains(&ContinuousModification::SetPower { value: 6 }));
        assert!(mods.contains(&ContinuousModification::SetToughness { value: 6 }));
        assert!(mods.contains(&ContinuousModification::AddKeyword {
            keyword: Keyword::Trample
        }));
        // CR 611.2a: an enclosing duration may still override this unset sentinel.
        assert_eq!(duration, Some(Duration::Permanent));
    }

    #[test]
    fn base_pt_set_clause_leading_duration_and_singular_pronoun() {
        // Standalone form: leading "Until end of turn," + singular "it gains".
        // The leading duration must be stripped and threaded onto the clause.
        let (mods, duration) = base_pt_set_mods(
            "Until end of turn, ~'s base power and toughness become 4/4 and it gains flying",
        );
        assert!(mods.contains(&ContinuousModification::SetPower { value: 4 }));
        assert!(mods.contains(&ContinuousModification::SetToughness { value: 4 }));
        assert!(mods.contains(&ContinuousModification::AddKeyword {
            keyword: Keyword::Flying
        }));
        assert_eq!(duration, Some(Duration::UntilEndOfTurn));
    }

    #[test]
    fn parse_split_base_pt_dynamic_values_smoke() {
        let (power, toughness, _) = parse_split_base_pt_dynamic_values(
            "twice that card's power and its base toughness becomes twice that card's toughness",
        )
        .expect("split dynamic values");
        assert!(matches!(power, QuantityExpr::Multiply { factor: 2, .. }));
        assert!(matches!(
            toughness,
            QuantityExpr::Multiply { factor: 2, .. }
        ));
    }

    #[test]
    fn base_pt_set_clause_split_dynamic_revealed_card_referent() {
        let (mods, duration) = base_pt_set_mods(
            "Until your next turn, this creature's base power becomes twice that card's power and its base toughness becomes twice that card's toughness",
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::SetPowerDynamic { value }
                    if matches!(value, QuantityExpr::Multiply { factor: 2, .. })
            )),
            "expected SetPowerDynamic(Multiply x2), got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::SetToughnessDynamic { value }
                    if matches!(value, QuantityExpr::Multiply { factor: 2, .. })
            )),
            "expected SetToughnessDynamic(Multiply x2), got {mods:?}"
        );
        assert!(matches!(
            duration,
            Some(Duration::UntilNextTurnOf {
                player: PlayerScope::Controller
            })
        ));
    }

    #[test]
    fn base_pt_set_clause_no_keyword_conjunct() {
        // Bare "become N/M" with no trailing keyword grant is still a valid
        // set-base-P/T clause.
        let (mods, _) = base_pt_set_mods("~'s base power and toughness become 2/3");
        assert!(mods.contains(&ContinuousModification::SetPower { value: 2 }));
        assert!(mods.contains(&ContinuousModification::SetToughness { value: 3 }));
        assert!(!mods
            .iter()
            .any(|m| matches!(m, ContinuousModification::AddKeyword { .. })));
    }

    #[test]
    fn base_pt_set_clause_pronoun_its_subject_resolves_to_parent_target() {
        // Galion, Elvenking's Butler: "Its base power and toughness become
        // equal to ~'s power and toughness" — the bare possessive pronoun
        // "Its" (as opposed to a named possessor like "~'s base power...")
        // must resolve through the shared bare-pronoun anaphor to the object
        // introduced earlier in the same effect chain (CR 608.2c: "choose up
        // to one other target creature you control"), not fall back to
        // SelfRef.
        let mut ctx = ParseContext {
            parent_target_available: true,
            ..Default::default()
        };
        let ast = try_parse_subject_base_pt_set_clause_ast(
            "Its base power and toughness become equal to ~'s power and toughness",
            &mut ctx,
        )
        .unwrap_or_else(|| panic!("pronoun-subject clause did not parse"));
        let ClauseAst::SubjectPredicate { subject, predicate } = ast else {
            panic!("expected SubjectPredicate");
        };
        assert_eq!(
            subject.affected,
            Some(TargetFilter::ParentTarget),
            "'Its' must resolve to ParentTarget when a prior clause introduced \
             a typed referent, got {:?}",
            subject.affected
        );
        let PredicateAst::Continuous { effect, .. } = *predicate else {
            panic!("expected Continuous predicate");
        };
        let Effect::GenericEffect {
            static_abilities, ..
        } = effect
        else {
            panic!("expected GenericEffect");
        };
        let mods = &static_abilities[0].modifications;
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::SetPowerDynamic {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::Power {
                            scope: crate::types::ability::ObjectScope::Source,
                            ..
                        }
                    }
                }
            )),
            "expected SetPowerDynamic(Power{{Source}}), got {mods:?}"
        );
        assert!(
            mods.iter().any(|m| matches!(
                m,
                ContinuousModification::SetToughnessDynamic {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::Toughness {
                            scope: crate::types::ability::ObjectScope::Source
                        }
                    }
                }
            )),
            "expected SetToughnessDynamic(Toughness{{Source}}), got {mods:?}"
        );
    }

    #[test]
    fn base_pt_set_clause_copula_paired_referent_dual_axis() {
        // The intransitive "become[s] equal to <X>'s power and toughness"
        // paired referent (as opposed to the transitive "change ... to" frame
        // already covered by `change_base_pt_to_paired_referent_dual_axis`)
        // splits into independent per-axis quantities reading the same
        // object.
        let (mods, _) = base_pt_set_mods(
            "~'s base power and toughness become equal to that creature's power and toughness",
        );
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::SetPowerDynamic { .. })),
            "expected SetPowerDynamic, got {mods:?}",
        );
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::SetToughnessDynamic { .. })),
            "expected SetToughnessDynamic, got {mods:?}",
        );
    }

    // -----------------------------------------------------------------------
    // CR 208.1 + CR 613.4b: the transitive "change <subject>'s base power [and
    // toughness] to <value>" surface form. Same layer-7b set-base-P/T primitives
    // as the "become[s]" copula, reached through the "change … to" verb frame.
    // -----------------------------------------------------------------------

    #[test]
    fn change_base_power_to_target_power_single_axis() {
        // Riptide Mangler: "{1}{U}: Change ~'s base power to target creature's
        // power." Only the power axis is set; the value reads the object target.
        let (mods, _) = base_pt_set_mods("Change ~'s base power to target creature's power");
        assert_eq!(
            mods,
            vec![ContinuousModification::SetPowerDynamic {
                value: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: crate::types::ability::ObjectScope::Target,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
            }],
            "power-only change clause should emit exactly one SetPowerDynamic",
        );
    }

    #[test]
    fn change_base_power_to_offset_aggregate() {
        // Arni Brokenbrow: "you may change ~'s base power to 1 plus the greatest
        // power among other creatures you control …". Exercises the "you may
        // change" verb variant and an offset-aggregate value. The trailing
        // duration is stripped by the effect pipeline before this function runs,
        // so it is absent here.
        let (mods, _) = base_pt_set_mods(
            "you may change ~'s base power to 1 plus the greatest power among other creatures you control",
        );
        assert!(
            matches!(
                mods.as_slice(),
                [ContinuousModification::SetPowerDynamic {
                    value: QuantityExpr::Offset { offset: 1, .. }
                }]
            ),
            "expected a single SetPowerDynamic(Offset +1), got {mods:?}",
        );
    }

    #[test]
    fn change_base_pt_to_paired_referent_dual_axis() {
        // Shape Stealer / Eldrazi Mimic: "change ~'s base power and toughness to
        // that creature's power and toughness". The paired referent splits into a
        // per-axis SetPowerDynamic / SetToughnessDynamic reading the same object.
        let (mods, _) = base_pt_set_mods(
            "change ~'s base power and toughness to that creature's power and toughness",
        );
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::SetPowerDynamic { .. })),
            "expected SetPowerDynamic, got {mods:?}",
        );
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::SetToughnessDynamic { .. })),
            "expected SetToughnessDynamic, got {mods:?}",
        );
    }

    #[test]
    fn change_base_pt_to_fixed_value() {
        // Fixed "N/M" value under the transitive verb frame — the same building
        // block as "become N/M", reached via "change … to".
        let (mods, _) = base_pt_set_mods("change ~'s base power and toughness to 0/2");
        assert!(mods.contains(&ContinuousModification::SetPower { value: 0 }));
        assert!(mods.contains(&ContinuousModification::SetToughness { value: 2 }));
    }

    #[test]
    fn change_verb_frame_requires_base_pt_subject() {
        // Guard: the "change" verb must not swallow unrelated "change … to"
        // clauses that are not base-P/T sets (no "'s base power" subject).
        let mut ctx = ParseContext::default();
        assert!(
            try_parse_subject_base_pt_set_clause_ast(
                "change the target of target spell to another creature",
                &mut ctx,
            )
            .is_none(),
            "non-base-P/T change clause must not match",
        );
    }

    #[test]
    fn change_base_toughness_only_to_dynamic() {
        // CR 208.1: toughness-only axis (Wall of Tombstones) — "change ~'s base
        // toughness to <dynamic>" sets ONLY base toughness, leaving base power
        // untouched (symmetric with the power-only axis).
        let (mods, _) = base_pt_set_mods(
            "change ~'s base toughness to 1 plus the number of creature cards in your graveyard",
        );
        assert!(
            mods.iter()
                .any(|m| matches!(m, ContinuousModification::SetToughnessDynamic { .. })),
            "expected SetToughnessDynamic, got {mods:?}",
        );
        assert!(
            !mods.iter().any(|m| matches!(
                m,
                ContinuousModification::SetPower { .. }
                    | ContinuousModification::SetPowerDynamic { .. }
            )),
            "toughness-only clause must not touch base power, got {mods:?}",
        );
    }

    // -----------------------------------------------------------------------
    // CR 701.15a: copula-goaded clause tests
    // -----------------------------------------------------------------------

    #[test]
    fn copula_goaded_permanent_duration() {
        // "It" is the source here (no chain object in context), so the clause
        // keeps `Effect::Goad` and carries the stated duration.
        let mut ctx = ParseContext::default();
        let clause =
            try_parse_copula_goaded_clause("it's goaded for the rest of the game", &mut ctx)
                .expect("should parse");
        assert!(matches!(clause.effect, Effect::Goad { .. }));
        assert_eq!(clause.duration, Some(Duration::Permanent));
    }

    #[test]
    fn copula_goaded_no_duration() {
        // Bare "it's goaded" with no trailing duration.
        let mut ctx = ParseContext::default();
        let clause = try_parse_copula_goaded_clause("it's goaded", &mut ctx).expect("should parse");
        assert!(matches!(clause.effect, Effect::Goad { .. }));
        assert_eq!(clause.duration, None);
    }

    #[test]
    fn copula_goaded_non_contracted() {
        // Non-contracted form: "it is goaded for the rest of the game"
        let mut ctx = ParseContext::default();
        let clause =
            try_parse_copula_goaded_clause("it is goaded for the rest of the game", &mut ctx)
                .expect("should parse");
        assert!(matches!(clause.effect, Effect::Goad { .. }));
        assert_eq!(clause.duration, Some(Duration::Permanent));
    }

    #[test]
    fn copula_goaded_for_as_long_as() {
        // Vislor Turlough: "it's goaded for as long as they control it"
        let mut ctx = ParseContext::default();
        let clause =
            try_parse_copula_goaded_clause("it's goaded for as long as they control it", &mut ctx);
        assert!(clause.is_some(), "should parse for-as-long-as duration");
        let clause = clause.unwrap();
        assert!(matches!(clause.effect, Effect::Goad { .. }));
        // Duration should be a ForAsLongAs variant, not None.
        assert!(clause.duration.is_some());
    }

    #[test]
    fn copula_goaded_rejects_non_goaded() {
        // "it's attacking" should NOT match this parser.
        let mut ctx = ParseContext::default();
        assert!(try_parse_copula_goaded_clause("it's attacking", &mut ctx).is_none());
    }

    #[test]
    fn copula_goaded_declines_trailing_clause_after_duration() {
        // A further conjunct after the duration must not be silently dropped.
        // The duration parser stops at "for the rest of the game", leaving
        // "and draws a card" — this helper does not lower that conjunct, so it
        // declines rather than emitting a Goad that loses the trailing effect.
        let mut ctx = ParseContext::default();
        assert!(try_parse_copula_goaded_clause(
            "it's goaded for the rest of the game and draws a card",
            &mut ctx,
        )
        .is_none());
    }

    #[test]
    fn copula_goaded_declines_trailing_clause_without_duration() {
        // No duration, but trailing non-duration text — likewise declined so the
        // remainder is not discarded.
        let mut ctx = ParseContext::default();
        assert!(try_parse_copula_goaded_clause("it's goaded and draws a card", &mut ctx).is_none());
    }

    /// The `Goaded` graft over the chain's object anaphor with `duration`: the
    /// shape of the plural copula, and of the singular one with a stated duration.
    fn assert_goad_graft(clause: &ParsedEffectClause, duration: Duration) {
        match &clause.effect {
            Effect::GenericEffect {
                static_abilities,
                duration: effect_duration,
                target: None,
                end_cost: None,
            } => {
                assert_eq!(static_abilities.len(), 1, "{static_abilities:?}");
                let grant = &static_abilities[0];
                assert_eq!(grant.affected, Some(TargetFilter::ParentTarget));
                assert_eq!(
                    grant.modifications,
                    vec![ContinuousModification::AddStaticMode {
                        mode: StaticMode::Goaded,
                    }]
                );
                assert_eq!(effect_duration.as_ref(), Some(&duration));
            }
            other => panic!("expected the Goaded graft, got {other:?}"),
        }
        assert_eq!(clause.duration, Some(duration));
    }

    /// A3.1-u (SHAPE): CR 701.15a + CR 701.15b + CR 611.2a — every plural
    /// copula spelling with "for the rest of the game" lowers to the `Goaded`
    /// graft over `ParentTarget` with a permanent duration.
    #[test]
    fn copula_goaded_plural_lowers_to_the_population_graft() {
        for text in [
            "they're goaded for the rest of the game",
            "they\u{2019}re goaded for the rest of the game",
            "they are goaded for the rest of the game",
        ] {
            let mut ctx = ParseContext::default();
            let clause = try_parse_copula_goaded_clause(text, &mut ctx)
                .unwrap_or_else(|| panic!("{text} should parse"));
            assert_goad_graft(&clause, Duration::Permanent);
        }
    }

    /// A3.1-u (SHAPE): the clause shell's peeled trailing duration
    /// (`ParseContext::stated_clause_duration`) is the plural copula's duration.
    #[test]
    fn copula_goaded_plural_reads_the_stated_clause_duration() {
        let mut ctx = ParseContext {
            stated_clause_duration: Some(Duration::Permanent),
            ..Default::default()
        };
        let clause =
            try_parse_copula_goaded_clause("they're goaded", &mut ctx).expect("should parse");
        assert_goad_graft(&clause, Duration::Permanent);
    }

    /// CR 611.2a: "it" naming the chain's object is goaded for the stated duration, not until
    /// the goader's next turn (Jon Irenicus). `parse_effect_clause` runs the clause shell, which
    /// peels the duration first, as on the card.
    #[test]
    fn copula_goaded_singular_keeps_the_stated_duration_of_the_chain_object() {
        let mut ctx = ParseContext {
            object_pronoun_ref: Some(TargetFilter::ParentTarget),
            ..Default::default()
        };
        let clause = crate::parser::oracle_effect::parse_effect_clause(
            "It's goaded for the rest of the game",
            &mut ctx,
        );
        assert_goad_graft(&clause, Duration::Permanent);
    }

    /// A3.1-u: CR 701.15a — a plural copula with no stated duration, a
    /// swallowed trailing conjunct, and a non-goad predicate are declined.
    /// Reach-guard: the singular no-duration form still parses (the subject
    /// axis reached the singular arm unchanged).
    #[test]
    fn copula_goaded_plural_declines_without_a_stated_duration() {
        let mut ctx = ParseContext::default();
        assert!(try_parse_copula_goaded_clause("they're goaded", &mut ctx).is_none());
        assert!(try_parse_copula_goaded_clause(
            "they're goaded for the rest of the game and gain haste",
            &mut ctx,
        )
        .is_none());
        assert!(try_parse_copula_goaded_clause("they're attacking", &mut ctx).is_none());
        let singular =
            try_parse_copula_goaded_clause("it's goaded", &mut ctx).expect("singular parses");
        assert!(matches!(singular.effect, Effect::Goad { .. }));
    }

    /// A3.1-u: CR 608.2c — when "they" names a player (a chosen player is in
    /// scope), the plural copula declines rather than goad a non-population
    /// referent. Reach-guard: the same text under a default context parses.
    #[test]
    fn copula_goaded_plural_declines_a_player_referent() {
        let mut player_scope = ParseContext {
            relative_player_scope: Some(ControllerRef::ChosenPlayer { index: 0 }),
            ..Default::default()
        };
        assert!(try_parse_copula_goaded_clause(
            "they're goaded for the rest of the game",
            &mut player_scope,
        )
        .is_none());
        let mut ctx = ParseContext::default();
        assert!(try_parse_copula_goaded_clause(
            "they're goaded for the rest of the game",
            &mut ctx
        )
        .is_some());
    }

    /// Immortal Obligation's second sentence after the chain peeled its leading
    /// "For as long as …" duration (verbatim, capitalised as the clause shell
    /// hands it over).
    const GOADED_RESTRICTION_TAIL: &str =
        "It is goaded, can't attack you or a permanent you control, and can't block creatures you control.";

    /// The duration the chain states for Immortal Obligation's tail.
    fn duty_counter_duration() -> Duration {
        parse_duration("for as long as that creature has a duty counter on it")
            .expect("duty-counter duration parses")
            .1
    }

    /// A context in which the chain declared an object target, so "it" is the
    /// chain's `ParentTarget` anaphor (CR 608.2c).
    fn declared_object_target_ctx(stated: Option<Duration>) -> ParseContext {
        ParseContext {
            chain_declared_object_target: Some(TargetFilter::Typed(TypedFilter::creature())),
            stated_clause_duration: stated,
            ..Default::default()
        }
    }

    /// CR 701.15b + CR 508.1c + CR 509.1b + CR 611.2b: the goad graft first,
    /// then the caster-latched attack prohibition, then the block whitelist,
    /// all under the one stated duration.
    fn assert_goaded_restriction_effect(effect: &Effect, duration: &Duration) {
        let Effect::GenericEffect {
            static_abilities,
            duration: effect_duration,
            ..
        } = effect
        else {
            panic!("expected one GenericEffect, got {effect:?}");
        };
        assert_eq!(effect_duration.as_ref(), Some(duration));
        assert_eq!(static_abilities.len(), 3, "{static_abilities:?}");
        assert!(static_abilities
            .iter()
            .all(|def| def.affected == Some(TargetFilter::ParentTarget)));
        assert_eq!(
            static_abilities[0].modifications,
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::Goaded,
            }]
        );
        let modifications = static_abilities[1].modifications.as_slice();
        let [ContinuousModification::GrantStaticAbility { definition }] = modifications else {
            panic!("expected the CantAttack grant, got {modifications:?}");
        };
        assert_eq!(definition.mode, StaticMode::CantAttack);
        assert_eq!(
            definition.attack_defended,
            Some(crate::types::triggers::AttackTargetFilter::PlayerOrPermanents)
        );
        assert_eq!(
            static_abilities[2].modifications,
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::BlockRestriction {
                    filter: TargetFilter::Not {
                        filter: Box::new(TargetFilter::Typed(
                            TypedFilter::creature().controller(ControllerRef::You)
                        )),
                    },
                },
            }]
        );
    }

    /// CR 611.2a + CR 611.2b + CR 608.2c: the singular goaded-with-restrictions
    /// tail lowers only under a stated duration and only when "it" is the
    /// chain's object anaphor. Reach-guard: the same tail and context with the
    /// stated duration lowers to the one durationed effect, at the helper and at
    /// the clause entry.
    #[test]
    fn goaded_restriction_tail_declines_without_a_stated_duration() {
        let mut ctx = declared_object_target_ctx(None);
        assert!(try_parse_copula_goaded_clause(GOADED_RESTRICTION_TAIL, &mut ctx).is_none());
        let mut ctx = declared_object_target_ctx(None);
        let clause =
            crate::parser::oracle_effect::parse_effect_clause(GOADED_RESTRICTION_TAIL, &mut ctx);
        assert!(
            matches!(&clause.effect, Effect::Unimplemented { name, .. } if name == "unbound_subject"),
            "{:?}",
            clause.effect
        );
        // The refusal node carries no graft, so nothing is goaded.
        assert_eq!(clause.duration, None);
        assert!(clause.sub_ability.is_none());

        let duration = duty_counter_duration();
        let mut ctx = declared_object_target_ctx(Some(duration.clone()));
        let clause = try_parse_copula_goaded_clause(GOADED_RESTRICTION_TAIL, &mut ctx)
            .expect("the stated duration admits the tail");
        assert_goaded_restriction_effect(&clause.effect, &duration);
        assert_eq!(clause.duration, Some(duration.clone()));
        let mut ctx = declared_object_target_ctx(Some(duration.clone()));
        let clause =
            crate::parser::oracle_effect::parse_effect_clause(GOADED_RESTRICTION_TAIL, &mut ctx);
        assert_goaded_restriction_effect(&clause.effect, &duration);

        // Hostile sibling: no declared object target, so "it" is not the
        // chain's ParentTarget anaphor (CR 608.2c) and the tail declines.
        let mut ctx = ParseContext {
            stated_clause_duration: Some(duration),
            ..Default::default()
        };
        assert!(try_parse_copula_goaded_clause(GOADED_RESTRICTION_TAIL, &mut ctx).is_none());
    }

    /// CR 608.2c: the predicate list splits only before a negation, so an "and"
    /// or a comma inside a predicate stays in it.
    #[test]
    fn restriction_predicate_list_splits_only_before_a_negation() {
        // Immortal Obligation's verbatim tail (lowercased, after "goaded, ").
        // The other three inputs are synthetic: no printed card has them;
        // nearest printed card Immortal Obligation, whose tail they alter in the
        // last conjunct or the separator only. Kept to pin that a join needs a
        // following negation and that each separator alternative works.
        for (input, expected) in [
            (
                "can't attack you or a permanent you control, and can't block creatures you control",
                vec![
                    "can't attack you or a permanent you control",
                    "can't block creatures you control",
                ],
            ),
            (
                "can't attack you or a permanent you control, and gains flying",
                vec!["can't attack you or a permanent you control, and gains flying"],
            ),
            (
                "can't attack you, can't block creatures you control",
                vec!["can't attack you", "can't block creatures you control"],
            ),
            (
                "can't attack you and can't block",
                vec!["can't attack you", "can't block"],
            ),
        ] {
            let (_, items) = all_consuming(parse_restriction_predicate_list)
                .parse(input)
                .unwrap_or_else(|e| panic!("{input:?}: {e:?}"));
            assert_eq!(items, expected, "{input:?}");
        }
    }

    /// The singular copula without a restriction tail keeps its lowering when
    /// "it" is the source (asserted unchanged, not asserted correct at runtime:
    /// the resolver ignores the stated duration, a pre-existing defect).
    #[test]
    fn copula_goaded_singular_without_a_restriction_tail_keeps_its_lowering() {
        let mut ctx = ParseContext::default();
        let clause = try_parse_copula_goaded_clause("it's goaded", &mut ctx).expect("parses");
        assert_eq!(
            clause.effect,
            Effect::Goad {
                target: TargetFilter::SelfRef
            }
        );
        let mut ctx = ParseContext::default();
        let clause =
            try_parse_copula_goaded_clause("it's goaded for the rest of the game", &mut ctx)
                .expect("parses");
        assert!(matches!(clause.effect, Effect::Goad { .. }));
        assert_eq!(clause.duration, Some(Duration::Permanent));
    }

    /// CR 608.2c + CR 611.2a: every rider of Jon Irenicus's first ability acts on the creature
    /// given away. The goad's stated duration and the quoted ability's unstated one both last
    /// until the end of the game.
    #[test]
    fn jon_irenicus_riders_act_on_the_creature_given_away() {
        use crate::types::ability::EffectKind;

        let strings = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let parsed = crate::parser::oracle::parse_oracle_text(
            "At the beginning of your end step, target opponent gains control of up to one target creature you control. Put two +1/+1 counters on it and tap it. It's goaded for the rest of the game and it gains \"This creature can't be sacrificed.\" (It attacks each combat if able and attacks a player other than you if able.)\nWhenever a creature you own but don't control attacks, you draw a card.",
            "Jon Irenicus, Shattered One",
            &strings(&["Goad"]),
            &strings(&["Legendary", "Creature"]),
            &strings(&["Elf", "Wizard"]),
        );
        let chain = parsed
            .triggers
            .first()
            .and_then(|trigger| trigger.execute.as_deref())
            .map(chain_nodes)
            .expect("the end-step trigger has a chain");
        let (gift, riders) = chain.split_first().expect("the chain has a head");
        assert!(
            matches!(
                &*gift.effect,
                Effect::GiveControl {
                    target: TargetFilter::Typed(_),
                    ..
                }
            ),
            "{gift:#?}"
        );

        // Kind, the object acted on, and the duration the resolver reads.
        let riders: Vec<_> = riders
            .iter()
            .map(|node| {
                let (object, duration) = match &*node.effect {
                    Effect::GenericEffect {
                        static_abilities,
                        duration,
                        ..
                    } => (static_abilities[0].affected.as_ref(), duration.as_ref()),
                    effect => (effect.target_filter(), None),
                };
                (
                    EffectKind::from(&*node.effect),
                    object,
                    node.duration.as_ref().or(duration),
                )
            })
            .collect();
        let given_away = Some(&TargetFilter::ParentTarget);
        assert_eq!(
            riders,
            vec![
                (EffectKind::PutCounter, given_away, None),
                (EffectKind::Tap, given_away, None),
                (
                    EffectKind::GenericEffect,
                    given_away,
                    Some(&Duration::Permanent)
                ),
                (
                    EffectKind::GenericEffect,
                    given_away,
                    Some(&Duration::Permanent)
                ),
            ]
        );
    }

    /// CR 611.2a: a quoted static ability another object gains lasts as long as the card states,
    /// and until the end of the game when it states nothing.
    #[test]
    fn gained_quoted_static_lasts_as_long_as_the_card_states() {
        // The duration the resolver reads for each grant of a quoted static in the card's parse.
        let durations =
            |oracle: &str, name: &str, keywords: &[&str], types: &[&str], subtypes: &[&str]| {
                let strings =
                    |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
                let parsed = crate::parser::oracle::parse_oracle_text(
                    oracle,
                    name,
                    &strings(keywords),
                    &strings(types),
                    &strings(subtypes),
                );
                parsed
                    .abilities
                    .iter()
                    .chain(
                        parsed
                            .triggers
                            .iter()
                            .filter_map(|trigger| trigger.execute.as_deref()),
                    )
                    .flat_map(chain_nodes)
                    .filter_map(|node| match &*node.effect {
                        Effect::GenericEffect {
                            static_abilities,
                            duration,
                            ..
                        } if static_abilities
                            .iter()
                            .flat_map(|def| &def.modifications)
                            .any(|m| {
                                matches!(m, ContinuousModification::GrantStaticAbility { .. })
                            }) =>
                        {
                            Some(node.duration.clone().or(duration.clone()))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };

        let stilt_man = durations(
            "Reach\nWhenever one or more Villains you control deal combat damage to a player, gain control of target noncreature, nonland permanent that player controls until the end of your next turn. It gains \"This permanent can't be sacrificed\" until the end of your next turn.",
            "Stilt-Man, Towering Terror",
            &["Reach"],
            &["Legendary", "Creature"],
            &["Human", "Rogue", "Villain"],
        );
        assert_eq!(
            stilt_man,
            vec![Some(Duration::UntilEndOfNextTurnOf {
                player: crate::types::ability::PlayerScope::Controller,
            })]
        );

        let the_book = durations(
            "At the beginning of your end step, if you gained 3 or more life this turn, create a 3/3 white Angel creature token with flying.\n{W}{W}{W}, {T}, Exile The Book of Exalted Deeds: Put an enlightened counter on target Angel. It gains \"You can't lose the game and your opponents can't win the game.\" Activate only as a sorcery.",
            "The Book of Exalted Deeds",
            &[],
            &["Legendary", "Artifact"],
            &["Book"],
        );
        let carnage = durations(
            "Trample\nWhen Carnage enters, return target creature card with mana value 3 or less from your graveyard to the battlefield. It gains \"This creature attacks each combat if able\" and \"When this creature deals combat damage to a player, sacrifice it.\"\nMayhem {B}{R}",
            "Carnage, Crimson Chaos",
            &["Mayhem", "Trample"],
            &["Legendary", "Creature"],
            &["Symbiote", "Villain"],
        );
        let until_the_game_ends = vec![Some(Duration::Permanent)];
        assert_eq!(
            [("The Book", the_book), ("Carnage", carnage)],
            [
                ("The Book", until_the_game_ends.clone()),
                ("Carnage", until_the_game_ends),
            ]
        );
    }

    // CR 509.1h: "Target unblocked attacking creature becomes blocked." parses to
    // `Effect::BecomeBlocked` whose target is a Typed(creature) filter carrying
    // both FilterProp::BlockStatus { Unblocked } and FilterProp::Attacking. SHAPE test — runtime
    // semantics are covered by the cast-pipeline tests in
    // tests/dazzling_beauty_become_blocked.rs.
    #[test]
    fn become_blocked_parses_with_unblocked_attacking_target() {
        use crate::types::ability::{FilterProp, TargetFilter, TypeFilter, TypedFilter};

        let effect =
            super::super::parse_effect("Target unblocked attacking creature becomes blocked.");
        let Effect::BecomeBlocked { target } = &effect else {
            panic!("expected Effect::BecomeBlocked, got {effect:?}");
        };
        let TargetFilter::Typed(TypedFilter {
            type_filters,
            properties,
            ..
        }) = target
        else {
            panic!("expected a Typed creature target, got {target:?}");
        };
        assert!(
            type_filters
                .iter()
                .any(|t| matches!(t, TypeFilter::Creature)),
            "target must be a creature filter, got {type_filters:?}"
        );
        assert!(
            properties.iter().any(|p| matches!(
                p,
                FilterProp::BlockStatus {
                    status: AttackerBlockStatus::Unblocked
                }
            )),
            "target must carry an Unblocked BlockStatus (CR 509.1h), got {properties:?}"
        );
        assert!(
            properties
                .iter()
                .any(|p| matches!(p, FilterProp::Attacking { .. })),
            "target must carry FilterProp::Attacking, got {properties:?}"
        );
        // Reach-guard against a vacuous parse: the effect is the concrete
        // BecomeBlocked variant, not Unimplemented.
        assert!(
            !matches!(effect, Effect::Unimplemented { .. }),
            "must not fall through to Unimplemented"
        );
    }

    // --- issue #6965: fail-closed subject binding + general compound subjects ---

    /// CR 611.2c: a compound subject applies to the UNION of its conjuncts.
    ///
    /// Building-block level, three real phrasings across three axes — one arm,
    /// no per-card branch:
    ///   * PLAYER + typed filter — Eon Frolicker;
    ///   * PLAYER + quantified typed filter — Faith's Shield;
    ///   * player SCOPE + property-qualified typed filter — Detection Tower.
    ///
    /// All three fail on the pre-fix parser, which had a single compound arm
    /// hardcoded to the literal phrase "you and permanents you control".
    #[test]
    fn compound_subject_parses_to_union_of_conjuncts() {
        for (subject, expected) in [
            (
                // Eon Frolicker.
                "you and planeswalkers you control",
                vec![
                    TargetFilter::Controller,
                    TargetFilter::Typed(
                        TypedFilter::default()
                            .with_type(TypeFilter::Planeswalker)
                            .controller(ControllerRef::You),
                    ),
                ],
            ),
            (
                // Faith's Shield (fateful hour).
                "you and each permanent you control",
                vec![
                    TargetFilter::Controller,
                    TargetFilter::Typed(
                        TypedFilter::default()
                            .with_type(TypeFilter::Permanent)
                            .controller(ControllerRef::You),
                    ),
                ],
            ),
            (
                // Detection Tower.
                "your opponents and creatures your opponents control with hexproof",
                vec![
                    TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent)),
                    TargetFilter::Typed(
                        TypedFilter::default()
                            .with_type(TypeFilter::Creature)
                            .controller(ControllerRef::Opponent)
                            .properties(vec![FilterProp::HasKeywordKind {
                                value: crate::types::keywords::KeywordKind::Hexproof,
                            }]),
                    ),
                ],
            ),
        ] {
            let mut ctx = ParseContext::default();
            let application = parse_subject_application(subject, &mut ctx)
                .unwrap_or_else(|| panic!("{subject:?} must bind to a subject"));
            assert_eq!(
                application.affected,
                TargetFilter::Or { filters: expected },
                "{subject:?} must union its conjuncts"
            );
            // A compound SUBJECT declares no target slot of its own.
            assert!(application.target.is_none(), "{subject:?} does not target");
        }
    }

    /// Issue #6965: a conjunct that is an event-context ANAPHOR resolves through
    /// the target/binding channel, not by object matching
    /// (`game/filter.rs::filter_inner_for_object` maps it to `false`). Unioning
    /// one yields an `Or` whose anaphor branch is inert, so the grant applies to
    /// only PART of the printed subject while still reporting as supported. It
    /// must fail closed instead — Wand of Orcus, "it and Zombies you control".
    #[test]
    fn compound_subject_declines_an_anaphor_conjunct() {
        let mut ctx = ParseContext::default();
        // Reach-guard: the OTHER conjunct parses fine on its own, so the decline
        // below is caused by the anaphor and not by a broken right-hand side.
        assert!(
            parse_subject_application("Zombies you control", &mut ctx).is_some(),
            "the typed conjunct must parse on its own"
        );
        assert!(
            parse_subject_application("it and Zombies you control", &mut ctx).is_none(),
            "an anaphor conjunct must fail closed, not produce a half-inert union"
        );
    }

    /// The generalized arm must reproduce the literal `"you and permanents you
    /// control"` arm it replaced, byte for byte (Lazotep Plating, Veil of
    /// Summer, Surge of Salvation, Dawn's Truce, ...).
    #[test]
    fn compound_subject_reproduces_the_replaced_literal_arm() {
        let mut ctx = ParseContext::default();
        let application = parse_subject_application("you and permanents you control", &mut ctx)
            .expect("the previously hardcoded phrase must still bind");
        let (permanents, rest) = parse_target("all permanents you control");
        assert!(rest.trim().is_empty());
        assert_eq!(
            application.affected,
            TargetFilter::Or {
                filters: vec![TargetFilter::Controller, permanents],
            }
        );
    }

    /// Issue #6965: conjuncts that TARGET, carry a cardinality, or carry a
    /// `may` modal are not a shared-predicate union — they must fail closed
    /// rather than be widened into one.
    ///
    /// "you and target opponent each draw a card" is the distributive form: it
    /// declares its own target slot and acts per player. Unioning it would both
    /// drop the target slot and misapply the predicate.
    #[test]
    fn compound_subject_declines_targeting_and_distributive_conjuncts() {
        for subject in [
            "you and target opponent each",
            "you and target creature's controller",
            "you and each opponent who voted for a choice you voted for may",
        ] {
            let mut ctx = ParseContext::default();
            assert!(
                parse_subject_application(subject, &mut ctx).is_none(),
                "{subject:?} must fail closed, not widen into a union"
            );
        }
    }

    /// Issue #6965 — the headline regression. A subject the grammar cannot bind
    /// must produce an honest `Effect::Unimplemented`, NEVER a filter that
    /// matches every permanent.
    ///
    /// Fixture is the second sentence of By Elspeth's Command mode 2, parsed
    /// without the preceding "Choose a Soldier card in your hand." that binds "it"
    /// on the card, so here it has no antecedent. `"It perpetually"` is the real
    /// stranded-adverb shape: `find_predicate_start` splits at the verb
    /// `gets`, leaving the Alchemy permanence marker on the subject side, which
    /// no subject arm binds. Before the fix this clause emitted a static with
    /// `affected: TargetFilter::Any` — the grant landed on every permanent.
    #[test]
    fn unbindable_subject_fails_closed_instead_of_going_board_wide() {
        const CLAUSE: &str = "It perpetually gets +1/+1 and gains vigilance";

        let mut ctx = ParseContext::default();
        // Reach-guard: prove the subject really is unbindable, so the assertion
        // below exercises the fail-closed path and not some other arm.
        assert!(
            parse_subject_application("It perpetually", &mut ctx).is_none(),
            "\"It perpetually\" must be an unbindable subject"
        );

        let effect = super::super::parse_effect(CLAUSE);
        let Effect::Unimplemented { name, description } = &effect else {
            // The pre-fix output was a `GenericEffect` whose static carried
            // `affected: TargetFilter::Any` — a board-wide P/T + keyword grant.
            panic!("an unbindable subject must lower to a gap, got {effect:?}");
        };
        assert_eq!(name, UNBOUND_SUBJECT_GAP);
        assert_eq!(
            description.as_deref(),
            Some(CLAUSE),
            "the gap must quote the WHOLE printed clause, subject included"
        );
    }

    /// CR 608.2k: a postnominal "blocking it" binds the source only when no
    /// nearer pinned antecedent outranks it, whichever rung supplies `SelfRef`.
    #[test]
    fn each_creature_blocking_it_binds_source_through_pronoun_precedence() {
        let blocking_source = TargetFilter::Typed(
            TypedFilter::creature().properties(vec![FilterProp::BlockingSource]),
        );
        for mut ctx in [
            ParseContext {
                subject: Some(TargetFilter::SelfRef),
                ..Default::default()
            },
            ParseContext {
                object_pronoun_ref: Some(TargetFilter::SelfRef),
                ..Default::default()
            },
        ] {
            let application = parse_subject_application("each creature blocking it", &mut ctx)
                .expect("the source's blockers are expressible");
            assert_eq!(application.affected, blocking_source);
        }
    }

    /// CR 608.2c + CR 608.2k: "blocking it" with any other antecedent has no
    /// `BlockingSource` reading, so the subject stays unbound instead of
    /// dropping the clause and widening to every creature.
    #[test]
    fn each_creature_blocking_nearer_antecedent_stays_unbound() {
        let mut pinned = ParseContext {
            subject: Some(TargetFilter::SelfRef),
            object_pronoun_ref: Some(TargetFilter::ParentTarget),
            ..Default::default()
        };
        assert!(parse_subject_application("each creature blocking it", &mut pinned).is_none());

        let mut blank = ParseContext::default();
        assert!(parse_subject_application("each creature blocking it", &mut blank).is_none());

        // Reach-guard: the same type phrase binds without the relative clause.
        assert!(parse_subject_application("each creature", &mut blank).is_some());
    }

    /// CR 608.2c: a non-targeted MASS player subject ("each opponent") stated
    /// once at the head of a same-sentence verb list must govern every
    /// subjectless conjugated continuation after it, exactly like the
    /// declared (`CarriedPlayerSubject::Declared`) and phase-scoped
    /// (`Reference { filter: ScopedPlayer, .. }`) cases already covered by
    /// `targeted_player_subject_carries_to_conjugated_predicates` above. This
    /// carry does NOT run through `CarriedPlayerSubject` — "each opponent " is
    /// peeled off the chunk's leading text before subject-application parsing
    /// ever sees it (`clause_shell::peel_player_scope_subject` →
    /// `oracle_effect::lower::strip_each_player_subject`), stamping the
    /// ability-level `AbilityDefinition.player_scope` instead; a separate
    /// `carried_player_scope` re-supplies that scope to each subjectless
    /// continuation. Regression-guards that separate carry so a future edit
    /// can't silently drop the mass scope from the second/third sibling
    /// (leaving them wrongly attributed to the ability's default caster).
    #[test]
    fn plural_player_subject_scope_carries_across_conjugated_continuations() {
        let chain = super::super::parse_effect_chain(
            "Each opponent sacrifices a creature, discards a card, and loses 3 life.",
            AbilityKind::Spell,
        );
        assert_eq!(chain.player_scope, Some(PlayerFilter::Opponent));
        assert!(
            matches!(&*chain.effect, Effect::Sacrifice { .. }),
            "expected Sacrifice root, got {:?}",
            chain.effect
        );

        let discard = chain.sub_ability.as_ref().expect("expected discard link");
        assert!(
            matches!(&*discard.effect, Effect::Discard { .. }),
            "expected Discard link, got {:?}",
            discard.effect
        );
        assert_eq!(
            discard.player_scope,
            Some(PlayerFilter::Opponent),
            "the discard sibling must inherit the SAME each-opponent scope, not the default caster"
        );

        let lose_life = discard
            .sub_ability
            .as_ref()
            .expect("expected lose-life link");
        assert!(
            matches!(&*lose_life.effect, Effect::LoseLife { .. }),
            "expected LoseLife link, got {:?}",
            lose_life.effect
        );
        assert_eq!(
            lose_life.player_scope,
            Some(PlayerFilter::Opponent),
            "the lose-life sibling must inherit the SAME each-opponent scope, not the default caster"
        );
    }

    /// Sibling of the "and"-joined regression above, covering the `then`
    /// clause-boundary path through the SAME `carried_player_scope`
    /// mechanism (a different boundary than a comma/"and" sibling split).
    #[test]
    fn plural_player_subject_scope_carries_across_then_continuation() {
        let chain = super::super::parse_effect_chain(
            "Each player discards a card, then draws a card.",
            AbilityKind::Spell,
        );
        assert_eq!(chain.player_scope, Some(PlayerFilter::All));
        assert!(matches!(&*chain.effect, Effect::Discard { .. }));

        let draw = chain.sub_ability.as_ref().expect("expected draw link");
        assert!(matches!(&*draw.effect, Effect::Draw { .. }));
        assert_eq!(
            draw.player_scope,
            Some(PlayerFilter::All),
            "the draw sibling must inherit the SAME each-player scope across the `then` boundary"
        );
    }

    /// CR 611.2a: `try_parse_become_choice`'s window precedence on the apply
    /// half. A window `build_become_clause` stripped from its own predicate wins
    /// over the context channel; the context channel
    /// (`ParseContext::stated_clause_duration`) fills in when the predicate
    /// carries none; with neither, the definition keeps `None` and the embedded
    /// duration keeps the `Permanent` default.
    #[test]
    fn become_choice_window_precedence() {
        let rows = [
            (
                "become the color of your choice until end of turn",
                Some(Duration::UntilEndOfCombat),
                Some(Duration::UntilEndOfTurn),
                Some(Duration::UntilEndOfTurn),
            ),
            (
                "become the color of your choice",
                Some(Duration::UntilEndOfCombat),
                Some(Duration::UntilEndOfCombat),
                Some(Duration::UntilEndOfCombat),
            ),
            (
                "become the color of your choice",
                None,
                None,
                Some(Duration::Permanent),
            ),
        ];
        for (predicate, context_window, expected_def, expected_embedded) in rows {
            let application = SubjectApplication {
                affected: TargetFilter::SelfRef,
                target: None,
                multi_target: None,
                inherits_parent: false,
                is_optional: false,
                player_anaphor: None,
            };
            let mut ctx = ParseContext {
                stated_clause_duration: context_window,
                ..Default::default()
            };
            let clause = build_become_clause(application, predicate, &mut ctx)
                .unwrap_or_else(|| panic!("{predicate:?} must parse"));
            assert!(
                matches!(
                    clause.effect,
                    Effect::Choose {
                        choice_type: ChoiceType::Color { .. },
                        ..
                    }
                ),
                "reach guard: {predicate:?} must head on Choose {{ Color }}, got {:?}",
                clause.effect
            );
            let apply = clause
                .sub_ability
                .as_ref()
                .expect("choice must chain an apply sub-ability");
            let Effect::GenericEffect { duration, .. } = &*apply.effect else {
                panic!("expected GenericEffect apply half, got {:?}", apply.effect);
            };
            assert_eq!(
                apply.duration, expected_def,
                "{predicate:?}: apply-half definition window"
            );
            assert_eq!(
                *duration, expected_embedded,
                "{predicate:?}: apply-half embedded window"
            );
            // `with_clause_chain_duration` writes the head carrier with the same
            // window; with no window the head keeps the `Permanent` sentinel.
            assert_eq!(
                clause.duration, expected_embedded,
                "{predicate:?}: Choose head window"
            );
        }
    }

    /// Every node of `def`'s chain (`sub_ability` and `else_ability`), in walk order.
    fn chain_nodes(def: &AbilityDefinition) -> Vec<&AbilityDefinition> {
        let mut out = Vec::new();
        let mut stack = vec![def];
        while let Some(node) = stack.pop() {
            out.push(node);
            stack.extend(node.else_ability.as_deref());
            stack.extend(node.sub_ability.as_deref());
        }
        out
    }

    /// The modifications `build_additive_type_continuous_clause` gives `predicate` on a
    /// `ParentTarget` subject, or `None` when it declines the predicate.
    fn additive_type_modifications(predicate: &str) -> Option<Vec<ContinuousModification>> {
        let application = SubjectApplication {
            affected: TargetFilter::ParentTarget,
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        };
        let clause = build_additive_type_continuous_clause(&application, predicate)?;
        let Effect::GenericEffect {
            static_abilities, ..
        } = clause.effect
        else {
            panic!("expected a continuous effect for {predicate:?}");
        };
        let [definition] = static_abilities.as_slice() else {
            panic!("expected one static for {predicate:?}: {static_abilities:?}");
        };
        Some(definition.modifications.clone())
    }

    fn add_subtype(subtype: &str) -> ContinuousModification {
        ContinuousModification::AddSubtype {
            subtype: subtype.to_string(),
        }
    }

    /// CR 205.1b + CR 613.1d + CR 613.1f: a predicate led by another verb than the copula of its
    /// additive type grant keeps every conjunct, once each. The printed rows other than Valkyrie's
    /// Call are the predicates of static abilities, used here as grammar inputs.
    #[test]
    fn additive_type_clause_reads_every_verb_led_conjunct_once() {
        for (predicate, expected) in [
            // Valkyrie's Call.
            (
                "has flying and is an Angel in addition to its other types",
                vec![
                    add_subtype("Angel"),
                    ContinuousModification::AddKeyword {
                        keyword: Keyword::Flying,
                    },
                ],
            ),
            // Kudo, King Among Bears.
            (
                "have base power and toughness 2/2 and are Bears in addition to their other types",
                vec![
                    ContinuousModification::SetPower { value: 2 },
                    ContinuousModification::SetToughness { value: 2 },
                    add_subtype("Bear"),
                ],
            ),
            // Sigarda's Summons.
            (
                "have base power and toughness 4/4, have flying, and are Angels in addition to their other types",
                vec![
                    ContinuousModification::SetPower { value: 4 },
                    ContinuousModification::SetToughness { value: 4 },
                    add_subtype("Angel"),
                    ContinuousModification::AddKeyword {
                        keyword: Keyword::Flying,
                    },
                ],
            ),
            // Dragoon's Lance.
            (
                "gets +1/+0 and is a Knight in addition to its other types",
                vec![
                    ContinuousModification::AddPower { value: 1 },
                    ContinuousModification::AddToughness { value: 0 },
                    add_subtype("Knight"),
                ],
            ),
            // Synthetic: no printed card has a "gains … and is/are … in addition to …" predicate
            // (MTGJSON 5.3.0+20261229). The nearest is Valkyrie's Call, "It has flying and is an
            // Angel in addition to its other types."
            (
                "gains haste and is a Zombie in addition to its other types",
                vec![
                    add_subtype("Zombie"),
                    ContinuousModification::AddKeyword {
                        keyword: Keyword::Haste,
                    },
                ],
            ),
        ] {
            assert_eq!(
                additive_type_modifications(predicate),
                Some(expected),
                "{predicate:?}"
            );
        }
    }

    /// CR 205.1b + CR 707.9: a predicate that starts at its copula keeps the additive-type reader's
    /// types-then-tail order, and a copy's `, except` body is still left to the copy parser.
    #[test]
    fn additive_type_clause_keeps_copula_led_reading() {
        // Aurification.
        assert_eq!(
            additive_type_modifications(
                "is a Wall in addition to its other creature types and has defender"
            ),
            Some(vec![
                add_subtype("Wall"),
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Defender,
                },
            ])
        );
        // Rise from the Grave.
        assert_eq!(
            additive_type_modifications(
                "is a black Zombie in addition to its other colors and types"
            ),
            Some(vec![
                ContinuousModification::AddColor {
                    color: crate::types::mana::ManaColor::Black,
                },
                add_subtype("Zombie"),
            ])
        );
        // Sarkhan, Soul Aflame.
        assert_eq!(
            additive_type_modifications(
                "become a copy of it until end of turn, except its name is ~ and it's legendary in addition to its other types"
            ),
            None
        );
    }

    /// CR 611.2a + CR 611.2e + CR 613.1d + CR 613.1f: Valkyrie's Call's "It has flying and is an
    /// Angel in addition to its other types." grants both characteristics to the returned card, with
    /// the entry and with no stated end. Runtime coverage lives in
    /// `xu_ifit_with_entry_ability_removal.rs`.
    #[test]
    fn valkyries_call_rider_grants_flying_and_angel() {
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Whenever a nontoken, non-Angel creature you control dies, return that card to the battlefield under its owner's control with a +1/+1 counter on it. It has flying and is an Angel in addition to its other types.",
            "Valkyrie's Call",
            &[],
            &["Enchantment".to_string()],
            &[],
        );
        let [trigger] = parsed.triggers.as_slice() else {
            panic!("expected one trigger: {:#?}", parsed.triggers);
        };
        let chain = chain_nodes(trigger.execute.as_deref().expect("the trigger has a chain"));
        assert!(
            chain
                .iter()
                .all(|node| !matches!(&*node.effect, Effect::Unimplemented { .. })),
            "{chain:#?}"
        );
        let [entry, rider] = chain.as_slice() else {
            panic!("expected the return and its rider: {chain:#?}");
        };

        let Effect::ChangeZone {
            enter_with_counters,
            ..
        } = &*entry.effect
        else {
            panic!("expected the return: {entry:#?}");
        };
        assert_eq!(
            *enter_with_counters,
            vec![(
                crate::types::counter::CounterType::Plus1Plus1,
                QuantityExpr::Fixed { value: 1 }
            )]
        );

        let Effect::GenericEffect {
            static_abilities,
            duration,
            ..
        } = &*rider.effect
        else {
            panic!("expected the rider: {rider:#?}");
        };
        let [definition] = static_abilities.as_slice() else {
            panic!("expected one static: {static_abilities:#?}");
        };
        assert_eq!(
            definition.modifications,
            vec![
                add_subtype("Angel"),
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Flying,
                },
            ]
        );
        assert_eq!(definition.affected, Some(TargetFilter::TriggeringSource));
        assert_eq!(*duration, Some(Duration::Permanent));
        assert_eq!(rider.entry_onset, ContinuousEffectOnset::WithEntry);
    }

    /// The `affected` of every `CantUntap` static granted anywhere in `text`'s
    /// parse as an Instant.
    fn cant_untap_affected(text: &str) -> Vec<Option<TargetFilter>> {
        let parsed = crate::parser::oracle::parse_oracle_text(
            text,
            "Test Card",
            &[],
            &["Instant".to_string()],
            &[],
        );
        parsed
            .abilities
            .iter()
            .flat_map(chain_nodes)
            .filter_map(|node| match &*node.effect {
                Effect::GenericEffect {
                    static_abilities, ..
                } => Some(static_abilities),
                _ => None,
            })
            .flatten()
            .filter(|def| def.mode == StaticMode::CantUntap)
            .map(|def| def.affected.clone())
            .collect()
    }

    /// CR 608.2c + CR 502.3: a bare "it" that is the affected object of the
    /// instruction right after a mass tap names each object that tap selected
    /// (`ParentTarget`, published by the runtime to the grant). A nearer clause
    /// keeps "it" off the selection, and a non-affected-object reader (a damage
    /// source) keeps its own binding. Synthetic texts: no printed card has these
    /// shapes; Triton Tactics' delayed payload is the nearest printed card.
    #[test]
    fn bare_it_after_mass_tap_names_the_selected_population() {
        // (a) the adjacent restriction names the population.
        let text = "Tap each creature your opponents control and it doesn't untap during its controller's next untap step.";
        let parsed = crate::parser::oracle::parse_oracle_text(
            text,
            "Test Card",
            &[],
            &["Instant".to_string()],
            &[],
        );
        let head = parsed.abilities.first().expect("one ability");
        assert!(
            matches!(
                &*head.effect,
                Effect::SetTapState {
                    scope: EffectScope::All,
                    ..
                }
            ),
            "reach guard: the head is the mass tap; {:?}",
            parsed.abilities
        );
        assert_eq!(
            cant_untap_affected(text),
            vec![Some(TargetFilter::ParentTarget)],
            "(a) \"it\" names each creature the mass tap selected"
        );

        // (b) a nearer clause is the nearer antecedent: "it" keeps its BASE binding.
        assert_eq!(
            cant_untap_affected(
                "Tap each creature your opponents control. Draw a card. It doesn't untap during its controller's next untap step."
            ),
            vec![Some(TargetFilter::SelfRef)],
            "(b) a non-adjacent \"it\" is not the mass selection"
        );

        // (d) a damage source is not an affected object: the rung does not reach it.
        let damage = crate::parser::oracle::parse_oracle_text(
            "Tap each creature your opponents control. It deals 1 damage to each opponent.",
            "Test Card",
            &[],
            &["Instant".to_string()],
            &[],
        );
        let head = damage.abilities.first().expect("one ability");
        assert!(
            matches!(
                &*head.effect,
                Effect::SetTapState {
                    scope: EffectScope::All,
                    ..
                }
            ),
            "reach guard: the head is the mass tap; {:?}",
            damage.abilities
        );
        let rider = head
            .sub_ability
            .as_deref()
            .expect("reach guard: the damage instruction follows the mass tap");
        // `DamageEachPlayer` has no source or recipient slot that could name the
        // mass selection: the resolver deals the damage from `ability.source_id`.
        // The exact effect is therefore the damage source keeping its own binding,
        // and it fails if the rider is `Unimplemented` or any other effect.
        assert_eq!(
            *rider.effect,
            Effect::DamageEachPlayer {
                amount: QuantityExpr::Fixed { value: 1 },
                player_filter: PlayerFilter::Opponent,
                damage_source: None,
            },
            "(d) \"It deals 1 damage to each opponent\" parses as the spell's own damage"
        );
    }

    // --- Two-subject compound predicates ---

    fn creature_filter(
        controller: Option<ControllerRef>,
        properties: Vec<FilterProp>,
    ) -> TargetFilter {
        TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller,
            properties,
        })
    }

    fn untargeted(affected: TargetFilter) -> SubjectApplication {
        SubjectApplication {
            affected,
            target: None,
            multi_target: None,
            inherits_parent: false,
            is_optional: false,
            player_anaphor: None,
        }
    }

    fn pump(power: i32, toughness: i32, target: TargetFilter) -> Effect {
        Effect::Pump {
            power: PtValue::Fixed(power),
            toughness: PtValue::Fixed(toughness),
            target,
        }
    }

    fn pump_all(power: i32, toughness: i32, target: TargetFilter) -> Effect {
        Effect::PumpAll {
            power: PtValue::Fixed(power),
            toughness: PtValue::Fixed(toughness),
            target,
        }
    }

    /// An untargeted until-end-of-turn grant of `modifications` to `affected`.
    fn grant(
        affected: TargetFilter,
        modifications: Vec<ContinuousModification>,
        description: &str,
    ) -> Effect {
        Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::continuous()
                .affected(affected)
                .modifications(modifications)
                .description(description.to_string())],
            duration: Some(Duration::UntilEndOfTurn),
            target: None,
            end_cost: None,
        }
    }

    fn add_keyword(keyword: Keyword) -> ContinuousModification {
        ContinuousModification::AddKeyword { keyword }
    }

    /// Parse a printed face and return its one trigger body, or its last activated or spell
    /// ability when it has no trigger.
    fn printed_body(
        name: &str,
        types: &[&str],
        subtypes: &[&str],
        oracle: &str,
    ) -> AbilityDefinition {
        let owned = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let parsed = crate::parser::oracle::parse_oracle_text(
            oracle,
            name,
            &[],
            &owned(types),
            &owned(subtypes),
        );
        match parsed.triggers.as_slice() {
            [] => parsed
                .abilities
                .last()
                .cloned()
                .unwrap_or_else(|| panic!("{name}: no ability")),
            [trigger] => trigger
                .execute
                .as_deref()
                .cloned()
                .unwrap_or_else(|| panic!("{name}: no trigger body")),
            triggers => panic!("{name}: {} triggers", triggers.len()),
        }
    }

    /// The effect and duration of `def` and of each `sub_ability` below it.
    fn chain(def: &AbilityDefinition) -> Vec<(&Effect, Option<&Duration>)> {
        std::iter::successors(Some(def), |node| node.sub_ability.as_deref())
            .map(|node| (node.effect.as_ref(), node.duration.as_ref()))
            .collect()
    }

    /// The head and tail nodes of a two-subject compound, with the tail's chain position
    /// checked: it is the last node, and a continuation of the head (CR 608.2c).
    fn assert_two_subjects(
        name: &str,
        head: &AbilityDefinition,
        head_effect: Effect,
        tail_effect: Effect,
    ) {
        let eot = Some(&Duration::UntilEndOfTurn);
        assert_eq!(
            chain(head),
            vec![(&head_effect, eot), (&tail_effect, eot)],
            "{name}"
        );
        assert_eq!(
            head.sub_ability.as_deref().map(|tail| tail.sub_link),
            Some(crate::types::ability::SubAbilityLink::ContinuationStep),
            "{name}"
        );
    }

    /// CR 608.2c + CR 611.2a: each printed predicate lands on its own subject, and the one
    /// printed duration on both. Runtime rows: `tests/integration/two_subject_compound_effects.rs`.
    #[test]
    fn compound_predicate_with_a_second_subject_splits_on_printed_cards() {
        use crate::types::mana::ManaColor;

        let yours = || creature_filter(Some(ControllerRef::You), vec![]);

        let moku = printed_body(
            "Moku, Meandering Drummer",
            &["Creature"],
            &["Human", "Bard", "Ally"],
            "Whenever you cast a noncreature spell, you may pay {1}. If you do, Moku gets +2/+1 and creatures you control gain haste until end of turn.",
        );
        assert!(
            matches!(&*moku.effect, Effect::PayCost { .. }),
            "{:?}",
            moku.effect
        );
        assert_two_subjects(
            "Moku",
            moku.sub_ability.as_deref().expect("the \"If you do\" node"),
            pump(2, 1, TargetFilter::SelfRef),
            grant(yours(), vec![add_keyword(Keyword::Haste)], "gain haste"),
        );

        assert_two_subjects(
            "Wargling",
            &printed_body(
                "Wargling",
                &["Creature"],
                &["Wolf"],
                "Ferocious — Whenever this creature attacks while you control a creature with power 4 or greater, until end of turn, this creature gets +1/+0 and creatures you control gain trample.",
            ),
            pump(1, 0, TargetFilter::SelfRef),
            grant(yours(), vec![add_keyword(Keyword::Trample)], "gain trample"),
        );

        // "Other" excludes the target, not the spell (CR 608.2c).
        assert_two_subjects(
            "Sigil Blessing",
            &printed_body(
                "Sigil Blessing",
                &["Instant"],
                &[],
                "Until end of turn, target creature you control gets +3/+3 and other creatures you control get +1/+1.",
            ),
            pump(3, 3, yours()),
            pump_all(
                1,
                1,
                creature_filter(
                    Some(ControllerRef::You),
                    vec![FilterProp::DistinctFrom {
                        reference: Box::new(TargetFilter::ParentTarget),
                    }],
                ),
            ),
        );

        assert_two_subjects(
            "Zealous Persecution",
            &printed_body(
                "Zealous Persecution",
                &["Instant"],
                &[],
                "Until end of turn, creatures you control get +1/+1 and creatures your opponents control get -1/-1.",
            ),
            pump_all(1, 1, yours()),
            pump_all(
                -1,
                -1,
                creature_filter(Some(ControllerRef::Opponent), vec![]),
            ),
        );

        let attacking = |color| {
            creature_filter(
                None,
                vec![
                    FilterProp::Attacking {
                        defender: None,
                        scope: crate::types::ability::AttackDefenderMatch::DefendingSide,
                    },
                    FilterProp::HasColor { color },
                ],
            )
        };
        assert_two_subjects(
            "Agrus Kos",
            &printed_body(
                "Agrus Kos, Wojek Veteran",
                &["Creature"],
                &["Human", "Soldier"],
                "Whenever Agrus Kos attacks, attacking red creatures get +2/+0 and attacking white creatures get +0/+2 until end of turn.",
            ),
            pump_all(2, 0, attacking(ManaColor::Red)),
            pump_all(0, 2, attacking(ManaColor::White)),
        );

        assert_two_subjects(
            "Optimus Prime",
            &printed_body(
                "Optimus Prime, Inspiring Leader",
                &["Artifact", "Creature"],
                &["Autobot"],
                "{1}: Turn target permanent you control to its other face.\n{1}: Until end of turn, Optimus Prime, Inspiring Leader becomes a Construct with base power and toughness 6/6 and creatures you control gain trample.",
            ),
            grant(
                TargetFilter::SelfRef,
                vec![
                    ContinuousModification::SetPower { value: 6 },
                    ContinuousModification::SetToughness { value: 6 },
                    ContinuousModification::AddType {
                        core_type: CoreType::Creature,
                    },
                    ContinuousModification::RemoveAllSubtypes {
                        set: SubtypeSet::Creature,
                    },
                    ContinuousModification::AddSubtype {
                        subtype: "Construct".to_string(),
                    },
                ],
                "become a Construct with base power and toughness 6/6",
            ),
            grant(yours(), vec![add_keyword(Keyword::Trample)], "gain trample"),
        );
    }

    /// CR 707.9a + CR 608.2c: compounds whose second conjunct is a copy effect's "except" body,
    /// a back-reference, a shared subject, or a clause the earlier splits already own keep one
    /// reading each. The positive control is
    /// `compound_predicate_with_a_second_subject_splits_on_printed_cards`.
    ///
    /// These rows pin the final reading, not one guard: the "except" cards continue with
    /// "has", which the tail-verb check declines on its own.
    #[test]
    fn compound_predicate_without_a_new_plain_subject_is_not_resplit() {
        let copy_modifications = |name: &str, def: &AbilityDefinition| {
            assert!(def.sub_ability.is_none(), "{name}: {def:?}");
            let Effect::BecomeCopy {
                additional_modifications,
                ..
            } = &*def.effect
            else {
                panic!("{name}: expected BecomeCopy, got {:?}", def.effect);
            };
            additional_modifications.clone()
        };

        let lazav = printed_body(
            "Lazav, Dimir Mastermind",
            &["Creature"],
            &["Shapeshifter"],
            "Hexproof\nWhenever a creature card is put into an opponent's graveyard from anywhere, you may have Lazav become a copy of that card, except its name is Lazav, Dimir Mastermind, it's legendary in addition to its other types, and it has hexproof and this ability.",
        );
        assert_eq!(
            copy_modifications("Lazav", &lazav),
            vec![
                ContinuousModification::SetName {
                    name: "Lazav, Dimir Mastermind".to_string(),
                },
                ContinuousModification::AddSupertype {
                    supertype: Supertype::Legendary,
                },
                add_keyword(Keyword::Hexproof),
                ContinuousModification::RetainPrintedTriggerFromSource {
                    source_trigger_index: 0,
                },
            ]
        );

        let absorbing_man = printed_body(
            "Absorbing Man",
            &["Creature"],
            &["Human", "Villain"],
            "Vigilance\nAt the beginning of your first main phase, until your next turn, Absorbing Man becomes a copy of up to one target artifact, non-Aura enchantment, or land, except his name is Absorbing Man, he's a legendary 4/4 Human Villain creature in addition to his other types, and he has vigilance.",
        );
        assert_eq!(
            copy_modifications("Absorbing Man", &absorbing_man),
            vec![
                ContinuousModification::SetName {
                    name: "Absorbing Man".to_string(),
                },
                ContinuousModification::SetPower { value: 4 },
                ContinuousModification::SetToughness { value: 4 },
                ContinuousModification::AddSupertype {
                    supertype: Supertype::Legendary,
                },
                ContinuousModification::AddSubtype {
                    subtype: "Human".to_string(),
                },
                ContinuousModification::AddSubtype {
                    subtype: "Villain".to_string(),
                },
                ContinuousModification::AddType {
                    core_type: CoreType::Creature,
                },
                add_keyword(Keyword::Vigilance),
            ]
        );

        let loose = crate::parser::oracle::parse_oracle_text(
            "Enchant land\nWhen this Aura enters, draw a card, then draft a card from Loose in the Park's spellbook and exile it.\n{3}: Until end of turn, enchanted land becomes a copy of the exiled card, except it's a land in addition to its other types and it has haste.",
            "Loose in the Park",
            &[],
            &["Enchantment".to_string()],
            &["Aura".to_string()],
        );
        let [loose] = loose.abilities.as_slice() else {
            panic!("Loose in the Park: {:?}", loose.abilities);
        };
        assert_eq!(
            copy_modifications("Loose in the Park", loose),
            vec![
                ContinuousModification::AddType {
                    core_type: CoreType::Land,
                },
                add_keyword(Keyword::Haste),
            ]
        );

        // "it gains crew 2" names the permanent that became a Vehicle.
        let rex = printed_body(
            "Captain Rex Nebula",
            &["Creature"],
            &["Human", "Pilot", "Employee"],
            "At the beginning of combat on your turn, choose target nonland permanent you control. Until end of turn, it becomes a Vehicle artifact with base power and toughness each equal to its mana value, and it gains crew 2 and \"Crash Land — Whenever this Vehicle deals damage, roll a six-sided die. If the result is equal to this Vehicle's mana value, sacrifice this Vehicle, then it deals that much damage to any target.\"",
        );
        assert!(
            matches!(&*rex.effect, Effect::TargetOnly { .. }),
            "{:?}",
            rex.effect
        );
        let vehicle = rex.sub_ability.as_deref().expect("the becomes sentence");
        assert!(vehicle.sub_ability.is_none(), "{vehicle:?}");
        let Effect::GenericEffect {
            static_abilities,
            target: Some(TargetFilter::ParentTarget),
            ..
        } = &*vehicle.effect
        else {
            panic!("expected one grant on the target, got {:?}", vehicle.effect);
        };
        let [definition] = static_abilities.as_slice() else {
            panic!("expected one static, got {static_abilities:?}");
        };
        assert_eq!(definition.affected, Some(TargetFilter::ParentTarget));
        assert!(
            matches!(
                definition.modifications.as_slice(),
                [
                    ContinuousModification::SetCardTypes { .. },
                    ContinuousModification::RemoveAllSubtypes { .. },
                    ContinuousModification::AddSubtype { subtype },
                    ContinuousModification::GrantAbility { .. },
                    ContinuousModification::AddKeyword {
                        keyword: Keyword::Crew { power: 2, .. },
                    },
                ] if subtype == "Vehicle"
            ),
            "{:?}",
            definition.modifications
        );

        // One subject, two predicates: still one grant.
        let overrun = printed_body(
            "Overrun",
            &["Sorcery"],
            &[],
            "Creatures you control get +3/+3 and gain trample until end of turn. (Each of those creatures can deal excess combat damage to the player or planeswalker it's attacking.)",
        );
        let eot = Some(&Duration::UntilEndOfTurn);
        assert_eq!(
            chain(&overrun),
            vec![(
                &grant(
                    creature_filter(Some(ControllerRef::You), vec![]),
                    vec![
                        ContinuousModification::AddPower { value: 3 },
                        ContinuousModification::AddToughness { value: 3 },
                        add_keyword(Keyword::Trample),
                    ],
                    "get +3/+3 and gain trample",
                ),
                eot
            )]
        );

        // The head prints its own duration: the earlier split owns these.
        let drana = printed_body(
            "Drana, Kalastria Bloodchief",
            &["Creature"],
            &["Vampire", "Shaman"],
            "Flying\n{X}{B}{B}: Target creature gets -0/-X until end of turn and Drana gets +X/+0 until end of turn.",
        );
        assert_eq!(
            chain(&drana),
            vec![
                (
                    &Effect::Pump {
                        power: PtValue::Fixed(0),
                        toughness: PtValue::Variable("-X".to_string()),
                        target: creature_filter(None, vec![]),
                    },
                    eot
                ),
                (
                    &Effect::Pump {
                        power: PtValue::Variable("X".to_string()),
                        toughness: PtValue::Fixed(0),
                        target: TargetFilter::SelfRef,
                    },
                    eot
                ),
            ]
        );
        let overseer = printed_body(
            "Stronghold Overseer",
            &["Creature"],
            &["Demon"],
            "Flying\nShadow (This creature can block or be blocked by only creatures with shadow.)\n{B}{B}: Creatures with shadow get +1/+0 until end of turn and creatures without shadow get -1/-0 until end of turn.",
        );
        assert_eq!(
            chain(&overseer),
            vec![
                (
                    &pump_all(
                        1,
                        0,
                        creature_filter(
                            None,
                            vec![FilterProp::WithKeyword {
                                value: Keyword::Shadow,
                            }],
                        ),
                    ),
                    eot
                ),
                (
                    &pump_all(
                        -1,
                        0,
                        creature_filter(
                            None,
                            vec![FilterProp::WithoutKeyword {
                                value: Keyword::Shadow,
                            }],
                        ),
                    ),
                    None
                ),
            ]
        );
        let vanguard = printed_body(
            "Leonin Vanguard",
            &["Creature"],
            &["Cat", "Soldier"],
            "At the beginning of combat on your turn, if you control three or more creatures, this creature gets +1/+1 until end of turn and you gain 1 life.",
        );
        assert_eq!(
            chain(&vanguard),
            vec![
                (&pump(1, 1, TargetFilter::SelfRef), eot),
                (
                    &Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                        player: TargetFilter::Controller,
                    },
                    None
                ),
            ]
        );
    }

    /// The reader's decision alone, on predicate fragments: no accepted shape is lowered here.
    /// Each declined fragment's label names the respect it tests; some are declined by more than
    /// one guard, so a row pins the outcome and not necessarily that guard. Apart from Zealous
    /// Persecution's predicate, the fragments are not printed text. The two tests above read
    /// printed cards.
    /// Nearest printed cards: Moku, Meandering Drummer (untargeted second subject), Optimus Prime,
    /// Inspiring Leader ("becomes" head), Drana, Kalastria Bloodchief (`~` tail, head duration),
    /// Captain Rex Nebula (pronoun), Leonin Vanguard (player subject), Rookie Mistake (targeted
    /// tail), Absorbing Man ("except" body), Monoist Circuit-Feeder (shared "where X"),
    /// Angelic Field Marshal ("have" tail, printed only as a static ability, so a one-shot "have"
    /// tail keeps its single-subject reading). No printed card was found for the damage-head or
    /// quoted-ability fragments.
    #[test]
    fn split_new_subject_conjunct_decisions() {
        let ctx = ParseContext::default();
        let yours = || creature_filter(Some(ControllerRef::You), vec![]);
        let split = |head: &str, affected: TargetFilter, tail: &str, duration: Option<Duration>| {
            Some(NewSubjectSplit {
                head: head.to_string(),
                tail_application: untargeted(affected),
                tail_predicate: tail.to_string(),
                tail_duration: duration,
            })
        };

        for (predicate, expected) in [
            (
                "get +1/+1 and creatures your opponents control get -1/-1",
                split(
                    "get +1/+1",
                    creature_filter(Some(ControllerRef::Opponent), vec![]),
                    "get -1/-1",
                    None,
                ),
            ),
            (
                "get +2/+2 and ~ gets +1/+0",
                split("get +2/+2", TargetFilter::SelfRef, "get +1/+0", None),
            ),
            // The first "and" joins two predicates of one subject; the second names a new one.
            (
                "get +2/+2 and gain trample and creatures you control gain haste",
                split("get +2/+2 and gain trample", yours(), "gain haste", None),
            ),
            (
                "get +1/+1, and creatures you control gain haste until end of turn",
                split(
                    "get +1/+1",
                    yours(),
                    "gain haste",
                    Some(Duration::UntilEndOfTurn),
                ),
            ),
            (
                "become a copy of that creature and creatures you control gain haste",
                split(
                    "become a copy of that creature",
                    yours(),
                    "gain haste",
                    None,
                ),
            ),
            (
                "get +X/+X and creatures you control gain haste",
                split("get +X/+X", yours(), "gain haste", None),
            ),
            (
                "gain \"Whenever this creature attacks, draw a card.\" and creatures you control gain haste",
                split(
                    "gain \"Whenever this creature attacks, draw a card.\"",
                    yours(),
                    "gain haste",
                    None,
                ),
            ),
        ] {
            assert_eq!(
                split_new_subject_conjunct(predicate, &ctx),
                expected,
                "{predicate}"
            );
        }

        for (respect, predicate) in [
            ("pronoun", "get +1/+1 and it gains haste"),
            ("pronoun with adverb", "get +1/+1 and it also gains haste"),
            ("pronoun", "get +1/+1 and they gain haste"),
            ("pronoun", "get +1/+1 and he gets +1/+0"),
            ("pronoun", "get +1/+1 and she gets +1/+0"),
            ("demonstrative", "get +1/+1 and that creature gains haste"),
            ("demonstrative", "get +1/+1 and those creatures gain haste"),
            ("player subject", "get +1/+1 and you gain 1 life"),
            (
                "targeted tail",
                "get +1/+1 and another target creature gets -2/-0",
            ),
            ("tail verb", "get +1/+1 and creatures you control have haste"),
            (
                "except body",
                "become a copy of that creature, except it's 4/4 and creatures you control gain haste",
            ),
            (
                "head duration",
                "get +1/+1 until end of turn and creatures you control gain haste",
            ),
            (
                "head predicate",
                "deal 2 damage to that creature and creatures you control gain haste",
            ),
            (
                "shared binding",
                "get +X/+X and creatures you control gain haste, where X is the number of creatures you control",
            ),
            (
                "quoted ability",
                "get +1/+1 and gain \"Whenever this creature attacks, it gets +1/+1 and creatures you control gain haste.\"",
            ),
        ] {
            assert_eq!(
                split_new_subject_conjunct(predicate, &ctx),
                None,
                "{respect}: {predicate}"
            );
        }
    }
}

/// CR 611.2e: the onset each clause parser stamps from the verb form it recognized. The
/// runtime consumer (the entry-observation deferral) is exercised by
/// `tests/integration/etb_rider_onset.rs`; these rows pin the parse-time stamp per site.
#[cfg(test)]
mod entry_onset_tests {
    use super::*;
    use crate::parser::oracle_effect::parse_effect_chain;
    use crate::types::ability::{AbilityKind, SubAbilityLink};
    use ContinuousEffectOnset::{WhenFollowed, WithEntry};

    /// Every node of the parsed chain (`sub_ability` and `else_ability`), in walk order.
    fn nodes(def: &AbilityDefinition) -> Vec<&AbilityDefinition> {
        let mut out = Vec::new();
        let mut stack = vec![def];
        while let Some(node) = stack.pop() {
            out.push(node);
            stack.extend(node.else_ability.as_deref());
            stack.extend(node.sub_ability.as_deref());
        }
        out
    }

    /// The onsets of the chain's nodes whose effect `kind` selects, in walk order. Asserts the
    /// reach guard: at least one such node exists.
    fn onsets(
        text: &str,
        kind: AbilityKind,
        select: fn(&Effect) -> bool,
    ) -> Vec<ContinuousEffectOnset> {
        let def = parse_effect_chain(text, kind);
        let found: Vec<_> = nodes(&def)
            .into_iter()
            .filter(|node| select(&node.effect))
            .map(|node| node.entry_onset)
            .collect();
        assert!(
            !found.is_empty(),
            "reach guard: no selected node in {text:?}: {def:#?}"
        );
        found
    }

    fn generic_effect(effect: &Effect) -> bool {
        matches!(effect, Effect::GenericEffect { .. })
    }

    fn the_rider(text: &str) -> ContinuousEffectOnset {
        let found = onsets(text, AbilityKind::Spell, generic_effect);
        assert_eq!(found.len(), 1, "one rider node in {text:?}: {found:?}");
        found[0]
    }

    #[test]
    fn predicate_onset_reads_the_is_has_form_of_any_conjunct() {
        for predicate in [
            "is a black zombie in addition to its other colors and types",
            "are zombies in addition to their other types",
            "has base power and toughness 4/4",
            "have \"sacrifice this token: add {c}.\"",
            "has flying, lifelink, and \"when this token enters, it deals 3 damage to any target.\"",
            "isn't legendary",
            "aren't legendary",
            "is no longer snow",
            "doesn't have flying",
            "gets +1/+0 and is a zombie in addition to its other types",
            "gains haste, has base power and toughness 4/4",
            "gains haste, and has base power and toughness 4/4",
            "is a spirit in addition to its other types and gains flying",
            "get +1/+0 and aren't legendary",
        ] {
            assert_eq!(predicate_onset(predicate), WithEntry, "{predicate:?}");
        }
    }

    /// The contracted negations accept the typographic apostrophe (U+2019) exactly as they accept
    /// the ASCII one, leading or as a later conjunct, and stay inside the still/goaded guard.
    #[test]
    fn predicate_onset_reads_typographic_apostrophe_negations() {
        for predicate in [
            "isn\u{2019}t legendary",
            "aren\u{2019}t legendary",
            "doesn\u{2019}t have flying",
            "don\u{2019}t have flying",
            "get +1/+0 and aren\u{2019}t legendary",
        ] {
            assert_eq!(predicate_onset(predicate), WithEntry, "{predicate:?}");
        }
        for predicate in [
            "get +1/+0 and aren\u{2019}t goaded",
            "isn\u{2019}t still a land",
        ] {
            assert_eq!(predicate_onset(predicate), WhenFollowed, "{predicate:?}");
        }
    }

    #[test]
    fn predicate_onset_leaves_every_other_form_when_followed() {
        for predicate in [
            "gains haste until your next turn",
            "gets +2/+0 and gains haste until end of turn",
            "becomes a 4/3 insect creature with reach and haste",
            "is still a land",
            "are still lands",
            "is goaded for the rest of the game",
            "gets +2/+2 and is goaded",
            "get +1/+0 and are goaded",
            "get +1/+0 and aren't goaded",
            "gets +x/+0 until end of turn, where x is its power",
            "gets +1/+1 until end of turn for each creature you control that is a zombie",
            "gets +2/+0 and gains \"when this creature dies or is put into exile from the battlefield, return it to its owner's hand.\"",
            "loses all abilities",
            "can't block this turn",
        ] {
            assert_eq!(predicate_onset(predicate), WhenFollowed, "{predicate:?}");
        }
    }

    /// The subject continuous arm stamps the rider node it builds; a "gains"/"gets" rider stays
    /// `WhenFollowed`, and the conjunct arms of the same grammar fire on an "is/has" conjunct.
    #[test]
    fn subject_continuous_arm_stamps_rider_node() {
        const RETURN: &str = "Return target creature card from your graveyard to the battlefield.";
        for (rider, expected) in [
            ("It has base power and toughness 4/4.", WithEntry),
            (
                "It gets +1/+0 and is a Zombie in addition to its other types.",
                WithEntry,
            ),
            ("It gains haste, has base power and toughness 4/4.", WithEntry),
            (
                "It gains haste, and has base power and toughness 4/4.",
                WithEntry,
            ),
            ("It gains haste until your next turn.", WhenFollowed),
            ("It gets +2/+0 and gains haste until end of turn.", WhenFollowed),
            (
                "It gets +2/+0 and gains \"When this creature dies or is put into exile from the battlefield, return it to its owner's hand.\"",
                WhenFollowed,
            ),
        ] {
            assert_eq!(the_rider(&format!("{RETURN} {rider}")), expected, "{rider:?}");
        }
    }

    /// The "where X is its power" / "that is a Zombie" hostiles lower to `Pump`, never a
    /// rider kind; their onset is still the default.
    #[test]
    fn pump_hostiles_stay_when_followed() {
        const RETURN: &str = "Return target creature card from your graveyard to the battlefield.";
        for rider in [
            "It gets +X/+0 until end of turn, where X is its power.",
            "It gets +1/+1 until end of turn for each creature you control that is a Zombie.",
        ] {
            let found = onsets(&format!("{RETURN} {rider}"), AbilityKind::Spell, |e| {
                matches!(e, Effect::Pump { .. })
            });
            assert_eq!(found, vec![WhenFollowed], "{rider:?}");
        }
    }

    /// Admiral Brass's return text: the "has" rider is `WithEntry`, the trailing "gains" rider
    /// `WhenFollowed`.
    #[test]
    fn has_and_gains_riders_in_one_chain() {
        let found = onsets(
            "Return target Pirate creature card from your graveyard to the battlefield with a finality counter on it. It has base power and toughness 4/4. It gains haste until end of turn.",
            AbilityKind::Spell,
            generic_effect,
        );
        assert_eq!(found, vec![WithEntry, WhenFollowed]);
    }

    /// Copula sites: the additive "is … in addition", the contracted "it's/he's", the
    /// type-setting "It's an [type]", and the supertype removal.
    #[test]
    fn copula_sites_stamp_with_entry() {
        for text in [
            "Put target creature card from a graveyard onto the battlefield under your control. That creature is a black Zombie in addition to its other colors and types.",
            "Return target creature card from your graveyard to the battlefield. It's a Spirit in addition to its other types.",
            "Return this card to the battlefield under your control. He's a Spirit in addition to his other types.",
            "Target snow land is no longer snow.",
        ] {
            assert_eq!(the_rider(text), WithEntry, "{text:?}");
        }
        let found = onsets(
            "Return it to the battlefield under its owner's control. It's an enchantment.",
            AbilityKind::Spell,
            |e| matches!(e, Effect::Animate { .. } | Effect::GenericEffect { .. }),
        );
        assert_eq!(found, vec![WithEntry], "type-setting");
    }

    /// The `GenericEffect` nodes of `def`'s chain whose first static definition binds
    /// `affected` and carries a modification `marker` selects.
    fn become_nodes<'a>(
        def: &'a AbilityDefinition,
        affected: &TargetFilter,
        marker: fn(&ContinuousModification) -> bool,
    ) -> Vec<&'a AbilityDefinition> {
        nodes(def)
            .into_iter()
            .filter(|node| match &*node.effect {
                Effect::GenericEffect {
                    static_abilities, ..
                } => static_abilities.first().is_some_and(|definition| {
                    definition.affected.as_ref() == Some(affected)
                        && definition.modifications.iter().any(marker)
                }),
                _ => false,
            })
            .collect()
    }

    /// The contracted-copula arms that lower through `PredicateAst::Become`: the
    /// type-replacement "It's a Treasure artifact with …, and it loses all other card types"
    /// (Vraska, the Silencer) and the non-additive animation "it's a 3/3 Robot artifact
    /// creature with flying" (Brilliance Unleashed). Both are "is" statements.
    #[test]
    fn contracted_copula_become_arms_stamp_with_entry() {
        use crate::parser::oracle::parse_oracle_text;
        use crate::types::card_type::CoreType;
        let strings = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        let vraska = parse_oracle_text(
            "Deathtouch\nWhenever a nontoken creature an opponent controls dies, you may pay {1}. If you do, return that card to the battlefield tapped under your control. It's a Treasure artifact with \"{T}, Sacrifice this artifact: Add one mana of any color,\" and it loses all other card types.",
            "Vraska, the Silencer",
            &strings(&["Deathtouch"]),
            &strings(&["Legendary", "Creature"]),
            &strings(&["Gorgon", "Assassin"]),
        );
        let execute = vraska
            .triggers
            .iter()
            .find_map(|trigger| trigger.execute.as_deref())
            .expect("the dies trigger's execute chain");
        // Reach guard: only the type-replacement arm (`parse_its_a_type_loses_others`)
        // replaces the card types with `[Artifact]` on the returned `TriggeringSource`.
        let found = become_nodes(execute, &TargetFilter::TriggeringSource, |m| {
            matches!(m, ContinuousModification::SetCardTypes { core_types }
                if core_types == &[CoreType::Artifact])
        });
        assert_eq!(found.len(), 1, "type-replacement node: {execute:#?}");
        assert_eq!(found[0].entry_onset, WithEntry, "type replacement");

        let brilliance = parse_oracle_text(
            "Choose one or both —\n• Brilliance Unleashed deals 5 damage to target creature.\n• Choose target artifact card in your graveyard. Return it to the battlefield if it's an artifact creature card. Otherwise, return it to the battlefield and it's a 3/3 Robot artifact creature with flying.",
            "Brilliance Unleashed",
            &[],
            &strings(&["Sorcery"]),
            &[],
        );
        let mode = brilliance.abilities.get(1).expect("the return mode");
        // Reach guard: the animation arm (`build_become_clause`) binds the "it" anaphor to the
        // chosen card (`ParentTarget`) and sets the Robot spec, in the else branch.
        let found = become_nodes(
            mode,
            &TargetFilter::ParentTarget,
            |m| matches!(m, ContinuousModification::AddSubtype { subtype } if subtype == "Robot"),
        );
        assert_eq!(found.len(), 1, "animation node: {mode:#?}");
        assert!(
            become_nodes(found[0], &TargetFilter::ParentTarget, |m| matches!(
                m,
                ContinuousModification::SetPower { value: 3 }
            ))
            .iter()
            .any(|node| std::ptr::eq(*node, found[0])),
            "the 3/3 animation spec: {mode:#?}"
        );
        let otherwise: Vec<_> = nodes(mode)
            .into_iter()
            .filter_map(|node| node.else_ability.as_deref())
            .flat_map(nodes)
            .collect();
        assert!(
            otherwise.iter().any(|node| std::ptr::eq(*node, found[0])),
            "the animation sits in the Otherwise branch: {mode:#?}"
        );
        assert_eq!(found[0].entry_onset, WithEntry, "animation");
    }

    /// CR 611.2e + CR 613.1f: Xu-Ifit's "It's a Skeleton in addition to its other types and has
    /// no abilities" rider removes all abilities of the returned object, with the entry. The
    /// "loses all other abilities" arm (Hellcat) keeps its `WhenFollowed` onset.
    #[test]
    fn xu_ifit_has_no_abilities_rider_removes_all_abilities_with_entry() {
        use crate::parser::oracle::parse_oracle_text;
        use crate::types::zones::Zone;
        let strings = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let remove_all =
            |m: &ContinuousModification| matches!(m, ContinuousModification::RemoveAllAbilities);

        let xu = parse_oracle_text(
            "{T}: Return target creature card from your graveyard to the battlefield. It's a Skeleton in addition to its other types and has no abilities. Activate only as a sorcery.",
            "Xu-Ifit, Osteoharmonist",
            &[],
            &strings(&["Legendary", "Creature"]),
            &strings(&["Human", "Wizard"]),
        );
        let def = xu.abilities.first().expect("the activated ability");
        // Reach guard: the root is the graveyard return, and the Skeleton rider node exists.
        assert!(
            matches!(
                &*def.effect,
                Effect::ChangeZone {
                    origin: Some(Zone::Graveyard),
                    destination: Zone::Battlefield,
                    ..
                }
            ),
            "root effect: {def:#?}"
        );
        let skeleton = become_nodes(
            def,
            &TargetFilter::ParentTarget,
            |m| matches!(m, ContinuousModification::AddSubtype { subtype } if subtype == "Skeleton"),
        );
        assert_eq!(skeleton.len(), 1, "Skeleton rider node: {def:#?}");
        let removal = become_nodes(def, &TargetFilter::ParentTarget, remove_all);
        assert_eq!(removal.len(), 1, "RemoveAllAbilities node: {def:#?}");
        assert!(
            std::ptr::eq(removal[0], skeleton[0]),
            "the Skeleton and the removal share the rider node: {def:#?}"
        );
        assert_eq!(removal[0].entry_onset, WithEntry, "ability removal onset");

        let hellcat = parse_oracle_text(
            "Haste\nWhen Hellcat dies, return her to the battlefield under her owner's control with a +1/+1 counter on her. She loses all abilities and gains haste.",
            "Hellcat, Undying Vigilante",
            &strings(&["Haste"]),
            &strings(&["Legendary", "Creature"]),
            &strings(&["Human", "Hero"]),
        );
        let execute = hellcat
            .triggers
            .first()
            .and_then(|trigger| trigger.execute.as_deref())
            .expect("the dies trigger's execute chain");
        let removal = become_nodes(execute, &TargetFilter::SelfRef, remove_all);
        assert_eq!(removal.len(), 1, "Hellcat removal node: {execute:#?}");
        assert_eq!(removal[0].entry_onset, WhenFollowed, "Hellcat onset");
    }

    /// CR 205.1b: "It's still a land" qualifies the governing "becomes"; neither it nor the
    /// "becomes" applies with the entry.
    #[test]
    fn becomes_and_still_a_land_stay_when_followed() {
        let found = onsets(
            "Search your library for a basic land card, put it onto the battlefield, then shuffle. Until end of turn, that land becomes a 4/3 Insect creature with reach and haste. It's still a land.",
            AbilityKind::Spell,
            generic_effect,
        );
        assert!(
            found.iter().all(|onset| *onset == WhenFollowed),
            "{found:?}"
        );
        let found = onsets(
            "They're still lands.",
            AbilityKind::Activated,
            generic_effect,
        );
        assert_eq!(found, vec![WhenFollowed]);
    }

    /// Return-as-Aura and assimilate both state the "is" form by construction.
    #[test]
    fn return_as_aura_and_assimilate_stamp_with_entry() {
        let found = onsets(
            "Return it to the battlefield. It's an Aura enchantment with enchant creature you control and \"{G}{W}: Enchanted creature gains indestructible until end of turn,\" and it loses all other abilities.",
            AbilityKind::Spell,
            |e| matches!(e, Effect::ReturnAsAura { .. }),
        );
        assert_eq!(found, vec![WithEntry]);
        let found = onsets(
            "Assimilate target creature card from an opponent's graveyard.",
            AbilityKind::Spell,
            generic_effect,
        );
        assert_eq!(found, vec![WithEntry]);
    }

    /// Digital-only perpetual base P/T (no CR; by analogy to CR 611.2e): "has" with the entry,
    /// "become" after it.
    #[test]
    fn perpetual_base_pt_verb_decides_onset() {
        let perpetual = |e: &Effect| matches!(e, Effect::ApplyPerpetual { .. });
        assert_eq!(
            onsets(
                "The duplicate perpetually has base power and toughness 1/1.",
                AbilityKind::Spell,
                perpetual
            ),
            vec![WithEntry]
        );
        assert_eq!(
            onsets(
                "Its base power and toughness perpetually become 2/2.",
                AbilityKind::Spell,
                perpetual
            ),
            vec![WhenFollowed]
        );
    }

    /// CR 701.15b: goaded is a designation, not a characteristic.
    #[test]
    fn goaded_copula_stays_when_followed() {
        use crate::parser::oracle::parse_oracle_text;
        let strings = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        let jon = parse_oracle_text(
            "At the beginning of your end step, target opponent gains control of up to one target creature you control. Put two +1/+1 counters on it and tap it. It's goaded for the rest of the game and it gains \"This creature can't be sacrificed.\" (It attacks each combat if able and attacks a player other than you if able.)\nWhenever a creature you own but don't control attacks, you draw a card.",
            "Jon Irenicus, Shattered One",
            &strings(&["Goad"]),
            &strings(&["Legendary", "Creature"]),
            &strings(&["Elf", "Wizard"]),
        );
        let execute = jon
            .triggers
            .first()
            .and_then(|trigger| trigger.execute.as_deref())
            .expect("the end-step trigger's execute chain");
        // Reach guard: only the goaded copula installs the designation on the creature given
        // away (`ParentTarget`).
        let found = become_nodes(execute, &TargetFilter::ParentTarget, |m| {
            matches!(
                m,
                ContinuousModification::AddStaticMode {
                    mode: StaticMode::Goaded
                }
            )
        });
        assert_eq!(found.len(), 1, "goaded node: {execute:#?}");
        assert_eq!(found[0].entry_onset, WhenFollowed);
    }

    /// CR 608.2c: the damage compound splitter rebuilds the "and" conjunct as a chained
    /// continuation definition from its parsed clause; the rebuild carries that clause's onset.
    /// (The targeted compound splitter copies it the same way, but its conjunct is parsed as an
    /// imperative, which states no "is/has" onset.)
    #[test]
    fn continuation_rebuild_carries_onset() {
        for (text, expected) in [
            (
                "~ deals 2 damage to target creature and it has base power and toughness 1/1.",
                WithEntry,
            ),
            (
                "~ deals 2 damage to target creature and it gains haste until end of turn.",
                WhenFollowed,
            ),
        ] {
            let clause =
                super::super::try_split_damage_compound(text, &mut ParseContext::default())
                    .unwrap_or_else(|| panic!("reach guard: {text:?} is a damage compound"));
            let sub = clause.sub_ability.expect("the rebuilt continuation");
            assert!(
                matches!(*sub.effect, Effect::GenericEffect { .. }),
                "{sub:#?}"
            );
            assert_eq!(sub.entry_onset, expected, "{text:?}");
        }
    }

    /// CR 111.3: Dragonbroods' Relic's "It has …" sentence survives as a sibling node after the
    /// token creation and is stamped `WithEntry`.
    #[test]
    fn token_defining_has_sibling_is_with_entry() {
        let def = parse_effect_chain(
            "Create a 4/4 Dragon creature token named Reliquary Dragon that's all colors. It has flying, lifelink, and \"When this token enters, it deals 3 damage to any target.\"",
            AbilityKind::Activated,
        );
        assert!(matches!(*def.effect, Effect::Token { .. }), "{def:#?}");
        let sibling = def.sub_ability.as_deref().expect("the It has sibling");
        assert!(matches!(*sibling.effect, Effect::GenericEffect { .. }));
        assert_eq!(sibling.sub_link, SubAbilityLink::SequentialSibling);
        assert_eq!(sibling.entry_onset, WithEntry);
    }

    /// The token-anaphor rewrite's node in a token-creating chain (`lower.rs`
    /// `rewrite_populated_anaphor_in_def`). Reach guard: the chain's head creates the token, and
    /// exactly one later node is the rewrite's `GenericEffect` — it targets `LastCreated` and its
    /// static keeps the whole "the token(s) …" sentence as its description, which only the
    /// rewrite writes.
    fn token_anaphor_rider(chain: &AbilityDefinition) -> &AbilityDefinition {
        assert!(chain.effect.is_token_creator(), "{chain:#?}");
        let found: Vec<_> = nodes(chain)
            .into_iter()
            .filter(|node| match &*node.effect {
                Effect::GenericEffect {
                    static_abilities,
                    target: Some(TargetFilter::LastCreated),
                    ..
                } => static_abilities.first().is_some_and(|definition| {
                    definition.description.as_deref().is_some_and(|text| {
                        let lower = text.to_lowercase();
                        let names_the_token = alt((
                            tag::<_, _, OracleError<'_>>("the token "),
                            tag("the tokens "),
                        ))
                        .parse(lower.as_str())
                        .is_ok();
                        names_the_token
                    })
                }),
                _ => false,
            })
            .collect();
        assert_eq!(found.len(), 1, "one token-anaphor rider: {chain:#?}");
        found[0]
    }

    /// `oracle` parsed as the card-data pipeline does, with the card's MTGJSON keywords and
    /// type line.
    fn card(
        oracle: &str,
        name: &str,
        keywords: &[&str],
        types: &[&str],
        subtypes: &[&str],
    ) -> crate::parser::oracle::ParsedAbilities {
        let strings = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        crate::parser::oracle::parse_oracle_text(
            oracle,
            name,
            &strings(keywords),
            &strings(types),
            &strings(subtypes),
        )
    }

    /// CR 111.3 + CR 611.2e: a "the token(s) has/have …" sentence after the token creation
    /// defines the token, so the rewrite stamps `WithEntry` — Return of the Mole Man (an
    /// activated ability) and Scriv, the Obligator (a triggered ability), verbatim.
    #[test]
    fn token_anaphor_has_rider_is_with_entry() {
        let mole_man = card(
            "Landfall — Whenever a land you control enters, you may mill two cards.\n{5}{G}, Sacrifice this enchantment: Create X 1/1 green Minion creature tokens named Moloid, where X is the number of permanent cards in your graveyard. The tokens have \"Whenever this token attacks, you may mill a card.\" Activate only as a sorcery.",
            "Return of the Mole Man",
            &["Landfall", "Mill"],
            &["Enchantment"],
            &[],
        );
        let ability = mole_man
            .abilities
            .iter()
            .find(|ability| ability.effect.is_token_creator())
            .expect("the token-creating activated ability");
        assert_eq!(token_anaphor_rider(ability).entry_onset, WithEntry);

        let scriv = card(
            "Flying, deathtouch\nWhenever Scriv enters or attacks, create a white Aura enchantment token named Contract attached to target creature an opponent controls. The token has enchant creature and \"Whenever enchanted creature attacks, it gets +2/+0 until end of turn if it's attacking one of your opponents. Otherwise, its controller loses 2 life.\"",
            "Scriv, the Obligator",
            &["Deathtouch", "Flying"],
            &["Legendary", "Creature"],
            &["Inkling", "Bird"],
        );
        let execute = scriv
            .triggers
            .iter()
            .find_map(|trigger| trigger.execute.as_deref())
            .expect("the enters-or-attacks trigger's execute chain");
        assert_eq!(token_anaphor_rider(execute).entry_onset, WithEntry);
    }

    /// CR 611.2e: "the token gains haste" applies after the token is on the battlefield; the
    /// same rewrite leaves it `WhenFollowed` — Inalla's plain "The token", Determined
    /// Iteration's populate-qualified "The token created this way" and Pietra's mid-sentence
    /// "the token", verbatim.
    #[test]
    fn token_anaphor_gains_rider_stays_when_followed() {
        let pietra = card(
            "Haste\nRobots you control get +1/+1.\n{R}{W}, {T}, Tell a joke you haven't told this game to someone outside the game: Create a 1/1 white Clown Robot artifact creature token. If that person laughed, the token gains haste until end of turn.",
            "Pietra, Crafter of Clowns",
            &["Haste"],
            &["Legendary", "Creature"],
            &["Human", "Clown", "Artificer"],
        );
        let ability = pietra
            .abilities
            .iter()
            .flat_map(nodes)
            .find(|node| node.effect.is_token_creator())
            .expect("Pietra: the token-creating node");
        assert_eq!(token_anaphor_rider(ability).entry_onset, WhenFollowed);

        let inalla = card(
            "Eminence — Whenever another nontoken Wizard you control enters, if Inalla is in the command zone or on the battlefield, you may pay {1}. If you do, create a token that's a copy of that Wizard. The token gains haste. Exile it at the beginning of the next end step.\nTap five untapped Wizards you control: Target player loses 7 life.",
            "Inalla, Archmage Ritualist",
            &["Eminence"],
            &["Legendary", "Creature"],
            &["Human", "Wizard"],
        );
        let determined_iteration = card(
            "At the beginning of combat on your turn, populate. The token created this way gains haste. Sacrifice it at the beginning of the next end step. (To populate, create a token that's a copy of a creature token you control.)",
            "Determined Iteration",
            &["Populate"],
            &["Enchantment"],
            &[],
        );
        for (name, parsed) in [
            ("Inalla", inalla),
            ("Determined Iteration", determined_iteration),
        ] {
            let execute = parsed
                .triggers
                .iter()
                .filter_map(|trigger| trigger.execute.as_deref())
                .flat_map(nodes)
                .find(|node| node.effect.is_token_creator())
                .unwrap_or_else(|| panic!("{name}: the token-creating node"));
            assert_eq!(
                token_anaphor_rider(execute).entry_onset,
                WhenFollowed,
                "{name}"
            );
        }
    }

    #[test]
    fn permanent_token_riders_stay_separate_instructions() {
        let overseer = card(
            "Flying, Vigilance\nWhen Vv'viza enters, conjure a card of your choice from the Planets Spellbook onto the battlefield.\nWhenever you attack, create a Lander token. It becomes a 2/1 artifact creature and gains flying.",
            "Vv'viza, Orbital Overseer",
            &["Conjure", "Flying", "Vigilance"],
            &["Legendary", "Creature"],
            &["Jellyfish", "Advisor"],
        );
        let chandra = card(
            "[0]: Put a loyalty counter on each red planeswalker you control.\n[0]: Create two 1/1 red Elemental creature tokens. They gain haste. Sacrifice them at the beginning of the next end step.\n[−2]: You may cast target instant or sorcery card with mana value 3 or less from your graveyard. If that spell would be put into your graveyard, exile it instead.",
            "Chandra, Acolyte of Flame",
            &[],
            &["Legendary", "Planeswalker"],
            &["Chandra"],
        );
        for (name, token, expected_mods) in [
            (
                "Lander",
                overseer
                    .triggers
                    .iter()
                    .filter_map(|trigger| trigger.execute.as_deref())
                    .flat_map(nodes)
                    .find(|node| matches!(&*node.effect, Effect::Token { name, .. } if name == "Lander"))
                    .expect("Lander token"),
                vec![
                    ContinuousModification::SetPower { value: 2 },
                    ContinuousModification::SetToughness { value: 1 },
                    ContinuousModification::AddType {
                        core_type: phase_ast::types::CoreType::Creature,
                    },
                    ContinuousModification::AddKeyword {
                        keyword: Keyword::Flying,
                    },
                ],
            ),
            (
                "Elemental",
                chandra
                    .abilities
                    .iter()
                    .flat_map(nodes)
                    .find(|node| matches!(&*node.effect, Effect::Token { name, .. } if name == "Elemental"))
                    .expect("Elemental token"),
                vec![ContinuousModification::AddKeyword {
                    keyword: Keyword::Haste,
                }],
            ),
        ] {
            let Effect::Token {
                static_abilities, ..
            } = &*token.effect
            else {
                unreachable!("token node was selected");
            };
            assert!(
                static_abilities.is_empty(),
                "{name}: rider must not be folded into token statics"
            );
            let rider = token.sub_ability.as_deref().expect("separate rider");
            assert_eq!(rider.sub_link, SubAbilityLink::SequentialSibling);
            assert_eq!(rider.entry_onset, WhenFollowed);
            let Effect::GenericEffect {
                static_abilities,
                target: Some(TargetFilter::LastCreated),
                duration: Some(Duration::Permanent),
                ..
            } = &*rider.effect
            else {
                panic!(
                    "{name}: expected permanent LastCreated rider, got {:?}",
                    rider.effect
                );
            };
            let mods: Vec<_> = static_abilities
                .iter()
                .flat_map(|definition| &definition.modifications)
                .collect();
            for modification in &expected_mods {
                assert!(
                    mods.contains(&modification),
                    "{name}: missing {modification:?} in {mods:?}"
                );
            }
            if name == "Elemental" {
                let delayed = rider.sub_ability.as_deref().expect("delayed sacrifice");
                let Effect::CreateDelayedTrigger { effect, .. } = &*delayed.effect else {
                    panic!("expected delayed trigger, got {:?}", delayed.effect);
                };
                assert!(
                    matches!(
                        &*effect.effect,
                        Effect::Sacrifice {
                            target: TargetFilter::LastCreated,
                            ..
                        }
                    ),
                    "{effect:?}"
                );
            }
        }
    }

    #[test]
    fn estrids_token_defining_grant_still_folds() {
        let estrid = card(
            "[+2]: Untap each enchanted permanent you control.\n[−1]: Create a white Aura enchantment token named Mask attached to another target permanent. The token has enchant permanent and umbra armor.\n[−7]: Mill seven cards. Return all non-Aura enchantment cards from your graveyard to the battlefield, then do the same for Aura cards.\nEstrid, the Masked can be your commander.",
            "Estrid, the Masked",
            &["Mill"],
            &["Legendary", "Planeswalker"],
            &["Estrid"],
        );
        let mask = estrid
            .abilities
            .iter()
            .flat_map(nodes)
            .find(|node| matches!(&*node.effect, Effect::Token { name, .. } if name == "Mask"))
            .expect("Mask token");
        let Effect::Token {
            static_abilities, ..
        } = &*mask.effect
        else {
            unreachable!("Mask token node was selected");
        };
        assert!(
            static_abilities
                .iter()
                .any(|definition| definition.description.as_deref()
                    == Some("The token has enchant permanent and umbra armor")),
            "Mask's defining grant must fold: {static_abilities:?}"
        );
        assert!(!mask
            .sub_ability
            .as_deref()
            .is_some_and(|node| generic_effect(&node.effect)));
    }

    /// CR 611.2e: every `WithEntry` stamp this module's fixtures produce lands on a kind that
    /// `ContinuousEffectOnset::kind_admits_with_entry` names, the parser invariant the persisted
    /// onset admission (`types::resolution::admit_entry_onset_record`) relies on to call every
    /// other kind decided. Each fixture must yield at least one stamped node (reach guard).
    #[test]
    fn every_with_entry_stamp_is_an_onset_admitting_kind() {
        use crate::types::ability::EffectKind;

        fn assert_stamps_admit(label: &str, roots: &[&AbilityDefinition]) {
            let stamped: Vec<_> = roots
                .iter()
                .flat_map(|root| nodes(root))
                .filter(|node| node.entry_onset == WithEntry)
                .collect();
            assert!(
                !stamped.is_empty(),
                "reach guard: {label:?} has a WithEntry node"
            );
            for node in stamped {
                let kind = EffectKind::from(&*node.effect);
                assert!(
                    ContinuousEffectOnset::kind_admits_with_entry(kind),
                    "{label:?}: WithEntry stamped on {kind:?}"
                );
            }
        }

        const RETURN: &str = "Return target creature card from your graveyard to the battlefield.";
        let mut chains: Vec<(String, AbilityKind)> = [
            "It has base power and toughness 4/4.",
            "It gets +1/+0 and is a Zombie in addition to its other types.",
            "It gains haste, has base power and toughness 4/4.",
            "It gains haste, and has base power and toughness 4/4.",
        ]
        .iter()
        .map(|rider| (format!("{RETURN} {rider}"), AbilityKind::Spell))
        .collect();
        chains.extend(
            [
                "Return target Pirate creature card from your graveyard to the battlefield with a finality counter on it. It has base power and toughness 4/4. It gains haste until end of turn.",
                "Put target creature card from a graveyard onto the battlefield under your control. That creature is a black Zombie in addition to its other colors and types.",
                "Return target creature card from your graveyard to the battlefield. It's a Spirit in addition to its other types.",
                "Return this card to the battlefield under your control. He's a Spirit in addition to his other types.",
                "Target snow land is no longer snow.",
                "Return it to the battlefield under its owner's control. It's an enchantment.",
                "Return it to the battlefield. It's an Aura enchantment with enchant creature you control and \"{G}{W}: Enchanted creature gains indestructible until end of turn,\" and it loses all other abilities.",
                "Assimilate target creature card from an opponent's graveyard.",
                "The duplicate perpetually has base power and toughness 1/1.",
            ]
            .iter()
            .map(|text| (text.to_string(), AbilityKind::Spell)),
        );
        chains.push((
            "Create a 4/4 Dragon creature token named Reliquary Dragon that's all colors. It has flying, lifelink, and \"When this token enters, it deals 3 damage to any target.\"".to_string(),
            AbilityKind::Activated,
        ));
        for (text, kind) in &chains {
            let def = parse_effect_chain(text, *kind);
            assert_stamps_admit(text, &[&def]);
        }

        let compound =
            "~ deals 2 damage to target creature and it has base power and toughness 1/1.";
        let clause =
            super::super::try_split_damage_compound(compound, &mut ParseContext::default())
                .unwrap_or_else(|| panic!("reach guard: {compound:?} is a damage compound"));
        let sub = clause.sub_ability.expect("the rebuilt continuation");
        assert_stamps_admit(compound, &[&sub]);

        for (name, parsed) in [
            (
                "Vraska, the Silencer",
                card(
                    "Deathtouch\nWhenever a nontoken creature an opponent controls dies, you may pay {1}. If you do, return that card to the battlefield tapped under your control. It's a Treasure artifact with \"{T}, Sacrifice this artifact: Add one mana of any color,\" and it loses all other card types.",
                    "Vraska, the Silencer",
                    &["Deathtouch"],
                    &["Legendary", "Creature"],
                    &["Gorgon", "Assassin"],
                ),
            ),
            (
                "Brilliance Unleashed",
                card(
                    "Choose one or both —\n• Brilliance Unleashed deals 5 damage to target creature.\n• Choose target artifact card in your graveyard. Return it to the battlefield if it's an artifact creature card. Otherwise, return it to the battlefield and it's a 3/3 Robot artifact creature with flying.",
                    "Brilliance Unleashed",
                    &[],
                    &["Sorcery"],
                    &[],
                ),
            ),
            (
                "Return of the Mole Man",
                card(
                    "Landfall — Whenever a land you control enters, you may mill two cards.\n{5}{G}, Sacrifice this enchantment: Create X 1/1 green Minion creature tokens named Moloid, where X is the number of permanent cards in your graveyard. The tokens have \"Whenever this token attacks, you may mill a card.\" Activate only as a sorcery.",
                    "Return of the Mole Man",
                    &["Landfall", "Mill"],
                    &["Enchantment"],
                    &[],
                ),
            ),
            (
                "Scriv, the Obligator",
                card(
                    "Flying, deathtouch\nWhenever Scriv enters or attacks, create a white Aura enchantment token named Contract attached to target creature an opponent controls. The token has enchant creature and \"Whenever enchanted creature attacks, it gets +2/+0 until end of turn if it's attacking one of your opponents. Otherwise, its controller loses 2 life.\"",
                    "Scriv, the Obligator",
                    &["Deathtouch", "Flying"],
                    &["Legendary", "Creature"],
                    &["Inkling", "Bird"],
                ),
            ),
        ] {
            let roots: Vec<&AbilityDefinition> = parsed
                .abilities
                .iter()
                .chain(
                    parsed
                        .triggers
                        .iter()
                        .filter_map(|trigger| trigger.execute.as_deref()),
                )
                .collect();
            assert_stamps_admit(name, &roots);
        }
    }
    /// VM-9 & VM-10 (CR 608.2c + CR 120.1): Verbatim printed cards for the
    /// `"each of those creatures deals damage ..."` class lower to
    /// `Effect::EachSourceDealsDamage` with exact source/amount/recipient shapes:
    /// - Alpha Brawl -> `TrackedSet(0)` + `Power { BatchSource }` + `Shared(ParentTargetSlot { index: 0 })`
    /// - Living Inferno / Polukranos, World Eater / Ravenous Gigantotherium ->
    ///   `ParentTarget` + `Power { BatchSource }` + `Shared(SelfRef)`
    /// - Grim Contest / The Great Aerie -> pairwise `OtherBatchSource` preserved
    #[test]
    fn plural_anaphoric_each_source_deals_damage_printed_cards_and_negatives() {
        use crate::parser::oracle::parse_oracle_text;
        use crate::types::ability::{AbilityDefinition, ObjectScope, QuantityExpr, QuantityRef};
        use crate::types::identifiers::TrackedSetId;

        fn parse_card(
            text: &str,
            name: &str,
            keywords: &[&str],
            types: &[&str],
            subtypes: &[&str],
        ) -> crate::parser::oracle::ParsedAbilities {
            let kw: Vec<String> = keywords.iter().map(|s| s.to_string()).collect();
            let ty: Vec<String> = types.iter().map(|s| s.to_string()).collect();
            let sub: Vec<String> = subtypes.iter().map(|s| s.to_string()).collect();
            parse_oracle_text(text, name, &kw, &ty, &sub)
        }

        fn collect_chain_effects<'a>(root: &'a AbilityDefinition) -> Vec<&'a Effect> {
            let mut out: Vec<&'a Effect> = Vec::new();
            let mut cursor = Some(root);
            while let Some(node) = cursor {
                out.push(node.effect.as_ref());
                cursor = node.sub_ability.as_deref();
            }
            out
        }

        // 1. Alpha Brawl (mass-damage antecedent -> TrackedSet(0), recipient ParentTargetSlot(0))
        let alpha_brawl = parse_card(
            "Target creature an opponent controls deals damage equal to its power to each other creature that player controls, then each of those creatures deals damage equal to its power to that creature.",
            "Alpha Brawl",
            &[],
            &["Sorcery"],
            &[],
        );
        let ab_effects = collect_chain_effects(&alpha_brawl.abilities[0]);
        assert!(
            !ab_effects
                .iter()
                .any(|e| matches!(e, Effect::Unimplemented { .. })),
            "Alpha Brawl must not contain Unimplemented: {ab_effects:?}"
        );
        assert!(
            ab_effects.iter().any(|e| matches!(
                e,
                Effect::EachSourceDealsDamage {
                    sources: TargetFilter::TrackedSet { id },
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::Power {
                            scope: ObjectScope::BatchSource,
                            ..
                        },
                    },
                    recipient: EachDamageRecipient::Shared(TargetFilter::ParentTargetSlot {
                        index: 0,
                    }),
                } if *id == TrackedSetId(0)
            )),
            "Alpha Brawl Clause 2 must lower to TrackedSet(0) -> ParentTargetSlot(0): {ab_effects:?}"
        );

        // 2. Living Inferno (activated divided multi-target -> ParentTarget, Shared(SelfRef))
        let living_inferno = parse_card(
            "{T}: This creature deals damage equal to its power divided as you choose among any number of target creatures. Each of those creatures deals damage equal to its power to this creature.",
            "Living Inferno",
            &[],
            &["Creature"],
            &["Elemental"],
        );
        let li_effects = collect_chain_effects(&living_inferno.abilities[0]);
        assert!(
            !li_effects
                .iter()
                .any(|e| matches!(e, Effect::Unimplemented { .. })),
            "Living Inferno must not contain Unimplemented: {li_effects:?}"
        );
        assert!(
            li_effects.iter().any(|e| matches!(
                e,
                Effect::EachSourceDealsDamage {
                    sources: TargetFilter::ParentTarget,
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::Power {
                            scope: ObjectScope::BatchSource,
                            ..
                        },
                    },
                    recipient: EachDamageRecipient::Shared(TargetFilter::SelfRef),
                }
            )),
            "Living Inferno Clause 2 must lower to ParentTarget -> SelfRef: {li_effects:?}"
        );

        // 3. Polukranos, World Eater (monstrosity trigger divided multi-target -> ParentTarget, Shared(SelfRef))
        let polukranos = parse_card(
            "{X}{X}{G}: Monstrosity X. (If this creature isn't monstrous, put X +1/+1 counters on it and it becomes monstrous.)\nWhen Polukranos becomes monstrous, it deals X damage divided as you choose among any number of target creatures your opponents control. Each of those creatures deals damage equal to its power to Polukranos.",
            "Polukranos, World Eater",
            &[],
            &["Legendary", "Creature"],
            &["Hydra"],
        );
        let pol_exec = polukranos.triggers[0]
            .execute
            .as_deref()
            .expect("Polukranos monstrosity trigger execute");
        let pol_effects = collect_chain_effects(pol_exec);
        assert!(
            !pol_effects
                .iter()
                .any(|e| matches!(e, Effect::Unimplemented { .. })),
            "Polukranos must not contain Unimplemented: {pol_effects:?}"
        );
        assert!(
            pol_effects.iter().any(|e| matches!(
                e,
                Effect::EachSourceDealsDamage {
                    sources: TargetFilter::ParentTarget,
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::Power {
                            scope: ObjectScope::BatchSource,
                            ..
                        },
                    },
                    recipient: EachDamageRecipient::Shared(TargetFilter::SelfRef),
                }
            )),
            "Polukranos Clause 2 must lower to ParentTarget -> SelfRef: {pol_effects:?}"
        );

        // 4. Ravenous Gigantotherium (ETB trigger divided multi-target -> ParentTarget, Shared(SelfRef))
        let giga = parse_card(
            "Devour 3 (As this creature enters, you may sacrifice any number of creatures. It enters with three times that many +1/+1 counters on it.)\nWhen this creature enters, it deals X damage divided as you choose among up to X target creatures, where X is its power. Each of those creatures deals damage equal to its power to this creature.",
            "Ravenous Gigantotherium",
            &["Devour"],
            &["Creature"],
            &["Beast"],
        );
        let giga_exec = giga.triggers[0]
            .execute
            .as_deref()
            .expect("Ravenous Gigantotherium ETB trigger execute");
        let giga_effects = collect_chain_effects(giga_exec);
        assert!(
            !giga_effects
                .iter()
                .any(|e| matches!(e, Effect::Unimplemented { .. })),
            "Ravenous Gigantotherium must not contain Unimplemented: {giga_effects:?}"
        );
        assert!(
            giga_effects.iter().any(|e| matches!(
                e,
                Effect::EachSourceDealsDamage {
                    sources: TargetFilter::ParentTarget,
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::Power {
                            scope: ObjectScope::BatchSource,
                            ..
                        },
                    },
                    recipient: EachDamageRecipient::Shared(TargetFilter::SelfRef),
                }
            )),
            "Ravenous Gigantotherium Clause 2 must lower to ParentTarget -> SelfRef: {giga_effects:?}"
        );

        // 5. VM-10 Pairwise preservation: Grim Contest & The Great Aerie stay OtherBatchSource.
        let grim_contest = parse_card(
            "Choose target creature you control and target creature an opponent controls. Each of those creatures deals damage equal to its toughness to the other.",
            "Grim Contest",
            &[],
            &["Instant"],
            &[],
        );
        let gc_effects = collect_chain_effects(&grim_contest.abilities[0]);
        assert!(
            gc_effects.iter().any(|e| matches!(
                e,
                Effect::EachSourceDealsDamage {
                    sources: TargetFilter::ParentTarget,
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::Toughness {
                            scope: ObjectScope::BatchSource,
                            ..
                        },
                    },
                    recipient: EachDamageRecipient::OtherBatchSource { .. },
                }
            )),
            "Grim Contest must preserve OtherBatchSource: {gc_effects:?}"
        );

        let great_aerie = parse_card(
            "When you planeswalk to The Great Aerie and at the beginning of your upkeep, bolster 3. (Choose a creature with the least toughness among creatures you control and put three +1/+1 counters on it.)\nWhenever chaos ensues, choose up to one target creature you control and up to one target creature an opponent controls. Each of those creatures deals damage equal to its toughness to the other.",
            "The Great Aerie",
            &[],
            &["Plane"],
            &["Tarkir"],
        );
        let ga_exec = great_aerie
            .triggers
            .iter()
            .filter_map(|t| t.execute.as_deref())
            .find(|exec| {
                collect_chain_effects(exec).iter().any(|e| {
                    matches!(
                        e,
                        Effect::EachSourceDealsDamage {
                            sources: TargetFilter::ParentTarget,
                            amount: QuantityExpr::Ref {
                                qty: QuantityRef::Toughness {
                                    scope: ObjectScope::BatchSource,
                                    ..
                                },
                            },
                            recipient: EachDamageRecipient::OtherBatchSource { .. },
                        }
                    )
                })
            });
        assert!(
            ga_exec.is_some(),
            "The Great Aerie chaos trigger must preserve OtherBatchSource"
        );

        // 6. VM-9 Hostile negatives (paired with positive control on identical context).
        let mut positive_ctx = ParseContext {
            chain_plural_damage_source: Some(PluralDamageSourceAntecedent::AnnouncedObjectTargets),
            ..Default::default()
        };
        assert!(
            try_parse_each_source_deals_damage(
                "each of those creatures deals damage equal to its power to this creature",
                &mut positive_ctx,
            )
            .is_some(),
            "positive reach-guard: creature subject under AnnouncedObjectTargets must parse"
        );
        assert!(is_anaphoric_object_group_subject("each of those creatures"));
        assert!(is_anaphoric_object_group_subject(
            "each of those permanents"
        ));
        assert!(is_anaphoric_object_group_subject("each of those cards"));
        assert!(is_anaphoric_object_group_subject("each of them"));

        // Negative 1: player and narrowed/qualified subjects rejected by
        // is_anaphoric_object_group_subject so restrictions are never dropped.
        assert!(!is_anaphoric_object_group_subject("each of those players"));
        assert!(!is_anaphoric_object_group_subject(
            "each of those creatures you control"
        ));
        assert!(!is_anaphoric_object_group_subject(
            "each of those tapped creatures"
        ));
        assert!(!is_anaphoric_object_group_subject(
            "each of those creatures with flying"
        ));
        assert!(!is_anaphoric_object_group_subject("each of those Vampires"));
        assert!(!is_anaphoric_object_group_subject("each of those vampires"));
        let mut player_ctx = ParseContext {
            chain_plural_damage_source: Some(PluralDamageSourceAntecedent::AnnouncedObjectTargets),
            ..Default::default()
        };
        assert!(
            try_parse_each_source_deals_damage(
                "each of those players deals 1 damage to this creature",
                &mut player_ctx,
            )
            .is_none(),
            "player subject must fail closed"
        );

        // Negative 2: singular target antecedent (no multi_target) does NOT seed plural antecedent
        let singular_chain = parse_effect_chain(
            "Target creature gets +1/+1 until end of turn. Each of those creatures deals damage equal to its power to this creature.",
            AbilityKind::Spell,
        );
        let singular_effects = collect_chain_effects(&singular_chain);
        assert!(
            !singular_effects
                .iter()
                .any(|e| matches!(e, Effect::EachSourceDealsDamage { .. })),
            "singular target antecedent must not lower to EachSourceDealsDamage: {singular_effects:?}"
        );

        // Negative 3: self-aliasing recipient ("to it" with parent_target_available
        // after multi-target creature antecedent -> target == ParentTarget) fails closed.
        let mut alias_ctx = ParseContext {
            chain_plural_damage_source: Some(PluralDamageSourceAntecedent::AnnouncedObjectTargets),
            parent_target_available: true,
            ..Default::default()
        };
        assert!(
            try_parse_each_source_deals_damage(
                "each of those creatures deals damage equal to its power to it",
                &mut alias_ctx,
            )
            .is_none(),
            "self-aliasing ParentTarget recipient must fail closed"
        );

        // Negative 4: qualified/narrowed "each of those <filter>" subjects must
        // NOT silently drop their property/controller qualifiers and lower to
        // unqualified TrackedSet or ParentTarget EachSourceDealsDamage.
        for antecedent in [
            PluralDamageSourceAntecedent::MassDamageTrackedSet,
            PluralDamageSourceAntecedent::AnnouncedObjectTargets,
        ] {
            for clause in [
                "each of those tapped creatures deals damage equal to its power to this creature",
                "each of those creatures you control deals damage equal to its power to this creature",
                "each of those creatures with flying deals damage equal to its power to this creature",
                "each of those Vampires deals damage equal to its power to this creature",
            ] {
                let mut qualified_ctx = ParseContext {
                    chain_plural_damage_source: Some(antecedent),
                    ..Default::default()
                };
                assert!(
                    try_parse_each_source_deals_damage(clause, &mut qualified_ctx).is_none(),
                    "qualified subject `{clause}` under {antecedent:?} must fail closed"
                );
            }
        }
        let qualified_mass_chain = parse_effect_chain(
            "Target creature an opponent controls deals damage equal to its power to each other creature that player controls, then each of those tapped creatures deals damage equal to its power to that creature.",
            AbilityKind::Spell,
        );
        let qualified_mass_effects = collect_chain_effects(&qualified_mass_chain);
        assert!(
            !qualified_mass_effects
                .iter()
                .any(|e| matches!(e, Effect::EachSourceDealsDamage { .. })),
            "qualified subject after DamageAll must not lower to unqualified EachSourceDealsDamage: {qualified_mass_effects:?}"
        );
        let qualified_multi_chain = parse_effect_chain(
            "This creature deals 3 damage divided as you choose among any number of target creatures. Each of those creatures you control deals damage equal to its power to this creature.",
            AbilityKind::Activated,
        );
        let qualified_multi_effects = collect_chain_effects(&qualified_multi_chain);
        assert!(
            !qualified_multi_effects
                .iter()
                .any(|e| matches!(e, Effect::EachSourceDealsDamage { .. })),
            "qualified subject after multi-target antecedent must not lower to unqualified EachSourceDealsDamage: {qualified_multi_effects:?}"
        );

        // Negative 5: under AnnouncedObjectTargets, target-declaring Shared
        // recipients (`!target.is_context_ref()`, e.g. "to target creature" ->
        // Typed or "to any target" -> Any) would overwrite `sub.targets` and
        // make `sources: ParentTarget` resolve to the recipient. Must fail closed.
        for clause in [
            "each of those creatures deals damage equal to its power to target creature",
            "each of those creatures deals damage equal to its power to any target",
        ] {
            let mut target_recip_ctx = ParseContext {
                chain_plural_damage_source: Some(
                    PluralDamageSourceAntecedent::AnnouncedObjectTargets,
                ),
                ..Default::default()
            };
            assert!(
                try_parse_each_source_deals_damage(clause, &mut target_recip_ctx).is_none(),
                "target-declaring recipient in `{clause}` under AnnouncedObjectTargets must fail closed"
            );
        }
        for chain_text in [
            "This creature deals 3 damage divided as you choose among any number of target creatures. Each of those creatures deals damage equal to its power to target creature.",
            "This creature deals 3 damage divided as you choose among any number of target creatures. Each of those creatures deals damage equal to its power to any target.",
        ] {
            let target_recip_chain = parse_effect_chain(chain_text, AbilityKind::Activated);
            let target_recip_effects = collect_chain_effects(&target_recip_chain);
            assert!(
                !target_recip_effects.iter().any(|e| matches!(
                    e,
                    Effect::EachSourceDealsDamage {
                        sources: TargetFilter::ParentTarget,
                        recipient: EachDamageRecipient::Shared(_),
                        ..
                    }
                )),
                "target-declaring Shared recipient under AnnouncedObjectTargets must not lower to ParentTarget EachSourceDealsDamage: {target_recip_effects:?}"
            );
        }

        // Negative 6: under AnnouncedObjectTargets, context-ref Shared recipients
        // that `deal_damage::resolve_effect_recipients` does NOT resolve ahead of
        // `if !ability.targets.is_empty()` (`TriggeringSource`, `AttachedTo`, ...)
        // or that read `ability.targets[0]` (`ParentTargetOwner`,
        // `ParentTargetController`) must fail closed.
        for (label, clause, predicate, in_trigger, object_pronoun_ref, expected_target) in [
            (
                "TriggeringSource",
                "Each of those creatures deals damage equal to its power to that creature.",
                "deals damage equal to its power to that creature.",
                true,
                None,
                TargetFilter::TriggeringSource,
            ),
            (
                "AttachedTo",
                "Each of those creatures deals damage equal to its power to it.",
                "deals damage equal to its power to it.",
                false,
                Some(TargetFilter::AttachedTo),
                TargetFilter::AttachedTo,
            ),
            (
                "ParentTargetOwner",
                "Each of those creatures deals damage equal to its power to its owner.",
                "deals damage equal to its power to its owner.",
                false,
                None,
                TargetFilter::ParentTargetOwner,
            ),
        ] {
            let mut probe_ctx = ParseContext {
                in_trigger,
                object_pronoun_ref: object_pronoun_ref.clone(),
                chain_plural_damage_source: Some(
                    PluralDamageSourceAntecedent::AnnouncedObjectTargets,
                ),
                damage_recipient_binding: DamageRecipientBinding::PreferDeclaredSlot,
                ..Default::default()
            };
            let probed = super::super::lower::try_parse_damage(
                &predicate.to_lowercase(),
                predicate,
                &mut probe_ctx,
            );
            assert!(
                matches!(
                    probed,
                    Some(Effect::DealDamage { ref target, .. }) if *target == expected_target
                ),
                "{label} reach-guard: predicate must parse to {expected_target:?}, got {probed:?}"
            );

            let mut recip_ctx = ParseContext {
                in_trigger,
                object_pronoun_ref,
                chain_plural_damage_source: Some(
                    PluralDamageSourceAntecedent::AnnouncedObjectTargets,
                ),
                ..Default::default()
            };
            assert!(
                try_parse_each_source_deals_damage(clause, &mut recip_ctx).is_none(),
                "{label} recipient under AnnouncedObjectTargets must fail closed"
            );
        }

        // Enchanted-creature recipient ("to enchanted creature.") also fails closed
        // under AnnouncedObjectTargets.
        let mut enchanted_ctx = ParseContext {
            chain_plural_damage_source: Some(PluralDamageSourceAntecedent::AnnouncedObjectTargets),
            ..Default::default()
        };
        assert!(
            try_parse_each_source_deals_damage(
                "Each of those creatures deals damage equal to its power to enchanted creature.",
                &mut enchanted_ctx,
            )
            .is_none(),
            "enchanted creature recipient under AnnouncedObjectTargets must fail closed"
        );

        // Whitelist contract check: non-whitelisted or fallthrough context refs
        // are rejected, and every unconditionally independent recipient variant
        // is accepted.
        for rejected in [
            TargetFilter::ParentTarget,
            TargetFilter::ParentTargetController,
            TargetFilter::ParentTargetOwner,
            TargetFilter::TriggeringSource,
            TargetFilter::AttachedTo,
            TargetFilter::EventTarget,
            TargetFilter::LastCreated,
            TargetFilter::SourceController,
            TargetFilter::Owner,
            TargetFilter::TriggeringSourceController,
            TargetFilter::SourceChosenPlayer,
            TargetFilter::EventTargetController,
            TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::Current,
            },
            TargetFilter::TriggeringPlayer,
            TargetFilter::TrackedSet {
                id: TrackedSetId(0),
            },
            TargetFilter::Any,
            TargetFilter::None,
        ] {
            assert!(
                !shared_recipient_is_independent_of_parent_targets(&rejected),
                "{rejected:?} must NOT be whitelisted as independent of parent targets"
            );
        }
        for accepted in [
            TargetFilter::SelfRef,
            TargetFilter::PostReplacementDamageSource,
            TargetFilter::ParentTargetSlot { index: 0 },
            TargetFilter::DeclaredPlayer {
                group: crate::types::ability::ChosenGroupId(0),
            },
            TargetFilter::SpecificPlayer {
                id: crate::types::player::PlayerId(0),
            },
            TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::AsDeclared,
            },
            TargetFilter::AttackedPlayerOrPlaneswalker,
            TargetFilter::Controller,
            TargetFilter::OriginalController,
            TargetFilter::ScopedPlayer,
            TargetFilter::TriggeringSpellController,
            TargetFilter::TriggeringSpellOwner,
            TargetFilter::PostReplacementSourceController,
            TargetFilter::PostReplacementDamageTargetOwner,
        ] {
            assert!(
                shared_recipient_is_independent_of_parent_targets(&accepted),
                "{accepted:?} must be whitelisted as independent of parent targets"
            );
        }
    }

    fn life_lock_affected(clause: &ParsedEffectClause) -> Vec<Option<TargetFilter>> {
        let Effect::GenericEffect {
            static_abilities, ..
        } = &clause.effect
        else {
            panic!("expected life-lock GenericEffect, got {:?}", clause.effect);
        };
        assert_eq!(static_abilities.len(), 2, "{static_abilities:#?}");
        assert!(
            static_abilities
                .iter()
                .any(|static_def| static_def.mode == StaticMode::CantGainLife),
            "{static_abilities:#?}"
        );
        assert!(
            static_abilities
                .iter()
                .any(|static_def| static_def.mode == StaticMode::CantLoseLife),
            "{static_abilities:#?}"
        );
        static_abilities
            .iter()
            .map(|static_def| static_def.affected.clone())
            .collect()
    }

    fn declared_life_lock_ctx(group: crate::types::ability::ChosenGroupId) -> ParseContext {
        ParseContext {
            declared_player_scope: Some(ControllerRef::DeclaredPlayer { group }),
            prior_player_declaration: true,
            ..ParseContext::default()
        }
    }

    #[test]
    fn life_lock_clause_head_accepts_every_typed_possessor() {
        let forms: [(&str, &str, LifeLockPossessor); 26] = [
            ("your", "", LifeLockPossessor::Your),
            ("their", "", LifeLockPossessor::Their),
            ("that player", "'s", LifeLockPossessor::ThatPlayer),
            ("that player", "\u{2019}s", LifeLockPossessor::ThatPlayer),
            ("that opponent", "'s", LifeLockPossessor::ThatOpponent),
            (
                "that opponent",
                "\u{2019}s",
                LifeLockPossessor::ThatOpponent,
            ),
            ("target player", "'s", LifeLockPossessor::TargetPlayer),
            (
                "target player",
                "\u{2019}s",
                LifeLockPossessor::TargetPlayer,
            ),
            ("target opponent", "'s", LifeLockPossessor::TargetOpponent),
            (
                "target opponent",
                "\u{2019}s",
                LifeLockPossessor::TargetOpponent,
            ),
            ("each opponent", "'s", LifeLockPossessor::EachOpponent),
            (
                "each opponent",
                "\u{2019}s",
                LifeLockPossessor::EachOpponent,
            ),
            ("each player", "'s", LifeLockPossessor::EachPlayer),
            ("each player", "\u{2019}s", LifeLockPossessor::EachPlayer),
            ("an opponent", "'s", LifeLockPossessor::AnOpponent),
            ("an opponent", "\u{2019}s", LifeLockPossessor::AnOpponent),
            ("opponents", "'", LifeLockPossessor::Opponents),
            ("opponents", "\u{2019}", LifeLockPossessor::Opponents),
            ("opponent", "'s", LifeLockPossessor::Opponent),
            ("opponent", "\u{2019}s", LifeLockPossessor::Opponent),
            ("players", "'", LifeLockPossessor::Players),
            ("players", "\u{2019}", LifeLockPossessor::Players),
            ("your opponent", "'s", LifeLockPossessor::YourOpponent),
            (
                "your opponent",
                "\u{2019}s",
                LifeLockPossessor::YourOpponent,
            ),
            ("your opponents", "'", LifeLockPossessor::YourOpponents),
            (
                "your opponents",
                "\u{2019}",
                LifeLockPossessor::YourOpponents,
            ),
        ];
        for expected in [
            LifeLockPossessor::Your,
            LifeLockPossessor::Their,
            LifeLockPossessor::ThatPlayer,
            LifeLockPossessor::ThatOpponent,
            LifeLockPossessor::TargetPlayer,
            LifeLockPossessor::TargetOpponent,
            LifeLockPossessor::AnOpponent,
            LifeLockPossessor::EachOpponent,
            LifeLockPossessor::Opponent,
            LifeLockPossessor::YourOpponent,
            LifeLockPossessor::EachPlayer,
            LifeLockPossessor::YourOpponents,
            LifeLockPossessor::Opponents,
            LifeLockPossessor::Players,
        ] {
            assert!(
                forms.iter().any(|(_, _, possessor)| *possessor == expected),
                "table must cover {expected:?}"
            );
        }
        for (stem, mark, expected) in forms {
            for suffix in [" life total can't change", " life totals cannot change"] {
                for ending in ["", ".", ",", ";"] {
                    let input = format!("{stem}{mark}{suffix}{ending}");
                    let (rest, possessor) = parse_life_lock_clause_head(&input)
                        .unwrap_or_else(|_| panic!("head must accept {input:?}"));
                    assert_eq!(possessor, expected, "{input:?}");
                    assert_eq!(rest, ending, "{input:?}");
                    assert!(starts_life_lock_clause(&input), "{input:?}");
                }
            }
        }
    }

    #[test]
    fn life_lock_head_rejects_malformed_markers_and_trailing_tokens() {
        // Positive reach guard: the corrected forms parse and are recognized.
        for accepted in [
            "your opponents' life totals can't change",
            "your opponents\u{2019} life totals can't change",
            "opponents' life total can't change",
            "players' life total can't change",
            "their life total can't change",
            "that player's life total cannot change",
        ] {
            assert!(
                starts_life_lock_clause(accepted),
                "reach guard: {accepted:?} must parse"
            );
        }
        for rejected in [
            "your opponents's life totals can't change",
            "opponents's life total can't change",
            "players's life totals can't change",
            "their life total can't be changed",
            "their life total can't change and draw a card",
            "their life total can't change this turn",
        ] {
            assert!(
                parse_life_lock_clause_head(rejected).is_err(),
                "{rejected:?} must not parse as a life-lock head"
            );
            assert!(!starts_life_lock_clause(rejected), "{rejected:?}");
        }
    }

    #[test]
    fn try_parse_life_lock_clause_resolves_declared_and_relative_antecedents() {
        let group = crate::types::ability::ChosenGroupId(7);
        let declared = TargetFilter::DeclaredPlayer { group };
        let ctx = declared_life_lock_ctx(group);
        for text in [
            "their life total can't change",
            "that player's life total can't change",
            "that opponent's life total can't change",
        ] {
            let clause = try_parse_life_lock_clause(text, &ctx)
                .unwrap_or_else(|| panic!("{text:?} must bind the declared group"));
            assert_eq!(
                life_lock_affected(&clause),
                vec![Some(declared.clone()), Some(declared.clone())],
                "{text:?}"
            );
        }

        // The declared antecedent is nearer than a relative trigger scope.
        let both = ParseContext {
            relative_player_scope: Some(ControllerRef::TriggeringPlayer),
            ..declared_life_lock_ctx(group)
        };
        let clause = try_parse_life_lock_clause("their life total can't change", &both)
            .expect("reach guard: declared antecedent wins over the relative scope");
        assert_eq!(
            life_lock_affected(&clause),
            vec![Some(declared.clone()), Some(declared.clone())]
        );

        // A relative trigger scope binds the demonstrative when no declaration exists.
        let relative = ParseContext {
            relative_player_scope: Some(ControllerRef::TriggeringPlayer),
            ..ParseContext::default()
        };
        let clause = try_parse_life_lock_clause("that player's life total can't change", &relative)
            .expect("reach guard: relative trigger scope binds that player");
        assert_eq!(
            life_lock_affected(&clause),
            vec![
                Some(TargetFilter::TriggeringPlayer),
                Some(TargetFilter::TriggeringPlayer)
            ]
        );

        // No antecedent fails closed for every anaphoric possessor.
        for text in [
            "their life total can't change",
            "that player's life total can't change",
            "that opponent's life total can't change",
        ] {
            assert!(
                try_parse_life_lock_clause(text, &ParseContext::default()).is_none(),
                "{text:?} has no antecedent and must fail closed"
            );
        }

        // `declared_player_scope` without `prior_player_declaration`: "their"
        // fails closed while the demonstrative "that player's" still binds.
        let undeclared_prior = ParseContext {
            prior_player_declaration: false,
            ..declared_life_lock_ctx(group)
        };
        assert!(
            try_parse_life_lock_clause("their life total can't change", &undeclared_prior)
                .is_none()
        );
        let clause =
            try_parse_life_lock_clause("that player's life total can't change", &undeclared_prior)
                .expect("the demonstrative reads declared_that_player");
        assert_eq!(life_lock_affected(&clause), vec![Some(declared); 2]);
    }

    #[test]
    fn life_lock_whole_clause_consumption_rejects_trailing_text() {
        let group = crate::types::ability::ChosenGroupId(7);
        let ctx = declared_life_lock_ctx(group);
        let expected = vec![
            Some(TargetFilter::DeclaredPlayer { group }),
            Some(TargetFilter::DeclaredPlayer { group }),
        ];
        for accepted in [
            "their life total can't change.",
            "their life total can't change",
        ] {
            let clause = try_parse_life_lock_clause(accepted, &ctx)
                .unwrap_or_else(|| panic!("{accepted:?} must parse"));
            assert_eq!(life_lock_affected(&clause), expected, "{accepted:?}");
        }
        for rejected in [
            "their life total can't change, and draw a card",
            "their life total can't change, draw a card",
            "their life total can't change and draw a card",
            "their life total can't change this turn",
        ] {
            assert!(
                try_parse_life_lock_clause(rejected, &ctx).is_none(),
                "{rejected:?} must not be partially swallowed"
            );
        }
    }

    #[test]
    fn controller_ref_player_filter_is_the_single_player_ref_mapper() {
        let group = crate::types::ability::ChosenGroupId(7);
        let mapped: Vec<(ControllerRef, TargetFilter)> = vec![
            (
                ControllerRef::DefendingPlayer {
                    reading: AttackRelationReading::Current,
                },
                TargetFilter::DefendingPlayer {
                    reading: AttackRelationReading::Current,
                },
            ),
            (
                ControllerRef::DefendingPlayer {
                    reading: AttackRelationReading::AsDeclared,
                },
                TargetFilter::DefendingPlayer {
                    reading: AttackRelationReading::AsDeclared,
                },
            ),
            (ControllerRef::TargetPlayer, TargetFilter::TriggeringPlayer),
            (
                ControllerRef::TriggeringPlayer,
                TargetFilter::TriggeringPlayer,
            ),
            (ControllerRef::ScopedPlayer, TargetFilter::ScopedPlayer),
            (
                ControllerRef::ParentTargetController,
                TargetFilter::ParentTargetController,
            ),
            (
                ControllerRef::ParentTargetOwner,
                TargetFilter::ParentTargetOwner,
            ),
            (
                ControllerRef::ChosenPlayer { index: 2 },
                TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::ChosenPlayer { index: 2 }),
                ),
            ),
            (
                ControllerRef::DeclaredPlayer { group },
                TargetFilter::DeclaredPlayer { group },
            ),
        ];
        for (input, expected) in &mapped {
            assert_eq!(
                controller_ref_player_filter(input),
                Some(expected.clone()),
                "{input:?}"
            );
            let ctx = ParseContext {
                relative_player_scope: Some(input.clone()),
                ..ParseContext::default()
            };
            assert_eq!(
                relative_player_scope_anaphor_filter(&ctx),
                Some(expected.clone()),
                "relative_player_scope_anaphor_filter delegates for {input:?}"
            );
        }
        let unmapped = [
            ControllerRef::You,
            ControllerRef::Opponent,
            ControllerRef::TargetOpponent,
            ControllerRef::EventTargetController,
            ControllerRef::SourceChosenPlayer,
            ControllerRef::EnchantedPlayer,
            ControllerRef::ActivePlayer,
            ControllerRef::SpecificPlayer {
                id: crate::types::player::PlayerId(1),
            },
        ];
        for input in &unmapped {
            assert_eq!(controller_ref_player_filter(input), None, "{input:?}");
            let ctx = ParseContext {
                relative_player_scope: Some(input.clone()),
                ..ParseContext::default()
            };
            assert_eq!(
                relative_player_scope_anaphor_filter(&ctx),
                None,
                "{input:?}"
            );
        }
        assert_eq!(
            relative_player_scope_anaphor_filter(&ParseContext::default()),
            None
        );
        let chosen = ControllerRef::ChosenPlayer { index: 2 };
        assert_eq!(
            controller_ref_player_filter(&chosen),
            chosen_player_anaphor_filter(Some(&chosen))
        );
    }

    #[test]
    fn relative_player_scope_anaphor_filter_delegates_to_the_shared_mapper() {
        let group = crate::types::ability::ChosenGroupId(7);
        for scope in [
            ControllerRef::ScopedPlayer,
            ControllerRef::TriggeringPlayer,
            ControllerRef::ParentTargetController,
            ControllerRef::ParentTargetOwner,
            ControllerRef::ChosenPlayer { index: 1 },
            ControllerRef::DeclaredPlayer { group },
            ControllerRef::DefendingPlayer {
                reading: AttackRelationReading::AsDeclared,
            },
            ControllerRef::Opponent,
        ] {
            let ctx = ParseContext {
                relative_player_scope: Some(scope.clone()),
                ..ParseContext::default()
            };
            assert_eq!(
                relative_player_scope_anaphor_filter(&ctx),
                controller_ref_player_filter(&scope),
                "{scope:?}"
            );
        }
        assert_eq!(
            relative_player_scope_anaphor_filter(&ParseContext::default()),
            None
        );
    }
}
