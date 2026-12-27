use std::str::FromStr;
use std::sync::LazyLock;

use crate::parser::oracle_ir::effect_chain::TokenCreationResultGuard;
use crate::parser::oracle_nom::error::{oracle_err, OracleError, OracleResult};
use nom::branch::alt;
use nom::bytes::complete::{tag, tag_no_case, take_until, take_while};
use nom::character::complete::{char, multispace0, satisfy};
use nom::combinator::{
    all_consuming, eof, map, map_opt, map_res, opt, peek, recognize, value, verify,
};
use nom::sequence::{delimited, preceded, separated_pair, terminated};
use nom::Parser;

use super::super::oracle_nom::bridge::{nom_on_lower, nom_parse_lower};
use super::super::oracle_nom::condition as nom_condition;
use super::super::oracle_nom::condition::{
    inject_controller, inject_controller_you, parse_cast_using_teamwork_phrase,
    parse_pair_attack_predicate, parse_scoped_player_opponent_and_has_condition,
    parse_spell_target_superlative_suffix, parse_you_put_onto_battlefield_this_way_clause,
    parse_zone_changed_this_way_clause, DamagedThisWayRecipient,
};
use super::super::oracle_nom::filter::parse_color_predicate_atom;
use super::super::oracle_nom::primitives as nom_primitives;
use super::super::oracle_nom::quantity as nom_quantity;
use super::super::oracle_nom::target as nom_target;
use super::super::oracle_quantity::{canonicalize_quantity_ref, parse_cda_quantity};
use super::super::oracle_target::{
    parse_cost_paid_participle_object, parse_exile_cost_paid_object, parse_shared_quality,
    parse_target, parse_type_phrase_folding, parse_word_bounded, parse_zone_word,
    peek_zone_boundary, slot_matches_anaphor, slot_zone_class, AnaphorNoun, AnaphorZoneClass,
};
use super::super::oracle_util::{parse_comparison_suffix, parse_subtype, TextPair};
#[cfg(test)]
use super::parse_effect_chain;
use super::sequence::parse_dig_from_among;
use super::subject;
use super::{parse_effect_clause_inner, scan_contains_phrase, ParseContext};
use crate::parser::oracle_ir::ast::{parsed_clause, ContinuationAst};
use crate::parser::oracle_ir::context::{
    SpellAnaphorBinding, TriggerConditionScope, TriggerZoneChangeProvenance,
};
use crate::parser::oracle_ir::diagnostic::OracleDiagnostic;
use crate::parser::oracle_ir::effect_chain::{
    AbilityIr, AbilityRootTransform, AbilityShellIr, EffectChainIr,
};
use crate::types::ability::{
    damage_replacement_source_slot_filter, effect_references_target_player,
    effect_stack_target_declaration_matching, payer_is_declared_target, AbilityCondition,
    AbilityDefinition, AbilityKind, AbilityUseTally, AdditionalCostOrigin, AttachCardinality,
    AttachSelection, CastManaObjectScope, CastManaSpentMetric, CastVariantPaid, CoinFlipFilter,
    CoinFlipResult, Comparator, ControllerRef, CostCategory, CountScope, DamageChannel,
    DieResultFilter, DieResultTally, DigSource, Duration, Effect, EffectOutcomeSignal, FilterProp,
    GuessOutcome, LibraryPosition, ObjectScope, ParsedCondition, PlayerScope, PtStat, PtValueScope,
    QuantityExpr, QuantityRef, SharedQuality, SpentColor, StaticCondition, TargetChoiceTiming,
    TargetFilter, TargetSelectionMode, TypeFilter, TypedFilter,
};
use crate::types::card_type::{CoreType, Supertype};
use crate::types::counter::{CounterMatch, CounterType};
use crate::types::keywords::Keyword;
use crate::types::mana::{ManaColor, ManaCost};
use crate::types::phase::{Phase, PhaseGroup};
use crate::types::zones::Zone;

/// CR 608.2c + CR 400.7 + CR 603.2: THE writer of a referent predicate — the only place in
/// the parser that constructs `AbilityCondition::TargetMatchesFilter`. Every recognizer
/// (leading router arm, suffix stripper, trigger-condition bridge) decides which referent
/// the clause names (`subject`), whether its wording supplies the `use_lki` hint,
/// and which characteristic it tests (`filter`). The runtime uses the target
/// or event incarnation to choose live versus exit information (CR 608.2h).
/// `subject_slot` selects a specific declared chain slot (`None` = the node's own referent).
/// `negated` forms wrap the result with [`maybe_negate`].
fn referent_condition(
    filter: TargetFilter,
    tense: ReferentTense,
    subject: ObjectScope,
    subject_slot: Option<usize>,
) -> AbilityCondition {
    AbilityCondition::TargetMatchesFilter {
        filter,
        use_lki: match tense {
            ReferentTense::Present => false,
            ReferentTense::Past => true,
        },
        subject_slot,
        subject,
    }
}

/// Wrap `cond` in `AbilityCondition::Not` when `negated` is true; otherwise
/// return it unchanged. Replaces the per-leaf `negated: bool` fields that
/// existed before Π-N — call sites that previously emitted `Variant { ...,
/// negated }` now construct the positive variant and pass through this helper.
fn maybe_negate(cond: AbilityCondition, negated: bool) -> AbilityCondition {
    if negated {
        AbilityCondition::Not {
            condition: Box::new(cond),
        }
    } else {
        cond
    }
}

/// CR 702.171b: The runtime filter matching the saddled designation. Shared by
/// the affirmative and negated `SourceIsSaddled` bridges in
/// `static_condition_to_ability_condition`, and by the `SourceIsSaddled` arm of
/// `static_condition_to_trigger_condition` (oracle_trigger.rs), so all three
/// compose the same `SourceMatchesFilter { Typed([IsSaddled]) }` shape.
pub(crate) fn source_saddled_filter() -> TargetFilter {
    TargetFilter::Typed(TypedFilter {
        properties: vec![FilterProp::IsSaddled],
        ..Default::default()
    })
}

/// CR 722.3a: The runtime filter matching the prepared designation. Shared by
/// the `parse_source_is_prepared` leaf (oracle_nom/condition.rs) and the
/// trigger-side bridge, so both compose the same `SourceMatchesFilter {
/// Typed([Prepared]) }` shape.
///
/// Property-only (empty `type_filters`): the designation is a permanent
/// property, not a card-type fact. A prepared source that lost its creature
/// type (One with the Stars) stays bound to "this creature" (CR 700.7), so a
/// creature-type gate would misfire the negated intervening-if.
pub(crate) fn prepared_source_filter() -> TargetFilter {
    TargetFilter::Typed(TypedFilter {
        properties: vec![FilterProp::Prepared],
        ..Default::default()
    })
}

fn parse_creature_subtype_or_list_prefix(lower: &str) -> Option<(TargetFilter, &str)> {
    crate::parser::oracle_static::parse_subtype_or_list_insensitive_prefix(lower)
}

fn parse_creature_subtype_card_tail(lower: &str) -> Option<(TargetFilter, &str)> {
    let (subtype_filter, rest) = parse_creature_subtype_or_list_prefix(lower)?;
    let (rest, _) = tag::<_, _, OracleError<'_>>(" creature card")
        .parse(rest)
        .ok()?;
    Some((subtype_filter, rest))
}

fn parse_creature_subtype_type_tail(lower: &str) -> Option<TargetFilter> {
    let (subtype_filter, rest) = parse_creature_subtype_or_list_prefix(lower)?;
    let (rest, _) = tag::<_, _, OracleError<'_>>(" creature").parse(rest).ok()?;
    if rest.is_empty() {
        Some(subtype_filter)
    } else {
        None
    }
}

fn remainder_after_optional_comma(s: &str) -> &str {
    opt(tag::<_, _, OracleError<'_>>(", "))
        .parse(s)
        .map(|(rest, _)| rest)
        .unwrap_or(s)
}

/// CR 205.3: True when a `TypeFilter` references a subtype anywhere in its
/// structure (directly, behind a `Non` negation, or inside an `AnyOf`
/// disjunction). Used to distinguish the present-target subtype condition
/// ("it's a Goblin") — owned by `TargetMatchesFilter` — from CoreType phrases
/// the explicit CoreType match already routes to `RevealedHasCardType`.
fn type_filter_references_subtype(filter: &TypeFilter) -> bool {
    match filter {
        TypeFilter::Subtype(_) => true,
        TypeFilter::Non(inner) => type_filter_references_subtype(inner),
        TypeFilter::AnyOf(inners) => inners.iter().any(type_filter_references_subtype),
        _ => false,
    }
}

/// CR 205.3m: the whole-filter form of [`type_filter_references_subtype`]. A
/// disjunction qualifies only when every leg names a subtype ("a Wolf or
/// Werewolf"), so a mixed one ("a creature or Vehicle") does not.
fn target_filter_references_subtype(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(typed) => typed
            .type_filters
            .iter()
            .any(type_filter_references_subtype),
        TargetFilter::Or { filters } => {
            !filters.is_empty() && filters.iter().all(target_filter_references_subtype)
        }
        _ => false,
    }
}

pub(crate) fn split_leading_conditional(text: &str) -> Option<(String, String)> {
    let lower = text.to_lowercase();
    let prefix_rest = parse_leading_conditional_prefix(&lower)?;
    if nom_condition::parse_named_cycling_head(prefix_rest).is_ok() {
        let (comma, _) = nom_condition::parse_named_game_cycling_condition(prefix_rest).ok()?;
        let comma = TextPair::new(text, &lower).original_remainder(comma)?;
        let guard = text.strip_suffix(comma)?; // allow-noncombinator: split at the TextPair-mapped comma
        let (body, _) = tag::<_, _, OracleError<'_>>(",").parse(comma).ok()?;
        let body = body.trim();
        return (!body.is_empty()).then(|| (guard.trim().to_owned(), body.to_owned()));
    }

    let condition_start_idx = lower.len() - prefix_rest.len();

    let mut paren_depth = 0u32;
    let mut in_quotes = false;
    let bytes = text.as_bytes();

    for (idx, ch) in text.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '(' if !in_quotes => paren_depth += 1,
            ')' if !in_quotes => paren_depth = paren_depth.saturating_sub(1),
            ',' if !in_quotes
                && paren_depth == 0
                && idx >= condition_start_idx
                && !is_thousands_separator_comma(bytes, idx)
                && !comma_inside_if_creature_subtype_list(&lower, idx) =>
            {
                let condition_text = text[..idx].trim().to_string();
                let rest = text[idx + 1..].trim();
                if !rest.is_empty() {
                    return Some((condition_text, rest.to_string()));
                }
            }
            _ => {}
        }
    }

    None
}

/// The single leading-guard prefix authority. Also the diagnoser's:
/// `gap_diagnosis::diagnose_clause_gap` strips a split-off guard's prefix through this
/// function, so both callers see the same vocabulary.
pub(crate) fn parse_leading_conditional_prefix(lower: &str) -> Option<&str> {
    alt((
        tag::<_, _, OracleError<'_>>("then, if "),
        tag("then if "),
        tag("if "),
        // CR 508.6 + CR 601.3: "during any turn <cond>, <body>". The
        // attack-history window class (Neyali, Neriv, Boros Strike-Captain) is
        // intercepted earlier by `try_parse_turn_window_play_grant`, which
        // lowers it to a play window. This prefix remains only as the base
        // route for window conditions the condition authority does not
        // recognize (Summon: Brynhildr), whose gate is not a window.
        tag("during any turn "),
        tag("during a turn "),
    ))
    .parse(lower)
    .ok()
    .map(|(rest, _)| rest)
}

/// True if the comma at `idx` is part of a numeric thousands-separator
/// (digit before, exactly three digits after, no fourth digit). This mirrors
/// the grouping that [`oracle_nom::primitives::parse_digit_number`] consumes,
/// so the conditional splitter does not bisect numeric literals like
/// "1,000" (e.g. A Good Thing's "if you have 1,000 or more life, ...").
/// CR 205.3m: Commas inside "if it's a Kraken, Leviathan, ... creature card"
/// separate subtypes, not the condition from the effect body.
fn comma_inside_if_creature_subtype_list(lower: &str, comma_idx: usize) -> bool {
    let Some(after_prefix) = parse_leading_conditional_prefix(lower) else {
        return false;
    };
    // CR 205.3m: "if it's a Kraken, Leviathan, ... creature card" — the legacy
    // `it's a [subtype] card` intro form, whose subtype span ends at " card".
    if let Ok((after_intro, _)) =
        alt((tag::<_, _, OracleError<'_>>("it's a "), tag("it's an "))).parse(after_prefix)
    {
        if let Some((_, after_type)) = parse_creature_subtype_card_tail(after_intro) {
            let subtype_start = lower.len() - after_intro.len();
            let subtype_end = lower.len() - after_type.len();
            if (subtype_start..subtype_end).contains(&comma_idx) {
                return true;
            }
        }
    }
    // CR 205.3m + CR 608.2c: target-anaphoric "that creature is a Mutant, Ninja,
    // or Turtle" (Turtle Van). The subtype-list commas separate disjuncts, not
    // the condition from the effect body. Compose the same subject + tense +
    // article + `parse_type_phrase_folding` span used by
    // `parse_target_type_membership_condition` and test whether the comma falls
    // inside the matched span. The trailing predicate has no " card" anchor, so
    // the span ends where `parse_type_phrase_folding` stops consuming type words.
    target_anaphoric_subtype_span(lower, after_prefix)
        .is_some_and(|(start, end)| (start..end).contains(&comma_idx))
        // CR 205.3m + CR 608.2c: "if you control a Fish, Octopus, Otter, Seal,
        // Serpent, or Whale, draw a card" (Unagi's Spray) — the same list commas
        // inside a control-presence condition.
        || controls_type_span(lower, after_prefix)
            .is_some_and(|(start, end)| (start..end).contains(&comma_idx))
}

/// CR 205.3m: the byte span of a CLOSED subtype list ("a Fish, Octopus, …, or
/// Whale") in a "<player> control(s) [a/an] <list>" presence condition, or
/// `None` when the text is not this shape. A lexical span like
/// [`target_anaphoric_subtype_span`]: it can only prevent a wrong comma split.
/// Only a list of two or more legs closed by "or" counts, so the comma that ends
/// a one-type condition ("If you control a creature, creatures you control gain
/// …") is still the condition's boundary.
fn controls_type_span(lower: &str, after_prefix: &str) -> Option<(usize, usize)> {
    let (after_subject, _) = alt((
        tag::<_, _, OracleError<'_>>("you control "),
        tag("an opponent controls "),
    ))
    .parse(after_prefix)
    .ok()?;
    let (subtypes, consumed) =
        crate::parser::oracle_target::parse_relative_subtype_list(after_subject)?;
    if subtypes.len() < 2 {
        return None;
    }
    let start = lower.len() - after_subject.len();
    Some((start, start + consumed))
}
/// CR 205.3m: Find the byte span of the subtype-disjunction predicate in a
/// target-anaphoric "<subject> is a <subtype list>" condition. Returns the
/// `[start, end)` offsets (relative to `lower`) of the parsed type phrase, or
/// `None` when the text is not this shape. `after_prefix` is `lower` with the
/// leading conditional prefix ("then if " / "if ") already stripped.
///
/// Uses the FULL shared `parse_demonstrative_noun` vocabulary with **no** route
/// or tense check: this computes a LEXICAL span, not a routing decision, and its
/// contract is to cover every noun the membership arm can consume — so it must
/// see the divergent nouns too. Widening it can only *prevent* a wrong comma
/// split, never create one.
fn target_anaphoric_subtype_span(lower: &str, after_prefix: &str) -> Option<(usize, usize)> {
    let (after_subject, _) = preceded(tag("that "), parse_demonstrative_noun)
        .parse(after_prefix)
        .ok()?;
    let (after_tense, _) = parse_target_anaphoric_tense_polarity(after_subject).ok()?;
    let (after_article, _) = opt(nom_primitives::parse_article).parse(after_tense).ok()?;
    let (filter, remainder) =
        crate::parser::oracle_target::parse_type_phrase_folding(after_article);
    if remainder.len() == after_article.len() || matches!(filter, TargetFilter::Any) {
        return None;
    }
    let start = lower.len() - after_article.len();
    let end = lower.len() - remainder.len();
    Some((start, end))
}

fn is_thousands_separator_comma(bytes: &[u8], idx: usize) -> bool {
    // Need at least one preceding digit.
    if idx == 0 || !bytes[idx - 1].is_ascii_digit() {
        return false;
    }
    // Exactly three digits must follow.
    for offset in 1..=3 {
        match bytes.get(idx + offset) {
            Some(b) if b.is_ascii_digit() => {}
            _ => return false,
        }
    }
    // A fourth following digit invalidates the grouping (e.g. "1,0000").
    !matches!(bytes.get(idx + 4), Some(b) if b.is_ascii_digit())
}

pub(super) fn strip_leading_instead(text: &str) -> String {
    let lower = text.to_lowercase();
    if let Some(((), rest)) = nom_on_lower(text, &lower, |input| {
        value((), tag("instead ")).parse(input)
    }) {
        rest.to_string()
    } else {
        text.to_string()
    }
}

pub(crate) fn strip_leading_general_conditional(
    text: &str,
    ctx: &mut ParseContext,
) -> (Option<AbilityCondition>, String) {
    let (routed, body) = strip_routed_leading_general_conditional(text, ctx);
    (routed.map(|(condition, _)| condition), body)
}

/// Which recognizer family produced the gate a leading general conditional or a
/// trailing "if" rider stripped, for a caller that must apply a family-specific
/// binding guard to the clause it gates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LeadingConditionRoute {
    /// Any recognizer this route's binding guard does not cover (sibling
    /// target-anaphoric families keep their existing behavior).
    General,
    /// CR 115.1 + CR 608.2c: `parse_target_pt_threshold_condition` — "that
    /// creature has power 4 or greater" / "that creature's power is 2 or less".
    /// "That creature" names the earlier instruction's target, but the emitted
    /// `TargetMatchesFilter { subject_slot: None }` reads the gated node's own
    /// first object target at resolution, so it binds the antecedent only when
    /// the gated instruction announces no target of its own. Also names an
    /// `And` / `Or` gate with such a member ([`LeadingConditionRoute::merge`]).
    TargetPtThreshold,
    /// CR 608.2c: `bind_target_controller_condition` — a trailing gate on the
    /// controller of the gated chain root's own single target (Skulking Killer,
    /// Unified Will). On a false gate the engine runs only the gated root's
    /// DIRECT sub, and only some shapes of it, so the assembled chain must
    /// keep the gate readable and everything after the root reachable: see
    /// `keep_own_target_gate_readable`.
    OwnTargetController,
}

impl LeadingConditionRoute {
    /// The route of a compound gate (`And` / `Or`) built from gates of routes
    /// `self` and `other`: a P/T threshold member anywhere in the tree carries
    /// its binding hazard to the whole gate, since the compound is stamped on
    /// the same gated instruction.
    pub(super) fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::General, Self::General) => Self::General,
            // A P/T threshold member keeps the whole gate on that route, whose
            // guard refuses an instruction that announces its own target. The
            // own-target-controller check (`keep_own_target_gate_readable`)
            // follows the suffix's own route, not this merged one.
            (Self::TargetPtThreshold, _) | (_, Self::TargetPtThreshold) => Self::TargetPtThreshold,
            (Self::OwnTargetController, _) | (_, Self::OwnTargetController) => {
                Self::OwnTargetController
            }
        }
    }
}

/// CR 608.2c + CR 109.4 (R2 object-controller binding): a leading
/// conditional whose actor is the parent target's controller or owner ("If
/// its controller has more than four cards in hand, they exile …" —
/// Isildur's Fateful Strike) introduces that player for the body's
/// anaphors. Seed `relative_player_scope` so the existing "they" /
/// "that player" arms bind it, even when the gate itself never lowers to a
/// typed condition. Never clobbers an established scope, and only
/// object-controller actors seed: a "you" / "opponent" actor must not
/// capture a later "they" (the nearest-mention reading would be wrong
/// there). The actor is read through the single subject-grammar authority
/// (`parse_leading_subject_application`), not a text match.
fn seed_object_controller_scope_from_condition(condition_fragment: &str, ctx: &mut ParseContext) {
    if ctx.relative_player_scope.is_some() {
        return;
    }
    let condition_lower = condition_fragment.to_lowercase();
    // Strip the guard prefix through the single prefix authority. The
    // prefix byte length is measured on the LOWERCASED side (both lengths
    // below come from `condition_lower`, so no cross-case subtraction can
    // underflow on length-changing case folds like U+0130); the prefixes
    // themselves are ASCII, so that length is a safe cut point into the
    // original-case fragment (same idiom as `parse_clause_ast`).
    let Some(after_prefix) = parse_leading_conditional_prefix(&condition_lower) else {
        return;
    };
    let prefix_len = condition_lower.len() - after_prefix.len();
    let actor_text = condition_fragment[prefix_len..].trim();
    let mut probe_ctx = ctx.clone_throwaway();
    let actor = subject::parse_leading_subject_application(actor_text, &mut probe_ctx);
    match actor.as_ref().map(|app| &app.affected) {
        Some(TargetFilter::ParentTargetController) => {
            ctx.relative_player_scope = Some(ControllerRef::ParentTargetController);
        }
        Some(TargetFilter::ParentTargetOwner) => {
            ctx.relative_player_scope = Some(ControllerRef::ParentTargetOwner);
        }
        _ => {}
    }
}

/// [`strip_leading_general_conditional`], also naming the recognizer family
/// ([`LeadingConditionRoute`]) that produced the stripped gate. Same grammar and
/// precedence: the route only labels which recognizer claimed the condition.
pub(crate) fn strip_routed_leading_general_conditional(
    text: &str,
    ctx: &mut ParseContext,
) -> (Option<(AbilityCondition, LeadingConditionRoute)>, String) {
    let (leading, body) =
        strip_routed_leading_conditional(text, ctx, ConditionScope::LeadingWithoutBinding);
    (leading.and_then(LeadingCondition::ordinary), body)
}

pub(super) enum LeadingCondition {
    Ordinary(AbilityCondition, LeadingConditionRoute),
    TokenCreationResult(TokenCreationResultGuard),
}

impl LeadingCondition {
    fn ordinary(self) -> Option<(AbilityCondition, LeadingConditionRoute)> {
        match self {
            Self::Ordinary(condition, route) => Some((condition, route)),
            Self::TokenCreationResult(_) => None,
        }
    }
}

/// The ordinary effect-chain parser sends this guard to the flat clause binder.
pub(super) fn strip_routed_chain_leading_conditional(
    text: &str,
    ctx: &mut ParseContext,
) -> (Option<LeadingCondition>, String) {
    strip_routed_leading_conditional(text, ctx, ConditionScope::EffectChain)
}

#[derive(Clone, Copy)]
enum ConditionScope {
    General,
    LeadingWithoutBinding,
    EffectChain,
}

fn strip_routed_leading_conditional(
    text: &str,
    ctx: &mut ParseContext,
    scope: ConditionScope,
) -> (Option<LeadingCondition>, String) {
    let general = |condition| LeadingCondition::Ordinary(condition, LeadingConditionRoute::General);
    // CR 508.4 + CR 608.2c + CR 701.42: this condition contains an internal
    // comma before its second conjunct ("are attacking, and you both own and
    // control them"). Peel it through the shared condition production before
    // the generic first-comma splitter, then leave the imperative body to the
    // normal effect-chain parser.
    if let Some((condition, _, _, partner, body)) = super::meld::strip_live_pair_conditional(text) {
        ctx.pending_meld_partner = Some(partner);
        return (Some(general(condition)), body);
    }
    // CR 603.4: an inline `If` in an activated ability has its normal English
    // meaning. Parse the shared own/control pair grammar as an AbilityCondition;
    // this covers Hanweir Battlements and Urza, Lord Protector without a
    // card-name dispatch.
    if let Some((condition, _, _, partner, body)) = super::meld::strip_owned_pair_conditional(text)
    {
        ctx.pending_meld_partner = Some(partner);
        return (Some(general(condition)), body);
    }
    if let Some((condition_fragment, body)) = split_leading_conditional(text) {
        // CR 608.2c + CR 109.4 (R2 object-controller binding): seed BEFORE
        // the typed dispatch — the gate below may never lower (Isildur's
        // hand-size comparison stays an honest `Condition_If` gap), but its
        // actor still introduces the body's anaphor referent.
        seed_object_controller_scope_from_condition(&condition_fragment, ctx);
        let condition_lower = condition_fragment.to_lowercase();
        let cond_text = nom_on_lower(&condition_fragment, &condition_lower, |i| {
            value(
                (),
                alt((
                    tag::<_, _, OracleError<'_>>("then, if "),
                    tag("then if "),
                    tag("if "),
                    tag("during any turn "),
                    tag("during a turn "),
                )),
            )
            .parse(i)
        })
        .map(|((), rest)| rest)
        .unwrap_or(&condition_fragment)
        .trim();

        if matches!(scope, ConditionScope::EffectChain) {
            if let Some(guard) = token_creation_result_guard(cond_text) {
                return (Some(LeadingCondition::TokenCreationResult(guard)), body);
            }
        }

        let body_lower = body.to_lowercase();
        let player_damage_scry = tag::<_, _, OracleError<'_>>("scry ")
            .parse(body_lower.as_str())
            .is_ok()
            .then(|| parse_previous_effect_player_damage_condition(cond_text))
            .flatten();
        let effect_discard_drain = tag::<_, _, OracleError<'_>>("each opponent loses ")
            .parse(body_lower.as_str())
            .is_ok()
            .then(|| parse_effect_discard_instant_or_sorcery_condition(cond_text))
            .flatten();

        let general = |condition| (condition, LeadingConditionRoute::General);
        if let Some(routed) = player_damage_scry
            .or(effect_discard_drain)
            .map(general)
            .or_else(|| try_routed_nom_condition_in_scope(cond_text, ctx, scope))
            .or_else(|| parse_condition_text_in(cond_text, ctx).map(general))
            .or_else(|| parse_control_count_as_ability_condition(cond_text).map(general))
            .or_else(|| parse_and_conjunction_condition(cond_text, ctx, scope))
        {
            return (Some(LeadingCondition::Ordinary(routed.0, routed.1)), body);
        }
    }
    (None, text.to_string())
}

/// CR 608.2c: Parse a top-level `"<cond> and <cond> [and …]"` conjunction into
/// `AbilityCondition::And`. Last-resort fallback — invoked only after the whole
/// condition text failed to parse as a single condition, so it does not
/// mis-split a phrase whose internal `" and "` belongs to one conjunct. Each
/// conjunct is parsed by the same single-condition dispatchers (no self-
/// recursion); if any conjunct fails, the whole conjunction fails.
/// Motivating card: Coiling Rebirth ("if the gift was promised and that
/// creature isn't legendary, …"). The returned route merges every conjunct's
/// ([`LeadingConditionRoute::merge`]).
fn parse_and_conjunction_condition(
    cond_text: &str,
    ctx: &mut ParseContext,
    scope: ConditionScope,
) -> Option<(AbilityCondition, LeadingConditionRoute)> {
    // structural top-level conjunction decomposition (each conjunct is parsed by
    // nom-backed dispatchers below), not parsing dispatch.
    let parts: Vec<&str> = condition_conjuncts(cond_text).collect();
    if parts.len() < 2 {
        return None;
    }
    let mut conditions = Vec::with_capacity(parts.len());
    let mut route = LeadingConditionRoute::General;
    for part in parts {
        let part = part.trim();
        let (condition, part_route) =
            try_routed_nom_condition_in_scope(part, ctx, scope).or_else(|| {
                parse_condition_text_in(part, ctx)
                    .or_else(|| parse_control_count_as_ability_condition(part))
                    .map(|condition| (condition, LeadingConditionRoute::General))
            })?;
        route = route.merge(part_route);
        conditions.push(condition);
    }
    Some((AbilityCondition::And { conditions }, route))
}

/// CR 608.2c + CR 608.2d: Strip a leading `"If <condition>, "` head ONLY when the
/// typed-condition strip already returned `None` AND the body that would follow
/// the head begins with `"you may "`. The unrepresentable condition is dropped
/// to preserve the optional choice on the body — issue #2277.
///
/// Without this fallback the `If <X>, ` head stays on the text, so the downstream
/// `strip_optional_effect_prefix` (which requires `"you may "` at position 0)
/// never fires and the optional flag is lost (e.g. Amareth's "If it shares a card
/// type with that permanent, you may reveal that card and put it into your hand",
/// Tithe's "If target opponent controls more lands than you, you may search …").
/// Dropping the condition is acceptable because the upstream `Condition_If`
/// swallow detector still flags these patterns as condition-unsupported — we are
/// fixing the OPTIONAL representation here, NOT the condition. The condition
/// stays correctly unrepresented; the may-choice is now preserved.
///
/// TRADE-OFF (read before extending): this is a deliberate rules-fidelity
/// regression at the AST layer. The produced sub-ability carries `optional:
/// true` with `condition: null`, so if such a card were ever executed it would
/// offer the may-choice *ungated* — strictly more permissive than the printed
/// `If <gate>` text. This is sound ONLY because `Condition_If` keeps the card
/// `supported == false`, which holds it out of the engine's production-execution
/// set. When a typed recognizer is later added for one of these conditions, the
/// typed strip will match first, this fallback will stop firing for that shape,
/// and the card transitions to a fully gated+optional AST in a single step.
///
/// Mandatory-body guard: this function is a no-op when the body does NOT start
/// with `"you may "`. That prevents turning, e.g.,
/// `"If you control a creature, draw a card"` into an unconditional draw.
///
/// Callers must invoke this ONLY after the typed strip returned `None` — the
/// function performs no typed-condition recognition itself.
pub(crate) fn strip_unrecognized_conditional_head_when_body_optional(text: &str) -> String {
    let Some((_condition_fragment, body)) = split_leading_conditional(text) else {
        return text.to_string();
    };
    let body_lower = body.to_lowercase();
    if nom_on_lower(&body, &body_lower, |i| {
        value((), tag::<_, _, OracleError<'_>>("you may ")).parse(i)
    })
    .is_none()
    {
        return text.to_string();
    }
    body
}

/// CR 702.33b + CR 702.33c + CR 702.33f: Recognize quantified or per-variant
/// kicker gating in a leading `"if [subject] was kicked …, [body]"` clause.
/// Returns the typed `AbilityCondition` and the residual body when matched.
///
/// Patterns covered (subject is consumed permissively up to "was kicked"):
/// - "if it was kicked twice, [body]"             → min_count = 2
/// - "if it was kicked three times, [body]"       → min_count = N (English/digit)
/// - "if it was kicked with its {COST} kicker, [body]"
///   → parser records the printed cost; synthesis maps it to the card's
///   positional `KickerVariant` once kicker declarations are visible.
fn strip_quantified_kicker_conditional(
    text: &str,
    lower: &str,
) -> Option<(AbilityCondition, String)> {
    // CR 603.4: Locate the "was kicked" anchor. Subject (~/it/this creature/
    // this spell) is consumed permissively — the typed shape is determined
    // entirely by what follows.
    let after_if = tag::<_, _, OracleError<'_>>("if ")
        .parse(lower)
        .ok()
        .map(|(rest, _)| rest)?;
    let (after_kicked, _) = take_until::<_, _, OracleError<'_>>("was kicked")
        .parse(after_if)
        .ok()?;
    let (after_kicked, _) = tag::<_, _, OracleError<'_>>("was kicked")
        .parse(after_kicked)
        .ok()?;

    // Branch 1: "was kicked with its {COST} kicker, [body]" — per-variant.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>(" with its ").parse(after_kicked) {
        let cost_start = text.len() - rest.len();
        let (rest, cost_text) = take_until::<_, _, OracleError<'_>>(" kicker, ")
            .parse(rest)
            .ok()?;
        let (rest, _) = tag::<_, _, OracleError<'_>>(" kicker, ").parse(rest).ok()?;
        let offset = text.len() - rest.len();
        let cost =
            parse_kicker_condition_mana_cost(&text[cost_start..cost_start + cost_text.len()])?;
        return Some((
            AbilityCondition::additional_cost_paid_kicker_cost(cost),
            text[offset..].to_string(),
        ));
    }

    // Branch 2: "was kicked twice, [body]" → min_count = 2.
    // CR 702.33b/c: "twice" is the printed form for kicked-N=2.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>(" twice, ").parse(after_kicked) {
        let offset = text.len() - rest.len();
        return Some((
            AbilityCondition::additional_cost_paid_n_times(2),
            text[offset..].to_string(),
        ));
    }

    // Branch 3: "was kicked N times, [body]" → min_count = N. Accepts both
    // English number words (one through twenty) and digit forms via
    // `nom_primitives::parse_number`. "one time" is unprinted but harmless.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>(" ").parse(after_kicked) {
        if let Ok((rest, n)) = nom_primitives::parse_number(rest) {
            if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>(" times, ").parse(rest) {
                let offset = text.len() - rest.len();
                return Some((
                    AbilityCondition::additional_cost_paid_n_times(n),
                    text[offset..].to_string(),
                ));
            }
        }
    }

    None
}

fn parse_kicker_condition_mana_cost(cost_text: &str) -> Option<ManaCost> {
    nom_primitives::parse_mana_cost
        .parse(cost_text.trim())
        .ok()
        .map(|(_, cost)| cost)
}

fn strip_alternative_mana_cost_conditional<'a>(text: &'a str, lower: &str) -> Option<&'a str> {
    // CR 118.9 + CR 608.2c: "If the {COST} cost was paid, [body]" — alternative
    // cost rider on spells like Baleful Mastery.
    let ((), after_prefix) =
        nom_on_lower(text, lower, |input| value((), tag("if the ")).parse(input))?;
    let (after_cost, _) = nom_primitives::parse_mana_cost(after_prefix).ok()?;
    let after_cost_lower = after_cost.to_lowercase();
    nom_on_lower(after_cost, &after_cost_lower, |input| {
        value((), tag(" cost was paid, ")).parse(input)
    })
    .map(|((), rest)| rest)
}

/// CR 205.3m: The PREDICATE form "the revealed card is the chosen type" — the
/// copular clause "<subject> is <the chosen type>", distinct from the adjectival
/// "of the chosen type" suffix (`oracle_target`). Combinators only.
fn parse_revealed_card_is_chosen_type(i: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            tag("the revealed card"),
            tag(" is "),
            tag("the chosen type"),
        ),
    )
    .parse(i)
}

/// CR 205.3m + CR 607.2d + CR 608.2h: A leading-if that DECLARES the ability's
/// target and gates it on the source's chosen creature type — "If target
/// <filter> is the chosen type, <body>" (A Killer Among Us). This grammar is
/// novel: the target is introduced INSIDE the condition, not by the body. If the
/// gate were emitted with `subject_slot: None` and the target left in the
/// condition, the body would declare no object target and the buff would land on
/// an unbound `TriggeringSource` (dead for an activated ability). So the captured
/// target phrase is HOISTED into the body's first bare object pronoun: ordinary
/// target parsing then declares it as slot 0, and the gate binds to slot 0.
///
/// Returns `(TargetMatchesFilter{ IsChosenCreatureType, subject_slot: Some(0) },
/// rewritten_body)` or `None` when the leading clause is not this shape.
pub(super) fn strip_target_declaring_chosen_type_conditional(
    text: &str,
) -> Option<(AbilityCondition, String)> {
    let lower = text.to_lowercase();
    let ((), after_if) = nom_on_lower(text, &lower, |i| {
        value((), tag::<_, _, OracleError<'_>>("if ")).parse(i)
    })?;
    // Parse the target phrase introduced by the condition ("target attacking
    // creature token"). Must be a single typed filter to carry the chosen-type
    // leg and to declare a slot-0 target when hoisted into the body.
    let (filter, remainder) = parse_target(after_if);
    let TargetFilter::Typed(mut typed) = filter else {
        return None;
    };
    // The copula must be exactly " is the chosen type, " — the present-tense
    // creature-type gate, distinct from the "of the chosen type" adjectival
    // suffix — with a trailing comma separating it from the body.
    let rem_lower = remainder.to_lowercase();
    let ((), body) = nom_on_lower(remainder, &rem_lower, |i| {
        value((), tag::<_, _, OracleError<'_>>(" is the chosen type, ")).parse(i)
    })?;
    // The literal target phrase consumed by `parse_target` (original case).
    let target_phrase = &after_if[..after_if.len() - remainder.len()];
    let rewritten_body = super::replace_first_object_pronoun(body, target_phrase)?;
    // CR 205.3e + CR 205.3m + CR 702.73a: gate the declared target on the
    // source's chosen creature type.
    typed.properties.push(FilterProp::CHOSEN_CREATURE_TYPE);
    Some((
        referent_condition(
            TargetFilter::Typed(typed),
            ReferentTense::Present,
            ObjectScope::Target,
            Some(0),
        ),
        rewritten_body,
    ))
}

/// CR 602.2a + CR 608.2c + CR 113.7a + CR 400.7: An activated ability that opens
/// with "If <this object> is <zone>, …" checks at resolution whether the object
/// it was activated from is still there.
///
/// The ability exists on the stack independently of its source (CR 113.7a), and
/// a source that changed zones is a new object (CR 400.7), so the gate reads the
/// source incarnation stamped when the ability was activated (CR 602.2a). The
/// caller admits the first instruction of a fresh `Activated` body (in printed
/// cards, an ability root): there no earlier instruction of the same resolution
/// can have moved the source, so the activation-epoch `SourceMatchesFilter`
/// answers exactly. Every other position stays an explicit gap through the
/// general ladder (#11269: a later instruction would still read the announced
/// incarnation after an earlier one moved the source).
///
/// Frenetic Sliver ("{0}: If this permanent is on the battlefield, flip a
/// coin. …"; ruling: "For any given Sliver, this ability can be activated
/// numerous times in response to itself, but the end result is that only one
/// coin will be flipped for that Sliver."), Durkwood Tracker ("{1}{G}, {T}: If
/// this creature is on the battlefield, it deals damage …") and Chaos Orb are
/// the printed members. Returns the gate and the gated body, or `None` when the
/// leading clause is not a pure source-zone condition.
pub(super) fn strip_activated_head_source_zone_gate(
    text: &str,
) -> Option<(AbilityCondition, String)> {
    let (condition_fragment, body) = split_leading_conditional(text)?;
    let condition_lower = condition_fragment.to_lowercase();
    let (_, condition) = all_consuming(preceded(tag("if "), nom_condition::parse_inner_condition))
        .parse(condition_lower.trim())
        .ok()?;
    Some((source_zone_ability_condition(&condition)?, body))
}

pub(super) fn strip_additional_cost_conditional(text: &str) -> (Option<AbilityCondition>, String) {
    let lower = text.to_lowercase();

    // CR 608.2c + CR 601.2b: Inverted additional-cost "instead" — "[body] instead
    // if <additional cost was paid>." (Cinder Strike: "It deals 4 damage to that
    // creature instead if this spell's additional cost was paid."). The forward
    // word order ("if <cost was paid>, [body] instead") is handled by the
    // leading-"if" arms below; this catches the trailing-condition order, which
    // the line-level `strip_instead_clause` defers into the chain as intra-chain.
    {
        let tp = TextPair::new(text, &lower);
        if let Some((before, after)) = tp.rsplit_around(" instead if ") {
            let cond_text = after.original.trim().trim_end_matches('.').trim();
            if let Some(condition) = parse_additional_cost_instead_condition_fragment(cond_text) {
                return (Some(condition), before.original.trim().to_string());
            }
        }
    }

    let gift = nom_on_lower(text, &lower, |input| {
        terminated(preceded(tag("if "), parse_gift_promise), tag(", ")).parse(input)
    });
    if let Some((true, rest)) = gift {
        return (Some(gift_promise_condition(true)), rest.to_string());
    }

    if alt((tag::<_, _, OracleError<'_>>("if "), tag("then if ")))
        .parse(lower.as_str())
        .is_ok()
    {
        if let Ok((_, (_, rest))) =
            nom_primitives::split_once_on(lower.as_str(), " wasn't kicked, ")
                .or_else(|_| nom_primitives::split_once_on(lower.as_str(), " wasn't bargained, "))
        {
            let offset = text.len() - rest.len();
            return (
                Some(AbilityCondition::Not {
                    condition: Box::new(AbilityCondition::additional_cost_paid_any()),
                }),
                text[offset..].to_string(),
            );
        }
    }

    // CR 608.2c + CR 205.3m: "if this spell's additional cost was paid AND the
    // revealed card is the chosen type, <body>" (Celestial Reunion) — a
    // conjunction of the additional-cost-paid leg and a predicate on the found
    // card. Must be tried before the bare "…was paid, " arm below (which requires
    // the comma immediately after "paid" and would not match this compound form).
    if let Some(((), rest)) = nom_on_lower(text, &lower, |i| {
        let (i, _) = tag("if this spell's additional cost was paid and ").parse(i)?;
        let (i, _) = parse_revealed_card_is_chosen_type(i)?;
        let (i, _) = tag(", ").parse(i)?;
        Ok((i, ()))
    }) {
        return (
            Some(AbilityCondition::And {
                conditions: vec![
                    AbilityCondition::additional_cost_paid_any(),
                    referent_condition(
                        TypedFilter::creature()
                            .properties(vec![FilterProp::CHOSEN_CREATURE_TYPE])
                            .into(),
                        ReferentTense::Present,
                        ObjectScope::Target,
                        None,
                    ),
                ],
            }),
            rest.to_string(),
        );
    }

    let mut alternative_mana_cost_conditional = false;

    let body = if let Some((false, rest)) = gift {
        Some(rest.to_string())
    } else if let Some(((), rest)) = nom_on_lower(text, &lower, |input| {
        value(
            (),
            alt((
                tag("if this spell's additional cost was paid, "),
                tag("if evidence was collected, "),
            )),
        )
        .parse(input)
    }) {
        Some(rest.to_string())
    } else if let Some(rest) = strip_alternative_mana_cost_conditional(text, &lower) {
        alternative_mana_cost_conditional = true;
        Some(rest.to_string())
    } else if tag::<_, _, OracleError<'_>>("if ")
        .parse(lower.as_str())
        .is_ok()
    {
        // CR 702.33b/c + CR 702.33f: Quantified / per-variant kicker gating.
        // Try "kicked twice/N times" and "kicked with its {COST} kicker"
        // BEFORE the plain "was kicked" split so the more specific phrasings
        // take priority. Returns early with the typed condition.
        if let Some((cond, rest)) = strip_quantified_kicker_conditional(text, &lower) {
            return (Some(cond), rest);
        }
        // CR 601.2b/f: "if this spell was cast using teamwork, [body]" gates the
        // body specifically on the Teamwork additional-cost payment (origin
        // Teamwork), so a different optional/imposed additional cost on the same
        // spell does not satisfy it. The leading-"instead" form folds to
        // `AdditionalCostPaidInstead` via the shared `instead` handling below, so
        // only the non-instead form is peeled here.
        if let Ok((_, (_, rest))) =
            nom_primitives::split_once_on(lower.as_str(), " was cast using teamwork, ")
        {
            let is_instead = tag::<_, _, OracleError<'_>>("instead")
                .parse(rest.trim_start())
                .is_ok();
            if !is_instead {
                let offset = text.len() - rest.len();
                return (
                    Some(AbilityCondition::additional_cost_paid_origin(
                        AdditionalCostOrigin::Teamwork,
                    )),
                    text[offset..].to_string(),
                );
            }
        }
        nom_primitives::split_once_on(lower.as_str(), " was kicked, ")
            .or_else(|_| nom_primitives::split_once_on(lower.as_str(), " was bargained, "))
            .or_else(|_| nom_primitives::split_once_on(lower.as_str(), " was beheld, "))
            // CR 601.2b/f: Teamwork is an optional additional cast cost; "if this
            // spell was cast using teamwork" gates the body on the same
            // `additional_cost_paid` flag as kicker/bargain. The leading-"instead"
            // form (Cruel Alliance, Too Evil to Stay Dead) is folded to
            // `AdditionalCostPaidInstead` by the shared `instead` handling below.
            .or_else(|_| {
                nom_primitives::split_once_on(lower.as_str(), " was cast using teamwork, ")
            })
            .ok()
            .map(|(_, (_, rest))| {
                let offset = text.len() - rest.len();
                text[offset..].to_string()
            })
    } else {
        None
    };

    let tp = TextPair::new(text, &lower);
    if body.is_none() && scan_contains_phrase(&lower, "sneak cost was paid") {
        if let Some(after) = tp.strip_after("instead ") {
            return (
                Some(AbilityCondition::CastVariantPaidInstead {
                    variant: CastVariantPaid::Sneak,
                }),
                after.original.to_string(),
            );
        }
        // CR 702.190a: "if this spell's sneak cost was paid, [effect]" — non-"instead"
        // variant that gates a sub-ability on sneak payment.
        if let Some(after) = tp.strip_after("sneak cost was paid, ") {
            return (
                Some(AbilityCondition::CastVariantPaid {
                    variant: CastVariantPaid::Sneak,
                    subject: ObjectScope::Source,
                }),
                after.original.to_string(),
            );
        }
    }
    if body.is_none() && scan_contains_phrase(&lower, "ninjutsu cost was paid") {
        if let Some(after) = tp.strip_after("instead ") {
            return (
                Some(AbilityCondition::CastVariantPaidInstead {
                    variant: CastVariantPaid::Ninjutsu,
                }),
                after.original.to_string(),
            );
        }
        // CR 702.49: "if its ninjutsu cost was paid, [effect]" — non-"instead"
        // variant that gates a sub-ability on ninjutsu payment.
        if let Some(after) = tp.strip_after("ninjutsu cost was paid, ") {
            return (
                Some(AbilityCondition::CastVariantPaid {
                    variant: CastVariantPaid::Ninjutsu,
                    subject: ObjectScope::Source,
                }),
                after.original.to_string(),
            );
        }
    }
    if body.is_none() && scan_contains_phrase(&lower, "surge cost was paid") {
        if let Some(after) = tp.strip_after("instead ") {
            return (
                Some(AbilityCondition::CastVariantPaidInstead {
                    variant: CastVariantPaid::Surge,
                }),
                after.original.to_string(),
            );
        }
        // CR 702.117a: "if its surge cost was paid, [effect]" — non-"instead"
        // variant that gates a sub-ability on surge payment.
        if let Some(after) = tp.strip_after("surge cost was paid, ") {
            return (
                Some(AbilityCondition::CastVariantPaid {
                    variant: CastVariantPaid::Surge,
                    subject: ObjectScope::Source,
                }),
                after.original.to_string(),
            );
        }
    }
    if body.is_none() && scan_contains_phrase(&lower, "spectacle cost was paid") {
        if let Some(after) = tp.strip_after("instead ") {
            return (
                Some(AbilityCondition::CastVariantPaidInstead {
                    variant: CastVariantPaid::Spectacle,
                }),
                after.original.to_string(),
            );
        }
        // CR 702.137a: "if its spectacle cost was paid, [effect]" — non-"instead"
        // variant that gates a sub-ability on spectacle payment.
        if let Some(after) = tp.strip_after("spectacle cost was paid, ") {
            return (
                Some(AbilityCondition::CastVariantPaid {
                    variant: CastVariantPaid::Spectacle,
                    subject: ObjectScope::Source,
                }),
                after.original.to_string(),
            );
        }
    }
    if body.is_none() && scan_contains_phrase(&lower, "prowl cost was paid") {
        if let Some(after) = tp.strip_after("instead ") {
            return (
                Some(AbilityCondition::CastVariantPaidInstead {
                    variant: CastVariantPaid::Prowl,
                }),
                after.original.to_string(),
            );
        }
        // CR 702.76a: "if its prowl cost was paid, [effect]" — non-"instead"
        // variant that gates a sub-ability on prowl payment.
        if let Some(after) = tp.strip_after("prowl cost was paid, ") {
            return (
                Some(AbilityCondition::CastVariantPaid {
                    variant: CastVariantPaid::Prowl,
                    subject: ObjectScope::Source,
                }),
                after.original.to_string(),
            );
        }
    }

    match body {
        Some(body) => {
            let body_lower = body.to_lowercase();
            let (body, condition) = if let Some(stripped) = body_lower
                .strip_suffix(" instead")
                .map(|_| &body[..body.len() - " instead".len()])
            {
                (
                    stripped.to_string(),
                    AbilityCondition::AdditionalCostPaidInstead,
                )
            } else {
                let stripped = strip_leading_instead(&body);
                if stripped.len() < body.len() {
                    (stripped, AbilityCondition::AdditionalCostPaidInstead)
                } else if alternative_mana_cost_conditional {
                    (body, AbilityCondition::AlternativeManaCostPaid)
                } else if gift.is_some() {
                    (body, gift_promise_condition(false))
                } else {
                    (body, AbilityCondition::additional_cost_paid_any())
                }
            };
            (Some(condition), body)
        }
        None => (None, text.to_string()),
    }
}

/// Strip optional punctuation/space between a parsed reflexive clause and its body.
fn strip_reflexive_conditional_body_separator(input: &str) -> &str {
    opt(alt((
        tag::<_, _, OracleError<'_>>(", "),
        tag(". "),
        tag(" "),
    )))
    .parse(input)
    .map(|(rest, _)| rest)
    .unwrap_or(input)
}

/// CR 608.2d: Strip a leading "if they guessed wrong/right, " head into the
/// typed `EffectOutcomeSignal::Guessed { outcome }` outcome condition for an
/// `Effect::OpponentGuess` branch. Both polarities are positive tests: "wrong"
/// → `outcome: GuessOutcome::Incorrect`, "right" → `outcome: GuessOutcome::Correct`.
pub(super) fn strip_guess_outcome_conditional(text: &str) -> (Option<AbilityCondition>, String) {
    let lower = text.to_ascii_lowercase();
    let parsed: Result<(&str, GuessOutcome), nom::Err<()>> = alt((
        value(
            GuessOutcome::Incorrect,
            tag::<_, _, ()>("if they guessed wrong, "),
        ),
        value(
            GuessOutcome::Incorrect,
            tag::<_, _, ()>("if they guess wrong, "),
        ),
        value(
            GuessOutcome::Correct,
            tag::<_, _, ()>("if they guessed right, "),
        ),
        value(
            GuessOutcome::Correct,
            tag::<_, _, ()>("if they guess right, "),
        ),
    ))
    .parse(lower.as_str());
    if let Ok((rest, outcome)) = parsed {
        let consumed = lower.len() - rest.len();
        let body = text[consumed..].trim_start().to_string();
        return (
            Some(AbilityCondition::EffectOutcome {
                signal: EffectOutcomeSignal::Guessed { outcome },
            }),
            body,
        );
    }
    (None, text.to_string())
}

pub(super) fn strip_if_you_do_conditional(text: &str) -> (Option<AbilityCondition>, String) {
    let (condition, _, _, remainder) = strip_if_you_do_conditional_with_head(text);
    (condition, remainder)
}

/// [`strip_if_you_do_conditional`] plus the typed "… this way" head metadata
/// (verb and occurrence) when the condition came from a zone-change head,
/// or the shared affirmative connector form when it came from that grammar.
pub(super) fn strip_if_you_do_conditional_with_head(
    text: &str,
) -> (
    Option<AbilityCondition>,
    Option<nom_condition::ThisWayHead>,
    Option<nom_condition::AffirmativeReflexiveConnector>,
    String,
) {
    let lower = text.to_lowercase();

    // CR 701.17c + CR 608.2c: "If two cards that share a card type were milled
    // this way, <effect>" (The Tale of Tamiyo) gates on the cards the preceding
    // mill moved. Delegates to the existing nom stripper so the gate is
    // recognized in the general clause cascade, not only in the repeat
    // directive's own chunk.
    let (milled, milled_rest) = strip_milled_shared_quality_conditional(text);
    if milled.is_some() {
        return (milled, None, None, milled_rest);
    }

    // CR 603.12 + CR 608.2c: strip a leading reflexive-conditional connector
    // ("if you do, ", "when you do, ", "if that player doesn't, ", ...) and
    // return the shared condition and its parser-local connector form.
    if let Some(((condition, connector), rest)) = nom_on_lower(
        text,
        &lower,
        nom_condition::parse_reflexive_conditional_connector_with_form,
    ) {
        return (Some(condition), None, connector, rest.to_string());
    }

    // CR 400.7 + CR 608.2c + CR 303.4f + CR 301.5b: "if a[n] [type] (is|was)
    // [verb] this way, [body]" — delegate to the shared
    // `parse_zone_changed_this_way_clause` combinator in `oracle_nom::condition`.
    // The combinator covers past + present tense, single-word imperatives
    // (destroyed/exiled/sacrificed/returned/discarded/milled/countered) AND
    // the multi-word destination-bound "put onto the battlefield" /
    // "put into a graveyard" / "put into exile" verbs, with subtype filters
    // (Aura/Equipment/...) via `parse_type_phrase_folding`. Replaces the prior
    // hand-rolled past-tense / single-word / top-level-type-only matcher.
    if let Ok((rest, connector)) = alt((
        value(ThisWayConnector::If, tag::<_, _, OracleError<'_>>("if ")),
        value(ThisWayConnector::When, tag("when ")),
    ))
    .parse(lower.as_str())
    {
        if let (Some(condition), head, body) = strip_this_way_head(text, rest) {
            return (Some(connector.gate(condition)), head, None, body);
        }
    }
    (None, None, None, text.to_string())
}

/// The connector word in front of a "… this way" head.
#[derive(Clone, Copy)]
enum ThisWayConnector {
    If,
    When,
}

impl ThisWayConnector {
    /// CR 603.12: "when [something happens] this way" creates a reflexive
    /// triggered ability whose trigger event is the zone change the head names,
    /// so a zone-change head under "when" becomes the `WhenYouDo` creation gate
    /// guarded by that zone change (its targets are chosen as the reflexive
    /// ability is put on the stack, CR 603.3d). Under "if" the head is an
    /// ordinary resolution-time condition (CR 608.2c). The non-zone-change
    /// heads keep their condition unchanged under either connector.
    fn gate(self, condition: AbilityCondition) -> AbilityCondition {
        match (self, &condition) {
            (ThisWayConnector::When, AbilityCondition::ZoneChangedThisWay { .. }) => {
                AbilityCondition::when_you_do_with_guard(condition)
            }
            (ThisWayConnector::When | ThisWayConnector::If, _) => condition,
        }
    }
}

/// CR 400.7 + CR 608.2c: the "… this way" head after its connector word: the
/// condition it names and the body text after it.
fn strip_this_way_head(
    text: &str,
    rest: &str,
) -> (
    Option<AbilityCondition>,
    Option<nom_condition::ThisWayHead>,
    String,
) {
    use crate::parser::oracle_nom::condition as nom_cond;
    // CR 400.7 + CR 608.2c: active-voice reflexive gates that resolve to a
    // full `AbilityCondition` (not just a type filter). These run under BOTH
    // "if" and "when" prefixes — "If you put an artifact onto the battlefield
    // this way" (Oviya), "If you put a Town card into your hand this way"
    // (Town Greeter), "If you control a Squirrel or returned a Squirrel card
    // to your hand this way" (Cache Grab), "If you draw one or more cards
    // this way" (Transcendent Archaic) — where previously only "when" reached
    // the active combinators.
    if let Ok((after_clause, condition)) =
        nom_cond::parse_you_control_or_returned_this_way_condition(rest)
            .or_else(|_| nom_cond::parse_you_put_into_hand_this_way_condition(rest))
            .or_else(|_| nom_cond::parse_you_put_counters_on_type_this_way_condition(rest))
            .or_else(|_| nom_cond::parse_you_draw_this_way_condition(rest))
    {
        let body_lower = strip_reflexive_conditional_body_separator(after_clause);
        let offset = text.len() - body_lower.len();
        return (Some(condition), None, text[offset..].to_string());
    }
    // CR 603.12 + CR 608.2c: active-voice "you put [type] onto the battlefield
    // this way" — also hoisted to run under "if" (Oviya, Spelunking).
    if let Ok((after_clause, (filter, _negated, head))) =
        nom_cond::parse_you_put_onto_battlefield_this_way_head(rest)
    {
        let body_lower = strip_reflexive_conditional_body_separator(after_clause);
        let offset = text.len() - body_lower.len();
        return (
            Some(AbilityCondition::ZoneChangedThisWay {
                filter,
                destination: Some(Zone::Battlefield),
                arrival_controller: None,
            }),
            Some(head),
            text[offset..].to_string(),
        );
    }
    // CR 608.2c + CR 701.25a: active-voice "you put [type] into your
    // graveyard this way" — the condition following a preceding
    // "surveil N" instruction (Chandra, Chill of Compliance; Enlightened
    // Confidant). Runs under both prefixes for the same reason as the
    // put-onto-battlefield sibling above. Unlike discard/sacrifice/exile
    // below (cause-bound: the graveyard is inherent to the verb), a
    // surveilled card's fate is a genuine choice, so this clause stays
    // destination-bound like put-onto-battlefield — a redirect away from
    // the graveyard as the card moves defeats it.
    if let Ok((after_clause, (filter, _negated, head))) =
        nom_cond::parse_you_put_into_graveyard_this_way_head(rest)
    {
        let body_lower = strip_reflexive_conditional_body_separator(after_clause);
        let offset = text.len() - body_lower.len();
        return (
            Some(AbilityCondition::ZoneChangedThisWay {
                filter,
                destination: Some(Zone::Graveyard),
                arrival_controller: None,
            }),
            Some(head),
            text[offset..].to_string(),
        );
    }
    // CR 603.12 + CR 701.13a: active-voice "you exile[d] a[n] X this way,
    // [body]" — the gate on a preceding "exile [target] X" instruction. The
    // printed idiom appears in both tenses: past "If you exiled a card this
    // way, …" (Ardyn, the Usurper, issue #5989) and present "When you exile a
    // card this way, …" (Cait Sith, Fortune Teller); the connector decides
    // whether it is a resolution-time condition or a reflexive trigger
    // (`ThisWayConnector::gate`). The exile's move into the
    // (public, CR 400.2) exile zone publishes the card into
    // `state.last_zone_changed_ids`, which `ZoneChangedThisWay` checks.
    if let Ok((after_clause, (filter, _negated, head))) =
        nom_cond::parse_you_exile_this_way_head(rest)
    {
        let body_lower = strip_reflexive_conditional_body_separator(after_clause);
        let offset = text.len() - body_lower.len();
        return (
            Some(AbilityCondition::ZoneChangedThisWay {
                filter,
                destination: None,
                arrival_controller: None,
            }),
            Some(head),
            text[offset..].to_string(),
        );
    }
    if let Ok((after_clause, (filter, _negated, destination, head))) =
        nom_cond::parse_zone_changed_this_way_head_scoped(
            rest,
            nom_cond::ThisWayVerbScope::AnyZoneChange,
        )
    {
        let body_lower = strip_reflexive_conditional_body_separator(after_clause);
        let offset = text.len() - body_lower.len();
        return (
            Some(AbilityCondition::ZoneChangedThisWay {
                filter,
                destination,
                arrival_controller: None,
            }),
            Some(head),
            text[offset..].to_string(),
        );
    }
    // CR 701.9a: "if/when you discard a[n] X this way, [body]" —
    // the gate on a preceding "discard a card" instruction. Both connectors
    // print it: "When you discard a card this way, ..." (Talion's Messenger,
    // The Ancient One) is a CR 603.12 reflexive trigger, while "If you discard
    // a land card this way, ..." (Silvan Reveler, issue #8122) is a CR 608.2c
    // resolution-time condition (`ThisWayConnector::gate`). Both read the same
    // zone change: the discard's hand → graveyard move publishes
    // the card into `state.last_zone_changed_ids`, which `ZoneChangedThisWay` checks.
    if let Ok((after_clause, (filter, _negated, head))) =
        nom_cond::parse_you_discard_this_way_head(rest)
    {
        let body_lower = strip_reflexive_conditional_body_separator(after_clause);
        let offset = text.len() - body_lower.len();
        return (
            Some(AbilityCondition::ZoneChangedThisWay {
                filter,
                destination: None,
                arrival_controller: None,
            }),
            Some(head),
            text[offset..].to_string(),
        );
    }
    // CR 701.21a: "if/when you sacrifice one or more X this
    // way, [body]" — the condition following a preceding "sacrifice
    // [quantifier] X" instruction (Nyssa of Traken). Runs under both
    // prefixes for the same reason as the discard sibling above. The
    // sacrifice's battlefield → graveyard move publishes the permanents
    // into `state.last_zone_changed_ids`, which `ZoneChangedThisWay` checks.
    if let Ok((after_clause, (filter, _negated, head))) =
        nom_cond::parse_you_sacrifice_this_way_head(rest)
    {
        let body_lower = strip_reflexive_conditional_body_separator(after_clause);
        let offset = text.len() - body_lower.len();
        return (
            Some(AbilityCondition::ZoneChangedThisWay {
                filter,
                destination: None,
                arrival_controller: None,
            }),
            Some(head),
            text[offset..].to_string(),
        );
    }
    (None, None, text.to_string())
}

/// CR 603.12 + CR 603.4 + CR 608.2a: A reflexive connector can introduce a
/// separate triggered ability with an intervening-if condition: "When you do,
/// if <condition>, <body>." Keep the creation marker and the guard as a flat
/// root `And`, so the runtime checks the guard when the trigger would be created
/// and checks it again as that stack object resolves.
///
/// The general conditional parser is deliberately conservative. If it cannot
/// represent the guard, the deferred variant retains both the reflexive marker
/// and the original remainder. Downstream specialized strippers (for example
/// counter thresholds) still get their established chance to parse it; if they
/// decline too, the chain parser emits an `Unimplemented` effect before an
/// optional-clause fallback can discard the guard.
pub(super) enum ReflexiveConditionalStrip {
    Parsed {
        condition: Option<AbilityCondition>,
        affirmative_connector: Option<nom_condition::AffirmativeReflexiveConnector>,
        /// The recognizer family of the `When you do, if <guard>` guard folded
        /// into `condition`; `None` when no guard was stripped. Lets the chain
        /// parser apply the same route-specific binding guard it applies to a
        /// leading general conditional.
        guard_route: Option<LeadingConditionRoute>,
        /// The typed "? this way" head (verb, occurrence) when `condition`
        /// came from a zone-change head; the reflexive support check reads it.
        zone_change_head: Option<nom_condition::ThisWayHead>,
        remainder: String,
    },
    DeferredWhenYouDoGuard {
        condition: AbilityCondition,
        zone_change_head: Option<nom_condition::ThisWayHead>,
        remainder: String,
    },
}

pub(super) fn strip_if_you_do_conditional_with_context(
    text: &str,
    ctx: &mut ParseContext,
) -> ReflexiveConditionalStrip {
    let (condition, zone_change_head, affirmative_connector, remainder) =
        strip_if_you_do_conditional_with_head(text);
    let Some(condition) = condition else {
        return ReflexiveConditionalStrip::Parsed {
            condition: None,
            affirmative_connector,
            guard_route: None,
            zone_change_head,
            remainder,
        };
    };
    if !condition.has_when_you_do_marker() {
        return ReflexiveConditionalStrip::Parsed {
            condition: Some(condition),
            affirmative_connector,
            guard_route: None,
            zone_change_head,
            remainder,
        };
    }

    let (guard, body) = strip_routed_leading_general_conditional(&remainder, ctx);
    match guard {
        // CR 603.12 + CR 603.4: a zone-change guard ("When you do, if a card was
        // exiled this way, …") on a reflexive would share the root with the
        // zone-change trigger EVENT of a "When … this way" head, and the runtime
        // settles every such root member at creation as that event. The role is
        // not representable, so keep it distinguishable and let the chain
        // parser fail it closed with the other unparsed reflexive guards.
        Some((guard, _)) if guard.has_root_zone_changed_this_way() => {
            ReflexiveConditionalStrip::DeferredWhenYouDoGuard {
                condition,
                zone_change_head,
                remainder,
            }
        }
        Some((guard, route)) => ReflexiveConditionalStrip::Parsed {
            condition: Some(condition.with_when_you_do_guard(guard)),
            affirmative_connector,
            guard_route: Some(route),
            zone_change_head,
            remainder: body,
        },
        // A syntactically present leading guard must never be treated like an
        // absent one. Keep it distinguishable until every specialized guard
        // parser has declined, rather than letting `clause_shell` strip its
        // optional body and turn the reflexive trigger unconditional.
        None if split_leading_conditional(&remainder).is_some() => {
            ReflexiveConditionalStrip::DeferredWhenYouDoGuard {
                condition,
                zone_change_head,
                remainder,
            }
        }
        None => ReflexiveConditionalStrip::Parsed {
            condition: Some(condition),
            affirmative_connector,
            guard_route: None,
            zone_change_head,
            remainder,
        },
    }
}

/// CR 608.2c + CR 118.12a: whether a reflexive-strip condition is a BARE
/// outcome gate — exactly the affirmative `effect_performed` ("If they do",
/// "If that player does") or its negation ("If they don't", "If that player
/// doesn't"). Composed from the two existing `AbilityCondition` predicates;
/// nothing is re-matched.
///
/// The unless-payer seeding rung admits only this pair: a `WhenYouDo` marker,
/// a deferred guard, a zone-change head, a reveal gate, or an `And`-wrapped
/// composition is a different conditional family whose body anaphor (if any)
/// resolves through its own scope.
pub(super) fn is_bare_reflexive_outcome_gate(condition: &AbilityCondition) -> bool {
    condition.is_optional_effect_performed() || condition.is_not_optional_effect_performed()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum UnlessSuffixStrip {
    Absent,
    Parsed(AbilityCondition),
    Unrecognized { rider: String },
}

pub(super) fn strip_unless_entered_suffix(
    text: &str,
    ctx: &mut ParseContext,
) -> (UnlessSuffixStrip, String) {
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);
    for pattern in &[
        "unless ~ entered this turn",
        "unless this creature entered this turn",
    ] {
        if let Some((before, _)) = tp.split_around(pattern) {
            return (
                UnlessSuffixStrip::Parsed(AbilityCondition::Not {
                    condition: Box::new(AbilityCondition::SourceEnteredThisTurn),
                }),
                before.original.trim_end_matches('.').trim().to_string(),
            );
        }
    }
    if let Some((effect_part, condition_part)) = lower.rsplit_once(" unless ") {
        let condition_text = condition_part.trim_end_matches('.');
        if let Some(cond) = try_nom_condition_as_unless(condition_text, ctx) {
            let effect_text = text[..effect_part.len()].trim().to_string();
            return (UnlessSuffixStrip::Parsed(cond), effect_text);
        }
        return (
            UnlessSuffixStrip::Unrecognized {
                rider: condition_text.to_string(),
            },
            text.to_string(),
        );
    }
    (UnlessSuffixStrip::Absent, text.to_string())
}

/// CR 607.2a + CR 608.2c: "unless it has the same name as another card exiled
/// this way" on an optional put-to-hand rider (Tainted Pact).
pub(super) fn strip_unless_shares_name_with_other_exiled_this_way(
    text: &str,
) -> Option<(String, AbilityCondition)> {
    const SUFFIX: &str = " unless it has the same name as another card exiled this way";
    let lower = text.to_lowercase();
    let (_, before) = all_consuming(terminated(
        take_until::<_, _, OracleError<'_>>(SUFFIX),
        tag::<_, _, OracleError<'_>>(SUFFIX),
    ))
    .parse(lower.as_str())
    .ok()?;
    let trimmed = text[..before.len()].trim_end().to_string();
    Some((
        trimmed,
        AbilityCondition::Not {
            condition: Box::new(AbilityCondition::TargetSharesNameWithOtherExiledThisWay {
                target: TargetFilter::ParentTarget,
            }),
        },
    ))
}

fn try_nom_condition_as_unless(
    condition_text: &str,
    ctx: &mut ParseContext,
) -> Option<AbilityCondition> {
    use crate::parser::oracle_nom::condition::parse_inner_condition;

    let (rest, inner) = parse_inner_condition(condition_text).ok()?;
    if !rest.trim().is_empty() {
        return None;
    }
    let negated = StaticCondition::Not {
        condition: Box::new(inner),
    };
    static_condition_to_ability_condition(&negated, ctx)
}

/// CR 601.2a: cast origin is latched for this resolving spell when it is cast.
/// CR 707.10: an uncast spell copy has no cast-origin fact to satisfy the positive gate.
/// CR 109.5 + CR 400.3: "your" private zone belongs to the current spell controller.
fn parse_negated_spell_cast_origin_condition(input: &str) -> OracleResult<'_, AbilityCondition> {
    let (input, _) = (
        tag("this spell "),
        nom_condition::parse_wasnt,
        tag(" cast from "),
    )
        .parse(input)?;
    let (input, owner) = alt((
        value(Some(ControllerRef::You), tag("your ")),
        value(None, opt(tag("a "))),
    ))
    .parse(input)?;
    let (input, zone) = parse_zone_word(input)?;
    let (input, _) = peek_zone_boundary(input)?;
    if owner.is_some() && !matches!(zone, Zone::Hand | Zone::Library | Zone::Graveyard) {
        return Err(oracle_err(input));
    }

    let cast = AbilityCondition::WasCast { zone: Some(zone) };
    let positive = match owner {
        Some(controller) => AbilityCondition::And {
            conditions: vec![
                cast,
                AbilityCondition::SourceMatchesFilter {
                    filter: TargetFilter::Typed(
                        TypedFilter::default().properties(vec![FilterProp::Owned { controller }]),
                    ),
                },
            ],
        },
        None => cast,
    };
    Ok((
        input,
        AbilityCondition::Not {
            condition: Box::new(positive),
        },
    ))
}

/// CR 601.2a + CR 707.10 (resolved in BB-FU4): "was cast from anywhere other
/// than X" is a positive-cast presupposition — it asserts (∃cast ∧ origin≠X),
/// NOT merely origin≠X. The single shared constructor for that And-wrap
/// encoding, called by both producers (`strip_cast_from_zone_conditional`'s
/// passive arm and `parse_cast_origin_instead_condition_fragment`) so the two
/// cannot drift apart. A spell COPY (`cast_from_zone == None` — a copy isn't
/// cast) short-circuits the `WasCast{None}` conjunct to false instead of
/// over-firing via `Not(false)=true`.
pub(super) fn and_wrapped_cast_origin(zone: Zone) -> AbilityCondition {
    AbilityCondition::And {
        conditions: vec![
            AbilityCondition::WasCast { zone: None },
            AbilityCondition::Not {
                condition: Box::new(AbilityCondition::WasCast { zone: Some(zone) }),
            },
        ],
    }
}

/// The single cast-origin zone alternation — `your hand` / `your graveyard` /
/// `exile` — shared by the zone-literal `strip_cast_from_zone_conditional` arms (didn't-cast, cast-it-from, this-spell-was-cast-from) and
/// `parse_cast_origin_instead_condition_fragment`. `parse_zone_word`'s word
/// set lacks `your hand`/`your graveyard` and `parse_enters_origin_zone`'s
/// bundled `from `-prefix does not fit the `cast it from` / `was cast from
/// [anywhere other than]` lead-ins, so this bespoke alternation stands per
/// that docstring's rule.
fn cast_origin_zone(input: &str) -> OracleResult<'_, Zone> {
    alt((
        value(Zone::Hand, tag("your hand")),
        value(Zone::Graveyard, tag("your graveyard")),
        value(Zone::Exile, tag("exile")),
    ))
    .parse(input)
}

pub(super) fn strip_cast_from_zone_conditional(text: &str) -> (Option<AbilityCondition>, String) {
    let lower = text.to_lowercase();
    if let Some((condition, rest)) = nom_on_lower(text, &lower, |input| {
        terminated(
            preceded(
                (opt(tag("then ")), tag("if ")),
                parse_negated_spell_cast_origin_condition,
            ),
            peek(alt((tag(", "), eof))),
        )
        .parse(input)
    }) {
        return (
            Some(condition),
            remainder_after_optional_comma(rest).to_string(),
        );
    }
    // CR 603.4 + CR 601.2: Negated effect-level form — "if you didn't cast it
    // from your hand/graveyard/exile" → ¬(cast ∧ origin=X). This is the OPPOSITE
    // presupposition from the "anywhere other than X" arm below: a copy or a
    // reanimated object (`cast_from_zone == None`) correctly evaluates TRUE here,
    // so this arm stays a BARE `Not` with NO `∃cast` conjunct (do NOT add the
    // BB-FU4 And-wrap). The canonical "didn't cast it" cards (Phage the
    // Untouchable, Epochrasite) actually reach the engine via
    // `TriggerCondition::WasCast` (trigger intervening-if) and
    // `ReplacementCondition` (enters-with) respectively — not this effect-level
    // `AbilityCondition` arm, which remains for any genuine effect-level rider of
    // this shape. MUST precede the positive form to avoid partial prefix matching.
    if let Some((zone, rest)) = nom_on_lower(text, &lower, |input| {
        // Decompose into prefix + pronoun + zone: the prefix accepts both the
        // ASCII (`didn't`) and curly (`didn’t`, U+2019) apostrophe used by
        // Scryfall printings; the pronoun covers neuter and gendered legendary
        // subjects; the zone is the shared owner-specific/exile alternation.
        let (input, _) = (
            alt((tag("if you didn't cast "), tag("if you didn’t cast "))),
            nom_primitives::parse_object_recipient_pronoun,
            tag(" from "),
        )
            .parse(input)?;
        cast_origin_zone(input)
    }) {
        let rest = remainder_after_optional_comma(rest);
        return (
            Some(AbilityCondition::Not {
                condition: Box::new(AbilityCondition::WasCast { zone: Some(zone) }),
            }),
            rest.to_string(),
        );
    }
    // CR 603.4 + CR 601.2: Positive form — "if you cast it/him/her/them from your hand/exile/graveyard".
    if let Some((zone, rest)) = nom_on_lower(text, &lower, |input| {
        let (input, _) = (
            tag("if you cast "),
            nom_primitives::parse_object_recipient_pronoun,
            tag(" from "),
        )
            .parse(input)?;
        cast_origin_zone(input)
    }) {
        let rest = remainder_after_optional_comma(rest);
        return (
            Some(AbilityCondition::WasCast { zone: Some(zone) }),
            rest.to_string(),
        );
    }
    // CR 603.4 + CR 601.2a + CR 400.7: Passive-voice resolve-time cast-origin
    // rider — "[then ]if this spell was cast from [anywhere other than] {your
    // hand|your graveyard|exile}" (Antiquities on the Loose, Otterball Antics
    // flashback tokens). Subject is the RESOLVING SPELL (SELF_REF_PARSE_ONLY, not
    // ~-normalized). The leading "if " is retained in the text reaching this
    // stripper (existing arms embed it, :1029/:1051), so it is consumed here.
    // opt("then ") guards the SequentialSibling splitter leaving "Then" behind.
    // The negated "anywhere other than <zone>" branch MUST precede the bare
    // <zone> branch (prefix nesting).
    if let Some((condition, rest)) = nom_on_lower(text, &lower, |input| {
        let (input, _) = opt(tag("then ")).parse(input)?;
        let (input, _) = tag("if this spell was cast from ").parse(input)?;
        alt((
            // CR 601.2a + CR 707.10 (resolved in BB-FU4): "was cast from anywhere
            // other than X" is a positive-cast presupposition — it asserts
            // (∃cast ∧ origin≠X), NOT merely origin≠X. Encode both conjuncts as
            // `And[WasCast{None}, Not(WasCast{Some(X)})]` so a spell COPY (which has
            // `cast_from_zone == None` per CR 707.10 — a copy isn't cast — and per
            // CR 400.7 has no cast provenance) short-circuits the `WasCast{None}`
            // conjunct to false instead of over-firing via the old `Not(false)=true`.
            // The `∃cast` conjunct is applied ONLY to this "anywhere other than"
            // producer; the "you didn't cast it from X" arm (:1049) is the opposite
            // presupposition and deliberately stays a bare `Not` (see its comment).
            map(
                preceded(tag("anywhere other than "), cast_origin_zone),
                and_wrapped_cast_origin,
            ),
            map(cast_origin_zone, |z| AbilityCondition::WasCast {
                zone: Some(z),
            }),
        ))
        .parse(input)
    }) {
        let rest = remainder_after_optional_comma(rest);
        return (Some(condition), rest.to_string());
    }
    (None, text.to_string())
}

/// Inverse of `nom_condition::type_filter_to_core_type`: map a `CoreType` to the `TypeFilter`
/// the engine uses to gate a present-target filter. Total over the card-type
/// `CoreType` set; mirrors the explicit arms of the shared conversion.
pub(super) fn core_type_to_type_filter(core: CoreType) -> TypeFilter {
    match core {
        CoreType::Creature => TypeFilter::Creature,
        CoreType::Land => TypeFilter::Land,
        CoreType::Artifact => TypeFilter::Artifact,
        CoreType::Enchantment => TypeFilter::Enchantment,
        CoreType::Instant => TypeFilter::Instant,
        CoreType::Sorcery => TypeFilter::Sorcery,
        CoreType::Planeswalker => TypeFilter::Planeswalker,
        CoreType::Battle => TypeFilter::Battle,
        // CR 308.1: Kindred maps to its dedicated type filter.
        CoreType::Kindred => TypeFilter::Kindred,
        // CR 110.1: any remaining card type maps to a Subtype-free typed filter
        // by its name; `Tribal`/`Plane`/etc. fall here and are gated by name.
        other => TypeFilter::Subtype(format!("{other:?}")),
    }
}

/// CR 608.2c + CR 109.2: Convert a *reveal-context* card-type condition into a
/// *present-target* card-type condition.
///
/// `strip_card_type_conditional` emits `RevealedHasCardType{Creature}` for the
/// anaphoric head "if it's a creature, it ..." because most users of that helper
/// gate on a card revealed/zone-changed by an earlier instruction (a reveal
/// context). But the damage-spell class (Disintegrate / Carbonize: "deals N
/// damage to any target. If it's a creature, it can't be regenerated this turn,
/// and if it would die this turn, exile it instead.") has NO revealed subject —
/// the "it" is the spell's chosen damage *target* on the battlefield. Under
/// CR 109.2 an unqualified card-type description (no "card"/"spell"/zone) refers
/// to a permanent of that type, i.e. the targeted object. Carrying the raw
/// `RevealedHasCardType{Creature}` would evaluate ALWAYS-FALSE here (no revealed
/// id → `evaluate_condition` returns false), silently dropping the riders even
/// for a creature target. `TargetMatchesFilter{Typed(creature), use_lki:true}`
/// instead evaluates against the ability's first object target (the damage
/// target): true for a creature, false for a planeswalker/player.
///
/// CR 608.2c (later text — "if it's a creature, it ..." — modifies the earlier
/// "deals N damage to any target") + CR 109.2 (the object/anaphor "it" is a
/// permanent of the named type). This is the same conversion the "permanent" arm
/// of `strip_card_type_conditional` (~786) and `parse_if_it_isnt_a_*` (~3109)
/// already perform for non-`CoreType` gates; here we extend it to the `CoreType`
/// gate that a damage anaphor produces.
///
/// Returns `None` for any condition that is not a single-`CoreType`
/// `RevealedHasCardType` with no additional/subtype filter (so non-type gates
/// fall through unchanged at the call site).
pub(super) fn card_type_condition_as_target_match(
    cond: &AbilityCondition,
) -> Option<AbilityCondition> {
    let AbilityCondition::RevealedHasCardType {
        card_types,
        additional_filter: None,
        subtype_filter: None,
    } = cond
    else {
        return None;
    };
    let [core] = card_types.as_slice() else {
        return None;
    };
    Some(referent_condition(
        // CR 400.7: the damage target may already be dying/changing zones when the
        // riders evaluate; use last-known information so a creature that is being
        // destroyed this way still matches.
        TargetFilter::Typed(TypedFilter::new(core_type_to_type_filter(*core))),
        ReferentTense::Past,
        ObjectScope::Target,
        None,
    ))
}

/// CR 614.1c + CR 614.12: an anaphoric "if it's a <type>" gate on an "enters with …
/// counters" rider names the characteristics of the permanent an earlier instruction
/// moved onto the battlefield, as it would exist there — the gate the "if a <type>
/// enters this way" voice already expresses. Several types ("if it's an artifact or
/// creature") → an any-of gate (CR 614.1c + CR 614.12), matching the condition's
/// any-of reading. `None` for any other condition (no type, an additional or subtype
/// filter, a negation), which stays a later gate.
pub(super) fn card_type_condition_as_entry_this_way(
    cond: &AbilityCondition,
) -> Option<AbilityCondition> {
    let AbilityCondition::RevealedHasCardType {
        card_types,
        additional_filter: None,
        subtype_filter: None,
    } = cond
    else {
        return None;
    };
    Some(entered_this_way_gate(TargetFilter::Typed(
        TypedFilter::new(card_types_type_filter(card_types)?),
    )))
}

/// CR 608.2c + CR 400.7e: "exile it if it's an instant or sorcery card", where "it" is the
/// trigger's subject, describes the object that instruction acts on, not a revealed card.
pub(super) fn card_type_condition_as_trigger_subject_match(
    cond: &AbilityCondition,
) -> Option<AbilityCondition> {
    let AbilityCondition::RevealedHasCardType {
        card_types,
        additional_filter: None,
        subtype_filter: None,
    } = cond
    else {
        return None;
    };
    Some(referent_condition(
        TargetFilter::Typed(TypedFilter::new(card_types_type_filter(card_types)?)),
        ReferentTense::Present,
        ObjectScope::Target,
        None,
    ))
}

fn card_types_type_filter(card_types: &[CoreType]) -> Option<TypeFilter> {
    match card_types {
        [] => None,
        [core] => Some(core_type_to_type_filter(*core)),
        types => Some(TypeFilter::AnyOf(
            types
                .iter()
                .copied()
                .map(core_type_to_type_filter)
                .collect(),
        )),
    }
}

/// CR 400.7j + CR 608.2c: the gate over the permanents an earlier instruction of
/// this resolution put onto the battlefield.
fn entered_this_way_gate(filter: TargetFilter) -> AbilityCondition {
    AbilityCondition::ZoneChangedThisWay {
        filter,
        destination: Some(Zone::Battlefield),
        arrival_controller: None,
    }
}

/// CR 205.2a + CR 205.3a: whether a gate's filter names a card type or subtype, on
/// every leg of a disjunction.
fn names_a_kind(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(typed) => !typed.type_filters.is_empty(),
        TargetFilter::Or { filters } => !filters.is_empty() && filters.iter().all(names_a_kind),
        _ => false,
    }
}

/// CR 400.7j + CR 608.2c + CR 608.2d: with no announced object, "it" is the
/// permanent the previous instruction put onto the battlefield. A negation moves
/// inside the filter, so "it isn't a Wolf" stays false when nothing entered.
/// `None` for any other condition, including a gate on another quality of the card
/// (Turntimber Symbiosis: "If that card has mana value 3 or less").
pub(super) fn referent_gate_as_entry_this_way(cond: &AbilityCondition) -> Option<AbilityCondition> {
    match cond {
        AbilityCondition::TargetMatchesFilter {
            filter,
            use_lki: false,
            subject_slot: None,
            subject: ObjectScope::Target,
        } if names_a_kind(filter) => Some(entered_this_way_gate(filter.clone())),
        AbilityCondition::Not { condition } => match condition.as_ref() {
            AbilityCondition::TargetMatchesFilter {
                filter,
                use_lki: false,
                subject_slot: None,
                subject: ObjectScope::Target,
            } if names_a_kind(filter) => Some(entered_this_way_gate(TargetFilter::Not {
                filter: Box::new(filter.clone()),
            })),
            _ => None,
        },
        _ => None,
    }
}

/// CR 614.1c + CR 614.12: parse the distributive two-rider form whose second
/// type gate was extracted from the clause by `strip_routed_suffix_conditional`.
/// The returned filters are typed filters, not counter-type or Oracle-text
/// literals, so the same shape covers any pair of card types and counter kinds.
pub(super) fn parse_compound_anaphoric_entry_counter_body(
    cond: &AbilityCondition,
    body: &str,
) -> Option<(
    TargetFilter,
    CounterType,
    QuantityExpr,
    TargetFilter,
    CounterType,
    QuantityExpr,
)> {
    let second_filter = match cond {
        AbilityCondition::ZoneChangedThisWay {
            filter,
            destination: Some(Zone::Battlefield),
            ..
        } => filter.clone(),
        _ => card_type_condition_as_entry_this_way(cond).and_then(|condition| {
            let AbilityCondition::ZoneChangedThisWay { filter, .. } = condition else {
                return None;
            };
            Some(filter)
        })?,
    };
    let lower = body.trim().to_lowercase();
    nom_parse_lower(&lower, |input| {
        all_consuming(|input| {
            let (input, _) =
                tag::<_, _, OracleError<'_>>("each of them enters with ").parse(input)?;
            let (input, first_count) = alt((
                value(
                    QuantityExpr::Fixed { value: 1 },
                    tag::<_, _, OracleError<'_>>("an additional "),
                ),
                map_res(
                    terminated(nom_primitives::parse_number, tag(" additional ")),
                    |count| i32::try_from(count).map(|value| QuantityExpr::Fixed { value }),
                ),
            ))
            .parse(input)?;
            let (input, first_counter_type) = nom_primitives::parse_counter_type_typed(input)?;
            let (input, _) = alt((
                tag::<_, _, OracleError<'_>>(" counter on it"),
                tag(" counters on it"),
            ))
            .parse(input)?;
            let (input, _) = tag::<_, _, OracleError<'_>>(" if it's a ").parse(input)?;
            let (input, first_types) = nom_quantity::parse_type_filter_list(input)?;
            let first_type = match first_types.as_slice() {
                [type_filter] => type_filter.clone(),
                many => TypeFilter::AnyOf(many.to_vec()),
            };
            let (input, _) = tag::<_, _, OracleError<'_>>(" and ").parse(input)?;
            let (input, second_count) = alt((
                value(
                    QuantityExpr::Fixed { value: 1 },
                    tag::<_, _, OracleError<'_>>("an additional "),
                ),
                map_res(
                    terminated(nom_primitives::parse_number, tag(" additional ")),
                    |count| i32::try_from(count).map(|value| QuantityExpr::Fixed { value }),
                ),
            ))
            .parse(input)?;
            let (input, second_counter_type) = nom_primitives::parse_counter_type_typed(input)?;
            let (input, _) = alt((
                tag::<_, _, OracleError<'_>>(" counter on it"),
                tag(" counters on it"),
            ))
            .parse(input)?;
            let (input, _) = opt(tag::<_, _, OracleError<'_>>(".")).parse(input)?;
            Ok((
                input,
                (
                    TargetFilter::Typed(TypedFilter::new(first_type)),
                    first_counter_type,
                    first_count,
                    second_filter.clone(),
                    second_counter_type,
                    second_count,
                ),
            ))
        })
        .parse(input)
    })
}

/// CR 614.1c + CR 614.12: the typed entry gate for an anaphoric entry-counter rider —
/// `Some` exactly when `body` is a singular or supported two-rider distributive
/// entry-counter clause (all-consuming, optional final ".") and `cond` converts
/// through `card_type_condition_as_entry_this_way`. Longer compound riders remain
/// visible as unsupported rather than being partially consumed.
pub(super) fn anaphoric_entry_counter_gate(
    cond: &AbilityCondition,
    body: &str,
) -> Option<AbilityCondition> {
    if let Some((_, _, _, second_filter, _, _)) =
        parse_compound_anaphoric_entry_counter_body(cond, body)
    {
        return Some(entered_this_way_gate(second_filter));
    }
    nom_parse_lower(&body.trim().to_lowercase(), |i| {
        all_consuming(terminated(
            super::parse_single_moved_object_enters_with_counters,
            opt(tag(".")),
        ))
        .parse(i)
    })?;
    card_type_condition_as_entry_this_way(cond)
}

/// CR 701.20a: `"If a[n] <types> card [<property>] is revealed this way, …"` —
/// gates a sub_ability on the card the preceding look/reveal step produced.
/// CR 701.20a ("To reveal a card, show that card to all players…") is the
/// AUTHORIZING rule for the `"this way"` anaphor this head parses.
///
/// Supporting rules, at their own authority levels — deliberately NOT joined to
/// the line above:
/// * CR 608.2c (LAYERING) orders the instructions the anaphor points back at.
/// * CR 202.3 (DEFINITION) defines the mana value the property slot most often
///   bounds.
/// * CR 701.20e (EXPLANATION ONLY, never this head's authority) — "Looking at a
///   card follows the same rules as revealing a card, except that the card is
///   shown only to the specified player." The ledger this condition reads at
///   runtime is currently written by the enclosing look as well as by the
///   reveal, which is the known residual disclosed as DW#5. This head does not,
///   and must not, try to fix it.
///
/// Delver of Secrets carries no property; Runo Stromkirk's "creature card with
/// mana value 6 or greater" carries `FilterProp::Cmc { GE, Fixed 6 }`. The
/// property slot delegates to the same suffix parser as the exiled-card head.
fn parse_if_revealed_card_type_conditional(text: &str) -> Option<(AbilityCondition, String)> {
    let (guard, body) = split_leading_conditional(text)?;
    let description = passive_reveal_description(&guard)?;
    Some((revealed_card_type_condition(&description)?, body))
}

pub(super) fn revealed_card_type_condition(description: &str) -> Option<AbilityCondition> {
    let lower = description.to_lowercase();
    let (rest, type_filters) = terminated(nom_quantity::parse_type_filter_list, tag(" card"))
        .parse(lower.as_str())
        .ok()?;
    let (rest, additional_filter) =
        parse_revealed_card_gate_suffix(rest, &mut ParseContext::default());
    if !rest.is_empty() {
        return None;
    }
    let card_types = type_filters
        .iter()
        .map(nom_condition::type_filter_to_core_type)
        .collect::<Option<Vec<_>>>()?;
    Some(AbilityCondition::RevealedHasCardType {
        card_types,
        additional_filter,
        subtype_filter: None,
    })
}

/// CR 608.2c + CR 701.20a: "you reveal <card description> this way" — a
/// predicate over the card the caller-proven preceding instruction revealed.
/// Not part of the context-free condition ladder: "this way" needs its producer.
///
/// `guard` is the leading condition fragment as [`split_leading_conditional`]
/// returns it ("If you reveal a card named Hammer of Nazahn this way"). The
/// description must parse completely as a card filter. The result tests the
/// gated node's own object target.
pub(super) fn parse_you_reveal_this_way_condition(guard: &str) -> Option<AbilityCondition> {
    let lower = guard.to_lowercase();
    let pair = TextPair::new(guard, &lower);
    let rest = parse_leading_conditional_prefix(&lower)?;
    let (desc, _) = (tag("you reveal "), nom_primitives::parse_article)
        .parse(rest)
        .ok()?;
    let tail = nom_primitives::scan_at_word_boundaries(desc, |i| {
        all_consuming(recognize((tag("this way"), opt(tag("."))))).parse(i)
    })?;
    revealed_description_condition(revealed_description(pair, desc, tail)?)
}

/// CR 608.2c + CR 701.20a: the instruction that produced the reveal determines
/// how to bind the passive description. Active guards always need an object.
pub(super) fn single_reveal_guard(
    text: &str,
    bind_passive: impl FnOnce(&str) -> Option<AbilityCondition>,
) -> Option<(AbilityCondition, String)> {
    let (guard, body) = split_leading_conditional(text)?;
    let gate = parse_you_reveal_this_way_condition(&guard)
        .or_else(|| bind_passive(&passive_reveal_description(&guard)?))?;
    Some((gate, body))
}

fn passive_reveal_description(guard: &str) -> Option<String> {
    let (polarity, description) = passive_reveal_guard(guard)?;
    matches!(polarity, ReferentPolarity::Affirmative).then_some(description)
}

pub(super) fn plural_reveal_guard(text: &str) -> Option<(TargetFilter, String)> {
    let (guard, body) = split_leading_conditional(text)?;
    let (ReferentPolarity::Negative, description) = passive_reveal_guard(&guard)? else {
        return None;
    };
    Some((revealed_description_filter(&description)?, body))
}

fn passive_reveal_guard(guard: &str) -> Option<(ReferentPolarity, String)> {
    use ReferentPolarity::{Affirmative, Negative};
    let lower = guard.to_lowercase();
    let rest = parse_leading_conditional_prefix(&lower)?;
    let (desc, polarity) = alt((
        value(Affirmative, nom_primitives::parse_article),
        value(Negative, tag("no ")),
    ))
    .parse(rest)
    .ok()?;
    let tail = nom_primitives::scan_at_word_boundaries(desc, |i| {
        let agreement = |input| match polarity {
            Affirmative => alt((tag("is "), tag("was "))).parse(input),
            Negative => recognize((tag("cards "), tag("were "))).parse(input),
        };
        all_consuming(recognize((
            agreement,
            tag("revealed this way"),
            opt(tag(".")),
        )))
        .parse(i)
    })?;
    Some((
        polarity,
        revealed_description(TextPair::new(guard, &lower), desc, tail)?.to_owned(),
    ))
}

pub(super) fn single_reveal_object_condition(description: &str) -> Option<AbilityCondition> {
    let condition = revealed_description_condition(description)?;
    // A bare name can describe a match anywhere in a hand or pile.
    let AbilityCondition::TargetMatchesFilter {
        filter: TargetFilter::Typed(typed),
        ..
    } = &condition
    else {
        return None;
    };
    if typed.type_filters.is_empty()
        || typed
            .properties
            .iter()
            .any(|p| matches!(p, FilterProp::Named { .. }))
    {
        return None;
    }
    Some(condition)
}

/// CR 701.20a: a single top reveal also records exactly this card in the
/// ledger. Keep its existing encoding for a bare core type (Galadriel,
/// Doors of Durin) only when the producer has proved that equivalence.
pub(super) fn adjacent_reveal_condition(description: &str) -> Option<AbilityCondition> {
    let condition = single_reveal_object_condition(description)?;
    let bare_type = match &condition {
        AbilityCondition::TargetMatchesFilter {
            filter: TargetFilter::Typed(typed),
            ..
        } if typed.controller.is_none() && typed.properties.is_empty() => {
            match typed.type_filters.as_slice() {
                [single] => nom_condition::type_filter_to_core_type(single),
                _ => None,
            }
        }
        _ => None,
    };
    if let Some(core) = bare_type {
        return Some(AbilityCondition::RevealedHasCardType {
            card_types: vec![core],
            additional_filter: None,
            subtype_filter: None,
        });
    }
    Some(condition)
}

fn revealed_description<'a>(
    pair: TextPair<'a>,
    desc_lower: &str,
    tail_lower: &str,
) -> Option<&'a str> {
    let from_desc = pair.original_remainder(desc_lower)?;
    let tail = pair.original_remainder(tail_lower)?;
    Some(from_desc.strip_suffix(tail)?.trim_end()) // allow-noncombinator: split at a TextPair-mapped boundary
}

fn revealed_description_condition(description: &str) -> Option<AbilityCondition> {
    let filter = revealed_description_filter(description)?;
    Some(referent_condition(
        filter,
        ReferentTense::Present,
        ObjectScope::Target,
        None,
    ))
}

/// CR 608.2c + CR 701.20a: test membership in the disclosed population while
/// preserving the following instruction's own target.
pub(super) fn named_reveal_condition(description: &str) -> Option<AbilityCondition> {
    let filter = revealed_description_filter(description)?;
    (crate::types::ability::is_card_with_chosen_name(&filter)
        || crate::types::ability::is_card_with_literal_name(&filter))
    .then(|| super::revealed_set_contains(filter, ReferentPolarity::Affirmative))
}

fn revealed_description_filter(description: &str) -> Option<TargetFilter> {
    let (filter, unconsumed) = parse_type_phrase_folding(description);
    if !unconsumed.trim().is_empty() {
        return None;
    }
    match &filter {
        TargetFilter::Typed(typed) => {
            if *typed == TypedFilter::default() {
                return None;
            }
        }
        TargetFilter::Not { .. }
        | TargetFilter::Or { .. }
        | TargetFilter::And { .. }
        | TargetFilter::Named { .. }
        | TargetFilter::HasChosenName => {}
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
        | TargetFilter::ChosenDamageSource { .. }
        | TargetFilter::Owner
        | TargetFilter::AllPlayers => return None,
    }
    Some(filter)
}

/// CR 701.20a + CR 608.2c: `"If all cards revealed this way are <types> cards,
/// …"` — gates a sub_ability on EVERY card the preceding reveal produced having
/// the type (Game Preserve). The revealed set is the chain's tracked set, so
/// the gate is "the members matching the type number all of the members"; an
/// empty reveal satisfies it vacuously and moves nothing.
fn parse_if_all_revealed_cards_type_conditional(text: &str) -> Option<(AbilityCondition, String)> {
    let lower = text.to_lowercase();
    let (type_filters, remainder) = nom_on_lower(text, &lower, |input| {
        let (rest, _) = (
            tag::<_, _, OracleError<'_>>("if all cards revealed this way are "),
            opt(alt((tag("an "), tag("a ")))),
        )
            .parse(input)?;
        let (rest, type_filters) = nom_quantity::parse_type_filter_list(rest)?;
        let (rest, _) = alt((tag::<_, _, OracleError<'_>>(" cards"), tag(" card"))).parse(rest)?;
        Ok((rest, type_filters))
    })?;
    let type_filter = match type_filters.as_slice() {
        [] => return None,
        [single] => single.clone(),
        many => TypeFilter::AnyOf(many.to_vec()),
    };
    Some((
        AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::FilteredTrackedSetSize {
                    filter: Box::new(TargetFilter::Typed(TypedFilter::new(type_filter))),
                    caused_by: None,
                    destination: None,
                },
            },
            comparator: Comparator::EQ,
            rhs: QuantityExpr::Ref {
                qty: QuantityRef::TrackedSetSize,
            },
        },
        remainder_after_optional_comma(remainder).to_string(),
    ))
}

/// CR 608.2c + CR 406.6: "If the exiled card is a [type] card, ..." — gates a
/// sub_ability / repeat-process loop on the type of the card just moved by the
/// preceding step. `RevealedHasCardType` falls back to `last_zone_changed_ids`
/// when no reveal occurred, so the demonstrative "the exiled card" resolves to
/// the card the preceding `ChangeZone` step moved this resolution (Sin, Spira's
/// Punishment exiles a graveyard card, then this gates the repeat on its type).
fn parse_if_exiled_card_type_conditional(text: &str) -> Option<(AbilityCondition, String)> {
    let lower = text.to_lowercase();
    let (type_filters, remainder) = nom_on_lower(text, &lower, |input| {
        let (rest, _) = tag::<_, _, OracleError<'_>>("if the exiled card is a ").parse(input)?;
        let (rest, type_filters) = nom_quantity::parse_type_filter_list(rest)?;
        let (rest, _) = tag::<_, _, OracleError<'_>>(" card").parse(rest)?;
        Ok((rest, type_filters))
    })?;
    let core_types: Vec<CoreType> = type_filters
        .iter()
        .filter_map(nom_condition::type_filter_to_core_type)
        .collect();
    if core_types.is_empty() {
        return None;
    }
    let mut ctx = ParseContext::default();
    let (remainder, additional_filter) = parse_revealed_card_gate_suffix(remainder, &mut ctx);
    Some((
        AbilityCondition::RevealedHasCardType {
            card_types: core_types,
            additional_filter,
            subtype_filter: None,
        },
        remainder_after_optional_comma(remainder).to_string(),
    ))
}

/// CR 202.3 + CR 205.3m: Optional property suffix after a revealed-card type
/// gate (`" with mana value N or less"`, `" of the chosen type"`). Shared by
/// the exiled-card demonstrative gate (CR 406.6), the `"it's a/an … card"`
/// look-head gate body (CR 701.20e), and the `"…is revealed this way"` reveal
/// head (CR 701.20a).
///
/// Leave an unmatched suffix intact. The passive grammar already isolated the
/// description, so its caller rejects any text left after the property.
fn parse_revealed_card_gate_suffix<'a>(
    after_type: &'a str,
    ctx: &mut ParseContext,
) -> (&'a str, Option<FilterProp>) {
    if let Ok((rest_after_chosen, _)) =
        tag::<_, _, OracleError<'_>>(" of the chosen type").parse(after_type)
    {
        return (rest_after_chosen, Some(FilterProp::CHOSEN_CREATURE_TYPE));
    }
    if let Some((prop, consumed)) =
        crate::parser::oracle_target::parse_mana_value_suffix(after_type.trim_start(), ctx)
    {
        let leading_ws = after_type.len() - after_type.trim_start().len();
        return (&after_type[leading_ws + consumed..], Some(prop));
    }
    // CR 208.1 + CR 608.2c: a power/toughness bound on the revealed or
    // just-moved card — "creature card with power less than or equal to
    // Grenzo's power" (Grenzo, Dungeon Warden) — carried as the same
    // `PtComparison` property the filter grammar already produces, so the
    // threshold can be a dynamic characteristic of the ability's source. Only
    // the printed "with …" suffix form is claimed here.
    let trimmed = after_type.trim_start();
    if tag::<_, _, OracleError<'_>>("with ").parse(trimmed).is_ok() {
        if let Ok((rest, prop)) = crate::parser::oracle_nom::filter::parse_pt_comparison(trimmed) {
            if matches!(
                prop,
                FilterProp::PtComparison { .. } | FilterProp::AnyOf { .. }
            ) {
                return (rest, Some(prop));
            }
        }
    }
    // CR 205.3m + CR 608.2c: postnominal shared-quality relative clause on a
    // revealed/exiled card gate — "creature card that shares a creature type
    // with a creature you control" (Descendants' Path). Delegates to the shared
    // `parse_shared_quality_clause` building block, fronted by the determiner
    // `tag("that ")`. Leave the suffix intact if the reference is missing or
    // unparseable. Otherwise evaluate_shares_quality would treat the missing
    // reference as an unconditional match. The passive reveal caller rejects
    // any unconsumed part of the description.
    if let Ok((
        rest,
        prop @ FilterProp::SharesQuality {
            reference: Some(_), ..
        },
    )) = crate::parser::oracle_target::parse_shared_quality_clause(after_type.trim_start(), ctx)
    {
        return (rest, Some(prop));
    }
    (after_type, None)
}

/// CR 608.2c: Shared body for `"[non]<type> card[...suffix]"` gates after the
/// `"it's a/an "` or `"if it's a/an "` prefix. Returns the condition and the
/// unconsumed remainder (effect body for leading-if forms).
fn parse_its_a_card_type_gate_body<'a>(
    rest: &'a str,
    negated: bool,
    ctx: &mut ParseContext,
) -> Option<(AbilityCondition, &'a str)> {
    // CR 608.2c: "card of the chosen type" (Gathering Stone) — the chosen
    // creature type can match any card whose type line includes it.
    if let Ok((after_chosen, _)) =
        tag::<_, _, OracleError<'_>>("card of the chosen type").parse(rest)
    {
        return Some((
            maybe_negate(
                AbilityCondition::RevealedHasCardType {
                    card_types: vec![],
                    additional_filter: Some(FilterProp::CHOSEN_CREATURE_TYPE),
                    subtype_filter: None,
                },
                negated,
            ),
            after_chosen,
        ));
    }
    // CR 205.3m: Multi-subtype creature gates ("Kraken, Leviathan, Octopus,
    // or Serpent creature card") must not collapse to bare CoreType::Creature.
    if let Some((subtype_filter, after_type)) = parse_creature_subtype_card_tail(rest) {
        return Some((
            maybe_negate(
                AbilityCondition::RevealedHasCardType {
                    card_types: vec![CoreType::Creature],
                    additional_filter: None,
                    subtype_filter: Some(Box::new(subtype_filter)),
                },
                negated,
            ),
            after_type,
        ));
    }
    let (after_type, type_str) = alt((
        terminated(take_until(" card"), tag::<_, _, OracleError<'_>>(" card")),
        terminated(take_until(", "), peek(tag(", "))),
    ))
    .parse(rest)
    .ok()?;
    // CR 205.2a + CR 205.2b: A printed card-type DISJUNCTION ("instant or
    // sorcery card", Hidetsugu and Kairi / Oriq Loremage / The Biblioplex) names
    // every type that satisfies the gate, and `RevealedHasCardType` matches its
    // `card_types` with `any` — so the whole disjunction must be carried, not
    // just one leg. The last-word fallback below cannot express this: it reduces
    // "instant or sorcery" to "sorcery" and silently drops the instant leg,
    // making the gate false for revealed instants.
    //
    // Full consumption is required so this arm claims only genuine disjunctions.
    // A conjunctive type stack ("artifact creature card") leaves an unconsumed
    // remainder and falls through to the single-type path below, preserving its
    // existing reading.
    if let Ok((_, card_types)) =
        all_consuming(nom_primitives::parse_core_type_disjunction).parse(type_str)
    {
        if card_types.len() > 1 {
            let (after_type, additional_filter) = parse_revealed_card_gate_suffix(after_type, ctx);
            return Some((
                maybe_negate(
                    AbilityCondition::RevealedHasCardType {
                        card_types,
                        additional_filter,
                        subtype_filter: None,
                    },
                    negated,
                ),
                after_type,
            ));
        }
    }
    let type_word = type_str.rsplit(' ').next().unwrap_or(type_str);
    let capitalized = format!("{}{}", type_word[..1].to_uppercase(), &type_word[1..]);
    // CR 608.2c: "permanent" is not a CoreType (it spans CR 110.1's permanent card
    // types). Build the condition via the existing parse_type_phrase_folding building block —
    // "permanent card" → TargetFilter::Typed(TypeFilter::Permanent) — and gate on it
    // with TargetMatchesFilter (the same condition variant the sibling MV arms use).
    if type_word == "permanent" {
        let (mut filter, leftover) =
            crate::parser::oracle_target::parse_type_phrase_folding_with_ctx(
                "permanent card",
                &mut ctx.clone_player_antecedents(),
            );
        if !matches!(filter, TargetFilter::Any) && leftover.trim().is_empty() {
            let (after_type, chosen_type) = if let Ok((rest_after_chosen, _)) =
                tag::<_, _, OracleError<'_>>(" of the chosen type").parse(after_type)
            {
                (rest_after_chosen, true)
            } else {
                (after_type, false)
            };
            if chosen_type {
                let TargetFilter::Typed(typed) = &mut filter else {
                    return None;
                };
                typed.properties.push(FilterProp::CHOSEN_CREATURE_TYPE);
            }
            return Some((
                maybe_negate(
                    referent_condition(filter, ReferentTense::Present, ObjectScope::Target, None),
                    negated,
                ),
                after_type,
            ));
        }
    }
    let card_type = CoreType::from_str(&capitalized).ok()?;
    let (after_type, additional_filter) = parse_revealed_card_gate_suffix(after_type, ctx);
    Some((
        maybe_negate(
            AbilityCondition::RevealedHasCardType {
                card_types: vec![card_type],
                additional_filter,
                subtype_filter: None,
            },
            negated,
        ),
        after_type,
    ))
}

/// CR 608.2c + CR 301.5b + CR 701.3a: "If it's a[n] &lt;subtype&gt;, [you may] attach
/// it to ~" follow-up on a just-put permanent (The Invincible Iron Man: "put an
/// artifact card from your hand onto the battlefield. If it's an Equipment,
/// attach it to ~"). The bare-"it" anaphor (CR 608.2c) binds to the moved card,
/// and "~" (CR 201.5) is the ability's own source. Recognized as a UNIT so the
/// generic "it's a [subtype]" condition arm can't mis-key the type gate to the
/// ability's injected parent target (the source, not the moved card) or emit a
/// self-attach `ParentTarget`/`ParentTarget` (an Equipment can't equip itself,
/// CR 301.5c).
///
/// Emits the supported `ZoneChangedThisWay` + `Attach` forward_result idiom: the
/// condition gates on the moved card's type (read from `last_zone_changed_ids`,
/// independent of the target slot); the attach makes the moved card (`SelfRef`,
/// rebound to the forwarded object at resolution) the attachment and the source
/// (`ParentTarget`, the injected original source) the host. Only the
/// source-as-host recipient ("~") is in scope; typed hosts remain an honest gap.
/// Returns `(condition, attach_effect, attach_is_optional)`.
pub(super) fn try_parse_moved_card_subtype_attach_followup(
    text: &str,
) -> Option<(AbilityCondition, Effect, bool)> {
    let lower = text.to_lowercase();
    let trimmed = lower.trim();
    // Leading anaphoric gate: "if it's a "/"if it's an ".
    let (after_gate, _) = alt((
        tag::<_, _, OracleError<'_>>("if it's a "),
        tag("if it's an "),
    ))
    .parse(trimmed)
    .ok()?;
    // Split the subtype phrase from the "attach ..." body on the first comma.
    let (_, (subtype_phrase, body)) = nom_primitives::split_once_on(after_gate, ", ").ok()?;
    // Require a pure subtype gate (Equipment/Aura/Fortification, ...): the type
    // phrase must consume fully and reference at least one CR 205.3 subtype.
    let (filter, leftover) = parse_type_phrase_folding(subtype_phrase);
    if !leftover.trim().is_empty() {
        return None;
    }
    let TargetFilter::Typed(typed) = &filter else {
        return None;
    };
    if !typed
        .type_filters
        .iter()
        .any(type_filter_references_subtype)
    {
        return None;
    }
    // Body: "[you may ]attach it to ~[.]" — only the source host ("~") is in scope.
    let (after_may, is_optional) = opt(tag::<_, _, OracleError<'_>>("you may "))
        .parse(body)
        .map(|(rest, matched)| (rest, matched.is_some()))
        .unwrap_or((body, false));
    let (after_attach, _) = tag::<_, _, OracleError<'_>>("attach it to ")
        .parse(after_may)
        .ok()?;
    let (after_source, _) = tag::<_, _, OracleError<'_>>("~").parse(after_attach).ok()?;
    let (after_dot, _) = opt(tag::<_, _, OracleError<'_>>("."))
        .parse(after_source)
        .ok()?;
    if !after_dot.trim().is_empty() {
        return None;
    }
    let condition = AbilityCondition::ZoneChangedThisWay {
        filter,
        destination: None,
        arrival_controller: None,
    };
    let attach = Effect::Attach {
        attachment: TargetFilter::SelfRef,
        target: TargetFilter::ParentTarget,
        // The attachment is the source; the host is the returned permanent.
        selection: AttachSelection::AtResolution {
            count: AttachCardinality::One,
        },
    };
    Some((condition, attach, is_optional))
}

/// CR 705.2 + CR 608.2c: The head of an inline coin-flip outcome, "if you win
/// the flip, " / "if you lose the flip, ", on lowercase text.
///
/// This is the single grammar for that head. The chain splitter reads it to keep
/// an outcome's whole sentence in one chunk, the chunk-loop coin fold reads it
/// (through `try_parse_coin_flip_branch`) to build the outcome stub, and the
/// repeat-directive gate reads it (through `strip_coin_flip_conditional`), so
/// the three can never disagree about what opens an outcome.
pub(super) fn parse_coin_flip_branch_head(input: &str) -> OracleResult<'_, CoinFlipResult> {
    delimited(
        tag("if you "),
        alt((
            value(CoinFlipResult::Won, tag("win the flip")),
            value(CoinFlipResult::Lost, tag("lose the flip")),
        )),
        tag(", "),
    )
    .parse(input)
}

/// CR 705.2 + CR 608.2c: Strip a resolution-scoped "if you {win|lose} the flip,"
/// gate that precedes a "repeat this process" directive, mapping it to
/// `AbilityCondition::CoinFlipOutcome`. Scoped to the repeat-directive context
/// (called first inside `try_parse_repeat_process_directive`) so inline
/// Krark-style "if you win the flip, <effect>" branches — whose body is NOT
/// "repeat this process" — still fall through to the coin-flip fold. Returns the
/// original text unchanged when no flip gate is present.
pub(super) fn strip_coin_flip_conditional(text: &str) -> (Option<AbilityCondition>, String) {
    let lower = text.to_lowercase();
    match nom_on_lower(text, &lower, |input| {
        parse_coin_flip_branch_head(input)
            .map(|(rest, result)| (rest, AbilityCondition::CoinFlipOutcome { result }))
    }) {
        Some((condition, remainder)) => (Some(condition), remainder.to_string()),
        None => (None, text.to_string()),
    }
}

/// CR 608.2c + CR 701.17a: Strip "if [N] cards that share a [quality] were
/// milled this way," ahead of a "repeat this process" directive →
/// `QuantityCheck` over `ObjectCountBySharedQuality { LastZoneChanged, Max }`.
pub(super) fn strip_milled_shared_quality_conditional(
    text: &str,
) -> (Option<AbilityCondition>, String) {
    use crate::types::ability::AggregateFunction;

    let lower = text.to_lowercase();
    match nom_on_lower(text, &lower, |i| {
        let (i, _) = tag::<_, _, OracleError<'_>>("if ").parse(i)?;
        let (i, n) = alt((
            value(2i32, tag("two")),
            map(nom_primitives::parse_number, |n| n as i32),
        ))
        .parse(i)?;
        let (i, _) = tag(" cards that share a ").parse(i)?;
        let (i, quality) = crate::parser::oracle_target::parse_shared_quality(i)?;
        let (i, _) = tag(" were milled this way").parse(i)?;
        let (i, _) = opt(alt((tag(","), tag(", ")))).parse(i)?;
        Ok((i, (n, quality)))
    }) {
        Some(((n, quality), remainder)) => {
            let condition = AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCountBySharedQuality {
                        filter: TargetFilter::LastZoneChanged,
                        quality,
                        aggregate: AggregateFunction::Max,
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: n },
            };
            (Some(condition), remainder.trim_start().to_string())
        }
        None => (None, text.to_string()),
    }
}

pub(super) fn strip_card_type_conditional(text: &str) -> (Option<AbilityCondition>, String) {
    if let Some((condition, remainder)) = parse_if_revealed_card_type_conditional(text) {
        return (Some(condition), remainder);
    }
    strip_other_card_type_conditional(text)
}

/// The chain parser has already bound the passive reveal guard in context.
pub(super) fn strip_other_card_type_conditional(text: &str) -> (Option<AbilityCondition>, String) {
    if let Some((condition, remainder)) = parse_if_all_revealed_cards_type_conditional(text) {
        return (Some(condition), remainder);
    }
    if let Some((condition, remainder)) = parse_if_exiled_card_type_conditional(text) {
        return (Some(condition), remainder);
    }
    if let Some((condition_text, remainder)) = split_leading_conditional(text) {
        if let Some(condition) = parse_target_color_condition_text(&condition_text) {
            return (Some(condition), remainder);
        }
    }
    let lower = text.to_lowercase();
    let rest = alt((
        tag::<_, _, OracleError<'_>>("if it's a "),
        tag("if it's an "),
    ))
    .parse(lower.as_str())
    .ok()
    .map(|(rest, _)| rest);
    let Some(rest) = rest else {
        return (None, text.to_string());
    };
    let (rest, negated) = opt(tag::<_, _, OracleError<'_>>("non"))
        .parse(rest)
        .map(|(rest, matched)| (rest, matched.is_some()))
        .unwrap_or((rest, false));
    let mut ctx = ParseContext::default();
    let Some((condition, after_type)) = parse_its_a_card_type_gate_body(rest, negated, &mut ctx)
    else {
        return (None, text.to_string());
    };
    let remainder = remainder_after_optional_comma(after_type);
    let offset = text.len() - remainder.len();
    (Some(condition), text[offset..].to_string())
}

/// CR 608.2c + CR 205.3: "the revealed [<core type>] card was a[n] <subtype>"
/// — a past-tense subtype gate on the card a preceding reveal instruction
/// revealed (Goblin Charbelcher: "If the revealed land card was a Mountain, …").
/// The optional core-type word is the printed noun restating the reveal's own
/// until-filter; it is carried as `card_types` so the gate fails closed for a
/// revealed card of a different type. Lowers to the `RevealedHasCardType`
/// subtype axis that the "it's a <type> card" family already uses.
fn parse_revealed_card_was_subtype(input: &str) -> OracleResult<'_, AbilityCondition> {
    let (input, _) = tag::<_, _, OracleError<'_>>("the revealed ").parse(input)?;
    let (input, card_type) =
        opt(terminated(nom_primitives::parse_core_type, tag(" "))).parse(input)?;
    let (input, _) = tag("card was ").parse(input)?;
    let (input, _) = alt((tag("an "), tag("a "))).parse(input)?;
    let (subtype, consumed) = parse_subtype(input).ok_or_else(|| oracle_err(input))?;
    let (input, _) = eof(&input[consumed..])?;
    Ok((
        input,
        AbilityCondition::RevealedHasCardType {
            card_types: card_type.into_iter().collect(),
            additional_filter: None,
            subtype_filter: Some(Box::new(TargetFilter::Typed(
                TypedFilter::default().subtype(subtype),
            ))),
        },
    ))
}

fn parse_revealed_card_was_subtype_condition_text(text: &str) -> Option<AbilityCondition> {
    nom_parse_lower(
        text.trim().trim_end_matches('.'),
        parse_revealed_card_was_subtype,
    )
}

fn parse_its_a_type_condition(
    condition_text: &str,
    ctx: &mut ParseContext,
) -> Option<AbilityCondition> {
    let (rest, _) = alt((tag::<_, _, OracleError<'_>>("it's a "), tag("it's an ")))
        .parse(condition_text)
        .ok()?;
    let (rest, negated) = opt(tag::<_, _, OracleError<'_>>("non"))
        .parse(rest)
        .map(|(rest, matched)| (rest, matched.is_some()))
        .unwrap_or((rest, false));
    let (condition, remainder) = parse_its_a_card_type_gate_body(rest, negated, ctx)?;
    if remainder.trim().trim_end_matches('.').is_empty() {
        Some(condition)
    } else {
        None
    }
}

/// CR 614.1a + CR 608.2c: Parse a target-anaphoric color check used as the
/// gating condition of an "instead" override. Composes three orthogonal axes:
///
///   - subject: `it`, `that creature`, `that permanent`, `that card`
///   - tense: present (`is`/`'s`) vs. past (`was`, sets `use_lki`)
///   - polarity: positive (`is`/`was`) vs. negative (`isn't`/`wasn't`/`is not`/`was not`)
///
/// The past-tense flag is a hint for event-record and legacy lookup paths;
/// a pinned referent reads live or exit data by incarnation (CR 608.2h).
fn parse_target_color_condition(
    input: &str,
) -> super::super::oracle_nom::error::OracleResult<'_, AbilityCondition> {
    let (rest, _) = parse_target_anaphoric_subject(input)?;
    let (rest, (polarity, tense)) = parse_target_anaphoric_tense_polarity(rest)?;
    let (rest, _) = opt(tag("a ")).parse(rest)?;
    let (rest, first_color) = nom_primitives::parse_color(rest)?;
    // CR 105.2: Disjunctive color condition — "white or blue" etc.
    let (rest, second_color) =
        opt(preceded(tag(" or "), nom_primitives::parse_color)).parse(rest)?;
    // CR 105.2 + CR 205.2a: "a green creature" combines a color predicate
    // with the creature card type on the same anaphoric object. "a green card"
    // tests only the color: the referent is already a card.
    let (rest, noun) = opt(alt((
        value(
            Some(TypeFilter::Creature),
            tag::<_, _, OracleError<'_>>(" creature"),
        ),
        value(None, tag(" card")),
    )))
    .parse(rest)?;
    let type_filter = noun.flatten();
    let mut filters: Vec<_> = std::iter::once(first_color)
        .chain(second_color)
        .map(|color| {
            let mut typed = TypedFilter::default();
            typed.type_filters.extend(type_filter.clone());
            typed.properties.push(FilterProp::HasColor { color });
            TargetFilter::Typed(typed)
        })
        .collect();
    let filter = if filters.len() > 1 {
        TargetFilter::Or { filters }
    } else {
        filters.pop().unwrap()
    };
    Ok((
        rest,
        lower_referent_filter(filter, polarity, tense, ObjectScope::Target),
    ))
}

/// Demonstrative target-anaphoric subject — the `DemonstrativeRoute::TargetAlways`
/// nouns "that creature" / "that permanent" / "that card", drawn from the shared
/// `parse_demonstrative_noun` vocabulary and filtered by route so the accepted
/// set is byte-identical to the former hand-maintained three-arm `alt`. The six
/// DIVERGENT nouns are refused here; they reach the target route only through
/// `parse_target_type_membership_condition`'s present-tense + declared-target
/// agreement gate.
///
/// Deliberately EXCLUDES the bare "it" pronoun: the "it's a [type]
/// card" / "it's a [subtype] creature card" reveal-conditional forms are already
/// owned by `RevealedHasCardType` (via `parse_if_revealed_card_type_conditional`
/// and `strip_card_type_conditional`). Accepting "it" here would preempt those
/// paths and reclassify reveal gates as `TargetMatchesFilter` (Goblin Guide,
/// Kenessos, chosen-type forms). The demonstrative subjects are unambiguous —
/// they always denote a previously-targeted object.
fn parse_target_demonstrative_subject(
    input: &str,
) -> super::super::oracle_nom::error::OracleResult<'_, ()> {
    let (rest, (_, route)) = preceded(tag("that "), parse_demonstrative_noun).parse(input)?;
    if !matches!(route, DemonstrativeRoute::TargetAlways) {
        return Err(oracle_err(input));
    }
    Ok((rest, ()))
}

/// CR 608.2c + CR 205.3m: target-anaphoric card-type / subtype-membership gate —
/// "that creature is a Mutant, Ninja, or Turtle" (Turtle Van), "that permanent
/// is an artifact", "that creature was a Zombie", "it's an artifact creature" (Electrostatic Bolt).
/// Composes three orthogonal axes:
///
///   - subject: `that creature`, `that permanent`, `that card`, `that <divergent-noun>`, or `it`
///     (with bare `it` gated on `declared_object_target.is_some()`)
///   - tense: present (`is`/`'s`) → current state, past (`was`) → LKI (CR 400.7)
///   - polarity: positive (`is`/`was`) vs. negative (`isn't`/`wasn't`/…)
///
/// The predicate tail is parsed by the shared `parse_type_phrase_folding` building block,
/// so the full comma + "or" subtype-disjunction grammar (CR 205.3m) is covered:
/// "a Mutant, Ninja, or Turtle" lowers to `Or[Subtype(Mutant), Subtype(Ninja),
/// Subtype(Turtle)]`. Emits `TargetMatchesFilter` (wrapped in `Not` when negated)
/// resolving against the ability's first object target.
///
/// `declared_object_target` is the nearest earlier same-chain clause's declared
/// object-target filter (`ParseContext::chain_declared_object_target`). It gates
/// the six DIVERGENT nouns and bare `it`.
#[derive(Clone, Debug)]
enum TargetAnaphorSubject {
    Demonstrative(AnaphorNoun, DemonstrativeRoute),
    PronounIt,
}

/// CR 110.4: Checks whether a `TypeFilter` can occur on a permanent on the battlefield.
/// Artifact, battle, creature, enchantment, land, planeswalker, subtypes, and permanent
/// are permanent types/subtypes. CR 110.4 expressly notes: "Some kindred cards can enter
/// the battlefield and some can't, depending on their other card types." Thus `Kindred`
/// can occur on a permanent (e.g. Bitterblossom, Bound in Silence).
/// Conversely, instant and sorcery cards can't enter the battlefield and can never be permanents.
fn type_filter_can_occur_on_permanent(tf: &TypeFilter) -> bool {
    match tf {
        TypeFilter::Creature
        | TypeFilter::Land
        | TypeFilter::Artifact
        | TypeFilter::Enchantment
        | TypeFilter::Planeswalker
        | TypeFilter::Battle
        | TypeFilter::Permanent
        | TypeFilter::Kindred
        | TypeFilter::Subtype(_)
        | TypeFilter::Non(_)
        | TypeFilter::Any => true,
        TypeFilter::AnyOf(inners) => inners.iter().any(type_filter_can_occur_on_permanent),
        // CR 314.2: schemes remain in the command zone — never permanents.
        TypeFilter::Instant | TypeFilter::Sorcery | TypeFilter::Card | TypeFilter::Scheme => false,
    }
}

/// CR 110.4: Checks whether a target filter contains at least one type or subtype that
/// can occur on a permanent on the battlefield.
fn target_filter_can_occur_on_permanent(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(tf) => {
            if tf.type_filters.is_empty() {
                return true;
            }
            tf.type_filters
                .iter()
                .any(type_filter_can_occur_on_permanent)
        }
        TargetFilter::Or { filters } => filters.iter().any(target_filter_can_occur_on_permanent),
        _ => true,
    }
}

/// CR 109.2: Checks whether `text` contains the word "card" or "cards" as a discrete word token.
/// Per CR 109.2, descriptions including "card" refer to objects outside the battlefield
/// (e.g. revealed cards), whereas descriptions omitting "card", "spell", etc. mean a permanent.
fn condition_remainder_contains_card_word(text: &str) -> bool {
    nom_primitives::scan_split_at_phrase(text, |i| {
        recognize(preceded(
            take_while(|c: char| !c.is_alphanumeric()),
            terminated(
                alt((
                    tag_no_case::<_, _, OracleError<'_>>("cards"),
                    tag_no_case("card"),
                )),
                peek(alt((
                    value((), eof),
                    value((), satisfy(|c: char| !c.is_alphanumeric())),
                ))),
            ),
        ))
        .parse(i)
    })
    .is_some()
}

/// CR 205.2a + CR 205.3 + CR 205.4a: an optionally article-led type phrase
/// predicate ("a Mutant, Ninja, or Turtle", "a snow land"), read by the shared
/// `parse_type_phrase_folding`. Declines when no type word is consumed.
fn parse_type_phrase_predicate(input: &str) -> OracleResult<'_, TargetFilter> {
    // CR 205.3: an optional "a"/"an" article precedes a single type/subtype word
    // ("is a Goblin"); a leading core type with no article ("is artifact") is not
    // real Oracle wording, so the article guard stays inside the combinator.
    let (rest, _) = opt(nom_primitives::parse_article).parse(input)?;
    let (filter, remainder) = parse_type_phrase_folding(rest);
    // Reject when no type word was consumed (parse_type_phrase_folding echoes its input
    // unchanged on failure) so the alt backtracks to the color / quantity arms.
    if remainder.len() == rest.len() || matches!(filter, TargetFilter::Any) {
        return Err(oracle_err(input));
    }
    Ok((remainder, filter))
}

fn parse_target_type_membership_condition<'a>(
    input: &'a str,
    declared_object_target: Option<&TargetFilter>,
) -> super::super::oracle_nom::error::OracleResult<'a, AbilityCondition> {
    let (rest, subject) = alt((
        map(
            preceded(tag("that "), parse_demonstrative_noun),
            |(noun, route)| TargetAnaphorSubject::Demonstrative(noun, route),
        ),
        value(TargetAnaphorSubject::PronounIt, tag("it")),
    ))
    .parse(input)?;
    let (rest, (polarity, tense)) = parse_target_anaphoric_tense_polarity(rest)?;
    match &subject {
        TargetAnaphorSubject::Demonstrative(noun, route) => {
            // CR 608.2c + CR 601.2c + CR 115.1 + CR 400.7: a DIVERGENT noun ("that
            // token", "that artifact", "that land", …) is claimed by this
            // target-anaphor route only under a PRESENT-tense copula whose
            // enclosing effect chain declared an object target that
            // POSITIVELY names the noun. The declared target is the CR 601.2c announced
            // antecedent the CR 608.2c anaphor binds to.
            //
            // The tense guard is the gate's soundness precondition, not a scope
            // preference: `parse_zone_change_object_type_text`'s copula `alt` has no
            // ` was ` arm, so declining a PAST-tense divergent gate here would leave a
            // printed CR 608.2c condition with no owner at all, whereas declining a
            // present-tense one hands it straight back to the zone-change-event route
            // exactly as today (CR 400.7 owns the past-tense LKI form separately, via
            // `strip_target_supertype_conditional`).
            if matches!(
                route,
                DemonstrativeRoute::TargetOnPresentTenseDeclaredTargetAgreement
            ) && (matches!(tense, ReferentTense::Past)
                || !declared_object_target.is_some_and(|slot| {
                    slot_matches_anaphor(noun, AnaphorZoneClass::BattlefieldPermanent, slot)
                }))
            {
                return Err(oracle_err(input));
            }
        }
        TargetAnaphorSubject::PronounIt => {
            // CR 608.2c + CR 601.2c + CR 109.2 + CR 110.4: bare "it" requires an
            // established antecedent declared object target from earlier in the same
            // effect chain.
            //
            // Provenance gating requires:
            // 1. A declared object target is present.
            // 2. The target slot is an object, not a player (CR 601.2c).
            // 3. The target slot is a battlefield permanent (CR 109.2).
            // 4. The copula is present-tense; the past form is not routed here.
            // 5. The condition text does not contain "card" or "cards" (CR 109.2 —
            //    descriptions that include the word "card" refer to non-battlefield
            //    objects, whereas descriptions without "card", "spell", etc. mean a
            //    permanent on the battlefield).
            let Some(slot) = declared_object_target else {
                return Err(oracle_err(input));
            };
            if matches!(tense, ReferentTense::Past)
                || slot.is_player_scope()
                || slot_zone_class(slot) != AnaphorZoneClass::BattlefieldPermanent
                || condition_remainder_contains_card_word(rest)
            {
                return Err(oracle_err(input));
            }
        }
    }
    let (remainder, filter) = parse_type_phrase_predicate(rest)?;
    // CR 110.4: Instant and sorcery cards can never be permanents on the battlefield.
    // A condition checking whether the declared permanent target matches a type
    // must test for at least one type or subtype that can occur on a permanent.
    if matches!(subject, TargetAnaphorSubject::PronounIt)
        && !target_filter_can_occur_on_permanent(&filter)
    {
        return Err(oracle_err(input));
    }
    Ok((
        remainder,
        lower_referent_filter(filter, polarity, tense, ObjectScope::Target),
    ))
}

fn parse_target_type_membership_condition_text(
    text: &str,
    declared_object_target: Option<&TargetFilter>,
) -> Option<AbilityCondition> {
    let lower = text.trim().trim_end_matches('.').to_ascii_lowercase();
    let parsed = all_consuming(|input| {
        parse_target_type_membership_condition(input, declared_object_target)
    })
    .parse(lower.as_str())
    .ok()
    .map(|(_, condition)| condition);
    parsed
}

/// CR 109.2 + CR 205.2b + CR 608.2c: A disjunctive antecedent is
/// admitted only for the present-tense bare object pronoun in this predicate.
pub(super) fn parse_disjunctive_target_type_guard(
    text: &str,
    slot: &TargetFilter,
) -> Option<(AbilityCondition, String)> {
    let (fragment, body) = split_leading_conditional(text)?;
    let lower = fragment.to_ascii_lowercase();
    let predicate = parse_leading_conditional_prefix(&lower)?;
    peek(terminated(
        tag::<_, _, OracleError<'_>>("it"),
        parse_target_anaphoric_tense_polarity,
    ))
    .parse(predicate)
    .ok()?;
    let condition = parse_target_type_membership_condition_text(predicate, Some(slot))?;
    Some((condition, body))
}

pub(super) fn is_battlefield_object_type_filter(filter: &TargetFilter) -> bool {
    matches!(filter, TargetFilter::Typed(typed)
        if !typed.type_filters.is_empty()
            && typed.type_filters.iter().all(type_filter_can_occur_on_permanent)
            && crate::parser::oracle_static::properties_allow_only_battlefield(&typed.properties))
}

/// CR 608.2c + CR 701.20a: In a top-card predicate guessing sequence, "they
/// guessed right" means the revealed card matches the most recent opponent
/// guess. The guess itself is lowered as `ChoiceType::CardPredicateGuess`, so
/// this can reuse the same transient predicate filter used by "of the chosen
/// kind" effects.
fn parse_guessed_right_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.trim().trim_end_matches('.').to_ascii_lowercase();
    let (_, result) = all_consuming(parse_card_predicate_guess_result)
        .parse(lower.as_str())
        .ok()?;
    match (result.subject, result.outcome) {
        (_, CardPredicateGuessOutcome::Right) => Some(AbilityCondition::RevealedHasCardType {
            card_types: vec![],
            additional_filter: Some(FilterProp::MatchesLastChosenCardPredicate),
            subtype_filter: None,
        }),
    }
}

pub(super) fn strip_card_predicate_guess_result_conditional(
    text: &str,
) -> Option<(AbilityCondition, String)> {
    let (condition_fragment, body) = split_leading_conditional(text)?;
    let cond_text = strip_guess_result_condition_prefix(&condition_fragment);

    let condition = parse_guessed_right_condition_text(cond_text)?;
    Some((condition, body))
}

pub(super) fn is_card_predicate_guess_result_conditional(text: &str) -> bool {
    let Some((condition_fragment, _body)) = split_leading_conditional(text) else {
        return false;
    };
    let parsed = all_consuming(parse_any_card_predicate_guess_result)
        .parse(strip_guess_result_condition_prefix(&condition_fragment))
        .is_ok();
    parsed
}

fn strip_guess_result_condition_prefix(condition_fragment: &str) -> &str {
    let condition_lower = condition_fragment.to_lowercase();
    nom_on_lower(condition_fragment, &condition_lower, |i| {
        value(
            (),
            alt((
                tag::<_, _, OracleError<'_>>("then, if "),
                tag("then if "),
                tag("if "),
            )),
        )
        .parse(i)
    })
    .map(|((), rest)| rest)
    .unwrap_or(condition_fragment)
    .trim()
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
struct CardPredicateGuessResult {
    subject: CardPredicateGuessSubject,
    outcome: CardPredicateGuessOutcome,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum CardPredicateGuessSubject {
    They,
    ThatPlayer,
    ThatOpponent,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum CardPredicateGuessOutcome {
    Right,
}

fn parse_card_predicate_guess_result(input: &str) -> OracleResult<'_, CardPredicateGuessResult> {
    let (input, subject) = parse_card_predicate_guess_subject(input)?;
    let (input, _) = tag(" guessed ").parse(input)?;
    let (input, outcome) = parse_card_predicate_guess_outcome(input)?;
    Ok((input, CardPredicateGuessResult { subject, outcome }))
}

fn parse_any_card_predicate_guess_result(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = parse_any_card_predicate_guess_subject(input)?;
    let (input, _) =
        alt((tag::<_, _, OracleError<'_>>(" guessed "), tag(" guesses "))).parse(input)?;
    let (input, _) = parse_any_card_predicate_guess_outcome(input)?;
    Ok((input, ()))
}

fn parse_card_predicate_guess_subject(input: &str) -> OracleResult<'_, CardPredicateGuessSubject> {
    alt((
        value(CardPredicateGuessSubject::They, tag("they")),
        value(CardPredicateGuessSubject::ThatPlayer, tag("that player")),
        value(
            CardPredicateGuessSubject::ThatOpponent,
            tag("that opponent"),
        ),
    ))
    .parse(input)
}

fn parse_any_card_predicate_guess_subject(input: &str) -> OracleResult<'_, ()> {
    alt((
        map(parse_card_predicate_guess_subject, |_| ()),
        value((), tag("target opponent")),
        value((), tag("the player")),
        value((), tag("your opponent")),
        value((), tag("an opponent")),
    ))
    .parse(input)
}

fn parse_card_predicate_guess_outcome(input: &str) -> OracleResult<'_, CardPredicateGuessOutcome> {
    value(CardPredicateGuessOutcome::Right, tag("right")).parse(input)
}

fn parse_any_card_predicate_guess_outcome(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag::<_, _, OracleError<'_>>("right"),
            tag("wrong"),
            tag("correctly"),
            tag("incorrectly"),
        )),
    )
    .parse(input)
}

/// Consume a target-anaphoric noun phrase used as the subject of an "instead"
/// gating condition. `it` is a special pronoun case (the only one that
/// contracts to `it's`); the noun-phrase forms always take a space before
/// their verb. Returns `()` because the subject identity is preserved by
/// `TargetMatchesFilter` resolving against the parent target.
fn parse_target_anaphoric_subject(
    input: &str,
) -> super::super::oracle_nom::error::OracleResult<'_, ()> {
    value(
        (),
        alt((
            tag::<_, _, OracleError<'_>>("it"),
            tag("that creature"),
            tag("that permanent"),
            tag("that card"),
        )),
    )
    .parse(input)
}

#[derive(Clone, Copy)]
pub(super) enum ReferentPolarity {
    Affirmative,
    Negative,
}

#[derive(Clone, Copy)]
enum ReferentTense {
    Present,
    Past,
}

/// CR 400.7 + CR 608.2h: the past-tense copula — `was` / `wasn't` / `was not` —
/// whose referent is read from its last known information once it has left
/// its expected zone. Negated forms first.
fn parse_past_copula_polarity(input: &str) -> OracleResult<'_, ReferentPolarity> {
    alt((
        value(
            ReferentPolarity::Negative,
            alt((tag(" wasn't "), tag(" was not "))),
        ),
        value(ReferentPolarity::Affirmative, tag(" was ")),
    ))
    .parse(input)
}

/// Consume the verb portion (polarity + tense) following a target-anaphoric subject.
///
///   - `is` / `'s` → present, positive
///   - `is not` / `'s not` / `isn't` → present, negated
///   - `was` → past, positive
///   - `was not` / `wasn't` → past, negated
///   - `had` → past, positive (possession; no negated form)
///
/// Past-tense forms set the AST's LKI hint. The copula forms (and their
/// longest-first ordering) come from [`parse_copula_tense_polarity`].
fn parse_target_anaphoric_tense_polarity(
    input: &str,
) -> OracleResult<'_, (ReferentPolarity, ReferentTense)> {
    alt((
        parse_copula_tense_polarity,
        // Past-tense possession ("it had mana value 3 or less", "that creature
        // had power 2 or less"). This vocabulary has no negated form.
        value(
            (ReferentPolarity::Affirmative, ReferentTense::Past),
            tag(" had "),
        ),
    ))
    .parse(input)
}

/// The copula ("is"/"was", with their negations and the "'s" contraction) of a
/// referent clause, without the possession verb "had". Listed longest-first so
/// `is not` wins over `is`; past-tense forms set the AST's LKI hint.
fn parse_copula_tense_polarity(input: &str) -> OracleResult<'_, (ReferentPolarity, ReferentTense)> {
    alt((
        // Past copula (negated forms first).
        map(parse_past_copula_polarity, |polarity| {
            (polarity, ReferentTense::Past)
        }),
        // Negated present — must precede positive present
        value(
            (ReferentPolarity::Negative, ReferentTense::Present),
            alt((tag(" isn't "), tag("'s not "), tag(" is not "))),
        ),
        // Positive present
        value(
            (ReferentPolarity::Affirmative, ReferentTense::Present),
            alt((tag("'s "), tag(" is "))),
        ),
    ))
    .parse(input)
}

/// CR 608.2c: the opening of a kind gate: "it" / "that card", then the copula,
/// then an article.
fn parse_kind_gate_head(input: &str) -> OracleResult<'_, (ReferentPolarity, ReferentTense)> {
    delimited(
        alt((tag("it"), tag("that card"))),
        parse_copula_tense_polarity,
        nom_primitives::parse_article,
    )
    .parse(input)
}

fn parse_target_color_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.trim().trim_end_matches('.').to_ascii_lowercase();
    let parsed = all_consuming(preceded(opt(tag("if ")), parse_target_color_condition))
        .parse(lower.as_str())
        .ok()
        .map(|(_, condition)| condition);
    parsed
}

/// CR 508.1a + CR 603.4 + CR 603.7: target-anaphoric combat-history gate used
/// as a trailing "if" condition — "it attacked this turn" / "it didn't attack
/// this turn" (Aggression, Berserk, Norritt, Nettling Imp). Composes the shared
/// target-anaphoric subject parser with a verb-tense polarity axis; emits
/// `TargetMatchesFilter { creature + AttackedThisTurn }`, wrapped in `Not` for
/// the negated form, resolved against the ability's first object target (or the
/// triggering source) at runtime. `use_lki: false` — the creature is still on
/// the battlefield when the destroy condition evaluates (CR 400.7), so current
/// object state is authoritative, not an LKI snapshot.
fn parse_target_attacked_this_turn_condition(
    input: &str,
) -> super::super::oracle_nom::error::OracleResult<'_, AbilityCondition> {
    let (rest, _) = parse_target_anaphoric_subject(input)?;
    let (rest, negated) = parse_anaphoric_attacked_tense_polarity(rest)?;
    let (rest, _) = tag(" this turn").parse(rest)?;
    Ok((
        rest,
        maybe_negate(
            referent_condition(
                TargetFilter::Typed(
                    TypedFilter::creature()
                        .properties(vec![FilterProp::AttackedThisTurn { defender: None }]),
                ),
                ReferentTense::Present,
                ObjectScope::Target,
                None,
            ),
            negated,
        ),
    ))
}

/// Verb tense+polarity after a target-anaphoric subject for the
/// attacked-this-turn gate. Returns `negated`. Negated/longest forms listed
/// first so "didn't attack" wins over the positive "attacked". The positive
/// form is bare " attacked" — "did attack" is not real Oracle wording.
fn parse_anaphoric_attacked_tense_polarity(input: &str) -> OracleResult<'_, bool> {
    alt((
        value(true, alt((tag(" didn't attack"), tag(" did not attack")))),
        value(false, tag(" attacked")),
    ))
    .parse(input)
}

fn parse_target_attacked_this_turn_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.trim().trim_end_matches('.').to_ascii_lowercase();
    let parsed = all_consuming(parse_target_attacked_this_turn_condition)
        .parse(lower.as_str())
        .ok()
        .map(|(_, c)| c);
    parsed
}

/// Subject of a per-target "entered this turn" gate. Two forms:
///   (i) named filter — "the creature you control" → the parsed `Typed` filter,
///       carrying its type + controller restriction (do NOT hardcode `creature()`;
///       "the artifact you control entered this turn" must keep its type).
///   (ii) anaphor — "it" / "that creature" → `creature()` (the sibling
///       attacked-this-turn form's default subject).
/// The returned filter has NO `EnteredThisTurn` property yet — the caller
/// appends it after matching the verb. `parse_type_phrase_folding` returns a suffix
/// slice of `input`, so its remainder is a valid nom continuation.
fn parse_entered_this_turn_subject(input: &str) -> OracleResult<'_, TargetFilter> {
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("the ").parse(input) {
        let (filter, remainder) = parse_type_phrase_folding(rest);
        if matches!(filter, TargetFilter::Typed(_)) && remainder.len() < rest.len() {
            return Ok((remainder, filter));
        }
    }
    let (rest, _) = parse_target_anaphoric_subject(input)?;
    Ok((rest, TargetFilter::Typed(TypedFilter::creature())))
}

#[cfg(test)]
#[test]
fn arrival_controller_condition_is_distinct_from_entry_history() {
    for text in [
        "it entered under your control",
        "that card entered under your control",
    ] {
        assert!(matches!(
            parse_condition_text(text),
            Some(AbilityCondition::ZoneChangedThisWay {
                arrival_controller: Some(ControllerRef::You),
                ..
            })
        ));
    }
    assert!(parse_target_entered_this_turn_condition_text("it entered this turn").is_some());
    assert!(all_consuming(parse_target_entered_under_control_condition)
        .parse("it entered this turn")
        .is_err());
}

/// CR 110.2 + CR 608.2c: the preceding entry supplies the controller being tested.
fn parse_target_entered_under_control_condition(input: &str) -> OracleResult<'_, AbilityCondition> {
    let (rest, _) = (parse_target_anaphoric_subject, tag(" entered")).parse(input)?;
    let (rest, controller) =
        super::super::oracle_nom::quantity::parse_entry_event_controller(rest)?;
    Ok((
        rest,
        AbilityCondition::ZoneChangedThisWay {
            filter: TargetFilter::Any,
            destination: Some(Zone::Battlefield),
            arrival_controller: Some(controller),
        },
    ))
}

/// CR 400.7 + CR 608.2c: per-target "if <subject> entered this turn" gate — the
/// anaphoric or filter-named subject is a permanent that entered the battlefield
/// this turn (Malamet Battle Glyph: "If the creature you control entered this
/// turn, put a +1/+1 counter on it"). Direct sibling of
/// `parse_target_attacked_this_turn_condition`, swapping the combat verb for the
/// ETB verb and the `AttackedThisTurn` property for `EnteredThisTurn`
/// (evaluated per-object at `filter.rs`: `entered_battlefield_turn ==
/// Some(turn_number)`). `use_lki: false` — the creature is on the battlefield
/// when the counter condition evaluates, so its live ETB turn is authoritative.
/// `subject_slot: None` here; the two-target counter-chain rewrite in
/// `lower_effect_chain_ir` re-keys it to `Some(0)` so the condition tests the
/// first-declared fighter under most-recent-only chain propagation.
fn parse_target_entered_this_turn_condition(input: &str) -> OracleResult<'_, AbilityCondition> {
    let (rest, mut filter) = parse_entered_this_turn_subject(input)?;
    // "entered" (past, CR 400.7) or "enters" (present) — both denote the
    // this-turn ETB predicate on the subject.
    let (rest, _) = alt((tag(" entered"), tag(" enters"))).parse(rest)?;
    let (rest, _) = tag(" this turn").parse(rest)?;
    if let TargetFilter::Typed(ref mut tf) = filter {
        if !tf.properties.contains(&FilterProp::EnteredThisTurn) {
            tf.properties.push(FilterProp::EnteredThisTurn);
        }
    }
    Ok((
        rest,
        referent_condition(filter, ReferentTense::Present, ObjectScope::Target, None),
    ))
}

fn parse_target_entered_this_turn_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.trim().trim_end_matches('.').to_ascii_lowercase();
    let parsed = all_consuming(parse_target_entered_this_turn_condition)
        .parse(lower.as_str())
        .ok()
        .map(|(_, c)| c);
    parsed
}

/// CR 202.3 + CR 208.1: Parse a trailing "N or less" / "N or greater"
/// comparison threshold shared by the mana-value and power/toughness reflexive
/// predicates. Returns the typed `Comparator` and the fixed threshold. Composed
/// from `nom_primitives::parse_number` and a comparator `alt` — one combinator,
/// not a flat product of full-string tags.
fn parse_or_threshold(input: &str) -> OracleResult<'_, (Comparator, i32)> {
    let (rest, n) = nom_primitives::parse_number(input)?;
    let (rest, _) = tag(" or ").parse(rest)?;
    let (rest, comparator) = alt((
        value(Comparator::LE, alt((tag("less"), tag("fewer")))),
        value(Comparator::GE, alt((tag("greater"), tag("more")))),
    ))
    .parse(rest)?;
    Ok((rest, (comparator, n as i32)))
}

/// CR 208.1: consume a P/T-stat keyword (with its trailing space) for the
/// reflexive power/toughness predicate. Power and toughness are a leaf-level
/// parameterization of the same CR 208 characteristic pair (`PtStat`).
fn parse_reflexive_pt_stat(input: &str) -> OracleResult<'_, PtStat> {
    alt((
        value(PtStat::Power, tag("power ")),
        value(PtStat::Toughness, tag("toughness ")),
    ))
    .parse(input)
}

/// CR 608.2c: the reflexive predicate following a target-anaphoric subject +
/// tense — one branch per object characteristic. This `alt` IS the parameterized
/// predicate axis: a single combinator per characteristic, composed, not a flat
/// product of full-sentence tags. Each branch yields the `FilterProp` the
/// condition tests against the prior clause's first object target.
fn parse_reflexive_object_property(input: &str) -> OracleResult<'_, FilterProp> {
    alt((
        // CR 120.6 + CR 120.9: historical "was dealt damage this turn" (Sold Out).
        value(
            FilterProp::WasDealtDamageThisTurn,
            tag("dealt damage this turn"),
        ),
        // CR 110.5: tap status is a permanent's status (Brackish Blunder "if it
        // was tapped"). An off-battlefield incarnation has no live tap status
        // (CR 110.5d), so the resolving rider needs its exit snapshot (CR 608.2h).
        value(FilterProp::Tapped, tag("tapped")),
        // CR 110.5: untapped is the symmetric tap-status sibling ("if it was
        // untapped"). "untapped" is a distinct lexeme, not "not tapped" — it
        // shares no prefix with "tapped" (begins with "un"), so leaf order vs
        // `tapped` is immaterial. The verb parser supplies tense and polarity.
        value(FilterProp::Untapped, tag("untapped")),
        // CR 508.1b: combat status (Wisecrack "is attacking").
        value(
            FilterProp::Attacking {
                scope: Default::default(),
                defender: None,
            },
            tag("attacking"),
        ),
        // CR 509.1a: combat status (blocking sibling).
        value(FilterProp::Blocking, tag("blocking")),
        // CR 202.3: "mana value N or less/greater" (Consuming Ashes).
        map(
            preceded(tag("mana value "), parse_or_threshold),
            |(comparator, value)| FilterProp::Cmc {
                comparator,
                value: QuantityExpr::Fixed { value },
            },
        ),
        // CR 208.1: "power/toughness N or less/greater" (Driftgloom Coyote).
        map(
            (parse_reflexive_pt_stat, parse_or_threshold),
            |(stat, (comparator, value))| FilterProp::PtComparison {
                stat,
                scope: PtValueScope::Current,
                comparator,
                value: QuantityExpr::Fixed { value },
            },
        ),
    ))
    .parse(input)
}

/// CR 608.2c + CR 400.7: which spelling of a referent clause a recognizer claims. The owner
/// combinator [`parse_referent_predicate`] composes one grammar from three orthogonal axes —
/// the subject (`it`, `that creature|permanent|card`, possessive `that X's <stat>` /
/// `X has <stat>`, bare `its <stat>` / `it has <stat>`), the tense/polarity, and the predicate
/// leaf — and a surface selects which subject × form pairings a given recognizer is licensed to
/// claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReferentSurface {
    /// `it | that creature|permanent|card` + tense + a reflexive leaf ("it was dealt damage
    /// this turn", "it had mana value 3 or less").
    Reflexive,
    /// `that creature|permanent|card` + "'s <stat> is <threshold>" / " has <stat> <threshold>"
    /// (demonstrative only: bare "it" stays source-scoped).
    DemonstrativeStat,
    /// "its mana value was N or less|greater" / "it has mana value N or less|greater".
    ManaValueFixed,
    /// "its mana value is <comparator> <quantity>" (Dispersal Shield) and the
    /// subject-verb sibling "it has mana value <comparator> <quantity>" (Anchor
    /// to Reality). The leading-"if" entry point only licenses the "it has" leg:
    /// leading "its mana value is ..." keeps its established
    /// `parse_inner_condition` route (a `QuantityCheck`, not this surface's
    /// `TargetMatchesFilter`), so claiming it here would reroute existing parses.
    ManaValueDynamic,
    /// `it['s]|is [not] <supertype>` / `that creature|permanent|card is [not] <supertype>`.
    Supertype,
    /// "that <divergent noun> was|wasn't|was not <quality>" (Molten Rain "that land was
    /// nonbasic", Thermokarst / Icequake "that land was a snow land", Feast of Worms "that
    /// land was legendary"). The divergent nouns are the ones the present-tense membership
    /// route refuses in the past tense, so this surface is their owner (CR 400.7). The
    /// quality is a bare, optionally negated supertype adjective or an article-led type
    /// phrase; the noun's own matching axis is conjoined to it.
    PastNounQuality,
    /// Bare pronoun "its power|toughness is <threshold>" (Ent's Fury) / "it has
    /// power|toughness <threshold>" (Hog-Monkey Rampage).
    ItsStat,
    /// `that spell|permanent|card` + "'s mana value was N or less|greater" / " has mana value N
    /// or less|greater". The noun names the referent (see [`ReferentNoun`]). The present-tense
    /// possessive "that spell's mana value is N or greater" keeps its quantity route
    /// (`parse_inner_condition`; Prismari Pianist, Zaffai), so this surface does not claim it.
    NounManaValue,
    /// `that spell` + copula (`is|was [not]`, `isn't|wasn't`, `'s`) + either an `a|an` type
    /// phrase ("that spell is a Lesson", Toph, Hardheaded Teacher) or a color-set predicate
    /// ("that spell was all colors", Jenson Carthalion, Druid Exile). Possession ("had") and
    /// event outcomes ("was kicked", "is countered this way") are not claimed.
    SpellCopula,
}

/// The noun of a demonstrative referent whose binding depends on the clause context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReferentNoun {
    /// "that spell": a declared spell target (Reject Imperfection) or the spell the trigger
    /// event names (Prismari Apprentice, Herald of Ilharg).
    Spell,
    /// "that permanent": the earlier instruction's declared target.
    Object,
    /// "that card": the card an earlier instruction in the same effect selected —
    /// Break Out's revealed creature card, Turntimber Symbiosis's chosen creature
    /// card. Read through the gated node's own target chain
    /// (`ObjectScope::Target`), which names that selection (`ParentTarget`).
    Card,
}

/// The characteristic a referent clause tests.
enum ReferentPredicate {
    Filter(TargetFilter),
    /// A power/toughness comparison. The threshold is a fixed number, or `X` written as the
    /// variable quantity.
    Stat {
        stat: PtStat,
        comparator: Comparator,
        threshold: QuantityExpr,
    },
}

/// A parsed referent clause. The referent scope is the caller's decision.
struct ReferentClause {
    polarity: ReferentPolarity,
    tense: ReferentTense,
    predicate: ReferentPredicate,
    /// The demonstrative noun, for the surfaces whose referent binding depends on it.
    noun: Option<ReferentNoun>,
}

impl ReferentClause {
    fn filter(filter: TargetFilter, polarity: ReferentPolarity, tense: ReferentTense) -> Self {
        Self {
            polarity,
            tense,
            predicate: ReferentPredicate::Filter(filter),
            noun: None,
        }
    }
}

/// CR 202.3: "N or less" / "N or greater" for a mana-value threshold (only these two
/// comparators exist in the printed vocabulary).
fn parse_mana_value_or_threshold(input: &str) -> OracleResult<'_, (Comparator, i32)> {
    let (rest, n) = nom_primitives::parse_number(input)?;
    let (rest, _) = tag(" or ").parse(rest)?;
    let (rest, comparator) = alt((
        value(Comparator::LE, tag("less")),
        value(Comparator::GE, tag("greater")),
    ))
    .parse(rest)?;
    Ok((rest, (comparator, n as i32)))
}

fn mana_value_filter(comparator: Comparator, value: QuantityExpr) -> TargetFilter {
    TargetFilter::Typed(
        TypedFilter::default().properties(vec![FilterProp::Cmc { comparator, value }]),
    )
}

fn stat_threshold_filter(
    stat: PtStat,
    comparator: Comparator,
    threshold: QuantityExpr,
) -> TargetFilter {
    TargetFilter::Typed(
        TypedFilter::default().properties(vec![FilterProp::PtComparison {
            stat,
            scope: PtValueScope::Current,
            comparator,
            value: threshold,
        }]),
    )
}

/// CR 608.2c: THE owner of the referent-predicate grammar (see [`ReferentSurface`]). Input is
/// the lowercase clause text without its leading "if"; the remainder is returned so a
/// clause-boundary splitter can decide what a trailing remainder means.
fn parse_referent_predicate(
    input: &str,
    surface: ReferentSurface,
) -> OracleResult<'_, ReferentClause> {
    match surface {
        ReferentSurface::Reflexive => {
            let (rest, _) = parse_target_anaphoric_subject(input)?;
            let (rest, (polarity, tense)) = parse_target_anaphoric_tense_polarity(rest)?;
            let (rest, prop) = parse_reflexive_object_property(rest)?;
            Ok((
                rest,
                ReferentClause::filter(
                    TargetFilter::Typed(TypedFilter::default().properties(vec![prop])),
                    polarity,
                    tense,
                ),
            ))
        }
        ReferentSurface::DemonstrativeStat => {
            let (rest, _) = parse_target_demonstrative_subject(input)?;
            let (rest, stat) = alt((
                // "that creature's power is N…" (existing possessive form).
                delimited(tag("'s "), parse_reflexive_pt_stat, tag("is ")),
                // CR 208.1 + CR 608.2c + CR 608.2h: present-tense possession "that
                // creature has power N or greater" — the earlier instruction's target.
                preceded(tag(" has "), parse_reflexive_pt_stat),
            ))
            .parse(rest)?;
            let (rest, (comparator, value)) = parse_threshold_with_exactly(rest)?;
            Ok((
                rest,
                ReferentClause {
                    polarity: ReferentPolarity::Affirmative,
                    tense: ReferentTense::Present,
                    predicate: ReferentPredicate::Stat {
                        stat,
                        comparator,
                        threshold: QuantityExpr::Fixed { value },
                    },
                    noun: None,
                },
            ))
        }
        ReferentSurface::ManaValueFixed => {
            let (rest, (tense, (comparator, threshold))) = (
                alt((
                    value(ReferentTense::Past, tag("its mana value was ")),
                    value(ReferentTense::Present, tag("it has mana value ")),
                )),
                parse_mana_value_or_threshold,
            )
                .parse(input)?;
            Ok((
                rest,
                ReferentClause::filter(
                    mana_value_filter(comparator, QuantityExpr::Fixed { value: threshold }),
                    ReferentPolarity::Affirmative,
                    tense,
                ),
            ))
        }
        ReferentSurface::ManaValueDynamic => {
            let (rest, _) =
                alt((tag("its mana value is "), tag("it has mana value "))).parse(input)?;
            let (rest, comparator, qty) =
                parse_dynamic_mana_value_threshold(rest).ok_or_else(|| oracle_err(input))?;
            Ok((
                rest,
                ReferentClause::filter(
                    mana_value_filter(comparator, qty),
                    ReferentPolarity::Affirmative,
                    ReferentTense::Present,
                ),
            ))
        }
        ReferentSurface::NounManaValue => {
            let (rest, noun) = preceded(
                tag("that "),
                alt((
                    value(ReferentNoun::Spell, tag("spell")),
                    value(ReferentNoun::Object, tag("permanent")),
                    value(ReferentNoun::Card, tag("card")),
                )),
            )
            .parse(input)?;
            // Preserve "was"/"has" in the AST hint. CR 608.2h chooses the
            // actual read by the pinned object's presence in its expected zone.
            let (rest, (tense, (comparator, threshold))) = (
                alt((
                    value(ReferentTense::Past, tag("'s mana value was ")),
                    value(ReferentTense::Present, tag(" has mana value ")),
                )),
                parse_mana_value_or_threshold,
            )
                .parse(rest)?;
            Ok((
                rest,
                ReferentClause {
                    polarity: ReferentPolarity::Affirmative,
                    tense,
                    predicate: ReferentPredicate::Filter(mana_value_filter(
                        comparator,
                        QuantityExpr::Fixed { value: threshold },
                    )),
                    noun: Some(noun),
                },
            ))
        }
        ReferentSurface::SpellCopula => {
            let (predicate, (polarity, tense)) =
                preceded(tag("that spell"), parse_copula_tense_polarity).parse(input)?;
            let filter = parse_spell_copula_filter(predicate).ok_or_else(|| oracle_err(input))?;
            Ok((
                "",
                ReferentClause {
                    polarity,
                    tense,
                    predicate: ReferentPredicate::Filter(filter),
                    noun: Some(ReferentNoun::Spell),
                },
            ))
        }
        ReferentSurface::Supertype => {
            // CR 205.4: Coiling Rebirth uses a demonstrative subject in the routed
            // condition; the specialized suffix accepts only "it".
            let (rest, polarity) = alt((
                parse_it_supertype_copula,
                preceded(
                    alt((
                        tag("that creature"),
                        tag("that permanent"),
                        tag("that card"),
                    )),
                    alt((
                        value(
                            ReferentPolarity::Negative,
                            alt((tag(" is not "), tag(" isn't "))),
                        ),
                        value(ReferentPolarity::Affirmative, tag(" is ")),
                    )),
                ),
            ))
            .parse(input)?;
            parse_supertype_predicate(rest, polarity)
        }
        ReferentSurface::PastNounQuality => {
            // CR 608.2c + CR 400.7 + CR 608.2h: "that <noun>" names the earlier
            // instruction's target; the past copula sets the LKI hint, and the
            // runtime reads live information while the pinned target survives.
            let (rest, (noun, _)) = preceded(
                tag("that "),
                verify(parse_demonstrative_noun, |(_, route)| {
                    matches!(
                        route,
                        DemonstrativeRoute::TargetOnPresentTenseDeclaredTargetAgreement
                    )
                }),
            )
            .parse(input)?;
            let (rest, polarity) = parse_past_copula_polarity(rest)?;
            let (rest, mut typed) = parse_past_noun_quality(rest)?;
            // CR 205.2a + CR 205.3 + CR 111.1: the demonstrative noun asserts its own
            // matching axis.
            match noun {
                AnaphorNoun::Type(type_filter) => {
                    if !typed.type_filters.contains(&type_filter) {
                        typed.type_filters.push(type_filter);
                    }
                }
                AnaphorNoun::Token => {
                    if !typed.properties.contains(&FilterProp::Token) {
                        typed.properties.push(FilterProp::Token);
                    }
                }
            }
            Ok((
                rest,
                ReferentClause::filter(TargetFilter::Typed(typed), polarity, ReferentTense::Past),
            ))
        }
        ReferentSurface::ItsStat => {
            // CR 208.1 + CR 608.2c: one stat comparison on the same pronoun, spelled with
            // the copula or with "has".
            let (rest, stat) = alt((
                delimited(tag("its "), parse_reflexive_pt_stat, tag("is ")),
                preceded(tag("it has "), parse_reflexive_pt_stat),
            ))
            .parse(input)?;
            let threshold = rest.trim_end_matches('.');
            let (comparator, value) =
                parse_comparison_suffix(threshold).ok_or_else(|| oracle_err(input))?;
            let threshold = if tag::<_, _, OracleError<'_>>("x").parse(threshold).is_ok() {
                QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                }
            } else {
                QuantityExpr::Fixed { value }
            };
            Ok((
                "",
                ReferentClause {
                    polarity: ReferentPolarity::Affirmative,
                    tense: ReferentTense::Present,
                    predicate: ReferentPredicate::Stat {
                        stat,
                        comparator,
                        threshold,
                    },
                    noun: None,
                },
            ))
        }
    }
}

/// Who the bare pronoun of "its <stat>" / "it has <stat>" names, bound by [`bind_possessive_it`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ItsReferent {
    /// The gated instruction's one declared object target (Ent's Fury).
    Target,
    /// The ability's own source (Amalia Benavides Aguirre, Lily Bowen).
    Source,
    /// The catch-all: the object a cost or trigger event supplied (Tribute to the World
    /// Tree's entering creature), or a target an earlier instruction declared (Hog-Monkey
    /// Rampage, whose slot `lower::rewrite_two_target_counter_chain` binds).
    CostPaid,
}

/// CR 115.1 + CR 608.2c + CR 208.1: when the gated instruction declares one object target,
/// the "it" of "its <stat>" and "it has <stat>" refers to that target (Ent's Fury). Otherwise
/// the source vs. catch-all rule applies (Amalia, Lily Bowen; Tribute to the World Tree,
/// Hog-Monkey Rampage). The instruction is
/// parsed without its condition on a throwaway context; a multi-target or non-object
/// instruction is not enough evidence to bind the anaphor to the first target slot.
fn bind_possessive_it(ctx: &ParseContext, gated_instruction: &str) -> ItsReferent {
    let has_single_object_target =
        effect_target_filter(gated_instruction, ctx).is_some_and(|filter| {
            !filter.is_context_ref() && super::lower::target_filter_is_single_object_target(&filter)
        });
    if has_single_object_target {
        ItsReferent::Target
    } else {
        match ctx.subject {
            Some(TargetFilter::Controller)
            | Some(TargetFilter::Player)
            | Some(TargetFilter::Any) => ItsReferent::Source,
            None
            | Some(
                TargetFilter::None
                | TargetFilter::SourceController
                | TargetFilter::ControllerAndControlledPermanents { .. }
                | TargetFilter::Opponent
                | TargetFilter::SelfRef
                | TargetFilter::GrantingObject { .. }
                | TargetFilter::SourceOrPaired
                | TargetFilter::Typed(_)
                | TargetFilter::Not { .. }
                | TargetFilter::Or { .. }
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
                | TargetFilter::AllPlayers,
            ) => ItsReferent::CostPaid,
        }
    }
}

/// CR 208.1 + CR 608.2c: lower a power/toughness comparison on a bound referent. A declared
/// or event-supplied object is a referent predicate and goes through [`referent_condition`]
/// (the same AST "that creature's power is N" builds). Two boundaries keep the quantity form:
/// B1 — the ability's own `Source` ("its" is the permanent the ability belongs to, so the
/// condition is a quantity comparison on the source, not a predicate on a declared, event or
/// host object); B2 — a cost-paid referent whose threshold is written "X" (Welcome to the
/// Fold's madness clause), which keeps the quantity form with the threshold as written (the
/// variable `X`).
fn lower_referent_stat(
    referent: ItsReferent,
    stat: PtStat,
    comparator: Comparator,
    threshold: QuantityExpr,
) -> Option<AbilityCondition> {
    let scope = match referent {
        ItsReferent::Source => ObjectScope::Source,
        ItsReferent::CostPaid if !matches!(threshold, QuantityExpr::Fixed { .. }) => {
            ObjectScope::CostPaidObject
        }
        ItsReferent::Target | ItsReferent::CostPaid => {
            return Some(referent_condition(
                stat_threshold_filter(stat, comparator, threshold),
                ReferentTense::Present,
                ObjectScope::Target,
                None,
            ));
        }
    };
    let qty = match stat {
        PtStat::Power => QuantityRef::Power {
            scope,
            target_slot: crate::types::ability::PowerTargetSlot::Derived,
        },
        PtStat::Toughness => QuantityRef::Toughness { scope },
        PtStat::TotalPowerToughness => return None,
    };
    Some(AbilityCondition::QuantityCheck {
        lhs: QuantityExpr::Ref { qty },
        comparator,
        rhs: threshold,
    })
}

/// Lower a parsed clause whose referent is the node's own (`ObjectScope::Target`).
fn lower_referent_clause(clause: ReferentClause, subject: ObjectScope) -> AbilityCondition {
    let ReferentClause {
        polarity,
        tense,
        predicate,
        noun: _,
    } = clause;
    let filter = match predicate {
        ReferentPredicate::Filter(filter) => filter,
        ReferentPredicate::Stat {
            stat,
            comparator,
            threshold,
        } => stat_threshold_filter(stat, comparator, threshold),
    };
    lower_referent_filter(filter, polarity, tense, subject)
}

fn lower_referent_filter(
    filter: TargetFilter,
    polarity: ReferentPolarity,
    tense: ReferentTense,
    subject: ObjectScope,
) -> AbilityCondition {
    let negated = match polarity {
        ReferentPolarity::Affirmative => false,
        ReferentPolarity::Negative => true,
    };
    maybe_negate(referent_condition(filter, tense, subject, None), negated)
}

/// Owner + lowering for the router entry points (the remainder is returned for `all_consuming`).
fn parse_referent_condition(
    input: &str,
    surface: ReferentSurface,
) -> OracleResult<'_, AbilityCondition> {
    let (rest, clause) = parse_referent_predicate(input, surface)?;
    Ok((rest, lower_referent_clause(clause, ObjectScope::Target)))
}

/// CR 608.2c + CR 603.2: which referent "that spell" names in this clause, through the same
/// authority the effect parser uses for the anaphor (`ParseContext::effective_spell_anaphor_binding`,
/// `oracle_target.rs`). In a resolving spell's body the spell its earlier text announced
/// (Reject Imperfection: "Counter target spell. If that spell's mana value was 3 or less, ...")
/// is read through the announced target; in a triggered ability's body the spell the trigger
/// event names (Prismari Apprentice, Herald of Ilharg: "Whenever you cast a creature spell, ...
/// If that spell has mana value 5 or greater, ...") through `ObjectScope::EventSource`, even
/// when the ability also declares a target of its own.
fn spell_referent_scope(ctx: &ParseContext) -> ObjectScope {
    match ctx.effective_spell_anaphor_binding() {
        SpellAnaphorBinding::ParentTarget => ObjectScope::Target,
        SpellAnaphorBinding::EventSource => ObjectScope::EventSource,
    }
}

/// The predicate after "that spell <copula> " ([`ReferentSurface::SpellCopula`]): a color-set
/// predicate through the shared [`parse_color_property_predicate`] ("all colors",
/// "multicolored", a named color), else an `a|an` type phrase through the strict
/// [`zone_change_object_predicate_filter`], which rejects a match-anything filter and any
/// unconsumed remainder, so a disjunction ("an instant or sorcery spell") keeps every leg.
fn parse_spell_copula_filter(predicate: &str) -> Option<TargetFilter> {
    if let Some(prop) = parse_color_property_predicate(predicate) {
        return Some(TargetFilter::Typed(
            TypedFilter::default().properties(vec![prop]),
        ));
    }
    let (type_phrase, _) = nom_primitives::parse_article(predicate).ok()?;
    zone_change_object_predicate_filter(ZoneChangeObjectPredicate::Type(type_phrase))
}

/// Whether a type phrase names a spell ("saga spell", "creature or enchantment spell").
fn names_spell_phrase(phrase: &str) -> bool {
    all_consuming(terminated(
        take_until::<_, _, OracleError<'_>>(" spell"),
        tag(" spell"),
    ))
    .parse(phrase)
    .is_ok()
}

/// CR 202.3 + CR 608.2c: the owner's noun surfaces. Mana value
/// ([`ReferentSurface::NounManaValue`]): "that spell's mana value was N or less" / "that
/// permanent's mana value was N or less" / "that spell has mana value N or greater" / "that
/// card has mana value N or less". Copula ([`ReferentSurface::SpellCopula`], CR 608.2c +
/// CR 603.2): "that spell is a Lesson" (Toph, Hardheaded Teacher) / "that spell was all
/// colors" (Jenson Carthalion, Druid Exile). `that permanent` reads the earlier instruction's
/// declared target (the P/T threshold family's binding guard applies); `that card` reads the
/// same target chain, which in its dig/reveal class names the selected card (`ParentTarget`);
/// `that spell` binds through [`spell_referent_scope`].
fn parse_referent_noun_condition_text(
    text: &str,
    ctx: &ParseContext,
) -> Option<(AbilityCondition, LeadingConditionRoute)> {
    let lower = text.trim().trim_end_matches('.').to_ascii_lowercase();
    let (_, clause) = all_consuming(alt((
        |input| parse_referent_predicate(input, ReferentSurface::NounManaValue),
        |input| parse_referent_predicate(input, ReferentSurface::SpellCopula),
    )))
    .parse(lower.as_str())
    .ok()?;
    let subject = match clause.noun? {
        ReferentNoun::Spell => spell_referent_scope(ctx),
        ReferentNoun::Object | ReferentNoun::Card => ObjectScope::Target,
    };
    // The binding guard of the threshold route protects the `Target` reading (the condition
    // reads the gated node's own first object target); an event-object reading has no such
    // hazard — a node declaring its own target can still gate on the event spell.
    let route = match subject {
        ObjectScope::Target => LeadingConditionRoute::TargetPtThreshold,
        ObjectScope::Source
        | ObjectScope::Recipient
        | ObjectScope::EventSource
        | ObjectScope::CostPaidObject
        | ObjectScope::Anaphoric
        | ObjectScope::Demonstrative
        | ObjectScope::AmassedArmy
        | ObjectScope::EventTarget
        | ObjectScope::OtherRevealedCard
        | ObjectScope::OwnedLinkedExileCard
        | ObjectScope::BatchSource
        | ObjectScope::RingBearer
        | ObjectScope::ChainRootTarget
        | ObjectScope::GrantingObject
        | ObjectScope::SpecificObject { .. } => LeadingConditionRoute::General,
    };
    Some((lower_referent_clause(clause, subject), route))
}

/// CR 608.2c + CR 400.7: target-anaphoric reflexive object-property gate — the
/// rider condition for the "removal/bounce/damage, then conditional bonus"
/// class ("it was dealt damage this turn", "it had mana value 3 or less", "that
/// creature had power 2 or less", "that creature is attacking"). Composes three
/// orthogonal axes:
///
///   - subject: `it` / `that creature` / `that permanent` / `that card`
///     (`parse_target_anaphoric_subject`)
///   - tense + polarity: `parse_target_anaphoric_tense_polarity` — past forms
///     (`was`/`had`) set the LKI hint; a pin determines the actual read (CR 608.2h).
///   - predicate: a parameterized `FilterProp` axis
///     (`parse_reflexive_object_property`).
///
/// Emits `TargetMatchesFilter` (wrapped in `Not` when negated) resolving against
/// the resolving ability's first object target.
fn parse_target_reflexive_property_condition(
    input: &str,
) -> super::super::oracle_nom::error::OracleResult<'_, AbilityCondition> {
    parse_referent_condition(input, ReferentSurface::Reflexive)
}

fn parse_target_reflexive_property_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.trim().trim_end_matches('.').to_ascii_lowercase();
    let parsed = all_consuming(parse_target_reflexive_property_condition)
        .parse(lower.as_str())
        .ok()
        .map(|(_, c)| c);
    parsed
}

/// CR 208.1: threshold grammar — `exactly N` → `EQ`, else `N or less` /
/// `N or greater` via the shared `parse_or_threshold` building block. The
/// equality leaf mirrors the proven `exactly N` → `EQ` form in oracle_nom's
/// `parse_hand_size_predicate`; `parse_or_threshold` has no such leaf, so it is
/// added here as a parameterizing prefix rather than a new variant.
fn parse_threshold_with_exactly(input: &str) -> OracleResult<'_, (Comparator, i32)> {
    if let Ok((rest, n)) = preceded(
        tag::<_, _, OracleError<'_>>("exactly "),
        nom_primitives::parse_number,
    )
    .parse(input)
    {
        return Ok((rest, (Comparator::EQ, n as i32)));
    }
    parse_or_threshold(input)
}

/// CR 115.1 + CR 208.1 + CR 608.2c: target-anaphoric power/toughness threshold
/// — two semantically identical surface forms of "the earlier instruction's
/// target has <stat> <threshold>":
///   - possessive "that creature's power is 2 or less" / "that permanent's
///     toughness is exactly N" (Depressurize, Gore Vassal, Reptilian Recruiter's
///     first disjunct);
///   - present-tense possession "that creature has power 4 or greater" /
///     "that permanent has toughness 6 or greater" (Strider, Ranger of the North;
///     Dormant Grove; Yavimaya Bloomsage).
///
/// Neither form is reached by `parse_target_reflexive_property_condition`: its
/// predicate parser rejects the possessive form's leading "is", and its tense
/// parser has no present-tense " has " arm. The
/// generic `parse_cda_quantity` fallback mis-scopes the possessive form to
/// `Power { CostPaidObject }`. CR 115.1: "that creature" is the ability's first
/// target, so this binds Target scope via `TargetMatchesFilter`, which resolves
/// `ability.targets[0]` and — for subject-based triggers with no chosen target —
/// falls back to the triggering source (see effects/mod.rs). Composes:
///   - subject: `parse_target_demonstrative_subject` (that creature/permanent/card)
///   - possessive `'s ` + stat + linking `is `, or ` has ` + stat
///     (`parse_reflexive_pt_stat`)
///   - threshold: `parse_threshold_with_exactly`.
///
/// Only P/T is on this axis: counter thresholds ("that creature has a +1/+1
/// counter on it") deliberately stay on the target-has gate's fail-closed
/// `Keyword::Unknown` path, since routing them here would also reroute
/// "instead" gates through `lower_instead_condition`.
fn parse_target_pt_threshold_condition(
    input: &str,
) -> super::super::oracle_nom::error::OracleResult<'_, AbilityCondition> {
    parse_referent_condition(input, ReferentSurface::DemonstrativeStat)
}

fn parse_target_pt_threshold_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.trim().trim_end_matches('.').to_ascii_lowercase();
    let parsed = all_consuming(parse_target_pt_threshold_condition)
        .parse(lower.as_str())
        .ok()
        .map(|(_, c)| c);
    parsed
}

/// CR 201.5 + CR 208.1 + CR 608.2c: source-referential "if its/her/his power or
/// toughness is exactly N" — the possessive subject names the ability's own
/// source (Amalia Benavides Aguirre: "destroy all other creatures if its power is
/// exactly 20", CR 201.5). `strip_property_conditional` already owns the
/// "N or less" / "N or greater" thresholds (`CostPaidObject` scope) and returns
/// None only for the equality form, so this fires SOLELY on the `exactly N`
/// equality — the `EQ` guard makes that invariant explicit and keeps it from ever
/// re-scoping a threshold condition a sibling stripper already owns.
fn parse_source_pt_comparison_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.trim().trim_end_matches('.').to_ascii_lowercase();
    let (_, sc) =
        all_consuming(crate::parser::oracle_nom::condition::parse_source_power_toughness_condition)
            .parse(lower.as_str())
            .ok()?;
    match &sc {
        StaticCondition::QuantityComparison {
            comparator: Comparator::EQ,
            ..
        } => static_condition_to_ability_condition(&sc, &mut ParseContext::default()),
        _ => None,
    }
}

/// CR 208.1: Recognize a trailing "if its <stat> is <comparator> ~'s <stat>"
/// whose possessive "its" refers to the trigger's event object, and bridge it to
/// a clause-level `AbilityCondition::QuantityCheck`.
///
/// "its" is anaphoric, so it binds `ObjectScope::EventSource` only when the
/// clause's own object is the event object's demonstrative — "that creature" /
/// "that permanent" (Shelinda, Yevon Acolyte). A clause acting on a chosen
/// target ("return target creature to its owner's hand if its power is less
/// than ~'s power" — Sage-Eye Avengers) declines, because there "its" is the
/// target, not the event object.
fn parse_event_object_pt_vs_source_condition_text(
    effect_lower: &str,
    condition_text: &str,
) -> Option<AbilityCondition> {
    let acts_on_event_object = ["that creature", "that permanent"]
        .into_iter()
        .any(|phrase| nom_primitives::scan_contains(effect_lower, phrase));
    if !acts_on_event_object {
        return None;
    }
    let lower = condition_text
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let (_, sc) = all_consuming(|i| {
        nom_condition::parse_its_pt_vs_source_comparison(i, ObjectScope::EventSource)
    })
    .parse(lower.as_str())
    .ok()?;
    static_condition_to_ability_condition(&sc, &mut ParseContext::default())
}

pub(super) fn try_parse_type_setting(text: &str) -> Option<AbilityDefinition> {
    let lower = text.to_lowercase();
    let lower = lower.trim_end_matches('.');

    let (type_name, _) = alt((tag::<_, _, OracleError<'_>>("it's a "), tag("it's an ")))
        .parse(lower)
        .ok()?;

    let type_name = type_name.trim();
    let capitalized = format!("{}{}", type_name[..1].to_uppercase(), &type_name[1..]);
    CoreType::from_str(&capitalized).ok()?;

    let mut remove_types = Vec::new();
    if capitalized != "Creature" {
        remove_types.push("Creature".to_string());
    }

    let effect = Effect::Animate {
        power: None,
        toughness: None,
        types: vec![capitalized],
        remove_types,
        target: TargetFilter::None,
        keywords: vec![],
    };

    let mut def = AbilityDefinition::new(AbilityKind::Spell, effect);
    def = def.duration(Duration::Permanent);
    Some(def)
}

pub(super) fn strip_turn_conditional(text: &str) -> (Option<AbilityCondition>, String) {
    let lower = text.to_lowercase();
    if let Some((negated, rest)) = nom_on_lower(text, &lower, |input| {
        alt((
            value(false, tag("if it's your turn, ")),
            value(true, tag("if it's not your turn, ")),
            value(true, tag("if it isn't your turn, ")),
        ))
        .parse(input)
    }) {
        return (
            Some(maybe_negate(AbilityCondition::IsYourTurn, negated)),
            rest.to_string(),
        );
    }
    (None, text.to_string())
}

/// CR 208.1 + CR 608.2c: strip a trailing "if its power|toughness is <threshold>" or
/// "if it has power|toughness <threshold>" rider. The clause boundary is the only thing
/// decided here: the grammar is the owner's ([`ReferentSurface::ItsStat`]), the binding of the
/// pronoun is [`bind_possessive_it`], and the lowering is [`lower_referent_stat`].
///
/// The former "if that creature was/is a <type>" half is gone: it claimed no clause in the
/// corpus, and the same words are claimed by the router (leading) and the suffix path with an
/// identical AST (`TargetMatchesFilter`, `use_lki` by tense).
pub(super) fn strip_property_conditional(
    text: &str,
    ctx: &ParseContext,
) -> (Option<AbilityCondition>, String) {
    let Some((before, clause)) = parse_trailing_referent(text, |input| {
        parse_referent_predicate(input, ReferentSurface::ItsStat)
    }) else {
        return (None, text.to_string());
    };
    let ReferentPredicate::Stat {
        stat,
        comparator,
        threshold,
    } = clause.predicate
    else {
        return (None, text.to_string());
    };
    let referent = bind_possessive_it(ctx, before);
    match lower_referent_stat(referent, stat, comparator, threshold) {
        Some(condition) => (Some(condition), before.to_string()),
        None => (None, text.to_string()),
    }
}

// `PlayerProperty` / `parse_player_property_keyword` / `player_property_quantity`
// moved to `oracle_nom/quantity.rs` (the shared dynamic-quantity vocabulary
// module, per oracle-parser SKILL §7) once a second and third consumer
// (the player-property leader condition and subject/target predicate)
// joined this one. Called through `nom_quantity::` (imported at the file
// header), not re-declared here — the same convention
// `oracle_nom::condition::parse_unique_property_lead_tail` and
// `oracle_effect::parse_most_property_tail` use.

/// CR 608.2c: Strip a player-property superlative-comparison conditional that
/// gates a chained sub-ability — e.g. Spikeshell Harrier's
/// "if that opponent's speed is greater than each other player's speed, ...".
///
/// Mirrors the #333 `parse_subject_property_superlative_comparison` grammar but
/// emits an `AbilityCondition::QuantityCheck` for a chained sub-ability rather
/// than a `StaticCondition`. The LHS reads the parent object target's
/// controller's property; the RHS aggregates that property over every OTHER
/// player (CR 102.1 + CR 608.2c).
pub(super) fn strip_player_property_superlative_conditional(
    text: &str,
) -> (Option<AbilityCondition>, String) {
    let lower = text.to_lowercase();

    // Leading "if that opponent's " / "if that player's " — connective +
    // player anaphor. The clause text arrives with the conditional as a
    // sentence prefix (CR 608.2c: conditional second effect).
    let Ok((rest, _)) = preceded(
        tag::<_, _, OracleError<'_>>("if that "),
        alt((tag("opponent's "), tag("player's "))),
    )
    .parse(lower.as_str()) else {
        return (None, text.to_string());
    };

    // LHS: "<property> is <comparator phrase>each other player's <property>, "
    let Ok((rest, lhs_property)) = nom_quantity::parse_player_property_keyword(rest) else {
        return (None, text.to_string());
    };
    let Ok((rest, _)) = tag::<_, _, OracleError<'_>>(" is ").parse(rest) else {
        return (None, text.to_string());
    };
    let Ok((rest, (comparator, aggregate))) =
        crate::parser::oracle_nom::condition::parse_superlative_comparator_phrase(rest)
    else {
        return (None, text.to_string());
    };
    let Ok((rest, _)) = alt((
        tag::<_, _, OracleError<'_>>("each other "),
        tag("every other "),
    ))
    .parse(rest) else {
        return (None, text.to_string());
    };
    let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("player's ").parse(rest) else {
        return (None, text.to_string());
    };
    let Ok((rest, rhs_property)) = nom_quantity::parse_player_property_keyword(rest) else {
        return (None, text.to_string());
    };
    // RHS-property guard: the compared properties must match (mirrors the
    // #333 inequality form's RHS guard).
    if lhs_property != rhs_property {
        return (None, text.to_string());
    }
    // Trailing connective ", " separates the condition from the gated effect.
    let Ok((effect_text, _)) =
        preceded(opt(char(',')), tag::<_, _, OracleError<'_>>(" ")).parse(rest)
    else {
        return (None, text.to_string());
    };

    // CR 109.4 + CR 608.2c: LHS = the bounced object's controller's property;
    // RHS = the same property aggregated over every OTHER player.
    let lhs = QuantityExpr::Ref {
        qty: nom_quantity::player_property_quantity(
            lhs_property,
            PlayerScope::ParentObjectTarget {
                possession: crate::types::ability::PossessionAxis::Controller,
            },
        ),
    };
    let rhs = QuantityExpr::Ref {
        qty: nom_quantity::player_property_quantity(
            lhs_property,
            PlayerScope::AllPlayers {
                aggregate,
                exclude: Some(Box::new(PlayerScope::ParentObjectTarget {
                    possession: crate::types::ability::PossessionAxis::Controller,
                })),
            },
        ),
    };

    // The residual body is the gated effect, in original casing.
    let effect_original = text[text.len() - effect_text.len()..].to_string();
    (
        Some(AbilityCondition::QuantityCheck {
            lhs,
            comparator,
            rhs,
        }),
        effect_original,
    )
}

/// Outcome of [`strip_target_comparative_pt_conditional`].
#[derive(Debug, Clone, PartialEq)]
pub(super) enum ComparativePtGate {
    /// The clause is not an "if that creature has greater|less <stat> than ~," gate.
    NotOwned,
    /// The gate parsed and its "that creature" anaphor has a target referent.
    Parsed {
        condition: Box<AbilityCondition>,
        body: String,
    },
    /// The gate parsed, but no earlier clause declares the object target the
    /// anaphor would read — fail closed rather than bind a guess.
    Unbound,
}

/// CR 208.1 + CR 608.2c + CR 608.2h: Strip a leading "if that creature|permanent
/// has greater|less <stat> than ~, " gate and bridge it to a clause-level
/// `AbilityCondition::QuantityCheck` comparing the TARGET's stat with the
/// source's (Conformer Shuriken: "tap target creature defending player
/// controls. If that creature has greater power than this creature, put a
/// number of +1/+1 counters on this creature equal to the difference."). The
/// typed comparison is what lets the clause-level difference bind in
/// `parse_effect_chain_ir` resolve "the difference" to its two operands.
///
/// "that creature" reads `ObjectScope::Target` — the object target an earlier
/// clause of the same ability declared (the same slot `TargetHasKeywordInstead`
/// reads for the sibling "if that creature has <keyword>" gate).
/// `antecedent_is_target` says whether the immediately preceding clause announced
/// that target as its single object target (the gate's producer); the caller
/// then marks the gated clause's `Target` reads as that announcement
/// (`TargetReadOrigin::ParentAnnouncement`). Without one the gate is `Unbound`
/// and the caller fails closed.
pub(super) fn strip_target_comparative_pt_conditional(
    text: &str,
    antecedent_is_target: bool,
) -> ComparativePtGate {
    let lower = text.to_lowercase();
    type E<'a> = OracleError<'a>;
    let parsed = nom_on_lower(text, &lower, |i| {
        let (i, _) = tag::<_, _, E>("if ").parse(i)?;
        let (i, _) = alt((tag::<_, _, E>("that creature "), tag("that permanent "))).parse(i)?;
        let (i, condition) =
            nom_condition::parse_has_comparative_pt_vs_source(i, ObjectScope::Target)?;
        let (i, _) = tag::<_, _, E>(", ").parse(i)?;
        Ok((i, condition))
    });
    let Some((static_condition, body)) = parsed else {
        return ComparativePtGate::NotOwned;
    };
    if !antecedent_is_target {
        return ComparativePtGate::Unbound;
    }
    match static_condition_to_ability_condition(&static_condition, &mut ParseContext::default()) {
        Some(condition) => ComparativePtGate::Parsed {
            condition: Box::new(condition),
            body: body.trim().to_string(),
        },
        None => ComparativePtGate::NotOwned,
    }
}

/// Outcome of [`strip_target_keyword_instead`].
#[derive(Debug, Clone, PartialEq)]
pub(super) enum KeywordConditionStrip {
    /// The clause is not an "if that creature|permanent has <words>," gate.
    NotOwned,
    /// The gate names a real keyword.
    Parsed {
        condition: Box<AbilityCondition>,
        body: String,
    },
    /// The gate's words are not a keyword (`Keyword::Unknown`): a counter
    /// threshold or other predicate this stripper cannot type. (Fixed-N
    /// power/toughness thresholds are claimed upstream by
    /// `parse_target_pt_threshold_condition`.)
    UnknownKeyword,
}

/// CR 608.2c + CR 122.1b: Parse "if that creature has <keyword>[ and ~ doesn't], <effect>".
///
/// The optional " and ~ doesn't" conjunct (Super-Adaptoid: "If that creature
/// has haste and Super-Adaptoid doesn't, put a haste counter on
/// Super-Adaptoid") yields a compound `And([TargetHasKeywordInstead,
/// SourceLacksKeyword])` so the keyword counter is only placed when the target
/// HAS the keyword AND the source LACKS it. Without the conjunct (Toxic riders:
/// "if that creature has toxic, draw a card") it stays a bare
/// `TargetHasKeywordInstead`. The keyword is captured up to the next " and " /
/// "," / "; " boundary and lowered through `Keyword::from_str`, so both
/// evergreen keywords and parameterized-but-bare keywords (Toxic) are
/// recognized — and the prose "and ~ doesn't" tail is never folded into the
/// keyword name (a bare `split_once(", ")` captured "haste and ~ doesn't" as
/// one `Unknown` keyword). Building block for the whole "if that creature has
/// KW [and ~ doesn't], …" class, not a single card.
pub(super) fn strip_target_keyword_instead(text: &str) -> KeywordConditionStrip {
    let lower = text.to_lowercase();
    type E<'a> = OracleError<'a>;
    let parsed = nom_on_lower(text, &lower, |i| {
        let (i, _) = alt((
            tag::<_, _, E>("if that creature has "),
            tag("if that permanent has "),
        ))
        .parse(i)?;
        // The keyword name runs up to the first of " and " (the lack conjunct),
        // "," / "; " (the effect connective). `alt` of three terminators keeps
        // the captured span to the keyword word(s) only.
        let (i, keyword_str) = alt((
            terminated(take_until(" and "), peek(tag::<_, _, E>(" and "))),
            terminated(take_until(", "), peek(tag(", "))),
            terminated(take_until("; "), peek(tag("; "))),
        ))
        .parse(i)?;
        // CR 122.1b: `Keyword::from_str` is infallible — an unrecognized phrase
        // (a counter gate such as "a +1/+1 counter on it") becomes
        // `Keyword::Unknown`. The runtime check for this gate is `has_keyword`,
        // which such prose can never satisfy, so an `Unknown` gate would be
        // silently inert while reading as supported. No condition is built for
        // it; once the rest of the gate grammar matches, the caller receives
        // `UnknownKeyword` and fails the clause closed (Bring Low, Urdnan)
        // instead. Fixed-N power/toughness thresholds never reach here in the
        // chunk loop: they are claimed upstream by
        // `parse_target_pt_threshold_condition`.
        let keyword = super::super::oracle_keyword::parse_oracle_keyword_from_str(keyword_str)
            .filter(|keyword| !matches!(keyword, Keyword::Unknown(_)));
        // Optional " and ~ doesn't" lack conjunct (Super-Adaptoid class). `~` is
        // the normalized card name; the bare anaphora forms cover un-normalized
        // text.
        let (i, source_lacks) = opt((
            tag(" and "),
            alt((
                tag::<_, _, E>("~"),
                tag("this creature"),
                tag("this permanent"),
                tag("it"),
            )),
            tag(" doesn't"),
        ))
        .parse(i)
        .map(|(rest, matched)| (rest, matched.is_some()))?;
        // Connective ", " (optionally "; ") separates condition from the effect.
        let (i, _) = alt((tag(", "), tag("; "))).parse(i)?;
        let condition = keyword.map(|keyword| {
            if source_lacks {
                AbilityCondition::And {
                    conditions: vec![
                        AbilityCondition::TargetHasKeywordInstead {
                            keyword: keyword.clone(),
                        },
                        AbilityCondition::SourceLacksKeyword { keyword },
                    ],
                }
            } else {
                AbilityCondition::TargetHasKeywordInstead { keyword }
            }
        });
        Ok((i, condition))
    });
    let Some((condition, body)) = parsed else {
        return KeywordConditionStrip::NotOwned;
    };
    let Some(condition) = condition else {
        return KeywordConditionStrip::UnknownKeyword;
    };
    let body = body.trim();
    // Structural cleanup of the already-extracted effect body (drop the
    // trailing "instead" override marker and the leading "it " pronoun), not
    // parsing dispatch — the condition has already been parsed above.
    let body = body.strip_suffix(" instead.").unwrap_or(body); // allow-noncombinator: effect-body suffix cleanup
    let body = body.strip_suffix(" instead").unwrap_or(body); // allow-noncombinator: effect-body suffix cleanup
    let body = body.strip_prefix("it ").unwrap_or(body); // allow-noncombinator: effect-body pronoun cleanup
    KeywordConditionStrip::Parsed {
        condition: Box::new(condition),
        body: body.to_string(),
    }
}

fn parse_counter_threshold(text: &str) -> Option<(Comparator, i32, Option<CounterType>, usize)> {
    let original_len = text.len();

    fn parse_counter_on_suffix(after_type: &str) -> Option<&str> {
        let (after_counter, _) = alt((tag::<_, _, OracleError<'_>>("counters"), tag("counter")))
            .parse(after_type)
            .ok()?;
        let (after_on, _) = alt((tag::<_, _, OracleError<'_>>("on it"), tag("on this")))
            .parse(after_counter.trim_start())
            .ok()?;
        Some(after_on)
    }

    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("no ").parse(text) {
        // CR 122.1 + CR 122.1b: shared counter-type combinator handles
        // multi-word keyword counter names.
        if let Ok((after_type, counter_type)) = nom_primitives::parse_counter_type_typed(rest) {
            let after_type = after_type.trim_start();
            if let Some(after_on) = parse_counter_on_suffix(after_type) {
                let consumed = original_len - after_on.len();
                return Some((Comparator::EQ, 0, Some(counter_type), consumed));
            }
        }
        // CR 122.1: UNTYPED "no counters on it" — the gate is on the TOTAL count
        // of counters of any kind, mirroring the untyped positive branch below.
        // Polarity note: `no` is expressed DIRECTLY as `EQ 0`, never as a `Not`
        // wrapper around a positive predicate, so a caller that also carries a
        // verb negation ("didn't have no counters") can recognize the double
        // negative instead of silently inverting twice.
        if let Some(after_on) = parse_counter_on_suffix(rest) {
            let consumed = original_len - after_on.len();
            return Some((Comparator::EQ, 0, None, consumed));
        }
        return None;
    }

    // CR 107.1 + CR 122.1: strict inequalities ("fewer than two counters on it",
    // "more than two +1/+1 counters on it"). Routed through the single
    // comparator-prefix authority in `oracle_nom::condition` rather than a
    // reduced local grammar, so this past-tense route supports exactly the
    // bounds the present-tense route does. Placed before the article and
    // numeric branches, whose `parse_number` would fail on "fewer"/"more".
    if let Ok((rest, comparator)) =
        crate::parser::oracle_nom::condition::parse_strict_comparator_prefix(text)
    {
        if let Ok((after_n, n)) = nom_primitives::parse_number(rest) {
            let after_n = after_n.trim_start();
            if let Ok((after_type, counter_type)) =
                nom_primitives::parse_counter_type_typed(after_n)
            {
                if let Some(after_on) = parse_counter_on_suffix(after_type.trim_start()) {
                    let consumed = original_len - after_on.len();
                    return Some((comparator, n as i32, Some(counter_type), consumed));
                }
            }
            // UNTYPED strict form — the gate is on the TOTAL counter count.
            if let Some(after_on) = parse_counter_on_suffix(after_n) {
                let consumed = original_len - after_on.len();
                return Some((comparator, n as i32, None, consumed));
            }
        }
        return None;
    }

    // CR 122.1 + CR 122.1a: an indefinite "a [type] counter" means one or more (>= 1).
    // Placed before the numeric branch, whose `parse_number` fails fast on the
    // article "a"/"an" (Oblivion's Hunger: "a +1/+1 counter on it").
    if let Ok((rest, _)) = nom_primitives::parse_article(text) {
        if let Ok((after_type, counter_type)) = nom_primitives::parse_counter_type_typed(rest) {
            let after_type = after_type.trim_start();
            if let Some(after_on) = parse_counter_on_suffix(after_type) {
                let consumed = original_len - after_on.len();
                return Some((Comparator::GE, 1, Some(counter_type), consumed));
            }
        }
    }

    // CR 122.1: "counters on it" with NO kind named — the gate is on the TOTAL
    // count of counters, any kind (Dismantle ruling 3: "It doesn't matter what
    // kind of counters ... had on it, only how many"). Tried before the typed
    // branches would otherwise require a number/article; a bare plural/singular
    // "counter(s)" noun with no leading quantifier means "one or more" (>= 1),
    // mirroring the "a [type] counter" branch above but with no kind at all.
    if let Some(after_on) = parse_counter_on_suffix(text) {
        let consumed = original_len - after_on.len();
        return Some((Comparator::GE, 1, None, consumed));
    }

    let (rest, threshold) = nom_primitives::parse_number.parse(text).ok()?;
    let rest = rest.trim_start();
    type E<'a> = OracleError<'a>;
    let (rest, comparator) = alt((
        value(Comparator::GE, tag::<_, _, E>("or more ")),
        value(Comparator::LE, tag("or fewer ")),
    ))
    .parse(rest)
    .ok()?;

    // CR 122.1 + CR 122.1b: shared counter-type combinator handles multi-word
    // keyword counter names (e.g. "double strike").
    let (after_type, counter_type) = nom_primitives::parse_counter_type_typed(rest).ok()?;
    let after_type = after_type.trim_start();
    let after_on = parse_counter_on_suffix(after_type)?;
    let consumed = original_len - after_on.len();
    Some((comparator, threshold as i32, Some(counter_type), consumed))
}

fn build_counter_condition(
    comparator: Comparator,
    threshold: i32,
    counter_type: Option<CounterType>,
    scope: ObjectScope,
) -> AbilityCondition {
    AbilityCondition::QuantityCheck {
        lhs: QuantityExpr::Ref {
            qty: QuantityRef::CountersOn {
                scope,
                counter_type,
            },
        },
        comparator,
        rhs: QuantityExpr::Fixed { value: threshold },
    }
}

/// CR 113.7a + CR 608.2h: Read the exiled source's last-known counters
/// once the activated body has established the source as the antecedent.
pub(super) fn parse_exiled_source_counter_guard(text: &str) -> Option<(AbilityCondition, String)> {
    let (fragment, body) = split_leading_conditional(text)?;
    let lower = fragment.to_ascii_lowercase();
    let predicate = parse_leading_conditional_prefix(&lower)?;
    let (threshold, _) = tag::<_, _, OracleError<'_>>("it had ")
        .parse(predicate)
        .ok()?;
    let (comparator, count, counter_type, consumed) = parse_counter_threshold(threshold)?;
    if comparator != Comparator::GE || counter_type.is_none() || consumed != threshold.len() {
        return None;
    }
    // The general threshold grammar also admits "on this"; a bare source
    // anaphor here repeats "it".
    nom_primitives::scan_last_at_word_boundaries(threshold, |input| {
        all_consuming(tag("on it")).parse(input)
    })?;
    Some((
        build_counter_condition(comparator, count, counter_type, ObjectScope::Source),
        body,
    ))
}

/// CR 608.2h: expose the `QuantityRef` a leading counter-threshold gate
/// measures, so the effect-clause loop can bind a bare "that many" count
/// placeholder to it (Dismantle: "If that artifact had counters on it, put
/// THAT MANY ... counters ..."). Sibling of `difference_expr` (which extracts a
/// two-operand difference) — this returns the single counter-gate operand.
pub(super) fn counter_gate_qty(cond: &AbilityCondition) -> Option<&QuantityRef> {
    match cond {
        AbilityCondition::QuantityCheck {
            lhs:
                QuantityExpr::Ref {
                    qty: qty @ QuantityRef::CountersOn { .. },
                },
            ..
        } => Some(qty),
        AbilityCondition::Not { condition } => counter_gate_qty(condition),
        AbilityCondition::ConditionInstead { inner } => counter_gate_qty(inner),
        _ => None,
    }
}

/// Typed context for [`strip_counter_conditional`].
///
/// Replaces the former bare `in_trigger: bool` parameter. The two facts the
/// grammar needs — "are we inside a trigger body" and "did that trigger head
/// PROVE a zone-change pair" — are not independent: zone-change authority only
/// exists inside a trigger body. Modelling them as a bool beside an `Option`
/// would admit the impossible state (outside a trigger, yet carrying an
/// established pair), so they are one enum instead.
pub(super) enum CounterConditionalContext {
    /// No enclosing trigger body. The demonstrative subject set ("that creature
    /// has …") names the spell's target here, not an event object.
    OutsideTrigger,
    /// Inside a trigger body. `zone_change` carries the enclosing head's PROVEN
    /// pair when it proved one (CR 603.10 + CR 400.7 + CR 122.2), and is empty
    /// for every trigger whose head does not prove a zone change.
    TriggerBody {
        zone_change: TriggerZoneChangeProvenance,
    },
}

impl CounterConditionalContext {
    /// Whether this clause is being parsed inside a trigger body. Gates the
    /// demonstrative ("that creature has …") subject set.
    pub(super) fn in_trigger(&self) -> bool {
        matches!(self, Self::TriggerBody { .. })
    }

    /// The enclosing trigger head's proven `(origin, destination)` pair, or
    /// `None` outside a trigger body or when the head proved nothing.
    pub(super) fn zone_change_pair(&self) -> Option<(Zone, Zone)> {
        match self {
            Self::OutsideTrigger => None,
            Self::TriggerBody { zone_change, .. } => zone_change.as_pair(),
        }
    }

    /// Derive from the live parse context. Ordinary `Clone` on `ParseContext`
    /// continues the same body, so whatever authority `ctx` holds here is the
    /// authority this clause may use.
    pub(super) fn from_parse_context(ctx: &ParseContext) -> Self {
        if ctx.in_trigger {
            Self::TriggerBody {
                zone_change: ctx.trigger_zone_change.clone(),
            }
        } else {
            Self::OutsideTrigger
        }
    }

    /// A clause parsed with no enclosing trigger and no zone-change authority.
    #[cfg(test)]
    pub(super) fn standalone() -> Self {
        Self::OutsideTrigger
    }

    /// A trigger-body clause whose enclosing trigger head PROVED `origin` →
    /// `destination`.
    #[cfg(test)]
    pub(super) fn in_trigger_zone_change(origin: Zone, destination: Zone) -> Self {
        Self::TriggerBody {
            zone_change: TriggerZoneChangeProvenance::established(origin, destination),
        }
    }
}

/// CR 608.2c: the possession verb of a trigger-body PAST-tense counter
/// predicate. `true` is explicit verb negation ("didn't have"), which wraps the
/// positive predicate in `AbilityCondition::Not`; the quantifier `no` is NOT
/// routed through here — it is expressed directly as `EQ 0` by
/// `parse_counter_threshold`, so the two negation axes stay distinguishable.
fn parse_past_counter_possession_verb(input: &str) -> OracleResult<'_, bool> {
    alt((
        value(false, tag("had ")),
        value(
            true,
            alt((
                tag("didn't have "),
                tag("didn’t have "),
                tag("did not have "),
            )),
        ),
    ))
    .parse(input)
}

/// CR 122.2 + CR 400.7 + CR 603.10 + CR 608.2h: build the trigger-body
/// past-tense counter gate against the zone-change event object.
///
/// CR 122.2 makes the counters cease to exist the instant the object changes
/// zones, so the predicate can only be answered from last-known information;
/// `ZoneChangeObjectMatchesFilter` is the condition that reads it (via
/// `game::filter::matches_zone_change_event_object_filter`, which answers
/// `FilterProp::Counters` off `state.lki_cache` for a record-backed event).
fn build_zone_change_past_counter_condition(
    origin: Zone,
    destination: Zone,
    counter_type: Option<CounterType>,
    comparator: Comparator,
    threshold: i32,
    verb_negated: bool,
) -> AbilityCondition {
    maybe_negate(
        AbilityCondition::ZoneChangeObjectMatchesFilter {
            origin: Some(origin),
            destination,
            filter: TargetFilter::Typed(TypedFilter::default().properties(vec![
                FilterProp::Counters {
                    counters: counter_type.map_or(CounterMatch::Any, CounterMatch::OfType),
                    comparator,
                    count: QuantityExpr::Fixed { value: threshold },
                },
            ])),
        },
        verb_negated,
    )
}

/// CR 608.2c + CR 122.1: the counter kind a condition counts on the ability
/// SOURCE ("if there are three or more promotion counters on her" →
/// `promotion`), which a later counter anaphor in the same instruction ("remove
/// those counters") refers back to. `None` for a condition that counts no typed
/// source counters — including an any-kind count ("three or more counters on
/// it"), whose anaphor already means every kind.
pub(super) fn source_counter_kind_counted_by(condition: &AbilityCondition) -> Option<CounterType> {
    match condition {
        AbilityCondition::QuantityCheck {
            lhs:
                QuantityExpr::Ref {
                    qty:
                        QuantityRef::CountersOn {
                            scope: ObjectScope::Source,
                            counter_type: Some(counter_type),
                        },
                },
            ..
        } => Some(counter_type.clone()),
        AbilityCondition::And { conditions } => {
            conditions.iter().find_map(source_counter_kind_counted_by)
        }
        _ => None,
    }
}

pub(super) fn strip_counter_conditional(
    text: &str,
    ctx: CounterConditionalContext,
) -> (Option<AbilityCondition>, String) {
    let in_trigger = ctx.in_trigger();
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);

    // Leading form: "if it has [N] [type] counter[s] on it, [effect]". The
    // subject here is ALWAYS the source ("it"); the demonstrative "that
    // creature"/"that permanent"/"that card" is deliberately NOT offered in the
    // leading position. A sentence-initial "If that creature has … counter …,
    // [source] deals N … instead" belongs to the target-gated *replacement*
    // class (Bring Low, Urdnan), whose counter gate is not a keyword, so
    // `strip_target_keyword_instead` fails it closed (see the CR 122.1b note
    // there). Offering the demonstrative here would GATE OUT that owner and
    // over-accept those cards into a false-green additive `DealDamage` sibling
    // (the "instead" is a replacement, not additive). Fixed-N P/T thresholds
    // are claimed upstream by `parse_target_pt_threshold_condition`.
    // CR 115.1's demonstrative-as-target is honored only in the trailing form
    // below, where the leading-space needle can't collide with that class.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("if it has ").parse(lower.as_str()) {
        if let Some((comparator, threshold, counter_type, consumed)) = parse_counter_threshold(rest)
        {
            let after = rest[consumed..].trim_start();
            // allow-noncombinator: comma cleanup on the already-parsed remainder (the condition is parsed; not dispatch)
            let after = after.strip_prefix(',').unwrap_or(after).trim_start();
            let offset = text.len() - after.len();
            return (
                Some(build_counter_condition(
                    comparator,
                    threshold,
                    counter_type,
                    ObjectScope::Source,
                )),
                text[offset..].to_string(),
            );
        }
    }

    // CR 608.2c + CR 400.7: leading, PAST-tense EXPLICIT-DEMONSTRATIVE — "If that
    // <permanent> had counter(s) on it, [additive effect]". Distinct from the
    // present-tense "if that creature has ... counter ..., ... instead"
    // REPLACEMENT class handled above (Bring Low, Urdnan): this branch
    // fires only on past tense `had` AND only when the residual body is additive
    // (carries no standalone "instead" token anywhere). The subject is the
    // chain-root SPELL's target, read live-or-LKI at resolution
    // (ObjectScope::ChainRootTarget) — CR 122.2 (counters cease to exist on zone
    // change) + CR 400.7 (LKI) + CR 702.12b (an indestructible/undestroyed target
    // still has its live counters read). Mirrors `strip_mana_value_conditional`'s
    // leading past-tense branch.
    //
    // Deliberately carries ONLY the four explicit demonstratives — NOT a bare
    // "if it had ". The only card the bare form reaches today is Lost Isle
    // Calling (JUD), an ACTIVATED ability whose "it" is the exiled SOURCE
    // enchantment (ObjectScope::Source + LKI, CR 113.7a), not a spell target;
    // `chain_root_targets` is stamped only in `finalize_cast` (the spell path)
    // and is empty for an activated ability, so routing that form here would
    // gate its "take an extra turn" rider on an always-false `0 >= 7`. A future
    // *spell* "Destroy target X. If it had counters…" (bare "it") would need
    // "if it had " routed here ONLY under a spell-cast guard — out of scope now.
    if !in_trigger {
        let mut leading = alt((
            tag::<_, _, OracleError<'_>>("if that artifact had "),
            tag("if that permanent had "),
            tag("if that creature had "),
            tag("if that card had "),
        ));
        if let Ok((rest, _)) = leading.parse(lower.as_str()) {
            if let Some((comparator, threshold, counter_type, consumed)) =
                parse_counter_threshold(rest)
            {
                let after = rest[consumed..].trim_start();
                // allow-noncombinator: comma cleanup on the already-parsed remainder (the condition is parsed; not dispatch)
                let after = after.strip_prefix(',').unwrap_or(after).trim_start();
                // Replacement-collision guard: scan the WHOLE residual body for a
                // standalone `instead` token (word-boundary), not just a suffix
                // match — a "... had a +1/+1 counter on it, ~ deals 5 damage to it
                // instead" sentence must fall through to the replacement rider
                // (`strip_target_keyword_instead`), not be captured here as a
                // false-green additive effect. No corpus card needs the
                // whole-body scan today (the replacement-class cards above are
                // all present-tense `has`), but it removes a residual robustness
                // assumption for free. Post-parse residue, not parsing dispatch.
                let body_has_instead = nom_primitives::scan_at_word_boundaries(
                    after.trim_end().trim_end_matches('.'),
                    tag::<_, _, OracleError<'_>>("instead"),
                )
                .is_some();
                if !body_has_instead {
                    let offset = text.len() - after.len();
                    return (
                        Some(build_counter_condition(
                            comparator,
                            threshold,
                            counter_type,
                            ObjectScope::ChainRootTarget,
                        )),
                        text[offset..].to_string(),
                    );
                }
            }
        }
    }

    // CR 608.2c + CR 603.10 + CR 608.2h + CR 122.2 + CR 400.7: trailing,
    // PAST-tense, EVENT-OBJECT form — "[effect] if it had [no] [N] [type]
    // counter(s) on it" inside a trigger body whose head PROVED a zone change
    // (Bogardan Phoenix's "exile it if it had a death counter on it").
    //
    // This is NOT a CR 603.4 intervening-if: the `if` follows an instruction, so
    // CR 603.4's "immediately follows the trigger condition" clause does not
    // apply and the gate is ordinary CR 608.2c resolution text. `oracle_trigger`
    // declines to hoist exactly this shape when an `Otherwise` branch follows.
    //
    // GATED on proven provenance: without an enclosing zone-change event there is
    // nothing for `ZoneChangeObjectMatchesFilter` to read, so the clause must
    // stay an honest gap rather than emit an always-false gate. The provenance is
    // reset by default on every derived context (`TriggerZoneChangeProvenance`),
    // so delayed (CR 603.7), reflexive (CR 603.12) and probe sub-parses decline
    // here by construction.
    if let Some((origin, destination)) = ctx.zone_change_pair() {
        if let Some((before, after)) = tp.rsplit_around(" if it ") {
            if let Ok((body, verb_negated)) = parse_past_counter_possession_verb(after.lower) {
                if let Some((comparator, threshold, counter_type, consumed)) =
                    parse_counter_threshold(body)
                {
                    let remaining = body[consumed..].trim();
                    // "didn't have no counters" is a double negative with no
                    // printed analogue; reject rather than invert twice.
                    let double_negative =
                        verb_negated && matches!(comparator, Comparator::EQ) && threshold == 0;
                    if (remaining.is_empty() || remaining == ".") && !double_negative {
                        return (
                            Some(build_zone_change_past_counter_condition(
                                origin,
                                destination,
                                counter_type,
                                comparator,
                                threshold,
                                verb_negated,
                            )),
                            before.original.trim_end_matches('.').trim().to_string(),
                        );
                    }
                }
            }
        }
    }

    // Trailing form: "[effect] if {subject} has [N] [type] counter[s] on it".
    // "it" is always offered; the demonstrative "that creature"/"that permanent"/
    // "that card" only in non-trigger context (CR 115.1: the spell's target).
    // NOTE: the bare-untyped-noun branch added to `parse_counter_threshold`
    // (above, for Dismantle's "counters on it" with no kind named) is a shared
    // authority every caller below inherits too. Corpus swept: zero cards use an
    // untyped present-tense "has counters on it" gate, so this widening's blast
    // radius is empty in practice; a regression would surface as a THIRD card's
    // `card-data.json` entry changing (see the card-data diff-scope check).
    let mut subjects: Vec<(&str, ObjectScope)> = vec![(" if it has ", ObjectScope::Source)];
    if !in_trigger {
        subjects.push((" if that creature has ", ObjectScope::Target));
        subjects.push((" if that permanent has ", ObjectScope::Target));
        subjects.push((" if that card has ", ObjectScope::Target));
    }
    for (needle, scope) in subjects {
        if let Some((before, after)) = tp.rsplit_around(needle) {
            if let Some((comparator, threshold, counter_type, consumed)) =
                parse_counter_threshold(after.lower)
            {
                let remaining = after.lower[consumed..].trim();
                if remaining.is_empty() || remaining == "." {
                    return (
                        Some(build_counter_condition(
                            comparator,
                            threshold,
                            counter_type,
                            scope,
                        )),
                        before.original.trim_end_matches('.').trim().to_string(),
                    );
                }
            }
        }
    }

    (None, text.to_string())
}

/// CR 202.3 + CR 608.2c: Strip trailing "if it has mana value N or less/greater" from
/// effect text. Returns a `TargetMatchesFilter` condition with `CmcLE`/`CmcGE` property.
/// Handles the class of cards that conditionally apply effects based on target mana value
/// (Fatal Push, Anoint with Affliction, Angrath, Cosmic Rebirth, etc.).
pub(super) fn strip_mana_value_conditional(text: &str) -> (Option<AbilityCondition>, String) {
    // Leading "If its mana value was N or less/greater, [effect]" (LKI hint),
    // "If it has mana value N or less/greater, [effect]" (no hint), and the
    // subject-verb dynamic form "If it has mana value <comparator> <quantity>,
    // [effect]" (Anchor to Reality).
    // CR 608.2h: either tense can read a pinned exit snapshot if the object left.
    if let Ok((tail, _)) = tag_no_case::<_, _, OracleError<'_>>("if ").parse(text) {
        let lower = tail.to_lowercase();
        // Fixed thresholds first, then the dynamic surface. The dynamic attempt
        // is gated on the "it has mana value " prefix: leading "its mana value
        // is ..." keeps its established `parse_inner_condition` route (see
        // `ReferentSurface::ManaValueDynamic`) and must not be claimed here.
        let dynamic_licensed = peek(tag::<_, _, OracleError<'_>>("it has mana value "))
            .parse(lower.as_str())
            .is_ok();
        if let Some((rest, clause)) = [
            ReferentSurface::ManaValueFixed,
            ReferentSurface::ManaValueDynamic,
        ]
        .into_iter()
        .filter(|surface| !matches!(surface, ReferentSurface::ManaValueDynamic) || dynamic_licensed)
        .find_map(|surface| {
            let (rest, clause) = parse_referent_predicate(lower.as_str(), surface).ok()?;
            let (rest, _) = preceded(
                multispace0::<_, OracleError<'_>>,
                terminated(tag(","), multispace0),
            )
            .parse(rest)
            .ok()?;
            Some((rest, clause))
        }) {
            let consumed = lower.len() - rest.len();
            return (
                Some(lower_referent_clause(clause, ObjectScope::Target)),
                tail[consumed..].to_string(),
            );
        }
    }

    // Suffix position: "[effect] if its mana value was N or less/greater" / "[effect] if it
    // has mana value N or less/greater" (fixed threshold) and "[effect] if its mana value is
    // less than or equal to [quantity]" (dynamic threshold).
    strip_trailing_target_referent(text, |input| {
        alt((
            |input| parse_referent_predicate(input, ReferentSurface::ManaValueFixed),
            |input| parse_referent_predicate(input, ReferentSurface::ManaValueDynamic),
        ))
        .parse(input)
    })
}

/// CR 608.2c: Strip trailing "if it has the [least|greatest] <property> among
/// <filter>" from a targeted spell effect (Wretched Banquet class).
pub(super) fn strip_superlative_target_conditional(
    text: &str,
) -> (Option<AbilityCondition>, String) {
    let lower = text.to_lowercase();
    let suffix_sep = " if ";
    let mut best: Option<(usize, AbilityCondition)> = None;
    for (idx, _) in lower.match_indices(suffix_sep) {
        let suffix_orig = &text[idx + suffix_sep.len()..];
        let suffix_lower = &lower[idx + suffix_sep.len()..];
        if let Some((condition, rest)) = nom_on_lower(suffix_orig, suffix_lower, |input| {
            terminated(
                parse_spell_target_superlative_suffix,
                (opt(tag(".")), multispace0),
            )
            .parse(input)
        }) {
            if rest.is_empty() {
                best = Some((idx, condition));
            }
        }
    }
    if let Some((split_at, condition)) = best {
        return (
            Some(condition),
            text[..split_at].trim_end_matches('.').trim().to_string(),
        );
    }
    (None, text.to_string())
}

/// CR 608.2c + CR 202.3: Strip a trailing "<instruction> if it has the same
/// <quality> as <object>" rider (Counterbalance, Hisoka, Minamo Sensei) into
/// `AbilityCondition::ObjectsShareQuality`. A sibling of the spell-target
/// gates: it runs under a reflexive "If you do" connector, and "it" names the
/// object the gated instruction acts on. Only single-object references are
/// owned ("the revealed card", a cost-paid object); existential references
/// ("as a permanent", "as a card in your graveyard") are a different
/// condition and are left untouched.
pub(super) fn strip_same_quality_as_conditional(
    text: &str,
    ctx: &ParseContext,
) -> (Option<AbilityCondition>, String) {
    let lower = text.to_lowercase();
    let Some(if_pos) = find_trailing_condition_start(&lower) else {
        return (None, text.to_string());
    };
    let Ok((_, (quality, reference))) = all_consuming(terminated(
        |i| parse_same_quality_as_predicate(i, ctx),
        (opt(tag(".")), multispace0),
    ))
    .parse(&lower[if_pos + " if ".len()..]) else {
        return (None, text.to_string());
    };
    let body = text[..if_pos].trim();
    let Some(subject) = trailing_rider_subject(body, ctx) else {
        return (None, text.to_string());
    };
    (
        Some(AbilityCondition::ObjectsShareQuality {
            subject,
            reference,
            quality,
        }),
        body.to_string(),
    )
}

/// CR 608.2c + CR 202.3: "it has the same <quality> as <object>" — the
/// predicate of a trailing same-quality rider.
fn parse_same_quality_as_predicate<'a>(
    input: &'a str,
    ctx: &ParseContext,
) -> OracleResult<'a, (SharedQuality, TargetFilter)> {
    let (rest, _) = parse_word_bounded(input, "it")?;
    let (rest, _) = tag(" has the same ").parse(rest)?;
    let (rest, quality) = verify(parse_shared_quality, quality_reads_as_the_same).parse(rest)?;
    let (rest, _) = tag(" as ").parse(rest)?;
    let (rest, reference) = parse_same_quality_reference(rest, ctx)?;
    Ok((rest, (quality, reference)))
}

/// CR 201.2a + CR 202.3 + CR 208.1: qualities Oracle text compares with "has
/// the same <quality> as" — each names one value per object (two objects have
/// the same name when they have a name in common). Multi-valued qualities
/// (color, types) are compared with "shares" wording instead.
fn quality_reads_as_the_same(quality: &SharedQuality) -> bool {
    match quality {
        SharedQuality::Name
        | SharedQuality::ManaValue
        | SharedQuality::Power
        | SharedQuality::Toughness
        | SharedQuality::TotalPowerToughness => true,
        SharedQuality::CreatureType
        | SharedQuality::Color
        | SharedQuality::CardType
        | SharedQuality::PermanentType
        | SharedQuality::LandType => false,
    }
}

/// CR 701.20a + CR 608.2k: the closed set of single-object references a
/// same-quality rider compares against. "the revealed card" is the card the
/// ability revealed earlier (`LastRevealed`). A cost participle is the object
/// paid for this ability's cost (`CostPaidObject`) only when the ability's
/// cost has that participle's action: "the discarded card" / "the sacrificed
/// creature" need a discard / sacrifice cost
/// (`ParseContext::current_ability_cost_components`), "the exiled card" a
/// non-self exile cost. Without such a cost the participle names an effect's
/// action and is declined; a triggered ability has no cost, so cost
/// participles are declined there too. A participle is also declined when any
/// other cost payment could write the cost-paid object (see
/// [`is_sole_slot_binding_cost_kind`]). Any other phrase ("that card", "a
/// permanent") is not owned.
fn parse_same_quality_reference<'a>(
    input: &'a str,
    ctx: &ParseContext,
) -> OracleResult<'a, TargetFilter> {
    let cost_paid_reference = |i: &'a str| -> OracleResult<'a, TargetFilter> {
        if ctx.in_trigger {
            return Err(oracle_err(i));
        }
        value(
            TargetFilter::CostPaidObject,
            verify(
                alt((
                    parse_cost_paid_participle_object,
                    value(CostCategory::ExilesCards, |i| {
                        parse_exile_cost_paid_object(i, ctx)
                    }),
                )),
                // Typed `CostCategory` comparison, not text dispatch.
                |kind| is_sole_slot_binding_cost_kind(*kind, ctx),
            ),
        )
        .parse(i)
    };
    alt((
        value(TargetFilter::LastRevealed, tag("the revealed card")),
        cost_paid_reference,
    ))
    .parse(input)
}

/// CR 608.2k: whether this ability's cost has exactly one slot-binding payment
/// component and that component is of kind `kind`, so a cost participle naming
/// that kind has exactly one referent. The shared classification authority is
/// [`ParseContext::sole_slot_binding_cost_kind`], so every cost-paid-object
/// reader agrees on ambiguous costs; this wrapper keeps the existing
/// same-quality call site.
fn is_sole_slot_binding_cost_kind(kind: CostCategory, ctx: &ParseContext) -> bool {
    ctx.sole_slot_binding_cost_kind() == Some(kind)
}

/// CR 608.2c: "it" in a trailing rider names the object the gated instruction
/// acts on — its single-object anaphor verbatim ("that spell" → the trigger's
/// spell), or the instruction's declared target (`ParentTarget`). `None` when
/// the instruction acts on no single object.
fn trailing_rider_subject(effect_text: &str, ctx: &ParseContext) -> Option<TargetFilter> {
    match effect_target_filter(effect_text, ctx)? {
        filter if super::subject::is_single_object_ref(&filter) => Some(filter),
        filter if !filter.is_context_ref() && !matches!(filter, TargetFilter::Any) => {
            Some(TargetFilter::ParentTarget)
        }
        _ => None,
    }
}

/// CR 202.3 + CR 608.2c: "<comparator> <quantity>" tail of a dynamic mana-value
/// threshold ("less than the sacrificed permanent's mana value"). Returns the
/// unconsumed remainder so the leading-"if" entry point can split the guard
/// from the effect at the comma; the suffix entry point enforces full
/// consumption itself (`all_consuming` in `parse_trailing_referent`), so both
/// positions share this one tail.
fn parse_dynamic_mana_value_threshold(text: &str) -> Option<(&str, Comparator, QuantityExpr)> {
    // No trailing-period strip: the remainder is returned to the caller, so
    // stripping here would eat the effect sentence's final period in leading
    // position (and corrupt the caller's consumed-length arithmetic). The
    // suffix entry point strips its own period before calling.
    let text = text.trim();
    let (rest, comparator) = alt((
        value(
            Comparator::LE,
            tag::<_, _, OracleError<'_>>("less than or equal to "),
        ),
        value(Comparator::LT, tag("less than ")),
        value(Comparator::GE, tag("greater than or equal to ")),
        value(Comparator::GT, tag("greater than ")),
        value(Comparator::EQ, tag("equal to ")),
    ))
    .parse(text)
    .ok()?;
    let (rest, qty) = nom_quantity::parse_quantity_ref.parse(rest).ok()?;
    Some((
        rest,
        comparator,
        QuantityExpr::Ref {
            qty: canonicalize_quantity_ref(qty),
        },
    ))
}

pub(super) fn strip_target_supertype_conditional(text: &str) -> (Option<AbilityCondition>, String) {
    // CR 400.7 + CR 608.2c: leading "If that <noun> was <quality>, [effect]"
    // (Molten Rain, Thermokarst, Icequake, Feast of Worms).
    if let Ok((tail, _)) = tag_no_case::<_, _, OracleError<'_>>("if ").parse(text) {
        let lower = tail.to_lowercase();
        if let Ok((rest, clause)) =
            parse_referent_predicate(lower.as_str(), ReferentSurface::PastNounQuality)
        {
            if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>(", ").parse(rest) {
                let consumed = lower.len() - rest.len();
                return (
                    Some(lower_referent_clause(clause, ObjectScope::Target)),
                    tail[consumed..].to_string(),
                );
            }
        }
    }

    strip_trailing_target_referent(text, |input| {
        alt((
            |input| parse_referent_predicate(input, ReferentSurface::PastNounQuality),
            |input| {
                let (rest, polarity) = parse_it_supertype_copula(input)?;
                parse_supertype_predicate(rest, polarity)
            },
        ))
        .parse(input)
    })
}

fn parse_trailing_referent<'a>(
    text: &'a str,
    parse: impl for<'i> Fn(&'i str) -> OracleResult<'i, ReferentClause>,
) -> Option<(&'a str, ReferentClause)> {
    let boundary = find_trailing_condition_start(text)?;
    let (suffix, _) = tag_no_case::<_, _, OracleError<'_>>(" if ")
        .parse(&text[boundary..])
        .ok()?;
    let lower = suffix.trim().trim_end_matches('.').to_lowercase();
    let (_, clause) = all_consuming(terminated(parse, multispace0))
        .parse(lower.as_str())
        .ok()?;
    Some((&text[..boundary], clause))
}

fn strip_trailing_target_referent(
    text: &str,
    parse: impl for<'i> Fn(&'i str) -> OracleResult<'i, ReferentClause>,
) -> (Option<AbilityCondition>, String) {
    match parse_trailing_referent(text, parse) {
        Some((before, clause)) => (
            Some(lower_referent_clause(clause, ObjectScope::Target)),
            before.trim_end_matches('.').trim().to_string(),
        ),
        None => (None, text.to_string()),
    }
}

/// CR 608.2c: Start of the trailing condition clause. Normally the last
/// top-level " if "; when that " if " continues an " or if " chain ("…if it's a
/// creature or if {G}{W} was spent to cast this spell"), the clause begins at the
/// chain's FIRST " if " so `parse_or_if_disjunction` sees every disjunct instead
/// of the effect text swallowing the leading ones.
fn find_trailing_condition_start(text: &str) -> Option<usize> {
    let mut start = None;
    let mut paren_depth = 0u32;
    let mut in_quotes = false;

    for (index, ch) in text.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '(' if !in_quotes => paren_depth += 1,
            ')' if !in_quotes => paren_depth = paren_depth.saturating_sub(1),
            ' ' if !in_quotes
                && paren_depth == 0
                && tag_no_case::<_, _, OracleError<'_>>(" if ")
                    .parse(&text[index..])
                    .is_ok() =>
            {
                let continues_or_if_chain = index
                    .checked_sub(" or".len())
                    .and_then(|or_pos| text.get(or_pos..))
                    .is_some_and(|tail| {
                        tag_no_case::<_, _, OracleError<'_>>(" or if ")
                            .parse(tail)
                            .is_ok()
                    });
                if start.is_none() || !continues_or_if_chain {
                    start = Some(index);
                }
            }
            _ => {}
        }
    }
    start
}

/// CR 603.4 + CR 608.2h: Condition-text prefixes that cannot be re-homed onto
/// a clause-level `AbilityCondition` (`execute.condition`). Source-referential
/// conditions ("its power is", "it has", ...) and reflexive cost/choice
/// predicates ("able", "you do", "possible") have no `AbilityCondition` form;
/// such a post-effect `if` must hoist to `TriggerDefinition.condition` instead.
const NON_REHOMEABLE_CONDITION_PREFIXES: &[&str] = &[
    "able",
    "you do",
    "they do",
    "a player does",
    "no one does",
    "no player does",
    "possible",
    "it has ",
    "its power is ",
    "its toughness is ",
    "that creature has ",
    "that permanent has ",
    "you cast it from",
];

/// Single authority for the hoist-vs-rehome decision (CR 603.4). `true` if the
/// (lowercased, trimmed) condition fragment after `" if "` can be re-homed by
/// `strip_suffix_conditional` as a clause-level `AbilityCondition`.
pub(crate) fn condition_text_is_rehomeable(condition_text: &str) -> bool {
    // structural: not dispatch — membership test against a fixed exclusion
    // list (the verbatim pre-existing `excluded_prefixes` set), not parser
    // dispatch. The actual condition parsing is done downstream by
    // `parse_inner_condition` / `parse_condition_text`.
    //
    // Each prefix must match on a word boundary: a bare `starts_with` lets the
    // reflexive predicate `"you do"` swallow the control-presence condition
    // `"you don't control a Snail"` (Wick, the Whorled Mind) — the latter is
    // re-homeable as `Not(IsPresent)`, the former is the no-`AbilityCondition`
    // optional-effect signal. The check only applies to prefixes whose last
    // character is alphanumeric (e.g. "you do"): there the *following* character
    // in the text must not be alphanumeric, so "you do**n't**" (continues with
    // 'n') is rejected. Prefixes already ending in a space ("its power is ",
    // "it has ") carry their own boundary, so they exclude on a plain prefix
    // match and must NOT impose an extra boundary on the alphanumeric residual.
    !NON_REHOMEABLE_CONDITION_PREFIXES.iter().any(|prefix| {
        let prefix_ends_alnum = prefix
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric());
        // allow-noncombinator: word-boundary membership test against a fixed exclusion list, not parsing dispatch (parsing happens downstream in parse_inner_condition)
        condition_text.strip_prefix(prefix).is_some_and(|rest| {
            !prefix_ends_alnum || !rest.chars().next().is_some_and(|c| c.is_alphanumeric())
        })
    })
}

/// CR 707.10c: When a suffix condition is immediately followed by a copy-retarget
/// rider (", and you may choose new targets for the copy"), peel the rider off so
/// the condition parser sees only the predicate (Shiko and Narset, Unified).
fn peel_copy_retarget_tail_from_condition_text(condition_text: &str) -> (&str, Option<&str>) {
    let Ok((tail, prefix)) =
        terminated(take_until(", and "), tag::<_, _, OracleError<'_>>(", and "))
            .parse(condition_text)
    else {
        return (condition_text, None);
    };
    if super::sequence::recognize_copy_retarget_clause(tail) {
        (prefix.trim(), Some(tail.trim()))
    } else {
        (condition_text, None)
    }
}

fn parse_triggering_spell_targets_filter_ability_condition(text: &str) -> Option<AbilityCondition> {
    match crate::parser::oracle_condition::parse_spell_targets_filter(text)? {
        ParsedCondition::SpellTargetsFilter { filter } => {
            Some(AbilityCondition::TriggeringSpellTargetsFilter { filter })
        }
        _ => None,
    }
}

/// CR 608.2d + CR 107.4 + CR 202.1: Recognize "it has N or more colored mana
/// symbols in its mana cost" (Omnath, Locus of All — "You may reveal that card
/// if it has three or more colored mana symbols in its mana cost") into a
/// quantity-comparison condition on the target object. `color: None` counts each
/// colored mana symbol once regardless of color (CR 107.4a/107.4e/107.4f). The
/// comparator is a typed axis (GE here); "or fewer"/"exactly" variants are future
/// arms and must not be baked into the condition variant.
fn parse_colored_mana_symbol_count_target_condition(text: &str) -> Option<AbilityCondition> {
    let mut parser = all_consuming(preceded(
        tag::<_, _, OracleError<'_>>("it has "),
        terminated(
            nom_primitives::parse_number,
            tag(" or more colored mana symbols in its mana cost"),
        ),
    ));
    let (_, n) = parser.parse(text).ok()?;
    Some(AbilityCondition::QuantityCheck {
        lhs: QuantityExpr::Ref {
            qty: QuantityRef::ManaSymbolsInManaCost {
                scope: ObjectScope::Target,
                color: None,
            },
        },
        comparator: Comparator::GE,
        rhs: QuantityExpr::Fixed { value: n as i32 },
    })
}

/// Parses the source-damage predicate of a trailing trigger-effect rider.
///
/// The source grammar is shared with replacement effects; this layer owns the
/// event-target anaphor and resolution-time turn qualifier.
fn parse_trigger_event_target_damaged_by_source_this_turn(input: &str) -> OracleResult<'_, ()> {
    let (rest, source) = crate::parser::oracle_replacement::parse_damage_history_source(input)
        .ok_or_else(|| oracle_err(input))?;
    let (rest, _) = tag(" dealt damage").parse(rest)?;
    let (rest, _) = tag(" to it").parse(rest)?;
    let (rest, _) = tag(" this turn").parse(rest)?;
    match source {
        TargetFilter::SelfRef => Ok((rest, ())),
        _ => Err(nom::Err::Error(OracleError::new(
            input,
            nom::error::ErrorKind::Verify,
        ))),
    }
}

/// CR 702.110b + CR 608.2c: trailing "if it exploited that creature" is
/// a resolution-time rider on a trigger effect (e.g. Silumgar Scavenger).
fn parse_trigger_event_target_exploited_by_source(input: &str) -> OracleResult<'_, ()> {
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("it"),
        tag("this creature"),
        tag("this permanent"),
        tag("~"),
    ))
    .parse(input)?;
    let (rest, _) = tag(" exploited ").parse(rest)?;
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("that creature"),
        tag("that permanent"),
        tag("it"),
    ))
    .parse(rest)?;
    Ok((rest, ()))
}

/// Test-only strip at a proven chain root: it hard-codes
/// [`GatedInstructionPosition::ChainRoot`], so a test that uses it skips the
/// entry points' root proof and the assembled-chain check
/// (`keep_own_target_gate_readable`). Rows that rely on those add a full parse.
#[cfg(test)]
pub(super) fn strip_suffix_conditional(
    text: &str,
    ctx: &mut ParseContext,
) -> (Option<AbilityCondition>, String) {
    let (routed, body) =
        strip_routed_suffix_conditional(text, ctx, GatedInstructionPosition::ChainRoot, &[]);
    (routed.map(|(condition, _)| condition), body)
}

/// CR 608.2c: whether `text` still carries a trailing condition the shared
/// target-controller recognizer identifies. The suffix strip removes it when it
/// binds, so a chunk that still carries it was refused (or never offered to the
/// strip), and the caller turns the chunk into an explicit gap instead of
/// lowering the instruction without its printed condition.
pub(super) fn carries_unbound_target_controller_suffix(text: &str) -> bool {
    let lower = text.to_lowercase();
    find_trailing_condition_start(&lower).is_some_and(|if_pos| {
        let condition_text = lower[if_pos + " if ".len()..].trim_end_matches('.').trim();
        let (condition_core, _) = peel_copy_retarget_tail_from_condition_text(condition_text);
        parse_target_controller_control_condition_prefix(condition_core).is_some()
    })
}

/// CR 601.2e: this suffix limits the proposed cast. Keep it on the cast
/// clause so the cast parser can carry it into the legality check.
fn has_anaphoric_free_cast_ceiling(lower: &str) -> bool {
    all_consuming((
        tag("you may cast "),
        alt((tag("it"), tag("that card"), tag("the exiled card"))),
        tag(" without paying its mana cost "),
        verify(super::parse_proposed_spell_mana_value, |quantity| {
            matches!(quantity, QuantityExpr::Fixed { .. })
        }),
        multispace0,
        tag("or less"),
        opt(char('.')),
    ))
    .parse(lower.trim())
    .is_ok()
}

/// CR 701.20e + CR 608.2c: the private look alone cannot satisfy this rider.
pub(super) fn has_reveal_performance_suffix(text: &str) -> bool {
    let lower = text.to_lowercase();
    find_trailing_condition_start(&lower).is_some_and(|pos| {
        reveal_performance_condition(lower[pos + " if ".len()..].trim_end_matches('.').trim())
    })
}

fn reveal_performance_condition(input: &str) -> bool {
    all_consuming((
        tag::<_, _, OracleError<'_>>("you revealed "),
        tag("it"),
        tag(" this way"),
    ))
    .parse(input)
    .is_ok()
}

/// Strip a trailing "<effect> if <condition>" rider into a clause-level gate,
/// also naming the recognizer family ([`LeadingConditionRoute`]) that produced
/// it, so the chain parser applies the same route-specific binding guard it
/// applies to a leading general conditional.
pub(super) fn strip_routed_suffix_conditional(
    text: &str,
    ctx: &mut ParseContext,
    position: GatedInstructionPosition,
    preceding: &[super::ClauseIr],
) -> (Option<(AbilityCondition, LeadingConditionRoute)>, String) {
    let general = |condition| Some((condition, LeadingConditionRoute::General));
    let lower = text.to_lowercase();
    if has_anaphoric_free_cast_ceiling(&lower) {
        return (None, text.to_string());
    }
    let Some(if_pos) = find_trailing_condition_start(&lower) else {
        return (None, text.to_string());
    };

    let condition_text = lower[if_pos + " if ".len()..].trim_end_matches('.').trim();
    if reveal_performance_condition(condition_text) {
        if !super::optional_reveal_of_peek(preceding) {
            return (None, text.to_owned());
        }
        return (
            general(AbilityCondition::EffectOutcome {
                signal: EffectOutcomeSignal::OptionalEffectPerformed,
            }),
            text[..if_pos].trim().to_owned(),
        );
    }
    // CR 608.2c + CR 603.4: trailing "if ~ dealt damage to it this turn" is
    // a resolution-time rider, not an intervening-if. The event target is
    // carried by the resolving trigger entry.
    if ctx.in_trigger
        && all_consuming(parse_trigger_event_target_damaged_by_source_this_turn)
            .parse(condition_text)
            .is_ok()
    {
        return (
            general(AbilityCondition::TriggerEventTargetDamagedBySourceThisTurn),
            text[..if_pos].trim().to_string(),
        );
    }
    // CR 702.110b + CR 608.2c: trailing "if it exploited that creature" is
    // a resolution-time rider on a trigger effect (e.g. Silumgar Scavenger).
    if ctx.in_trigger
        && all_consuming(parse_trigger_event_target_exploited_by_source)
            .parse(condition_text)
            .is_ok()
    {
        return (
            general(AbilityCondition::TriggerEventTargetExploitedBySource),
            text[..if_pos].trim().to_string(),
        );
    }
    // CR 608.2d: "it has " is in NON_REHOMEABLE_CONDITION_PREFIXES, so this
    // source-referential mana-symbol eligibility check must be recognized BEFORE
    // the rehomeable bail or it would never run. effect_prefix/effect_text are
    // not computed yet, so return the stripped effect text directly.
    if let Some(cond) = parse_colored_mana_symbol_count_target_condition(condition_text) {
        return (general(cond), text[..if_pos].trim().to_string());
    }
    // CR 201.5 + CR 208.1: source-referential "if its power is exactly N" (Amalia
    // Benavides Aguirre). "its power is " / "its toughness is " are in
    // NON_REHOMEABLE_CONDITION_PREFIXES, so — like the colored-mana check above —
    // this equality-only source P/T gate must run BEFORE the rehomeable bail or it
    // would never reach the condition parser. Fires solely on the "exactly N" form
    // (threshold forms are owned upstream by strip_property_conditional).
    if let Some(cond) = parse_source_pt_comparison_condition_text(condition_text) {
        return (general(cond), text[..if_pos].trim().to_string());
    }
    // CR 208.1 + CR 608.2c: trailing "…on that creature if its power is less
    // than ~'s power" (Shelinda, Yevon Acolyte) compares the trigger's event
    // object against the source. "its power is " is in
    // NON_REHOMEABLE_CONDITION_PREFIXES, so — like the source-P/T gate above —
    // it must be recognized BEFORE the rehomeable bail. Gated on trigger
    // context: `ObjectScope::EventSource` only has a referent while a trigger
    // resolves.
    if ctx.in_trigger {
        if let Some(cond) =
            parse_event_object_pt_vs_source_condition_text(&lower[..if_pos], condition_text)
        {
            return (general(cond), text[..if_pos].trim().to_string());
        }
    }
    // CR 608.2c: "that creature has <keyword>" / "that permanent has <keyword>"
    // are in NON_REHOMEABLE_CONDITION_PREFIXES, so — like the "it has " colored-
    // mana and source-P/T gates above — this TRAILING zone-change object gate must
    // run BEFORE the rehomeable bail or it would never reach the condition parser.
    // It binds the TRIGGER's event-bound entering object
    // (`AbilityCondition::ZoneChangeObjectMatchesFilter`, evaluated against
    // `state.current_trigger_event`), which is DISJOINT from the leading-only
    // `strip_target_keyword_instead` path (`AbilityCondition::TargetHasKeywordInstead`,
    // evaluated against `ability.targets` — a spell/ability TARGET): a genuinely
    // different anaphor source (event object vs. chosen target), not a duplicate
    // of the same concept. Mutable Pupa's "…if that creature has <keyword>" riders.
    //
    // This is gated on trigger context, mirroring `strip_counter_conditional`'s
    // identical demonstrative-subject handling ("that creature has … counter" is
    // offered `if !in_trigger` there). `ZoneChangeObjectMatchesFilter` reads
    // `state.current_trigger_event`, which is only meaningful inside a trigger's
    // resolution; outside a trigger the demonstrative "that creature" is the
    // spell's target, NOT an entering object, so this branch must decline and
    // leave the non-trigger form to whatever else handles it (nothing currently
    // emits `ZoneChangeObjectMatchesFilter` for a non-trigger keyword predicate)
    // rather than misfire an event-bound gate against a spell target.
    if ctx.in_trigger {
        if let Some(cond) = parse_zone_change_object_has_keyword_condition(condition_text) {
            return (general(cond), text[..if_pos].trim().to_string());
        }
    }
    if !condition_text_is_rehomeable(condition_text) {
        return (None, text.to_string());
    }

    let (condition_core, copy_retarget_tail) =
        peel_copy_retarget_tail_from_condition_text(condition_text);
    let effect_prefix = text[..if_pos].trim();
    let effect_prefix_lower = lower[..if_pos].trim();
    // CR 601.2f + CR 602.2b: do NOT peel the trailing "if [condition]" off a self
    // cost-reduction sentence; the whole sentence must reach try_parse_cost_reduction
    // (via strip_cost_reduction_node), whose own "if" arm re-homes the condition into
    // CostReduction.condition (a ParsedCondition) and applies the coverage-honesty
    // gate (unmodeled conditions stay a loud gap). #3223.
    if crate::parser::oracle_cost::is_self_cost_reduction_prefix(effect_prefix_lower) {
        return (None, text.to_string());
    }
    // CR 608.2c + CR 608.2h + CR 122.1: This postfix guard reads the
    // event player's live counters. The condition pass precedes clause
    // subject staging. Require a proven trigger root and the same event
    // player in both subjects; do not reinterpret a nearer player or let
    // ScopedPlayer fall back to the controller.
    if position == GatedInstructionPosition::ChainRoot
        && ctx.in_trigger
        && ctx.relative_player_scope == Some(ControllerRef::TriggeringPlayer)
    {
        if let Ok((_, (anaphor, kind))) =
            all_consuming(nom_condition::parse_anaphoric_player_counter_absence)
                .parse(condition_text)
        {
            let mut probe = ctx.clone_throwaway();
            let names_event_player = |application: super::SubjectApplication| {
                application.affected == TargetFilter::TriggeringPlayer
            };
            if subject::parse_subject_application(anaphor, &mut probe)
                .is_some_and(names_event_player)
                && subject::parse_leading_subject_application(effect_prefix, &mut probe)
                    .is_some_and(names_event_player)
            {
                return (
                    general(AbilityCondition::QuantityCheck {
                        lhs: QuantityExpr::Ref {
                            qty: QuantityRef::PlayerCounter {
                                kind,
                                scope: CountScope::ScopedPlayer,
                            },
                        },
                        comparator: Comparator::EQ,
                        rhs: QuantityExpr::Fixed { value: 0 },
                    }),
                    effect_prefix.to_string(),
                );
            }
            return (None, text.to_string());
        }
    }
    let effect_text = if let Some(tail) = copy_retarget_tail {
        format!("{effect_prefix}, and {tail}")
    } else {
        effect_prefix.to_string()
    };

    if let Some(cond) = parse_target_color_condition_text(condition_core) {
        return (general(cond), effect_text);
    }

    if let Some(cond) = parse_its_a_type_condition(condition_core, ctx) {
        return (general(cond), effect_text);
    }

    // CR 608.2c + CR 608.2h: a condition on the declared object target's
    // controller gates its own instruction as it resolves (Skulking Killer,
    // Unified Will) — never an intervening-if (CR 603.4).
    //
    // Once the shared grammar recognizes the text, an unbound referent returns
    // the original clause here, so the recognizers below, which have no way to
    // bind the referent, never see it; the chunk loop then records that clause
    // as an explicit unimplemented gap (`carries_unbound_target_controller_suffix`).
    // (The grammar is deliberately not reachable from `parse_inner_condition`.)
    if let Some((referent, condition)) =
        parse_target_controller_control_condition_parts(condition_core)
    {
        let Some(condition) =
            bind_target_controller_condition(referent, &condition, effect_prefix, ctx, position)
        else {
            return (None, text.to_string());
        };
        return (
            Some((condition, LeadingConditionRoute::OwnTargetController)),
            effect_text,
        );
    } else if let Some(referent) = parse_target_controller_control_condition_prefix(condition_core)
    {
        // The grammar is only a prefix here (a trailing " and " / " or "
        // connector), so the generic route parses the whole conjunction. When
        // the referent cannot bind, fail closed before that route sees the
        // text: it cannot bind the referent either.
        if !target_controller_referent_binds(referent, effect_prefix, ctx, position) {
            return (None, text.to_string());
        }
    }

    if let Some(cond) = parse_no_mana_spent_to_cast_target_condition_text(condition_core) {
        return (general(cond), effect_text);
    }

    if let Some(cond) = parse_additional_cost_paid_gate_condition_text(condition_core) {
        return (general(cond), effect_text);
    }

    if let Some(cond) = parse_cast_using_teamwork_condition_text(condition_core) {
        return (general(cond), effect_text);
    }

    if let Some(cond) = parse_mana_spent_vs_mana_value_target_condition_text(condition_core) {
        return (general(cond), effect_text);
    }

    // CR 603.7c + CR 603.7e + CR 400.7: a trailing condition on a delayed
    // payload is checked against the delayed object's source and zone at the
    // delayed trigger's fire/resolution boundary. The temporal suffix is the
    // existing parser seam that proves this clause is such a payload; use the
    // typed scope only while lowering its condition so ordinary trigger-body
    // source-zone guards remain explicit gaps.
    let previous_trigger_condition_scope = ctx.trigger_condition_scope;
    if super::lower::strip_temporal_suffix(effect_prefix)
        .1
        .is_some()
    {
        ctx.trigger_condition_scope = TriggerConditionScope::Delayed;
    }
    let condition_result = parse_triggering_spell_targets_filter_ability_condition(condition_core)
        .map(|condition| (condition, LeadingConditionRoute::General))
        .or_else(|| try_routed_nom_condition_as_ability_condition(condition_core, ctx))
        .or_else(|| {
            parse_condition_text_in(condition_core, ctx)
                .or_else(|| parse_control_count_as_ability_condition(condition_core))
                .map(|condition| (condition, LeadingConditionRoute::General))
        });
    ctx.trigger_condition_scope = previous_trigger_condition_scope;
    if let Some((condition, route)) = condition_result {
        // CR 608.2c + CR 109.2: in an " or if " chain on a targeting effect, a
        // bare "it's a <type>" disjunct describes the effect's target, not a
        // revealed card (`RevealedHasCardType` would never see the target).
        let condition = match condition {
            AbilityCondition::Or { conditions }
                if effect_has_declared_target(effect_prefix, ctx) =>
            {
                AbilityCondition::Or {
                    conditions: conditions
                        .into_iter()
                        .map(|c| card_type_condition_as_target_match(&c).unwrap_or(c))
                        .collect(),
                }
            }
            other => other,
        };
        return (Some((condition, route)), effect_text);
    }

    (None, text.to_string())
}

/// CR 115.1: True when the effect text lowers to an effect whose typed target
/// filter is a player-chosen target (not a context reference or the untyped
/// `Any` fallback). Parses on a throwaway context so the caller's is untouched.
fn effect_has_declared_target(effect_text: &str, ctx: &ParseContext) -> bool {
    effect_target_filter(effect_text, ctx)
        .is_some_and(|filter| !filter.is_context_ref() && !matches!(filter, TargetFilter::Any))
}

/// The typed target filter of the effect `effect_text` lowers to, parsed on a
/// throwaway context so the caller's is untouched.
fn effect_target_filter(effect_text: &str, ctx: &ParseContext) -> Option<TargetFilter> {
    let clause = parse_effect_clause_inner(effect_text, &mut ctx.clone_throwaway());
    clause.effect.target_filter().cloned()
}

/// CR 115.1 + CR 601.2c: the roles production announces for one effect node,
/// collected through the phase-ast declaration enumerator. The predicate
/// records every candidate and returns false so no branch short-circuits.
fn declared_roles_for_node(
    effect: &Effect,
    unless_pay: Option<&crate::types::ability::UnlessPayModifier>,
) -> Vec<TargetFilter> {
    // The fanout branch is not reached here (`fanout_player` false): every
    // per-opponent fanout shape requires `multi_target`, and the caller
    // declines that outright. A triggered GainControlAll that the engine
    // excludes from the companion slot records a spurious Player here and is
    // declined, a conservative false-decline.
    let companion_player = effect_references_target_player(effect)
        || unless_pay.is_some_and(|modifier| payer_is_declared_target(&modifier.payer));
    let roles = std::cell::RefCell::new(Vec::new());
    {
        let predicate = |filter: &TargetFilter| {
            roles.borrow_mut().push(filter.clone());
            false
        };
        let _ = effect_stack_target_declaration_matching(
            effect,
            || companion_player,
            || false,
            &predicate,
        );
    }
    roles
        .into_inner()
        .into_iter()
        .filter(|filter| !filter.is_context_ref())
        .collect()
}

/// CR 608.2b + CR 601.2c: whether any definition below `root` that the same
/// ability announces for (sub, else and mode nodes and coin-flip outcome
/// branches, recursively) announces a target of its own: an object or player
/// role, a declared payer, or any optional, multi-target or distributed slot.
///
/// A root gated on its own target's controller must be the only announcer of
/// its chain. When the root's target becomes illegal while a later
/// instruction's target stays legal, the ability still resolves, but the
/// engine does not keep the illegal head slot: the gate then reads no
/// controller, counts zero and can turn true. Until the resolver keeps that
/// slot, the combination is declined.
pub(super) fn chain_announces_target_below(root: &AbilityDefinition) -> bool {
    // The definitions the SAME ability announces targets for: its sub, else
    // and mode nodes, and the outcome branches of a coin flip, whose targets
    // the engine collects with the ability's own (`materialize_coin_branches`).
    // CR 601.2c: those are the targets this spell or ability requires. A
    // definition nested anywhere else in an effect (a token's quoted ability, a
    // granted or delayed ability) is a separate ability whose targets are
    // chosen when that ability is put on the stack (CR 602.2b / CR 603.3d), so
    // it is not entered.
    fn children(definition: &AbilityDefinition) -> impl Iterator<Item = &AbilityDefinition> {
        let (won, lost) = match &*definition.effect {
            Effect::FlipCoins {
                win_effect,
                lose_effect,
                ..
            } => (win_effect.as_deref(), lose_effect.as_deref()),
            _ => (None, None),
        };
        definition
            .sub_ability
            .as_deref()
            .into_iter()
            .chain(definition.else_ability.as_deref())
            .chain(definition.mode_abilities.iter())
            .chain(won)
            .chain(lost)
    }
    let mut pending: Vec<&AbilityDefinition> = children(root).collect();
    while let Some(definition) = pending.pop() {
        if definition.multi_target.is_some()
            || definition.distribute.is_some()
            || definition.optional_targeting
            || definition.target_chooser.is_some()
            || enumeration_returns_early(&definition.effect)
            || !declared_roles_for_node(&definition.effect, definition.unless_pay.as_ref())
                .is_empty()
        {
            return true;
        }
        pending.extend(children(definition));
    }
    false
}

/// CR 601.2c + CR 609.7: a node whose enumeration returns early. The source-scoped
/// damage prevention branch of the phase-ast enumerator returns before the
/// companion-player and quantity branches that the engine's slot builder falls
/// through to, so the enumerated set is not proven complete for that node and
/// the probe declines it (Dromoka's Command).
fn enumeration_returns_early(effect: &Effect) -> bool {
    damage_replacement_source_slot_filter(effect).is_some()
}

/// CR 115.1 + CR 608.2c: every announced role in the head effect and every
/// descendant definition, or `None` when a node declares an ambiguous
/// cardinality shape or a resolution-timed child role.
///
/// The walk follows `sub_ability`, `else_ability` and `mode_abilities`. That is
/// a superset of what production announces (slot collection never visits an
/// else branch), so an extra branch can only cause a harmless over-decline. A
/// coin-flip branch definition nested inside an effect is not walked: those
/// branches come from later sentences, not from a clause prefix. The head's own
/// `repeat_for`, `player_scope` and `target_chooser` are not fields of the
/// parsed clause; the caller declines the first two from the printed text
/// (`head_stamps_clause_scope`) and the announcer override from the parse
/// context (`stack_announced_roles`).
/// Declined on the head and on every descendant: `multi_target` (every
/// per-opponent fanout and every `EachDealsDamageEqualToPower` carries it),
/// `distribute`, `optional_targeting`; on descendants also `repeat_for`,
/// `player_scope` and `target_chooser`.
fn announced_object_roles(clause: &super::ParsedEffectClause) -> Option<AnnouncedRoles> {
    if clause.multi_target.is_some() || clause.distribute.is_some() || clause.optional_targeting {
        return None;
    }
    if enumeration_returns_early(&clause.effect) {
        return None;
    }
    let head = declared_roles_for_node(&clause.effect, clause.unless_pay.as_ref());
    let mut descendants = Vec::new();
    let mut children: Vec<&crate::types::ability::AbilityDefinition> = Vec::new();
    if let Some(child) = clause.sub_ability.as_deref() {
        children.push(child);
    }
    while let Some(definition) = children.pop() {
        if definition.multi_target.is_some()
            || definition.distribute.is_some()
            || definition.optional_targeting
            || definition.repeat_for.is_some()
            || definition.player_scope.is_some()
            || definition.target_chooser.is_some()
        {
            return None;
        }
        if enumeration_returns_early(&definition.effect) {
            return None;
        }
        let child_roles =
            declared_roles_for_node(&definition.effect, definition.unless_pay.as_ref());
        if !child_roles.is_empty() && definition.target_choice_timing != TargetChoiceTiming::Stack {
            return None;
        }
        descendants.extend(child_roles);
        if let Some(child) = definition.sub_ability.as_deref() {
            children.push(child);
        }
        if let Some(child) = definition.else_ability.as_deref() {
            children.push(child);
        }
        children.extend(definition.mode_abilities.iter());
    }
    let shape = match clause.sub_ability {
        None => GatedClauseShape::SingleInstruction,
        Some(_) => GatedClauseShape::WithContinuation,
    };
    Some(AnnouncedRoles {
        head,
        descendants,
        shape,
    })
}

/// CR 601.2c + CR 608.2c: the announced roles of a clause tree, split by the
/// node that owns them.
///
/// Ownership is what the suffix can bind. The condition is stamped on the HEAD
/// definition (the suffix strip removes it from the head's text). The probe runs
/// only when that head is the chain root ([`GatedInstructionPosition`]), and the
/// engine evaluates a root's gate on the root itself before its effect, reading
/// `parent_target_controller` (engine `ability_utils.rs`): the head's own
/// `targets`, else its `effect_context_object`. Targets are assigned per node,
/// and both a parent's targets and the snapshot its effect produces are handed
/// parent to child, never child to parent, so the gated head reads only a role
/// it announces itself.
struct AnnouncedRoles {
    /// Roles announced by the head effect and its own unless-payer.
    head: Vec<TargetFilter>,
    /// Roles announced anywhere below the head (sub, else and mode nodes).
    descendants: Vec<TargetFilter>,
    /// Whether the clause lowers to one node or to a head with a child.
    shape: GatedClauseShape,
}

/// CR 608.2c: the node structure of the clause a suffix would gate.
///
/// A later printed instruction is appended below the clause's last node
/// (assembly), and on a false gate the engine runs only the gated node's DIRECT
/// sub when it is an independent instruction (engine `effects/mod.rs`, the
/// condition-false path of `resolve_chain_body`). Below a head with a
/// continuation child (a compound such as "gets -2/-2 and gains haste", or a
/// `TargetOnly` head and its acting child) the next instruction sits under the
/// continuation and would be skipped with it, so the suffix binds only a
/// single-node clause and the other shape stays an explicit gap. Below a
/// single-node clause the next instruction is that direct sub; whether it is
/// one the false path runs is checked once the chain is finished
/// (`keep_own_target_gate_readable`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GatedClauseShape {
    SingleInstruction,
    WithContinuation,
}

impl AnnouncedRoles {
    /// Every announced role, head first. Reach guards use the combined count.
    #[cfg(test)]
    fn all(&self) -> Vec<TargetFilter> {
        self.head
            .iter()
            .chain(self.descendants.iter())
            .cloned()
            .collect()
    }
}

/// CR 608.2c: the prefixes and suffixes production peels in the chunk loop
/// AFTER the suffix-conditional strip, and stamps on the clause's `ClauseIr`
/// as `repeat_for` / `player_scope` / the optional-effect scopes. The probe
/// parses the text that still carries them while production later parses the
/// stripped text, so a head carrying any of them is declined. The detectors
/// are the production strippers themselves, not a second copy of their grammar.
fn head_stamps_clause_scope(text: &str) -> bool {
    let (optional, opponent_may, implicit_scope, _) =
        super::lower::strip_optional_effect_prefix(text);
    if optional || opponent_may.is_some() || implicit_scope.is_some() {
        return true;
    }
    let (repeat_for, difference, _) = super::lower::strip_for_each_prefix_with_difference(text);
    repeat_for.is_some()
        || difference.is_some()
        || crate::parser::clause_shell::peel_repeat_count_suffix(text)
            .0
            .is_some()
        || crate::parser::clause_shell::peel_player_scope_subject(text, false)
            .0
            .is_some()
        || super::lower::strip_prepositional_player_scope_subject(text)
            .0
            .is_some()
}

/// CR 115.1 + CR 115.10a + CR 601.2c: every role production announces for the
/// instruction `effect_text`, read from the head effect and every descendant
/// through the phase-ast enumerator. `None` when the text fails one of the gates
/// below; `Some` means it passed them, and the role count it carries is what
/// shows the input parsed (an unparsed clause announces no role).
///
/// The gates, in order: the printed text carries the word "target " (the
/// timing ladder's target-declaring arms key on it, and both production
/// re-timings of an enchanted/equipped host require its absence); no optional-count quantifier
/// ("up to", "any number of") precedes any target phrase, whether or not the
/// clause fixup stamped `multi_target` for this effect kind; the head carries
/// no clause-scope prefix and no announcer override; the clause lowers to Stack
/// timing; and no node declares an ambiguous cardinality shape.
fn stack_announced_roles(effect_text: &str, ctx: &ParseContext) -> Option<AnnouncedRoles> {
    if !nom_primitives::scan_contains(&effect_text.to_ascii_lowercase(), "target ")
        || super::lower::text_declares_optional_target_count(effect_text)
        || head_stamps_clause_scope(effect_text)
    {
        return None;
    }
    let mut probe_ctx = ctx.clone_throwaway();
    let clause = super::parse_effect_clause(effect_text, &mut probe_ctx);
    if probe_ctx.target_chooser.is_some() {
        return None;
    }
    let timing = super::lower::target_choice_timing_for_parsed(
        &clause,
        effect_text,
        None,
        clause.multi_target.is_some(),
        TargetSelectionMode::Chosen,
    );
    if timing != TargetChoiceTiming::Stack {
        return None;
    }
    announced_object_roles(&clause)
}

/// CR 115.1: the one announced object target of an instruction (a
/// spell's, a triggered ability's or an activated ability's), owned by the
/// head the condition is attached to, or `None` when the declaration is not
/// exactly one controller-capable object role. A companion player, a payer, a
/// child role, or any other second role makes the suffix decline, and so does a
/// clause with a continuation child ([`GatedClauseShape`]).
fn probe_declared_target_slot(effect_text: &str, ctx: &ParseContext) -> Option<TargetFilter> {
    let mut roles = stack_announced_roles(effect_text, ctx)?;
    // Bind only a role the gated head can read at resolution: the head owns
    // exactly one role. A descendant role is unreadable by the head when it is
    // the only one, and makes the referent ambiguous when the head has one too.
    if roles.head.len() != 1
        || !roles.descendants.is_empty()
        || roles.shape != GatedClauseShape::SingleInstruction
    {
        return None;
    }
    let filter = roles.head.pop()?;
    (nom_condition::filter_guarantees_object_controller(&filter)
        && !super::is_player_scoped_filter(&filter))
    .then_some(filter)
}

pub(super) fn parse_quantity_comparison(text: &str) -> Option<(Comparator, QuantityExpr)> {
    type E<'a> = OracleError<'a>;
    let mut comparator_prefixes = alt((
        value(Comparator::GE, tag::<_, _, E>("greater than or equal to ")),
        value(Comparator::LE, tag("less than or equal to ")),
        value(Comparator::GT, tag("greater than ")),
        value(Comparator::LT, tag("less than ")),
        value(Comparator::EQ, tag("equal to ")),
    ));

    if let Ok((rhs_text, comparator)) = comparator_prefixes.parse(text) {
        if let Some(rhs) = parse_cda_quantity(rhs_text) {
            return Some((comparator, rhs));
        }
    }
    if let Some((comparator, value)) = parse_comparison_suffix(text) {
        return Some((comparator, QuantityExpr::Fixed { value }));
    }
    None
}

/// CR 601.2h + CR 608.2c: "if no mana was spent to cast it/that spell" on a
/// targeted spell effect — the "it" anaphors to the ability's object target
/// (Nix, Defabricate-class riders).
fn parse_no_mana_spent_to_cast_target_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.to_ascii_lowercase();
    nom_parse_lower(&lower, |input| {
        all_consuming(parse_no_mana_spent_to_cast_target_condition).parse(input)
    })
}

fn parse_no_mana_spent_to_cast_target_condition(input: &str) -> OracleResult<'_, AbilityCondition> {
    let (rest, _) = (
        tag("no mana was spent to cast "),
        alt((tag("it"), tag("that spell"), tag("this spell"), tag("them"))),
    )
        .parse(input)?;
    Ok((
        rest,
        AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::ManaSpentToCast {
                    scope: CastManaObjectScope::AbilityTarget,
                    metric: CastManaSpentMetric::Total,
                },
            },
            comparator: Comparator::EQ,
            rhs: QuantityExpr::Fixed { value: 0 },
        },
    ))
}

/// CR 702.33d + CR 608.2c: "if it/that spell was kicked" suffix on a targeted
/// spell effect (Ertai's Trickery).
fn parse_additional_cost_paid_gate_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.to_ascii_lowercase();
    nom_parse_lower(&lower, |input| {
        all_consuming(parse_additional_cost_paid_gate_condition).parse(input)
    })
}

/// CR 702.174k: The promised predicate refers to paying this spell's Gift cost.
fn parse_gift_promise(input: &str) -> OracleResult<'_, bool> {
    preceded(
        tag("the gift "),
        terminated(
            alt((value(true, tag("wasn't")), value(false, tag("was")))),
            tag(" promised"),
        ),
    )
    .parse(input)
}

fn gift_promise_condition(negated: bool) -> AbilityCondition {
    maybe_negate(
        AbilityCondition::additional_cost_paid_origin(AdditionalCostOrigin::Gift),
        negated,
    )
}

/// CR 601.2b + CR 702.33b + CR 702.174k: Plain additional-cost predicates,
/// including the Gift predicate used inside conjunctions (Coiling Rebirth).
fn parse_additional_cost_paid_gate_condition(input: &str) -> OracleResult<'_, AbilityCondition> {
    alt((
        map(parse_gift_promise, gift_promise_condition),
        map(
            alt((
                value(
                    (),
                    (
                        alt((tag("it"), tag("that spell"), tag("this spell"))),
                        tag(" was kicked"),
                    ),
                ),
                value((), tag("this spell's additional cost was paid")),
                value((), tag("its additional cost was paid")),
            )),
            |()| AbilityCondition::additional_cost_paid_any(),
        ),
    ))
    .parse(input)
}

/// CR 601.2f + CR 608.2c: "<effect> if (this spell was | it was | it's) cast
/// using teamwork" trailing rider — gates the preceding effect specifically on
/// the Teamwork additional-cost payment (origin Teamwork), so a different
/// optional/imposed additional cost on the same spell does not satisfy it.
/// Mirrors `parse_was_kicked_condition_text`; reuses the shared phrase
/// combinator so the subject/tense axes live in one place.
fn parse_cast_using_teamwork_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.to_ascii_lowercase();
    nom_parse_lower(&lower, |input| {
        all_consuming(parse_cast_using_teamwork_condition).parse(input)
    })
}

fn parse_cast_using_teamwork_condition(input: &str) -> OracleResult<'_, AbilityCondition> {
    let (rest, ()) = parse_cast_using_teamwork_phrase(input)?;
    Ok((
        rest,
        AbilityCondition::additional_cost_paid_origin(AdditionalCostOrigin::Teamwork),
    ))
}

/// CR 601.2h + CR 608.2c: "if the amount of mana spent to cast it/that spell
/// was less than its mana value" on a targeted spell effect — the spell
/// anaphors to the ability's object target (Unravel-class riders).
fn parse_mana_spent_vs_mana_value_target_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.to_ascii_lowercase();
    nom_parse_lower(&lower, |input| {
        all_consuming(parse_mana_spent_vs_mana_value_target_condition).parse(input)
    })
}

fn parse_mana_spent_vs_mana_value_target_condition(
    input: &str,
) -> OracleResult<'_, AbilityCondition> {
    let (rest, (_, _, _, comparator, _)) = (
        tag("the amount of mana spent to cast "),
        alt((tag("it"), tag("that spell"), tag("this spell"))),
        alt((tag(" was "), tag(" is "))),
        alt((
            value(Comparator::LT, tag("less than")),
            value(Comparator::GT, tag("greater than")),
        )),
        tag(" its mana value"),
    )
        .parse(input)?;
    Ok((
        rest,
        AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::ManaSpentToCast {
                    scope: CastManaObjectScope::AbilityTarget,
                    metric: CastManaSpentMetric::Total,
                },
            },
            comparator,
            rhs: QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Target,
                },
            },
        },
    ))
}

/// CR 122.1f + CR 109.4 + CR 608.2c: a poison predicate on the controller of the
/// ability's first object target — "if its controller is poisoned" (Corrupted
/// Resolve) and "if its controller has three or more poison counters" (the
/// Corrupted ability word: Bring the Ending, Anoint with Affliction). Both read
/// the SAME player counter through the SAME `QuantityRef` and the SAME `GE`
/// comparator; only the threshold differs, so the predicate is parameterized on
/// its threshold rather than split into sibling combinators. Mirrors
/// `parse_no_mana_spent_to_cast_target_condition_text`: reuses `QuantityCheck`
/// over an existing `QuantityRef` building block rather than a bespoke variant.
fn parse_target_controller_poisoned_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.to_ascii_lowercase();
    nom_parse_lower(&lower, |input| {
        all_consuming(parse_target_controller_poisoned_condition).parse(input)
    })
}

fn parse_target_controller_poisoned_condition(input: &str) -> OracleResult<'_, AbilityCondition> {
    let (rest, _) = (
        // Possessive subject anaphoring the object target: "its" (Corrupted
        // Resolve) and the demonstrative "that/this/the spell's" variants.
        alt((
            tag("its "),
            tag("that spell's "),
            tag("this spell's "),
            tag("the spell's "),
        )),
        tag("controller "),
    )
        .parse(input)?;
    let (rest, threshold) = parse_target_controller_poison_threshold(rest)?;
    Ok((
        rest,
        AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::TargetControllerCounter {
                    kind: crate::types::player::PlayerCounterKind::Poison,
                },
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: threshold },
        },
    ))
}

/// CR 122.1f: the poison threshold the predicate compares against. "poisoned" is
/// DEFINED as one or more poison counters, so it is exactly the `>= 1` case of
/// the same `<N> or more poison counters` shape the Corrupted ability word spells
/// out — one axis, two printings, not two combinators.
fn parse_target_controller_poison_threshold(input: &str) -> OracleResult<'_, i32> {
    alt((
        value(1, tag("is poisoned")),
        map(
            preceded(
                tag("has "),
                terminated(
                    nom_primitives::parse_number,
                    tag(" or more poison counters"),
                ),
            ),
            |count| count as i32,
        ),
    ))
    .parse(input)
}

/// The single declared object target of an instruction, with the controller
/// its own type phrase introduced ("… an opponent controls").
struct DeclaredObjectTarget {
    filter: TargetFilter,
    introduced_controller: Option<ControllerRef>,
}

/// CR 115.1: the instruction `effect_text` lowers to declares exactly one
/// object target that can supply a controller (`probe_declared_target_slot`
/// owns every guard: not a context reference, not a player, not a multi-role or
/// multi-target slot). Parsed on a throwaway context so the caller's is
/// untouched.
fn declared_single_object_target(
    effect_text: &str,
    ctx: &ParseContext,
) -> Option<DeclaredObjectTarget> {
    let filter = probe_declared_target_slot(effect_text, ctx)?;
    let introduced_controller = match &filter {
        TargetFilter::Typed(tf) => tf.controller.clone(),
        _ => None,
    };
    Some(DeclaredObjectTarget {
        filter,
        introduced_controller,
    })
}

/// CR 608.2c + CR 115.1: whether the condition's subject has a matching
/// antecedent in the gated instruction. "that opponent" requires the target's
/// own type phrase to introduce the opponent; "that spell/creature/permanent"
/// requires the declared slot's kind to match; "its" inherits the slot.
fn referent_is_bound(
    referent: nom_condition::TargetControllerReferent,
    target: &DeclaredObjectTarget,
) -> bool {
    match referent {
        nom_condition::TargetControllerReferent::IntroducedOpponent => {
            target.introduced_controller == Some(ControllerRef::Opponent)
        }
        nom_condition::TargetControllerReferent::ObjectController { noun } => {
            nom_condition::referent_noun_matches_slot(noun, &target.filter)
        }
    }
}

/// CR 608.2c: the shared target-controller grammar, parsed as a typed
/// `StaticCondition`. `None` means the text is not this grammar at all; the
/// antecedent guard belongs to the effect-side callers.
fn parse_target_controller_control_condition_parts(
    condition_text: &str,
) -> Option<(nom_condition::TargetControllerReferent, StaticCondition)> {
    let lower = condition_text.to_lowercase();
    nom_parse_lower(&lower, |input| {
        all_consuming(nom_condition::parse_target_controller_count_condition).parse(input)
    })
}

/// CR 608.2c: the shared target-controller grammar as a prefix, so a trailing
/// connector ("… and <condition>") cannot smuggle the unbound referent past the
/// guard by failing the whole-text parse.
fn parse_target_controller_control_condition_prefix(
    condition_text: &str,
) -> Option<nom_condition::TargetControllerReferent> {
    let lower = condition_text.to_lowercase();
    nom_parse_lower(&lower, |input| {
        nom_condition::parse_target_controller_count_condition(input)
    })
    .map(|(referent, _condition)| referent)
}

/// CR 608.2c: where the instruction a trailing "if" gates sits in the effect
/// chain being parsed, which decides the resolved node its gate is evaluated
/// against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GatedInstructionPosition {
    /// The first instruction of a chain its entry point proved to be the
    /// ability's resolved root (`ResolvedChainRoot::Proven`: a triggered
    /// ability's body, an activated ability's effect on a card without a gift
    /// keyword, or the spell line of a card whose only non-keyword line it is
    /// and whose spell is not rewritten at cast). The engine evaluates its gate
    /// on its own resolved node before its effect, so a
    /// target-controller read sees the targets this instruction announced.
    ChainRoot,
    /// Anything else, declined. For a later instruction (lowered as a
    /// sub-ability), any mode of a modal body (the engine appends each later
    /// chosen mode to the earlier one as a sub-ability, CR 700.2), a nested
    /// remainder parse, a later spell paragraph, a fused half, a spliced card or
    /// a gift spell's first line, the engine evaluates the gate first in the
    /// parent's hand-off against the PARENT's resolved node (engine
    /// `effects/mod.rs`, the `sub.condition` check before the sub is
    /// dispatched), and only then on the sub itself; both must hold, so the
    /// parent's targets would decide it. An overloaded spell announces no
    /// targets (CR 702.96b), so its gate would read none; an awaken spell or an
    /// Arcane splice host gets an instruction appended below it at cast, which
    /// a false gate would skip; a spell with a second paragraph may get one
    /// with a condition of its own. A root whose entry
    /// point wires no proof (a reflexive body, a granted activated body) is
    /// declined conservatively.
    AfterInstruction,
}

/// CR 608.2c + CR 115.1: whether the referent of a recognized target-controller
/// condition has an antecedent in the gated instruction's single declared
/// object target, and the gate is evaluated where that target is readable: only
/// the chain root's gate reads the root's own targets.
fn target_controller_referent_binds(
    referent: nom_condition::TargetControllerReferent,
    effect_text: &str,
    ctx: &ParseContext,
    position: GatedInstructionPosition,
) -> bool {
    match position {
        GatedInstructionPosition::ChainRoot => declared_single_object_target(effect_text, ctx)
            .is_some_and(|target| referent_is_bound(referent, &target)),
        GatedInstructionPosition::AfterInstruction => false,
    }
}

/// CR 608.2c: a trailing condition on the controller of the gated
/// instruction's single declared object target, returned only when its
/// subject has an antecedent in that instruction (Skulking Killer, Unified
/// Will). This is the one binding seam: the production suffix strip calls it
/// and so do the tests, so no test-only copy of the branch exists.
///
/// The grammar itself lives in the single condition authority,
/// `oracle_nom::condition::parse_target_controller_count_condition`; this seam
/// keeps only the effect-side antecedent guard and the typed bridge.
fn bind_target_controller_condition(
    referent: nom_condition::TargetControllerReferent,
    condition: &StaticCondition,
    effect_text: &str,
    ctx: &ParseContext,
    position: GatedInstructionPosition,
) -> Option<AbilityCondition> {
    if !target_controller_referent_binds(referent, effect_text, ctx, position) {
        return None;
    }
    let mut bridge_ctx = ctx.clone();
    static_condition_to_ability_condition(condition, &mut bridge_ctx)
}

/// CR 601.2 + CR 608.2c: `parse_condition_text` for a clause in a known parse
/// context. A cast-time battlefield snapshot (`ControllerControlledMatchingAsCast`)
/// is stamped only on the cast spell's own ability chain
/// (`stamp_controller_controlled_as_cast`); a triggered ability's resolved
/// ability never receives it, so the gate would always read false. Inside a
/// trigger the condition is therefore declined rather than published as a gate
/// that can never open.
pub(super) fn parse_condition_text_in(text: &str, ctx: &ParseContext) -> Option<AbilityCondition> {
    if !ctx.in_trigger {
        if let Some(filter) = &ctx.printed_optional_behold_filter {
            if let Some(condition) = parse_revealed_or_chose_as_cast_condition(text, filter) {
                return Some(condition);
            }
        }
    }
    parse_condition_text(text)
        .filter(|condition| !(ctx.in_trigger && reads_cast_time_snapshot(condition)))
}

pub(super) fn reads_cast_time_snapshot(condition: &AbilityCondition) -> bool {
    match condition {
        AbilityCondition::ControllerControlledMatchingAsCast { .. } => true,
        AbilityCondition::And { conditions } | AbilityCondition::Or { conditions } => {
            conditions.iter().any(reads_cast_time_snapshot)
        }
        AbilityCondition::Not { condition }
        | AbilityCondition::ConditionInstead { inner: condition } => {
            reads_cast_time_snapshot(condition)
        }
        AbilityCondition::WhenYouDo
        | AbilityCondition::TriggerEventTargetDamagedBySourceThisTurn
        | AbilityCondition::TriggerEventTargetExploitedBySource
        | AbilityCondition::AdditionalCostPaidInstead
        | AbilityCondition::AlternativeManaCostPaid
        | AbilityCondition::EffectOutcome { .. }
        | AbilityCondition::EventOutcomeWon
        | AbilityCondition::SourceEnteredThisTurn
        | AbilityCondition::HasMaxSpeed
        | AbilityCondition::IsMonarch
        | AbilityCondition::IsInitiative
        | AbilityCondition::HasCityBlessing
        | AbilityCondition::HasEnduringStory
        | AbilityCondition::ControlsCommander { .. }
        | AbilityCondition::DiscardedCardMatchesFilter { .. }
        | AbilityCondition::IsRingBearer
        | AbilityCondition::HasObjectTarget
        | AbilityCondition::IsYourTurn
        | AbilityCondition::FirstCombatPhaseOfTurn
        | AbilityCondition::FirstEndStepOfTurn
        | AbilityCondition::SourceIsTapped
        | AbilityCondition::SourceAttachedToCreature
        | AbilityCondition::DayNightIsNeither
        | AbilityCondition::AdditionalCostPaid { .. }
        | AbilityCondition::CoinFlipOutcome { .. }
        | AbilityCondition::ChosenLabelIs { .. }
        | AbilityCondition::WasCast { .. }
        | AbilityCondition::CastDuringPhase { .. }
        | AbilityCondition::CurrentPhaseIs { .. }
        | AbilityCondition::CastTimingPermission { .. }
        | AbilityCondition::ManaColorSpent { .. }
        | AbilityCondition::RevealedHasCardType { .. }
        | AbilityCondition::ObjectsShareQuality { .. }
        | AbilityCondition::TargetSharesNameWithOtherExiledThisWay { .. }
        | AbilityCondition::CastVariantPaid { .. }
        | AbilityCondition::CastVariantPaidInstead { .. }
        | AbilityCondition::QuantityCheck { .. }
        | AbilityCondition::QuantityQuality { .. }
        | AbilityCondition::PreviousEffectAmount { .. }
        | AbilityCondition::CompletedDungeon { .. }
        | AbilityCondition::TargetHasKeywordInstead { .. }
        | AbilityCondition::TargetMatchesFilter { .. }
        | AbilityCondition::TriggeringSpellTargetsFilter { .. }
        | AbilityCondition::SourceMatchesFilter { .. }
        | AbilityCondition::PostReplacementDamageSourceMatchesFilter { .. }
        | AbilityCondition::ZoneChangeObjectMatchesFilter { .. }
        | AbilityCondition::ControllerControlsMatching { .. }
        | AbilityCondition::WasStartingPlayer { .. }
        | AbilityCondition::SpellCastWithVariantThisTurn { .. }
        | AbilityCondition::ZoneChangedThisWay { .. }
        | AbilityCondition::CostPaidObjectMatchesFilter { .. }
        | AbilityCondition::DayNightIs { .. }
        | AbilityCondition::AbilityUseCountThisTurn { .. }
        | AbilityCondition::SourceLacksKeyword { .. }
        | AbilityCondition::ScopedPlayerMatches { .. }
        // Reads the turn-history attack ledger, not the spell's cast snapshot.
        | AbilityCondition::PlayerAttackedPlayer { .. } => false,
    }
}

pub(super) fn parse_condition_text(text: &str) -> Option<AbilityCondition> {
    let text = text.trim().trim_end_matches('.');

    if let Some(condition) = nom_parse_lower(&text.to_lowercase(), |input| {
        all_consuming(parse_target_entered_under_control_condition).parse(input)
    }) {
        return Some(condition);
    }

    if let Some(condition) = parse_no_mana_spent_to_cast_target_condition_text(text) {
        return Some(condition);
    }

    if let Some(condition) = parse_additional_cost_paid_gate_condition_text(text) {
        return Some(condition);
    }

    if let Some(condition) = parse_mana_spent_vs_mana_value_target_condition_text(text) {
        return Some(condition);
    }

    if let Some(condition) = parse_target_controller_poisoned_condition_text(text) {
        return Some(condition);
    }

    if let Some(condition) = parse_you_control_urza_land_types_condition_text(text) {
        return Some(condition);
    }

    if let Some(condition) = parse_you_control_of_each_condition_text(text) {
        return Some(condition);
    }

    if let Some(condition) = parse_controller_controlled_as_cast_condition_text(text) {
        return Some(condition);
    }

    if let Some(condition) = parse_revealed_or_controlled_as_cast_condition_text(text) {
        return Some(condition);
    }

    if let Some(condition) = parse_cast_during_phase_condition_text(text) {
        return Some(condition);
    }

    if let Some(condition) = parse_mana_color_spent_condition_text(text) {
        return Some(condition);
    }

    if let Some(condition) = parse_paid_x_condition_text(text) {
        return Some(condition);
    }

    if let Some(condition) = parse_target_color_condition_text(text) {
        return Some(condition);
    }

    if let Some(condition) = parse_revealed_card_was_subtype_condition_text(text) {
        return Some(condition);
    }

    let lower = text.to_ascii_lowercase();
    if let Some(condition) = parse_cost_paid_object_matches_filter_condition(lower.as_str()) {
        return Some(condition);
    }

    let (lhs_text, comparator_rhs) = text.split_once(" is ")?;
    let lhs = parse_cda_quantity(lhs_text)?;
    let (comparator, rhs) = parse_quantity_comparison(comparator_rhs)?;
    Some(AbilityCondition::QuantityCheck {
        lhs,
        comparator,
        rhs,
    })
}

fn parse_you_control_urza_land_types_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.to_ascii_lowercase();
    let subtypes = nom_parse_lower(&lower, |i| {
        all_consuming(parse_you_control_urza_land_types).parse(i)
    })?;
    let conditions = subtypes
        .into_iter()
        .map(|subtype| AbilityCondition::ControllerControlsMatching {
            filter: TargetFilter::Typed(
                TypedFilter::land()
                    .subtype(subtype)
                    .controller(ControllerRef::You),
            ),
        })
        .collect();
    Some(AbilityCondition::And { conditions })
}

fn parse_you_control_urza_land_types(
    input: &str,
) -> super::super::oracle_nom::error::OracleResult<'_, Vec<String>> {
    let (mut input, _) = tag::<_, _, OracleError<'_>>("you control ").parse(input)?;
    let (rest, first) = parse_urza_land_type(input)?;
    input = rest;
    let mut subtypes = vec![first];
    while let Ok((rest, subtype)) =
        preceded(tag::<_, _, OracleError<'_>>(" and "), parse_urza_land_type).parse(input)
    {
        subtypes.push(subtype);
        input = rest;
    }
    let (input, _) = opt(char('.')).parse(input)?;
    Ok((input, subtypes))
}

fn parse_urza_land_type(input: &str) -> super::super::oracle_nom::error::OracleResult<'_, String> {
    let (input, _) = alt((
        tag::<_, _, OracleError<'_>>("an "),
        tag::<_, _, OracleError<'_>>("a "),
    ))
    .parse(input)?;
    let (input, _) = tag("urza's ").parse(input)?;
    alt((
        value("Mine".to_string(), tag("mine")),
        value("Power-Plant".to_string(), tag("power-plant")),
        value("Tower".to_string(), tag("tower")),
    ))
    .parse(input)
}

/// CR 305.6: The five basic land types, in canonical order. A parser-local copy
/// (the deck-validation const is not `pub`) — do not cross-module-couple; both
/// enumerate the same fixed CR 305.6 set.
const BASIC_LAND_TYPES: [&str; 5] = ["Plains", "Island", "Swamp", "Mountain", "Forest"];

/// The noun a `"you control a <noun> of each <dimension>"` clause quantifies
/// over. Typed rather than stringly so the noun→`TypedFilter` mapping is an
/// exhaustive `match`, not a string comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OfEachNoun {
    Land,
    Creature,
    Permanent,
}

impl OfEachNoun {
    /// The base `TypedFilter` (type + `You` controller) this noun contributes,
    /// before the per-member dimension constraint is layered on. Exhaustive
    /// `match` so a new noun forces a decision here.
    fn base_filter(self) -> TypedFilter {
        let typed = match self {
            OfEachNoun::Land => TypedFilter::land(),
            OfEachNoun::Creature => TypedFilter::creature(),
            OfEachNoun::Permanent => TypedFilter::permanent(),
        };
        typed.controller(ControllerRef::You)
    }
}

/// CR 305.6: one member filter per basic land type — "a land of each basic land
/// type" requires a controlled land of that specific subtype.
fn basic_land_member_filter(noun: OfEachNoun, subtype: &str) -> TargetFilter {
    TargetFilter::Typed(noun.base_filter().subtype(subtype.to_string()))
}

/// CR 105.1: one member filter per color — "a <noun> of each color" requires a
/// controlled object of that color. `FilterProp::HasColor` is
/// `obj.color.contains(color)`, so a multicolored object counts for each of its
/// colors (a Gruul creature satisfies both the red and green members).
fn color_member_filter(noun: OfEachNoun, color: ManaColor) -> TargetFilter {
    TargetFilter::Typed(
        noun.base_filter()
            .properties(vec![FilterProp::HasColor { color }]),
    )
}

/// CR 104.2b + CR 608.2c: Recognize `"you control <clause> [and <clause>]…"`
/// where each clause is `"a <noun> of each <dimension>"`, and expand every clause
/// into `ControllerControlsMatching` members under one flat `AbilityCondition::And`.
/// Two dimensions are supported:
///   - `"a land of each basic land type"` → one member per CR 305.6 basic land
///     type (Plains/Island/Swamp/Mountain/Forest).
///   - `"a {creature|permanent} of each color"` → one member per CR 105.1 color
///     (WUBRG).
///
/// The leading `"you control"` possessive scopes ALL clauses (CR 608.2c: read the
/// whole sentence), so — unlike Urzatron's single-clause `" and "` list — the
/// conjunction is bound INSIDE this recognizer rather than by the generic
/// top-level splitter, which would strip the shared subject off the second
/// conjunct (`"a creature of each color"` has no `"you control"` of its own).
/// Motivating card: Coalition Victory ("You win the game if you control a land of
/// each basic land type and a creature of each color"). `evaluate_condition`
/// resolves the flat `And` identically to the nested form (`.all()`).
fn parse_you_control_of_each_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.to_ascii_lowercase();
    let member_filters = nom_parse_lower(&lower, |i| {
        all_consuming(parse_you_control_of_each_condition).parse(i)
    })?;
    let conditions = member_filters
        .into_iter()
        .map(|filter| AbilityCondition::ControllerControlsMatching { filter })
        .collect();
    Some(AbilityCondition::And { conditions })
}

/// Parses `"you control <clause> [and <clause>]…"` into the flat list of per-member
/// `TargetFilter`s across every clause. `all_consuming` at the call site forbids a
/// partial match (e.g. a trailing unparsed clause).
fn parse_you_control_of_each_condition(input: &str) -> OracleResult<'_, Vec<TargetFilter>> {
    let (mut input, _) = tag("you control ").parse(input)?;
    let (rest, mut filters) = parse_of_each_clause(input)?;
    input = rest;
    // The shared `"you control"` subject distributes over each `" and "`-joined
    // clause (CR 608.2c).
    while let Ok((rest, more)) =
        preceded(tag::<_, _, OracleError<'_>>(" and "), parse_of_each_clause).parse(input)
    {
        filters.extend(more);
        input = rest;
    }
    Ok((input, filters))
}

/// Parses one `"a <noun> of each <dimension>"` clause into its per-member
/// `TargetFilter`s (5 for either dimension), controller-scoped to `You`.
fn parse_of_each_clause(input: &str) -> OracleResult<'_, Vec<TargetFilter>> {
    let (input, noun) = alt((
        value(OfEachNoun::Land, tag::<_, _, OracleError<'_>>("a land")),
        value(OfEachNoun::Creature, tag("a creature")),
        value(OfEachNoun::Permanent, tag("a permanent")),
    ))
    .parse(input)?;
    // CR 305.6 / CR 105.1: the dimension determines the fixed member set. Land +
    // "basic land type" enumerates CR 305.6; any noun + "color" enumerates the
    // CR 105.1 colors.
    alt((
        map(tag(" of each basic land type"), move |_| {
            BASIC_LAND_TYPES
                .iter()
                .map(|subtype| basic_land_member_filter(noun, subtype))
                .collect()
        }),
        map(tag(" of each color"), move |_| {
            ManaColor::ALL
                .iter()
                .map(|&color| color_member_filter(noun, color))
                .collect()
        }),
    ))
    .parse(input)
}

fn parse_controller_controlled_as_cast_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.to_ascii_lowercase();
    nom_parse_lower(&lower, |input| {
        all_consuming(parse_controller_controlled_as_cast_condition).parse(input)
    })
}

fn parse_controller_controlled_as_cast_condition(
    input: &str,
) -> OracleResult<'_, AbilityCondition> {
    let (rest, _) = tag("you controlled ").parse(input)?;
    parse_controlled_as_cast_body(rest)
}

/// CR 601.2 + CR 608.2c: The "<type phrase> as you cast this spell" body shared by
/// the plain "you controlled …" gate and the "you revealed … or controlled …"
/// disjunction. A cast-time snapshot of the controller's battlefield, not a
/// resolution-time read.
fn parse_controlled_as_cast_body(input: &str) -> OracleResult<'_, AbilityCondition> {
    let (filter, remainder) = parse_type_phrase_folding(input);
    if matches!(filter, TargetFilter::Any) {
        return Err(nom::Err::Error(OracleError::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    let (rest, _) = tag("as you cast this spell").parse(remainder.trim_start())?;
    Ok((
        rest,
        AbilityCondition::ControllerControlledMatchingAsCast {
            filter: inject_controller_you(filter),
        },
    ))
}

fn parse_revealed_or_controlled_as_cast_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.to_ascii_lowercase();
    nom_parse_lower(&lower, |input| {
        all_consuming(parse_revealed_or_controlled_as_cast_condition).parse(input)
    })
}

/// CR 601.2b + CR 601.2h + CR 608.2c: "you revealed a <type> card or controlled a
/// <type> as you cast this spell" (Draconic Roar, Foul-Tongue Invocation). The
/// revealed half is the spell's optional "you may reveal a <type> card from your
/// hand" additional cost, so it reads the same cast-time additional-cost-paid flag
/// as "if it was kicked"; the controlled half is the cast-time battlefield
/// snapshot. Either satisfies the gate, so the two compose as an `Or` rather than
/// a bespoke variant.
///
/// The revealed noun phrase must itself be a well-formed type phrase, so a
/// reveal of something this grammar does not model declines the whole clause.
fn parse_revealed_or_controlled_as_cast_condition(
    input: &str,
) -> OracleResult<'_, AbilityCondition> {
    let (rest, _) = tag("you revealed ").parse(input)?;
    let (rest, revealed) = terminated(
        take_until::<_, _, OracleError<'_>>(" or "),
        alt((tag(" or you controlled "), tag(" or controlled "))),
    )
    .parse(rest)?;
    let (revealed_filter, revealed_remainder) = parse_type_phrase_folding(revealed);
    if matches!(revealed_filter, TargetFilter::Any) || !revealed_remainder.trim().is_empty() {
        return Err(nom::Err::Error(OracleError::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    let (rest, controlled) = parse_controlled_as_cast_body(rest)?;
    Ok((
        rest,
        AbilityCondition::Or {
            conditions: vec![AbilityCondition::additional_cost_paid_any(), controlled],
        },
    ))
}

/// CR 601.2b + CR 608.2c: both descriptions refer to one printed optional
/// payment. Use its identity so another additional cost cannot open the rider.
fn parse_revealed_or_chose_as_cast_condition(
    text: &str,
    cost_filter: &TargetFilter,
) -> Option<AbilityCondition> {
    let lower = text.trim().trim_end_matches('.').to_ascii_lowercase();
    let (_, (revealed, chosen)) = all_consuming(delimited(
        tag::<_, _, OracleError<'_>>("you revealed "),
        separated_pair(
            take_until(" card or "),
            (tag(" card or "), opt(tag("you ")), tag("chose ")),
            take_until(" as you cast this spell"),
        ),
        tag(" as you cast this spell"),
    ))
    .parse(lower.as_str())
    .ok()?;
    for quality in [revealed, chosen] {
        let (filter, remainder) = parse_type_phrase_folding(quality);
        if &filter != cost_filter || !remainder.trim().is_empty() {
            return None;
        }
    }
    Some(AbilityCondition::AdditionalCostPaid {
        subject: ObjectScope::Source,
        source: Default::default(),
        origin: Some(AdditionalCostOrigin::Printed),
        origin_ordinal: Some(0),
        variant: None,
        kicker_cost: None,
        min_count: 1,
    })
}

fn parse_cast_during_phase_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.to_ascii_lowercase();
    nom_parse_lower(&lower, parse_cast_during_phase_condition)
        .map(|phases| AbilityCondition::CastDuringPhase { phases })
}

fn parse_cast_during_phase_condition(
    input: &str,
) -> super::super::oracle_nom::error::OracleResult<'_, Vec<Phase>> {
    all_consuming(preceded(
        tag::<_, _, OracleError<'_>>("you cast this spell during your "),
        parse_phase_name_set,
    ))
    .parse(input)
}

/// CR 500.1 + CR 505.1 + CR 505.1a: Map a phase/step *name phrase* to the
/// concrete `Phase` set it denotes. Shared by the casting-time
/// `parse_cast_during_phase_condition`, the shared
/// `nom_condition::parse_current_phase_condition`, and the activation during-gate in
/// `oracle.rs` (`parse_activation_during_gate`). NON-`all_consuming` by design — callers
/// wrap with `all_consuming` (or `preceded`) and own any trailing text. The
/// `alt` ordering is load-bearing: the grouped "main phase" (both main phases,
/// CR 505.1/505.1a) is tried before the "precombat"/"postcombat" refinements,
/// and "end of combat step" before "end step", so the longest/grouped phrase
/// wins; the grouped "combat phase" is all five combat steps (CR 506.1); likewise "upkeep step" is tried before the bare "upkeep" spelling.
pub(crate) fn parse_phase_name_set(
    input: &str,
) -> super::super::oracle_nom::error::OracleResult<'_, Vec<Phase>> {
    alt((
        value(
            vec![Phase::PreCombatMain, Phase::PostCombatMain],
            tag::<_, _, OracleError<'_>>("main phase"),
        ),
        value(vec![Phase::PreCombatMain], tag("precombat main phase")),
        value(vec![Phase::PostCombatMain], tag("postcombat main phase")),
        // CR 506.1: the combat phase is all five of its steps.
        value(PhaseGroup::Combat.steps().to_vec(), tag("combat phase")),
        value(vec![Phase::Untap], tag("untap step")),
        value(
            vec![Phase::Upkeep],
            alt((tag("upkeep step"), tag("upkeep"))),
        ),
        value(vec![Phase::Draw], tag("draw step")),
        value(vec![Phase::BeginCombat], tag("beginning of combat step")),
        value(vec![Phase::DeclareAttackers], tag("declare attackers step")),
        value(vec![Phase::DeclareBlockers], tag("declare blockers step")),
        value(vec![Phase::CombatDamage], tag("combat damage step")),
        value(vec![Phase::EndCombat], tag("end of combat step")),
        value(vec![Phase::End], tag("end step")),
        value(vec![Phase::Cleanup], tag("cleanup step")),
    ))
    .parse(input)
}

fn parse_mana_color_spent_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.to_ascii_lowercase();
    nom_parse_lower(&lower, parse_mana_color_spent_condition)
}

fn parse_mana_color_spent_condition(
    input: &str,
) -> super::super::oracle_nom::error::OracleResult<'_, AbilityCondition> {
    all_consuming(alt((
        parse_symbolic_mana_color_spent_condition,
        parse_word_mana_color_spent_condition,
    )))
    .parse(input)
}

fn parse_symbolic_mana_color_spent_condition(
    input: &str,
) -> super::super::oracle_nom::error::OracleResult<'_, AbilityCondition> {
    let (mut rest, first_color) = parse_basic_colored_mana_symbol(input)?;
    let mut counts = vec![(first_color, 1_u32)];
    while let Ok((after_symbol, color)) = parse_basic_colored_mana_symbol(rest) {
        if let Some((_, count)) = counts.iter_mut().find(|(seen, _)| *seen == color) {
            *count += 1;
        } else {
            counts.push((color, 1));
        }
        rest = after_symbol;
    }
    let (rest, _) = parse_spent_to_cast_tail(rest)?;
    let condition = if counts.len() == 1 {
        let (color, minimum) = counts[0];
        AbilityCondition::ManaColorSpent {
            color: SpentColor::ManaSymbol { color },
            minimum,
        }
    } else {
        AbilityCondition::And {
            conditions: counts
                .into_iter()
                .map(|(color, minimum)| AbilityCondition::ManaColorSpent {
                    color: SpentColor::ManaSymbol { color },
                    minimum,
                })
                .collect(),
        }
    };
    Ok((rest, condition))
}

/// CR 106.3 + CR 601.2h: legacy leading-word form, "at least N <color> mana was
/// spent to cast <self>" → `AbilityCondition::ManaColorSpent` with a
/// `SpentColor::ColorWord` color (CR 612.2).
///
/// SHADOWED, kept as a fallback only. `parse_mana_color_spent_condition_text`
/// has exactly one caller (`parse_condition_text`), and every non-test caller of
/// that reaches it only through `.or_else(..)` AFTER
/// `try_nom_condition_as_ability_condition`, whose `parse_inner_condition`
/// fall-through now recognizes this exact phrase via
/// `parse_color_mana_spent_threshold` and bridges it to the canonical
/// `AbilityCondition::QuantityCheck { ManaSpentToCast { scope, OfColor } }`.
/// So on the production path this arm no longer fires for any real input; the
/// generic form carries an explicit `CastManaObjectScope` (CR 400.7d) that
/// `ManaColorSpent` cannot express.
///
/// `parse_symbolic_mana_color_spent_condition` above is NOT shadowed — the
/// `{W}{W}` symbolic form has no `parse_inner_condition` grammar and stays live.
fn parse_word_mana_color_spent_condition(
    input: &str,
) -> super::super::oracle_nom::error::OracleResult<'_, AbilityCondition> {
    let (rest, _) = tag("at least ").parse(input)?;
    let (rest, minimum) = nom_primitives::parse_number(rest)?;
    let (rest, _) = tag(" ").parse(rest)?;
    let (rest, color) = nom_primitives::parse_color(rest)?;
    let (rest, _) = tag(" mana").parse(rest)?;
    let (rest, _) = parse_spent_to_cast_tail(rest)?;
    Ok((
        rest,
        AbilityCondition::ManaColorSpent {
            color: SpentColor::ColorWord { color },
            minimum,
        },
    ))
}

fn parse_spent_to_cast_tail(input: &str) -> super::super::oracle_nom::error::OracleResult<'_, ()> {
    value(
        (),
        preceded(
            tag(" was spent to cast "),
            alt((tag("this spell"), tag("it"), tag("them"), tag("~"))),
        ),
    )
    .parse(input)
}

fn parse_basic_colored_mana_symbol(
    input: &str,
) -> super::super::oracle_nom::error::OracleResult<'_, ManaColor> {
    alt((
        value(ManaColor::White, tag("{w}")),
        value(ManaColor::Blue, tag("{u}")),
        value(ManaColor::Black, tag("{b}")),
        value(ManaColor::Red, tag("{r}")),
        value(ManaColor::Green, tag("{g}")),
    ))
    .parse(input)
}

fn parse_paid_x_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.to_ascii_lowercase();
    let (comparator, amount) = nom_parse_lower(&lower, |input| {
        all_consuming(|input| {
            let (rest, _) = tag::<_, _, OracleError<'_>>("x is ").parse(input)?;
            let (rest, amount) = nom_primitives::parse_number(rest)?;
            let (rest, comparator) = alt((
                value(Comparator::GE, tag::<_, _, OracleError<'_>>(" or more")),
                value(Comparator::LE, tag(" or less")),
                value(Comparator::GE, tag(" or greater")),
                value(Comparator::LE, tag(" or fewer")),
            ))
            .parse(rest)?;
            let (rest, _) = opt(tag::<_, _, OracleError<'_>>(".")).parse(rest)?;
            Ok((rest, (comparator, amount)))
        })
        .parse(input)
    })?;

    Some(AbilityCondition::QuantityCheck {
        lhs: QuantityExpr::Ref {
            qty: QuantityRef::CostXPaid,
        },
        comparator,
        rhs: QuantityExpr::Fixed {
            value: amount as i32,
        },
    })
}

/// CR 614.1a + CR 614.6: the outcome of lowering an "instead" override clause.
///
/// The three-way split is load-bearing, and the middle arm is why this is not an
/// `Option`. CR 614.6 ("If an event is replaced, it never happens") makes an
/// "instead" override a **branch**, never a sequel: the engine does the override
/// or the printed effect, never both. When the override grammar matches but its
/// condition has no typed representation, returning a bare `None` let the caller
/// fall through and re-emit the override BODY as an ordinary unconditional chain
/// clause — so the engine ran the replaced effect AND its replacement, with the
/// condition dropped (Anax, Hardened in the Forge: a 2/2 dying produced three
/// Satyrs instead of one). `ConditionUnlowerable` forces the caller to fail
/// honestly instead.
pub(super) enum InsteadLowering {
    /// The override lowered to a conditional branch (`AbilityCondition::ConditionInstead`).
    Branch(Box<AbilityDefinition>),
    /// The text IS an "instead" override, but its condition has no typed variant
    /// yet. The caller MUST emit `Effect::unimplemented` — never the body.
    ConditionUnlowerable,
    /// Not the generic "instead" grammar, or deliberately owned by a more
    /// specific lowering (see the additional-cost deferral in `build_instead_def`).
    NotOwned,
}

/// Printed word order for a self-replacement clause.
///
/// The axis matters only for Teamwork today: a forward clause whose body begins
/// with "instead" is already owned by the additional-cost fold that preserves
/// cast-time alternative targeting. A trailing "instead" (whether the condition
/// is leading or trailing) has no such owner and lowers through the generic
/// `ConditionInstead` branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InsteadClauseOrder {
    ForwardLeadingInstead,
    ForwardTrailingInstead,
    Inverted,
}

pub(super) fn try_parse_generic_instead_clause(
    text: &str,
    kind: AbilityKind,
    ctx: &mut ParseContext,
    parent_target_available: bool,
    body_pronoun_override: Option<TargetFilter>,
) -> InsteadLowering {
    // Forward form: "If <cond>, [body] instead." — split on the leading "If, "
    // and strip a trailing/leading "instead" from the body.
    if let Some((cond_text, effect_text, order)) = split_forward_instead_clause(text) {
        return build_instead_def(
            cond_text,
            effect_text,
            kind,
            ctx,
            parent_target_available,
            body_pronoun_override,
            order,
        );
    }

    // CR 614.1a + CR 608.2c: Inverted form — "[body] instead if <cond>." (e.g.
    // Scepter of Empires). Same semantic as the forward form but with the
    // condition trailing the override body. The chunk-level mid-text
    // `" instead if "` boundary mirrors the line-level `strip_instead_clause`
    // in `oracle.rs` but operates on a single chunk inside the chain loop.
    if let Some((cond_text, effect_text)) = split_inverted_instead_clause(text) {
        return build_instead_def(
            cond_text,
            effect_text,
            kind,
            ctx,
            parent_target_available,
            body_pronoun_override,
            InsteadClauseOrder::Inverted,
        );
    }

    InsteadLowering::NotOwned
}

/// Forward instead form: "If <cond>, [body] instead." Returns the trimmed
/// `(condition_text, effect_text)` if the leading-conditional + trailing-or-
/// leading "instead" structure matches. Returns None otherwise.
fn split_forward_instead_clause(text: &str) -> Option<(String, String, InsteadClauseOrder)> {
    let (condition_fragment, raw_body) = split_leading_conditional(text)?;
    let condition_lower = condition_fragment.to_lowercase();
    let cond_text = nom_on_lower(&condition_fragment, &condition_lower, |i| {
        value((), tag("if ")).parse(i)
    })
    .map(|((), rest)| rest)
    .unwrap_or(&condition_fragment)
    .trim()
    .to_string();

    let trimmed_body = raw_body.trim_end_matches('.').trim();
    let trimmed_lower = trimmed_body.to_lowercase();
    let trailing_instead = nom_on_lower(trimmed_body, &trimmed_lower, |i| {
        map(
            all_consuming(terminated(take_until(" instead"), tag(" instead"))),
            str::len,
        )
        .parse(i)
    });
    let (effect_text, order) = if let Some((stripped_len, _)) = trailing_instead {
        (
            trimmed_body[..stripped_len].trim().to_string(),
            InsteadClauseOrder::ForwardTrailingInstead,
        )
    } else if let Some((_, rest)) = nom_on_lower(trimmed_body, &trimmed_lower, |i| {
        // CR 608.2c + CR 614.15: "instead only you draw a card" (Kumena's Awakening) and
        // "instead only creatures your opponents control get -2/-2" (Golden Demise). The
        // override already replaces the whole instruction (CR 614.6), so "only" restates
        // that and is part of the marker.
        value((), (tag("instead "), opt(tag("only ")))).parse(i)
    }) {
        (
            rest.trim().to_string(),
            InsteadClauseOrder::ForwardLeadingInstead,
        )
    } else {
        return None;
    };

    Some((cond_text, effect_text, order))
}

/// Inverted instead form: "[body] instead if <cond>." Returns the trimmed
/// `(condition_text, effect_text)` if the chunk contains the mid-text
/// `" instead if "` boundary. Returns None otherwise. The body must be
/// non-empty after stripping "instead"; the condition is the suffix.
fn split_inverted_instead_clause(text: &str) -> Option<(String, String)> {
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);
    let (before, after) = tp.rsplit_around(" instead if ")?;
    let effect_text = before.original.trim().trim_end_matches('.').trim();
    let cond_text = after.original.trim().trim_end_matches('.').trim();
    if effect_text.is_empty() || cond_text.is_empty() {
        return None;
    }
    Some((cond_text.to_string(), effect_text.to_string()))
}

/// CR 614.1: replacement effects "watch for a particular event that **would**
/// happen and completely or partially replace that event." The modal "would" is
/// the Comprehensive Rules' own marker for the EVENT reading of an "instead"
/// clause, and it splits the grammar in two:
///
/// - **CR 614.1a EVENT replacement** — "If that spell *would* be put into your
///   graveyard, exile it instead" (Torrential Gearhulk, Goblin Dark-Dwellers;
///   ~68 faces). The clause names an event, not a game state.
///   These are owned elsewhere — by a `ReplacementDefinition`, by the line-level
///   replacement parser, or by the structural cast-then-exile rider chain that
///   `swallow_check::any_ability_has_exile_parent_rider` recognizes as the "exile
///   it instead" encoding. An unlowerable EVENT condition must therefore fall
///   through UNCHANGED: reporting it as `ConditionUnlowerable` would make the
///   caller replace a *working* rider encoding with `Effect::unimplemented`.
///   Which faces are genuinely owned is settled by `oracle::guard_owner`, not by
///   this predicate: it is the arbiter of whether the assembled tree actually
///   places the body under a typed owner (CR 614.1a + CR 608.2n for the
///   `CastFromZone` head, CR 608.2c + CR 614.1a for the `Counter` head), and a
///   face whose rider has no such owner — a `GrantCastingPermission` carries no
///   redirect, for one — gaps honestly instead of falling through.
///
/// - **CR 608.2c STATE override** — "If the creature had power 4 or greater,
///   create two of those tokens instead" (Anax, Hardened in the Forge). The
///   clause is a game-state predicate evaluated as the ability resolves. These,
///   and only these, are `ConditionUnlowerable` when they fail to lower.
///
/// The scan is word-boundary anchored (`scan_contains`), so "would" is matched
/// as a word and never as a fragment of a longer token.
///
/// Also the diagnoser's event-reading authority: `gap_diagnosis::diagnose_clause_gap`
/// asks this same predicate to decide whether an unlowerable guard names an EVENT
/// (CR 614.1a) or a STATE (CR 608.2c), so a change here moves both callers together.
pub(super) fn condition_names_an_event(cond_text: &str) -> bool {
    nom_primitives::scan_contains(&cond_text.to_lowercase(), "would")
}

/// CR 701.23a + CR 608.2c: the whole guard text is "you search your library this way" (a plain
/// leading guard of a `Shuffle`, with no "instead"); `lower_instead_condition` is the one authority
/// that lowers leading guard text of this kind.
fn parse_search_library_this_way_condition_text(cond_text: &str) -> Option<AbilityCondition> {
    nom_parse_lower(&cond_text.trim().to_lowercase(), |input| {
        all_consuming(nom_condition::parse_you_search_library_this_way_condition).parse(input)
    })
}

/// CR 608.2c + CR 614.15: the SINGLE AUTHORITY for lowering the condition of an
/// "instead" self-replacement override — wherever that override is printed.
///
/// A self-replacement override can be printed inside the clause chain it replaces
/// ("… create two of those tokens instead", handled by `build_instead_def`) or as
/// a SEPARATE ability on its own line, "particularly when preceded by an ability
/// word" (CR 614.15 — "Corrupted — Counter that spell instead if …", handled by
/// the cross-line binder in `oracle.rs`). Both callers MUST lower the condition
/// through here.
///
/// They previously did not: the cross-line path ran only the nom `StaticCondition`
/// grammar, which cannot express a target-relative predicate, so a condition this
/// ladder lowers fine ("its controller has three or more poison counters") was
/// dropped there. The override then reached the emitter with `condition: None`
/// and was published as an UNCONDITIONAL sibling ability — the engine ran the base
/// effect AND the replacement, every time (CR 614.6). One authority, one
/// vocabulary, so the two paths cannot drift apart again.
///
/// `parse_clause_ast` also reaches it for a plain leading guard that carries no "instead"
/// ("If you search your library this way, shuffle.").
pub(crate) fn lower_instead_condition(
    cond_text: &str,
    ctx: &mut ParseContext,
) -> Option<AbilityCondition> {
    // CR 608.2c + CR 614.1a: the negated cast-origin fragment rides pole
    // position — its anywhere-phrase vocabulary is disjoint from every other
    // rung, so first is behaviorally equivalent to any position.
    parse_cast_origin_instead_condition_fragment(cond_text)
        .or_else(|| parse_target_color_condition_text(cond_text))
        .or_else(|| parse_search_library_this_way_condition_text(cond_text))
        .or_else(|| try_nom_condition_as_ability_condition(cond_text, ctx))
        .or_else(|| parse_condition_text_in(cond_text, ctx))
        .or_else(|| parse_control_count_as_ability_condition(cond_text))
        .or_else(|| parse_they_control_fewer_count_as_ability_condition(cond_text))
}

/// Shared assembly: build an `AbilityDefinition` for an instead override.
/// Lowers the condition through `lower_instead_condition`; bails if it does not
/// lower (so the chunk can fall through to other dispatch paths). Wraps the result
/// in `ConditionInstead` per CR 608.2c and rewrites cost-paid-object quantity
/// references when needed.
fn build_instead_def(
    cond_text: String,
    effect_text: String,
    kind: AbilityKind,
    ctx: &mut ParseContext,
    parent_target_available: bool,
    body_pronoun_override: Option<TargetFilter>,
    order: InsteadClauseOrder,
) -> InsteadLowering {
    // CR 608.2c: An additional-cost-paid "instead" fold ("if it/this spell was
    // kicked, ... instead") is owned by `strip_additional_cost_conditional`,
    // which folds it to the dedicated `AdditionalCostPaidInstead`. Defer here so
    // the generic `parse_condition_text` recognizer (which now classifies "was
    // kicked" as the bare `AdditionalCostPaid`) does not pre-empt that fold by
    // producing a `ConditionInstead { inner: AdditionalCostPaid }` wrapper.
    // This deferral is `NotOwned`, NOT `ConditionUnlowerable`: the clause has a
    // typed home, just not this one, so the caller must fall through to it.
    if parse_additional_cost_instead_condition_fragment(&cond_text).is_some() {
        return InsteadLowering::NotOwned;
    }

    // CR 614.6: a replaced event never happens. If the override's condition has
    // no typed representation, the branch cannot be built — and emitting the
    // override body anyway would run BOTH the replaced effect and its
    // replacement. Everything that lowers today still lowers; only the failure
    // path is split, by `condition_names_an_event`, into "defer" vs "fail
    // honestly".
    let condition = lower_instead_condition(&cond_text, ctx).or_else(|| match order {
        // CR 601.2b/c + CR 608.2c: "if teamwork, instead [body]" remains with
        // the established additional-cost fold, which announces alternative
        // target requirements before targets are chosen.
        InsteadClauseOrder::ForwardLeadingInstead => None,
        // CR 601.2f + CR 608.2c: "[body] instead if teamwork" and "if teamwork,
        // [body] instead" are typed resolution-time replacements gated
        // specifically on the Teamwork cost.
        InsteadClauseOrder::ForwardTrailingInstead | InsteadClauseOrder::Inverted => {
            parse_cast_using_teamwork_condition_text(&cond_text)
        }
    });
    let Some(condition) = condition else {
        return if condition_names_an_event(&cond_text) {
            InsteadLowering::NotOwned
        } else {
            InsteadLowering::ConditionUnlowerable
        };
    };

    // CR 201.5 + CR 608.2c: Keep `ctx` untouched for `lower_instead_condition`
    // above so condition pronouns still read the trigger's referent, and scope
    // any self-antecedent override strictly to the replacement body parse.
    let instead_def = match body_pronoun_override {
        Some(antecedent) => ctx.with_object_pronoun_ref(antecedent, |body_ctx| {
            super::parse_child_ability_with_parent_target(
                &effect_text,
                kind,
                parent_target_available,
                body_ctx,
            )
        }),
        None => super::parse_child_ability_with_parent_target(
            &effect_text,
            kind,
            parent_target_available,
            ctx,
        ),
    };
    let mut result = super::instead_override_definition(
        instead_def,
        AbilityCondition::ConditionInstead {
            inner: Box::new(condition),
        },
    );
    if result
        .condition
        .as_ref()
        .is_some_and(super::condition_refs_cost_paid_object)
    {
        super::rewrite_cost_paid_object_quantities_in_definition(&mut result);
    }
    InsteadLowering::Branch(Box::new(result))
}

/// CR 614.15: an "instead" marker replaces "part or all" of the ability's effect,
/// and the printed grammar says WHICH. A bare trailing "instead" replaces the whole
/// clause ("create two of those tokens instead"). A trailing "instead of <N>"
/// replaces only a PART — the antecedent's quantity — and names the OLD value it is
/// displacing ("put up to two creature cards … into your hand instead of one",
/// "search your library for up to three basic Forest cards instead of two").
///
/// That trailing "of <N>" is redundant with the antecedent, which still holds the old
/// value, so it carries nothing the branch needs: it is a marker, not an operand.
/// This recognizes both printings as the same replacement marker so the alternative
/// grammar is not blocked by the one that spells out what it replaces.
///
/// Anything else after "instead" ("instead of putting it into your hand") names a
/// non-quantity part and is NOT accepted here — that is a different replacement axis,
/// and silently treating it as a whole-clause marker would drop the part it names.
fn is_replacement_marker_tail(after_instead_lower: &str) -> bool {
    let tail = after_instead_lower.trim().trim_end_matches('.').trim();
    if tail.is_empty() {
        return true;
    }
    nom_parse_lower(tail, |input| {
        all_consuming(preceded(tag("of "), nom_primitives::parse_number)).parse(input)
    })
    .is_some()
}

// Keep gap construction off the conditional parser's recursive frame.
#[inline(never)]
fn unreadable_dig_alternative(
    text: &str,
    kind: AbilityKind,
    fragment: String,
    condition: Option<AbilityCondition>,
) -> AbilityIr {
    AbilityIr {
        source_text: text.to_owned(),
        body: EffectChainIr::single_clause(
            text,
            kind,
            parsed_clause(super::sequence::unreadable_dig_filter(fragment)),
            None,
            None,
            false,
        ),
        shell: AbilityShellIr::default(),
        die_results: vec![],
        root_transforms: condition
            .into_iter()
            .map(AbilityRootTransform::AppendCondition)
            .collect(),
        modal: None,
    }
}

/// CR 608.2c: "If <cond>, you may instead <reveal-N-from-among-body>" — conditional
/// alternative selection for a preceding `Effect::Dig`. The "instead" body re-uses
/// the preceding Dig's source (top N cards) but swaps keep_count/up_to/filter/destination.
///
/// Handles patterns like Follow the Lumarets:
///   "Look at the top four cards of your library. You may reveal a creature or land
///    card from among them and put it into your hand. If you gained life this turn,
///    you may instead reveal two creature and/or land cards from among them and put
///    them into your hand."
///
/// Returns native IR carrying the alternative Dig plus condition; the caller wraps
/// the preceding Dig as `else_ability`. Class coverage: any card of form
/// "look at top N / reveal a <filter> card from among them ... if <cond>, you may
/// instead reveal M <filter'> cards from among them" (CR 608.2c replacement effect).
pub(crate) fn try_parse_dig_instead_alternative(
    text: &str,
    previous: Option<&AbilityDefinition>,
    kind: AbilityKind,
    ctx: &mut ParseContext,
) -> Option<AbilityIr> {
    // Gate: previous effect must be a Dig that the alternative can piggy-back on.
    let prev = previous?;
    let Effect::Dig {
        player: prev_player,
        count: prev_count,
        rest_destination: prev_rest,
        rest_split_top_count: prev_rest_split_top_count,
        rest_order: prev_rest_order,
        reveal: prev_reveal,
        enter_with_counters: prev_enter_with_counters,
        second_keep: prev_second_keep,
        ..
    } = &*prev.effect
    else {
        return None;
    };

    let (cond_text, body_rest, has_instead_marker) =
        if let Some((condition_fragment, raw_body)) = split_leading_conditional(text) {
            let condition_lower = condition_fragment.to_lowercase();
            let cond_text = nom_on_lower(&condition_fragment, &condition_lower, |i| {
                value((), tag("if ")).parse(i)
            })
            .map(|((), rest)| rest)
            .unwrap_or(&condition_fragment)
            .trim()
            .to_string();

            // Strip "you may instead " / "instead " / "you may " from the body to
            // get the bare reveal-from-among clause. Composed with nom combinators;
            // the "you may instead" arm is first so it wins over "you may ". Some
            // cards print the replacement marker at the end instead ("put two ...
            // instead"), so accept a trailing marker as the same alternative grammar.
            let trimmed_body = raw_body.trim_end_matches('.').trim();
            let body_lower = trimmed_body.to_lowercase();
            let (prefix_had_instead, body_rest) = nom_on_lower(trimmed_body, &body_lower, |i| {
                alt((
                    value(true, tag::<_, _, OracleError<'_>>("you may instead ")),
                    value(true, tag("instead ")),
                    value(false, tag("you may ")),
                ))
                .parse(i)
            })
            .unwrap_or((false, trimmed_body));

            let body_rest_lower = body_rest.to_lowercase();
            let body_rest_pair = TextPair::new(body_rest, &body_rest_lower);
            let (body_rest, suffix_had_instead) =
                if let Some((before, after)) = body_rest_pair.split_around(" instead") {
                    if is_replacement_marker_tail(after.lower) {
                        (before.original.trim(), true)
                    } else {
                        (body_rest, false)
                    }
                } else {
                    (body_rest, false)
                };
            (
                cond_text,
                body_rest.to_string(),
                prefix_had_instead || suffix_had_instead,
            )
        } else if let Some((cond_text, effect_text)) = split_inverted_instead_clause(text) {
            let trimmed_body = effect_text.trim_end_matches('.').trim();
            let body_lower = trimmed_body.to_lowercase();
            let body_rest = nom_on_lower(trimmed_body, &body_lower, |i| {
                value((), tag::<_, _, OracleError<'_>>("you may ")).parse(i)
            })
            .map(|((), rest)| rest)
            .unwrap_or(trimmed_body)
            .trim()
            .to_string();
            (cond_text, body_rest, true)
        } else {
            return None;
        };
    if !has_instead_marker {
        return None;
    }

    let body_rest_lower = body_rest.to_lowercase();
    let alt_continuation = parse_dig_from_among(&body_rest_lower, &body_rest, ctx)?;
    // CR 601.2f + CR 608.2c: a teamwork-gated "put ... from among them ...
    // instead" alternative reuses the preceding Dig's source; the base
    // selection runs from else_ability when Teamwork wasn't paid. Appended
    // last — the teamwork phrase is disjoint from all four arms above, so the
    // ordering is purely defensive.
    // CR 608.2c + CR 614.1a: the negated cast-origin fragment rides pole
    // position, mirroring the additional-cost fragment below — its
    // anywhere-phrase vocabulary is disjoint from every other rung.
    let condition = parse_cast_origin_instead_condition_fragment(&cond_text)
        .or_else(|| parse_additional_cost_instead_condition_fragment(&cond_text))
        .or_else(|| try_nom_condition_as_ability_condition(&cond_text, ctx))
        .or_else(|| parse_condition_text_in(&cond_text, ctx))
        .or_else(|| parse_control_count_as_ability_condition(&cond_text))
        .or_else(|| parse_cast_using_teamwork_condition_text(&cond_text));

    if let ContinuationAst::SelectionFilterUnreadable { fragment, .. } = alt_continuation {
        return Some(unreadable_dig_alternative(text, kind, fragment, condition));
    }
    let ContinuationAst::DigFromAmong {
        quantity: alt_quantity,
        filter: alt_filter,
        destination: alt_destination,
        rest_destination: alt_rest,
        rest_split_top_count: alt_rest_split_top_count,
        rest_order: alt_rest_order,
        rest_library_position: alt_rest_library_position,
        enter_tapped: alt_enter_tapped,
        enters_attacking: alt_enters_attacking,
        constraint: alt_constraint,
        ..
    } = alt_continuation
    else {
        return None;
    };
    // CR 701.20e: Map the typed `PutCount` onto the Dig's keep_count/up_to.
    // `u32::MAX` is an unbounded parser sentinel; the Dig resolver clamps it
    // to the number of seen cards.
    let (alt_keep_count, alt_keep_count_expr, alt_up_to) = alt_quantity.to_dig_keep();
    let condition = condition?;

    // Clone the preceding Dig's source (top N) and reveal-mode, apply alternative
    // selection parameters. `rest_destination` prefers the alternative's inline value
    // (same-clause "and the rest on the bottom..."); otherwise falls back to the
    // preceding Dig's (already-patched or None — a trailing PutRest continuation
    // patches both branches by rewriting into the chain).
    let alt_rest_destination = alt_rest.or(*prev_rest);
    // CR 608.2c ("read the whole text and apply the rules of English"):
    // the remainder instruction is inherited ONLY when the alternative is
    // silent about the remainder. Precedence mirrors `alt_rest` /
    // `alt_rest_order` directly above and below:
    //
    //   1. the alternative named its own split      -> use it;
    //   2. the alternative named a UNIFORM remainder
    //      destination ("...put the rest on the bottom
    //      of your library") -> `None`, except that a remainder
    //      it sends to the TOP of the library is the degenerate
    //      all-top split (CR 401.4) rather than a bottom
    //      destination. An explicit one-position instruction is
    //      not merely a different destination, it positively says
    //      "all of it goes to one place", which overrides the base
    //      branch's split instead of being contaminated by it;
    //   3. the alternative said nothing about the
    //      remainder             -> inherit the base branch's split,
    //                               exactly as `prev_rest` and
    //                               `prev_reveal` are inherited.
    //
    // Before this precedence existed, case 2 kept the base's split and the
    // alternative branch tried to partition a remainder its own text had
    // already sent uniformly to one position.
    let alt_rest_split_top_count = alt_rest_split_top_count.map(|boxed| *boxed).or_else(|| {
        if alt_rest.is_some() {
            // CR 401.4: an alternative that puts its remainder on TOP names
            // the degenerate all-top split, exactly as the same clause does on
            // the base branch.
            (alt_rest_library_position.as_deref() == Some(&LibraryPosition::Top))
                .then(|| prev_count.clone())
        } else {
            prev_rest_split_top_count.clone()
        }
    });
    // CR 701.20e + CR 608.2c: the alternative is its own from-among
    // selection, so it declares its own remainder from the same fields the
    // base selection's `DigFromAmong` continuation does. A trailing "put the
    // rest …" clause re-declares both branches as routes.
    let alt_rest_remainder = super::sequence::declared_selection_remainder(
        alt_destination,
        alt_keep_count,
        alt_rest_destination,
        alt_rest_split_top_count.is_some(),
    );
    // CR 401.4: fail closed on a remainder split the Dig resolver cannot
    // honor, validated on the EFFECTIVE alternative — after it inherited the
    // base branch's split and order — exactly as the base branch's
    // continuation does (`unsupported_rest_split`).
    let alt_effective_rest_order = alt_rest.map_or(*prev_rest_order, |_| alt_rest_order);
    if super::sequence::unsupported_rest_split(
        prev_player,
        alt_rest_split_top_count.is_some(),
        alt_effective_rest_order,
        alt_keep_count,
        alt_up_to,
        alt_destination,
    ) {
        return Some(AbilityIr {
            source_text: text.to_string(),
            body: EffectChainIr::single_clause(
                text,
                kind,
                parsed_clause(super::sequence::unsupported_rest_split_effect()),
                None,
                None,
                false,
            ),
            shell: AbilityShellIr::default(),
            die_results: vec![],
            root_transforms: vec![AbilityRootTransform::AppendCondition(condition)],
            modal: None,
        });
    }
    let alt_effect = Effect::Dig {
        player: prev_player.clone(),
        count: prev_count.clone(),
        destination: alt_destination,
        keep_count: alt_keep_count,
        keep_count_expr: alt_keep_count_expr,
        up_to: alt_up_to,
        filter: alt_filter,
        rest_destination: alt_rest_destination,
        rest_remainder: alt_rest_remainder,
        rest_split_top_count: alt_rest_split_top_count,
        rest_order: alt_effective_rest_order,
        reveal: *prev_reveal,
        enter_tapped: alt_enter_tapped,
        enters_attacking: alt_enters_attacking,
        source: DigSource::Library,
        // CR 701.20e + CR 608.2c: the alternative is the same selection with
        // different keep params — entry counters and a second keep ride along
        // from the base branch it replaces.
        enter_with_counters: prev_enter_with_counters.clone(),
        second_keep: prev_second_keep.clone(),
        constraint: None,
    };
    // CR 608.2d: no printed "instead" alternative carries a budget; fail
    // closed rather than accept a shape no card exercises.
    let alt_effect = if alt_constraint.is_some() {
        super::sequence::unsupported_budgeted_keep_effect()
    } else {
        alt_effect
    };

    Some(AbilityIr {
        source_text: text.to_string(),
        body: EffectChainIr::single_clause(
            text,
            kind,
            parsed_clause(alt_effect),
            None,
            None,
            false,
        ),
        shell: AbilityShellIr::default(),
        die_results: vec![],
        root_transforms: vec![AbilityRootTransform::AppendCondition(condition)],
        modal: None,
    })
}

/// CR 601.2a + CR 707.10 + CR 400.7: negated-only cast-origin fragment for the
/// instead-condition ladders — "this spell was cast from anywhere other than
/// {your hand|your graveyard|exile}", mapping through the shared
/// [`and_wrapped_cast_origin`] encoding. Negated-only by construction: bare
/// cond_texts ("this spell was cast from exile" — Delayed Blast Fireball)
/// return `None` here and fall through to `parse_condition_text`'s bare arm,
/// the single bare-form authority. All-consuming; partial matches cannot leak.
pub(super) fn parse_cast_origin_instead_condition_fragment(text: &str) -> Option<AbilityCondition> {
    let lower = text.trim().to_lowercase();
    nom_parse_lower(&lower, |input| {
        all_consuming(map(
            preceded(
                (
                    tag("this spell was cast from "),
                    tag("anywhere other than "),
                ),
                cast_origin_zone,
            ),
            and_wrapped_cast_origin,
        ))
        .parse(input)
    })
}

pub(crate) fn parse_additional_cost_instead_condition_fragment(
    text: &str,
) -> Option<AbilityCondition> {
    let lower = text.trim().to_lowercase();
    let parsed = all_consuming(alt((
        tag::<_, _, OracleError<'_>>("this spell was kicked"),
        tag("it was kicked"),
        tag("this spell was bargained"),
        tag("it was bargained"),
        tag("this spell was beheld"),
        tag("it was beheld"),
        tag("this spell's additional cost was paid"),
        tag("its additional cost was paid"),
        tag("evidence was collected"),
        tag("the gift was promised"),
    )))
    .parse(lower.as_str())
    .is_ok();
    parsed.then_some(AbilityCondition::AdditionalCostPaidInstead)
}

fn parse_control_count_as_ability_condition(text: &str) -> Option<AbilityCondition> {
    let text = text.trim();
    let (rest, _) = tag::<_, _, OracleError<'_>>("you control ")
        .parse(text)
        .ok()?;

    let (type_rest, _) = tag::<_, _, OracleError<'_>>("fewer ").parse(rest).ok()?;
    let pos = type_rest.find(" than ")?;
    let type_text = &type_rest[..pos];
    let (mut filter, leftover) = parse_type_phrase_folding(type_text);
    if filter == TargetFilter::Any || !leftover.trim().is_empty() {
        return None;
    }
    if let TargetFilter::Typed(ref mut typed) = filter {
        typed.controller = Some(ControllerRef::You);
    }
    let mut opponent_filter = filter.clone();
    if let TargetFilter::Typed(ref mut typed) = opponent_filter {
        typed.controller = Some(ControllerRef::Opponent);
    }
    Some(AbilityCondition::QuantityCheck {
        lhs: QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount { filter },
        },
        comparator: Comparator::LT,
        rhs: QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount {
                filter: opponent_filter,
            },
        },
    })
}

/// CR 608.2c + CR 107.1: "they control fewer than N [types]" — a fixed
/// control-count threshold over the opponents' collective board (My Wealth
/// Will Bury You: "If they control fewer than four artifacts and
/// enchantments, ..."). "They" is the nearest plural player antecedent
/// ("your opponents" in the preceding sentence), so the count is
/// opponent-scoped — NOT the `ScopedPlayer` of the per-player punishment
/// arms (`parse_they_possess_count_ge`), which needs a relative-player slot
/// this trigger body never establishes. The only corpus member is the scheme
/// above; a future per-player "they control fewer than" would extend this
/// arm with a scope check rather than rebind it.
fn parse_they_control_fewer_count_as_ability_condition(text: &str) -> Option<AbilityCondition> {
    let text = text.trim();
    let (rest, _) = tag::<_, _, OracleError<'_>>("they control ")
        .parse(text)
        .ok()?;
    let (rest, _) = tag::<_, _, OracleError<'_>>("fewer than ")
        .parse(rest)
        .ok()?;
    let (rest, n) = nom_primitives::parse_number(rest).ok()?;
    let rest = rest.trim_start();
    let (filter, leftover) = parse_type_phrase_folding(rest);
    if filter == TargetFilter::Any || !leftover.trim().trim_end_matches('.').is_empty() {
        return None;
    }
    let filter = inject_controller(filter, ControllerRef::Opponent);
    Some(AbilityCondition::QuantityCheck {
        lhs: QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount { filter },
        },
        comparator: Comparator::LT,
        rhs: QuantityExpr::Fixed { value: n as i32 },
    })
}

/// CR 122.1 + CR 608.2c: Build an `AbilityCondition` from a counter-threshold
/// `(minimum, maximum)` pair against a counter-quantity expression. Shared by
/// the typed (`CountersOnSelf`) and any-type (`AnyCountersOnSelf`) arms of
/// `static_condition_to_ability_condition` so both round-trip identically.
fn counter_threshold_to_condition(
    qty: QuantityExpr,
    minimum: u32,
    maximum: Option<u32>,
) -> AbilityCondition {
    match (minimum, maximum) {
        // "no counters on ~" — exactly zero.
        (0, Some(0)) => AbilityCondition::QuantityCheck {
            lhs: qty,
            comparator: Comparator::EQ,
            rhs: QuantityExpr::Fixed { value: 0 },
        },
        // "exactly N counters on ~"
        (n, Some(m)) if n == m => AbilityCondition::QuantityCheck {
            lhs: qty,
            comparator: Comparator::EQ,
            rhs: QuantityExpr::Fixed { value: n as i32 },
        },
        // "N or fewer counters on ~"
        (0, Some(n)) => AbilityCondition::QuantityCheck {
            lhs: qty,
            comparator: Comparator::LE,
            rhs: QuantityExpr::Fixed { value: n as i32 },
        },
        // "N or more counters on ~" / "a counter on ~" (1+)
        (n, None) => AbilityCondition::QuantityCheck {
            lhs: qty,
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: n as i32 },
        },
        // Bounded range "between N and M counters" — express as compound
        // via `And` so each side stays a single QuantityCheck.
        (n, Some(m)) => AbilityCondition::And {
            conditions: vec![
                AbilityCondition::QuantityCheck {
                    lhs: qty.clone(),
                    comparator: Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: n as i32 },
                },
                AbilityCondition::QuantityCheck {
                    lhs: qty,
                    comparator: Comparator::LE,
                    rhs: QuantityExpr::Fixed { value: m as i32 },
                },
            ],
        },
    }
}

/// CR 608.2c: Compose a `QuantityExpr::Difference` from a two-operand quantity
/// comparison condition — the unsigned magnitude gap between the operands, as
/// referenced by "a number of times equal to the difference" repeat suffixes.
/// "The difference" is an anaphoric back-reference to the operands the earlier
/// condition text established (read the whole text, apply the rules of English).
///
/// Class-general: any `AbilityCondition::QuantityCheck` yields the difference
/// of its operands. Both `lhs` and `rhs` are already `QuantityExpr`, so they
/// are cloned directly — no fresh `Ref`/`Fixed` reconstruction. `Difference`
/// resolves via `.abs()` (`fold_compose`), so operand order and comparator
/// direction are irrelevant. Returns `None` for non-comparison conditions.
pub(super) fn difference_expr(cond: &AbilityCondition) -> Option<QuantityExpr> {
    match cond {
        AbilityCondition::QuantityCheck { lhs, rhs, .. } => Some(QuantityExpr::Difference {
            left: Box::new(lhs.clone()),
            right: Box::new(rhs.clone()),
        }),
        _ => None,
    }
}

/// One opponent must meet the printed poison threshold. Being "poisoned"
/// under CR 122.1f requires only one counter.
pub(in crate::parser) fn opponent_poison_at_least_comparison(count: u32) -> StaticCondition {
    use crate::types::ability::{PlayerFilter, PlayerRelation, QuantityRef};
    use crate::types::player::PlayerCounterKind;

    StaticCondition::QuantityComparison {
        lhs: QuantityExpr::Ref {
            qty: QuantityRef::PlayerCount {
                filter: PlayerFilter::PlayerAttribute {
                    relation: PlayerRelation::Opponent,
                    attr: Box::new(QuantityRef::PlayerCounter {
                        kind: PlayerCounterKind::Poison,
                        scope: CountScope::ScopedPlayer,
                    }),
                    comparator: Comparator::GE,
                    value: Box::new(QuantityExpr::Fixed {
                        value: i32::try_from(count).unwrap_or(i32::MAX),
                    }),
                },
            },
        },
        comparator: Comparator::GE,
        rhs: QuantityExpr::Fixed { value: 1 },
    }
}

/// CR 508.6 + CR 608.2c: endpoint map for the retrospective player-pair
/// attack test, shared by the positive and negated bridge arms below. Each
/// endpoint maps only where meaning is preserved exactly (see the arm doc);
/// unmapped endpoints fail the whole condition to `None` so coverage stays
/// honest instead of silently rebinding.
fn player_attack_endpoint_to_scope(scope: &ControllerRef) -> Option<PlayerScope> {
    match scope {
        ControllerRef::You => Some(PlayerScope::Controller),
        ControllerRef::TargetPlayer
        | ControllerRef::TargetOpponent
        | ControllerRef::ChosenPlayer { .. } => Some(PlayerScope::Target),
        ControllerRef::SourceChosenPlayer => Some(PlayerScope::SourceChosenPlayer),
        // CR 508.5 / CR 508.7a: the attack-relation reading carries over unchanged.
        ControllerRef::DefendingPlayer { reading } => {
            Some(PlayerScope::DefendingPlayer { reading: *reading })
        }
        ControllerRef::ScopedPlayer => Some(PlayerScope::ScopedPlayer),
        // No exact mapping: `Opponent` needs an aggregate the source lacks,
        // the target/event-relative refs name no single endpoint, and
        // `DeclaredPlayer`/`TriggeringPlayer`/`EnchantedPlayer`/`ActivePlayer`
        // have no `PlayerScope` counterpart. Each fails the condition to
        // `None` (listed explicitly so a new `ControllerRef` breaks the
        // build here instead of silently rebinding).
        //
        // CR 508.6 + CR 608.2c (Matt M2): `SpecificPlayer` is refused here
        // too, even though the names line up. `PlayerScope::SpecificPlayer`
        // is duration-timing-only — never produced by the parser, carrying
        // no value reading — and the condition authority rejects it before
        // evaluation, so mapping it would bridge a matching ledger entry to
        // a condition that still yields false (or true under `Not`).
        ControllerRef::Opponent
        | ControllerRef::ParentTargetController
        | ControllerRef::EventTargetController
        | ControllerRef::ParentTargetOwner
        | ControllerRef::TriggeringPlayer
        | ControllerRef::EnchantedPlayer
        | ControllerRef::ActivePlayer
        | ControllerRef::SpecificPlayer { .. }
        | ControllerRef::DeclaredPlayer { .. } => None,
    }
}

/// CR 122.1f + CR 109.5: Bridge `StaticCondition::PlayerIsPoisoned` to a
/// `QuantityCheck` on the specific player's poison counter total (>= 1).
/// The player scope carries the subject axis. Only scopes supported by
/// `CountScope` (Controller, Opponents, All, ScopedPlayer, Owner,
/// SourceChosenPlayer) are bridged; trigger-specific scopes (DefendingPlayer,
/// Target, etc.) return `None` since they don't appear in static abilities.
fn ability_condition_from_poisoned_player(player: &PlayerScope) -> Option<AbilityCondition> {
    use crate::types::ability::QuantityRef;
    use crate::types::player::PlayerCounterKind;

    let scope = match player {
        PlayerScope::Controller => CountScope::Controller,
        PlayerScope::Opponent { aggregate: _ } => CountScope::Opponents,
        PlayerScope::ScopedPlayer => CountScope::ScopedPlayer,
        PlayerScope::AllPlayers { .. } => CountScope::All,
        // Trigger-specific scopes not supported in static abilities
        PlayerScope::DefendingPlayer { .. }
        | PlayerScope::Target
        | PlayerScope::RecipientController
        | PlayerScope::ParentObjectTarget { .. }
        | PlayerScope::SourceChosenPlayer
        | PlayerScope::AnyTurn
        | PlayerScope::SpecificPlayer { .. } => return None,
    };
    Some(AbilityCondition::QuantityCheck {
        lhs: QuantityExpr::Ref {
            qty: QuantityRef::PlayerCounter {
                kind: PlayerCounterKind::Poison,
                scope,
            },
        },
        comparator: Comparator::GE,
        rhs: QuantityExpr::Fixed { value: 1 },
    })
}

/// Bridge a `StaticCondition` (from the nom condition parser) to an
/// `AbilityCondition`. Returns `None` for variants that have no
/// effect-resolution equivalent — the caller falls through to the next strategy.
///
/// Exhaustive on purpose — when you add a `StaticCondition` variant, decide
/// here whether it bridges (CLAUDE.md: bridges must be kept exhaustive).
pub(crate) fn static_condition_to_ability_condition(
    sc: &StaticCondition,
    ctx: &mut ParseContext,
) -> Option<AbilityCondition> {
    match sc {
        StaticCondition::CurrentPhaseIs { phases } => Some(AbilityCondition::CurrentPhaseIs { phases: phases.clone() }),
        StaticCondition::DuringYourTurn => Some(AbilityCondition::IsYourTurn),
        // CR 500.8 + CR 506.1 + CR 608.2c: the shared phase-occurrence gate
        // bridges 1:1 (the possessive composition arrives as an `And`).
        StaticCondition::FirstCombatPhaseOfTurn => Some(AbilityCondition::FirstCombatPhaseOfTurn),
        StaticCondition::QuantityComparison {
            lhs,
            comparator,
            rhs,
        } => Some(AbilityCondition::QuantityCheck {
            lhs: lhs.clone(),
            comparator: *comparator,
            rhs: rhs.clone(),
        }),
        // CR 608.2h: 1:1 bridge, never None — a caller that drops a None lowers
        // the effect to unconditional (see
        // delayed_trigger_intervening_if_retains_the_commander_control_gate).
        // `Not` over this variant goes through the generic `other =>` arm of the
        // `Not` sub-match, giving `AbilityCondition::Not { QuantityQuality }`.
        StaticCondition::QuantityQuality { quantity, quality } => {
            Some(AbilityCondition::QuantityQuality {
                quantity: quantity.clone(),
                quality: *quality,
            })
        }
        StaticCondition::HasMaxSpeed => Some(AbilityCondition::HasMaxSpeed),
        // CR 103.1: Starting-player status — 1:1 bridge (same `controller` field).
        StaticCondition::WasStartingPlayer { controller } => {
            Some(AbilityCondition::WasStartingPlayer {
                controller: controller.clone(),
            })
        }
        // CR 508.6 + CR 608.2c: player-pair attack tests bridge
        // endpoint-wise. Each endpoint maps only where meaning is
        // preserved exactly: `You` reads the resolution controller;
        // declared-target and chosen endpoints read the first
        // `TargetRef::Player` (the V1 creation-time stamp carries the
        // chosen player); `SourceChosenPlayer`, `DefendingPlayer`, and
        // `ScopedPlayer` are scalar-identical on both axes. Aggregates
        // (`Opponent`), event- and parent-relative anchors,
        // `ActivePlayer`/`TriggeringPlayer`/`EnchantedPlayer`, and
        // `SpecificPlayer` (Matt M2: its `PlayerScope` namesake is
        // duration-timing-only and the condition authority rejects it,
        // so mapping it would yield false despite a matching ledger)
        // have no scalar counterpart -- lowering them would silently
        // rebind (cf. `IsMonarch` below), so the whole condition stays
        // unrepresented and coverage stays honest.
        StaticCondition::PlayerAttackedPlayer { attacker, defender } => {
            // CR 603.7a + CR 109.4 (Matt R7-F5): a `ChosenPlayer` endpoint
            // resolves against the target delayed-trigger creation stamps —
            // and ONLY there. Outside the matching stamped body (an immediate
            // Choose→conditional has no stamp; ordinary choice completion
            // writes only `chosen_players`) the `Target` mapping below would
            // consult no player or an unrelated declared target, so the
            // whole condition stays unrepresented and coverage stays honest.
            // The index must match the stamp exactly: creation stamps only
            // the temporal binding's player.
            for endpoint in [attacker, defender] {
                if let ControllerRef::ChosenPlayer { index } = endpoint {
                    if ctx.stamped_delayed_chosen_player != Some(*index) {
                        return None;
                    }
                }
            }
            match (
                player_attack_endpoint_to_scope(attacker),
                player_attack_endpoint_to_scope(defender),
            ) {
                (Some(attacker), Some(defender)) => {
                    Some(AbilityCondition::PlayerAttackedPlayer {
                        attacker,
                        defender,
                    })
                }
                _ => None,
            }
        }
        // CR 702.185c: "a spell was warped this turn" — 1:1 bridge (same `variant`).
        StaticCondition::SpellCastWithVariantThisTurn { variant } => {
            Some(AbilityCondition::SpellCastWithVariantThisTurn {
                variant: *variant,
            })
        }
        // CR 725.1 + CR 109.5: only the controller-scoped monarch gate has an
        // `AbilityCondition` counterpart. `AbilityCondition` has no player axis,
        // so a scoped monarch gate must NOT be lowered — dropping the scope here
        // would silently rebind "that player is the monarch" to the ability's
        // controller. Returning `None` leaves the clause unrepresented and
        // keeps coverage honest.
        StaticCondition::IsMonarch {
            player: PlayerScope::Controller,
        } => Some(AbilityCondition::IsMonarch),
        StaticCondition::IsMonarch { .. } => None,
        // CR 508.5: no `AbilityCondition` defending-player variant exists —
        // "if you're the defending player" is printed only as a trigger
        // intervening-if (Nature Shields Its Own), which bridges to
        // `TriggerCondition::IsDefendingPlayer` instead.
        StaticCondition::IsDefendingPlayer { .. } => None,
        // Digital-only Alchemy (no CR entry): no `AbilityCondition` boon
        // variant exists — "if you have a boon" is printed only as a
        // trigger intervening-if (Underbridge Warlock), which bridges to
        // `TriggerCondition::HasBoon` instead.
        StaticCondition::HasBoon { .. } => None,
        StaticCondition::IsInitiative => Some(AbilityCondition::IsInitiative),
        StaticCondition::HasCityBlessing => Some(AbilityCondition::HasCityBlessing),
        // CR 702.195b: The enduring story designation is available to effects.
        StaticCondition::HasEnduringStory => Some(AbilityCondition::HasEnduringStory),
        // CR 903.3d ("If an effect refers to controlling a commander, it refers to
        // a permanent on the battlefield that is a commander") + CR 608.2c:
        // commander control is a plain game-state predicate about the resolving
        // ability's CONTROLLER, evaluated as the ability resolves — it is not
        // source-bound, layer-bound, or cost-bound like the unbridgeable statics
        // below. `AbilityCondition::ControlsCommander` is its exact
        // effect-resolution equivalent and carries the same `ownership` axis, so
        // CR 903.3's owner-scoped "your commander" reading survives lowering.
        //
        // Listing it among the "no equivalent -> None" arms was a vocabulary
        // asymmetry — the same defect the `CompletedADungeon` arm below fixed —
        // and it silently dropped Fight for the Throne's intervening-if "if you
        // control your commander", making the delayed trigger grant the monarch
        // unconditionally.
        StaticCondition::ControlsCommander { ownership } => {
            Some(AbilityCondition::ControlsCommander {
                ownership: *ownership,
            })
        }
        StaticCondition::IsRingBearer => Some(AbilityCondition::IsRingBearer),
        StaticCondition::OpponentPoisonAtLeast { count } => {
            static_condition_to_ability_condition(&opponent_poison_at_least_comparison(*count), ctx)
        }
        // CR 122.1f + CR 109.5: "player is poisoned" — bridge to a quantity
        // check on the player's poison counters. Mirrors the trigger-side
        // `TriggerCondition::IsPoisoned` with the same subject scope axis.
        // Only scopes supported by `CountScope` are bridged; trigger-specific
        // scopes (DefendingPlayer, Target, etc.) return `None`.
        StaticCondition::PlayerIsPoisoned { player } => {
            ability_condition_from_poisoned_player(player)
        }
        StaticCondition::DayNightIs { state } => {
            Some(AbilityCondition::DayNightIs { state: *state })
        }
        StaticCondition::SharesColorWithMostCommonColorAmongPermanents => None,
        StaticCondition::SourceEnteredThisTurn => None,
        StaticCondition::WasCast { .. } => None,
        StaticCondition::IsPresent { filter } => {
            let filter = match filter {
                Some(f) => f.clone(),
                None => {
                    ctx.push_diagnostic(OracleDiagnostic::TargetFallback {
                        context: "IsPresent condition has no filter".into(),
                        text: String::new(),
                        line_index: 0,
                    });
                    TargetFilter::Any
                }
            };
            Some(AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount { filter },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 1 },
            })
        }
        StaticCondition::Not { condition } => match condition.as_ref() {
            StaticCondition::DuringYourTurn => Some(AbilityCondition::Not {
                condition: Box::new(AbilityCondition::IsYourTurn),
            }),
            StaticCondition::SourceEnteredThisTurn => Some(AbilityCondition::Not {
                condition: Box::new(AbilityCondition::SourceEnteredThisTurn),
            }),
            StaticCondition::QuantityComparison {
                lhs,
                comparator,
                rhs,
            } => Some(AbilityCondition::QuantityCheck {
                lhs: lhs.clone(),
                comparator: comparator.negate(),
                rhs: rhs.clone(),
            }),
            StaticCondition::IsPresent { filter } => {
                let filter = match filter {
                    Some(f) => f.clone(),
                    None => {
                        ctx.push_diagnostic(OracleDiagnostic::TargetFallback {
                            context: "NegatedIsPresent has no filter".into(),
                            text: String::new(),
                            line_index: 0,
                        });
                        TargetFilter::Any
                    }
                };
                Some(AbilityCondition::QuantityCheck {
                    lhs: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount { filter },
                    },
                    comparator: Comparator::EQ,
                    rhs: QuantityExpr::Fixed { value: 0 },
                })
            }
            // CR 611.2b: Not(SourceIsTapped) → source is untapped.
            StaticCondition::SourceIsTapped => Some(AbilityCondition::Not {
                condition: Box::new(AbilityCondition::SourceIsTapped),
            }),
            StaticCondition::SourceMatchesFilter { filter } => Some(AbilityCondition::Not {
                condition: Box::new(AbilityCondition::SourceMatchesFilter {
                    filter: filter.clone(),
                }),
            }),
            // CR 702.171b + CR 601.2b: "~ isn't saddled" → the source does NOT
            // match the saddled-designation filter. Mirrors the affirmative
            // `SourceIsSaddled` bridge (the source's saddled status is a runtime
            // `FilterProp::IsSaddled` property, so the negation composes as
            // `Not { SourceMatchesFilter { Typed([IsSaddled]) } }`). Drives
            // Caustic Bronco's "you lose life … if ~ isn't saddled" attack trigger.
            StaticCondition::SourceIsSaddled => Some(AbilityCondition::Not {
                condition: Box::new(AbilityCondition::SourceMatchesFilter {
                    filter: source_saddled_filter(),
                }),
            }),
            StaticCondition::DayNightIs { state } => Some(AbilityCondition::Not {
                condition: Box::new(AbilityCondition::DayNightIs { state: *state }),
            }),
            // CR 103.1: "you weren't the starting player" → Not(WasStartingPlayer).
            StaticCondition::WasStartingPlayer { controller } => Some(AbilityCondition::Not {
                condition: Box::new(AbilityCondition::WasStartingPlayer {
                    controller: controller.clone(),
                }),
            }),
            // CR 702.185c: "no spell was warped this turn" → Not(SpellCastWithVariantThisTurn).
            StaticCondition::SpellCastWithVariantThisTurn { variant } => {
                Some(AbilityCondition::Not {
                    condition: Box::new(AbilityCondition::SpellCastWithVariantThisTurn {
                        variant: *variant,
                    }),
                })
            }
            other => static_condition_to_ability_condition(other, ctx).map(|inner| {
                AbilityCondition::Not {
                    condition: Box::new(inner),
                }
            }),
        },
        StaticCondition::SourceMatchesFilter { filter } => {
            Some(AbilityCondition::SourceMatchesFilter {
                filter: filter.clone(),
            })
        }
        StaticCondition::SourceIsTapped => Some(AbilityCondition::SourceIsTapped),
        // CR 702.171b + CR 601.2b: Bridge the source's saddled designation to the
        // effect-resolution seam. The static-layer predicate (`SourceIsSaddled`)
        // has no dedicated `AbilityCondition` variant, but the designation is a
        // permanent property the runtime filter already evaluates
        // (`FilterProp::IsSaddled` → `obj.is_saddled`), so the present-tense gate
        // composes as `SourceMatchesFilter { Typed([IsSaddled]) }` against the
        // ability's source. Drives Caustic Bronco's "if ~ isn't saddled" attack
        // trigger (via the `Not` sub-match below).
        StaticCondition::SourceIsSaddled => Some(AbilityCondition::SourceMatchesFilter {
            filter: source_saddled_filter(),
        }),
        // CR 301.5 + CR 303.4: Bridge the source-attached predicate to the
        // effect-resolution seam. Used by bestow triggers whose optional
        // payment / copy-token branch must only fire when the Aura is
        // attached, while the surrounding trigger (and its fallback
        // continuation) still resolves when unattached — Springheart Nantuko's
        // landfall ability.
        StaticCondition::SourceAttachedToCreature => {
            Some(AbilityCondition::SourceAttachedToCreature)
        }
        // CR 608.2c: Compound static predicates map recursively to ability
        // conditions. If any child is unmappable, reject the whole compound so
        // the parser does not silently drop part of the condition.
        StaticCondition::And { conditions } => {
            let mapped: Option<Vec<_>> = conditions
                .iter()
                .map(|c| static_condition_to_ability_condition(c, ctx))
                .collect();
            Some(AbilityCondition::And {
                conditions: mapped?,
            })
        }
        StaticCondition::Or { conditions } => {
            let mapped: Option<Vec<_>> = conditions
                .iter()
                .map(|c| static_condition_to_ability_condition(c, ctx))
                .collect();
            Some(AbilityCondition::Or {
                conditions: mapped?,
            })
        }
        // CR 122.1 + CR 608.2c: Counter-threshold gate on the source object —
        // or on the trigger event's object when the body binds the spell
        // anaphor to an established event subject (see above).
        // Maps to `QuantityCheck { CountersOn(Self|AnyCountersOnSelf), Comparator, Fixed }`
        // so the existing sub-ability condition evaluator handles it without
        // new runtime support. `CounterMatch::OfType(ct)` reads a single typed
        // counter via `CountersOnSelf`; `CounterMatch::Any` ("no counters on
        // it" / "a counter on it") sums every type via `AnyCountersOnSelf`.
        StaticCondition::HasCounters {
            counters,
            minimum,
            maximum,
        } => {
            // CR 608.2k: in a body whose context explicitly binds the spell
            // anaphor to an established event subject (a delayed death/leaves/
            // enters payload), bare "it" reads the trigger event's object,
            // not the source (Xira's "if it has an egg counter on it" reads
            // the dying creature). Everywhere else the source reading stands.
            let scope = if ctx.spell_anaphor_binding == SpellAnaphorBinding::EventSource
                && ctx.subject.is_some()
            {
                ObjectScope::EventSource
            } else {
                ObjectScope::Source
            };
            let qty = QuantityExpr::Ref {
                qty: match counters {
                    CounterMatch::OfType(ct) => QuantityRef::CountersOn {
                        scope,
                        counter_type: Some(ct.clone()),
                    },
                    CounterMatch::Any => QuantityRef::CountersOn {
                        scope,
                        counter_type: None,
                    },
                },
            };
            Some(counter_threshold_to_condition(qty, *minimum, *maximum))
        }
        // CR 508.1k + CR 608.2c: source-anaphoric mid-effect "if he's/she's/they're
        // attacking" rider. `SourceIsAttacking` has no dedicated `AbilityCondition`
        // variant, but "attacking" is a runtime `FilterProp` the resolver already
        // evaluates against the ability source, so the gate composes as
        // `SourceMatchesFilter` against the source — mirroring the `SourceIsSaddled`
        // bridge above. Drives The Incredible Hulk's Enrage ("untap him and there is
        // an additional combat phase") gate.
        StaticCondition::SourceIsAttacking => Some(AbilityCondition::SourceMatchesFilter {
            filter: TargetFilter::Typed(TypedFilter {
                properties: vec![FilterProp::Attacking { scope: Default::default(), defender: None }],
                ..Default::default()
            }),
        }),
        // CR 509.1g + CR 608.2c: same bridge for "he's/she's/they're blocking".
        StaticCondition::SourceIsBlocking => Some(AbilityCondition::SourceMatchesFilter {
            filter: TargetFilter::Typed(TypedFilter {
                properties: vec![FilterProp::Blocking],
                ..Default::default()
            }),
        }),
        // CR 506.5 + CR 608.2c: same bridge for "it's attacking alone".
        StaticCondition::SourceAttackingAlone => Some(AbilityCondition::SourceMatchesFilter {
            filter: TargetFilter::Typed(TypedFilter {
                properties: vec![FilterProp::AttackingAlone],
                ..Default::default()
            }),
        }),
        // CR 309.7 ("A player completes a dungeon as that dungeon card is removed from the
        // game") + CR 608.2c: "if you've completed a dungeon" is a plain game-state
        // predicate about the CONTROLLER, evaluated as the ability resolves — it is not
        // source-bound, layer-bound, or cost-bound like the unbridgeable statics below.
        // `AbilityCondition::CompletedDungeon { specific }` is its exact effect-resolution
        // equivalent and has existed all along; listing `CompletedADungeon` among the
        // "no equivalent -> None" arms was a vocabulary asymmetry, not a real gap.
        //
        // It went unnoticed while an unlowerable condition merely fell through silently.
        // Once the CR 614 branch guard started reporting such conditions honestly, the
        // asymmetry surfaced as a regression: Tomb of Horrors Adventurer's "If you've
        // completed a dungeon, copy that spell twice instead" lost its branch to
        // `Unimplemented`. The `specific: None` form matches the bare "a dungeon" reading;
        // a specific-dungeon static has no `StaticCondition` spelling today, so there is
        // nothing else to map here.
        StaticCondition::CompletedADungeon => {
            Some(AbilityCondition::CompletedDungeon { specific: None })
        }
        // CR 607.2d + CR 608.2c: the sequential if-chose gate ("If [that|the]
        // player chooses <label>") — evaluated at resolution against the
        // named-choice continuation (the label THIS resolution's `Choose {
        // Labeled }` head named), not the persisted anchor the
        // static/trigger mirrors read (self-or-others scheme class).
        StaticCondition::ChosenLabelIs { label } => {
            Some(AbilityCondition::ChosenLabelIs {
                label: label.clone(),
            })
        }
        StaticCondition::DevotionGE { .. }
        // CR 702.176a + CR 611.3a: Persistent alternative-cost markers are
        // source-bound static predicates with no effect-resolution
        // `AbilityCondition` equivalent.
        | StaticCondition::CastVariantPaid { .. }
        | StaticCondition::ChosenColorIs { .. }
        | StaticCondition::SpeedGE { .. }
        | StaticCondition::ClassLevelGE { .. }
        | StaticCondition::RecipientHasCounters { .. }
        | StaticCondition::RecipientMatchesFilter { .. }
        // CR 509.1b: recipient-scoped block-evasion gate; no effect-resolution
        // (`AbilityCondition`) equivalent — lowering returns `None`.
        | StaticCondition::RecipientAttackingOwnerTarget { .. }
        | StaticCondition::SourceInZone { .. }
        | StaticCondition::DefendingPlayerControls { .. }
        | StaticCondition::SourceIsBlocked
        | StaticCondition::SourceIsEquipped
        | StaticCondition::SourceIsEnchanted
        | StaticCondition::SourceIsPaired
        | StaticCondition::SourceIsMonstrous
        // CR 701.64b: the harnessed designation gates triggered/static abilities
        // (via `TriggerCondition::SourceIsHarnessed` / Layer 6), never an
        // effect-resolution-time `AbilityCondition` — mirror `SourceIsMonstrous`.
        | StaticCondition::SourceIsHarnessed
        | StaticCondition::UnlessPay { .. }
        | StaticCondition::Unrecognized { .. }
        | StaticCondition::RingLevelAtLeast { .. }
        | StaticCondition::EnchantedIsFaceDown
        // CR 311.2 / CR 901.7: plane face-up status is a duration-only continuous-
        // effect condition (evaluated in the layer system), never an
        // effect-resolution-time `AbilityCondition` — lowering returns `None`.
        | StaticCondition::SourceIsFaceUp
        | StaticCondition::SourceControllerEquals { .. }
        // CR 702.166a: Bargain payment is a cost-determination predicate with no
        // effect-resolution (`AbilityCondition`) equivalent.
        | StaticCondition::AdditionalCostPaid
        // CR 725.1: "there is no monarch" is a trigger-only intervening-if; no
        // `AbilityCondition` monarch variant beyond `IsMonarch` exists.
        | StaticCondition::NoMonarch
        // CR 702.11b + CR 120.3: "has dealt damage since entering" is a static-only
        // Layer-6 gate (the conditional hexproof grant) with no effect-resolution
        // (`AbilityCondition`) equivalent. `Not(SourceHasDealtDamage)` is handled by
        // the inner Not sub-match's `_ => None` arm above.
        | StaticCondition::SourceHasDealtDamage { .. }
        | StaticCondition::SourceExertedThisTurn
        // CR 110.5b + CR 611.2b: `IsTapped { scope }` is a duration-only
        // target-relative tap condition (Zygon Infiltrator's copy duration), not
        // an effect-resolution gate — no `AbilityCondition` equivalent.
        | StaticCondition::IsTapped { .. }
        | StaticCondition::CastingAsVariant { .. }
        // CR 401.1 + CR 401.5: the top-of-library gate is a continuous-static-only
        // predicate (Layer 6 / duration `ForAsLongAs`); no effect-resolution
        // (`AbilityCondition`) equivalent — lowering returns `None`.
        | StaticCondition::TopOfLibraryMatches { .. }
        // CR 102.3 + CR 805.4a: the team-aware opponent-turn predicate has
        // no `AbilityCondition` counterpart yet. Return `None` rather than
        // lowering it to `Not(IsYourTurn)`, which would be wrong in 2HG.
        | StaticCondition::DuringOpponentsTurn
        // CR 508.6 + CR 608.2: no `AbilityCondition` equivalent on either scope;
        // `None` for DIFFERENT reasons.
        //
        // Default (`AnyPlayer`) scope: it drives a self-spell cost reduction
        // (Avenge), not an effect-resolution rider.
        //
        // Anchored (`AttackedPlayer`) scope: an `AbilityCondition` is evaluated
        // during RESOLUTION (CR 608.2), by which point the declare-attackers
        // turn-based action is long past and no `declared_attack` is in context;
        // the resolving ability need not belong to an attacking creature at all,
        // so there is no attacker whose latched record could answer. The anchor
        // is structurally unavailable here, not merely unused.
        | StaticCondition::AnyPlayerAttackedYouLastTurn { .. }
        | StaticCondition::None => None,
    }
}

/// CR 603.4 + CR 603.7c + CR 603.7e + CR 400.7: a delayed ability's
/// source-zone intervening-if is checked when the delayed object is put on the
/// stack and again as it resolves, against the source incarnation that created
/// it. This bridge and `strip_activated_head_source_zone_gate` (an activated
/// ability's first instruction) are the only scopes that lower a source-zone
/// condition; every other effect condition stays a strict gap when no
/// effect-time equivalent exists.
fn static_condition_to_delayed_ability_condition(
    sc: &StaticCondition,
    ctx: &mut ParseContext,
) -> Option<AbilityCondition> {
    if !matches!(ctx.trigger_condition_scope, TriggerConditionScope::Delayed) {
        return None;
    }
    source_zone_ability_condition(sc)
}

/// CR 400.7 + CR 608.2c: Lower a pure source-zone condition tree ("~ is on the
/// battlefield", its negation, and `and`/`or` compositions of those) to
/// `AbilityCondition::SourceMatchesFilter` over the source's zone.
///
/// The engine answers `SourceMatchesFilter` against the source incarnation the
/// ability was created or activated from, so a source that changed zones reads
/// false. That is exact only where no earlier instruction of the same resolution
/// can have moved the source, which is why the two scoped callers
/// (`static_condition_to_delayed_ability_condition` and
/// `strip_activated_head_source_zone_gate`) own the decision of where this
/// conversion may run. Any other leaf returns `None`.
fn source_zone_ability_condition(sc: &StaticCondition) -> Option<AbilityCondition> {
    match sc {
        StaticCondition::SourceInZone { zone } => Some(AbilityCondition::SourceMatchesFilter {
            filter: TargetFilter::Typed(TypedFilter {
                properties: vec![FilterProp::InZone { zone: *zone }],
                ..Default::default()
            }),
        }),
        StaticCondition::Not { condition } => {
            source_zone_ability_condition(condition).map(|condition| AbilityCondition::Not {
                condition: Box::new(condition),
            })
        }
        StaticCondition::And { conditions } => Some(AbilityCondition::And {
            conditions: conditions
                .iter()
                .map(source_zone_ability_condition)
                .collect::<Option<Vec<_>>>()?,
        }),
        StaticCondition::Or { conditions } => Some(AbilityCondition::Or {
            conditions: conditions
                .iter()
                .map(source_zone_ability_condition)
                .collect::<Option<Vec<_>>>()?,
        }),
        // Only source-zone leaves and Boolean composition are admitted here.
        // Every other leaf is explicit so a future StaticCondition variant
        // forces a deliberate decision about source-zone semantics.
        StaticCondition::DevotionGE { .. }
        | StaticCondition::IsPresent { .. }
        | StaticCondition::ChosenColorIs { .. }
        | StaticCondition::ChosenLabelIs { .. }
        | StaticCondition::QuantityComparison { .. }
        | StaticCondition::QuantityQuality { .. }
        | StaticCondition::HasMaxSpeed
        | StaticCondition::SpeedGE { .. }
        | StaticCondition::DayNightIs { .. }
        | StaticCondition::HasCounters { .. }
        | StaticCondition::CastVariantPaid { .. }
        | StaticCondition::RecipientHasCounters { .. }
        | StaticCondition::ClassLevelGE { .. }
        | StaticCondition::DefendingPlayerControls { .. }
        | StaticCondition::IsDefendingPlayer { .. }
        | StaticCondition::SourceAttackingAlone
        | StaticCondition::SourceIsAttacking
        | StaticCondition::SourceIsBlocking
        | StaticCondition::SourceIsBlocked
        | StaticCondition::IsMonarch { .. }
        | StaticCondition::HasBoon { .. }
        | StaticCondition::IsInitiative
        | StaticCondition::NoMonarch
        | StaticCondition::HasCityBlessing
        | StaticCondition::HasEnduringStory
        | StaticCondition::CompletedADungeon
        | StaticCondition::WasStartingPlayer { .. }
        | StaticCondition::SpellCastWithVariantThisTurn { .. }
        | StaticCondition::AnyPlayerAttackedYouLastTurn { .. }
        | StaticCondition::PlayerAttackedPlayer { .. }
        | StaticCondition::OpponentPoisonAtLeast { .. }
        | StaticCondition::PlayerIsPoisoned { .. }
        | StaticCondition::UnlessPay { .. }
        | StaticCondition::Unrecognized { .. }
        | StaticCondition::DuringYourTurn
        | StaticCondition::CurrentPhaseIs { .. }
        | StaticCondition::FirstCombatPhaseOfTurn
        | StaticCondition::DuringOpponentsTurn
        | StaticCondition::SharesColorWithMostCommonColorAmongPermanents
        | StaticCondition::SourceEnteredThisTurn
        | StaticCondition::SourceHasDealtDamage { .. }
        | StaticCondition::SourceExertedThisTurn
        | StaticCondition::WasCast { .. }
        | StaticCondition::IsRingBearer
        | StaticCondition::RingLevelAtLeast { .. }
        | StaticCondition::ControlsCommander { .. }
        | StaticCondition::SourceIsTapped
        | StaticCondition::IsTapped { .. }
        | StaticCondition::SourceIsFaceUp
        | StaticCondition::SourceIsSaddled
        | StaticCondition::SourceControllerEquals { .. }
        | StaticCondition::SourceIsEquipped
        | StaticCondition::SourceIsEnchanted
        | StaticCondition::SourceIsMonstrous
        | StaticCondition::SourceIsHarnessed
        | StaticCondition::SourceAttachedToCreature
        | StaticCondition::SourceMatchesFilter { .. }
        | StaticCondition::TopOfLibraryMatches { .. }
        | StaticCondition::RecipientMatchesFilter { .. }
        | StaticCondition::RecipientAttackingOwnerTarget { .. }
        | StaticCondition::SourceIsPaired
        | StaticCondition::EnchantedIsFaceDown
        | StaticCondition::AdditionalCostPaid
        | StaticCondition::CastingAsVariant { .. }
        | StaticCondition::None => None,
    }
}

/// Partial inverse of [`static_condition_to_ability_condition`].
///
/// CR 603.4 + CR 608.2h: When an in-effect `if <condition>` on a continuous
/// keyword-grant clause must be gated per-`StaticDefinition` (Odric, Lunarch
/// Marshal — each granted keyword has its own presence gate), lowering needs
/// the condition back as a `StaticCondition` so it can ride on each
/// `StaticDefinition` rather than gating the whole `AbilityDefinition`.
///
/// Only the variants that `strip_suffix_conditional` can emit for such a
/// clause are inverted; anything else returns `None`, leaving the condition on
/// `AbilityDefinition.condition` as before. The `QuantityCheck { ObjectCount,
/// GE, 1 }` shape — the bridge target of `IsPresent` — is restored to
/// `IsPresent` so the keyword-swap path (`rewrite_condition_keyword`) handles
/// it uniformly.
///
/// Exhaustive on purpose — when you add an `AbilityCondition` variant, decide
/// here whether it bridges (CLAUDE.md: bridges must be kept exhaustive).
pub fn ability_condition_to_static_condition(ac: &AbilityCondition) -> Option<StaticCondition> {
    match ac {
        AbilityCondition::IsYourTurn => Some(StaticCondition::DuringYourTurn),
        // CR 309.7: round-trips the bridge in `static_condition_to_ability_condition`.
        // Only the "any dungeon" reading round-trips — `StaticCondition` has no
        // specific-dungeon spelling, so a specific one has no static form to bridge to.
        AbilityCondition::CompletedDungeon { specific: None } => {
            Some(StaticCondition::CompletedADungeon)
        }
        AbilityCondition::CompletedDungeon { specific: Some(_) } => None,
        // CR 301.5 + CR 303.4: round-trips the bidirectional bridge in
        // `static_condition_to_ability_condition` (a continuous "attached to a
        // creature" gate can ride per-`StaticDefinition`).
        AbilityCondition::SourceAttachedToCreature => {
            Some(StaticCondition::SourceAttachedToCreature)
        }
        // CR 903.3d: round-trips `static_condition_to_ability_condition`'s
        // commander arm, carrying the CR 903.3 `ownership` axis unchanged so
        // "your commander" can never widen to "a commander" in either direction.
        //
        // This inverse has TWO consumers, not just the per-`StaticDefinition`
        // keyword-grant push-down: `triggers::delayed_intervening_if` composes it
        // with `static_condition_to_trigger_condition` to recover the CR 603.4
        // fire-time reading of a delayed triggered ability's intervening-`if`
        // (Fight for the Throne). Declining here would leave that half of CR 603.4
        // unenforceable.
        AbilityCondition::ControlsCommander { ownership } => {
            Some(StaticCondition::ControlsCommander {
                ownership: *ownership,
            })
        }
        AbilityCondition::QuantityCheck {
            lhs,
            comparator,
            rhs,
        } => {
            // `IsPresent`'s bridge target: ObjectCount(filter) >= 1.
            if let (
                QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount { filter },
                },
                Comparator::GE,
                QuantityExpr::Fixed { value: 1 },
            ) = (lhs, comparator, rhs)
            {
                return Some(StaticCondition::IsPresent {
                    filter: Some(filter.clone()),
                });
            }
            Some(StaticCondition::QuantityComparison {
                lhs: lhs.clone(),
                comparator: *comparator,
                rhs: rhs.clone(),
            })
        }
        AbilityCondition::QuantityQuality { quantity, quality } => {
            Some(StaticCondition::QuantityQuality {
                quantity: quantity.clone(),
                quality: *quality,
            })
        }
        AbilityCondition::Not { condition } => Some(StaticCondition::Not {
            condition: Box::new(ability_condition_to_static_condition(condition)?),
        }),
        AbilityCondition::And { conditions } => Some(StaticCondition::And {
            conditions: conditions
                .iter()
                .map(ability_condition_to_static_condition)
                .collect::<Option<Vec<_>>>()?,
        }),
        AbilityCondition::Or { conditions } => Some(StaticCondition::Or {
            conditions: conditions
                .iter()
                .map(ability_condition_to_static_condition)
                .collect::<Option<Vec<_>>>()?,
        }),

        // CR 603.7c + CR 603.7e + CR 400.7: invert only the exact source-zone
        // filter emitted for a delayed payload. A typed filter with any
        // additional type, controller, or property axis remains an ordinary
        // `SourceMatchesFilter` and is intentionally not generalized into
        // `SourceInZone`.
        AbilityCondition::SourceMatchesFilter {
            filter:
                TargetFilter::Typed(TypedFilter {
                    type_filters,
                    controller,
                    properties,
                }),
        } if type_filters.is_empty()
            && controller.is_none()
            && properties.len() == 1
            && matches!(properties.first(), Some(FilterProp::InZone { .. })) =>
        {
            let [FilterProp::InZone { zone }] = properties.as_slice() else {
                unreachable!("guarded by the exact single InZone property check")
            };
            Some(StaticCondition::SourceInZone { zone: *zone })
        }

        // Casting-context conditions — read `SpellContext` / cast history at
        // resolution time; no continuous-evaluation (`StaticCondition`)
        // equivalent.
        AbilityCondition::AdditionalCostPaid { .. }
        | AbilityCondition::AdditionalCostPaidInstead
        | AbilityCondition::AlternativeManaCostPaid
        | AbilityCondition::WasCast { .. }
        | AbilityCondition::CastDuringPhase { .. }
        | AbilityCondition::CastTimingPermission { .. }
        | AbilityCondition::ManaColorSpent { .. }
        | AbilityCondition::ControllerControlledMatchingAsCast { .. }
        | AbilityCondition::CastVariantPaid { .. }
        | AbilityCondition::CastVariantPaidInstead { .. } => None,

        // Resolution-flow conditions — read in-resolution signals (effect
        // outcomes, reveals, resolved targets, zone-change events, player-scope
        // iteration); only meaningful inside `resolve_ability_chain`, never as
        // a continuous-effect gate.
        AbilityCondition::TriggerEventTargetDamagedBySourceThisTurn
        | AbilityCondition::TriggerEventTargetExploitedBySource
        | AbilityCondition::EffectOutcome { .. }
        | AbilityCondition::EventOutcomeWon
        | AbilityCondition::CoinFlipOutcome { .. }
        | AbilityCondition::ChosenLabelIs { .. }
        | AbilityCondition::WhenYouDo
        | AbilityCondition::RevealedHasCardType { .. }
        | AbilityCondition::ObjectsShareQuality { .. }
        | AbilityCondition::TargetSharesNameWithOtherExiledThisWay { .. }
        | AbilityCondition::PreviousEffectAmount { .. }
        | AbilityCondition::TargetHasKeywordInstead { .. }
        | AbilityCondition::TargetMatchesFilter { .. }
        // CR 601.2c + CR 115.1: reads the resolved ability's declared targets;
        // a resolution-flow guard with no continuous-effect (StaticCondition) form.
        | AbilityCondition::HasObjectTarget
        | AbilityCondition::TriggeringSpellTargetsFilter { .. }
        | AbilityCondition::ZoneChangeObjectMatchesFilter { .. }
        | AbilityCondition::ZoneChangedThisWay { .. }
        | AbilityCondition::CostPaidObjectMatchesFilter { .. }
        | AbilityCondition::ConditionInstead { .. }
        | AbilityCondition::AbilityUseCountThisTurn { .. }
        // CR 508.6: retrospective player-pair test reads resolved targets;
        // a resolution-flow guard with no continuous-effect form.
        | AbilityCondition::PlayerAttackedPlayer { .. }
        | AbilityCondition::ScopedPlayerMatches { .. } => None,
        AbilityCondition::DiscardedCardMatchesFilter { .. } => None,

        AbilityCondition::CurrentPhaseIs { phases } => Some(StaticCondition::CurrentPhaseIs { phases: phases.clone() }),
        // No `StaticCondition` counterpart exists for these game-state
        // predicates.
        AbilityCondition::FirstCombatPhaseOfTurn
        | AbilityCondition::FirstEndStepOfTurn
        | AbilityCondition::DayNightIsNeither
        | AbilityCondition::SourceLacksKeyword { .. } => None,

        // A `StaticCondition` counterpart exists, but `strip_suffix_conditional`
        // never emits these shapes for per-`StaticDefinition` keyword-grant
        // gates, so the condition stays on `AbilityDefinition.condition` as
        // before. Invert here if the lowering path ever needs them.
        AbilityCondition::SourceEnteredThisTurn
        | AbilityCondition::HasMaxSpeed
        | AbilityCondition::IsMonarch
        | AbilityCondition::IsInitiative
        | AbilityCondition::HasCityBlessing
        | AbilityCondition::HasEnduringStory
        | AbilityCondition::IsRingBearer
        | AbilityCondition::WasStartingPlayer { .. }
        | AbilityCondition::SpellCastWithVariantThisTurn { .. }
        | AbilityCondition::SourceIsTapped
        | AbilityCondition::SourceMatchesFilter { .. }
        | AbilityCondition::PostReplacementDamageSourceMatchesFilter { .. }
        | AbilityCondition::DayNightIs { .. }
        | AbilityCondition::ControllerControlsMatching { .. } => None,
    }
}

/// CR 508.1a + CR 608.2c: "you attacked with <filter> [this turn]" — a filtered
/// attack-history gate. Recognizes the count form ("N or more creatures",
/// filter `None`), the token / commander / self forms, and a trailing type or
/// subtype phrase, producing a `QuantityCheck` against the (optionally filtered)
/// `AttackedThisTurn` count. Covers Neyali ("a token"), Neriv ("a commander"),
/// Boros Strike-Captain ("three or more creatures"), Goblin Researcher ("~").
fn parse_attacked_with_filter_condition(text: &str) -> Option<AbilityCondition> {
    let trimmed = text.trim().trim_end_matches('.').trim();
    let lower = trimmed.to_lowercase();
    // Strip "you['ve] attacked with ".
    let ((), after_verb) = nom_on_lower(trimmed, &lower, |i| {
        value(
            (),
            preceded(
                alt((tag::<_, _, OracleError<'_>>("you've "), tag("you "))),
                tag("attacked with "),
            ),
        )
        .parse(i)
    })?;
    // Strip an optional trailing " this turn".
    let after_verb = after_verb.trim();
    let after_lower = after_verb.to_lowercase();
    // CR 508.6: drop a trailing " this turn" if present. The closure yields `()`
    // (the `take_until` prefix borrows the lowercase local and must not escape);
    // the body is sliced from the ORIGINAL text using the mapped-back remainder.
    let body = match nom_on_lower(after_verb, &after_lower, |i| {
        value(
            (),
            terminated(
                take_until::<_, _, OracleError<'_>>(" this turn"),
                tag(" this turn"),
            ),
        )
        .parse(i)
    }) {
        Some(((), remainder)) => {
            &after_verb[..after_verb.len() - remainder.len() - " this turn".len()]
        }
        None => after_verb,
    }
    .trim();
    let body_lower = body.to_lowercase();

    let make = |filter: Option<TargetFilter>, count: i32| {
        Some(AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::AttackedThisTurn {
                    scope: CountScope::Controller,
                    filter,
                },
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: count },
        })
    };

    // Count form: "<N> [or more] creature(s)" — unfiltered attacker count.
    if let Ok((rest, n)) = nom_primitives::parse_number(body_lower.as_str()) {
        let rest = rest.trim_start();
        let (rest, _) = opt(tag::<_, _, OracleError<'_>>("or more "))
            .parse(rest)
            .ok()?;
        if matches!(rest.trim(), "creatures" | "creature") {
            return make(None, n as i32);
        }
    }

    // Self-reference (Goblin Researcher "attacked with ~").
    if matches!(body_lower.as_str(), "~" | "this creature" | "it") {
        return make(Some(TargetFilter::SelfRef), 1);
    }

    // Drop a leading article, then recognize token / commander / a type or
    // subtype phrase. A bare "a creature" is the unfiltered count of 1.
    let noun = nom_on_lower(body, &body_lower, |i| {
        value((), alt((tag::<_, _, OracleError<'_>>("a "), tag("an ")))).parse(i)
    })
    .map(|((), rest)| rest)
    .unwrap_or(body)
    .trim();
    let noun_lower = noun.to_lowercase();
    if noun_lower == "creature" {
        return make(None, 1);
    }
    if noun_lower == "token" {
        return make(
            Some(TargetFilter::Typed(
                TypedFilter::creature().properties(vec![FilterProp::Token]),
            )),
            1,
        );
    }
    if noun_lower == "commander" {
        return make(
            Some(TargetFilter::Typed(
                TypedFilter::creature().properties(vec![FilterProp::IsCommander]),
            )),
            1,
        );
    }
    // Type / subtype phrase ("a Wolf or Werewolf", etc.).
    let (filter, rest) = parse_type_phrase_folding(noun);
    if rest.trim().is_empty() && !matches!(filter, TargetFilter::Any) {
        return make(Some(filter), 1);
    }
    None
}

/// Subject of an anaphoric status predicate ("it's tapped" / "~ is suspected").
/// Distinguishes the two condition seams the status maps to: the chosen target
/// (`Anaphoric` → `TargetMatchesFilter`, evaluated against the ability's first
/// object target / triggering subject) versus the ability's own permanent
/// (`SelfSource` → `SourceMatchesFilter`, evaluated against `ability.source_id`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusSubject {
    /// "it" / "that creature" — the trigger/ability's chosen object target.
    Anaphoric,
    /// "~" / "this creature" — the ability's own source permanent.
    SelfSource,
}

/// Map a self-subject permanent-status `FilterProp` to its dedicated precise
/// `AbilityCondition` variant, if one exists. Returns `None` for predicates that
/// the engine only models as a runtime filter property (no precise variant), so
/// the caller falls back to `SourceMatchesFilter`.
///
/// CLAUDE.md prefers the precise typed variant over a generic filter. The
/// anaphoric self-subject status arm (Repeat Offender's "~ is suspected", etc.)
/// must therefore NOT shadow the established `parse_inner_condition` →
/// `static_condition_to_ability_condition` mapping that produces these precise
/// variants for the same printed text. "tapped" has `SourceIsTapped`
/// (CR 110.5: tapped/untapped is a permanent status); "suspected" has no
/// `SourceIsSuspected` (CR 701.60b), so it returns `None`.
fn precise_source_condition_for_prop(prop: &FilterProp) -> Option<AbilityCondition> {
    match prop {
        // CR 110.5: "~ is tapped" reads the source's tapped status → the
        // dedicated tapped predicate.
        FilterProp::Tapped => Some(AbilityCondition::SourceIsTapped),
        _ => None,
    }
}

/// CR 608.2c + CR 601.2b: Categorical anaphoric/self status recognizer for the
/// "if <subject> is[n't] <status>" intervening clause that gates an `else`
/// branch. Composes three orthogonal axes — none enumerated as full-string
/// `tag()`s:
///   - subject: "it" / "that creature" (the chosen target, longest-first to
///     absorb the "it's" / "it isn't" contractions) vs. "~" / "this creature"
///     (the source). The subject choice selects which condition seam is used.
///   - copula/polarity: affirmative ("is " / "'s ") vs. negated ("isn't " /
///     "is not ").
///   - predicate: a permanent-status `FilterProp` the runtime filter already
///     evaluates (CR 701.60b suspected, CR 110.5 tapped).
///
/// Returns the typed `(StatusSubject, negated, FilterProp)` triple; the caller
/// builds the `Typed([prop])` filter, picks `TargetMatchesFilter` (Anaphoric) or
/// `SourceMatchesFilter` (SelfSource), and wraps in `Not` when negated. Covers
/// Shackle Slinger ("it's tapped"), Agrus Kos ("it's suspected"), and Repeat
/// Offender ("~ is suspected" on a self-targeting activated ability).
fn parse_anaphoric_status_predicate(
    input: &str,
) -> OracleResult<'_, (StatusSubject, bool, FilterProp)> {
    let (rest, subject) = alt((
        // The "it's"/"it isn't" contractions share the "it" stem; consume the
        // bare subject token here (no trailing space) and let the copula axis
        // below absorb the separator uniformly via `opt(char(' '))`.
        value(
            StatusSubject::Anaphoric,
            alt((tag("that creature"), tag("it"))),
        ),
        value(
            StatusSubject::SelfSource,
            alt((tag("this creature"), tag("~"))),
        ),
    ))
    .parse(input)?;
    // Single optional separator between subject and copula — handles both the
    // contracted "it's" (no space) and the spaced "it is" / "~ is" forms.
    let (rest, _) = opt(char(' ')).parse(rest)?;
    let (rest, negated) = alt((
        value(true, alt((tag("isn't "), tag("is not ")))),
        value(false, alt((tag("'s "), tag("is ")))),
    ))
    .parse(rest)?;
    let (rest, prop) = alt((
        // CR 701.60b: suspected designation. CR 110.5: tapped status.
        value(FilterProp::Suspected, tag("suspected")),
        value(FilterProp::Tapped, tag("tapped")),
    ))
    .parse(rest)?;
    Ok((rest, (subject, negated, prop)))
}

/// CR 702.119a-c + CR 702.187b: Recognize "[possessive subject] <emerge|mayhem>
/// cost was paid" as an `AbilityCondition::CastVariantPaid { variant }`. Only
/// Emerge (Adipose Offspring) and Mayhem (Sandman's Quicksand) route through the
/// generic trailing-"instead" path (`ConditionInstead`, via `build_instead_def`);
/// the pre-existing sneak / ninjutsu / surge / spectacle / prowl "instead" cards
/// keep their established `strip_additional_cost_conditional` (Route-2 →
/// `CastVariantPaidInstead`) path, so the membership filter prevents any
/// regression. Dispatch is nom `tag()`, never contains/find. `lower` is the
/// already-lowercased condition fragment with any leading "if " stripped.
fn parse_cast_variant_cost_paid_condition(lower: &str) -> Option<AbilityCondition> {
    use crate::parser::oracle_trigger::CAST_VARIANT_COST_PAID_PHRASES;
    // Optional possessive subject ("this creature's" / "this spell's" /
    // "this permanent's" / "its" / "~'s") — normalization, not dispatch.
    let (input, _) = opt(alt((
        tag::<_, _, OracleError<'_>>("this creature's "),
        tag("this spell's "),
        tag("this permanent's "),
        tag("its "),
        tag("~'s "),
        tag("~’s "),
    )))
    .parse(lower)
    .ok()?;
    CAST_VARIANT_COST_PAID_PHRASES
        .iter()
        .filter(|&&(_, variant)| {
            matches!(variant, CastVariantPaid::Emerge | CastVariantPaid::Mayhem)
        })
        .find_map(|&(phrase, variant)| {
            let (rest, _) = tag::<_, _, OracleError<'_>>(phrase).parse(input).ok()?;
            // CR 603.4: allow an optional "this turn" tail, then require the
            // fragment to be fully consumed so partial matches don't leak.
            let (rest, _) = opt(tag::<_, _, OracleError<'_>>(" this turn"))
                .parse(rest)
                .ok()?;
            rest.trim()
                .is_empty()
                .then_some(AbilityCondition::CastVariantPaid {
                    variant,
                    subject: ObjectScope::Source,
                })
        })
}

/// CR 702.185a: keyword tokens recognized inside "was cast for its <variant>
/// cost". Table-driven `value(variant, tag(phrase))` dispatch so the class
/// extends by adding a row — any future `CastVariantPaid` member whose cards
/// use the "was cast for its X cost" phrasing slots in here. Today only Warp
/// (Full Bore) uses this target-scoped phrasing.
const CAST_FOR_VARIANT_PHRASES: &[(&str, CastVariantPaid)] = &[("warp", CastVariantPaid::Warp)];

/// Consume a `<variant>` keyword from `CAST_FOR_VARIANT_PHRASES`, returning the
/// typed `CastVariantPaid`. Pure nom `value(variant, tag(phrase))` over the
/// table — never `contains`/`find`/`split`.
fn parse_cast_for_variant(input: &str) -> OracleResult<'_, CastVariantPaid> {
    for &(phrase, variant) in CAST_FOR_VARIANT_PHRASES {
        if let Ok((rest, v)) = value(variant, tag::<_, _, OracleError<'_>>(phrase)).parse(input) {
            return Ok((rest, v));
        }
    }
    Err(nom::Err::Error(OracleError::new(
        input,
        nom::error::ErrorKind::Tag,
    )))
}

/// CR 115.1 + CR 608.2c + CR 702.185a: target-scoped "<that creature> was cast
/// for its <variant> cost [this turn]" rider — Full Bore's "if that creature was
/// cast for its warp cost, it also gains trample and haste". "that creature"
/// anaphors to the +3/+2 target permanent (CR 115.1), so the produced condition
/// is `subject: ObjectScope::Target` — distinct from the source-scoped "if its
/// warp cost was paid" form (CR 113.7). Pure nom: `parse_target_anaphoric_subject`
/// (which cannot match "a spell", so there is no overlap with the turn-wide
/// `SpellCastWithVariantThisTurn` path) + the " was cast for its " / " cost"
/// anchors + the table-driven variant dispatch. The caller wraps this in
/// `all_consuming`, so the " cost" anchor plus full consumption forbid any
/// partial / mis-bound match.
fn parse_target_cast_variant_paid_condition(input: &str) -> OracleResult<'_, AbilityCondition> {
    let (rest, _) = parse_target_anaphoric_subject(input)?;
    let (rest, _) = tag(" was cast for its ").parse(rest)?;
    let (rest, variant) = parse_cast_for_variant(rest)?;
    let (rest, _) = tag(" cost").parse(rest)?;
    let (rest, _) = opt(tag(" this turn")).parse(rest)?;
    Ok((
        rest,
        AbilityCondition::CastVariantPaid {
            variant,
            subject: ObjectScope::Target,
        },
    ))
}

/// Text wrapper for `parse_target_cast_variant_paid_condition`: lowercases,
/// trims a trailing period, and requires full consumption (`all_consuming`).
fn parse_target_cast_variant_paid_condition_text(text: &str) -> Option<AbilityCondition> {
    let lower = text.trim().trim_end_matches('.').to_ascii_lowercase();
    let parsed = all_consuming(parse_target_cast_variant_paid_condition)
        .parse(lower.as_str())
        .ok()
        .map(|(_, c)| c);
    parsed
}

fn condition_conjuncts(text: &str) -> impl Iterator<Item = &str> {
    text.split(" and ") // allow-noncombinator: structural conjunction split, conjuncts parsed by nom dispatchers
}

fn split_on_or_if(input: &str) -> Option<(&str, &str)> {
    terminated(
        take_until::<_, _, OracleError<'_>>(" or if "),
        tag::<_, _, OracleError<'_>>(" or if "),
    )
    .parse(input)
    .ok()
    .map(|(rest, disjunct)| (disjunct, rest))
}

/// One disjunct of an " or if " chain. Beyond the shared dispatcher it accepts
/// the target-anaphoric "it's a <type>" gate and the symbolic "{G}{W} was spent
/// to cast this spell" gate, which the effect-suffix path owns.
fn parse_or_if_disjunct(
    text: &str,
    ctx: &mut ParseContext,
    scope: ConditionScope,
) -> Option<(AbilityCondition, LeadingConditionRoute)> {
    try_routed_nom_condition_in_scope(text, ctx, scope).or_else(|| {
        parse_its_a_type_condition(text, ctx)
            .or_else(|| parse_condition_text(text))
            .map(|condition| (condition, LeadingConditionRoute::General))
    })
}

/// CR 608.2c: Parse an " or if "-connected disjunction of condition clauses into
/// `AbilityCondition::Or`. Each disjunct is a full condition (the connective
/// re-introduces "if"), so the clause is split on every " or if " boundary and
/// each side is recursed back through `try_nom_condition_as_ability_condition`.
///
/// The binding is all-or-nothing: if ANY disjunct fails to parse, the whole
/// function returns None so the caller leaves the gate unrepresented (honest
/// `Condition_If` fallthrough) rather than firing the effect on a partial
/// condition. The disjuncts themselves carry no " or if ", so the recursion
/// short-circuits on the guard below — no unbounded recursion. The returned
/// route merges every disjunct's ([`LeadingConditionRoute::merge`]).
fn parse_or_if_disjunction(
    text: &str,
    ctx: &mut ParseContext,
    scope: ConditionScope,
) -> Option<(AbilityCondition, LeadingConditionRoute)> {
    let lower = text.to_lowercase();
    // The first split doubles as the guard: no " or if " connective means this is
    // not a disjunction, so the single-arm dispatchers should handle the clause.
    let (first_disjunct, mut remaining) = split_on_or_if(lower.as_str())?;
    let (first, mut route) = parse_or_if_disjunct(first_disjunct.trim(), ctx, scope)?;
    let mut conditions = vec![first];
    loop {
        let (disjunct, rest) = match split_on_or_if(remaining) {
            Some((disjunct, rest)) => (disjunct, Some(rest)),
            None => (remaining, None),
        };
        let (condition, disjunct_route) = parse_or_if_disjunct(disjunct.trim(), ctx, scope)?;
        route = route.merge(disjunct_route);
        conditions.push(condition);
        match rest {
            Some(r) => remaining = r,
            None => break,
        }
    }
    Some((AbilityCondition::Or { conditions }, route))
}

/// CR 613.1f + CR 702.1: single authority for lowering a keyword-presence
/// ANAPHOR ("if it has <kw>" / "if it doesn't have <kw>") onto a
/// `KeywordKind`-level `FilterProp`.
///
/// Both polarities must answer the same question at the same seam, and both
/// must survive the subject being OFF the battlefield — the whole class exiles
/// its subject first (suspend, foretell, time counters). Only the kind-level
/// props (`HasKeywordKind` / `WithoutKeywordKind`) do that: they route through
/// `object_has_effective_keyword_kind`, which consults the off-zone Layer-6
/// ledger, while the object-level props read `obj.keywords`, which the layer
/// system never refreshes in exile.
///
/// Returns `None` — a deliberate strict failure, leaving the clause to the
/// swallowed-clause / `Unimplemented` path so coverage stays honest — when
/// `Keyword::kind()` does NOT identify the parsed ability
/// ([`Keyword::kind_identifies_ability`] documents both families). Falling back
/// to `FilterProp::WithKeyword`/`WithoutKeyword` there is NOT an option: those
/// are discriminant-matched on the live path, so they cannot separate
/// protection from red from protection from blue, and they read the stale
/// off-zone keyword vec besides — i.e. they would reintroduce the
/// always-wrong-guard failure mode this lowering exists to remove.
fn keyword_presence_kind(keyword: &Keyword) -> Option<crate::types::keywords::KeywordKind> {
    keyword.kind_identifies_ability().then(|| keyword.kind())
}

pub(super) fn try_nom_condition_as_ability_condition(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<AbilityCondition> {
    try_routed_nom_condition_as_ability_condition(text, ctx).map(|(condition, _)| condition)
}

/// [`try_nom_condition_as_ability_condition`], also naming the recognizer family
/// ([`LeadingConditionRoute`]) that produced the gate. Same arms, same
/// precedence: each arm labels its own result, and the " or if " disjunction
/// arm merges its disjuncts' routes, so a P/T threshold disjunct is named even
/// inside an `Or`.
pub(super) fn try_routed_nom_condition_as_ability_condition(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<(AbilityCondition, LeadingConditionRoute)> {
    try_routed_nom_condition_in_scope(text, ctx, ConditionScope::General)
}

/// The result of lowering a "during any turn <condition>" play-window
/// condition ([`parse_turn_window_condition`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TurnWindowCondition {
    /// The condition's play-time form.
    Static(StaticCondition),
    /// The condition authority recognized the text, but on a binding route
    /// or with no `StaticCondition` form, so it cannot be evaluated per play
    /// attempt.
    Unbridgeable,
}

/// CR 508.6 + CR 601.3: lower a 'during any turn' window condition through the
/// single condition authority. `None` means the condition is not recognized.
/// The authority runs on a scratch context so its binding side effects stay
/// off the caller's context.
pub(super) fn parse_turn_window_condition(
    text: &str,
    ctx: &ParseContext,
) -> Option<TurnWindowCondition> {
    let mut scratch = ctx.clone();
    let (condition, LeadingConditionRoute::General) =
        try_routed_nom_condition_in_scope(text, &mut scratch, ConditionScope::General)?
    else {
        return Some(TurnWindowCondition::Unbridgeable);
    };
    Some(ability_condition_to_static_condition(&condition).map_or(
        TurnWindowCondition::Unbridgeable,
        TurnWindowCondition::Static,
    ))
}

fn try_routed_nom_condition_in_scope(
    text: &str,
    ctx: &mut ParseContext,
    scope: ConditionScope,
) -> Option<(AbilityCondition, LeadingConditionRoute)> {
    let lower = text.to_lowercase();

    // CR 508.4 + CR 608.2c + CR 701.42: attacking meld-pair conditions are
    // resolution-time leading conditions. Keep them in the shared condition
    // dispatcher so trigger, activated-ability, and ordinary effect chains all
    // obtain the same typed source/partner predicates.
    if let Some((condition, ..)) = super::meld::parse_live_pair_ability_condition(text) {
        return Some((condition, LeadingConditionRoute::General));
    }

    // CR 608.2c: "<condition A> or if <condition B>" disjunction (Reptilian
    // Recruiter: "If that creature's power is 2 or less or if you control another
    // Lizard, ..."). Each disjunct is a complete condition clause (the second
    // re-introduces "if"), so peel on " or if " and recurse every disjunct through
    // this dispatcher; bind `Or` only when EVERY disjunct parses. Tried first so a
    // disjunction wins over any single-arm match on its leading disjunct.
    if let Some(routed) = parse_or_if_disjunction(text, ctx, scope) {
        return Some(routed);
    }

    // A leading token-result guard outside the ordinary chain registration
    // must stop before the generic "you didn't" fallback can claim it.
    if !matches!(scope, ConditionScope::General)
        && parse_no_token_created_this_way(&lower).is_some()
    {
        return None;
    }

    // CR 505.1 + CR 102.1 + CR 608.2c: resolution-time "it is[n't] your/a [phase]"
    // current-phase gate (Dose of Dawnglow: "if it isn't your main phase").
    // Placed before every anaphoric arm: the subject "it" here is an expletive
    // (it never anaphors to a target), and the `all_consuming` wrap over the
    // unique "it … your/a <phase>" shape forbids any partial / mis-bound match.
    if let Ok((_, condition)) = all_consuming(preceded(
        peek(tag("it")),
        nom_condition::parse_current_phase_condition,
    ))
    .parse(lower.as_str())
    {
        let condition = static_condition_to_ability_condition(&condition, ctx)?;
        return Some((condition, LeadingConditionRoute::General));
    }

    // CR 508.1a: "you attacked with <filter> [this turn]" filtered attack-history gate.
    if let Some(condition) = parse_attacked_with_filter_condition(lower.as_str()) {
        return Some((condition, LeadingConditionRoute::General));
    }

    // CR 508.1a + CR 603.4: target-anaphoric "it [didn't] attack this turn"
    // combat-history gate (Aggression end-step trigger, Berserk delayed trigger).
    // Tried after the controller-scoped "you attacked with" form above, whose
    // subject parser cannot match the anaphoric "it"/"that creature".
    if let Some(condition) = parse_target_attacked_this_turn_condition_text(lower.as_str()) {
        return Some((condition, LeadingConditionRoute::General));
    }

    // CR 400.7 + CR 608.2c: per-target "if <subject> entered this turn" ETB gate
    // (Malamet Battle Glyph). Registered right after the attacked-this-turn
    // sibling and BEFORE the control-count / existential paths: its
    // `all_consuming` wrap and anaphor/"the <type>"-only subject parser reject
    // control-count ("if you control a creature that entered this turn"),
    // existential ("if a creature entered the battlefield this turn"), and the
    // source-referential "~ entered this turn" (SourceEnteredThisTurn) forms, so
    // those still reach their own recognizers.
    if let Some(condition) = parse_target_entered_this_turn_condition_text(lower.as_str()) {
        return Some((condition, LeadingConditionRoute::General));
    }

    // CR 608.2c + CR 205.3m: target-anaphoric type / subtype-membership gate
    // ("that creature is a Mutant, Ninja, or Turtle" — Turtle Van). Tried after
    // the more specific anaphoric combat-history form above; its predicate tail is
    // a type/subtype phrase, so it does not collide with the bare-color form
    // (which `parse_condition_text` handles separately).
    if let Some(condition) = parse_target_type_membership_condition_text(
        lower.as_str(),
        ctx.chain_declared_object_target.as_ref(),
    ) {
        return Some((condition, LeadingConditionRoute::General));
    }

    // CR 608.2c + CR 400.7: target-anaphoric reflexive object-property gate —
    // "it was dealt damage this turn" / "it had mana value 3 or less" / "that
    // creature had power 2 or less" / "that creature is attacking". The rider
    // condition for the "<removal/bounce/damage>, then conditional bonus" class
    // (Consuming Ashes, Sold Out, Driftgloom Coyote, Wisecrack). Placed after the
    // more specific combat-history and type-membership forms above and before the
    // bare-color / parse_inner_condition fallbacks: the predicate is a
    // parameterized object characteristic (dealt-damage, combat status, mana
    // value, P/T), so it must not preempt the type/color recognizers.
    if let Some(condition) = parse_target_reflexive_property_condition_text(lower.as_str()) {
        return Some((condition, LeadingConditionRoute::General));
    }

    // CR 115.1 + CR 208.1 + CR 608.2c: target-anaphoric P/T threshold —
    // possessive "that creature's power is 2 or less" / "that permanent's
    // toughness is exactly N" (Depressurize, Gore Vassal, Reptilian disjunct A)
    // and present-possession "that creature has power 4 or greater" (Strider,
    // Dormant Grove, Yavimaya Bloomsage). Placed right after the reflexive arm
    // (which matches neither the possessive "'s ... is N" nor the "has" form) so
    // it wins over the generic `parse_cda_quantity` path downstream that would
    // otherwise mis-scope the subject to `Power { CostPaidObject }`, and over the
    // target-has gate in `mod.rs` that would fail it closed as `Keyword::Unknown`.
    if let Some(condition) = parse_target_pt_threshold_condition_text(lower.as_str()) {
        return Some((condition, LeadingConditionRoute::TargetPtThreshold));
    }

    // CR 202.3 + CR 608.2c: "that spell's mana value was 3 or less" (Reject Imperfection,
    // Sound the Trumpets), "that permanent's mana value was 3 or less" (Carnivorous Canopy,
    // Vindictive Triumph), "that spell has mana value 5 or greater" (Prismari Apprentice,
    // Herald of Ilharg), "that card has mana value N or less" (Break Out, Turntimber
    // Symbiosis): the mana-value leaf of the threshold family, with the demonstrative
    // noun deciding the referent. CR 608.2c + CR 603.2: the same noun router reads the
    // copula of "that spell" ("that spell is a Lesson", Toph, Hardheaded Teacher; "that
    // spell was all colors", Jenson Carthalion, Druid Exile).
    if let Some(routed) = parse_referent_noun_condition_text(lower.as_str(), ctx) {
        return Some(routed);
    }

    try_unrouted_nom_condition_tail(text, ctx)
        .map(|condition| (condition, LeadingConditionRoute::General))
}

/// The arms of [`try_routed_nom_condition_as_ability_condition`] after the
/// target P/T threshold recognizer, in the same order. None of them is covered
/// by this route's binding guard (sibling target-anaphoric families keep their
/// existing behavior), so the routed dispatcher labels every result here
/// [`LeadingConditionRoute::General`].
fn try_unrouted_nom_condition_tail(text: &str, ctx: &mut ParseContext) -> Option<AbilityCondition> {
    use crate::parser::oracle_nom::condition::parse_inner_condition;

    let lower = text.to_lowercase();

    if let Some(condition) = parse_you_controlled_parent_target_condition(lower.as_str()) {
        return Some(condition);
    }

    // CR 109.4 + CR 608.2c: "an opponent controls that creature" — first object
    // target is opponent-controlled (Fear of Immobility stun gate).
    if let Some(condition) = parse_opponent_controls_target_condition(lower.as_str()) {
        return Some(condition);
    }

    // CR 111.1 + CR 608.2c: "the token is a/an <type>" — the just-created token
    // matches a type (Yenna, Redtooth Regent untap/scry gate).
    if let Some(condition) = parse_the_token_is_type_condition(lower.as_str()) {
        return Some(condition);
    }

    if let Some(condition) = parse_entered_or_cast_from_zone_ability_condition(lower.as_str()) {
        return Some(condition);
    }

    // CR 702.119a-c: "[possessive] emerge cost was paid" → CastVariantPaid { Emerge },
    // routing Adipose Offspring's "instead create X of those tokens" body through
    // the ConditionInstead token-reproduction path.
    if let Some(condition) = parse_cast_variant_cost_paid_condition(lower.as_str()) {
        return Some(condition);
    }

    // CR 115.1 + CR 608.2c + CR 702.185a: target-scoped "that creature was cast
    // for its warp cost" (Full Bore) → CastVariantPaid { subject: Target }.
    // Tried after the source-scoped "[possessive] X cost was paid" form above:
    // the subject here is a target anaphor ("that creature"/"it"), not a
    // possessive cost reference, so the two are lexically disjoint.
    if let Some(condition) = parse_target_cast_variant_paid_condition_text(lower.as_str()) {
        return Some(condition);
    }

    if let Some(condition) = parse_zone_change_object_matches_filter_condition(lower.as_str()) {
        return Some(condition);
    }

    // CR 608.2c: trailing "this way" outcome gate — "[effect] if at least one
    // <filter> was <verb> this way". CR 608.2c explicitly defines that later
    // text on a card may reference an earlier instruction in the same effect
    // ("if that spell is countered this way") — here "this way" names the set
    // of objects affected by the immediately-preceding instruction. The suffix
    // lands here after
    // `strip_suffix_conditional` peels the effect, so the residual condition
    // text is the bare existential "<quantifier> <filter> (was|is) <verb> this
    // way". Delegate to the shared `parse_zone_changed_this_way_clause`
    // combinator — the same authority the leading-form
    // `strip_if_you_do_conditional` uses — so prefix ("if a creature card is
    // exiled this way, …") and suffix ("… if at least one creature card was
    // exiled this way") forms produce the identical
    // `AbilityCondition::ZoneChangedThisWay { filter, destination: None }` representation.
    if let Some(condition) = parse_outcome_this_way_condition(lower.as_str()) {
        return Some(condition);
    }

    if let Some(condition) = parse_target_supertype_condition_text(lower.as_str()) {
        return Some(condition);
    }

    if let Some(condition) = parse_cost_paid_object_matches_filter_condition(lower.as_str()) {
        return Some(condition);
    }

    if let Some(condition) = parse_previous_effect_excess_damage_condition(lower.as_str()) {
        return Some(condition);
    }

    // CR 120.3 + CR 608.2c: "a Dragon is dealt damage this way" — the plain-damage
    // channel of the "this way" back-reference, tried immediately after its more
    // specific `excess` sibling above (the `excess` token stops this arm's verb
    // tag, so the two can never contend). Both are `all_consuming`, so neither can
    // partially consume the other's clause.
    if let Some(condition) = parse_previous_effect_typed_damage_recipient_condition(lower.as_str())
    {
        return Some(condition);
    }

    if let Some(condition) = parse_die_result_condition(lower.as_str()) {
        return Some(condition);
    }

    if let Some(condition) = parse_objects_share_quality_condition(text, ctx) {
        return Some(condition);
    }

    // CR 702.62a + CR 608.2c + CR 608.2k + CR 400.7: "it doesn't have [keyword]" /
    // "it does not have [keyword]" — the negative-polarity twin of the "it has
    // [keyword]" arm later in this same function.
    //
    // `it` is an ANAPHOR to the object introduced by the preceding instruction,
    // by the ability's COST, or by the trigger condition — CR 608.2k enumerates
    // all three — and NOT to the ability's source. This arm emits the
    // CONTEXT-FREE (target / trigger-subject) reading;
    // `rewrite_keyword_anaphor_for_cost_paid_parent` (oracle_effect/mod.rs)
    // re-anchors it to `CostPaidObjectMatchesFilter` when the preceding clause
    // binds its subject through the cost. That split mirrors
    // `rewrite_cost_paid_exiled_reflexive_for_effect_exile_parent`, whose doc
    // states the governing principle: only the clause context can disambiguate
    // these subject classes.
    //
    // This arm previously emitted `SourceLacksKeyword`, whose evaluator reads
    // `ability.source_id` — making the guard unconditionally true for every card
    // whose `it` is not the source (Kang Prime, Jhoira of the Ghitu, Suspend,
    // Delay, …), so an exiled card that already had the keyword was re-granted
    // and its printed parameters clobbered.
    //
    // CR 613.1f + CR 702.62b: the prop is the KIND-level, off-zone-aware
    // `WithoutKeywordKind`, not `WithoutKeyword`. `WithoutKeyword` reads
    // `obj.keywords`, which the layer system refreshes only for battlefield,
    // hand, and stack objects — never exile, where most of this class evaluates.
    // `WithoutKeywordKind` routes through `object_has_effective_keyword_kind` on
    // the live path and through the zone-change record's keywords on the snapshot
    // path, so BOTH lowering targets read it correctly. It is also the CR-correct
    // reading: CR 702.62a defines suspend as "Suspend N—[cost]", so "it doesn't
    // have suspend" is a keyword-ABILITY presence test, parameters aside.
    //
    // The kind-level prop is only sound where `Keyword::kind()` IDENTIFIES the
    // ability, which is NOT every keyword — `keyword_presence_kind` below is the
    // single authority for that test and strict-fails the rest.
    if let Ok((keyword_text, _)) = alt((
        tag::<_, _, OracleError<'_>>("it doesn't have "),
        tag("it does not have "),
    ))
    .parse(lower.as_str())
    {
        let keyword: Keyword = keyword_text
            .trim()
            .parse()
            .unwrap_or(Keyword::Unknown(String::new()));
        if let Some(value) = keyword_presence_kind(&keyword) {
            return Some(referent_condition(
                TargetFilter::Typed(TypedFilter {
                    properties: vec![FilterProp::WithoutKeywordKind { value }],
                    ..Default::default()
                }),
                ReferentTense::Present,
                ObjectScope::Target,
                None,
            ));
        }
    }

    // CR 702.145d + CR 731.1: "it's neither day nor night" — Daybound/Nightbound ETB initialization.
    if tag::<_, _, OracleError<'_>>("it's neither day nor night")
        .parse(lower.as_str())
        .is_ok()
    {
        return Some(AbilityCondition::DayNightIsNeither);
    }

    // CR 500.8 + CR 506.1 + CR 109.5 + CR 608.2c: "it's the first combat phase
    // of [the|your] turn" is recognized by the shared `parse_inner_condition`
    // authority (`parse_first_combat_phase_of_turn`) and lowered through the
    // generic fallback below, which requires the whole condition to be
    // consumed. The possessive axis composes `IsYourTurn` there (CR 109.5), so
    // no effect-local arm is needed.

    // CR 500.8 + CR 513.1: "it's the first end step of the turn" — end-step
    // sibling of the combat-phase gate above (Y'shtola Rhul's loop guard).
    if tag::<_, _, OracleError<'_>>("it's the first end step of the turn")
        .parse(lower.as_str())
        .is_ok()
    {
        return Some(AbilityCondition::FirstEndStepOfTurn);
    }

    // CR 608.2c + CR 602.2a: "how many times has THIS ability been used this
    // turn" — the ordinal resolution reading ("if this is the [Nth] time this
    // ability has resolved this turn") and the activation-threshold reading
    // ("if this ability has been activated four or more times this turn").
    if let Some((tally, comparator, n)) = parse_ability_use_count_condition(lower.as_str()) {
        return Some(AbilityCondition::AbilityUseCountThisTurn {
            tally,
            comparator,
            n,
        });
    }

    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("you do or if ").parse(lower.as_str()) {
        let (rest, condition) = parse_inner_condition(rest).ok()?;
        if rest.trim().is_empty() {
            return Some(AbilityCondition::Or {
                conditions: vec![
                    AbilityCondition::effect_performed(),
                    static_condition_to_ability_condition(&condition, ctx)?,
                ],
            });
        }
    }

    // CR 705.2 + CR 608.2c: "If you won five flips this way" (Yusri). First,
    // because the bare "you won" arm below would claim it as an event outcome.
    if let Some(condition) = parse_coin_flip_count_condition(lower.as_str()) {
        return Some(condition);
    }

    if tag::<_, _, OracleError<'_>>("you win the clash")
        .parse(lower.as_str())
        .is_ok()
        || tag::<_, _, OracleError<'_>>("you won the clash")
            .parse(lower.as_str())
            .is_ok()
        || tag::<_, _, OracleError<'_>>("you win")
            .parse(lower.as_str())
            .is_ok()
        || tag::<_, _, OracleError<'_>>("you won")
            .parse(lower.as_str())
            .is_ok()
    {
        return Some(AbilityCondition::EventOutcomeWon);
    }

    // CR 603.12 + CR 608.2c: reflexive "you don't" / "you do not" / "you didn't"
    // / "you did not" — the verb anaphors back to the immediately preceding
    // optional action ("you didn't put a card into your hand this way"), so the
    // fragment is the optional-effect signal, NOT a game-state condition. But a
    // trailing game-state predicate ("you don't *control a Snail*", Wick) is a
    // genuine control-presence gate. Disambiguate by deferring to the typed
    // condition parser first: when `parse_inner_condition` consumes the whole
    // fragment, it is a real game-state condition (re-homed below); only when it
    // cannot is this the reflexive optional-effect signal.
    if alt((
        tag::<_, _, OracleError<'_>>("you don't"),
        tag("you do not"),
        tag("you didn't"),
        tag("you did not"),
    ))
    .parse(lower.as_str())
    .is_ok()
        && !parse_inner_condition(&lower).is_ok_and(|(rest, _)| rest.trim().is_empty())
    {
        return Some(AbilityCondition::Not {
            condition: Box::new(AbilityCondition::effect_performed()),
        });
    }

    // CR 608.2c: "if you can't, [effect]" — the preceding mandatory instruction
    // could not be performed (no object changed zone this way). This is
    // prior-instruction-referential (it reports whether the preceding chained
    // instruction succeeded), so — like the "you don't" / "this spell was cast
    // from" arms above — it legitimately lives outside `parse_inner_condition`,
    // which only yields game-state-fact `StaticCondition`s. `last_zone_changed_ids`
    // is repopulated per-effect, so after the preceding effect resolves it holds
    // exactly that effect's zone changes; `Not { ZoneChangedThisWay { Any } }` is
    // true iff that effect moved nothing — i.e. "you can't".
    // CR 101.3 + CR 118.12: the instruction's actor may be named in the third
    // person ("if they can't, you draw a card" — Brain Pry; "if the player
    // can't, you create ..." — Wasitora, Nekoru Queen); that reads the same
    // outcome. The third-person form must be the whole condition so "they can't
    // block" is not swallowed.
    if alt((
        value(
            (),
            alt((tag::<_, _, OracleError<'_>>("you can't"), tag("you cannot"))),
        ),
        value(
            (),
            all_consuming(terminated(
                (
                    alt((tag("they"), tag("the player"))),
                    alt((tag(" can't"), tag(" cannot"))),
                ),
                (multispace0, opt(char('.'))),
            )),
        ),
    ))
    .parse(lower.as_str())
    .is_ok()
    {
        return Some(AbilityCondition::Not {
            condition: Box::new(AbilityCondition::ZoneChangedThisWay {
                filter: TargetFilter::Any,
                destination: None,
                arrival_controller: None,
            }),
        });
    }

    // CR 614.15: this source-bound gate also selects an existing self-replacement.
    if let Ok((_, condition)) = all_consuming(terminated(
        parse_negated_spell_cast_origin_condition,
        (multispace0, opt(char('.')), multispace0),
    ))
    .parse(lower.as_str())
    {
        return Some(condition);
    }

    if let Ok((after_prefix, _)) =
        tag::<_, _, OracleError<'_>>("this spell was cast from ").parse(lower.as_str())
    {
        // CR 601.2a: Match the printed source zone, then either accept the
        // bare condition (empty / period remainder) or chain a recognised
        // " and …" tail via `AbilityCondition::And`.
        let zone_match: Result<(&str, Zone), nom::Err<OracleError<'_>>> = alt((
            value(Zone::Hand, tag::<_, _, OracleError<'_>>("your hand")),
            value(Zone::Hand, tag("hand")),
            value(Zone::Graveyard, tag("your graveyard")),
            value(Zone::Graveyard, tag("a graveyard")),
            value(Zone::Exile, tag("exile")),
        ))
        .parse(after_prefix);
        if let Ok((after_zone, zone)) = zone_match {
            let trimmed = after_zone.trim_start();
            if trimmed.is_empty() {
                return Some(AbilityCondition::WasCast { zone: Some(zone) });
            }
            // CR 117.1 + CR 201.2 + CR 608.2c: "and [second condition]" suffix
            // for compound intervening-ifs like Approach of the Second Sun's
            // "this spell was cast from your hand and you've cast another
            // spell named {LITERAL} this game". Both halves must parse for the
            // compound to bind — if `and ` is consumed but the second
            // condition does not parse, we deliberately fall through (return
            // None) rather than binding bare CastFromZone, since running with
            // only half the printed gate is unsafe.
            if let Ok((second_text, _)) = tag::<_, _, OracleError<'_>>("and ").parse(trimmed) {
                if let Some(second) =
                    parse_youve_cast_another_named_this_game_condition(second_text)
                {
                    return Some(AbilityCondition::And {
                        conditions: vec![AbilityCondition::WasCast { zone: Some(zone) }, second],
                    });
                }
            }
            // Fallback: zone alone is still a valid condition if the suffix
            // is unrecognised but starts with a period / punctuation.
            // This remains a nom guard even though it is only distinguishing
            // "clause boundary follows" from "more content follows we
            // couldn't recognise".
            if alt((
                tag::<_, _, OracleError<'_>>("."),
                tag::<_, _, OracleError<'_>>(","),
            ))
            .parse(trimmed)
            .is_ok()
            {
                return Some(AbilityCondition::WasCast { zone: Some(zone) });
            }
        }
    }

    if tag::<_, _, OracleError<'_>>("this spell was foretold")
        .parse(lower.as_str())
        .is_ok()
    {
        return Some(AbilityCondition::CastVariantPaid {
            variant: CastVariantPaid::Foretell,
            subject: ObjectScope::Source,
        });
    }

    // CR 400.7 + CR 608.2c: "a[n] [type] was [verb]'d this way" — references the
    // LKI of the parent target (the object acted on by the preceding effect).
    // Shredder's Technique: "If an enchantment was destroyed this way, you lose 2 life."
    // "this way" here is scoped to the single parent target of the preceding
    // imperative (Destroy target creature or enchantment). Type-resolution via
    // LKI mirrors the "it was a [type] card" branch below.
    if let Some((type_filter, negated)) = parse_a_type_was_verbed_this_way(&lower) {
        return Some(maybe_negate(
            referent_condition(
                TargetFilter::Typed(TypedFilter::new(type_filter)),
                ReferentTense::Past,
                ObjectScope::Target,
                None,
            ),
            negated,
        ));
    }

    // CR 400.7 + CR 608.2c: Past-tense "it was a [type] card" — the card has already
    // moved zones; check its last-known information via TargetMatchesFilter { use_lki }.
    // Distinct from present-tense "it's a [type]" which uses RevealedHasCardType.
    {
        if let Ok((rest, (polarity, ReferentTense::Past))) = parse_kind_gate_head(lower.as_str()) {
            // Strip trailing " card" / " card." before delegating to parse_type_phrase_folding.
            let type_text = rest
                .trim_end_matches('.')
                .trim()
                .trim_end_matches(" card")
                .trim();
            let (filter, leftover) =
                crate::parser::oracle_target::parse_type_phrase_folding_with_ctx(
                    type_text,
                    &mut ctx.clone_player_antecedents(),
                );
            if !matches!(filter, TargetFilter::Any) && leftover.trim().is_empty() {
                return Some(lower_referent_filter(
                    filter,
                    polarity,
                    ReferentTense::Past,
                    ObjectScope::Target,
                ));
            }
        }
    }

    // CR 508.1 + CR 509.1 + CR 400.7: "it was/wasn't attacking/blocking" — past-tense
    // combat-status check on the trigger subject via LKI. Used by dies-triggers
    // that condition on the creature's combat state before it left the battlefield
    // (e.g., Garna, Bloodfist of Keld: "draw a card if it was attacking").
    {
        let mut parse_status = (
            preceded(
                tag::<_, _, OracleError<'_>>("it"),
                parse_past_copula_polarity,
            ),
            alt((
                value(
                    FilterProp::Attacking {
                        scope: Default::default(),
                        defender: None,
                    },
                    tag("attacking"),
                ),
                value(FilterProp::Blocking, tag("blocking")),
            )),
        );
        if let Ok((rest, (polarity, prop))) = parse_status.parse(lower.as_str()) {
            if rest.trim().is_empty() {
                return Some(lower_referent_filter(
                    TargetFilter::Typed(TypedFilter {
                        properties: vec![prop],
                        ..Default::default()
                    }),
                    polarity,
                    ReferentTense::Past,
                    ObjectScope::Target,
                ));
            }
        }
    }

    // CR 608.2c + CR 205.3a: Article choice must not affect anaphoric subtype gates.
    if let Ok((rest, (polarity, ReferentTense::Present))) = parse_kind_gate_head(lower.as_str()) {
        let negated = match polarity {
            ReferentPolarity::Affirmative => false,
            ReferentPolarity::Negative => true,
        };
        let rest = rest.trim_end_matches(" card").trim();
        // CR 608.2c: "permanent" is not a CoreType — gate on it via the existing
        // parse_type_phrase_folding building block + TargetMatchesFilter, keeping this handler
        // in lockstep with strip_card_type_conditional's "permanent" arm.
        if rest == "permanent" {
            let (filter, leftover) =
                crate::parser::oracle_target::parse_type_phrase_folding_with_ctx(
                    "permanent card",
                    &mut ctx.clone_player_antecedents(),
                );
            if !matches!(filter, TargetFilter::Any) && leftover.trim().is_empty() {
                return Some(lower_referent_filter(
                    filter,
                    polarity,
                    ReferentTense::Present,
                    ObjectScope::Target,
                ));
            }
        }
        // CR 205.2a + CR 205.2b: Card-type disjunction ("it's an instant or
        // sorcery") — carry every printed leg, since `RevealedHasCardType`
        // matches `card_types` with `any`. Guarded on a multi-leg result and
        // placed ahead of the single-type match so one-word gates keep taking
        // the arms below unchanged (including the "nonland" negation).
        if let Ok((_, card_types)) =
            all_consuming(nom_primitives::parse_core_type_disjunction).parse(rest)
        {
            if card_types.len() > 1 {
                return Some(maybe_negate(
                    AbilityCondition::RevealedHasCardType {
                        card_types,
                        additional_filter: None,
                        subtype_filter: None,
                    },
                    negated,
                ));
            }
        }
        let card_type = match rest {
            "creature" => Some(CoreType::Creature),
            "land" => Some(CoreType::Land),
            "nonland" => {
                return Some(maybe_negate(
                    AbilityCondition::RevealedHasCardType {
                        card_types: vec![CoreType::Land],
                        additional_filter: None,
                        subtype_filter: None,
                    },
                    !negated,
                ));
            }
            "instant" => Some(CoreType::Instant),
            "sorcery" => Some(CoreType::Sorcery),
            "artifact" => Some(CoreType::Artifact),
            "enchantment" => Some(CoreType::Enchantment),
            "planeswalker" => Some(CoreType::Planeswalker),
            _ => None,
        };
        if let Some(card_type) = card_type {
            return Some(maybe_negate(
                AbilityCondition::RevealedHasCardType {
                    card_types: vec![card_type],
                    additional_filter: None,
                    subtype_filter: None,
                },
                negated,
            ));
        }
        // CR 205.3m: Multi-subtype creature gates on a revealed/peeked card.
        if let Some(subtype_filter) = parse_creature_subtype_type_tail(rest) {
            return Some(maybe_negate(
                AbilityCondition::RevealedHasCardType {
                    card_types: vec![CoreType::Creature],
                    additional_filter: None,
                    subtype_filter: Some(Box::new(subtype_filter)),
                },
                negated,
            ));
        }
        // CR 608.2c + CR 205.3a: "it's a [subtype]" (Goblin, Aura, Equipment, ...).
        // The CoreType match above only covers card types; subtypes route through
        // the parse_type_phrase_folding building block + TargetMatchesFilter, exactly like
        // the "permanent" arm. A subtype disjunction ("Goblin or Orc") parses to an
        // `Or` filter, taken here when every leg names a subtype; an unparseable
        // remainder leaves non-empty leftover and falls through to
        // parse_inner_condition.
        //
        // The `references_subtype` gate is load-bearing: parse_type_phrase_folding also
        // consumes CoreType phrases the explicit `match` above already owns
        // (e.g. "creature card of the chosen type" → Creature + IsChosenCreatureType
        // with empty leftover). Those belong to RevealedHasCardType, not the
        // present-target TargetMatchesFilter, so this arm fires only when the parsed
        // filter genuinely references a CR 205.3 subtype.
        let (filter, leftover) = crate::parser::oracle_target::parse_type_phrase_folding_with_ctx(
            rest,
            &mut ctx.clone_player_antecedents(),
        );
        if leftover.trim().is_empty() && target_filter_references_subtype(&filter) {
            // CR 608.2h + CR 400.7 + CR 603.2: "it's a Saga spell" in a cast trigger
            // names the spell the event names, so it binds the event object (read
            // through the spell's last known information once it has left the stack,
            // Dathon: a countered copy ceases to exist) rather than the live target.
            let subject = if names_spell_phrase(rest) {
                spell_referent_scope(ctx)
            } else {
                ObjectScope::Target
            };
            return Some(lower_referent_filter(
                filter,
                polarity,
                ReferentTense::Present,
                subject,
            ));
        }
    }

    // CR 608.2c + CR 702.1: "it has [keyword]" — affirmative pronoun keyword check
    // (e.g. "If it has flying, ..."). Routed through TargetMatchesFilter, the
    // same abstraction the "it's a [type]" arm uses.
    //
    // CR 613.1f: shares `keyword_presence_kind` with its negative twin — the
    // "it doesn't have [keyword]" arm above — so both polarities emit the same
    // kind-level, off-zone-aware prop and strict-fail on the same keywords. The
    // affirmative arm previously emitted the object-level
    // `FilterProp::WithKeyword`, a shape `filter_is_bare_keyword_kind_predicate`
    // does not accept, so `rewrite_keyword_anaphor_for_cost_paid_parent` could
    // never re-anchor this polarity: an "if it has <kw>" clause after a
    // cost-paid parent found neither an object target nor (for an activated
    // ability) a trigger event and failed closed. Both polarities now reach that
    // rewrite, and `rewrite_filter_keyword` (oracle_effect/mod.rs) already swaps
    // `HasKeywordKind` for "the same is true for <kw list>" replication.
    //
    // Disjoint prefix from the negative arm, so ordering between them is
    // irrelevant.
    if let Ok((keyword_text, _)) = tag::<_, _, OracleError<'_>>("it has ").parse(lower.as_str()) {
        let keyword: Keyword = keyword_text
            .trim()
            .parse()
            .unwrap_or(Keyword::Unknown(String::new()));
        if let Some(value) = keyword_presence_kind(&keyword) {
            return Some(referent_condition(
                TargetFilter::Typed(TypedFilter {
                    properties: vec![FilterProp::HasKeywordKind { value }],
                    ..Default::default()
                }),
                ReferentTense::Present,
                ObjectScope::Target,
                None,
            ));
        }
    }

    // CR 608.2c + CR 601.2b: anaphoric/self permanent-status gate — "if it's
    // tapped, …" / "if it's suspected, …" / "if ~ is suspected, …". Tried just
    // before the generic `parse_inner_condition` fall-through and after the
    // "it's a [type]" arm so type phrases keep their dedicated routing. The
    // subject axis selects the condition seam: a chosen-target anaphor binds the
    // status to `TargetMatchesFilter` (the ability's first object target / the
    // triggering subject), while a self-reference binds it to
    // `SourceMatchesFilter` (the ability's own permanent) — Repeat Offender's
    // activated ability carries no chosen target, so its "~ is suspected" gate
    // must read the source, not an absent target.
    if let Ok((_, (subject, negated, prop))) =
        all_consuming(parse_anaphoric_status_predicate).parse(lower.as_str())
    {
        let cond =
            match subject {
                StatusSubject::Anaphoric => referent_condition(
                    TargetFilter::Typed(TypedFilter {
                        properties: vec![prop],
                        ..Default::default()
                    }),
                    ReferentTense::Present,
                    ObjectScope::Target,
                    None,
                ),
                // CR 611.2b: a self-subject predicate with a dedicated precise
                // `AbilityCondition` variant (e.g. "tapped" → `SourceIsTapped`) must
                // route to that variant rather than the generic
                // `SourceMatchesFilter`, per the codebase preference for the typed
                // variant over a filter. Only predicates with no precise variant
                // (e.g. "suspected" — there is no `SourceIsSuspected`) fall back to
                // `SourceMatchesFilter { Typed([prop]) }`.
                StatusSubject::SelfSource => precise_source_condition_for_prop(&prop)
                    .unwrap_or_else(|| AbilityCondition::SourceMatchesFilter {
                        filter: TargetFilter::Typed(TypedFilter {
                            properties: vec![prop],
                            ..Default::default()
                        }),
                    }),
            };
        return Some(maybe_negate(cond, negated));
    }

    // CR 102.2 / CR 102.3 + CR 603.2b + CR 608.2c: A phase trigger over
    // "each player's" step binds `ScopedPlayer`; a later leading condition can
    // constrain that SAME player by both relationship and scalar state:
    // "the player is your opponent and has <hand/life predicate>".
    //
    // The grammar returns both independent legs. Compose them here from
    // existing conditions: `ScopedPlayerMatches(Opponent)` plus the bridged
    // `HandSize/LifeTotal { ScopedPlayer }` quantity check. Full consumption
    // and the exact context equality are both required. Other relative-player
    // contexts (triggering/target/defending/chosen/etc.) deliberately fall
    // through unchanged rather than reinterpreting their referent as a
    // per-player phase iteration.
    if matches!(
        ctx.relative_player_scope.as_ref(),
        Some(ControllerRef::ScopedPlayer)
    ) {
        if let Ok((_, (filter, scalar))) =
            all_consuming(parse_scoped_player_opponent_and_has_condition).parse(lower.as_str())
        {
            return Some(AbilityCondition::And {
                conditions: vec![
                    AbilityCondition::ScopedPlayerMatches { filter },
                    static_condition_to_ability_condition(&scalar, ctx)?,
                ],
            });
        }
    }

    // CR 508.6 + CR 608.2c: "they <attack-predicate>" with a
    // Choose(Player|Opponent) antecedent — "they" is the chosen player
    // (Faramir's verbatim consequent). The pronoun binds per-context, so the
    // dispatcher matches it here under the chain's `relative_player_scope`
    // gate — but the attack SHAPE is not re-matched as complete sentences:
    // the shared nom predicate (`parse_pair_attack_predicate`, polarity via
    // `parse_didnt` plus endpoint) parses it, and the contextual index binds
    // below before the shared bridge maps it to the stamped target.
    // Full-consumption match only; every other scope falls through to the
    // generic path unchanged (nom deliberately has no "they" subject, so an
    // early scopeless pass keeps failing here exactly as before, preserving
    // the chain's scope-enrichment passes).
    if let Some(ControllerRef::ChosenPlayer { index }) = ctx.relative_player_scope.as_ref() {
        let mut they_attacked_you = all_consuming((
            tag::<_, _, OracleError<'_>>("they"),
            parse_pair_attack_predicate,
        ));
        if they_attacked_you.parse(lower.as_str()).is_ok() {
            let static_cond = StaticCondition::Not {
                condition: Box::new(StaticCondition::PlayerAttackedPlayer {
                    attacker: ControllerRef::ChosenPlayer { index: *index },
                    defender: ControllerRef::You,
                }),
            };
            if let Some(bridged) = static_condition_to_ability_condition(&static_cond, ctx) {
                return Some(bridged);
            }
        }
    }

    let (rest, condition) = parse_inner_condition(&lower).ok()?;
    if !rest.trim().is_empty() {
        return None;
    }
    static_condition_to_delayed_ability_condition(&condition, ctx)
        .or_else(|| static_condition_to_ability_condition(&condition, ctx))
}

/// CR 109.4 + CR 109.5 + CR 608.2c: Consume the anaphoric control predicate
/// "you control[led] [it | that <type>]" / "you (don't|did not) control[led] …"
/// and return the typed `TargetFilter` for the controlled-by-you subject plus
/// `(use_lki, negated)` flags.
///
/// Composes three orthogonal axes — none enumerated as full-string `tag()`s:
///   - polarity: positive ("you control[led]") vs. negative ("you don't /
///     do not / didn't / did not control[led]"). Negative → `negated = true`;
///     "didn't" / "did not" also imply past-tense LKI.
///   - tense: present ("control") → current state (`use_lki = false`,
///     CR 109.4 evaluated now); past ("controlled") → LKI snapshot
///     (`use_lki = true`, CR 400.7) — matters when an earlier chain link has
///     already moved the subject before the check runs.
///   - subject: pronoun "it" (controller-only typed filter) vs. "that <type>".
///
/// The subject identity is preserved by the consumer wrapping the filter in
/// `AbilityCondition::TargetMatchesFilter`, which evaluates `ability.targets[0]`
/// (the trigger subject / parent target).
fn parse_anaphoric_control_predicate(
    input: &str,
) -> OracleResult<'_, (TargetFilter, ReferentTense, bool)> {
    type E<'a> = OracleError<'a>;

    let controller_only =
        TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You));
    let permanent = TargetFilter::Typed(TypedFilter::permanent().controller(ControllerRef::You));
    let nonland_permanent = TargetFilter::Typed(
        TypedFilter::permanent()
            .with_type(TypeFilter::Non(Box::new(TypeFilter::Land)))
            .controller(ControllerRef::You),
    );
    let card = TargetFilter::Typed(TypedFilter::card().controller(ControllerRef::You));
    let artifact =
        TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact).controller(ControllerRef::You));
    let creature = TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You));
    let enchantment = TargetFilter::Typed(
        TypedFilter::new(TypeFilter::Enchantment).controller(ControllerRef::You),
    );
    let land = TargetFilter::Typed(TypedFilter::land().controller(ControllerRef::You));
    let planeswalker = TargetFilter::Typed(
        TypedFilter::new(TypeFilter::Planeswalker).controller(ControllerRef::You),
    );
    let battle =
        TargetFilter::Typed(TypedFilter::new(TypeFilter::Battle).controller(ControllerRef::You));

    // Axis 1 — polarity. "you " then optional negator, then the control verb.
    let (rest, _) = tag::<_, _, E>("you ").parse(input)?;
    let (rest, negative_tense) = opt(alt((
        value(
            ReferentTense::Present,
            alt((tag::<_, _, E>("don't "), tag("do not "))),
        ),
        value(ReferentTense::Past, alt((tag("didn't "), tag("did not ")))),
    )))
    .parse(rest)?;
    let negated = negative_tense.is_some();
    // Axis 2 — tense. A past auxiliary or a past control verb supplies LKI.
    let (rest, verb_tense) = alt((
        value(ReferentTense::Past, tag::<_, _, E>("controlled ")),
        value(ReferentTense::Present, tag("control ")),
    ))
    .parse(rest)?;
    let tense = match (negative_tense, verb_tense) {
        (Some(ReferentTense::Past), _)
        | (None | Some(ReferentTense::Present), ReferentTense::Past) => ReferentTense::Past,
        (None | Some(ReferentTense::Present), ReferentTense::Present) => ReferentTense::Present,
    };
    // Axis 3 — subject.
    let (rest, filter) = alt((
        value(controller_only, tag::<_, _, E>("it")),
        preceded(
            tag::<_, _, E>("that "),
            alt((
                value(nonland_permanent, tag::<_, _, E>("nonland permanent")),
                value(permanent, tag("permanent")),
                value(artifact, tag("artifact")),
                value(creature, tag("creature")),
                value(enchantment, tag("enchantment")),
                value(land, tag("land")),
                value(planeswalker, tag("planeswalker")),
                value(battle, tag("battle")),
                value(card, tag("card")),
            )),
        ),
    ))
    .parse(rest)?;

    Ok((rest, (filter, tense, negated)))
}

fn parse_you_controlled_parent_target_condition(lower: &str) -> Option<AbilityCondition> {
    let (_, (filter, tense, negated)) = all_consuming(parse_anaphoric_control_predicate)
        .parse(lower)
        .ok()?;
    Some(maybe_negate(
        referent_condition(filter, tense, ObjectScope::Target, None),
        negated,
    ))
}

/// CR 109.4 + CR 608.2c: "an opponent controls that creature / that permanent /
/// it" — the ability's first object target is controlled by an opponent (Fear of
/// Immobility: "If an opponent controls that creature, put a stun counter on
/// it"). Emits `TargetMatchesFilter` with an `Opponent` controller restriction,
/// resolved against `targets[0]`. `use_lki: false` — the tapped target is still
/// on the battlefield when the rider resolves, so its live controller is
/// authoritative (CR 109.4).
fn parse_opponent_controls_target(input: &str) -> OracleResult<'_, AbilityCondition> {
    let (rest, _) = tag("an opponent controls ").parse(input)?;
    let (rest, _) = alt((tag("that creature"), tag("that permanent"), tag("it"))).parse(rest)?;
    Ok((
        rest,
        referent_condition(
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent)),
            ReferentTense::Present,
            ObjectScope::Target,
            None,
        ),
    ))
}

fn parse_opponent_controls_target_condition(lower: &str) -> Option<AbilityCondition> {
    all_consuming(parse_opponent_controls_target)
        .parse(lower)
        .ok()
        .map(|(_, c)| c)
}

/// CR 111.1 + CR 608.2c: "the token is[n't] a/an <type>" — the token created by
/// the immediately-preceding `Effect::Token`/`CopyTokenOf` matches (or fails to
/// match) `<type>` (Yenna, Redtooth Regent: "Create a token that's a copy of it
/// ... If the token is an Aura, untap ~, then scry 2"; Ultron, Artificial
/// Malevolence: "create a token that's a copy of it. If the token isn't a
/// creature, it becomes a 2/2 Robot Villain creature ..."). Represented as an
/// existential over `And([LastCreated, <type>])`: `LastCreated` reads
/// `state.last_created_token_ids`, so the count is 1 exactly when the
/// just-created token matches the type. This is the field-expressive form — a
/// bare `TargetMatchesFilter{LastCreated}` would test the ability's chosen target
/// (the copied permanent), not the created token.
///
/// Polarity is a leaf parameterization of the same copula, not a sibling
/// recognizer: the negated spellings wrap the identical existential in `Not`.
/// The negated tags are tried FIRST because `"the token is "` is a proper prefix
/// of `"the token is not "` and would otherwise consume it, leaving an
/// unparseable `"not a creature"` tail.
fn parse_the_token_is_type_condition(lower: &str) -> Option<AbilityCondition> {
    let (rest, negated) = alt((
        value(
            true,
            alt((
                tag::<_, _, OracleError<'_>>("the token isn't "),
                tag("the token is not "),
            )),
        ),
        value(false, tag("the token is ")),
    ))
    .parse(lower)
    .ok()?;
    let (filter, remainder) = parse_type_phrase_folding(rest);
    if !matches!(filter, TargetFilter::Typed(_)) || !remainder.trim().is_empty() {
        return None;
    }
    Some(maybe_negate(
        AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount {
                    filter: TargetFilter::And {
                        filters: vec![TargetFilter::LastCreated, filter],
                    },
                },
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 1 },
        },
        negated,
    ))
}

/// CR 109.4 + CR 608.2c: Recognize a leading **inverse** anaphoric-control
/// "otherwise" connector — `"if you don't control [it | that <type>], <body>"`
/// (and the `do not` / `didn't` / `did not` spellings). Returns the residual
/// body when matched.
///
/// This is the else-branch sibling of the positive control suffix consumed by
/// `parse_anaphoric_control_predicate`: a card that reads "draw a card if you
/// control that creature. If you don't control it, its controller loses 1 life."
/// (Auntie Ool, Cursewretch class) expresses a true CR 608.2c if/else over the
/// SAME subject. The negated second sentence is the `else_ability` of the
/// positively-gated first sentence — not an independent sibling instruction.
///
/// Only the **negated** polarity is treated as an otherwise-connector; the
/// positive form ("if you control it, …") is an ordinary leading conditional
/// that gates its own clause. The caller (the Otherwise dispatch in the chunk
/// loop) additionally requires a prior clause to carry a control condition, so
/// this never fires without a positive antecedent to attach to.
pub(super) fn strip_inverse_control_otherwise_connector(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    nom_on_lower(text, &lower, |input| {
        let (input, _) = tag::<_, _, OracleError<'_>>("if ").parse(input)?;
        let (input, (_filter, _tense, negated)) = parse_anaphoric_control_predicate(input)?;
        // Only the negated "you don't control …" form is an else-connector.
        if !negated {
            return Err(nom::Err::Error(OracleError::new(
                input,
                nom::error::ErrorKind::Fail,
            )));
        }
        let (input, _) = tag::<_, _, OracleError<'_>>(", ").parse(input)?;
        Ok((input, ()))
    })
    .map(|((), rest)| rest.to_string())
}

fn parse_cost_paid_object_matches_filter_condition(lower: &str) -> Option<AbilityCondition> {
    if let Some(condition) = parse_cost_paid_object_subject_verb_form(lower) {
        return Some(condition);
    }
    if let Some(condition) = parse_cost_paid_object_possessive_pt_comparison(lower) {
        return Some(condition);
    }
    parse_cost_paid_object_definite_noun_form(lower)
}

/// Subject-verb form: "you sacrificed/exiled/discarded a [type] this way".
/// Only checks the type of the cost-paid object (no property predicate).
fn parse_cost_paid_object_subject_verb_form(lower: &str) -> Option<AbilityCondition> {
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("you sacrificed "),
        tag("you exiled "),
        tag("you discarded "),
    ))
    .parse(lower)
    .ok()?;
    let (rest, _) = opt(alt((
        tag::<_, _, OracleError<'_>>("a "),
        tag("an "),
        tag("the "),
    )))
    .parse(rest)
    .ok()?;
    let (rest, type_text) = take_until::<_, _, OracleError<'_>>(" this way")
        .parse(rest)
        .ok()?;
    let (rest, _) = tag::<_, _, OracleError<'_>>(" this way").parse(rest).ok()?;
    if !rest.trim().is_empty() {
        return None;
    }

    let type_filter = parse_cost_paid_object_type_filter(type_text.trim())?;

    Some(AbilityCondition::CostPaidObjectMatchesFilter {
        filter: TargetFilter::Typed(TypedFilter::new(type_filter)),
    })
}

/// CR 117.1 + CR 400.7j + CR 608.2k: Definite-noun form — "the [verb]ed
/// [noun] was [property]". Used by override-instead conditions that check a
/// property of the object paid as cost (not just its type). The `was`/`is`
/// tense agrees with the cost-paid-object snapshot's LKI.
///
/// Examples (Stormscale Anarch class / Surtland Flinger):
///   "the discarded card was multicolored"
///   "the sacrificed creature was a Giant"
///   "the exiled creature was a Spirit"
///
/// Composes three orthogonal axes:
///   - verb participle: `discarded` / `sacrificed` / `exiled`
///   - noun: `card` / `creature` / `permanent` / etc. — driven by
///     [`parse_cost_paid_object_noun_prefix`] and added to `type_filters` so
///     the runtime check matches both the noun and the property.
///   - property predicate: a color-set property (multicolored/monocolored/
///     colorless/named color) OR a type-or-subtype match ("a Giant",
///     "a creature", "an artifact"). Color predicates land in `properties`;
///     type/subtype predicates extend `type_filters`.
fn parse_cost_paid_object_definite_noun_form(lower: &str) -> Option<AbilityCondition> {
    let (rest, _) = tag::<_, _, OracleError<'_>>("the ").parse(lower).ok()?;
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("discarded "),
        tag("sacrificed "),
        tag("exiled "),
    ))
    .parse(rest)
    .ok()?;
    let (rest, noun_filter) = parse_cost_paid_object_noun_prefix(rest)?;
    // CR 608.2c: The `was`/`is` copula may be negated ("the discarded card
    // wasn't a land card" — Grab the Prize). Track the polarity so the resulting
    // `CostPaidObjectMatchesFilter` is wrapped in `Not` for the negated voice.
    let (rest, negated) = alt((
        value(
            true,
            alt((
                tag::<_, _, OracleError<'_>>("wasn't "),
                tag("isn't "),
                tag("weren't "),
                tag("was not "),
                tag("is not "),
            )),
        ),
        value(false, alt((tag("was "), tag("is ")))),
    ))
    .parse(rest)
    .ok()?;
    let predicate = parse_cost_paid_object_predicate(rest)?;

    let mut typed = TypedFilter::new(noun_filter);
    match predicate {
        CostPaidPredicate::Property(prop) => {
            typed = typed.properties(vec![prop]);
        }
        CostPaidPredicate::TypeMatch(tf) => {
            typed = typed.with_type(tf);
        }
    }
    let condition = AbilityCondition::CostPaidObjectMatchesFilter {
        filter: TargetFilter::Typed(typed),
    };
    Some(if negated {
        AbilityCondition::Not {
            condition: Box::new(condition),
        }
    } else {
        condition
    })
}

fn parse_cost_paid_object_possessive_pt_comparison(lower: &str) -> Option<AbilityCondition> {
    let (rest, _) = tag::<_, _, OracleError<'_>>("the ").parse(lower).ok()?;
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("discarded "),
        tag("sacrificed "),
        tag("exiled "),
    ))
    .parse(rest)
    .ok()?;
    let (rest, noun_filter) = parse_cost_paid_object_possessive_noun_prefix(rest)?;
    let (rest, _) = tag::<_, _, OracleError<'_>>("'s ").parse(rest).ok()?;
    let (rest, stat) = parse_reflexive_pt_stat(rest).ok()?;
    let (rest, _) = alt((tag::<_, _, OracleError<'_>>("was "), tag("is ")))
        .parse(rest)
        .ok()?;
    let (rest, (comparator, value)) = parse_threshold_with_exactly(rest).ok()?;
    if !rest.trim().is_empty() {
        return None;
    }

    Some(AbilityCondition::CostPaidObjectMatchesFilter {
        filter: TargetFilter::Typed(TypedFilter::new(noun_filter).properties(vec![
            FilterProp::PtComparison {
                stat,
                scope: PtValueScope::Current,
                comparator,
                value: QuantityExpr::Fixed { value },
            },
        ])),
    })
}

/// Predicate result for a definite-noun form's property clause. Property
/// predicates (color-set, status such as suspected) land on
/// `TypedFilter::properties`; type-or-subtype predicates land on
/// `TypedFilter::type_filters` so the conjunction reflects both the noun
/// ("creature") and the typed match ("a Giant"). See
/// [`parse_cost_paid_object_definite_noun_form`].
enum CostPaidPredicate {
    /// Any orthogonal `FilterProp` applied via `TypedFilter::properties`
    /// (color-set count, named color, or a status like `Suspected`).
    Property(FilterProp),
    TypeMatch(TypeFilter),
}

/// Non-consuming variant of [`parse_cost_paid_object_type_filter`]: matches a
/// leading noun word (with the trailing space) and returns `(rest, TypeFilter)`.
/// Used by the definite-noun form to bind the noun into the resulting filter.
///
/// Subtypes are intentionally excluded here — the noun position takes a
/// permanent/card category word; subtype matching belongs in the predicate
/// position ("the sacrificed creature was a Giant", not "the sacrificed Giant
/// was …").
fn parse_cost_paid_object_noun_prefix(input: &str) -> Option<(&str, TypeFilter)> {
    alt((
        value(
            TypeFilter::Creature,
            tag::<_, _, OracleError<'_>>("creature "),
        ),
        value(TypeFilter::Artifact, tag("artifact ")),
        value(TypeFilter::Enchantment, tag("enchantment ")),
        value(TypeFilter::Land, tag("land ")),
        value(TypeFilter::Planeswalker, tag("planeswalker ")),
        value(TypeFilter::Permanent, tag("permanent ")),
        value(TypeFilter::Card, tag("card ")),
    ))
    .parse(input)
    .ok()
}

/// Possessive sibling of [`parse_cost_paid_object_noun_prefix`]: matches the
/// noun immediately before `"'s "` in forms like "the sacrificed creature's
/// toughness was 4 or greater".
fn parse_cost_paid_object_possessive_noun_prefix(input: &str) -> Option<(&str, TypeFilter)> {
    alt((
        value(
            TypeFilter::Creature,
            terminated(tag::<_, _, OracleError<'_>>("creature"), peek(tag("'s "))),
        ),
        value(
            TypeFilter::Artifact,
            terminated(tag("artifact"), peek(tag("'s "))),
        ),
        value(
            TypeFilter::Enchantment,
            terminated(tag("enchantment"), peek(tag("'s "))),
        ),
        value(TypeFilter::Land, terminated(tag("land"), peek(tag("'s ")))),
        value(
            TypeFilter::Planeswalker,
            terminated(tag("planeswalker"), peek(tag("'s "))),
        ),
        value(
            TypeFilter::Permanent,
            terminated(tag("permanent"), peek(tag("'s "))),
        ),
        value(TypeFilter::Card, terminated(tag("card"), peek(tag("'s ")))),
    ))
    .parse(input)
    .ok()
}

/// Parse a definite-noun-form predicate after the `was/is` connector. Tries
/// the color-set predicate first (orthogonal property axis) and falls back to
/// a type/subtype match introduced by the article `a`/`an` (CR 205).
fn parse_cost_paid_object_predicate(rest: &str) -> Option<CostPaidPredicate> {
    if let Some(prop) = parse_color_property_predicate(rest) {
        return Some(CostPaidPredicate::Property(prop));
    }
    if let Some(prop) = parse_status_property_predicate(rest) {
        return Some(CostPaidPredicate::Property(prop));
    }
    // CR 205.4a + CR 608.2i: test the supertype the object had when paid.
    if let Ok((_, value)) = all_consuming(nom_target::parse_supertype_word)
        .parse(rest.trim().trim_end_matches('.').trim_end())
    {
        return Some(CostPaidPredicate::Property(FilterProp::HasSupertype {
            value,
        }));
    }
    parse_article_type_predicate(rest).map(CostPaidPredicate::TypeMatch)
}

/// CR 701.60b: Parse a status-property predicate as a `FilterProp`. Currently
/// covers "suspected" (Agency Coroner: "the sacrificed creature was
/// suspected"). Sits beside [`parse_color_property_predicate`] on the same
/// orthogonal `FilterProp` axis; add further status words here as they appear.
fn parse_status_property_predicate(input: &str) -> Option<FilterProp> {
    let trimmed = input.trim().trim_end_matches('.').trim();
    let (rest, prop) = value(
        FilterProp::Suspected,
        tag::<_, _, OracleError<'_>>("suspected"),
    )
    .parse(trimmed)
    .ok()?;
    rest.trim().is_empty().then_some(prop)
}

/// Parse an `a [type]` / `an [type]` predicate where `[type]` is any noun the
/// cost-paid-object machinery understands (creature, artifact, planeswalker,
/// …) or a subtype (Giant, Spirit, Goblin, …). Returns the matched
/// `TypeFilter` if the entire predicate is consumed.
fn parse_article_type_predicate(rest: &str) -> Option<TypeFilter> {
    let trimmed = rest.trim().trim_end_matches('.').trim();
    let (after_article, _) = alt((
        tag::<_, _, OracleError<'_>>("a "),
        tag::<_, _, OracleError<'_>>("an "),
    ))
    .parse(trimmed)
    .ok()?;
    // CR 205 + CR 108.1: A card-noun predicate ("a land card", "a creature
    // card") carries a trailing " card" grammatical class word after the type;
    // strip it so the type word alone drives `parse_cost_paid_object_type_filter`
    // (which is `all_consuming`). "card" on its own stays `TypeFilter::Card`.
    let type_text = after_article.strip_suffix(" card").unwrap_or(after_article); // allow-noncombinator: structural class-word strip on a pre-isolated type phrase
    parse_cost_paid_object_type_filter(type_text)
}

/// CR 105.2: Parse a color-set property predicate as a `FilterProp`. Covers
/// "multicolored" (>= 2 colors), "monocolored" (exactly 1), "colorless"
/// (zero), "all colors" (exactly 5), and named colors
/// (`white`/`blue`/`black`/`red`/`green`).
fn parse_color_property_predicate(input: &str) -> Option<FilterProp> {
    let trimmed = input.trim().trim_end_matches('.').trim();
    let (_, prop) = all_consuming(parse_color_predicate_atom)
        .parse(trimmed)
        .ok()?;
    Some(prop)
}

fn parse_cost_paid_object_type_filter(text: &str) -> Option<TypeFilter> {
    all_consuming(alt((
        value(
            TypeFilter::Creature,
            tag::<_, _, OracleError<'_>>("creature"),
        ),
        value(TypeFilter::Artifact, tag("artifact")),
        value(TypeFilter::Enchantment, tag("enchantment")),
        value(TypeFilter::Land, tag("land")),
        value(TypeFilter::Planeswalker, tag("planeswalker")),
        value(TypeFilter::Permanent, tag("permanent")),
        value(TypeFilter::Card, tag("card")),
    )))
    .parse(text)
    .ok()
    .map(|(_, filter)| filter)
    .or_else(|| parse_subtype(text).map(|(subtype, _)| TypeFilter::Subtype(subtype)))
}

/// Shared damage-recipient phrase for both excess-damage condition voices
/// ("the creature the opponent controls" / "that creature" / "that permanent"
/// / "a creature" / "a permanent"). Used by the active voice ("[subject] is
/// dealt excess damage this way", the Fight class) and the passive voice
/// ("excess damage was dealt [to subject] this way", the DealDamage class).
fn parse_excess_damage_subject(input: &str) -> OracleResult<'_, &str> {
    alt((
        tag("the creature the opponent controls"),
        tag("that creature"),
        tag("that permanent"),
        tag("a creature"),
        tag("a permanent"),
    ))
    .parse(input)
}

/// CR 120.10: "[subject] is dealt excess damage this way" (active, Fight class —
/// e.g. The Last Agni Kai) or "excess damage was dealt [to subject] this way"
/// (passive, DealDamage class — e.g. Torch the Witness, Orbital Plunge). Both
/// voices gate on the resolution-local excess channel, so both map to
/// `PreviousEffectAmount { GT 0, channel: Excess }`.
///
/// Each arm is `all_consuming` and carries the `excess` keyword, so this parser
/// returns `None` for any plain "damage … this way" anaphor — it cannot shadow
/// or partially consume the non-excess `PreviousEffectAmount` / `this way`
/// parses tried elsewhere in the dispatcher.
fn parse_previous_effect_excess_damage_condition(lower: &str) -> Option<AbilityCondition> {
    let active = all_consuming((
        parse_excess_damage_subject,
        tag::<_, _, OracleError<'_>>(" is dealt excess damage this way"),
    ));
    let passive = all_consuming((
        tag::<_, _, OracleError<'_>>("excess damage was dealt"),
        opt(preceded(tag(" to "), parse_excess_damage_subject)),
        tag(" this way"),
    ));
    alt((map(active, |_| ()), map(passive, |_| ())))
        .parse(lower)
        .ok()?;
    Some(AbilityCondition::PreviousEffectAmount {
        comparator: Comparator::GT,
        rhs: QuantityExpr::Fixed { value: 0 },
        channel: DamageChannel::Excess,
    })
}

/// CR 120.3 + CR 608.2c: "[recipient] is dealt damage this way" gates a rider on
/// both the recipient and the damage event emitted by the preceding instruction.
/// Recognition is delegated to [`nom_condition::parse_damaged_this_way_clause`],
/// the single authority for this clause's grammar; this function owns only the
/// lowering of the recipient axis into an `AbilityCondition`.
fn parse_previous_effect_damage_recipient_condition(
    lower: &str,
) -> Option<DamagedThisWayRecipient> {
    all_consuming(nom_condition::parse_damaged_this_way_clause)
        .parse(lower)
        .ok()
        .map(|(_, recipient)| recipient)
}

/// CR 120.3 + CR 615.1: lower a parsed "dealt damage this way" recipient into the
/// resolution-time gate.
///
/// Both arms conjoin `PreviousEffectAmount { GT 0, Total }`: CR 615.1 prevention
/// shields can reduce the dealt amount to zero, in which case nothing "is dealt
/// damage this way" and the rider must not fire.
///
/// Deal-damage targets are either players or permanents (CR 120.3), so the
/// player arm is the *negated* permanent match while the typed arm is a positive
/// filter match. The typed arm additionally conjoins
/// [`AbilityCondition::HasObjectTarget`]: `TargetMatchesFilter` falls back to
/// `TargetFilter::TriggeringSource` when the ability carries no object target
/// (`game/effects/mod.rs`), which in a *triggered* ability would bind the
/// anaphor to the ability's own source rather than to a damage recipient. `And`
/// short-circuits, so the guard stops that fallback from ever being consulted
/// when the damage landed on a player.
fn previous_effect_damage_recipient_to_condition(
    recipient: DamagedThisWayRecipient,
) -> AbilityCondition {
    let damage_was_dealt = AbilityCondition::PreviousEffectAmount {
        comparator: Comparator::GT,
        rhs: QuantityExpr::Fixed { value: 0 },
        channel: DamageChannel::Total,
    };
    match recipient {
        DamagedThisWayRecipient::Player => AbilityCondition::And {
            conditions: vec![
                damage_was_dealt,
                AbilityCondition::Not {
                    condition: Box::new(referent_condition(
                        TargetFilter::Typed(TypedFilter::new(TypeFilter::Permanent)),
                        ReferentTense::Past,
                        ObjectScope::Target,
                        None,
                    )),
                },
            ],
        },
        // CR 704.3 + CR 400.7: `use_lki: false`. The rider resolves inside the
        // same resolution that dealt the damage, and state-based actions are
        // checked only when a player would receive priority — so the damaged
        // permanent has not been destroyed yet and is still the same object.
        // There is no zone change, so last-known information never applies.
        DamagedThisWayRecipient::Typed(filter) => AbilityCondition::And {
            conditions: vec![
                damage_was_dealt,
                AbilityCondition::HasObjectTarget,
                referent_condition(filter, ReferentTense::Present, ObjectScope::Target, None),
            ],
        },
    }
}

/// CR 120.3 + CR 608.2c: the player-recipient arm of the "dealt damage this way"
/// gate. Kept as a distinct entry point because it is dispatched from the
/// body-scoped call site rather than the general condition dispatcher — see the
/// dispatch-asymmetry note on [`DamagedThisWayRecipient`].
fn parse_previous_effect_player_damage_condition(lower: &str) -> Option<AbilityCondition> {
    match parse_previous_effect_damage_recipient_condition(lower)? {
        recipient @ DamagedThisWayRecipient::Player => {
            Some(previous_effect_damage_recipient_to_condition(recipient))
        }
        DamagedThisWayRecipient::Typed(_) => None,
    }
}

/// CR 120.3 + CR 608.2c: the typed-recipient arm of the "dealt damage this way"
/// gate — "if a Dragon is dealt damage this way, destroy it" (The Black Arrow),
/// "if a creature is dealt damage this way, …". Wired into the general condition
/// dispatcher so it composes with any rider body; see the dispatch-asymmetry
/// note on [`DamagedThisWayRecipient`] for why the player arm is not.
fn parse_previous_effect_typed_damage_recipient_condition(lower: &str) -> Option<AbilityCondition> {
    match parse_previous_effect_damage_recipient_condition(lower)? {
        typed @ DamagedThisWayRecipient::Typed(_) => {
            Some(previous_effect_damage_recipient_to_condition(typed))
        }
        DamagedThisWayRecipient::Player => None,
    }
}

/// CR 701.8a + CR 608.2c: Vohar's drain checks the card discarded by the
/// preceding effect, not an object paid as an additional cost. The discard
/// publishes its hand-to-graveyard move in the resolution-local zone-change
/// ledger, which preserves the discarded card's types for this rider.
fn parse_effect_discard_instant_or_sorcery_condition(lower: &str) -> Option<AbilityCondition> {
    all_consuming(tag::<_, _, OracleError<'_>>(
        "you discarded an instant or sorcery card this way",
    ))
    .parse(lower)
    .ok()?;
    Some(AbilityCondition::ZoneChangedThisWay {
        filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::AnyOf(vec![
            TypeFilter::Instant,
            TypeFilter::Sorcery,
        ]))),
        destination: None,
        arrival_controller: None,
    })
}

/// CR 706.2 + CR 608.2c: "If the result is N or less / N or more / N or
/// greater / less than N / greater than N / equal to N / N" — a comparator on
/// the *actual* result of the most recent die roll in this resolution. Maps
/// to `AbilityCondition::PreviousEffectAmount`, which reads
/// `state.last_effect_amount` (populated for `Effect::RollDie` by
/// `previous_effect_amount_from_events`). Covers Deck of Many Things' "If the
/// result is 0 or less, discard your hand" and the analogous "is N or
/// less/more" phrasings used by every dice-table rider in the corpus.
/// CR 608.2c + CR 201.2: "if it shares a [quality] with [reference]" — compare
/// whether two anaphoric object references share at least one value of the named
/// quality at resolution time (Amareth: "If it shares a card type with that
/// permanent, you may reveal that card and put it into your hand").
fn parse_objects_share_quality_condition(
    text: &str,
    ctx: &ParseContext,
) -> Option<AbilityCondition> {
    let lower = text.to_lowercase();
    let (rest, subject) = if let Ok((rest, _)) =
        crate::parser::oracle_target::parse_word_bounded(lower.as_str(), "it")
    {
        (rest, TargetFilter::LastRevealed)
    } else if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("that card").parse(lower.as_str()) {
        (rest, TargetFilter::LastRevealed)
    } else {
        return None;
    };
    let (rest, _) = tag::<_, _, OracleError<'_>>(" shares a ")
        .parse(rest)
        .ok()?;
    let (rest, quality) = crate::parser::oracle_target::parse_shared_quality(rest).ok()?;
    let (rest, _) = tag::<_, _, OracleError<'_>>(" with ").parse(rest).ok()?;
    let offset = text.len() - rest.len();
    let (reference, remainder) = parse_objects_share_quality_reference(&text[offset..], ctx)?;
    if !remainder.trim().is_empty() {
        return None;
    }
    Some(AbilityCondition::ObjectsShareQuality {
        subject,
        reference,
        quality,
    })
}

/// Reference side of `parse_objects_share_quality_condition` — event-context
/// anaphors ("that permanent"), cost-paid objects, and typed target phrases.
fn parse_objects_share_quality_reference<'a>(
    text: &'a str,
    ctx: &ParseContext,
) -> Option<(TargetFilter, &'a str)> {
    if let Some((filter, rest)) = crate::parser::oracle_target::parse_event_context_ref(text) {
        return Some((filter, rest));
    }
    let lower = text.to_lowercase();
    if let Ok((rest, filter)) = value(
        TargetFilter::TriggeringSource,
        tag::<_, _, OracleError<'_>>("one of the discarded cards"),
    )
    .parse(lower.as_str())
    {
        let offset = text.len() - rest.len();
        return Some((filter, &text[offset..]));
    }
    if let Ok((rest, filter)) = value(
        TargetFilter::ParentTarget,
        tag::<_, _, OracleError<'_>>("the discarded card"),
    )
    .parse(lower.as_str())
    {
        let offset = text.len() - rest.len();
        return Some((filter, &text[offset..]));
    }
    if let Ok((rest, ())) = crate::parser::oracle_target::parse_word_bounded(&lower, "it") {
        let offset = text.len() - rest.len();
        let mut ctx_mut = ctx.clone_throwaway();
        return Some((
            crate::parser::oracle_target::resolve_pronoun_target(&mut ctx_mut, "it"),
            &text[offset..],
        ));
    }
    let (filter, rest) = crate::parser::oracle_target::parse_target_with_ctx(
        text,
        &mut ctx.clone_player_antecedents(),
    );
    if matches!(filter, TargetFilter::Any) {
        return None;
    }
    Some((filter, rest))
}

/// CR 705.2 + CR 608.2c: "you won N flips this way" counts the flips won in the
/// coin-flip instruction this resolution just followed.
fn parse_coin_flip_count_condition(lower: &str) -> Option<AbilityCondition> {
    let (_, wins) = all_consuming(delimited(
        tag::<_, _, OracleError<'_>>("you won "),
        map_opt(nom_primitives::parse_number, |n| i32::try_from(n).ok()),
        (alt((tag(" flips"), tag(" flip"))), tag(" this way")),
    ))
    .parse(lower)
    .ok()?;
    Some(AbilityCondition::QuantityCheck {
        lhs: QuantityExpr::Ref {
            qty: QuantityRef::CoinFlipCount {
                filter: CoinFlipFilter::Result(CoinFlipResult::Won),
            },
        },
        comparator: Comparator::EQ,
        rhs: QuantityExpr::Fixed { value: wins },
    })
}

fn parse_die_result_condition(lower: &str) -> Option<AbilityCondition> {
    // CR 706.4: "If you rolled N exactly K times" (Luck Bobblehead) counts the
    // individual results of the roll instruction this ability just resolved
    // that equal N, and gates on that count being exactly K. First, because
    // "you rolled " is shared with the "or higher" arm below.
    if let Ok((_, (face, times))) = all_consuming((
        preceded(
            tag::<_, _, OracleError<'_>>("you rolled "),
            map_opt(nom_primitives::parse_number, |n| u8::try_from(n).ok()),
        ),
        delimited(
            tag(" exactly "),
            map_opt(nom_primitives::parse_number, |n| i32::try_from(n).ok()),
            tag(" times"),
        ),
    ))
    .parse(lower)
    {
        return Some(AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::DieResultCount {
                    filter: Some(DieResultFilter::Exact(vec![face])),
                    tally: DieResultTally::EveryResult,
                },
            },
            comparator: Comparator::EQ,
            rhs: QuantityExpr::Fixed { value: times },
        });
    }
    // CR 706.2 + CR 608.2c: "the roll" a die-roll ability's body names is the
    // roll it is resolving for — the triggering DieRolled event's result, which
    // EventContextAmount reads (extract_amount_from_event); "If the roll was N
    // or higher" gates the instruction it heads. "If you rolled N or higher"
    // (Mr. House, President and CEO) names the same roll: its trigger is "whenever
    // you roll a 4 or higher".
    if let Ok((_, n)) = all_consuming(preceded(
        alt((
            tag::<_, _, OracleError<'_>>("the roll was "),
            tag("you rolled "),
        )),
        terminated(nom_primitives::parse_number, tag(" or higher")),
    ))
    .parse(lower)
    {
        return Some(AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount,
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: n as i32 },
        });
    }
    let rest = tag::<_, _, OracleError<'_>>("the result is ")
        .parse(lower)
        .ok()
        .map(|(rest, _)| rest)?;
    let (comparator, value) = parse_comparison_suffix(rest)?;
    Some(AbilityCondition::PreviousEffectAmount {
        comparator,
        rhs: QuantityExpr::Fixed { value },
        // CR 120.6: die-result comparison reads the total channel.
        channel: DamageChannel::Total,
    })
}

/// CR 603.4 + CR 601.2a + CR 603.6c: Origin-zone phrase for "entered from
/// <zone>" / "was cast from <zone>" ability gates. Zone tokens are delegated to
/// the canonical zone-word parser so the accepted zone vocabulary stays
/// centralized.
fn parse_entered_or_cast_origin_zone_phrase(
    input: &str,
) -> nom::IResult<&str, Zone, OracleError<'_>> {
    type E<'a> = OracleError<'a>;
    let (input, _) = opt(alt((
        tag::<_, _, E>("an opponent's "),
        tag("each opponent's "),
        tag("your "),
        tag("their "),
        tag("a "),
        tag("the "),
    )))
    .parse(input)?;
    parse_zone_word(input)
}

fn entered_or_cast_from_zone_condition(zone: Zone) -> AbilityCondition {
    // CR 603.4 + CR 601.2a + CR 603.6c: Model the source-origin gate as the
    // disjunction of entering the battlefield from that zone or being cast
    // from that zone.
    AbilityCondition::Or {
        conditions: vec![
            AbilityCondition::ZoneChangeObjectMatchesFilter {
                origin: Some(zone),
                destination: Zone::Battlefield,
                filter: TargetFilter::Any,
            },
            AbilityCondition::WasCast { zone: Some(zone) },
        ],
    }
}

/// CR 603.4 + CR 601.2 + CR 603.6c: "if it entered from your library or was
/// cast from your library" and the compact "if it entered or was cast from a
/// graveyard" class — ability-level gates for ETB draw-rider "instead" clauses
/// (Fblthp, the Lost). Composes zone-change origin with cast-origin checks.
fn parse_entered_or_cast_from_zone_ability_condition(lower: &str) -> Option<AbilityCondition> {
    let (rest, plural) = alt((
        value(false, tag::<_, _, OracleError<'_>>("it ")),
        value(true, tag::<_, _, OracleError<'_>>("they ")),
    ))
    .parse(lower)
    .ok()?;

    // Form B: "entered from <zone> or was/were cast from <zone>"
    if let Ok((rest, zone1)) = preceded(
        tag::<_, _, OracleError<'_>>("entered from "),
        parse_entered_or_cast_origin_zone_phrase,
    )
    .parse(rest)
    {
        let (rest, _) = tag::<_, _, OracleError<'_>>(" or ").parse(rest).ok()?;
        let zone2 = if plural {
            preceded(
                tag::<_, _, OracleError<'_>>("were cast from "),
                parse_entered_or_cast_origin_zone_phrase,
            )
            .parse(rest)
            .ok()
        } else {
            preceded(
                tag::<_, _, OracleError<'_>>("was cast from "),
                parse_entered_or_cast_origin_zone_phrase,
            )
            .parse(rest)
            .ok()
        };
        if let Some((rest, zone2)) = zone2 {
            if zone1 == zone2 && rest.trim().is_empty() {
                return Some(entered_or_cast_from_zone_condition(zone1));
            }
        }
    }

    // Form A: "entered or was/were cast from <zone>"
    let (rest, _) = tag::<_, _, OracleError<'_>>("entered or ")
        .parse(rest)
        .ok()?;
    let (rest, zone) = if plural {
        preceded(
            tag::<_, _, OracleError<'_>>("were cast from "),
            parse_entered_or_cast_origin_zone_phrase,
        )
        .parse(rest)
        .ok()?
    } else {
        preceded(
            tag::<_, _, OracleError<'_>>("was cast from "),
            parse_entered_or_cast_origin_zone_phrase,
        )
        .parse(rest)
        .ok()?
    };
    if !rest.trim().is_empty() {
        return None;
    }
    Some(entered_or_cast_from_zone_condition(zone))
}

/// CR 608.2c: which predicate form followed the shared `"that <noun> "` prefix
/// in a zone-change object gate. Typed (not a bool) per the typed-enum mandate,
/// so the caller routes each form to its own `TargetFilter` construction. The
/// copula form (`is/isn't [a/an] <type>`) carries a type phrase; the keyword
/// form (`has/doesn't have <keyword>`) carries a keyword name.
enum ZoneChangeObjectPredicate<'a> {
    /// Remaining text is a type phrase (parsed via `parse_type_phrase_folding`).
    Type(&'a str),
    /// Remaining text is a keyword name (parsed via `parse_oracle_keyword_from_str`).
    Keyword(&'a str),
}

/// Build the `TargetFilter` for a parsed zone-change object predicate. Copula →
/// type filter (rejecting `Any`/leftover, as before); keyword → a single
/// `FilterProp::WithKeyword` typed filter, mirroring the "it has [keyword]" arm.
fn zone_change_object_predicate_filter(
    predicate: ZoneChangeObjectPredicate<'_>,
) -> Option<TargetFilter> {
    match predicate {
        ZoneChangeObjectPredicate::Type(type_text) => {
            let (filter, leftover) = parse_type_phrase_folding(type_text);
            if matches!(filter, TargetFilter::Any) || !leftover.trim().is_empty() {
                return None;
            }
            Some(filter)
        }
        ZoneChangeObjectPredicate::Keyword(keyword_text) => {
            let keyword =
                super::super::oracle_keyword::parse_oracle_keyword_from_str(keyword_text.trim())
                    .filter(|keyword| !matches!(keyword, Keyword::Unknown(_)))?;
            Some(TargetFilter::Typed(TypedFilter {
                properties: vec![FilterProp::WithKeyword { value: keyword }],
                ..Default::default()
            }))
        }
    }
}

fn parse_zone_change_object_matches_filter_condition(lower: &str) -> Option<AbilityCondition> {
    let (predicate, negated) = parse_zone_change_object_type_text(lower).ok()?.1;
    // Copula-form only. The keyword form (`has/doesn't have <keyword>`) is
    // reachable through this ungated leading-conditional route
    // (`strip_leading_general_conditional` → `try_nom_condition_as_ability_condition`),
    // which runs BEFORE the dedicated `strip_target_keyword_instead` stripper.
    // Accepting `Keyword` here would hijack CR 608.2c "If that creature has
    // <keyword>, [effect] instead" cards (Porcelain Zealot, Cut Propulsion,
    // Burn the Impure, Compleat Devotion, Hexgold Slash) into a
    // `ZoneChangeObjectMatchesFilter` that only reads `current_trigger_event`
    // (always `None` off-trigger), permanently killing their "instead" branch.
    // The keyword form must flow ONLY through the `ctx.in_trigger`-gated
    // `parse_zone_change_object_has_keyword_condition` (Mutable Pupa's rider).
    if matches!(predicate, ZoneChangeObjectPredicate::Keyword(_)) {
        return None;
    }
    let filter = zone_change_object_predicate_filter(predicate)?;

    Some(maybe_negate(
        AbilityCondition::ZoneChangeObjectMatchesFilter {
            origin: None,
            destination: Zone::Battlefield,
            filter,
        },
        negated,
    ))
}

/// CR 608.2c: the KEYWORD-form-only slice of the trailing zone-change object gate
/// — "that creature has <keyword>" / "that permanent has <keyword>" (Mutable
/// Pupa's per-keyword riders). Split out from
/// `parse_zone_change_object_matches_filter_condition` so `strip_suffix_conditional`
/// can early-except ONLY this form (its `"that <noun> has "` prefixes live in
/// `NON_REHOMEABLE_CONDITION_PREFIXES`), while the copula form keeps flowing
/// through its existing downstream `try_nom_condition_as_ability_condition` route.
pub(super) fn parse_zone_change_object_has_keyword_condition(
    lower: &str,
) -> Option<AbilityCondition> {
    let (predicate, negated) = parse_zone_change_object_type_text(lower).ok()?.1;
    if !matches!(predicate, ZoneChangeObjectPredicate::Keyword(_)) {
        return None;
    }
    let filter = zone_change_object_predicate_filter(predicate)?;
    Some(maybe_negate(
        AbilityCondition::ZoneChangeObjectMatchesFilter {
            origin: None,
            destination: Zone::Battlefield,
            filter,
        },
        negated,
    ))
}

/// CR 608.2c + CR 400.7j: "[effect] if at least one <filter> was <verb> this
/// way" — the trailing (suffix) form of the prior-effect outcome gate. Later
/// text may reference an earlier instruction in the same effect, and objects
/// moved to public zones remain findable. Here "this way" refers to the set of
/// objects affected by the immediately-preceding instruction, and the condition
/// fires when that set contains at least one object matching `<filter>`. Kaya,
/// Orzhov Usurper's
/// +1 ("Exile up to two target
/// cards from a single graveyard. You gain 2 life if at least one creature
/// card was exiled this way.") is the motivating case.
///
/// The whole condition fragment must be consumed: `parse_zone_changed_this_way_clause`
/// already covers the existential quantifiers ("at least one"/"one or more"/
/// article), the type/subtype filter, both tenses, the verb set, and the
/// negation flag (`wasn't`/`isn't`). Requiring an empty remainder keeps this
/// matcher from firing on partial overlaps with longer condition phrases.
///
/// Both grammatical voices of the same event are recognized here so the leading
/// (`if …, [effect]`) and suffix (`[effect] if …`) forms produce identical
/// `ZoneChangedThisWay` conditions:
///   - passive: `a Cave (is|was) put onto the battlefield this way` —
///     `parse_zone_changed_this_way_clause`
///   - active: `you put a Cave onto the battlefield this way` —
///     `parse_you_put_onto_battlefield_this_way_clause` (Spelunking's ETB
///     rider "If you put a Cave onto the battlefield this way, you gain 4 life";
///     unlocks the whole "if you put a [type] onto the battlefield this way,
///     [bonus]" fetch/ramp payoff class).
fn parse_outcome_this_way_condition(lower: &str) -> Option<AbilityCondition> {
    let (rest, (filter, negated, destination)) = parse_zone_changed_this_way_clause(lower)
        .or_else(|_| {
            parse_you_put_onto_battlefield_this_way_clause(lower)
                .map(|(rest, (filter, negated))| (rest, (filter, negated, Some(Zone::Battlefield))))
        })
        .ok()?;
    if !rest.trim().is_empty() {
        return None;
    }
    Some(maybe_negate(
        AbilityCondition::ZoneChangedThisWay {
            filter,
            destination,
            arrival_controller: None,
        },
        negated,
    ))
}

// CR 111.2 + CR 608.2c: The created token's owner identifies its creator.
// CR 111.7 + CR 704.4: A token created off the battlefield still counts during resolution.
static OWN_TOKENS_CREATED_THIS_WAY: LazyLock<QuantityExpr> = LazyLock::new(|| QuantityExpr::Ref {
    qty: QuantityRef::ObjectCount {
        filter: TargetFilter::And {
            filters: vec![
                TargetFilter::LastCreated,
                TargetFilter::Typed(TypedFilter::default().properties(vec![
                    FilterProp::Owned {
                        controller: ControllerRef::You,
                    },
                    FilterProp::Token,
                    FilterProp::InAnyZone {
                        zones: Zone::ALL.to_vec(),
                    },
                ])),
            ],
        },
    },
});

pub(super) fn no_token_created_this_way() -> AbilityCondition {
    AbilityCondition::QuantityCheck {
        lhs: (*OWN_TOKENS_CREATED_THIS_WAY).clone(),
        comparator: Comparator::EQ,
        rhs: QuantityExpr::Fixed { value: 0 },
    }
}

/// Retain the result read independently of which ordinary recognizer would
/// win the compound route. Only a standalone guard can name one creation.
fn token_creation_result_guard(text: &str) -> Option<TokenCreationResultGuard> {
    let lower = text.to_lowercase();
    if parse_no_token_created_this_way(&lower).is_some() {
        return Some(TokenCreationResultGuard::Standalone);
    }
    let mut remaining = lower.as_str();
    while let Some((disjunct, rest)) = split_on_or_if(remaining) {
        if condition_conjuncts(disjunct).any(|part| parse_no_token_created_this_way(part).is_some())
        {
            return Some(TokenCreationResultGuard::Unproved);
        }
        remaining = rest;
    }
    let compound =
        condition_conjuncts(remaining).any(|part| parse_no_token_created_this_way(part).is_some());
    compound.then_some(TokenCreationResultGuard::Unproved)
}

fn parse_no_token_created_this_way(lower: &str) -> Option<()> {
    nom_parse_lower(lower.trim(), |input| {
        all_consuming(value(
            (),
            (
                tag("you "),
                alt((nom_condition::parse_didnt, tag("did not"))),
                tag(" create "),
                tag("a "),
                tag("token"),
                tag(" this way"),
                opt(char('.')),
            ),
        ))
        .parse(input)
    })
}

#[test]
fn token_creation_result_condition_consumes_only_the_complete_clause() {
    for text in [
        "you didn't create a token this way",
        "you didn’t create a token this way.",
        "you did not create a token this way",
    ] {
        assert_eq!(parse_no_token_created_this_way(text), Some(()), "{text}");
    }
    for text in [
        "you didn't create a creature this way",
        "you didn't create a token this turn",
        "you don't create a token this way",
        "you didn't create a token this way under your control",
        "you created fewer than two tokens this way",
    ] {
        assert_eq!(parse_no_token_created_this_way(text), None, "{text}");
    }
}

/// CR 608.2c + CR 400.7: which anaphor route may claim a demonstrative noun.
///
/// The routing decision used to be an EMERGENT property of dispatcher line
/// ordering plus two hand-maintained noun `alt` lists that silently drifted
/// apart (`parse_target_demonstrative_subject` accepted three nouns;
/// `parse_zone_change_object_type_text` accepted nine). That drift is the
/// defect this type names: the precedence is now a property of the noun itself.
///
/// Present tense is the divergent route's SOUNDNESS PRECONDITION, not a scope
/// preference. `parse_zone_change_object_type_text`'s copula `alt` has present
/// arms (` is `/` isn't `/` is not `) but NO ` was ` arm, so a divergent-noun
/// gate that declines under a present-tense copula is caught by the zone-change
/// route exactly as today, whereas declining a PAST-tense gate would leave a
/// printed CR 608.2c condition with no owner at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DemonstrativeRoute {
    /// `creature` / `permanent` / `card` — the target-anaphor route owns these
    /// unconditionally, exactly as it has. Load-bearing: it is what keeps every
    /// dies-trigger rider ("if that creature was an Elemental") alive, because
    /// the zone-change route hardcodes `destination: Battlefield` and would
    /// evaluate false on a Battlefield→Graveyard event.
    TargetAlways,
    /// `enchantment` / `artifact` / `equipment` / `aura` / `land` / `token` —
    /// the nouns the target route never accepted. It claims these only under a
    /// PRESENT-tense copula and only when the chain's declared object target
    /// positively names the noun; otherwise the zone-change-event route keeps
    /// them, byte-identically to today.
    TargetOnPresentTenseDeclaredTargetAgreement,
}

/// CR 205.3 + CR 205.3m + CR 111.1: the SINGLE demonstrative-noun vocabulary,
/// shared by the target-anaphor route and the zone-change-event route.
///
/// ONE `alt` over the noun axis; arm order is preserved verbatim from the
/// former inline list in `parse_zone_change_object_type_text`, so that
/// function's accepted set stays byte-identical. Parses the NOUN only — callers
/// supply their own `tag("that ")`, because the definite-anaphor route uses a
/// different determiner set.
///
/// Mapping: `permanent`/`creature`/`card`/`artifact`/`land`/`enchantment` are
/// core card types (CR 205.2a); `equipment`/`aura` are SUBTYPES (CR 205.3) and
/// have no `TypeFilter` variant of their own; `token` is neither (CR 111.1) and
/// becomes `AnaphorNoun::Token`, matched against `FilterProp::Token`.
fn parse_demonstrative_noun(input: &str) -> OracleResult<'_, (AnaphorNoun, DemonstrativeRoute)> {
    alt((
        value(
            (
                AnaphorNoun::Type(TypeFilter::Permanent),
                DemonstrativeRoute::TargetAlways,
            ),
            tag::<_, _, OracleError<'_>>("permanent"),
        ),
        value(
            (
                AnaphorNoun::Type(TypeFilter::Enchantment),
                DemonstrativeRoute::TargetOnPresentTenseDeclaredTargetAgreement,
            ),
            tag("enchantment"),
        ),
        value(
            (
                AnaphorNoun::Type(TypeFilter::Artifact),
                DemonstrativeRoute::TargetOnPresentTenseDeclaredTargetAgreement,
            ),
            tag("artifact"),
        ),
        value(
            (
                AnaphorNoun::Type(TypeFilter::Creature),
                DemonstrativeRoute::TargetAlways,
            ),
            tag("creature"),
        ),
        value(
            (
                AnaphorNoun::Type(TypeFilter::Subtype("Equipment".to_string())),
                DemonstrativeRoute::TargetOnPresentTenseDeclaredTargetAgreement,
            ),
            tag("equipment"),
        ),
        value(
            (
                AnaphorNoun::Type(TypeFilter::Subtype("Aura".to_string())),
                DemonstrativeRoute::TargetOnPresentTenseDeclaredTargetAgreement,
            ),
            tag("aura"),
        ),
        value(
            (
                AnaphorNoun::Type(TypeFilter::Land),
                DemonstrativeRoute::TargetOnPresentTenseDeclaredTargetAgreement,
            ),
            tag("land"),
        ),
        value(
            (
                AnaphorNoun::Token,
                DemonstrativeRoute::TargetOnPresentTenseDeclaredTargetAgreement,
            ),
            tag("token"),
        ),
        value(
            (
                AnaphorNoun::Type(TypeFilter::Card),
                DemonstrativeRoute::TargetAlways,
            ),
            tag("card"),
        ),
    ))
    .parse(input)
}

/// Predicate-head discriminant for `parse_zone_change_object_type_text`: whether
/// the matched head was the copula (type phrase follows) or the "has" form
/// (keyword follows), plus the negation flag. Local selector so the remainder
/// `&str` (only known after the `alt` matches) maps into the typed
/// `ZoneChangeObjectPredicate` payload.
#[derive(Clone, Copy)]
enum PredicateHead {
    Type,
    Keyword,
}

fn parse_zone_change_object_type_text(
    input: &str,
) -> nom::IResult<&str, (ZoneChangeObjectPredicate<'_>, bool), OracleError<'_>> {
    // CR 205.3: the noun axis is the SHARED `parse_demonstrative_noun`
    // vocabulary (same nine nouns, same arm order). Both payloads are discarded
    // here: this route is the zone-change-event owner and takes every noun the
    // target route declines, so it needs neither the noun's matching axis nor
    // its precedence.
    let (input, _) = preceded(tag("that "), parse_demonstrative_noun).parse(input)?;
    // Two predicate forms share the `"that <noun> "` prefix: the copula
    // (`is/isn't [a/an] <type>`) and the keyword form (`has / doesn't have
    // <keyword>`). Composed as one `alt()` over the predicate heads; each arm
    // yields `(negated, head)` and the remainder becomes the head's payload.
    let (input, (negated, head)) = alt((
        value(
            (true, PredicateHead::Type),
            alt((
                tag(" is not an "),
                tag(" is not a "),
                tag(" is not "),
                tag(" isn't an "),
                tag(" isn't a "),
                tag(" isn't "),
            )),
        ),
        value(
            (false, PredicateHead::Type),
            alt((tag(" is an "), tag(" is a "), tag(" is "))),
        ),
        value(
            (true, PredicateHead::Keyword),
            alt((tag(" doesn't have "), tag(" does not have "))),
        ),
        value((false, PredicateHead::Keyword), tag(" has ")),
    ))
    .parse(input)?;
    let predicate = match head {
        PredicateHead::Type => ZoneChangeObjectPredicate::Type(input),
        PredicateHead::Keyword => ZoneChangeObjectPredicate::Keyword(input),
    };
    Ok(("", (predicate, negated)))
}

fn parse_target_supertype_condition_text(lower: &str) -> Option<AbilityCondition> {
    let (rest, clause) = parse_referent_predicate(lower, ReferentSurface::Supertype).ok()?;
    if !rest.trim().is_empty() {
        return None;
    }
    Some(lower_referent_clause(clause, ObjectScope::Target))
}

fn parse_it_supertype_copula(input: &str) -> OracleResult<'_, ReferentPolarity> {
    preceded(
        tag("it"),
        alt((
            value(
                ReferentPolarity::Negative,
                alt((tag(" is not "), tag("'s not "), tag(" isn't "))),
            ),
            value(
                ReferentPolarity::Affirmative,
                alt((tag(" is "), tag("'s "))),
            ),
        )),
    )
    .parse(input)
}

fn parse_supertype_predicate(
    input: &str,
    polarity: ReferentPolarity,
) -> OracleResult<'_, ReferentClause> {
    let (rest, supertype) = parse_supertype_word(input)?;
    Ok((
        rest,
        ReferentClause::filter(
            TargetFilter::Typed(
                TypedFilter::default()
                    .properties(vec![FilterProp::HasSupertype { value: supertype }]),
            ),
            polarity,
            ReferentTense::Present,
        ),
    ))
}

/// CR 205.4a + CR 205.2a + CR 205.3: the quality a past-tense referent had —
/// a bare supertype adjective, optionally `non`-negated ("legendary",
/// "nonbasic"), or an article-led type phrase ("a snow land"). The bare arm
/// requires a non-word boundary so "snow land" reaches the type-phrase arm.
fn parse_past_noun_quality(input: &str) -> OracleResult<'_, TypedFilter> {
    alt((
        terminated(
            alt((
                map(
                    preceded(
                        nom_target::parse_non_prefix,
                        nom_target::parse_supertype_word,
                    ),
                    |supertype| {
                        TypedFilter::default()
                            .properties(vec![FilterProp::NotSupertype { value: supertype }])
                    },
                ),
                map(nom_target::parse_supertype_word, |supertype| {
                    TypedFilter::default()
                        .properties(vec![FilterProp::HasSupertype { value: supertype }])
                }),
            )),
            peek(alt((
                value((), eof),
                value(
                    (),
                    satisfy(|c: char| !c.is_alphanumeric() && !c.is_whitespace()),
                ),
            ))),
        ),
        map_opt(parse_type_phrase_predicate, |filter| {
            let TargetFilter::Typed(typed) = filter else {
                return None;
            };
            Some(typed)
        }),
    ))
    .parse(input)
}

fn parse_supertype_word(input: &str) -> nom::IResult<&str, Supertype, OracleError<'_>> {
    alt((
        value(
            Supertype::Legendary,
            tag::<_, _, OracleError<'_>>("legendary"),
        ),
        value(Supertype::Basic, tag("basic")),
        value(Supertype::Snow, tag("snow")),
    ))
    .parse(input)
}

/// CR 400.7 + CR 608.2c: Parse "a[n] [type] was [verb]'d this way".
///
/// Recognized verbs: `destroyed`, `exiled`, `sacrificed`, `returned`, `discarded`,
/// `milled`, `countered` — the set of imperative verbs that populate a tracked
/// set from their parent effect. Returns the matched type filter plus a
/// negation flag for `wasn't`/`was not`.
///
/// Used by Shredder's Technique ("if an enchantment was destroyed this way")
/// and parallel patterns where a conditional in the same clause tests the type
/// of the single parent target after the preceding effect resolved.
///
/// CR 303.4f / CR 301.5b: Also handles the present-tense "is [verb]ed this
/// way" form and the multi-word "put onto the battlefield" verb so that
/// future LKI-style cards using these tenses (e.g. "if a creature is
/// destroyed this way") parse without code change. The Aura/Equipment ETB
/// continuations (Armored Skyhunter, Vault 101: Birthday Party, Quest for
/// the Holy Relic, Stonehewer Giant) take the dedicated `ZoneChangedThisWay`
/// path in `strip_if_you_do_conditional` because the runtime semantic for
/// "the just-moved card" requires `state.last_zone_changed_ids`, not LKI of
/// the parent target — but extending this function keeps the parser
/// permissive for the LKI-semantic patterns and keeps the two combinators in
/// lockstep on tense + verb coverage.
/// CR 117.1 + CR 201.2: Parse "you've cast another spell named {LITERAL} this
/// game" / "you cast another spell named {LITERAL} this game" — the
/// game-scope cousin of the `this turn` family. Approach of the Second Sun
/// is the canonical user; the printed name is baked into a
/// `FilterProp::Named { name }` and counted against
/// `QuantityRef::SpellsCastThisGame { filter }`.
///
/// The comparator is `>= 2`, mirroring `parse_another_spell_cast_this_turn`'s
/// `minimum: 2` convention: at resolution time the currently-resolving spell
/// is already recorded in the cast history, so "another" means total count
/// must be at least 2 (this spell plus at least one prior printing of the
/// same name).
///
/// Matching is greedy on the name up to the trailing " this game" anchor.
/// The remainder (if any) is ignored — callers wrap this in a larger
/// condition (e.g. `AbilityCondition::And`) so the surrounding context can
/// own whatever follows.
fn parse_youve_cast_another_named_this_game_condition(lower: &str) -> Option<AbilityCondition> {
    let (rest, _): (&str, &str) = alt((
        tag::<_, _, OracleError<'_>>("you've cast another spell named "),
        tag("you cast another spell named "),
    ))
    .parse(lower)
    .ok()?;
    // CR 201.2: Consume the name up to the trailing " this game" anchor, then
    // drop the anchor itself. `terminated` returns the value of its first
    // parser (the name slice) and discards the anchor's output.
    let (_, name_text) = terminated(
        take_until::<_, _, OracleError<'_>>(" this game"),
        tag(" this game"),
    )
    .parse(rest)
    .ok()?;
    let name = name_text.trim();
    if name.is_empty() {
        return None;
    }
    let filter = TargetFilter::Typed(TypedFilter::default().properties(vec![FilterProp::Named {
        name: name.to_string(),
    }]));
    Some(AbilityCondition::QuantityCheck {
        lhs: QuantityExpr::Ref {
            qty: QuantityRef::SpellsCastThisGame {
                scope: CountScope::Controller,
                filter: Some(filter),
            },
        },
        comparator: Comparator::GE,
        rhs: QuantityExpr::Fixed { value: 2 },
    })
}

fn parse_a_type_was_verbed_this_way(lower: &str) -> Option<(TypeFilter, bool)> {
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("an "),
        tag::<_, _, OracleError<'_>>("a "),
    ))
    .parse(lower)
    .ok()?;

    let (rest, type_filter) = alt((
        value(
            TypeFilter::Creature,
            tag::<_, _, OracleError<'_>>("creature"),
        ),
        value(TypeFilter::Land, tag("land")),
        value(TypeFilter::Artifact, tag("artifact")),
        value(TypeFilter::Enchantment, tag("enchantment")),
        value(TypeFilter::Planeswalker, tag("planeswalker")),
        value(TypeFilter::Instant, tag("instant")),
        value(TypeFilter::Sorcery, tag("sorcery")),
    ))
    .parse(rest)
    .ok()?;

    // CR 400.7 + CR 608.2c: Tense + verb are orthogonal axes. Compose with
    // independent `alt` chains so adding a new verb (or tense) is a single
    // tag arm, not an N×M permutation expansion.
    let (rest, negated) = alt((
        value(true, tag::<_, _, OracleError<'_>>(" wasn't ")),
        value(true, tag(" isn't ")),
        value(true, tag(" was not ")),
        value(true, tag(" is not ")),
        value(false, tag(" was ")),
        value(false, tag(" is ")),
    ))
    .parse(rest)
    .ok()?;

    let (rest, _) = alt((
        // Multi-word verb listed first: longest-match-wins keeps the
        // single-word `tag("put")` (no such tag here, but defensive against
        // future additions) from short-circuiting the multi-word phrase.
        tag::<_, _, OracleError<'_>>("put onto the battlefield"),
        tag("destroyed"),
        tag("exiled"),
        tag("sacrificed"),
        tag("returned"),
        tag("discarded"),
        tag("milled"),
        tag("countered"),
    ))
    .parse(rest)
    .ok()?;

    let (rest, _) = tag::<_, _, OracleError<'_>>(" this way").parse(rest).ok()?;
    if !rest.trim().is_empty() {
        return None;
    }
    Some((type_filter, negated))
}

/// CR 603.4: Parse "[subject] the [Nth] time[ this ability has resolved this turn]".
///
/// Subject is one of `"this is"`, `"it's"`, `"it is"` — the second/third forms are
/// anaphoric continuations whose "this ability has resolved this turn" tail was
/// printed in a prior sentence. Ordinals span first–tenth (Omnath/Ashling print
/// up to third; the broader ceiling is conservative).
/// CR 608.2c: an English ordinal word as its 1-based value.
///
/// The trailing `" time"` tag in [`parse_nth_resolution_clause`] supplies the
/// word boundary, so "firstborn" can never partial-match.
fn parse_ordinal_word(i: &str) -> OracleResult<'_, u32> {
    alt((
        value(1u32, tag("first")),
        value(2u32, tag("second")),
        value(3u32, tag("third")),
        value(4u32, tag("fourth")),
        value(5u32, tag("fifth")),
        value(6u32, tag("sixth")),
        value(7u32, tag("seventh")),
        value(8u32, tag("eighth")),
        value(9u32, tag("ninth")),
        value(10u32, tag("tenth")),
    ))
    .parse(i)
}

/// CR 608.2c: "this is the [Nth] time this ability has resolved this turn", and
/// the abbreviated continuation form "it's the [Nth] time" used by Omnath's
/// later sentences (the tail is anaphoric to the prior sentence and dropped).
///
/// Composes three independent axes, one `alt` each — no permutation is
/// enumerated:
///   subject: "this is" | "it's" | "it is"
///   ordinal: `parse_ordinal_word`
///   tail:    optional " this ability has resolved this turn"
fn parse_nth_resolution_clause(
    input: &str,
) -> OracleResult<'_, (AbilityUseTally, Comparator, u32)> {
    let (rest, _) = alt((tag("this is the "), tag("it's the "), tag("it is the "))).parse(input)?;
    let (rest, n) = parse_ordinal_word(rest)?;
    let (rest, _) = tag(" time").parse(rest)?;
    let (rest, _) = opt(tag(" this ability has resolved this turn")).parse(rest)?;
    Ok((rest, (AbilityUseTally::Resolved, Comparator::EQ, n)))
}

/// CR 602.2a: "this ability has been activated [N] or more times this turn"
/// (Dragon Whelp, Nalathni Dragon, Farrelite Priest, Initiates of the Ebon
/// Hand).
///
/// The count phrase sits between two fixed anchors, so the middle is handed to
/// the shared [`parse_comparison_suffix`] authority rather than enumerating
/// comparator arms here. That covers the whole comparison class in one call —
/// "four or more", "two or fewer", "greater than three", bare "four" — so a
/// future print with a different comparator needs no edit to this combinator.
fn parse_activation_count_clause(
    input: &str,
) -> OracleResult<'_, (AbilityUseTally, Comparator, u32)> {
    let (rest, _) = tag("this ability has been activated ").parse(input)?;
    let (rest, count_phrase) = take_until(" times this turn").parse(rest)?;
    let (rest, _) = tag(" times this turn").parse(rest)?;
    let (comparator, n) = parse_comparison_suffix(count_phrase).ok_or_else(|| oracle_err(input))?;
    let n = u32::try_from(n).map_err(|_| oracle_err(input))?;
    Ok((rest, (AbilityUseTally::Activated, comparator, n)))
}

/// CR 608.2c: the two printed templates for
/// [`AbilityCondition::AbilityUseCountThisTurn`] — how many times THIS ability
/// has resolved, or been activated, so far this turn.
fn parse_ability_use_count_condition(lower: &str) -> Option<(AbilityUseTally, Comparator, u32)> {
    let (rest, parsed) = alt((parse_nth_resolution_clause, parse_activation_count_clause))
        .parse(lower)
        .ok()?;
    // Both templates are whole-clause conditions; a leftover tail means the
    // fragment was something else that merely shares a prefix.
    if rest.trim_end_matches('.').trim().is_empty() {
        Some(parsed)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::oracle_ir::context::ResolvedChainRoot;
    use crate::parser::oracle_nom::condition::parse_inner_condition;
    use crate::parser::parse_oracle_text;
    use crate::types::ability::AttackRelationReading;
    use crate::types::ability::{
        AggregateFunction, CardTypeSetSource, CommanderOwnership, CostCategory, PlayerFilter,
        SharedQuality, SharedQualityRelation,
    };
    use crate::types::counter::{CounterMatch, CounterType};
    use crate::types::mana::ManaType;
    use crate::types::player::PlayerCounterKind;

    /// CR 608.2c: one reader for every subject, copula and article of a kind gate.
    #[test]
    fn kind_gate_head_reads_every_subject_copula_and_article() {
        // (copula, negated, past)
        let copulas = [
            (" is ", false, false),
            ("'s ", false, false),
            (" isn't ", true, false),
            (" is not ", true, false),
            ("'s not ", true, false),
            (" was ", false, true),
            (" wasn't ", true, true),
            (" was not ", true, true),
        ];
        for subject in ["it", "that card"] {
            for (copula, negated, past) in copulas {
                for article in ["a ", "an "] {
                    let input = format!("{subject}{copula}{article}x");
                    let (rest, (polarity, tense)) =
                        parse_kind_gate_head(&input).expect("kind gate head");
                    assert_eq!(rest, "x", "{input}");
                    assert_eq!(
                        matches!(polarity, ReferentPolarity::Negative),
                        negated,
                        "{input}"
                    );
                    assert_eq!(matches!(tense, ReferentTense::Past), past, "{input}");
                }
            }
        }
        assert!(parse_kind_gate_head("it's green").is_err());
        assert!(parse_kind_gate_head("that creature is a ").is_err());
    }

    /// CR 205.3m: a disjunction of subtypes is one target gate over both legs.
    #[test]
    fn subtype_disjunction_gate_reads_both_legs() {
        let condition = try_nom_condition_as_ability_condition(
            "it's a Wolf or Werewolf",
            &mut ParseContext::default(),
        );
        let Some(AbilityCondition::TargetMatchesFilter {
            filter: TargetFilter::Or { filters },
            ..
        }) = condition
        else {
            panic!("expected an Or target gate, got {condition:?}");
        };
        assert_eq!(filters.len(), 2);
        assert!(filters.iter().all(target_filter_references_subtype));
    }

    /// CR 205.3m: a disjunction with a card-type leg is not the subtype arm's.
    #[test]
    fn mixed_disjunction_is_not_a_subtype_gate() {
        let mixed = try_nom_condition_as_ability_condition(
            "it's a creature or Vehicle",
            &mut ParseContext::default(),
        );
        assert!(
            !matches!(mixed, Some(AbilityCondition::TargetMatchesFilter { .. })),
            "{mixed:?}"
        );
        let single =
            try_nom_condition_as_ability_condition("it's a Vehicle", &mut ParseContext::default());
        assert!(
            matches!(single, Some(AbilityCondition::TargetMatchesFilter { .. })),
            "{single:?}"
        );
    }

    /// CR 105.2: "a green card" tests the color alone; only "a green creature"
    /// adds the card type.
    #[test]
    fn color_gate_noun_adds_only_the_creature_type() {
        for (text, type_filters) in [
            ("it's a green card", vec![]),
            ("it's green", vec![]),
            ("it's a green creature", vec![TypeFilter::Creature]),
        ] {
            let condition = parse_target_color_condition_text(text);
            let Some(AbilityCondition::TargetMatchesFilter {
                filter: TargetFilter::Typed(filter),
                ..
            }) = condition
            else {
                panic!("expected a color gate for {text}, got {condition:?}");
            };
            assert_eq!(filter.type_filters, type_filters, "{text}");
            assert_eq!(
                filter.properties,
                vec![FilterProp::HasColor {
                    color: ManaColor::Green
                }],
                "{text}"
            );
        }
    }

    /// CR 400.7j + CR 608.2c: only a present-tense gate on the node's own target
    /// converts to the entry gate, and a negation moves inside the filter.
    #[test]
    fn referent_gate_converts_to_the_entry_gate() {
        let wolf = TargetFilter::Typed(TypedFilter::default().subtype("Wolf".to_string()));
        let gate = |polarity, tense| {
            lower_referent_filter(wolf.clone(), polarity, tense, ObjectScope::Target)
        };
        assert_eq!(
            referent_gate_as_entry_this_way(&gate(
                ReferentPolarity::Affirmative,
                ReferentTense::Present
            )),
            Some(entered_this_way_gate(wolf.clone()))
        );
        assert_eq!(
            referent_gate_as_entry_this_way(&gate(
                ReferentPolarity::Negative,
                ReferentTense::Present
            )),
            Some(entered_this_way_gate(TargetFilter::Not {
                filter: Box::new(wolf.clone())
            }))
        );
        assert_eq!(
            referent_gate_as_entry_this_way(&gate(
                ReferentPolarity::Affirmative,
                ReferentTense::Past
            )),
            None
        );
        assert_eq!(
            referent_gate_as_entry_this_way(&lower_referent_filter(
                TargetFilter::Typed(TypedFilter::default().properties(vec![FilterProp::Cmc {
                    comparator: Comparator::LE,
                    value: QuantityExpr::Fixed { value: 3 },
                }])),
                ReferentPolarity::Affirmative,
                ReferentTense::Present,
                ObjectScope::Target,
            )),
            None,
            "a mana value gate is not a kind gate"
        );
        assert_eq!(
            referent_gate_as_entry_this_way(&AbilityCondition::RevealedHasCardType {
                card_types: vec![CoreType::Creature],
                additional_filter: None,
                subtype_filter: None,
            }),
            None
        );
    }

    /// The first gate on the ability's sub-ability chain.
    fn first_chain_gate(head: &AbilityDefinition) -> Option<&AbilityCondition> {
        std::iter::successors(Some(head), |def| def.sub_ability.as_deref())
            .find_map(|def| def.condition.as_ref())
    }

    /// CR 608.2c: gates on an announced target, and the "this way" attach gate,
    /// keep their referent. Defy Death also moves to the battlefield.
    #[test]
    fn announced_target_and_moved_card_gates_keep_their_referent() {
        for (name, types, text) in [
            (
                "Defy Death",
                "Sorcery",
                "Return target creature card from your graveyard to the battlefield. If it's an Angel, put two +1/+1 counters on it.",
            ),
            (
                "Rush the Room",
                "Instant",
                "Target creature gets +1/+0 and gains first strike until end of turn. If it's a Goblin or Orc, it also gains haste until end of turn.",
            ),
            (
                "Cemetery Recruitment",
                "Sorcery",
                "Return target creature card from your graveyard to your hand. If it's a Zombie card, draw a card.",
            ),
        ] {
            let parsed = parse_oracle_text(text, name, &[], &[types.to_string()], &[]);
            let gate = first_chain_gate(&parsed.abilities[0]);
            assert!(
                matches!(
                    gate,
                    Some(AbilityCondition::TargetMatchesFilter { use_lki: false, .. })
                ),
                "{name}: {gate:?}"
            );
        }
        let parsed = parse_oracle_text(
            "Flying, haste\nAt the beginning of combat on your turn, you may put an artifact card from your hand onto the battlefield. If it's an Equipment, attach it to The Invincible Iron Man.",
            "The Invincible Iron Man",
            &["Flying".to_string(), "Haste".to_string()],
            &["Artifact".to_string(), "Creature".to_string()],
            &["Human".to_string(), "Hero".to_string()],
        );
        let gate = parsed
            .triggers
            .iter()
            .find_map(|trigger| trigger.execute.as_deref())
            .and_then(first_chain_gate);
        assert!(
            matches!(
                gate,
                Some(AbilityCondition::ZoneChangedThisWay {
                    destination: None,
                    ..
                })
            ),
            "{gate:?}"
        );
    }

    /// CR 205.4a: a cost-paid supertype predicate consumes the whole property.
    #[test]
    fn additional_cost_instead_supertype_predicate_consumes_the_whole_property() {
        // Synthetic: no printed card checks a snow cost object (nearest: Splitting
        // the Powerstone's legendary check). Snow and snowy test that the
        // predicate consumes the whole supertype word, not a prefix of another.
        let Some(AbilityCondition::CostPaidObjectMatchesFilter {
            filter: TargetFilter::Typed(filter),
        }) = parse_cost_paid_object_matches_filter_condition("the sacrificed land was snow")
        else {
            panic!("expected a snow land predicate");
        };
        assert!(filter.type_filters.contains(&TypeFilter::Land));
        assert!(filter.properties.contains(&FilterProp::HasSupertype {
            value: Supertype::Snow
        }));
        assert!(
            parse_cost_paid_object_matches_filter_condition("the sacrificed land was snowy")
                .is_none()
        );
    }

    /// SHAPE (CR 702.41a): an unmodeled Affinity qualifier declines here instead of
    /// becoming a subtype. No printed card uses Affinity in a zone-change object
    /// predicate: Miles "Tails" Prower checks flying on the entering Vehicle, and
    /// Memnarchitect's spell grant supplies the unsupported payload.
    #[test]
    fn zone_change_keyword_predicate_reads_affinity_strictly() {
        let declined = zone_change_object_predicate_filter(ZoneChangeObjectPredicate::Keyword(
            "affinity for artifact creatures that weren't originally artifact creatures",
        ));
        assert_eq!(declined, None);
        let accepted = zone_change_object_predicate_filter(ZoneChangeObjectPredicate::Keyword(
            "affinity for artifacts",
        ));
        assert!(matches!(
            accepted,
            Some(TargetFilter::Typed(TypedFilter { ref properties, .. }))
                if matches!(properties.as_slice(), [FilterProp::WithKeyword { value: Keyword::Affinity(_) }])
        ));
    }

    /// CR 608.2c + CR 118.12a: the unless-payer seeding gate admits exactly the
    /// bare affirmative/negated outcome pair — every other reflexive-strip
    /// output (markers, guards, heads, compositions) is excluded.
    #[test]
    fn bare_reflexive_outcome_gate_admits_only_the_affirmative_negated_pair() {
        // Admitted: the bare pair.
        assert!(is_bare_reflexive_outcome_gate(
            &AbilityCondition::effect_performed()
        ));
        assert!(is_bare_reflexive_outcome_gate(&AbilityCondition::Not {
            condition: Box::new(AbilityCondition::effect_performed()),
        }));
        // Excluded: every other reflexive-strip family.
        let excluded = [
            // "When you do" creation marker, bare and guard-composed (the
            // deferred-marker shape).
            AbilityCondition::WhenYouDo,
            AbilityCondition::when_you_do_with_guard(AbilityCondition::IsYourTurn),
            // The reveal-until creation gate (its own guard family).
            super::super::reveal_this_way_gate_condition(),
            // A negated DIFFERENT signal is not the negated outcome.
            AbilityCondition::Not {
                condition: Box::new(AbilityCondition::current_scope_succeeded()),
            },
            // Zone-change "this way" heads.
            AbilityCondition::ZoneChangedThisWay {
                filter: TargetFilter::ParentTarget,
                destination: None,
                arrival_controller: None,
            },
            // `And` compositions, even ones CONTAINING the outcome signal.
            AbilityCondition::And {
                conditions: vec![
                    AbilityCondition::effect_performed(),
                    AbilityCondition::IsYourTurn,
                ],
            },
        ];
        for condition in &excluded {
            assert!(
                !is_bare_reflexive_outcome_gate(condition),
                "excluded: {condition:?}"
            );
        }
    }

    #[test]
    fn player_counter_absence_requires_a_proven_event_antecedent() {
        let printed = "that player gets two rad counters if they don't have any rad counters";
        let mut event = ParseContext {
            in_trigger: true,
            relative_player_scope: Some(ControllerRef::TriggeringPlayer),
            ..Default::default()
        };
        let (guard, instruction) = strip_suffix_conditional(printed, &mut event);
        assert!(guard.is_some());
        assert_eq!(instruction, "that player gets two rad counters");

        for mut ctx in [
            ParseContext::default(),
            ParseContext {
                in_trigger: true,
                relative_player_scope: Some(ControllerRef::TargetPlayer),
                ..Default::default()
            },
        ] {
            assert_eq!(
                strip_suffix_conditional(printed, &mut ctx),
                (None, printed.to_owned())
            );
        }
        assert_eq!(
            strip_routed_suffix_conditional(
                printed,
                &mut event,
                GatedInstructionPosition::AfterInstruction,
                &[],
            ),
            (None, printed.to_owned())
        );
    }

    #[test]
    fn player_counter_absence_parses_the_kind_not_a_fixed_rad_keyword() {
        assert_eq!(
            all_consuming(nom_condition::parse_anaphoric_player_counter_absence)
                .parse("that player doesn’t have any poison counters"),
            Ok(("", ("that player", PlayerCounterKind::Poison)))
        );
    }

    /// CR 608.2h: the static→ability bridge maps `QuantityQuality` 1:1 and never
    /// returns `None` for it — a dropped `None` would lower the effect to
    /// unconditional. Negation and conjunction ride the generic arms.
    #[test]
    fn quantity_quality_bridges_to_ability_condition_and_back() {
        use crate::types::ability::NumberQuality;
        let quantity = QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter::land().controller(ControllerRef::You)),
            },
        };
        let affirmative = StaticCondition::QuantityQuality {
            quantity: quantity.clone(),
            quality: NumberQuality::Prime,
        };
        let ability_affirmative = AbilityCondition::QuantityQuality {
            quantity: quantity.clone(),
            quality: NumberQuality::Prime,
        };
        assert_eq!(
            static_condition_to_ability_condition(&affirmative, &mut ParseContext::default()),
            Some(ability_affirmative.clone())
        );

        let negated = StaticCondition::Not {
            condition: Box::new(affirmative.clone()),
        };
        let ability_negated = AbilityCondition::Not {
            condition: Box::new(ability_affirmative.clone()),
        };
        assert_eq!(
            static_condition_to_ability_condition(&negated, &mut ParseContext::default()),
            Some(ability_negated.clone()),
            "Not(QuantityQuality) bridges structurally, never to None"
        );

        let conjunction = StaticCondition::And {
            conditions: vec![affirmative.clone(), StaticCondition::DuringYourTurn],
        };
        assert_eq!(
            static_condition_to_ability_condition(&conjunction, &mut ParseContext::default()),
            Some(AbilityCondition::And {
                conditions: vec![ability_affirmative.clone(), AbilityCondition::IsYourTurn],
            })
        );

        // Reverse bridge round-trips both forms back to the static input.
        assert_eq!(
            ability_condition_to_static_condition(&ability_affirmative),
            Some(affirmative)
        );
        assert_eq!(
            ability_condition_to_static_condition(&ability_negated),
            Some(negated)
        );
    }

    /// SHAPE: both adapters preserve the complete owner-relative negative predicate.
    /// CR 109.5 + CR 400.3: an owner's private zone must belong to the live controller.
    #[test]
    fn twinned_vision_negated_origin_adapter_shapes_and_boundaries() {
        let expected = |zone, owner| {
            let cast = AbilityCondition::WasCast { zone: Some(zone) };
            AbilityCondition::Not {
                condition: Box::new(if owner {
                    AbilityCondition::And {
                        conditions: vec![
                            cast,
                            AbilityCondition::SourceMatchesFilter {
                                filter: TargetFilter::Typed(TypedFilter::default().properties(
                                    vec![FilterProp::Owned {
                                        controller: ControllerRef::You,
                                    }],
                                )),
                            },
                        ],
                    }
                } else {
                    cast
                }),
            }
        };
        // Synthetic grammar fixtures vary the existing zone and owner-scope axes.
        for (input, zone, owner) in [
            ("this spell wasn't cast from your hand", Zone::Hand, true),
            ("this spell wasn’t cast from your hand", Zone::Hand, true),
            (
                "this spell wasn't cast from your graveyard",
                Zone::Graveyard,
                true,
            ),
            (
                "this spell wasn't cast from your library",
                Zone::Library,
                true,
            ),
            (
                "this spell wasn't cast from a graveyard",
                Zone::Graveyard,
                false,
            ),
            ("this spell wasn't cast from exile", Zone::Exile, false),
        ] {
            assert_eq!(
                try_nom_condition_as_ability_condition(input, &mut ParseContext::default()),
                Some(expected(zone, owner)),
                "full-condition adapter: {input}"
            );
            assert_eq!(
                strip_cast_from_zone_conditional(&format!("if {input}, Draw a card.")),
                (Some(expected(zone, owner)), "Draw a card.".to_string()),
                "leading-condition adapter: {input}"
            );
        }
        assert_eq!(
            try_nom_condition_as_ability_condition(
                "This spell wasn't cast from your hand.  ",
                &mut ParseContext::default(),
            ),
            Some(expected(Zone::Hand, true))
        );
        assert_eq!(
            strip_cast_from_zone_conditional(
                "Then if this spell wasn't cast from your hand, Draw a card."
            ),
            (Some(expected(Zone::Hand, true)), "Draw a card.".to_string())
        );
        assert_eq!(
            strip_cast_from_zone_conditional("if this spell wasn't cast from your hand"),
            (Some(expected(Zone::Hand, true)), String::new())
        );
        for malformed in [
            "this spell wasn't cast from your handful",
            "this spell wasn't cast from your hand and the moon is blue",
            "this spell wasn't cast from your exile",
        ] {
            assert_eq!(
                try_nom_condition_as_ability_condition(malformed, &mut ParseContext::default()),
                None,
                "full-condition adapter must reject the whole condition: {malformed}"
            );
            let leading = format!("Then if {malformed}, Draw a card.");
            assert_eq!(
                strip_cast_from_zone_conditional(&leading),
                (None, leading.clone()),
                "leading adapter must preserve rejected input"
            );
        }
    }

    /// SHAPE: verbatim Twinned lowers its complete self-replacement; bad tails stay red.
    /// Runtime witnesses live in integration::twinned_vision_cast_origin.
    #[test]
    fn twinned_vision_full_oracle_self_replacement_shape_and_strict_failure() {
        let parsed = parse_oracle_text(
            "Draw a card. If this spell wasn't cast from your hand, draw two cards instead.\nFlashback—{1}{U/R}{U/R}, Discard a card. (You may cast this card from your graveyard for its flashback cost. Then exile it.)",
            "Twinned Vision",
            &[],
            &["Instant".to_string()],
            &[],
        );
        assert_eq!(parsed.abilities.len(), 1);
        let base = &parsed.abilities[0];
        assert!(matches!(
            *base.effect,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                ..
            }
        ));
        let replacement = base
            .sub_ability
            .as_ref()
            .expect("two-card replacement branch");
        assert!(matches!(
            *replacement.effect,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 2 },
                ..
            }
        ));
        assert_eq!(
            replacement.condition,
            Some(AbilityCondition::ConditionInstead {
                inner: Box::new(
                    try_nom_condition_as_ability_condition(
                        "this spell wasn't cast from your hand",
                        &mut ParseContext::default(),
                    )
                    .expect("typed owner-qualified gate")
                ),
            })
        );
        let _ = crate::types::ability_visit::visit_ability_def(base, &mut |effect| {
            assert!(!matches!(effect, Effect::Unimplemented { .. }));
            std::ops::ControlFlow::Continue(())
        });

        // Synthetic unsupported grammar retains the parsed base draw plus a strict gap.
        for condition in [
            "this spell wasn't cast from your handful",
            "this spell wasn't cast from your hand and the moon is blue",
            "this spell wasn't cast from your exile",
        ] {
            let parsed = parse_oracle_text(
                &format!("Draw a card. If {condition}, draw two cards instead."),
                "Unsupported grammar fixture",
                &[],
                &["Instant".to_string()],
                &[],
            );
            let base = parsed.abilities.first().expect("base spell parses");
            assert!(matches!(*base.effect, Effect::Draw { .. }));
            let mut gap = false;
            let _ = crate::types::ability_visit::visit_ability_def(base, &mut |effect| {
                gap |= matches!(effect, Effect::Unimplemented { .. });
                std::ops::ControlFlow::Continue(())
            });
            assert!(gap, "unsupported semantics must remain red: {condition}");
        }
    }

    /// CR 903.3d + CR 603.4: the `StaticCondition` -> `AbilityCondition` bridge
    /// must lower a commander-control gate, and must keep the two `ownership`
    /// arms DISTINCT — CR 903.3 + CR 109.5 "your commander" (owned and
    /// controlled) is a strictly narrower predicate than CR 903.3d "a commander"
    /// (controlled, any owner). A bridge that collapsed the arms would pass a
    /// single-arm test and fail this one.
    ///
    /// The inverse assertions pin the ROUND TRIP. The inverse is not merely the
    /// keyword-grant push-down any more: `triggers::delayed_intervening_if`
    /// composes `ability_condition_to_static_condition` with
    /// `static_condition_to_trigger_condition` to recover the CR 603.4 fire-time
    /// reading of a delayed triggered ability's intervening-`if`. A declined
    /// inverse silently disables that half of CR 603.4, so the round trip is
    /// load-bearing and asserted in both directions, per `ownership` arm.
    #[test]
    fn commander_control_bridges_round_trip_preserving_ownership() {
        for ownership in [CommanderOwnership::Own, CommanderOwnership::Any] {
            assert_eq!(
                static_condition_to_ability_condition(
                    &StaticCondition::ControlsCommander { ownership },
                    &mut ParseContext::default(),
                ),
                Some(AbilityCondition::ControlsCommander { ownership }),
                "CR 903.3d: the {ownership:?} commander gate must lower to its exact \
                 effect-resolution equivalent, preserving the ownership axis"
            );
            assert_eq!(
                ability_condition_to_static_condition(&AbilityCondition::ControlsCommander {
                    ownership
                }),
                Some(StaticCondition::ControlsCommander { ownership }),
                "CR 903.3: the {ownership:?} gate must invert back to its exact static \
                 counterpart — the CR 603.4 fire-time hoist composes this inverse with \
                 static_condition_to_trigger_condition"
            );
            assert_eq!(
                crate::parser::oracle_trigger::static_condition_to_trigger_condition(
                    &StaticCondition::ControlsCommander { ownership }
                ),
                Some(crate::types::ability::TriggerCondition::ControlsCommander { ownership }),
                "CR 603.4: the second leg of the hoist must also preserve {ownership:?}"
            );

            // CR 603.4 + CR 903.3d, NEGATED form ("if you don't control your
            // commander"). Both legs must carry the negation, or a negated gate
            // round-trips through the first leg and dies at the second — leaving
            // `delayed_intervening_if` with only the RESOLUTION-time half of
            // CR 603.4 for that card, silently.
            let negated_static = StaticCondition::Not {
                condition: Box::new(StaticCondition::ControlsCommander { ownership }),
            };
            let negated_ability = AbilityCondition::Not {
                condition: Box::new(AbilityCondition::ControlsCommander { ownership }),
            };
            assert_eq!(
                static_condition_to_ability_condition(
                    &negated_static,
                    &mut ParseContext::default()
                ),
                Some(negated_ability.clone()),
                "the negated {ownership:?} gate must lower with its negation intact"
            );
            assert_eq!(
                ability_condition_to_static_condition(&negated_ability),
                Some(negated_static.clone()),
                "the negated {ownership:?} gate must invert back to its exact static \
                 counterpart"
            );
            assert_eq!(
                crate::parser::oracle_trigger::static_condition_to_trigger_condition(
                    &negated_static
                ),
                Some(crate::types::ability::TriggerCondition::Not {
                    condition: Box::new(
                        crate::types::ability::TriggerCondition::ControlsCommander { ownership }
                    ),
                }),
                "CR 603.4: the second leg must bridge the NEGATED {ownership:?} gate too — \
                 a `None` here is the asymmetry that makes a negated commander \
                 intervening-if resolution-only"
            );
        }
    }

    /// CR 608.2c: Aven Courier's chosen-counter predicate depends on a value
    /// selected by the immediately preceding instruction. The generic suffix
    /// condition parser has no such binding and must leave the whole clause for
    /// the `PutChosenCounter` grammar to consume.
    #[test]
    fn chosen_counter_suffix_remains_effect_local() {
        let original = "Put a counter of that kind on target permanent you control if it doesn't have a counter of that kind on it";
        let (condition, remainder) =
            strip_suffix_conditional(original, &mut ParseContext::default());
        assert_eq!(condition, None);
        assert_eq!(remainder, original);
    }

    /// CR 603.4 + CR 603.7c + CR 603.7e + CR 400.7: the source-zone bridge is
    /// deliberately exact and scoped to delayed bodies. The delayed intervening-if
    /// path recovers the trigger-layer zone condition while ordinary effect
    /// lowering remains an explicit gap. Recursive negation remains intact.
    #[test]
    fn source_in_zone_bridge_inverse_and_delayed_trigger_shape() {
        for zone in [
            Zone::Battlefield,
            Zone::Graveyard,
            Zone::Exile,
            Zone::Hand,
            Zone::Library,
            Zone::Command,
        ] {
            let static_condition = StaticCondition::SourceInZone { zone };
            let expected_filter = TargetFilter::Typed(TypedFilter {
                properties: vec![FilterProp::InZone { zone }],
                ..Default::default()
            });
            let ability_condition = AbilityCondition::SourceMatchesFilter {
                filter: expected_filter.clone(),
            };
            assert_eq!(
                static_condition_to_ability_condition(
                    &static_condition,
                    &mut ParseContext::default()
                ),
                None,
                "ordinary source-zone guards remain explicit gaps for {zone:?}"
            );
            let mut delayed_ctx = ParseContext {
                trigger_condition_scope: TriggerConditionScope::Delayed,
                ..Default::default()
            };
            assert_eq!(
                static_condition_to_delayed_ability_condition(&static_condition, &mut delayed_ctx),
                Some(ability_condition.clone()),
                "delayed source-zone bridge for {zone:?}"
            );
            assert_eq!(
                ability_condition_to_static_condition(&ability_condition),
                Some(static_condition.clone()),
                "exact source-zone inverse for {zone:?}"
            );
            assert_eq!(
                crate::parser::oracle_trigger::static_condition_to_trigger_condition(
                    &static_condition
                ),
                Some(crate::types::ability::TriggerCondition::SourceInZone { zone }),
                "delayed_intervening_if must recover TriggerCondition::SourceInZone for {zone:?}"
            );

            let negated_static = StaticCondition::Not {
                condition: Box::new(static_condition.clone()),
            };
            let negated_ability = AbilityCondition::Not {
                condition: Box::new(ability_condition.clone()),
            };
            assert_eq!(
                static_condition_to_ability_condition(
                    &negated_static,
                    &mut ParseContext::default()
                ),
                None,
                "ordinary negated source-zone guards remain explicit gaps for {zone:?}"
            );
            let mut delayed_ctx = ParseContext {
                trigger_condition_scope: TriggerConditionScope::Delayed,
                ..Default::default()
            };
            assert_eq!(
                static_condition_to_delayed_ability_condition(&negated_static, &mut delayed_ctx),
                Some(negated_ability.clone()),
                "delayed negated source-zone bridge for {zone:?}"
            );
            assert_eq!(
                ability_condition_to_static_condition(&negated_ability),
                Some(negated_static.clone()),
                "negated source-zone inverse for {zone:?}"
            );
            assert_eq!(
                crate::parser::oracle_trigger::static_condition_to_trigger_condition(
                    &negated_static
                ),
                Some(crate::types::ability::TriggerCondition::Not {
                    condition: Box::new(crate::types::ability::TriggerCondition::SourceInZone {
                        zone,
                    }),
                }),
                "negated delayed intervening-if trigger for {zone:?}"
            );
        }

        let broader = AbilityCondition::SourceMatchesFilter {
            filter: TargetFilter::Typed(TypedFilter {
                properties: vec![
                    FilterProp::InZone {
                        zone: Zone::Battlefield,
                    },
                    FilterProp::Token,
                ],
                ..Default::default()
            }),
        };
        assert_eq!(
            ability_condition_to_static_condition(&broader),
            None,
            "an extra property must not generalize through SourceInZone"
        );
    }

    /// CR 603.7c + CR 603.7e + CR 400.7: delayed source-zone lowering is
    /// fail-closed when a recursive boolean also contains a static-only
    /// predicate with no effect-resolution equivalent.
    #[test]
    fn delayed_source_zone_mixed_condition_fails_closed() {
        let source_in_zone = StaticCondition::SourceInZone {
            zone: Zone::Battlefield,
        };
        let static_only = StaticCondition::SourceEnteredThisTurn;
        let mut delayed_ctx = ParseContext {
            trigger_condition_scope: TriggerConditionScope::Delayed,
            ..Default::default()
        };

        let source_filter = AbilityCondition::SourceMatchesFilter {
            filter: TargetFilter::Typed(TypedFilter {
                properties: vec![FilterProp::InZone {
                    zone: Zone::Battlefield,
                }],
                ..Default::default()
            }),
        };
        let nested_source_zone = StaticCondition::Or {
            conditions: vec![
                source_in_zone.clone(),
                StaticCondition::Not {
                    condition: Box::new(source_in_zone.clone()),
                },
            ],
        };
        assert_eq!(
            static_condition_to_delayed_ability_condition(&nested_source_zone, &mut delayed_ctx),
            Some(AbilityCondition::Or {
                conditions: vec![
                    source_filter.clone(),
                    AbilityCondition::Not {
                        condition: Box::new(source_filter.clone()),
                    },
                ],
            }),
            "delayed source-zone boolean trees should recurse through Not/Or"
        );

        for condition in [
            StaticCondition::And {
                conditions: vec![source_in_zone.clone(), static_only.clone()],
            },
            StaticCondition::Or {
                conditions: vec![source_in_zone.clone(), static_only.clone()],
            },
            StaticCondition::Not {
                condition: Box::new(StaticCondition::And {
                    conditions: vec![source_in_zone.clone(), static_only.clone()],
                }),
            },
        ] {
            assert_eq!(
                static_condition_to_delayed_ability_condition(&condition, &mut delayed_ctx),
                None,
                "mixed delayed source-zone conditions must not partially lower: {condition:?}"
            );
        }
    }

    #[test]
    fn strip_milled_shared_quality_conditional_maps_grindstone_gate() {
        let (cond, rest) = strip_milled_shared_quality_conditional(
            "if two cards that share a color were milled this way, repeat this process",
        );
        assert_eq!(rest, "repeat this process");
        assert!(
            matches!(
                cond,
                Some(AbilityCondition::QuantityCheck {
                    lhs: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCountBySharedQuality {
                            filter: TargetFilter::LastZoneChanged,
                            quality: SharedQuality::Color,
                            aggregate: AggregateFunction::Max,
                            ..
                        },
                        ..
                    },
                    comparator: Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: 2 },
                    ..
                })
            ),
            "got {cond:?}"
        );
    }

    /// CR 400.7 + CR 608.2c: S07 Batch 1 — the leading-"if" active-voice
    /// this-way gates must resolve to their typed conditions (previously they
    /// reached only the "when"-guarded combinators and dropped to `None`).
    /// Building-block coverage for the hoisted + new combinators; the runtime
    /// gating is in `crates/engine/tests/s07_this_way_conditions.rs`.
    #[test]
    fn s07_if_put_onto_battlefield_this_way_hoisted() {
        // Oviya / Spelunking: "if you put a[n] <type> onto the battlefield this way".
        let (cond, body) = strip_if_you_do_conditional(
            "if you put an artifact onto the battlefield this way, you gain 4 life",
        );
        assert_eq!(body, "you gain 4 life");
        let Some(AbilityCondition::ZoneChangedThisWay {
            filter: TargetFilter::Typed(TypedFilter { type_filters, .. }),
            destination: Some(Zone::Battlefield),
            arrival_controller: None,
        }) = cond
        else {
            panic!("expected ZoneChangedThisWay Artifact, got {cond:?}");
        };
        assert!(type_filters
            .iter()
            .any(|f| matches!(f, TypeFilter::Artifact)));
    }

    #[test]
    fn s07_if_put_into_hand_this_way() {
        // Town Greeter: "if you put a <subtype> card into your hand this way".
        let (cond, body) = strip_if_you_do_conditional(
            "if you put a town card into your hand this way, you gain 2 life",
        );
        assert_eq!(body, "you gain 2 life");
        let Some(AbilityCondition::ZoneChangedThisWay {
            filter: TargetFilter::Typed(TypedFilter { type_filters, .. }),
            destination: Some(Zone::Hand),
            arrival_controller: None,
        }) = cond
        else {
            panic!("expected ZoneChangedThisWay Town, got {cond:?}");
        };
        assert!(type_filters
            .iter()
            .any(|f| matches!(f, TypeFilter::Subtype(s) if s.eq_ignore_ascii_case("Town"))));
    }

    #[test]
    fn s07_if_put_counters_on_type_this_way() {
        // Call the Spirit Dragons: "if you put +1/+1 counters on five Dragons this way".
        let (cond, body) = strip_if_you_do_conditional(
            "if you put +1/+1 counters on five Dragons this way, you win the game",
        );
        assert_eq!(body, "you win the game");
        assert!(
            matches!(
                cond,
                Some(AbilityCondition::QuantityCheck {
                    comparator: Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: 5 },
                    ..
                })
            ),
            "got {cond:?}"
        );
    }

    #[test]
    fn s07_if_put_no_cards_into_hand_this_way_is_count_zero() {
        // Nashi: "if you put no cards into your hand this way" → TrackedSetSize == 0.
        let (cond, body) = strip_if_you_do_conditional(
            "if you put no cards into your hand this way, put a +1/+1 counter on nashi",
        );
        assert_eq!(body, "put a +1/+1 counter on nashi");
        assert!(
            matches!(
                cond,
                Some(AbilityCondition::QuantityCheck {
                    lhs: QuantityExpr::Ref {
                        qty: QuantityRef::TrackedSetSize
                    },
                    comparator: Comparator::EQ,
                    rhs: QuantityExpr::Fixed { value: 0 },
                })
            ),
            "got {cond:?}"
        );
    }

    #[test]
    fn s07_if_another_was_returned_this_way_excludes_source() {
        // Arid Archway: "if another <subtype> was returned this way".
        let (cond, body) =
            strip_if_you_do_conditional("if another desert was returned this way, surveil 1");
        assert_eq!(body, "surveil 1");
        let Some(AbilityCondition::ZoneChangedThisWay {
            filter: TargetFilter::Typed(TypedFilter { properties, .. }),
            destination: None,
            arrival_controller: None,
        }) = cond
        else {
            panic!("expected ZoneChangedThisWay, got {cond:?}");
        };
        assert!(
            properties.contains(&FilterProp::Another),
            "'another' must add FilterProp::Another (exclude source), got {properties:?}"
        );
    }

    #[test]
    fn s07_if_disjunctive_subject_destroyed_this_way() {
        // Break the Spell: "if a permanent you controlled or a token was destroyed
        // this way" → ZoneChangedThisWay { Or([Permanent+You, Token]) }.
        let (cond, _) = strip_if_you_do_conditional(
            "if a permanent you controlled or a token was destroyed this way, draw a card",
        );
        let Some(AbilityCondition::ZoneChangedThisWay {
            filter: TargetFilter::Or { filters },
            destination: None,
            arrival_controller: None,
        }) = cond
        else {
            panic!("expected ZoneChangedThisWay Or, got {cond:?}");
        };
        assert_eq!(filters.len(), 2, "two disjuncts");
    }

    #[test]
    fn s07_if_control_or_returned_this_way_is_condition_or() {
        // Cache Grab: mixed disjunction of a control-presence gate and a
        // bounce-this-way gate → AbilityCondition::Or.
        let (cond, body) = strip_if_you_do_conditional(
            "if you control a squirrel or returned a squirrel card to your hand this way, create a food token",
        );
        assert_eq!(body, "create a food token");
        let Some(AbilityCondition::Or { conditions }) = cond else {
            panic!("expected AbilityCondition::Or, got {cond:?}");
        };
        assert!(matches!(
            conditions.as_slice(),
            [
                AbilityCondition::ControllerControlsMatching { .. },
                AbilityCondition::ZoneChangedThisWay { .. }
            ]
        ));
    }

    #[test]
    fn s07_if_draw_this_way_is_previous_effect_amount() {
        // Transcendent Archaic: "if you draw one or more cards this way".
        let (cond, body) = strip_if_you_do_conditional(
            "if you draw one or more cards this way, discard two cards",
        );
        assert_eq!(body, "discard two cards");
        assert!(
            matches!(
                cond,
                Some(AbilityCondition::QuantityCheck {
                    lhs: QuantityExpr::Ref {
                        qty: QuantityRef::PreviousEffectAmount { .. }
                    },
                    comparator: Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: 1 },
                })
            ),
            "got {cond:?}"
        );
    }

    /// CR 102.2 / CR 102.3 + CR 603.2b + CR 608.2c: a leading
    /// relationship-qualified phase-player condition is preserved with its
    /// body and lowers to both existing condition legs. This exercises the
    /// production leading-condition splitter, not just the leaf bridge.
    #[test]
    fn scoped_phase_player_opponent_and_hand_gate_preserves_leading_body() {
        let mut ctx = ParseContext {
            relative_player_scope: Some(ControllerRef::ScopedPlayer),
            ..Default::default()
        };
        let (condition, body) = strip_leading_general_conditional(
            "If the player is your opponent and has four or more cards in hand, this enchantment deals 2 damage to that player",
            &mut ctx,
        );

        assert_eq!(
            body, "this enchantment deals 2 damage to that player",
            "the leading gate must be peeled without changing the body"
        );
        assert_eq!(
            condition,
            Some(AbilityCondition::And {
                conditions: vec![
                    AbilityCondition::ScopedPlayerMatches {
                        filter: PlayerFilter::Opponent,
                    },
                    AbilityCondition::QuantityCheck {
                        lhs: QuantityExpr::Ref {
                            qty: QuantityRef::HandSize {
                                player: PlayerScope::ScopedPlayer,
                            },
                        },
                        comparator: Comparator::GE,
                        rhs: QuantityExpr::Fixed { value: 4 },
                    },
                ],
            })
        );
    }

    /// The relationship grammar itself succeeds for every row (the reach
    /// guard), but the effect bridge must decline unless the surrounding
    /// context is exactly `ScopedPlayer`. This prevents an early grammar
    /// failure from making any negative assertion vacuous.
    #[test]
    fn scoped_phase_player_opponent_bridge_declines_other_relative_scopes() {
        let input = "the player is your opponent and has four or more cards in hand";
        let assert_declines = |scope: Option<ControllerRef>| {
            assert!(
                all_consuming(parse_scoped_player_opponent_and_has_condition)
                    .parse(input)
                    .is_ok(),
                "reach guard: the direct relationship grammar must succeed"
            );
            let mut ctx = ParseContext {
                relative_player_scope: scope.clone(),
                ..Default::default()
            };
            assert_eq!(
                try_nom_condition_as_ability_condition(input, &mut ctx),
                None,
                "non-scoped relative player must be declined: {scope:?}"
            );
        };

        for scope in [
            Some(ControllerRef::TriggeringPlayer),
            Some(ControllerRef::TargetPlayer),
            Some(ControllerRef::ParentTargetController),
            Some(ControllerRef::DefendingPlayer {
                reading: AttackRelationReading::Current,
            }),
            Some(ControllerRef::SourceChosenPlayer),
            None,
        ] {
            assert_declines(scope);
        }
    }

    #[test]
    fn strip_target_keyword_instead_parses_toxic_as_typed_keyword() {
        // "if that creature has toxic, ..." must lower to a real Toxic keyword,
        // not Unknown("toxic"); runtime has_keyword matches by discriminant, so an
        // Unknown variant would make the rider silently dead (Hexgold Slash,
        // Compleat Devotion, Porcelain Zealot). Building-block test, not card-name
        // hardcoded.
        let strip = strip_target_keyword_instead("If that creature has toxic, draw a card.");
        let KeywordConditionStrip::Parsed { condition, body } = strip else {
            panic!("toxic gate must parse, got {strip:?}");
        };
        assert!(matches!(
            *condition,
            AbilityCondition::TargetHasKeywordInstead {
                keyword: Keyword::Toxic(_)
            }
        ));
        assert_eq!(body, "draw a card.");
    }

    /// CR 608.2c: a non-keyword "has" predicate (a counter or P/T threshold)
    /// must not ship as an inert `TargetHasKeywordInstead{Unknown}` gate; the
    /// stripper reports it so the chunk loop can fail the clause closed.
    /// (In the chunk loop the dispatcher now claims P/T thresholds upstream via
    /// `parse_target_pt_threshold_condition`; this stripper's direct contract is unchanged.)
    #[test]
    fn strip_target_keyword_instead_refuses_unknown_keyword_gates() {
        for text in [
            "If that creature has a +1/+1 counter on it, ~ deals 5 damage to it instead.",
            "If that creature has power 4 or greater, it gains first strike until end of turn.",
        ] {
            let strip = strip_target_keyword_instead(text);
            assert!(
                matches!(strip, KeywordConditionStrip::UnknownKeyword),
                "{text}: got {strip:?}"
            );
        }

        // A real keyword with the lack conjunct still parses into both gates.
        let text = "If that creature has haste and ~ doesn't, put a haste counter on ~.";
        let strip = strip_target_keyword_instead(text);
        let KeywordConditionStrip::Parsed { condition, body } = strip else {
            panic!("{text}: haste gate must parse, got {strip:?}");
        };
        assert_eq!(
            *condition,
            AbilityCondition::And {
                conditions: vec![
                    AbilityCondition::TargetHasKeywordInstead {
                        keyword: Keyword::Haste,
                    },
                    AbilityCondition::SourceLacksKeyword {
                        keyword: Keyword::Haste,
                    },
                ],
            }
        );
        assert_eq!(body, "put a haste counter on ~.");
    }

    /// CR 505.1 + CR 102.1: resolution-time "it is[n't] your [phase]" gate routes
    /// through the production dispatcher `try_nom_condition_as_ability_condition`
    /// (the function the new arm lives in). "your [phase]" decomposes into
    /// `And([CurrentPhaseIs{phases}, IsYourTurn])`; "isn't" wraps in `Not`. Reverting
    /// the parser arm makes every assertion here flip to `None`.
    #[test]
    fn current_phase_condition_dispatches_through_production_entry() {
        let parse =
            |t: &str| try_nom_condition_as_ability_condition(t, &mut ParseContext::default());

        let your_phase = |phases: Vec<Phase>| AbilityCondition::And {
            conditions: vec![
                AbilityCondition::CurrentPhaseIs { phases },
                AbilityCondition::IsYourTurn,
            ],
        };
        let main = || your_phase(vec![Phase::PreCombatMain, Phase::PostCombatMain]);

        // Negated polarity — Dose of Dawnglow's exact gate. Revert-failing assertion.
        assert_eq!(
            parse("it isn't your main phase"),
            Some(AbilityCondition::Not {
                condition: Box::new(main()),
            }),
        );
        // Positive polarity + contraction variant both reach the same shape.
        assert_eq!(parse("it's your main phase"), Some(main()));
        assert_eq!(parse("it is your main phase"), Some(main()));

        // Class generality: the shared `parse_phase_name_set` covers every named
        // phase/step, not just the main phase.
        assert_eq!(
            parse("it isn't your upkeep"),
            Some(AbilityCondition::Not {
                condition: Box::new(your_phase(vec![Phase::Upkeep])),
            }),
        );
        assert_eq!(
            parse("it's your end step"),
            Some(your_phase(vec![Phase::End])),
        );
        // The "upkeep step" spelling (shared with the activation during-gate)
        // denotes the same step as the bare "upkeep" spelling (CR 503.1).
        assert_eq!(
            parse("it isn't your upkeep step"),
            parse("it isn't your upkeep"),
        );
        assert!(parse("it isn't your upkeep step").is_some());

        // Negative: an unrelated condition must NOT be captured by this arm.
        assert_ne!(
            parse("it is your turn"),
            Some(main()),
            "bare 'your turn' (no phase name) must not match the current-phase arm",
        );

        // CR 506.1: "combat phase" is all five combat steps.
        let combat = || {
            vec![
                Phase::BeginCombat,
                Phase::DeclareAttackers,
                Phase::DeclareBlockers,
                Phase::CombatDamage,
                Phase::EndCombat,
            ]
        };
        assert_eq!(parse("it's your combat phase"), Some(your_phase(combat())));

        // "a" / "an" names no player, so no turn conjunct is composed.
        let bare = |phases: Vec<Phase>| AbilityCondition::CurrentPhaseIs { phases };
        let mains = || bare(vec![Phase::PreCombatMain, Phase::PostCombatMain]);
        assert_eq!(parse("it's a main phase"), Some(mains()));
        assert_eq!(parse("it is a main phase"), Some(mains()));
        assert_eq!(
            parse("it isn't a main phase"),
            Some(AbilityCondition::Not {
                condition: Box::new(mains()),
            }),
        );
        assert_eq!(parse("it's a combat phase"), Some(bare(combat())));
        assert_eq!(parse("it's an end step"), Some(bare(vec![Phase::End])));

        // Neighbouring "it's a ..." wording is not a phase check.
        assert!(!matches!(
            parse("it's a creature card"),
            Some(AbilityCondition::CurrentPhaseIs { .. })
        ));
    }

    /// CR 120.10: both voices of the excess-damage condition route through the
    /// production dispatcher and bind the typed excess channel. The passive voice
    /// ("excess damage was dealt [to <subject>] this way") is the DealDamage class
    /// (Torch the Witness, Orbital Plunge); the active voice ("<subject> is dealt
    /// excess damage this way") is the Fight class (The Last Agni Kai). Reverting
    /// the passive arm flips the passive cases to `None`; reverting the
    /// `DamageChannel::Excess` binding to `Total` flips the channel and breaks
    /// runtime gating (the resolver test below proves the channel is load-bearing).
    #[test]
    fn excess_damage_condition_dispatches_to_excess_channel() {
        let parse =
            |t: &str| try_nom_condition_as_ability_condition(t, &mut ParseContext::default());
        let excess = || {
            Some(AbilityCondition::PreviousEffectAmount {
                comparator: Comparator::GT,
                rhs: QuantityExpr::Fixed { value: 0 },
                channel: DamageChannel::Excess,
            })
        };

        // Passive voice — DealDamage class. Subject optional and varied.
        assert_eq!(parse("excess damage was dealt this way"), excess());
        assert_eq!(
            parse("excess damage was dealt to that creature this way"),
            excess()
        );
        assert_eq!(
            parse("excess damage was dealt to a permanent this way"),
            excess()
        );
        // Active voice — Fight class — also binds the excess channel (decoupled).
        assert_eq!(
            parse("that creature is dealt excess damage this way"),
            excess()
        );
        assert_eq!(
            parse("the creature the opponent controls is dealt excess damage this way"),
            excess()
        );

        // Revert-discriminating negatives:
        // - turn-scoped excess is the DamageDealtThisTurn class, NOT this one.
        assert_eq!(parse("excess damage was dealt this turn"), None);
        // - a non-excess "this way" anaphor must NOT be captured by the excess arm
        //   (proves the all_consuming `excess` arms don't shadow the plain parse).
        assert_ne!(parse("a creature is dealt damage this way"), excess());
        // - the excess arm binds Excess, never the Total default.
        assert_ne!(
            parse("excess damage was dealt this way"),
            Some(AbilityCondition::PreviousEffectAmount {
                comparator: Comparator::GT,
                rhs: QuantityExpr::Fixed { value: 0 },
                channel: DamageChannel::Total,
            })
        );
    }

    /// CR 115.1 + CR 208.1: target-anaphoric P/T threshold — possessive "that
    /// creature's power is 2 or less" / "that permanent's toughness is exactly 3"
    /// and present-possession "that creature has power 4 or greater"
    /// → `TargetMatchesFilter{PtComparison{.., Current, .., Fixed}}` (Target scope,
    /// NOT `Power{CostPaidObject}`). The "exactly" leaf composes with the
    /// "or less"/"or greater" thresholds.
    #[test]
    fn target_pt_threshold_condition_binds_target_scope() {
        let pt = |c: &AbilityCondition| -> (PtStat, Comparator, i32) {
            match c {
                AbilityCondition::TargetMatchesFilter {
                    filter: TargetFilter::Typed(tf),
                    use_lki: false,
                    ..
                } => match tf.properties.as_slice() {
                    [FilterProp::PtComparison {
                        stat,
                        scope: PtValueScope::Current,
                        comparator,
                        value: QuantityExpr::Fixed { value },
                    }] => (*stat, *comparator, *value),
                    other => panic!("expected single PtComparison, got {other:?}"),
                },
                other => panic!("expected Target-scoped TargetMatchesFilter, got {other:?}"),
            }
        };
        assert_eq!(
            pt(
                &parse_target_pt_threshold_condition_text("that creature's power is 2 or less")
                    .unwrap()
            ),
            (PtStat::Power, Comparator::LE, 2)
        );
        assert_eq!(
            pt(&parse_target_pt_threshold_condition_text(
                "that permanent's toughness is exactly 3"
            )
            .unwrap()),
            (PtStat::Toughness, Comparator::EQ, 3)
        );
        // Present-tense possession "has <stat> N…" (Strider, Dormant Grove,
        // Yavimaya Bloomsage) — the same Target-scoped live PtComparison.
        for (text, expected) in [
            (
                "that creature has power 4 or greater",
                (PtStat::Power, Comparator::GE, 4),
            ),
            (
                "that permanent has toughness 6 or greater",
                (PtStat::Toughness, Comparator::GE, 6),
            ),
            (
                "that creature has power exactly 3",
                (PtStat::Power, Comparator::EQ, 3),
            ),
            (
                "that creature has toughness 2 or less",
                (PtStat::Toughness, Comparator::LE, 2),
            ),
        ] {
            let condition = parse_target_pt_threshold_condition_text(text)
                .unwrap_or_else(|| panic!("{text}: must parse"));
            assert_eq!(pt(&condition), expected, "{text}");
        }
        // The reflexive past-tense "had power" form is owned by the reflexive arm,
        // not this recognizer.
        assert!(
            parse_target_pt_threshold_condition_text("that creature had power 2 or less").is_none()
        );
        // Off-axis "has" predicates stay unclaimed: counters (fail-closed
        // target-has gate), comparatives (comparative gate), bare "it" (source
        // scope), keywords (keyword gate), and a threshold-less stat.
        for text in [
            "that creature has a +1/+1 counter on it",
            "that creature has greater power than ~",
            "it has power 4 or greater",
            "that creature has flying",
            "that creature has power 4",
        ] {
            assert!(
                parse_target_pt_threshold_condition_text(text).is_none(),
                "{text}: must not be claimed"
            );
        }
    }

    /// CR 201.5: the source equality wrapper fires ONLY on "exactly N" — the
    /// threshold forms are owned upstream by `strip_property_conditional`, so the
    /// EQ guard rejects them (returns None) to avoid re-scoping them.
    #[test]
    fn source_pt_comparison_text_is_exactly_only() {
        assert_eq!(
            parse_source_pt_comparison_condition_text("its power is exactly 20"),
            Some(AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Source,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
                comparator: Comparator::EQ,
                rhs: QuantityExpr::Fixed { value: 20 },
            })
        );
        assert!(parse_source_pt_comparison_condition_text("its power is 2 or less").is_none());
        assert!(parse_source_pt_comparison_condition_text("its power is 2 or greater").is_none());
    }

    /// CR 608.2c: a trailing "if <A> or if <B>" chain keeps EVERY disjunct — the
    /// leading target-type gate is not left behind in the effect text.
    #[test]
    fn trailing_or_if_chain_keeps_leading_disjunct() {
        for (text, expected_effect) in [
            (
                "Destroy target nonland permanent if it's a creature or if {G}{W} was spent to cast this spell.",
                "Destroy target nonland permanent",
            ),
            (
                "Exile target permanent if it's an artifact or if {R} was spent to cast this spell.",
                "Exile target permanent",
            ),
        ] {
            let mut ctx = ParseContext::default();
            let (cond, effect) = strip_suffix_conditional(text, &mut ctx);
            let Some(AbilityCondition::Or { conditions }) = cond else {
                panic!("expected Or disjunction for {text:?}, got {cond:?}");
            };
            assert_eq!(
                effect, expected_effect,
                "effect text must be stripped of the condition chain"
            );
            assert_eq!(conditions.len(), 2);
            assert!(matches!(
                &conditions[0],
                AbilityCondition::TargetMatchesFilter { .. }
            ));
            assert!(matches!(
                &conditions[1],
                AbilityCondition::ManaColorSpent { .. } | AbilityCondition::And { .. }
            ));
        }
    }

    /// CR 608.2c: the " or if " disjunction (Reptilian Recruiter) lowers to
    /// `Or[ TargetMatchesFilter{PtComparison{Power,Current,LE,2}}, QuantityCheck{
    /// ObjectCount GE 1} ]`. All-or-nothing: a partial disjunct returns None.
    #[test]
    fn or_if_disjunction_binds_reptilian_gate() {
        let mut ctx = ParseContext::default();
        let cond = try_nom_condition_as_ability_condition(
            "that creature's power is 2 or less or if you control another lizard",
            &mut ctx,
        );
        let conds = match cond {
            Some(AbilityCondition::Or { conditions }) => conditions,
            other => panic!("expected Or disjunction, got {other:?}"),
        };
        assert_eq!(conds.len(), 2);
        assert!(matches!(
            &conds[0],
            AbilityCondition::TargetMatchesFilter { use_lki: false, .. }
        ));
        assert!(matches!(
            &conds[1],
            AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount { .. }
                },
                comparator: Comparator::GE,
                ..
            }
        ));
        // Honest fallthrough: when a disjunct does not parse, no partial Or binds.
        let mut ctx2 = ParseContext::default();
        assert!(try_nom_condition_as_ability_condition(
            "the sky is blue or if you control another lizard",
            &mut ctx2,
        )
        .is_none());
    }

    /// CR 702.119a-c + CR 702.187b: "[possessive] <emerge|mayhem> cost was paid"
    /// lowers to `CastVariantPaid { variant }` across the possessive-subject
    /// variants, and the membership filter rejects the other cast-variant phrases
    /// so their established Route-2 (`CastVariantPaidInstead`) handling is
    /// untouched.
    #[test]
    fn parse_cast_variant_cost_paid_condition_recognizes_emerge_and_mayhem() {
        for (subject, expected) in [
            ("emerge cost was paid", CastVariantPaid::Emerge),
            (
                "this creature's emerge cost was paid",
                CastVariantPaid::Emerge,
            ),
            ("its emerge cost was paid", CastVariantPaid::Emerge),
            ("this spell's emerge cost was paid", CastVariantPaid::Emerge),
            (
                "this creature's emerge cost was paid this turn",
                CastVariantPaid::Emerge,
            ),
            // Mayhem joins the generic-instead route (Sandman's Quicksand).
            ("mayhem cost was paid", CastVariantPaid::Mayhem),
            ("this spell's mayhem cost was paid", CastVariantPaid::Mayhem),
            ("its mayhem cost was paid", CastVariantPaid::Mayhem),
            (
                "this spell's mayhem cost was paid this turn",
                CastVariantPaid::Mayhem,
            ),
        ] {
            assert_eq!(
                parse_cast_variant_cost_paid_condition(subject),
                Some(AbilityCondition::CastVariantPaid {
                    variant: expected,
                    subject: ObjectScope::Source,
                }),
                "{subject:?} must lower to CastVariantPaid {{ {expected:?} }}"
            );
        }
        // Membership filter: the other cast-variant phrases keep their Route-2
        // (`strip_additional_cost_conditional` → `CastVariantPaidInstead`) path,
        // and "reduced" (not "paid") stays a clean gap.
        for other in [
            "this creature's spectacle cost was paid",
            "its surge cost was paid",
            "prowl cost was paid",
            "this creature's emerge cost was reduced",
        ] {
            assert_eq!(
                parse_cast_variant_cost_paid_condition(other),
                None,
                "{other:?} must not be claimed by the emerge/mayhem instead recognizer"
            );
        }
    }

    /// CR 115.1 + CR 608.2c + CR 702.185a: Full Bore's target-scoped "that
    /// creature was cast for its warp cost" routes through the production
    /// dispatcher `try_nom_condition_as_ability_condition` to `CastVariantPaid {
    /// variant: Warp, subject: Target }` — distinct from the source-scoped "if its
    /// warp cost was paid" form. Reverting the new parser arm flips the positive
    /// assertions to `None`. The negative arm proves the turn-wide "a spell was
    /// warped this turn" still lowers to `SpellCastWithVariantThisTurn` (NOT
    /// target-scoped), so the two phrasings stay disjoint.
    #[test]
    fn target_cast_for_warp_cost_dispatches_target_scoped() {
        let parse =
            |t: &str| try_nom_condition_as_ability_condition(t, &mut ParseContext::default());

        let target_warp = Some(AbilityCondition::CastVariantPaid {
            variant: CastVariantPaid::Warp,
            subject: ObjectScope::Target,
        });

        // Every target-anaphoric subject form reaches the same Target-scoped shape.
        assert_eq!(
            parse("that creature was cast for its warp cost"),
            target_warp
        );
        assert_eq!(parse("it was cast for its warp cost"), target_warp);
        assert_eq!(
            parse("that permanent was cast for its warp cost"),
            target_warp
        );
        // Optional " this turn" tail is consumed (CR 603.4).
        assert_eq!(
            parse("that creature was cast for its warp cost this turn"),
            target_warp
        );

        // Negative: the turn-wide flag stays `SpellCastWithVariantThisTurn`, never
        // the new Target-scoped arm.
        assert_eq!(
            parse("a spell was warped this turn"),
            Some(AbilityCondition::SpellCastWithVariantThisTurn {
                variant: crate::types::game_state_kinds::CastingVariant::Warp,
            })
        );
    }

    #[test]
    fn parse_no_mana_spent_to_cast_target_condition_reads_ability_target_mana() {
        let cond =
            parse_no_mana_spent_to_cast_target_condition_text("no mana was spent to cast it")
                .expect("should parse target no-mana-spent condition");
        assert!(matches!(
            cond,
            AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ManaSpentToCast {
                        scope: CastManaObjectScope::AbilityTarget,
                        metric: CastManaSpentMetric::Total,
                    },
                },
                comparator: Comparator::EQ,
                rhs: QuantityExpr::Fixed { value: 0 },
            }
        ));

        let (cond, text) = strip_suffix_conditional(
            "Counter target spell if no mana was spent to cast it",
            &mut ParseContext::default(),
        );
        assert_eq!(text, "Counter target spell");
        assert!(matches!(cond, Some(AbilityCondition::QuantityCheck { .. })));
    }

    /// CR 122.1f + CR 109.4 + CR 608.2c: Corrupted Resolve — "counter target
    /// spell if its controller is poisoned" lowers the trailing condition to a
    /// `QuantityCheck` over the target controller's poison counters (>= 1 ==
    /// "poisoned"), and the counter body is stripped.
    #[test]
    fn parse_controller_is_poisoned_target_condition_reads_target_controller_poison() {
        use crate::types::player::PlayerCounterKind;

        let expected = AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::TargetControllerCounter {
                    kind: PlayerCounterKind::Poison,
                },
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 1 },
        };

        assert_eq!(
            parse_target_controller_poisoned_condition_text("its controller is poisoned"),
            Some(expected.clone())
        );
        // CR 608.2c demonstrative-subject variants reach the same shape.
        assert_eq!(
            parse_target_controller_poisoned_condition_text("that spell's controller is poisoned"),
            Some(expected.clone())
        );

        // Full clause: condition peeled, the counter body remains for the
        // downstream `Effect::Counter` parse (mirrors the Nix suffix path).
        let (cond, text) = strip_suffix_conditional(
            "Counter target spell if its controller is poisoned",
            &mut ParseContext::default(),
        );
        assert_eq!(text, "Counter target spell");
        assert_eq!(cond, Some(expected));

        // Negative: an unrelated "its controller ..." predicate must not match.
        let unrelated =
            parse_target_controller_poisoned_condition_text("its controller controls a Swamp");
        assert!(unrelated.is_none());
    }

    fn target_controller_count(filter: TargetFilter) -> QuantityExpr {
        QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount {
                filter: nom_condition::inject_controller(
                    filter,
                    ControllerRef::ParentTargetController,
                ),
            },
        }
    }

    /// CR 608.2c + CR 109.4: Skulking Killer's printed single sentence —
    /// "When this creature enters, target creature an opponent controls gets
    /// -2/-2 until end of turn if that opponent controls no other creatures."
    /// The trailing clause counts the creatures the target's controller controls
    /// other than the target, and the "until end of turn" body survives the
    /// strip.
    #[test]
    fn target_controller_controls_no_other_condition_binds_target_controller() {
        let mut ctx = ParseContext {
            in_trigger: true,
            ..Default::default()
        };
        let (cond, text) = strip_suffix_conditional(
            "target creature an opponent controls gets -2/-2 until end of turn if that opponent controls no other creatures",
            &mut ctx,
        );
        assert_eq!(
            text,
            "target creature an opponent controls gets -2/-2 until end of turn"
        );
        let expected = AbilityCondition::QuantityCheck {
            lhs: target_controller_count(TargetFilter::Typed(TypedFilter::creature().properties(
                vec![FilterProp::DistinctFrom {
                    reference: Box::new(TargetFilter::ParentTarget),
                }],
            ))),
            comparator: Comparator::EQ,
            rhs: QuantityExpr::Fixed { value: 0 },
        };
        assert_eq!(cond, Some(expected));
    }

    /// CR 608.2c + CR 109.4: Unified Will — "you control more creatures than
    /// that spell's controller" compares your count to the target's controller's.
    #[test]
    fn you_control_more_than_target_controller_condition() {
        let (cond, text) = strip_suffix_conditional(
            "Counter target spell if you control more creatures than that spell's controller",
            &mut ParseContext::default(),
        );
        assert_eq!(text, "Counter target spell");
        let creatures = TargetFilter::Typed(TypedFilter::creature());
        let expected = AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount {
                    filter: inject_controller_you(creatures.clone()),
                },
            },
            comparator: Comparator::GT,
            rhs: target_controller_count(creatures),
        };
        assert_eq!(cond, Some(expected));
    }

    /// CR 109.2b + CR 115.1: "that spell's controller" accepts a typed spell
    /// slot ("Counter target creature spell" lowers to And([StackSpell, Typed])).
    /// Synthetic: Essence Scatter's printed instruction under Unified Will's
    /// printed suffix (nearest printed card: Unified Will).
    #[test]
    fn you_control_more_than_a_typed_spell_target_controller() {
        let (cond, text) = strip_suffix_conditional(
            "Counter target creature spell if you control more creatures than that spell's controller",
            &mut ParseContext::default(),
        );
        assert_eq!(text, "Counter target creature spell");
        assert!(cond.is_some(), "the typed spell slot must satisfy the noun");
    }

    /// CR 109.4 + CR 111.1: Kraul Whipcracker's "destroy target token an
    /// opponent controls" is a property-only typed filter on the battlefield.
    /// Synthetic: the printed instruction under a Skulking Killer-style suffix
    /// (nearest printed card: Skulking Killer).
    #[test]
    fn property_only_token_target_binds_a_controller() {
        let (cond, text) = strip_suffix_conditional(
            "Destroy target token an opponent controls if its controller controls no other creatures",
            &mut ParseContext::default(),
        );
        assert_eq!(text, "Destroy target token an opponent controls");
        assert!(cond.is_some(), "a battlefield token has a controller");
    }

    /// Reach guard for a noun-rejection row on "Counter target creature spell":
    /// the shared grammar recognizes `condition`, the operand announces exactly
    /// one Stack-timed role, and the same operand binds under "that spell's
    /// controller".
    fn creature_spell_noun_reach_guard(condition: &str) {
        let effect = "Counter target creature spell";
        announced_roles_reaching_count(effect, condition, 1);
        assert_full_strip_binds(
            effect,
            "you control more creatures than that spell's controller",
        );
    }

    /// CR 115.1 + CR 109.2 + CR 109.2b: the named-permanent branch proves the whole
    /// slot is a battlefield permanent; a typed creature SPELL does not.
    /// Synthetic: Disenchant's, Kraul Whipcracker's and Essence Scatter's
    /// printed instructions under Unified Will's comparison with a "that
    /// permanent's" referent (nearest printed card: Unified Will).
    #[test]
    fn named_permanent_referent_requires_a_whole_battlefield_slot() {
        let (cond, _) = strip_suffix_conditional(
            "Destroy target artifact or enchantment if you control more creatures than that permanent's controller",
            &mut ParseContext::default(),
        );
        assert!(cond.is_some(), "both branches are battlefield permanents");

        let (cond, _) = strip_suffix_conditional(
            "Destroy target token an opponent controls if you control more creatures than that permanent's controller",
            &mut ParseContext::default(),
        );
        assert!(cond.is_some(), "a battlefield token is a permanent");

        // Reach guards: the grammar recognizes the noun, the operand announces
        // one Stack-timed spell role, and the spell-noun twin binds, so only the
        // noun match can decline the row.
        creature_spell_noun_reach_guard(
            "you control more creatures than that permanent's controller",
        );
        let (cond, _) = strip_suffix_conditional(
            "Counter target creature spell if you control more creatures than that permanent's controller",
            &mut ParseContext::default(),
        );
        assert!(cond.is_none(), "a creature spell is not a permanent");
    }

    /// CR 109.2 + CR 109.2b: "that creature's controller" cannot name a creature spell
    /// on the stack; only the spell noun can. Synthetic: Essence Scatter's
    /// printed instruction under Unified Will's comparison with a "that
    /// creature's" referent (nearest printed card: Unified Will).
    #[test]
    fn creature_noun_declines_a_creature_spell_slot() {
        creature_spell_noun_reach_guard(
            "you control more creatures than that creature's controller",
        );
        let (cond, _) = strip_suffix_conditional(
            "Counter target creature spell if you control more creatures than that creature's controller",
            &mut ParseContext::default(),
        );
        assert!(cond.is_none(), "a creature spell is not a creature");
    }

    /// CR 205.2a + CR 109.4: Disenchant's "destroy target artifact or
    /// enchantment" is a typed disjunction; both branches are permanents.
    /// Synthetic: the printed instruction under a Skulking Killer-style suffix
    /// (nearest printed card: Skulking Killer).
    #[test]
    fn typed_disjunctive_permanent_target_binds_a_controller() {
        let (cond, text) = strip_suffix_conditional(
            "Destroy target artifact or enchantment if its controller controls no other creatures",
            &mut ParseContext::default(),
        );
        assert_eq!(text, "Destroy target artifact or enchantment");
        assert!(cond.is_some(), "both branches are battlefield permanents");
    }

    /// Grammar-only discriminator for the optional `other` axis. The phrase is a
    /// synthetic exception to the real-card test contract: the checked
    /// AtomicCards corpus has no printed "controls no creatures" destroy-artifact
    /// instruction of this shape, so this test isolates the combinator and makes
    /// no printed-support claim. Skulking Killer is the nearest printed analogue
    /// ("When this creature enters, target creature an opponent controls gets
    /// -2/-2 until end of turn if that opponent controls no other creatures"),
    /// which is why the shared grammar must keep `other` optional rather than
    /// requiring the exclusion.
    #[test]
    fn its_controller_controls_no_condition_omits_distinct_from() {
        let (cond, text) = strip_suffix_conditional(
            "Destroy target artifact if its controller controls no creatures",
            &mut ParseContext::default(),
        );
        assert_eq!(text, "Destroy target artifact");
        let expected = AbilityCondition::QuantityCheck {
            lhs: target_controller_count(TargetFilter::Typed(TypedFilter::creature())),
            comparator: Comparator::EQ,
            rhs: QuantityExpr::Fixed { value: 0 },
        };
        assert_eq!(cond, Some(expected));
    }

    /// CR 109.4 + CR 608.2c: a counted population that already carries a
    /// controller must decline instead of having that qualifier overwritten by
    /// the target-controller injection. Both arms are paired with their
    /// unqualified positive.
    #[test]
    fn target_controller_count_declines_controller_qualified_population() {
        for condition in [
            "its controller controls no creatures you control",
            "you control more creatures you control than its controller",
        ] {
            assert!(
                nom_condition::parse_target_controller_count_condition(condition).is_err(),
                "a controller-qualified population must decline: {condition}"
            );
        }
        for condition in [
            "its controller controls no creatures",
            "you control more creatures than its controller",
        ] {
            assert!(
                nom_condition::parse_target_controller_count_condition(condition).is_ok(),
                "reach guard: {condition}"
            );
        }
    }

    fn trigger_ctx() -> ParseContext {
        ParseContext {
            in_trigger: true,
            ..Default::default()
        }
    }

    /// Reach guard shared by every decline row: the condition is recognized by
    /// the shared grammar, and the effect passes every gate in front of the role
    /// count (it carries a printed "target ", is Stack-timed and has no
    /// ambiguous cardinality), yielding exactly `expected` announced roles. An
    /// early gate returns `None` and a parse failure announces no role, so
    /// either fails the row instead of satisfying a later `is_none()`
    /// vacuously.
    fn announced_roles_reaching_count(
        effect: &str,
        condition: &str,
        expected: usize,
    ) -> Vec<TargetFilter> {
        assert!(
            parse_target_controller_control_condition_prefix(condition).is_some(),
            "reach guard: {condition}"
        );
        let roles = stack_announced_roles(effect, &trigger_ctx())
            .unwrap_or_else(|| {
                panic!("reach guard: `{effect}` must parse to a Stack-timed declaration")
            })
            .all();
        assert_eq!(roles.len(), expected, "{effect}: announced roles {roles:?}");
        roles
    }

    /// The production suffix strip over `<effect> if <condition>`: the stripped
    /// condition, the remaining clause text, and the input text.
    fn full_strip(effect: &str, condition: &str) -> (Option<AbilityCondition>, String, String) {
        let text = format!("{effect} if {condition}");
        let (cond, body) = strip_suffix_conditional(&text, &mut trigger_ctx());
        (cond, body, text)
    }

    fn assert_full_strip_declines(effect: &str, condition: &str) {
        let (cond, body, text) = full_strip(effect, condition);
        assert_eq!(cond, None, "the full strip must decline: {text}");
        assert_eq!(body, text, "the declined text must be unchanged");
    }

    fn assert_full_strip_binds(effect: &str, condition: &str) {
        let (cond, body, text) = full_strip(effect, condition);
        assert!(cond.is_some(), "the full strip must bind: {text}");
        assert_eq!(body, effect, "the effect text must survive the strip");
    }

    /// The parsed clause and its production timing for a Resolution-time reach
    /// guard: the input parsed to a real effect (not `Unimplemented`) and the
    /// timing decision, not a parse failure, is what removes the declaration.
    fn clause_and_timing(
        effect: &str,
    ) -> (
        crate::parser::oracle_ir::ast::ParsedEffectClause,
        TargetChoiceTiming,
    ) {
        let clause = crate::parser::oracle_effect::parse_effect_clause(
            effect,
            &mut trigger_ctx().clone_throwaway(),
        );
        assert!(
            !matches!(clause.effect, Effect::Unimplemented { .. }),
            "reach guard: `{effect}` must parse"
        );
        let timing = crate::parser::oracle_effect::lower::target_choice_timing_for_parsed(
            &clause,
            effect,
            None,
            clause.multi_target.is_some(),
            super::TargetSelectionMode::Chosen,
        );
        (clause, timing)
    }

    /// CR 115.4: "any other target" admits players, so it cannot prove an
    /// object controller even when the filter is type-less (printed Screaming
    /// Nemesis, "it deals that much damage to any other target").
    ///
    /// The probe cannot be the reach path here: the printed suffix text ends in
    /// "target" with no trailing space, so the literal-"target " gate returns
    /// before the domain check. The domain check is the second line of defence
    /// and is exercised through the parsed clause instead: the effect lowers to
    /// the type-less any-other filter, the production enumerator announces it as
    /// the one role, and only `!is_any_target_filter` in
    /// `filter_guarantees_object_controller` keeps it from binding.
    #[test]
    fn any_target_slot_cannot_bind_a_controller() {
        let effect = "Deals that much damage to any other target";
        let clause = crate::parser::oracle_effect::parse_effect_clause(
            effect,
            &mut trigger_ctx().clone_throwaway(),
        );
        let filter = clause
            .effect
            .target_filter()
            .cloned()
            .expect("reach guard: the effect lowers to a typed any-other slot");
        assert!(
            crate::types::ability::is_any_target_filter(&filter),
            "reach guard: {filter:?} is the any-target domain"
        );
        assert_eq!(
            declared_roles_for_node(&clause.effect, None),
            vec![filter.clone()],
            "the enumerator announces it as the one role"
        );
        assert!(!nom_condition::filter_guarantees_object_controller(&filter));
        assert!(stack_announced_roles(effect, &trigger_ctx()).is_none());
        assert_full_strip_declines(effect, "its controller controls no creatures");
    }

    /// CR 109.4: a single announced role whose domain cannot supply an object
    /// controller declines. Each row reaches the domain check (it parses, is
    /// Stack-timed and yields exactly one role), so a parse failure cannot
    /// satisfy it.
    /// Printed Noble Vestige (a player-or-planeswalker slot), printed Deathrite
    /// Shaman (a graveyard card), printed Bump in the Night (a player).
    #[test]
    fn single_announced_role_outside_a_controller_domain_declines() {
        let condition = "its controller controls no creatures";
        for effect in [
            "Prevent the next 1 damage that would be dealt to target player or planeswalker this turn",
            "Exile target creature card from a graveyard",
            "Target opponent loses 3 life",
        ] {
            let roles = announced_roles_reaching_count(effect, condition, 1);
            assert!(
                !nom_condition::filter_guarantees_object_controller(&roles[0])
                    || crate::parser::oracle_effect::is_player_scoped_filter(&roles[0]),
                "{effect}: {:?} must not supply an object controller",
                roles[0]
            );
            assert!(probe_declared_target_slot(effect, &trigger_ctx()).is_none());
            assert!(declared_single_object_target(effect, &trigger_ctx()).is_none());
            assert_full_strip_declines(effect, condition);
        }
    }

    /// CR 608.2c + CR 115.1: Skulking Killer / Unified Will shapes that must
    /// keep binding at the full seam (the positives every decline row below is
    /// the twin of). A compound clause adds no role through its context-ref
    /// child, but it declines on its shape
    /// (`gated_clause_with_a_continuation_child_is_an_explicit_gap`).
    #[test]
    fn single_announced_object_role_still_binds() {
        let skulking = "Target creature an opponent controls gets -2/-2 until end of turn";
        announced_roles_reaching_count(skulking, "that opponent controls no other creatures", 1);
        assert_full_strip_binds(skulking, "that opponent controls no other creatures");
        let unified = "Counter target spell";
        announced_roles_reaching_count(
            unified,
            "you control more creatures than that spell's controller",
            1,
        );
        assert_full_strip_binds(
            unified,
            "you control more creatures than that spell's controller",
        );
        // A child that only references the parent target adds no role
        // (synthetic; nearest printed analogue: Skulking Killer's pump body).
        let compound =
            "Target creature gets -2/-2 until end of turn and gains haste until end of turn";
        let (clause, _) = clause_and_timing(compound);
        assert!(clause.sub_ability.is_some(), "reach guard: compound child");
        announced_roles_reaching_count(compound, "its controller controls no creatures", 1);
    }

    /// CR 115.1 + CR 601.2c: every role the production enumerator records for a
    /// shape reachable from clause text declines at the production suffix strip.
    /// `roles` is the number of announced roles the row must reach (proving the
    /// enumerator branch fired, so a role added or dropped there fails here).
    /// Printed text unless marked synthetic; the damage compositions name their
    /// nearest printed analogue. Branches with no clause-text producer found
    /// (damage-replacement roles, mana multi-role, combat-relation slot,
    /// per-opponent fanout, which the probe never passes `fanout_player` for)
    /// are not in this table.
    #[test]
    fn every_reachable_enumerator_branch_declines_at_the_full_strip() {
        let object = "its controller controls no creatures";

        let rows: &[(&str, &str, &str, usize)] = &[
            // paired subjects: printed Trade the Helm
            (
                "paired subjects",
                "Exchange control of target artifact or creature you control and target artifact or creature an opponent controls",
                object,
                2,
            ),
            // Fight: printed Dromoka's Command mode
            (
                "fight",
                "Target creature you control fights target creature you don't control",
                object,
                2,
            ),
            // MoveCounters: printed Fate Transfer
            (
                "move counters",
                "Move all counters from target creature onto another target creature",
                object,
                2,
            ),
            // Attach: printed Brass Squire
            (
                "attach",
                "Attach target Equipment you control to target creature you control",
                object,
                2,
            ),
            // copy recipient + donor: printed True Polymorph. "that permanent's
            // controller" matches BOTH slots' kind, so only the two-role count
            // (the recipient branch) declines it; the noun cannot.
            (
                "copy recipient",
                "Target artifact or creature becomes a copy of another target artifact or creature",
                "you control more creatures than that permanent's controller",
                2,
            ),
            // quantity slot: synthetic damage composition; the printed operand
            // analogue is Recurring Insight ("Draw cards equal to the number of
            // cards in target opponent's hand").
            (
                "quantity slot",
                "Deals damage to target creature equal to the number of cards in target opponent's hand",
                object,
                2,
            ),
            // head unless-payer: synthetic; the printed payer shape is Athreos,
            // God of Passage ("unless target opponent pays 3 life").
            (
                "declared unless-payer",
                "Destroy target creature unless target opponent pays 3 life",
                object,
                2,
            ),
            // child-only companion player: synthetic; nearest printed analogue
            // Seismic Wave (any-target head replaced by a creature).
            (
                "child companion player",
                "Deals 2 damage to target creature and 1 damage to each nonartifact creature target opponent controls",
                object,
                2,
            ),
            // targeted child: printed Master's Rebuke
            (
                "targeted child",
                "Target creature you control deals damage equal to its power to target creature or planeswalker you don't control",
                object,
                2,
            ),
            // companion player alone: printed Ashiok, Sculptor of Fears
            (
                "companion player",
                "Gain control of all creatures target opponent controls",
                object,
                1,
            ),
        ];
        for (branch, effect, condition, roles) in rows {
            announced_roles_reaching_count(effect, condition, *roles);
            assert!(
                probe_declared_target_slot(effect, &trigger_ctx()).is_none(),
                "{branch}: the probe must decline"
            );
            assert_full_strip_declines(effect, condition);
        }
        // Reach guards the table cannot express: the copy row's slots are both
        // permanent-kind, so the noun is not what declines it.
        let copy_roles = announced_roles_reaching_count(rows[4].1, rows[4].2, 2);
        assert!(copy_roles.iter().all(|role| {
            nom_condition::referent_noun_matches_slot(
                nom_condition::ObjectReferentNoun::Permanent,
                role,
            )
        }));
    }

    /// CR 601.2c + CR 609.7: Dromoka's Command. The printed mode
    /// announces ONE role, the damage source (the spell), through the
    /// enumerator's source-slot branch, and that branch returns before the
    /// companion and quantity branches the engine builder falls through to. The
    /// enumerator's set is therefore not proven complete for the node, and the
    /// probe declines it for that reason; the role count alone (one) would bind.
    #[test]
    fn source_scoped_damage_prevention_declines_because_the_enumerator_returns_early() {
        let effect = "Prevent all damage target instant or sorcery spell would deal this turn";
        let condition = "you control more creatures than that spell's controller";
        let clause = crate::parser::oracle_effect::parse_effect_clause(
            effect,
            &mut trigger_ctx().clone_throwaway(),
        );
        assert!(
            crate::types::ability::damage_replacement_source_slot_filter(&clause.effect).is_some(),
            "reach guard: the source-slot branch fires"
        );
        let roles = declared_roles_for_node(&clause.effect, None);
        assert_eq!(roles.len(), 1, "the enumerator records one role");
        assert!(nom_condition::filter_guarantees_object_controller(
            &roles[0]
        ));
        assert!(announced_object_roles(&clause).is_none());
        assert_full_strip_declines(effect, condition);
    }

    /// CR 115.1a + CR 601.2c: `EachDealsDamageEqualToPower` is enumerated as its
    /// recipient only, while production announces the sources first. It is safe
    /// only because every construction site stamps `multi_target`, which the
    /// probe declines. Printed Graceful Takedown and a synthetic
    /// up-to-two row (nearest printed card: Allies at Last, whose recipient is
    /// "target creature an opponent controls") pin both halves: the enumerator
    /// yields ONE role, and the clause carries `multi_target`. The suffix is
    /// synthetic (nearest printed card: Skulking Killer).
    #[test]
    fn each_deals_damage_declines_through_multi_target() {
        let object = "its controller controls no creatures";
        for effect in [
            "Any number of target enchanted creatures you control and up to one other target creature you control each deal damage equal to their power to target creature you don't control",
            "Up to two target creatures you control each deal damage equal to their power to another target creature",
        ] {
            let (clause, timing) = clause_and_timing(effect);
            assert!(
                matches!(clause.effect, Effect::EachDealsDamageEqualToPower { .. }),
                "reach guard: {effect}"
            );
            assert_eq!(timing, TargetChoiceTiming::Stack);
            assert_eq!(
                declared_roles_for_node(&clause.effect, None).len(),
                1,
                "the enumerator records the recipient only"
            );
            assert!(clause.multi_target.is_some(), "the construction site sets it");
            assert!(announced_object_roles(&clause).is_none());
            assert_full_strip_declines(effect, object);
        }
    }

    /// CR 115.6 + CR 601.2c: an optional-count quantifier declines whether or
    /// not the clause fixup stamped `multi_target` for the effect kind. Counter
    /// is one of the eight kinds it does not stamp, so the stamped field is blind
    /// to it; the printed-text rule is not. Nearest printed analogue: Repulsive
    /// Mutation's "counter up to one target spell".
    #[test]
    fn optional_count_declines_for_an_effect_kind_the_fixup_does_not_stamp() {
        let effect = "Counter up to one target spell";
        let condition = "you control more creatures than that spell's controller";
        let (clause, timing) = clause_and_timing(effect);
        assert!(matches!(clause.effect, Effect::Counter { .. }));
        assert!(clause.multi_target.is_none(), "reach guard: unstamped");
        assert_eq!(timing, TargetChoiceTiming::Stack);
        assert_eq!(declared_roles_for_node(&clause.effect, None).len(), 1);
        assert!(crate::parser::oracle_effect::lower::text_declares_optional_target_count(effect));
        assert_full_strip_declines(effect, condition);
        assert_full_strip_binds("Counter target spell", condition);
    }

    /// CR 608.2c: a head that production gives a clause scope after the suffix
    /// strip (optional prefix, "for each" repeat, repeat count) declines; each
    /// row would otherwise read as one Stack-timed object role. Synthetic rows;
    /// each is a printed scope prefix or suffix on a printed instruction, under
    /// a Skulking Killer-style suffix (nearest printed card: Skulking Killer).
    #[test]
    fn head_clause_scope_declines() {
        let object = "its controller controls no creatures";
        for effect in [
            "You may destroy target creature",
            "For each opponent, destroy target creature",
            "Target creature gets -2/-2 until end of turn twice",
        ] {
            let (clause, timing) = clause_and_timing(effect);
            assert_eq!(timing, TargetChoiceTiming::Stack);
            assert_eq!(
                declared_roles_for_node(&clause.effect, None).len(),
                1,
                "reach guard: one role without the scope gate: {effect}"
            );
            assert!(head_stamps_clause_scope(effect));
            assert_full_strip_declines(effect, object);
        }
    }

    /// CR 601.2c + CR 603.3d: a printed announcer override ("that player chooses
    /// target creature") is a typed `target_chooser` the head clause does not
    /// carry; the probe reads it from the parse context. Synthetic rows under a
    /// Skulking Killer-style suffix (nearest printed card: Skulking Killer).
    #[test]
    fn target_chooser_override_declines() {
        let object = "its controller controls no creatures";
        for effect in [
            "That player chooses target creature",
            "Its controller chooses target creature",
        ] {
            let mut ctx = trigger_ctx().clone_throwaway();
            let clause = crate::parser::oracle_effect::parse_effect_clause(effect, &mut ctx);
            assert!(ctx.target_chooser.is_some(), "reach guard: {effect}");
            assert_eq!(declared_roles_for_node(&clause.effect, None).len(), 1);
            assert_full_strip_declines(effect, object);
        }
    }

    /// CR 608.2c + CR 115.1: a primary filter scoped to a resolution-time chosen
    /// player announces no slot (the enumerator's chosen-player gate), so the
    /// probe sees zero roles and declines instead of binding. Synthetic text
    /// under a Skulking Killer-style suffix (nearest printed card: Skulking
    /// Killer).
    #[test]
    fn chosen_player_scoped_filter_declines() {
        let ctx = ParseContext {
            in_trigger: true,
            relative_player_scope: Some(ControllerRef::ChosenPlayer { index: 0 }),
            ..Default::default()
        };
        let effect = "Destroy target creature they control";
        let clause =
            crate::parser::oracle_effect::parse_effect_clause(effect, &mut ctx.clone_throwaway());
        assert!(
            matches!(
                clause.effect.target_filter(),
                Some(TargetFilter::Typed(tf))
                    if matches!(tf.controller, Some(ControllerRef::ChosenPlayer { .. }))
            ),
            "reach guard: the primary filter is chosen-player scoped"
        );
        assert_eq!(
            stack_announced_roles(effect, &ctx).map(|roles| roles.all()),
            Some(vec![])
        );
        let text = format!("{effect} if its controller controls no creatures");
        let (cond, body) = strip_suffix_conditional(&text, &mut ctx.clone());
        assert_eq!(cond, None);
        assert_eq!(body, text);
    }

    /// CR 115.10a: an enchanted-creature host written without the
    /// word "target" is re-timed to Resolution by production after the probe's
    /// view, so the literal-"target " gate must keep it from binding. Without
    /// the gate the probe reads one Stack-timed object role. Synthetic text;
    /// nearest printed shape: Predator's Gambit's "its controller controls no
    /// other creatures" on an enchanted-creature host.
    #[test]
    fn host_written_without_target_declines() {
        let effect = "Destroy enchanted creature";
        let (clause, timing) = clause_and_timing(effect);
        assert_eq!(timing, TargetChoiceTiming::Stack, "reach guard");
        assert_eq!(declared_roles_for_node(&clause.effect, None).len(), 1);
        assert!(stack_announced_roles(effect, &trigger_ctx()).is_none());
        assert_full_strip_declines(effect, "its controller controls no creatures");
    }

    /// CR 608.2c + CR 115.1: the antecedent guard. Each row reaches the guard it
    /// exercises and then declines at the production strip; the positive twin of
    /// each stays in `single_announced_object_role_still_binds`.
    #[test]
    fn target_controller_control_condition_declines_without_antecedent() {
        let ctx = trigger_ctx();
        // Single object target with no opponent introduced by its own type
        // phrase (Skulking Killer with the qualifier removed).
        let effect = "Target creature gets -2/-2 until end of turn";
        let condition = "that opponent controls no other creatures";
        announced_roles_reaching_count(effect, condition, 1);
        let target = declared_single_object_target(effect, &ctx).expect("single object target");
        assert_eq!(target.introduced_controller, None);
        assert_full_strip_declines(effect, condition);

        // Player target (printed Bump in the Night frame): one role, a player.
        let effect = "Target opponent loses 3 life";
        let condition = "that opponent controls no creatures";
        announced_roles_reaching_count(effect, condition, 1);
        assert!(declared_single_object_target(effect, &ctx).is_none());
        assert_full_strip_declines(effect, condition);

        // Multi-target (synthetic multi-target Skulking Killer).
        let effect = "Up to two target creatures an opponent controls get -2/-2 until end of turn";
        let condition = "that opponent controls no other creatures";
        let (clause, timing) = clause_and_timing(effect);
        assert!(clause.multi_target.is_some(), "reach guard: multi_target");
        assert_eq!(timing, TargetChoiceTiming::Stack);
        assert!(stack_announced_roles(effect, &ctx).is_none());
        assert_full_strip_declines(effect, condition);

        // Printed Whitemane Lion: the bounce operand is a resolution choice (no
        // printed "target").
        let effect = "Return a creature you control to its owner's hand";
        let condition = "you control more creatures than its controller";
        let (clause, timing) = clause_and_timing(effect);
        assert!(clause.effect.target_filter().is_some(), "operand populated");
        // The ladder alone still reads Stack here; the printed text has no
        // "target ", which is what keeps the operand from being an announcement.
        assert_eq!(timing, TargetChoiceTiming::Stack, "reach guard");
        assert!(!nom_primitives::scan_contains(
            &effect.to_ascii_lowercase(),
            "target "
        ));
        assert!(stack_announced_roles(effect, &ctx).is_none());
        assert_full_strip_declines(effect, condition);

        // Printed Prize Wall sticker recipient: a resolution-time choice.
        let effect = "Put a sticker on a nonland permanent you own";
        let condition = "you control more creatures than that permanent's controller";
        let (_, timing) = clause_and_timing(effect);
        assert_eq!(timing, TargetChoiceTiming::Resolution, "reach guard");
        assert!(stack_announced_roles(effect, &ctx).is_none());
        assert_full_strip_declines(effect, condition);

        // Referent kind: Unified Will's spell noun and a creature noun cannot
        // name an artifact slot; a permanent noun can.
        let effect = "Destroy target artifact";
        for condition in [
            "you control more creatures than that spell's controller",
            "you control more creatures than that creature's controller",
        ] {
            announced_roles_reaching_count(effect, condition, 1);
            assert_full_strip_declines(effect, condition);
        }
        assert_full_strip_binds(
            effect,
            "you control more creatures than that permanent's controller",
        );

        // A trailing connector makes the whole-text parse fail; the prefix guard
        // must still decline the unbound referent.
        assert_full_strip_declines(
            "Target opponent loses 3 life",
            "you control more creatures than that spell's controller and you control a Swamp",
        );
    }

    /// The one ability a full `parse_oracle_text` run produces for `text`, and
    /// its parse warnings.
    fn parse_single_ability(
        text: &str,
        name: &str,
        types: &[&str],
        subtypes: &[&str],
    ) -> (
        AbilityDefinition,
        Vec<crate::parser::oracle_ir::diagnostic::OracleDiagnostic>,
    ) {
        let types: Vec<String> = types.iter().map(|t| (*t).to_owned()).collect();
        let subtypes: Vec<String> = subtypes.iter().map(|t| (*t).to_owned()).collect();
        let parsed = parse_oracle_text(text, name, &[], &types, &subtypes);
        let [ability] = parsed.abilities.as_slice() else {
            panic!("{text}: expected one ability, got {:?}", parsed.abilities);
        };
        (ability.clone(), parsed.parse_warnings)
    }

    /// Every definition below `head` along its sub-ability chain.
    fn sub_chain(head: &AbilityDefinition) -> Vec<&AbilityDefinition> {
        std::iter::successors(head.sub_ability.as_deref(), |def| {
            def.sub_ability.as_deref()
        })
        .collect()
    }

    /// CR 601.2c + CR 608.2c: the suffix binds only a role the gated head owns,
    /// on a single-node clause. Skulking Killer and Unified Will each announce
    /// their single role on a head with nothing below it (the mirror image of
    /// `child_only_target_suffix_is_an_explicit_gap`).
    #[test]
    fn bound_role_is_owned_by_the_head() {
        for (effect, condition) in [
            (
                "Target creature an opponent controls gets -2/-2 until end of turn",
                "that opponent controls no other creatures",
            ),
            (
                "Counter target spell",
                "you control more creatures than that spell's controller",
            ),
        ] {
            let roles = stack_announced_roles(effect, &trigger_ctx()).expect("reach guard");
            assert_eq!(roles.head.len(), 1, "{effect}: the head owns the role");
            assert!(roles.descendants.is_empty(), "{effect}");
            assert_eq!(roles.shape, GatedClauseShape::SingleInstruction, "{effect}");
            assert_full_strip_binds(effect, condition);
        }
    }

    /// CR 608.2c (in the order written): a clause whose head owns the single
    /// role but has a continuation child is an explicit gap, because a later
    /// independent instruction is appended below that child and a false gate
    /// would skip it with the child. Full parsing with an independent "Draw a
    /// card." after the clause: the head owns the only target, its child is a
    /// condition-free, target-less continuation step, and the draw follows as
    /// an independent instruction; no node carries a gate, and the gated
    /// instruction is one explicit unimplemented gap naming the condition. Both
    /// clauses are synthetic:
    /// a compound head with a
    /// targetless child (nearest printed analogue: Skulking Killer's "target
    /// creature an opponent controls gets -2/-2 until end of turn"), and a
    /// `TargetOnly` head whose child acts (nearest printed analogue: Chandra's
    /// Ignition, "Target creature you control deals damage equal to its power to
    /// each other creature and each opponent.").
    #[test]
    fn gated_clause_with_a_continuation_child_is_an_explicit_gap() {
        let condition = "that creature's controller controls no other creatures";
        for effect in [
            "Target creature gets -2/-2 until end of turn and gains haste until end of turn",
            "Target creature deals 2 damage to each other creature",
        ] {
            let roles = stack_announced_roles(effect, &trigger_ctx()).expect("reach guard");
            assert_eq!(roles.head.len(), 1, "reach guard: {effect}: one head role");
            assert!(roles.descendants.is_empty(), "reach guard: {effect}");
            assert_eq!(roles.shape, GatedClauseShape::WithContinuation, "{effect}");
            assert_full_strip_declines(effect, condition);

            // Reach guard on the clause without its suffix: a targeted head, a
            // target-less continuation child, then the independent draw.
            let (head, warnings) = parse_single_ability(
                &format!("{effect}. Draw a card."),
                "Synthetic",
                &["Instant"],
                &[],
            );
            assert!(warnings.is_empty(), "reach guard: {effect}: {warnings:?}");
            assert!(
                head.effect
                    .target_filter()
                    .is_some_and(|filter| !filter.is_context_ref()),
                "reach guard: {effect}: the head declares the target: {:?}",
                head.effect
            );
            let children = sub_chain(&head);
            let [continuation @ .., draw] = &children[..] else {
                panic!("reach guard: {effect}: expected a child and the draw");
            };
            assert!(!continuation.is_empty(), "reach guard: {effect}");
            for child in continuation {
                assert!(
                    child
                        .effect
                        .target_filter()
                        .is_none_or(TargetFilter::is_context_ref),
                    "reach guard: {effect}: the child declares no target: {:?}",
                    child.effect
                );
                assert_eq!(
                    child.sub_link,
                    crate::types::ability::SubAbilityLink::ContinuationStep,
                    "reach guard: {effect}"
                );
            }
            assert_eq!(
                draw.sub_link,
                crate::types::ability::SubAbilityLink::SequentialSibling,
                "reach guard: {effect}: the draw is an independent instruction"
            );

            let parsed = parse_oracle_text(
                &format!("{effect} if {condition}. Draw a card."),
                "Synthetic",
                &[],
                &["Instant".to_owned()],
                &[],
            );
            assert_suffix_is_explicit_gap(&parsed, condition);
        }
    }

    /// CR 601.2c + CR 608.2c: Coastal Wizard's printed ability
    /// "{T}: Return this creature and another target creature to their owners'
    /// hands." lowers the self-bounce head and the independently targeted second
    /// bounce as separate nodes, so the only announced target is on the CHILD.
    /// The gate would be stamped on the head, which reads only its own targets
    /// and a snapshot handed down from a parent, so it cannot read the child's
    /// slot; and gating the child alone would leave the head's self-bounce
    /// ungated. The suffix "if that creature's controller controls no other
    /// creatures" is synthetic. Full parsing: first assert the child-only slot
    /// positively, then assert the instruction is an explicit unimplemented gap rather
    /// than a controller gate on any node.
    #[test]
    fn child_only_target_suffix_is_an_explicit_gap() {
        let printed = "Return this creature and another target creature to their owners' hands";
        let condition = "that creature's controller controls no other creatures";
        let activation_window = "Activate only during your turn, before attackers are declared.";
        let types = ["Creature".to_owned()];
        let subtypes = ["Human".to_owned(), "Wizard".to_owned()];

        // Reach guard: the printed ability lowers to a child-only slot.
        let (head, warnings) = parse_single_ability(
            &format!("{{T}}: {printed}. {activation_window}"),
            "Coastal Wizard",
            &["Creature"],
            &["Human", "Wizard"],
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(
            matches!(
                &*head.effect,
                Effect::Bounce {
                    target: TargetFilter::SelfRef,
                    destination: None,
                    ..
                }
            ),
            "the head bounces this creature and declares no target: {:?}",
            head.effect
        );
        let [child] = sub_chain(&head)[..] else {
            panic!("expected one child, got {:?}", head.sub_ability);
        };
        assert!(
            matches!(
                &*child.effect,
                Effect::Bounce { target, .. } if !target.is_context_ref()
            ),
            "the child owns the only announced target: {:?}",
            child.effect
        );
        assert_eq!(child.target_choice_timing, TargetChoiceTiming::Stack);
        let roles = stack_announced_roles(printed, &trigger_ctx()).expect("reach guard");
        assert_eq!((roles.head.len(), roles.descendants.len()), (0, 1));
        assert_full_strip_declines(printed, condition);

        let parsed = parse_oracle_text(
            &format!("{{T}}: {printed} if {condition}. {activation_window}"),
            "Coastal Wizard",
            &[],
            &types,
            &subtypes,
        );
        assert_suffix_is_explicit_gap(&parsed, condition);
    }

    /// CR 608.2c: a later instruction lowers as a sub-ability,
    /// and the engine evaluates a sub-ability's gate against the PRECEDING
    /// node, so a target-controller suffix on it would read the earlier
    /// instruction's target. Such a suffix is an explicit gap even though the
    /// same instruction, as a chain root, binds. Both texts are synthetic; the
    /// nearest printed analogue of a second sentence that names its own target's
    /// controller is Repulsive Mutation ("… Then counter up to one target spell
    /// unless its controller pays …"), and the trigger row is Skulking Killer's
    /// printed instruction behind a synthetic first sentence.
    #[test]
    fn target_controller_suffix_after_an_earlier_instruction_is_an_explicit_gap() {
        for (text, types, gated_effect, condition) in [
            (
                "Tap target creature. Destroy target artifact if its controller controls no \
                 creatures.",
                "Instant",
                "Destroy target artifact",
                "its controller controls no creatures",
            ),
            (
                "When this creature enters, you gain 1 life. Target creature an opponent \
                 controls gets -2/-2 until end of turn if that opponent controls no other \
                 creatures.",
                "Creature",
                "Target creature an opponent controls gets -2/-2 until end of turn",
                "that opponent controls no other creatures",
            ),
        ] {
            assert_full_strip_binds(gated_effect, condition);
            let parsed = parse_oracle_text(text, "Synthetic", &[], &[types.to_owned()], &[]);
            let definitions = all_chain_definitions(&parsed);
            let [root, later] = definitions.as_slice() else {
                panic!("reach guard: {text}: a root and one later instruction: {definitions:?}");
            };
            assert!(
                root.effect.unimplemented_description().is_none(),
                "reach guard: {text}: the earlier instruction parsed: {:?}",
                root.effect
            );
            assert!(
                later.effect.unimplemented_description().is_some(),
                "{text}: the later, gated instruction is the gap: {:?}",
                later.effect
            );
            assert_suffix_is_explicit_gap(&parsed, condition);
        }
    }

    /// Every root definition `parsed` produced (spell and activated abilities,
    /// trigger bodies) with its sub-ability chain.
    fn all_chain_definitions(
        parsed: &crate::parser::oracle::ParsedAbilities,
    ) -> Vec<AbilityDefinition> {
        parsed
            .abilities
            .iter()
            .chain(parsed.triggers.iter().filter_map(|t| t.execute.as_deref()))
            .flat_map(|root| {
                std::iter::once(root.clone()).chain(sub_chain(root).into_iter().cloned())
            })
            .collect()
    }

    /// CR 608.2c: a chain is proven to be its ability's resolved root only at a
    /// trigger body, an activated ability's effect on a card without a gift
    /// keyword, or the spell line of a card whose only non-keyword line it is
    /// and whose spell is not rewritten at cast. A second targeted
    /// instruction joined to a first by " and " is a later chunk of the same
    /// chain and declines (synthetic; printed shape: Gurmag Rakshasa, "target
    /// creature an opponent controls gets -2/-2 until end of turn and target
    /// creature you control gets +2/+2 until end of turn", reordered). This
    /// row also declines without the root proof, so it is a positive witness
    /// only; the proof's own declines are pinned by
    /// `target_controller_suffix_on_a_later_spell_paragraph_is_an_explicit_gap`
    /// and `target_controller_suffix_on_a_spell_rewritten_at_cast_is_an_explicit_gap`.
    #[test]
    fn target_controller_suffix_on_a_later_chunk_is_an_explicit_gap() {
        let text = "When this creature enters, target creature you control gets +2/+2 until end \
                    of turn and target creature an opponent controls gets -2/-2 until end of \
                    turn if that opponent controls no other creatures.";
        let gated_effect = "target creature an opponent controls gets -2/-2 until end of turn";
        let condition = "that opponent controls no other creatures";
        assert_full_strip_binds(gated_effect, condition);
        let parsed = parse_oracle_text(text, "Synthetic", &[], &["Creature".to_owned()], &[]);
        assert_suffix_is_explicit_gap(&parsed, condition);
    }

    /// The declined suffix is an explicit gap: no definition carries a
    /// condition, and exactly one is an unimplemented node whose fragment
    /// still names `condition`.
    fn assert_suffix_is_explicit_gap(
        parsed: &crate::parser::oracle::ParsedAbilities,
        condition: &str,
    ) {
        let definitions = all_chain_definitions(parsed);
        for def in &definitions {
            assert_eq!(def.condition, None, "{:?}", def.effect);
        }
        let gaps = definitions
            .iter()
            .filter(|def| {
                def.effect
                    .unimplemented_description()
                    .is_some_and(|fragment| {
                        nom_primitives::scan_contains(&fragment.to_lowercase(), condition)
                    })
            })
            .count();
        assert_eq!(gaps, 1, "one gap naming `{condition}`: {definitions:?}");
    }

    /// CR 608.2c: a card whose spell is rewritten at cast has no spell line
    /// proven to be its spell's resolved root with its printed targets, and the
    /// fact is read from the card's own printed keyword line (and, for gift,
    /// the MTGJSON keyword), the input production supplies:
    /// - fuse (CR 702.102d): Tear's printed text with the suffix, as a split
    ///   card's half reaches the parser (with the export's
    ///   `__force_keyword_extract__` sentinel instead of MTGJSON names);
    /// - splice (CR 702.47a): Glacial Ray's printed splice line;
    /// - gift (CR 702.174j): Long River's Pull's printed gift line, once with
    ///   the MTGJSON gift keyword and once with the typed line alone (a
    ///   multi-face card gets the sentinel instead of MTGJSON names);
    /// - overload (CR 702.96b): Cyclonic Rift's printed overload line;
    /// - awaken (CR 702.113a): Scatter to the Winds' printed awaken line;
    /// - a splice host (CR 702.47b): the same spell line on an Arcane instant.
    ///
    /// Each spell line is synthetic ("Destroy target enchantment if its
    /// controller controls no creatures."; nearest printed card: Tear, with
    /// Skulking Killer's zero-count condition). The reach guard parses the same
    /// spell line without a keyword line and asserts it binds.
    #[test]
    fn target_controller_suffix_on_a_spell_rewritten_at_cast_is_an_explicit_gap() {
        fn fuse(keyword: &Keyword) -> bool {
            matches!(keyword, Keyword::Fuse)
        }
        fn splice(keyword: &Keyword) -> bool {
            matches!(keyword, Keyword::Splice { .. })
        }
        fn gift(keyword: &Keyword) -> bool {
            matches!(keyword, Keyword::Gift(_))
        }
        fn overload(keyword: &Keyword) -> bool {
            matches!(keyword, Keyword::Overload(_))
        }
        fn awaken(keyword: &Keyword) -> bool {
            matches!(keyword, Keyword::Awaken { .. })
        }
        let condition = "its controller controls no creatures";
        let spell = format!("Destroy target enchantment if {condition}.");
        let (seam, _, _) = full_strip("Destroy target enchantment", condition);
        assert!(seam.is_some(), "reach guard: the strip binds at a root");
        let (plain, warnings) = parse_single_ability(&spell, "Synthetic", &["Instant"], &[]);
        assert!(warnings.is_empty(), "reach guard: {warnings:?}");
        assert_eq!(
            plain.condition, seam,
            "reach guard: the bare spell line binds"
        );

        let split_face = vec!["__force_keyword_extract__".to_owned()];
        let no_subtypes: Vec<String> = Vec::new();
        for (text, keywords, subtypes, keyword_line) in [
            (
                format!(
                    "{spell}\nFuse (You may cast one or both halves of this card from your \
                     hand.)"
                ),
                split_face,
                no_subtypes.clone(),
                Some(fuse as fn(&Keyword) -> bool),
            ),
            (
                format!(
                    "{spell}\nSplice onto Arcane {{1}}{{R}} (As you cast an Arcane spell, you \
                     may reveal this card from your hand and pay its splice cost. If you do, \
                     add this card's effects to that spell.)"
                ),
                vec!["Splice".to_owned()],
                no_subtypes.clone(),
                Some(splice),
            ),
            (
                format!(
                    "Gift a card (You may promise an opponent a gift as you cast this spell. \
                     If you do, they draw a card before its other effects.)\n{spell}"
                ),
                vec!["Gift".to_owned()],
                no_subtypes.clone(),
                Some(gift),
            ),
            (
                format!(
                    "Gift a card (You may promise an opponent a gift as you cast this spell. \
                     If you do, they draw a card before its other effects.)\n{spell}"
                ),
                Vec::new(),
                no_subtypes.clone(),
                Some(gift),
            ),
            (
                format!(
                    "{spell}\nOverload {{6}}{{U}} (You may cast this spell for its overload \
                     cost. If you do, change \"target\" in its text to \"each.\")"
                ),
                vec!["Overload".to_owned()],
                no_subtypes.clone(),
                Some(overload),
            ),
            (
                format!(
                    "{spell}\nAwaken 3\u{2014}{{4}}{{U}}{{U}} (If you cast this spell for \
                     {{4}}{{U}}{{U}}, also put three +1/+1 counters on target land you control \
                     and it becomes a 0/0 Elemental creature with haste. It's still a land.)"
                ),
                vec!["Awaken".to_owned()],
                no_subtypes.clone(),
                Some(awaken),
            ),
            (spell.clone(), Vec::new(), vec!["Arcane".to_owned()], None),
        ] {
            let typed: Vec<Keyword> = text
                .lines()
                .filter_map(|line| {
                    let lower = crate::parser::oracle_util::strip_reminder_text(line)
                        .trim()
                        .to_lowercase();
                    crate::parser::oracle_keyword::parse_router_keyword_fragment(&lower)
                })
                .collect();
            match keyword_line {
                Some(expected) => assert!(
                    matches!(typed.as_slice(), [keyword] if expected(keyword)),
                    "reach guard: {text}: the printed keyword line is typed: {typed:?}"
                ),
                None => assert!(typed.is_empty(), "reach guard: {text}: {typed:?}"),
            }
            let parsed = parse_oracle_text(
                &text,
                "Synthetic",
                &keywords,
                &["Instant".to_owned()],
                &subtypes,
            );
            assert_suffix_is_explicit_gap(&parsed, condition);
        }
    }

    /// CR 608.2c: a later spell paragraph that the parser emits
    /// as its own spell ability is a root at parse time, but at cast the engine
    /// appends it under the first spell ability (`combined_spell_ability_def`),
    /// so its gate would read the first paragraph's target. Synthetic text on
    /// Azorius Ploy's printed shape (two targeted paragraphs; its second
    /// paragraph is the first line here). The reach guard proves the gated line
    /// is a separate spell ability root before the gap is asserted.
    #[test]
    fn target_controller_suffix_on_a_later_spell_paragraph_is_an_explicit_gap() {
        let condition = "its controller controls no creatures";
        assert_full_strip_binds("Destroy target artifact", condition);
        let text = format!(
            "Prevent all combat damage that would be dealt to target creature this turn.\n\
             Destroy target artifact if {condition}."
        );
        let parsed = parse_oracle_text(&text, "Synthetic", &[], &["Instant".to_owned()], &[]);
        let [first, later] = parsed.abilities.as_slice() else {
            panic!(
                "reach guard: expected two spell abilities, got {:?}",
                parsed.abilities
            );
        };
        assert_eq!(first.kind, AbilityKind::Spell);
        assert_eq!(later.kind, AbilityKind::Spell);
        assert!(
            later.effect.unimplemented_description().is_some(),
            "the later paragraph, its own spell ability root, is the gap: {:?}",
            later.effect
        );
        assert_suffix_is_explicit_gap(&parsed, condition);
    }

    /// CR 608.2c: a gated spell line on a card with a second non-keyword line
    /// is an explicit gap. When a later paragraph is emitted as its own spell
    /// ability (Azorius Ploy's printed shape: two targeted paragraphs), the
    /// engine appends it below the first at cast (`combined_spell_ability_def`)
    /// with any condition of its own, which a false gate would skip; the first
    /// line is parsed before the second, so the card-level proof declines any
    /// second non-keyword line. That is conservative for this synthetic row,
    /// whose second line is an unconditional instruction. The reach guard
    /// proves the first line alone binds.
    #[test]
    fn target_controller_suffix_on_a_spell_with_a_second_paragraph_is_an_explicit_gap() {
        let condition = "its controller controls no creatures";
        let first = format!("Destroy target artifact if {condition}.");
        let (alone, warnings) = parse_single_ability(&first, "Synthetic", &["Instant"], &[]);
        assert!(warnings.is_empty(), "reach guard: {warnings:?}");
        assert!(
            alone.condition.is_some(),
            "reach guard: the line alone binds"
        );

        let text = format!(
            "{first}\nPrevent all combat damage that would be dealt to target creature this \
             turn."
        );
        let parsed = parse_oracle_text(&text, "Synthetic", &[], &["Instant".to_owned()], &[]);
        assert_suffix_is_explicit_gap(&parsed, condition);
    }

    /// CR 608.2c: the mirror positive. A card's only non-keyword line is its
    /// spell's resolved root, and an unconditional later sentence on it is the
    /// root's independent next instruction, which a false gate still runs, so
    /// the suffix binds on the root and the later instruction stays ungated.
    /// Synthetic text; nearest printed card: Unified Will.
    #[test]
    fn target_controller_suffix_on_the_only_spell_line_binds() {
        let text = "Destroy target artifact if its controller controls no creatures. Draw a card.";
        let parsed = parse_oracle_text(text, "Synthetic", &[], &["Instant".to_owned()], &[]);
        assert!(
            parsed.parse_warnings.is_empty(),
            "{:?}",
            parsed.parse_warnings
        );
        let [root] = parsed.abilities.as_slice() else {
            panic!("expected one spell ability, got {:?}", parsed.abilities);
        };
        let (seam, _, _) = full_strip(
            "Destroy target artifact",
            "its controller controls no creatures",
        );
        assert!(seam.is_some(), "reach guard: the strip binds at a root");
        assert!(
            matches!(*root.effect, Effect::Destroy { .. }),
            "{:?}",
            root.effect
        );
        assert_eq!(root.condition, seam);
        let [draw] = sub_chain(root)[..] else {
            panic!("expected one later instruction, got {:?}", root.sub_ability);
        };
        assert!(
            matches!(*draw.effect, Effect::Draw { .. }),
            "{:?}",
            draw.effect
        );
        assert_eq!(draw.condition, None);
        assert_eq!(
            draw.sub_link,
            crate::types::ability::SubAbilityLink::SequentialSibling,
            "the draw is the root's independent next instruction"
        );
    }

    /// CR 608.2c: a later instruction that a false gate would not run makes the
    /// gated root an explicit gap. Into the Roil's printed kicked tail ("If this
    /// spell was kicked, draw a card.") carries its own condition, so on a false
    /// gate the engine would drop it with the gated root. Synthetic text:
    /// Skulking Killer's printed instruction and suffix with Into the Roil's
    /// printed kicker line and kicked tail. The reach guard parses the same text
    /// with an unconditional tail and asserts it binds.
    #[test]
    fn target_controller_suffix_with_a_conditional_tail_is_an_explicit_gap() {
        let gated = "Target creature an opponent controls gets -2/-2 until end of turn if that \
                     opponent controls no other creatures.";
        let kicker = "Kicker {1}{U} (You may pay an additional {1}{U} as you cast this spell.)";

        let (bound, warnings) = parse_single_ability(
            &format!("{kicker}\n{gated} Draw a card."),
            "Synthetic",
            &["Instant"],
            &[],
        );
        assert!(warnings.is_empty(), "reach guard: {warnings:?}");
        assert!(
            bound.condition.is_some(),
            "reach guard: an unconditional tail binds"
        );

        let text = format!("{kicker}\n{gated} If this spell was kicked, draw a card.");
        let (root, warnings) = parse_single_ability(&text, "Synthetic", &["Instant"], &[]);
        let [tail] = sub_chain(&root)[..] else {
            panic!(
                "reach guard: expected the kicked tail, got {:?}",
                root.sub_ability
            );
        };
        assert!(
            matches!(*tail.effect, Effect::Draw { .. }) && tail.condition.is_some(),
            "reach guard: the tail is a conditional draw: {tail:?}"
        );
        assert_eq!(
            tail.sub_link,
            crate::types::ability::SubAbilityLink::SequentialSibling,
            "reach guard: the tail is an independent instruction"
        );
        assert_eq!(root.condition, None, "{text}");
        assert!(
            root.effect
                .unimplemented_description()
                .is_some_and(|fragment| nom_primitives::scan_contains(
                    fragment,
                    "that opponent controls no other creatures"
                )),
            "the gated instruction must be an explicit gap: {:?} {warnings:?}",
            root.effect
        );
    }

    /// CR 608.2c: the assembled-chain check keeps the gate only when the root
    /// has no else branch and its direct sub, if any, is an independent
    /// instruction without a condition (the sub a false gate runs). Two
    /// assembled shapes outside that are explicit gaps: a ", and" tail, which
    /// lowers as a continuation step of the gated root, and an "Otherwise,"
    /// branch, which the root carries as its else. The positive twin, an
    /// independent next sentence, binds. Synthetic texts; nearest
    /// printed card: Unified Will.
    #[test]
    fn target_controller_suffix_with_an_unrunnable_next_instruction_is_an_explicit_gap() {
        let gated = "Destroy target artifact if its controller controls no creatures";
        let (bound, warnings) = parse_single_ability(
            &format!("{gated}. You gain 2 life."),
            "Synthetic",
            &["Instant"],
            &[],
        );
        assert!(warnings.is_empty(), "reach guard: {warnings:?}");
        assert!(
            bound.condition.is_some(),
            "reach guard: an independent tail binds"
        );

        // Reach guard for the else row: the same "Otherwise," text under an
        // ordinary gate lowers to an else branch on the gated root.
        let (otherwise, _) = parse_single_ability(
            "Destroy target artifact if you control an artifact. Otherwise, you gain 2 life.",
            "Synthetic",
            &["Instant"],
            &[],
        );
        assert!(
            otherwise.condition.is_some() && otherwise.else_ability.is_some(),
            "reach guard: \"Otherwise,\" lowers to the root's else: {otherwise:?}"
        );

        for tail in [", and you gain 2 life.", ". Otherwise, you gain 2 life."] {
            let text = format!("{gated}{tail}");
            let (root, warnings) = parse_single_ability(&text, "Synthetic", &["Instant"], &[]);
            if tail.starts_with(',') {
                assert!(
                    root.sub_ability.as_deref().is_some_and(|next| {
                        next.sub_link == crate::types::ability::SubAbilityLink::ContinuationStep
                            && next.condition.is_none()
                    }),
                    "reach guard: {text}: the tail is a continuation step: {root:?}"
                );
            }
            assert_eq!(root.condition, None, "{text}");
            assert!(
                root.effect
                    .unimplemented_description()
                    .is_some_and(|fragment| nom_primitives::scan_contains(
                        fragment,
                        "its controller controls no creatures"
                    )),
                "{text}: the gated instruction must be an explicit gap: {:?} {warnings:?}",
                root.effect
            );
        }
    }

    /// CR 608.2c: the building block `keep_own_target_gate_readable` turns the
    /// gated root into a gap when the assembled root announces no target of its
    /// own, even with no tail to reach. The gate is attached to a target-less
    /// one-node chain ("Draw a card.") so that only the target check can fail.
    /// The twin with a targeted root ("Destroy target artifact.") keeps the gate.
    #[test]
    fn own_target_gate_requires_the_assembled_root_to_declare_its_target() {
        let (gate, _, _) = full_strip(
            "Destroy target artifact",
            "its controller controls no creatures",
        );
        let gate = gate.expect("reach guard: the strip binds at a root");
        for (text, kept) in [("Draw a card.", false), ("Destroy target artifact.", true)] {
            let mut ir = crate::parser::oracle_effect::parse_effect_chain_ir(
                text,
                AbilityKind::Spell,
                &mut ParseContext::default(),
            );
            let [root] = ir.clauses.as_mut_slice() else {
                panic!("reach guard: {text}: one clause");
            };
            root.condition = Some(gate.clone());
            super::super::keep_own_target_gate_readable(&mut ir, &gate);
            assert_eq!(ir.clauses[0].condition.is_some(), kept, "{text}");
            assert_eq!(
                ir.clauses[0]
                    .parsed
                    .effect
                    .unimplemented_description()
                    .is_some(),
                !kept,
                "{text}"
            );
        }
    }

    /// CR 608.2c: the engine handles gift cards differently for permanents vs spells.
    /// For instants/sorceries, it wraps the first spell ability under a `GiftDelivery`
    /// root (`synthesize_gift`; the gift effect happens first, CR 702.174j).
    /// For permanents, it creates an ETB trigger with an intervening-if checking if
    /// the gift cost was paid (CR 702.174b), so the permanent's activated abilities
    /// (like Equip) remain separate resolved roots. The engine keys on the
    /// router-typed gift keyword, and the parser also reads an untyped printed gift
    /// line as a gift card from its MTGJSON name, so the rows pass the MTGJSON
    /// keyword with one printed line: Long River's Pull's
    /// (typed), Archival Whorl's "Gift a Rhystic Study" and Octomancer's "Gift an
    /// Octopus" (both untyped); one more row passes the typed line with no MTGJSON
    /// keyword (a multi-face card gets the sentinel instead), which only the
    /// printed-line read declines. Synthetic text: those lines with
    /// `target_controller_suffix_on_an_activated_ability_binds`'s activated ability.
    /// The reach guards parse the same activated line without a gift line and assert
    /// it binds, and assert whether the router types each gift line. On a Creature
    /// the suffix binds exactly as it does without the gift line; on an Instant
    /// it stays an explicit gap: a typed gift line gets the engine's
    /// `GiftDelivery` wrapper, which leaves no proven root, and an untyped one
    /// stays a gap through the parser's conservative read.
    #[test]
    fn target_controller_suffix_on_a_gift_cards_activated_ability_binds_on_a_permanent_only() {
        let condition = "its controller controls no creatures";
        let activated = format!("{{T}}: Destroy target artifact if {condition}.");
        let (plain, warnings) = parse_single_ability(&activated, "Synthetic", &["Creature"], &[]);
        assert!(warnings.is_empty(), "reach guard: {warnings:?}");
        assert!(
            plain.condition.is_some(),
            "reach guard: it binds without gift"
        );

        let mtgjson_gift = vec!["Gift".to_owned()];
        for (gift, keywords, router_types_it) in [
            (
                "Gift a card (You may promise an opponent a gift as you cast this spell. If \
                 you do, they draw a card before its other effects.)",
                mtgjson_gift.clone(),
                true,
            ),
            // The typed line alone, with no MTGJSON keyword (a multi-face card).
            (
                "Gift a card (You may promise an opponent a gift as you cast this spell. If \
                 you do, they draw a card before its other effects.)",
                Vec::new(),
                true,
            ),
            ("Gift a Rhystic Study", mtgjson_gift.clone(), false),
            (
                "Gift an Octopus (You may promise an opponent a gift as you cast this spell. If \
                 you do, when it enters, they create an 8/8 blue Octopus creature token.)",
                mtgjson_gift.clone(),
                false,
            ),
        ] {
            let lower = crate::parser::oracle_util::strip_reminder_text(gift)
                .trim()
                .to_lowercase();
            assert_eq!(
                matches!(
                    crate::parser::oracle_keyword::parse_router_keyword_fragment(&lower),
                    Some(Keyword::Gift(_))
                ),
                router_types_it,
                "reach guard: {gift}: whether the router types the gift line"
            );
            let text = format!("{gift}\n{activated}");

            // A permanent's gift is delivered by an ETB trigger (CR 702.174b), so
            // its activated ability stays a resolved root and the suffix binds.
            let permanent =
                parse_oracle_text(&text, "Synthetic", &keywords, &["Creature".to_owned()], &[]);
            let definitions = all_chain_definitions(&permanent);
            let [root] = definitions
                .iter()
                .filter(|def| def.kind == AbilityKind::Activated)
                .collect::<Vec<_>>()[..]
            else {
                panic!("{gift}: expected one activated ability: {definitions:?}");
            };
            assert_eq!(
                root.condition, plain.condition,
                "{gift}: the suffix binds as it does without gift"
            );
            assert!(
                root.effect.unimplemented_description().is_none(),
                "{gift}: no gap on a gift permanent's activated ability: {root:?}"
            );

            // An instant or sorcery's first ability is wrapped under `GiftDelivery`
            // (`synthesize_gift`, an engine implementation choice), so the activated
            // ability is no resolved root.
            let spell =
                parse_oracle_text(&text, "Synthetic", &keywords, &["Instant".to_owned()], &[]);
            assert!(
                all_chain_definitions(&spell)
                    .iter()
                    .any(|def| def.kind == AbilityKind::Activated
                        && def.effect.unimplemented_description().is_some()),
                "{gift}: the activated ability is the gap on a gift instant"
            );
            assert_suffix_is_explicit_gap(&spell, condition);
        }
    }

    /// CR 603.3d + CR 115.6: a later "up to one" in a trigger body governs
    /// only its own target phrase, so the gated root's target stays mandatory.
    /// Skulking Killer's printed trigger followed by a synthetic unconditional
    /// "Up to one target creature you control gets +2/+2 until end of turn."
    /// (printed witness: Blue Dragon's later "up to one other target
    /// creature"). The suffix stays an explicit gap because of the second
    /// instruction.
    #[test]
    fn target_controller_suffix_past_a_later_optional_target_keeps_the_root_mandatory() {
        let head = "When this creature enters, target creature an opponent controls gets -2/-2 \
                    until end of turn";
        let condition = "that opponent controls no other creatures";
        let tail = "Up to one target creature you control gets +2/+2 until end of turn.";
        let parse =
            |text: &str| parse_oracle_text(text, "Synthetic", &[], &["Creature".to_owned()], &[]);
        let execute = |parsed: &crate::parser::oracle::ParsedAbilities| {
            let [trigger] = parsed.triggers.as_slice() else {
                panic!("expected one trigger: {parsed:?}");
            };
            trigger.execute.as_deref().cloned().expect("trigger body")
        };
        let plain = execute(&parse(&format!("{head} if {condition}.")));
        assert!(
            plain.condition.is_some(),
            "reach guard: the printed trigger binds"
        );
        assert!(
            !plain.optional_targeting,
            "reach guard: its target is mandatory"
        );
        let extended = execute(&parse(&format!("{head}. {tail}")));
        assert!(
            !extended.optional_targeting,
            "the later \"up to one\" leaves the root target mandatory"
        );

        // The suffix still is not bound: the body has a second instruction.
        assert_suffix_is_explicit_gap(&parse(&format!("{head} if {condition}. {tail}")), condition);
    }

    /// CR 118.12 + CR 608.2c: a trigger-level unless-payment with a targeted
    /// payer is hoisted before the body is parsed and stamped back on the
    /// root, where the payer is announced before the body's own target; a
    /// bound gate would read the payer. The body is therefore no proven root
    /// and the suffix is not bound. Synthetic text: Athreos, God of Passage's
    /// printed "unless target opponent pays 3 life" on a Skulking
    /// Killer-style instruction. The reach guard parses the same trigger
    /// without the payment and asserts it binds.
    #[test]
    fn target_controller_suffix_with_a_hoisted_targeted_payer_is_not_bound() {
        let body = "When this creature enters, destroy target artifact if its controller \
                    controls no creatures";
        let execute = |text: &str| {
            let parsed = parse_oracle_text(text, "Synthetic", &[], &["Creature".to_owned()], &[]);
            let [trigger] = parsed.triggers.as_slice() else {
                panic!("{text}: expected one trigger: {parsed:?}");
            };
            (
                trigger.unless_pay.clone(),
                trigger.execute.as_deref().cloned().expect("trigger body"),
            )
        };
        let (payer, plain) = execute(&format!("{body}."));
        assert!(payer.is_none());
        assert!(plain.condition.is_some(), "reach guard: it binds unpaid");

        let text = format!("{body} unless target opponent pays 3 life.");
        let (payer, _) = execute(&text);
        assert!(
            payer.is_some_and(|modifier| payer_is_declared_target(&modifier.payer)),
            "reach guard: the trigger hoisted a targeted payer"
        );
        // The hoisted payment is a populated condition slot of the same
        // ability; the declined suffix must still be its own explicit gap.
        assert_suffix_is_explicit_gap(
            &parse_oracle_text(&text, "Synthetic", &[], &["Creature".to_owned()], &[]),
            "its controller controls no creatures",
        );
    }

    /// CR 608.2b + CR 608.2c: a gated root followed by an instruction that
    /// announces its own target is an explicit gap. If the root's target became
    /// illegal while the later target stayed legal, the ability would still
    /// resolve, the engine would not keep the illegal head slot, and the gate
    /// would read no controller (a count of zero). Rows: Skulking Killer's
    /// printed instruction and suffix, as a spell, followed by Shatter's
    /// printed "Destroy target artifact." (object target), a synthetic "Up to
    /// one target creature gets +1/+1 until end of turn." (optional target), a
    /// synthetic "Target player draws a card." (player target; nearest printed
    /// analogue for all three: Run Away Together's two separately resolved
    /// targets), a coin flip whose winning outcome is Shatter's instruction
    /// (printed shape of a targeted coin outcome: Chaotic Strike), and the same
    /// Shatter tail on Skulking Killer's printed trigger.
    /// Reach guards: the same head followed by an untargeted "Draw a card."
    /// binds, and each tail announces a target below the head.
    #[test]
    fn target_controller_suffix_with_a_separately_targeted_tail_is_an_explicit_gap() {
        let gated = "target creature an opponent controls gets -2/-2 until end of turn if that \
                     opponent controls no other creatures.";
        let spell = format!("T{}", &gated[1..]);
        let trigger = format!("When this creature enters, {gated}");
        let roots = |text: &str, types: &str| {
            let parsed = parse_oracle_text(text, "Synthetic", &[], &[types.to_owned()], &[]);
            let root = match (parsed.abilities.as_slice(), parsed.triggers.as_slice()) {
                ([ability], []) => ability.clone(),
                ([], [trigger]) => trigger.execute.as_deref().expect("trigger body").clone(),
                _ => panic!("{text}: expected one ability or trigger: {parsed:?}"),
            };
            (root, parsed.parse_warnings)
        };
        for (head, types) in [(&spell, "Instant"), (&trigger, "Creature")] {
            let (bound, warnings) = roots(&format!("{head} Draw a card."), types);
            assert!(warnings.is_empty(), "reach guard: {warnings:?}");
            assert!(
                bound.condition.is_some(),
                "reach guard: an untargeted tail binds"
            );
            assert!(!chain_announces_target_below(&bound), "reach guard");
        }
        // A target in a token's own quoted ability is announced when that
        // ability is activated, not by this spell (CR 111.3 + CR 602.2b), so the
        // gate stays. Ertha Jo, Frontier Mentor's printed token.
        let token = "Create a 1/1 red Mercenary creature token with \"{T}: Target creature you \
                     control gets +1/+0 until end of turn. Activate only as a sorcery.\"";
        let (kept, warnings) = roots(&format!("{spell} {token}"), "Instant");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(
            matches!(
                kept.sub_ability.as_deref().map(|next| &*next.effect),
                Some(Effect::Token { .. })
            ),
            "reach guard: the token creation follows the gated root: {kept:?}"
        );
        assert!(
            kept.condition.is_some(),
            "a target inside the token's quoted ability does not decline the gate"
        );

        // Chaotic Strike's printed coin tail: the winning outcome's target is
        // announced by this spell with its own targets.
        let coin = "Flip a coin. If you win the flip, target creature gets +1/+1 until end of \
                    turn.";
        let (flip, warnings) = roots(&format!("Draw a card. {coin}"), "Instant");
        assert!(warnings.is_empty(), "reach guard: {warnings:?}");
        assert!(
            sub_chain(&flip).iter().any(|def| matches!(
                &*def.effect,
                Effect::FlipCoins { win_effect: Some(won), .. }
                    if won.effect.target_filter().is_some_and(|filter| !filter.is_context_ref())
            )),
            "reach guard: the lowered win branch owns a declared target: {flip:?}"
        );

        for (head, types, tail) in [
            (&spell, "Instant", coin),
            (&spell, "Instant", "Destroy target artifact."),
            (
                &spell,
                "Instant",
                "Up to one target creature gets +1/+1 until end of turn.",
            ),
            (&spell, "Instant", "Target player draws a card."),
            (&trigger, "Creature", "Destroy target artifact."),
        ] {
            let text = format!("{head} {tail}");
            let (root, warnings) = roots(&text, types);
            assert!(
                chain_announces_target_below(&root),
                "reach guard: {text}: the tail announces its own target: {root:?}"
            );
            assert_eq!(root.condition, None, "{text}");
            for def in sub_chain(&root) {
                assert_eq!(def.condition, None, "{text}: {:?}", def.effect);
            }
            assert!(
                root.effect
                    .unimplemented_description()
                    .is_some_and(|fragment| {
                        nom_primitives::scan_contains(
                            fragment,
                            "that opponent controls no other creatures",
                        )
                    }),
                "{text}: the gated instruction must be an explicit gap: {:?} {warnings:?}",
                root.effect
            );
        }
    }

    /// CR 101.1 over CR 608.2b: Gilded Drake's printed "This ability still
    /// resolves if its target becomes illegal." lets a trigger resolve with its
    /// pruned target, where a gate on that target's controller would read no
    /// controller. A trigger carrying that sentence gets no root proof.
    /// Synthetic: Skulking Killer's printed trigger, an untargeted draw, and
    /// that sentence. Reach guards: without the sentence the trigger binds,
    /// and with it the trigger is stamped `StillResolves`.
    #[test]
    fn target_controller_suffix_on_a_still_resolves_trigger_is_not_bound() {
        let body = "When this creature enters, target creature an opponent controls gets -2/-2 \
                    until end of turn if that opponent controls no other creatures. Draw a card.";
        let trigger = |text: &str| {
            let parsed = parse_oracle_text(text, "Synthetic", &[], &["Creature".to_owned()], &[]);
            let [trigger] = parsed.triggers.as_slice() else {
                panic!("{text}: expected one trigger: {parsed:?}");
            };
            trigger.clone()
        };
        let plain = trigger(body);
        assert!(
            plain
                .execute
                .as_deref()
                .is_some_and(|root| root.condition.is_some()),
            "reach guard: the trigger binds without the override"
        );
        let overridden = trigger(&format!(
            "{body} This ability still resolves if its target becomes illegal."
        ));
        let root = overridden.execute.as_deref().expect("trigger body");
        assert_eq!(
            root.illegal_targets_disposition,
            crate::types::ability::IllegalTargetsDisposition::StillResolves,
            "reach guard: the override sentence was recognized"
        );
        assert_suffix_is_explicit_gap(
            &parse_oracle_text(
                &format!("{body} This ability still resolves if its target becomes illegal."),
                "Synthetic",
                &[],
                &["Creature".to_owned()],
                &[],
            ),
            "that opponent controls no other creatures",
        );
    }

    /// CR 608.2c: the assembled-chain check is total. If the first clause no
    /// longer carries the gate it was asked to vouch for (a later composition
    /// re-homed it, here under an `And`), the check cannot prove the gate is
    /// readable, so the clause becomes an explicit gap rather than passing
    /// silently. No input text reaches this today; the building block is pinned
    /// directly. The reach guard is the same targeted root carrying the gate,
    /// which the check keeps.
    #[test]
    fn own_target_gate_fails_closed_when_the_first_clause_lost_it() {
        let (gate, _, _) = full_strip(
            "Destroy target artifact",
            "its controller controls no creatures",
        );
        let gate = gate.expect("reach guard: the strip binds at a root");
        for (condition, kept) in [
            (gate.clone(), true),
            (
                AbilityCondition::And {
                    conditions: vec![AbilityCondition::effect_performed(), gate.clone()],
                },
                false,
            ),
        ] {
            let mut ir = crate::parser::oracle_effect::parse_effect_chain_ir(
                "Destroy target artifact.",
                AbilityKind::Spell,
                &mut ParseContext::default(),
            );
            let [root] = ir.clauses.as_mut_slice() else {
                panic!("reach guard: one clause");
            };
            root.condition = Some(condition);
            super::super::keep_own_target_gate_readable(&mut ir, &gate);
            assert_eq!(
                ir.clauses[0]
                    .parsed
                    .effect
                    .unimplemented_description()
                    .is_none(),
                kept,
                "{:?}",
                ir.clauses[0].condition
            );
        }
    }

    /// CR 608.2c: the gate is checked on the ASSEMBLED chain. Stave Off's
    /// printed "Target creature gains protection from the color of your choice
    /// until end of turn." parses to one targeted node, but assembly wraps it
    /// under a `Choose` root that announces no target, with the targeted grant
    /// as a continuation step below. A gate on that root could not read the
    /// target, and a false gate would skip everything after it, so the suffix
    /// is an explicit gap. The suffix is synthetic. Reach guards: the clause
    /// alone binds at the strip seam, and the printed card assembles under the
    /// `Choose` root.
    #[test]
    fn target_controller_suffix_on_an_assembly_rerooted_chain_is_an_explicit_gap() {
        let printed = "Target creature gains protection from the color of your choice until end \
                       of turn";
        let condition = "that creature's controller controls no other creatures";
        assert_full_strip_binds(printed, condition);
        let (plain, warnings) =
            parse_single_ability(&format!("{printed}."), "Stave Off", &["Instant"], &[]);
        assert!(warnings.is_empty(), "reach guard: {warnings:?}");
        assert!(
            matches!(*plain.effect, Effect::Choose { .. })
                && plain.effect.target_filter().is_none(),
            "reach guard: assembly puts a target-less Choose root above the grant: {:?}",
            plain.effect
        );
        assert!(
            sub_chain(&plain).iter().any(|def| def
                .effect
                .target_filter()
                .is_some_and(|filter| !filter.is_context_ref())),
            "reach guard: the targeted grant sits below the root: {plain:?}"
        );

        let text = format!("{printed} if {condition}.");
        let (root, warnings) = parse_single_ability(&text, "Stave Off", &["Instant"], &[]);
        assert_eq!(root.condition, None, "{text}: {:?}", root.effect);
        for def in sub_chain(&root) {
            assert_eq!(def.condition, None, "{text}: {:?}", def.effect);
        }
        assert!(
            root.effect
                .unimplemented_description()
                .is_some_and(|fragment| nom_primitives::scan_contains(fragment, condition)),
            "the gated instruction must be an explicit gap: {:?} {warnings:?}",
            root.effect
        );
    }

    /// CR 602.2 + CR 608.2c: an activated ability's effect resolves as that
    /// ability's root, so its entry point proves the root and the suffix binds
    /// on it through full parsing. Synthetic text; nearest printed cards:
    /// Skulking Killer (the zero-count condition) and Coastal Wizard (a
    /// tap-activated targeted instruction).
    #[test]
    fn target_controller_suffix_on_an_activated_ability_binds() {
        let effect = "Destroy target artifact";
        let condition = "its controller controls no creatures";
        let text = format!("{{T}}: {effect} if {condition}.");
        let parsed = parse_oracle_text(&text, "Synthetic", &[], &["Creature".to_owned()], &[]);
        assert!(
            parsed.parse_warnings.is_empty(),
            "{:?}",
            parsed.parse_warnings
        );
        let [root] = parsed.abilities.as_slice() else {
            panic!("expected one activated ability, got {:?}", parsed.abilities);
        };
        assert_eq!(root.kind, AbilityKind::Activated);
        assert!(
            matches!(*root.effect, Effect::Destroy { .. }),
            "{:?}",
            root.effect
        );
        let (seam, _, _) = full_strip(effect, condition);
        assert!(seam.is_some(), "reach guard: the strip binds at a root");
        assert_eq!(root.condition, seam);
    }

    /// CR 608.2c: the resolved-root proof is consumed by the parse it is handed
    /// to, so no chain parsed afterwards on the same context (or a clone of it)
    /// inherits it. Two take points:
    /// - the chain body takes it on entry (an ordinary instruction);
    /// - the ability entry point holds it back from the recognizers that run
    ///   before the chain body, so one that returns early leaves it consumed.
    ///   Booster Tutor's printed "Open a sealed Magic booster pack, reveal the
    ///   cards, and put one of them into your hand." is such a recognizer.
    #[test]
    fn resolved_root_proof_is_consumed_by_the_parse_it_is_handed_to() {
        let proven = || ParseContext {
            resolved_chain_root: ResolvedChainRoot::Proven,
            ..Default::default()
        };

        let mut ctx = proven();
        let _ = crate::parser::oracle_effect::parse_effect_chain_ir_ability_root(
            "Destroy target artifact",
            AbilityKind::Spell,
            &mut ctx,
        );
        assert_eq!(ctx.resolved_chain_root, ResolvedChainRoot::Unproven);

        let booster = "Open a sealed Magic booster pack, reveal the cards, and put one of them \
                       into your hand.";
        let mut ctx = proven();
        let ir = crate::parser::oracle_effect::parse_ability_ir_with_context(
            booster,
            AbilityKind::Spell,
            &mut ctx,
        );
        assert!(
            matches!(
                *crate::parser::oracle_effect::lower_ability_ir(&ir).effect,
                Effect::OpenBoosterPack { .. }
            ),
            "reach guard: the booster recognizer returns before the chain body"
        );
        assert_eq!(ctx.resolved_chain_root, ResolvedChainRoot::Unproven);
    }

    /// CR 700.2 + CR 608.2c: every mode of a modal body is
    /// declined. The engine appends each later chosen mode to the earlier one as
    /// a sub-ability and evaluates its gate against the earlier mode's node, so
    /// "Choose two" with a tapped creature in mode 1 would read that creature's
    /// controller. Mode bodies are parsed without a resolved-root proof, which
    /// is what declines them here; the chunk loop's `BodyScope::ModalMode` arm
    /// is a backstop this test does not isolate. Synthetic text; the gated mode
    /// is Skulking Killer's printed instruction and the nearest printed modal
    /// shape is any "Choose two" spell whose modes each target.
    #[test]
    fn target_controller_suffix_in_a_mode_is_an_explicit_gap() {
        let condition = "that opponent controls no other creatures";
        let gated_effect = "Target creature an opponent controls gets -2/-2 until end of turn";
        assert_full_strip_binds(gated_effect, condition);
        let text = format!(
            "Choose two \u{2014}\n\u{2022} Tap target creature.\n\u{2022} {gated_effect} if \
             {condition}."
        );
        let parsed = parse_oracle_text(&text, "Synthetic", &[], &["Instant".to_owned()], &[]);
        let modal = parsed
            .modal
            .as_ref()
            .expect("reach guard: the text is modal");
        assert_eq!(
            (modal.min_choices, modal.max_choices, modal.mode_count),
            (2, 2, 2)
        );
        let [tap, _gated] = parsed.abilities.as_slice() else {
            panic!("expected one ability per mode, got {:?}", parsed.abilities);
        };
        assert!(
            tap.effect
                .target_filter()
                .is_some_and(|filter| !filter.is_context_ref()),
            "reach guard: the first mode declares its own target: {:?}",
            tap.effect
        );
        assert_suffix_is_explicit_gap(&parsed, condition);
    }

    /// CR 608.2d + CR 107.4 + CR 202.1: Omnath, Locus of All — "you may reveal
    /// that card if it has three or more colored mana symbols in its mana cost"
    /// re-homes the eligibility check as a `QuantityCheck` (GE) over the target's
    /// colored-mana-symbol count (`color: None`), and the optional-reveal effect
    /// text is stripped. The recognizer must run BEFORE the rehomeable bail since
    /// "it has " is in NON_REHOMEABLE_CONDITION_PREFIXES.
    #[test]
    fn parse_colored_mana_symbol_count_condition_rehomes_eligibility() {
        let cond = parse_colored_mana_symbol_count_target_condition(
            "it has three or more colored mana symbols in its mana cost",
        )
        .expect("should parse the colored-mana-symbol eligibility condition");
        assert_eq!(
            cond,
            AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ManaSymbolsInManaCost {
                        scope: ObjectScope::Target,
                        color: None,
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 3 },
            }
        );

        let (cond, text) = strip_suffix_conditional(
            "You may reveal that card if it has three or more colored mana symbols in its mana cost",
            &mut ParseContext::default(),
        );
        assert_eq!(text, "You may reveal that card");
        assert!(matches!(
            cond,
            Some(AbilityCondition::QuantityCheck {
                comparator: Comparator::GE,
                ..
            })
        ));

        // Negative: a different number still parses (typed comparator/count axis),
        // and an unrelated "it has" predicate does not falsely match.
        assert!(parse_colored_mana_symbol_count_target_condition("it has flying").is_none());
    }

    #[test]
    fn parse_was_kicked_suffix_condition_on_counter() {
        let (cond, text) = strip_suffix_conditional(
            "Counter target spell if it was kicked",
            &mut ParseContext::default(),
        );
        assert_eq!(text, "Counter target spell");
        assert_eq!(cond, Some(AbilityCondition::additional_cost_paid_any()));
    }

    #[test]
    fn parse_mana_spent_vs_mana_value_target_condition_reads_ability_target_mana() {
        let cond = parse_mana_spent_vs_mana_value_target_condition_text(
            "the amount of mana spent to cast that spell was less than its mana value",
        )
        .expect("should parse target mana-spent comparison");
        assert!(matches!(
            cond,
            AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ManaSpentToCast {
                        scope: CastManaObjectScope::AbilityTarget,
                        metric: CastManaSpentMetric::Total,
                    },
                },
                comparator: Comparator::LT,
                rhs: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectManaValue {
                        scope: ObjectScope::Target,
                    },
                },
            }
        ));

        let (cond, text) = strip_leading_general_conditional(
            "If the amount of mana spent to cast that spell was less than its mana value, you draw a card.",
            &mut ParseContext::default(),
        );
        assert_eq!(text, "you draw a card.");
        assert!(matches!(cond, Some(AbilityCondition::QuantityCheck { .. })));
    }

    /// CR 508.1a: filtered attack-history condition — "you attacked with <X>"
    /// resolves to a QuantityCheck over the (optionally filtered) AttackedThisTurn
    /// count. Covers the count, commander, and self-reference forms.
    #[test]
    fn attacked_with_filter_condition_forms() {
        // Count form: "three or more creatures" → unfiltered, GE 3.
        assert_eq!(
            parse_attacked_with_filter_condition("you attacked with three or more creatures"),
            Some(AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::AttackedThisTurn {
                        scope: CountScope::Controller,
                        filter: None,
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 3 },
            })
        );
        // Commander form → IsCommander filter, GE 1.
        let cmdr = parse_attacked_with_filter_condition("you attacked with a commander");
        assert!(matches!(
            cmdr,
            Some(AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::AttackedThisTurn {
                        scope: CountScope::Controller,
                        filter: Some(TargetFilter::Typed(ref tf)),
                    },
                },
                ..
            }) if tf.properties.contains(&FilterProp::IsCommander)
        ));
        // Self-reference (Goblin Researcher) → SelfRef filter.
        assert!(matches!(
            parse_attacked_with_filter_condition("you attacked with ~"),
            Some(AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::AttackedThisTurn {
                        scope: CountScope::Controller,
                        filter: Some(TargetFilter::SelfRef),
                    },
                },
                ..
            })
        ));
    }

    /// Assert a condition is a (possibly `Not`-wrapped) `TargetMatchesFilter`
    /// over a creature `TypedFilter` carrying `FilterProp::AttackedThisTurn`
    /// with `use_lki: false`. Returns whether the condition was negated, so the
    /// caller distinguishes the Aggression (negated) and Berserk (positive)
    /// shapes. Mirrors the structural assertions in
    /// `attacked_with_filter_condition_forms`.
    fn assert_attacked_this_turn_target_match(cond: &AbilityCondition) -> bool {
        let (inner, negated) = match cond {
            AbilityCondition::Not { condition } => (condition.as_ref(), true),
            other => (other, false),
        };
        match inner {
            AbilityCondition::TargetMatchesFilter {
                filter: TargetFilter::Typed(tf),
                use_lki,
                ..
            } => {
                assert!(
                    !use_lki,
                    "attacked-this-turn gate must use current state, not LKI (CR 400.7)"
                );
                assert!(
                    tf.type_filters.contains(&TypeFilter::Creature),
                    "filter must be a creature TypedFilter, got {tf:?}"
                );
                assert!(
                    tf.properties
                        .iter()
                        .any(|p| matches!(p, FilterProp::AttackedThisTurn { .. })),
                    "filter must carry AttackedThisTurn, got {tf:?}"
                );
            }
            other => panic!("expected TargetMatchesFilter, got {other:?}"),
        }
        negated
    }

    /// CR 508.1a + CR 603.4: Aggression's end-step trigger — "destroy that
    /// creature if it didn't attack this turn" — peels the trailing-if into a
    /// `Not(TargetMatchesFilter{ creature + AttackedThisTurn })` gate, leaving
    /// the bare "destroy that creature" effect. Reverting the dispatch arm makes
    /// this `cond` `None`, failing the `expect`.
    #[test]
    fn target_attacked_this_turn_condition_aggression_negated() {
        let (cond, text) = strip_suffix_conditional(
            "destroy that creature if it didn't attack this turn",
            &mut ParseContext::default(),
        );
        assert_eq!(text, "destroy that creature");
        let cond = cond.expect("Aggression trailing-if must extract a combat-history gate");
        assert!(
            assert_attacked_this_turn_target_match(&cond),
            "Aggression's 'didn't attack' form must be Not-wrapped"
        );
    }

    /// CR 508.1a + CR 603.7: Berserk's delayed end-step trigger — "destroy that
    /// creature if it attacked this turn" — must produce the positive (NOT
    /// `Not`-wrapped) `TargetMatchesFilter{ creature + AttackedThisTurn }` so the
    /// drawback only fires when the creature actually attacked.
    #[test]
    fn target_attacked_this_turn_condition_berserk_positive() {
        let (cond, text) = strip_suffix_conditional(
            "destroy that creature if it attacked this turn",
            &mut ParseContext::default(),
        );
        assert_eq!(text, "destroy that creature");
        let cond = cond.expect("Berserk trailing-if must extract a combat-history gate");
        assert!(
            !assert_attacked_this_turn_target_match(&cond),
            "Berserk's 'attacked' form must NOT be Not-wrapped"
        );
    }

    /// No-regression: the controller-scoped "you attacked this turn" form must
    /// stay on the controller path and never reach the anaphoric arm — the
    /// anaphoric subject parser cannot match "you".
    #[test]
    fn target_attacked_this_turn_does_not_swallow_controller_form() {
        assert!(
            parse_target_attacked_this_turn_condition_text("you attacked this turn").is_none(),
            "controller-scoped 'you attacked this turn' must not match the anaphoric gate"
        );
    }

    /// CR 608.2c + CR 201.2: Amareth pattern is now a typed
    /// `ObjectsShareQuality` condition — the structural fallback must NOT strip
    /// the head. Issue #2921.
    #[test]
    fn objects_share_quality_condition_parses_amareth_pattern() {
        let input = "it shares a card type with that permanent";
        let condition = try_nom_condition_as_ability_condition(input, &mut ParseContext::default());
        assert_eq!(
            condition,
            Some(AbilityCondition::ObjectsShareQuality {
                subject: TargetFilter::LastRevealed,
                reference: TargetFilter::TriggeringSource,
                quality: crate::types::ability::SharedQuality::CardType,
            })
        );
    }

    /// CR 608.2c + CR 608.2d: When the leading `If <X>, ` has no typed
    /// recognizer AND the body begins with `"you may "`, the structural
    /// fallback strips the head so the inner optional choice can be peeled
    /// downstream. Issue #2277 — Tithe pattern (still unrepresented).
    #[test]
    fn strip_unrecognized_conditional_head_fires_on_optional_body() {
        let input = "If target opponent controls more lands than you, you may search \
                     your library for an additional Plains card";
        let stripped = strip_unrecognized_conditional_head_when_body_optional(input);
        assert_eq!(
            stripped,
            "you may search your library for an additional Plains card"
        );
    }

    /// CR 608.2c: Mandatory-body guard — when the body does NOT begin with
    /// `"you may "`, the function MUST be a no-op so a mandatory effect is
    /// never silently un-conditioned. Issue #2277 regression.
    #[test]
    fn strip_unrecognized_conditional_head_noop_on_mandatory_body() {
        let input = "If you control a creature, draw a card";
        let stripped = strip_unrecognized_conditional_head_when_body_optional(input);
        assert_eq!(stripped, input);
    }

    /// No-If-head guard — when there is no leading conditional at all, the
    /// function MUST return the text unchanged.
    #[test]
    fn strip_unrecognized_conditional_head_noop_on_no_if_head() {
        let input = "You may search your library for a card";
        let stripped = strip_unrecognized_conditional_head_when_body_optional(input);
        assert_eq!(stripped, input);
    }

    /// CR 603.12: After refactoring `strip_if_you_do_conditional` to delegate to
    /// the shared `parse_reflexive_conditional_connector` combinator, all eight
    /// reflexive connectors must still strip to the same `(condition, rest)`.
    #[test]
    fn strip_if_you_do_conditional_reflexive_connectors_unchanged() {
        let effect = AbilityCondition::effect_performed();
        let not_effect = AbilityCondition::Not {
            condition: Box::new(AbilityCondition::effect_performed()),
        };
        let cases: &[(&str, Option<AbilityCondition>)] = &[
            (
                "when you do, draw a card",
                Some(AbilityCondition::WhenYouDo),
            ),
            ("if a player does, draw a card", Some(effect.clone())),
            ("if they do, draw a card", Some(effect.clone())),
            ("if that player does, draw a card", Some(effect.clone())),
            ("if the player does, draw a card", Some(effect.clone())),
            (
                "if that player doesn't, draw a card",
                Some(not_effect.clone()),
            ),
            (
                "if the player doesn't, draw a card",
                Some(not_effect.clone()),
            ),
            ("if they don't, draw a card", Some(not_effect.clone())),
            ("if you do, draw a card", Some(effect.clone())),
        ];
        for (input, expected) in cases {
            let (condition, rest) = strip_if_you_do_conditional(input);
            assert_eq!(&condition, expected, "condition mismatch for {input:?}");
            assert_eq!(rest, "draw a card", "rest mismatch for {input:?}");
        }
    }

    #[test]
    fn reflexive_connector_defers_an_unrecognized_following_guard() {
        let text = "When you do, if the moon is blue, draw a card";
        let stripped = strip_if_you_do_conditional_with_context(text, &mut ParseContext::default());

        let ReflexiveConditionalStrip::DeferredWhenYouDoGuard {
            condition,
            remainder,
            ..
        } = stripped
        else {
            panic!("an unsupported guard must stay distinct from a bare reflexive marker");
        };
        assert_eq!(condition, AbilityCondition::WhenYouDo);
        assert_eq!(remainder, "if the moon is blue, draw a card");
    }

    #[test]
    fn reflexive_connector_defers_a_specialized_card_type_guard() {
        let text = "When you do, if a creature card is revealed this way, draw a card";
        let stripped = strip_if_you_do_conditional_with_context(text, &mut ParseContext::default());

        let ReflexiveConditionalStrip::DeferredWhenYouDoGuard {
            condition,
            remainder,
            ..
        } = stripped
        else {
            panic!("the specialized card-type guard must remain available to its ordered parser");
        };
        assert_eq!(condition, AbilityCondition::WhenYouDo);
        assert_eq!(
            remainder,
            "if a creature card is revealed this way, draw a card"
        );
    }

    #[test]
    fn difference_expr_composes_unsigned_gap_from_quantity_check() {
        // CR 608.2c: "the difference" back-references the two operands the earlier
        // condition established — class-general over any QuantityCheck.
        let cond = AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::TrackedSetSize,
            },
            comparator: Comparator::LT,
            rhs: QuantityExpr::Fixed { value: 2 },
        };
        assert_eq!(
            difference_expr(&cond),
            Some(QuantityExpr::Difference {
                left: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::TrackedSetSize,
                }),
                right: Box::new(QuantityExpr::Fixed { value: 2 }),
            }),
        );
        // Non-comparison conditions yield None.
        assert_eq!(difference_expr(&AbilityCondition::IsYourTurn), None);
    }

    #[test]
    fn strip_if_you_do_conditional_renegade_reaper_at_least_one_angel() {
        // Issue #477 — Renegade Reaper: the swallowed-clause splitter must
        // recognize the quantified "if at least one Angel card is milled this
        // way" gate and emit `ZoneChangedThisWay { Angel }` on the GainLife
        // sub-ability — not drop it.
        let (condition, body) = strip_if_you_do_conditional(
            "if at least one angel card is milled this way, you gain 4 life",
        );
        assert_eq!(body, "you gain 4 life");
        let Some(AbilityCondition::ZoneChangedThisWay {
            filter,
            destination: None,
            ..
        }) = condition
        else {
            panic!("expected ZoneChangedThisWay condition, got {condition:?}");
        };
        match filter {
            TargetFilter::Typed(TypedFilter { type_filters, .. }) => {
                assert!(
                    type_filters.iter().any(
                        |f| matches!(f, TypeFilter::Subtype(s) if s.eq_ignore_ascii_case("Angel"))
                    ),
                    "expected Subtype Angel, got {type_filters:?}"
                );
            }
            other => panic!("expected Typed Angel filter, got {other:?}"),
        }
    }

    #[test]
    fn strip_if_you_do_conditional_hero_enters_this_way() {
        let (condition, body) = strip_if_you_do_conditional(
            "if a hero enters this way, it enters with an additional +1/+1 counter on it",
        );
        assert_eq!(body, "it enters with an additional +1/+1 counter on it");
        let Some(AbilityCondition::ZoneChangedThisWay {
            filter,
            destination: Some(Zone::Battlefield),
            ..
        }) = condition
        else {
            panic!("expected ZoneChangedThisWay condition, got {condition:?}");
        };
        match filter {
            TargetFilter::Typed(TypedFilter { type_filters, .. }) => {
                assert!(type_filters.iter().any(
                    |f| matches!(f, TypeFilter::Subtype(s) if s.eq_ignore_ascii_case("Hero"))
                ));
            }
            other => panic!("expected Typed Hero filter, got {other:?}"),
        }
    }

    #[test]
    fn strip_if_you_do_conditional_gilgamesh_you_put_equipment_this_way() {
        let (condition, body) = strip_if_you_do_conditional(
            "when you put one or more equipment onto the battlefield this way, you may attach one of them to a samurai you control",
        );
        assert_eq!(body, "you may attach one of them to a samurai you control");
        // CR 603.12: "When … this way" is a reflexive trigger: the `WhenYouDo`
        // creation gate carrying the zone change as its event.
        let condition = condition.expect("the when-head yields a condition");
        assert!(condition.has_when_you_do_marker(), "{condition:?}");
        let Some(AbilityCondition::ZoneChangedThisWay {
            filter,
            destination: Some(Zone::Battlefield),
            ..
        }) = condition.zone_changed_this_way_head().cloned()
        else {
            panic!("expected ZoneChangedThisWay event, got {condition:?}");
        };
        match filter {
            TargetFilter::Typed(TypedFilter { type_filters, .. }) => {
                assert!(type_filters.iter().any(
                    |f| matches!(f, TypeFilter::Subtype(s) if s.eq_ignore_ascii_case("Equipment"))
                ));
            }
            other => panic!("expected Typed Equipment filter, got {other:?}"),
        }
    }

    /// CR 608.2c + CR 400.7j: Spelunking's ETB rider — "If you put a Cave onto
    /// the battlefield this way, you gain 4 life." CR 400.7j lets the rider find
    /// the Cave the preceding put-land instruction moved to the battlefield (a
    /// public zone). The leading `if`
    /// form of the active-voice put-onto-battlefield gate must lower through
    /// `strip_leading_general_conditional` to `ZoneChangedThisWay { Cave }` —
    /// not drop to `condition: null` (which fires the `Condition_If` swallow
    /// detector and marks the whole ETB chain unsupported). Unlocks the
    /// "if you put a [type] onto the battlefield this way, [bonus]" rider class.
    #[test]
    fn leading_you_put_a_cave_onto_battlefield_spelunking() {
        let (condition, body) = strip_leading_general_conditional(
            "If you put a Cave onto the battlefield this way, you gain 4 life.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "you gain 4 life.");
        let Some(AbilityCondition::ZoneChangedThisWay {
            filter,
            destination: Some(Zone::Battlefield),
            ..
        }) = condition
        else {
            panic!("expected ZoneChangedThisWay condition, got {condition:?}");
        };
        match filter {
            TargetFilter::Typed(TypedFilter { type_filters, .. }) => {
                assert!(
                    type_filters.iter().any(
                        |f| matches!(f, TypeFilter::Subtype(s) if s.eq_ignore_ascii_case("Cave"))
                    ),
                    "expected Subtype Cave, got {type_filters:?}"
                );
            }
            other => panic!("expected Typed Cave filter, got {other:?}"),
        }
    }

    /// CR 608.2c: The suffix form of the same active-voice gate — "[effect] if
    /// you put a [type] onto the battlefield this way" — routes through
    /// `parse_outcome_this_way_condition` to the identical `ZoneChangedThisWay`
    /// condition, so leading and trailing phrasings stay in lockstep.
    #[test]
    fn outcome_you_put_a_creature_onto_battlefield_active_voice() {
        let condition =
            parse_outcome_this_way_condition("you put a creature onto the battlefield this way")
                .expect("active-voice put gate must lower to ZoneChangedThisWay");
        let AbilityCondition::ZoneChangedThisWay {
            filter,
            destination: Some(Zone::Battlefield),
            ..
        } = condition
        else {
            panic!("expected ZoneChangedThisWay condition, got {condition:?}");
        };
        match filter {
            TargetFilter::Typed(TypedFilter { type_filters, .. }) => {
                assert!(
                    type_filters
                        .iter()
                        .any(|f| matches!(f, TypeFilter::Creature)),
                    "expected Creature type filter, got {type_filters:?}"
                );
            }
            other => panic!("expected Typed Creature filter, got {other:?}"),
        }
    }

    /// CR 603.12 + CR 701.9a: "When you discard a card this way, [body]" — the
    /// reflexive gate created by a preceding "discard a card" instruction
    /// (Talion's Messenger, The Ancient One). The bare "a card" form parses to a
    /// `TypeFilter::Card` existential filter, mirroring the active-voice
    /// put-onto-battlefield gate. Runtime semantics are covered end-to-end by
    /// `crates/engine/tests/reflexive_discard_this_way.rs`.
    #[test]
    fn strip_if_you_do_conditional_when_you_discard_a_card_this_way() {
        let (condition, body) = strip_if_you_do_conditional(
            "when you discard a card this way, target player mills cards equal to its mana value",
        );
        assert_eq!(body, "target player mills cards equal to its mana value");
        // CR 603.12: "When … this way" is a reflexive trigger: the `WhenYouDo`
        // creation gate carrying the zone change as its event.
        let condition = condition.expect("the when-head yields a condition");
        assert!(condition.has_when_you_do_marker(), "{condition:?}");
        let Some(AbilityCondition::ZoneChangedThisWay {
            filter,
            destination: None,
            ..
        }) = condition.zone_changed_this_way_head().cloned()
        else {
            panic!("expected ZoneChangedThisWay event, got {condition:?}");
        };
        match filter {
            TargetFilter::Typed(TypedFilter { type_filters, .. }) => {
                assert!(
                    type_filters.iter().any(|f| matches!(f, TypeFilter::Card)),
                    "bare 'a card' must yield a Card type filter, got {type_filters:?}"
                );
            }
            other => panic!("expected Typed Card filter, got {other:?}"),
        }
    }

    #[test]
    fn suffix_outcome_this_way_kaya_creature_card_exiled() {
        // Kaya, Orzhov Usurper +1 (PR #2447): "Exile up to two target cards
        // from a single graveyard. You gain 2 life if at least one creature
        // card was exiled this way." The trailing outcome gate must re-home
        // onto the GainLife clause as `ZoneChangedThisWay { creature card }`
        // — never drop to `condition: null` (which triggers the Condition_If
        // swallowed-clause warning).
        let (condition, body) = strip_suffix_conditional(
            "You gain 2 life if at least one creature card was exiled this way.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "You gain 2 life");
        let Some(AbilityCondition::ZoneChangedThisWay {
            filter,
            destination: None,
            ..
        }) = condition
        else {
            panic!("expected ZoneChangedThisWay condition, got {condition:?}");
        };
        let TargetFilter::Typed(TypedFilter { type_filters, .. }) = filter else {
            panic!("expected Typed creature-card filter, got {filter:?}");
        };
        assert!(
            type_filters
                .iter()
                .any(|f| matches!(f, TypeFilter::Creature)),
            "expected Creature type filter, got {type_filters:?}"
        );
    }

    #[test]
    fn parse_outcome_this_way_negated_returns_not() {
        // Build-for-the-class coverage: the suffix gate inherits the
        // combinator's negation flag, so "wasn't exiled this way" maps to
        // `Not { ZoneChangedThisWay { .. } }`.
        let cond = parse_outcome_this_way_condition("a creature card wasn't exiled this way");
        let Some(AbilityCondition::Not { condition }) = cond else {
            panic!("expected Not, got {cond:?}");
        };
        assert!(matches!(
            *condition,
            AbilityCondition::ZoneChangedThisWay { .. }
        ));
    }

    #[test]
    fn if_you_cant_parses_as_not_zone_changed_this_way() {
        // CR 608.2c: "if you can't, draw a card" — the gating condition on the
        // already-parsed `Draw` must be `Not { ZoneChangedThisWay { Any } }` so
        // the draw fires iff the preceding mandatory effect moved nothing.
        for text in ["you can't", "you cannot"] {
            let cond = try_nom_condition_as_ability_condition(text, &mut ParseContext::default());
            assert_eq!(
                cond,
                Some(AbilityCondition::Not {
                    condition: Box::new(AbilityCondition::ZoneChangedThisWay {
                        filter: TargetFilter::Any,
                        destination: None,
                        arrival_controller: None,
                    }),
                }),
                "expected Not {{ ZoneChangedThisWay {{ Any }} }} for {text:?}",
            );
        }
    }

    #[test]
    fn if_they_cant_matches_only_the_whole_condition() {
        // CR 608.2c: third-person "they can't" reads the preceding instruction's
        // outcome like "you can't" — but only as the whole condition.
        let nothing_moved = AbilityCondition::Not {
            condition: Box::new(AbilityCondition::ZoneChangedThisWay {
                filter: TargetFilter::Any,
                destination: None,
                arrival_controller: None,
            }),
        };
        for text in [
            "they can't",
            "they cannot",
            "the player can't",
            "the player cannot",
        ] {
            assert_eq!(
                try_nom_condition_as_ability_condition(text, &mut ParseContext::default()).as_ref(),
                Some(&nothing_moved),
                "{text}"
            );
        }
        for text in ["they can't block", "the player can't block"] {
            assert_eq!(
                try_nom_condition_as_ability_condition(text, &mut ParseContext::default()),
                None,
                "{text}"
            );
        }
    }

    #[test]
    fn leading_that_enchantment_is_aura_checks_zone_change_object() {
        let (condition, body) = strip_leading_general_conditional(
            "If that enchantment is an Aura, you may attach it to the token.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "you may attach it to the token.");

        let Some(AbilityCondition::ZoneChangeObjectMatchesFilter {
            origin: None,
            destination: Zone::Battlefield,
            filter,
        }) = condition
        else {
            panic!("expected zone-change object filter condition, got {condition:?}");
        };
        let TargetFilter::Typed(filter) = filter else {
            panic!("expected typed Aura filter");
        };
        assert!(
            filter
                .type_filters
                .iter()
                .any(|ty| matches!(ty, TypeFilter::Subtype(subtype) if subtype == "Aura")),
            "expected Aura subtype filter, got {:?}",
            filter.type_filters
        );
    }

    #[test]
    fn token_then_conditional_aura_attach_targets_created_token() {
        let def = parse_effect_chain(
            "Create a 2/2 white Cat creature token. If that enchantment is an Aura, you may attach it to the token.",
            AbilityKind::Spell,
        );
        let Effect::Token { .. } = *def.effect else {
            panic!("expected token root, got {:?}", def.effect);
        };
        let attach = def
            .sub_ability
            .expect("expected conditional attach sub-ability");
        let Effect::Attach {
            attachment, target, ..
        } = &*attach.effect
        else {
            panic!("expected attach sub-ability, got {:?}", attach.effect);
        };
        assert_eq!(*attachment, TargetFilter::TriggeringSource);
        assert_eq!(*target, TargetFilter::LastCreated);
        assert!(attach.optional);
        assert!(
            matches!(
                attach.condition,
                Some(AbilityCondition::ZoneChangeObjectMatchesFilter {
                    destination: Zone::Battlefield,
                    ..
                })
            ),
            "expected zone-change object condition, got {:?}",
            attach.condition
        );
    }

    #[test]
    fn leading_its_legendary_checks_parent_target_supertype() {
        let (condition, body) = strip_leading_general_conditional(
            "If it's legendary, gain 3 life.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "gain 3 life.");
        let Some(AbilityCondition::TargetMatchesFilter {
            filter, use_lki, ..
        }) = condition
        else {
            panic!("expected TargetMatchesFilter, got {condition:?}");
        };
        assert!(!use_lki);
        let TargetFilter::Typed(filter) = filter else {
            panic!("expected typed supertype filter");
        };
        assert!(
            filter.properties.iter().any(|prop| matches!(
                prop,
                FilterProp::HasSupertype {
                    value: Supertype::Legendary
                }
            )),
            "expected Legendary supertype filter, got {:?}",
            filter.properties
        );
    }

    #[test]
    fn leading_its_color_checks_parent_target_color() {
        let (condition, body) = strip_leading_general_conditional(
            "If it's red, you may cast it this turn.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "you may cast it this turn.");
        let Some(AbilityCondition::TargetMatchesFilter {
            filter, use_lki, ..
        }) = condition
        else {
            panic!("expected TargetMatchesFilter, got {condition:?}");
        };
        assert!(!use_lki);
        let TargetFilter::Typed(filter) = filter else {
            panic!("expected typed color filter");
        };
        assert!(
            filter.properties.contains(&FilterProp::HasColor {
                color: ManaColor::Red
            }),
            "expected Red color filter, got {:?}",
            filter.properties
        );
    }

    #[test]
    fn green_creature_instead_gate_checks_parent_target_type_and_color() {
        let (condition, body) = strip_card_type_conditional(
            "If it's a green creature, prevent the next 2 damage instead.",
        );
        assert_eq!(body, "prevent the next 2 damage instead.");
        let Some(AbilityCondition::TargetMatchesFilter { filter, .. }) = condition else {
            panic!("expected target-relative color and type condition, got {condition:?}");
        };
        let TargetFilter::Typed(filter) = filter else {
            panic!("expected typed target filter, got {filter:?}");
        };
        assert!(filter.type_filters.contains(&TypeFilter::Creature));
        assert!(filter.properties.contains(&FilterProp::HasColor {
            color: ManaColor::Green
        }));
    }

    #[test]
    fn suffix_its_color_checks_parent_target_color() {
        let (condition, body) = strip_suffix_conditional(
            "Counter target spell if it's blue.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "Counter target spell");
        let Some(AbilityCondition::TargetMatchesFilter {
            filter, use_lki, ..
        }) = condition
        else {
            panic!("expected TargetMatchesFilter, got {condition:?}");
        };
        assert!(!use_lki);
        let TargetFilter::Typed(filter) = filter else {
            panic!("expected typed color filter");
        };
        assert!(
            filter.properties.contains(&FilterProp::HasColor {
                color: ManaColor::Blue
            }),
            "expected Blue color filter, got {:?}",
            filter.properties
        );
    }

    #[test]
    fn leading_this_enchantment_isnt_creature_checks_source_type() {
        let (condition, body) = strip_leading_general_conditional(
            "If this enchantment isn't a creature, it becomes a 3/3 Angel creature with flying.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "it becomes a 3/3 Angel creature with flying.");
        assert!(matches!(
            condition,
            Some(AbilityCondition::Not { condition })
                if matches!(*condition, AbilityCondition::SourceMatchesFilter { .. })
        ));
    }

    /// CR 111.1 + CR 608.2c: the "the token is[n't] a <type>" gate is
    /// parameterized over polarity, not duplicated per spelling. Affirmative is
    /// Yenna, Redtooth Regent ("If the token is an Aura, untap ~, then scry 2");
    /// the negated spellings are Ultron, Artificial Malevolence ("If the token
    /// isn't a creature, it becomes a 2/2 Robot Villain creature in addition to
    /// its other types"). Both read `LastCreated`, so the copy just minted by the
    /// preceding `CopyTokenOf` is the subject — not the ability's chosen target.
    #[test]
    fn the_token_is_type_gate_covers_both_polarities() {
        let existential = |filter: TargetFilter| AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount {
                    filter: TargetFilter::And {
                        filters: vec![TargetFilter::LastCreated, filter],
                    },
                },
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 1 },
        };
        let creature = TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature));

        assert_eq!(
            try_nom_condition_as_ability_condition(
                "the token is a creature",
                &mut ParseContext::default()
            ),
            Some(existential(creature.clone()))
        );
        for negated in ["the token isn't a creature", "the token is not a creature"] {
            assert_eq!(
                try_nom_condition_as_ability_condition(negated, &mut ParseContext::default()),
                Some(AbilityCondition::Not {
                    condition: Box::new(existential(creature.clone()))
                }),
                "negated spelling {negated:?} must wrap the SAME existential in Not"
            );
        }
    }

    /// Issue #4763 — Ultron, Artificial Malevolence. The negated token gate must
    /// survive the leading-conditional split; when it is dropped the 2/2 Robot
    /// Villain override runs unconditionally and overwrites the P/T of a copy
    /// that was already an artifact creature.
    #[test]
    fn leading_the_token_isnt_a_creature_gates_the_becomes_clause() {
        let (condition, body) = strip_leading_general_conditional(
            "If the token isn't a creature, it becomes a 2/2 Robot Villain creature in addition \
             to its other types.",
            &mut ParseContext::default(),
        );
        assert_eq!(
            body,
            "it becomes a 2/2 Robot Villain creature in addition to its other types."
        );
        let Some(AbilityCondition::Not { condition }) = condition else {
            panic!("expected a negated token-type gate, got {condition:?}");
        };
        assert!(
            matches!(
                *condition,
                AbilityCondition::QuantityCheck {
                    lhs: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: TargetFilter::And { ref filters }
                        }
                    },
                    ..
                } if filters.contains(&TargetFilter::LastCreated)
            ),
            "gate must count the just-created token, got {condition:?}"
        );
    }

    /// CR 120.3 + CR 608.2c: The Black Arrow — "If a Dragon is dealt damage this
    /// way, destroy it." The Dragon gate must survive as a condition; dropping it
    /// makes the rider destroy every damaged creature.
    #[test]
    fn leading_dragon_dealt_damage_this_way_gates_the_rider() {
        let (condition, body) = strip_leading_general_conditional(
            "If a Dragon is dealt damage this way, destroy it.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "destroy it.");
        let Some(AbilityCondition::And { conditions }) = condition else {
            panic!("expected a conjunction gate, got {condition:?}");
        };
        // CR 615.1: fully prevented damage means nothing was dealt this way.
        assert!(
            conditions.contains(&AbilityCondition::PreviousEffectAmount {
                comparator: Comparator::GT,
                rhs: QuantityExpr::Fixed { value: 0 },
                channel: DamageChannel::Total,
            })
        );
        // Guards the `TargetMatchesFilter` fallback to the triggering source.
        assert!(conditions.contains(&AbilityCondition::HasObjectTarget));
        // CR 704.3 + CR 400.7: present tense, not LKI — SBAs have not run yet.
        assert!(
            conditions.iter().any(|condition| matches!(
                condition,
                AbilityCondition::TargetMatchesFilter {
                    filter: TargetFilter::Typed(filter),
                    use_lki: false,
                    subject_slot: None,
                    subject: ObjectScope::Target
                } if filter.type_filters.iter().any(
                    |f| matches!(f, TypeFilter::Subtype(s) if s.eq_ignore_ascii_case("Dragon"))
                )
            )),
            "expected a Dragon recipient filter, got {conditions:?}"
        );
    }

    /// The gate is parameterized over the recipient noun and independent of the
    /// rider body — it is a condition production, not a per-card carve-out.
    #[test]
    fn leading_dealt_damage_this_way_covers_the_recipient_class() {
        for (text, expected_body) in [
            (
                "If a creature is dealt damage this way, exile it.",
                "exile it.",
            ),
            (
                "If an artifact creature is dealt damage this way, destroy it.",
                "destroy it.",
            ),
            (
                "If a permanent is dealt damage this way, scry 1.",
                "scry 1.",
            ),
        ] {
            let (condition, body) =
                strip_leading_general_conditional(text, &mut ParseContext::default());
            assert_eq!(body, expected_body, "{text:?}");
            assert!(
                matches!(condition, Some(AbilityCondition::And { .. })),
                "{text:?} must produce a gated rider, got {condition:?}"
            );
        }
    }

    /// The player arm keeps its own lowering (negated permanent match) and is not
    /// claimed by the typed arm — Play with Fire's AST must be unchanged.
    #[test]
    fn player_dealt_damage_this_way_keeps_the_negated_permanent_shape() {
        let condition =
            parse_previous_effect_player_damage_condition("a player is dealt damage this way")
                .expect("the player recipient must still lower");
        let AbilityCondition::And { conditions } = condition else {
            panic!("expected a conjunction gate");
        };
        assert!(conditions.iter().any(|condition| matches!(
            condition,
            AbilityCondition::Not { condition }
                if matches!(condition.as_ref(), AbilityCondition::TargetMatchesFilter {
                    filter: TargetFilter::Typed(filter),
                    use_lki: true,
                    ..
                } if filter.type_filters == vec![TypeFilter::Permanent])
        )));
        assert!(
            parse_previous_effect_typed_damage_recipient_condition(
                "a player is dealt damage this way"
            )
            .is_none(),
            "the typed arm must not claim the player recipient"
        );
    }

    /// The `excess` channel is the lexically more specific sibling and keeps its
    /// clause; the plain-damage arm must not shadow it.
    #[test]
    fn excess_damage_this_way_still_lowers_to_the_excess_channel() {
        let (condition, body) = strip_leading_general_conditional(
            "If a creature is dealt excess damage this way, draw a card.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "draw a card.");
        assert_eq!(
            condition,
            Some(AbilityCondition::PreviousEffectAmount {
                comparator: Comparator::GT,
                rhs: QuantityExpr::Fixed { value: 0 },
                channel: DamageChannel::Excess,
            })
        );
    }

    #[test]
    fn leading_you_win_maps_to_event_outcome_won() {
        let (condition, body) = strip_leading_general_conditional(
            "If you win, put a +1/+1 counter on this creature.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "put a +1/+1 counter on this creature.");
        assert_eq!(condition, Some(AbilityCondition::EventOutcomeWon));
    }

    #[test]
    fn leading_you_dont_maps_to_not_if_you_do() {
        let (condition, body) = strip_leading_general_conditional(
            "If you didn't put a card into your hand this way, draw a card.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "draw a card.");
        assert_eq!(
            condition,
            Some(AbilityCondition::Not {
                condition: Box::new(AbilityCondition::effect_performed())
            })
        );
    }

    #[test]
    fn strip_superlative_target_conditional_least_power() {
        use crate::types::ability::{AggregateFunction, ObjectProperty};

        let (condition, body) = strip_superlative_target_conditional(
            "Destroy target creature if it has the least power among creatures.",
        );
        assert_eq!(body, "Destroy target creature");
        let Some(AbilityCondition::QuantityCheck {
            lhs,
            comparator,
            rhs,
        }) = condition
        else {
            panic!("expected QuantityCheck, got {condition:?}");
        };
        assert_eq!(comparator, Comparator::LE);
        assert_eq!(
            lhs,
            QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::Target,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                }
            }
        );
        assert_eq!(
            rhs,
            QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(
                    crate::types::ability::PropertyAggregate::new(
                        AggregateFunction::Min,
                        ObjectProperty::Power,
                        crate::types::ability::CardTypeSetSource::Objects {
                            filter: TargetFilter::Typed(TypedFilter::creature())
                        }
                    )
                    .expect("statically valid property aggregate")
                )
            }
        );
    }

    /// CR 608.2c: Wretched Banquet's spell-target gate carries a redundant
    /// "or is tied for least power" tail before "among <filter>". In the
    /// spell-target superlative form the target is itself part of the aggregate
    /// population, so the comparison is already non-strict (LE for "least") and
    /// the tail adds nothing — it must be consumed, not swallowed. The trailing
    /// "on the battlefield" zone qualifier is folded into the aggregate filter.
    #[test]
    fn strip_superlative_target_conditional_least_power_or_tied_for_least() {
        use crate::types::ability::{AggregateFunction, ObjectProperty};

        let (condition, body) = strip_superlative_target_conditional(
            "Destroy target creature if it has the least power or is tied for least power among creatures on the battlefield.",
        );
        assert_eq!(body, "Destroy target creature");
        let Some(AbilityCondition::QuantityCheck {
            lhs,
            comparator,
            rhs,
        }) = condition
        else {
            panic!("expected QuantityCheck, got {condition:?}");
        };
        // "least ... or is tied for least" stays a non-strict comparison.
        assert_eq!(comparator, Comparator::LE);
        assert_eq!(
            lhs,
            QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::Target,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                }
            }
        );
        let QuantityExpr::Ref {
            qty: QuantityRef::PropertyAggregate(aggregate),
        } = rhs
        else {
            panic!("expected Aggregate rhs, got {rhs:?}");
        };
        assert_eq!(aggregate.function(), AggregateFunction::Min);
        assert_eq!(aggregate.property(), ObjectProperty::Power);
        let CardTypeSetSource::Objects { filter } = aggregate.source() else {
            panic!(
                "expected object aggregate source, got {:?}",
                aggregate.source()
            );
        };
        // The "on the battlefield" qualifier rides the aggregate population.
        assert!(
            matches!(filter, TargetFilter::Typed(tf)
            if tf.properties.iter().any(|p| matches!(
                p,
                FilterProp::InZone { zone: Zone::Battlefield }
            ))),
            "aggregate filter should be creatures on the battlefield, got {filter:?}"
        );
    }

    /// CR 608.2c + CR 202.3 + CR 201.2a + CR 208.1: the trailing same-quality
    /// rider lowers to `ObjectsShareQuality` across the quality axis (name, mana
    /// value, power, toughness) and the reference axis ("the revealed card" →
    /// `LastRevealed`; a cost participle → `CostPaidObject`). "it" is the
    /// instruction's declared target (`ParentTarget`).
    #[test]
    fn strip_same_quality_as_conditional_covers_quality_and_reference_axes() {
        // Each cost participle is read under an activated ability whose only
        // slot-binding cost payment is that participle's kind, so the
        // reference is unambiguous (see the ambiguous-cost test below).
        let cost_ctx = |components: Vec<Vec<CostCategory>>| ParseContext {
            current_ability_cost_components: components,
            ..Default::default()
        };
        let reference_rows = [
            (
                "the revealed card",
                TargetFilter::LastRevealed,
                ParseContext::default(),
            ),
            (
                "the discarded card",
                TargetFilter::CostPaidObject,
                cost_ctx(vec![
                    vec![CostCategory::ManaOnly],
                    vec![CostCategory::Discards],
                ]),
            ),
            (
                "the sacrificed creature",
                TargetFilter::CostPaidObject,
                cost_ctx(vec![
                    vec![CostCategory::ManaOnly],
                    vec![CostCategory::SacrificesPermanent],
                ]),
            ),
        ];
        for (quality_text, quality) in [
            ("name", SharedQuality::Name),
            ("mana value", SharedQuality::ManaValue),
            ("power", SharedQuality::Power),
            ("toughness", SharedQuality::Toughness),
        ] {
            for (reference_text, reference, ctx) in &reference_rows {
                let text = format!(
                    "Counter target spell if it has the same {quality_text} as {reference_text}."
                );
                let (condition, body) = strip_same_quality_as_conditional(&text, ctx);
                assert_eq!(body, "Counter target spell", "{text}");
                assert_eq!(
                    condition,
                    Some(AbilityCondition::ObjectsShareQuality {
                        subject: TargetFilter::ParentTarget,
                        reference: reference.clone(),
                        quality: quality.clone(),
                    }),
                    "{text}"
                );
            }
        }
    }

    /// CR 608.2k: "the exiled card" names the cost-paid object only when the
    /// ability has an exile cost. Reach guard for the no-exile-cost decline.
    /// The context is a lone non-self exile cost ("Exile a card from your
    /// graveyard"): one `ExilesCards` payment component plus its source zone.
    #[test]
    fn strip_same_quality_as_conditional_exiled_card_with_exile_cost() {
        let ctx = ParseContext {
            current_ability_cost_components: vec![vec![CostCategory::ExilesCards]],
            current_ability_exile_cost_zone: Some(Zone::Graveyard),
            ..Default::default()
        };
        let (condition, body) = strip_same_quality_as_conditional(
            "Counter target spell if it has the same mana value as the exiled card.",
            &ctx,
        );
        assert_eq!(body, "Counter target spell");
        assert_eq!(
            condition,
            Some(AbilityCondition::ObjectsShareQuality {
                subject: TargetFilter::ParentTarget,
                reference: TargetFilter::CostPaidObject,
                quality: SharedQuality::ManaValue,
            })
        );
    }

    /// CR 608.2k: a cost participle is claimed only when the ability's cost has
    /// exactly one slot-binding payment component and it is the participle's
    /// kind. `CostPaidObject` reads one cost-paid slot that every
    /// object-referencing cost payment (sacrifice, exile, reveal, remove
    /// counters, ...) overwrites, so with another such payment beside it —
    /// even a second payment of the same kind ("Sacrifice a creature,
    /// Sacrifice an enchantment") — the reference is ambiguous and the rider is
    /// declined, text unchanged. A `OneOf` choice contributes every branch's
    /// payments ("discard or sacrifice"; a branch that sacrifices twice), and
    /// one component with two slot-binding kinds (behold-and-exile) is
    /// ambiguous too, so both are declined. Costs that reference no object (mana, tap self, life) do not make it
    /// ambiguous. Each decline is paired with the same participle claimed
    /// under a cost with one payment of its own kind, and "the revealed card"
    /// stays claimed under every ambiguous context.
    #[test]
    fn strip_same_quality_as_conditional_ambiguous_cost_paid_reference_declines() {
        let cost_ctx =
            |components: Vec<Vec<CostCategory>>, exile_cost_zone: Option<Zone>| ParseContext {
                current_ability_cost_components: components,
                current_ability_exile_cost_zone: exile_cost_zone,
                ..Default::default()
            };
        let rider = |reference_text: &str| {
            format!("Counter target spell if it has the same mana value as {reference_text}.")
        };
        let claimed = Some(AbilityCondition::ObjectsShareQuality {
            subject: TargetFilter::ParentTarget,
            reference: TargetFilter::CostPaidObject,
            quality: SharedQuality::ManaValue,
        });

        let discard_and_sacrifice = cost_ctx(
            vec![
                vec![CostCategory::ManaOnly],
                vec![CostCategory::Discards],
                vec![CostCategory::SacrificesPermanent],
            ],
            None,
        );
        let discard_and_exile = cost_ctx(
            vec![
                vec![CostCategory::Discards],
                vec![CostCategory::ExilesCards],
            ],
            Some(Zone::Graveyard),
        );
        let discard_and_reveal = cost_ctx(
            vec![
                vec![CostCategory::ManaOnly],
                vec![CostCategory::Discards],
                vec![CostCategory::Reveals],
            ],
            None,
        );
        let discard_and_remove_counters = cost_ctx(
            vec![
                vec![CostCategory::Discards],
                vec![CostCategory::RemovesCounters],
            ],
            None,
        );
        // An exile-self cost is `ExilesCards` with no non-self exile zone: it
        // still binds the slot beside a discard, and it is not an exile cost
        // "the exiled card" can name.
        let discard_and_exile_self = cost_ctx(
            vec![
                vec![CostCategory::ExilesCards],
                vec![CostCategory::Discards],
            ],
            None,
        );
        // Two payments of the same kind: `AbilityCost::categories()` collapses
        // them to one category, but each payment overwrites the one cost-paid
        // slot, so the participle has two candidate referents.
        let two_discards = cost_ctx(
            vec![vec![CostCategory::Discards], vec![CostCategory::Discards]],
            None,
        );
        let two_sacrifices = cost_ctx(
            vec![
                vec![CostCategory::ManaOnly],
                vec![CostCategory::SacrificesPermanent],
                vec![CostCategory::SacrificesPermanent],
            ],
            None,
        );
        // Two exile payments, at least one non-self (an exile-self cost beside
        // "Exile a card from your graveyard", or two graveyard exiles).
        let two_exiles = cost_ctx(
            vec![
                vec![CostCategory::ExilesCards],
                vec![CostCategory::ExilesCards],
            ],
            Some(Zone::Graveyard),
        );
        // "Discard a card or sacrifice a creature": a `OneOf` contributes each
        // branch's payment, since either may be the one paid.
        let discard_or_sacrifice = cost_ctx(
            vec![
                vec![CostCategory::Discards],
                vec![CostCategory::SacrificesPermanent],
            ],
            None,
        );
        // "Sacrifice a creature, Sacrifice an artifact or {R}, {T}": the
        // sacrifice branch pays two sacrifices into the one cost-paid slot.
        let two_sacrifices_or_mana = cost_ctx(
            vec![
                vec![CostCategory::SacrificesPermanent],
                vec![CostCategory::SacrificesPermanent],
                vec![CostCategory::ManaOnly],
                vec![CostCategory::TapsSelf],
            ],
            None,
        );
        // One payment component with two slot-binding kinds (a behold cost
        // that exiles the beheld card both reveals and exiles).
        let reveal_and_exile_component = cost_ctx(
            vec![vec![CostCategory::Reveals, CostCategory::ExilesCards]],
            Some(Zone::Graveyard),
        );
        let ambiguous = [
            &discard_and_sacrifice,
            &discard_and_exile,
            &discard_and_reveal,
            &discard_and_remove_counters,
            &discard_and_exile_self,
            &two_discards,
            &two_sacrifices,
            &two_exiles,
            &discard_or_sacrifice,
            &two_sacrifices_or_mana,
            &reveal_and_exile_component,
        ];
        let declined = [
            ("the discarded card", &discard_and_sacrifice),
            ("the sacrificed creature", &discard_and_sacrifice),
            ("the discarded card", &discard_and_exile),
            ("the exiled card", &discard_and_exile),
            ("the discarded card", &discard_and_reveal),
            ("the discarded card", &discard_and_remove_counters),
            ("the discarded card", &discard_and_exile_self),
            ("the exiled card", &discard_and_exile_self),
            ("the discarded card", &two_discards),
            ("the sacrificed creature", &two_sacrifices),
            ("the exiled card", &two_exiles),
            ("the discarded card", &discard_or_sacrifice),
            ("the sacrificed creature", &discard_or_sacrifice),
            ("the sacrificed creature", &two_sacrifices_or_mana),
            ("the exiled card", &reveal_and_exile_component),
        ];
        for (reference_text, ctx) in declined {
            let text = rider(reference_text);
            let (condition, body) = strip_same_quality_as_conditional(&text, ctx);
            assert_eq!(condition, None, "{text} under an ambiguous cost");
            assert_eq!(body, text);
        }

        // Reach guards: the same predicate is claimed under these contexts
        // when its reference is not a cost participle.
        for ctx in ambiguous {
            let (condition, body) =
                strip_same_quality_as_conditional(&rider("the revealed card"), ctx);
            assert_eq!(body, "Counter target spell");
            assert_eq!(
                condition,
                Some(AbilityCondition::ObjectsShareQuality {
                    subject: TargetFilter::ParentTarget,
                    reference: TargetFilter::LastRevealed,
                    quality: SharedQuality::ManaValue,
                })
            );
        }

        // Paired positives: each participle under a cost with exactly one
        // slot-binding payment, of its own kind. Each differs from a
        // same-kind decline above only in the number of such payments.
        let unambiguous = [
            (
                "the discarded card",
                cost_ctx(
                    vec![vec![CostCategory::ManaOnly], vec![CostCategory::Discards]],
                    None,
                ),
            ),
            (
                "the discarded card",
                cost_ctx(vec![vec![CostCategory::Discards]], None),
            ),
            (
                "the sacrificed creature",
                cost_ctx(
                    vec![
                        vec![CostCategory::ManaOnly],
                        vec![CostCategory::SacrificesPermanent],
                    ],
                    None,
                ),
            ),
            (
                "the exiled card",
                cost_ctx(vec![vec![CostCategory::ExilesCards]], Some(Zone::Graveyard)),
            ),
            (
                "the discarded card",
                cost_ctx(
                    vec![
                        vec![CostCategory::TapsSelf],
                        vec![CostCategory::PaysLife],
                        vec![CostCategory::Discards],
                    ],
                    None,
                ),
            ),
            // "Pay {3} or discard a card": the `OneOf`'s other branch pays
            // only mana, so the discard is the one slot-binding payment.
            (
                "the discarded card",
                cost_ctx(
                    vec![vec![CostCategory::Discards], vec![CostCategory::ManaOnly]],
                    None,
                ),
            ),
            // "Sacrifice a creature or {R}, {T}": one sacrifice across the
            // branches, the pair of `two_sacrifices_or_mana` above.
            (
                "the sacrificed creature",
                cost_ctx(
                    vec![
                        vec![CostCategory::SacrificesPermanent],
                        vec![CostCategory::ManaOnly],
                        vec![CostCategory::TapsSelf],
                    ],
                    None,
                ),
            ),
        ];
        for (reference_text, ctx) in &unambiguous {
            let text = rider(reference_text);
            let (condition, body) = strip_same_quality_as_conditional(&text, ctx);
            assert_eq!(body, "Counter target spell", "{text}");
            assert_eq!(condition, claimed, "{text}");
        }
    }

    /// CR 608.2k + CR 701.9a + CR 701.21a: "the discarded card" / "the
    /// sacrificed creature" name the cost-paid object only when the enclosing
    /// ability's cost discards / sacrifices. With a mana-only cost ("{2}{U}:
    /// Discard a card, then counter target spell if …") the participle is an
    /// effect's action and the rider is declined, text unchanged; a cost with
    /// the other participle's category does not bind it either. The claimed
    /// rows (the participle's own category in scope) are the reach guards for
    /// the declines: the sentence and every other context field are identical.
    #[test]
    fn strip_same_quality_as_conditional_cost_participles_need_their_cost() {
        for (reference_text, category, other_category) in [
            (
                "the discarded card",
                CostCategory::Discards,
                CostCategory::SacrificesPermanent,
            ),
            (
                "the sacrificed creature",
                CostCategory::SacrificesPermanent,
                CostCategory::Discards,
            ),
        ] {
            let text =
                format!("Counter target spell if it has the same mana value as {reference_text}.");
            let cost_ctx = |components: Vec<Vec<CostCategory>>| ParseContext {
                current_ability_cost_components: components,
                ..Default::default()
            };

            let (condition, body) = strip_same_quality_as_conditional(
                &text,
                &cost_ctx(vec![vec![CostCategory::ManaOnly], vec![category]]),
            );
            assert_eq!(body, "Counter target spell", "{text}");
            assert_eq!(
                condition,
                Some(AbilityCondition::ObjectsShareQuality {
                    subject: TargetFilter::ParentTarget,
                    reference: TargetFilter::CostPaidObject,
                    quality: SharedQuality::ManaValue,
                }),
                "{text}"
            );

            for declining_ctx in [
                ParseContext::default(),
                cost_ctx(vec![vec![CostCategory::ManaOnly]]),
                cost_ctx(vec![vec![CostCategory::ManaOnly], vec![other_category]]),
            ] {
                let (condition, body) = strip_same_quality_as_conditional(&text, &declining_ctx);
                assert_eq!(
                    condition, None,
                    "{text} under {:?}",
                    declining_ctx.current_ability_cost_components
                );
                assert_eq!(body, text);
            }
        }
    }

    /// The stripper declines every shape outside the single-object class and
    /// returns the text unchanged. Each decline is paired with a positive
    /// sibling that differs only in the declined axis.
    #[test]
    fn strip_same_quality_as_conditional_declines_outside_the_class() {
        let default_ctx = ParseContext::default();
        // In a trigger even a discard category in scope does not make "the
        // discarded card" a cost participle: `in_trigger` alone declines it.
        let trigger_ctx = ParseContext {
            in_trigger: true,
            current_ability_cost_components: vec![vec![CostCategory::Discards]],
            ..Default::default()
        };
        let declined: [(&str, &ParseContext); 6] = [
            // Multi-valued quality: compared with "shares", not "has the same".
            (
                "Counter target spell if it has the same color as the revealed card.",
                &default_ctx,
            ),
            // Existential reference (Retraced Image, verbatim).
            (
                "Reveal a card in your hand, then put that card onto the battlefield if it has the same name as a permanent.",
                &default_ctx,
            ),
            // Jester's Scepter's effect (verbatim): "that card" is not owned.
            (
                "Counter target spell if it has the same name as that card.",
                &default_ctx,
            ),
            // A triggered ability has no cost to have discarded a card for.
            (
                "Counter target spell if it has the same mana value as the discarded card.",
                &trigger_ctx,
            ),
            // "exiled" is an effect participle without an exile cost.
            (
                "Counter target spell if it has the same mana value as the exiled card.",
                &default_ctx,
            ),
            // No object for "it".
            (
                "Draw a card if it has the same name as the revealed card.",
                &default_ctx,
            ),
        ];
        for (text, ctx) in declined {
            let (condition, body) = strip_same_quality_as_conditional(text, ctx);
            assert_eq!(condition, None, "{text}");
            assert_eq!(body, text, "{text}");
        }

        // Positive siblings (reach guards): the same predicate with "the
        // revealed card" is claimed under both contexts, so each decline above
        // is decided by its declined axis, not an upstream short-circuit.
        for ctx in [&default_ctx, &trigger_ctx] {
            for quality_text in ["name", "mana value"] {
                let text = format!(
                    "Counter target spell if it has the same {quality_text} as the revealed card."
                );
                let (condition, body) = strip_same_quality_as_conditional(&text, ctx);
                assert!(
                    matches!(
                        condition,
                        Some(AbilityCondition::ObjectsShareQuality {
                            subject: TargetFilter::ParentTarget,
                            reference: TargetFilter::LastRevealed,
                            ..
                        })
                    ),
                    "{text}: {condition:?}"
                );
                assert_eq!(body, "Counter target spell", "{text}");
            }
        }
    }

    #[test]
    fn strip_superlative_target_conditional_plural_subject() {
        use crate::types::ability::{AggregateFunction, ObjectProperty};

        let (condition, body) = strip_superlative_target_conditional(
            "Destroy those creatures if they have the greatest toughness among creatures.",
        );
        assert_eq!(body, "Destroy those creatures");
        let Some(AbilityCondition::QuantityCheck {
            comparator, rhs, ..
        }) = condition
        else {
            panic!("expected QuantityCheck, got {condition:?}");
        };
        assert_eq!(comparator, Comparator::GE);
        assert_eq!(
            rhs,
            QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(
                    crate::types::ability::PropertyAggregate::new(
                        AggregateFunction::Max,
                        ObjectProperty::Toughness,
                        crate::types::ability::CardTypeSetSource::Objects {
                            filter: TargetFilter::Typed(TypedFilter::creature())
                        }
                    )
                    .expect("statically valid property aggregate")
                )
            }
        );
    }

    #[test]
    fn dynamic_target_mana_value_suffix_uses_object_count_quantity() {
        let (condition, body) = strip_mana_value_conditional(
            "Put target creature card from an opponent's graveyard onto the battlefield under your control if its mana value is less than or equal to the number of Allies you control.",
        );
        assert_eq!(
            body,
            "Put target creature card from an opponent's graveyard onto the battlefield under your control"
        );
        let Some(AbilityCondition::TargetMatchesFilter {
            filter, use_lki, ..
        }) = condition
        else {
            panic!("expected TargetMatchesFilter, got {condition:?}");
        };
        assert!(!use_lki);
        let TargetFilter::Typed(filter) = filter else {
            panic!("expected typed filter");
        };
        let [FilterProp::Cmc { comparator, value }] = filter.properties.as_slice() else {
            panic!("expected Cmc property, got {:?}", filter.properties);
        };
        assert_eq!(*comparator, Comparator::LE);
        let QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount { filter },
        } = value
        else {
            panic!("expected ObjectCount quantity, got {value:?}");
        };
        let TargetFilter::Typed(filter) = filter else {
            panic!("expected typed object-count filter");
        };
        assert_eq!(filter.controller, Some(ControllerRef::You));
    }

    #[test]
    fn suffix_symbolic_mana_spent_condition_parses_single_color() {
        let (condition, body) = strip_suffix_conditional(
            "Each player loses 1 life for each attacking creature they control if {B} was spent to cast this spell.",
            &mut ParseContext::default(),
        );
        assert_eq!(
            body,
            "Each player loses 1 life for each attacking creature they control"
        );
        assert_eq!(
            condition,
            Some(AbilityCondition::ManaColorSpent {
                color: SpentColor::ManaSymbol {
                    color: ManaColor::Black
                },
                minimum: 1,
            })
        );
    }

    #[test]
    fn suffix_symbolic_mana_spent_condition_parses_mixed_colors() {
        let condition = parse_condition_text("{W}{B} was spent to cast this spell")
            .expect("mixed color spend condition should parse");
        let AbilityCondition::And { conditions } = condition else {
            panic!("expected And condition");
        };
        assert!(conditions.contains(&AbilityCondition::ManaColorSpent {
            color: SpentColor::ManaSymbol {
                color: ManaColor::White
            },
            minimum: 1,
        }));
        assert!(conditions.contains(&AbilityCondition::ManaColorSpent {
            color: SpentColor::ManaSymbol {
                color: ManaColor::Black
            },
            minimum: 1,
        }));
    }

    /// CR 612.2 + CR 107.4: each emitter records how its color was written.
    #[test]
    fn mana_color_spent_emitters_record_word_versus_symbol() {
        let symbol = |color| SpentColor::ManaSymbol { color };
        let spent = |color, minimum| AbilityCondition::ManaColorSpent { color, minimum };

        let (rest, parsed) =
            parse_symbolic_mana_color_spent_condition("{g}{g} was spent to cast ~")
                .expect("the symbolic parser accepts {G}{G}");
        assert_eq!(rest, "");
        assert_eq!(parsed, spent(symbol(ManaColor::Green), 2));

        let (rest, parsed) =
            parse_word_mana_color_spent_condition("at least three red mana was spent to cast ~")
                .expect("the shadowed word parser accepts the Adamant phrasing");
        assert_eq!(rest, "");
        assert_eq!(
            parsed,
            spent(
                SpentColor::ColorWord {
                    color: ManaColor::Red
                },
                3
            )
        );

        assert_eq!(
            parse_condition_text("{G}{U} was spent to cast this spell"),
            Some(AbilityCondition::And {
                conditions: vec![
                    spent(symbol(ManaColor::Green), 1),
                    spent(symbol(ManaColor::Blue), 1),
                ],
            })
        );
    }

    #[test]
    fn suffix_another_filtered_spell_condition_uses_spell_history_quantity() {
        let (condition, body) = strip_suffix_conditional(
            "Target creature you control gets +1/+0 until end of turn if you've cast another instant or sorcery spell this turn.",
            &mut ParseContext::default(),
        );
        assert_eq!(
            body,
            "Target creature you control gets +1/+0 until end of turn"
        );
        let Some(AbilityCondition::QuantityCheck {
            lhs:
                QuantityExpr::Ref {
                    qty:
                        QuantityRef::SpellsCast {
                            scope: crate::types::ability::CountScope::Controller,
                            filter: Some(TargetFilter::Or { filters }),
                            window: crate::types::ability::TurnWindow::ThisTurn,
                        },
                },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 2 },
        }) = condition
        else {
            panic!("expected filtered spell-history quantity condition, got {condition:?}");
        };
        assert!(
            filters.iter().any(|filter| matches!(
                filter,
                TargetFilter::Typed(TypedFilter { type_filters, .. })
                    if type_filters == &vec![TypeFilter::Instant]
            )) && filters.iter().any(|filter| matches!(
                filter,
                TargetFilter::Typed(TypedFilter { type_filters, .. })
                    if type_filters == &vec![TypeFilter::Sorcery]
            ))
        );
    }

    #[test]
    fn suffix_night_condition_uses_day_night_designation() {
        let (condition, body) = strip_suffix_conditional(
            "Target creature you control gets +2/+0 until end of turn if it's night.",
            &mut ParseContext::default(),
        );
        assert_eq!(
            body,
            "Target creature you control gets +2/+0 until end of turn"
        );
        assert_eq!(
            condition,
            Some(AbilityCondition::DayNightIs {
                state: crate::types::game_state_kinds::DayNight::Night
            })
        );
    }

    /// CR 106.3 + CR 601.2h + CR 400.7d: the leading-word Adamant rider now
    /// bridges through `parse_inner_condition` →
    /// `parse_color_mana_spent_threshold` to the canonical generic shape, which
    /// (unlike the legacy `ManaColorSpent`) records the subject anaphora as an
    /// explicit `CastManaObjectScope`. Runtime reading is unchanged:
    /// `QuantityCheck` resolves `ManaSpentToCast { SelfObject, .. }` against the
    /// ability's own source object, exactly as the `ManaColorSpent` arm did.
    #[test]
    fn leading_word_mana_spent_condition_parses_adamant() {
        let (condition, body) = strip_leading_general_conditional(
            "If at least three red mana was spent to cast this spell, it deals 4 damage instead.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "it deals 4 damage instead.");
        assert_eq!(
            condition,
            Some(AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ManaSpentToCast {
                        scope: CastManaObjectScope::SelfObject,
                        metric: CastManaSpentMetric::OfColor {
                            color: ManaType::Red
                        },
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 3 },
            })
        );
    }

    /// CR 400.7d: the "that spell" anaphora on the PRODUCTION path.
    ///
    /// `parse_condition_text`'s leading-word arm
    /// (`parse_word_mana_color_spent_condition`) only ever accepted the
    /// `{this spell, it, them, ~}` subject set and flattened the anaphora away
    /// into a scope-less `ManaColorSpent`. That arm is now shadowed: every
    /// non-test caller reaches `try_nom_condition_as_ability_condition` first,
    /// and its `parse_inner_condition` fall-through recognizes "that spell" and
    /// records it as `CastManaObjectScope::TriggeringSpell`.
    ///
    /// RULING — this is acceptable and strictly more faithful. CR 400.7d
    /// distinguishes reading the payment record of the object the ability is on
    /// from reading that of a referenced spell; the generic shape carries the
    /// distinction, the legacy shape could not. Zero live cards use "that
    /// spell" in this rider today (all 11 leading-word Adamant cards say "this
    /// spell"), so this is a latent capability, not a behavior change. The
    /// runtime `QuantityCheck` reader resolves `TriggeringSpell` through the
    /// trigger event context rather than `ability.source_id`, which is the
    /// correct reading for that phrasing.
    #[test]
    fn leading_word_mana_spent_condition_records_that_spell_anaphora() {
        let condition = try_nom_condition_as_ability_condition(
            "at least three white mana was spent to cast that spell",
            &mut ParseContext::default(),
        )
        .expect("the generic grammar must recognize the 'that spell' anaphora");
        assert_eq!(
            condition,
            AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ManaSpentToCast {
                        scope: CastManaObjectScope::TriggeringSpell,
                        metric: CastManaSpentMetric::OfColor {
                            color: ManaType::White
                        },
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 3 },
            }
        );

        // Reach-guard + contrast: "this spell" stays `SelfObject`, so the scope
        // axis is genuinely threaded rather than hardcoded.
        let self_scoped = try_nom_condition_as_ability_condition(
            "at least three white mana was spent to cast this spell",
            &mut ParseContext::default(),
        )
        .expect("the 'this spell' anaphora must still parse");
        assert!(matches!(
            self_scoped,
            AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ManaSpentToCast {
                        scope: CastManaObjectScope::SelfObject,
                        ..
                    },
                },
                ..
            }
        ));
    }

    /// CR 122.1 + CR 608.2c: "there are no counters on ~" round-trips through
    /// the bridge to a `QuantityCheck` against `AnyCountersOnSelf`. Previously
    /// the bridge returned `None` for `CounterMatch::Any`, which silently
    /// dropped the gate and caused effects (Gemstone Mine, depletion lands)
    /// to fire unconditionally.
    #[test]
    fn bridge_has_counters_any_no_counters_yields_any_counters_on_self_eq_zero() {
        let (rest, sc) = parse_inner_condition("there are no counters on ~").unwrap();
        assert_eq!(rest, "");
        assert_eq!(
            sc,
            StaticCondition::HasCounters {
                counters: CounterMatch::Any,
                minimum: 0,
                maximum: Some(0),
            }
        );
        let bridged = static_condition_to_ability_condition(&sc, &mut ParseContext::default())
            .expect(
                "CounterMatch::Any must round-trip — None here is the silent-failure regression",
            );
        match bridged {
            AbilityCondition::QuantityCheck {
                lhs:
                    QuantityExpr::Ref {
                        qty:
                            QuantityRef::CountersOn {
                                scope: ObjectScope::Source,
                                counter_type: None,
                            },
                    },
                comparator: Comparator::EQ,
                rhs: QuantityExpr::Fixed { value: 0 },
            } => {}
            other => panic!("unexpected bridged condition: {other:?}"),
        }
    }

    /// CR 608.2k: a bare-"it" counter gate bridged in a body whose context
    /// explicitly binds the spell anaphor to an established event subject
    /// reads the trigger event's object (Xira's egg gate reads the dying
    /// creature); the same gate in a default context keeps the source
    /// reading.
    #[test]
    fn bridge_has_counters_scopes_it_to_event_subject_when_bound() {
        let sc = StaticCondition::HasCounters {
            counters: CounterMatch::OfType(crate::types::counter::CounterType::Generic(
                "egg".to_string(),
            )),
            minimum: 1,
            maximum: None,
        };
        let mut bound = crate::parser::oracle_ir::context::ParseContext {
            spell_anaphor_binding:
                crate::parser::oracle_ir::context::SpellAnaphorBinding::EventSource,
            subject: Some(crate::types::ability::TargetFilter::ParentTarget),
            ..crate::parser::oracle_ir::context::ParseContext::default()
        };
        let bridged = static_condition_to_ability_condition(&sc, &mut bound).expect("must bridge");
        assert!(
            matches!(
                bridged,
                AbilityCondition::QuantityCheck {
                    lhs: QuantityExpr::Ref {
                        qty: QuantityRef::CountersOn {
                            scope: ObjectScope::EventSource,
                            ..
                        },
                    },
                    ..
                }
            ),
            "event-subject body scopes to the event object, got {bridged:?}",
        );
        let bridged = static_condition_to_ability_condition(
            &sc,
            &mut crate::parser::oracle_ir::context::ParseContext::default(),
        )
        .expect("must bridge");
        assert!(
            matches!(
                bridged,
                AbilityCondition::QuantityCheck {
                    lhs: QuantityExpr::Ref {
                        qty: QuantityRef::CountersOn {
                            scope: ObjectScope::Source,
                            ..
                        },
                    },
                    ..
                }
            ),
            "default body keeps the source reading, got {bridged:?}",
        );
    }

    /// `"~ has a counter on it"` (Demon Wall): minimum=1, maximum=None →
    /// `AnyCountersOnSelf >= 1`.
    #[test]
    fn bridge_has_counters_any_at_least_one_yields_any_counters_on_self_ge_one() {
        let (rest, sc) = parse_inner_condition("~ has a counter on it").unwrap();
        assert_eq!(rest, "");
        let bridged = static_condition_to_ability_condition(&sc, &mut ParseContext::default())
            .expect("must bridge");
        match bridged {
            AbilityCondition::QuantityCheck {
                lhs:
                    QuantityExpr::Ref {
                        qty:
                            QuantityRef::CountersOn {
                                scope: ObjectScope::Source,
                                counter_type: None,
                            },
                    },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 1 },
            } => {}
            other => panic!("unexpected bridged condition: {other:?}"),
        }
    }

    /// Typed-counter case still routes to `CountersOnSelf { counter_type }` —
    /// confirms the shared `counter_threshold_to_condition` helper preserves the
    /// existing behavior for the OfType branch.
    #[test]
    fn bridge_has_counters_typed_yields_counters_on_self() {
        let sc = StaticCondition::HasCounters {
            counters: CounterMatch::OfType(CounterType::Plus1Plus1),
            minimum: 2,
            maximum: None,
        };
        let bridged = static_condition_to_ability_condition(&sc, &mut ParseContext::default())
            .expect("must bridge");
        match bridged {
            AbilityCondition::QuantityCheck {
                lhs:
                    QuantityExpr::Ref {
                        qty:
                            QuantityRef::CountersOn {
                                scope: ObjectScope::Source,
                                counter_type: Some(counter_type),
                            },
                    },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 2 },
            } => assert_eq!(counter_type, CounterType::Plus1Plus1),
            other => panic!("unexpected bridged condition: {other:?}"),
        }
    }

    /// CR 702.33d + CR 608.2c: Plain "if it was kicked, …" emits the
    /// default-shape `AdditionalCostPaid` (variant=None, min_count=1) so the
    /// existing single-bool semantics survive. Regression guard for Gift /
    /// Buyback / Bargain / Evidence and Archangel of Wrath's first trigger.
    #[test]
    fn plain_kicked_emits_default_shape() {
        let (cond, body) =
            strip_additional_cost_conditional("If it was kicked, it deals 2 damage to any target.");
        assert_eq!(cond, Some(AbilityCondition::additional_cost_paid_any()));
        assert_eq!(body, "it deals 2 damage to any target.");
    }

    #[test]
    fn beheld_emits_default_additional_cost_condition() {
        let (cond, body) = strip_additional_cost_conditional("If a Dragon was beheld, surveil 2.");
        assert_eq!(cond, Some(AbilityCondition::additional_cost_paid_any()));
        assert_eq!(body, "surveil 2.");
    }

    /// CR 702.137a + CR 603.4: Rix Maadi Reveler — "If this creature's
    /// spectacle cost was paid, instead [effect]" → CastVariantPaidInstead
    /// { Spectacle }, stripping the leading "instead ".
    #[test]
    fn spectacle_instead_emits_cast_variant_paid_instead() {
        let (cond, body) = strip_additional_cost_conditional(
            "If this creature's spectacle cost was paid, instead discard your hand, then draw three cards.",
        );
        assert_eq!(
            cond,
            Some(AbilityCondition::CastVariantPaidInstead {
                variant: CastVariantPaid::Spectacle,
            })
        );
        assert_eq!(body, "discard your hand, then draw three cards.");
    }

    /// CR 702.117a + CR 603.4: surge "...instead" rider mirrors the spectacle
    /// path — building-block coverage of the parameterized condition over a
    /// second variant.
    #[test]
    fn surge_instead_emits_cast_variant_paid_instead() {
        let (cond, body) = strip_additional_cost_conditional(
            "If its surge cost was paid, instead draw two cards.",
        );
        assert_eq!(
            cond,
            Some(AbilityCondition::CastVariantPaidInstead {
                variant: CastVariantPaid::Surge,
            })
        );
        assert_eq!(body, "draw two cards.");
    }

    /// CR 702.76a: "if its prowl cost was paid, [effect]" — non-"instead"
    /// variant that gates a sub-ability on prowl payment (Latchkey Faerie).
    #[test]
    fn prowl_cost_paid_emits_cast_variant_paid() {
        let (cond, body) =
            strip_additional_cost_conditional("if its prowl cost was paid, draw a card.");
        assert_eq!(
            cond,
            Some(AbilityCondition::CastVariantPaid {
                variant: CastVariantPaid::Prowl,
                subject: ObjectScope::Source,
            })
        );
        assert_eq!(body, "draw a card.");
    }

    /// CR 702.33b + CR 603.4: "if it was kicked twice, …" → min_count = 2.
    /// Archangel of Wrath's second trigger.
    #[test]
    fn kicked_twice_emits_min_count_two() {
        let (cond, body) = strip_additional_cost_conditional(
            "If it was kicked twice, it deals 2 damage to any target.",
        );
        assert_eq!(
            cond,
            Some(AbilityCondition::additional_cost_paid_n_times(2))
        );
        assert_eq!(body, "it deals 2 damage to any target.");
    }

    /// CR 702.33b/c: "if it was kicked three times, …" → min_count = N.
    /// Exercises the `parse_number` English-word path.
    #[test]
    fn kicked_three_times_emits_min_count_three() {
        let (cond, body) =
            strip_additional_cost_conditional("If it was kicked three times, draw a card.");
        assert_eq!(
            cond,
            Some(AbilityCondition::additional_cost_paid_n_times(3))
        );
        assert_eq!(body, "draw a card.");
    }

    /// CR 702.33f: "if it was kicked with its {COST} kicker, …" records the
    /// printed mana cost so synthesis can map it to the positional kicker.
    #[test]
    fn kicked_with_specific_kicker_emits_cost_metadata() {
        let (cond, body) = strip_additional_cost_conditional(
            "If it was kicked with its {2}{U} kicker, target player discards three cards.",
        );
        assert_eq!(
            cond,
            Some(AbilityCondition::additional_cost_paid_kicker_cost(
                parse_kicker_condition_mana_cost("{2}{U}").unwrap()
            ))
        );
        assert_eq!(body, "target player discards three cards.");
    }

    /// Delver of Secrets: instant/sorcery gate on revealed card.
    #[test]
    fn issue_2367_if_instant_or_sorcery_revealed_this_way() {
        let (cond, body) = strip_card_type_conditional(
            "If an instant or sorcery card is revealed this way, transform this creature.",
        );
        assert_eq!(
            cond,
            Some(AbilityCondition::RevealedHasCardType {
                card_types: vec![CoreType::Instant, CoreType::Sorcery],
                additional_filter: None,
                subtype_filter: None,
            })
        );
        assert_eq!(body, "transform this creature.");
    }

    /// CR 701.20a + CR 202.3: issue #8586 — Runo Stromkirk's upkeep gate.
    /// "If a creature card WITH MANA VALUE 6 OR GREATER is revealed this way"
    /// welded `" card"` to `" is revealed this way"` as one `tag()`, leaving no
    /// slot for the postnominal property, so the whole condition was dropped
    /// (`condition: null`) and the Transform ran ungated.
    ///
    /// DISCRIMINATOR: at BASE this head returns `None` and
    /// `strip_card_type_conditional` falls through every sibling head, so `cond`
    /// is `None` and `body` is the entire input — both the `let … else` and the
    /// `body` equality below fail on revert.
    #[test]
    fn issue_8586_revealed_creature_card_with_mana_value_floor() {
        let (cond, body) = strip_card_type_conditional(
            "If a creature card with mana value 6 or greater is revealed this way, transform ~.",
        );
        assert_eq!(body, "transform ~.");
        let Some(AbilityCondition::RevealedHasCardType {
            card_types,
            additional_filter,
            subtype_filter,
        }) = cond
        else {
            panic!("expected RevealedHasCardType, got {cond:?}");
        };
        assert_eq!(card_types, vec![CoreType::Creature]);
        assert_eq!(
            additional_filter,
            Some(FilterProp::Cmc {
                comparator: Comparator::GE,
                value: QuantityExpr::Fixed { value: 6 },
            })
        );
        assert_eq!(subtype_filter, None);
    }

    /// CR 202.3: class evidence, not an issue-#8586 special case — the property
    /// slot is the SHARED `parse_revealed_card_gate_suffix`, so the opposite
    /// comparator arrives through the same head with no extra parser work.
    ///
    /// DISCRIMINATOR: `None` with the whole input as `body` at BASE.
    #[test]
    fn revealed_card_gate_carries_a_mana_value_ceiling_suffix() {
        let (cond, body) = strip_card_type_conditional(
            "If a creature card with mana value 3 or less is revealed this way, draw a card.",
        );
        assert_eq!(body, "draw a card.");
        let Some(AbilityCondition::RevealedHasCardType {
            card_types,
            additional_filter,
            ..
        }) = cond
        else {
            panic!("expected RevealedHasCardType, got {cond:?}");
        };
        assert_eq!(card_types, vec![CoreType::Creature]);
        assert_eq!(
            additional_filter,
            Some(FilterProp::Cmc {
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 3 },
            })
        );
    }

    /// CR 205.3m: class evidence on a SECOND suffix branch — the chosen-type
    /// literal, which lives in `parse_revealed_card_gate_suffix` itself rather
    /// than in `parse_mana_value_suffix`. Together with the two mana-value rows
    /// this proves the slot admits the whole shared cross-product, not one
    /// comparator.
    ///
    /// DISCRIMINATOR: `None` with the whole input as `body` at BASE.
    #[test]
    fn revealed_card_gate_carries_a_chosen_type_suffix() {
        let (cond, body) = strip_card_type_conditional(
            "If a creature card of the chosen type is revealed this way, draw a card.",
        );
        assert_eq!(body, "draw a card.");
        let Some(AbilityCondition::RevealedHasCardType {
            card_types,
            additional_filter,
            ..
        }) = cond
        else {
            panic!("expected RevealedHasCardType, got {cond:?}");
        };
        assert_eq!(card_types, vec![CoreType::Creature]);
        assert_eq!(additional_filter, Some(FilterProp::CHOSEN_CREATURE_TYPE));
    }

    /// CR 701.20a: a bare type leaves no property after the passive
    /// grammar has separated the reveal wording from the description.
    #[test]
    fn revealed_card_gate_without_a_suffix_keeps_additional_filter_none() {
        let (cond, body) =
            strip_card_type_conditional("If a creature card is revealed this way, draw a card.");
        assert_eq!(body, "draw a card.");
        assert_eq!(
            cond,
            Some(AbilityCondition::RevealedHasCardType {
                card_types: vec![CoreType::Creature],
                additional_filter: None,
                subtype_filter: None,
            })
        );
    }

    /// CR 205.3m + CR 608.2c: "that creature is a Mutant, Ninja, or Turtle"
    /// (Turtle Van) → `TargetMatchesFilter` over an `Or` of the three subtypes.
    /// The comma + "or" disjunction is parsed via the shared `parse_type_phrase_folding`
    /// building block, so the condition covers the whole class of multi-subtype
    /// target-anaphoric gates, not just this card.
    #[test]
    fn target_type_membership_subtype_disjunction() {
        // `None` declared object target: an OVERLAP noun is claimed
        // unconditionally, so this keeps asserting today's behavior.
        let cond = parse_target_type_membership_condition_text(
            "that creature is a Mutant, Ninja, or Turtle",
            None,
        );
        let Some(AbilityCondition::TargetMatchesFilter {
            filter, use_lki, ..
        }) = cond
        else {
            panic!("expected TargetMatchesFilter, got {cond:?}");
        };
        assert!(
            !use_lki,
            "present-tense 'is' must read current state, not LKI"
        );
        let TargetFilter::Or { filters } = filter else {
            panic!("expected Or of subtypes, got {filter:?}");
        };
        let subtypes: Vec<String> = filters
            .iter()
            .filter_map(|f| match f {
                TargetFilter::Typed(tf) => tf.type_filters.iter().find_map(|t| match t {
                    TypeFilter::Subtype(s) => Some(s.clone()),
                    _ => None,
                }),
                _ => None,
            })
            .collect();
        assert_eq!(subtypes, vec!["Mutant", "Ninja", "Turtle"]);
    }

    /// CR 400.7 + CR 608.2c: past-tense "that creature was a Goblin" reads LKI.
    #[test]
    fn target_type_membership_past_tense_uses_lki() {
        let cond = parse_target_type_membership_condition_text("that creature was a Goblin", None);
        let Some(AbilityCondition::TargetMatchesFilter { use_lki, .. }) = cond else {
            panic!("expected TargetMatchesFilter, got {cond:?}");
        };
        assert!(use_lki, "past-tense 'was' must use LKI per CR 400.7");
    }

    /// Negated form "that creature isn't a Turtle" wraps in `Not`.
    #[test]
    fn target_type_membership_negated() {
        let cond =
            parse_target_type_membership_condition_text("that creature isn't a Turtle", None);
        let Some(AbilityCondition::Not { condition }) = cond else {
            panic!("expected Not, got {cond:?}");
        };
        assert!(matches!(
            *condition,
            AbilityCondition::TargetMatchesFilter { .. }
        ));
    }

    // ---- present-tense divergent-noun demonstrative routing ----
    //
    // The six DIVERGENT nouns (enchantment/artifact/equipment/aura/land/token)
    // are claimed by this target-anaphor route only under a PRESENT-tense
    // copula whose chain declared an object target that positively names the
    // noun (CR 608.2c + CR 601.2c). Every decline falls through to
    // `parse_zone_change_object_matches_filter_condition` exactly as before.

    /// A `Typed` battlefield slot carrying `type_filters` — the shape a
    /// declared object target has for "target artifact" / "target land".
    fn typed_slot(type_filters: Vec<TypeFilter>) -> TargetFilter {
        TargetFilter::Typed(TypedFilter {
            type_filters,
            ..Default::default()
        })
    }

    /// The shape of Hazel of the Rootbloom's own declared target — "target
    /// token you control": no type filter at all, just `FilterProp::Token`.
    fn token_slot() -> TargetFilter {
        TargetFilter::Typed(TypedFilter {
            controller: Some(ControllerRef::You),
            properties: vec![FilterProp::Token],
            ..Default::default()
        })
    }

    /// CR 111.1 + CR 608.2c: "that token is a Squirrel" is claimed when the
    /// chain declared a token-property target (Hazel of the Rootbloom). A token
    /// is not a card type, so the agreement runs on `FilterProp::Token`.
    #[test]
    fn divergent_noun_token_claims_against_a_token_property_slot() {
        let slot = token_slot();
        let cond =
            parse_target_type_membership_condition_text("that token is a Squirrel", Some(&slot));
        let Some(AbilityCondition::TargetMatchesFilter {
            filter,
            use_lki,
            subject_slot,
            subject: ObjectScope::Target,
        }) = cond
        else {
            panic!("expected TargetMatchesFilter, got {cond:?}");
        };
        assert!(!use_lki, "present-tense 'is' must read current state");
        assert_eq!(
            subject_slot, None,
            "the anaphor names the first object target"
        );
        let TargetFilter::Typed(tf) = &filter else {
            panic!("expected a Typed subtype filter, got {filter:?}");
        };
        assert_eq!(
            tf.type_filters,
            vec![TypeFilter::Subtype("Squirrel".to_string())]
        );
    }

    /// CR 608.2c: an antecedent at a NON-ZERO declared slot still emits
    /// `subject_slot: None` — the paired half of
    /// `oracle_effect::chain_declared_object_target_tests::the_antecedent_at_a_non_zero_declared_slot_is_the_most_recent_declarer`,
    /// which builds the same chain (`destroy target creature` at declared slot
    /// 0, `gain control of target artifact` at slot 1) and proves the walk hands
    /// this gate the SLOT-1 artifact.
    ///
    /// `None` is the correct emission at every index, not a first-slot
    /// shorthand: it resolves the condition node's most-recent chain-propagated
    /// object target (`game::effects::evaluate_condition`'s
    /// `TargetMatchesFilter` arm), and the fail-closed walk guarantees the
    /// antecedent IS that most-recent declarer. `Some(1)` would instead index
    /// the FLATTENED root chain via `resolve_live_parent_slot_from_root`, drop the
    /// `TriggeringSource` fallback that `None` carries, and set
    /// `reads_member_bound` in `game::ability_rw`, refusing batch-T1.
    ///
    /// Revert probe: emit `subject_slot: Some(index)` for a non-zero antecedent
    /// and this assertion fails.
    #[test]
    fn a_non_zero_slot_antecedent_still_emits_no_subject_slot() {
        // The slot-1 antecedent the walk returns for that chain.
        let artifact = typed_slot(vec![TypeFilter::Artifact]);
        let cond = parse_target_type_membership_condition_text(
            "that artifact is an Equipment",
            Some(&artifact),
        );
        let Some(AbilityCondition::TargetMatchesFilter {
            filter,
            use_lki,
            subject_slot,
            subject: ObjectScope::Target,
        }) = cond
        else {
            panic!("expected TargetMatchesFilter, got {cond:?}");
        };
        assert!(!use_lki, "present-tense 'is' must read current state");
        assert_eq!(
            subject_slot, None,
            "a non-zero declared-slot antecedent must STILL emit `None`: it is \
             the chain's most-recent declared object target, which is exactly \
             what `None` resolves",
        );
        let TargetFilter::Typed(tf) = &filter else {
            panic!("expected a Typed subtype filter, got {filter:?}");
        };
        assert_eq!(
            tf.type_filters,
            vec![TypeFilter::Subtype("Equipment".to_string())]
        );
    }

    /// The same text with NO declared object target declines, so the
    /// zone-change-event route keeps it — byte-identically to before the fix.
    #[test]
    fn divergent_noun_declines_without_a_declared_target() {
        assert_eq!(
            parse_target_type_membership_condition_text("that token is a Squirrel", None),
            None,
        );
        assert_eq!(
            parse_target_type_membership_condition_text("that artifact is an Equipment", None),
            None,
        );
        // Paired positives, so the two `None`s above are not a dead instrument:
        // the SAME input text with an agreeing declared slot IS claimed, proving
        // each string reaches the declared-target gate rather than failing
        // upstream in the copula/noun parse.
        assert!(
            matches!(
                parse_target_type_membership_condition_text(
                    "that token is a Squirrel",
                    Some(&token_slot())
                ),
                Some(AbilityCondition::TargetMatchesFilter { .. })
            ),
            "'that token is a Squirrel' must reach the gate and be claimed on an \
             agreeing token-property slot",
        );
        assert!(
            matches!(
                parse_target_type_membership_condition_text(
                    "that artifact is an Equipment",
                    Some(&typed_slot(vec![TypeFilter::Artifact]))
                ),
                Some(AbilityCondition::TargetMatchesFilter { .. })
            ),
            "'that artifact is an Equipment' must reach the gate and be claimed on \
             an agreeing artifact slot",
        );
    }

    /// A declared target that names a DIFFERENT type declines (Jackknight /
    /// Emeria Shepherd / Guardian of Tazeem preservation).
    #[test]
    fn divergent_noun_declines_against_a_disagreeing_slot() {
        let creature = typed_slot(vec![TypeFilter::Creature]);
        assert_eq!(
            parse_target_type_membership_condition_text("that land is an Island", Some(&creature)),
            None,
            "'that land' must not bind to a declared creature target",
        );
        // A token-property slot does not answer a core-type noun either.
        let token = token_slot();
        assert_eq!(
            parse_target_type_membership_condition_text(
                "that artifact is an Equipment",
                Some(&token)
            ),
            None,
        );
        // Paired positives, so the two `None`s above are not a dead instrument:
        // the SAME input texts with AGREEING slots are claimed, so each decline
        // is the agreement conjunct talking, not an upstream parse failure.
        assert!(
            matches!(
                parse_target_type_membership_condition_text(
                    "that land is an Island",
                    Some(&typed_slot(vec![TypeFilter::Land]))
                ),
                Some(AbilityCondition::TargetMatchesFilter { .. })
            ),
            "'that land is an Island' must reach the gate and be claimed on an \
             agreeing land slot",
        );
        assert!(
            matches!(
                parse_target_type_membership_condition_text(
                    "that artifact is an Equipment",
                    Some(&typed_slot(vec![TypeFilter::Artifact]))
                ),
                Some(AbilityCondition::TargetMatchesFilter { .. })
            ),
            "'that artifact is an Equipment' must reach the gate and be claimed on \
             an agreeing artifact slot",
        );
    }

    /// CR 400.1: a bare demonstrative names a battlefield permanent, so a slot
    /// scoped to a non-battlefield zone declines on the ZONE conjunct even when
    /// its type agrees (Emeria Shepherd's graveyard slot).
    #[test]
    fn divergent_noun_declines_against_a_card_zone_slot() {
        let graveyard_land = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Land],
            properties: vec![FilterProp::InZone {
                zone: Zone::Graveyard,
            }],
            ..Default::default()
        });
        assert_eq!(
            parse_target_type_membership_condition_text(
                "that land is a Forest",
                Some(&graveyard_land)
            ),
            None,
            "a graveyard-scoped card slot must not answer a bare demonstrative",
        );
        // Paired positive, so the `None` above is not a dead instrument: the SAME
        // input text with a battlefield-scoped land slot IS claimed, so the
        // decline is the ZONE conjunct talking, not an upstream parse failure.
        assert!(
            matches!(
                parse_target_type_membership_condition_text(
                    "that land is a Forest",
                    Some(&typed_slot(vec![TypeFilter::Land]))
                ),
                Some(AbilityCondition::TargetMatchesFilter { .. })
            ),
            "'that land is a Forest' must reach the gate and be claimed on an \
             unscoped (battlefield) land slot",
        );
    }

    /// **T11 — SHAPE.** The tense conjunct: a PAST-tense divergent-noun gate is
    /// declined by the membership route even when the declared target agrees,
    /// because the zone-change route has no ` was ` arm and its owner is the
    /// `PastNounQuality` surface of `strip_target_supertype_conditional`
    /// (CR 400.7). The owner assertions below pin that surface's condition for
    /// Molten Rain, Thermokarst / Icequake and Feast of Worms.
    ///
    /// Revert probe: restore the `NonbasicLand` literal and the snow/legendary
    /// owner assertions below fail.
    #[test]
    fn divergent_noun_past_tense_gate_is_declined() {
        let land = typed_slot(vec![TypeFilter::Land]);
        for text in [
            "that land was nonbasic",
            "that land was a snow land",
            "that land was legendary",
        ] {
            assert_eq!(
                parse_target_type_membership_condition_text(text, Some(&land)),
                None,
                "past-tense divergent-noun gate must decline: {text}",
            );
        }
        // Paired positives, so the three `None`s above are not a dead
        // instrument: the same noun in the PRESENT tense with the same
        // agreeing slot IS claimed, ...
        assert!(
            matches!(
                parse_target_type_membership_condition_text("that land is a Forest", Some(&land)),
                Some(AbilityCondition::TargetMatchesFilter { use_lki: false, .. })
            ),
            "a present-tense divergent noun with agreement must be claimed",
        );
        // ... and the OVERLAP noun keeps its unconditional past-tense claim
        // with no declared target at all (Overgrowth Elemental's rider).
        assert!(
            matches!(
                parse_target_type_membership_condition_text("that creature was an Elemental", None),
                Some(AbilityCondition::TargetMatchesFilter { use_lki: true, .. })
            ),
            "the overlap-noun route must be unchanged",
        );
        // The owner: `strip_target_supertype_conditional` claims each past-tense
        // divergent-noun gate as a target referent read with the LKI hint.
        for (text, property, body) in [
            (
                "If that land was nonbasic, ~ deals 2 damage to the land's controller.",
                FilterProp::NotSupertype {
                    value: Supertype::Basic,
                },
                "~ deals 2 damage to the land's controller.",
            ),
            (
                "If that land was a snow land, you gain 1 life.",
                FilterProp::HasSupertype {
                    value: Supertype::Snow,
                },
                "you gain 1 life.",
            ),
            (
                "If that land was legendary, its controller sacrifices another land of their choice.",
                FilterProp::HasSupertype {
                    value: Supertype::Legendary,
                },
                "its controller sacrifices another land of their choice.",
            ),
        ] {
            assert_eq!(
                strip_target_supertype_conditional(text),
                (
                    Some(AbilityCondition::TargetMatchesFilter {
                        filter: TargetFilter::Typed(TypedFilter::land().properties(vec![property])),
                        use_lki: true,
                        subject_slot: None,
                        subject: ObjectScope::Target,
                    }),
                    body.to_string(),
                ),
                "owner must claim the past-tense gate: {text}",
            );
        }
    }

    /// **T10 — SHAPE, explicitly labelled.** Hazel of the Rootbloom's rider
    /// condition is a target anaphor, not a zone-change-event gate.
    ///
    /// This pins the PARSE only. It does **not** satisfy the runtime-semantics
    /// requirement — `hazel_end_step_copies_squirrel_token_twice` and
    /// `hazel_end_step_copies_non_squirrel_token_once` (integration) do.
    /// The surviving `ConditionInstead` wrapper is asserted because it proves
    /// the producer was `try_parse_generic_instead_clause` (CR 614.1a).
    #[test]
    fn hazel_rider_condition_is_a_target_anaphor() {
        use crate::parser::oracle::parse_oracle_text;

        let parsed = parse_oracle_text(
            "{T}, Pay 2 life, Tap X untapped tokens you control: Add X mana in any combination \
             of colors.\nAt the beginning of your end step, create a token that's a copy of \
             target token you control. If that token is a Squirrel, instead create two tokens \
             that are copies of it.",
            "Hazel of the Rootbloom",
            &[],
            &["Creature".to_string()],
            &["Squirrel".to_string(), "Druid".to_string()],
        );
        let trigger = parsed
            .triggers
            .iter()
            .find(|t| t.execute.is_some())
            .expect("the end-step trigger must parse");
        let execute = trigger.execute.as_ref().expect("trigger body");
        let sub = execute
            .sub_ability
            .as_ref()
            .expect("the 'instead create two tokens' rider must be a sub-ability");
        let condition = sub
            .condition
            .as_ref()
            .expect("the rider must carry its printed CR 608.2c condition");
        // CR 614.1a: the "instead" wrapper survives; CR 608.2c: its inner gate
        // is the target anaphor, NOT `ZoneChangeObjectMatchesFilter`.
        let AbilityCondition::ConditionInstead { inner } = condition else {
            panic!("expected ConditionInstead, got {condition:?}");
        };
        let AbilityCondition::TargetMatchesFilter {
            filter,
            use_lki,
            subject_slot,
            subject: ObjectScope::Target,
        } = inner.as_ref()
        else {
            panic!("expected TargetMatchesFilter inside ConditionInstead, got {inner:?}");
        };
        assert!(
            !use_lki,
            "the copula is present-tense 'is', so CR 400.7 LKI must NOT be used"
        );
        assert_eq!(*subject_slot, None);
        let TargetFilter::Typed(tf) = filter else {
            panic!("expected a Typed subtype filter, got {filter:?}");
        };
        assert_eq!(
            tf.type_filters,
            vec![TypeFilter::Subtype("Squirrel".to_string())]
        );
    }

    /// CR 608.2c + CR 205.3: bare pronoun "it" with a declared object target in scope
    /// produces `TargetMatchesFilter` reading current state.
    #[test]
    fn target_type_membership_pronoun_it_with_declared_target() {
        let creature = typed_slot(vec![TypeFilter::Creature]);
        let cond = parse_target_type_membership_condition_text(
            "it's an artifact creature",
            Some(&creature),
        );
        let Some(AbilityCondition::TargetMatchesFilter {
            filter,
            use_lki,
            subject_slot,
            subject: ObjectScope::Target,
        }) = cond
        else {
            panic!("expected TargetMatchesFilter, got {cond:?}");
        };
        assert!(!use_lki, "present-tense 'it's' must read current state");
        assert_eq!(subject_slot, None);
        let TargetFilter::Typed(tf) = filter else {
            panic!("expected a Typed filter, got {filter:?}");
        };
        assert!(
            tf.type_filters.contains(&TypeFilter::Artifact),
            "must include Artifact type"
        );
        assert!(
            tf.type_filters.contains(&TypeFilter::Creature),
            "must include Creature type"
        );
    }

    /// Bare pronoun "it" without a declared object target in scope must be declined
    /// so library reveal / look conditions fall through to `RevealedHasCardType`.
    #[test]
    fn target_type_membership_pronoun_it_declined_without_declared_target() {
        let cond = parse_target_type_membership_condition_text("it's an artifact creature", None);
        assert!(
            cond.is_none(),
            "bare 'it' without declared target must decline so reveal forms are preserved"
        );
    }

    /// CR 601.2c: Bare pronoun "it" cannot bind to a player target.
    #[test]
    fn target_type_membership_pronoun_it_declined_for_player_target() {
        let opponent = TargetFilter::Typed(TypedFilter {
            controller: Some(ControllerRef::Opponent),
            ..Default::default()
        });
        assert!(opponent.is_player_scope());
        let cond = parse_target_type_membership_condition_text(
            "it's an artifact creature",
            Some(&opponent),
        );
        assert!(
            cond.is_none(),
            "bare 'it' with a player declared target must decline"
        );
    }

    /// CR 109.2a: Bare pronoun "it" cannot bind to a non-battlefield declared target.
    #[test]
    fn target_type_membership_pronoun_it_declined_for_non_battlefield_target() {
        let graveyard_target = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            properties: vec![FilterProp::InZone {
                zone: Zone::Graveyard,
            }],
            ..Default::default()
        });
        let cond = parse_target_type_membership_condition_text(
            "it's an artifact creature",
            Some(&graveyard_target),
        );
        assert!(
            cond.is_none(),
            "bare 'it' with a non-battlefield declared target must decline"
        );
    }

    /// Past tense copula ("was") is for LKI and not supported for bare "it" type membership.
    #[test]
    fn target_type_membership_pronoun_it_declined_for_past_tense() {
        let creature = typed_slot(vec![TypeFilter::Creature]);
        let cond = parse_target_type_membership_condition_text(
            "it was an artifact creature",
            Some(&creature),
        );
        assert!(
            cond.is_none(),
            "bare 'it' with past tense copula ('was') must decline"
        );
    }

    /// CR 109.2: Phrases naming "card" or "cards" denote non-battlefield cards and must decline.
    #[test]
    fn target_type_membership_pronoun_it_declined_when_text_contains_card() {
        let creature = typed_slot(vec![TypeFilter::Creature]);
        let cond1 = parse_target_type_membership_condition_text(
            "it's an instant or sorcery card",
            Some(&creature),
        );
        assert!(
            cond1.is_none(),
            "conditions referencing 'card' denote non-battlefield objects and must decline"
        );

        let cond2 =
            parse_target_type_membership_condition_text("it's a creature card", Some(&creature));
        assert!(
            cond2.is_none(),
            "conditions referencing 'card' denote non-battlefield objects and must decline"
        );

        let cond3 =
            parse_target_type_membership_condition_text("it's a creature Card", Some(&creature));
        assert!(
            cond3.is_none(),
            "conditions referencing 'Card' denote non-battlefield objects and must decline"
        );
    }

    /// CR 110.4: Instant and sorcery can never be permanent types.
    #[test]
    fn target_type_membership_pronoun_it_declined_when_filter_lacks_permanent_type() {
        let creature = typed_slot(vec![TypeFilter::Creature]);
        let cond = parse_target_type_membership_condition_text(
            "it's an instant or sorcery",
            Some(&creature),
        );
        assert!(
            cond.is_none(),
            "CR 110.4: battlefield permanents can never be instant or sorcery"
        );
    }

    /// CR 110.4: Some kindred cards can enter the battlefield and thus can be permanents.
    /// A condition checking whether a target permanent is Kindred must be accepted.
    #[test]
    fn target_type_membership_pronoun_it_accepts_kindred_on_permanent() {
        let enchantment = typed_slot(vec![TypeFilter::Enchantment]);
        for phrasing in [
            "it's Kindred",
            "it's kindred",
            "it's tribal",
            "it's a kindred enchantment",
        ] {
            let cond = parse_target_type_membership_condition_text(phrasing, Some(&enchantment));
            assert!(
                cond.is_some(),
                "CR 110.4: target permanent that is Kindred must satisfy '{phrasing}'"
            );
            let AbilityCondition::TargetMatchesFilter { filter, .. } = cond.unwrap() else {
                panic!("expected TargetMatchesFilter for '{phrasing}'");
            };
            assert!(
                matches!(filter, TargetFilter::Typed(tf) if tf.type_filters.contains(&TypeFilter::Kindred)),
                "filter for '{phrasing}' must match Kindred"
            );
        }
    }

    /// Electrostatic Bolt parses without Unimplemented fallback, and its
    /// instead clause attaches as a ConditionInstead sub-ability.
    #[test]
    fn electrostatic_bolt_instead_condition_parses() {
        use crate::parser::oracle::parse_oracle_text;

        let parsed = parse_oracle_text(
            "Electrostatic Bolt deals 2 damage to target creature. If it's an artifact creature, \
             Electrostatic Bolt deals 4 damage to it instead.",
            "Electrostatic Bolt",
            &[],
            &["Instant".to_string()],
            &[],
        );
        assert_eq!(parsed.abilities.len(), 1);
        let base = &parsed.abilities[0];
        let sub = base
            .sub_ability
            .as_ref()
            .expect("the 'deals 4 damage to it instead' must be a sub-ability");
        let cond = sub
            .condition
            .as_ref()
            .expect("the rider must carry its ConditionInstead condition");
        let AbilityCondition::ConditionInstead { inner } = cond else {
            panic!("expected ConditionInstead, got {cond:?}");
        };
        let AbilityCondition::TargetMatchesFilter {
            filter,
            use_lki,
            subject_slot,
            subject: ObjectScope::Target,
        } = inner.as_ref()
        else {
            panic!("expected TargetMatchesFilter inside ConditionInstead, got {inner:?}");
        };
        assert!(!use_lki);
        assert_eq!(*subject_slot, None);
        let TargetFilter::Typed(tf) = filter else {
            panic!("expected a Typed filter, got {filter:?}");
        };
        assert!(tf.type_filters.contains(&TypeFilter::Artifact));
        assert!(tf.type_filters.contains(&TypeFilter::Creature));
    }

    fn printed_condition_card(
        name: &str,
        card_type: &str,
        text: &str,
    ) -> crate::parser::oracle::ParsedAbilities {
        crate::parser::oracle::parse_oracle_text(text, name, &[], &[card_type.to_owned()], &[])
    }

    #[test]
    fn mid_ability_tezzeret_reuses_one_disjunctive_target_for_the_type_predicate() {
        let parsed = printed_condition_card(
            "Tezzeret, Cruel Captain",
            "Planeswalker",
            "[0]: Untap target artifact or creature. If it's an artifact creature, put a +1/+1 counter on it.",
        );
        let root = &parsed.abilities[0];
        assert!(
            matches!(root.effect.target_filter(), Some(TargetFilter::Or { filters }) if filters.len() == 2)
        );
        let payoff = root.sub_ability.as_ref().expect("counter rider");
        assert!(matches!(
            payoff.effect.as_ref(),
            Effect::PutCounter {
                target: TargetFilter::ParentTarget,
                ..
            }
        ));
        assert!(
            matches!(
                &payoff.condition,
                Some(AbilityCondition::TargetMatchesFilter {
                    subject: ObjectScope::Target, subject_slot: None, use_lki: false,
                    filter: TargetFilter::Typed(typed),
                }) if typed.type_filters == [TypeFilter::Artifact, TypeFilter::Creature]
            ),
            "{payoff:?}"
        );
    }

    #[test]
    fn mid_ability_battlefield_object_filter_checks_zone_predicates() {
        let battlefield = FilterProp::InZone {
            zone: Zone::Battlefield,
        };
        for (properties, expected) in [
            (vec![FilterProp::Tapped], true),
            (vec![battlefield.clone()], true),
            (
                vec![FilterProp::Not {
                    prop: Box::new(battlefield.clone()),
                }],
                false,
            ),
            (
                vec![FilterProp::AnyOf {
                    props: vec![FilterProp::Not {
                        prop: Box::new(battlefield.clone()),
                    }],
                }],
                false,
            ),
            (
                vec![FilterProp::AnyOf {
                    props: vec![
                        battlefield,
                        FilterProp::InZone {
                            zone: Zone::Graveyard,
                        },
                    ],
                }],
                false,
            ),
            (
                vec![FilterProp::InAnyZone {
                    zones: vec![Zone::Battlefield, Zone::Graveyard],
                }],
                false,
            ),
        ] {
            let filter = TargetFilter::Typed(TypedFilter::creature().properties(properties));
            assert_eq!(
                is_battlefield_object_type_filter(&filter),
                expected,
                "{filter:?}"
            );
        }
    }

    #[test]
    fn mid_ability_disjunctive_type_guard_declines_when_the_payoff_has_its_own_target() {
        // Tezzeret, Cruel Captain with a second target to test the slot-sharing guard.
        let parsed = printed_condition_card(
            "Tezzeret, Cruel Captain",
            "Planeswalker",
            "[0]: Untap target artifact or creature. If it's an artifact creature, put a +1/+1 counter on target creature.",
        );
        let root = &parsed.abilities[0];
        assert!(
            matches!(root.effect.target_filter(), Some(TargetFilter::Or { filters }) if filters.len() == 2)
        );
        let payoff = root.sub_ability.as_ref().expect("counter rider");
        assert!(matches!(
            payoff.effect.as_ref(),
            Effect::PutCounter {
                target: TargetFilter::Typed(_),
                ..
            }
        ));
        assert!(matches!(
            payoff.condition,
            Some(AbilityCondition::RevealedHasCardType { .. })
        ));
    }

    #[test]
    fn mid_ability_existing_spell_type_predicates_keep_their_filters() {
        for (name, oracle, types, lki) in [
            ("Blacksmith's Skill", "Target permanent gains hexproof and indestructible until end of turn. If it's an artifact creature, it gets +2/+2 until end of turn.", &[TypeFilter::Artifact, TypeFilter::Creature][..], false),
            ("Shields Up!", "Target artifact or creature you control gains hexproof and indestructible until end of turn. If it's a creature, put a +1/+1 counter on it.", &[TypeFilter::Creature][..], true),
        ] {
            let parsed = printed_condition_card(name, "Instant", oracle);
            let payoff = parsed.abilities[0].sub_ability.as_ref().expect("rider");
            assert!(matches!(
                &payoff.condition,
                Some(AbilityCondition::TargetMatchesFilter {
                    subject: ObjectScope::Target, subject_slot: None, use_lki,
                    filter: TargetFilter::Typed(typed),
                }) if *use_lki == lki && typed.type_filters == types
            ), "{name}: {payoff:?}");
        }
    }

    #[test]
    fn mid_ability_reveal_predicate_preserves_gathering_stone() {
        let parsed = printed_condition_card(
            "Gathering Stone",
            "Artifact",
            "As this artifact enters, choose a creature type.\nSpells you cast of the chosen type cost {1} less to cast.\nWhen this artifact enters and at the beginning of your upkeep, look at the top card of your library. If it's a card of the chosen type, you may reveal it and put it into your hand. If you don't put the card into your hand, you may put it into your graveyard.",
        );
        assert_eq!(parsed.triggers.len(), 2);
        for trigger in parsed.triggers {
            let root = trigger.execute.expect("top-card instruction");
            let reveal = root.sub_ability.expect("conditional reveal");
            assert!(matches!(reveal.effect.as_ref(), Effect::RevealTop { .. }));
            assert_eq!(
                reveal.condition,
                Some(AbilityCondition::RevealedHasCardType {
                    card_types: vec![],
                    additional_filter: Some(FilterProp::CHOSEN_CREATURE_TYPE),
                    subtype_filter: None,
                }),
            );
        }
    }

    /// Walks `root` and its `sub_ability` chain to the first node whose effect
    /// satisfies `is_match`.
    fn find_chain_node(
        root: &AbilityDefinition,
        is_match: impl Fn(&Effect) -> bool,
    ) -> Option<&AbilityDefinition> {
        std::iter::successors(Some(root), |node| node.sub_ability.as_deref())
            .find(|node| is_match(node.effect.as_ref()))
    }

    /// Asserts `condition` is the converted parent-target check for exactly
    /// `types`, read with last-known information.
    fn assert_lki_target_type_gate(condition: &Option<AbilityCondition>, types: &[TypeFilter]) {
        assert!(
            matches!(
                condition,
                Some(AbilityCondition::TargetMatchesFilter {
                    subject: ObjectScope::Target,
                    subject_slot: None,
                    use_lki: true,
                    filter: TargetFilter::Typed(typed),
                }) if typed.type_filters == types
            ),
            "{condition:?}"
        );
    }

    #[test]
    fn mid_ability_triggered_disjunction_converts_flood_of_mars_copy_guard() {
        let parsed = printed_condition_card(
            "The Flood of Mars",
            "Creature",
            "Islandwalk (This creature can't be blocked as long as defending player controls an Island.)\nWater Always Wins — Whenever this creature attacks, put a flood counter on another target creature or land. If it's a creature, it becomes a copy of this creature. If it's a land, it becomes an Island in addition to its other types.",
        );
        let root = parsed.triggers[0].execute.as_ref().expect("attack trigger");
        let copy = root.sub_ability.as_ref().expect("copy rider");
        // Reach guard: the gate sits on the copy whose recipient is the target.
        assert!(
            matches!(
                copy.effect.as_ref(),
                Effect::BecomeCopy {
                    target: TargetFilter::SelfRef,
                    recipient: crate::types::ability::CopyRecipient::Untargeted(
                        TargetFilter::ParentTarget
                    ),
                    ..
                }
            ),
            "{copy:?}"
        );
        // CR 608.2c + CR 707.2: "If it's a creature" checks the target that
        // becomes the copy, not a revealed card.
        assert_lki_target_type_gate(&copy.condition, &[TypeFilter::Creature]);
        assert_lki_target_type_gate(
            &copy.sub_ability.as_ref().expect("Island rider").condition,
            &[TypeFilter::Land],
        );
        assert!(
            crate::types::confirmed_misparse::ConfirmedMisparses::committed()
                .get("the flood of mars")
                .is_none()
        );
    }

    #[test]
    fn mid_ability_core_type_guard_converts_on_hidden_attachment_slot() {
        // No printed card gates an attachment on a core type; nearest printed
        // card is Join the Winning Team (subtype gate). This pins the slot
        // class beyond the copy recipient.
        let parsed = printed_condition_card(
            "Synthetic Hidden Attachment Probe",
            "Sorcery",
            "Gain control of target artifact or creature until end of turn. If it's an artifact, attach it to a creature you control.",
        );
        let attach = find_chain_node(&parsed.abilities[0], |effect| {
            matches!(effect, Effect::Attach { .. })
        })
        .expect("attach rider");
        assert!(
            matches!(
                attach.effect.as_ref(),
                Effect::Attach {
                    attachment: TargetFilter::ParentTarget,
                    ..
                }
            ),
            "{attach:?}"
        );
        assert_lki_target_type_gate(&attach.condition, &[TypeFilter::Artifact]);
    }

    #[test]
    fn mid_ability_revealed_copy_preserves_deceiver_of_form() {
        let parsed = printed_condition_card(
            "Deceiver of Form",
            "Creature",
            "({C} represents colorless mana.)\nAt the beginning of combat on your turn, reveal the top card of your library. If a creature card is revealed this way, you may have creatures you control other than this creature become copies of that card until end of turn. You may put that card on the bottom of your library.",
        );
        let root = parsed.triggers[0].execute.as_ref().expect("combat trigger");
        assert!(
            matches!(root.effect.as_ref(), Effect::RevealTop { .. }),
            "{root:?}"
        );
        let copy = find_chain_node(root, |effect| {
            matches!(
                effect,
                Effect::BecomeCopy {
                    target: TargetFilter::ParentTarget,
                    recipient: crate::types::ability::CopyRecipient::Untargeted(
                        TargetFilter::Typed(_)
                    ),
                    ..
                }
            )
        })
        .expect("mass copy rider");
        assert!(
            matches!(
                copy.condition,
                Some(AbilityCondition::RevealedHasCardType { ref card_types, .. })
                    if card_types == &[CoreType::Creature]
            ),
            "{copy:?}"
        );
    }

    #[test]
    fn mid_ability_subtype_attach_guard_preserves_join_the_winning_team() {
        let parsed = printed_condition_card(
            "Join the Winning Team",
            "Sorcery",
            "Gain control of target creature, planeswalker, or equipment until end of turn. Untap that permanent. It gains haste until end of turn. If it's an equipment, attach it to a creature you control. Score one point for your team.\nExile Join the Winning Team.",
        );
        let attach = find_chain_node(&parsed.abilities[0], |effect| {
            matches!(effect, Effect::Attach { .. })
        })
        .expect("attach rider");
        assert!(
            matches!(
                attach.effect.as_ref(),
                Effect::Attach {
                    attachment: TargetFilter::ParentTarget,
                    ..
                }
            ),
            "{attach:?}"
        );
        assert!(
            matches!(
                &attach.condition,
                Some(AbilityCondition::TargetMatchesFilter {
                    subject: ObjectScope::Target,
                    filter: TargetFilter::Typed(typed),
                    ..
                }) if typed.type_filters == [TypeFilter::Subtype("Equipment".into())]
            ),
            "{attach:?}"
        );
    }

    const EXILED_SOURCE_COUNTER_RIDER: &str =
        "If it had seven or more verse counters on it, take an extra turn after this one.";

    #[test]
    fn mid_ability_lost_isle_calling_checks_only_source_verse_counters() {
        for cost in [
            "{4}{U}{U}, Exile this enchantment",
            // Lost Isle Calling with the origin stated explicitly to test both cost representations.
            "{4}{U}{U}, Exile this enchantment from the battlefield",
        ] {
            let oracle = format!("{cost}: Draw a card for each verse counter on this enchantment. {EXILED_SOURCE_COUNTER_RIDER} Activate only as a sorcery.");
            let parsed = printed_condition_card("Lost Isle Calling", "Enchantment", &oracle);
            let root = &parsed.abilities[0];
            assert!(
                matches!(
                    root.effect.as_ref(),
                    Effect::Draw {
                        count: QuantityExpr::Ref {
                            qty: QuantityRef::CountersOn {
                                scope: ObjectScope::Source,
                                ..
                            }
                        },
                        target: TargetFilter::Controller,
                    }
                ),
                "{root:?}"
            );
            let payoff = root.sub_ability.as_ref().expect("extra-turn rider");
            assert!(matches!(payoff.effect.as_ref(), Effect::ExtraTurn { .. }));
            assert_eq!(
                payoff.condition,
                Some(build_counter_condition(
                    Comparator::GE,
                    7,
                    Some(crate::types::counter::parse_counter_type("verse")),
                    ObjectScope::Source
                )),
                "{cost}",
            );
        }
    }

    #[test]
    fn mid_ability_source_counter_guard_declines_without_its_antecedent() {
        const SELF_EXILE: &str = "{4}{U}{U}, Exile this enchantment";
        const SOURCE_DRAW: &str = "Draw a card for each verse counter on this enchantment.";
        for (cost, earlier, draw) in [
            // Cadaverous Bloom's hand-exile payment tests a cost that leaves Lost Isle Calling in play.
            ("{4}{U}{U}, Exile a card from your hand", "", SOURCE_DRAW),
            // Icy Manipulator's tap instruction tests an earlier announced object on Lost Isle Calling.
            (SELF_EXILE, "Tap target creature. ", SOURCE_DRAW),
            // Concentrate's fixed draw tests Lost Isle Calling without a source-counter antecedent.
            (SELF_EXILE, "", "Draw three cards."),
            // Brutal Deceiver's reveal tests an earlier revealed-card antecedent on Lost Isle Calling.
            (
                SELF_EXILE,
                "Reveal the top card of your library. ",
                SOURCE_DRAW,
            ),
            // Kianne, Dean of Substance's exile tests an earlier exiled-card antecedent on Lost Isle Calling.
            (
                SELF_EXILE,
                "Exile the top card of your library. ",
                SOURCE_DRAW,
            ),
            // Final Showdown's choice tests an earlier resolution-bound object on Lost Isle Calling.
            (SELF_EXILE, "Choose a creature you control. ", SOURCE_DRAW),
        ] {
            let text = format!("{cost}: {earlier}{draw} {EXILED_SOURCE_COUNTER_RIDER}");
            let parsed = printed_condition_card("Lost Isle Calling", "Enchantment", &text);
            let nodes: Vec<_> =
                std::iter::successors(parsed.abilities.first(), |def| def.sub_ability.as_deref())
                    .collect();
            if !earlier.is_empty() {
                let first = nodes.first().expect("earlier instruction");
                assert!(
                    matches!(
                        first.effect.as_ref(),
                        Effect::SetTapState { .. }
                            | Effect::RevealTop { .. }
                            | Effect::ExileTop { .. }
                            | Effect::TargetOnly { .. }
                    ),
                    "{text}: earlier instruction must parse before the draw: {first:?}"
                );
            }
            assert!(nodes.iter().any(|def| matches!(def.effect.as_ref(), Effect::Draw { count, .. }
                if if draw == SOURCE_DRAW {
                    matches!(count, QuantityExpr::Ref { qty: QuantityRef::CountersOn { scope: ObjectScope::Source, .. } })
                } else {
                    *count == QuantityExpr::Fixed { value: 3 }
                })), "{text}: {nodes:?}");
            let payoff = nodes
                .iter()
                .find(|def| matches!(def.effect.as_ref(), Effect::ExtraTurn { .. }))
                .expect("the existing fallback still emits the extra turn instruction");
            assert!(
                !matches!(
                    payoff.condition,
                    Some(AbilityCondition::QuantityCheck {
                        lhs: QuantityExpr::Ref {
                            qty: QuantityRef::CountersOn {
                                scope: ObjectScope::Source,
                                ..
                            }
                        },
                        ..
                    })
                ),
                "{text}: {payoff:?}"
            );
        }
    }

    #[test]
    fn they_control_fewer_count_instead_condition_parses() {
        // CR 608.2c + CR 107.1: My Wealth Will Bury You's floor gate — "they"
        // is the opponents collective, compared strictly against four.
        let cond = lower_instead_condition(
            "they control fewer than four artifacts and enchantments",
            &mut ParseContext::default(),
        )
        .expect("the fewer-than control count must lower");
        let AbilityCondition::QuantityCheck {
            lhs,
            comparator,
            rhs,
        } = &cond
        else {
            panic!("expected QuantityCheck, got {cond:?}");
        };
        assert_eq!(*comparator, Comparator::LT);
        assert_eq!(*rhs, QuantityExpr::Fixed { value: 4 });
        let QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount { filter },
        } = lhs
        else {
            panic!("expected an object-count lhs, got {lhs:?}");
        };
        fn typed_leaves<'f>(
            filter: &'f TargetFilter,
            out: &mut Vec<&'f crate::types::ability::TypedFilter>,
        ) {
            match filter {
                TargetFilter::Typed(typed) => out.push(typed),
                TargetFilter::Or { filters } | TargetFilter::And { filters } => {
                    for inner in filters {
                        typed_leaves(inner, out);
                    }
                }
                _ => {}
            }
        }
        let mut leaves = Vec::new();
        typed_leaves(filter, &mut leaves);
        assert!(!leaves.is_empty(), "expected typed leaves, got: {filter:?}");
        assert!(
            leaves
                .iter()
                .all(|typed| typed.controller
                    == Some(crate::types::ability::ControllerRef::Opponent)),
            "the count must be opponent-scoped, got: {filter:?}"
        );
        let names = |wanted: crate::types::ability::TypeFilter| {
            leaves
                .iter()
                .any(|typed| typed.type_filters.contains(&wanted))
        };
        assert!(
            names(crate::types::ability::TypeFilter::Artifact)
                && names(crate::types::ability::TypeFilter::Enchantment),
            "the count must cover both types, got: {filter:?}"
        );
    }

    // ---- reflexive-if-rider recognizer (S01) ----
    //
    // Discrimination / revert-probe: reverting the `parse_reflexive_object_property`
    // arm (or the `try_nom_condition_as_ability_condition` registration) makes
    // `parse_target_reflexive_property_condition_text` return `None`, reproducing
    // the pre-fix swallow (`condition: null` on the rider sub-ability, measured in
    // card-data.json for Sold Out / Consuming Ashes / Brackish Blunder). Each
    // sibling negative proves a distinct axis (predicate / comparator / tense /
    // polarity) is load-bearing.

    fn single_prop(cond: &AbilityCondition) -> (&FilterProp, bool) {
        let AbilityCondition::TargetMatchesFilter {
            filter, use_lki, ..
        } = cond
        else {
            panic!("expected TargetMatchesFilter, got {cond:?}");
        };
        let TargetFilter::Typed(tf) = filter else {
            panic!("expected Typed filter, got {filter:?}");
        };
        assert_eq!(tf.type_filters.len(), 0, "reflexive filter carries no type");
        assert_eq!(tf.properties.len(), 1, "exactly one predicate prop");
        (&tf.properties[0], *use_lki)
    }

    /// CR 110.5 + CR 400.7: Brackish Blunder "if it was tapped" → Tapped, LKI.
    /// The LKI snapshot now carries exit-time tap state, so the past-tense rider
    /// reads it after the antecedent leaves the battlefield (no longer the honest
    /// red swallow this assertion previously guarded).
    ///
    /// Revert-probe: deleting the `value(FilterProp::Tapped, tag("tapped"))` leaf
    /// in `parse_reflexive_object_property` makes this return `None` — the leaf is
    /// load-bearing for the whole "tapped" predicate class.
    #[test]
    fn reflexive_was_tapped_uses_lki() {
        let cond = parse_target_reflexive_property_condition_text("it was tapped").unwrap();
        let (prop, use_lki) = single_prop(&cond);
        assert_eq!(*prop, FilterProp::Tapped);
        assert!(use_lki, "past-tense 'was tapped' must use LKI per CR 400.7");
    }

    /// CR 608.2c: negated past "it wasn't tapped" → Not{Tapped, LKI}. Proves the
    /// polarity axis composes for free over the new `tapped` leaf.
    #[test]
    fn reflexive_wasnt_tapped_negated_uses_lki() {
        let cond = parse_target_reflexive_property_condition_text("it wasn't tapped").unwrap();
        let AbilityCondition::Not { condition } = &cond else {
            panic!("expected Not, got {cond:?}");
        };
        let (prop, use_lki) = single_prop(condition);
        assert_eq!(*prop, FilterProp::Tapped);
        assert!(use_lki, "negated past-tense 'wasn't tapped' uses LKI");
    }

    /// CR 110.5: present-tense "that permanent isn't tapped" → Not{Tapped, LIVE}.
    /// Proves the tense axis (present ⇒ use_lki:false, live state) composes over
    /// the new `tapped` leaf without a dedicated arm.
    #[test]
    fn reflexive_isnt_tapped_negated_live() {
        let cond =
            parse_target_reflexive_property_condition_text("that permanent isn't tapped").unwrap();
        let AbilityCondition::Not { condition } = &cond else {
            panic!("expected Not, got {cond:?}");
        };
        let (prop, use_lki) = single_prop(condition);
        assert_eq!(*prop, FilterProp::Tapped);
        assert!(!use_lki, "present-tense 'isn't tapped' reads live state");
    }

    /// CR 110.5 + CR 400.7: untapped sibling of `reflexive_was_tapped_uses_lki`.
    /// "it was untapped" → Untapped, LKI — the past-tense rider reads the LKI
    /// snapshot's exit-time tap state after the antecedent leaves the battlefield.
    ///
    /// Revert-probe: deleting the `value(FilterProp::Untapped, tag("untapped"))`
    /// leaf in `parse_reflexive_object_property` makes this return `None` — the
    /// leaf is load-bearing for the whole "untapped" predicate class (the gap
    /// the maintainer flagged on PR #4559).
    #[test]
    fn reflexive_was_untapped_uses_lki() {
        let cond = parse_target_reflexive_property_condition_text("it was untapped").unwrap();
        let (prop, use_lki) = single_prop(&cond);
        assert_eq!(*prop, FilterProp::Untapped);
        assert!(
            use_lki,
            "past-tense 'was untapped' must use LKI per CR 400.7"
        );
    }

    /// CR 110.5: present-tense "that permanent isn't untapped" → Not{Untapped,
    /// LIVE}. Proves the composed axes (tense ⇒ live, polarity ⇒ Not) carry over
    /// the new `untapped` leaf for free — the same axes the `tapped` siblings
    /// exercise, confirming the sibling is a true parameterization, not a one-off.
    #[test]
    fn reflexive_isnt_untapped_negated_live() {
        let cond = parse_target_reflexive_property_condition_text("that permanent isn't untapped")
            .unwrap();
        let AbilityCondition::Not { condition } = &cond else {
            panic!("expected Not, got {cond:?}");
        };
        let (prop, use_lki) = single_prop(condition);
        assert_eq!(*prop, FilterProp::Untapped);
        assert!(!use_lki, "present-tense 'isn't untapped' reads live state");
    }

    /// Sibling: negated present "that creature isn't attacking" → Not +
    /// use_lki:false. Proves the polarity AND tense axes are load-bearing on a
    /// runtime-supported predicate.
    #[test]
    fn reflexive_isnt_attacking_emits_negated_present() {
        let cond = parse_target_reflexive_property_condition_text("that creature isn't attacking")
            .unwrap();
        let AbilityCondition::Not { condition } = &cond else {
            panic!("expected Not, got {cond:?}");
        };
        let (prop, use_lki) = single_prop(condition);
        assert_eq!(
            *prop,
            FilterProp::Attacking {
                scope: Default::default(),
                defender: None
            }
        );
        assert!(!use_lki, "present-tense 'isn't' must read live state");
    }

    /// CR 202.3: Consuming Ashes "it had mana value 3 or less" → Cmc LE 3, LKI.
    #[test]
    fn reflexive_had_mana_value_le3() {
        let cond =
            parse_target_reflexive_property_condition_text("it had mana value 3 or less").unwrap();
        let (prop, use_lki) = single_prop(&cond);
        assert_eq!(
            *prop,
            FilterProp::Cmc {
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 3 },
            }
        );
        assert!(use_lki, "past-tense 'had' must use LKI per CR 400.7");
    }

    /// Sibling: comparator axis — "4 or greater" → GE 4.
    #[test]
    fn reflexive_had_mana_value_ge4() {
        let cond = parse_target_reflexive_property_condition_text("it had mana value 4 or greater")
            .unwrap();
        let (prop, _) = single_prop(&cond);
        assert_eq!(
            *prop,
            FilterProp::Cmc {
                comparator: Comparator::GE,
                value: QuantityExpr::Fixed { value: 4 },
            }
        );
    }

    /// CR 208.1: Driftgloom Coyote "that creature had power 2 or less" →
    /// PtComparison{Power, LE, 2}, LKI.
    #[test]
    fn reflexive_had_power_le2() {
        let cond =
            parse_target_reflexive_property_condition_text("that creature had power 2 or less")
                .unwrap();
        let (prop, use_lki) = single_prop(&cond);
        assert_eq!(
            *prop,
            FilterProp::PtComparison {
                stat: PtStat::Power,
                scope: PtValueScope::Current,
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 2 },
            }
        );
        assert!(use_lki, "past-tense 'had' must use LKI per CR 400.7");
    }

    /// Sibling: stat axis — toughness, GE.
    #[test]
    fn reflexive_had_toughness_ge3() {
        let cond = parse_target_reflexive_property_condition_text(
            "that creature had toughness 3 or greater",
        )
        .unwrap();
        let (prop, _) = single_prop(&cond);
        assert_eq!(
            *prop,
            FilterProp::PtComparison {
                stat: PtStat::Toughness,
                scope: PtValueScope::Current,
                comparator: Comparator::GE,
                value: QuantityExpr::Fixed { value: 3 },
            }
        );
    }

    /// CR 508.1b: Wisecrack "that creature is attacking" → Attacking, present
    /// tense reads live state (use_lki:false).
    #[test]
    fn reflexive_is_attacking_live() {
        let cond =
            parse_target_reflexive_property_condition_text("that creature is attacking").unwrap();
        let (prop, use_lki) = single_prop(&cond);
        assert_eq!(
            *prop,
            FilterProp::Attacking {
                scope: Default::default(),
                defender: None
            }
        );
        assert!(!use_lki, "present-tense 'is attacking' reads live combat");
    }

    /// Sibling: combat-status predicate axis — blocking.
    #[test]
    fn reflexive_is_blocking_live() {
        let cond =
            parse_target_reflexive_property_condition_text("that creature is blocking").unwrap();
        let (prop, _) = single_prop(&cond);
        assert_eq!(*prop, FilterProp::Blocking);
    }

    /// CR 120.6 + CR 120.9: Sold Out "it was dealt damage this turn" →
    /// WasDealtDamageThisTurn, LKI.
    #[test]
    fn reflexive_was_dealt_damage_this_turn() {
        let cond = parse_target_reflexive_property_condition_text("it was dealt damage this turn")
            .unwrap();
        let (prop, use_lki) = single_prop(&cond);
        assert_eq!(*prop, FilterProp::WasDealtDamageThisTurn);
        assert!(use_lki, "past-tense look-back must use LKI per CR 400.7");
    }

    /// Issue #4796 (CR 608.2c + CR 301.5b): "if it's a[n] <subtype>, attach it
    /// to ~" recognizer — The Invincible Iron Man's Equipment self-attach
    /// follow-up. Emits `ZoneChangedThisWay{Equipment}` + `Attach{SelfRef,
    /// ParentTarget}` (moved card is the attachment, source is the host), not a
    /// self-attach and not a wrong-subject `TargetMatchesFilter`.
    #[test]
    fn moved_card_subtype_attach_followup_equipment_to_source() {
        let (cond, effect, is_optional) =
            try_parse_moved_card_subtype_attach_followup("if it's an equipment, attach it to ~.")
                .expect("Iron Man Equipment attach follow-up must be recognized");
        assert!(!is_optional, "the attach itself is mandatory once gated");
        match cond {
            AbilityCondition::ZoneChangedThisWay {
                filter,
                destination: None,
                ..
            } => match filter {
                TargetFilter::Typed(t) => assert!(
                    t.type_filters.iter().any(|f| matches!(
                        f,
                        TypeFilter::Subtype(s) if s.eq_ignore_ascii_case("Equipment")
                    )),
                    "expected Equipment subtype gate, got {:?}",
                    t.type_filters
                ),
                other => panic!("expected Typed Equipment filter, got {other:?}"),
            },
            other => panic!("expected ZoneChangedThisWay condition, got {other:?}"),
        }
        assert!(
            matches!(
                effect,
                Effect::Attach {
                    attachment: TargetFilter::SelfRef,
                    target: TargetFilter::ParentTarget,
                    ..
                }
            ),
            "moved card must be the attachment (SelfRef) and the source the host (ParentTarget), got {effect:?}"
        );
    }

    /// The recognizer is scoped to the "attach it to ~" self-host body and to
    /// CR 205.3 subtype gates: it declines non-attach bodies, core-type gates,
    /// and typed (non-source) hosts so those fall through to the generic path.
    #[test]
    fn moved_card_subtype_attach_followup_declines_out_of_scope() {
        // No "attach it to ~" body (reveal/scry-style follow-up).
        assert!(try_parse_moved_card_subtype_attach_followup(
            "if it's an equipment, you draw a card."
        )
        .is_none());
        // Core type, not a CR 205.3 subtype.
        assert!(try_parse_moved_card_subtype_attach_followup(
            "if it's a creature, attach it to ~."
        )
        .is_none());
        // Typed host (not the source "~") is an honest gap.
        assert!(try_parse_moved_card_subtype_attach_followup(
            "if it's an equipment, attach it to a creature you control."
        )
        .is_none());
    }

    /// CR 608.2c: Faller's Faithful "that creature wasn't dealt damage this turn"
    /// → Not{WasDealtDamageThisTurn, LKI}. (Part B card; recognizer-side proof.)
    #[test]
    fn reflexive_wasnt_dealt_damage_negated() {
        let cond = parse_target_reflexive_property_condition_text(
            "that creature wasn't dealt damage this turn",
        )
        .unwrap();
        let AbilityCondition::Not { condition } = &cond else {
            panic!("expected Not, got {cond:?}");
        };
        let (prop, use_lki) = single_prop(condition);
        assert_eq!(*prop, FilterProp::WasDealtDamageThisTurn);
        assert!(use_lki, "negated past-tense look-back uses LKI");
    }

    /// Coverage-regression guard (Zemo / Isochron class): a board-state leading
    /// conditional whose subject is NOT a target anaphor ("you control a
    /// creature") must NOT be folded into a `TargetMatchesFilter`. The reflexive
    /// recognizer returns `None`, and the full dispatch routes it to its existing
    /// control-presence condition.
    #[test]
    fn reflexive_recognizer_ignores_board_state_conditional() {
        assert!(
            parse_target_reflexive_property_condition_text("you control a creature").is_none(),
            "board-state 'you control a creature' must not match the reflexive recognizer"
        );
        let mut ctx = ParseContext::default();
        let routed = try_nom_condition_as_ability_condition("you control a creature", &mut ctx);
        assert!(
            !matches!(
                routed,
                Some(AbilityCondition::TargetMatchesFilter { .. })
                    | Some(AbilityCondition::Not { .. })
            ),
            "control-presence gate must not be mis-folded into TargetMatchesFilter, got {routed:?}"
        );
    }

    /// CR 608.2c: "permanent" is not a CoreType — strip_card_type_conditional must
    /// still gate on it via TargetMatchesFilter (parse_type_phrase_folding building block).
    /// Covers Primal Surge's "If it's a permanent card, you may put it onto the
    /// battlefield."
    #[test]
    fn strip_card_type_conditional_permanent() {
        let (cond, body) = strip_card_type_conditional("If it's a permanent card, draw a card.");
        let Some(AbilityCondition::TargetMatchesFilter {
            filter, use_lki, ..
        }) = cond
        else {
            panic!("expected TargetMatchesFilter for 'permanent', got {cond:?}");
        };
        assert!(!use_lki, "present-tense 'it's a' check must not use LKI");
        let TargetFilter::Typed(tf) = filter else {
            panic!("expected Typed filter for permanent");
        };
        assert!(
            tf.type_filters.contains(&TypeFilter::Permanent),
            "expected Permanent type filter, got {:?}",
            tf.type_filters
        );
        assert_eq!(body, "draw a card.");
    }

    #[test]
    fn strip_card_type_conditional_permanent_of_chosen_type() {
        let (cond, body) = strip_card_type_conditional(
            "If it's a permanent card of the chosen type, draw a card.",
        );
        let Some(AbilityCondition::TargetMatchesFilter {
            filter, use_lki, ..
        }) = cond
        else {
            panic!("expected TargetMatchesFilter for permanent chosen type, got {cond:?}");
        };
        assert!(!use_lki, "present-tense 'it's a' check must not use LKI");
        let TargetFilter::Typed(tf) = filter else {
            panic!("expected Typed filter for permanent chosen type");
        };
        assert!(
            tf.type_filters.contains(&TypeFilter::Permanent),
            "expected Permanent type filter, got {:?}",
            tf.type_filters
        );
        assert!(
            tf.properties.contains(&FilterProp::CHOSEN_CREATURE_TYPE),
            "expected chosen-type property, got {:?}",
            tf.properties
        );
        assert_eq!(body, "draw a card.");
    }

    #[test]
    fn strip_card_type_conditional_nonpermanent_negated() {
        let (cond, body) = strip_card_type_conditional("If it's a nonpermanent card, draw a card.");
        let Some(AbilityCondition::Not { condition }) = cond else {
            panic!("expected negated condition for 'nonpermanent', got {cond:?}");
        };
        let AbilityCondition::TargetMatchesFilter { filter, .. } = *condition else {
            panic!("expected inner TargetMatchesFilter");
        };
        let TargetFilter::Typed(tf) = filter else {
            panic!("expected Typed filter");
        };
        assert!(tf.type_filters.contains(&TypeFilter::Permanent));
        assert_eq!(body, "draw a card.");
    }

    /// CR 608.2c + CR 205.3a: "If it's a [subtype]" gates the parent target on a
    /// subtype via parse_type_phrase_folding + TargetMatchesFilter. Pre-fix this dropped to
    /// `None` (only CoreType words matched), which silently dropped the else-branch.
    #[test]
    fn if_its_a_subtype_parses_condition() {
        let (cond, body) = strip_leading_general_conditional(
            "If it's a Goblin, destroy it.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "destroy it.");
        let Some(AbilityCondition::TargetMatchesFilter {
            filter, use_lki, ..
        }) = cond
        else {
            panic!("expected TargetMatchesFilter for 'Goblin' subtype, got {cond:?}");
        };
        assert!(!use_lki, "present-tense 'it's a' check must not use LKI");
        let TargetFilter::Typed(tf) = filter else {
            panic!("expected Typed filter for subtype");
        };
        assert!(
            tf.type_filters
                .contains(&TypeFilter::Subtype("Goblin".to_string())),
            "expected Goblin subtype filter, got {:?}",
            tf.type_filters
        );
    }

    /// CR 608.2c + CR 205.3a: Article choice must not affect anaphoric subtype
    /// gates. "If it's an Elf" is the same condition family as "If it's a Goblin".
    #[test]
    fn if_its_an_subtype_parses_condition() {
        let (cond, body) = strip_leading_general_conditional(
            "If it's an Elf, create three 1/1 green Elf Warrior creature tokens.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "create three 1/1 green Elf Warrior creature tokens.");
        let Some(AbilityCondition::TargetMatchesFilter {
            filter, use_lki, ..
        }) = cond
        else {
            panic!("expected TargetMatchesFilter for 'Elf' subtype, got {cond:?}");
        };
        assert!(!use_lki, "present-tense 'it's an' check must not use LKI");
        let TargetFilter::Typed(tf) = filter else {
            panic!("expected Typed filter for subtype");
        };
        assert!(
            tf.type_filters
                .contains(&TypeFilter::Subtype("Elf".to_string())),
            "expected Elf subtype filter, got {:?}",
            tf.type_filters
        );
    }

    /// CR 608.2c + CR 702.1 + CR 613.1f: "If it has [keyword]" gates on the
    /// kind-level `FilterProp::HasKeywordKind` — the same off-zone-aware prop its
    /// negative twin uses (`keyword_presence_kind` is the shared authority).
    /// Pre-fix this dropped to `None` (only the negative "it doesn't have" arm
    /// existed), dropping the else-branch.
    #[test]
    fn if_it_has_keyword_parses_condition() {
        let (cond, body) = strip_leading_general_conditional(
            "If it has flying, destroy it.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "destroy it.");
        let Some(AbilityCondition::TargetMatchesFilter {
            filter, use_lki, ..
        }) = cond
        else {
            panic!("expected TargetMatchesFilter for 'flying' keyword, got {cond:?}");
        };
        assert!(!use_lki);
        let TargetFilter::Typed(tf) = filter else {
            panic!("expected Typed filter for keyword");
        };
        assert!(
            tf.properties.contains(&FilterProp::HasKeywordKind {
                value: crate::types::keywords::KeywordKind::Flying
            }),
            "expected HasKeywordKind(Flying) property, got {:?}",
            tf.properties
        );
    }

    /// CR 608.2c + CR 205.3a: "If it's not a [subtype]" wraps the subtype filter in
    /// `Not` via the existing maybe_negate path (the "it's not a " prefix branch).
    #[test]
    fn if_its_not_a_subtype_negates() {
        let (cond, body) = strip_leading_general_conditional(
            "If it's not a Goblin, destroy it.",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "destroy it.");
        let Some(AbilityCondition::Not { condition }) = cond else {
            panic!("expected negated condition for 'not a Goblin', got {cond:?}");
        };
        let AbilityCondition::TargetMatchesFilter { filter, .. } = *condition else {
            panic!("expected inner TargetMatchesFilter");
        };
        let TargetFilter::Typed(tf) = filter else {
            panic!("expected Typed filter");
        };
        assert!(
            tf.type_filters
                .contains(&TypeFilter::Subtype("Goblin".to_string())),
            "expected Goblin subtype filter, got {:?}",
            tf.type_filters
        );
    }

    #[test]
    fn kenessos_multi_subtype_creature_card_condition() {
        let cond = try_nom_condition_as_ability_condition(
            "it's a Kraken, Leviathan, Octopus, or Serpent creature card",
            &mut ParseContext::default(),
        );
        let Some(AbilityCondition::RevealedHasCardType {
            card_types,
            subtype_filter: Some(subtype_filter),
            ..
        }) = cond
        else {
            panic!("expected RevealedHasCardType creature subtype Or, got {cond:?}");
        };
        assert_eq!(card_types, vec![CoreType::Creature]);
        let TargetFilter::Or { filters } = *subtype_filter else {
            panic!("expected subtype Or filter, got {subtype_filter:?}");
        };
        assert_eq!(filters.len(), 4);
    }

    #[test]
    fn kenessos_split_leading_conditional_preserves_multi_subtype() {
        let (condition, rest) = split_leading_conditional(
            "If it's a Kraken, Leviathan, Octopus, or Serpent creature card, you may put it onto the battlefield.",
        )
        .expect("comma inside subtype list must not split early");
        assert_eq!(
            condition,
            "If it's a Kraken, Leviathan, Octopus, or Serpent creature card"
        );
        assert_eq!(rest, "you may put it onto the battlefield.");
        let cond = try_nom_condition_as_ability_condition(
            "it's a Kraken, Leviathan, Octopus, or Serpent creature card",
            &mut ParseContext::default(),
        );
        let Some(AbilityCondition::RevealedHasCardType {
            card_types,
            subtype_filter: Some(subtype_filter),
            ..
        }) = cond
        else {
            panic!("expected multi-subtype RevealedHasCardType, got {cond:?}");
        };
        assert_eq!(card_types, vec![CoreType::Creature]);
        let TargetFilter::Or { filters } = *subtype_filter else {
            panic!("expected subtype Or filter");
        };
        assert_eq!(filters.len(), 4);
    }

    #[test]
    fn its_a_type_condition_preserves_multi_subtype() {
        let cond = parse_its_a_type_condition(
            "it's a kraken, leviathan, octopus, or serpent creature card",
            &mut ParseContext::default(),
        );
        let Some(AbilityCondition::RevealedHasCardType {
            card_types,
            subtype_filter: Some(subtype_filter),
            ..
        }) = cond
        else {
            panic!("expected multi-subtype RevealedHasCardType, got {cond:?}");
        };
        assert_eq!(card_types, vec![CoreType::Creature]);
        let TargetFilter::Or { filters } = *subtype_filter else {
            panic!("expected subtype Or filter");
        };
        assert_eq!(filters.len(), 4);
    }

    /// Issue #1525 — Gathering Stone: "if it's a card of the chosen type".
    #[test]
    fn if_its_a_card_of_the_chosen_type_revealed_condition() {
        let (cond, _) = strip_card_type_conditional(
            "If it's a card of the chosen type, you may reveal it and put it into your hand.",
        );
        assert_eq!(
            cond,
            Some(AbilityCondition::RevealedHasCardType {
                card_types: vec![],
                additional_filter: Some(FilterProp::CHOSEN_CREATURE_TYPE),
                subtype_filter: None,
            })
        );
    }

    /// CR 202.3 + CR 608.2c: Kellan, Daring Traveler — leading-if revealed-card
    /// gate with a mana-value bound must carry `FilterProp::Cmc` as
    /// `additional_filter`, not drop the suffix.
    #[test]
    fn strip_card_type_conditional_creature_with_mana_value_ceiling() {
        let (cond, body) = strip_card_type_conditional(
            "If it's a creature card with mana value 3 or less, put it into your hand.",
        );
        assert_eq!(body, "put it into your hand.");
        let Some(AbilityCondition::RevealedHasCardType {
            card_types,
            additional_filter,
            subtype_filter,
        }) = cond
        else {
            panic!("expected RevealedHasCardType with Cmc filter, got {cond:?}");
        };
        assert_eq!(card_types, vec![CoreType::Creature]);
        assert_eq!(
            additional_filter,
            Some(FilterProp::Cmc {
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 3 },
            })
        );
        assert!(subtype_filter.is_none());
    }

    /// CR 208.1 + CR 608.2c: the revealed/moved-card gate suffix must carry a
    /// power comparison whose threshold is a dynamic characteristic of the
    /// ability's source (Grenzo, Dungeon Warden: "creature card with power less
    /// than or equal to ~'s power").
    #[test]
    fn strip_card_type_conditional_creature_with_source_power_bound() {
        let (cond, body) = strip_card_type_conditional(
            "If it's a creature card with power less than or equal to ~'s power, \
             put it onto the battlefield.",
        );
        assert_eq!(body, "put it onto the battlefield.");
        let Some(AbilityCondition::RevealedHasCardType {
            card_types,
            additional_filter,
            ..
        }) = cond
        else {
            panic!("expected RevealedHasCardType, got {cond:?}");
        };
        assert_eq!(card_types, vec![CoreType::Creature]);
        assert_eq!(
            additional_filter,
            Some(FilterProp::PtComparison {
                stat: crate::types::ability::PtStat::Power,
                scope: crate::types::ability::PtValueScope::Current,
                comparator: Comparator::LE,
                value: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: crate::types::ability::ObjectScope::Source,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
            })
        );
    }

    /// CR 205.3m + CR 608.2c (Verification row 3): Descendants' Path —
    /// "If it's a creature card that shares a creature type with a creature you
    /// control, you may cast it …". The postnominal shared-quality clause must
    /// be consumed by the revealed-card gate suffix and wired onto
    /// `additional_filter` as a `SharesQuality{ CreatureType, Shares, Some(ref) }`,
    /// leaving a CLEAN effect body. Reverting the new arm makes
    /// `additional_filter` `None` and leaves the clause stranded in the body.
    #[test]
    fn strip_card_type_conditional_creature_that_shares_creature_type() {
        let (cond, body) = strip_card_type_conditional(
            "If it's a creature card that shares a creature type with a creature you control, \
             you may cast it without paying its mana cost.",
        );
        assert_eq!(body, "you may cast it without paying its mana cost.");
        let Some(AbilityCondition::RevealedHasCardType {
            card_types,
            additional_filter,
            subtype_filter,
        }) = cond
        else {
            panic!("expected RevealedHasCardType with SharesQuality filter, got {cond:?}");
        };
        assert_eq!(card_types, vec![CoreType::Creature]);
        assert!(subtype_filter.is_none());
        let Some(FilterProp::SharesQuality {
            quality,
            relation,
            reference,
        }) = additional_filter
        else {
            panic!("expected SharesQuality additional_filter, got {additional_filter:?}");
        };
        assert_eq!(quality, SharedQuality::CreatureType);
        assert_eq!(relation, SharedQualityRelation::Shares);
        // The load-bearing guard: the reference "a creature you control" must
        // have resolved. A `None` here is the always-true gate this fix removes.
        assert!(
            reference.is_some(),
            "reference 'a creature you control' must resolve to Some(_), got None"
        );
    }

    /// CR 205.3m (Verification row 4, GUARD): a reference-less shares clause
    /// ("that shares a creature type", with NO " with <ref>") must NOT be
    /// consumed — `parse_shared_quality_clause` returns `reference: None`, which
    /// `evaluate_shares_quality` treats as unconditionally true. The
    /// `reference: Some(_)` guard rejects it, so the arm consumes NOTHING: the
    /// gate carries no `additional_filter` and the clause stays in the body.
    /// Removing the guard flips both assertions.
    #[test]
    fn strip_card_type_conditional_shares_clause_without_reference_is_unconsumed() {
        let (cond, body) = strip_card_type_conditional(
            "If it's a creature card that shares a creature type, \
             you may cast it without paying its mana cost.",
        );
        let Some(AbilityCondition::RevealedHasCardType {
            additional_filter, ..
        }) = cond
        else {
            panic!("expected RevealedHasCardType, got {cond:?}");
        };
        assert!(
            additional_filter.is_none(),
            "reference-less shares clause must NOT be consumed (would emit an \
             always-true gate), got {additional_filter:?}"
        );
        assert!(
            // allow-noncombinator: test assertion on the leftover effect body, not parsing dispatch.
            body.trim_start().starts_with("that shares"),
            "the unconsumed clause must remain in the effect body, got {body:?}"
        );
    }
    /// CR 608.2c: Suffix-if peel (`strip_suffix_conditional`) must stay in lockstep
    /// with the leading-if `strip_card_type_conditional` mana-value gate.
    #[test]
    fn suffix_if_creature_with_mana_value_ceiling() {
        let (cond, body) = strip_suffix_conditional(
            "put it into your hand if it's a creature card with mana value 3 or less",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "put it into your hand");
        let Some(AbilityCondition::RevealedHasCardType {
            card_types,
            additional_filter,
            ..
        }) = cond
        else {
            panic!("expected suffix-if RevealedHasCardType, got {cond:?}");
        };
        assert_eq!(card_types, vec![CoreType::Creature]);
        assert_eq!(
            additional_filter,
            Some(FilterProp::Cmc {
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 3 },
            })
        );
    }

    /// CR 406.6 + CR 202.3: Exiled-card demonstrative gates share the same
    /// mana-value suffix surface as revealed-card gates.
    #[test]
    fn exiled_card_type_conditional_with_mana_value_ceiling() {
        let (cond, body) = parse_if_exiled_card_type_conditional(
            "If the exiled card is a creature card with mana value 2 or less, put it onto the battlefield.",
        )
        .expect("exiled-card MV gate must parse");
        assert_eq!(body, "put it onto the battlefield.");
        let AbilityCondition::RevealedHasCardType {
            card_types,
            additional_filter,
            ..
        } = cond
        else {
            panic!("expected RevealedHasCardType, got {cond:?}");
        };
        assert_eq!(card_types, vec![CoreType::Creature]);
        assert_eq!(
            additional_filter,
            Some(FilterProp::Cmc {
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 2 },
            })
        );
    }

    /// CR 608.2c: Regression guard for the subtype fall-through. parse_type_phrase_folding
    /// fully consumes "creature card of the chosen type" (CoreType + chosen-type
    /// property, empty leftover), but that phrase belongs to RevealedHasCardType
    /// (produced by strip_card_type_conditional in the chain path), not the
    /// present-target subtype filter. The references_subtype gate ensures the new
    /// subtype arm declines here rather than hijacking it into a TargetMatchesFilter
    /// — without the gate this regressed Herald's Horn (Dig + chosen-type reveal).
    #[test]
    fn if_its_a_creature_card_of_chosen_type_not_hijacked_by_subtype_arm() {
        let cond = try_nom_condition_as_ability_condition(
            "it's a creature card of the chosen type",
            &mut ParseContext::default(),
        );
        assert!(
            !matches!(cond, Some(AbilityCondition::TargetMatchesFilter { .. })),
            "CoreType chosen-type phrase must not be hijacked into a subtype \
             TargetMatchesFilter, got {cond:?}"
        );
    }

    /// CR 603.4 + CR 601.2 + CR 603.6c: Fblthp, the Lost (issue #2374) — library
    /// origin gate for the "draw two cards instead" rider.
    #[test]
    fn entered_from_library_or_cast_from_library_condition() {
        let cond = try_nom_condition_as_ability_condition(
            "it entered from your library or was cast from your library",
            &mut ParseContext::default(),
        );
        let Some(AbilityCondition::Or { conditions }) = cond else {
            panic!("expected Or condition, got {cond:?}");
        };
        assert_eq!(conditions.len(), 2);
        assert!(matches!(
            &conditions[0],
            AbilityCondition::ZoneChangeObjectMatchesFilter {
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                ..
            }
        ));
        assert!(matches!(
            &conditions[1],
            AbilityCondition::WasCast {
                zone: Some(Zone::Library)
            }
        ));
    }

    /// CR 608.2c: Full instead-clause assembly for Fblthp's ETB draw rider.
    #[test]
    fn fblthp_library_origin_instead_clause() {
        let InsteadLowering::Branch(instead) = try_parse_generic_instead_clause(
            "If it entered from your library or was cast from your library, draw two cards instead.",
            AbilityKind::Spell,
            &mut ParseContext::default(),
            false,
            None,
        ) else {
            panic!("instead clause must lower to a conditional branch");
        };
        assert!(matches!(&*instead.effect, Effect::Draw { .. }));
        let cond = instead
            .condition
            .as_ref()
            .expect("instead must carry condition");
        let AbilityCondition::ConditionInstead { inner } = cond else {
            panic!("expected ConditionInstead wrapper, got {cond:?}");
        };
        assert!(matches!(
            inner.as_ref(),
            AbilityCondition::Or { conditions } if conditions.len() == 2
        ));
    }

    /// CR 608.2c + CR 614.15: "instead only <subject>" keeps the override's subject
    /// (Kumena's Awakening, Golden Demise); Vona's Hunger is the sibling without "only".
    #[test]
    fn leading_instead_only_keeps_the_override_subject() {
        let parse = |text: &str| {
            let InsteadLowering::Branch(def) = try_parse_generic_instead_clause(
                text,
                AbilityKind::Spell,
                &mut ParseContext::default(),
                false,
                None,
            ) else {
                panic!("instead clause must lower to a conditional branch: {text}");
            };
            assert!(
                matches!(
                    &def.condition,
                    Some(AbilityCondition::ConditionInstead { inner })
                        if matches!(**inner, AbilityCondition::HasCityBlessing)
                ),
                "got {:?}",
                def.condition
            );
            def
        };

        let kumena = parse("If you have the city's blessing, instead only you draw a card.");
        assert!(
            matches!(
                &*kumena.effect,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                }
            ),
            "got {:?}",
            kumena.effect
        );
        assert_eq!(kumena.player_scope, None);

        let demise = parse(
            "If you have the city's blessing, instead only creatures your opponents control get -2/-2 until end of turn.",
        );
        let Effect::PumpAll {
            power: crate::types::ability::PtValue::Fixed(-2),
            toughness: crate::types::ability::PtValue::Fixed(-2),
            target: TargetFilter::Typed(filter),
        } = &*demise.effect
        else {
            panic!("expected a -2/-2 PumpAll, got {:?}", demise.effect);
        };
        assert!(filter.type_filters.contains(&TypeFilter::Creature));
        assert_eq!(filter.controller, Some(ControllerRef::Opponent));
        assert_eq!(demise.duration, Some(Duration::UntilEndOfTurn));

        let vona = parse(
            "If you have the city's blessing, instead each opponent sacrifices half the creatures they control of their choice, rounded up.",
        );
        assert!(
            matches!(&*vona.effect, Effect::Sacrifice { .. }),
            "got {:?}",
            vona.effect
        );
        assert_eq!(vona.player_scope, Some(PlayerFilter::Opponent));
    }

    /// CR 201.5 + CR 608.2c: `body_pronoun_override` applies strictly to the
    /// replacement body so condition pronouns still read the untouched enclosing
    /// trigger context, and `ctx` is restored after the call.
    ///
    /// Primary case grounded verbatim on **The Destined Black Mage** (FIC):
    /// `"If you have a full party, it deals 3 damage to each opponent instead."`
    ///
    /// Second helper probe: no printed card simultaneously pairs a `TriggeringSource`
    /// condition-side `"it"` pronoun (as in **Electrostatic Bolt**'s `"If it's an
    /// artifact creature, ..."`) with a `SelfRef` `DamageEachPlayer` instead-override
    /// body (as in **The Destined Black Mage**). We exercise the helper directly on
    /// that minimal composition to verify `lower_instead_condition` still reads the
    /// untouched enclosing trigger context (`ObjectScope::EventSource`) while the
    /// override body obeys `body_pronoun_override`.
    #[test]
    fn try_parse_generic_instead_clause_scopes_body_pronoun_override_without_touching_condition() {
        use crate::types::ability::{DamageSource, PlayerFilter};

        let mut ctx = ParseContext {
            in_trigger: true,
            object_pronoun_ref: Some(TargetFilter::TriggeringSource),
            ..ParseContext::default()
        };

        // (1) Printed card verbatim sentence — The Destined Black Mage (FIC).
        let black_mage_clause =
            "If you have a full party, it deals 3 damage to each opponent instead.";
        let InsteadLowering::Branch(bm_overridden) = try_parse_generic_instead_clause(
            black_mage_clause,
            AbilityKind::Spell,
            &mut ctx,
            false,
            Some(TargetFilter::SelfRef),
        ) else {
            panic!("The Destined Black Mage instead clause must lower to a branch");
        };
        assert_eq!(
            ctx.object_pronoun_ref,
            Some(TargetFilter::TriggeringSource),
            "with_object_pronoun_ref must restore enclosing ctx.object_pronoun_ref"
        );
        assert!(
            matches!(
                bm_overridden.condition.as_ref(),
                Some(AbilityCondition::ConditionInstead { .. })
            ),
            "expected ConditionInstead for full party, got {:?}",
            bm_overridden.condition
        );
        assert!(
            matches!(
                bm_overridden.effect.as_ref(),
                Effect::DamageEachPlayer {
                    amount: QuantityExpr::Fixed { value: 3 },
                    player_filter: PlayerFilter::Opponent,
                    damage_source: None,
                }
            ),
            "The Destined Black Mage override with Some(SelfRef) must bind 'it' to self (damage_source: None), got {:?}",
            bm_overridden.effect
        );

        // Paired control on The Destined Black Mage's verbatim sentence: with
        // `body_pronoun_override: None`, the exact same enclosing SpellCast ctx binds
        // "it" in the override body to `TriggeringSource`.
        let InsteadLowering::Branch(bm_unoverridden) = try_parse_generic_instead_clause(
            black_mage_clause,
            AbilityKind::Spell,
            &mut ctx,
            false,
            None,
        ) else {
            panic!("control instead clause must lower to a branch");
        };
        assert!(
            matches!(
                bm_unoverridden.effect.as_ref(),
                Effect::DamageEachPlayer {
                    amount: QuantityExpr::Fixed { value: 3 },
                    player_filter: PlayerFilter::Opponent,
                    damage_source: Some(DamageSource::TriggeringSource),
                }
            ),
            "control with None override must bind 'it' to TriggeringSource, got {:?}",
            bm_unoverridden.effect
        );

        // (2) Direct helper probe combining condition-side "it" (cf. Electrostatic Bolt)
        // with SelfRef DamageEachPlayer body override (cf. The Destined Black Mage) to
        // verify condition lowering reads the untouched enclosing TriggeringSource context.
        let probe_clause = "If it's a Saga spell, it deals 3 damage to each opponent instead.";
        let InsteadLowering::Branch(probe_overridden) = try_parse_generic_instead_clause(
            probe_clause,
            AbilityKind::Spell,
            &mut ctx,
            false,
            Some(TargetFilter::SelfRef),
        ) else {
            panic!("helper probe with body_pronoun_override must lower to a branch");
        };
        assert_eq!(
            ctx.object_pronoun_ref,
            Some(TargetFilter::TriggeringSource),
            "with_object_pronoun_ref must restore enclosing ctx.object_pronoun_ref"
        );
        let Some(AbilityCondition::ConditionInstead { inner }) =
            probe_overridden.condition.as_ref()
        else {
            panic!(
                "expected ConditionInstead, got {:?}",
                probe_overridden.condition
            );
        };
        assert!(
            matches!(
                inner.as_ref(),
                AbilityCondition::TargetMatchesFilter {
                    subject: ObjectScope::EventSource,
                    ..
                }
            ),
            "lower_instead_condition must read untouched enclosing trigger context, got {inner:?}"
        );
        assert!(
            matches!(
                probe_overridden.effect.as_ref(),
                Effect::DamageEachPlayer {
                    amount: QuantityExpr::Fixed { value: 3 },
                    player_filter: PlayerFilter::Opponent,
                    damage_source: None,
                }
            ),
            "override body with Some(SelfRef) must bind 'it' to self (damage_source: None), got {:?}",
            probe_overridden.effect
        );
    }

    /// L02 BB-FU4 narrowing fence (CR 601.2a + CR 707.10): the copy-correct
    /// `∃cast` And-wrap is applied ONLY to the "anywhere other than X"
    /// producer. The opposite-presupposition "you didn't cast it from X" arm
    /// stays a BARE `Not(WasCast{Some(X)})` — wrapping it would regress
    /// reanimate/copy semantics (a reanimated object correctly evaluates true
    /// there). This directly exercises both arms of the exact edited function:
    /// removing the wrap from line ~1090 flips the first assertion; adding a
    /// wrap to line ~1049 flips the second.
    #[test]
    fn bbfu4_only_anywhere_other_than_gains_existential_cast_conjunct() {
        // Positive-cast presupposition → And[WasCast{None}, Not(WasCast{Some(Hand)})].
        let (anywhere, rest_a) = strip_cast_from_zone_conditional(
            "if this spell was cast from anywhere other than your hand",
        );
        assert_eq!(rest_a, "");
        assert_eq!(
            anywhere,
            Some(AbilityCondition::And {
                conditions: vec![
                    AbilityCondition::WasCast { zone: None },
                    AbilityCondition::Not {
                        condition: Box::new(AbilityCondition::WasCast {
                            zone: Some(Zone::Hand)
                        }),
                    },
                ],
            }),
            "the 'anywhere other than' arm must gain the ∃cast And-wrap"
        );

        // Opposite presupposition → BARE Not, NO And-wrap.
        let (didnt, rest_d) =
            strip_cast_from_zone_conditional("if you didn't cast it from your hand");
        assert_eq!(rest_d, "");
        assert_eq!(
            didnt,
            Some(AbilityCondition::Not {
                condition: Box::new(AbilityCondition::WasCast {
                    zone: Some(Zone::Hand)
                }),
            }),
            "the 'didn't cast it from X' arm must stay a bare Not (no ∃cast conjunct)"
        );
    }

    /// CR 601.2a + CR 707.10 + CR 400.7: the negated-only cast-origin
    /// instead-condition fragment — 3 positive vectors (each asserting the
    /// literal And-wrap, so a constructor regression flips them red) + 6
    /// negative vectors (each naming its owner).
    #[test]
    fn cast_origin_instead_fragment_vectors() {
        for (text, zone) in [
            (
                "this spell was cast from anywhere other than your hand",
                Zone::Hand,
            ),
            (
                "this spell was cast from anywhere other than your graveyard",
                Zone::Graveyard,
            ),
            (
                "this spell was cast from anywhere other than exile",
                Zone::Exile,
            ),
        ] {
            assert_eq!(
                parse_cast_origin_instead_condition_fragment(text),
                Some(AbilityCondition::And {
                    conditions: vec![
                        AbilityCondition::WasCast { zone: None },
                        AbilityCondition::Not {
                            condition: Box::new(AbilityCondition::WasCast { zone: Some(zone) }),
                        },
                    ],
                }),
                "{text}"
            );
        }
        assert_eq!(
            parse_cast_origin_instead_condition_fragment("this spell was cast from your hand"),
            None,
            "bare hand: owned by parse_condition_text's bare arm"
        );
        assert_eq!(
            parse_cast_origin_instead_condition_fragment("this spell was cast from exile"),
            None,
            "bare exile (Fireball's cond): owned by parse_condition_text's bare arm"
        );
        assert_eq!(
            parse_cast_origin_instead_condition_fragment("you gained life"),
            None,
            "disjoint: no cast-origin phrase at all"
        );
        assert_eq!(
            parse_cast_origin_instead_condition_fragment(
                "this spell was cast from anywhere other than your hand, draw a card"
            ),
            None,
            "partial-trailing: all_consuming refuses the tail"
        );
        assert_eq!(
            parse_cast_origin_instead_condition_fragment(
                "this spell was cast from anywhere other than a graveyard"
            ),
            None,
            "article mismatch: only your hand / your graveyard / exile"
        );
        assert_eq!(
            parse_cast_origin_instead_condition_fragment(
                "it was cast from anywhere other than your hand"
            ),
            None,
            "subject mismatch: only this spell"
        );
    }

    /// `cast_origin_zone` is the single cast-origin zone alternation: the zone-literal
    /// `strip_cast_from_zone_conditional` arms and the instead fragment accept
    /// the same three zone phrases and map each to the same `Zone`, with the
    /// stripper arms keeping the original-case remainder after ", ".
    #[test]
    fn cast_origin_zone_shared_by_stripper_arms_and_instead_fragment() {
        for (phrase, zone) in [
            ("your hand", Zone::Hand),
            ("your graveyard", Zone::Graveyard),
            ("exile", Zone::Exile),
        ] {
            assert_eq!(cast_origin_zone(phrase).ok(), Some(("", zone)), "{phrase}");

            let not_cast_from = AbilityCondition::Not {
                condition: Box::new(AbilityCondition::WasCast { zone: Some(zone) }),
            };
            for prefix in ["if you didn't cast it from ", "if you didn’t cast it from "] {
                assert_eq!(
                    strip_cast_from_zone_conditional(&format!("{prefix}{phrase}, Draw a card")),
                    (Some(not_cast_from.clone()), "Draw a card".to_string()),
                    "{prefix}{phrase}"
                );
            }
            assert_eq!(
                strip_cast_from_zone_conditional(&format!(
                    "if you cast it from {phrase}, Draw a card"
                )),
                (
                    Some(AbilityCondition::WasCast { zone: Some(zone) }),
                    "Draw a card".to_string()
                ),
                "cast it from {phrase}"
            );
            assert_eq!(
                strip_cast_from_zone_conditional(&format!(
                    "then if this spell was cast from {phrase}, Draw a card"
                )),
                (
                    Some(AbilityCondition::WasCast { zone: Some(zone) }),
                    "Draw a card".to_string()
                ),
                "this spell was cast from {phrase}"
            );
            assert_eq!(
                strip_cast_from_zone_conditional(&format!(
                    "if this spell was cast from anywhere other than {phrase}, Draw a card"
                )),
                (
                    Some(and_wrapped_cast_origin(zone)),
                    "Draw a card".to_string()
                ),
                "this spell was cast from anywhere other than {phrase}"
            );
            assert_eq!(
                parse_cast_origin_instead_condition_fragment(&format!(
                    "this spell was cast from anywhere other than {phrase}"
                )),
                Some(and_wrapped_cast_origin(zone)),
                "instead fragment: {phrase}"
            );
        }
        assert!(
            cast_origin_zone("a graveyard").is_err(),
            "only your hand / your graveyard / exile"
        );
    }

    /// CR 603.4 + CR 601.2: `strip_cast_from_zone_conditional` delegates pronoun
    /// recognition to the shared `nom_primitives::parse_object_recipient_pronoun`
    /// building block, accepting verbatim printed clauses (`Angel of the Dire
    /// Hour`, `Phage the Untouchable`) and all four object pronouns while
    /// rejecting word-boundary collisions ("hero", "item", "it's").
    #[test]
    fn cast_from_zone_conditional_delegates_to_shared_object_pronoun_combinator() {
        // Verbatim printed cards from MTGJSON 5.3.0+20261217:
        // - Angel of the Dire Hour: "When this creature enters, if you cast it from your hand, exile all attacking creatures."
        // - Phage the Untouchable: "When Phage enters, if you didn't cast it from your hand, you lose the game."
        assert_eq!(
            strip_cast_from_zone_conditional(
                "if you cast it from your hand, exile all attacking creatures."
            ),
            (
                Some(AbilityCondition::WasCast {
                    zone: Some(Zone::Hand)
                }),
                "exile all attacking creatures.".to_string()
            ),
            "verbatim Angel of the Dire Hour positive 'it' clause"
        );
        assert_eq!(
            strip_cast_from_zone_conditional(
                "if you didn't cast it from your hand, you lose the game."
            ),
            (
                Some(AbilityCondition::Not {
                    condition: Box::new(AbilityCondition::WasCast {
                        zone: Some(Zone::Hand)
                    }),
                }),
                "you lose the game.".to_string()
            ),
            "verbatim Phage the Untouchable negated 'it' clause"
        );

        // Synthetic combinator probes: 0 printed cards in MTGJSON 5.3.0+20261217
        // combine gendered/plural pronouns ("him"/"her"/"them") with "from your
        // <zone>". Nearest printed cards: Uldaros Theorix ("if you cast him"),
        // Ran and Shaw ("if you cast them"), Angel of the Dire Hour ("if you
        // cast it from your hand"), Phage the Untouchable ("if you didn't cast
        // it from your hand"). Exercises the shared `parse_object_recipient_pronoun`
        // building block across all remaining pronoun arms.
        for pronoun in ["him", "her", "them"] {
            assert_eq!(
                strip_cast_from_zone_conditional(&format!(
                    "if you cast {pronoun} from your hand, exile all attacking creatures."
                )),
                (
                    Some(AbilityCondition::WasCast {
                        zone: Some(Zone::Hand)
                    }),
                    "exile all attacking creatures.".to_string()
                ),
                "synthetic positive pronoun {pronoun}"
            );
            assert_eq!(
                strip_cast_from_zone_conditional(&format!(
                    "if you didn't cast {pronoun} from your hand, you lose the game."
                )),
                (
                    Some(AbilityCondition::Not {
                        condition: Box::new(AbilityCondition::WasCast {
                            zone: Some(Zone::Hand)
                        }),
                    }),
                    "you lose the game.".to_string()
                ),
                "synthetic negated pronoun {pronoun}"
            );
        }

        // Negative word-boundary probes: prefix collisions must not match.
        for bad in ["hero", "item", "it's"] {
            let pos_input =
                format!("if you cast {bad} from your hand, exile all attacking creatures.");
            assert_eq!(
                strip_cast_from_zone_conditional(&pos_input),
                (None, pos_input.clone()),
                "word-boundary guard must reject positive '{bad}'"
            );
            let neg_input = format!("if you didn't cast {bad} from your hand, you lose the game.");
            assert_eq!(
                strip_cast_from_zone_conditional(&neg_input),
                (None, neg_input.clone()),
                "word-boundary guard must reject negated '{bad}'"
            );
        }
    }

    /// CR 608.2c: ETB base draw + library-origin instead override chain.
    #[test]
    fn fblthp_etb_draw_chain_with_library_instead() {
        let def = parse_effect_chain(
            "Draw a card. If it entered from your library or was cast from your library, draw two cards instead.",
            AbilityKind::Spell,
        );
        assert!(matches!(&*def.effect, Effect::Draw { .. }));
        let sub = def
            .sub_ability
            .as_ref()
            .expect("expected instead sub_ability");
        assert!(matches!(
            &*sub.effect,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 2 },
                ..
            }
        ));
        let cond = sub.condition.as_ref().expect("instead sub must be gated");
        assert!(matches!(
            cond,
            AbilityCondition::ConditionInstead { inner }
                if matches!(inner.as_ref(), AbilityCondition::Or { .. })
        ));
    }

    /// CR 611.2b + CR 115.1: Shackle Slinger's "it's tapped" binds the tapped
    /// status to the chosen target (CR 115.1: targets) via `TargetMatchesFilter`.
    #[test]
    fn anaphoric_status_its_tapped_targets_chosen_creature() {
        let cond =
            try_nom_condition_as_ability_condition("it's tapped", &mut ParseContext::default())
                .expect("'it's tapped' should parse");
        match cond {
            AbilityCondition::TargetMatchesFilter {
                filter, use_lki, ..
            } => {
                assert!(!use_lki, "present-tense status uses current state");
                assert_eq!(
                    filter,
                    TargetFilter::Typed(TypedFilter {
                        properties: vec![FilterProp::Tapped],
                        ..Default::default()
                    })
                );
            }
            other => panic!("expected TargetMatchesFilter, got {other:?}"),
        }
    }

    /// CR 701.60b + CR 115.1: Agrus Kos's "it's suspected" binds the suspected
    /// designation to the chosen target (CR 115.1: targets) via `TargetMatchesFilter`.
    #[test]
    fn anaphoric_status_its_suspected_targets_chosen_creature() {
        let cond =
            try_nom_condition_as_ability_condition("it's suspected", &mut ParseContext::default())
                .expect("'it's suspected' should parse");
        assert_eq!(
            cond,
            AbilityCondition::TargetMatchesFilter {
                filter: TargetFilter::Typed(TypedFilter {
                    properties: vec![FilterProp::Suspected],
                    ..Default::default()
                }),
                use_lki: false,
                subject_slot: None,
                subject: ObjectScope::Target,
            }
        );
    }

    /// CR 701.60b + CR 601.2b: Repeat Offender's self-referential "~ is suspected"
    /// (an activated ability that carries no chosen target) binds to the SOURCE via
    /// `SourceMatchesFilter`, not `TargetMatchesFilter` — an absent target would
    /// never satisfy the gate. "this creature is suspected" resolves identically.
    #[test]
    fn anaphoric_status_self_suspected_reads_source() {
        let expected = AbilityCondition::SourceMatchesFilter {
            filter: TargetFilter::Typed(TypedFilter {
                properties: vec![FilterProp::Suspected],
                ..Default::default()
            }),
        };
        for text in ["~ is suspected", "this creature is suspected"] {
            let cond = try_nom_condition_as_ability_condition(text, &mut ParseContext::default())
                .unwrap_or_else(|| panic!("{text} should parse"));
            assert_eq!(cond, expected, "{text}");
        }
    }

    /// The anaphoric-status arm must not poach type phrases: "it's a Goblin" still
    /// routes to the `TargetMatchesFilter` subtype arm (a `Goblin` subtype filter),
    /// not the status recognizer (which only knows tapped/suspected).
    #[test]
    fn anaphoric_status_does_not_poach_its_a_type() {
        let cond =
            try_nom_condition_as_ability_condition("it's a Goblin", &mut ParseContext::default())
                .expect("'it's a Goblin' should still parse via the type arm");
        match cond {
            AbilityCondition::TargetMatchesFilter { filter, .. } => match filter {
                TargetFilter::Typed(typed) => {
                    assert!(
                        typed
                            .type_filters
                            .iter()
                            .any(type_filter_references_subtype),
                        "expected a subtype filter, got {typed:?}"
                    );
                    assert!(
                        !typed.properties.contains(&FilterProp::Tapped)
                            && !typed.properties.contains(&FilterProp::Suspected),
                        "type arm must not carry a status prop"
                    );
                }
                other => panic!("expected Typed filter, got {other:?}"),
            },
            other => panic!("expected TargetMatchesFilter, got {other:?}"),
        }
    }

    /// CR 702.171b: Caustic Bronco's "~ isn't saddled" lowers to
    /// `Not { SourceMatchesFilter { Typed([IsSaddled]) } }` — the runtime seam the
    /// saddled designation is evaluated through (no dedicated `AbilityCondition`).
    #[test]
    fn source_isnt_saddled_lowers_to_not_source_matches_filter() {
        let cond =
            try_nom_condition_as_ability_condition("~ isn't saddled", &mut ParseContext::default())
                .expect("'~ isn't saddled' should parse");
        match cond {
            AbilityCondition::Not { condition } => match *condition {
                AbilityCondition::SourceMatchesFilter { filter } => {
                    assert_eq!(
                        filter,
                        TargetFilter::Typed(TypedFilter {
                            properties: vec![FilterProp::IsSaddled],
                            ..Default::default()
                        })
                    );
                }
                other => panic!("expected SourceMatchesFilter, got {other:?}"),
            },
            other => panic!("expected Not, got {other:?}"),
        }
    }

    /// CR 702.171b: the affirmative "~ is saddled" lowers to the bare
    /// `SourceMatchesFilter` (un-negated sibling of the test above).
    #[test]
    fn source_is_saddled_lowers_to_source_matches_filter() {
        let cond =
            try_nom_condition_as_ability_condition("~ is saddled", &mut ParseContext::default())
                .expect("'~ is saddled' should parse");
        assert_eq!(
            cond,
            AbilityCondition::SourceMatchesFilter {
                filter: TargetFilter::Typed(TypedFilter {
                    properties: vec![FilterProp::IsSaddled],
                    ..Default::default()
                }),
            }
        );
    }

    /// CR 508.1k + CR 509.1g + CR 506.5 + CR 608.2c: the source-anaphoric
    /// combat-state static conditions bridge to `SourceMatchesFilter` against
    /// the ability source with the matching runtime `FilterProp`. This is the
    /// building-block-level guard for the whole class (not one card): if any
    /// arm regresses to `None`, the in-effect `if he's attacking/blocking`
    /// rider is silently dropped and the gated sub-effects fire
    /// unconditionally (The Incredible Hulk's Enrage untap + extra combat).
    #[test]
    fn source_combat_state_conditions_bridge_to_source_matches_filter() {
        let cases = [
            (
                StaticCondition::SourceIsAttacking,
                vec![FilterProp::Attacking {
                    scope: Default::default(),
                    defender: None,
                }],
            ),
            (
                StaticCondition::SourceIsBlocking,
                vec![FilterProp::Blocking],
            ),
            (
                StaticCondition::SourceAttackingAlone,
                vec![FilterProp::AttackingAlone],
            ),
        ];
        for (sc, props) in cases {
            let mapped = static_condition_to_ability_condition(&sc, &mut ParseContext::default());
            assert_eq!(
                mapped,
                Some(AbilityCondition::SourceMatchesFilter {
                    filter: TargetFilter::Typed(TypedFilter {
                        properties: props,
                        ..Default::default()
                    }),
                }),
                "{sc:?} must bridge to SourceMatchesFilter, not None"
            );
        }
        // `SourceIsBlocked` has no clean 1:1 runtime FilterProp and must stay
        // unmapped (left in the `=> None` bucket) — guards against accidentally
        // moving it out alongside the bridged siblings.
        assert_eq!(
            static_condition_to_ability_condition(
                &StaticCondition::SourceIsBlocked,
                &mut ParseContext::default()
            ),
            None,
            "SourceIsBlocked must remain unmapped (no clean FilterProp::Blocked)"
        );
    }

    /// CR 400.7 + CR 608.2c: the per-target "entered this turn" detector (a)
    /// recognizes both the filter-named subject ("the creature you control") and
    /// the anaphor ("it"), carrying the subject's type + controller and appending
    /// `EnteredThisTurn`. The subject_slot is `None` at parse time — the two-target
    /// counter rewrite sets it to `Some(0)`.
    #[test]
    fn entered_this_turn_detector_named_and_anaphor_subjects() {
        // Filter-named subject keeps its controller (You).
        let cond = parse_target_entered_this_turn_condition_text(
            "the creature you control entered this turn",
        )
        .expect("named-filter subject parses");
        match cond {
            AbilityCondition::TargetMatchesFilter {
                filter: TargetFilter::Typed(tf),
                use_lki,
                subject_slot,
                subject: ObjectScope::Target,
            } => {
                assert!(tf.type_filters.contains(&TypeFilter::Creature));
                assert_eq!(tf.controller, Some(ControllerRef::You));
                assert!(tf.properties.contains(&FilterProp::EnteredThisTurn));
                assert!(
                    !use_lki,
                    "creature is on the battlefield — live state (CR 400.7)"
                );
                assert_eq!(
                    subject_slot, None,
                    "slot binding is set later by the rewrite"
                );
            }
            other => panic!("expected TargetMatchesFilter, got {other:?}"),
        }

        // Anaphor subject defaults to creature() (no controller restriction).
        let cond = parse_target_entered_this_turn_condition_text("it entered this turn")
            .expect("anaphor subject parses");
        match cond {
            AbilityCondition::TargetMatchesFilter {
                filter: TargetFilter::Typed(tf),
                ..
            } => {
                assert!(tf.type_filters.contains(&TypeFilter::Creature));
                assert!(tf.properties.contains(&FilterProp::EnteredThisTurn));
            }
            other => panic!("expected TargetMatchesFilter, got {other:?}"),
        }
    }

    /// A2 over-fire guards: `all_consuming` must reject the control-count,
    /// existential, and source-referential forms so they still reach their own
    /// recognizers (QuantityCheck / SourceEnteredThisTurn) rather than being
    /// cannibalized into a per-target `TargetMatchesFilter`.
    #[test]
    fn entered_this_turn_detector_rejects_non_per_target_forms() {
        assert!(
            parse_target_entered_this_turn_condition_text(
                "you control a creature that entered this turn"
            )
            .is_none(),
            "control-count form must not parse as the per-target detector"
        );
        assert!(
            parse_target_entered_this_turn_condition_text(
                "a creature entered the battlefield this turn"
            )
            .is_none(),
            "existential form must not parse as the per-target detector"
        );
        assert!(
            parse_target_entered_this_turn_condition_text("~ entered this turn").is_none(),
            "source-referential form stays with SourceEnteredThisTurn"
        );
    }

    /// The dispatcher routes the filter-named form to the new per-target detector
    /// (proving the registration point), and does NOT route the control-count
    /// form to it.
    #[test]
    fn dispatcher_routes_entered_this_turn_to_per_target_detector() {
        let routed = try_nom_condition_as_ability_condition(
            "the creature you control entered this turn",
            &mut ParseContext::default(),
        );
        assert!(
            matches!(
                routed,
                Some(AbilityCondition::TargetMatchesFilter {
                    subject_slot: None,
                    ..
                })
            ),
            "dispatcher routes the named-subject entered-this-turn gate to the detector, got {routed:?}"
        );
    }

    // ---- "you control a <noun> of each <dimension>" (Coalition Victory) ----

    /// CR 305.6: the single-clause recognizer expands "a land of each basic land
    /// type" into one `ControllerControlsMatching{land.subtype(x).You}` per basic
    /// land type, in canonical order.
    #[test]
    fn of_each_basic_land_type_expands_to_five_subtypes() {
        let cond =
            parse_you_control_of_each_condition_text("you control a land of each basic land type")
                .expect("clause must parse");
        let AbilityCondition::And { conditions } = cond else {
            panic!("expected And, got {cond:?}");
        };
        let subtypes: Vec<String> = conditions
            .iter()
            .map(|c| match c {
                AbilityCondition::ControllerControlsMatching {
                    filter: TargetFilter::Typed(tf),
                } => {
                    assert_eq!(tf.controller, Some(ControllerRef::You));
                    assert!(tf
                        .type_filters
                        .iter()
                        .any(|t| matches!(t, TypeFilter::Land)));
                    tf.get_subtype().expect("subtype").to_string()
                }
                other => panic!("expected ControllerControlsMatching land, got {other:?}"),
            })
            .collect();
        assert_eq!(
            subtypes,
            vec!["Plains", "Island", "Swamp", "Mountain", "Forest"]
        );
    }

    /// CR 105.1: "a creature of each color" expands to one
    /// `ControllerControlsMatching{creature.HasColor(c).You}` per WUBRG color.
    #[test]
    fn of_each_color_expands_to_five_colors() {
        let cond = parse_you_control_of_each_condition_text("you control a creature of each color")
            .expect("clause must parse");
        let AbilityCondition::And { conditions } = cond else {
            panic!("expected And, got {cond:?}");
        };
        let colors: Vec<ManaColor> = conditions
            .iter()
            .map(|c| match c {
                AbilityCondition::ControllerControlsMatching {
                    filter: TargetFilter::Typed(tf),
                } => {
                    assert_eq!(tf.controller, Some(ControllerRef::You));
                    assert!(tf
                        .type_filters
                        .iter()
                        .any(|t| matches!(t, TypeFilter::Creature)));
                    match tf.properties.as_slice() {
                        [FilterProp::HasColor { color }] => *color,
                        other => panic!("expected single HasColor prop, got {other:?}"),
                    }
                }
                other => panic!("expected ControllerControlsMatching creature, got {other:?}"),
            })
            .collect();
        assert_eq!(colors, ManaColor::ALL.to_vec());
    }

    /// CR 105.1: "a permanent of each color" (Spirit of Resistance's inner clause)
    /// parses to the same 5-color permanent expansion. This exercises the
    /// building-block for that card's dimension; note that Spirit of Resistance's
    /// static "as long as" path resolves through a SEPARATE `ParsedCondition`
    /// parser (`oracle_condition.rs`) and is unaffected by this recognizer.
    #[test]
    fn of_each_color_permanent_variant_parses() {
        let cond =
            parse_you_control_of_each_condition_text("you control a permanent of each color")
                .expect("permanent clause must parse");
        let AbilityCondition::And { conditions } = cond else {
            panic!("expected And, got {cond:?}");
        };
        assert_eq!(conditions.len(), 5);
        for c in &conditions {
            let AbilityCondition::ControllerControlsMatching {
                filter: TargetFilter::Typed(tf),
            } = c
            else {
                panic!("expected ControllerControlsMatching, got {c:?}");
            };
            assert!(tf
                .type_filters
                .iter()
                .any(|t| matches!(t, TypeFilter::Permanent)));
            assert!(tf
                .properties
                .iter()
                .any(|p| matches!(p, FilterProp::HasColor { .. })));
        }
    }

    /// The `"you control"` possessive scopes BOTH clauses, so the recognizer binds
    /// the conjunction itself: "you control a land of each basic land type and a
    /// creature of each color" → a flat `And` of all 10 members (5 lands + 5
    /// colors). The generic top-level splitter would strip "you control" off the
    /// second conjunct, which is why the conjunction lives inside this recognizer.
    #[test]
    fn of_each_recognizer_binds_the_shared_subject_conjunction() {
        let cond = parse_you_control_of_each_condition_text(
            "you control a land of each basic land type and a creature of each color",
        )
        .expect("full conjunction must parse");
        let AbilityCondition::And { conditions } = cond else {
            panic!("expected And, got {cond:?}");
        };
        assert_eq!(conditions.len(), 10, "5 basic land types + 5 colors");
        // A bare clause with no leading subject must NOT parse (the possessive is
        // mandatory — this is a controller-scoped condition).
        assert!(
            parse_you_control_of_each_condition_text("a creature of each color").is_none(),
            "the 'you control' subject is required"
        );
    }

    /// Isolates the trailing-if router: `strip_suffix_conditional` on Coalition
    /// Victory's whole sentence must peel the effect and return the composed
    /// `And{[…10 members]}` condition.
    #[test]
    fn strip_suffix_conditional_composes_coalition_victory() {
        let (cond, body) = strip_suffix_conditional(
            "You win the game if you control a land of each basic land type and a creature of each color",
            &mut ParseContext::default(),
        );
        assert_eq!(body, "You win the game");
        let Some(AbilityCondition::And { conditions }) = cond else {
            panic!("expected And, got {cond:?}");
        };
        assert_eq!(conditions.len(), 10);
    }

    /// CR 104.2b + CR 608.2c: Coalition Victory's whole condition attaches to the
    /// parsed ability as a flat `And{[10× ControllerControlsMatching]}` (5 basic
    /// land subtypes + 5 colors). Revert guard: on pre-fix code `condition` is
    /// `None` (the win-condition was dropped and the win fired unconditionally).
    #[test]
    fn coalition_victory_attaches_full_ten_member_condition() {
        let parsed = parse_oracle_text(
            "You win the game if you control a land of each basic land type and a creature of each color.",
            "Coalition Victory",
            &[],
            &["Sorcery".to_string()],
            &[],
        );
        let ability = parsed
            .abilities
            .iter()
            .find(|a| matches!(*a.effect, Effect::WinTheGame { .. }))
            .expect("Coalition Victory must parse a WinTheGame ability");
        let Some(AbilityCondition::And { conditions }) = ability.condition.clone() else {
            panic!("expected And condition, got {:?}", ability.condition);
        };
        assert_eq!(conditions.len(), 10, "5 basic land types + 5 colors");
        // 5 land-subtype members, controller-scoped.
        let land_subtypes: Vec<String> = conditions
            .iter()
            .filter_map(|c| match c {
                AbilityCondition::ControllerControlsMatching {
                    filter: TargetFilter::Typed(tf),
                } if tf.get_subtype().is_some() => {
                    assert_eq!(tf.controller, Some(ControllerRef::You));
                    Some(tf.get_subtype().unwrap().to_string())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            land_subtypes,
            vec!["Plains", "Island", "Swamp", "Mountain", "Forest"]
        );
        // 5 color members via HasColor, controller-scoped.
        let colors: Vec<ManaColor> = conditions
            .iter()
            .filter_map(|c| match c {
                AbilityCondition::ControllerControlsMatching {
                    filter: TargetFilter::Typed(tf),
                } => tf.properties.iter().find_map(|p| match p {
                    FilterProp::HasColor { color } => {
                        assert_eq!(tf.controller, Some(ControllerRef::You));
                        Some(*color)
                    }
                    _ => None,
                }),
                _ => None,
            })
            .collect();
        assert_eq!(colors, ManaColor::ALL.to_vec());
    }

    /// CR 508.6 + CR 608.2c (Matt M2): the `SpecificPlayer` attack endpoint
    /// is refused by the initial-verb bridge on either side.
    /// `PlayerScope::SpecificPlayer` is duration-timing-only and the
    /// condition authority rejects it, so mapping the endpoint would bridge
    /// a matching ledger entry to a condition that still yields false (or
    /// true under `Not`). CR 603.7a + CR 109.4 (Matt R7-F5): the
    /// `ChosenPlayer` endpoint bridges only with the matching stamped
    /// delayed context (creation stamps the temporal binding's player);
    /// without it — or with a mismatched index — it stays unrepresented.
    /// The declared-target positive still bridges to `Target`/`Controller`;
    /// evaluation cells live in `player_attacked_player_predicate_matrix`.
    #[test]
    fn initial_verb_bridge_refuses_specific_player_attack_endpoint() {
        use crate::types::player::PlayerId;

        let p1 = PlayerId(1);
        for (attacker, defender) in [
            (ControllerRef::SpecificPlayer { id: p1 }, ControllerRef::You),
            (ControllerRef::You, ControllerRef::SpecificPlayer { id: p1 }),
        ] {
            let sc = StaticCondition::PlayerAttackedPlayer { attacker, defender };
            assert_eq!(
                static_condition_to_ability_condition(&sc, &mut ParseContext::default()),
                None
            );
        }
        // CR 603.7a + CR 109.4 (Matt R7-F5): a `ChosenPlayer` endpoint
        // resolves only against the target delayed-trigger creation stamps,
        // so without the stamped context the bridge refuses it (the
        // immediate Choose→conditional misfire). A non-matching index is
        // refused too — creation stamps only the temporal binding's player.
        // With the matching stamp the mapping keeps working (Faramir's path).
        let sc = StaticCondition::PlayerAttackedPlayer {
            attacker: ControllerRef::ChosenPlayer { index: 0 },
            defender: ControllerRef::You,
        };
        assert_eq!(
            static_condition_to_ability_condition(&sc, &mut ParseContext::default()),
            None,
            "a ChosenPlayer attack endpoint without the stamped delayed \
             context must stay unrepresented, not silently bind Target"
        );
        let mismatched = StaticCondition::PlayerAttackedPlayer {
            attacker: ControllerRef::ChosenPlayer { index: 1 },
            defender: ControllerRef::You,
        };
        assert_eq!(
            static_condition_to_ability_condition(
                &mismatched,
                &mut ParseContext {
                    stamped_delayed_chosen_player: Some(0),
                    ..ParseContext::default()
                },
            ),
            None,
            "a non-matching stamp index must also stay unrepresented"
        );
        assert_eq!(
            static_condition_to_ability_condition(
                &sc,
                &mut ParseContext {
                    stamped_delayed_chosen_player: Some(0),
                    ..ParseContext::default()
                },
            ),
            Some(AbilityCondition::PlayerAttackedPlayer {
                attacker: PlayerScope::Target,
                defender: PlayerScope::Controller,
            }),
            "a ChosenPlayer attack endpoint with the matching stamp must keep bridging"
        );
    }

    /// CR 614.1c + CR 614.12 (V-L6): only a single-core-type, unqualified,
    /// affirmative "if it's a <type>" gate converts to the entry-this-way gate.
    #[test]
    fn card_type_condition_as_entry_this_way_cases() {
        let revealed = |card_types: Vec<CoreType>| AbilityCondition::RevealedHasCardType {
            card_types,
            additional_filter: None,
            subtype_filter: None,
        };
        assert_eq!(
            card_type_condition_as_entry_this_way(&revealed(vec![CoreType::Creature])),
            Some(AbilityCondition::ZoneChangedThisWay {
                filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)),
                destination: Some(Zone::Battlefield),
                arrival_controller: None,
            })
        );
        assert_eq!(
            card_type_condition_as_entry_this_way(&AbilityCondition::RevealedHasCardType {
                card_types: vec![CoreType::Creature],
                additional_filter: Some(FilterProp::Token),
                subtype_filter: None,
            }),
            None
        );
        assert_eq!(
            card_type_condition_as_entry_this_way(&AbilityCondition::RevealedHasCardType {
                card_types: vec![CoreType::Creature],
                additional_filter: None,
                subtype_filter: Some(Box::new(TargetFilter::Typed(TypedFilter::new(
                    TypeFilter::Subtype("Hero".to_string()),
                )))),
            }),
            None
        );
        // CR 614.1c + CR 614.12: several types fold into an any-of entry gate.
        assert_eq!(
            card_type_condition_as_entry_this_way(&revealed(vec![
                CoreType::Artifact,
                CoreType::Creature
            ])),
            Some(AbilityCondition::ZoneChangedThisWay {
                filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::AnyOf(vec![
                    TypeFilter::Artifact,
                    TypeFilter::Creature,
                ]))),
                destination: Some(Zone::Battlefield),
                arrival_controller: None,
            })
        );
        assert_eq!(
            card_type_condition_as_entry_this_way(&revealed(vec![])),
            None
        );
        assert_eq!(
            card_type_condition_as_entry_this_way(&AbilityCondition::Not {
                condition: Box::new(revealed(vec![CoreType::Creature])),
            }),
            None
        );
        assert_eq!(
            card_type_condition_as_entry_this_way(&AbilityCondition::ZoneChangedThisWay {
                filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)),
                destination: Some(Zone::Battlefield),
                arrival_controller: None,
            }),
            None
        );
    }

    /// CR 706.2 + CR 608.2c: "If the roll was N or higher" (Monoxa, Midway
    /// Manager) reads the triggering die roll's result through the event-context
    /// amount, `EventContextAmount >= N`, both as the building block and through
    /// the production condition dispatcher. The grammar is exactly "the roll was
    /// N or higher": a bare number or a trailing word stays unparsed, and the
    /// "the result is" arm keeps its own reading.
    #[test]
    fn the_roll_was_n_or_higher_reads_the_triggering_roll() {
        let at_least = |value: i32| AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount,
            },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value },
        };
        assert_eq!(
            parse_die_result_condition("the roll was 4 or higher"),
            Some(at_least(4))
        );
        assert_eq!(
            parse_die_result_condition("the roll was 5 or higher"),
            Some(at_least(5))
        );
        assert_eq!(
            try_nom_condition_as_ability_condition(
                "the roll was 4 or higher",
                &mut ParseContext::default()
            ),
            Some(at_least(4)),
            "the production dispatcher reaches the arm"
        );
        assert_eq!(
            parse_die_result_condition("you rolled 6 or higher"),
            parse_die_result_condition("the roll was 6 or higher"),
        );
        assert!(parse_die_result_condition("you rolled 6 or higher").is_some());
        assert_eq!(parse_die_result_condition("you rolled 6"), None);
        // CR 706.4: "you rolled N exactly K times" counts matching results.
        let six_exactly_seven = Some(AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::DieResultCount {
                    filter: Some(DieResultFilter::Exact(vec![6])),
                    tally: DieResultTally::EveryResult,
                },
            },
            comparator: Comparator::EQ,
            rhs: QuantityExpr::Fixed { value: 7 },
        });
        assert_eq!(
            parse_die_result_condition("you rolled 6 exactly seven times"),
            six_exactly_seven
        );
        assert_eq!(
            parse_die_result_condition("you rolled 6 exactly 7 times"),
            six_exactly_seven
        );
        assert_eq!(
            parse_die_result_condition("you rolled 6 exactly seven"),
            None
        );
        assert_eq!(parse_die_result_condition("you rolled 6 seven times"), None);
        assert_eq!(
            try_nom_condition_as_ability_condition(
                "you rolled 6 exactly seven times",
                &mut ParseContext::default()
            ),
            six_exactly_seven,
            "the production dispatcher reaches the exactly-K-times arm"
        );
        assert_eq!(parse_die_result_condition("the roll was 4"), None);
        assert_eq!(
            parse_die_result_condition("the roll was 4 or higher than"),
            None
        );
        assert_eq!(
            parse_die_result_condition("the result is 3 or less"),
            Some(AbilityCondition::PreviousEffectAmount {
                comparator: Comparator::LE,
                rhs: QuantityExpr::Fixed { value: 3 },
                channel: DamageChannel::Total,
            })
        );
    }
}

#[cfg(test)]
mod referent_owner_tests {
    //! The referent-predicate owner and its single writer (P3 S1b): the delegate-equality table
    //! (every entry point that accepts a clause returns exactly the owner's condition) and the
    //! source-level single-writer guard.

    use super::*;
    use crate::types::ability::{extract_target_filter_from_effect, SacrificeSelection};

    /// Real printed clauses (Oracle text verbatim from MTGJSON), lowercase, without the leading
    /// "if": (card, clause, surface the owner must accept it on).
    const OWNER_CLAUSES: &[(&str, &str, ReferentSurface)] = &[
        (
            "Sold Out",
            "it was dealt damage this turn",
            ReferentSurface::Reflexive,
        ),
        (
            "Brackish Blunder",
            "it was tapped",
            ReferentSurface::Reflexive,
        ),
        (
            "Consuming Ashes",
            "it had mana value 3 or less",
            ReferentSurface::Reflexive,
        ),
        (
            "Driftgloom Coyote",
            "that creature had power 2 or less",
            ReferentSurface::Reflexive,
        ),
        (
            "Wisecrack",
            "that creature is attacking",
            ReferentSurface::Reflexive,
        ),
        (
            "Depressurize",
            "that creature's power is 0 or less",
            ReferentSurface::DemonstrativeStat,
        ),
        (
            "Gore Vassal",
            "that creature's toughness is 1 or greater",
            ReferentSurface::DemonstrativeStat,
        ),
        (
            "Strider, Ranger of the North",
            "that creature has power 4 or greater",
            ReferentSurface::DemonstrativeStat,
        ),
        (
            "Fatal Push",
            "it has mana value 2 or less",
            ReferentSurface::ManaValueFixed,
        ),
        (
            "Tainted Treats",
            "its mana value was 4 or less",
            ReferentSurface::ManaValueFixed,
        ),
        (
            "Extinguish the Light",
            "its mana value was 3 or less",
            ReferentSurface::ManaValueFixed,
        ),
        (
            "Cosmic Rebirth",
            "it has mana value 3 or less",
            ReferentSurface::ManaValueFixed,
        ),
        (
            "Dispersal Shield",
            "its mana value is less than or equal to the greatest mana value among permanents you control",
            ReferentSurface::ManaValueDynamic,
        ),
        (
            "Anchor to Reality",
            "it has mana value less than the sacrificed permanent's mana value",
            ReferentSurface::ManaValueDynamic,
        ),
        (
            "Coiling Rebirth",
            "that creature isn't legendary",
            ReferentSurface::Supertype,
        ),
        ("Ancient Animus", "it's legendary", ReferentSurface::Supertype),
        (
            "Molten Rain",
            "that land was nonbasic",
            ReferentSurface::PastNounQuality,
        ),
        (
            "Thermokarst",
            "that land was a snow land",
            ReferentSurface::PastNounQuality,
        ),
        (
            "Icequake",
            "that land was a snow land",
            ReferentSurface::PastNounQuality,
        ),
        (
            "Feast of Worms",
            "that land was legendary",
            ReferentSurface::PastNounQuality,
        ),
        (
            "Ent's Fury",
            "its power is 4 or greater",
            ReferentSurface::ItsStat,
        ),
        ("Savage Swipe", "its power is 2", ReferentSurface::ItsStat),
        (
            "Welcome to the Fold",
            "its toughness is 2 or less",
            ReferentSurface::ItsStat,
        ),
        (
            "Tribute to the World Tree",
            "its power is 3 or greater",
            ReferentSurface::ItsStat,
        ),
        (
            "Lily Bowen, Raging Grandma",
            "its power is 16 or less",
            ReferentSurface::ItsStat,
        ),
        (
            "Hog-Monkey Rampage",
            "it has power 4 or greater",
            ReferentSurface::ItsStat,
        ),
        (
            "Break Out",
            "that card has mana value 2 or less",
            ReferentSurface::NounManaValue,
        ),
        (
            "Turntimber Symbiosis",
            "that card has mana value 3 or less",
            ReferentSurface::NounManaValue,
        ),
        (
            "Toph, Hardheaded Teacher",
            "that spell is a lesson",
            ReferentSurface::SpellCopula,
        ),
        (
            "Jenson Carthalion, Druid Exile",
            "that spell was all colors",
            ReferentSurface::SpellCopula,
        ),
    ];

    fn owner_condition(text: &str, surface: ReferentSurface) -> Option<AbilityCondition> {
        let (rest, clause) = parse_referent_predicate(text, surface).ok()?;
        rest.trim()
            .is_empty()
            .then(|| lower_referent_clause(clause, ObjectScope::Target))
    }

    /// Every clause is accepted by the owner on its surface and rejected on none of the claims
    /// the entry points make (an entry point never accepts what the owner refuses).
    #[test]
    fn owner_accepts_every_printed_clause_on_its_surface() {
        for (card, clause, surface) in OWNER_CLAUSES {
            assert!(
                parse_referent_predicate(clause, *surface).is_ok(),
                "{card}: owner must accept {clause:?} on {surface:?}"
            );
        }
    }

    /// Router entry points: the leading-clause arms return exactly the owner's lowering.
    #[test]
    fn router_entry_points_return_the_owners_condition() {
        for (card, clause, surface) in OWNER_CLAUSES {
            let expected = owner_condition(clause, *surface).expect("owner accepts");
            let entry = match surface {
                ReferentSurface::Reflexive => {
                    parse_target_reflexive_property_condition_text(clause)
                }
                ReferentSurface::DemonstrativeStat => {
                    parse_target_pt_threshold_condition_text(clause)
                }
                ReferentSurface::Supertype => parse_target_supertype_condition_text(clause),
                ReferentSurface::ManaValueFixed
                | ReferentSurface::ManaValueDynamic
                | ReferentSurface::PastNounQuality
                | ReferentSurface::ItsStat
                | ReferentSurface::NounManaValue
                | ReferentSurface::SpellCopula => continue,
            };
            assert_eq!(entry, Some(expected), "{card}: router entry for {clause:?}");
        }
    }

    /// Suffix strippers: the clause boundary is theirs, the condition is the owner's.
    #[test]
    fn suffix_strippers_return_the_owners_condition() {
        let mana_value = [
            (
                "Fatal Push",
                "Destroy target creature if it has mana value 2 or less",
                "it has mana value 2 or less",
                ReferentSurface::ManaValueFixed,
            ),
            (
                "Anoint with Affliction",
                "Exile target creature if it has mana value 3 or less",
                "it has mana value 3 or less",
                ReferentSurface::ManaValueFixed,
            ),
            (
                "Dispersal Shield",
                "Counter target spell if its mana value is less than or equal to the greatest mana value among permanents you control",
                "its mana value is less than or equal to the greatest mana value among permanents you control",
                ReferentSurface::ManaValueDynamic,
            ),
        ];
        for (card, text, clause, surface) in mana_value {
            let (condition, body) = strip_mana_value_conditional(text);
            assert_eq!(
                condition,
                owner_condition(clause, surface),
                "{card}: suffix mana value"
            );
            assert!(
                !body.contains(" if "), // allow-noncombinator: source-reading test instrument, not Oracle parsing
                "{card}: body must drop the rider, got {body:?}"
            );
        }
        // Leading forms: the owner's condition, then the body after the comma.
        let (condition, body) =
            strip_mana_value_conditional("If its mana value was 4 or less, create a Food token.");
        assert_eq!(
            condition,
            owner_condition(
                "its mana value was 4 or less",
                ReferentSurface::ManaValueFixed
            )
        );
        assert_eq!(body, "create a Food token.");
        let (condition, body) = strip_mana_value_conditional(
            "If it has mana value 3 or less, you may put it onto the battlefield.",
        );
        assert_eq!(
            condition,
            owner_condition(
                "it has mana value 3 or less",
                ReferentSurface::ManaValueFixed
            )
        );
        assert_eq!(body, "you may put it onto the battlefield.");
        // Leading dynamic form (Anchor to Reality): the owner's condition, then
        // the body after the comma.
        let (condition, body) = strip_mana_value_conditional(
            "If it has mana value less than the sacrificed permanent's mana value, scry 2.",
        );
        assert_eq!(
            condition,
            owner_condition(
                "it has mana value less than the sacrificed permanent's mana value",
                ReferentSurface::ManaValueDynamic
            )
        );
        assert_eq!(body, "scry 2.");
        // Leading "its mana value is ..." keeps its `parse_inner_condition`
        // route: the referent stripper must not claim it.
        let (condition, body) = strip_mana_value_conditional(
            "If its mana value is less than the number of cards in your hand, scry 2.",
        );
        assert_eq!(condition, None);
        assert_eq!(
            body,
            "If its mana value is less than the number of cards in your hand, scry 2."
        );
        // Suffix position of the same shared arm (no printed card; the arm is
        // one combinator serving both positions, with Anchor covering leading).
        let (condition, body) = strip_mana_value_conditional(
            "Destroy target creature if it has mana value less than the number of cards in your hand.",
        );
        assert_eq!(
            condition,
            owner_condition(
                "it has mana value less than the number of cards in your hand",
                ReferentSurface::ManaValueDynamic
            )
        );
        assert_eq!(body, "Destroy target creature");

        // Supertype (Ancient Animus) and past-tense noun quality (Molten Rain, Thermokarst).
        let (condition, body) = strip_target_supertype_conditional(
            "Put a +1/+1 counter on target creature you control if it's legendary.",
        );
        assert_eq!(
            condition,
            owner_condition("it's legendary", ReferentSurface::Supertype)
        );
        assert_eq!(body, "Put a +1/+1 counter on target creature you control");
        let (condition, body) = strip_target_supertype_conditional(
            "If that land was nonbasic, ~ deals 2 damage to that land's controller.",
        );
        assert_eq!(
            condition,
            owner_condition("that land was nonbasic", ReferentSurface::PastNounQuality)
        );
        assert_eq!(body, "~ deals 2 damage to that land's controller.");
        let (condition, body) =
            strip_target_supertype_conditional("If that land was a snow land, you gain 1 life.");
        assert_eq!(
            condition,
            owner_condition(
                "that land was a snow land",
                ReferentSurface::PastNounQuality
            )
        );
        assert_eq!(body, "you gain 1 life.");
        // Suffix position of the same surface (no printed card prints it; the
        // trailing arm already served Molten Rain's surface at BASE). Nearest
        // printed card: Icequake, which prints the leading form.
        let (condition, body) = strip_target_supertype_conditional(
            "~ deals 1 damage to that land's controller if that land was a snow land.",
        );
        assert_eq!(
            condition,
            owner_condition(
                "that land was a snow land",
                ReferentSurface::PastNounQuality
            )
        );
        assert_eq!(body, "~ deals 1 damage to that land's controller");
    }

    /// The `PastNounQuality` surface declines outside its class. Each decline is
    /// paired with a claimed text from the same noun / text family, so a `None` is
    /// the named conjunct talking, not an upstream parse failure. Apart from Unforge
    /// (c), no printed card exhibits these boundary shapes (the only printed
    /// "that <divergent noun> was" gates are the six land cards in
    /// `past_noun_quality_gates_reach_the_chain`); the nearest printed card is Feast
    /// of Worms ("If that land was legendary, its controller sacrifices another land
    /// of their choice.").
    #[test]
    fn past_noun_quality_declines_outside_its_class() {
        let claimed = |text: &str| {
            let (condition, _) = strip_target_supertype_conditional(text);
            condition.unwrap_or_else(|| panic!("must be claimed: {text}"))
        };
        let declined = |text: &str| {
            assert_eq!(
                strip_target_supertype_conditional(text),
                (None, text.to_string()),
                "must decline: {text}"
            );
        };
        let legendary_land = AbilityCondition::TargetMatchesFilter {
            filter: TargetFilter::Typed(TypedFilter::land().properties(vec![
                FilterProp::HasSupertype {
                    value: Supertype::Legendary,
                },
            ])),
            use_lki: true,
            subject_slot: None,
            subject: ObjectScope::Target,
        };

        // (a) TargetAlways noun: the membership route's noun, not this surface's.
        declined("If that creature was legendary, draw a card.");
        assert_eq!(
            claimed("If that land was legendary, draw a card."),
            legendary_land
        );
        // (b) present tense belongs to the present-tense routes.
        declined("If that land is legendary, draw a card.");
        // (c) Unforge (verbatim, self-reference normalized): an attachment-history
        // predicate is not a quality. Its positive proves the decline comes from
        // the quality arms, not from the noun `verify`.
        declined(
            "If that Equipment was attached to a creature, ~ deals 2 damage to that creature.",
        );
        assert_eq!(
            claimed("If that Equipment was legendary, draw a card."),
            AbilityCondition::TargetMatchesFilter {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Subtype("Equipment".to_string())],
                    properties: vec![FilterProp::HasSupertype {
                        value: Supertype::Legendary,
                    }],
                    ..Default::default()
                }),
                use_lki: true,
                subject_slot: None,
                subject: ObjectScope::Target,
            }
        );
        // (d) past-tense possession is not the copula.
        declined("If that land had legendary, draw a card.");
        // (e) the leading form needs its comma.
        declined("If that land was a snow land you gain 1 life.");
        // (f) negative polarity wraps the same filter.
        assert_eq!(
            claimed("If that land wasn't legendary, draw a card."),
            AbilityCondition::Not {
                condition: Box::new(legendary_land),
            }
        );
        // (g) the token noun conjoins `Token` after the quality.
        assert_eq!(
            claimed("If that token was legendary, draw a card."),
            AbilityCondition::TargetMatchesFilter {
                filter: TargetFilter::Typed(TypedFilter::default().properties(vec![
                    FilterProp::HasSupertype {
                        value: Supertype::Legendary,
                    },
                    FilterProp::Token,
                ])),
                use_lki: true,
                subject_slot: None,
                subject: ObjectScope::Target,
            }
        );
    }

    /// **SHAPE.** Chain-level wiring for the verbatim Oracle text of every class
    /// card: the gated follow-up of each "Destroy target <land>" carries the
    /// `PastNounQuality` condition. Runtime semantics are pinned by the
    /// integration witnesses in `p3_referent_predicates/past_noun_quality.rs`.
    #[test]
    fn past_noun_quality_gates_reach_the_chain() {
        let nonbasic = FilterProp::NotSupertype {
            value: Supertype::Basic,
        };
        let snow = FilterProp::HasSupertype {
            value: Supertype::Snow,
        };
        let legendary = FilterProp::HasSupertype {
            value: Supertype::Legendary,
        };
        let cases = [
            (
                "Thermokarst",
                "Destroy target land. If that land was a snow land, you gain 1 life.",
                "Sorcery",
                vec![],
                snow.clone(),
            ),
            (
                "Icequake",
                "Destroy target land. If that land was a snow land, Icequake deals 1 damage to that land's controller.",
                "Sorcery",
                vec![],
                snow,
            ),
            (
                "Feast of Worms",
                "Destroy target land. If that land was legendary, its controller sacrifices another land of their choice.",
                "Sorcery",
                vec!["Arcane".to_string()],
                legendary,
            ),
            (
                "Molten Rain",
                "Destroy target land. If that land was nonbasic, Molten Rain deals 2 damage to the land's controller.",
                "Sorcery",
                vec![],
                nonbasic.clone(),
            ),
            (
                "Choking Sands",
                "Destroy target non-Swamp land. If that land was nonbasic, Choking Sands deals 2 damage to the land's controller.",
                "Sorcery",
                vec![],
                nonbasic.clone(),
            ),
            (
                "Helldozer",
                "{B}{B}{B}, {T}: Destroy target land. If that land was nonbasic, untap this creature.",
                "Creature",
                vec!["Zombie".to_string(), "Giant".to_string()],
                nonbasic,
            ),
        ];
        for (name, oracle, card_type, subtypes, property) in cases {
            let parsed = crate::parser::oracle::parse_oracle_text(
                oracle,
                name,
                &[],
                &[card_type.to_string()],
                &subtypes,
            );
            let root = parsed
                .abilities
                .first()
                .unwrap_or_else(|| panic!("{name}: one ability parses"));
            // Reach guard: the root is the land destruction, and nothing in the
            // chain is a strict gap.
            assert!(
                matches!(
                    &*root.effect,
                    Effect::Destroy { target: TargetFilter::Typed(typed), .. }
                        if typed.type_filters.contains(&TypeFilter::Land)
                ),
                "{name}: root must destroy a land, got {:?}",
                root.effect
            );
            let _ = crate::types::ability_visit::visit_ability_def(root, &mut |effect| {
                assert!(
                    !matches!(effect, Effect::Unimplemented { .. }),
                    "{name}: no strict gap in the chain"
                );
                std::ops::ControlFlow::Continue(())
            });
            let gated = root
                .sub_ability
                .as_deref()
                .unwrap_or_else(|| panic!("{name}: gated follow-up parses"));
            assert_eq!(
                gated.condition,
                Some(AbilityCondition::TargetMatchesFilter {
                    filter: TargetFilter::Typed(TypedFilter::land().properties(vec![property])),
                    use_lki: true,
                    subject_slot: None,
                    subject: ObjectScope::Target,
                }),
                "{name}: follow-up gate"
            );
            if name == "Feast of Worms" {
                // CR 608.2c + CR 701.21a: The target's controller sacrifices one other land.
                let Effect::Sacrifice {
                    target: TargetFilter::Typed(land),
                    count: SacrificeSelection::Count(QuantityExpr::Fixed { value: 1 }),
                    ..
                } = gated.effect.as_ref()
                else {
                    panic!(
                        "{name}: expected one sacrifice from a typed pool, got {:?}",
                        gated.effect
                    );
                };
                assert!(land.type_filters.contains(&TypeFilter::Land));
                assert_eq!(land.controller, Some(ControllerRef::ParentTargetController));
                assert!(
                    land.properties.iter().any(|prop| matches!(
                        prop,
                        FilterProp::DistinctFrom { reference }
                            if reference.as_ref() == &TargetFilter::ParentTarget
                    )),
                    "{name}: the sacrifice pool must exclude the announced land, got {land:?}"
                );
                // CR 608.2d + CR 115.10a: This is a choice made during resolution.
                assert!(extract_target_filter_from_effect(&gated.effect).is_none());
                assert!(gated.multi_target.is_none());
            }
        }
    }

    #[test]
    fn referent_suffix_keeps_original_body_and_does_not_swallow_residue() {
        let body = "Destroy target creature named İ";
        let (condition, remainder) = strip_mana_value_conditional(
            "Destroy target creature named İ IF IT HAS mana value 2 or less.",
        );
        assert_eq!(remainder, body);
        assert_eq!(
            condition,
            owner_condition(
                "it has mana value 2 or less",
                ReferentSurface::ManaValueFixed
            )
        );

        for text in [
            "Destroy target creature if it has mana value 2 or less and is tapped.",
            "Destroy target creature if it has mana value 2 or lesser.",
            "Destroy target creature if it's tapped or if it has mana value 2 or less.",
            "Create a token with \"Destroy this creature if it has mana value 2 or less.\"",
            "Destroy target creature (if it has mana value 2 or less).",
        ] {
            assert_eq!(strip_mana_value_conditional(text), (None, text.to_string()));
        }

        let text = "Return target creature if that creature isn't legendary.";
        assert_eq!(
            strip_target_supertype_conditional(text),
            (None, text.to_string())
        );
        assert!(parse_target_supertype_condition_text("that creature isn't legendary").is_some());
    }

    /// `strip_property_conditional`: the printed clauses of the corpus. Declared and event
    /// referents are predicates on the referent (the owner's `PtComparison` form); the ability's
    /// own source (B1) and a cost-paid "X" threshold (B2) keep the quantity form.
    #[test]
    fn property_conditional_routes_referent_clauses_through_the_owner() {
        use crate::types::ability::PtStat;
        let stat_filter = |stat, comparator, value| {
            referent_condition(
                stat_threshold_filter(stat, comparator, QuantityExpr::Fixed { value }),
                ReferentTense::Present,
                ObjectScope::Target,
                None,
            )
        };
        let quantity = |qty, comparator, rhs| AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref { qty },
            comparator,
            rhs,
        };
        let target_ctx = ParseContext::default();
        // Ent's Fury / Savage Swipe / Welcome to the Fold: one declared object target.
        for (card, text, stat, comparator, value) in [
            (
                "Ent's Fury",
                "Put a +1/+1 counter on target creature you control if its power is 4 or greater",
                PtStat::Power,
                Comparator::GE,
                4,
            ),
            (
                "Savage Swipe",
                "Target creature you control gets +2/+2 until end of turn if its power is 2",
                PtStat::Power,
                Comparator::EQ,
                2,
            ),
            (
                "Welcome to the Fold",
                "Gain control of target creature if its toughness is 2 or less",
                PtStat::Toughness,
                Comparator::LE,
                2,
            ),
        ] {
            let (condition, body) = strip_property_conditional(text, &target_ctx);
            assert_eq!(
                condition,
                Some(stat_filter(stat, comparator, value)),
                "{card}"
            );
            assert!(
                !body.contains(" if its "), // allow-noncombinator: source-reading test instrument, not Oracle parsing
                "{card}: rider stripped, got {body:?}"
            );
        }
        // Tribute to the World Tree: the entering creature (cost-paid default, numeric threshold).
        let (condition, _) =
            strip_property_conditional("Draw a card if its power is 3 or greater", &target_ctx);
        assert_eq!(
            condition,
            Some(stat_filter(PtStat::Power, Comparator::GE, 3)),
            "Tribute"
        );
        // Hog-Monkey Rampage: the "it has <stat>" spelling, same predicate, body kept whole.
        assert_eq!(
            strip_property_conditional(
                "Put a +1/+1 counter on the creature you control if it has power 4 or greater",
                &target_ctx,
            ),
            (
                Some(stat_filter(PtStat::Power, Comparator::GE, 4)),
                "Put a +1/+1 counter on the creature you control".to_string()
            ),
            "Hog-Monkey Rampage"
        );
        // Level Up: the same words LEAD their sentence, so this trailing reader declines them.
        let level_up = "Then if it has power 10 or greater, draw a card.";
        assert_eq!(
            strip_property_conditional(level_up, &target_ctx),
            (None, level_up.to_string()),
            "Level Up"
        );
        // B2: Welcome to the Fold's madness clause keeps the quantity form, threshold `X`.
        let (condition, _) = strip_property_conditional(
            "Instead gain control of that creature if its toughness is X or less",
            &target_ctx,
        );
        assert_eq!(
            condition,
            Some(quantity(
                QuantityRef::Toughness {
                    scope: ObjectScope::CostPaidObject
                },
                Comparator::LE,
                QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string()
                    }
                }
            )),
            "Welcome to the Fold madness clause (boundary B2)"
        );
        // B1: the ability's own source (player-subject trigger).
        let source_ctx = ParseContext {
            subject: Some(TargetFilter::Controller),
            ..ParseContext::default()
        };
        let (condition, _) = strip_property_conditional(
            "Double the number of +1/+1 counters on ~ if its power is 16 or less",
            &source_ctx,
        );
        assert_eq!(
            condition,
            Some(quantity(
                QuantityRef::Power {
                    scope: ObjectScope::Source,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
                Comparator::LE,
                QuantityExpr::Fixed { value: 16 }
            )),
            "Lily Bowen (boundary B1)"
        );
    }

    /// The type words the removed type half of `strip_property_conditional` once claimed are not
    /// its business any more: it declines them (the router and the suffix path own them).
    #[test]
    fn property_conditional_no_longer_claims_type_clauses() {
        let ctx = ParseContext::default();
        for text in [
            "Draw a card if that creature was a Goblin",
            "Untap target land if that creature is a Goblin",
            "Exile target creature if that creature was an Elemental",
        ] {
            assert_eq!(
                strip_property_conditional(text, &ctx),
                (None, text.to_string())
            );
        }
    }

    /// Strip every `#[cfg(test)] mod name { .. }` block (brace-matched, skipping string, char
    /// and comment text) so the guard reads production code only.
    fn production_source(source: &str) -> String {
        let bytes: Vec<char> = source.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        // `#[cfg(test)]` and the `#[cfg(any(test, feature = "test-support"))]` helper modules.
        let markers: Vec<Vec<char>> = [
            "#[cfg(test)]",
            "#[cfg(any(test, feature = \"test-support\"))]",
        ]
        .iter()
        .map(|m| m.chars().collect())
        .collect();
        while i < bytes.len() {
            if let Some(marker) = markers.iter().find(|m| bytes[i..].starts_with(m)) {
                // Look ahead: `#[cfg(test)] mod name {` (inline module) vs another item.
                let mut j = i + marker.len();
                while j < bytes.len() && bytes[j].is_whitespace() {
                    j += 1;
                }
                let mut k = j;
                while k < bytes.len() && bytes[k] != '{' && bytes[k] != ';' {
                    k += 1;
                }
                let item: String = bytes[j..k.min(bytes.len())].iter().collect();
                if k < bytes.len() && bytes[k] == '{' && item.split_whitespace().any(|w| w == "mod")
                {
                    i = skip_braced(&bytes, k);
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        }
        out
    }

    /// Index just past the `}` matching the `{` at `open`.
    fn skip_braced(bytes: &[char], open: usize) -> usize {
        let mut depth = 0usize;
        let mut i = open;
        while i < bytes.len() {
            match bytes[i] {
                '/' if bytes.get(i + 1) == Some(&'/') => {
                    while i < bytes.len() && bytes[i] != '\n' {
                        i += 1;
                    }
                    continue;
                }
                '"' => {
                    i += 1;
                    while i < bytes.len() && bytes[i] != '"' {
                        i += if bytes[i] == '\\' { 2 } else { 1 };
                    }
                }
                '\'' => {
                    // A char literal closes within three characters; a lifetime does not.
                    if let Some(end) = (i + 2..=i + 3).find(|&e| bytes.get(e) == Some(&'\'')) {
                        i = end;
                    }
                }
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return i + 1;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        panic!("unbalanced braces");
    }

    /// Constructor occurrences of `AbilityCondition::TargetMatchesFilter {` in production code:
    /// a brace body that is not a pattern (`..`, `_` binding), is not followed by `=>`, `|`, `=` or
    /// `if` (a pattern position) and does not open a destructuring `let`. Returns the text before
    /// each, to name its fn.
    fn constructors(source: &str) -> Vec<String> {
        let needle = "AbilityCondition::TargetMatchesFilter {";
        // Comment lines name the variant in prose; they construct nothing.
        let source: String = source
            .lines()
            .map(|line| {
                let is_comment = line.trim_start().starts_with("//"); // allow-noncombinator: source-reading test instrument, not Oracle parsing
                if is_comment {
                    ""
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let chars: Vec<char> = source.chars().collect();
        let text: String = chars.iter().collect();
        let mut found = Vec::new();
        let mut from = 0;
        while let Some(pos) = text[from..].find(needle) {
            let start = from + pos;
            let open = start + needle.len() - 1;
            let open_chars = text[..open].chars().count();
            let end_chars = skip_braced(&chars, open_chars);
            let body: String = chars[open_chars..end_chars].iter().collect();
            let after: String = chars[end_chars..chars.len().min(end_chars + 12)]
                .iter()
                .collect();
            let after = after.trim_start();
            // A destructuring `let` / `if let` / `while let` names every field explicitly (no `..`) and
            // binds with `=` only after the pattern, so nothing before the needle on its line assigns.
            let line_prefix = text[..start].rsplit('\n').next().unwrap_or("").trim_start();
            let destructuring_let = ["let ", "if let ", "while let "]
                .iter()
                .any(|kw| line_prefix.starts_with(kw)) // allow-noncombinator: source-reading test instrument, not Oracle parsing
                && !line_prefix.contains('=');
            let pattern = destructuring_let
                || body.contains("..") // allow-noncombinator: source-reading test instrument, not Oracle parsing
                || body.contains(": _") // allow-noncombinator: source-reading test instrument, not Oracle parsing
                || after.starts_with("=>") // allow-noncombinator: source-reading test instrument, not Oracle parsing
                || after.starts_with('|')
                || (after.starts_with('=') && !after.starts_with("==")) // allow-noncombinator: source-reading test instrument, not Oracle parsing
                || after.starts_with("if "); // allow-noncombinator: source-reading test instrument, not Oracle parsing
            if !pattern {
                found.push(text[..start].to_string());
            }
            from = start + needle.len();
        }
        found
    }

    /// Control for the guard's own instrument: it flags a constructor (also one bound by `let x =`), and ignores patterns,
    /// comment prose and test modules.
    #[test]
    fn single_writer_guard_detects_a_planted_constructor() {
        let source = r#"
            fn writer() -> AbilityCondition {
                AbilityCondition::TargetMatchesFilter { filter, use_lki, subject_slot, subject }
            }
            fn let_writer() -> AbilityCondition {
                let built = AbilityCondition::TargetMatchesFilter { filter, use_lki, subject_slot, subject };
                built
            }
            fn reader(c: &AbilityCondition) -> bool {
                matches!(c, AbilityCondition::TargetMatchesFilter { filter, .. })
            }
            fn exhaustive_reader(c: &AbilityCondition) -> bool {
                let Some(AbilityCondition::TargetMatchesFilter { filter, use_lki: false, subject_slot: None, subject: ObjectScope::Target }) = c else {
                    return false;
                };
                filter.is_none()
            }
            // AbilityCondition::TargetMatchesFilter { filter, use_lki, subject_slot, subject }
            #[cfg(test)]
            mod tests {
                fn t() -> AbilityCondition {
                    AbilityCondition::TargetMatchesFilter { filter, use_lki, subject_slot, subject }
                }
            }
        "#;
        let found = constructors(&production_source(source));
        assert_eq!(found.len(), 2, "two planted constructors, got {found:?}");
        assert!(found[0].contains("fn writer")); // allow-noncombinator: source-reading test instrument, not Oracle parsing
        assert!(found[1].contains("fn let_writer")); // allow-noncombinator: source-reading test instrument, not Oracle parsing
    }

    /// Single writer, NO allow-list: the only constructor of `TargetMatchesFilter` in the
    /// parser's production code is the one inside `referent_condition`.
    #[test]
    fn referent_condition_is_the_only_target_matches_filter_writer() {
        let files = [
            ("conditions.rs", include_str!("conditions.rs")),
            ("mod.rs", include_str!("mod.rs")),
            ("lower.rs", include_str!("lower.rs")),
            ("sequence.rs", include_str!("sequence.rs")),
            ("oracle_trigger.rs", include_str!("../oracle_trigger.rs")),
        ];
        let mut writers = Vec::new();
        for (name, source) in files {
            for before in constructors(&production_source(source)) {
                let owner_fn = before
                    .rfind("\nfn ") // allow-noncombinator: source-reading test instrument, not Oracle parsing
                    .or_else(|| before.rfind("\npub(super) fn ")); // allow-noncombinator: source-reading test instrument, not Oracle parsing
                let signature: String = owner_fn
                    .map(|at| before[at..].lines().nth(1).unwrap_or("").to_string())
                    .unwrap_or_default();
                writers.push(format!("{name}: {signature}"));
            }
        }
        assert_eq!(
            writers.len(),
            1,
            "exactly one production constructor expected, found {writers:?}"
        );
        assert!(
            writers[0].contains("fn referent_condition"), // allow-noncombinator: source-reading test instrument, not Oracle parsing
            "the single writer must be referent_condition, found {writers:?}"
        );
    }
}

#[cfg(test)]
#[test]
fn named_cycling_split_commits_at_the_first_structural_suffix() {
    use crate::types::ability::HistoryWindow;

    // No printed card has these adversarial shapes. Yidaro, Wandering Monster
    // is the nearest printed case.
    let body = "counter nine or more times this game, then draw a card.";
    for name in ["Yidaro, Wandering Monster", "Yidaro,   Wandering Monster"] {
        let guard = format!("If you've cycled a card named {name} four or more times this game");
        let text = format!("{guard},  {body}  ");
        let (actual_guard, actual_body) =
            split_leading_conditional(&text).expect("named game guard");
        assert_eq!(actual_guard, guard);
        assert_eq!(actual_body, body);
        let lower = actual_guard.to_lowercase();
        let (rest, condition) =
            nom_condition::parse_inner_condition(parse_leading_conditional_prefix(&lower).unwrap())
                .unwrap();
        assert!(rest.is_empty());
        assert_eq!(
            condition,
            StaticCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::CardsCycled {
                        scope: crate::types::ability::CountScope::Controller,
                        window: HistoryWindow::ThisGame,
                        name: Some("yidaro, wandering monster".into()),
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 4 },
            }
        );
    }
    for suffix in [
        "four or more times this turn",
        "four or fewer times this game",
        "four or more times this game during your turn",
    ] {
        let text =
            format!("If you've cycled a card named Yidaro, Wandering Monster {suffix}, {body}");
        assert_eq!(split_leading_conditional(&text), None, "{text}");
    }
}

/// CR 608.2h + CR 400.7 + CR 603.2: "If it's a <subtype> spell" in a cast trigger names the
/// event's spell (`ObjectScope::EventSource`), so a spell that has left the stack is still
/// read through its last known information (Dathon, His Heart Open: a countered Saga copy).
/// The class is the spell-phrase form, not one subtype: a bare "it's a <subtype>" with no
/// "spell" noun keeps the target binding.
#[test]
fn its_a_subtype_spell_in_a_cast_trigger_binds_the_event_spell() {
    // Dathon, His Heart Open — printed {G}{U}{R}, Legendary Creature —
    // Tamarian Officer, 3/3 (integration fixture `d.jsonl`). Its complete
    // printed Oracle text; only the rider's noun varies.
    fn dathon(rider_phrase: &str) -> crate::parser::oracle::ParsedAbilities {
        let oracle = format!(
            "Whenever you cast an enchantment spell, draw a card. If it's a {rider_phrase}, Dathon deals 2 damage to each opponent.\n{{2}}: Choose a counter on target enchantment you control. Put another counter of that kind on it. Activate only as a sorcery."
        );
        crate::parser::oracle::parse_oracle_text(
            &oracle,
            "Dathon, His Heart Open",
            &[],
            &["Creature".to_string()],
            &["Tamarian".to_string(), "Officer".to_string()],
        )
    }
    // Synthetic card (not a real card): the printed rider with the noun
    // mutated to "Saga" alone, to pin the parser's subject when "spell" is
    // absent. It intentionally does not reuse a real card name.
    fn synthetic_rider(rider_phrase: &str) -> crate::parser::oracle::ParsedAbilities {
        let oracle = format!(
            "Whenever you cast an enchantment spell, draw a card. If it's a {rider_phrase}, this creature deals 2 damage to each opponent.\n{{2}}: Choose a counter on target enchantment you control. Put another counter of that kind on it. Activate only as a sorcery."
        );
        crate::parser::oracle::parse_oracle_text(
            &oracle,
            "Synthetic Cast Rider",
            &[],
            &["Creature".to_string()],
            &[],
        )
    }
    fn rider(parsed: &crate::parser::oracle::ParsedAbilities) -> &AbilityDefinition {
        parsed.triggers[0]
            .execute
            .as_deref()
            .and_then(|def| def.sub_ability.as_deref())
            .expect("the trigger body has a rider")
    }
    fn rider_subject(rider: &AbilityDefinition) -> ObjectScope {
        match rider.condition.as_ref() {
            Some(AbilityCondition::TargetMatchesFilter { subject, .. }) => *subject,
            other => panic!("expected a referent condition, got {other:?}"),
        }
    }
    let printed = dathon("Saga spell");
    let printed_rider = rider(&printed);
    assert_eq!(rider_subject(printed_rider), ObjectScope::EventSource);
    // The rider is the printed 2 damage to each opponent.
    let Effect::DamageEachPlayer {
        amount,
        player_filter,
        ..
    } = &*printed_rider.effect
    else {
        panic!("expected DamageEachPlayer, got {:?}", printed_rider.effect);
    };
    assert_eq!(*amount, QuantityExpr::Fixed { value: 2 });
    assert_eq!(
        *player_filter,
        phase_ast::types::ability::PlayerFilter::Opponent
    );
    // The activated ability still parses alongside the cast trigger.
    assert_eq!(
        printed
            .abilities
            .iter()
            .filter(|def| def.kind == AbilityKind::Activated)
            .count(),
        1
    );
    // Without the "spell" noun the referent stays the target (mutated control
    // on the synthetic card, not on a real card's text).
    let control = synthetic_rider("Saga");
    assert_eq!(rider_subject(rider(&control)), ObjectScope::Target);
    assert!(names_spell_phrase("saga spell"));
    assert!(!names_spell_phrase("saga"));
    assert!(!names_spell_phrase("spellshaper"));
}

#[cfg(test)]
mod you_reveal_this_way_tests {
    use super::*;

    fn found_card_filter(guard: &str) -> Option<TypedFilter> {
        match parse_you_reveal_this_way_condition(guard)? {
            AbilityCondition::TargetMatchesFilter {
                filter: TargetFilter::Typed(typed),
                use_lki: false,
                subject_slot: None,
                subject: ObjectScope::Target,
            } => Some(typed),
            other => panic!("unexpected reveal-outcome predicate: {other:?}"),
        }
    }

    /// CR 608.2c + CR 201.2a: the description keeps the printed name that the found card's name is compared against.
    #[test]
    fn you_reveal_a_named_card_this_way_reads_the_found_card_name() {
        // Exact guard from Nazahn, Revered Bladesmith.
        let typed = found_card_filter("If you reveal a card named Hammer of Nazahn this way")
            .expect("named description");
        assert!(
            typed.properties.contains(&FilterProp::Named {
                name: "Hammer of Nazahn".to_string()
            }),
            "{typed:?}"
        );
    }

    /// CR 608.2c + CR 205.2a: the printed creature description limits the revealed card by type.
    #[test]
    fn you_reveal_a_typed_card_this_way_reads_the_found_card_type() {
        // Exact guard from Eladamri, Korvecdal.
        let typed =
            found_card_filter("If you reveal a creature card this way").expect("typed description");
        assert!(
            typed.type_filters.contains(&TypeFilter::Creature),
            "{typed:?}"
        );
    }

    #[test]
    fn you_reveal_this_way_declines_other_printed_reveal_conditions() {
        for guard in [
            // Fisher's Talent refers back to revealing a specific object.
            "if you revealed it this way",
            // Elven Farsight uses the passive reveal condition.
            "If a creature card is revealed this way",
        ] {
            assert!(
                parse_you_reveal_this_way_condition(guard).is_none(),
                "{guard}"
            );
        }
    }
}

#[cfg(test)]
mod spell_copula_tests {
    //! [`ReferentSurface::SpellCopula`]: "that spell <copula> <predicate>" read through the
    //! noun router, bound by [`spell_referent_scope`].

    use super::*;

    fn trigger_ctx() -> ParseContext {
        ParseContext {
            in_trigger: true,
            ..Default::default()
        }
    }

    fn gate(filter: TargetFilter, use_lki: bool, subject: ObjectScope) -> AbilityCondition {
        AbilityCondition::TargetMatchesFilter {
            filter,
            use_lki,
            subject_slot: None,
            subject,
        }
    }

    fn color_count(comparator: Comparator, count: u8) -> TargetFilter {
        TargetFilter::Typed(
            TypedFilter::default().properties(vec![FilterProp::ColorCount { comparator, count }]),
        )
    }

    fn lesson() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::default().subtype("Lesson".to_string()))
    }

    /// CR 608.2c + CR 603.2: in a trigger body "that spell" is the event's spell. Each shape
    /// lowers to the exact filter, so a dropped qualifier or a narrowed disjunction fails.
    /// Printed rows name their card; a SYNTHETIC row is on no printed card and only guards a
    /// grammar boundary.
    #[test]
    fn spell_copula_reads_type_and_color_predicates_on_the_event_spell() {
        let ctx = trigger_ctx();
        let event = ObjectScope::EventSource;
        let cases = [
            // CR 205.3k: Lesson is a spell subtype (Toph, Hardheaded Teacher).
            ("that spell is a lesson", gate(lesson(), false, event)),
            // SYNTHETIC: the "<type> spell" noun phrase. Nearest printed: Vivien, Champion of the
            // Wilds ("you may cast it if it's a creature spell").
            (
                "that spell is a creature spell",
                gate(TargetFilter::Typed(TypedFilter::creature()), false, event),
            ),
            // SYNTHETIC: a disjunction keeps every leg. Nearest printed: Galvanoth ("if it's
            // an instant or sorcery spell").
            (
                "that spell is an instant or sorcery spell",
                gate(
                    TargetFilter::Or {
                        filters: vec![
                            TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant)),
                            TargetFilter::Typed(TypedFilter::new(TypeFilter::Sorcery)),
                        ],
                    },
                    false,
                    event,
                ),
            ),
            // SYNTHETIC: a negated copula wraps the gate in Not instead of dropping the
            // negation. Nearest printed: Toph, Hardheaded Teacher ("If that spell is a
            // Lesson").
            (
                "that spell isn't a lesson",
                AbilityCondition::Not {
                    condition: Box::new(gate(lesson(), false, event)),
                },
            ),
            // CR 105.1 + CR 105.2 (Jenson Carthalion, Druid Exile): "all colors" means all five
            // colors. The past tense sets the parser's LKI hint; CR 608.2h governs the
            // runtime read.
            (
                "that spell was all colors",
                gate(color_count(Comparator::EQ, 5), true, event),
            ),
            // SYNTHETIC: another predicate of the shared color authority, in the present
            // tense (no LKI hint). Nearest printed: Jenson Carthalion, Druid Exile ("If that
            // spell was all colors").
            (
                "that spell is multicolored",
                gate(color_count(Comparator::GE, 2), false, event),
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(
                parse_referent_noun_condition_text(text, &ctx),
                Some((expected, LeadingConditionRoute::General)),
                "{text}"
            );
        }
        // SYNTHETIC context (Toph's clause outside a trigger body): the anaphor reads the
        // announced target and the threshold route's binding guard applies. Nearest printed:
        // Commandeer's reminder text ("If that spell is an artifact, enchantment, or
        // planeswalker").
        assert_eq!(
            parse_referent_noun_condition_text("that spell is a lesson", &ParseContext::default()),
            Some((
                gate(lesson(), false, ObjectScope::Target),
                LeadingConditionRoute::TargetPtThreshold
            ))
        );
    }

    /// The full router reaches the copula surface for both printed clauses (no earlier arm
    /// claims them).
    #[test]
    fn router_reads_the_printed_spell_copula_clauses() {
        let mut ctx = trigger_ctx();
        assert_eq!(
            try_routed_nom_condition_as_ability_condition("that spell is a Lesson", &mut ctx),
            Some((
                gate(lesson(), false, ObjectScope::EventSource),
                LeadingConditionRoute::General
            ))
        );
        let mut ctx = trigger_ctx();
        assert_eq!(
            try_routed_nom_condition_as_ability_condition("that spell was all colors", &mut ctx),
            Some((
                gate(
                    color_count(Comparator::EQ, 5),
                    true,
                    ObjectScope::EventSource
                ),
                LeadingConditionRoute::General
            ))
        );
    }

    /// Event outcomes, possession, an unconsumed remainder and the possessive mana-value
    /// wording are not claimed by the copula surface.
    #[test]
    fn spell_copula_declines_outcomes_possession_and_residue() {
        let ctx = trigger_ctx();
        // Reach guard: the same router accepts Toph's printed clause.
        assert!(parse_referent_noun_condition_text("that spell is a lesson", &ctx).is_some());
        for text in [
            // Printed in a trigger body: Bloodstone Goblin (a cast fact, not a characteristic).
            "that spell was kicked",
            // Printed in a trigger body: Kheru Spellsnatcher (an event outcome).
            "that spell is countered this way",
            // SYNTHETIC: possession is not a copula. Nearest printed: Toph, Hardheaded Teacher.
            "that spell had a lesson",
            // SYNTHETIC: unconsumed residue rejects the whole clause. Nearest printed: Toph,
            // Hardheaded Teacher.
            "that spell is a lesson and something unreadable",
        ] {
            assert_eq!(
                parse_referent_noun_condition_text(text, &ctx),
                None,
                "{text}"
            );
        }
        // Printed: Prismari Pianist (the possessive mana-value wording).
        assert!(parse_referent_predicate(
            "that spell's mana value is 5 or greater",
            ReferentSurface::SpellCopula
        )
        .is_err());
    }

    fn chain(def: &AbilityDefinition) -> Vec<&AbilityDefinition> {
        std::iter::successors(Some(def), |node| node.sub_ability.as_deref()).collect()
    }

    fn trigger_chains(
        parsed: &crate::parser::oracle::ParsedAbilities,
    ) -> Vec<Vec<&AbilityDefinition>> {
        parsed
            .triggers
            .iter()
            .filter_map(|trigger| trigger.execute.as_deref())
            .map(chain)
            .collect()
    }

    fn assert_no_unimplemented(parsed: &crate::parser::oracle::ParsedAbilities, card: &str) {
        let nodes = trigger_chains(parsed)
            .into_iter()
            .flatten()
            .chain(parsed.abilities.iter().flat_map(chain))
            .collect::<Vec<_>>();
        assert!(!nodes.is_empty(), "{card}: parsed abilities");
        for node in nodes {
            assert!(
                !matches!(*node.effect, Effect::Unimplemented { .. }),
                "{card}: {:?}",
                node.effect
            );
        }
    }

    /// Toph, Hardheaded Teacher (verbatim Oracle text): earthbend's own counter is
    /// unconditional; the additional counter is gated on the event spell being a Lesson.
    #[test]
    fn toph_gates_only_the_additional_counter_on_the_cast_spell() {
        let parsed = crate::parser::oracle::parse_oracle_text(
            "When Toph enters, you may discard a card. If you do, return target instant or sorcery card from your graveyard to your hand.\nWhenever you cast a spell, earthbend 1. If that spell is a Lesson, put an additional +1/+1 counter on that land. (Target land you control becomes a 0/0 creature with haste that's still a land. Put a +1/+1 counter on it. When it dies or is exiled, return it to the battlefield tapped.)",
            "Toph, Hardheaded Teacher",
            &[],
            &["Creature".to_string()],
            &["Human".to_string(), "Warrior".to_string(), "Ally".to_string()],
        );
        let cast_chain = trigger_chains(&parsed)
            .into_iter()
            .find(|nodes| {
                nodes
                    .iter()
                    .any(|node| matches!(*node.effect, Effect::PutCounter { .. }))
            })
            .expect("the cast trigger puts counters");
        let puts: Vec<_> = cast_chain
            .iter()
            .filter(|node| matches!(*node.effect, Effect::PutCounter { .. }))
            .collect();
        assert_eq!(puts.len(), 2, "earthbend's counter and the additional one");
        assert_eq!(
            puts[0].condition, None,
            "earthbend's counter is unconditional"
        );
        assert_eq!(
            puts[1].condition,
            Some(gate(lesson(), false, ObjectScope::EventSource))
        );
        assert_no_unimplemented(&parsed, "Toph");
    }

    /// Jenson Carthalion, Druid Exile (verbatim Oracle text): the scry is unconditional; the
    /// Angel token is gated on the event spell being all five colors.
    #[test]
    fn jenson_gates_the_angel_on_an_all_color_spell() {
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Whenever you cast a multicolored spell, scry 1. If that spell was all colors, create a 4/4 white Angel creature token with flying and vigilance.\n{5}, {T}: Add {W}{U}{B}{R}{G}.",
            "Jenson Carthalion, Druid Exile",
            &[],
            &["Creature".to_string()],
            &["Human".to_string(), "Druid".to_string()],
        );
        let cast_chain = trigger_chains(&parsed)
            .into_iter()
            .next()
            .expect("the cast trigger");
        let [scry, token] = cast_chain.as_slice() else {
            panic!("expected scry then token, got {cast_chain:?}");
        };
        assert!(
            matches!(*scry.effect, Effect::Scry { .. }),
            "{:?}",
            scry.effect
        );
        assert_eq!(scry.condition, None);
        assert!(
            matches!(*token.effect, Effect::Token { .. }),
            "{:?}",
            token.effect
        );
        assert_eq!(
            token.condition,
            Some(gate(
                color_count(Comparator::EQ, 5),
                true,
                ObjectScope::EventSource
            ))
        );
        assert_no_unimplemented(&parsed, "Jenson");
    }

    /// CR 608.2k: the shared sole-slot-binding classifier. Tap+Mana+Untap is
    /// the Benthic Explorers shape (only the untap cost binds the cost-paid
    /// object); non-binding costs and ambiguous multi/payment shapes fail
    /// closed, while existing discard/sacrifice/exile rows stay claimed.
    #[test]
    fn sole_slot_binding_kind_classifies_untap_and_declines_ambiguous() {
        let cost_ctx = |components: Vec<Vec<CostCategory>>| ParseContext {
            current_ability_cost_components: components,
            ..Default::default()
        };

        let benthic = cost_ctx(vec![
            vec![CostCategory::TapsSelf, CostCategory::ManaOnly],
            vec![CostCategory::UntapsOtherPermanents],
        ]);
        assert_eq!(
            benthic.sole_slot_binding_cost_kind(),
            Some(CostCategory::UntapsOtherPermanents)
        );
        assert!(is_sole_slot_binding_cost_kind(
            CostCategory::UntapsOtherPermanents,
            &benthic
        ));
        assert!(!is_sole_slot_binding_cost_kind(
            CostCategory::TapsOtherCreatures,
            &benthic
        ));

        let tap_only = cost_ctx(vec![vec![CostCategory::TapsSelf, CostCategory::ManaOnly]]);
        assert_eq!(tap_only.sole_slot_binding_cost_kind(), None);
        let self_untap = cost_ctx(vec![vec![CostCategory::UntapsSelf]]);
        assert_eq!(self_untap.sole_slot_binding_cost_kind(), None);
        assert_eq!(
            cost_ctx(vec![]).sole_slot_binding_cost_kind(),
            None,
            "an empty cost binds nothing"
        );

        let untap_and_sacrifice = cost_ctx(vec![
            vec![CostCategory::UntapsOtherPermanents],
            vec![CostCategory::SacrificesPermanent],
        ]);
        assert_eq!(
            untap_and_sacrifice.sole_slot_binding_cost_kind(),
            None,
            "two slot-binding components are ambiguous"
        );
        let one_of = cost_ctx(vec![
            vec![CostCategory::Discards],
            vec![CostCategory::SacrificesPermanent],
        ]);
        assert_eq!(
            one_of.sole_slot_binding_cost_kind(),
            None,
            "a OneOf contributes every branch's components"
        );
        let mixed_kind = cost_ctx(vec![vec![CostCategory::Reveals, CostCategory::ExilesCards]]);
        assert_eq!(
            mixed_kind.sole_slot_binding_cost_kind(),
            None,
            "a component with two slot-binding categories is ambiguous"
        );

        for (kind, components) in [
            (
                CostCategory::Discards,
                vec![vec![CostCategory::ManaOnly, CostCategory::Discards]],
            ),
            (
                CostCategory::SacrificesPermanent,
                vec![vec![CostCategory::SacrificesPermanent]],
            ),
            (
                CostCategory::ExilesCards,
                vec![vec![CostCategory::ExilesCards]],
            ),
        ] {
            assert_eq!(
                cost_ctx(components).sole_slot_binding_cost_kind(),
                Some(kind),
                "existing cost-paid rows stay claimed"
            );
        }
    }
}
