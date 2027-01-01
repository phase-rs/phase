// CR 604 / CR 613 — shared static parser infrastructure.

use super::anthem::{rewrite_self_pronoun_subject, PrintedSubject};
#[allow(unused_imports)]
use super::prelude::*;
#[allow(unused_imports)]
use super::support::*;
use crate::parser::oracle_target::{
    attachment_kinds_filter_prop, filter_prop_names_non_battlefield_zone, is_object_host_filter,
    parse_attachment_kind_disjunction,
};
use crate::types::ability::AttachmentReferent;
use crate::types::ability::AttackRelationReading;
use crate::types::ability::{cost_modifier_caster_scope, CostModifierCasterScope};
use crate::types::ability::{BlockPairDirection, PlayerScope, ThisWayCause};
use crate::types::source_zone::{
    collect_named_zones, prop_zone_truth, source_zone_truth, SourceZoneTruth,
};
use crate::types::text_grammar::starts_with_type_phrase_lead;
use nom::bytes::complete::is_not;
use nom::character::complete::anychar;
use nom::combinator::{map_opt, not, peek, success, value};
use nom::multi::many1;

use crate::parser::oracle_nom::error::oracle_err;
use crate::types::card_type::PLANESWALKER_SUBTYPES;

/// Whose spells and abilities a "can be the target of spells and abilities …
/// as though it didn't have <quality>" clause opens its subject to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetingBypassBeneficiary {
    /// No qualifier (Nowhere to Run): every player's spells and abilities.
    Anyone,
    /// "… you control" (Glaring Spotlight, Detection Tower): the controller's.
    YouControl,
    /// "… controlled by target player" (Autumn Willow).
    ControlledByTargetPlayer,
}

/// The targeting-restriction keyword a bypass clause pretends the subject lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetingBypassQuality {
    /// CR 702.11b: Hexproof.
    Hexproof,
    /// CR 702.18a: Shroud.
    Shroud,
}

/// CR 702.11e + CR 702.18a + CR 609.4: Parse the shared tail of a targeting
/// bypass clause, starting at the space before "can be the target[s]":
/// " can be the target[s] of spells and abilities[ you control | controlled by
/// target player] as though (it|they) didn't have (hexproof|shroud)".
///
/// Single authority for the static form ([`parse_ignore_hexproof_static`]) and
/// the effect form (`oracle_effect::subject`), which differ only in what they do
/// with the recognized beneficiary and quality.
pub(crate) fn parse_targeting_bypass_tail(
    i: &str,
) -> OracleResult<'_, (TargetingBypassBeneficiary, TargetingBypassQuality)> {
    let (i, _) = tag::<_, _, OracleError<'_>>(" can be the target").parse(i)?;
    let (i, _) = opt(tag::<_, _, OracleError<'_>>("s")).parse(i)?;
    let (i, _) = tag::<_, _, OracleError<'_>>(" of spells and abilities").parse(i)?;
    // CR 609.4 + CR 109.5: the beneficiary qualifier is semantically load-bearing in
    // multiplayer — without it every player's spells and abilities gain the bypass.
    let (i, beneficiary) = alt((
        value(
            TargetingBypassBeneficiary::YouControl,
            tag::<_, _, OracleError<'_>>(" you control"),
        ),
        value(
            TargetingBypassBeneficiary::ControlledByTargetPlayer,
            tag(" controlled by target player"),
        ),
        success(TargetingBypassBeneficiary::Anyone),
    ))
    .parse(i)?;
    let (i, _) = tag::<_, _, OracleError<'_>>(" as though ").parse(i)?;
    // Plural ("they") or singular ("it") subject pronoun.
    let (i, _) = alt((
        tag::<_, _, OracleError<'_>>("they didn't"),
        tag("it didn't"),
    ))
    .parse(i)?;
    let (i, _) = tag::<_, _, OracleError<'_>>(" have ").parse(i)?;
    let (i, quality) = alt((
        value(
            TargetingBypassQuality::Hexproof,
            tag::<_, _, OracleError<'_>>("hexproof"),
        ),
        value(TargetingBypassQuality::Shroud, tag("shroud")),
    ))
    .parse(i)?;
    Ok((i, (beneficiary, quality)))
}

/// CR 702.11e + CR 609.4 + CR 702.21a: Parse the "[subject] can be the targets
/// of spells and abilities[ you control] as though they didn't have hexproof[.
/// Ward abilities of those creatures don't trigger]" static pair (Nowhere to
/// Run, Glaring Spotlight).
///
/// Sentence 1 → `StaticMode::IgnoreHexproof` scoped to `<subject>` via the
/// definition's `affected` filter (CR 702.11e — the bypass lets the matched
/// permanents be targeted as though they had no hexproof). The optional "you
/// control" qualifier restricts the beneficiary (`bypass_beneficiary`). Optional
/// sentence 2
/// → `StaticMode::SuppressTriggers { source_filter: <same subject>, events:
/// [BecomesTargeted] }` (CR 702.21a — "those creatures" anaphors sentence 1's
/// subject, so the parsed filter is reused rather than re-derived).
///
/// Parsed as one unit (before generic sentence splitting) so the anaphoric
/// "those creatures" keeps its antecedent. When the ward sentence is present but
/// unrecognized trailing prose follows, the whole line is deferred (`None`)
/// rather than silently dropping a clause.
pub(crate) fn parse_ignore_hexproof_static(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<Vec<StaticDefinition>> {
    // Sentence 1: subject up to the hexproof-bypass clause.
    let (after_subject, subject) = take_until::<_, _, OracleError<'_>>(" can be the target")
        .parse(tp.lower)
        .ok()?;
    let (rest, (beneficiary, quality)) = parse_targeting_bypass_tail(after_subject).ok()?;
    // CR 702.18a: Shroud has no static bypass form; only the hexproof bypass is
    // modeled here. CR 109.5: "you control" resolves relative to the static's
    // source controller (`ControllerRef::You`); absent, the bypass benefits every
    // player (`None`).
    let beneficiary = match (quality, beneficiary) {
        (TargetingBypassQuality::Hexproof, TargetingBypassBeneficiary::Anyone) => None,
        (TargetingBypassQuality::Hexproof, TargetingBypassBeneficiary::YouControl) => {
            Some(ControllerRef::You)
        }
        (
            TargetingBypassQuality::Hexproof,
            TargetingBypassBeneficiary::ControlledByTargetPlayer,
        )
        | (
            TargetingBypassQuality::Shroud,
            TargetingBypassBeneficiary::Anyone
            | TargetingBypassBeneficiary::YouControl
            | TargetingBypassBeneficiary::ControlledByTargetPlayer,
        ) => return None,
    };

    // Map the subject phrase to a typed filter; require it to fully consume so a
    // partial parse never silently scopes the bypass wider than written.
    let (filter, filter_remainder) = parse_type_phrase_folding(subject.trim());
    if !filter_remainder.trim().is_empty() || matches!(filter, TargetFilter::Any) {
        return None;
    }

    let mut defs = vec![StaticDefinition::new(StaticMode::IgnoreHexproof)
        .affected(filter.clone())
        .bypass_beneficiary(beneficiary)
        .description(text.to_string())];

    // Optional sentence 2: ward suppression for the same subject.
    let after_bypass = rest.trim_start_matches('.').trim_start();
    if !after_bypass.is_empty() {
        let ward: OracleResult<'_, ()> = (|| {
            let (i, _) =
                tag::<_, _, OracleError<'_>>("ward abilities of those creatures don't trigger")
                    .parse(after_bypass)?;
            let (i, _) = opt(tag::<_, _, OracleError<'_>>(".")).parse(i.trim())?;
            Ok((i, ()))
        })();
        let (ward_rest, ()) = ward.ok()?;
        // Any unconsumed prose means this isn't a clean hexproof+ward line.
        if !ward_rest.trim().is_empty() {
            return None;
        }
        defs.push(
            StaticDefinition::new(StaticMode::SuppressTriggers {
                source_filter: filter,
                trigger_source_filter: None,
                events: vec![SuppressedTriggerEvent::BecomesTargeted],
            })
            .description(text.to_string()),
        );
    }

    Some(defs)
}

/// CR 109.5 vs CR 102.1 + structural distributive: the pronoun-binding axis
/// of an "only during X turn(s)" prohibition.
///
/// - `SourceRelative` ≡ "your turn" — CR 109.5 binds to the static's source
///   controller (Fires of Invention).
/// - `PerAffected` ≡ "their own turn(s)" — distributive per-affected-player
///   binding (Dosan, City of Solitude). The CompRules don't carve out a
///   specific pronoun rule for "their"; the distributive reading follows from
///   CR 102.1 + the template structure of "[every player] can [action] only
///   during their own [time]".
///
/// This enum is parser-internal — it never appears on `StaticMode`. The
/// resulting `CastingProhibitionCondition` (`NotDuringYourTurn` vs
/// `NotDuringAffectedPlayersTurn`) carries the binding axis into the runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WhenKind {
    SourceRelative,
    PerAffected,
}

/// Parse the trailing `"only during {your | their own} turn(s?)"` clause and
/// return the typed binding axis.
///
/// Composed from nested `alt()` calls — one axis per choice — not enumerated
/// as 4 full-string permutations. Adding "his or her" or "each player's own"
/// is a single new `value(WhenKind::_, tag("..."))` arm.
///
/// Grammar:
///   "only during " (`"your"` | `"their own"`) " turn" `"s"?` `"."?`
///
/// Returns `(remaining_input, WhenKind)` on success.
pub(crate) fn parse_when_clause(input: &str) -> OracleResult<'_, WhenKind> {
    let (input, _) = tag::<_, _, OracleError<'_>>("only during ").parse(input)?;
    let (input, kind) = alt((
        value(WhenKind::SourceRelative, tag("your")),
        value(WhenKind::PerAffected, tag("their own")),
    ))
    .parse(input)?;
    let (input, _) = tag(" turn").parse(input)?;
    let (input, _) = opt(tag("s")).parse(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    Ok((input, kind))
}

/// Map a `WhenKind` to its `CastingProhibitionCondition`. Single-authority
/// mapper so the binding axis lives in exactly one place.
pub(crate) fn when_kind_to_condition(kind: WhenKind) -> CastingProhibitionCondition {
    match kind {
        WhenKind::SourceRelative => CastingProhibitionCondition::NotDuringYourTurn,
        WhenKind::PerAffected => CastingProhibitionCondition::NotDuringAffectedPlayersTurn,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AloneCombatRestriction {
    Attack,
    Block,
    AttackOrBlock,
}

pub(crate) fn parse_alone_combat_restriction(
    input: &str,
) -> OracleResult<'_, AloneCombatRestriction> {
    terminated(
        alt((
            value(
                AloneCombatRestriction::AttackOrBlock,
                tag("can't attack or block alone"),
            ),
            value(AloneCombatRestriction::Attack, tag("can't attack alone")),
            value(AloneCombatRestriction::Block, tag("can't block alone")),
        )),
        opt(tag(".")),
    )
    .parse(input)
}

/// Try matching a nom `tag()` against the lowercase text, returning the remaining original-case
/// text on success. This bridges nom's exact-match combinators with the TextPair dual-string
/// pattern used throughout the parser.
pub(crate) fn nom_tag_lower<'a>(text: &'a str, lower: &str, prefix: &str) -> Option<&'a str> {
    tag::<_, _, OracleError<'_>>(prefix)
        .parse(lower)
        .ok()
        .map(|(_, matched)| &text[matched.len()..])
}

/// Like `nom_tag_lower`, but operates on a `TextPair` and returns a new `TextPair`
/// with both original and lowercase remainders advanced past the matched prefix.
pub(crate) fn nom_tag_tp<'a>(tp: &TextPair<'a>, prefix: &str) -> Option<TextPair<'a>> {
    tag::<_, _, OracleError<'_>>(prefix)
        .parse(tp.lower)
        .ok()
        .map(|(rest_lower, matched)| {
            let rest_original = &tp.original[matched.len()..];
            TextPair::new(rest_original, rest_lower)
        })
}

/// Recognizes the first token/phrase of an effect clause that follows the
/// condition-vs-effect comma in an inverted `"As long as <cond>, <effect>"` line.
///
/// Every alternative ends on a word boundary (trailing space or apostrophe) so
/// `tag("it ")` does not accept arbitrary `"its "` tails. Possessive P/T
/// subjects are admitted only with a complete power/toughness word. The set was
/// derived from the 134-row corpus in `client/public/card-data.json` and is
/// intentionally conservative: bare nouns/verbs that commonly appear inside
/// condition clauses (e.g. `"creatures "`, `"lands "`, `"a "`) are omitted.
pub(crate) fn parse_effect_subject_prefix(input: &str) -> OracleResult<'_, ()> {
    alt((
        // Self-reference pronouns ("it …", "it's …").
        value(
            (),
            alt((
                tag("it "),
                tag("it's "),
                tag("it has "),
                tag("it gets "),
                tag("it can "),
                tag("it assigns "),
                tag("it deals "),
                tag("it doesn't "),
            )),
        ),
        // Possessive self P/T subjects, without admitting condition-internal
        // "its controller" or adjacent nouns such as "its powerful".
        value(
            (),
            preceded(
                tag("its "),
                terminated(alt((tag("power"), tag("toughness"))), tag(" ")),
            ),
        ),
        // Self-reference tilde token.
        value(
            (),
            alt((
                tag("~ "),
                tag("~'s "),
                tag("~ is "),
                tag("~ has "),
                tag("~ gets "),
                tag("~ can "),
                tag("~ and "),
            )),
        ),
        // Anaphoric subjects for paired/attached/enchanted interactions.
        value(
            (),
            alt((
                tag("that creature "),
                tag("those creatures "),
                tag("both creatures "),
                tag("each of those "),
                tag("that permanent "),
                tag("that card "),
            )),
        ),
        // Typed bulk subjects.
        value(
            (),
            alt((
                tag("each "),
                tag("all "),
                tag("other "),
                tag("enchanted "),
                tag("equipped "),
                tag("creatures you control "),
                tag("lands you control "),
                tag("permanents you control "),
                tag("cards in your hand "),
                tag("cards in your graveyard "),
                tag("the top card "),
                tag("the turn order "),
                tag("the first time "),
            )),
        ),
        // Player-directed and global subjects.
        value(
            (),
            alt((
                tag("you may "),
                tag("you can't "),
                tag("you control "),
                tag("you "),
                tag("players "),
                tag("no more than "),
                tag("defending player "),
                tag("each opponent "),
                tag("each player "),
            )),
        ),
        // Effect-starter verbs/nouns (when no explicit subject).
        value(
            (),
            alt((
                tag("if "),
                tag("prevent "),
                tag("damage "),
                tag("untap all "),
                tag("they "),
            )),
        ),
    ))
    .parse(input)
    .map(|(rest, _)| (rest, ()))
}

/// Scan `tp.lower` for the first `", "` whose tail begins with a recognized
/// effect-subject prefix (see `parse_effect_subject_prefix`). Returns the
/// `(condition, effect)` halves, each as a `TextPair` aligned with the source.
///
/// Uses `match_indices(", ")` for structural iteration over candidate split
/// points (not for parsing dispatch); the dispatch itself is a nom combinator.
/// This mirrors the word-boundary-scan pattern used by `scan_timing_restrictions`
/// in `oracle_casting.rs`.
pub(crate) fn split_on_effect_subject_comma<'a>(
    tp: &TextPair<'a>,
) -> Option<(TextPair<'a>, TextPair<'a>)> {
    for (pos, sep) in tp.lower.match_indices(", ") {
        let after = pos + sep.len();
        let tail_lower = &tp.lower[after..];
        if parse_effect_subject_prefix(tail_lower).is_ok() {
            let (condition, _) = tp.split_at(pos);
            let (_, effect) = tp.split_at(after);
            return Some((condition, effect));
        }
    }
    None
}

/// Result of splitting an inverted `"As long as <cond>, <effect>"` line.
pub(crate) struct InvertedSplit {
    /// Canonical-form rewrite `"<effect> as long as <condition>"` ready for
    /// re-dispatch through `parse_static_line_inner`.
    pub(super) canonical: String,
    /// The effect clause in original case.
    pub(super) effect_text: String,
    /// The condition clause in original case, suitable for
    /// `StaticCondition::Unrecognized { text }` when the recursed parse fails.
    pub(super) condition_text: String,
}

/// Detect inverted static form `"As long as <condition>, <effect>"` and split
/// it into a canonical rewrite plus the isolated condition text. Returns
/// `None` when the line does not start with `"as long as "` or when no comma
/// boundary has a recognized effect-subject tail (in which case the caller
/// falls through to the existing generic fallback, preserving today's
/// behavior).
///
/// CR 611.3a: Continuous effects from static abilities apply when their stated
/// condition is true; orientation of the condition clause in the printed text
/// is irrelevant to rules semantics.
pub(crate) fn try_split_inverted_as_long_as(tp: &TextPair<'_>) -> Option<InvertedSplit> {
    let rest = nom_tag_tp(tp, "as long as ")?;
    // Trim a trailing period from both sides before splitting so the canonical
    // form does not carry a stray `.` at the condition boundary.
    let trimmed_original = rest.original.trim_end_matches('.');
    let trimmed_lower = rest.lower.trim_end_matches('.');
    let body = TextPair::new(trimmed_original, trimmed_lower);
    let (condition, effect) = split_on_effect_subject_comma(&body)?;
    let condition_text = condition.original.trim().to_string();
    let effect_text = effect.original.trim();
    let canonical = format!("{effect_text} as long as {condition_text}");
    Some(InvertedSplit {
        canonical,
        effect_text: effect_text.to_string(),
        condition_text,
    })
}

pub(crate) fn try_parse_inverted_attached_subject_grant(
    split: &InvertedSplit,
    description: &str,
) -> Option<StaticDefinition> {
    let condition_lower = split.condition_text.to_lowercase();
    let affected = parse_attached_subject_qualifier(&condition_lower)?;

    let effect_lower = split.effect_text.to_lowercase();
    let effect_tp = TextPair::new(&split.effect_text, &effect_lower);
    let predicate = nom_tag_tp(&effect_tp, "it ").or_else(|| nom_tag_tp(&effect_tp, "they "))?;

    parse_continuous_gets_has(
        predicate.original,
        affected,
        description,
        PrintedSubject::Other,
    )
}

/// CR 509.1c + CR 604.1 + CR 611.3a: the inverted `"As long as <cond>, <self-ref>
/// <bare rule-static predicate>"` class — Frodo Baggins / Enkira
/// ("… it must be blocked if able") and Ethrimik ("… ~ can't attack or block").
///
/// General across two axes: any condition `parse_static_condition` can type
/// (minus the attached-subject-bound subset, declined by
/// `condition_binds_attached_subject`) × any predicate
/// `parse_rule_static_predicate_nom` accepts. Emits exactly one condition-gated
/// definition via the shared `lower_rule_static` lowering — never a hand-built
/// `StaticMode`.
///
/// Fails closed at three points, each deliberate:
/// 1. the subject must be a SELF-reference (`"it "` / `"~ "`) — "they " and the
///    typed/player subjects denote a set other than the source, and binding those
///    to `SelfRef` would retarget the requirement;
/// 2. `all_consuming` — the effect clause must be NOTHING but the requirement, so
///    compound lines (Dragon's Rage Channeler) decline and keep today's handling;
/// 3. the condition must TYPE — an untypeable condition returns `None` rather than
///    emitting an unconditional requirement (CR 611.3a).
fn try_parse_inverted_bare_self_rule_static(
    split: &InvertedSplit,
    effect_lower: &str,
    description: &str,
) -> Option<Vec<StaticDefinition>> {
    let effect_tp = TextPair::new(&split.effect_text, effect_lower);
    // Self-references ONLY — see fail-closed note 1 above.
    let predicate_tp = nom_tag_tp(&effect_tp, "it ").or_else(|| nom_tag_tp(&effect_tp, "~ "))?;

    let (_, predicate) = all_consuming(parse_rule_static_predicate_nom)
        .parse(predicate_tp.lower.trim())
        .ok()?;

    // CR 608.2c attached-subject gate. MUST run BEFORE condition typing: the
    // attached conditions this rejects DO type (and fully consume), so a gate
    // placed after step 5 would be dead code. See `condition_binds_attached_subject`.
    if condition_binds_attached_subject(&split.condition_text.to_lowercase()) {
        return None;
    }

    let condition = parse_static_condition(&split.condition_text)?;

    Some(vec![lower_rule_static(
        predicate,
        None,
        TargetFilter::SelfRef,
        description,
    )
    .condition(condition)])
}

/// CR 508.1a + CR 611.3a + CR 613.1f: Inverted attached-subject grant gated on
/// the host creature's COMBAT STATE — "As long as equipped/enchanted creature is
/// attacking|blocking, it has/gets <X> [and <unmodeled conjunct>]" (Ace's
/// Baseball Bat, Slayer's-Cleaver-style lure compounds).
///
/// Distinct from `try_parse_inverted_attached_subject_grant` (which keys on a
/// STATIC characteristic and folds it into `affected`): combat state is
/// re-evaluated each layer cycle (CR 611.3a), so it is bound as a
/// `RecipientMatchesFilter` GATE on the recipient (the host creature) instead of
/// folded into the filter. Gating on the source (the Equipment/Aura) — as the
/// generic inverted fallback did via `SourceIsAttacking` — is wrong: an
/// Equipment is never an attacker, so the static never fires, and the keyword
/// would land on the Equipment rather than the host.
///
/// Returns a `Vec` so that each conjunct of the effect predicate is modeled
/// independently: the P/T + keyword grants merge into one gated `Continuous`
/// static, recognized combat requirements ("must be blocked if able", "is
/// goaded") become gated rule-statics, and the FILTERED "must be blocked by a
/// Dalek if able" conjunct lowers to the typed `MustBeBlocked { by: Some(filter)
/// }` requirement gated on the same combat condition (CR 509.1c). Only a
/// conjunct that none of these recognize is surfaced as a sibling
/// `Effect::Unimplemented` residual rather than being silently dropped — an
/// honest coverage signal (`is_static_supported` / `any_ability_has_unimplemented`)
/// independent of the whole-card `"condition":{` suppression that the supported
/// static's gate would otherwise trip in `detect_condition_if`. An
/// `Unrecognized`-condition companion is NOT used for residuals: it would
/// suppress `detect_condition_if` (cond_markers include `"condition":{`) AND be
/// runtime-active (`layers.rs` evaluates `Unrecognized => true`). CR 509.1c.
pub(crate) fn try_parse_inverted_attached_combat_grant(
    split: &InvertedSplit,
    description: &str,
) -> Vec<StaticDefinition> {
    let condition_lower = split.condition_text.to_lowercase();
    // CR 611.3a: bind the combat state to the recipient, not the source.
    let Ok((cond_rest, (affected, combat_prop))) =
        nom_condition::parse_attached_subject_combat_state(&condition_lower)
    else {
        return Vec::new();
    };
    if !cond_rest.trim().is_empty() {
        return Vec::new();
    }

    let effect_lower = split.effect_text.to_lowercase();
    let effect_tp = TextPair::new(&split.effect_text, &effect_lower);
    // Strip the anaphoric subject ("it "/"they ") to reach the bare predicate.
    let Some(predicate) = nom_tag_tp(&effect_tp, "it ").or_else(|| nom_tag_tp(&effect_tp, "they "))
    else {
        return Vec::new();
    };
    let predicate_body = predicate.original.trim();

    // CR 613.1f: parse the whole predicate ("has first strike and must be
    // blocked by a Dalek if able") into its modeled continuous modifications
    // (P/T + keyword grants). `parse_continuous_modifications` is the single
    // authority for the grant portion and merges everything it can model; it does
    // not consume combat-requirement / lure conjuncts ("must be blocked …").
    let modifications = parse_continuous_modifications(predicate_body);

    // CR 611.3a + CR 508.1a: gate the supported grant on the recipient (the
    // equipped/enchanted creature) being in the stated combat state.
    let gate = StaticCondition::RecipientMatchesFilter {
        filter: TargetFilter::Typed(TypedFilter::creature().properties(vec![combat_prop])),
    };
    let mut defs = Vec::new();
    if !modifications.is_empty() {
        defs.push(
            StaticDefinition::continuous()
                .affected(affected.clone())
                .modifications(modifications)
                .condition(gate.clone())
                .description(description.to_string()),
        );
    }

    // CR 613.1f: identify conjuncts NOT covered by the grant above — the
    // combat-requirement / lure conjuncts. Strip a leading verb ("has "/"have ")
    // and split the conjunction; a conjunct that `parse_continuous_modifications`
    // (with the verb re-attached) cannot model is a residual to classify below.
    let body_lower = predicate_body.to_lowercase();
    let list_input = nom_tag_lower(predicate_body, &body_lower, "has ")
        .or_else(|| nom_tag_lower(predicate_body, &body_lower, "have "))
        .unwrap_or(predicate_body);
    let mut residual_conjuncts: Vec<String> = Vec::new();
    for part in split_keyword_list(list_input.trim().trim_end_matches('.')) {
        let conjunct = part.trim();
        if conjunct.is_empty() {
            continue;
        }
        let conjunct_lower = conjunct.to_lowercase();
        // A conjunct that carries its own grant verb keeps that verb; a bare
        // keyword conjunct is re-parsed as a grant only when re-prefixed with
        // "has ". If neither form yields a continuous modification, it is a
        // requirement/lure residual.
        let grant_probe = if parse_grant_conjunct_verb(&conjunct_lower).is_ok() {
            conjunct.to_string()
        } else {
            format!("has {conjunct}")
        };
        if parse_continuous_modifications(&grant_probe).is_empty() {
            residual_conjuncts.push(conjunct.to_string());
        }
    }

    for residual_text in residual_conjuncts {
        // CR 508.1d / CR 509.1c / CR 701.15b: A conjunct `push_grant_clause_modifications`
        // can't model may still be a recognized combat REQUIREMENT ("must be blocked
        // if able", "attacks each combat if able", "is goaded"). Recover it via the
        // rule-static predicate combinator and emit a sibling rule-static gated on the
        // same combat condition — modeled, not an `Unimplemented` residual. (The
        // FILTERED "must be blocked by a Dalek if able" form is handled by the typed
        // `MustBeBlocked { by }` branch below, not this bare-form combinator.)
        let residual_lower = residual_text.to_lowercase();
        if let Ok((rest, predicate)) =
            all_consuming(parse_rule_static_predicate_nom).parse(residual_lower.trim())
        {
            let _ = rest;
            let mut companion =
                lower_rule_static(predicate, None, affected.clone(), &residual_text);
            companion.condition = Some(gate.clone());
            defs.push(companion);
            continue;
        }

        // CR 509.1c: the FILTERED "must be blocked by <quality> if able" conjunct
        // (Ace's Baseball Bat: "must be blocked by a Dalek if able") lowers to the
        // typed `MustBeBlocked { by: Some(filter) }` requirement, gated on the same
        // combat condition as the grant (so it inherits the "as long as ~ is
        // attacking" gate). Modeled, not an `Unimplemented` residual.
        if let Some(filter) = parse_must_be_blocked_by_filter(&residual_lower) {
            defs.push(
                StaticDefinition::new(StaticMode::MustBeBlocked { by: Some(filter) })
                    .affected(affected.clone())
                    .condition(gate.clone())
                    .description(residual_text.clone()),
            );
            continue;
        }

        // CR 509.1c: surface the still-unmodeled conjunct as an `Effect::Unimplemented`
        // residual carried in a `GrantAbility` modification so coverage flags it and
        // the swallow check defers (see fn-level note). The stable category key
        // groups the gap in coverage; the raw conjunct text is the diagnostic.
        defs.push(attached_grant_unmodeled_conjunct_residual(
            affected.clone(),
            &residual_text,
        ));
    }

    defs
}

/// CR 506.5 + CR 509.1b + CR 611.3a: Inverted attached-subject evasion gated
/// on the host creature's live combat state — "As long as enchanted/equipped
/// creature is attacking alone, it can't be blocked." The restriction belongs
/// to the attached host, not the Aura/Equipment source. Reuses the canonical
/// evasion classifier and the same recipient gate as attached combat grants.
pub(crate) fn try_parse_inverted_attached_combat_evasion(
    split: &InvertedSplit,
    description: &str,
) -> Option<StaticDefinition> {
    let condition_lower = split.condition_text.to_lowercase();
    let (rest, (affected, combat_prop)) =
        nom_condition::parse_attached_subject_combat_state(&condition_lower).ok()?;
    if !rest.trim().is_empty() {
        return None;
    }

    let effect_lower = split.effect_text.to_lowercase();
    let effect_tp = TextPair::new(&split.effect_text, &effect_lower);
    let predicate = nom_tag_tp(&effect_tp, "it ").or_else(|| nom_tag_tp(&effect_tp, "they "))?;
    let (mode, evasion_condition) = super::evasion::cant_be_blocked_mode(predicate.lower.trim())?;

    let recipient_gate = StaticCondition::RecipientMatchesFilter {
        filter: TargetFilter::Typed(TypedFilter::creature().properties(vec![combat_prop])),
    };
    let condition = match evasion_condition {
        Some(evasion_condition) => StaticCondition::And {
            conditions: vec![recipient_gate, evasion_condition],
        },
        None => recipient_gate,
    };

    Some(
        StaticDefinition::new(mode)
            .affected(affected)
            .condition(condition)
            .description(description.to_string()),
    )
}

fn parse_grant_conjunct_verb(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag("gets "),
            tag("get "),
            tag("has "),
            tag("have "),
            tag("gains "),
            tag("gain "),
        )),
    )
    .parse(input)
}

/// Parse the attached-subject qualifier of an inverted grant
/// ("enchanted/equipped creature is `<characteristic>`") into the `affected`
/// `TargetFilter` for the enchanted/equipped permanent.
///
/// Delegates to the canonical attached-subject predicate machinery
/// (`oracle_nom::condition::parse_attached_subject_is_filter`) so the full
/// characteristic class is covered — color (`HasColor`), type/subtype, and the
/// `legendary`/`basic` supertypes — not just `legendary`. Previously only
/// `"creature is legendary"` was recognized; every other characteristic fell
/// through to the generic inverted rewrite, which left `affected = SelfRef`
/// (the Aura/Equipment itself), so the grant never reached the host (#2818).
pub(crate) fn parse_attached_subject_qualifier(condition_lower: &str) -> Option<TargetFilter> {
    let (rest, filter) =
        crate::parser::oracle_nom::condition::parse_attached_subject_is_filter(condition_lower)
            .ok()?;
    if !rest.trim().is_empty() {
        return None;
    }
    Some(filter)
}

/// CR 608.2c + CR 611.3a: Does this condition bind an ATTACHED subject
/// ("enchanted creature", "equipped permanent", …) anywhere within it?
///
/// Used as a FAIL-CLOSED guard by the bare self-referential combat-requirement
/// branch in `parse_static_line_multi_dispatch`. CR 608.2c directs that a card's
/// text be read as a whole with the rules of English applied, rather than clause
/// by clause — so the pronoun "it" in the effect clause binds to its English
/// antecedent, the enchanted/equipped permanent, NOT to the Aura/Equipment
/// itself. (The same inference is already relied on by `parse_static_line_multi`'s
/// attached-scope rebind, which cites 608.2c for exactly this.) Binding that
/// clause to `TargetFilter::SelfRef` would put the requirement on the wrong
/// object.
///
/// LIVE PAPER REGRESSION THIS PREVENTS — Ray of Frost (afr):
///   "As long as enchanted creature is red, it loses all abilities."
/// Both legs type: the condition fully consumes (`oracle_nom::condition`'s
/// `test_attached_object_is_color_condition`) and "loses all abilities" is a
/// `RuleStaticPredicate::LoseAllAbilities`. The branch runs BEFORE the consumer
/// that correctly claims this line today (`try_parse_inverted_attached_subject_grant`
/// via the `parse_static_line_inner` fallback), so without this gate the branch
/// would win the race and strip the AURA's own abilities (Flash, Enchant, its ETB
/// trigger, its untap-prevention static) instead of the enchanted creature's.
/// Dog Umbra (mh3) is the MID-STRING member ("as long as another player controls
/// enchanted creature, it can't attack or block"), which is why this is a
/// word-boundary SCAN and not a prefix peek.
///
/// DEFER: deriving the correct `affected` here (as
/// `try_parse_inverted_attached_subject_grant` does via
/// `parse_attached_subject_qualifier`) is NOT done, because that machinery's
/// `Source*` collapse for attached prefixes is a suspected latent bug pending a
/// dedicated audit + recipient-gating pass — see the DEFER note on
/// `oracle_nom::condition::parse_source_subject`. Until that audit lands, this
/// class is left UNCLAIMED (today's behavior) rather than claimed incorrectly.
///
/// Word-boundary scan (not a substring `contains`): the combinator is tried at
/// each word start, so it matches complete attached-subject phrases only, and it
/// finds them mid-string as well as at the prefix. Note `tag("equipped ")`
/// carries a TRAILING SPACE, so the predicate-adjective form "~ is equipped"
/// (Enkira) does NOT match and is correctly still claimed.
///
/// KNOWN, CURRENTLY-HARMLESS OVER-DECLINE: the trailing space spares a predicate
/// adjective only at END OF STRING. It does NOT spare a SELF-referential condition
/// where the adjective is followed by more words — "~ is enchanted or equipped"
/// (Novice Knight) and "~ is enchanted by exactly one Aura" (Timber Paladin) both
/// put a space after "enchanted" and therefore MATCH, even though "it" there
/// correctly IS self. This is accepted, not a defect to route around: zero live
/// impact, because no such card carries a BARE `RuleStaticPredicate` effect clause
/// — Novice Knight grants "can attack as though it didn't have defender", Timber
/// Paladin sets base P/T — so `all_consuming` declines them BEFORE this gate is
/// ever consulted. (The bare-adjective forms "~ is enchanted" — Pillar of War,
/// Freewind Equenaut — are at end of string and are correctly spared, exactly like
/// Enkira.) If a future printing pairs a multi-word self-referential
/// "is enchanted …" condition with a bare rule-static predicate, THAT is the point
/// to narrow this gate — not before.
pub(crate) fn condition_binds_attached_subject(condition_lower: &str) -> bool {
    let mut remaining = condition_lower.trim_start();
    while !remaining.is_empty() {
        if alt((
            tag::<_, _, OracleError<'_>>("enchanted "),
            tag::<_, _, OracleError<'_>>("equipped "),
        ))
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

/// CR 113.6b: Whether `filter` scopes to cards you own/control in `zone` — the
/// zone a granted cast keyword functions from. Generalized from the
/// graveyard-only predicate so the same shape validates hand grants (foretell,
/// miracle) against `Zone::Hand`.
pub(crate) fn target_filter_is_your_zone(filter: &TargetFilter, zone: Zone) -> bool {
    match filter {
        TargetFilter::Typed(tf) => {
            tf.controller == Some(ControllerRef::You)
                && tf
                    .properties
                    .iter()
                    .any(|prop| matches!(prop, FilterProp::InZone { zone: z } if *z == zone))
        }
        TargetFilter::Or { filters } => filters.iter().all(|f| target_filter_is_your_zone(f, zone)),
        _ => false,
    }
}

/// Thin wrapper preserving the graveyard-specific call sites (no churn) —
/// delegates to the generalized `target_filter_is_your_zone`.
pub(crate) fn target_filter_is_your_graveyard(filter: &TargetFilter) -> bool {
    target_filter_is_your_zone(filter, Zone::Graveyard)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GrantedCastKeywordKind {
    Flashback,
    Escape,
    Mayhem,
    Scavenge,
    Encore,
    /// CR 702.143a: Foretell functions from hand (Dream Devourer grant).
    Foretell,
    /// CR 702.94a: Miracle functions from hand (Aminatou, Veil Piercer grant).
    Miracle,
    /// CR 702.128a: Naktamun ("Each creature card in your graveyard has
    /// embalm. Its embalm cost is equal to its mana cost.") — the runtime
    /// resolver (`resolve_self_cost_graveyard_activated_keyword`) already
    /// concretizes `Keyword::Embalm(EmbalmCost::Mana(SelfManaCost))`; this was
    /// a pure parser-recognition gap.
    Embalm,
}

impl GrantedCastKeywordKind {
    pub(crate) fn matches_keyword(self, keyword: &Keyword) -> bool {
        match self {
            GrantedCastKeywordKind::Flashback => {
                keyword.kind() == crate::types::keywords::KeywordKind::Flashback
            }
            GrantedCastKeywordKind::Escape => {
                keyword.kind() == crate::types::keywords::KeywordKind::Escape
            }
            // CR 702.187b: Green Goblin grants Mayhem to graveyard cards.
            GrantedCastKeywordKind::Mayhem => {
                keyword.kind() == crate::types::keywords::KeywordKind::Mayhem
            }
            // CR 702.97 (Scavenge) / CR 702.141 (Encore) / CR 702.128 (Embalm):
            // activated graveyard keywords share `KeywordKind::Unknown`, so
            // match the variant directly.
            GrantedCastKeywordKind::Scavenge => matches!(keyword, Keyword::Scavenge(_)),
            GrantedCastKeywordKind::Encore => matches!(keyword, Keyword::Encore(_)),
            GrantedCastKeywordKind::Embalm => matches!(keyword, Keyword::Embalm(_)),
            // CR 702.143a / CR 702.94a: hand-zone cast keywords.
            GrantedCastKeywordKind::Foretell => {
                keyword.kind() == crate::types::keywords::KeywordKind::Foretell
            }
            GrantedCastKeywordKind::Miracle => {
                keyword.kind() == crate::types::keywords::KeywordKind::Miracle
            }
        }
    }

    /// CR 113.6b: The zone this granted cast keyword functions from. The gate in
    /// `keyword_grant.rs` uses it to decline zone mismatches (foretell-in-graveyard,
    /// flashback-in-hand).
    pub(crate) fn grant_zone(self) -> Zone {
        match self {
            GrantedCastKeywordKind::Flashback
            | GrantedCastKeywordKind::Escape
            | GrantedCastKeywordKind::Mayhem
            | GrantedCastKeywordKind::Scavenge
            | GrantedCastKeywordKind::Encore
            | GrantedCastKeywordKind::Embalm => Zone::Graveyard,
            GrantedCastKeywordKind::Foretell | GrantedCastKeywordKind::Miracle => Zone::Hand,
        }
    }
}

/// CR 611.3a + CR 613.4c: A continuous effect generated by a static ability
/// "isn't locked in; it applies at any given moment to whatever its text
/// indicates", so a deferred anaphoric pronoun ("it" / "them" / "him" / "her")
/// in a per-recipient continuous static names **the object currently receiving
/// the effect**.
///
/// `parse_counter_object_scope` (`oracle_nom/quantity.rs`) parks those pronouns
/// on `ObjectScope::Anaphoric` — it cannot see the enclosing static — and this
/// pass binds each one once the affected set is known. Binding is **per
/// quantity**, keyed on the scope the parser recorded for that individual
/// counter read, so a static that reads counters on `~` AND on its recipient
/// keeps both referents: the explicit `Source` read is never touched. The
/// counter-kind census of a pronoun ("for each kind of counter on it") reaches
/// this pass as a `SelfRef` placeholder — from the anthem / continuous route's
/// deferred entry, or from a combat tax on the source permanent itself — and is
/// bound by the same pass (see `bind_anaphoric_counter_ref`).
///
/// This is the quantity-axis twin of `StaticCondition::RecipientHasCounters`
/// (the recipient analog of `HasCounters` on the condition axis) — the two
/// axes now agree on what the pronoun in "…counters on it" refers to.
///
/// Toxrill, the Corrosive ("Creatures you don't control get -1/-1 for each
/// slime counter on them"), Clamavus, Thelon of Havenwood, Luxior, Giada's Gift
/// and Spark Rupture all scaled off the source's counters — always zero — so
/// the modification never applied. The Door of Destinies / Joraga Warcaller /
/// Lion Sash class writes "…counter on ~", parses to `Source`, and is
/// structurally unreachable from here.
pub(crate) fn bind_counter_anaphor_to_recipient(def: &mut StaticDefinition) {
    // CR 611.3a: the anaphor names whatever the static's text indicates — each
    // affected object for a per-recipient static, and the source itself when the
    // static's subject IS the object printing it (Earthen Goo, Myr Prototype).
    // Binding it here in both directions means the referent is always concrete
    // by the time the definition leaves the parser.
    let bound = if affected_names_the_source(def.affected.as_ref()) {
        ObjectScope::Source
    } else {
        ObjectScope::Recipient
    };
    for modification in def.modifications.iter_mut() {
        if let Some(value) = continuous_modification_dynamic_quantity_mut(modification) {
            bind_anaphoric_counters(value, bound);
        }
    }
    // CR 118.12: a combat tax carries its per-counter magnitude in the static's
    // `UnlessPay` condition rather than in a modification (Myr Prototype:
    // "~ can't attack or block unless you pay {1} for each +1/+1 counter on
    // it"). Same referent rule, so bind it from the same authority — a
    // self-referential subject re-binds to `Source` (leaving that AST exactly as
    // it was), while a per-recipient tax scales off each attacker's own
    // counters.
    if let Some(condition) = def.condition.as_mut() {
        bind_anaphoric_counters_in_condition(condition, bound);
    }
}

/// CR 118.12 + CR 608.2k: Bind deferred counter anaphors inside a static's
/// condition tree. Recurses through the boolean combinators so a tax nested in
/// an `And`/`Or`/`Not` is reached, mirroring `find_unless_pay`'s traversal.
fn bind_anaphoric_counters_in_condition(cond: &mut StaticCondition, bound: ObjectScope) {
    match cond {
        StaticCondition::UnlessPay { scaling, .. } => match scaling {
            crate::types::ability::UnlessPayScaling::PerQuantityRef { quantity }
            | crate::types::ability::UnlessPayScaling::PerAffectedAndQuantityRef { quantity }
            | crate::types::ability::UnlessPayScaling::PerAffectedWithRef { quantity } => {
                bind_anaphoric_counter_ref(quantity, bound)
            }
            crate::types::ability::UnlessPayScaling::Flat
            | crate::types::ability::UnlessPayScaling::PerAffectedCreature => {}
        },
        StaticCondition::And { conditions } | StaticCondition::Or { conditions } => conditions
            .iter_mut()
            .for_each(|c| bind_anaphoric_counters_in_condition(c, bound)),
        StaticCondition::Not { condition } => {
            bind_anaphoric_counters_in_condition(condition, bound)
        }
        _ => {}
    }
}

/// CR 608.2k: The leaf binder — retargets a deferred counter anaphor and leaves
/// every other `QuantityRef` and every already-bound scope untouched.
///
/// Two pronoun forms reach it. The counter COUNT ("for each +1/+1 counter on
/// it") parks the pronoun on `ObjectScope::Anaphoric`. The counter-KIND census
/// ("for each kind of counter on it/them") arrives as `SelfRef`: the
/// placeholder the anthem / continuous route's deferred entry
/// (`oracle_quantity::parse_for_each_clause_deferred`) emits for a pronoun of
/// either number, or a combat tax's census, which `parse_combat_tax_body` reads
/// only for a tax on the source permanent itself (so it stays `SelfRef`). Every
/// other entry declines the pronoun census, and an explicit "~" is declined by
/// every census entry.
///
/// CR 611.3a + CR 613.4c: a self-scoped static keeps `SelfRef` (the pronoun
/// names the source). In a per-recipient static the pronoun names each affected
/// object, so the census is rebound to the identity filter that follows the
/// recipient (`FilterProp::Another` is recipient-relative while a recipient is
/// bound, `game::filter`). The rebound filter is no longer `SelfRef`, so a second
/// lowering pass leaves it untouched.
fn bind_anaphoric_counter_ref(qty: &mut QuantityRef, bound: ObjectScope) {
    match qty {
        QuantityRef::CountersOn { scope, .. } if *scope == ObjectScope::Anaphoric => {
            *scope = bound;
        }
        QuantityRef::DistinctCounterKindsAmong { filter }
            if bound == ObjectScope::Recipient && matches!(filter, TargetFilter::SelfRef) =>
        {
            *filter =
                TargetFilter::Typed(TypedFilter::permanent().properties(vec![FilterProp::Not {
                    prop: Box::new(FilterProp::Another),
                }]));
        }
        _ => {}
    }
}

/// CR 613.4c: True when a continuous static's affected set is the ability's own
/// source, making "recipient" and "source" the same object. An absent filter is
/// the engine's self-scoped default: `StaticDefinition.affected` is `None` for
/// a static that modifies only the object printing it, so it is treated exactly
/// like an explicit `SelfRef` here rather than as an unknown, unbounded set.
fn affected_names_the_source(affected: Option<&TargetFilter>) -> bool {
    matches!(affected, None | Some(TargetFilter::SelfRef))
}

/// Mutable mirror of `game::quantity::continuous_modification_dynamic_quantity`.
/// Enumerated without a wildcard for the same reason the immutable twin is: a
/// future `QuantityExpr`-carrying variant must force a decision in both.
fn continuous_modification_dynamic_quantity_mut(
    m: &mut ContinuousModification,
) -> Option<&mut QuantityExpr> {
    match m {
        ContinuousModification::SetDynamicPower { value }
        | ContinuousModification::SetDynamicToughness { value }
        | ContinuousModification::SetPowerDynamic { value }
        | ContinuousModification::SetToughnessDynamic { value }
        | ContinuousModification::AddDynamicPower { value }
        | ContinuousModification::AddDynamicToughness { value }
        | ContinuousModification::AddDynamicKeyword { value, .. } => Some(value),
        ContinuousModification::AddCounterOnEnter { .. }
        | ContinuousModification::SetStartingLoyalty { .. }
        | ContinuousModification::CopyValues { .. }
        // CR 707.2c (Metamorphic Alteration): inert copy marker — no dynamic quantity.
        | ContinuousModification::CopyChosen
        | ContinuousModification::SetName { .. }
        | ContinuousModification::SetTextName { .. }
        | ContinuousModification::AddPower { .. }
        | ContinuousModification::AddToughness { .. }
        | ContinuousModification::SetPower { .. }
        | ContinuousModification::SetToughness { .. }
        | ContinuousModification::AddKeyword { .. }
        | ContinuousModification::AddKeywordWithDerivedCost { .. }
        | ContinuousModification::RemoveKeyword { .. }
        | ContinuousModification::GrantAbility { .. }
        | ContinuousModification::GrantAllActivatedAbilitiesOf { .. }
        | ContinuousModification::GrantAllTriggeredAbilitiesOf { .. }
        | ContinuousModification::GrantTrigger { .. }
        | ContinuousModification::RemoveAllAbilities
        // CR 613.1f: a printed-slot index leaf — no nested definition,
        // quantity or anaphor to descend into.
        | ContinuousModification::RemoveSourceAbility { .. }
        | ContinuousModification::AddType { .. }
        | ContinuousModification::RemoveType { .. }
        | ContinuousModification::AddSubtype { .. }
        | ContinuousModification::RemoveSubtype { .. }
        | ContinuousModification::SetCardTypes { .. }
        | ContinuousModification::RemoveAllSubtypes { .. }
        | ContinuousModification::AddAllCreatureTypes
        | ContinuousModification::AddAllBasicLandTypes
        | ContinuousModification::AddAllLandTypes
        | ContinuousModification::AddChosenSubtype { .. }
        | ContinuousModification::AddChosenColor { .. }
        | ContinuousModification::RemoveChosenKeyword
        | ContinuousModification::AddChosenKeyword
        | ContinuousModification::SetColor { .. }
        | ContinuousModification::AddColor { .. }
        | ContinuousModification::AddStaticMode { .. }
        | ContinuousModification::GrantStaticAbility { .. }
        // Granted object-hosted replacement: no dynamic magnitude.
        | ContinuousModification::GrantReplacement { .. }
        | ContinuousModification::SwitchPowerToughness
        | ContinuousModification::AssignDamageFrom { .. }
        | ContinuousModification::AssignDamageAsThoughUnblocked
        | ContinuousModification::AssignNoCombatDamage
        | ContinuousModification::ChangeController
        // Scalar designation payload: no quantity to extract.
        | ContinuousModification::ChangeControllerToDesignation { .. }
        | ContinuousModification::SetBasicLandType { .. }
        | ContinuousModification::SetChosenBasicLandType
        | ContinuousModification::SetChosenName
        | ContinuousModification::SubstituteTextWord { .. }
        | ContinuousModification::RetainPrintedTriggerFromSource { .. }
        | ContinuousModification::RetainPrintedAbilityFromSource { .. }
        | ContinuousModification::RetainAllOtherAbilitiesFromSource
        | ContinuousModification::AddSupertype { .. }
        | ContinuousModification::RemoveSupertype { .. }
        | ContinuousModification::RemoveManaCost => None,
    }
}

/// CR 608.2k: Bind every **deferred** counter anaphor in a dynamic magnitude to
/// `bound`. Mirrors `rebind_anaphoric_object_scope` (`oracle_effect/mod.rs`),
/// the effect-side authority for the same pronoun, and touches only the pronoun
/// forms `bind_anaphoric_counter_ref` names — an explicit `Source` (`~`) or
/// `Target` ("that creature") counter read in the same expression keeps its own
/// referent.
fn bind_anaphoric_counters(expr: &mut QuantityExpr, bound: ObjectScope) {
    match expr {
        QuantityExpr::Ref { qty } => bind_anaphoric_counter_ref(qty, bound),
        QuantityExpr::Fixed { .. } => {}
        QuantityExpr::DivideRounded { inner, .. }
        | QuantityExpr::Offset { inner, .. }
        | QuantityExpr::ClampMin { inner, .. }
        | QuantityExpr::Multiply { inner, .. } => bind_anaphoric_counters(inner, bound),
        QuantityExpr::UpTo { max } => bind_anaphoric_counters(max, bound),
        QuantityExpr::Power { exponent, .. } => bind_anaphoric_counters(exponent, bound),
        QuantityExpr::Difference { left, right } => {
            bind_anaphoric_counters(left, bound);
            bind_anaphoric_counters(right, bound);
        }
        QuantityExpr::Sum { exprs } | QuantityExpr::Max { exprs } => exprs
            .iter_mut()
            .for_each(|e| bind_anaphoric_counters(e, bound)),
    }
}

/// CR 113.6 + CR 113.6b: When a static ability's condition asserts the source
/// is in a non-battlefield zone (e.g., "as long as this card is in your
/// graveyard"), that zone is an opt-in functional zone for the static. This
/// mirrors `self_recursion_trigger_zone` for `TriggerDefinition.trigger_zones`.
///
/// Walks the `StaticCondition` tree and collects every `SourceInZone { zone }`
/// it can reach. For a single non-battlefield reference (Anger-class), the
/// resulting `active_zones` is `[Zone]` — `Battlefield` is the CR 113.6 default
/// and only needs to be listed when the condition is a disjunction that names
/// multiple zones (Eminence: "in the command zone or on the battlefield").
/// When ALL collected zones happen to be `Battlefield`, `active_zones` is left
/// empty so the standard battlefield-default applies.
///
/// CR 113.6c: an ability that states which zones it doesn't function in
/// functions everywhere except the specified zones, so a negated source-zone
/// expression ("as long as ~ isn't on the battlefield") declares every zone in
/// which the negation can hold, not the zones it names. A negation that also
/// tests a non-zone leaf declares the conservative superset of zones the
/// source's zone alone does not rule out; runtime condition evaluation then
/// decides each zone. A negation whose truth never depends on the source's
/// zone states no zones and keeps the battlefield default.
pub(crate) fn populate_active_zones_from_condition(def: &mut StaticDefinition) {
    let mut zones: Vec<Zone> = Vec::new();
    if let Some(cond) = def.condition.as_ref() {
        collect_source_in_zones(cond, &mut zones);
    }
    // Deduplicate while preserving order.
    zones.dedup();
    // If the only reference was Battlefield, fall back to the empty/default
    // representation (CR 113.6) — adding `[Battlefield]` explicitly is
    // semantically identical but would diverge from existing tests that
    // assume `active_zones.is_empty()` for pure-battlefield statics.
    if zones.len() == 1 && zones[0] == Zone::Battlefield {
        zones.clear();
    }
    // Don't clobber an explicitly-set active_zones: upstream callers may pin
    // non-battlefield zones directly on the StaticDefinition (e.g. hand-zone
    // statics) and the condition-derived inference should only fill in zones
    // when nothing has been specified.
    if !zones.is_empty() && def.active_zones.is_empty() {
        def.active_zones = zones;
    }
}

/// CR 113.6b + CR 113.6c: the zones a conditioned static functions in are every
/// zone in which the source's zone alone does not make its condition false (a
/// conservative superset); runtime evaluation of the full condition decides
/// each one. A condition whose truth never depends on the source's zone states
/// no zones, keeping the battlefield default. Zones the condition names come
/// first, in written order ("in the command zone or on the battlefield"), then
/// any other possible zone in `Zone::ALL` order.
pub(crate) fn collect_source_in_zones(
    cond: &StaticCondition,
    out: &mut Vec<crate::types::zones::Zone>,
) {
    let truths = Zone::ALL.map(|zone| (zone, source_zone_truth(cond, Some(zone))));
    if truths
        .iter()
        .all(|(_, truth)| *truth == SourceZoneTruth::Undetermined)
    {
        return;
    }
    let possible = |zone: Zone| {
        truths
            .iter()
            .any(|(candidate, truth)| *candidate == zone && *truth != SourceZoneTruth::False)
    };
    let mut named = Vec::new();
    collect_named_zones(cond, &mut named);
    for zone in named.into_iter().chain(Zone::ALL) {
        if possible(zone) && !out.contains(&zone) {
            out.push(zone);
        }
    }
}

/// CR 113.6b + CR 113.6c: separate the zones a printed gate says its ability
/// functions in from the game-state condition it also states, for an ability
/// whose definition carries the two apart (`ReplacementDefinition::active_zones`
/// and its `condition`). A conjunct states zones when the source's zone alone
/// decides it in every zone. A conjunct that mixes a zone test with a game-state
/// test ("in your graveyard or it's your turn") is not split: it stays in the
/// residual condition for the caller to accept or decline.
///
/// `None` when the stated zones contradict each other, so the ability would
/// function nowhere.
pub(crate) fn split_functional_zones(
    condition: StaticCondition,
) -> Option<(Vec<Zone>, Option<StaticCondition>)> {
    let conjuncts = match condition {
        StaticCondition::And { conditions } => conditions,
        single => vec![single],
    };
    let (zone_statements, mut state): (Vec<_>, Vec<_>) =
        conjuncts.into_iter().partition(|conjunct| {
            Zone::ALL.iter().all(|&zone| {
                source_zone_truth(conjunct, Some(zone)) != SourceZoneTruth::Undetermined
            })
        });
    let residual = match state.len() {
        0 => None,
        1 => state.pop(),
        _ => Some(StaticCondition::And { conditions: state }),
    };
    if zone_statements.is_empty() {
        return Some((Vec::new(), residual));
    }
    let mut zones = Vec::new();
    collect_source_in_zones(
        &StaticCondition::And {
            conditions: zone_statements,
        },
        &mut zones,
    );
    (!zones.is_empty()).then_some((zones, residual))
}

// An unqualified object type denotes a battlefield permanent. Keep the
// default only if the properties allow it and name no other zone.
pub(crate) fn properties_allow_only_battlefield(properties: &[FilterProp]) -> bool {
    properties.iter().all(|prop| {
        prop_zone_truth(prop, Some(Zone::Battlefield)) != SourceZoneTruth::False
            && !filter_prop_names_non_battlefield_zone(prop)
    })
}

/// CR 702.5 + CR 702.6 + CR 613.4c: Shared subject dispatch for attached-subject
/// grant lines ("enchanted creature ...", "equipped creature ...", etc.).
///
/// Returns the `EnchantedBy`/`EquippedBy` `TargetFilter` plus the remaining
/// predicate (the original-case slice after the subject prefix), or `None` when
/// the line has no recognized attached-subject prefix. Longest-prefix-first so
/// "enchanted permanent " is tried before "enchanted creature " cannot win
/// erroneously — each prefix is distinct, but ordering keeps intent explicit.
///
/// "enchanted land is a " is intentionally NOT handled here; that type-changing
/// branch has its own dedicated dispatch in `parse_static_line_inner`.
pub(crate) fn attached_subject_filter<'a>(tp: &TextPair<'a>) -> Option<(TargetFilter, &'a str)> {
    if let Some(rest) = nom_tag_tp(tp, "enchanted creature ") {
        return Some((
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::EnchantedBy])),
            rest.original,
        ));
    }
    if let Some(rest) = nom_tag_tp(tp, "enchanted permanent ") {
        return Some((
            TargetFilter::Typed(TypedFilter::permanent().properties(vec![FilterProp::EnchantedBy])),
            rest.original,
        ));
    }
    if let Some(rest) = nom_tag_tp(tp, "enchanted land ") {
        return Some((
            TargetFilter::Typed(TypedFilter::land().properties(vec![FilterProp::EnchantedBy])),
            rest.original,
        ));
    }
    if let Some(rest) = nom_tag_tp(tp, "equipped creature ") {
        return Some((
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::EquippedBy])),
            rest.original,
        ));
    }
    // An Equipment that can attach to a non-creature permanent (e.g. Luxior,
    // Giada's Gift equips a planeswalker) addresses the "equipped permanent" —
    // the widest attached-Equipment subject. Mirrors the "enchanted permanent"
    // arm above with `EquippedBy`.
    if let Some(rest) = nom_tag_tp(tp, "equipped permanent ") {
        return Some((
            TargetFilter::Typed(TypedFilter::permanent().properties(vec![FilterProp::EquippedBy])),
            rest.original,
        ));
    }
    None
}

/// CR 605.1a: Match the mana-ability exemption suffix `" unless they're mana
/// abilities"` / `" that aren't mana abilities"` with either the ASCII (`'`) or
/// typographic (U+2019) apostrophe.
///
/// MTGJSON oracle text carries the U+2019 form, and there is no global apostrophe
/// normalization in the parser pipeline — which is exactly why the `can't be
/// activated` predicate combinators already dual-branch (see
/// `parse_activation_compound_tail` and `evasion::try_split_and_cant_activate_abilities`).
/// The exemption suffix must accept both glyphs too, or a U+2019 printing silently
/// loses the carve-out and the runtime wrongly blocks mana abilities that CR 605.1a
/// requires to stay activatable. Single authority shared by every "can't be
/// activated" / "can't ... activate abilities" / "cost {N} more to activate"
/// exemption site.
pub(crate) fn parse_mana_ability_exemption_suffix(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            alt((
                value(
                    (),
                    (
                        tag(" unless they"),
                        nom_condition::parse_apostrophe_re,
                        tag(" "),
                    ),
                ),
                value(
                    (),
                    (
                        tag(" that aren"),
                        nom_condition::parse_apostrophe,
                        tag("t "),
                    ),
                ),
            )),
            tag("mana abilities"),
        ),
    )
    .parse(input)
}

/// CR 602.5: The bare `can't be activated` predicate, tolerant of both the ASCII
/// (`'`) and typographic (U+2019) apostrophe. Companion of
/// `parse_mana_ability_exemption_suffix` — the single authority every activation
/// prohibition predicate routes through, since there is no global apostrophe
/// normalization in the parser pipeline.
pub(crate) fn parse_cant_be_activated_predicate(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((tag("can't be activated"), tag("can\u{2019}t be activated"))),
    )
    .parse(input)
}

/// CR 602.5: The `activated abilities can't be activated` predicate phrase,
/// dual-apostrophe. Composes the fixed `"activated abilities "` lead with the
/// shared `parse_cant_be_activated_predicate`.
pub(crate) fn parse_activated_abilities_cant_be_activated(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            tag("activated abilities "),
            parse_cant_be_activated_predicate,
        ),
    )
    .parse(input)
}

/// CR 602.5 + CR 107.5: The static-ability form of the prohibition phrase, which
/// may narrow it to abilities with the tap symbol in their costs ("activated
/// abilities with {T} in their costs can't be activated"). Yields the exemption
/// that narrowing amounts to.
pub(crate) fn parse_activation_prohibition_phrase(
    input: &str,
) -> OracleResult<'_, ActivationExemption> {
    let (input, _) = tag("activated abilities ").parse(input)?;
    let (input, tap_only) = opt(value(
        ActivationExemption::NonTapAbilities,
        tag("with {t} in their costs "),
    ))
    .parse(input)?;
    let (input, ()) = parse_cant_be_activated_predicate(input)?;
    Ok((input, tap_only.unwrap_or_default()))
}

/// CR 602.5: True if `text` contains [`parse_activation_prohibition_phrase`] — the
/// scan form used by the self-reference and compound-Aura activation-prohibition
/// gates.
pub(crate) fn contains_activated_abilities_cant_be_activated(text: &str) -> bool {
    nom_primitives::scan_preceded(text, parse_activation_prohibition_phrase).is_some()
}

/// CR 602.5: Parses the activation-prohibition tail of compound static text.
fn parse_activation_compound_tail(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            tag(", and "),
            opt(alt((tag("its "), tag("their ")))),
            parse_activation_prohibition_phrase,
            opt(parse_mana_ability_exemption_suffix),
            opt(tag(".")),
        ),
    )
    .parse(input)
}

fn rule_static_predicate_to_activation_compound_mode(
    predicate: RuleStaticPredicate,
) -> Option<StaticMode> {
    match predicate {
        RuleStaticPredicate::CantAttack => Some(StaticMode::CantAttack),
        RuleStaticPredicate::CantBlock => Some(StaticMode::CantBlock),
        RuleStaticPredicate::CantAttackOrBlock => Some(StaticMode::CantAttackOrBlock),
        RuleStaticPredicate::CantCrew => Some(StaticMode::CantCrew),
        RuleStaticPredicate::CantUntap
        | RuleStaticPredicate::CantBeActivated
        | RuleStaticPredicate::CantBeSacrificed
        | RuleStaticPredicate::MustAttack
        | RuleStaticPredicate::MustBlock
        | RuleStaticPredicate::MustBeBlocked
        | RuleStaticPredicate::Goaded
        | RuleStaticPredicate::BlockOnlyCreaturesWithFlying
        | RuleStaticPredicate::Shroud
        | RuleStaticPredicate::Hexproof
        | RuleStaticPredicate::MayLookAtTopOfLibrary
        | RuleStaticPredicate::LoseAllAbilities
        | RuleStaticPredicate::NoMaximumHandSize
        | RuleStaticPredicate::MayPlayAdditionalLand => None,
    }
}

fn parse_activation_compound_restriction_modes(predicate_lower: &str) -> Option<Vec<StaticMode>> {
    let (rest, restriction_text) = terminated(take_until(", and "), parse_activation_compound_tail)
        .parse(predicate_lower)
        .ok()?;
    if !rest.trim().is_empty() {
        return None;
    }

    let restriction_text = restriction_text.trim();
    if let Ok((_, (predicate, None))) =
        all_consuming(parse_combat_rule_static_predicate_with_defended_nom).parse(restriction_text)
    {
        return rule_static_predicate_to_activation_compound_mode(predicate).map(|mode| vec![mode]);
    }

    parse_restriction_modes(restriction_text)
}

/// The typed subject printed before a line's first "can't", or `None` when the
/// shared rule-static subject parser does not type that text.
fn combat_restriction_subject_filter(tp: &TextPair<'_>) -> Option<TargetFilter> {
    let (before, _, _) = nom_primitives::scan_preceded(tp.lower, |i: &str| {
        alt((tag::<_, _, OracleError<'_>>("can't "), tag("can\u{2019}t "))).parse(i)
    })?;
    parse_rule_static_subject_filter(tp.original.get(..before.len())?.trim())
}

/// Like `parse_static_line`, but returns all `StaticDefinition`s produced by a line.
///
/// Most lines produce zero or one static. Compound forms like
/// "All creatures attack or block each combat if able" produce two
/// (one `MustAttack`, one `MustBlock`). Callers that push into a `Vec`
/// should prefer this over `parse_static_line` to avoid silently dropping modes.
pub fn parse_static_line_multi(text: &str) -> Vec<StaticDefinition> {
    parse_static_line_multi_ir(text)
        .into_iter()
        .map(|ir| lower_static_ir(&ir))
        .collect()
}

/// IR production: like `parse_static_line_ir` but returns all `StaticIr`s
/// produced by a compound line.
pub(crate) fn parse_static_line_multi_ir(text: &str) -> Vec<StaticIr> {
    let defs = parse_static_line_multi_inner(text);
    defs.into_iter()
        .map(|definition| StaticIr {
            definition,
            source_text: text.to_string(),
            body_ir: None,
        })
        .collect()
}

/// CR 702.85c + CR 105.2: Parse a spell-cast keyword grant whose granted
/// keyword(s) are QUOTED — "<subject> spells you cast [from <zone>] [with mana
/// value N or greater] have \"<K0>[, <K1>...]\"" — into one `CastWithKeyword`
/// static per listed keyword. Repeats are preserved (Zhulodok, Void Gorger's
/// "Cascade, cascade" yields two `Cascade` grants; the runtime fires one Cascade
/// trigger per granted keyword instance, CR 702.85a). The subject filter is
/// parsed by the single authority [`super::keyword_grant::parse_spells_have_keyword`],
/// re-invoked per keyword with a reconstructed unquoted grant so every subject
/// qualifier (type, from-zone, mana-value) stays consistent with the
/// single-keyword path. A leading color-quality prefix — which that handler
/// cannot see once "spells" is consumed — is peeled here and folded into each
/// grant's affected filter, keeping a "colorless spells" grant colorless-scoped.
///
/// Declines unless the grant is quoted AND every listed token is a keyword the
/// single handler accepts, so quoted non-keyword grants (a granted triggered
/// ability) and ordinary unquoted single-keyword grants fall through to their
/// own handlers.
fn parse_spells_have_quoted_keyword_list(text: &str) -> Option<Vec<StaticDefinition>> {
    let lower = text.to_lowercase();

    // Split "<subject>" from the quoted keyword list at the grant verb + opening
    // quote. Requiring the opening quote scopes this handler to the quoted-grant
    // class and leaves unquoted single-keyword grants to `parse_spells_have_keyword`.
    // `scan_preceded` yields the post-match remainder (the keyword list), unlike
    // `scan_split_at_phrase` which returns the slice still starting at the match.
    // It scans at word boundaries and trims leading whitespace, so the grant-verb
    // tags carry no leading space; `subject` is trimmed to drop the trailing one.
    let (subject, _grant_verb, after_quote) = nom_primitives::scan_preceded(&lower, |i| {
        alt((
            tag::<_, _, OracleError<'_>>("have \""),
            tag("has \""),
            tag("gain \""),
            tag("gains \""),
        ))
        .parse(i)
    })?;
    let subject = subject.trim();

    // The keyword list runs up to the closing quote; consume the quote with a
    // combinator, after which only an optional trailing period may follow.
    let (after_close, inner) = take_until::<_, _, OracleError<'_>>("\"")
        .parse(after_quote)
        .ok()?;
    let (residue, _) = tag::<_, _, OracleError<'_>>("\"").parse(after_close).ok()?;
    if !residue.trim().trim_end_matches('.').trim().is_empty() {
        return None;
    }

    // Split the quoted list into keyword names, validating each is a keyword
    // (`parse_keyword_name`) so a quoted *ability* grant declines here.
    let inner = inner.trim().trim_end_matches('.').trim();
    let (list_rest, keyword_names) = separated_list1(
        alt((
            tag::<_, _, OracleError<'_>>(", and "),
            tag(", "),
            tag(" and "),
        )),
        nom_primitives::parse_keyword_name,
    )
    .parse(inner)
    .ok()?;
    if !list_rest.trim().is_empty() || keyword_names.is_empty() {
        return None;
    }

    // Peel an optional leading color-quality qualifier (CR 105.2). The delegated
    // subject parser only sees the text before "spells you cast", so a bare
    // "colorless"/"monocolored"/"multicolored" prefix would otherwise be dropped.
    let (subject_no_color, color_prop) = peel_color_quality_prefix(subject);

    // Delegate the subject-filter parse per keyword by re-forming an unquoted
    // single-keyword grant. Declines the whole line if any token isn't accepted.
    let mut defs = Vec::with_capacity(keyword_names.len());
    for name in keyword_names {
        let reconstructed = format!("{subject_no_color} have {name}");
        let tp = TextPair::new(&reconstructed, &reconstructed);
        let mut def = super::keyword_grant::parse_spells_have_keyword(&tp, &reconstructed)?;
        if let Some(prop) = color_prop.clone() {
            if let Some(affected) = def.affected.take() {
                def = def.affected(add_property(affected, prop));
            }
        }
        // Preserve the full printed line as the static's description.
        def = def.description(text.to_string());
        defs.push(def);
    }

    // CR 113.2c: A quoted list may REPEAT a keyword ("Cascade, cascade" —
    // CR 702.85c), but only for keywords whose duplicate cast-time instances the
    // runtime actually preserves and consumes (`Keyword::cast_merge_preserves_
    // instances` — the same authority `casting.rs::requires_per_instance_keyword`
    // gates the merge on). A duplicate of any other keyword that reaches here (e.g.
    // "Exalted, exalted" — Exalted is in KEYWORDS and functions separately by rule
    // but its cast-grant count is unconsumed) would emit two grants that
    // `merge_spell_keyword` coalesces by kind, silently under-counting. Decline the
    // whole line rather than over-claim a grammar the runtime cannot realize.
    let mut seen: Vec<&Keyword> = Vec::new();
    for def in &defs {
        let StaticMode::CastWithKeyword { keyword } = &def.mode else {
            continue;
        };
        if seen.contains(&keyword) && !keyword.cast_merge_preserves_instances() {
            return None;
        }
        seen.push(keyword);
    }

    Some(defs)
}

/// Peel a leading color-quality qualifier ("colorless"/"monocolored"/
/// "multicolored") from a lowercase subject, returning the remainder and the
/// matching `FilterProp::ColorCount` (CR 105.2). Mirrors the color-quality
/// prefixes `oracle_target` recognizes before a type word.
pub(crate) fn peel_color_quality_prefix(subject: &str) -> (&str, Option<FilterProp>) {
    alt((
        value(
            FilterProp::ColorCount {
                comparator: Comparator::EQ,
                count: 0,
            },
            tag::<_, _, OracleError<'_>>("colorless "),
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
    .parse(subject)
    .map(|(rest, prop)| (rest, Some(prop)))
    .unwrap_or((subject, None))
}

/// CR 611.3 + CR 613.1: Split a static line into its sentence segments, then
/// parse each as an independent continuous static. Returns `Some(defs)` only
/// when the line splits into 2+ segments and EVERY segment yields at least one
/// `StaticDefinition` — i.e. the line is genuinely a sequence of sibling
/// statics (dual-subject anthems and their relatives). When any segment is
/// non-static prose (or there is only one sentence) this returns `None`, so the
/// single-sentence pipeline keeps ownership of the line.
///
/// Each segment is re-entered through `parse_static_line_multi_inner` so that a
/// sentence which itself decomposes (e.g. "<grant> and can't block") still
/// emits all of its own statics. Recursion terminates because a single-sentence
/// segment produces only one `split_static_sentences` segment, which fails the
/// 2+ guard.
fn parse_multi_sentence_statics(text: &str) -> Option<Vec<StaticDefinition>> {
    let segments = split_static_sentences(text);
    if segments.len() < 2 {
        return None;
    }
    // CR 611.3a: A sentence that opens with a back-referential connector
    // ("Otherwise", "Then", "Instead") is a continuation whose meaning depends
    // on the prior clause's condition (Hunter's Blowgun's ". Otherwise, it has
    // reach." gates on `Not(<head condition>)`; the same holds for "as long
    // as"-gated alternatives). Splitting these into independent statics would
    // drop the complement condition, so defer the whole line to the dedicated
    // attached-subject / otherwise handlers downstream.
    if segments
        .iter()
        .skip(1)
        .any(|segment| segment_is_back_referential_continuation(segment))
    {
        return None;
    }
    let mut defs = Vec::new();
    let mut attached_scope: Option<TargetFilter> = None;
    for segment in &segments {
        let mut segment_defs = parse_static_line_multi_inner(segment);
        // CR 608.2c: In an Aura/Equipment, a continuation sentence whose subject is
        // the pronoun "It" refers to the enchanted/equipped creature, not the
        // Aura/Equipment object itself. Its static parses with `SelfRef` (the
        // pronoun resolves to self at the line level, with no attachment context);
        // rebind it to the attached scope the first sentence established (Spider-Man
        // No More: "Enchanted creature is a Citizen ... It has defender and loses all
        // other abilities." — the second sentence applies to the enchanted creature).
        if let Some(scope) = &attached_scope {
            if segment_subject_is_pronoun_it(segment) {
                for def in &mut segment_defs {
                    if def.affected.as_ref() == Some(&TargetFilter::SelfRef) {
                        def.affected = Some(scope.clone());
                    }
                }
            }
        } else {
            attached_scope = segment_defs
                .iter()
                .find_map(|def| {
                    def.affected
                        .as_ref()
                        .filter(|f| affected_is_attached_scope(f))
                })
                .cloned();
        }
        if segment_defs.is_empty() {
            // CR 602.5b + CR 602.5c: An "activate ... only once each turn" rider
            // carries no standalone static — it folds a once-per-turn use-restriction
            // cap into the immediately-preceding `GrantAllActivatedAbilitiesOf`
            // (Locus of Enlightenment, and any future "<grant abilities>. activate
            // those only once each turn." card). This is the shared grant-rider
            // primitive, composed with the standard grant parse — not a card hook.
            if fold_grant_cap_rider(segment, &mut defs) {
                continue;
            }
            // A non-static sentence (or one the static pipeline can't classify)
            // means this isn't a pure sibling-static line — defer the whole
            // line to the single-sentence fallback rather than emitting a
            // partial result that silently drops the unparsed sentence.
            return None;
        }
        defs.extend(segment_defs);
    }
    Some(defs)
}

/// CR 608.2c: True iff the sentence's subject is the bare pronoun "It" — an
/// Aura/Equipment continuation referring to the enchanted/equipped creature,
/// distinct from a self-name (`~`) or a typed subject.
fn segment_subject_is_pronoun_it(segment: &str) -> bool {
    // `trim_start` normalizes leading whitespace on the pre-split sentence chunk
    // and `to_lowercase` builds the TextPair lower half — both structural, not
    // dispatch. The "it " subject test itself runs through nom's `tag()` via the
    // `nom_tag_tp` bridge so the pronoun match stays on the combinator path.
    let trimmed = segment.trim_start();
    let lower = trimmed.to_lowercase();
    nom_tag_tp(&TextPair::new(trimmed, &lower), "it ").is_some()
}

/// True iff a filter is scoped to an attached object — the enchanted (Aura,
/// `EnchantedBy`) or equipped (Equipment, `EquippedBy`) creature.
fn affected_is_attached_scope(filter: &TargetFilter) -> bool {
    matches!(
        filter,
        TargetFilter::Typed(tf)
            if tf.properties.iter().any(|p| matches!(p, FilterProp::EnchantedBy | FilterProp::EquippedBy))
    )
}

/// CR 611.3a: Recognize a sentence whose leading connector binds it to the
/// preceding clause's condition rather than standing on its own. Such a sentence
/// must not be split off as an independent static.
fn segment_is_back_referential_continuation(segment: &str) -> bool {
    let lower = segment.to_lowercase();
    let result: OracleResult<'_, &str> =
        alt((tag("otherwise"), tag("instead"), tag("then "))).parse(lower.as_str());
    result.is_ok()
}

/// Split a static line on sentence boundaries (`.` followed by whitespace or
/// end-of-input), tracking `{…}` mana-symbol and quote nesting so a period
/// inside a quoted granted ability or a mana symbol never ends a sentence. Each
/// returned segment keeps its terminating period and is trimmed; empty segments
/// are dropped.
pub(crate) fn split_static_sentences(text: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut brace_depth = 0usize;
    let mut in_double_quote = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        current.push(ch);
        match ch {
            '{' if !in_double_quote => brace_depth += 1,
            '}' if !in_double_quote => brace_depth = brace_depth.saturating_sub(1),
            '"' => in_double_quote = !in_double_quote,
            // A sentence ends at a period that is followed by whitespace or
            // end-of-input. A period directly followed by a non-space (e.g. an
            // ellipsis or a decimal that MTG static text never uses) is kept
            // inside the current segment.
            '.' if brace_depth == 0
                && !in_double_quote
                && chars.peek().is_none_or(|next| next.is_whitespace()) =>
            {
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    segments.push(trimmed.to_string());
                }
                current.clear();
            }
            _ => {}
        }
    }
    let trailing = current.trim();
    if !trailing.is_empty() {
        segments.push(trailing.to_string());
    }
    segments
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TieredEntersWithAdditionalCountersPattern {
    pub counter_type: crate::types::counter::CounterType,
    pub threshold: u32,
    pub first_count: u32,
    pub otherwise_count: u32,
}

fn parse_enter_with_an_additional_counter_prefix(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag::<_, _, OracleError<'_>>("enter with an additional "),
            tag("enters with an additional "),
        )),
    )
    .parse(input)
}

fn parse_counter_carrier_pronoun(input: &str) -> OracleResult<'_, ()> {
    value((), alt((tag("it"), tag("them")))).parse(input)
}

fn parse_counter_on_phrase(input: &str) -> OracleResult<'_, ()> {
    value((), alt((tag(" counter on "), tag(" counters on ")))).parse(input)
}

fn parse_tiered_mana_value_clause(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = tag("if ").parse(input)?;
    let (input, _) = alt((tag("its"), tag("their"))).parse(input)?;
    let (input, _) = tag(" mana value is ").parse(input)?;
    Ok((input, ()))
}

fn parse_tiered_enters_with_additional_counters_predicate(
    input: &str,
) -> OracleResult<'_, TieredEntersWithAdditionalCountersPattern> {
    let (input, _) = parse_enter_with_an_additional_counter_prefix(input)?;
    let (input, counter_type) = nom_primitives::parse_strict_counter_type(input)?;
    let (input, _) = parse_counter_on_phrase(input)?;
    let (input, _) = parse_counter_carrier_pronoun(input)?;
    let (input, _) = space1.parse(input)?;
    let (input, _) = parse_tiered_mana_value_clause(input)?;
    let (input, threshold) = nom_primitives::parse_number(input)?;
    let (input, _) = space1.parse(input)?;
    let (input, _) = tag("or less.").parse(input)?;
    let (input, _) = space1.parse(input)?;
    let (input, _) = tag("otherwise,").parse(input)?;
    let (input, _) = space1.parse(input)?;
    let (input, _) = alt((tag("it enters with "), tag("they enter with "))).parse(input)?;
    let (input, otherwise_count) = nom_primitives::parse_number(input)?;
    let (input, _) = space1.parse(input)?;
    let (input, _) = tag("additional ").parse(input)?;
    let (input, otherwise_counter_type) = nom_primitives::parse_strict_counter_type(input)?;
    let (input, _) = parse_counter_on_phrase(input)?;
    let (input, _) = parse_counter_carrier_pronoun(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;

    if otherwise_counter_type != counter_type {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Verify,
        )));
    }

    Ok((
        input,
        TieredEntersWithAdditionalCountersPattern {
            counter_type,
            threshold,
            first_count: 1,
            otherwise_count,
        },
    ))
}

fn parse_tiered_enters_with_additional_counters_parts(
    tp: &TextPair<'_>,
) -> Option<(TargetFilter, TieredEntersWithAdditionalCountersPattern)> {
    let (subject_lower, predicate_lower) = nom_primitives::scan_split_at_phrase(tp.lower, |i| {
        parse_enter_with_an_additional_counter_prefix(i)
    })?;
    let (_, pattern) = all_consuming(terminated(
        parse_tiered_enters_with_additional_counters_predicate,
        space0,
    ))
    .parse(predicate_lower)
    .ok()?;

    let subject_original = tp.original[..subject_lower.len()].trim();
    let affected = parse_continuous_subject_filter(subject_original)?;
    if !filter_is_controller_you(&affected) {
        return None;
    }

    Some((affected, pattern))
}

fn cmc_filter_prop(comparator: Comparator, threshold: u32) -> Option<FilterProp> {
    Some(FilterProp::Cmc {
        comparator,
        value: QuantityExpr::Fixed {
            value: i32::try_from(threshold).ok()?,
        },
    })
}

fn parse_tiered_enters_with_additional_counters_static(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<Vec<StaticDefinition>> {
    let (base, pattern) = parse_tiered_enters_with_additional_counters_parts(tp)?;
    let le_filter = add_property(
        base.clone(),
        cmc_filter_prop(Comparator::LE, pattern.threshold)?,
    )
    .normalized();
    let gt_filter =
        add_property(base, cmc_filter_prop(Comparator::GT, pattern.threshold)?).normalized();

    Some(vec![
        StaticDefinition::new(StaticMode::EntersWithAdditionalCounters {
            counter_type: pattern.counter_type.clone(),
            count: pattern.first_count,
        })
        .affected(le_filter)
        .description(text.to_string()),
        StaticDefinition::new(StaticMode::EntersWithAdditionalCounters {
            counter_type: pattern.counter_type,
            count: pattern.otherwise_count,
        })
        .affected(gt_filter)
        .description(text.to_string()),
    ])
}

pub(crate) fn is_tiered_enters_with_additional_counters_static(lower: &str) -> bool {
    let tp = TextPair::new(lower, lower);
    parse_tiered_enters_with_additional_counters_parts(&tp).is_some()
}

pub(crate) fn parse_tiered_enters_with_additional_counters_pattern(
    lower: &str,
) -> Option<TieredEntersWithAdditionalCountersPattern> {
    let tp = TextPair::new(lower, lower);
    parse_tiered_enters_with_additional_counters_parts(&tp).map(|(_, pattern)| pattern)
}

/// CR 207.2c: An ability word is italicized flavor text with no rules meaning
/// (e.g. `Chroma`, `Metalcraft`, `Fateful hour`, and the set-specific `Protector`
/// / `Proclamator Hailer`). The subject-anchored static parsers match their
/// subject at the *start* of the line, so a leading ability-word label like
/// `"Chroma — Each creature you control gets ..."` prevents them from firing and
/// the whole static silently drops. When the ordinary dispatch classifies
/// nothing, strip a *recognized* ability-word label — whitelist-gated through the
/// shared `is_known_ability_word` authority, exactly as the token-grant path in
/// `keyword_grant.rs` does — and re-enter the dispatch once on the body.
///
/// This is a strict fallback: any line the dispatch already parses is returned
/// untouched, so no existing coverage can regress. The stripped body carries no
/// further label, so `strip_ability_word_with_name` yields `None` on the retry
/// and the recursion terminates after a single hop.
pub(crate) fn parse_static_line_multi_inner(text: &str) -> Vec<StaticDefinition> {
    let defs = parse_static_line_multi_dispatch(text);
    if !defs.is_empty() {
        return defs;
    }
    if let Some((ability_word, body)) = super::oracle_modal::strip_ability_word_with_name(text) {
        if super::oracle_modal::is_known_ability_word(&ability_word) {
            return parse_static_line_multi_dispatch(&body);
        }
    }
    defs
}

/// CR 611.3a + CR 702 (#5257 Rayami, First of the Fallen): "As long as an exiled
/// <type> card [with a <counter> counter on it] has <K0>, ~ has <K0>. The same is
/// true for <K1>, …, and <Kn>." Each listed keyword is an INDEPENDENT conditional
/// grant — the source has keyword K as long as an exiled matching card that HAS K
/// is present — so this emits one Continuous SelfRef static per keyword, gated on
/// `IsPresent { filter + WithKeyword(K) }`. The shared runtime already evaluates
/// this: `IsPresent` scans every object and `WithKeyword` reads the exiled card's
/// keywords. Modeling it as one static with a shared condition (the prior fallback
/// left the condition `Unrecognized`) made every keyword apply unconditionally.
fn parse_keyword_grant_from_exiled_object_static(text: &str) -> Option<Vec<StaticDefinition>> {
    // "As long as a[n] exiled " → the object phrase (original case for parse_type_phrase_folding).
    let lower = text.to_lowercase();
    let (_, obj) = nom_on_lower(text, &lower, |i| {
        let (i, _) = tag::<_, _, OracleError<'_>>("as long as ").parse(i)?;
        let (i, _) = alt((tag("an "), tag("a "))).parse(i)?;
        let (i, _) = tag("exiled ").parse(i)?;
        Ok((i, ()))
    })?;

    // The object type phrase; the remainder begins at " has <keyword>".
    let (base_filter, remainder) = parse_type_phrase_folding(obj);
    let TargetFilter::Typed(mut typed) = base_filter else {
        return None;
    };
    // CR 400.1: "exiled" scopes the presence check to the exile zone.
    typed
        .properties
        .push(FilterProp::InZone { zone: Zone::Exile });
    let base = typed;

    // remainder (lowercased for keyword matching): "has <K0>, ~ has <K0>. The same
    // is true for <list>." The condition keyword and the granted keyword must match.
    let rem = remainder.trim_start().to_lowercase();
    let (i, _) = tag::<_, _, OracleError<'_>>("has ")
        .parse(rem.as_str())
        .ok()?;
    let (i, k0_name) = crate::parser::oracle_nom::primitives::parse_keyword_name(i).ok()?;
    let (i, _) = tag::<_, _, OracleError<'_>>(", ").parse(i).ok()?;
    let (i, _) = alt((tag::<_, _, OracleError<'_>>("~ has "), tag("it has ")))
        .parse(i)
        .ok()?;
    let (tail, k0b_name) = crate::parser::oracle_nom::primitives::parse_keyword_name(i).ok()?;
    if k0_name != k0b_name {
        return None;
    }
    let k0: Keyword = k0_name.parse().ok()?;

    // tail: ". the same is true for <list>." (or "." / "" for a single keyword).
    let tail = tail.trim_start_matches('.').trim_start();
    let mut keywords = vec![k0];
    if !tail.is_empty() {
        keywords.extend(
            super::super::oracle_effect::sequence::try_parse_same_is_true_continuation(tail)?,
        );
    }

    // CR 611.3a: one INDEPENDENT SelfRef grant per listed keyword (per-item core).
    // Each keyword's presence check is the exiled-`<type>`-card filter (in the
    // exile zone) narrowed to cards that HAVE that keyword.
    Some(per_keyword_conditional_grants(
        &TargetFilter::SelfRef,
        keywords,
        text,
        |ki| {
            let mut tf = base.clone();
            tf.properties.push(FilterProp::WithKeyword { value: ki });
            TargetFilter::Typed(tf)
        },
    ))
}

/// CR 611.3a: Build one INDEPENDENT conditional keyword grant per listed keyword.
/// `subject` is what receives the keyword ([`TargetFilter::SelfRef`] for
/// "~"/"this creature", an `EquippedBy`/`EnchantedBy` filter for an attached
/// subject); `presence_filter_for` yields, per keyword `Ki`, the presence filter
/// for the card that must HAVE `Ki` (gating that grant on THAT keyword alone).
/// Modeling the list as one static under the first keyword's condition (the
/// observed collapse) made every keyword apply whenever ANY one matched — this is
/// the per-item seam both the exiled-`<type>`-card and source-linked callers share.
fn per_keyword_conditional_grants(
    subject: &TargetFilter,
    keywords: Vec<Keyword>,
    description: &str,
    presence_filter_for: impl Fn(Keyword) -> TargetFilter,
) -> Vec<StaticDefinition> {
    keywords
        .into_iter()
        .map(|ki| {
            let filter = presence_filter_for(ki.clone());
            StaticDefinition::continuous()
                .affected(subject.clone())
                .modifications(vec![ContinuousModification::AddKeyword { keyword: ki }])
                .condition(StaticCondition::IsPresent {
                    filter: Some(filter),
                })
                .description(description.to_string())
        })
        .collect()
}

/// CR 607.2a: linked abilities identify cards exiled with this permanent.
/// nom: the source-linked exile-pool object phrase — "a card exiled with ~|it"
/// (the pool of cards exiled *with* this permanent, not the whole exile zone).
fn parse_source_exiled_object_nom(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag::<_, _, OracleError<'_>>("a card exiled with ~"),
            tag("a card exiled with it"),
        )),
    )
    .parse(input)
}

/// CR 702.5 + CR 702.6: nom combinator for the granted SUBJECT of a same-is-true
/// keyword grant (lowercased). "~"/"it" is the source itself
/// ([`TargetFilter::SelfRef`]); "equipped/enchanted creature|permanent" is the
/// attached permanent ([`FilterProp::EquippedBy`]/[`FilterProp::EnchantedBy`],
/// mirroring [`attached_subject_filter`]). One `value(_, tag())` arm per subject;
/// the attached-subject arms precede the bare self-refs so "equipped creature" is
/// not misread. The trailing space is consumed so the remainder begins at "has".
fn parse_source_exiled_subject_nom(input: &str) -> OracleResult<'_, TargetFilter> {
    alt((
        value(
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::EquippedBy])),
            tag::<_, _, OracleError<'_>>("equipped creature "),
        ),
        value(
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::EnchantedBy])),
            tag("enchanted creature "),
        ),
        value(
            TargetFilter::Typed(TypedFilter::permanent().properties(vec![FilterProp::EquippedBy])),
            tag("equipped permanent "),
        ),
        value(
            TargetFilter::Typed(TypedFilter::permanent().properties(vec![FilterProp::EnchantedBy])),
            tag("enchanted permanent "),
        ),
        value(TargetFilter::SelfRef, tag("~ ")),
        value(TargetFilter::SelfRef, tag("it ")),
    ))
    .parse(input)
}

/// nom: "<object> has <K0>, <subject> has <K0>" — the PREFIX clause order (Eater
/// of Virtue, Death-Mask Duplicant). Returns `(subject, K0)`; the condition
/// keyword and the granted keyword must match (they are the same keyword).
fn parse_source_exiled_grant_prefix(input: &str) -> OracleResult<'_, (TargetFilter, &str)> {
    let (input, _) = tag::<_, _, OracleError<'_>>("as long as ").parse(input)?;
    let (input, _) = parse_source_exiled_object_nom(input)?;
    let (input, _) = tag(" has ").parse(input)?;
    let (input, k0a) = nom_primitives::parse_keyword_name(input)?;
    let (input, _) = tag(", ").parse(input)?;
    let (input, subject) = parse_source_exiled_subject_nom(input)?;
    let (input, _) = tag("has ").parse(input)?;
    let (input, k0b) = nom_primitives::parse_keyword_name(input)?;
    if k0a != k0b {
        return Err(super::oracle_nom::error::oracle_err(input));
    }
    Ok((input, (subject, k0a)))
}

/// nom: "<subject> has <K0> as long as <object> has <K0>" — the POSTFIX clause
/// order (Urborg Scavengers). Returns `(subject, K0)`.
fn parse_source_exiled_grant_postfix(input: &str) -> OracleResult<'_, (TargetFilter, &str)> {
    let (input, subject) = parse_source_exiled_subject_nom(input)?;
    let (input, _) = tag::<_, _, OracleError<'_>>("has ").parse(input)?;
    let (input, k0a) = nom_primitives::parse_keyword_name(input)?;
    let (input, _) = tag(" as long as ").parse(input)?;
    let (input, _) = parse_source_exiled_object_nom(input)?;
    let (input, _) = tag(" has ").parse(input)?;
    let (input, k0b) = nom_primitives::parse_keyword_name(input)?;
    if k0a != k0b {
        return Err(super::oracle_nom::error::oracle_err(input));
    }
    Ok((input, (subject, k0a)))
}

/// CR 611.3a + CR 607.2a (Eater of Virtue, Death-Mask Duplicant, Urborg
/// Scavengers): the source-linked sibling of
/// [`parse_keyword_grant_from_exiled_object_static`]. The condition object is "a
/// card exiled WITH this permanent" ([`TargetFilter::ExiledBySource`] — the linked
/// exile pool, not every card in the exile zone), the grant lands on "~" or the
/// equipped/enchanted creature, and it appears in either clause order:
///   PREFIX  — "As long as a card exiled with ~ has `<K0>`, `<subject>` has `<K0>`.
///             The same is true for `<K1>`, …"  (Eater of Virtue, Death-Mask)
///   POSTFIX — "`<subject>` has `<K0>` as long as a card exiled with it has `<K0>`.
///             The same is true for `<K1>`, …"  (Urborg Scavengers)
/// Each listed keyword becomes one INDEPENDENT grant via the shared per-item core;
/// the prior parse collapsed the whole list under the first keyword's condition
/// (an exiled flyer granted every keyword) or dropped the tail into an
/// `Unrecognized` condition (every continuation keyword lost).
fn parse_keyword_grant_from_source_exiled_object_static(
    text: &str,
) -> Option<Vec<StaticDefinition>> {
    let lower = text.to_lowercase();
    let (tail, (subject, k0_name)) = alt((
        parse_source_exiled_grant_prefix,
        parse_source_exiled_grant_postfix,
    ))
    .parse(lower.as_str())
    .ok()?;

    let k0: Keyword = k0_name.parse().ok()?;
    // tail: ". the same is true for <list>." (or "." / "" for a single keyword).
    let tail = tail.trim_start_matches('.').trim_start();
    let mut keywords = vec![k0];
    if !tail.is_empty() {
        keywords.extend(
            super::super::oracle_effect::sequence::try_parse_same_is_true_continuation(tail)?,
        );
    }

    // CR 607.2a + CR 611.3a: the presence check is a card in the source-linked exile
    // pool ([`TargetFilter::ExiledBySource`] — cards exiled *with* this permanent,
    // not every card in the exile zone) that HAS the keyword. `ExiledBySource` is
    // a whole-object ref, so it is AND-composed with the exile-zone keyword filter
    // (the same `InZone{Exile} + WithKeyword` shape the exiled-`<type>`-card path
    // relies on) rather than folded in as a property.
    Some(per_keyword_conditional_grants(
        &subject,
        keywords,
        text,
        |ki| TargetFilter::And {
            filters: vec![
                TargetFilter::ExiledBySource,
                TargetFilter::Typed(TypedFilter::card().properties(vec![
                    FilterProp::InZone { zone: Zone::Exile },
                    FilterProp::WithKeyword { value: ki },
                ])),
            ],
        },
    ))
}

/// CR 508.1c + CR 509.1b: predicate combinator for the defensive-flyer compound
/// "can't attack you or block creatures you control" (Storm, Windrider). Returns
/// the attack-defender scope (the `you`/`you or …` filter) and the block-target
/// filter (the creatures the subject may not block). Requires a defender scope —
/// a bare "can't attack" (no `you`) is a blanket restriction, not this template.
fn parse_cant_attack_you_or_block_predicate(
    input: &str,
) -> OracleResult<
    '_,
    (
        Option<crate::types::triggers::AttackTargetFilter>,
        TargetFilter,
    ),
> {
    let (input, _) = tag("can't attack").parse(input)?;
    let (input, defended) = parse_cant_attack_defended_scope_nom(input)?;
    // CR 508.1c: the defended scope ("you") is what keeps this from being a
    // blanket "can't attack" — bail out to the existing single-clause parsers
    // when the attack half has no defender.
    if defended.is_none() {
        return Err(super::oracle_nom::error::oracle_err(input));
    }
    let (input, _) = tag(" or block ").parse(input)?;
    let (rest, block_filter) = parse_block_object_filter(input)?;
    Ok((rest, (defended, block_filter)))
}

/// CR 509.1b: the OBJECT of a `block <filter>` clause — the attackers the
/// subject is prohibited from blocking. The single grammar authority for that
/// object, shared by the compound "can't attack you or block <object>"
/// template (Storm, Windrider) and the bare "<subject> can't block <object>"
/// production in [`parse_subject_combat_rule_static`], so the object lowers
/// through one grammar in both.
///
/// Delegates to the full `parse_filter_phrase_union` grammar (the union fold
/// over `parse_type_phrase_folding` legs), so the class covers any
/// object that grammar can express — a subtype ("Warriors"), a controller
/// scope ("creatures you control"), a card type ("artifact creatures"), a
/// color ("black creatures"), a static or dynamic power comparison — rather
/// than one card's wording.
///
/// Declines only a non-object tail: an unconsumed input or `TargetFilter::Any`
/// means what follows "block " is not an object at all ("can't block **as long
/// as** …", "can't block **or be blocked by** …", "can't block **unless** …"),
/// and those keep their existing dispatch. This is the pure object grammar —
/// callers that must additionally reject a self-referential object apply that
/// rule themselves, so no caller inherits a restriction it did not ask for.
pub(crate) fn parse_block_object_filter(input: &str) -> OracleResult<'_, TargetFilter> {
    // CR 509.1b + CR 608.2c (issue #10364): the blocker-side sibling of
    // "can't be blocked by <filter>". `parse_type_phrase_folding` closes a leg
    // on its own trailing suffix, so a union separator that FOLLOWS one
    // ("creatures with power 2 or less and/or Walls") is never folded; the fold
    // reads the whole union and still hands back the non-object tail
    // (" unless ...", " as long as ...") for the CALLER's own gate grammar. This
    // function declines only when the fold consumed NOTHING; a non-empty tail is
    // returned, which is how Hipparion's " unless you pay {1}" reaches
    // `evasion::parse_unless_static_condition`.
    let (filter, rest) = parse_filter_phrase_union(input);
    if rest.len() >= input.len() || matches!(filter, TargetFilter::Any) {
        return Err(super::oracle_nom::error::oracle_err(input));
    }
    Ok((rest, filter))
}

/// CR 509.1b: the phrase MARKER of the symmetric block conjunction —
/// "can't block or be blocked by". Split out from the full predicate below so a
/// decline guard can reject this shape on the PHRASE ALONE, without also
/// requiring the object to parse: an object this grammar cannot yet express must
/// never lower to the INVERSE blanket restriction.
///
/// Scope of that guarantee, stated exactly, because a comment claiming more than
/// the code delivers is itself a defect. What the guards deliver is the DECLINE
/// — never the inverse blanket restriction — on the SINGLE-RETURN
/// `parse_static_line` path. Whether the LINE then ends up honestly unsupported
/// is a SEPARATE question that depends on what else is dispatched around the
/// declining arm, and residual 2 below is a measured shape where it does NOT.
/// The decline is delivered by a PAIR of guards — one per production on that path
/// that consumes a bare `can't block` as its own predicate and lowers it to one
/// definition. Either guard alone leaves the other's channel open:
///
///  1. `evasion::parse_subject_combat_rule_static` (`dispatch.rs:2261`) applies
///     this marker POSITIONALLY, at the offset its own predicate matched, and
///     declines before attempting the object. It is dispatched FIRST, and its
///     trailing-`unless` fallback would otherwise accept a failed object parse and
///     attach the rider to the inverse blanket restriction (#7454 round 2). The
///     positional application is also what lets a sibling `can't attack` sentence
///     that merely CONTAINS the marker keep the lowering that production gives it
///     — see that function's comment for the mechanism.
///  2. The terminal blanket `can't block` arm in `dispatch.rs` scans the line for
///     this marker. A line-wide scan is tolerable THERE and only there, but the
///     reason is narrower than "it runs after everything that could own such a
///     line": it can only pre-empt an owner dispatched LATER than itself. The two
///     owners of a line that merely CONTAINS the phrase in another clause are both
///     dispatched EARLIER and so are already decided by the time this arm runs — a
///     quoted granted ability (`anthem::parse_subject_continuous_static`,
///     `dispatch.rs:1818`, via `parse_quoted_rule_static_modifications`) and a
///     sibling `can't attack` sentence (guard 1's production, `dispatch.rs:2261`).
///     A LATER-dispatched owner is NOT protected — residual 1. Hoisting a
///     line-wide scan ahead of the combat-rule family instead was measured to
///     break the sibling sentence, which is why guard 1 stays positional.
///
/// The LEADING `"As long as <condition>, "` GATE is handled, not residual:
/// [`parse_gated_symmetric_block_conjunction_static`] strips the gate, delegates
/// the restriction lowering to the bare arm, and attaches the typed condition to
/// both halves, so the multi path binds the same two definitions the bare form
/// does plus the gate. The single-return path declines in the
/// empty-modification fallback when the SPLIT EFFECT CLAUSE carries this marker
/// (`dispatch.rs`, inside the inverted-as-long-as block) — scoped to the effect
/// clause, so the other printed lines that legitimately reach that fallback keep
/// their exact prior lowering. It fails closed when the gate is untypeable
/// (`StaticCondition::Unrecognized` evaluates to `true`, which would apply both
/// restrictions unconditionally) and when the subject is outside
/// `parse_effect_subject_prefix`'s set (a `"Beasts …"` subject fails
/// `split_on_effect_subject_comma`); both cases leave the line honestly
/// unsupported at 0 statics. Covered by
/// `leading_as_long_as_gate_binds_both_halves_with_the_condition` in `tests.rs`.
///
/// The guarantee is NOT a whole-parser invariant. Two measured residuals remain,
/// neither reachable by a printed card (census of `AtomicCards.json`: 8 cards
/// print this phrase — Sneaky Homunculus bare plus 7 quoted Spirit-token grants —
/// none with any rider, any activation tail, any leading gate, or the reversed
/// order), and both predate this production's base:
///
///  1. REVERSED SENTENCE ORDER, single path. Guard 2 pre-empts a later-dispatched
///     owner: `"~ can't block or be blocked by Walls. ~ can't attack unless you
///     control a Wall."` returns `None` from `parse_static_line`, because the
///     terminal `can't block` arm precedes the terminal `can't attack` arm and its
///     line-wide `return None` fires first (same result for a `"Beasts …"`
///     subject). `parse_static_line_multi` still binds all three statics, so there
///     is no card impact.
///  2. ACTIVATION TAIL, multi path. The compound activation-prohibition arm in
///     `parse_static_line_multi_dispatch` ("<subject> … , and [its] activated
///     abilities can't be activated") still derives a bare `CantBlock` for the
///     combat half — from `parse_activation_compound_restriction_modes`, which
///     resolves an attached subject's own predicate and otherwise delegates to
///     `parse_restriction_modes`, and from the arm's own
///     `scan_contains("can't block")` fallback when there is no attached subject —
///     so a marker line carrying that tail still yields the inverse restriction
///     there. Measured: over 825 generated subject × object × rider shapes,
///     `parse_static_line` returns a blanket `CantBlock` for none, while
///     `parse_static_line_multi` returns one for the 165 that carry that tail.
///
/// The marker deliberately stops BEFORE the separating space, and the space
/// lives in the predicate instead. That is load-bearing, not cosmetic: with the
/// space folded into this tag, the object-less `"~ can't block or be blocked
/// by."` fails the marker at every word boundary `scan_preceded` tries, slips
/// past guard 2, and lowers to a blanket `CantBlock` — which is exactly the bug
/// this split exists to prevent.
///
/// Two structural segments (prohibition verb, then conjunction + object head)
/// rather than one flat literal, so a reversed-order or trailing-gate sibling
/// factors onto an existing axis instead of adding a full-line `alt` arm.
///
/// The prohibition verb accepts BOTH the ASCII apostrophe (`can't`) and the
/// U+2019 typographic one (`can’t`), per the paired-apostrophe convention the
/// rest of the parser already follows (`oracle_trigger.rs`'s `wasn't`/`wasn’t`,
/// `isn't`/`isn’t`, `it's`/`it’s` pairs). MTGJSON's `AtomicCards.json` prints the
/// ASCII form today — measured: zero of the 35,798 exported entries carry `’`
/// anywhere in `oracle_text` — so this is a typography guard, not a card unlock: it
/// keeps a Scryfall-sourced or hand-authored line from silently bypassing this
/// production AND the two decline guards keyed on this marker, which together
/// are the only thing standing between that line and the blanket-`CantBlock`
/// inversion. Only this segment is paired; `" or be blocked by"` has no
/// apostrophe to vary.
pub(crate) fn parse_cant_block_or_be_blocked_by_marker(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = alt((tag("can't block"), tag("can’t block"))).parse(input)?;
    let (input, _) = tag(" or be blocked by").parse(input)?;
    Ok((input, ()))
}

/// CR 509.1b: predicate combinator for the symmetric block conjunction
/// "can't block or be blocked by <object>" — ONE printed object serving TWO
/// opposite-direction restrictions (Sneaky Homunculus; the Spirit token rules
/// text granted by the Avatar: The Last Airbender cycle).
///
/// Sibling of [`parse_cant_attack_you_or_block_predicate`]: same
/// marker-then-object shape, and the object goes through the same single grammar
/// authority [`parse_block_object_filter`], so the class is every object that
/// grammar expresses (static or dynamic power comparison, `non-<subtype>`, card
/// type, colour, controller scope) rather than the two wordings printed today.
///
/// The separating space is consumed HERE rather than in the marker, so an absent
/// object declines at `space1` while the marker still matches for the
/// `dispatch.rs` decline guard.
fn parse_cant_block_or_be_blocked_by_predicate(input: &str) -> OracleResult<'_, TargetFilter> {
    let (input, ()) = parse_cant_block_or_be_blocked_by_marker(input)?;
    let (input, _) = space1(input)?;
    parse_block_object_filter(input)
}

/// CR 508.1c + CR 509.1b: "<subject> can't attack you or block creatures you
/// control" (Storm, Windrider). The single-clause "<subject> can't attack you"
/// already parses (`parse_subject_combat_rule_static`); the trailing "or block
/// …" made that parser reject, and the line then collapsed to a self-scoped
/// blanket `CantAttack` in the generic dispatch arm — so the source creature
/// itself could not attack. Emit the two correctly-scoped statics instead:
///
///  1. a defender-scoped `CantAttack` (the subject can't attack the source's
///     controller, per `attack_defended`, but may still attack anyone else); and
///  2. a `BlockRestriction` whose filter is the negation of the block target —
///     "can block only things that are NOT creatures you control" is exactly
///     "can't block creatures you control" (CR 509.1b enforcement in
///     `combat.rs` allows a block only when the attacker matches the filter).
///
/// Both are scoped to the subject filter, so this is a building block for the
/// defensive-flyer class, not a single card.
fn parse_subject_cant_attack_you_or_block_static(
    text: &str,
    lower: &str,
) -> Option<Vec<StaticDefinition>> {
    let (subject_lower, (defended, block_filter), rest) =
        nom_primitives::scan_preceded(lower, parse_cant_attack_you_or_block_predicate)?;
    let (rest, _) = opt(tag::<_, _, OracleError<'_>>(".")).parse(rest).ok()?;
    if !rest.trim().is_empty() {
        return None;
    }
    let subject = text[..subject_lower.len()].trim();
    let affected = parse_rule_static_subject_filter(subject)?;

    let attack = StaticDefinition::new(StaticMode::CantAttack)
        .affected(affected.clone())
        .attack_defended(defended)
        .description(text.to_string());
    let block = lower_rule_static(
        RuleStaticPredicate::CantBlock,
        Some(block_filter),
        affected,
        text,
    );
    Some(vec![attack, block])
}

/// CR 509.1b + CR 611.3a: the symmetric block conjunction in EITHER printed
/// clause orientation — bare (`"<subject> can't block or be blocked by
/// <object>."`) or under a leading gate (`"As long as <condition>, <subject>
/// can't block or be blocked by <object>."`).
///
/// CR 611.3a makes the orientation of a condition clause semantically
/// irrelevant, so this is one production with two entry shapes rather than two
/// productions: the gated arm strips the gate, delegates the restriction lowering
/// to the SAME bare arm, and attaches the typed condition to both halves. That
/// keeps a single authority for "what does this clause lower to" and means any
/// future object or subject the bare arm learns is immediately available gated.
fn parse_symmetric_block_conjunction_static(
    text: &str,
    lower: &str,
) -> Option<Vec<StaticDefinition>> {
    parse_bare_symmetric_block_conjunction_static(text, lower)
        .or_else(|| parse_gated_symmetric_block_conjunction_static(text, lower))
}

/// CR 611.3a + CR 509.1b: the LEADING-GATE orientation — `"As long as
/// <condition>, <subject> can't block or be blocked by <object>."`
///
/// The shared inverted-gate splitter [`try_split_inverted_as_long_as`] isolates
/// the effect clause, [`parse_bare_symmetric_block_conjunction_static`] lowers it
/// into the same two direction-scoped definitions, and the typed condition is
/// attached to BOTH. Per-half gating is what CR 509.1b's "Different evasion
/// abilities are cumulative" requires, and it is enforced rather than merely
/// recorded: both consumers evaluate `StaticDefinition::condition` per recipient
/// before applying the restriction —
/// `combat.rs::blocker_allowed_statics_for_from_precomputed` for the
/// `BlockRestriction` half, `combat.rs::block_restriction_statics_against_from_precomputed`
/// for the `CantBeBlockedBy` half.
///
/// Fails closed at two points, each because the alternative is a static that
/// silently over-restricts or silently does nothing:
///
///  1. the condition must be TYPEABLE by [`parse_static_condition`].
///     `StaticCondition::Unrecognized` evaluates to `true` on the very path both
///     consumers above use (`layers.rs::evaluate_condition_with_context`, reached
///     through `evaluate_condition_with_recipient`), so attaching one would apply
///     BOTH restrictions unconditionally — inventing them on every board state the
///     printed gate excludes. Declining leaves the line honestly unsupported
///     instead.
///  2. the splitter must find the effect-subject comma boundary. A subject
///     outside [`parse_effect_subject_prefix`]'s set (e.g. a bare typed plural
///     `"Beasts"`) yields no split, so nothing lowers here and the line stays
///     honestly unsupported at zero statics on both entry points.
///
/// Only the LEADING orientation needs code. A TRAILING gate ("… can't block or be
/// blocked by X as long as Y.") is already honestly unsupported: the bare arm
/// fails closed on the unrecognized rider, and the single-return path's terminal
/// `can't block` arm declines on the shared marker, so no wrong static is
/// produced for it to begin with.
fn parse_gated_symmetric_block_conjunction_static(
    text: &str,
    lower: &str,
) -> Option<Vec<StaticDefinition>> {
    let split = try_split_inverted_as_long_as(&TextPair::new(text, lower))?;
    let effect_lower = split.effect_text.to_lowercase();
    let mut defs =
        parse_bare_symmetric_block_conjunction_static(&split.effect_text, &effect_lower)?;
    let condition = parse_static_condition(&split.condition_text)?;
    for def in &mut defs {
        def.condition = Some(condition.clone());
        // The printed line, gate included, is what a consumer should show.
        def.description = Some(text.to_string());
    }
    Some(defs)
}

/// CR 509.1b + CR 604.1 + CR 611.3a: "<subject> can't block or be blocked by
/// <object>" — a CONJUNCTION of two restrictions that share one printed object,
/// so it needs one `StaticDefinition` per direction:
///
///  1. blocker side — `BlockRestriction { Not(<object>) }`. `BlockRestriction`
///     is a whitelist ("can block only attackers matching filter"), so
///     "can't block X" is exactly "can block only things that are NOT X" —
///     produced by `lower_rule_static`, the single lowering authority the bare
///     "<subject> can't block <object>" production already uses.
///  2. attacker side — `CantBeBlockedBy { filter: <object> }`. CR 509.1b: "A
///     restriction may be created by an evasion ability (a static ability an
///     attacking creature has that restricts what can block it)."
///
/// Both carry `affected` = the SUBJECT filter, so the production covers any
/// subject `parse_rule_static_subject_filter` expresses, not only `~`. Emitted
/// in printed clause order (block half, then be-blocked half).
///
/// CR 509.1b also states "Different evasion abilities are cumulative", which is
/// why two independent definitions is the rules-correct shape rather than one
/// fused mode: each is evaluated on its own by
/// `combat.rs::can_block_pair_with_precomputed` and independently by
/// `combat.rs::validate_blockers_core`.
///
/// The single-return `parse_static_line` path CANNOT represent this shape, so
/// the blanket `can't block` arm in `dispatch.rs` declines it via the shared
/// marker instead of lowering half of it. Before this production the whole line
/// collapsed to `CantBlock { affected: SelfRef }` — simultaneously INVENTING a
/// restriction the card lacks (the subject could never block anything), DROPPING
/// the one it has (the filtered creatures could block it freely), and, for a
/// filtered subject, losing the subject scope as well.
fn parse_bare_symmetric_block_conjunction_static(
    text: &str,
    lower: &str,
) -> Option<Vec<StaticDefinition>> {
    let (subject_lower, object, rest) =
        nom_primitives::scan_preceded(lower, parse_cant_block_or_be_blocked_by_predicate)?;
    let (rest, _) = opt(tag::<_, _, OracleError<'_>>(".")).parse(rest).ok()?;
    // Fail closed (CR 604.1): an unrecognized rider must leave the line honestly
    // unsupported rather than shipping two statics that ignore it. No printed
    // card in the class has one; the extension point when one appears is
    // `parse_unless_static_condition`, as in `parse_subject_combat_rule_static`.
    if !rest.trim().is_empty() {
        return None;
    }
    let subject = text[..subject_lower.len()].trim();
    let affected = parse_rule_static_subject_filter(subject)?;

    let block_half = lower_rule_static(
        RuleStaticPredicate::CantBlock,
        Some(object.clone()),
        affected.clone(),
        text,
    );
    let evasion_half = StaticDefinition::new(StaticMode::CantBeBlockedBy { filter: object })
        .affected(affected)
        .description(text.to_string());
    Some(vec![block_half, evasion_half])
}

/// One item of a recipient-qualified grant list: what is granted, and the quality
/// a recipient must have to get it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RecipientQualifiedGrant {
    pub(crate) modifications: Vec<ContinuousModification>,
    pub(crate) quality: FilterProp,
}

/// The list that follows the verb in "<subject> has|gets <G0> if <quality 0>, …,
/// and <Gn> if <quality n>[, and so on for <keyword>, …]" (Scion of Draco: "vigilance
/// if it's white, hexproof if it's blue, …"; Akroma, Vision of Ixidor: "+1/+1 if it
/// has flying, +1/+1 if it has first strike, and so on for double strike, …").
///
/// Two axes: the grant (a keyword, CR 613.1f, or a P/T modifier, CR 613.4c) and the
/// quality (a color, CR 105.2, or a keyword). Input is lowercase; unread text is
/// returned to the caller, which decides whether the list must be the whole clause.
///
/// The "and so on for" tail repeats the explicit items' grant once per named keyword,
/// so it is read only when every explicit item grants the same thing for a keyword.
pub(crate) fn parse_recipient_qualified_grants(
    input: &str,
) -> OracleResult<'_, Vec<RecipientQualifiedGrant>> {
    let (i, mut grants) = separated_list1(
        recipient_qualified_grant_separator,
        parse_recipient_qualified_grant,
    )
    .parse(input)?;
    let (i, repeated) = opt(preceded(
        tag(", and so on for "),
        separated_list1(
            recipient_qualified_grant_separator,
            nom_primitives::parse_keyword_presence_kind,
        ),
    ))
    .parse(i)?;
    if let Some(kinds) = repeated {
        let shared = grants[0].modifications.clone();
        let uniform = grants.iter().all(|grant| {
            grant.modifications == shared
                && matches!(grant.quality, FilterProp::HasKeywordKind { .. })
        });
        if !uniform {
            return Err(nom::Err::Error(OracleError::new(
                input,
                nom::error::ErrorKind::Verify,
            )));
        }
        grants.extend(kinds.into_iter().map(|value| RecipientQualifiedGrant {
            modifications: shared.clone(),
            quality: FilterProp::HasKeywordKind { value },
        }));
    }
    Ok((i, grants))
}

/// One continuous definition per grant, each quality folded into its own affected
/// filter so it qualifies only the recipient, never the whole line.
pub(crate) fn recipient_qualified_definitions(
    base: &TargetFilter,
    grants: Vec<RecipientQualifiedGrant>,
    description: &str,
) -> Vec<StaticDefinition> {
    grants
        .into_iter()
        .map(|grant| {
            StaticDefinition::continuous()
                .affected(add_property(base.clone(), grant.quality))
                .modifications(grant.modifications)
                .description(description.to_string())
        })
        .collect()
}

/// CR 613.1f (Layer 6) + CR 613.4c (Layer 7c) + CR 105.2: the static form of a
/// recipient-qualified grant list, "[subject] has <K0> if it's <C0>, …".
///
/// Each qualifier folds into that branch's AFFECTED FILTER — the same fold
/// [`parse_continuous_subject_filter`] already applies to a color-named subject
/// ("White creatures you control") — and never becomes a `StaticCondition`, which
/// would gate every listed grant on one shared board check. One `StaticDefinition`
/// per listed pair, mirroring the per-keyword expansion
/// [`parse_keyword_grant_from_exiled_object_static`] emits for the Rayami class.
///
/// Declines (returns `None`) unless the predicate is ENTIRELY such a list, so a plain
/// keyword grant ("Creatures you control have flying") is left to its own path.
fn parse_recipient_qualified_grant_static(text: &str) -> Option<Vec<StaticDefinition>> {
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);
    let (subject_tp, predicate_tp) = tp
        .split_around(" has ")
        .or_else(|| tp.split_around(" have "))?;
    let base = parse_continuous_subject_filter(subject_tp.original.trim())?;
    let predicate = predicate_tp.lower.trim().trim_end_matches('.').trim();
    let (rest, grants) = parse_recipient_qualified_grants(predicate).ok()?;
    if !rest.trim().is_empty() {
        return None;
    }
    Some(recipient_qualified_definitions(&base, grants, text))
}

/// List connectors. Ordered longest-first so an Oxford `", and "` wins over a bare
/// `", "` and never leaves a dangling comma on an item.
fn recipient_qualified_grant_separator(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag::<_, _, OracleError<'_>>(", and "),
            tag(", "),
            tag(" and "),
        )),
    )
    .parse(input)
}

/// One `<grant> if it's <color>` / `<grant> if it has <keyword>` pair, built from the
/// shared P/T, keyword and color atoms — no bespoke vocabulary here.
fn parse_recipient_qualified_grant(input: &str) -> OracleResult<'_, RecipientQualifiedGrant> {
    let (i, modifications) = alt((
        map(nom_primitives::parse_pt_modifier, |(power, toughness)| {
            vec![
                ContinuousModification::AddPower { value: power },
                ContinuousModification::AddToughness { value: toughness },
            ]
        }),
        map_opt(nom_primitives::parse_keyword_name, |name: &str| {
            let Ok(keyword) = name.parse::<Keyword>();
            match keyword {
                Keyword::Unknown(_) => None,
                keyword => Some(vec![ContinuousModification::AddKeyword { keyword }]),
            }
        }),
    ))
    .parse(input)?;
    let (i, quality) = alt((
        map(
            preceded(
                alt((
                    tag::<_, _, OracleError<'_>>(" if it's "),
                    tag(" if it\u{2019}s "),
                )),
                nom_primitives::parse_color,
            ),
            |color| FilterProp::HasColor { color },
        ),
        map(
            preceded(
                tag(" if it has "),
                nom_primitives::parse_keyword_presence_kind,
            ),
            |value| FilterProp::HasKeywordKind { value },
        ),
    ))
    .parse(i)?;
    Ok((
        i,
        RecipientQualifiedGrant {
            modifications,
            quality,
        },
    ))
}

/// CR 104.2b + CR 104.3e + CR 810.8a: Compound player-scope game-outcome lock —
/// "<player-scope> can't lose|win the game and <player-scope> can't win|lose
/// the game" — lowered to one `CantLoseTheGame`/`CantWinTheGame` static per
/// conjunct, each carrying its own subject's affected filter (Platinum Angel:
/// "You can't lose the game and your opponents can't win the game."; Abyssal
/// Persecutor reverses the modes; Gideon of the Trials' emblem wraps the same
/// sentence in an "as long as" gate handled by the inverted-split arm in
/// `parse_static_line_multi_dispatch`). Requires ≥ 2 conjuncts and consumes
/// the whole line, so single-mode lines keep their existing
/// `parse_static_line_inner` arms and rider-bearing one-shot effect sentences
/// (Angel's Grace: "You can't lose the game this turn and …") fall through
/// untouched.
pub(crate) fn parse_cant_win_lose_compound_statics(
    text: &str,
    lower: &str,
) -> Option<Vec<StaticDefinition>> {
    // Subject axis: the player scope each conjunct names. Filter shapes match
    // the single-mode arms' `parse_player_scope_filter` output so both runtime
    // readers (`static_affects_player`, `static_filter_matches`) see the same
    // vocabulary. "your opponents " precedes "you " in source order for
    // clarity only — `tag("you ")` requires a trailing space, so it cannot
    // claim the "your…" prefix.
    fn parse_subject(i: &str) -> OracleResult<'_, TargetFilter> {
        alt((
            value(
                TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent)),
                tag("your opponents "),
            ),
            value(
                TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You)),
                tag("you "),
            ),
            value(
                TargetFilter::Typed(TypedFilter::default()),
                alt((tag("each player "), tag("players "))),
            ),
        ))
        .parse(i)
    }
    // Predicate axis: which game outcome is locked (CR 104.2b win effects /
    // CR 104.3e loss effects; CR 810.8a is the "can't win"/"can't lose"
    // effect language).
    fn parse_predicate(i: &str) -> OracleResult<'_, StaticMode> {
        preceded(
            alt((tag("can't "), tag("cannot "))),
            alt((
                value(StaticMode::CantLoseTheGame, tag("lose the game")),
                value(StaticMode::CantWinTheGame, tag("win the game")),
            )),
        )
        .parse(i)
    }

    let (rest, first) = (parse_subject, parse_predicate).parse(lower).ok()?;
    let (rest, tail) = many1(preceded(tag(" and "), (parse_subject, parse_predicate)))
        .parse(rest)
        .ok()?;
    let (rest, _) = opt(tag::<_, _, OracleError<'_>>(".")).parse(rest).ok()?;
    if !rest.trim().is_empty() {
        return None;
    }
    Some(
        std::iter::once(first)
            .chain(tail)
            .map(|(affected, mode)| {
                StaticDefinition::new(mode)
                    .affected(affected)
                    .description(text.to_string())
            })
            .collect(),
    )
}

/// CR 104.2b + CR 104.3e + CR 611.3a: Parse a leading `If <condition>, `
/// gate before the compound game-outcome lock. The condition parser is run
/// first, rather than splitting at the first comma, because control predicates
/// may themselves be an Oxford-comma list (Platinum Angel Avatar).
fn try_parse_leading_if_cant_win_lose_compound_statics(
    tp: &TextPair<'_>,
) -> Option<Vec<StaticDefinition>> {
    let (after_if, _) = tag::<_, _, OracleError<'_>>("if ").parse(tp.lower).ok()?;
    let (after_condition, condition) = nom_condition::parse_inner_condition(after_if).ok()?;
    let (body_lower, _) = tag::<_, _, OracleError<'_>>(", ")
        .parse(after_condition)
        .ok()?;
    let body_start = tp.lower.len() - body_lower.len();
    let body = tp.slice(body_start, tp.lower.len());
    let mut defs = parse_cant_win_lose_compound_statics(body.original, body.lower)?;
    for def in &mut defs {
        def.condition = Some(condition.clone());
        def.description = Some(tp.original.to_string());
    }
    Some(defs)
}

/// Probe an untyped leading-if line without classifying arbitrary prose by
/// substring. The last comma after `if ` is the condition/effect boundary for
/// this grammar; only adopt the fail-closed result when the suffix is the same
/// all-consuming outcome compound owned by the typed parser.
fn has_untyped_leading_if_cant_win_lose_compound(tp: &TextPair<'_>) -> bool {
    let Ok((after_if, _)) = tag::<_, _, OracleError<'_>>("if ").parse(tp.lower) else {
        return false;
    };
    let Some((_, _, body_lower)) =
        nom_primitives::scan_last_at_word_boundaries_with_offset(after_if, |input| {
            recognize((take_until(", "), tag(", "))).parse(input)
        })
    else {
        return false;
    };
    parse_cant_win_lose_compound_statics(body_lower, body_lower).is_some()
}

/// CR 601.2f: Split "<cast-cost clause> to cast and <activate-cost clause>" into
/// its two clauses with composed combinators. `recognize` captures the cast
/// clause THROUGH its "to cast" tail (so the reused single-line cost parser sees a
/// complete "… cost {N} more to cast" clause); `tag(" and ")` consumes the
/// conjunction; the remainder is the activate clause. Mirrors the `take_until` +
/// `tag` split idiom used by the gated-combat tail parsers — no manual slicing.
fn parse_compound_cost_tax_clauses(input: &str) -> OracleResult<'_, (&str, &str)> {
    let (rest, cast_clause) =
        recognize((take_until(" to cast and "), tag(" to cast"))).parse(input)?;
    let (activate_clause, _) = tag(" and ").parse(rest)?;
    Ok(("", (cast_clause, activate_clause)))
}

/// CR 601.2f + CR 602.2 + CR 604.1 + CR 611.3: Compound cost-tax static that
/// conjoins a spell-cast cost modifier and an activated-ability cost modifier in
/// one (optionally condition-scoped) sentence — "[<timing>,] spells <scope> cast
/// cost {N} <more|less> to cast and abilities <scope> activate cost {M}
/// <more|less> to activate [unless they're mana abilities]". The marquee member
/// is Tithe Taker ("During your turn, spells your opponents cast cost {1} more to
/// cast and abilities your opponents activate cost {1} more to activate unless
/// they're mana abilities").
///
/// The single-return pipeline (`parse_static_line`) can emit at most one
/// definition, so it keeps the cast half and SILENTLY drops the "and abilities …"
/// activate half. This splits the conjunction at the cast/activate boundary and
/// emits BOTH halves as independent statics (CR 611.3). CR 604.1: a leading
/// timing condition ("During your turn,") scopes the whole conjunction — the cast
/// half already carries it (the condition precedes the conjunction in the text),
/// so it is propagated onto the otherwise-conditionless activate half. CR 602.2:
/// the activate half's activator scope ("you"/"your opponents") is resolved by
/// the reused single-line handler, not here.
///
/// The split is adopted ONLY when the cast half resolves to a `ModifyCost` static
/// AND the activate half to a `ReduceAbilityCost` static, so any other "… and …"
/// line (a dual anthem, a keyword grant, …) falls through to the generic handlers
/// untouched.
fn parse_compound_spell_and_ability_cost_tax(text: &str) -> Option<Vec<StaticDefinition>> {
    let lower = text.to_lowercase();
    // Gate: a spell-cast cost clause conjoined with an activated-ability cost
    // clause. `scan_contains` matches at word boundaries (leading whitespace is
    // trimmed), so the probe phrases must start on a word, not a space.
    if !(nom_primitives::scan_contains(&lower, "to cast and ")
        && nom_primitives::scan_contains(&lower, "to activate"))
    {
        return None;
    }

    // Split the conjunction with composed combinators (no manual slicing): the
    // cast clause (which retains any leading timing condition) is `recognize`d
    // THROUGH its "to cast" tail so the reused single-line parser sees a complete
    // clause; the " and " conjunction and the trailing activate clause follow.
    let (_, (cast_clause, activate_clause)) = parse_compound_cost_tax_clauses(text).ok()?;

    // Parse each half through the single-line pipeline; adopt only when both
    // resolve to the expected cost-static shapes (CR 601.2f).
    let mut cast_def = parse_static_line(cast_clause)?;
    let mut activate_def = parse_static_line(activate_clause)?;
    if !matches!(cast_def.mode, StaticMode::ModifyCost { .. })
        || !matches!(activate_def.mode, StaticMode::ReduceAbilityCost { .. })
    {
        return None;
    }

    // CR 604.1: propagate the shared leading condition to the conditionless
    // activate half so the tax is gated identically on both halves.
    if activate_def.condition.is_none() {
        activate_def.condition = cast_def.condition.clone();
    }
    // Preserve the full Oracle text on both emitted statics' `description`.
    cast_def.description = Some(text.to_string());
    activate_def.description = Some(text.to_string());
    Some(vec![cast_def, activate_def])
}

/// The amount and verb that open one clause of a spell's cost modifier:
/// "{2} less to cast".
fn parse_spell_cost_change(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            nom_primitives::parse_mana_cost,
            tag(" "),
            parse_cast_cost_modifier_verb,
        ),
    )
    .parse(input)
}

/// CR 601.2f: split "this spell costs {N} less to cast <tail> and {M} less to
/// cast <tail>" (Dargo, the Shipwrecker; Assassin's Ink) into its two clauses,
/// each starting at its amount.
pub(crate) fn parse_conjoined_self_spell_cost_clauses(
    input: &str,
) -> OracleResult<'_, (&str, &str)> {
    let (input, _) = (self_spell_cost_subject, tag("costs ")).parse(input)?;
    let (input, first) = recognize((parse_spell_cost_change, take_until(" and {"))).parse(input)?;
    let (input, _) = tag(" and ").parse(input)?;
    let (input, second) = recognize((parse_spell_cost_change, rest)).parse(input)?;
    Ok((input, (first, second)))
}

/// Split "{M} less to cast for each other <tail>" before and after "other ".
fn parse_cost_change_for_each_other(input: &str) -> OracleResult<'_, &str> {
    terminated(
        recognize((parse_spell_cost_change, tag(" for each "))),
        tag("other "),
    )
    .parse(input)
}

/// CR 601.2f + CR 604.1: a self-spell cost line with two conjoined modifiers is
/// two statics. `None` when the line doesn't have that shape; no statics when it
/// does but a half isn't understood, so the line stays unsupported.
fn parse_conjoined_self_spell_cost_statics(text: &str) -> Option<Vec<StaticDefinition>> {
    let lower = text.to_lowercase();
    let (_, (first, second)) = parse_conjoined_self_spell_cost_clauses(&lower).ok()?;
    let tp = TextPair::new(text, &lower);
    let second_start = lower.len() - second.len();
    let first_end = second_start - " and ".len();
    let first = tp.slice(first_end - first.len(), first_end);
    let second = tp.slice(second_start, lower.len());
    Some(type_conjoined_self_spell_cost_halves(text, first, second).unwrap_or_default())
}

fn type_conjoined_self_spell_cost_halves(
    text: &str,
    first: TextPair<'_>,
    second: TextPair<'_>,
) -> Option<Vec<StaticDefinition>> {
    let self_cost_static = |clause: &str| {
        parse_static_line(&format!("This spell costs {clause}")).filter(|def| {
            matches!(def.mode, StaticMode::ModifyCost { .. })
                && def.affected == Some(TargetFilter::SelfRef)
        })
    };
    let mut first_def = self_cost_static(first.original)?;
    let mut second_def = match parse_cost_change_for_each_other(second.lower) {
        Ok((tail, head)) => {
            let tail = second.slice(second.lower.len() - tail.len(), second.lower.len());
            let def = self_cost_static(&format!("{head}{}", tail.original))?;
            // "Other" means other than those sacrificed this way. Costs are paid
            // after the total is locked in (CR 601.2f-h), so this turn's record
            // never holds them yet and the count needs no exclusion. It isn't
            // `FilterProp::Another`: that compares object ids, and this card
            // sacrificed earlier and recast is a new object (CR 400.7).
            if !counts_sacrificed_this_way(&first_def) || !counts_sacrificed_this_turn(&def) {
                return None;
            }
            def
        }
        Err(_) => self_cost_static(second.original)?,
    };
    first_def.description = Some(text.to_string());
    second_def.description = Some(text.to_string());
    Some(vec![first_def, second_def])
}

fn counts_sacrificed_this_way(def: &StaticDefinition) -> bool {
    matches!(
        &def.mode,
        StaticMode::ModifyCost {
            dynamic_count: Some(QuantityRef::FilteredTrackedSetSize {
                caused_by: Some(ThisWayCause::Sacrificed),
                ..
            }),
            ..
        }
    )
}

fn counts_sacrificed_this_turn(def: &StaticDefinition) -> bool {
    matches!(
        &def.mode,
        StaticMode::ModifyCost {
            dynamic_count: Some(QuantityRef::SacrificedThisTurn { .. }),
            ..
        }
    )
}

/// The head of an activated-ability cost clause conjoined to a preceding grant:
/// "and <kind> abilities <scope> activate cost …". Returns the clause after the
/// conjunction ("<kind> abilities <scope> activate cost …").
fn parse_and_ability_cost_conjunct(input: &str) -> OracleResult<'_, &str> {
    let (clause, _) = tag("and ").parse(input)?;
    // The conjunct must sit in the conjunction's own sentence.
    let (rest, sentence) = is_not(".").parse(clause)?;
    let (head, _kind) = take_until(" abilities ").parse(sentence)?;
    let (head, _) = tag(" abilities ").parse(head)?;
    let (head, _scope) = take_until(" activate cost").parse(head)?;
    tag(" activate cost").parse(head)?;
    Ok((rest, clause))
}

/// The cost clause must END at "to activate": the single-line activated-ability
/// cost parser tolerates (and silently drops) trailing text, so anything after
/// "to activate" in a compound line would be lost.
fn parse_activate_cost_clause_tail(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            take_until(" to activate"),
            tag(" to activate"),
            opt(tag(".")),
            space0,
            eof,
        ),
    )
    .parse(input)
}

/// CR 604.1 + CR 611.3a + CR 601.2f + CR 602.2b: Compound static that conjoins a
/// continuous grant with an activated-ability cost modifier in one (optionally
/// condition-scoped) sentence — "[<timing>,] <subject> <has|have|get|gets> <grant>
/// and <kind> abilities <scope> activate cost {N} <less|more> to activate". The
/// marquee member is Nahiri, Storm of Stone ("During your turn, creatures you
/// control have first strike and equip abilities you activate cost {1} less to
/// activate").
///
/// The single-return pipeline reads the whole predicate as a keyword list, so
/// the cost conjunct never becomes a `ReduceAbilityCost`. This splits at the LAST
/// "and" that opens an "<kind> abilities … activate cost" clause (so a multi-
/// keyword grant such as "flying and first strike and equip abilities …" keeps
/// its whole grant list) and types each half through the single-line pipeline:
/// the grant half must be a `Continuous` static and the cost half a
/// `ReduceAbilityCost` static. CR 604.1: a leading timing condition scopes the
/// whole conjunction; the grant half carries it, so it is propagated onto the
/// conditionless cost half.
///
/// Fail closed: once the conjunct shape is recognized, any half that does not
/// type (or a cost clause with text after "to activate") yields NO statics, so
/// the line stays an honest gap rather than a grant with a dropped conjunct.
fn parse_compound_grant_and_ability_cost_modifier(text: &str) -> Option<Vec<StaticDefinition>> {
    let (offset, cost_clause, _) =
        nom_primitives::scan_last_at_word_boundaries_with_offset(text, |i| {
            parse_and_ability_cost_conjunct(i)
        })?;
    let grant_clause = text[..offset].trim_end();
    Some(type_grant_and_ability_cost_halves(text, grant_clause, cost_clause).unwrap_or_default())
}

fn type_grant_and_ability_cost_halves(
    text: &str,
    grant_clause: &str,
    cost_clause: &str,
) -> Option<Vec<StaticDefinition>> {
    parse_activate_cost_clause_tail(cost_clause).ok()?;
    let mut grant_def = parse_static_line(grant_clause)?;
    let mut cost_def = parse_static_line(cost_clause)?;
    if !matches!(grant_def.mode, StaticMode::Continuous)
        || grant_def.modifications.is_empty()
        || !matches!(cost_def.mode, StaticMode::ReduceAbilityCost { .. })
    {
        return None;
    }
    // CR 604.1: the shared leading condition gates both halves identically.
    if cost_def.condition.is_none() {
        cost_def.condition = grant_def.condition.clone();
    }
    grant_def.description = Some(text.to_string());
    cost_def.description = Some(text.to_string());
    Some(vec![grant_def, cost_def])
}

/// The second predicate of a "<spells> cost(s) <…> to cast and <…>" static.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpellCostRider {
    /// CR 601.3b: "… and can be cast as though it had flash".
    CastWithFlash,
    /// CR 101.2: "… and can't be countered".
    CantBeCountered,
}

/// Split "<subject> cost(s) <…> to cast and <rider>" into the cast-cost clause
/// (through "to cast"), the lowercase subject, and the rider.
fn parse_cost_and_rider_clauses(input: &str) -> OracleResult<'_, (&str, &str, SpellCostRider)> {
    let (rest, (cast_clause, (subject, _))) = nom::combinator::consumed((
        alt((
            terminated(take_until(" costs "), tag(" costs ")),
            terminated(take_until(" cost "), tag(" cost ")),
        )),
        (take_until(" to cast and "), tag(" to cast")),
    ))
    .parse(input)?;
    let (rest, (_, rider, _, _)) = (
        tag(" and "),
        alt((
            value(
                SpellCostRider::CastWithFlash,
                tag("can be cast as though it had flash"),
            ),
            value(SpellCostRider::CantBeCountered, tag("can't be countered")),
        )),
        opt(tag(".")),
        eof,
    )
        .parse(rest)?;
    Ok((rest, (cast_clause, subject, rider)))
}

/// CR 101.2 + CR 611.3a: the "can't be countered" static over the same spells
/// the cost half discounts. The subject is read once, by the cost half, and
/// restated here as a filter over spells on the stack. CR 707.10: a copy isn't
/// cast, so "spells you cast" is bound to the caster, not the controller.
///
/// Declines a self-spell (CR 113.6g: it functions on the stack), a gated cost
/// half (an nth-spell gate reads a pre-cast count), and a named origin zone
/// (false for an object on the stack). "From anywhere other than your hand"
/// is not declined; no printed card joins it to this rider.
fn cant_be_countered_for_cost_subject(cost: &StaticDefinition) -> Option<StaticDefinition> {
    let StaticMode::ModifyCost { spell_filter, .. } = &cost.mode else {
        return None;
    };
    if matches!(cost.affected, Some(TargetFilter::SelfRef))
        || cost.condition.is_some()
        || spell_filter
            .as_ref()
            .is_some_and(|filter| !filter.extract_zones().is_empty())
    {
        return None;
    }
    let caster = match cost_modifier_caster_scope(cost.affected.as_ref()) {
        CostModifierCasterScope::You => Some(ControllerRef::You),
        CostModifierCasterScope::Opponent => Some(ControllerRef::Opponent),
        CostModifierCasterScope::Any => None,
    };
    let mut filters = vec![TargetFilter::StackSpell];
    filters.extend(spell_filter.clone());
    filters.extend(caster.map(|caster| {
        TargetFilter::Typed(
            TypedFilter::card().properties(vec![FilterProp::CastThisTurn { caster }]),
        )
    }));
    Some(StaticDefinition::new(StaticMode::CantBeCountered).affected(TargetFilter::And { filters }))
}

/// CR 601.2f + CR 604.1 + CR 611.3a: one shared spell subject yields a
/// `ModifyCost` static and a second static for the joined predicate:
/// Radagast of Rhosgobel's nth-qualified `CastWithFlash` grant (CR 601.3b), or
/// `CantBeCountered` (Thryx, the Sudden Storm; Cunning Nightbonder).
///
/// A recognized "can't be countered" rider whose halves don't both type yields
/// NO statics, so the line stays an honest gap rather than falling to the
/// single-return "can't be countered" arm with the discount dropped.
fn parse_spell_cost_and_rider(text: &str) -> Option<Vec<StaticDefinition>> {
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);
    let (_, (cast_clause, subject, rider)) = parse_cost_and_rider_clauses(tp.lower).ok()?;
    let (cast_tp, _) = tp.split_at(cast_clause.len());
    let cost = parse_static_line(cast_tp.original)
        .filter(|def| matches!(def.mode, StaticMode::ModifyCost { .. }));
    let second = match rider {
        SpellCostRider::CastWithFlash => super::keyword_grant::nth_qualified_spell_grant(
            parse_nth_qualified_spell_filter(subject),
            StaticMode::CastWithFlash,
            None,
            text,
        ),
        SpellCostRider::CantBeCountered => {
            cost.as_ref().and_then(cant_be_countered_for_cost_subject)
        }
    };
    let defs = cost.zip(second).map(|(mut cost, mut second)| {
        cost.description = Some(text.to_string());
        second.description = Some(text.to_string());
        vec![cost, second]
    });
    match rider {
        SpellCostRider::CastWithFlash => defs,
        SpellCostRider::CantBeCountered => Some(defs.unwrap_or_default()),
    }
}

/// nom: the look conjunct of a coordinated top-of-library permission sentence and
/// the conjunction that follows it — "you may look at the top card of your library
/// any time[,] and ". Yields the look conjunct alone; the remainder is the
/// permission conjunct.
fn parse_top_of_library_look_conjunct(input: &str) -> OracleResult<'_, &str> {
    terminated(
        tag("you may look at the top card of your library any time"),
        alt((tag(", and "), tag(" and "))),
    )
    .parse(input)
}

/// CR 604.1 + CR 401.5 + CR 611.3d + CR 601.3: "You may look at the top card of your library
/// any time[,] and you may <play|cast> … from the top of your library." One static
/// sentence states two permissions and each is simply true (CR 604.1): the private
/// look (CR 401.5; shown only to that player, CR 701.20e) and a top-of-library play
/// permission (CR 611.3d for a land or a permanent spell; CR 601.3 for any other
/// spell, which is cast only because an effect allows it; a land is played from the
/// zone it is in, CR 116.2a).
/// Printed on Radha, Heart of Keld ("…, and you may play lands from the top of your
/// library.") and, behind "Solved — ", on Case of the Locked Hothouse and Case of
/// the Lost Witness, whose CR 702.169b gate the Solved recognizer adds to every
/// definition returned here.
///
/// Each conjunct is a sentence other cards print on its own line, so each is lowered
/// by that sentence's authority: the look conjunct by `parse_static_line` (Augur of
/// Autumn's first line), the permission conjunct by
/// `try_parse_top_of_library_cast_permission` (Courser of Kruphix's second line).
/// Atomic: unless both conjuncts lower, the line is left to the fallback.
pub(crate) fn parse_top_of_library_look_and_permission_statics(
    text: &str,
) -> Option<Vec<StaticDefinition>> {
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);
    let (permission_lower, look_lower) = parse_top_of_library_look_conjunct(tp.lower).ok()?;
    let (look_tp, _) = tp.split_at(look_lower.len());
    let (_, permission_tp) = tp.split_at(tp.lower.len() - permission_lower.len());

    let mut look = parse_static_line(look_tp.original)
        .filter(|def| matches!(def.mode, StaticMode::MayLookAtTopOfLibrary { .. }))?;
    let mut permission = super::restriction::try_parse_top_of_library_cast_permission(
        permission_tp.original,
        permission_tp.lower,
    )?;

    look.description = Some(text.to_string());
    permission.description = Some(text.to_string());
    Some(vec![look, permission])
}

fn parse_static_line_multi_dispatch(text: &str) -> Vec<StaticDefinition> {
    let stripped = strip_reminder_text(text);
    let lower = stripped.to_lowercase();
    let tp = TextPair::new(&stripped, &lower);

    // CR 508.1c + CR 509.1b: "<subject> can't attack you or block creatures you
    // control" — two scoped statics (defender-scoped CantAttack + BlockRestriction).
    // Must precede generic combat-rule dispatch, which would collapse the whole
    // line to a self-scoped blanket CantAttack (Storm, Windrider).
    if let Some(defs) = parse_subject_cant_attack_you_or_block_static(&stripped, &lower) {
        return defs;
    }

    // CR 509.1b: "<subject> can't block or be blocked by <object>" — the
    // symmetric sibling of the compound above: TWO opposite-direction
    // restrictions sharing ONE printed object, so it also needs the multi-static
    // path. Must precede generic combat-rule dispatch, which collapses the whole
    // line to a blanket `CantBlock { affected: SelfRef }` (Sneaky Homunculus;
    // the Spirit token granted by the Avatar: TLA cycle). Reached by BOTH
    // consumers of this entry point — the priority-7 router (`oracle.rs:1034`)
    // and `token.rs::push_parsed_statics` (`:1260`) — which is why the 7
    // token-granting cards need no separate fix.
    if let Some(defs) = parse_symmetric_block_conjunction_static(&stripped, &lower) {
        return defs;
    }

    // CR 604.1 + CR 614.1c + CR 122.1 + CR 202.3: Tiered ETB-counter
    // replacement static. The otherwise sentence is a semantic companion to
    // the first sentence, so it must bind before generic multi-sentence
    // splitting can treat "Otherwise" as independent prose.
    if let Some(defs) = parse_tiered_enters_with_additional_counters_static(&tp, &stripped) {
        return defs;
    }

    // CR 702.11b + CR 702.21a: "Creatures your opponents control can be the
    // targets of spells and abilities as though they didn't have hexproof. Ward
    // abilities of those creatures don't trigger." (Nowhere to Run). The ward
    // sentence's "those creatures" anaphors the first sentence's subject, so the
    // pair is parsed as one unit before generic sentence splitting would treat
    // them as independent statics (which would strand the anaphor).
    if let Some(defs) = parse_ignore_hexproof_static(&tp, &stripped) {
        return defs;
    }

    // CR 611.3 + CR 613.1: A static ability whose Oracle text is several
    // independent sentences (each a self-contained continuous effect) defines
    // each sentence as its own continuous effect with its own affected set.
    // Dual-subject anthems are the canonical class — e.g. Flowering of the
    // White Tree ("Legendary creatures you control get +2/+1 and have ward {1}.
    // Nonlegendary creatures you control get +1/+1."), Intangible Virtue
    // siblings, Glorious Anthem variants, the *-Tribute supertype pairs. Without
    // this split the single-sentence pipeline parses the first sentence,
    // swallows the period, and drops every following sentence. Split into
    // sentence segments and parse each independently; only adopt the split when
    // there are 2+ segments and EVERY segment yields at least one static, which
    // restricts the path to genuine sibling-static lines and leaves trailing
    // non-static prose to the single-sentence fallback below.
    // CR 611.3a + CR 702 (#5257 Rayami): "As long as an exiled <type> card
    // [with a <counter> counter on it] has <K0>, ~ has <K0>. The same is true
    // for <K1>, …" — one independent conditional keyword grant per listed
    // keyword. Must precede generic multi-sentence splitting, which would strand
    // the shared condition on the first keyword only (the observed bug: the grant
    // applies unconditionally to every keyword).
    if let Some(defs) = parse_keyword_grant_from_exiled_object_static(&stripped) {
        return defs;
    }

    // CR 611.3a + CR 607.2a (Eater of Virtue, Death-Mask Duplicant, Urborg
    // Scavengers): the source-linked exile-pool sibling of the handler above —
    // "a card exiled WITH ~" in either clause order, granting to "~" or the
    // equipped/enchanted creature. Same precedence rationale: it must run before
    // generic multi-sentence splitting, which collapses the "the same is true
    // for" list under the first keyword's condition (an exiled flyer would then
    // grant every keyword) or strands the tail in an `Unrecognized` condition.
    if let Some(defs) = parse_keyword_grant_from_source_exiled_object_static(&stripped) {
        return defs;
    }

    // CR 101.2 + CR 109.4 + CR 601.3a (Ward of Bones): "Each opponent who controls
    // more <T0> than you can't cast <T0> spells. The same is true for <T1> and
    // <T2>." — one INDEPENDENT relative-count cast prohibition per type, each gated
    // on that type's own count. Must precede generic multi-sentence splitting,
    // which would split the "the same is true for" continuation into a bogus
    // standalone sentence and strand the count on the first type (the observed bug:
    // every type gated on the single creature count).
    if let Some(defs) = parse_relative_count_typed_cast_prohibitions(&stripped) {
        return defs;
    }

    // CR 613.1f + CR 613.4c + CR 105.2 (Scion of Draco): "<subject> has <K0> if it's
    // <C0>, …, and <Kn> if it's <Cn>." — the recipient-qualified sibling of the exiled-object grant
    // above: one independent grant per listed pair, each quality folded into its own
    // branch's affected filter. Must precede the single-sentence pipeline, which reads
    // only the first keyword and drops the "if it's <color>" qualifier — the observed
    // bug (the whole static vanished, so the card did nothing).
    if let Some(defs) = parse_recipient_qualified_grant_static(&stripped) {
        return defs;
    }

    // CR 702.85a + CR 702.85c + CR 613.1: "<subject> spells you cast [...] have
    // "<K0>[, <K1>...]"" — a spell-cast keyword grant whose granted keyword(s)
    // are QUOTED and may repeat (Zhulodok, Void Gorger: "... have 'Cascade,
    // cascade.'"). The single unquoted keyword grant is owned by
    // `parse_spells_have_keyword`; this sibling expands the quoted list into one
    // `CastWithKeyword` static per listed keyword — repeats included, since
    // granted-keyword multiplicity is meaningful (the runtime fires one Cascade
    // trigger per granted instance). Mirrors the exiled-object / color-conditional
    // grant handlers above (one static per listed keyword).
    if let Some(defs) = parse_spells_have_quoted_keyword_list(&stripped) {
        return defs;
    }

    // CR 601.2f + CR 602.2 + CR 611.3: "[<timing>,] spells <scope> cast cost {N}
    // <more|less> to cast and abilities <scope> activate cost {M} <more|less> to
    // activate [unless they're mana abilities]" (Tithe Taker) — one cast-cost
    // static + one activated-ability-cost static, both under the shared leading
    // timing condition. Must precede the single-return fallback, which keeps the
    // cast half and silently drops the "and abilities …" activate half.
    if let Some(defs) = parse_compound_spell_and_ability_cost_tax(&stripped) {
        return defs;
    }

    // CR 601.2f: "This spell costs {N} less to cast <tail> and {M} less to cast
    // <tail>": one static per modifier (Dargo, the Shipwrecker).
    if let Some(defs) = parse_conjoined_self_spell_cost_statics(&stripped) {
        return defs;
    }

    // CR 604.1 + CR 611.3a + CR 601.2f: "[<timing>,] <subject> have <grant> and
    // <kind> abilities <scope> activate cost {N} less to activate" (Nahiri, Storm
    // of Stone) — one continuous grant + one activated-ability-cost static under
    // the shared leading condition. Must precede the single-return fallback, which
    // reads the cost conjunct as part of the keyword list.
    if let Some(defs) = parse_compound_grant_and_ability_cost_modifier(&stripped) {
        return defs;
    }

    // Must precede the single-return fallback, which keeps only one of the two
    // predicates: the cost half, losing the flash grant (Radagast), or "can't
    // be countered", losing the discount (Thryx, Cunning Nightbonder).
    if let Some(defs) = parse_spell_cost_and_rider(&stripped) {
        return defs;
    }

    // CR 101.2 + CR 615.12: "[If <gate>, ]this spell can't be countered and the
    // damage can't be prevented." (Banefire, Demonfire) states two prohibitions. The
    // single-return fallback can carry only one of them.
    if let Some(defs) =
        super::restriction::parse_self_spell_uncounterable_unpreventable_statics(&stripped)
    {
        return defs;
    }

    // CR 604.1 + CR 401.5 + CR 611.3d + CR 601.3: "You may look at the top card of your
    // library any time[,] and you may <play|cast> … from the top of your library"
    // (Radha, Heart of Keld) — the look permission and a top-of-library play
    // permission stated by one sentence. Must precede the single-return fallback,
    // whose look arms match the leading phrase and drop the coordinated permission.
    if let Some(defs) = parse_top_of_library_look_and_permission_statics(&stripped) {
        return defs;
    }

    if let Some(defs) = parse_multi_sentence_statics(&stripped) {
        return defs;
    }

    // CR 116.2d: "ignore this effect" actions from static abilities are special
    // actions. Until the engine models that priority-time action, the static
    // parser must fail closed instead of exporting the lock while dropping the
    // opt-out sentence.
    if nom_primitives::scan_contains(&lower, "ignore this effect until end of turn") {
        return Vec::new();
    }

    // CR 508.1a + CR 509.1b + CR 611.3a + CR 613.1f: Inverted attached-subject
    // grant/evasion gated on the host creature's COMBAT STATE — "As long as
    // equipped/enchanted creature is attacking[ alone]|blocking, it has/gets
    // <X>" or "it can't be blocked" (Ace's Baseball Bat, Security Bypass).
    // This must run on the multi-static path (and before the single-return
    // fallback) for two reasons: (1) the generic inverted rewrite would gate on
    // the Aura/Equipment source and set `affected = SelfRef` — both wrong; (2)
    // a compound grant may carry an unmodeled conjunct (the "must be blocked by
    // a Dalek if able" lure) that must surface as a sibling
    // `Effect::Unimplemented` residual rather than being silently dropped. The
    // single-return path can carry only one def, so that residual would have
    // nowhere to live there.
    if let Some(split) = try_split_inverted_as_long_as(&tp) {
        if let Some(def) = try_parse_inverted_attached_combat_evasion(&split, &stripped) {
            return vec![def];
        }
        let defs = try_parse_inverted_attached_combat_grant(&split, &stripped);
        if !defs.is_empty() {
            return defs;
        }
        // CR 702.11 + CR 702.18 + CR 611.3a: Inverted player+object compound
        // keyword grants ("As long as <cond>, you and <objects> have hexproof")
        // must decompose into TWO defs (object Continuous + player Hexproof/
        // Shroud/PlayerProtection). The single-return inverted rewrite can only
        // keep one def, so rewrite to the canonical trailing-gate form and
        // re-enter through the multi compound-keyword splitter here.
        let canon_lower = split.canonical.to_lowercase();
        if let Some(mut defs) =
            parse_compound_subject_keyword_static(&split.canonical, &canon_lower)
        {
            let condition = parse_static_condition(&split.condition_text).unwrap_or(
                StaticCondition::Unrecognized {
                    text: split.condition_text.clone(),
                },
            );
            for def in &mut defs {
                if def.condition.is_none() {
                    def.condition = Some(condition.clone());
                }
                def.description = Some(stripped.to_string());
            }
            return defs;
        }
        // CR 104.2b + CR 104.3e + CR 611.3a: conditional game-outcome lock —
        // "As long as <condition>, you can't lose the game and your opponents
        // can't win the game" (Gideon of the Trials' emblem). Each conjunct
        // becomes its own condition-gated static. CR 611.3a: fail CLOSED — an
        // unrecognized condition falls through to the existing fallback (the
        // line keeps its honest `Condition_AsLongAs` swallow flag) rather
        // than emitting an unconditional outcome lock:
        // `StaticCondition::Unrecognized` evaluates as always-true in the
        // layer system, which for "you can't lose the game" would be
        // game-breaking. Mirrors the CantPlayLand trailing-gate precedent in
        // `dispatch.rs`.
        let effect_lower = split.effect_text.to_lowercase();
        if let Some(mut defs) =
            parse_cant_win_lose_compound_statics(&split.effect_text, &effect_lower)
        {
            if let Some(condition) = parse_static_condition(&split.condition_text) {
                for def in &mut defs {
                    def.condition = Some(condition.clone());
                    def.description = Some(stripped.to_string());
                }
                return defs;
            }
        }
        // CR 704.5a + CR 704.5b + CR 611.3a: conditional loss exemption — "As long
        // as this Equipment is attached to a creature, you don't lose the game for
        // having 0 or less life" (Pact Weapon). Fail closed as above: without an
        // enforceable condition the line falls through rather than exempting the
        // player unconditionally.
        if let Some(defs) = parse_loss_exemption_statics(&split.effect_text, &effect_lower) {
            let gated: Option<Vec<_>> = defs
                .into_iter()
                .map(|def| {
                    let condition = parse_static_condition(&split.condition_text)?;
                    let condition = accept_enforceable_condition(&def.mode, condition)?;
                    Some(def.condition(condition).description(stripped.to_string()))
                })
                .collect();
            if let Some(defs) = gated {
                return defs;
            }
        }
        // CR 509.1c + CR 604.1 + CR 611.3a: inverted static whose effect clause is a
        // BARE self-referential combat requirement — "As long as <cond>, it must be
        // blocked if able" (Frodo Baggins, Enkira), "As long as <cond>, it can't
        // attack or block" (Ethrimik). The split above already isolated the
        // condition and effect cleanly; this arm is the missing consumer for the
        // bare-requirement shape. Without it the line falls through to
        // `try_split_and_must_attack_block`, which cuts the requirement out
        // mid-clause and leaves an orphaned "it", forcing the condition into
        // `StaticCondition::Unrecognized` — evaluated as always-true in the layer
        // system, so per CR 604.1 the requirement would function UNCONDITIONALLY.
        //
        // `all_consuming` is the safety gate for the effect clause: it must be
        // nothing but a combat requirement. Dragon's Rage Channeler ("… gets +2/+2,
        // has flying, and attacks each combat if able") leaves a non-empty
        // remainder, declines here, and is still handled by the compound splitter
        // as before.
        //
        // CR 608.2c attached-subject gate: read as a whole with the rules of English
        // applied, the pronoun "it" binds its English antecedent — the enchanted/
        // equipped permanent — not this source. Binding to SelfRef would retarget
        // the requirement onto the Aura/Equipment. This is a LIVE PAPER regression,
        // not a hypothetical: Ray of Frost (afr) "As long as enchanted creature is
        // red, it loses all abilities" types on BOTH legs, and this branch runs
        // BEFORE the consumer that correctly claims it today, so an ungated branch
        // would strip the Aura's own abilities. Declined fail-closed — see
        // `condition_binds_attached_subject`.
        //
        // Subject stripping accepts ONLY self-references ("it "/"~ "). "they " and
        // the typed/player subjects in `parse_effect_subject_prefix` denote a set
        // OTHER than the source; binding those to `SelfRef` would retarget the
        // requirement.
        //
        // CR 611.3a fail-closed: an untypeable condition returns None and falls
        // through rather than emitting an unconditional requirement (mirrors the
        // cant-win-lose precedent above).
        if let Some(defs) =
            try_parse_inverted_bare_self_rule_static(&split, &effect_lower, &stripped)
        {
            return defs;
        }
    }

    // CR 601.2 + CR 602.5: City of Solitude class — "can cast spells and
    // activate abilities only during {your | their own} turn(s)". Emits both
    // halves of the prohibition independently. Must run first so the cast-only
    // branch (which matches "can cast spells only during") does not consume
    // the line before the activate-half is emitted.
    if let Some(defs) = parse_cast_and_activate_only_during(&tp, &stripped) {
        return defs;
    }

    // CR 101.2 + CR 601.3 + CR 602.5: Temporal-prefix cast+activate prohibitions
    // (Yuriko, Blade of the Mighty; Hand to Hand; Grand Abolisher; Myrel, Shield
    // of Argive) — "During [your turn | combat], [subject] can't cast [type]
    // spells [or activate abilities [of <types>] [that aren't mana abilities]]."
    if let Some(defs) = parse_temporal_prefix_cant_cast_or_activate(&tp, &stripped) {
        return defs;
    }

    if let Some(defs) = parse_cost_payment_prohibition_statics(&tp, &stripped) {
        return defs;
    }

    // CR 508.1c + CR 201.2a: "Except for <A> and <B>, <rule-static>" (Akron
    // Legionnaire) — a leading exempt-list clause. Must precede
    // parse_compound_subject_rule_static: that sibling's subject grammar has
    // no leading-clause syntax and would otherwise strict-fail on the
    // "except for" prefix.
    if let Some(defs) = parse_leading_except_for_rule_static(&stripped, &lower) {
        return defs;
    }

    if let Some(defs) = parse_compound_subject_rule_static(&stripped, &lower) {
        return defs;
    }

    // CR 702.11 + CR 702.16 + CR 702.18 + CR 611.3a: "You and <objects> have
    // <player-applicable keyword>" (Sigarda / Serra's Emissary / Gruul
    // Spellbreaker), or the Oxford-comma N-item form "You, <objects>, …, and
    // <objects> have <keyword>" (Shalai, Voice of Plenty). Must claim before
    // the single-return fallback, which otherwise emits one bogus Continuous
    // Or{empty-typed You, objects} that grants the keyword to every permanent
    // you control.
    if let Some(defs) = parse_compound_subject_keyword_static(&stripped, &lower) {
        return defs;
    }

    // CR 508.1c + CR 509.1b + CR 611.3a: "~ can't attack if <cond> and can't block
    // if <cond>" (The Fallen Apart) — each restriction carries its own trailing
    // gate; must split before the single-gate `can't block` dispatch arm.
    // Attached-subject forms scope `affected` to the enchanted/equipped host.
    if let Some(defs) = try_parse_dual_gated_cant_attack_and_cant_block(&tp, &stripped) {
        return defs;
    }

    // CR 508.1c + CR 509.1b + CR 611.3a: "<grant> and can't attack if <A> and
    // can't block if <B>" (Cagemail-class pump plus gated combat drawbacks).
    // The bare dual-gate splitter declines when the subject carries a leading
    // grant; peel the conjunct and append both gated combat statics.
    if let Some(defs) = try_split_grant_and_dual_gated_combat(&tp, &stripped) {
        return defs;
    }

    // Check compound must-attack/block first — may return multiple.
    if let Some(defs) = try_parse_scoped_must_attack_block(&lower, &stripped) {
        return defs;
    }

    // CR 701.3 + CR 702.5 + CR 702.6: Compound "can't be equipped or enchanted"
    // produces two static definitions (CantBeEquipped + CantBeEnchanted). Fortifications
    // are intentionally excluded by the Oracle wording, so CantBeAttached is NOT emitted.
    if nom_primitives::scan_contains(&lower, "can't be equipped or enchanted") {
        return vec![
            StaticDefinition::new(StaticMode::Other("CantBeEquipped".to_string()))
                .affected(TargetFilter::SelfRef)
                .description(stripped.to_string()),
            StaticDefinition::new(StaticMode::Other("CantBeEnchanted".to_string()))
                .affected(TargetFilter::SelfRef)
                .description(stripped.to_string()),
        ];
    }

    // CR 506.5 + CR 508.1c + CR 509.1b: "can't attack or block alone" (Mogg
    // Flunkies) imposes both CombatAlone(Attack,NeedsCompanion) and
    // CombatAlone(Block,NeedsCompanion).
    if let Some((_, AloneCombatRestriction::AttackOrBlock, rest)) =
        nom_primitives::scan_preceded(&lower, parse_alone_combat_restriction)
    {
        if rest.trim().is_empty() {
            return vec![
                StaticDefinition::new(StaticMode::CombatAlone {
                    action: CombatAloneAction::Attack,
                    requirement: CombatAloneRequirement::NeedsCompanion,
                })
                .affected(TargetFilter::SelfRef)
                .description(stripped.to_string()),
                StaticDefinition::new(StaticMode::CombatAlone {
                    action: CombatAloneAction::Block,
                    requirement: CombatAloneRequirement::NeedsCompanion,
                })
                .affected(TargetFilter::SelfRef)
                .description(stripped.to_string()),
            ];
        }
    }

    // CR 119.7 + CR 119.8: "[scope] life total can't change" — bidirectional
    // life-lock. Emits both CantGainLife and CantLoseLife with the same
    // player-scope filter (Platinum Emperion: "Your life total can't change.";
    // also covers "Players' life totals can't change", "Your opponents' life
    // totals can't change", etc.).
    if nom_primitives::scan_contains(&lower, "life total can't change")
        || nom_primitives::scan_contains(&lower, "life totals can't change")
        || nom_primitives::scan_contains(&lower, "life total cannot change")
        || nom_primitives::scan_contains(&lower, "life totals cannot change")
    {
        let affected = parse_life_total_scope_filter(&lower);
        return vec![
            StaticDefinition::new(StaticMode::CantGainLife)
                .affected(affected.clone())
                .description(stripped.to_string()),
            StaticDefinition::new(StaticMode::CantLoseLife)
                .affected(affected)
                .description(stripped.to_string()),
        ];
    }

    // CR 101.2 + CR 121.3 + CR 119.7: "Players can't draw cards or gain life"
    // (Mornsong Aria) — CantDraw plus CantGainLife for the same subject.
    if let Some(defs) = parse_cant_draw_cards_or_gain_life(tp.lower, &stripped) {
        return defs;
    }

    // CR 104.2b + CR 104.3e + CR 611.3a: A conditional static's leading condition on a
    // compound game-outcome lock must be attached to every emitted conjunct.
    // If the gate is present and the outcome markers are recognized but the
    // condition grammar cannot type it, fail closed rather than exporting an
    // unconditional lock (`StaticCondition::Unrecognized` is always active).
    if let Some(defs) = try_parse_leading_if_cant_win_lose_compound_statics(&tp) {
        return defs;
    }
    if has_untyped_leading_if_cant_win_lose_compound(&tp) {
        return Vec::new();
    }

    // CR 104.2b + CR 104.3e + CR 810.8a: "<player-scope> can't lose/win the
    // game and <player-scope> can't win/lose the game" — one game-outcome-lock
    // static per conjunct, each with its own player scope (Platinum Angel
    // wording class, both mode orders; emblem bodies such as Gideon of the
    // Trials' reach this via `try_parse_emblem_creation` →
    // `parse_static_line_multi`). Sibling of the life-lock compound above.
    if let Some(defs) = parse_cant_win_lose_compound_statics(&stripped, &lower) {
        return defs;
    }

    // CR 704.5a + CR 704.5b + CR 402.2: "<you|players> [have no maximum hand size
    // and] don't lose the game for <reason>". The conjunct form (Marina Vendrell's
    // Grimoire; Mine, Mine, Mine!) emits two statics, so it needs the multi path.
    if let Some(defs) = parse_loss_exemption_statics(&stripped, &lower) {
        return defs;
    }

    let tp = TextPair::new(&stripped, &lower);
    let attached_activation_compound_modes =
        attached_subject_filter(&tp).and_then(|(_, predicate)| {
            let predicate_lower = predicate.to_lowercase();
            parse_activation_compound_restriction_modes(&predicate_lower)
        });

    // CR 508.1c / CR 509.1b / CR 702.122c + CR 602.5: compound attack,
    // block, crew, and activation prohibitions produce parallel static definitions.
    if contains_activated_abilities_cant_be_activated(&lower)
        && (attached_activation_compound_modes.is_some()
            || nom_primitives::scan_contains(&lower, "can't attack")
            || nom_primitives::scan_contains(&lower, "can't block"))
    {
        // Faith's Fetters / Arrest-class Aura lines lead with "enchanted
        // permanent/creature …"; the combat lock and activation prohibition apply
        // to the host, not the Aura source. Other printed subjects ("enchanted
        // artifact", "creatures with flying") are typed by the shared rule-static
        // subject parser.
        let affected = attached_subject_filter(&tp)
            .map(|(filter, _)| filter)
            .or_else(|| combat_restriction_subject_filter(&tp))
            .unwrap_or(TargetFilter::SelfRef);
        let source_filter = affected.clone();
        let mut defs = Vec::new();
        let combat_modes = attached_activation_compound_modes.unwrap_or_else(|| {
            vec![
                if nom_primitives::scan_contains(&lower, "can't attack or block") {
                    StaticMode::CantAttackOrBlock
                } else if nom_primitives::scan_contains(&lower, "can't attack") {
                    StaticMode::CantAttack
                } else {
                    StaticMode::CantBlock
                },
            ]
        });
        for combat_mode in combat_modes {
            defs.push(
                StaticDefinition::new(combat_mode)
                    .affected(affected.clone())
                    .description(stripped.to_string()),
            );
        }
        defs.push(
            StaticDefinition::new(StaticMode::CantBeActivated {
                who: ProhibitionScope::AllPlayers,
                source_filter,
                exemption: parse_cant_be_activated_exemption_in_text(&lower),
                // CR 606.2: not kind-narrowed — blocks any activated ability.
                kind: None,
            })
            .affected(affected)
            .description(stripped.to_string()),
        );
        return defs;
    }

    // CR 702.3b + CR 611.3a + CR 613: Cross-mode conjunctions of the form
    // "<predicate_1> and can attack as though <pronoun> didn't have defender
    // [as long as <cond>]" combine a Continuous modification (keyword grant,
    // +N/+M, assigns-damage-from-toughness) with a `CanAttackWithDefender`
    // permission. A single `StaticDefinition` cannot carry both static modes,
    // so decompose: strip the conjunction phrase, re-parse the remainder, then
    // emit a companion `CanAttackWithDefender` inheriting `affected` + `condition`.
    // Corpus: Arcades, the Strategist; Colossus of Akros; Spire Serpent.
    if let Some(defs) = try_split_and_can_attack_despite_defender(&stripped) {
        return defs;
    }

    // CR 702.3b + CR 509.1b: the MIRROR shape — a defender exception printed FIRST
    // with a rules-bearing companion after it ("…didn't have defender and it can't
    // be blocked", Expedition Lookout). Production (b) declines that line because a
    // single `StaticDefinition` cannot carry two static modes; this composes both
    // halves so the card keeps its permission AND its printed evasion instead of
    // whichever one the arm order happened to reach first.
    if let Some(defs) = try_defender_exception_with_companion(&stripped) {
        return defs;
    }

    // CR 508.1d / CR 509.1c / CR 701.15b: Cross-mode conjunctions of the form
    // "<predicate_1> and attack/block each combat if able/is goaded" combine a
    // continuous static (usually a keyword grant) with a combat requirement.
    // A single `StaticDefinition` cannot carry both modes, so decompose them.
    if let Some(defs) = try_split_and_must_attack_block(&stripped) {
        return defs;
    }

    // CR 509.1b: "<predicate> and can block an additional creature [each combat]"
    // pairs a keyword/continuous grant with an extra-block grant under one
    // subject (Brave the Sands). Split so the extra-block clause is not dropped.
    if let Some(defs) = try_split_and_can_block_additional(&stripped) {
        return defs;
    }

    // CR 509.1b: "<predicate> and can't be blocked[ by/except by … | by more
    // than N creatures]" pairs a keyword/continuous grant with an evasion grant
    // under one subject (Madcap Skills). Split so the evasion clause is not
    // dropped.
    if let Some(defs) = try_split_and_cant_be_blocked(&stripped) {
        return defs;
    }

    // CR 509.1b: "<grant> and can't block" pairs a P/T (or keyword) grant with a
    // blocking restriction under one subject (Copper Carapace, Maniacal Rage,
    // Threshold downside creatures). Split so the CantBlock clause is not dropped.
    if let Some(defs) = try_split_and_cant_block(&stripped) {
        return defs;
    }

    // CR 508.1c / CR 509.1b: "<grant or restriction> and can't attack or block"
    // pairs a first clause with a full combat lockout under one subject (Immovable
    // Rod, Fog on the Barrow-Downs). Split so the CantAttackOrBlock clause is not
    // dropped. Registered before the bare-attack splitter so the combined phrase is
    // consumed first.
    if let Some(defs) = try_split_and_cant_attack_or_block(&stripped) {
        return defs;
    }

    // CR 508.1d: "<grant or restriction> and can't attack you [or planeswalkers
    // you control]" — the Vow cycle (Vow of Lightning / Duty / Flight / Torment
    // / Wildness). Registered before the bare-attack splitter so the more
    // specific scoped phrase is consumed first.
    if let Some(defs) = try_split_and_cant_attack_scoped(&stripped) {
        return defs;
    }

    // CR 508.1c: "<grant> and can't attack" pairs a P/T (or keyword) grant with an
    // attacking restriction under one subject (Cagemail). Split so the CantAttack
    // clause is not dropped. The terminal-phrase guard keeps the scoped
    // "can't attack alone / you / planeswalkers / its owner …" forms with their
    // own handlers.
    if let Some(defs) = try_split_and_cant_attack(&stripped) {
        return defs;
    }

    // CR 502.3: "<grant> and doesn't untap during its controller's untap step"
    // pairs a continuous grant with an untap restriction under one subject (Flood
    // the Engine). Split so the CantUntap clause is not dropped. (The "enters
    // tapped and doesn't untap" replacement+static compound is carved out earlier.)
    if let Some(defs) = try_split_and_doesnt_untap(&stripped) {
        return defs;
    }

    // CR 702.5 / CR 702.6: "<grant or restriction> and can't be enchanted [or
    // equipped] [by other Auras]" pairs a first clause with an attach prohibition
    // under one subject (Anti-Magic Aura, Consecrate Land). Split so the
    // CantBeEnchanted/CantBeEquipped clause is not dropped.
    if let Some(defs) = try_split_and_cant_be_attached(&stripped) {
        return defs;
    }

    // CR 702.18a / CR 702.11a: "<grant or restriction> and can't be the target of
    // …" pairs a first clause with a targeting restriction under one subject
    // (Spectral Shield). Split so the CantBeTargeted/Hexproof clause is not
    // dropped.
    if let Some(defs) = try_split_and_cant_be_targeted(&stripped) {
        return defs;
    }

    // CR 602.5: "<grant or restriction> and its activated abilities can't be
    // activated" pairs a first clause with an activation prohibition under one
    // subject (Viper's Kiss). Split so the CantBeActivated clause is not dropped.
    // (The "can't attack/block, and activated abilities …" compound — Arrest,
    // Faith's Fetters — is handled by its own earlier branch above.)
    if let Some(defs) = try_split_and_cant_activate_abilities(&stripped) {
        return defs;
    }

    // CR 701.21: "<grant or restriction> and can't be sacrificed" pairs a first
    // clause with a sacrifice prohibition under one subject (Assault Suit). Split
    // so the CantBeSacrificed clause is not dropped.
    if let Some(defs) = try_split_and_cant_be_sacrificed(&stripped) {
        return defs;
    }

    // CR 611.3a + CR 613.1f + CR 613.4c: "PRIMARY and FOREIGN_SUBJECT <keyword grant |
    // P/T modification> [as long as COND]" (Angelic Field Marshal, Thunderfoot Baloth).
    // Must run before the `parse_static_line` fallback below.
    if let Some(defs) = try_split_and_foreign_subject_grant(&stripped) {
        return defs;
    }

    // CR 509.1b + CR 604.1 + CR 611.3a + CR 613.1f: Attached-subject grant lines
    // ("enchanted creature ...", "equipped creature ...") may decompose into more
    // than one StaticDefinition (e.g. CantBeBlocked + Continuous{AddKeyword}).
    // `parse_enchanted_equipped_predicate` is the single mechanism for all such
    // compound forms; simple lines flow back as a length-1 Vec. The single-return
    // `parse_static_line` path keeps only the first def, so the multi path must
    // dispatch here before the fallback.
    //
    // CR 205.1a + CR 613.1d: "enchanted creature is a [type] ..." type-change
    // lines (Darksteel Mutation) are owned by `parse_enchanted_is_type`, which
    // the single-return fallback dispatches BEFORE the attached-subject grant
    // branch. Defer those to the fallback so the type-line decomposition is not
    // pre-empted by the continuous-grant parser.
    if parse_enchanted_is_type(&tp, &stripped).is_none() {
        if let Some((filter, rest)) = attached_subject_filter(&tp) {
            let defs = parse_enchanted_equipped_predicate(rest, filter, &stripped);
            if !defs.is_empty() {
                return defs;
            }
        }
    }

    // Fall back to the single-return parser.
    let mut defs: Vec<StaticDefinition> = parse_static_line(text).into_iter().collect();
    append_cant_have_keyword_denials(text, &mut defs);
    defs
}

/// CR 613.1f / CR 702: "... can't have or gain [keyword]" (Theros Archetype cycle,
/// Arcane Lighthouse) both strips the keyword now — a `RemoveKeyword` continuous
/// modification on the base `Continuous` static — AND denies it going forward, so a
/// concurrent anthem can't grant it back. The forward denial is a Layer 6
/// `StaticMode::CantHaveKeyword` static (enforced by `apply_cant_have_keyword_denials`
/// in `layers.rs`). Emit it as a sibling of the continuous static, reusing that
/// static's `affected`/`condition` so it covers exactly the same objects.
fn append_cant_have_keyword_denials(text: &str, defs: &mut Vec<StaticDefinition>) {
    // Identify the SPECIFIC keyword the line denies, parsed from the clause
    // "... can't have or gain [keyword]" / "... can't have [keyword]". Keying the
    // emission off any `RemoveKeyword` alone would mis-target a line that removes
    // one keyword but denies a different one ("lose flying ... can't have or gain
    // trample"); the denied keyword must come from the can't-have clause itself.
    let Some(denied) = parse_cant_have_or_gain_keyword(&text.to_lowercase()) else {
        return;
    };
    let mut siblings: Vec<StaticDefinition> = Vec::new();
    for def in defs.iter() {
        if !matches!(def.mode, StaticMode::Continuous) {
            continue;
        }
        // Reuse the affected/condition scope of the continuous static that strips
        // the denied keyword now, so the forward denial covers identical objects.
        let strips_denied = def.modifications.iter().any(|m| {
            matches!(m, ContinuousModification::RemoveKeyword { keyword } if *keyword == denied)
        });
        if strips_denied {
            siblings.push(StaticDefinition {
                mode: StaticMode::CantHaveKeyword {
                    keyword: denied.clone(),
                },
                modifications: Vec::new(),
                ..def.clone()
            });
        }
    }
    defs.extend(siblings);
}

/// Extract the keyword denied by a "... can't have or gain [keyword]" /
/// "... can't have [keyword]" clause from the already-lowercased line, using the
/// canonical keyword combinator rather than coincidentally matching a removal.
fn parse_cant_have_or_gain_keyword(lower: &str) -> Option<Keyword> {
    let tail =
        if let Ok((_, (_, after))) = nom_primitives::split_once_on(lower, "can't have or gain ") {
            after
        } else if let Ok((_, (_, after))) = nom_primitives::split_once_on(lower, "can't have ") {
            after
        } else {
            return None;
        };
    crate::parser::oracle_keyword::parse_granted_keyword_fragment(tail.trim().trim_end_matches('.'))
}

pub(crate) fn push_or_filter_branch(filters: &mut Vec<TargetFilter>, filter: TargetFilter) {
    match filter {
        TargetFilter::Or { filters: inner } => filters.extend(inner),
        other => filters.push(other),
    }
}

pub(crate) fn filter_has_source_or_controller_anchor(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::SelfRef | TargetFilter::Controller => true,
        TargetFilter::Typed(typed) => matches!(
            typed.controller,
            Some(ControllerRef::You | ControllerRef::Opponent)
        ),
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().any(filter_has_source_or_controller_anchor)
        }
        _ => false,
    }
}

pub(crate) fn exactly_one_creature_you_control_filter(
    condition: &StaticCondition,
) -> Option<&TargetFilter> {
    match condition {
        StaticCondition::QuantityComparison {
            lhs:
                QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount { filter },
                },
            comparator: Comparator::EQ,
            rhs: QuantityExpr::Fixed { value: 1 },
        } if is_creature_you_control_filter(filter) => Some(filter),
        _ => None,
    }
}

pub(crate) fn is_creature_you_control_filter(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(TypedFilter {
            type_filters,
            controller: Some(ControllerRef::You),
            ..
        }) => type_filters
            .iter()
            .any(|type_filter| type_filter == &TypeFilter::Creature),
        TargetFilter::And { filters } => filters.iter().any(is_creature_you_control_filter),
        TargetFilter::Or { filters } => filters.iter().all(is_creature_you_control_filter),
        _ => false,
    }
}

pub(crate) fn matches_soulbond_paired_condition(condition_text: &str) -> bool {
    all_consuming(parse_soulbond_paired_condition_nom)
        .parse(condition_text)
        .is_ok()
}

pub(crate) fn parse_soulbond_paired_condition_nom(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag("~ is paired with another creature"),
            tag("this creature is paired with another creature"),
            tag("it is paired with another creature"),
        )),
    )
    .parse(input)
}

/// Parse a condition clause (the text between "As long as" and the comma).
///
/// Returns a typed `StaticCondition` for known patterns, or `None` if the
/// condition text is not recognized. Callers may fall back to `Unrecognized`.
///
/// Try splitting a condition on " and " into compound `StaticCondition::And`.
/// Only succeeds when BOTH halves parse as valid conditions — prevents false splits
/// on noun phrases like "artifacts and creatures".
pub(crate) fn try_split_compound_and(text: &str) -> Option<StaticCondition> {
    let lower = text.to_lowercase();
    // Find " and " boundaries — try each occurrence in case the first is a noun conjunction.
    let mut search_from = 0;
    // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
    while let Some(pos) = lower[search_from..].find(" and ") {
        // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        let abs_pos = search_from + pos;
        let left = &text[..abs_pos];
        let right = &text[abs_pos + 5..]; // " and " is 5 bytes
        if let (Some(lhs), Some(rhs)) =
            (parse_static_condition(left), parse_static_condition(right))
        {
            return Some(StaticCondition::And {
                conditions: vec![lhs, rhs],
            });
        }
        search_from = abs_pos + 5;
    }
    None
}

/// Supported patterns:
/// - "you have at least N life more than your starting life total" → LifeMoreThanStartingBy
/// - "your devotion to [colors] is less than N" → DevotionGE (with inverted threshold)
/// - "it's your turn" → DuringYourTurn
/// - "you control a/an [type]" → IsPresent with filter
pub(crate) fn parse_static_condition(text: &str) -> Option<StaticCondition> {
    let text = text.trim().trim_end_matches('.');
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);

    // Delegate to shared nom condition combinator (prefix already stripped by callers).
    // Callers like parse_conditional_static strip "As long as " before calling us,
    // so we use parse_inner_condition (no prefix required), not parse_condition.
    if let Ok((rest, condition)) = nom_condition::parse_inner_condition(&lower) {
        if rest.trim().is_empty() {
            return Some(condition);
        }
    }

    // CR 601.2 + CR 400.7: "<source> was cast this turn" gates on the source
    // having been cast (WasCast) AND having entered this turn
    // (SourceEnteredThisTurn) — a permanent that was cast and entered this turn
    // was necessarily cast this turn, while one put onto the battlefield (not
    // cast) or cast on an earlier turn fails one conjunct. Composed from the two
    // existing leaf primitives rather than a new `SourceWasCastThisTurn` variant
    // (compose-don't-proliferate). `parse_inner_condition` above recognizes the
    // bare "<source> was cast" (→ `WasCast`) but not the "this turn" tightening,
    // so the compound is handled here. Rock Jockey: "You can't play lands if this
    // creature was cast this turn."
    for self_ref in ["it ", "this creature ", "this permanent ", "~ "] {
        let Some(after_ref) = nom_tag_lower(tp.lower, tp.lower, self_ref) else {
            continue;
        };
        if nom_tag_lower(after_ref, after_ref, "was cast this turn")
            .is_some_and(|remainder| remainder.trim().is_empty())
        {
            return Some(StaticCondition::And {
                conditions: vec![
                    StaticCondition::WasCast { zone: None },
                    StaticCondition::SourceEnteredThisTurn,
                ],
            });
        }
    }

    // Compound " and " splitting: try splitting on " and ", parse both halves recursively.
    // Only succeeds if BOTH halves parse independently — avoids false splits on
    // noun phrases like "artifacts and creatures".
    if let Some(condition) = try_split_compound_and(text) {
        return Some(condition);
    }

    if matches_soulbond_paired_condition(tp.lower) {
        return Some(StaticCondition::SourceIsPaired);
    }

    // Note: "you have at least N life more than your starting life total"
    // (LifeAboveStarting ≥ N) is now owned by `parse_inner_condition` above
    // (see `parse_you_have_conditions`), so both the static "as long as" gate
    // and the trigger intervening-if share one parse path. No separate arm here.

    if tp.lower == "you have max speed" || tp.lower == "have max speed" {
        return Some(StaticCondition::HasMaxSpeed);
    }
    if tp.lower == "you don't have max speed" || tp.lower == "don't have max speed" {
        return Some(StaticCondition::Not {
            condition: Box::new(StaticCondition::HasMaxSpeed),
        });
    }
    if let Some(speed_text) = nom_tag_lower(tp.lower, tp.lower, "your speed is ") {
        // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        if let Some(number_text) = speed_text.strip_suffix(" or higher") {
            // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
            if let Some((threshold, remainder)) = parse_number(number_text) {
                if remainder.trim().is_empty() {
                    return Some(StaticCondition::SpeedGE {
                        threshold: u8::try_from(threshold).ok()?,
                    });
                }
            }
        }
    }

    // "your devotion to [color(s)] is less than N" (Theros gods)
    if let Some(condition) = parse_devotion_condition(tp.lower) {
        return Some(condition);
    }

    // "the number of [quantity] is [comparator] [quantity]"
    if let Some(condition) = parse_quantity_comparison(tp.lower) {
        return Some(condition);
    }

    // "[N] or more [type] are on the battlefield" (Limited Resources)
    if let Some(condition) = parse_count_on_battlefield_condition(tp.lower) {
        return Some(condition);
    }

    // "a[n] [type] is on the battlefield" (Wirecat: "... if an enchantment is on
    // the battlefield") — singular existence gate = ObjectCount(type) >= 1.
    if let Some(condition) = parse_exists_on_battlefield_condition(tp.lower) {
        return Some(condition);
    }

    // "there are [N] or more [type] on the battlefield" (Hour of Revelation:
    // "... if there are ten or more nonland permanents on the battlefield") —
    // the existential-phrasing counterpart of the "[N] or more [type] are on the
    // battlefield" count form. Same ObjectCount(type) >= N shape.
    if let Some(condition) = parse_there_are_count_on_battlefield_condition(tp.lower) {
        return Some(condition);
    }

    // "there's a[n]/another [type] on the battlefield" (Shauku, Endbringer:
    // "... can't attack if there's another creature on the battlefield.") — the
    // singular existential of the "there are [N] or more" count form. Existence
    // gate = ObjectCount(type) >= 1; the "another " article carries source
    // exclusion through into the filter (Another prop).
    if let Some(condition) = parse_there_is_exists_on_battlefield_condition(tp.lower) {
        return Some(condition);
    }

    // "it shares a color with the most common color among all permanents
    // [or a color tied for most common]" (Heroic Defiance)
    if let Some(condition) = parse_shares_most_common_color_condition(tp.lower) {
        return Some(condition);
    }

    // "the chosen color is [color]"
    if let Some(color_name) = nom_tag_lower(tp.lower, tp.lower, "the chosen color is ") {
        let trimmed = color_name.trim().trim_end_matches('.');
        if let Ok((rest, color)) = nom_primitives::parse_color.parse(trimmed) {
            if rest.is_empty() {
                return Some(StaticCondition::ChosenColorIs { color });
            }
        }
    }

    None
}

pub(crate) fn parse_attached_static_condition(text: &str) -> Option<StaticCondition> {
    parse_static_condition(text)
        .map(|condition| rebind_source_object_quantities_to_recipient(condition, text))
}

/// CR 611.3a + CR 702.16: Parse a multi-clause conditional protection grant —
/// "protection from `<quality>` if `<condition>`, from `<quality>` if
/// `<condition>`, ..., and from `<quality>` if `<condition>`" (Dominaria's
/// Judgment: "gain protection from white if you control a Plains, from blue if
/// you control an Island, ..., and from green if you control a Forest").
///
/// Returns one `(ProtectionTarget, StaticCondition)` per clause so each color's
/// protection is gated on its OWN condition. The prior generic grant path
/// emitted a single static carrying every protection modification but only the
/// FINAL clause's condition — silently dropping the gating for every other
/// color (and leaving their qualities as raw `ProtectionTarget::CardType`
/// strings like `"white if you control a plains"`).
///
/// The trailing-condition stripper one layer up peels the FINAL clause's "if
/// `<condition>`" and re-applies it afterward, so the last clause may arrive as a
/// bare quality (`None` condition); only that final clause may omit its `if`.
/// Returns `None` for a single-clause grant or any unrecognized shape, so those
/// fall through to the existing path untouched.
pub(crate) fn parse_conditional_protection_grant_list(
    predicate: &str,
) -> Option<
    Vec<(
        crate::types::keywords::ProtectionTarget,
        Option<StaticCondition>,
    )>,
> {
    let (rest, grants) = conditional_protection_grant_list(predicate.trim()).ok()?;
    // Require full consumption and a genuine multi-clause list; a single clause
    // is parsed correctly by the generic suffix-condition path.
    (rest.trim().is_empty() && grants.len() >= 2).then_some(grants)
}

/// nom body for [`parse_conditional_protection_grant_list`]: lead-in followed by
/// one or more "from `<quality>` if `<condition>`" clauses (the leading clause's
/// "from" is consumed by the lead-in; the final one is Oxford-prefixed "and").
type ConditionalProtectionGrant = (
    crate::types::keywords::ProtectionTarget,
    Option<StaticCondition>,
);

fn conditional_protection_grant_list(
    input: &str,
) -> OracleResult<'_, Vec<ConditionalProtectionGrant>> {
    let (input, _) = alt((
        tag("gain protection from "),
        tag("gains protection from "),
        tag("have protection from "),
        tag("has protection from "),
    ))
    .parse(input)?;
    let (input, first) = conditional_protection_clause(input)?;
    let (input, rest) = many0(preceded(
        // Oxford-comma tolerant: longest separator first.
        alt((tag(", and from "), tag(", from "), tag(" and from "))),
        conditional_protection_clause,
    ))
    .parse(input)?;
    let grants = std::iter::once(first).chain(rest).collect();
    Ok((input, grants))
}

/// Parse one "`<protection quality>` if `<condition>`" clause, delegating the
/// quality to [`parse_protection_target`](crate::types::keywords::parse_protection_target)
/// and the condition run to [`parse_attached_condition_run`]. A bare trailing
/// quality (its `if <condition>` already peeled upstream) yields a `None`
/// condition for the caller to fill.
fn conditional_protection_clause(input: &str) -> OracleResult<'_, ConditionalProtectionGrant> {
    let (input, qualified) = opt((take_until(" if "), tag(" if "))).parse(input)?;
    match qualified {
        Some((quality, _)) => {
            let (input, condition) = parse_attached_condition_run(input)?;
            let target = crate::types::keywords::parse_protection_target(quality.trim());
            Ok((input, (target, Some(condition))))
        }
        None => {
            let (input, quality) = rest.parse(input)?;
            let target = crate::types::keywords::parse_protection_target(quality.trim());
            Ok((input, (target, None)))
        }
    }
}

/// CR 611.3a: rebinds an attached static's source-referential reads to the
/// attached host. `condition_text` is the clause `condition` was parsed from; it
/// decides which object holds any counters the condition asks about.
pub(crate) fn rebind_source_object_quantities_to_recipient(
    condition: StaticCondition,
    condition_text: &str,
) -> StaticCondition {
    let counter_holder = nom_condition::attached_counter_holder(&condition_text.to_lowercase());
    rebind_source_object_to_recipient(condition, counter_holder)
}

fn rebind_source_object_to_recipient(
    condition: StaticCondition,
    counter_holder: ObjectScope,
) -> StaticCondition {
    match condition {
        StaticCondition::QuantityComparison {
            lhs,
            comparator,
            rhs,
        } => StaticCondition::QuantityComparison {
            lhs: rebind_source_object_quantity_expr_to_recipient(lhs),
            comparator,
            rhs: rebind_source_object_quantity_expr_to_recipient(rhs),
        },
        StaticCondition::QuantityQuality { quantity, quality } => {
            StaticCondition::QuantityQuality {
                quantity: rebind_source_object_quantity_expr_to_recipient(quantity),
                quality,
            }
        }
        StaticCondition::And { conditions } => StaticCondition::And {
            conditions: conditions
                .into_iter()
                .map(|condition| rebind_source_object_to_recipient(condition, counter_holder))
                .collect(),
        },
        StaticCondition::Or { conditions } => StaticCondition::Or {
            conditions: conditions
                .into_iter()
                .map(|condition| rebind_source_object_to_recipient(condition, counter_holder))
                .collect(),
        },
        StaticCondition::Not { condition } => StaticCondition::Not {
            condition: Box::new(rebind_source_object_to_recipient(
                *condition,
                counter_holder,
            )),
        },
        // CR 122.1 + CR 700.7: counters on "this Equipment" / "this Aura" stay
        // on the source.
        StaticCondition::HasCounters {
            counters,
            minimum,
            maximum,
        } if counter_holder != ObjectScope::Source => StaticCondition::RecipientHasCounters {
            counters,
            minimum,
            maximum,
        },
        // CR 611.3a + CR 506.5: an attached-subject gate's "it" names the host
        // creature (Gutter Shortcut's "as long as it's attacking alone"), while the
        // source is the Aura/Equipment, which is never an attacker. The shape
        // matches the inverted form Security Bypass already produces.
        StaticCondition::SourceAttackingAlone => StaticCondition::RecipientMatchesFilter {
            filter: TargetFilter::Typed(
                TypedFilter::creature().properties(vec![FilterProp::AttackingAlone]),
            ),
        },
        other => other,
    }
}

pub(crate) fn rebind_source_object_quantity_expr_to_recipient(expr: QuantityExpr) -> QuantityExpr {
    match expr {
        QuantityExpr::Ref { qty } => QuantityExpr::Ref {
            qty: rebind_source_object_quantity_ref_to_recipient(qty),
        },
        QuantityExpr::DivideRounded {
            inner,
            divisor,
            rounding,
        } => QuantityExpr::DivideRounded {
            inner: Box::new(rebind_source_object_quantity_expr_to_recipient(*inner)),
            divisor,
            rounding,
        },
        QuantityExpr::Offset { inner, offset } => QuantityExpr::Offset {
            inner: Box::new(rebind_source_object_quantity_expr_to_recipient(*inner)),
            offset,
        },
        QuantityExpr::ClampMin { inner, minimum } => QuantityExpr::ClampMin {
            inner: Box::new(rebind_source_object_quantity_expr_to_recipient(*inner)),
            minimum,
        },
        QuantityExpr::Multiply { inner, factor } => QuantityExpr::Multiply {
            inner: Box::new(rebind_source_object_quantity_expr_to_recipient(*inner)),
            factor,
        },
        QuantityExpr::Sum { exprs } => QuantityExpr::Sum {
            exprs: exprs
                .into_iter()
                .map(rebind_source_object_quantity_expr_to_recipient)
                .collect(),
        },
        QuantityExpr::UpTo { max } => QuantityExpr::UpTo {
            max: Box::new(rebind_source_object_quantity_expr_to_recipient(*max)),
        },
        QuantityExpr::Power { base, exponent } => QuantityExpr::Power {
            base,
            exponent: Box::new(rebind_source_object_quantity_expr_to_recipient(*exponent)),
        },
        QuantityExpr::Difference { left, right } => QuantityExpr::Difference {
            left: Box::new(rebind_source_object_quantity_expr_to_recipient(*left)),
            right: Box::new(rebind_source_object_quantity_expr_to_recipient(*right)),
        },
        QuantityExpr::Max { exprs } => QuantityExpr::Max {
            exprs: exprs
                .into_iter()
                .map(rebind_source_object_quantity_expr_to_recipient)
                .collect(),
        },
        other => other,
    }
}

pub(crate) fn rebind_source_object_quantity_ref_to_recipient(qty: QuantityRef) -> QuantityRef {
    match qty {
        QuantityRef::Power {
            scope: ObjectScope::Source,
            ..
        } => QuantityRef::Power {
            scope: ObjectScope::Recipient,
            target_slot: crate::types::ability::PowerTargetSlot::Derived,
        },
        QuantityRef::BasePower {
            scope: ObjectScope::Source,
        } => QuantityRef::BasePower {
            scope: ObjectScope::Recipient,
        },
        QuantityRef::Toughness {
            scope: ObjectScope::Source,
        } => QuantityRef::Toughness {
            scope: ObjectScope::Recipient,
        },
        QuantityRef::ObjectManaValue {
            scope: ObjectScope::Source,
        } => QuantityRef::ObjectManaValue {
            scope: ObjectScope::Recipient,
        },
        other => other,
    }
}

/// CR 604.1 + CR 611.3a: resolve a static ability's gate-condition text against
/// the static's own affected set.
///
/// CR 611.3a — a continuous effect from a static ability isn't "locked in"; it
/// applies at any moment to whatever its text indicates. WHICH object its gate's
/// anaphoric "it" indicates is fixed by the static's subject: in a self-modifying
/// static (`TargetFilter::SelfRef`) "it" names the source permanent, so
/// `it's <state>` is normalized to `~ is <state>` (CR 301.5a "equipped creature";
/// CR 303.4b "enchanted"). In an attached-subject static ("Enchanted creature has shroud
/// as long as it's untapped" — Spectral Cloak) "it" names the enchanted/equipped
/// RECIPIENT and is left for the recipient grammar; binding it to the
/// Aura/Equipment would gate on a permanent that is never itself tapped or
/// attacking.
///
/// `affected` is `Option` because `StaticDefinition::affected` is: a static with
/// no affected set (`MaxUntapPerType`) is categorically not SelfRef and must not
/// be coerced into a literal it does not carry.
///
/// Authority for that binding decision within the three static-gate helpers
/// `parse_unless_static_condition`, `parse_as_long_as_static_condition` and
/// `parse_if_static_condition`: those route through here and no call site
/// re-decides it. Replaces the ternary formerly duplicated in
/// `parse_continuous_gets_has` (anthem.rs, both the as-long-as and unless arms).
///
/// The claim is deliberately NOT "every affected-bearing static gate", and NOT a
/// complete enumeration of the arms that fall outside it. Review found three
/// that build a SelfRef static and parse its gate with a bare
/// `parse_static_condition`, deciding the binding by omission — `evasion.rs`'s
/// `CanAttackWithDefender` subject arm, and `dispatch.rs`'s
/// `~ has <kw> as long as <cond>` and self-referential type-removal branches.
/// A proximity scan (a `SelfRef` assignment within ~45 lines of a
/// `parse_static_condition` call) flags substantially more than three, but that
/// instrument over-reports across sibling branches, so neither three nor its own
/// figure is a defensible count. THE COMPLETE SET IS UNMEASURED, as is whether
/// any such arm is REACHABLE with a pronoun gate. Named here so the next change
/// starts from a known-incomplete list it can extend, rather than from a
/// universal that is false.
///
/// PRE-REWRITING CALLERS ARE ENUMERATED, not permitted by predicate.
/// `parse_max_untap_per_type_static` (dispatch.rs) is the ONLY caller allowed to
/// call `rewrite_self_pronoun_subject` before/instead of routing through here,
/// and it always applies the rewrite. That is not an oversight and must not be
/// "fixed" by routing it through this helper. The two are reconciled by scope,
/// not precedence: this helper reads binding off `affected`, and
/// `MaxUntapPerType` never sets `affected` (`StaticDefinition::new` defaults it
/// to `None`), so the helper correctly declines — while that same structural
/// fact, not any rule, is why the static has no attached-subject variant and why
/// its gate is always a state check on the cap's own source.
/// Adding a second pre-rewriting caller requires re-running the census of
/// SelfRef-affected statics first. These are the only two production callers of
/// `rewrite_self_pronoun_subject`.
///
/// NORMALIZATION IS PART OF THE CONTRACT, not the caller's job.
/// `rewrite_self_pronoun_subject` matches an EXACT closed list, so a trailing
/// sentence period defeats it ("enchanted." is not "enchanted").
/// `parse_as_long_as_static_condition` does not pre-strip (its two siblings do),
/// so the period must be removed here, before the rewrite — not left to
/// `parse_static_condition`, which strips only after the rewrite has already run.
///
/// NOTE: the binding MUST stay context-gated here rather than being pushed into
/// `oracle_nom::condition` as a blanket `it's` subject arm — bare "it's" is
/// target-anaphoric in spell bodies (Awaken the Sleeper), and a blanket arm would
/// mis-bind every attached-subject static. See
/// `parse_contraction_source_state_condition`.
///
/// `subject` is the host line's printed subject. It does not widen the SelfRef
/// gate above; it only narrows which rewrite arms run inside it (the plural
/// "they haven't dealt … damage yet" arm needs [`PrintedSubject::SourceNamed`]),
/// because several callers hardcode `affected: SelfRef` for any subject.
pub(crate) fn parse_affected_scoped_static_condition(
    text: &str,
    affected: Option<&TargetFilter>,
    subject: PrintedSubject,
) -> Option<StaticCondition> {
    let text = text.trim().trim_end_matches('.');
    if matches!(affected, Some(TargetFilter::SelfRef)) {
        parse_static_condition(&rewrite_self_pronoun_subject(text, subject))
    } else {
        parse_static_condition(text)
    }
}

/// CR 611.3a: classify a static's host line by its printed subject — the ONE
/// derivation of [`PrintedSubject`]. `SourceNamed` exactly when the line opens
/// with the source's own self-reference vocabulary (`~` or a
/// `SELF_REF_TYPE_PHRASES` entry such as "this creature" / "this Aura")
/// followed by a word boundary that completes the subject; everything else
/// ("enchanted creature", "creatures you control", "each artifact", a bare
/// "it", "~'s …") is `Other`. A self-reference followed by any subject
/// connective is not a complete subject: a coordinator (`subject_list_separator`
/// or a bare " or ") or a connective (" together with ", " as well as ",
/// " plus ", " along with ") makes it a compound ("~ and enchanted creature",
/// "this creature or each other creature"), which is `Other`, so the plural
/// "they" gate is never bound to the source alone. Coordinators inside the
/// predicate ("~ can't attack or block", "~ has flying and haste") are not
/// adjacent to the self-reference and stay `SourceNamed`.
pub(crate) fn printed_subject(tp: &TextPair<'_>) -> PrintedSubject {
    let mut source_named = (
        crate::parser::oracle_nom::duration::parse_self_reference_subject,
        peek(tag::<_, _, OracleError<'_>>(" ")),
        not(peek(alt((
            subject_list_separator,
            value((), tag(" or ")),
            value((), tag(" together with ")),
            value((), tag(" as well as ")),
            value((), tag(" plus ")),
            value((), tag(" along with ")),
        )))),
    );
    match source_named.parse(tp.lower.trim_start()) {
        Ok(_) => PrintedSubject::SourceNamed,
        Err(_) => PrintedSubject::Other,
    }
}

/// Check if a static condition is `PlayerIsPoisoned { DefendingPlayer }`.
/// Chained Throatseeker's printed "can't attack unless defending player is
/// poisoned" is a valid attack restriction (CR 508.1c), but the engine does
/// not yet evaluate a poison condition against each candidate defender during
/// attack legality, so such a rider stays `Unrecognized` as an honest gap.
fn is_defending_player_poisoned_for_attack_restriction(cond: &StaticCondition) -> bool {
    matches!(
        cond,
        StaticCondition::PlayerIsPoisoned {
            player: PlayerScope::DefendingPlayer {
                reading: AttackRelationReading::Current
            }
        }
    ) || matches!(cond, StaticCondition::Not { condition } if is_defending_player_poisoned_for_attack_restriction(condition))
        || matches!(cond, StaticCondition::And { conditions } | StaticCondition::Or { conditions } if conditions.iter().any(is_defending_player_poisoned_for_attack_restriction))
}

/// Parse the trailing " unless [condition]" clause of a combat-restriction
/// static. Delegates `Not`-wrapping (with the `UnlessPay` raw-passthrough
/// exception) to the shared `parse_unless_condition` combinator so the static
/// layer and the `parse_condition` "unless " dispatch share one polarity rule.
///
/// `affected` is the host static's affected set, threaded to
/// `parse_affected_scoped_static_condition` so the gate's anaphoric "it" binds
/// to the source only for a SelfRef static (CR 611.3a).
pub(crate) fn parse_unless_static_condition(
    tp: &TextPair<'_>,
    affected: Option<&TargetFilter>,
) -> Option<StaticCondition> {
    let (_, unless_text) = tp.split_around(" unless ")?;
    let original = unless_text.original.trim().trim_end_matches('.');
    let lower = original.to_lowercase();
    if let Ok((_, condition)) = nom_condition::parse_unless_condition(&lower) {
        // CR 508.1c + CR 122.1f: "defending player is poisoned" is a valid attack
        // restriction, but candidate-defender attack-legality evaluation does not
        // support a poison condition yet. Keep the rider `Unrecognized` so the
        // restriction remains an honest gap.
        if is_defending_player_poisoned_for_attack_restriction(&condition) {
            return Some(StaticCondition::Not {
                condition: Box::new(StaticCondition::Unrecognized {
                    text: format!("unless {original}"),
                }),
            });
        }
        return Some(condition);
    }
    // CR 611.3a: "gets +X/+X unless <condition>" applies the grant precisely when
    // <condition> is false — fall back to the shared static-condition parser and
    // negate, so a recognized inner condition (e.g. Heroic Defiance's most-common-
    // color check) gates the grant instead of being swallowed as Unrecognized.
    if let Some(condition) =
        parse_affected_scoped_static_condition(original, affected, printed_subject(tp))
    {
        return Some(StaticCondition::Not {
            condition: Box::new(condition),
        });
    }
    // Preserve the Oracle unless rider in the AST so swallow/coverage see a
    // `condition` slot even when the inner clause is not yet decomposed.
    Some(StaticCondition::Not {
        condition: Box::new(StaticCondition::Unrecognized {
            text: format!("unless {original}"),
        }),
    })
}

/// True when `if_offset` points at an `if …` gate immediately preceded by `as `
/// (the `as if` phrase).
fn is_as_if_gate_marker(input: &str, if_offset: usize) -> bool {
    let Some(start) = if_offset.checked_sub(3) else {
        return false;
    };
    if !input.is_char_boundary(start) {
        return false;
    }
    tag::<_, _, OracleError<'_>>("as ")
        .parse(&input[start..if_offset])
        .is_ok()
}

/// Split a trailing `" as long as <condition>"` rider, anchored on the last
/// occurrence (restriction gates are terminal).
fn split_trailing_as_long_as(lower: &str) -> Option<&str> {
    let (_, _, tail) = nom_primitives::scan_last_at_word_boundaries_with_offset(lower, |i| {
        tag::<_, _, OracleError<'_>>("as long as ").parse(i)
    })?;
    Some(tail.trim_start())
}

/// Split a trailing `" if <condition>"` rider, skipping `as if` false positives
/// via word-boundary scanning with a nom `as ` prefix guard.
fn split_trailing_if_condition(lower: &str) -> Option<&str> {
    let (_, _, tail) = nom_primitives::scan_last_valid_at_word_boundaries_with_offset(
        lower,
        |i| tag::<_, _, OracleError<'_>>("if ").parse(i),
        |if_offset| !is_as_if_gate_marker(lower, if_offset),
    )?;
    Some(tail.trim_start())
}

fn split_trailing_if_condition_tp<'a>(tp: &'a TextPair<'a>) -> Option<&'a str> {
    let (_, _, tail_lower) = nom_primitives::scan_last_valid_at_word_boundaries_with_offset(
        tp.lower,
        |i| tag::<_, _, OracleError<'_>>("if ").parse(i),
        |if_offset| !is_as_if_gate_marker(tp.lower, if_offset),
    )?;
    let start = tp.lower.len().checked_sub(tail_lower.len())?;
    Some(tp.original.get(start..)?.trim_start())
}

/// CR 508.1c + CR 509.1b: Split the gated combat tail `<A> and can't block if <B>`
/// after the leading `"can't attack if "` marker has been consumed.
fn parse_dual_gated_combat_condition_tails(input: &str) -> OracleResult<'_, (&str, &str)> {
    let (input, attack_cond) = take_until(" and can't block if ").parse(input)?;
    let (input, _) = tag(" and can't block if ").parse(input)?;
    let (input, block_cond) = terminated(rest, opt(tag("."))).parse(input)?;
    Ok((input, (attack_cond, block_cond)))
}

/// CR 508.1c + CR 509.1b: Split a compound "~ can't attack if <A> and can't block
/// if <B>" static into two gated restrictions (The Fallen Apart).
fn parse_dual_gated_cant_attack_block(input: &str) -> OracleResult<'_, (&str, &str, &str)> {
    let (input, subject) = take_until("can't attack if ").parse(input)?;
    let (input, _) = tag("can't attack if ").parse(input)?;
    let (input, (attack_cond, block_cond)) = parse_dual_gated_combat_condition_tails(input)?;
    Ok((input, (subject, attack_cond, block_cond)))
}

fn is_self_ref_combat_subject(subject: &str) -> bool {
    let subject = subject.trim();
    subject == "~"
        || subject == "it"
        || SELF_REF_TYPE_PHRASES.contains(&subject)
        || SELF_REF_PARSE_ONLY_PHRASES.contains(&subject)
}

fn lower_subslice_to_original<'a>(tp: &'a TextPair<'a>, lower_sub: &str) -> Option<&'a str> {
    let start = lower_sub.as_ptr() as usize - tp.lower.as_ptr() as usize;
    tp.original.get(start..start + lower_sub.len())
}

fn parse_attached_combat_subject_nom(input: &str) -> OracleResult<'_, TargetFilter> {
    all_consuming(alt((
        value(
            TargetFilter::Typed(TypedFilter::permanent().properties(vec![FilterProp::EnchantedBy])),
            tag("enchanted permanent"),
        ),
        value(
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::EnchantedBy])),
            tag("enchanted creature"),
        ),
        value(
            TargetFilter::Typed(TypedFilter::land().properties(vec![FilterProp::EnchantedBy])),
            tag("enchanted land"),
        ),
        value(
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::EquippedBy])),
            tag("equipped creature"),
        ),
    )))
    .parse(input)
}

fn is_attached_combat_subject(subject: &str) -> Option<TargetFilter> {
    parse_attached_combat_subject_nom(subject.trim())
        .ok()
        .map(|(_, filter)| filter)
}

fn dual_gated_combat_affected(subject_lower: &str) -> Option<TargetFilter> {
    is_attached_combat_subject(subject_lower)
        .or_else(|| is_self_ref_combat_subject(subject_lower).then_some(TargetFilter::SelfRef))
}

fn try_parse_dual_gated_cant_attack_and_cant_block(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<Vec<StaticDefinition>> {
    let (remainder, (subject_lower, attack_cond_lower, block_cond_lower)) =
        parse_dual_gated_cant_attack_block(tp.lower).ok()?;
    let affected = dual_gated_combat_affected(subject_lower)?;
    if !remainder.trim().is_empty() || attack_cond_lower.is_empty() || block_cond_lower.is_empty() {
        return None;
    }
    let attack_cond = lower_subslice_to_original(tp, attack_cond_lower)?;
    let block_cond = lower_subslice_to_original(tp, block_cond_lower)?;
    let (Some(attack_condition), Some(block_condition)) = (
        parse_static_condition(attack_cond.trim()),
        parse_static_condition(block_cond.trim()),
    ) else {
        // CR 508.1c + CR 509.1b: both gates must decompose — an unrecognized
        // rider must not collapse to unconditional CantAttack / CantBlock.
        return Some(vec![]);
    };
    Some(vec![
        StaticDefinition::new(StaticMode::CantAttack)
            .affected(affected.clone())
            .condition(attack_condition)
            .description(text.to_string()),
        StaticDefinition::new(StaticMode::CantBlock)
            .affected(affected)
            .condition(block_condition)
            .description(text.to_string()),
    ])
}

/// CR 508.1c + CR 509.1b + CR 611.3a: Decompose `"<grant> and can't attack if
/// <A> and can't block if <B>"` into the leading grant static(s) plus gated
/// `CantAttack` and `CantBlock` companions sharing the grant's `affected`.
///
/// Without this split the dual-gate arm declines (the subject prefix carries the
/// grant) and the bare `try_split_and_cant_attack` / `try_split_and_cant_block`
/// arms decline (non-terminal gated tails), so only the pump grant is emitted.
fn try_split_grant_and_dual_gated_combat(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<Vec<StaticDefinition>> {
    type VE<'a> = OracleError<'a>;

    // `scan_preceded` resumes at word boundaries without the preceding space, so
    // match `and can't attack if ` (not ` and …`) — same as `try_split_and_cant_attack`.
    let (grant_lower, _matched, gates_lower) =
        nom_primitives::scan_preceded(tp.lower, |i: &str| {
            let (i, _) = alt((
                tag::<_, _, VE>("and can't attack if "),
                tag::<_, _, VE>("and can\u{2019}t attack if "),
            ))
            .parse(i)?;
            Ok((i, ()))
        })?;

    let (remainder, (attack_cond_lower, block_cond_lower)) =
        parse_dual_gated_combat_condition_tails(gates_lower).ok()?;
    if !remainder.trim().is_empty() || attack_cond_lower.is_empty() || block_cond_lower.is_empty() {
        return None;
    }

    let grant_text = lower_subslice_to_original(tp, grant_lower.trim())?;
    let grant_line = format!("{}.", grant_text.trim_end_matches('.'));
    let mut defs = parse_static_line_multi(&grant_line);
    if defs.is_empty() {
        return None;
    }

    let affected = defs.iter().find_map(|def| def.affected.clone())?;

    let attack_cond = lower_subslice_to_original(tp, attack_cond_lower)?;
    let block_cond = lower_subslice_to_original(tp, block_cond_lower)?;
    let (Some(attack_condition), Some(block_condition)) = (
        parse_static_condition(attack_cond.trim()),
        parse_static_condition(block_cond.trim()),
    ) else {
        return None;
    };

    for def in &mut defs {
        def.description = Some(text.to_string());
    }
    defs.push(
        StaticDefinition::new(StaticMode::CantAttack)
            .affected(affected.clone())
            .condition(attack_condition)
            .description(text.to_string()),
    );
    defs.push(
        StaticDefinition::new(StaticMode::CantBlock)
            .affected(affected)
            .condition(block_condition)
            .description(text.to_string()),
    );
    Some(defs)
}

/// CR 611.3a: A static restriction may carry a trailing gate introduced by
/// either `" as long as <condition>"` (continuous) or `" if <condition>"` (state
/// gate) — e.g. Rock Jockey: "You can't play lands if this creature was cast
/// this turn." Returns the condition text for `parse_static_condition`. The
/// `as long as` form is tried first so a card carrying both keywords anchors on
/// the continuous form; a bare `if` gate uses the last valid trailing "if"
/// (not an "as if" substring). As with the `as long as` peel, an unrecognized
/// condition downstream leaves the line unsupported rather than enforcing the
/// restriction unconditionally.
pub(crate) fn split_trailing_gate_condition(lower: &str) -> Option<&str> {
    split_trailing_as_long_as(lower).or_else(|| split_trailing_if_condition(lower))
}

/// Body-preserving sibling of [`split_trailing_gate_condition`] for callers that
/// must re-parse the pre-gate body as its own static (e.g. an extra-blocker grant
/// gated on "… as long as you're the monarch"). Returns `(body, condition)` in
/// ORIGINAL case from the SAME authority — `as long as` is tried first, then the
/// last valid `if` marker (excluding `as if`) — so trailing-gate splitting is not
/// re-implemented per call site. `body` is the line with the trailing gate
/// removed (trailing separator whitespace trimmed); `condition` is the gate's
/// condition text for [`parse_static_condition`]. The word-boundary scan yields
/// the marker's byte offset, so the original-case body/condition are recovered by
/// slicing `tp.original` (mirroring `split_trailing_if_condition_tp`).
pub(crate) fn split_trailing_gate_condition_with_body<'a>(
    tp: &'a TextPair<'a>,
) -> Option<(&'a str, &'a str)> {
    let (marker_offset, _, tail_lower) =
        nom_primitives::scan_last_at_word_boundaries_with_offset(tp.lower, |i| {
            tag::<_, _, OracleError<'_>>("as long as ").parse(i)
        })
        .or_else(|| {
            nom_primitives::scan_last_valid_at_word_boundaries_with_offset(
                tp.lower,
                |i| tag::<_, _, OracleError<'_>>("if ").parse(i),
                |if_offset| !is_as_if_gate_marker(tp.lower, if_offset),
            )
        })?;
    let condition_start = tp.lower.len().checked_sub(tail_lower.len())?;
    let condition = tp.original.get(condition_start..)?.trim_start();
    let body = tp.original.get(..marker_offset)?.trim_end();
    Some((body, condition))
}

/// CR 508.1c / CR 509.1b: Parse the trailing " if [condition]" clause of a
/// combat-restriction static ("~ can't attack if defending player controls an
/// untapped land"; "~ can't block if you control an untapped land"). Mirrors
/// `parse_unless_static_condition`; delegates the condition body to
/// `parse_affected_scoped_static_condition` → `parse_static_condition` →
/// `parse_inner_condition` (the single authority for game-state conditions).
pub(crate) fn parse_if_static_condition(
    tp: &TextPair<'_>,
    affected: Option<&TargetFilter>,
) -> Option<StaticCondition> {
    let condition_text = split_trailing_if_condition_tp(tp)?;
    parse_affected_scoped_static_condition(condition_text, affected, printed_subject(tp))
}

/// CR 611.3a: Parse the trailing " as long as [condition]" clause of a
/// combat-restriction static ("~ can't attack or block as long as it has a stun
/// counter on it" — Seer of the Bright Side). "As long as" and "if" both express
/// a continuous game-state gate on a static ability (CR 611.3a), so this mirrors
/// [`parse_if_static_condition`] exactly, delegating the condition body to
/// `parse_affected_scoped_static_condition` → `parse_static_condition` →
/// `parse_inner_condition` (the single authority for
/// game-state conditions). Restriction arms peel "unless"/"if" but historically
/// dropped the "as long as" rider on their SelfRef restriction, enforcing it
/// unconditionally; this closes that keyword gap without touching the shared
/// condition grammar.
pub(crate) fn parse_as_long_as_static_condition(
    tp: &TextPair<'_>,
    affected: Option<&TargetFilter>,
) -> Option<StaticCondition> {
    // CR 611.3a vs duration seam: "for as long as" is effect-duration/provenance
    // text (`Duration::ForAsLongAs` — Promise of Loyalty: "... can't attack you
    // or planeswalkers you control for as long as it has a vow counter on it"),
    // NOT a trailing static-restriction gate. Only a bare "as long as" introduces
    // a continuous game-state gate here; reject the "for as long as" form so it
    // stays with the duration/effect pipeline rather than being mis-attached as a
    // static condition.
    if tp.split_around(" for as long as ").is_some() {
        return None;
    }
    let (_, as_long_as_text) = tp.split_around(" as long as ")?;
    parse_affected_scoped_static_condition(as_long_as_text.original, affected, printed_subject(tp))
}

/// Result of the combat-tax nom parse.
pub(crate) struct CombatTaxParse {
    pub(super) mode: StaticMode,
    pub(super) affected: TargetFilter,
    pub(super) base_cost: ManaCost,
    pub(super) scaling: crate::types::ability::UnlessPayScaling,
    /// CR 506.3 + CR 508.1d: Which declared attacks this tax applies to. `None`
    /// for the block side and for tax-attack lines with no explicit defender
    /// scope. `Some(AttackTargetFilter::Player)` for "...attack you...";
    /// `Some(AttackTargetFilter::PlayerOrPlaneswalker)` for "...attack you or
    /// planeswalkers you control...".
    pub(super) defended: Option<crate::types::triggers::AttackTargetFilter>,
}

/// Subject axis of the combat-tax grammar.
#[derive(Debug, Clone)]
pub(crate) enum CombatTaxSubject {
    /// "[Color] creatures [can't attack you]" — applies to opponents' creatures.
    /// CR 105.2: the optional `FilterProp` carries a color predicate
    /// (`HasColor` for "Red creatures", `NotColor` for "Nonblack creatures" —
    /// Elephant Grass). `None` is the bare "Creatures" form (Ghostly Prison).
    Creatures(Option<FilterProp>),
    /// "Enchanted creature [can't attack]" — aura attached-to creature form (Brainwash).
    EnchantedCreature,
    /// CR 122.1: "Each creature with one or more counters on it [can't attack you]"
    /// — counter-gated subject form (Nils, Discipline Enforcer). Applies to every
    /// creature on the battlefield carrying at least one counter; pairs naturally
    /// with per-affected cost scaling driven by the attacker's counter count.
    EachCreatureWithCounters,
    /// CR 508.1d / CR 509.1c: "~ can't attack [or block] unless you pay {N} ..."
    /// — self-referential combat tax on the source permanent itself (Myr
    /// Prototype, Phyrexian Marauder). The affected filter is `SelfRef`.
    SourcePermanent,
}

pub(crate) fn parse_for_each_cost_quantity(input: &str) -> OracleResult<'_, QuantityRef> {
    let (input, _) = tag_no_case::<_, _, OracleError<'_>>(" for each ").parse(input)?;
    let lowered = input.trim_end_matches('.').to_lowercase();
    let (_, quantity) =
        super::oracle_nom::quantity::parse_for_each_clause_ref_complete_deferred(&lowered)
            .map_err(|_| {
                nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Fail))
            })?;
    Ok(("", quantity))
}

/// Parse ", where X is the number of <filter>" → `QuantityRef::ObjectCount {...}`.
/// Used by Sphere of Safety. Delegates to the shared `parse_quantity_ref`
/// which handles "the number of <filter>" as a single alternative.
///
/// CR 122.1: Also recognizes the untyped-counter anaphoric phrasing ", where X
/// is the number of counters on that creature" → `QuantityRef::AnyCountersOnTarget`.
/// The shared `parse_quantity_ref` rejects this because it requires a non-empty
/// counter-type prefix; Nils, Discipline Enforcer's text omits the counter type,
/// so the dedicated branch is tried first.
pub(crate) fn parse_dynamic_x_clause(input: &str) -> OracleResult<'_, QuantityRef> {
    use crate::parser::oracle_nom::error::OracleError;

    let (input, _) = tag_no_case::<_, _, OracleError<'_>>(", where x is ").parse(input)?;
    let input = input.trim_end_matches('.');

    // CR 122.1: Untyped counter anaphor — only matches when it consumes the
    // ENTIRE clause after terminal sentence punctuation is removed. A bare
    // `Ok((_, _))` check here would discard whatever followed the anaphor
    // instead of rejecting it, the same class of bug
    // fixed below for the general delegate — see that comment for the
    // concrete misparse this guards against.
    if let Ok(("", _)) = alt((
        tag_no_case::<_, _, OracleError<'_>>("the number of counters on that creature"),
        tag_no_case::<_, _, OracleError<'_>>("the number of counters on that permanent"),
    ))
    .parse(input)
    {
        return Ok((
            "",
            QuantityRef::CountersOn {
                scope: ObjectScope::Target,
                counter_type: None,
            },
        ));
    }

    // Delegate to the shared quantity-ref combinator which is case-sensitive on
    // lowercase patterns ("the number of"). Normalize to lowercase for the
    // remaining phrase so the upstream combinators match.
    //
    // Both callers of this function (`try_parse_dynamic_x_cost_reduction`'s
    // "where X is <count>" cost-reduction tail, and the combat-tax
    // `dynamic_qty` slot in `evasion.rs`) treat this function's returned
    // remainder as authoritative: they resume parsing (or check
    // full-consumption) from whatever `&str` comes back here, not from
    // `input`. `parse_quantity_ref` (non-complete) matches a recognized
    // phrase as a PREFIX and happily returns leftover text as its remainder
    // — but unconditionally collapsing that remainder to `""` below would
    // silently swallow a qualifier the phrase never actually matched. E.g.
    // "the amount of damage dealt this way" only matches the bare
    // "damage dealt" arm up to that point; the leftover " this way" would be
    // discarded and the clause misread as `EventContextAmount` instead of
    // the distinct `PreviousEffectAmount` meaning "this way" carries (CR
    // 608.2h vs the "this way" family below it in quantity.rs), or instead
    // of staying an honest unsupported gap when no arm actually spans the
    // full qualified phrase. `parse_quantity_ref_complete` requires the
    // entire (trimmed) phrase to be consumed and errors instead of
    // truncating, so an unrecognized qualified phrase stays an honest gap.
    let lowered = input.to_lowercase();
    let (_, quantity) = super::oracle_nom::quantity::parse_quantity_ref_complete(&lowered)
        .map_err(|e| match e {
            nom::Err::Error(_) | nom::Err::Failure(_) => {
                nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Fail))
            }
            nom::Err::Incomplete(n) => nom::Err::Incomplete(n),
        })?;
    // `parse_quantity_ref_complete` already required full consumption of
    // `lowered`, so returning an empty remainder here is honest, not
    // discarding — unlike the direct `parse_quantity_ref` call this replaced.
    Ok(("", quantity))
}

/// Parse "your devotion to [color(s)] is less than N" or "is N or greater".
pub(crate) fn parse_devotion_condition(lower: &str) -> Option<StaticCondition> {
    let rest = nom_tag_lower(lower, lower, "your devotion to ")?;

    // Split at " is " to get colors and comparison
    let (color_text, comparison) = rest.split_once(" is ")?; // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.

    // Parse colors: "white", "blue and red", "white and black"
    let colors = parse_color_list(color_text)?;

    // Parse comparison: "less than N" or "N or greater"
    // CR 110.4b: "less than N" means NOT (devotion >= N), "N or greater" means devotion >= N.
    if let Some(n_text) = nom_tag_lower(comparison, comparison, "less than ") {
        let threshold = parse_number(n_text.trim())?.0;
        return Some(StaticCondition::Not {
            condition: Box::new(StaticCondition::DevotionGE { colors, threshold }),
        });
    }

    // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
    if let Some(n_rest) = comparison.strip_suffix(" or greater") {
        // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        let threshold = parse_number(n_rest.trim())?.0;
        return Some(StaticCondition::DevotionGE { colors, threshold });
    }

    None
}

/// Parse a color list like "white", "blue and red", "white, blue, and black".
/// Parse a list of color names: "red", "white and blue", "red, white, and blue".
///
/// Delegates individual color word recognition to the shared nom color combinator.
pub(crate) fn parse_color_list(text: &str) -> Option<Vec<crate::types::mana::ManaColor>> {
    /// Parse a single color name using the nom combinator with case normalization.
    fn color_from_name(s: &str) -> Option<crate::types::mana::ManaColor> {
        let lower = s.trim().to_ascii_lowercase();
        let (rest, color) = nom_primitives::parse_color.parse(&lower).ok()?;
        if rest.is_empty() {
            Some(color)
        } else {
            None
        }
    }

    // Try single color first
    if let Some(c) = color_from_name(text) {
        return Some(vec![c]);
    }

    // "X and Y"
    // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
    if let Some((a, b)) = text.split_once(" and ") {
        // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        let mut colors = Vec::new();
        // Handle "X, Y, and Z" — a would be "X, Y" and b would be "Z"
        for part in a.split(", ") {
            colors.push(color_from_name(part)?);
        }
        colors.push(color_from_name(b)?);
        return Some(colors);
    }

    None
}

/// CR 105.2 + CR 611.3a: "it shares a color with the most common color among all
/// permanents[ or a color tied for most common]" (Heroic Defiance) →
/// `SharesColorWithMostCommonColorAmongPermanents`. The optional "or a color tied
/// for most common" tail is redundant — the runtime predicate already treats
/// every color at the maximum count as most-common — so both phrasings map to the
/// same condition.
pub(crate) fn parse_shares_most_common_color_condition(lower: &str) -> Option<StaticCondition> {
    let (rest, _) = tag::<_, _, OracleError<'_>>(
        "it shares a color with the most common color among all permanents",
    )
    .parse(lower)
    .ok()?;
    let (rest, _) = opt(tag::<_, _, OracleError<'_>>(
        " or a color tied for most common",
    ))
    .parse(rest)
    .ok()?;
    rest.trim()
        .is_empty()
        .then_some(StaticCondition::SharesColorWithMostCommonColorAmongPermanents)
}

/// CR 611.3a: "[N] or more [type] are on the battlefield" → a count
/// `QuantityComparison` (Limited Resources: "ten or more lands are on the
/// battlefield"). Modeled as `ObjectCount(type) >= N`; the gate is then attached
/// by the shared "as long as <condition>" machinery to the host static.
pub(crate) fn parse_count_on_battlefield_condition(lower: &str) -> Option<StaticCondition> {
    count_on_battlefield_condition(lower)
        .ok()
        .and_then(|(rest, cond)| rest.trim().is_empty().then_some(cond))
}

/// CR 611.3a: "there are [N] or more [type] on the battlefield" → the same count
/// gate as `count_on_battlefield_condition` (`ObjectCount(type) >= N`) but in the
/// existential "there are …" phrasing (Hour of Revelation: "This spell costs {3}
/// less to cast if there are ten or more nonland permanents on the
/// battlefield."). The count form anchors "are on the battlefield" after the
/// type; this form fronts the "there are" existential and closes with a bare
/// "on the battlefield".
pub(crate) fn parse_there_are_count_on_battlefield_condition(
    lower: &str,
) -> Option<StaticCondition> {
    there_are_count_on_battlefield_condition(lower)
        .ok()
        .and_then(|(rest, cond)| rest.trim().is_empty().then_some(cond))
}

/// CR 611.3a: "there's a[n]/another [type] on the battlefield" → an existence
/// gate `ObjectCount(type) >= 1` (Shauku, Endbringer: "Shauku can't attack if
/// there's another creature on the battlefield."). The singular existential
/// counterpart of `there_are_count_on_battlefield_condition` ("there are [N] or
/// more [type] …"): it fronts the "there's"/"there is" existential and closes
/// with a bare "on the battlefield" (no trailing "is"/"are", unlike
/// `exists_on_battlefield_condition`, which anchors "is on the battlefield").
///
/// The indefinite article "a "/"an " is stripped, but "another " is preserved so
/// `parse_type_phrase_folding` attaches the source-exclusion `Another` prop — "another
/// creature" must count creatures OTHER than the source (else the source itself
/// would satisfy its own gate and the restriction would never lift).
pub(crate) fn parse_there_is_exists_on_battlefield_condition(
    lower: &str,
) -> Option<StaticCondition> {
    there_is_exists_on_battlefield_condition(lower)
        .ok()
        .and_then(|(rest, cond)| rest.trim().is_empty().then_some(cond))
}

fn there_is_exists_on_battlefield_condition(input: &str) -> OracleResult<'_, StaticCondition> {
    let (input, _) = alt((tag("there's "), tag("there is "))).parse(input)?;
    let (input, subject) = take_until(" on the battlefield").parse(input)?;
    let (input, _) = tag(" on the battlefield").parse(input)?;
    let subject = subject.trim();
    // Strip the indefinite article ("a"/"an") but keep "another " — parse_article's
    // trailing-space word boundary leaves "another <type>" (source exclusion) intact.
    let (type_text, _) = opt(nom_primitives::parse_article).parse(subject)?;
    let (filter, remainder) = parse_type_phrase_folding(type_text.trim());
    if matches!(filter, TargetFilter::Any) || !remainder.trim().is_empty() {
        return Err(nom::Err::Error(OracleError::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok((
        input,
        StaticCondition::QuantityComparison {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount { filter },
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 1 },
        },
    ))
}

fn there_are_count_on_battlefield_condition(input: &str) -> OracleResult<'_, StaticCondition> {
    let (input, _) = tag("there are ").parse(input)?;
    let (input, n) = nom_primitives::parse_number(input)?;
    let (input, _) = tag(" or more ").parse(input)?;
    let (input, type_text) = take_until(" on the battlefield").parse(input)?;
    let (input, _) = tag(" on the battlefield").parse(input)?;
    let (filter, remainder) = parse_type_phrase_folding(type_text.trim());
    if matches!(filter, TargetFilter::Any) || !remainder.trim().is_empty() {
        return Err(nom::Err::Error(OracleError::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok((
        input,
        StaticCondition::QuantityComparison {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount { filter },
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: n as i32 },
        },
    ))
}

fn count_on_battlefield_condition(input: &str) -> OracleResult<'_, StaticCondition> {
    let (input, n) = nom_primitives::parse_number(input)?;
    let (input, _) = tag(" or more ").parse(input)?;
    let (input, type_text) = take_until(" are on the battlefield").parse(input)?;
    let (input, _) = tag(" are on the battlefield").parse(input)?;
    let (filter, remainder) = parse_type_phrase_folding(type_text.trim());
    if matches!(filter, TargetFilter::Any) || !remainder.trim().is_empty() {
        return Err(nom::Err::Error(OracleError::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok((
        input,
        StaticCondition::QuantityComparison {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount { filter },
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: n as i32 },
        },
    ))
}

/// CR 611.3a: "a[n] [type] is on the battlefield" → an existence gate, i.e.
/// `ObjectCount(type) >= 1` (Wirecat: "This creature can't attack or block if an
/// enchantment is on the battlefield."). Singular counterpart of
/// `count_on_battlefield_condition` ("[N] or more [type] are on the
/// battlefield"); it reuses the same `ObjectCount >= n` shape with `n = 1`. The
/// type phrase must consume the whole subject, mirroring the count form's guard.
pub(crate) fn parse_exists_on_battlefield_condition(lower: &str) -> Option<StaticCondition> {
    exists_on_battlefield_condition(lower)
        .ok()
        .and_then(|(rest, cond)| rest.trim().is_empty().then_some(cond))
}

fn exists_on_battlefield_condition(input: &str) -> OracleResult<'_, StaticCondition> {
    let (input, _) = alt((tag("an "), tag("a "))).parse(input)?;
    let (input, type_text) = take_until(" is on the battlefield").parse(input)?;
    let (input, _) = tag(" is on the battlefield").parse(input)?;
    let (filter, remainder) = parse_type_phrase_folding(type_text.trim());
    if matches!(filter, TargetFilter::Any) || !remainder.trim().is_empty() {
        return Err(nom::Err::Error(OracleError::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok((
        input,
        StaticCondition::QuantityComparison {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount { filter },
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 1 },
        },
    ))
}

/// Parse "the number of [quantity] is [comparator] [quantity]" into a QuantityComparison.
pub(crate) fn parse_quantity_comparison(lower: &str) -> Option<StaticCondition> {
    let rest = nom_tag_lower(lower, lower, "the number of ")?;
    let (lhs_text, comparison) = rest.split_once(" is ")?; // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
    let lhs = parse_quantity_ref(lhs_text)?;
    let (comparator, rhs_text) = parse_comparator_prefix(comparison)?;
    let rhs = parse_quantity_ref(rhs_text.trim())?;
    Some(StaticCondition::QuantityComparison {
        lhs: QuantityExpr::Ref { qty: lhs },
        comparator,
        rhs: QuantityExpr::Ref { qty: rhs },
    })
}

/// Recognizes a continuous-predicate verb at the head of `input` — the same
/// vocabulary `find_continuous_predicate_start` scans for (gets/get, gains/gain,
/// has/have, loses/lose), in nom form so callers can split a subject from its
/// predicate with `nom_primitives::scan_split_at_phrase`.
pub(crate) fn parse_continuous_predicate_verb(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag("gets "),
            tag("get "),
            tag("gains "),
            tag("gain "),
            tag("has "),
            tag("have "),
            tag("loses "),
            tag("lose "),
        )),
    )
    .parse(input)
}

pub(crate) fn find_continuous_predicate_start(lower: &str) -> Option<usize> {
    [
        " gets ", " get ", " gains ", " gain ", " has ", " have ", " loses ", " lose ",
    ]
    .into_iter()
    .filter_map(|marker| lower.find(marker))
    .min()
}

/// CR 108.3 + CR 109.4: Strip a leading negated-ownership qualifier ("but don't
/// own", "but do not own") from a "<subject> you control" predicate tail.
///
/// The "<X> you control" dispatch arms (`creatures you control `, `other
/// creatures you control `) consume the `you control` controller anchor before
/// the predicate, so a trailing "but don't own" qualifier would otherwise be
/// silently dropped from the affected filter. Returns the
/// negation of `FilterProp::Owned { You }` and
/// the remaining predicate text when the qualifier is present. The companion
/// "but don't own" handling in `parse_type_phrase_folding` covers the full-subject path
/// (Laughing Jasper Flint's "Creatures you control but don't own are
/// Mercenaries …"); this is the controller-prefix-consumed sibling.
pub(crate) fn strip_negated_ownership_qualifier(after_prefix: &str) -> Option<(FilterProp, &str)> {
    type VE<'a> = OracleError<'a>;
    for qualifier in [
        "but don't own ",
        "but do not own ",
        "but doesn't own ",
        "but does not own ",
    ] {
        if let Ok((rest, _)) = tag::<_, _, VE>(qualifier).parse(after_prefix) {
            return Some((
                crate::parser::oracle_util::not_owned_by(ControllerRef::You),
                rest,
            ));
        }
    }
    None
}

pub(crate) fn parse_qualified_creatures_you_control_suffix<'a>(
    subject_prefix: &str,
    after_prefix: &'a str,
    after_prefix_lower: &str,
) -> Option<(TargetFilter, &'a str)> {
    let subject_end = find_continuous_predicate_start(after_prefix_lower)?;
    let qualifier = after_prefix[..subject_end].trim();
    if qualifier.is_empty() {
        return None;
    }

    let subject = format!("{subject_prefix} {qualifier}");
    let filter = parse_continuous_subject_filter(&subject)?;
    let predicate_text = after_prefix[subject_end + 1..].trim_start();
    Some((filter, predicate_text))
}

/// CR 611.3a: Split an Oxford-comma / "and" / "or" / "and/or" subject list into
/// its item text slices — "Skeletons, Vampires, and Zombies" →
/// `["Skeletons", "Vampires", "Zombies"]`; "Plants and Treefolk" →
/// `["Plants", "Treefolk"]`; a single subject → one item.
///
/// Uses `separated_list1(separator, item)` — the same idiom as
/// [`parse_subtype_or_list_prefix_with_word_parser`] — where each item is the
/// maximal run of characters that does not begin a list separator. Unlike a
/// word-boundary scan (which only ever tries a match at the start of a word and
/// so can never match a separator that begins with a comma or a leading space),
/// this consumes a separator wherever it actually starts, so a shared-suffix
/// Oxford list splits into *every* item rather than collapsing to one.
///
/// A bare comma is only a list separator inside a *coordinated* enumeration:
/// English writes a genuine subject union as "A, B, and C" / "A and B" /
/// "A or B" — always with a coordinating conjunction before the final item. A
/// bare-comma sequence with no coordinator is instead a stack of pre-nominal
/// adjectives modifying one shared head noun ("Noncreature, non-Equipment
/// artifacts" — Dan Lewis: artifacts that are noncreature AND non-Equipment),
/// which is a *single* subject, not a union. A pure `", "` split cannot tell the
/// two apart — both "Noncreature" and "non-Equipment artifacts" anchor as valid
/// standalone subjects — so this gates bare-comma splitting on the presence of a
/// coordinator ([`list_has_coordinator`]). Without one, the whole descriptor is
/// returned as a single item and the caller defers to the single-subject path.
///
/// Bare " or " is also excluded from the separator grammar (it would split an
/// intra-subject qualifier like "with power 3 or greater"); only the
/// comma-anchored ", or " is a separator. As a final backstop, the caller
/// re-parses every item as a controller-anchored subject and rejects the whole
/// compound (`None`) unless each one anchors, so an over-split can never emit a
/// wrong `Or`.
fn split_subject_list(text: &str) -> Vec<&str> {
    // Not a coordinated enumeration → one subject (do not split bare commas).
    if !list_has_coordinator(text) {
        return vec![text.trim()];
    }

    // One list item: one or more characters, none of which begins a separator.
    fn subject_list_item(input: &str) -> OracleResult<'_, &str> {
        recognize(many1(preceded(not(subject_list_separator), anychar))).parse(input)
    }

    match separated_list1(subject_list_separator, subject_list_item).parse(text) {
        // Require the split to consume the whole list (a trailing/dangling
        // separator leaves `rest` non-empty) — otherwise treat it as one item.
        Ok((rest, items)) if rest.trim().is_empty() => items.into_iter().map(str::trim).collect(),
        _ => vec![text.trim()],
    }
}

/// True when `text` carries a coordinating conjunction ("and" / "or" / "and/or")
/// at a word boundary — the syntactic marker of a genuine enumeration. Matched
/// without the leading space because [`nom_primitives::scan_at_word_boundaries`]
/// lands on each word start; the trailing space keeps "or"/"and" from matching
/// inside a word ("Warriors", "Orcs"). Oracle text writes these coordinators
/// lowercase mid-subject, so the original-case `text` matches directly.
fn list_has_coordinator(text: &str) -> bool {
    nom_primitives::scan_at_word_boundaries(text, |i: &str| {
        alt((
            tag::<_, _, OracleError<'_>>("and/or "),
            tag("and "),
            tag("or "),
        ))
        .parse(i)
    })
    .is_some()
}

/// One subject-list connector token. Ordered longest/most-specific first so that
/// at a comma position ", and " wins over ", " (no dangling comma on the item).
fn subject_list_separator(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag::<_, _, OracleError<'_>>(", and/or "),
            tag(", and "),
            tag(", or "),
            tag(" and/or "),
            tag(" and "),
            tag(", "),
        )),
    )
    .parse(input)
}

fn coordinated_spell_descriptor(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        all_consuming((
            opt(terminated(nom_primitives::parse_color, space1)),
            separated_list1(
                alt((subject_list_separator, value((), tag(" or ")))),
                nom_primitives::parse_core_type,
            ),
            preceded(space1, alt((tag("spells"), tag("spell")))),
        )),
    )
    .parse(input)
}

fn parse_shared_controller_compound_subject_filter(subject: &TextPair<'_>) -> Option<TargetFilter> {
    let (descriptor, suffix) = parse_subject_suffix(subject, " you control")
        .map(|descriptor| (descriptor, " you control"))
        .or_else(|| {
            parse_subject_suffix(subject, " your opponents control")
                .map(|descriptor| (descriptor, " your opponents control"))
        })?;

    // CR 109.2b + CR 109.5 + CR 205.2b: every coordinated card type shares
    // the terminal spell noun and controller. Fold the whole phrase so a
    // leading color also applies across the shared description.
    let descriptor_lower = descriptor.lower.trim();
    if list_has_coordinator(descriptor_lower)
        && coordinated_spell_descriptor(descriptor_lower).is_ok()
    {
        let (filter, rest) = parse_type_phrase_folding(subject.original);
        if rest.trim().is_empty()
            && matches!(&filter, TargetFilter::Or { filters } if filters.len() > 1)
        {
            return Some(scope_target_spell_phrase(filter, subject.lower));
        }
    }

    // A leading distribution word ("Other <list>", "Each other <list>", "Each
    // <list>") applies across EVERY list item, so strip it here and re-attach
    // "other " to each item's subject. A mid-list "other" (Grimlock: "…, and
    // other Transformers creatures") stays on its own item and is handled by
    // `parse_continuous_subject_filter` when that item is parsed.
    let descriptor_original = descriptor.original.trim();
    let descriptor_lower_owned = descriptor_original.to_lowercase();
    let descriptor_tp = TextPair::new(descriptor_original, &descriptor_lower_owned);
    let (list_text, distribute_other) =
        if let Some(rest) = nom_tag_tp(&descriptor_tp, "each other ") {
            (rest.original.trim(), true)
        } else if let Some(rest) = nom_tag_tp(&descriptor_tp, "other ") {
            (rest.original.trim(), true)
        } else if let Some(rest) = nom_tag_tp(&descriptor_tp, "each ") {
            (rest.original.trim(), false)
        } else {
            (descriptor_original, false)
        };
    if list_text.is_empty() {
        return None;
    }

    // Split the full Oxford-comma / and / or subject list into its items. A
    // single item is not a compound subject — defer to the single-subject path.
    let items = split_subject_list(list_text);
    if items.len() < 2 {
        return None;
    }

    let mut filters = Vec::new();
    for item in items {
        if item.is_empty() {
            return None;
        }
        let item_subject = if distribute_other {
            format!("other {item}{suffix}")
        } else {
            format!("{item}{suffix}")
        };
        let item_filter = parse_continuous_subject_filter(&item_subject)?;
        // Fail-safe: an intra-subject mis-split (e.g. a qualifier containing
        // "and") yields an item that isn't a controller-anchored subject, so we
        // bail to `None` and let the caller's other handlers try — never emit a
        // wrong Or.
        if !filter_has_source_or_controller_anchor(&item_filter) {
            return None;
        }
        push_or_filter_branch(&mut filters, item_filter);
    }
    Some(TargetFilter::Or { filters })
}

/// CR 702.143d (and the CR 702 alternative-cost cast-from-off-zone family):
/// parse "<type> cards in your hand [without <kw>] have <kw>. Its <kw> cost is
/// equal to its mana cost reduced by {N}." into a continuous
/// `AddKeywordWithDerivedCost` static (Singing Towers of Darillium). The granted
/// keyword name selects the `CostBearingKeywordKind`, so a future
/// "... have madness. Its madness cost is …" card reuses this branch with a
/// different kind. Combinator dispatch throughout — the per-recipient "without
/// foretell" dedup is enforced by the off-zone applier, so the leading "without
/// <kw>" qualifier is consumed but not re-encoded in the affected filter.
pub(crate) fn parse_hand_cards_have_derived_cost_keyword(text: &str) -> Option<StaticDefinition> {
    let stripped = strip_reminder_text(text);
    let lower = stripped.to_lowercase();
    let tp = TextPair::new(&stripped, &lower);
    let tp = nom_tag_tp(&tp, "each ").unwrap_or(tp);
    let (type_tp, after_hand) = tp.split_around(" in your hand ")?;

    fn kw_word(i: &str) -> OracleResult<'_, &str> {
        take_while1(|c: char| c.is_ascii_alphabetic()).parse(i)
    }
    fn body(i: &str) -> OracleResult<'_, (&str, ManaCost)> {
        // Optional "without <kw> " qualifier before "has/have <kw>".
        let (i, _) = opt((tag("without "), kw_word, tag(" ")).map(|_| ())).parse(i)?;
        let (i, _) = alt((tag("has "), tag("have "))).parse(i)?;
        let (i, kw1) = kw_word(i)?;
        let (i, _) = tag(". its ").parse(i)?;
        let (i, kw2) = kw_word(i)?;
        let (i, _) = tag(" cost is equal to its mana cost reduced by ").parse(i)?;
        let (i, reduction) = nom_primitives::parse_mana_cost(i)?;
        let (i, _) = opt(tag(".")).parse(i)?;
        if !kw1.eq_ignore_ascii_case(kw2) {
            return Err(nom::Err::Error(OracleError::new(
                i,
                nom::error::ErrorKind::Verify,
            )));
        }
        Ok((i, (kw1, reduction)))
    }
    let (_, (kw_name, reduction)) = body(after_hand.lower).ok()?;

    let kind = crate::types::keywords::CostBearingKeywordKind::from_name(kw_name)?;

    // Affected: the parsed type phrase (e.g. "nonland card"), owned by "you",
    // restricted to your hand. The off-zone applier reads each recipient's mana
    // cost to derive the granted cost.
    let (base_filter, rest) = parse_type_phrase_folding(type_tp.original.trim());
    if !rest.trim().is_empty() {
        return None;
    }
    let TargetFilter::Typed(mut typed) = base_filter else {
        return None;
    };
    typed = typed.controller(ControllerRef::You);
    typed.properties.push(FilterProp::InAnyZone {
        zones: vec![Zone::Hand],
    });

    Some(
        StaticDefinition::continuous()
            .affected(TargetFilter::Typed(typed))
            .modifications(vec![ContinuousModification::AddKeywordWithDerivedCost {
                kind,
                derivation: crate::types::ability::CostDerivation::ManaCostReducedBy(reduction),
            }])
            .description(text.to_string()),
    )
}

/// CR 607.2d / CR 607.2m (by analogy): parse "<type> controlled by players who
/// last chose <label>" into the base type filter carrying
/// `FilterProp::ControllerChoseLabel`. Splits on the "controlled by player[s]
/// who last chose " head, parses the leading type phrase (must fully consume),
/// and canonicalizes the trailing anchor label. Returns `None` for any other
/// shape so it never shadows the generic subject parser.
fn parse_controlled_by_anchor_subject_filter(subject: &TextPair<'_>) -> Option<TargetFilter> {
    let (type_tp, label_tp) = subject
        .split_around(" controlled by players who last chose ")
        .or_else(|| subject.split_around(" controlled by player who last chose "))?;
    let (type_filter, rest) = parse_type_phrase_folding(type_tp.original.trim());
    if !rest.trim().is_empty() || matches!(type_filter, TargetFilter::Any) {
        return None;
    }
    let label = canonicalize_anchor_label(label_tp.original.trim());
    if label.is_empty() {
        return None;
    }
    Some(merge_filter_prop(
        type_filter,
        FilterProp::ControllerChoseLabel { label },
    ))
}

/// True when `filter` is a typed filter carrying a creature subtype constraint.
/// The gate for the bare tribal compound below, so a generic
/// "creatures and <X>" compound is left to the type-phrase fallback.
fn filter_carries_subtype(filter: &TargetFilter) -> bool {
    matches!(
        filter,
        TargetFilter::Typed(tf)
            if tf.type_filters.iter().any(|t| matches!(t, TypeFilter::Subtype(_)))
    )
}

/// CR 205.3m: True when the branch text explicitly names creatures. This gate
/// keeps the bare tribal compound to CREATURE anthems (Verdeloth's "Saproling
/// creatures" / "Treefolk creatures") and off subjects whose subtype belongs to
/// a different set — Life and Limb's "All Forests and all Saprolings", where
/// "Forests" is a LAND subtype that this creature-tribal helper must not
/// reinterpret as a creature (#5147). `filter_carries_subtype` alone accepts any
/// subtype (including land/artifact), so the explicit head noun is required.
fn branch_names_creatures(original: &str) -> bool {
    original
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w.eq_ignore_ascii_case("creature") || w.eq_ignore_ascii_case("creatures"))
}

/// CR 611.3a: A bare (battlefield-wide, no-controller) compound tribal anthem
/// subject where each branch carries its own creature subtype and the second may
/// take a per-branch "other" source exclusion — "<subtype> creatures and [other]
/// <subtype> creatures" (Verdeloth the Ancient: "Saproling creatures and other
/// Treefolk creatures get +1/+1"). The controller-scoped compound is handled by
/// [`parse_shared_controller_compound_subject_filter`]; this is the tribal
/// battlefield form. Each branch delegates to [`parse_continuous_subject_filter`]
/// (so "other Treefolk creatures" picks up the `Another` source exclusion via the
/// existing "other " arm), and the branches are OR'd. Both branches MUST resolve
/// to subtype-scoped typed filters, so a generic "creatures and <X>" compound is
/// left for the fallback rather than over-claimed.
fn parse_bare_compound_subtype_subject_filter(subject: &TextPair<'_>) -> Option<TargetFilter> {
    // Controller-scoped compounds belong to the sibling handler above.
    if parse_subject_suffix(subject, " you control").is_some()
        || parse_subject_suffix(subject, " your opponents control").is_some()
    {
        return None;
    }
    let (left_lower, _, right_lower) = nom_primitives::scan_preceded(subject.lower, |input| {
        value((), tag::<_, _, OracleError<'_>>("and ")).parse(input)
    })?;
    let right_start = subject.lower.len() - right_lower.len();
    let left_original = subject.original[..left_lower.len()].trim();
    let right_original = subject.original[right_start..].trim();
    if left_original.is_empty() || right_original.is_empty() {
        return None;
    }
    // Both branches must explicitly name creatures (CR 205.3m) AND resolve to a
    // subtype-scoped typed filter. The creature-term gate keeps this off subjects
    // whose subtype belongs to another set — e.g. Life and Limb's "All Forests
    // and all Saprolings", whose "Forests" is a LAND subtype that must remain a
    // land subject, not be reinterpreted here as a creature (#5147).
    if !branch_names_creatures(left_original) || !branch_names_creatures(right_original) {
        return None;
    }
    let left_filter = parse_continuous_subject_filter(left_original)?;
    let right_filter = parse_continuous_subject_filter(right_original)?;
    if !filter_carries_subtype(&left_filter) || !filter_carries_subtype(&right_filter) {
        return None;
    }
    let mut filters = Vec::new();
    push_or_filter_branch(&mut filters, left_filter);
    push_or_filter_branch(&mut filters, right_filter);
    Some(TargetFilter::Or { filters })
}

/// CR 303.4b + CR 701.3a + CR 611.3a: "Auras attached to <object class>"
/// (Umbra Mystic: "Auras attached to permanents you control have umbra armor.")
/// — every Aura whose current host matches the class, re-evaluated as hosts and
/// their controllers change. Only the printed shape is admitted: the subject is
/// exactly the bare "Auras" class (no controller or other qualifier), and the
/// host is a bare type phrase with no article or determiner ("permanents you
/// control"), fully consumed and naming objects (never players). Anything else
/// ("Auras attached to it", "each Aura attached to a creature") returns `None`
/// and falls through to the other subject grammars.
fn parse_attached_to_host_subject_filter(tp: &TextPair<'_>) -> Option<TargetFilter> {
    let (_, (base_lower, host_lower)) =
        nom_primitives::split_once_on(tp.lower, " attached to ").ok()?;
    let base_original = lower_subslice_to_original(tp, base_lower)?.trim();
    let (base, base_rest) = parse_type_phrase_folding(base_original);
    if !base_rest.trim().is_empty()
        || base != TargetFilter::Typed(TypedFilter::default().subtype("Aura".to_string()))
    {
        return None;
    }
    if !starts_with_type_phrase_lead(host_lower) {
        return None;
    }
    let host_original = lower_subslice_to_original(tp, host_lower)?.trim();
    let (host, host_rest) = parse_type_phrase_folding(host_original);
    if !host_rest.trim().is_empty() || !is_object_host_filter(&host) {
        return None;
    }
    Some(add_property(
        base,
        FilterProp::AttachedTo {
            to: AttachmentReferent::Host {
                filter: Box::new(host),
            },
        },
    ))
}

pub(crate) fn parse_continuous_subject_filter(subject: &str) -> Option<TargetFilter> {
    let trimmed = subject.trim();
    let lower = trimmed.to_lowercase();
    let tp = TextPair::new(trimmed, &lower);

    // Strip "Each " / "All " quantifier prefixes — "Each creature you control" and
    // "All Sliver creatures" are semantically identical to the bare type phrase for
    // filter purposes (CR 205.3 / CR 700.1). Without this, "All Sliver creatures"
    // flows into parse_type_phrase_folding which treats "All Sliver" as a verbatim subtype
    // string and matches zero real creatures.
    if let Some(rest_tp) = nom_tag_tp(&tp, "each ").or_else(|| nom_tag_tp(&tp, "all ")) {
        return parse_continuous_subject_filter(rest_tp.original.trim());
    }

    // CR 605.1 / CR 113.1: strip a trailing "with a mana ability" / "with no
    // abilities" object qualifier, parse the base subject recursively, and
    // attach the runtime-evaluated `FilterProp`. Covers Raggadragga, Goregutter
    // ("Each creature you control with a mana ability gets +2/+2"), Muraganda
    // Petroglyphs ("Creatures with no abilities get +2/+2"), and Ruxa, Patient
    // Professor ("Creatures you control with no abilities get +1/+1"). Both
    // props are matched authoritatively by `game::filter`
    // (`HasManaAbility` via the mana-ability classifier, `HasNoAbilities` via
    // `object_has_no_abilities`), so this is a grammar-only seam. The qualifier
    // must sit at the very end of the subject phrase (`after` empty) so a
    // mid-phrase "with ..." clause is not misclaimed.
    for (needle, prop) in [
        (" with a mana ability", FilterProp::HasManaAbility),
        (" with no abilities", FilterProp::HasNoAbilities),
    ] {
        let mut parse_trailing_qualifier = all_consuming(terminated(
            take_until::<_, _, OracleError<'_>>(needle),
            tag::<_, _, OracleError<'_>>(needle),
        ));
        if let Ok((_, base_lower)) = parse_trailing_qualifier.parse(tp.lower) {
            if !base_lower.trim().is_empty() {
                let base = lower_subslice_to_original(&tp, base_lower)?.trim();
                return parse_continuous_subject_filter(base).map(|f| add_property(f, prop));
            }
        }
    }

    // CR 509.1g / CR 509.1h: strip a trailing "blocking or blocked by ~" /
    // "blocking or blocked by this creature" combat-relationship qualifier and
    // attach a source-anchored `FilterProp::CombatRelation` (Alms Beast,
    // "Creatures blocking or blocked by ~ have lifelink"). The self-reference is
    // normalized to "~"; "this creature" is accepted for the literal phrasing.
    // Mirrors the already-parsed target-relative form in `oracle_target`;
    // `game::filter` evaluates `CombatRelationSubject::Source` authoritatively,
    // so this is a grammar-only seam.
    for needle in [
        " blocking or blocked by ~",
        " blocking or blocked by this creature",
    ] {
        let mut parse_trailing_qualifier = all_consuming(terminated(
            take_until::<_, _, OracleError<'_>>(needle),
            tag::<_, _, OracleError<'_>>(needle),
        ));
        if let Ok((_, base_lower)) = parse_trailing_qualifier.parse(tp.lower) {
            if !base_lower.trim().is_empty() {
                let base = lower_subslice_to_original(&tp, base_lower)?.trim();
                return parse_continuous_subject_filter(base).map(|f| {
                    add_property(
                        f,
                        FilterProp::CombatRelation {
                            relation: CombatRelation::BlockPairing {
                                direction: BlockPairDirection::Either,
                                scope: None,
                            },
                            subject: CombatRelationSubject::Source,
                        },
                    )
                });
            }
        }
    }

    if let Some(filter) = parse_shared_controller_compound_subject_filter(&tp) {
        return Some(filter);
    }

    // CR 607.2d / CR 607.2m (by analogy): "<type> controlled by players who last
    // chose <label>" — the object anthem subject keyed on the controller's
    // durable anchor (Two Streams Facility's "Creatures controlled by players
    // who last chose red waterfall get +2/+0 and have haste"). Runs before the
    // "X and Y" compound split so the "who last chose ..." tail is not misread.
    if let Some(filter) = parse_controlled_by_anchor_subject_filter(&tp) {
        return Some(filter);
    }

    if let Some(filter) = parse_controlled_compound_continuous_subject_filter(&tp) {
        return Some(filter);
    }

    // CR 611.3a: bare tribal compound "<subtype> creatures and [other] <subtype>
    // creatures" (Verdeloth the Ancient) — no controller suffix.
    if let Some(filter) = parse_bare_compound_subtype_subject_filter(&tp) {
        return Some(filter);
    }

    if let Some(rest_tp) = nom_tag_tp(&tp, "other ") {
        return parse_continuous_subject_filter(rest_tp.original.trim()).map(add_another_filter);
    }

    if let Some(filter) = parse_attached_to_host_subject_filter(&tp) {
        return Some(filter);
    }

    // CR 105.4 / CR 205.3m: "Creatures [you control] of the chosen color/type [opponent control]"
    // Handle "of the chosen color/type" qualifiers that appear in creature subject phrases.
    if let Some(filter) = parse_chosen_qualifier_subject(&tp) {
        return Some(filter);
    }

    // CR 201.3 / CR 113.6: "<type-phrase> with the chosen name" — the chosen-name
    // name-picker class (Petrified Hamlet, Cheering Fanatic, Disruptor Flute, ...).
    // The type prefix selects the object class; `HasChosenName` restricts it to
    // objects whose name matches the source's `ChosenAttribute::CardName` (bound
    // by a preceding `Effect::Choose { CardName, persist: true }`).
    if let Ok((_, (type_part, _))) =
        nom_primitives::split_once_on(tp.lower, " with the chosen name")
    {
        let type_part_original = tp.original[..type_part.len()].trim();
        let (type_filter, type_rest) = parse_type_phrase_folding(type_part_original);
        if type_rest.trim().is_empty() && !matches!(type_filter, TargetFilter::Any) {
            return Some(TargetFilter::And {
                filters: vec![type_filter, TargetFilter::HasChosenName],
            });
        }
    }

    // CR 205.3m: "creature [you control] that's a Wolf or a Werewolf" — relative
    // clause restricting a base creature/permanent phrase to a subtype disjunction.
    // Split on " that's a " / " that is a ", parse the base phrase (with controller
    // suffix) via recursive call, then compose with the subtype filter.
    if let Some(filter) = parse_thats_a_subject_filter(trimmed, &lower) {
        return Some(filter);
    }

    if let Some(filter) = parse_modified_creature_subject_filter(trimmed) {
        return Some(filter);
    }

    if let Some(filter) = parse_typed_you_control_subject_filter(&tp) {
        return Some(filter);
    }

    // CR 903.3d: "commander(s) you control" / "commander(s)" subject phrase.
    // Must run before parse_creature_subject_filter because the bare token
    // "Commanders" otherwise falls into the capitalized-subtype fallback and
    // emits a bogus `Subtype: "Commander"` (Commander is not an MTG subtype).
    if let Some(filter) = parse_commander_subject_filter(trimmed) {
        return Some(filter);
    }

    if let Some(filter) = parse_creature_subject_filter(trimmed) {
        return Some(filter);
    }

    // `parse_owned_off_battlefield_subject_filter` is deliberately not wired in here; its doc
    // comment says why.

    let (filter, rest) = parse_type_phrase_folding(trimmed);
    if rest.trim().is_empty() {
        // CR 109.2: a bare "spell(s)" head noun in a static-ability subject
        // ("permanent spells you control", Secret Arcade) means the affected
        // objects sit on the stack, not the battlefield — the same rule
        // `parse_target_with_ctx` already applies to targeting noun phrases.
        // `parse_type_phrase_folding` has no notion of this (it's a bare type-phrase
        // grammar shared by many non-targeting callers), so without this the
        // "spell(s)" word is silently swallowed and the filter collapses to a
        // battlefield-permanent filter that never reaches the stack.
        return Some(scope_target_spell_phrase(filter, &lower));
    }

    parse_rule_static_subject_filter(trimmed)
}

/// CR 108.2 + CR 108.3 + CR 400.1: "cards you own that aren't on the battlefield" — cards, not
/// tokens or copies, owned by the ability's controller (CR 109.5), in every zone but the
/// battlefield. A spell is a card on the stack (CR 112.1).
pub(crate) fn owned_off_battlefield_card_properties() -> Vec<FilterProp> {
    vec![
        FilterProp::Owned {
            controller: ControllerRef::You,
        },
        FilterProp::RepresentedByCard,
        FilterProp::InAnyZone {
            zones: vec![
                Zone::Library,
                Zone::Hand,
                Zone::Graveyard,
                Zone::Stack,
                Zone::Exile,
                Zone::Command,
            ],
        },
    ]
}

/// CR 108.2 + CR 108.3 + CR 400.1: parses `<type phrase>` + "cards you own that aren't on the
/// battlefield" (Teferi, Mage of Zhalfir). The population comes from
/// [`owned_off_battlefield_card_properties`]; `CastWithKeyword` checks it against the zone the
/// card is cast from.
///
/// Do not wire this into [`parse_continuous_subject_filter`] as a general fallback. Its callers
/// pair the subject with any continuous modification, and granted abilities are not maintained on
/// cards outside the battlefield. Dune Chanter's compound land type change goes through
/// `parse_compound_owned_card_type_static`, which accepts only a subtype addition.
///
/// All-consuming: the ENTIRE (trimmed, period-stripped) subject must be exactly
/// `<type phrase>` + `"cards you own that aren't on the battlefield"`, with
/// nothing before the type phrase and nothing after the fixed suffix. A
/// partial/substring match (trailing qualifier, leading noise) declines rather
/// than silently truncating.
pub(crate) fn parse_owned_off_battlefield_subject_filter(subject: &str) -> Option<TargetFilter> {
    let trimmed = subject.trim().trim_end_matches('.');
    let lower = trimmed.to_lowercase();
    let (prefix, remainder) = nom_primitives::scan_split_at_phrase(&lower, |i| {
        tag::<_, _, OracleError<'_>>("cards you own that aren't on the battlefield").parse(i)
    })?;
    all_consuming(tag::<_, _, OracleError<'_>>(
        "cards you own that aren't on the battlefield",
    ))
    .parse(remainder)
    .ok()?;
    let type_part = &trimmed[..prefix.len()];
    let (base_filter, rest) = parse_type_phrase_folding(type_part);
    if !rest.trim().is_empty() {
        return None;
    }
    let TargetFilter::Typed(mut typed) = base_filter else {
        return None;
    };
    typed
        .properties
        .extend(owned_off_battlefield_card_properties());
    Some(TargetFilter::Typed(typed))
}

/// CR 109.5: Keep the subject descriptor paired with its "you control" suffix
/// so controller-scoped subjects can lower to the source controller.
pub(crate) fn parse_subject_suffix<'a>(
    subject: &TextPair<'a>,
    suffix: &str,
) -> Option<TextPair<'a>> {
    let (_, descriptor_lower) = all_consuming(terminated(
        take_until::<_, _, OracleError<'_>>(suffix),
        tag::<_, _, OracleError<'_>>(suffix),
    ))
    .parse(subject.lower)
    .ok()?;
    Some(TextPair::new(
        &subject.original[..descriptor_lower.len()],
        descriptor_lower,
    ))
}

/// CR 111.1 + CR 111.6 + CR 109.5: "[creature ]token(s) you control" — token-ness is an
/// object property (CR 111.1), never a card type/subtype, and a token can be any card type
/// (CR 111.6), so "tokens you control" spans Treasure/Clue/Food/creature tokens alike.
pub(crate) fn parse_token_you_control_descriptor(
    descriptor: &TextPair<'_>,
) -> Option<TargetFilter> {
    // Token-ness derived from an optional "creature " prefix (CR 111.6: a token may be any
    // card type); the bare form matches any token permanent. The passed creature_subject
    // flag is intentionally not consulted — the prefix is the sole creature discriminator here.
    let creature_prefixed = nom_tag_tp(descriptor, "creature ");
    let core = creature_prefixed.as_ref().unwrap_or(descriptor);
    if !matches!(core.lower, "token" | "tokens") {
        return None;
    }
    let base = if creature_prefixed.is_some() {
        TypedFilter::creature()
    } else {
        TypedFilter::permanent()
    };
    Some(TargetFilter::Typed(
        base.properties(vec![FilterProp::Token])
            .controller(ControllerRef::You),
    ))
}

/// CR 109.5 + CR 205.3 + CR 205.4a: Controller-scoped subject descriptors
/// may name object types, colors, subtypes, or supertypes controlled by the
/// source's controller.
pub(crate) fn typed_you_control_descriptor_filter(
    descriptor: TextPair<'_>,
    creature_subject: bool,
) -> Option<TargetFilter> {
    if descriptor_is_negation(descriptor.original) || descriptor_is_supertype(descriptor.original) {
        return None;
    }

    if let Some(filter) = parse_token_you_control_descriptor(&descriptor) {
        return Some(filter);
    }

    if matches!(descriptor.lower, "creature" | "creatures") {
        return Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
    }

    if let Some(color) = parse_named_color(descriptor.original) {
        return Some(TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::You)
                .properties(vec![FilterProp::HasColor { color }]),
        ));
    }

    if let Some(filter) = try_parse_compound_subtypes(descriptor.original, &[], false) {
        return Some(filter);
    }

    let singular_core_descriptor = strip_one_trailing_ascii_s(descriptor.lower);
    if let Some(core_type) = try_parse_core_type_descriptor(descriptor.lower)
        .or_else(|| try_parse_core_type_descriptor(singular_core_descriptor))
    {
        let typed = if creature_subject {
            TypedFilter::creature().with_type(core_type)
        } else {
            TypedFilter::new(core_type)
        };
        return Some(TargetFilter::Typed(typed.controller(ControllerRef::You)));
    }

    if is_capitalized_words(descriptor.original) {
        let subtype_name = parse_subtype(descriptor.original)
            .map(|(canonical, _)| canonical)
            .unwrap_or_else(|| descriptor.original.to_string());
        return Some(TargetFilter::Typed(
            typed_filter_for_subtype(&subtype_name).controller(ControllerRef::You),
        ));
    }

    None
}

/// CR 205.2a: Core card type descriptors may appear in singular or regular
/// plural form in Oracle subject phrases; remove at most one ASCII plural `s`
/// for core-type lookup only.
pub(crate) fn strip_one_trailing_ascii_s(text: &str) -> &str {
    if text.as_bytes().last() == Some(&b's') {
        &text[..text.len() - 1]
    } else {
        text
    }
}

/// CR 205.3m: Parse "creature [you control] that's a Wolf or a Werewolf" subjects.
/// Splits on "that's a " / "that is a ", parses the base phrase (with controller/zone
/// suffix) via `parse_type_phrase_folding`, then parses a comma/or/and-separated subtype list
/// and composes with `TargetFilter::And`.
pub(crate) fn parse_thats_a_subject_filter(text: &str, lower: &str) -> Option<TargetFilter> {
    type VE<'a> = OracleError<'a>;

    let (before, subtype_lower, _) = nom_primitives::scan_preceded(lower, |i| {
        preceded(
            alt((tag::<_, _, VE>("that's a "), tag::<_, _, VE>("that is a "))),
            nom::combinator::rest,
        )
        .parse(i)
    })?;
    let base_text = text[..before.len()].trim();
    let subtype_text = text[text.len() - subtype_lower.len()..].trim();

    let (base_filter, base_rest) = parse_type_phrase_folding(base_text);
    if !base_rest.trim().is_empty() || matches!(base_filter, TargetFilter::Any) {
        return None;
    }

    let subtype_filter = parse_subtype_or_list(subtype_text)?;

    Some(TargetFilter::And {
        filters: vec![base_filter, subtype_filter],
    })
}

/// CR 205.3m: Parse a comma/or/and/and-or-separated list of capitalized subtypes.
/// Handles: "Wolf or a Werewolf", "Barbarian, a Warrior, or a Berserker",
/// "Cleric, Rogue, Warrior, and/or Wizard", "Cat, Elemental, Nightmare, Dinosaur, or Beast".
/// Returns `TargetFilter::Or` for multiple subtypes, single `TargetFilter::Typed` for one.
pub(crate) fn parse_subtype_or_list(input: &str) -> Option<TargetFilter> {
    parse_subtype_or_list_with_word_parser(input, parse_subtype_word_capitalized)
}

/// CR 205.3m: Lowercase subtype list prefix plus the unconsumed suffix.
pub(crate) fn parse_subtype_or_list_insensitive_prefix(
    input: &str,
) -> Option<(TargetFilter, &str)> {
    parse_subtype_or_list_prefix_with_word_parser(input, parse_subtype_word_any_case)
}

fn parse_subtype_word_capitalized(input: &str) -> nom::IResult<&str, &str, OracleError<'_>> {
    use nom::bytes::complete::take_while1;
    let (rest, word) = take_while1(|c: char| c.is_alphabetic() || c == '-').parse(input)?;
    if !word.chars().next().is_some_and(|c| c.is_uppercase()) {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok((rest, word))
}

fn parse_subtype_word_any_case(input: &str) -> nom::IResult<&str, &str, OracleError<'_>> {
    use nom::bytes::complete::take_while1;
    take_while1(|c: char| c.is_alphabetic() || c == '-').parse(input)
}

fn parse_subtype_or_list_with_word_parser(
    input: &str,
    parse_subtype_word: fn(&str) -> nom::IResult<&str, &str, OracleError<'_>>,
) -> Option<TargetFilter> {
    let (filter, rest) = parse_subtype_or_list_prefix_with_word_parser(input, parse_subtype_word)?;
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('.') {
        return None;
    }
    Some(filter)
}

fn parse_subtype_or_list_prefix_with_word_parser(
    input: &str,
    parse_subtype_word: fn(&str) -> nom::IResult<&str, &str, OracleError<'_>>,
) -> Option<(TargetFilter, &str)> {
    fn parse_list_separator(input: &str) -> nom::IResult<&str, &str, OracleError<'_>> {
        alt((
            tag(", and/or a "),
            tag(", and/or "),
            tag(", or a "),
            tag(", and a "),
            tag(", or "),
            tag(", and "),
            tag(", a "),
            tag(", "),
            tag(" and/or a "),
            tag(" and/or "),
            tag(" or a "),
            tag(" and a "),
            tag(" or "),
            tag(" and "),
        ))
        .parse(input)
    }

    let (rest, words): (&str, Vec<&str>) =
        separated_list1(parse_list_separator, parse_subtype_word)
            .parse(input)
            .ok()?;
    let filters: Vec<TargetFilter> = words
        .iter()
        .map(|w| {
            let canonical = parse_subtype(w)
                .map(|(c, _)| c)
                .unwrap_or_else(|| w.to_string());
            TargetFilter::Typed(typed_filter_for_subtype(&canonical))
        })
        .collect();
    if filters.len() == 1 {
        filters.into_iter().next().map(|filter| (filter, rest))
    } else {
        Some((TargetFilter::Or { filters }, rest))
    }
}

/// Strip a leading "with <qualifier>" object qualifier sitting between a static's
/// subject ("… creatures you control") and its predicate, returning the
/// conjoined `FilterProp`s it denotes and the remaining text. Two forms:
/// - CR 122.1: "with [counter] counter(s) on it/them" — one `Counters` prop via
///   `parse_counter_suffix` (conditional anthems / keyword grants);
/// - CR 208.4b: "with base power and toughness N/M" — two base-scope
///   `PtComparison` props via `nom_filter::parse_with_base_pt_designation`
///   (Andrios, Roaming Explorer: "tapped creatures you control with base power
///   and toughness 4/3 have base power and toughness 16/9").
pub(crate) fn strip_with_qualifier_prefix(text: &str) -> Option<(Vec<FilterProp>, &str)> {
    let lower = text.to_lowercase();
    nom_tag_lower(&lower, &lower, "with ")?;
    // parse_counter_suffix expects optional leading whitespace before "with"
    if let Some((prop, consumed)) = parse_counter_suffix(&lower) {
        return Some((vec![prop], text[consumed..].trim_start()));
    }
    let (props, rest) = nom_on_lower(text, &lower, nom_filter::parse_with_base_pt_designation)?;
    Some((Vec::from(props), rest.trim_start()))
}

pub(crate) fn parse_modified_creature_subject_filter(subject: &str) -> Option<TargetFilter> {
    let lower = subject.to_lowercase();
    let tp = TextPair::new(subject, &lower);
    // CR 301.5f: the singular "equipped creature" refers to this source's host.
    if tp.lower == "equipped creature" {
        return Some(TargetFilter::Typed(
            TypedFilter::creature().properties(vec![FilterProp::EquippedBy]),
        ));
    }
    if let Some(filter) = parse_controlled_attachment_subject(tp.lower) {
        return Some(filter);
    }

    let controlled_patterns = [
        ("tapped creatures you control", FilterProp::Tapped),
        (
            "attacking creatures you control",
            FilterProp::Attacking {
                scope: Default::default(),
                defender: None,
            },
        ),
        // CR 700.9: "modified creatures you control" — permanents with
        // counters, equipped, or enchanted by own-controlled Aura.
        ("modified creatures you control", FilterProp::Modified),
        ("modified creature you control", FilterProp::Modified),
    ];

    for (pattern, property) in controlled_patterns {
        if tp.lower == pattern {
            return Some(TargetFilter::Typed(
                TypedFilter::creature()
                    .controller(ControllerRef::You)
                    .properties(vec![property]),
            ));
        }
    }

    if tp.lower == "attacking creatures" {
        return Some(TargetFilter::Typed(TypedFilter::creature().properties(
            vec![FilterProp::Attacking {
                scope: Default::default(),
                defender: None,
            }],
        )));
    }

    // CR 700.9 + CR 700.4: "modified creature(s)" and "other modified
    // creature(s) [you control]" — includes "Another" variant for triggers
    // that exclude the source (Ondu Knotmaster, Golden-Tail Trainer).
    let controller_suffix_patterns: [(&str, Option<ControllerRef>); 3] = [
        (" you control", Some(ControllerRef::You)),
        (" your opponents control", Some(ControllerRef::Opponent)),
        ("", None),
    ];
    for (suffix, controller) in controller_suffix_patterns {
        // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        let Some(core) = tp.lower.strip_suffix(suffix) else {
            // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
            continue;
        };
        for (phrase, has_other) in [
            ("other modified creatures", true),
            ("other modified creature", true),
            ("modified creatures", false),
            ("modified creature", false),
        ] {
            if core == phrase {
                let mut props = vec![FilterProp::Modified];
                if has_other {
                    props.push(FilterProp::Another);
                }
                let mut typed = TypedFilter::creature().properties(props);
                if let Some(c) = controller {
                    typed = typed.controller(c);
                }
                return Some(TargetFilter::Typed(typed));
            }
        }
    }

    None
}

/// An attachment relative clause must end where the static predicate begins.
/// An absent clause leaves the suffix alone, while a partial clause declines
/// the static before a predicate parser can scan past its remaining qualifiers.
pub(crate) fn parse_attachment_static_boundary<'a>(
    suffix: &TextPair<'a>,
) -> Result<Option<(Vec<FilterProp>, &'a str)>, ()> {
    if !crate::parser::oracle_target::starts_attachment_relative_clause(suffix.lower) {
        return Ok(None);
    }
    let (properties, consumed) = parse_that_clause_suffix(suffix.lower, None).ok_or(())?;
    let predicate = suffix.lower[consumed..].trim_start();
    alt((
        parse_continuous_predicate_verb,
        value((), alt((tag("are "), tag("is ")))),
    ))
    .parse(predicate)
    .map_err(|_| ())?;
    Ok(Some((properties, suffix.original[consumed..].trim_start())))
}

pub(crate) fn parse_creatures_you_control_that_clause<'a>(
    original: &'a str,
    lower: &str,
    is_other: bool,
) -> Option<(TargetFilter, &'a str)> {
    let (mut properties, consumed) = parse_that_clause_suffix(lower, None)?;
    if is_other {
        properties.push(FilterProp::Another);
    }
    Some((
        TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::You)
                .properties(properties),
        ),
        original[consumed..].trim_start(),
    ))
}

/// CR 301.5a + CR 303.4b: "equipped" and "enchanted" qualify the creature
/// noun by the presence of an Equipment or Aura attached to it.
fn parse_controlled_attachment_subject(lower: &str) -> Option<TargetFilter> {
    let adjective = nom::combinator::verify(
        parse_attachment_kind_disjunction,
        |kinds: &[AttachmentKind]| kinds.len() == 1,
    );
    let noun = alt((
        value(TypedFilter::creature(), tag("creatures")),
        map_opt(nom_target::parse_type_filter_word, |ty| {
            let TypeFilter::Subtype(name) = ty else {
                return None;
            };
            // CR 205.3m: a creature type further restricts the eligible hosts.
            crate::types::text_grammar::is_creature_subtype(&name)
                .then(|| TypedFilter::creature().subtype(name))
        }),
    ));
    let (_, (kinds, base)) = all_consuming((
        terminated(adjective, space1),
        terminated(noun, tag(" you control")),
    ))
    .parse(lower)
    .ok()?;

    // CR 109.5 + CR 301.5d + CR 303.4e: "you control" scopes the creature.
    // The attachment can have a different controller.
    Some(TargetFilter::Typed(
        base.controller(ControllerRef::You)
            .properties(vec![attachment_kinds_filter_prop(kinds, None)]),
    ))
}

/// CR 903.3d: Parse "commander(s) [you control | your opponents control]"
/// subject phrases into a `TargetFilter` carrying `FilterProp::IsCommander`.
/// "Commander" is the deck-construction designation (CR 903.3) — it is NOT
/// an MTG subtype, so it must not be routed through `parse_subtype` or the
/// capitalized-subtype fallback (which would synthesize `Subtype("Commander")`
/// and match zero objects at runtime).
///
/// Covers Codsworth, Falthis, Anara, Champions of Archery, Vexilus Praetor,
/// Guardian Augmenter, The Dilu Horse, Dancer's Chakrams ("other commanders
/// you control"), and analogous "[other] commander(s) [you control | your
/// opponents control]" subject phrases.
pub(crate) fn parse_commander_subject_filter(subject: &str) -> Option<TargetFilter> {
    let (filter, rest) = parse_commander_subject_filter_prefix(subject.trim())?;
    if !rest.trim().is_empty() {
        return None;
    }
    Some(filter)
}

/// CR 903.3 + CR 903.3d: Parse a commander subject prefix, returning the
/// unconsumed text for trigger/event parsers that need to continue at the verb.
pub(crate) fn parse_commander_subject_filter_prefix(subject: &str) -> Option<(TargetFilter, &str)> {
    type VE<'a> = OracleError<'a>;
    let lower = subject.to_lowercase();
    let i = lower.as_str();

    // Possessive "your commander(s)" is owner-scoped: it refers to the
    // commander's designation for the evaluating player, not just any
    // commander currently controlled by that player.
    let (i, possessive_your) = opt(tag::<_, _, VE>("your ")).parse(i).ok()?;

    // Optional leading "other " — emits FilterProp::Another.
    let (i, other) = opt(tag::<_, _, VE>("other ")).parse(i).ok()?;
    let has_other = other.is_some();

    // The bare commander token (singular or plural), optionally as an adjective
    // on a creature subject ("commander creatures").
    let (i, _) = alt((tag::<_, _, VE>("commanders"), tag::<_, _, VE>("commander")))
        .parse(i)
        .ok()?;
    let (i, is_creature_subject) = alt((
        value(true, tag::<_, _, VE>(" creatures")),
        value(true, tag::<_, _, VE>(" creature")),
        value(false, tag::<_, _, VE>("")),
    ))
    .parse(i)
    .ok()?;

    // Optional ownership/controller suffix. Ownership composes as a property
    // because CR 108.3 ownership and CR 108.4 control are distinct axes.
    let (i, (controller, owned)) = alt((
        value(
            (
                Some(ControllerRef::You),
                Some(FilterProp::Owned {
                    controller: ControllerRef::You,
                }),
            ),
            tag::<_, _, VE>(" you own and control"),
        ),
        value((Some(ControllerRef::You), None), tag(" you control")),
        value(
            (Some(ControllerRef::Opponent), None),
            tag(" your opponents control"),
        ),
        value(
            (
                None,
                Some(FilterProp::Owned {
                    controller: ControllerRef::You,
                }),
            ),
            tag(" you own"),
        ),
        value((None, None), tag("")),
    ))
    .parse(i)
    .ok()?;

    let mut props = Vec::new();
    if possessive_your.is_some() {
        props.push(FilterProp::Owned {
            controller: ControllerRef::You,
        });
    }
    props.push(FilterProp::IsCommander);
    if has_other {
        props.push(FilterProp::Another);
    }
    if let Some(owned) = owned {
        props.push(owned);
    }
    let mut typed = if is_creature_subject {
        TypedFilter::creature().properties(props)
    } else if possessive_your.is_some() {
        TypedFilter::default().properties(props)
    } else {
        TypedFilter::permanent().properties(props)
    };
    if let Some(c) = controller {
        typed = typed.controller(c);
    }

    let consumed = lower.len() - i.len();
    Some((TargetFilter::Typed(typed), &subject[consumed..]))
}

/// CR 205.1a / CR 205.3 / CR 111.1: Returns true when `descriptor` is a
/// `non`/`non-` negation adjective (e.g. "Nontoken", "Nonland", "noncreature").
/// The negation targets a card type (CR 205.1a), a subtype (CR 205.3), or
/// token object identity (CR 111.1) — never a supertype.
///
/// Subject-filter parsers strip the trailing `" creatures"` to obtain a bare
/// descriptor and then route capitalized descriptors through a
/// `subtype`-fabricating fallback. A sentence-leading "Nontoken" is
/// capitalized but is NOT a subtype — it is a type/token-identity negation.
/// This guard lets such descriptors fall through to `parse_type_phrase_folding`, whose
/// negation loop maps the negated word to `FilterProp`/`TypeFilter::Non` via
/// `classify_negation` (the single authority).
///
/// The detection is made by *trying the nom negation tag* — never `==` /
/// `contains` — and is word-boundary-anchored: the guard fires only when
/// `non`/`non-` is the genuine head of a complete negation descriptor token
/// (a non-empty negated word follows the prefix), so it cannot match the
/// prefix of an unrelated subtype word.
pub(crate) fn descriptor_is_negation(descriptor: &str) -> bool {
    let lower = descriptor.to_lowercase();
    let Ok((after_non, _)) =
        alt((tag::<_, _, OracleError<'_>>("non-"), tag("non"))).parse(lower.as_str())
    else {
        return false;
    };
    after_non.chars().next().is_some_and(|c| !c.is_whitespace())
}

/// CR 205.4a: Supertype descriptors include legendary, basic, snow, and world;
/// parse supported supertype words through the shared target combinator so they
/// fall through to `parse_type_phrase_folding` instead of becoming fabricated subtypes.
pub(crate) fn descriptor_is_supertype(descriptor: &str) -> bool {
    let lower = descriptor.to_lowercase();
    let is_supertype = all_consuming(nom_target::parse_supertype_word)
        .parse(lower.as_str())
        .is_ok();
    is_supertype
}

/// Nom-backed helper: split a subject string into (descriptor_core, controller)
/// by trying to parse a trailing controller suffix. A present-tense direct
/// projection of `nom_target::parse_controller_phrase` that only accepts the
/// controller scopes this static subject seam can actually resolve:
///
/// - `ControllerRef::You` — "you control"
/// - `ControllerRef::Opponent` — "your opponents control" / "you don't control"
/// - `ControllerRef::EnchantedPlayer` — "enchanted player controls" (CR 303.4b)
fn parse_static_controller_suffix(input: &str) -> OracleResult<'_, ControllerRef> {
    map_opt(nom_target::parse_controller_phrase, |phrase| {
        match (phrase.subject, phrase.tense) {
            (
                nom_target::ControllerSubject::Direct(controller),
                nom_target::ControllerTense::Present,
            ) => admits_static_subject_controller(&controller, phrase.form).then_some(controller),
            (nom_target::ControllerSubject::Direct(_), nom_target::ControllerTense::Past)
            | (nom_target::ControllerSubject::Anaphoric(_), _) => None,
        }
    })
    .parse(input)
}

/// The direct controllers, by clause form, a static subject's controller
/// suffix admits.
fn admits_static_subject_controller(
    controller: &ControllerRef,
    form: nom_target::ControllerForm,
) -> bool {
    match controller {
        // CR 303.4b + CR 702.5a: "enchanted player controls" — the controller
        // scope is the player the source Aura is attached to.
        ControllerRef::You | ControllerRef::EnchantedPlayer => true,
        // "your opponents control" / "you don't control"; "an opponent
        // controls" is not admitted.
        ControllerRef::Opponent => match form {
            nom_target::ControllerForm::Plural | nom_target::ControllerForm::Negated => true,
            nom_target::ControllerForm::Singular | nom_target::ControllerForm::Passive => false,
        },
        // `TargetPlayer` and `DefendingPlayer { .. }` (either reading) are deliberately
        // excluded because this call site builds a continuous static
        // `TargetFilter` with no companion target-player authority or combat
        // context.
        ControllerRef::TargetPlayer | ControllerRef::DefendingPlayer { .. } => false,
        ControllerRef::ScopedPlayer
        | ControllerRef::TargetOpponent
        | ControllerRef::ParentTargetController
        | ControllerRef::EventTargetController
        | ControllerRef::ParentTargetOwner
        | ControllerRef::ChosenPlayer { .. }
        | ControllerRef::SourceChosenPlayer
        | ControllerRef::TriggeringPlayer
        | ControllerRef::ActivePlayer
        | ControllerRef::SpecificPlayer { .. }
        | ControllerRef::DeclaredPlayer { .. } => false,
    }
}

/// Strip a trailing controller suffix from a subject string using the
/// restricted nom grammar above. Returns (descriptor_core, Some(controller))
/// on match, or (original, None) if no valid suffix is found.
fn strip_subject_controller_suffix<'a>(
    original: &'a str,
    lower: &str,
) -> (&'a str, Option<ControllerRef>) {
    // Try each space-delimited split point (left to right) and check if the
    // remainder is a complete controller suffix.
    let mut start = 0;
    while let Some(pos) = lower[start..].find(' ') {
        let abs_pos = start + pos;
        let suffix_lower = &lower[abs_pos + 1..];
        if let Ok((rest, ctrl)) = parse_static_controller_suffix(suffix_lower) {
            if rest.is_empty() {
                return (original[..abs_pos].trim(), Some(ctrl));
            }
        }
        start = abs_pos + 1;
    }
    (original, None)
}

/// CR 205.2a + CR 110.1: A bulk card-type / permanent noun — "creature(s)" (the
/// creature card type) or "permanent(s)" (any permanent on the battlefield) —
/// names a type, NOT a creature subtype. Returns the base `TypedFilter` for the
/// noun so the subject parser never fabricates a `Subtype("Permanent")` (which
/// matches no real card) or `Subtype("Creature")`.
pub(crate) fn bulk_type_subject_base(word: &str) -> Option<TypedFilter> {
    if word.eq_ignore_ascii_case("creature") || word.eq_ignore_ascii_case("creatures") {
        Some(TypedFilter::creature())
    } else if word.eq_ignore_ascii_case("permanent") || word.eq_ignore_ascii_case("permanents") {
        Some(TypedFilter::permanent())
    } else {
        None
    }
}

/// Apply the shared subject scope to a base subject filter: the controller
/// suffix ("you control" → `ControllerRef`, CR 109.5) and the leading "Other "
/// exclusion (`FilterProp::Another`).
fn scoped_subject_filter(
    mut typed: TypedFilter,
    controller: Option<ControllerRef>,
    has_other: bool,
) -> TargetFilter {
    if let Some(controller) = controller {
        typed = typed.controller(controller);
    }
    if has_other {
        typed = typed.properties(vec![FilterProp::Another]);
    }
    TargetFilter::Typed(typed)
}

/// Parse one capitalized subtype word (alphabetic characters and hyphens,
/// starting uppercase) — the atom of an Oxford-comma subtype list.
fn parse_capitalized_subtype_word(input: &str) -> OracleResult<'_, &str> {
    use nom::bytes::complete::take_while1;
    use nom::combinator::verify;
    verify(
        take_while1(|c: char| c.is_alphabetic() || c == '-'),
        |w: &str| w.chars().next().is_some_and(|c| c.is_uppercase()),
    )
    .parse(input)
}

/// CR 205.3m + CR 611.3a: Parse an Oxford-comma / conjunction subtype LIST
/// subject — "<Subtype>, <Subtype>, ..., [and|or] <Subtype>" (Raphael, Fiendish
/// Savior "Other Demons, Devils, Imps, and Tieflings you control"; Tiefling
/// Outcasts) — into an `Or` of per-subtype creature filters. Generalizes the
/// two-member compound to any arity: a `split_once(" and ")` split captured only
/// the first and last member, silently dropping every middle comma-separated
/// subtype. Requires two or more members and full consumption, so a non-list
/// subject declines and falls through to the other subject parsers.
pub(crate) fn parse_subtype_list_filter(
    descriptor: &str,
    extra_props: &[FilterProp],
    is_other: bool,
) -> Option<TargetFilter> {
    use nom::multi::separated_list1;
    // Separators longest-first so ", and "/", or " win over ", " and " and ".
    let separator = alt((
        tag::<_, _, OracleError<'_>>(", and "),
        tag(", or "),
        tag(", "),
        tag(" and "),
        tag(" or "),
    ));
    let (rest, words) = separated_list1(separator, parse_capitalized_subtype_word)
        .parse(descriptor.trim())
        .ok()?;
    if !rest.trim().is_empty() || words.len() < 2 {
        return None;
    }
    let mut all_props = extra_props.to_vec();
    if is_other {
        all_props.push(FilterProp::Another);
    }
    // CR 205.3m: normalize each plural member to its canonical singular subtype
    // (Demons→Demon); an unrecognized capitalized word passes through unchanged,
    // matching the prior two-member behavior.
    let filters = words
        .iter()
        .map(|word| {
            let subtype = parse_subtype(word)
                .map(|(canonical, _)| canonical)
                .unwrap_or_else(|| word.to_string());
            TargetFilter::Typed(
                typed_filter_for_subtype(&subtype)
                    .controller(ControllerRef::You)
                    .properties(all_props.clone()),
            )
        })
        .collect();
    Some(TargetFilter::Or { filters })
}

pub(crate) fn parse_creature_subject_filter(subject: &str) -> Option<TargetFilter> {
    let trimmed = subject.trim();
    let lower = trimmed.to_lowercase();
    let tp = TextPair::new(trimmed, &lower);

    // CR 109.5 + CR 303.4b: Split the subject into a descriptor core and an
    // optional controller suffix. Uses `parse_static_controller_suffix`, a
    // restricted nom grammar that only accepts the controller scopes this
    // static seam can resolve (You, Opponent, EnchantedPlayer).
    let (subject_core, controller) = strip_subject_controller_suffix(tp.original, &lower);

    let subject_core_lower = subject_core.to_lowercase();
    let subject_core_tp = TextPair::new(subject_core, &subject_core_lower);
    let (descriptor_text, has_other) =
        // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        if let Some(rest) = subject_core_tp.original.strip_prefix("Other ") {
            // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
            (rest.trim(), true)
        // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        } else if let Some(rest) = subject_core_tp.original.strip_prefix("other ") {
            // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
            (rest.trim(), true)
        } else {
            (subject_core_tp.original.trim(), false)
        };

    // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
    let descriptor = if let Some(prefix) = descriptor_text.strip_suffix(" creatures") {
        // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        prefix.trim()
    } else if !descriptor_text.contains(' ') && descriptor_text.to_lowercase().ends_with('s') {
        // CR 205.2a + CR 110.1: a bulk card-type / permanent noun ("creatures",
        // "permanents") names a type, not a creature subtype — checked BEFORE the
        // subtype fallback so "Permanents you control" spans every permanent
        // rather than fabricating a zero-match Subtype("Permanent").
        if let Some(base) = bulk_type_subject_base(descriptor_text) {
            return Some(scoped_subject_filter(base, controller, has_other));
        }
        // CR 205.3m: Use parse_subtype for irregular plurals (Elves→Elf, Dwarves→Dwarf)
        if let Some((canonical, _)) = parse_subtype(descriptor_text) {
            return Some(scoped_subject_filter(
                TypedFilter::creature().subtype(canonical),
                controller,
                has_other,
            ));
        }
        descriptor_text.trim_end_matches('s').trim()
    } else {
        return None;
    };

    // CR 205.2a + CR 110.1: bare "creature" / "permanent" name a type, not a subtype.
    if let Some(base) = bulk_type_subject_base(descriptor) {
        return Some(scoped_subject_filter(base, controller, has_other));
    }

    if descriptor.is_empty() {
        return None;
    }

    if let Some(color) = parse_named_color(descriptor) {
        let mut typed = TypedFilter::creature().properties(vec![FilterProp::HasColor { color }]);
        if let Some(controller) = controller {
            typed = typed.controller(controller);
        }
        if has_other {
            typed.properties.push(FilterProp::Another);
        }
        return Some(TargetFilter::Typed(typed));
    }

    // CR 111.1 / CR 205.3 / CR 205.4a: A `non`/`non-` negation descriptor
    // (e.g. "Nontoken creatures") or a supertype descriptor (e.g. "Legendary
    // creatures") is NOT a subtype. `is_capitalized_words` below would
    // otherwise fabricate a bogus subtype. Bail so `parse_continuous_subject_filter`
    // falls through to its own `parse_type_phrase_folding` call, whose typed grammar
    // maps these descriptors onto properties.
    if descriptor_is_negation(descriptor) || descriptor_is_supertype(descriptor) {
        return None;
    }

    if is_capitalized_words(descriptor) {
        let subtype = descriptor.to_string();
        let mut typed = TypedFilter::creature().subtype(subtype);
        if let Some(controller) = controller {
            typed = typed.controller(controller);
        }
        if has_other {
            typed.properties.push(FilterProp::Another);
        }
        return Some(TargetFilter::Typed(typed));
    }

    None
}

pub(crate) fn add_another_filter(filter: TargetFilter) -> TargetFilter {
    match filter {
        TargetFilter::Typed(mut typed) => {
            typed.properties.push(FilterProp::Another);
            TargetFilter::Typed(typed)
        }
        TargetFilter::Or { filters } => TargetFilter::Or {
            filters: filters.into_iter().map(add_another_filter).collect(),
        },
        other => TargetFilter::And {
            filters: vec![
                other,
                TargetFilter::Typed(TypedFilter::default().properties(vec![FilterProp::Another])),
            ],
        },
    }
}

/// Add `FilterProp`s (conjoined) to an existing `TargetFilter`.
pub(crate) fn add_properties(filter: TargetFilter, props: Vec<FilterProp>) -> TargetFilter {
    match filter {
        TargetFilter::Typed(mut typed) => {
            typed.properties.extend(props);
            TargetFilter::Typed(typed)
        }
        other => TargetFilter::And {
            filters: vec![
                other,
                TargetFilter::Typed(TypedFilter::default().properties(props)),
            ],
        },
    }
}

/// Add a single `FilterProp` to an existing `TargetFilter`.
pub(crate) fn add_property(filter: TargetFilter, prop: FilterProp) -> TargetFilter {
    add_properties(filter, vec![prop])
}

/// CR 109.5: True when `filter` is anchored to the source's controller via a
/// `ControllerRef::You` constraint (directly or within an Or/And composition).
/// Stricter than `filter_has_source_or_controller_anchor`, which also accepts
/// `Opponent` — "enters with an additional counter" statics are always
/// "you control" scoped, so an opponent anchor must NOT match.
pub(crate) fn filter_is_controller_you(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(typed) => typed.controller == Some(ControllerRef::You),
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().all(filter_is_controller_you)
        }
        _ => false,
    }
}

pub(crate) fn strip_rule_static_subject<'a>(
    text: &'a str,
    lower: &str,
) -> Option<(TargetFilter, &'a str)> {
    for marker in [
        " doesn't untap during ",
        " doesn't untap during ",
        " don't untap during ",
        " don't untap during ",
        " must attack each combat if able",
        " must attack if able",
        " attacks each combat if able",
        " attack each combat if able",
        " attacks each turn if able",
        " attack each turn if able",
        " must block each combat if able",
        " must block if able",
        " blocks each combat if able",
        " block each combat if able",
        " blocks each turn if able",
        " block each turn if able",
        " can block only creatures with flying",
        // CR 509.1b: Evasion — "<subject> can't be blocked except by <filter>".
        " can't be blocked except by ",
        " can\u{2019}t be blocked except by ",
        // CR 509.1b: Evasion — "<subject> can't be blocked" (Tetsuko Umezawa).
        // Must follow the "except by" needles so the longer form wins.
        " can't be blocked",
        " can\u{2019}t be blocked",
        " has shroud",
        " have shroud",
        " has hexproof",
        " have hexproof",
        " has no maximum hand size",
        " have no maximum hand size",
        " may play an additional land",
        " may play up to ",
        " may look at the top card of your library",
        " loses all abilities",
        " lose all abilities",
    ] {
        let Some(subject_end) = lower.find(marker) else {
            continue;
        };
        let subject = text[..subject_end].trim();
        let predicate = text[subject_end + 1..].trim();
        let affected = parse_rule_static_subject_filter(subject)?;
        return Some((affected, predicate));
    }

    None
}

/// CR 303.4 + CR 301.5: Strip "that is/are/'s enchanted/equipped by <kind> you control"
/// from a subject phrase and return the corresponding `FilterProp`.
fn parse_attachment_relative_clause_nom(input: &str) -> OracleResult<'_, (&str, FilterProp)> {
    let (input, before) = take_until(" that").parse(input)?;
    let (input, _) = tag(" that").parse(input)?;
    let (input, _) = opt(alt((tag("'s"), tag(" is"), tag(" are")))).parse(input)?;
    let (input, _) = tag(" ").parse(input)?;
    let (input, prop) =
        all_consuming(crate::parser::oracle_target::parse_controlled_attachment_body)
            .parse(input)?;
    Ok((input, (before.trim_end(), prop)))
}

pub(crate) fn strip_attachment_relative_clause(subject: &str) -> (&str, Option<FilterProp>) {
    let lower = subject.to_lowercase();
    let Ok((_, (before, prop))) = parse_attachment_relative_clause_nom(&lower) else {
        return (subject, None);
    };
    (&subject[..before.len()], Some(prop))
}

pub(crate) fn merge_filter_prop(filter: TargetFilter, prop: FilterProp) -> TargetFilter {
    match filter {
        TargetFilter::Typed(mut tf) => {
            tf.properties.push(prop);
            TargetFilter::Typed(tf)
        }
        other => other,
    }
}

/// CR 607.2d / CR 607.2m (by analogy): canonicalize an anchor label ("green anchor") to the
/// capitalized casing used by `ChoiceType::Labeled`'s option list ("Green
/// anchor"), so the parsed static/filter/effect labels read identically to the
/// choice options. Runtime matching (`player_last_chose_label`) is
/// case-insensitive, so this is a readability/consistency canonicalization, not
/// a correctness dependency. Capitalizes only the first character (anchor labels
/// are "<color> <noun>", matching the printed "Green anchor" / "Red waterfall").
pub(crate) fn canonicalize_anchor_label(label: &str) -> String {
    let trimmed = label.trim().trim_end_matches('.').trim();
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

pub(crate) fn parse_rule_static_subject_filter(subject: &str) -> Option<TargetFilter> {
    let (subject, attachment_prop) = strip_attachment_relative_clause(subject);
    let lower = subject.to_lowercase();
    let tp = TextPair::new(subject, &lower);

    if matches!(tp.lower, "~" | "this" | "it")
        || SELF_REF_PARSE_ONLY_PHRASES.contains(&tp.lower)
        || SELF_REF_TYPE_PHRASES.contains(&tp.lower)
    {
        return Some(TargetFilter::SelfRef);
    }

    if tp.lower == "you" {
        return Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::You),
        ));
    }

    if matches!(tp.lower, "players" | "each player") {
        return Some(TargetFilter::Player);
    }

    // CR 607.2d / CR 607.2m (by analogy): "[each ]player[s] who last chose <label>"
    // player-scope subject — the durable per-player anchor gate (Two Streams
    // Facility's "Each player who last chose green anchor …"). Combinator strips
    // the optional "each " prefix, then the "player[s] who last chose " head, and
    // canonicalizes the trailing anchor label to match `ChoiceType::Labeled`'s
    // capitalized option casing. Runs AFTER the plain "players"/"each player"
    // arm so it never shadows the un-anchored player scope.
    {
        let cursor = nom_tag_tp(&tp, "each ").unwrap_or(tp);
        if let Some(rest) = nom_tag_tp(&cursor, "players who last chose ")
            .or_else(|| nom_tag_tp(&cursor, "player who last chose "))
        {
            let label = canonicalize_anchor_label(rest.original.trim());
            if !label.is_empty() {
                return Some(TargetFilter::PlayerWhoChoseLabel { label });
            }
        }
    }

    // CR 205.3 + CR 604.1: "All/Each <subtype>" universal-quantifier subject for a
    // rule-static grant (e.g. "All Slivers have shroud"). Strip the quantifier and
    // delegate to parse_type_phrase_folding (mirroring parse_target), so the subtype filter
    // is recognized and the line lands as a top-level continuous static (CR 604.1)
    // instead of a spell-resolution GenericEffect. Runs AFTER the player-scope match
    // above so it never shadows "all players"/"each player".
    if let Some(rest_tp) = nom_tag_tp(&tp, "all ").or_else(|| nom_tag_tp(&tp, "each ")) {
        let (filter, rest) = parse_type_phrase_folding(rest_tp.original);
        if rest.trim().is_empty() {
            return Some(match attachment_prop {
                Some(prop) => merge_filter_prop(filter, prop),
                None => filter,
            });
        }
    }

    if tp.lower == "enchanted creature" {
        return Some(TargetFilter::Typed(
            TypedFilter::creature().properties(vec![FilterProp::EnchantedBy]),
        ));
    }

    if tp.lower == "enchanted permanent" {
        return Some(TargetFilter::Typed(
            TypedFilter::permanent().properties(vec![FilterProp::EnchantedBy]),
        ));
    }

    if tp.lower == "equipped creature" {
        return Some(TargetFilter::Typed(
            TypedFilter::creature().properties(vec![FilterProp::EquippedBy]),
        ));
    }

    // Both `parse_type_phrase_folding` reads in this function (here and the
    // "all "/"each " quantifier arm above) are deliberately NOT routed through
    // the union fold (issue #10364): each is gated on an EMPTY remainder, so a
    // union leg the leg grammar cannot read declines the subject to an honest
    // gap instead of narrowing it.
    let (filter, rest) = parse_type_phrase_folding(subject);
    if rest.trim().is_empty() {
        return Some(match attachment_prop {
            Some(prop) => merge_filter_prop(filter, prop),
            None => filter,
        });
    }

    // CR 607.2d: "<type> the chosen player controls" (scheme statics: Bow to
    // My Command, Imprison This Insolent Wretch). The folding grammar
    // deliberately leaves this suffix unconsumed — remainder-coupled callers
    // such as the quantity "the number of" path own the trailing controller
    // scope (`parse_quantity_controller_suffix` carries its own chosen-player
    // arm and fails closed on an empty remainder) — so the static subject
    // composes it here: the head noun folds as usual, and the persisted-choice
    // controller attaches only when the folded filter is controller-free and
    // the remainder is EXACTLY the suffix (nom `tag` terminal anchor, matched
    // on the lowered remainder so a capitalized head noun never breaks it).
    // Anything else falls through to the honest `None` below.
    let rest_lower = rest.to_lowercase();
    if let Ok((tail, _)) =
        tag::<_, _, OracleError<'_>>(" the chosen player controls").parse(rest_lower.as_str())
    {
        if tail.trim().is_empty() {
            if let TargetFilter::Typed(mut tf) = filter {
                if tf.controller.is_none() {
                    tf.controller = Some(ControllerRef::SourceChosenPlayer);
                    return Some(match attachment_prop {
                        Some(prop) => merge_filter_prop(TargetFilter::Typed(tf), prop),
                        None => TargetFilter::Typed(tf),
                    });
                }
            }
        }
    }

    None
}

pub(crate) fn parse_rule_static_predicate(text: &str) -> Option<RuleStaticPredicate> {
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);

    if let Ok((rest, predicate)) = parse_rule_static_predicate_nom(tp.lower) {
        if rest.trim().is_empty() {
            return Some(predicate);
        }
    }

    if nom_tag_tp(&tp, "doesn't untap during").is_some()
        || nom_tag_tp(&tp, "doesn\u{2019}t untap during").is_some()
        || nom_tag_tp(&tp, "don't untap during").is_some()
        || nom_tag_tp(&tp, "don\u{2019}t untap during").is_some()
    {
        return Some(RuleStaticPredicate::CantUntap);
    }

    // CR 508.1d: A creature that "attacks if able" is a requirement on the declare attackers step.
    if matches!(
        tp.lower,
        "attack each combat if able"
            | "attack each combat if able."
            | "attacks each combat if able"
            | "attacks each combat if able."
            | "attack each turn if able"
            | "attack each turn if able."
            | "attacks each turn if able"
            | "attacks each turn if able."
            | "must attack each combat if able"
            | "must attack each combat if able."
            | "must attack if able"
            | "must attack if able."
    ) {
        return Some(RuleStaticPredicate::MustAttack);
    }

    // CR 509.1c: A creature that "blocks if able" is a requirement on the declare blockers step.
    if matches!(
        tp.lower,
        "block each combat if able"
            | "block each combat if able."
            | "blocks each combat if able"
            | "blocks each combat if able."
            | "block each turn if able"
            | "block each turn if able."
            | "blocks each turn if able"
            | "blocks each turn if able."
            | "must block each combat if able"
            | "must block each combat if able."
            | "must block if able"
            | "must block if able."
    ) {
        return Some(RuleStaticPredicate::MustBlock);
    }

    if matches!(
        tp.lower,
        "can block only creatures with flying" | "can block only creatures with flying."
    ) {
        return Some(RuleStaticPredicate::BlockOnlyCreaturesWithFlying);
    }

    if matches!(
        tp.lower,
        "has shroud" | "has shroud." | "have shroud" | "have shroud."
    ) {
        return Some(RuleStaticPredicate::Shroud);
    }

    // CR 702.11: Hexproof — player-scope hexproof ("You have hexproof.") mirrors
    // the shroud predicate wiring so the static is represented as a player-level
    // rule modification rather than a bogus AddKeyword on empty-typed objects.
    if matches!(
        tp.lower,
        "has hexproof" | "has hexproof." | "have hexproof" | "have hexproof."
    ) {
        return Some(RuleStaticPredicate::Hexproof);
    }

    if nom_tag_tp(&tp, "may look at the top card of your library").is_some() {
        return Some(RuleStaticPredicate::MayLookAtTopOfLibrary);
    }

    if matches!(
        tp.lower,
        "lose all abilities"
            | "lose all abilities."
            | "loses all abilities"
            | "loses all abilities."
    ) {
        return Some(RuleStaticPredicate::LoseAllAbilities);
    }

    if matches!(
        tp.lower,
        "has no maximum hand size"
            | "has no maximum hand size."
            | "have no maximum hand size"
            | "have no maximum hand size."
    ) {
        return Some(RuleStaticPredicate::NoMaximumHandSize);
    }

    if nom_tag_tp(&tp, "may play an additional land").is_some()
        || (nom_tag_tp(&tp, "may play up to ").is_some()
            && nom_primitives::scan_contains(tp.lower, "additional land"))
    {
        return Some(RuleStaticPredicate::MayPlayAdditionalLand);
    }

    None
}

pub(crate) fn parse_rule_static_predicate_nom(
    input: &str,
) -> OracleResult<'_, RuleStaticPredicate> {
    let (rest, predicate) = alt((
        map(
            parse_combat_rule_static_predicate_with_defended_nom,
            |(predicate, _)| predicate,
        ),
        value(
            RuleStaticPredicate::CantBeSacrificed,
            tag("can't be sacrificed"),
        ),
        // NOTE: "can't become untapped" / "can't be untapped" (CR 701.26b) is the
        // BROAD untap prohibition and is NOT a rule-static predicate. It would
        // conflate with `StaticMode::CantUntap`, which is the untap-step-only
        // class (CR 502.3, "doesn't untap during its untap step") enforced only by
        // the untap-step turn-based-action loop — a spell/ability untap would
        // bypass it. The broad form is parsed as an unconditional
        // `ProposedEvent::Untap` prevention by
        // `oracle_replacement::parse_cant_become_untapped_replacement` (mirroring
        // CR 122.1d stun counters), so every untap path consults it.
        value(
            RuleStaticPredicate::LoseAllAbilities,
            alt((tag("loses all abilities"), tag("lose all abilities"))),
        ),
    ))
    .parse(input)?;
    let (rest, _) = opt(tag(".")).parse(rest)?;
    Ok((rest, predicate))
}

/// Combat-rule predicate plus optional CR 508.1b + CR 508.1c defended scope
/// (`CantAttack` only).
pub(crate) fn parse_combat_rule_static_predicate_with_defended_nom(
    input: &str,
) -> OracleResult<
    '_,
    (
        RuleStaticPredicate,
        Option<crate::types::triggers::AttackTargetFilter>,
    ),
> {
    alt((
        value(
            (RuleStaticPredicate::CantAttackOrBlock, None),
            tag("can't attack or block"),
        ),
        map(parse_cant_attack_rule_static_predicate_nom, |defended| {
            (RuleStaticPredicate::CantAttack, defended)
        }),
        value((RuleStaticPredicate::CantBlock, None), tag("can't block")),
        value(
            (RuleStaticPredicate::CantCrew, None),
            (tag("can't crew"), opt(preceded(space1, tag("vehicles")))),
        ),
        value(
            (RuleStaticPredicate::MustAttack, None),
            alt((
                tag("attacks each combat if able"),
                tag("attack each combat if able"),
                tag("attacks each turn if able"),
                tag("attack each turn if able"),
                tag("must attack each combat if able"),
                tag("must attack if able"),
            )),
        ),
        value(
            (RuleStaticPredicate::MustBlock, None),
            alt((
                tag("blocks each combat if able"),
                tag("block each combat if able"),
                tag("blocks each turn if able"),
                tag("block each turn if able"),
                tag("must block each combat if able"),
                tag("must block if able"),
            )),
        ),
        value(
            (RuleStaticPredicate::MustBeBlocked, None),
            alt((
                tag("must be blocked each combat if able"),
                tag("must be blocked if able"),
            )),
        ),
        value(
            (RuleStaticPredicate::Goaded, None),
            alt((tag("is goaded"), tag("are goaded"))),
        ),
    ))
    .parse(input)
}

pub(crate) fn parse_rule_static_tail_predicate_nom(
    input: &str,
) -> OracleResult<
    '_,
    (
        RuleStaticPredicate,
        Option<crate::types::triggers::AttackTargetFilter>,
    ),
> {
    alt((
        map(
            parse_combat_rule_static_predicate_with_defended_nom,
            |(predicate, defended)| (predicate, defended),
        ),
        map(parse_rule_static_predicate_nom, |predicate| {
            (predicate, None)
        }),
        map(value(RuleStaticPredicate::CantBlock, tag("block")), |p| {
            (p, None)
        }),
        map(
            value(
                RuleStaticPredicate::CantCrew,
                (tag("crew"), opt(preceded(space1, tag("vehicles")))),
            ),
            |p| (p, None),
        ),
        map(
            value(
                RuleStaticPredicate::CantBeActivated,
                alt((
                    tag("have its activated abilities activated"),
                    tag("have their activated abilities activated"),
                )),
            ),
            |p| (p, None),
        ),
    ))
    .parse(input)
}

pub(crate) fn parse_rule_static_tail_predicates(
    rest: &str,
) -> Option<
    Vec<(
        RuleStaticPredicate,
        Option<crate::types::triggers::AttackTargetFilter>,
    )>,
> {
    let mut remaining = rest;
    let mut predicates = Vec::new();

    loop {
        let trimmed = remaining.trim();
        if trimmed.is_empty() || trimmed == "." {
            return Some(predicates);
        }
        let (after_separator, _) = parse_rule_static_separator_nom(trimmed).ok()?;
        let (after_predicate, (predicate, defended)) =
            parse_rule_static_tail_predicate_nom(after_separator).ok()?;
        predicates.push((predicate, defended));
        remaining = after_predicate;
    }
}

/// CR 205.3j + CR 508.1c: " [<Subtype>]s you control" defended scope ("can't
/// attack Jaces you control"). A manual arm, not `value()`: the subtype is
/// dynamic. Calls the plain-`fn` `parse_subtype` (plural-aware, so "Jaces"
/// yields `("Jace", 5)` whole and no extra `"s"` literal follows), then requires
/// `" you control"`, and gates the candidate through `PLANESWALKER_SUBTYPES` —
/// a non-planeswalker subtype fails closed, preserving honest-red coverage.
fn parse_subtype_planeswalkers_you_control_nom(
    input: &str,
) -> OracleResult<'_, crate::types::triggers::AttackTargetFilter> {
    let (input, _) = tag(" ").parse(input)?;
    let (subtype, consumed) = parse_subtype(input).ok_or_else(|| oracle_err(input))?;
    let (input, _) = tag(" you control").parse(&input[consumed..])?;
    if !PLANESWALKER_SUBTYPES.contains(&subtype.as_str()) {
        return Err(oracle_err(input));
    }
    Ok((
        input,
        crate::types::triggers::AttackTargetFilter::Planeswalker {
            subtype: Some(subtype),
        },
    ))
}

/// Mixed-case sibling of [`parse_subtype_planeswalkers_you_control_nom`] for
/// `parse_combat_tax_body`, which runs on original-case text (mana-symbol
/// case-sensitivity). Structural tags are `tag_no_case`; `parse_subtype`
/// returns the canonical subtype regardless of input case, so the yielded
/// filter is identical to the lowercase path's. Same
/// `PLANESWALKER_SUBTYPES` gate: a non-planeswalker subtype fails closed.
pub(crate) fn parse_subtype_planeswalkers_you_control_mixed_case_nom(
    input: &str,
) -> OracleResult<'_, crate::types::triggers::AttackTargetFilter> {
    let (input, _) = tag_no_case::<_, _, OracleError<'_>>(" ").parse(input)?;
    let (subtype, consumed) = parse_subtype(input).ok_or_else(|| oracle_err(input))?;
    let (input, _) =
        tag_no_case::<_, _, OracleError<'_>>(" you control").parse(&input[consumed..])?;
    if !PLANESWALKER_SUBTYPES.contains(&subtype.as_str()) {
        return Err(oracle_err(input));
    }
    Ok((
        input,
        crate::types::triggers::AttackTargetFilter::Planeswalker {
            subtype: Some(subtype),
        },
    ))
}

/// Optional attack-target scope after "can't attack" (CR 508.1b + CR 508.1c).
pub(crate) fn parse_cant_attack_defended_scope_nom(
    input: &str,
) -> OracleResult<'_, Option<crate::types::triggers::AttackTargetFilter>> {
    use crate::types::triggers::AttackTargetFilter;
    // CR 508.1c + CR 310.5: " you or permanents you control" defends battles too,
    // so it is a distinct filter from " you or planeswalkers you control". Both
    // longer phrases precede the bare " you" (nom `alt` is leftmost-match).
    // CR 508.1b + CR 310.5: the singular " you or a permanent you control"
    // (Immortal Obligation) names the same defended set as " you or permanents
    // you control".
    opt(alt((
        preceded(
            tag(" you or "),
            alt((
                value(
                    AttackTargetFilter::PlayerOrPermanents,
                    (
                        alt((tag("permanents"), tag("a permanent"))),
                        tag(" you control"),
                    ),
                ),
                value(
                    AttackTargetFilter::PlayerOrPlaneswalker,
                    tag("planeswalkers you control"),
                ),
            )),
        ),
        value(
            AttackTargetFilter::Planeswalker { subtype: None },
            tag(" planeswalkers you control"),
        ),
        // CR 205.3j: subtype-defended scope sits after the generic planeswalker
        // arm and before bare " you" — longest-first, since nom `alt` is
        // leftmost-match.
        (|input| parse_subtype_planeswalkers_you_control_nom(input)),
        value(AttackTargetFilter::Player, tag(" you")),
    )))
    .parse(input)
}

/// CR 508.1c + CR 508.6: "a player it has already attacked this turn" — the
/// defended-player scope of a self-referential attack restriction (Bloodthirster,
/// Port Razer: "This creature can't attack a player it has already attacked this
/// turn.").
///
/// The subject of "already attacked" is the permanent carrying the restriction,
/// so the phrase is composed from the shared self-reference combinator (which
/// covers `it`, `~`, `this creature`, `this permanent`, and the normalized card
/// name — CR 201.5) rather than a fixed subject word. The verb phrase is the one
/// both printed cards share; it is a perfect-tense form of CR 508.6's "attacked
/// [a player]" and is the only axis the two printings vary on.
pub(crate) fn parse_previously_attacked_player_scope_nom(
    input: &str,
) -> OracleResult<'_, crate::types::triggers::AttackTargetFilter> {
    let (rest, _) = tag("a player ").parse(input)?;
    let (rest, _) = crate::parser::oracle_nom::target::parse_self_reference.parse(rest)?;
    let (rest, _) = tag(" has already attacked this turn").parse(rest)?;
    Ok((
        rest,
        crate::types::triggers::AttackTargetFilter::PlayerAttackedBySourceThisTurn,
    ))
}

pub(crate) fn parse_cant_attack_rule_static_predicate_nom(
    input: &str,
) -> OracleResult<'_, Option<crate::types::triggers::AttackTargetFilter>> {
    use crate::types::triggers::AttackTargetFilter;

    let (rest, _) = tag("can't attack").parse(input)?;
    // CR 508.1c + CR 508.6: "a player it has already attacked this turn" must be
    // tried BEFORE the bare " a player" arm below, which consumes only " a
    // player" and leaves the history rider behind: the rider then reads as an
    // unrelated tail, the subject-led production declines on it, and the line
    // falls through to the blanket "can't attack" arm — Bloodthirster and Port
    // Razer became unable to attack ANY player (issue #8064).
    let (rest, previously_attacked) =
        opt(preceded(space1, parse_previously_attacked_player_scope_nom)).parse(rest)?;
    if let Some(defended) = previously_attacked {
        return Ok((rest, Some(defended)));
    }
    let (rest, owner_restriction) = opt(preceded(
        space1,
        alt((
            value(
                AttackTargetFilter::OwnerOrPlaneswalker,
                tag("its owner or planeswalkers its owner controls"),
            ),
            value(AttackTargetFilter::Owner, tag("its owner")),
        )),
    ))
    .parse(rest)?;
    let (rest, a_player) = opt(preceded(space1, tag("a player"))).parse(rest)?;
    let (rest, defended) = parse_cant_attack_defended_scope_nom(rest)?;
    let defended = if let Some(owner_restriction) = owner_restriction {
        Some(owner_restriction)
    } else if a_player.is_some() {
        Some(AttackTargetFilter::Player)
    } else {
        defended
    };
    Ok((rest, defended))
}
