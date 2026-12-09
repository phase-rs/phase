use crate::parser::oracle_nom::error::{oracle_err, OracleError, OracleResult};
use nom::branch::alt;
use nom::bytes::complete::{tag, take_until};
use nom::character::complete::{alpha1, multispace0, multispace1, satisfy};
use nom::combinator::{map, map_opt, not, opt, peek, rest, success, value};
use nom::multi::{fold_many1, many_till};
use nom::sequence::{pair, preceded, terminated};
use nom::Parser;
use std::ops::Range;

use crate::types::ability::{
    AbilityCondition, AbilityDefinition, AbilityKind, AdditionalCostOrigin,
    AdditionalCostPaymentSource, ChoiceType, ControllerRef, Effect, ModalChoice,
    ModalSelectionCondition, ModalSelectionConstraint, PlayerFilter, QuantityExpr, QuantityRef,
    ReplacementDefinition, StackAbilityKind, StaticCondition, TargetFilter, TargetSelectionMode,
    TriggerCondition, TypedFilter,
};
use crate::types::replacements::ReplacementEvent;
use crate::types::triggers::TriggerMode;

use super::oracle::{find_activated_colon, strip_activated_constraints};
use super::oracle_classifier::has_trigger_prefix;
use super::oracle_cost::{parse_activation_cost, parse_oracle_cost_in};
#[cfg(test)]
use super::oracle_effect::lower_ability_ir;
use super::oracle_effect::{
    conditions::{
        split_leading_conditional, strip_routed_leading_general_conditional, LeadingConditionRoute,
    },
    parse_ability_ir_with_context, try_parse_named_choice,
};
use super::oracle_ir::context::ParseContext;
use super::oracle_ir::doc::PrintedTriggerIndex;
use super::oracle_ir::effect_chain::{
    AbilityIr, AbilityShellIr, EffectChainIr, ModalModeIr, ModalPayloadIr,
};
use super::oracle_ir::replacement::ReplacementIr;
use super::oracle_ir::static_ir::StaticIr;
use super::oracle_ir::trigger::{
    ModalIr, ReflexiveConnector, ReflexiveParent, ReflexiveParentIr, TriggerBody, TriggerIr,
};
use super::oracle_nom::bridge::nom_on_lower;
use super::oracle_nom::condition as nom_condition;
use super::oracle_nom::primitives::{
    self as nom_primitives, scan_at_word_boundaries, scan_preceded,
};
use super::oracle_nom::target::CostChannel;
use super::oracle_quantity::parse_cda_quantity;
#[cfg(test)]
use super::oracle_static::parse_static_line;
use super::oracle_static::{parse_pt_mod, parse_static_line_ir};
#[cfg(test)]
use super::oracle_trigger::parse_trigger_lines;
use super::oracle_trigger::parse_trigger_lines_at_index_ir;
use super::oracle_trigger::unhoisted_modal_guard_body;
use super::oracle_util::{parse_mana_symbols, strip_reminder_text, TextPair};
use crate::parser::oracle_ir::ast::{
    parsed_clause, ModalHeaderAst, ModalOptionality, ModeAst, OracleBlockAst, ReflexiveModalParent,
};
use crate::types::mana::ManaCost;

pub(crate) fn parse_oracle_block(lines: &[&str], start: usize) -> Option<(OracleBlockAst, usize)> {
    let line = strip_reminder_text(lines.get(start)?.trim());
    if line.is_empty() {
        return None;
    }

    // CR 702.183a: Tiered spell with a shared effect line between the keyword and
    // the chosen-P/T bullets (Vincent's Limit Break). Detected before the generic
    // mode collector (which starts at start+1 and finds the effect line, not a
    // bullet, for this shape).
    if let Some(block) = parse_tiered_shared_effect_block(lines, start, &line) {
        return Some(block);
    }

    let modes = collect_mode_asts(lines, start + 1);
    if modes.is_empty() {
        return None;
    }

    let next = start + 1 + modes.len();

    if let Some(colon_pos) = find_activated_colon(&line) {
        let cost_text = line[..colon_pos].trim();
        let effect_text = line[colon_pos + 1..].trim();
        let (effect_text, constraints) = strip_activated_constraints(effect_text);
        if let Some(header) =
            parse_modal_header_ast(&effect_text, Some(StackAbilityKind::Activated))
        {
            return Some((
                OracleBlockAst::ActivatedModal {
                    cost_text: cost_text.to_string(),
                    header,
                    modes,
                    constraints,
                },
                next,
            ));
        }
    }

    let candidate = strip_ability_word(&line).unwrap_or_else(|| line.clone());
    let lower = candidate.to_lowercase();

    // CR 614.12c + CR 607.2d: "As [this permanent] enters, choose <A> or <B>."
    // followed by bullet modes labeled with those anchor words. Detect before
    // the generic modal/triggered-modal arms so we route to the dedicated
    // anchor-word replacement-plus-linked-ability lowering instead of an
    // effect-less `TriggerMode::Unknown("As ~ enters")` modal trigger.
    if let Some(labels) = try_parse_as_enters_anchor_labels(&lower) {
        if anchor_modes_match_labels(&modes, &labels) {
            return Some((
                OracleBlockAst::AsEntersAnchorWordModal {
                    header_text: candidate.to_string(),
                    labels,
                    modes,
                },
                next,
            ));
        }
    }

    if let Some(header) = parse_modal_header_ast(&candidate, None) {
        // Reject trigger prefixes — these are triggered modals, not plain modals
        if alt((
            tag::<_, _, OracleError<'_>>("when "),
            tag("whenever "),
            tag("at "),
        ))
        .parse(lower.as_str())
        .is_err()
        {
            // CR 700.2e guard: an opponent-chooser modal that ALSO carries an
            // additional cost would re-emit `ModeChoice` through
            // `casting_costs.rs`, which threads `player` from the caster — the
            // re-emitted prompt would be mis-routed to the controller. Until
            // the casting-cost path threads the chooser, leave such a modal
            // unhandled (`modal: None`) rather than emit a mis-routed choice.
            // No in-scope corpus card hits this guard.
            if !header_is_opponent_chooser_with_additional_cost(&header, &modes) {
                // CR 700.2 + CR 601.2c: When the shared mode effect is phrased
                // once in the header ("Choose up to two. Return those cards …")
                // and each bullet is a bare target, distribute the shared effect
                // into every mode body so each chosen mode resolves its own
                // effect on its own target (Call Damage Control class).
                let modes = distribute_shared_mode_effect(&candidate, modes);
                return Some((OracleBlockAst::Modal { header, modes }, next));
            }
        }
    }

    if let Some((trigger_line, header)) = split_triggered_modal_header(&candidate) {
        if let Some(header) = parse_modal_header_ast(&header, Some(StackAbilityKind::Triggered)) {
            // CR 603.12 + CR 700.2b: A reflexive optional-cost header
            // ("Whenever you attack, you may sacrifice another creature. When
            // you do, choose ...") gates the modal behind the paid cost. Split
            // out the cost so the lowering builds an `Effect::Sacrifice` whose
            // `WhenYouDo` sub carries the modal, instead of firing the modes
            // unconditionally on the trigger.
            let (trigger_line, reflexive_parent) = classify_reflexive_modal_parent(trigger_line);
            // CR 603.4: the modal splitter accepts a header that opens with the
            // trigger's intervening-if ("Whenever X, if Y, choose one —"), so the
            // guard lands in `header.raw` and the plain-modal lowering, which
            // replaces the trigger body, would never see it. Return it to the
            // trigger line so the trigger parser hoists it or fails the trigger
            // closed. A reflexive parent keeps it in the header for
            // `reflexive_modal_connector`.
            let trigger_line = match (&reflexive_parent, split_leading_conditional(&header.raw)) {
                (None, Some((guard, _))) => format!("{trigger_line}, {guard}"),
                _ => trigger_line,
            };
            return Some((
                OracleBlockAst::TriggeredModal {
                    trigger_line,
                    header,
                    modes,
                    reflexive_parent,
                },
                next,
            ));
        }
    }

    // CR 702.172: Spree keyword line + all modes have per-mode costs
    if line.eq_ignore_ascii_case("spree")
        && !modes.is_empty()
        && modes.iter().all(|m| m.mode_cost.is_some())
    {
        let header = ModalHeaderAst {
            raw: line.to_string(),
            min_choices: 1,
            max_choices: modes.len(),
            allow_repeat_modes: false,
            constraints: vec![],
            chooser: PlayerFilter::Controller,
            selection: TargetSelectionMode::Chosen,
            dynamic_max_choices: None,
            optionality: ModalOptionality::Mandatory,
        };
        return Some((OracleBlockAst::Modal { header, modes }, next));
    }

    // CR 702.183a: Tiered — choose exactly one mode; its mode_cost is an
    // additional cost to cast (single authority: compute_modal_total_cost).
    if line.eq_ignore_ascii_case("tiered")
        && !modes.is_empty()
        && modes.iter().all(|m| m.mode_cost.is_some())
    {
        let header = ModalHeaderAst {
            raw: line.to_string(),
            min_choices: 1,
            max_choices: 1,
            allow_repeat_modes: false,
            constraints: vec![],
            chooser: PlayerFilter::Controller,
            selection: TargetSelectionMode::Chosen,
            dynamic_max_choices: None,
            optionality: ModalOptionality::Mandatory,
        };
        return Some((OracleBlockAst::Modal { header, modes }, next));
    }

    None
}

/// CR 700.2i: a run of one or more "{P}" pawprint symbols → weight as u8.
fn parse_pawprint_run(input: &str) -> OracleResult<'_, u8> {
    fold_many1(tag("{P}"), || 0u8, |acc, _| acc + 1).parse(input)
}

pub(crate) fn collect_mode_asts(lines: &[&str], start: usize) -> Vec<ModeAst> {
    let mut modes = Vec::new();

    for (line_index, raw) in lines.iter().enumerate().skip(start) {
        let line = strip_reminder_text(raw.trim());
        if let Some(stripped) = line.strip_prefix('•') {
            modes.push(parse_mode_ast(
                stripped.trim(),
                line.as_str(),
                Some(line_index),
            ));
        } else if let Some(stripped) = line.strip_prefix('+') {
            // CR 702.172: Spree mode lines use `+ {cost} — effect` format
            let stripped = stripped.trim();
            if let Some((cost, rest)) = parse_mana_symbols(stripped) {
                // Strip " — " or " – " separator between cost and effect text
                let body = strip_mode_separator(rest);
                modes.push(ModeAst {
                    raw: body.to_string(),
                    source_text: line.to_string(),
                    source_line: Some(line_index),
                    label: None,
                    body: body.to_string(),
                    mode_cost: Some(cost),
                    mode_pawprint: None,
                });
            } else {
                break; // Cost parse failure → stop collecting modes
            }
        } else if let Ok((rest, weight)) = parse_pawprint_run(line.as_str()) {
            // CR 700.2i: pawprint mode line "{P}{P} — effect"
            let body = strip_mode_separator(rest);
            modes.push(ModeAst {
                raw: body.to_string(),
                source_text: line.to_string(),
                source_line: Some(line_index),
                label: None,
                body: body.to_string(),
                mode_cost: None,
                mode_pawprint: Some(weight),
            });
        } else {
            break;
        }
    }

    modes
}

fn parse_mode_ast(text: &str, source_text: &str, source_line: Option<usize>) -> ModeAst {
    if let Some((label, body)) = split_short_label_prefix(text, 4) {
        if let Some((cost, rest)) = parse_mana_symbols(body) {
            let body = strip_mode_separator(rest);
            return ModeAst {
                raw: text.to_string(),
                source_text: source_text.to_string(),
                source_line,
                label: Some(label.to_string()),
                body: body.to_string(),
                mode_cost: Some(cost),
                mode_pawprint: None,
            };
        }

        return ModeAst {
            raw: text.to_string(),
            source_text: source_text.to_string(),
            source_line,
            label: Some(label.to_string()),
            body: body.to_string(),
            mode_cost: None,
            mode_pawprint: None,
        };
    }

    // CR 207.2c: A mode's flavor name ("Take 59 Flights of Stairs — …", Aerith
    // Rescue Mission) is italic flavor with no rules meaning. These names can
    // exceed the 4-word ability-word cap, so the short-label split above misses
    // them. A flavor label never contains a sentence terminator, a cost brace,
    // or an activation colon — those mark an actual effect/cost — so split on
    // the first " — " when the prefix is punctuation-free flavor text. The body
    // (the real rules text) is what `parse_effect_chain` lowers.
    if let Some((label, body)) = split_mode_flavor_label(text) {
        return ModeAst {
            raw: text.to_string(),
            source_text: source_text.to_string(),
            source_line,
            label: Some(label.to_string()),
            body: body.to_string(),
            mode_cost: None,
            mode_pawprint: None,
        };
    }

    ModeAst {
        raw: text.to_string(),
        source_text: source_text.to_string(),
        source_line,
        label: None,
        body: text.to_string(),
        mode_cost: None,
        mode_pawprint: None,
    }
}

/// CR 207.2c: Split a modal mode's flavor name from its rules text on the first
/// " — " / " – " separator. Unlike `split_short_label_prefix`, this imposes no
/// word-count cap (mode flavor names can be long), but requires the prefix to be
/// punctuation-free flavor text — no `.`, `:`, or `{` — so an actual effect
/// sentence or activation cost is never mistaken for a label. Returns
/// `(label, body)` with both trimmed, or `None`.
fn split_mode_flavor_label(text: &str) -> Option<(&str, &str)> {
    for sep in [" — ", " – "] {
        // allow-noncombinator: structural label/body split on the em-dash mode
        // separator (mirrors `split_short_label_prefix`), not parsing dispatch.
        if let Some(pos) = text.find(sep) {
            let prefix = text[..pos].trim();
            let rest = text[pos + sep.len()..].trim();
            // allow-noncombinator: punctuation guard distinguishing a flavor
            // label from an effect sentence / activation cost; structural, not
            // a parsing-dispatch substring scan.
            if !prefix.is_empty() && !rest.is_empty() && !prefix.contains(['.', ':', '{']) {
                return Some((prefix, rest));
            }
        }
    }
    None
}

fn strip_mode_separator(text: &str) -> &str {
    let trimmed = text.trim();
    alt((
        tag::<_, _, OracleError<'_>>("—"),
        tag::<_, _, OracleError<'_>>("–"),
    ))
    .parse(trimmed)
    .map(|(rest, _)| rest.trim())
    .unwrap_or(trimmed)
}

/// CR 700.2 + CR 601.2c: Distribute a header-level shared mode effect across
/// bare-target modes.
///
/// Some modal spells phrase the shared instruction once in the header and leave
/// each bullet mode as a bare target (Call Damage Control: "Choose up to two.
/// Return those cards from your graveyard to your hand. • Target artifact card.
/// • Target creature card. …"). The header's second sentence names a `those
/// <noun>` anaphor that resolves to the chosen modes' targets, and each mode
/// supplies only its target's card-type. Because the engine resolves every
/// chosen mode as its own `ResolvedAbility` (CR 700.2c — one target per chosen
/// mode), the rules-correct lowering rewrites each bare-target mode body into
/// the full shared effect with the anaphor replaced by that mode's target
/// phrase: `"Return target artifact card from your graveyard to your hand."`,
/// etc. Each mode then independently returns its own targeted card.
///
/// This builds for the CLASS: the card-type is the only per-mode axis; the
/// substitution is purely structural over the `those <noun>` slot, so it covers
/// any "Choose up to N. <verb> those <noun> …. • Target A. • Target B." spell.
///
/// Returns the rewritten modes when the class matches, otherwise the modes
/// unchanged.
fn distribute_shared_mode_effect(header_full_text: &str, modes: Vec<ModeAst>) -> Vec<ModeAst> {
    // The shared effect lives in the header sentence(s) after the choose-count.
    // `parse_modal_header_ast` keys off the first sentence; the remainder is the
    // shared template. Require at least two modes (CR 700.2 modal) and that
    // every mode is a bare target so we never clobber a mode that already
    // carries its own verb/effect.
    if modes.len() < 2 || !modes.iter().all(|m| mode_body_is_bare_target(&m.body)) {
        return modes;
    }

    let Some((prefix, suffix)) = parse_shared_those_template(header_full_text) else {
        return modes;
    };

    modes
        .into_iter()
        .map(|mode| {
            // The bare-target body retains the "target" keyword and card-type
            // phrase ("Target artifact card"); lowercase its leading article so
            // it reads mid-sentence inside the shared template. Drop a trailing
            // period — the suffix supplies sentence punctuation.
            let target_phrase = lowercase_first_word(mode.body.trim().trim_end_matches('.').trim());
            let distributed = format!("{prefix}{target_phrase}{suffix}");
            ModeAst {
                raw: mode.raw,
                source_text: mode.source_text,
                source_line: mode.source_line,
                label: mode.label,
                body: distributed,
                mode_cost: mode.mode_cost,
                mode_pawprint: mode.mode_pawprint,
            }
        })
        .collect()
}

/// True when a modal mode body is a bare target phrase using the "target"
/// keyword and nothing else — i.e. the body parses fully (modulo a trailing
/// period) as a single `target …` phrase with no leading or trailing verb. The
/// parser is the detector: `parse_target_with_syntax` reports `TargetKeyword`
/// only when the phrase opened with "target", and a leftover non-empty
/// remainder means there is an effect verb the shared template would wrongly
/// swallow.
fn mode_body_is_bare_target(body: &str) -> bool {
    let body = body.trim().trim_end_matches('.').trim();
    let lower = body.to_lowercase();
    // Must open with the "target" keyword (CR 601.2c) — a descriptor phrase
    // ("an artifact card") is not this class.
    if tag::<_, _, OracleError<'_>>("target ")
        .parse(lower.as_str())
        .is_err()
    {
        return false;
    }
    let mut ctx = ParseContext::default();
    let (_, rest, syntax) = crate::parser::oracle_target::parse_target_with_syntax(body, &mut ctx);
    syntax == crate::parser::oracle_target::TargetSyntax::TargetKeyword && rest.trim().is_empty()
}

/// CR 700.2: Parse a header's shared mode-effect template into the text on
/// either side of its `those <noun>` anaphor slot. The first header sentence is
/// the choose-count (handled by `parse_modal_header_ast`); the shared effect is
/// the following sentence whose object is `those <plural-noun>` referring to the
/// chosen modes' targets. Returns `(prefix, suffix)` such that
/// `format!("{prefix}{target}{suffix}")` reconstructs the per-mode effect, or
/// `None` when no such template exists.
fn parse_shared_those_template(header_full_text: &str) -> Option<(String, String)> {
    // Skip the choose-count sentence; the shared effect is the next non-empty
    // sentence. Splitting on the sentence terminator mirrors
    // `parse_modal_header_ast`'s own sentence segmentation.
    let mut sentences = header_full_text
        // allow-noncombinator: structural sentence segmentation on the sentence
        // terminator, mirroring `parse_modal_header_ast`; not parsing dispatch.
        .split('.')
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let _count_sentence = sentences.next()?;
    let effect_sentence = sentences.next()?;

    // Split the effect sentence around the `those ` anaphor slot, preserving the
    // original casing of the surrounding text via `TextPair`. The prefix is the
    // verb clause before the slot ("Return "); the anaphor noun ("cards") that
    // immediately follows is discarded, and the remainder is the suffix
    // ("from your graveyard to your hand").
    let lower = effect_sentence.to_lowercase();
    let pair = TextPair::new(effect_sentence, &lower);
    let (before, after) = pair.split_around("those ")?;
    let after = after.trim_start();
    // Consume the (plural) anaphor noun word with a nom combinator; the
    // remainder (with its leading space preserved) is the shared suffix, kept so
    // the reconstructed body reads "<target> from your graveyard …" rather than
    // gluing the target phrase onto the suffix. A bare "those" with no trailing
    // clause is not a usable template.
    let (_, suffix) = nom_on_lower(after.original, after.lower, |i| {
        value((), take_until::<_, _, OracleError<'_>>(" ")).parse(i)
    })?;
    Some((before.original.to_string(), format!("{}.", suffix)))
}

/// CR 702.183a + CR 613.4b: Split a Tiered shared-effect sentence around the
/// "the chosen base power and toughness" anaphor so each mode can substitute its
/// own literal "base power and toughness N/M". Mirrors `parse_shared_those_template`,
/// but the anaphor's replacement is a P/T value, not a target phrase, and the
/// suffix is the raw remainder (it already carries the sentence-terminal ".").
/// Returns (prefix, suffix) with original casing preserved.
fn parse_shared_chosen_pt_template(effect_line: &str) -> Option<(String, String)> {
    let lower = effect_line.to_lowercase();
    let pair = TextPair::new(effect_line, &lower);
    let (before, after) = pair.split_around("the chosen base power and toughness")?;
    Some((before.original.to_string(), after.original.to_string()))
}

/// CR 702.183a + CR 700.2 + CR 601.2f + CR 613.4b: A Tiered spell whose shared
/// effect sits on its own line between the keyword and the parameter-only bullet
/// modes (Vincent's Limit Break). Each bullet is `<tier name> — <additional cost>
/// — <base P/T>`; the shared effect references "the chosen base power and toughness".
/// Distribute the shared effect per mode with the tier's P/T substituted in, so the
/// existing modal-additional-cost machinery lowers each mode to a full effect
/// (grant dies-return trigger + set base P/T at layer 7b).
fn parse_tiered_shared_effect_block(
    lines: &[&str],
    start: usize,
    header_line: &str,
) -> Option<(OracleBlockAst, usize)> {
    if !header_line.eq_ignore_ascii_case("tiered") {
        return None;
    }
    let shared = strip_reminder_text(lines.get(start + 1)?.trim());
    let (prefix, suffix) = parse_shared_chosen_pt_template(&shared)?;
    let modes = collect_mode_asts(lines, start + 2);
    if modes.is_empty() || !modes.iter().all(|m| m.mode_cost.is_some()) {
        return None;
    }
    let modes: Vec<ModeAst> = modes
        .into_iter()
        .map(|mode| {
            let pt = mode.body.trim().trim_end_matches('.').trim();
            parse_pt_mod(pt)?; // validate literal P/T; fail-closed otherwise
            let body = format!("{prefix}base power and toughness {pt}{suffix}");
            Some(ModeAst { body, ..mode })
        })
        .collect::<Option<_>>()?;
    // The shared-effect line (start + 1) is consumed IN ADDITION to the header,
    // so the mode bullets begin at start + 2 — `next` must skip both.
    let next = start + 2 + modes.len();
    // CR 702.183a: Tiered — choose exactly one mode; its mode_cost is an
    // additional cost to cast (single authority: compute_modal_total_cost).
    let header = ModalHeaderAst {
        raw: header_line.to_string(),
        min_choices: 1,
        max_choices: 1,
        allow_repeat_modes: false,
        constraints: vec![],
        chooser: PlayerFilter::Controller,
        selection: TargetSelectionMode::Chosen,
        dynamic_max_choices: None,
        optionality: ModalOptionality::Mandatory,
    };
    Some((OracleBlockAst::Modal { header, modes }, next))
}

/// Lowercase only the first word of a phrase, leaving the remainder untouched.
/// Used to make a bullet mode's leading "Target …" read mid-sentence ("…
/// target …") inside a distributed shared-effect template.
fn lowercase_first_word(phrase: &str) -> String {
    let mut chars = phrase.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_lowercase(), chars.as_str()),
        None => String::new(),
    }
}

/// CR 614.12c + CR 607.2d: Recognise an anchor-word as-enters header sentence
/// — "as ~ enters, choose <A> or <B>" / "as ~ enters, choose <A>, <B>, or
/// <C>" — and return the labels in declaration order. Operates entirely on
/// already-normalised lowercase text using nom combinators so the per-card
/// label vocabulary (Khans/Dragons, Jeskai/Temur, …) doesn't need to be
/// hard-coded.
///
/// Returns `None` when the header isn't an as-enters-choose sentence or when
/// the choose clause doesn't reduce to a labeled-option list (per
/// `try_parse_labeled_choice`'s 1-2-word capitalisation/structure gates).
pub(crate) fn try_parse_as_enters_anchor_labels(lower: &str) -> Option<Vec<String>> {
    type E<'a> = OracleError<'a>;

    // "as <self-ref>, enters, choose ..." → strip the framing prefix. The
    // self-reference is always normalised to `~` by `normalize_self_refs`
    // before this function runs (see `oracle_util::SELF_REF_TYPE_PHRASES`
    // covers "this enchantment", "this permanent", etc.).
    let trimmed = lower.trim().trim_end_matches('.');
    let (rest, _) = tag::<_, _, E>("as ~ enters, ").parse(trimmed).ok()?;

    // Delegate to the shared named-choice recogniser to extract the labels.
    // Restricting to `Labeled` ensures we don't accidentally absorb "choose a
    // color" / "choose a creature type" / etc. — those have their own existing
    // `parse_as_enters_choose` replacement path.
    match try_parse_named_choice(rest)? {
        ChoiceType::Labeled { options } if options.len() >= 2 => Some(options),
        _ => None,
    }
}

/// CR 614.12c: True iff every collected bullet mode declares an anchor-word
/// label and the label set matches `labels` exactly (order-independent,
/// case-insensitive). Guards against false-positive matches on cards whose
/// header text accidentally resembles an anchor-word choose clause but whose
/// bullets aren't anchor-labeled (regular labeled modes).
fn anchor_modes_match_labels(modes: &[ModeAst], labels: &[String]) -> bool {
    if modes.len() != labels.len() {
        return false;
    }
    let Some(mode_labels): Option<Vec<String>> = modes
        .iter()
        .map(|mode| mode.label.as_ref().map(|label| label.to_lowercase()))
        .collect()
    else {
        return false;
    };
    let mut wanted: Vec<String> = labels.iter().map(|s| s.to_lowercase()).collect();
    for actual in &mode_labels {
        match wanted.iter().position(|w| w == actual) {
            Some(pos) => {
                wanted.swap_remove(pos);
            }
            None => return false,
        }
    }
    wanted.is_empty()
}

pub(super) fn split_short_label_prefix(text: &str, max_words: usize) -> Option<(&str, &str)> {
    for sep in [" — ", " – ", " - "] {
        if let Some(pos) = text.find(sep) {
            let prefix = text[..pos].trim();
            let rest = text[pos + sep.len()..].trim();
            let word_count = prefix.split_whitespace().count();
            if (1..=max_words).contains(&word_count)
                && !prefix.contains('{')
                && !prefix.contains(':')
                && !rest.is_empty()
            {
                return Some((prefix, rest));
            }
        }
    }

    None
}

/// CR 700.2e: Recognise a chooser-subject prefix that precedes the `choose`
/// token of a modal header. The combinator consumes the subject **including**
/// the trailing `choose `/`chooses ` verb token, so the remainder begins
/// exactly where a bare `Choose one —` header's remainder begins.
///
/// Exactly two arms — `you choose ` (controller alias, CR 700.2a) and
/// `an opponent chooses ` (CR 700.2e, the single non-controller opponent).
/// `target opponent chooses ` and `each opponent chooses ` are deliberately
/// NOT handled (deferred — see plan 03 Pattern Coverage).
fn parse_modal_chooser_prefix(input: &str) -> nom::IResult<&str, PlayerFilter, OracleError<'_>> {
    alt((
        value(PlayerFilter::Controller, tag("you choose ")),
        value(PlayerFilter::Opponent, tag("an opponent chooses ")),
    ))
    .parse(input)
}

/// Recognise the count portion of a modal header **after** the `choose ` (or
/// chooser-prefix verb) token has been consumed. Returns the `(min, max)` pair
/// when the remainder is a genuine modal count phrase (`one —`, `two —`,
/// `up to two —`, `one or more —`, …), or `None` otherwise.
///
/// This is the single count authority shared by both the bare `Choose …`
/// header path and the chooser-prefixed path — neither enumerates its own
/// count vocabulary.
fn parse_modal_count_remainder(remainder: &str) -> Option<ModalCountSpec> {
    let remainder = remainder.trim_start();
    if let Some(spec) = scan_modal_count_override(remainder) {
        return Some(spec);
    }
    nom_primitives::parse_number(remainder)
        .ok()
        .map(|(_, n)| ModalCountSpec::Fixed {
            min: n as usize,
            max: n as usize,
        })
}

fn is_modal_header_text(lower: &str) -> bool {
    let lower = lower.trim();
    // Chooser-prefixed header (CR 700.2e): `you choose …` / `an opponent
    // chooses …`. Accept only when the post-prefix remainder is a genuine
    // count phrase — reuse `parse_modal_count_remainder`, never a second
    // count `alt()`.
    if let Ok((remainder, _)) = parse_modal_chooser_prefix(lower) {
        return parse_modal_count_remainder(remainder).is_some();
    }
    alt((
        tag::<_, _, OracleError<'_>>("choose "),
        tag("you may choose "),
    ))
    .parse(lower)
    .is_ok()
        || (tag::<_, _, OracleError<'_>>("if ").parse(lower).is_ok()
            && scan_preceded(lower, |i| tag::<_, _, OracleError<'_>>("choose ").parse(i)).is_some())
}

/// `host` is the ability the header belongs to: `None` for a spell,
/// `Some(Activated)` for an activated ability, `Some(Triggered)` for a triggered
/// ability. `None` means a spell here, unlike `TargetFilter::StackAbility::kind`,
/// where it means either ability kind.
pub(crate) fn parse_modal_header_ast(
    text: &str,
    host: Option<StackAbilityKind>,
) -> Option<ModalHeaderAst> {
    let sentences: Vec<&str> = text
        .split('.')
        .map(str::trim)
        .filter(|sentence| !sentence.is_empty())
        .collect();
    let header_text = sentences.first().copied().unwrap_or(text).trim();
    let header_lower = header_text.to_lowercase();
    if !is_modal_header_text(&header_lower) {
        return None;
    }

    // CR 700.2e: A chooser-subject prefix (`you choose …` / `an opponent
    // chooses …`) precedes the count phrase. Strip it, record the chooser,
    // and compute the count from the remainder so `an opponent chooses two —`
    // still yields `(2, 2)`.
    let (chooser, count_input) = match parse_modal_chooser_prefix(&header_lower) {
        Ok((remainder, chooser)) => (chooser, remainder.to_string()),
        Err(_) => (PlayerFilter::Controller, header_lower.clone()),
    };

    let count_spec = if chooser == PlayerFilter::Controller && count_input == header_lower {
        // Bare `Choose …` header — unchanged path.
        parse_modal_choose_count(&header_lower)
    } else {
        // Chooser-prefixed remainder ("one —", "two —", …) — reuse the
        // shared count recognizer; `is_modal_header_text` already gated
        // that the remainder is a genuine count phrase.
        parse_modal_count_remainder(&count_input)
            .unwrap_or(ModalCountSpec::Fixed { min: 1, max: 1 })
    };

    // CR 700.2 + CR 107.3m / CR 603.12a: a `Dynamic { qty }` header ("choose up
    // to X / up to that many" / "choose up to X, where X is <expr>") has min 0
    // (decline all modes) and a placeholder max of `usize::MAX` that
    // `build_modal_choice` clamps to `mode_count`; the live cap is carried in
    // `dynamic_max_choices` (already a `QuantityExpr`, no re-wrap) and resolved
    // at runtime from `qty` (cast {X} for CostXPaid, the resolution-local
    // repeated-payment count for TimesCostPaidThisResolution, or the redefining
    // where-X-is quantity for Bumi/Riku).
    let (min_choices, max_choices, dynamic_max_choices) = match count_spec {
        ModalCountSpec::Fixed { min, max } => (min, max, None),
        ModalCountSpec::Dynamic { qty } => (0, usize::MAX, Some(qty)),
    };
    let mut allow_repeat_modes = false;
    let mut constraints = Vec::new();

    // CR 700.2: Detect cross-resolution mode restrictions from Oracle text.
    // The constraint phrase is part of the header sentence, not a period-delimited sub-sentence.
    // Order matters — "this turn" is the more specific substring.
    if header_lower.contains("that hasn't been chosen this turn") {
        constraints.push(ModalSelectionConstraint::NoRepeatThisTurn);
    } else if header_lower.contains("that hasn't been chosen") {
        constraints.push(ModalSelectionConstraint::NoRepeatThisGame);
    }

    constraints.extend(parse_conditional_modal_override_constraints(
        &text.to_lowercase(),
        max_choices,
        host,
    ));

    for sentence in sentences.iter().skip(1) {
        let lower = sentence.to_lowercase();
        if lower == "you may choose the same mode more than once" {
            allow_repeat_modes = true;
            continue;
        }
        if lower == "each mode must target a different player" {
            constraints.push(ModalSelectionConstraint::DifferentTargetPlayers);
        }
    }

    // CR 701.9b (analogous): "choose one at random" — the game draws the
    // mode(s). Ruling 2025-06-06 (Umaro, Raging Yeti; Summon: Magus Sisters):
    // "you choose a mode at random", so the controller is the mode chooser
    // and the draw faces a dilemma. The qualifier is a
    // word-boundary phrase flag on the header sentence, not parsing dispatch.
    let selection = if nom_primitives::scan_contains(&header_lower, "at random") {
        TargetSelectionMode::Random
    } else {
        TargetSelectionMode::Chosen
    };

    // CR 608.2c: "you may choose N" makes the triggered ability optional; "you
    // may choose up to N" only lowers min_choices (handled by count parsing).
    let optionality = if tag::<_, _, OracleError<'_>>("you may choose ")
        .parse(header_lower.as_str())
        .is_ok()
        && tag::<_, _, OracleError<'_>>("you may choose up to ")
            .parse(header_lower.as_str())
            .is_err()
    {
        ModalOptionality::MayDecline
    } else {
        ModalOptionality::Mandatory
    };

    Some(ModalHeaderAst {
        raw: text.to_string(),
        min_choices,
        max_choices,
        allow_repeat_modes,
        constraints,
        chooser,
        selection,
        dynamic_max_choices,
        optionality,
    })
}

/// CR 700.2 + CR 700.2a + CR 700.2b: a conditional modal-header override
/// ("<base sentence>. If <cond>, [you [may]] choose <N> [at random] instead")
/// adjusts how many modes are chosen or how they are selected when the modes
/// are chosen. Only the two printed shapes are represented: a count override on
/// a controller-chosen base, and a random→chosen flip of a "choose one at
/// random" base with no count change, on a triggered ability's header only
/// (CR 700.2b).
fn parse_conditional_modal_override_constraints(
    input: &str,
    otherwise_max_choices: usize,
    host: Option<StackAbilityKind>,
) -> Vec<ModalSelectionConstraint> {
    let Ok(("", ((base_count, base_selection), condition, override_clause))) =
        parse_conditional_modal_override(input.trim())
    else {
        return Vec::new();
    };
    let ModalOverrideClause {
        optionality,
        max_choices,
        selection,
    } = override_clause;
    match (
        base_count,
        base_selection,
        selection,
        max_choices,
        optionality,
        host,
    ) {
        // Count override on a controller-chosen base ("choose one. If X, [you may] choose both instead").
        (_, TargetSelectionMode::Chosen, TargetSelectionMode::Chosen, Some(max_choices), _, _) => {
            vec![ModalSelectionConstraint::ConditionalMaxChoices {
                condition,
                max_choices,
                otherwise_max_choices,
            }]
        }
        // Selection flip ("choose one at random. If X, you choose one instead").
        (
            ModalBaseCount::One,
            TargetSelectionMode::Random,
            TargetSelectionMode::Chosen,
            None,
            ModalOptionality::Mandatory,
            Some(StackAbilityKind::Triggered),
        ) => match condition {
            ModalSelectionCondition::Static { condition } => {
                vec![ModalSelectionConstraint::ConditionalSelection {
                    condition,
                    selection: TargetSelectionMode::Chosen,
                }]
            }
            ModalSelectionCondition::AdditionalCostPaid { .. } => Vec::new(),
        },
        // CR 700.2a: a spell's or activated ability's modes are chosen while
        // casting or activating; neither route has a random-mode draw, so a flip
        // there stays unrepresented and the swallow check keeps the clause red.
        (
            ModalBaseCount::One,
            TargetSelectionMode::Random,
            TargetSelectionMode::Chosen,
            None,
            ModalOptionality::Mandatory,
            None | Some(StackAbilityKind::Activated),
        ) => Vec::new(),
        // Unprinted shapes stay unrepresented, so the swallow check keeps the clause red.
        (
            ModalBaseCount::One,
            TargetSelectionMode::Random,
            TargetSelectionMode::Chosen,
            None,
            ModalOptionality::MayDecline,
            _,
        )
        | (
            ModalBaseCount::Other,
            TargetSelectionMode::Random,
            TargetSelectionMode::Chosen,
            None,
            _,
            _,
        )
        | (_, TargetSelectionMode::Chosen, TargetSelectionMode::Random, None, _, _)
        | (_, TargetSelectionMode::Chosen, TargetSelectionMode::Chosen, None, _, _)
        | (_, TargetSelectionMode::Random, TargetSelectionMode::Random, None, _, _)
        | (_, TargetSelectionMode::Chosen, TargetSelectionMode::Random, Some(_), _, _)
        | (_, TargetSelectionMode::Random, _, Some(_), _, _) => Vec::new(),
    }
}

/// Whether a modal base sentence's count word is "one": the override "one"
/// means "count unchanged" only on a "one" base.
#[derive(Clone, Copy)]
enum ModalBaseCount {
    One,
    Other,
}

struct ModalOverrideClause {
    optionality: ModalOptionality,
    max_choices: Option<usize>,
    selection: TargetSelectionMode,
}

fn parse_conditional_modal_override(
    input: &str,
) -> nom::IResult<
    &str,
    (
        (ModalBaseCount, TargetSelectionMode),
        ModalSelectionCondition,
        ModalOverrideClause,
    ),
    OracleError<'_>,
> {
    let (rest, base) = parse_modal_base_sentence(input)?;
    let (rest, _) = tag(" if ").parse(rest)?;
    let (rest, condition) = parse_modal_condition(rest)?;
    let (rest, _) = tag(", ").parse(rest)?;
    let (rest, optionality) = alt((
        value(ModalOptionality::MayDecline, tag("you may ")),
        value(ModalOptionality::Mandatory, tag("you ")),
        success(ModalOptionality::Mandatory),
    ))
    .parse(rest)?;
    let (rest, (max_choices, selection)) = parse_modal_override_choice(rest)?;
    let (rest, _) = opt(alt((tag("."), tag("—")))).parse(rest)?;
    Ok((
        rest,
        (
            base,
            condition,
            ModalOverrideClause {
                optionality,
                max_choices,
                selection,
            },
        ),
    ))
}

fn parse_modal_selection_suffix(
    input: &str,
) -> nom::IResult<&str, TargetSelectionMode, OracleError<'_>> {
    alt((
        value(TargetSelectionMode::Random, tag(" at random")),
        success(TargetSelectionMode::Chosen),
    ))
    .parse(input)
}

fn parse_modal_base_sentence(
    input: &str,
) -> nom::IResult<&str, (ModalBaseCount, TargetSelectionMode), OracleError<'_>> {
    let (rest, _) = tag("choose ").parse(input)?;
    let (rest, count) = alt((
        value(
            ModalBaseCount::Other,
            alt((tag("one or both"), tag("one or more"), tag("any number of"))),
        ),
        value(ModalBaseCount::One, tag("one")),
        value(ModalBaseCount::Other, alt((tag("two"), tag("three")))),
    ))
    .parse(rest)?;
    let (rest, selection) = parse_modal_selection_suffix(rest)?;
    let (rest, _) = tag(".").parse(rest)?;
    Ok((rest, (count, selection)))
}

fn parse_modal_override_choice(
    input: &str,
) -> nom::IResult<&str, (Option<usize>, TargetSelectionMode), OracleError<'_>> {
    let (rest, _) = tag("choose ").parse(input)?;
    let (rest, max_choices) = alt((
        value(Some(2), alt((tag("both"), tag("two")))),
        value(Some(3), tag("three")),
        value(
            Some(usize::MAX),
            alt((tag("any number"), tag("one or more"))),
        ),
        value(None, tag("one")),
    ))
    .parse(rest)?;
    let (rest, selection) = parse_modal_selection_suffix(rest)?;
    let (rest, _) = tag(" instead").parse(rest)?;
    Ok((rest, (max_choices, selection)))
}

fn parse_modal_condition(
    input: &str,
) -> nom::IResult<&str, ModalSelectionCondition, OracleError<'_>> {
    alt((
        parse_modal_additional_cost_condition,
        parse_modal_static_condition,
    ))
    .parse(input)
}

fn parse_modal_static_condition(
    input: &str,
) -> nom::IResult<&str, ModalSelectionCondition, OracleError<'_>> {
    let (rest, condition) = nom_condition::parse_inner_condition(input)?;
    let (rest, _) = opt(tag(" as you cast this spell")).parse(rest)?;
    Ok((rest, ModalSelectionCondition::Static { condition }))
}

fn parse_modal_additional_cost_condition(
    input: &str,
) -> nom::IResult<&str, ModalSelectionCondition, OracleError<'_>> {
    // CR 601.2b/f: Teamwork is an optional additional cast cost; the modal
    // "choose both instead" upgrade gates specifically on the Teamwork payment.
    // Stamping `origin: Some(Teamwork)` makes the rider test the Teamwork tap
    // payment, not any optional additional cost — so it composes correctly with
    // another object additional cost on the same spell.
    if let Ok((rest, ())) = nom_condition::parse_cast_using_teamwork_phrase(input) {
        return Ok((
            rest,
            ModalSelectionCondition::AdditionalCostPaid {
                source: AdditionalCostPaymentSource::Any,
                origin: Some(AdditionalCostOrigin::Teamwork),
                origin_ordinal: None,
                variant: None,
                kicker_cost: None,
                min_count: 1,
            },
        ));
    }

    if let Ok((rest, _)) =
        tag::<_, _, OracleError<'_>>("this spell's additional cost was paid").parse(input)
    {
        return Ok((
            rest,
            ModalSelectionCondition::AdditionalCostPaid {
                source: AdditionalCostPaymentSource::Any,
                origin: None,
                origin_ordinal: None,
                variant: None,
                kicker_cost: None,
                min_count: 1,
            },
        ));
    }

    let (rest, _) = alt((
        tag("this spell was kicked"),
        tag("it was kicked"),
        preceded(take_until(" was kicked"), tag(" was kicked")),
    ))
    .parse(input)?;

    alt((
        parse_modal_specific_kicker_cost_condition,
        value(
            ModalSelectionCondition::AdditionalCostPaid {
                source: AdditionalCostPaymentSource::Kicker,
                origin: None,
                origin_ordinal: None,
                variant: None,
                kicker_cost: None,
                min_count: 2,
            },
            tag(" twice"),
        ),
        map(
            preceded(
                tag(" "),
                terminated(nom_primitives::parse_number, tag(" times")),
            ),
            |min_count| ModalSelectionCondition::AdditionalCostPaid {
                source: AdditionalCostPaymentSource::Kicker,
                origin: None,
                origin_ordinal: None,
                variant: None,
                kicker_cost: None,
                min_count,
            },
        ),
        success(ModalSelectionCondition::AdditionalCostPaid {
            source: AdditionalCostPaymentSource::Kicker,
            origin: None,
            origin_ordinal: None,
            variant: None,
            kicker_cost: None,
            min_count: 1,
        }),
    ))
    .parse(rest)
}

fn parse_modal_specific_kicker_cost_condition(
    input: &str,
) -> nom::IResult<&str, ModalSelectionCondition, OracleError<'_>> {
    let (rest, _) = tag(" with its ").parse(input)?;
    let (rest, cost_text) = take_until(" kicker").parse(rest)?;
    let (rest, _) = tag(" kicker").parse(rest)?;
    let normalized_cost = cost_text.to_uppercase();
    let (_, kicker_cost) = nom_primitives::parse_mana_cost(normalized_cost.as_str())
        .map_err(|_| nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Fail)))?;
    Ok((
        rest,
        ModalSelectionCondition::AdditionalCostPaid {
            source: AdditionalCostPaymentSource::Kicker,
            origin: None,
            origin_ordinal: None,
            variant: None,
            kicker_cost: Some(kicker_cost),
            min_count: 1,
        },
    ))
}

fn split_triggered_modal_header(line: &str) -> Option<(String, String)> {
    for (comma_pos, _) in line.match_indices(", ") {
        let trigger_line = line[..comma_pos].trim();
        let header = line[comma_pos + 2..].trim();
        if is_modal_header_text(&header.to_lowercase()) {
            return Some((trigger_line.to_string(), header.to_string()));
        }
    }

    None
}

/// CR 603.12: Classify how a triggered modal's mode list is
/// introduced, and reduce `trigger_line` to what the trigger parser should see.
///
/// This is the single authority for that question. The reflexive CONNECTOR
/// decides whether a reflexive exists at all; the `"you may "` marker only says
/// whether the parent instruction is optional. Keying the whole decision on the
/// marker — as this dispatch did — silently answered
/// "no reflexive here" for every mandatory parent, and the mode list then
/// attached straight to the trigger with the printed instruction discarded.
/// A mandatory parent must still retain the shared trigger-prefix shape;
/// non-triggered effects keep their original line and existing route.
///
/// * `MayPay` — `trigger_line` is reduced to the bare trigger condition and the
///   instruction text travels separately, because that optional instruction is
///   lowered by the resolution-time path.
/// * `Mandatory` — the terminal connector is removed and the printed
///   instruction remains in `trigger_line`. The trigger parser lowers that
///   instruction as the parent chain; lowering then hangs the modal off it.
/// * `None` — no connector: a plain triggered modal (Pip-Boy 3000).
fn classify_reflexive_modal_parent(trigger_line: String) -> (String, Option<ReflexiveModalParent>) {
    if let Some((trigger, cost)) = split_reflexive_optional_cost(&trigger_line) {
        return (trigger, Some(ReflexiveModalParent::MayPay(cost)));
    }
    if let Some(instruction) = strip_terminal_reflexive_connector(&trigger_line)
        .filter(|instruction| has_trigger_prefix(&instruction.to_lowercase()))
    {
        return (
            instruction.to_string(),
            Some(ReflexiveModalParent::Mandatory),
        );
    }
    if let Some((instruction, event)) = strip_terminal_reflexive_event_connector(&trigger_line)
        .filter(|(instruction, _)| has_trigger_prefix(&instruction.to_lowercase()))
    {
        return (
            instruction.to_string(),
            Some(ReflexiveModalParent::EventThisWay(Box::new(event))),
        );
    }
    (trigger_line, None)
}

/// CR 603.12: the terminal "When <event> this way" connector of a mandatory
/// reflexive modal header ("…, put a charge counter on it or remove one from
/// it. When you remove a counter this way") — the instruction before it, and
/// the event, parsed by the shared trigger-condition parser. An event the
/// trigger parser does not recognize declines, so no never-firing reflexive is
/// built.
fn strip_terminal_reflexive_event_connector(
    trigger_line: &str,
) -> Option<(&str, crate::types::ability::TriggerDefinition)> {
    let lower = trigger_line.to_lowercase();
    let mut tail = lower.as_str();
    let mut connector_start = None;
    while let Ok((after, _)) =
        terminated(take_until::<_, _, OracleError<'_>>(". "), tag(". ")).parse(tail)
    {
        connector_start = Some(lower.len() - after.len());
        tail = after;
    }
    let connector_start = connector_start?;
    let tail = tail.trim().trim_end_matches(',').trim();
    let (_, event_text) = terminated(
        take_until::<_, _, OracleError<'_>>(" this way"),
        (tag(" this way"), nom::combinator::eof),
    )
    .parse(tail)
    .ok()?;
    tag::<_, _, OracleError<'_>>("when ")
        .parse(event_text)
        .ok()?;
    let event_original = trigger_line.get(connector_start..connector_start + event_text.len())?;
    let (mode, mut event) = super::oracle_trigger::parse_trigger_condition(
        event_original,
        &mut ParseContext::default(),
    );
    if matches!(mode, TriggerMode::Unknown(_)) {
        return None;
    }
    event.execute = None;
    let instruction = trigger_line.get(..connector_start - 2)?.trim_end();
    Some((instruction, event))
}

/// CR 603.12 + CR 603.4 + CR 608.2a: A reflexive modal can retain an
/// intervening-if condition between its connector and modal header, as in
/// `When you do, if <condition>, choose one`. The modal splitter keeps that
/// condition in `header.raw`, so parse it through the shared conditional
/// parser and compose it with the reflexive marker rather than discarding it.
fn reflexive_modal_connector(
    header: &ModalHeaderAst,
    ctx: &mut ParseContext,
) -> Result<AbilityCondition, Box<Effect>> {
    match strip_routed_leading_general_conditional(&header.raw, ctx) {
        // CR 115.1 + CR 608.2c: a target P/T threshold guard's
        // `TargetMatchesFilter { subject_slot: None }` reads the gated node's own
        // first object target, and a mode may announce its own target, so the
        // guard cannot bind the antecedent "that creature" here; refuse it. The
        // own-target-controller route is produced only by the trailing strip,
        // never by this leading one; it is refused here too rather than bound.
        (
            Some((
                _,
                LeadingConditionRoute::TargetPtThreshold
                | LeadingConditionRoute::OwnTargetController,
            )),
            _,
        ) => {
            return Err(Box::new(Effect::unimplemented(
                "modal_reflexive_condition",
                &header.raw,
            )));
        }
        (Some((guard, LeadingConditionRoute::General)), _) => {
            // CR 603.12 + CR 603.4: a zone-change guard cannot be a reflexive's
            // intervening "if" (see `AbilityCondition::zone_changed_this_way_head`).
            if guard.has_root_zone_changed_this_way() {
                return Err(Box::new(Effect::unimplemented(
                    "modal_reflexive_condition",
                    &header.raw,
                )));
            }
            return Ok(AbilityCondition::when_you_do_with_guard(guard));
        }
        (None, _) => {}
    }

    // `strip_routed_leading_general_conditional` returns `None` both for a header
    // with no guard and for an unmodeled leading conditional. Only the first
    // may become a bare `WhenYouDo`: lowering the second that way would make
    // an unsupported intervening-if condition silently permissive.
    if split_leading_conditional(&header.raw).is_some() {
        return Err(Box::new(Effect::unimplemented(
            "modal_reflexive_condition",
            &header.raw,
        )));
    }

    Ok(AbilityCondition::WhenYouDo)
}

/// CR 603.12: remove a bare reflexive connector after `trigger_line`'s final
/// sentence break, leaving the parent instruction for ordinary trigger parsing.
///
/// `split_triggered_modal_header` has already taken the mode list away, so the
/// connector is the entire tail — there is no reflexive body left here to
/// consume. The classifier separately validates that the remaining prefix is
/// a trigger before accepting this terminal connector as a mandatory parent.
fn strip_terminal_reflexive_connector(trigger_line: &str) -> Option<&str> {
    let lower = trigger_line.to_lowercase();
    let mut tail = lower.as_str();
    let mut connector_start = None;
    while let Ok((after, _)) =
        terminated(take_until::<_, _, OracleError<'_>>(". "), tag(". ")).parse(tail)
    {
        connector_start = Some(lower.len() - after.len() - 2);
        tail = after;
    }
    let tail = tail.trim().trim_end_matches(',').trim();
    if !nom_condition::match_when_you_do(tail).is_ok_and(|(rest, ())| rest.is_empty()) {
        return None;
    }
    trigger_line.get(..connector_start?).map(str::trim_end)
}

/// CR 603.12 + CR 700.2b: Recognize a reflexive optional-instruction trigger
/// header of the shape `"<trigger>, you may <instruction>. When you do"` (Caesar, Legion's
/// Emperor) and split it into the bare trigger condition (`"Whenever you
/// attack"`) and the instruction text (`"Sacrifice another creature"`, with the
/// `"you may "` optional marker and the trailing `". When you do"` reflexive
/// connector stripped). Returns `None` for a plain triggered modal (Pip-Boy
/// 3000's `"Whenever equipped creature attacks ..."`), which has neither a
/// `"you may "` optional instruction nor a `"when you do"` reflexive connector — that
/// modal attaches directly to the trigger's execute.
///
/// The instruction text is returned with an uppercased leading letter so it parses as
/// an imperative effect clause (`parse_effect_chain` expects sentence case).
fn split_reflexive_optional_cost(trigger_line: &str) -> Option<(String, String)> {
    // Combinator (run on lowercase, slice original by equal ASCII byte offset):
    //   <trigger> ", you may " <cost> ". " match_when_you_do
    let lower = trigger_line.to_lowercase();
    let (after_marker, trigger_lower): (&str, &str) = terminated(
        take_until::<_, _, OracleError<'_>>(", you may "),
        tag(", you may "),
    )
    .parse(lower.as_str())
    .ok()?;
    let (connector, cost_lower): (&str, &str) =
        terminated(take_until::<_, _, OracleError<'_>>(". "), tag(". "))
            .parse(after_marker)
            .ok()?;
    // The connector remainder must be the reflexive "when you do" or its
    // repeated-payment form, "when you pay this cost one or more times".
    let when_you_do =
        nom_condition::match_when_you_do(connector).is_ok_and(|(rest, ())| rest.is_empty());
    let repeated_payment = terminated(
        tag::<_, _, OracleError<'_>>("when you pay this cost one or more times"),
        multispace0,
    )
    .parse(connector.trim())
    .is_ok_and(|(rest, _)| rest.is_empty());
    if !when_you_do && !repeated_payment {
        return None;
    }

    let trigger_len = trigger_lower.len();
    let cost_start = trigger_line.len() - after_marker.len();
    let cost_len = cost_lower.len();
    let trigger_orig = trigger_line.get(..trigger_len)?.trim();
    let cost_orig = trigger_line.get(cost_start..cost_start + cost_len)?.trim();

    // Sentence-case the cost so `parse_effect_chain` reads it as an imperative.
    let mut chars = cost_orig.chars();
    let first = chars.next()?;
    let cost_cased = first.to_uppercase().collect::<String>() + chars.as_str();
    Some((trigger_orig.to_string(), cost_cased))
}

/// Native document payload for a Priority-1 modal block. The document router
/// owns source spans; this carries nested IR and transient diagnostic-transfer metadata.
pub(crate) enum OracleBlockIr {
    Activated(AbilityIr),
    Modal {
        choice: ModalChoice,
        modes: Vec<ModalModeIr>,
    },
    Triggered {
        triggers: Vec<TriggerIr>,
        /// Destination containing copies of the caller's prefix
        /// `0..inherited_diagnostics.len()`, excluding newly produced diagnostics.
        inherited_diagnostics: Range<usize>,
    },
    AsEnters {
        replacement: ReplacementIr,
        children: Vec<(usize, Vec<AnchorModeIr>)>,
    },
}

pub(crate) enum AnchorModeIr {
    Trigger(Box<TriggerIr>),
    Static(Box<StaticIr>),
    /// The bullet is still a first-class document item when no native trigger
    /// or static grammar accepts it. This preserves its printed slot and exact
    /// source line instead of silently dropping the label's semantics.
    Unsupported(Box<AbilityIr>),
}

/// CR 603.2c + CR 608.2c: A self-source damage trigger establishes the
/// damaged player as the referent for a nested modal mode's "that player".
/// The ordinary trigger classifier retains its historical `TargetPlayer`
/// treatment of the normalized `~` surface; modal modes instead require the
/// event-player context to parse their independent effect chains correctly.
///
/// This consumes the trigger parser's typed output instead of recognizing a
/// second, narrower Oracle grammar here. In particular, the trigger parser
/// already accounts for combat/noncombat, plural damage verbs, and thresholds.
fn modal_relative_player_scope_for_trigger(trigger: &TriggerIr) -> Option<ControllerRef> {
    match (
        &trigger.condition,
        &trigger.partial_def.valid_source,
        &trigger.partial_def.valid_target,
    ) {
        (TriggerMode::DamageDone, Some(TargetFilter::SelfRef), Some(TargetFilter::Player)) => {
            Some(ControllerRef::TriggeringPlayer)
        }
        (
            TriggerMode::DamageDone,
            Some(TargetFilter::SelfRef),
            Some(TargetFilter::Typed(TypedFilter {
                type_filters,
                controller: Some(ControllerRef::Opponent),
                ..
            })),
        ) if type_filters.is_empty() => Some(ControllerRef::TriggeringPlayer),
        _ => None,
    }
}

const MODAL_WEIGHTED_BUDGET_EQUALS: &str = "ModalWeightedBudgetEquals";

/// CR 700.2i: A pawprint modal spell chooses up to a specified total. A printed
/// "{P} worth of modes equal to" instruction instead requires an exact total,
/// which the fixed count fallback cannot represent.
fn report_unsupported_pawprint_budget(header: &ModalHeaderAst, ctx: &mut ParseContext) {
    use super::oracle_ir::diagnostic::OracleDiagnostic;

    let lower = header.raw.to_lowercase();
    let prefix = preceded(
        opt(tag("you may ")),
        tag::<_, _, OracleError<'_>>("choose {p} worth of modes equal to "),
    );
    if preceded(
        prefix,
        nom::combinator::verify(rest, |text: &str| !text.trim().is_empty()),
    )
    .parse(lower.trim())
    .is_ok()
    {
        ctx.diagnostics.push(OracleDiagnostic::swallowed_clause(
            MODAL_WEIGHTED_BUDGET_EQUALS,
            &header.raw,
            None,
        ));
    }
}

pub(crate) fn lower_oracle_block_ir(
    block: OracleBlockAst,
    card_name: &str,
    host_self_reference: Option<TargetFilter>,
    ctx: &mut ParseContext,
) -> OracleBlockIr {
    match &block {
        OracleBlockAst::ActivatedModal { header, modes, .. }
        | OracleBlockAst::Modal { header, modes }
        | OracleBlockAst::TriggeredModal { header, modes, .. }
            if pawprint_block_id(modes).is_some() =>
        {
            report_unsupported_pawprint_budget(header, ctx);
        }
        _ => {}
    }
    match block {
        OracleBlockAst::ActivatedModal {
            cost_text,
            header,
            modes,
            constraints,
        } => {
            let payload = ModalPayloadIr {
                choice: build_modal_choice(&header, &modes),
                modes: parse_modal_mode_irs(None, &modes, AbilityKind::Activated, ctx),
            };
            let mut ability = modal_marker_ir(&header, AbilityKind::Activated, payload, ctx);
            ability.shell.cost = Some(parse_activation_cost(&cost_text));
            ability.shell.activation_restrictions = constraints.restrictions;
            OracleBlockIr::Activated(ability)
        }
        OracleBlockAst::Modal { header, modes } => OracleBlockIr::Modal {
            choice: build_modal_choice(&header, &modes),
            modes: parse_modal_mode_irs(Some(&header), &modes, AbilityKind::Spell, ctx),
        },
        OracleBlockAst::TriggeredModal {
            trigger_line,
            header,
            modes,
            reflexive_parent,
        } => {
            let inherited_len = ctx.diagnostics.len();
            let mut trigger_ctx = ctx.clone_for_independent_body();
            // CR 603.1: `parse_trigger_lines_at_index_ir` parses a NEW printed
            // trigger line, which establishes its own event authority. Any outer
            // `trigger_zone_change` would be unrelated, so this enters an
            // INDEPENDENT body by name rather than relying on a clone's default.
            trigger_ctx.host_self_reference = host_self_reference;
            let mut triggers = parse_trigger_lines_at_index_ir(
                &trigger_line,
                card_name,
                Some(PrintedTriggerIndex::placeholder()),
                &mut trigger_ctx,
            );
            let destination_start = ctx.diagnostics.len();
            debug_assert_eq!(
                trigger_ctx.diagnostics.get(..inherited_len),
                ctx.diagnostics.get(..inherited_len),
                "independent trigger parsing must retain the inherited diagnostic prefix",
            );
            ctx.diagnostics.extend(trigger_ctx.diagnostics);
            let inherited_diagnostics = destination_start..destination_start + inherited_len;
            for trigger in &mut triggers {
                // CR 603.4: a trailing "if <guard>" left on the trigger line that
                // did not hoist would be silently dropped when the modal payload
                // replaces the body; fail the trigger closed instead.
                if let Some(gap_body) = unhoisted_modal_guard_body(trigger) {
                    trigger.body = Some(gap_body);
                    continue;
                }
                // `body_context` is captured before normal trigger-body parsing.
                // Clone it per sibling: each mode receives all trigger-established
                // facts, including a parsed batched damage recipient, but no
                // mode can leak chain-local state into another.
                let mut mode_ctx = trigger.body_context.clone();
                mode_ctx.diagnostics.clear();
                // CR 608.2c vs CR 603.12: a NON-reflexive modal mode body is
                // ordinary text of the same resolving triggered ability, so the
                // plain clone above correctly keeps the trigger's proven
                // zone-change authority. A REFLEXIVE modal parent ("… When you
                // do, choose one —") is a CR 603.12 body with its own event
                // authority, so it must enter an independent body by name.
                if reflexive_parent.is_some() {
                    mode_ctx = mode_ctx.clone_for_independent_body();
                }
                if let Some(scope) = modal_relative_player_scope_for_trigger(trigger) {
                    mode_ctx.relative_player_scope = Some(scope);
                }
                let reflexive_connector = match reflexive_parent
                    .as_ref()
                    .map(|_| reflexive_modal_connector(&header, &mut mode_ctx))
                    .transpose()
                {
                    Ok(connector) => connector,
                    Err(effect) => {
                        let actor = mode_ctx.actor.clone();
                        ctx.diagnostics.extend(mode_ctx.diagnostics);
                        trigger.body =
                            Some(TriggerBody::EffectChain(EffectChainIr::single_clause(
                                &header.raw,
                                AbilityKind::Spell,
                                parsed_clause(*effect),
                                None,
                                actor,
                                true,
                            )));
                        continue;
                    }
                };
                let payload = ModalIr {
                    marker: EffectChainIr::single_clause(
                        &header.raw,
                        AbilityKind::Spell,
                        parsed_clause(modal_marker_effect(&header)),
                        None,
                        mode_ctx.actor.clone(),
                        true,
                    ),
                    choice: build_modal_choice(&header, &modes),
                    modes: parse_modal_mode_irs(
                        Some(&header),
                        &modes,
                        AbilityKind::Spell,
                        &mut mode_ctx,
                    ),
                    optionality: header.optionality,
                };
                ctx.diagnostics.extend(mode_ctx.diagnostics);
                // CR 603.12: the printed instruction the mode list rides on is
                // whatever `classify_reflexive_modal_parent` found. Compute the
                // body before assigning it — the mandatory arm reads the chain
                // the trigger parser already produced.
                let body = match &reflexive_parent {
                    Some(ReflexiveModalParent::MayPay(cost_text)) => {
                        // CR 118.12 + CR 603.12 + CR 608.2c: "you may <cost>. When
                        // you do, …" is an optional payment made as the ability
                        // resolves, not a printed source cost, so a bare "it" in
                        // it names an object the trigger introduced (Gorbag of
                        // Minas Morgul's "you may sacrifice it") and the cost
                        // grammar's sacrifice and self-exile legs do not bind it
                        // to the source.
                        let cost = parse_oracle_cost_in(cost_text, CostChannel::ResolutionPayment);
                        TriggerBody::Reflexive(Box::new(ReflexiveParentIr {
                            parent: ReflexiveParent::MayPay {
                                cost: cost.clone(),
                                payment_chain: Some(
                                    parse_ability_ir_with_context(
                                        cost_text,
                                        AbilityKind::Spell,
                                        &mut ParseContext {
                                            actor: ctx.actor.clone(),
                                            in_trigger: true,
                                            ..Default::default()
                                        },
                                    )
                                    .body,
                                ),
                            },
                            connector: ReflexiveConnector::Condition(
                                reflexive_connector
                                    .clone()
                                    .expect("reflexive parent has a connector"),
                            ),
                            effect_chain: EffectChainIr::single_clause(
                                cost_text,
                                AbilityKind::Spell,
                                parsed_clause(Effect::PayCost {
                                    cost,
                                    scale: None,
                                    payer: TargetFilter::Controller,
                                }),
                                None,
                                None,
                                true,
                            ),
                            modal: Some(payload.clone()),
                        }))
                    }
                    // CR 603.12 + CR 608.2c: a mandatory parent. The trigger
                    // parser already lowered the printed instruction — the same
                    // path that handles every non-modal reflexive — so take
                    // that chain as the parent and hang the mode list off it as
                    // the CR 603.12 reflexive body. Replacing it (as this arm
                    // did) dropped the instruction from the card entirely.
                    Some(ReflexiveModalParent::Mandatory) => match trigger.body.take() {
                        Some(TriggerBody::EffectChain(instruction)) => {
                            TriggerBody::Reflexive(Box::new(ReflexiveParentIr {
                                parent: ReflexiveParent::Mandatory { instruction },
                                connector: ReflexiveConnector::Condition(
                                    reflexive_connector
                                        .clone()
                                        .expect("reflexive parent has a connector"),
                                ),
                                effect_chain: payload.marker.clone(),
                                modal: Some(payload.clone()),
                            }))
                        }
                        // The connector is there but the instruction did not
                        // lower to a plain chain. These shapes carry their own
                        // root transforms and nesting them here would misreport
                        // what the card does, so keep the pre-existing plain
                        // modal rather than invent a parent.
                        Some(
                            TriggerBody::Reflexive(_)
                            | TriggerBody::Modal(_)
                            | TriggerBody::Vote(_)
                            | TriggerBody::Pile(_),
                        )
                        | None => TriggerBody::Modal(Box::new(payload.clone())),
                    },
                    // CR 603.12: an event-keyed reflexive ("When you remove a
                    // counter this way") rides on the mandatory instruction the
                    // trigger parser lowered, exactly as the "When you do" arm
                    // does; an intervening-if guard on it is not modeled.
                    Some(ReflexiveModalParent::EventThisWay(event)) => {
                        match (trigger.body.take(), reflexive_connector.as_ref()) {
                            (
                                Some(TriggerBody::EffectChain(instruction)),
                                Some(AbilityCondition::WhenYouDo),
                            ) => TriggerBody::Reflexive(Box::new(ReflexiveParentIr {
                                parent: ReflexiveParent::Mandatory { instruction },
                                connector: ReflexiveConnector::Event(event.clone()),
                                effect_chain: payload.marker.clone(),
                                modal: Some(payload.clone()),
                            })),
                            _ => TriggerBody::EffectChain(EffectChainIr::single_clause(
                                &header.raw,
                                AbilityKind::Spell,
                                parsed_clause(Effect::unimplemented(
                                    "modal_reflexive_event",
                                    &header.raw,
                                )),
                                None,
                                mode_ctx.actor.clone(),
                                true,
                            )),
                        }
                    }
                    None => TriggerBody::Modal(Box::new(payload.clone())),
                };
                trigger.body = Some(body);
                if matches!(header.optionality, ModalOptionality::MayDecline) {
                    trigger.modifiers.optional = true;
                }
            }
            OracleBlockIr::Triggered {
                triggers,
                inherited_diagnostics,
            }
        }
        OracleBlockAst::AsEntersAnchorWordModal {
            header_text,
            labels,
            modes,
        } => {
            // `ReplacementIr` is the bounded wrapper permitted for the native
            // as-enters header. The execute choice is a typed replacement payload,
            // never a document-level pre-lowered node.
            let replacement = ReplacementIr {
                history: Vec::new(),
                definition: ReplacementDefinition::new(ReplacementEvent::Moved)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::Choose {
                            chooser: crate::types::ability::ControllerRef::You,
                            choice_type: ChoiceType::Labeled { options: labels },
                            persist: true,
                            selection: TargetSelectionMode::Chosen,
                        },
                    ))
                    .valid_card(TargetFilter::SelfRef)
                    .destination_zone(crate::types::zones::Zone::Battlefield)
                    .description(header_text.trim().to_string()),
                source_text: header_text,
                execute_ir: None,
            };
            let children = modes
                .iter()
                .map(|mode| anchor_mode_irs(mode, card_name, ctx))
                .collect();
            OracleBlockIr::AsEnters {
                replacement,
                children,
            }
        }
    }
}

fn modal_marker_ir(
    header: &ModalHeaderAst,
    kind: AbilityKind,
    modal: ModalPayloadIr,
    ctx: &ParseContext,
) -> AbilityIr {
    AbilityIr {
        source_text: header.raw.clone(),
        body: EffectChainIr::single_clause(
            &header.raw,
            kind,
            parsed_clause(modal_marker_effect(header)),
            None,
            ctx.actor.clone(),
            ctx.in_trigger,
        ),
        shell: AbilityShellIr::default(),
        die_results: vec![],
        root_transforms: vec![],
        modal: Some(modal),
    }
}

/// CR 608.2c + CR 608.2k: The subject a modal mode body may inherit for
/// pronoun anaphora. Only a real non-self, non-`Any` trigger subject routes a
/// mode-body "it"/"that creature" to the triggering object (e.g. an
/// equipped-creature trigger's "that creature"). A `SelfRef`/`Any` subject is
/// cleared so mode-internal referents bind mode-body anaphors: a typed target
/// introduced by the mode's OWN earlier sentence takes "it" via
/// `parent_target_available` → `ParentTarget`, and "that player" resolves to
/// `ParentTargetController` (CR 608.2c: instructions are read in written
/// order; the mode's own earlier instruction is the nearest antecedent).
/// Trigger-established facts that outrank the subject are unaffected: the
/// DamageDone player scope is re-seeded per mode by
/// `modal_relative_player_scope_for_trigger`, and `object_pronoun_ref` pins
/// (including a specific untargeted object a trigger condition introduced;
/// CR 608.2k) still serve bare pronouns whenever no mode-internal referent
/// precedes them.
/// Restores the filtering the retired pre-IR path applied via
/// `derive_modal_subject` (#6811 ported the context threading but dropped the
/// filter; issue #7031 — plus the silent "that player" → TriggeringPlayer
/// misbind the same commit introduced, e.g. Disciple of Perdition).
fn mode_anaphor_subject(subject: Option<TargetFilter>) -> Option<TargetFilter> {
    match subject {
        Some(TargetFilter::SelfRef | TargetFilter::Any) => None,
        other => other,
    }
}

fn parse_modal_mode_irs(
    header: Option<&ModalHeaderAst>,
    modes: &[ModeAst],
    kind: AbilityKind,
    base_ctx: &mut ParseContext,
) -> Vec<ModalModeIr> {
    let pawprint_block = pawprint_block_id(modes);
    modes
        .iter()
        .map(|mode| {
            let mut mode_ctx = base_ctx.clone();
            // CR 608.2c: each mode body continues whatever body `base_ctx`
            // describes, so the plain clone inherits exactly the authority
            // `base_ctx` holds — a reset base stays reset, and no mode can
            // invent authority its parent lacked.
            mode_ctx.subject = mode_anaphor_subject(mode_ctx.subject.take());
            // CR 700.2: declared-slot numbering is mode-local at runtime, so a
            // mode never admits a declared-slot referent.
            mode_ctx.body_scope = super::oracle_ir::context::BodyScope::ModalMode;
            mode_ctx.diagnostics.clear();
            let mut ability = parse_ability_ir_with_context(&mode.body, kind, &mut mode_ctx);
            if let Some(header) = header {
                if let Some(effect) =
                    super::oracle_effect::token::parse_characteristic_only_token_modal_mode(
                        &header.raw,
                        &mode.body,
                        &mode_ctx,
                    )
                {
                    replace_characteristic_only_mode_effect(&mut ability, effect);
                }
            }
            guard_unsupported_mode_qualifiers_ir(&mut ability, kind, &mode_ctx);
            base_ctx.diagnostics.extend(mode_ctx.diagnostics);
            // CR 700.2: the selected modes resolve as one chain, so their declared-player groups must not repeat.
            base_ctx.next_declared_player_group = mode_ctx.next_declared_player_group;
            let mut row = ModalModeIr {
                source_text: mode.source_text.clone(),
                source_line: mode.source_line,
                ability: Box::new(ability),
            };
            row.ability.shell.pawprint_row = pawprint_block
                .zip(row.source_line)
                .map(|(block, line)| crate::types::ability::PawprintRow { block, line });
            row
        })
        .collect()
}

/// CR 700.2: A characteristic-only token bullet is a complete token mode even
/// though its printed effect is supplied by the modal header. Replace the
/// ordinary parser's effect only after the typed characteristic-only parser
/// matches; valid non-token modes never enter this function because the
/// specialized parser returns `None` for them.
fn replace_characteristic_only_mode_effect(ability: &mut AbilityIr, effect: Effect) {
    let [clause] = ability.body.clauses.as_mut_slice() else {
        return;
    };
    clause.parsed.effect = effect;
}

fn anchor_mode_irs(
    mode: &ModeAst,
    card_name: &str,
    base_ctx: &mut ParseContext,
) -> (usize, Vec<AnchorModeIr>) {
    let line = mode
        .source_line
        .expect("collected as-enters anchor modes have independent bullet lines");
    let Some(label) = mode.label.as_ref() else {
        return (line, vec![unsupported_anchor_mode_ir(mode, base_ctx)]);
    };
    let body = mode.body.trim();
    let lower = body.to_lowercase();
    if alt((
        tag::<_, _, OracleError<'_>>("when "),
        tag("whenever "),
        tag("at "),
    ))
    .parse(lower.as_str())
    .is_ok()
    {
        let mut mode_ctx = base_ctx.clone_for_independent_body();
        // CR 603.1: an anchor mode whose body is a printed trigger line spawns a
        // DISTINCT triggered ability, which establishes its own event authority,
        // so this enters an INDEPENDENT body by name.
        mode_ctx.diagnostics.clear();
        let triggers = parse_trigger_lines_at_index_ir(body, card_name, None, &mut mode_ctx);
        base_ctx.diagnostics.extend(mode_ctx.diagnostics);
        let children = triggers
            .into_iter()
            .map(|mut trigger| {
                if matches!(&trigger.condition, TriggerMode::Unknown(_)) || trigger.body.is_none() {
                    unsupported_anchor_mode_ir(mode, base_ctx)
                } else {
                    attach_chosen_label_to_trigger_ir(&mut trigger, label);
                    AnchorModeIr::Trigger(Box::new(trigger))
                }
            })
            .collect();
        return (line, children);
    }
    match parse_static_line_ir(body) {
        Some(mut static_ir) => {
            attach_chosen_label_to_static_ir(&mut static_ir, label);
            (line, vec![AnchorModeIr::Static(Box::new(static_ir))])
        }
        None => (line, vec![unsupported_anchor_mode_ir(mode, base_ctx)]),
    }
}

fn unsupported_anchor_mode_ir(mode: &ModeAst, ctx: &ParseContext) -> AnchorModeIr {
    let source = mode.source_text.clone();
    AnchorModeIr::Unsupported(Box::new(AbilityIr {
        source_text: source.clone(),
        body: EffectChainIr::single_clause(
            &source,
            AbilityKind::Spell,
            parsed_clause(Effect::unimplemented("as_enters_anchor_mode", &source)),
            None,
            ctx.actor.clone(),
            ctx.in_trigger,
        ),
        shell: AbilityShellIr::default(),
        die_results: vec![],
        root_transforms: vec![],
        modal: None,
    }))
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn lower_oracle_block(
    block: OracleBlockAst,
    card_name: &str,
    host_self_reference: Option<TargetFilter>,
    result: &mut super::oracle::ParsedAbilities,
) {
    match block {
        OracleBlockAst::ActivatedModal {
            cost_text,
            header,
            modes,
            constraints,
        } => {
            let mut def =
                build_modal_ability(AbilityKind::Activated, &header, &modes, host_self_reference)
                    .cost(parse_activation_cost(&cost_text));
            def.activation_restrictions = constraints.restrictions;
            result.abilities.push(def);
        }
        OracleBlockAst::Modal { header, modes } => {
            let modal = build_modal_choice(&header, &modes);
            let mode_abilities =
                lower_mode_abilities(&modes, AbilityKind::Spell, host_self_reference);
            result.abilities.extend(mode_abilities);
            result.modal = Some(modal);
        }
        OracleBlockAst::TriggeredModal {
            trigger_line,
            header,
            modes,
            reflexive_parent,
        } => {
            let mut triggers = parse_trigger_lines(&trigger_line, card_name);
            let reflexive_connector = match reflexive_parent
                .as_ref()
                .map(|_| reflexive_modal_connector(&header, &mut ParseContext::default()))
                .transpose()
            {
                Ok(connector) => connector,
                Err(effect) => {
                    for trigger in &mut triggers {
                        trigger.execute = Some(Box::new(
                            AbilityDefinition::new(AbilityKind::Spell, effect.as_ref().clone())
                                .description(header.raw.clone()),
                        ));
                    }
                    result.triggers.extend(triggers);
                    return;
                }
            };
            // CR 608.2k + CR 301.5a: Derive the trigger subject from the parsed
            // trigger so modal-mode pronoun anaphora ("that creature") binds to
            // `TriggeringSource` instead of an unbound `ParentTarget`. Pip-Boy
            // 3000's "Whenever equipped creature attacks ... put a +1/+1 counter
            // on that creature" is the canonical case; the modal parent is a
            // `GenericEffect` with no target, so without this threading the
            // "Pick a Perk" mode emits an unresolvable `ParentTarget`.
            let modal_subject = derive_modal_subject(&triggers);
            // CR 109.4 + CR 115.1 + CR 506.2: Derive the relative-
            // player scope the trigger condition establishes (e.g.
            // `TriggeringPlayer` for a "deals combat damage to a player" trigger)
            // so a `"that player controls"` / `"that player's library"` anaphor
            // in a BULLET-LINE mode body resolves to the damaged player, not the
            // caster. `trigger_line` is the bare trigger condition here (the
            // modal header was split off as the effect by
            // `split_triggered_modal_header`), so it is the condition text that
            // the single-authority scope resolver expects. Without this, bullet-
            // line modes hit the `unwrap_or(ControllerRef::You)` fallback in
            // `oracle_target.rs` while the inline `"; or"` form (which threads the
            // same scope via `try_parse_inline_modal_ir`) resolved correctly — the
            // two modal surface forms of Grenzo, Havoc Raiser disagreed (#2346).
            let relative_player_scope = super::oracle_trigger::relative_player_scope_for_condition(
                &trigger_line.to_lowercase(),
            );
            let relative_opponent_scope = triggers
                .first()
                .and_then(super::oracle_trigger::relative_opponent_scope_for_condition);
            let mut modal_ability = build_modal_ability_with_subject(
                AbilityKind::Spell,
                &header,
                &modes,
                ParseContext {
                    subject: modal_subject,
                    relative_player_scope,
                    relative_opponent_scope,
                    host_self_reference,
                    ..Default::default()
                },
            );
            if matches!(header.optionality, ModalOptionality::MayDecline) {
                // CR 608.2c: Resolution-time optionality lives on the execute
                // ability (`build_triggered_ability` clones it); the trigger
                // definition flag is stamped for coverage and card-data export.
                modal_ability.optional = true;
            }

            // CR 603.12: `None` means the modal attaches directly; either
            // reflexive arm makes it the `WhenYouDo` body of the printed parent.
            // `Mandatory` needs the per-trigger execute the trigger parser
            // produced, so it is resolved inside the loop below.
            let execute = match &reflexive_parent {
                // CR 603.12 + CR 700.2b: The modal is gated behind a reflexive
                // optional instruction. Build `Effect::Sacrifice { optional }` whose
                // `WhenYouDo` sub_ability carries the modal, so the modes are
                // chosen and resolved only after the controller performs that instruction
                // (Caesar, Legion's Emperor). The decline path is handled by
                // `should_resolve_subability_on_optional_decline` (WhenYouDo →
                // false), so declining the sacrifice resolves no modes.
                Some(ReflexiveModalParent::MayPay(cost_text)) => {
                    modal_ability.condition = reflexive_connector.clone();
                    let mut cost_ability = crate::parser::oracle_effect::parse_effect_chain(
                        cost_text,
                        AbilityKind::Spell,
                    );
                    // CR 603.12 + CR 701.21: "you may sacrifice" makes the
                    // sacrifice instruction optional during resolution; the
                    // controller chooses whether to perform it.
                    cost_ability.optional = true;
                    cost_ability.sub_ability = Some(Box::new(modal_ability));
                    Box::new(cost_ability)
                }
                // CR 603.12 + CR 608.2c: a mandatory parent stays in the trigger
                // line, so the parent is the trigger's own execute and the modal
                // becomes its reflexive body.
                Some(ReflexiveModalParent::Mandatory) => {
                    modal_ability.condition = reflexive_connector.clone();
                    Box::new(modal_ability)
                }
                // CR 603.12: an event-keyed reflexive rides on the mandatory
                // instruction as a reflexive delayed trigger.
                Some(ReflexiveModalParent::EventThisWay(event)) => Box::new(
                    super::oracle_trigger::reflexive_event_trigger(event, modal_ability),
                ),
                // Plain triggered modal (Pip-Boy): the modal attaches directly.
                None => Box::new(modal_ability),
            };

            for trigger in &mut triggers {
                match (&reflexive_parent, trigger.execute.take()) {
                    (
                        Some(
                            ReflexiveModalParent::Mandatory | ReflexiveModalParent::EventThisWay(_),
                        ),
                        Some(mut instruction),
                    ) => {
                        instruction.sub_ability = Some(execute.clone());
                        trigger.execute = Some(instruction);
                    }
                    _ => trigger.execute = Some(execute.clone()),
                }
                if matches!(header.optionality, ModalOptionality::MayDecline) {
                    trigger.optional = true;
                }
            }
            result.triggers.extend(triggers);
        }
        OracleBlockAst::AsEntersAnchorWordModal {
            header_text,
            labels,
            modes,
        } => {
            lower_as_enters_anchor_word_modal(header_text, labels, modes, card_name, result);
        }
    }
}

/// CR 614.12c + CR 607.2d: Lower an as-enters anchor-word modal block into:
///   1. A `Moved` `ReplacementDefinition` that asks the controller to choose
///      between the anchor-word labels and persists the answer as a
///      `ChosenAttribute::Label` on the entering permanent.
///   2. One `TriggerDefinition` or `StaticDefinition` per linked-ability mode
///      (CR 607.2d makes each linked ability), each gated on
///      `ChosenLabelIs { label }` so the linked ability functions only while
///      its anchor word was chosen.
///
/// Falls back to a no-op placeholder static with an `Unrecognized` condition
/// when a mode body parses to neither a trigger nor a static — preserves the
/// choice shape for the coverage report instead of silently dropping a mode.
#[cfg(test)]
fn lower_as_enters_anchor_word_modal(
    header_text: String,
    labels: Vec<String>,
    modes: Vec<ModeAst>,
    card_name: &str,
    result: &mut super::oracle::ParsedAbilities,
) {
    // 1. Synthesise the as-enters choose replacement. Mirrors the existing
    //    `parse_as_enters_choose` (oracle_replacement.rs) shape but uses the
    //    parsed labels directly so we don't re-run the labeled-choice
    //    recogniser on the header text.
    let choice_replacement = ReplacementDefinition::new(ReplacementEvent::Moved)
        .execute(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Choose {
                chooser: crate::types::ability::ControllerRef::You,
                choice_type: ChoiceType::Labeled {
                    options: labels.clone(),
                },
                persist: true,
                selection: TargetSelectionMode::Chosen,
            },
        ))
        .valid_card(TargetFilter::SelfRef)
        .destination_zone(crate::types::zones::Zone::Battlefield)
        // Description matches the printed header sentence so coverage and
        // log output show the original Oracle phrasing. Internal storage
        // detail ("persists as ChosenAttribute::Label") is documented on the
        // `ChosenAttribute::Label` variant and `lower_as_enters_anchor_word_modal`
        // itself, not duplicated here.
        .description(header_text.trim().to_string());
    result.replacements.push(choice_replacement);

    // 2. Lower each anchor-word mode into a continuous ability gated on
    //    `ChosenLabelIs { label }`. The mode body is fed back through the
    //    normal trigger / static parsers so it benefits from every parser
    //    primitive (Whenever / At / "creatures you control get +N/+M and have
    //    <keyword> and <keyword>" / etc.).
    for mode in &modes {
        let Some(label) = mode.label.as_ref() else {
            continue;
        };
        let body = mode.body.trim();
        if body.is_empty() {
            continue;
        }

        // Trigger first — "Whenever / When / At" patterns can only be
        // triggers, never statics.
        let trigger_lower = body.to_lowercase();
        let is_trigger_pattern = nom::Parser::parse(
            &mut alt((
                tag::<_, _, OracleError<'_>>("when "),
                tag("whenever "),
                tag("at "),
            )),
            trigger_lower.as_str(),
        )
        .is_ok();

        if is_trigger_pattern {
            let mut triggers = parse_trigger_lines(body, card_name);
            if !triggers.is_empty() {
                for trigger in &mut triggers {
                    attach_chosen_label_to_trigger(trigger, label);
                }
                result.triggers.extend(triggers);
                continue;
            }
        }

        // Static next — anthem-style "Creatures you control get +N/+M ..." or
        // "~ has flying" patterns. `parse_static_line` returns `None` when
        // the line isn't a recognised static, which falls through to the
        // unimplemented fallback below.
        if let Some(mut static_def) = parse_static_line(body) {
            attach_chosen_label_to_static(&mut static_def, label);
            result.statics.push(static_def);
            continue;
        }

        // Fallback: the mode body parsed to neither a trigger nor a static.
        // Emit a placeholder `StaticDefinition` with no modifications and
        // both the anchor-word gate and an `Unrecognized` marker on its
        // condition so the coverage report surfaces this specific anchor-word
        // mode (not the parent enchantment as a whole) as an unimplemented
        // pattern. The static has no continuous effect — the empty
        // `modifications` vector keeps layer evaluation a no-op even when
        // `ChosenLabelIs` is satisfied.
        let placeholder = crate::types::ability::StaticDefinition {
            mode: crate::types::statics::StaticMode::Continuous,
            affected: Some(TargetFilter::SelfRef),
            modifications: vec![],
            condition: Some(StaticCondition::And {
                conditions: vec![
                    StaticCondition::ChosenLabelIs {
                        label: label.clone(),
                    },
                    StaticCondition::Unrecognized {
                        text: body.to_string(),
                    },
                ],
            }),
            per_player_condition: None,
            affected_zone: None,
            effect_zone: None,
            active_zones: Vec::new(),
            characteristic_defining: false,
            description: Some(format!("CR 614.12c [{label}]: {body}")),
            attack_defended: None,
            source_controller: None,
            source_object: None,
            bypass_beneficiary: None,
            protection_does_not_remove: None,
            room_door: None,
            granting_object: None,
            bound_actor: None,
            origin: crate::types::ability::DefinitionOrigin::Characteristic,
        };
        result.statics.push(placeholder);
    }
}

/// Attach the anchor gate before trigger lowering. Composes through the same
/// `intervening_if` field ordinary trigger parsing uses, so lowering remains
/// the sole definition-assembly seam.
fn attach_chosen_label_to_trigger_ir(trigger: &mut TriggerIr, label: &str) {
    let gate = TriggerCondition::ChosenLabelIs {
        label: label.to_string(),
    };
    trigger.modifiers.intervening_if = Some(match trigger.modifiers.intervening_if.take() {
        None => gate,
        Some(existing) => TriggerCondition::And {
            conditions: vec![gate, existing],
        },
    });
}

/// Attach the anchor gate before static lowering. `StaticIr` is the permitted
/// bounded static wrapper for this whole-line grammar.
fn attach_chosen_label_to_static_ir(static_ir: &mut StaticIr, label: &str) {
    let gate = StaticCondition::ChosenLabelIs {
        label: label.to_string(),
    };
    static_ir.definition.condition = Some(match static_ir.definition.condition.take() {
        None => gate,
        Some(existing) => StaticCondition::And {
            conditions: vec![gate, existing],
        },
    });
}

/// Attach a `ChosenLabelIs` intervening-if to a parsed trigger. Kept only for
/// the legacy lowering compatibility tests below.
#[cfg(test)]
fn attach_chosen_label_to_trigger(
    trigger: &mut crate::types::ability::TriggerDefinition,
    label: &str,
) {
    let gate = TriggerCondition::ChosenLabelIs {
        label: label.to_string(),
    };
    trigger.condition = Some(match trigger.condition.take() {
        None => gate,
        Some(existing) => TriggerCondition::And {
            conditions: vec![gate, existing],
        },
    });
    // CR 113.6 + CR 614.12c: Anchor-word linked abilities function only while
    // the source permanent is on the battlefield (same as any printed trigger
    // on a permanent). Leave `trigger_zones` untouched — the default
    // battlefield-only behavior is correct.
}

/// Attach a `ChosenLabelIs` gate to a parsed static for legacy tests.
#[cfg(test)]
fn attach_chosen_label_to_static(
    static_def: &mut crate::types::ability::StaticDefinition,
    label: &str,
) {
    let gate = StaticCondition::ChosenLabelIs {
        label: label.to_string(),
    };
    static_def.condition = Some(match static_def.condition.take() {
        None => gate,
        Some(existing) => StaticCondition::And {
            conditions: vec![gate, existing],
        },
    });
}

#[cfg(test)]
pub(crate) fn build_modal_ability(
    kind: AbilityKind,
    header: &ModalHeaderAst,
    modes: &[ModeAst],
    host_self_reference: Option<TargetFilter>,
) -> AbilityDefinition {
    AbilityDefinition::new(kind, modal_marker_effect(header)).with_modal(
        build_modal_choice(header, modes),
        lower_mode_abilities(modes, kind, host_self_reference),
    )
}

/// Build a modal ability with a trigger-context subject so mode-body pronoun
/// anaphora resolve against the triggering object (CR 608.2k + CR 301.5a).
///
/// CR 303.4 + CR 702.103: `host_self_reference` propagates the enclosing
/// card's typed attachment-host self-reference into modal mode bodies.
///
/// CR 109.4 + CR 115.1 + CR 506.2: `relative_player_scope` threads
/// the trigger condition's player binding (e.g. `TriggeringPlayer` for a "deals
/// combat damage to a player" trigger) into every mode body so a `"that player
/// controls"` / `"that player's library"` anaphor resolves to the player the
/// condition introduced (the damaged player) rather than falling back to the
/// caster (`ControllerRef::You`). This mirrors the inline `"; or"` modal path
/// (`try_parse_inline_modal_ir`); both must thread the same scope so bullet-line
/// and inline modal forms of the same trigger agree (issue #2346).
#[cfg(test)]
fn build_modal_ability_with_subject(
    kind: AbilityKind,
    header: &ModalHeaderAst,
    modes: &[ModeAst],
    ctx: ParseContext,
) -> AbilityDefinition {
    AbilityDefinition::new(kind, modal_marker_effect(header)).with_modal(
        build_modal_choice(header, modes),
        lower_mode_abilities_with_context(modes, kind, ctx),
    )
}

/// CR 608.2k: Pick the trigger subject used to thread anaphoric pronoun
/// resolution into modal mode bodies. Returns `None` when the trigger has no
/// `valid_card` filter, when the filter is `SelfRef`/`Any`, or when there are
/// no triggers (defensive — the parser always emits at least one). Mirrors
/// `resolve_it_pronoun`'s gating: only non-self, non-Any subjects route mode-
/// body "that creature" to `TriggeringSource`; self-triggers (like Saga
/// chapters that name themselves) keep the legacy `ParentTarget` semantics.
#[cfg(test)]
fn derive_modal_subject(
    triggers: &[crate::types::ability::TriggerDefinition],
) -> Option<TargetFilter> {
    let trigger = triggers.first()?;
    let subject = trigger.valid_card.as_ref()?;
    match subject {
        TargetFilter::SelfRef | TargetFilter::Any => None,
        other => Some(other.clone()),
    }
}

fn modal_marker_effect(_header: &ModalHeaderAst) -> Effect {
    Effect::GenericEffect {
        static_abilities: vec![],
        duration: None,
        target: None,
        end_cost: None,
    }
}

/// CR 700.2e guard: true when the header is an opponent-chooser modal that
/// also carries an additional cost (per-mode Spree cost or an
/// `AdditionalCostPaid` conditional-max constraint). Such a modal would
/// re-emit `ModeChoice` through `casting_costs.rs` with the caster's `player`,
/// mis-routing the re-prompt. The parser declines to handle it (`modal: None`)
/// rather than ship a rules-incorrect routing.
fn header_is_opponent_chooser_with_additional_cost(
    header: &ModalHeaderAst,
    modes: &[ModeAst],
) -> bool {
    if header.chooser == PlayerFilter::Controller {
        return false;
    }
    let has_mode_cost = modes.iter().any(|m| m.mode_cost.is_some());
    let has_additional_cost_constraint = header.constraints.iter().any(|constraint| {
        matches!(
            constraint,
            ModalSelectionConstraint::ConditionalMaxChoices {
                condition: ModalSelectionCondition::AdditionalCostPaid { .. },
                ..
            }
        )
    });
    has_mode_cost || has_additional_cost_constraint
}

/// CR 700.2 / CR 702.172a: when any mode carries a per-mode cost, preserve a
/// positional `mode_costs` entry for every mode (zero cost where omitted) so
/// consumers indexing by mode index stay aligned.
fn build_mode_costs(modes: &[ModeAst]) -> Vec<ManaCost> {
    if modes.iter().any(|m| m.mode_cost.is_some()) {
        modes
            .iter()
            .map(|m| m.mode_cost.clone().unwrap_or_else(ManaCost::zero))
            .collect()
    } else {
        Vec::new()
    }
}

fn pawprint_block_id(modes: &[ModeAst]) -> Option<crate::types::ability::PawprintBlockId> {
    if !modes.iter().any(|mode| mode.mode_pawprint.is_some()) {
        return None;
    }
    // The physical block collector starts immediately after the header.
    let header_line = modes.first()?.source_line?.checked_sub(1)?;
    Some(crate::types::ability::PawprintBlockId(header_line))
}

fn build_modal_choice(header: &ModalHeaderAst, modes: &[ModeAst]) -> ModalChoice {
    let mode_count = modes.len();
    let mode_pawprints: Vec<u8> = modes.iter().filter_map(|m| m.mode_pawprint).collect();
    // CR 700.2i: for a pawprint points-budget modal, `header.max_choices` is the
    // POINT BUDGET (Σ of chosen weights), NOT a mode count — do NOT clamp it to
    // `mode_count`. Bullet/Spree modals keep the existing count-cap behavior.
    let max_choices = if mode_pawprints.is_empty() {
        header.max_choices.min(mode_count)
    } else {
        header.max_choices
    };
    ModalChoice {
        min_choices: header.min_choices,
        max_choices,
        mode_count,
        mode_descriptions: modes.iter().map(|mode| mode.raw.clone()).collect(),
        allow_repeat_modes: header.allow_repeat_modes,
        constraints: cap_modal_constraints(
            &header.constraints,
            mode_count,
            !mode_pawprints.is_empty(),
        ),
        mode_costs: build_mode_costs(modes),
        pawprint_block: pawprint_block_id(modes).map(|id| {
            Box::new(crate::types::ability::PawprintBlock {
                id,
                rows: modes
                    .iter()
                    .filter_map(|mode| {
                        mode.source_line
                            .map(|line| crate::types::ability::PawprintRow { block: id, line })
                    })
                    .collect(),
            })
        }),
        mode_pawprints,
        entwine_cost: None,
        // CR 700.2e: the player who chooses the mode(s).
        chooser: header.chooser.clone(),
        // CR 700.2b (override): random mode selection ("choose one at random").
        selection: header.selection,
        // CR 700.2 + CR 107.3m: dynamic "choose up to X —" cap, resolved live
        // at runtime; the static `max_choices` above already holds the
        // `mode_count` clamp (usize::MAX.min(mode_count)) used pre-resolution.
        dynamic_max_choices: header.dynamic_max_choices.clone(),
    }
}

fn cap_modal_constraints(
    constraints: &[ModalSelectionConstraint],
    mode_count: usize,
    is_pawprint_budget: bool,
) -> Vec<ModalSelectionConstraint> {
    constraints
        .iter()
        .cloned()
        .map(|constraint| match constraint {
            ModalSelectionConstraint::ConditionalMaxChoices {
                condition,
                max_choices,
                otherwise_max_choices,
            } => {
                if is_pawprint_budget {
                    // CR 700.2i: conditional caps on pawprint modals are point
                    // budgets, not mode-count ceilings.
                    ModalSelectionConstraint::ConditionalMaxChoices {
                        condition,
                        max_choices,
                        otherwise_max_choices,
                    }
                } else {
                    ModalSelectionConstraint::ConditionalMaxChoices {
                        condition,
                        max_choices: max_choices.min(mode_count),
                        otherwise_max_choices: otherwise_max_choices.min(mode_count),
                    }
                }
            }
            other => other,
        })
        .collect()
}

#[cfg(test)]
fn lower_mode_abilities(
    modes: &[ModeAst],
    kind: AbilityKind,
    host_self_reference: Option<TargetFilter>,
) -> Vec<AbilityDefinition> {
    lower_mode_abilities_with_subject(modes, kind, None, host_self_reference)
}

/// Variant of `lower_mode_abilities` that threads a trigger subject through
/// mode-body parsing so anaphoric pronouns ("that creature") resolve against
/// the triggering object (CR 608.2k + CR 301.5a). When `subject` is `None`,
/// behavior is identical to `lower_mode_abilities`.
///
/// CR 303.4 + CR 702.103: `host_self_reference` carries the enclosing card's
/// typed attachment-host self-reference so a `"that creature"` copy-token
/// anaphor inside a modal mode body of an Aura/bestow card remaps to the
/// enchanted host. `None` for non-Aura cards.
#[cfg(test)]
fn lower_mode_abilities_with_subject(
    modes: &[ModeAst],
    kind: AbilityKind,
    subject: Option<TargetFilter>,
    host_self_reference: Option<TargetFilter>,
) -> Vec<AbilityDefinition> {
    lower_mode_abilities_with_context(
        modes,
        kind,
        ParseContext {
            subject,
            host_self_reference,
            ..Default::default()
        },
    )
}

/// Lower modes with the subject and player antecedents supplied by the caller.
#[cfg(test)]
fn lower_mode_abilities_with_context(
    modes: &[ModeAst],
    kind: AbilityKind,
    mut ctx: ParseContext,
) -> Vec<AbilityDefinition> {
    parse_modal_mode_irs(None, modes, kind, &mut ctx)
        .into_iter()
        .map(|mode| lower_ability_ir(&mode.ability))
        .collect()
}

/// CR 700.2 + CR 608.2d: Try to parse an inline modal trigger body of the form
/// `"choose one — <mode1>; or <mode2>[; or <modeN>]"` that appears as a single
/// sentence (semicolon-separated modes, no bullet lines).
///
/// This handles cards like Grenzo, Havoc Raiser where the entire trigger
/// including modal choices fits on one Oracle text line. Returns `None` if the
/// text does not start with a recognised modal header or contains no `; or `
/// separator.
///
/// The `relative_player_scope` from the trigger condition (e.g.
/// `TriggeringPlayer` for DamageDone triggers) is propagated into every mode
/// body so "that player" anaphora resolve to the correct player.
/// Split the mode list of an INLINE modal body (header and modes on one line)
/// into `ModeAst`s, or `None` when it does not carry two or more modes.
///
/// CR 700.2: "A spell or ability is modal if it has two or more options in a
/// bulleted list preceded by instructions for a player to choose a number of
/// those options." Two inline shapes reach this seam:
///
///   * **bullet-delimited** — `• Mode one. • Mode two.` This is the printed form
///     CR 700.2 describes. It arrives inline (rather than as its own lines,
///     which `collect_mode_asts` handles) whenever a preprocessor has already
///     joined the bullet lines into a single body — as the Saga chapter
///     preprocessor does for a `"{rN} — Choose one —"` chapter (CR 714.2b).
///   * **`"; or "`-delimited** — `mode one; or mode two`.
///
/// Bullets are tried first because a bulleted body is the printed modal form,
/// and `"; or "` can legitimately occur *inside* a single bullet's text.
///
/// Bullet bodies are lowered through `parse_mode_ast`, the same building block
/// the line-based path uses, so an inline `• Defense! — …` mode gets identical
/// label/cost/pawprint treatment to its own-line counterpart rather than a
/// second, divergent label parser.
fn split_inline_mode_asts(modes_text: &str) -> Option<Vec<ModeAst>> {
    // allow-noncombinator: structural delimiter split for modal modes
    let bulleted: Vec<ModeAst> = modes_text
        .split(['\u{2022}', '\u{00b7}'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|body| parse_mode_ast(body, body, None))
        .collect();
    if bulleted.len() >= 2 {
        return Some(bulleted);
    }

    let raw_modes: Vec<&str> = modes_text
        .split("; or ") // allow-noncombinator: structural delimiter split for modal modes
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if raw_modes.len() < 2 {
        return None;
    }

    Some(
        raw_modes
            .iter()
            .map(|body| {
                let body = body.trim_end_matches('.');
                ModeAst {
                    raw: body.to_string(),
                    source_text: body.to_string(),
                    source_line: None,
                    label: None,
                    body: body.to_string(),
                    mode_cost: None,
                    mode_pawprint: None,
                }
            })
            .collect(),
    )
}

/// Split an inline modal body into its header AST and mode ASTs.
///
/// Shared by the IR path (`try_parse_inline_modal_ir`, used by triggers) and the
/// `AbilityDefinition` path (`try_parse_inline_modal_ability`, used by Saga
/// chapters) so both agree on what counts as an inline modal. Both callers parse
/// triggered abilities (trigger bodies and Saga chapters), so the header host is
/// `Triggered`.
fn split_inline_modal_parts(effect_body: &str) -> Option<(ModalHeaderAst, Vec<ModeAst>)> {
    let em_dash_pos = effect_body.find('\u{2014}')?;
    let header_text = effect_body[..em_dash_pos].trim();
    let modes_text = effect_body[em_dash_pos + '\u{2014}'.len_utf8()..].trim();

    let header = parse_modal_header_ast(header_text, Some(StackAbilityKind::Triggered))?;
    let modes = split_inline_mode_asts(modes_text)?;
    Some((header, modes))
}

/// Parse an inline modal body directly into an `AbilityDefinition`.
///
/// CR 700.2b: the controller of a modal *triggered* ability chooses the mode(s)
/// as it is put on the stack. A Saga chapter ability is a triggered ability
/// (CR 714.2b), so a chapter whose body is `"Choose one — • … • …"` must become
/// a real modal ability rather than a sequential chain of every bullet.
///
/// Lowers through the same chokepoints as the trigger modal path
/// (`oracle_trigger`'s `TriggerBody::Modal` arm): the marker chain through
/// `lower_effect_chain_ir` + `finalize_effect_chain`, each mode through
/// `lower_ability_ir`. Callers that already hold a `ParseContext` and want the
/// IR should use [`try_parse_inline_modal_ir`] instead; this wrapper exists for
/// definition-level callers that have no IR pipeline of their own.
///
/// `ctx` is the caller's body context, threaded to the marker and every mode
/// exactly as the trigger modal path threads its live trigger-body context, so
/// a trigger-only clause in a mode lowers with its event referent.
pub(crate) fn try_parse_inline_modal_ability_with_provenance(
    effect_body: &str,
    ctx: &ParseContext,
) -> Option<crate::parser::oracle_ir::history_provenance::Lowered<AbilityDefinition>> {
    let modal = try_parse_inline_modal_ir(effect_body, ctx)?;
    let lowered =
        crate::parser::oracle_effect::lower::lower_effect_chain_ir_with_provenance(&modal.marker);
    let mut ability = lowered.value;
    let mut history = lowered.history;
    crate::parser::oracle_effect::finalize_effect_chain(&mut ability);
    // CR 603.3c + CR 700.2b: "you may choose one —" lets the controller choose
    // no mode, a choice made as the ability is put on the stack. The engine
    // models that decline as `optional` on the ability that resolves, as the
    // block-level modal lowering does; `ModalChoice.min_choices` stays 1.
    if matches!(modal.optionality, ModalOptionality::MayDecline) {
        ability.optional = true;
    }
    let value = ability.with_modal(
        modal.choice,
        modal
            .modes
            .iter()
            .enumerate()
            .map(|(index, mode)| {
                let mut lowered =
                    crate::parser::oracle_effect::lower_ability_ir_with_provenance(&mode.ability);
                for record in &mut lowered.history {
                    record.prepend(
                        crate::parser::oracle_ir::history_provenance::InstructionStep::Mode(index),
                    );
                }
                history.extend(lowered.history);
                lowered.value
            })
            .collect(),
    );
    Some(crate::parser::oracle_ir::history_provenance::Lowered { value, history })
}

pub(crate) fn try_parse_inline_modal_ir(effect_body: &str, ctx: &ParseContext) -> Option<ModalIr> {
    let (header, modes) = split_inline_modal_parts(effect_body)?;

    let mut mode_ctx = ctx.clone();
    // CR 700.2 + CR 608.2c: an INLINE modal ("choose one — …; or …") is ordinary
    // text of the body the caller is already parsing, so the plain clone keeps
    // the caller's zone-change authority. `oracle_trigger` calls this with the
    // live trigger body context.
    Some(ModalIr {
        marker: EffectChainIr::single_clause(
            effect_body,
            AbilityKind::Spell,
            parsed_clause(modal_marker_effect(&header)),
            None,
            ctx.actor.clone(),
            ctx.in_trigger,
        ),
        choice: build_modal_choice(&header, &modes),
        modes: parse_modal_mode_irs(None, &modes, AbilityKind::Spell, &mut mode_ctx),
        optionality: header.optionality,
    })
}

/// Replace a parsed mode ability with `Effect::Unimplemented` when the mode body
/// contains a filter qualifier that the current parser silently drops, which
/// would otherwise produce a rules-incorrect (overly-permissive) effect at
/// resolution time.
///
/// CR 700.2 (modal): A mode's effect must faithfully represent the printed
/// text. If the parser consumes a filter core but discards a restrictive
/// qualifier (e.g. "with total mana value 4 or less", "that's a creature or
/// Vehicle"), the resulting effect would execute against a broader class of
/// objects than the card allows. Marking such modes as Unimplemented is the
/// rules-safe fallback — the trigger/modal structure is preserved for the
/// coverage report, but the unsupported mode body does not execute.
///
/// The guard is intentionally conservative: it fires only on phrases that the
/// `parse_target` / `parse_dig_from_among` pipelines do not currently lower
/// into a typed constraint. When the relevant selection primitives
/// (e.g. `TotalManaValueAtMost`) or filter extensions (core-type + subtype
/// disjunction in `that's a X or Y`) are introduced, this guard will be
/// tightened to only fire on the residual unsupported forms.
#[cfg(test)]
#[allow(dead_code)]
fn guard_unsupported_mode_qualifiers(
    body: &str,
    parsed: AbilityDefinition,
    kind: AbilityKind,
) -> AbilityDefinition {
    let lower = body.to_lowercase();

    // Budgeted-selection qualifier on Dig-class modes — currently unsupported.
    // Example (Ao, the Dawn Sky): "Put any number of nonland permanent cards
    // with total mana value 4 or less from among them onto the battlefield."
    // Presence check only (word-boundary scan); not a parsing-dispatch `contains`.
    let dig_with_total_mv = matches!(&*parsed.effect, Effect::Dig { .. })
        && nom_primitives::scan_contains(&lower, "with total mana value");

    // "that's a X or Y" relative-clause narrowing on PutCounterAll/PutCounter
    // targets — parser drops the clause, producing an overly-permissive filter.
    // Example (Ao mode 2): "Put two +1/+1 counters on each permanent you control
    // that's a creature or Vehicle."
    let put_counter_with_thats_a = matches!(
        &*parsed.effect,
        Effect::PutCounterAll { .. } | Effect::PutCounter { .. }
    ) && nom_primitives::scan_contains(&lower, "that's a ");

    if dig_with_total_mv || put_counter_with_thats_a {
        return AbilityDefinition::new(
            kind,
            Effect::unimplemented("modal_mode_unsupported_qualifier", body),
        )
        .description(body.to_string());
    }

    parsed
}

/// IR-native qualifier guard for the modal migration. It inspects every parsed
/// clause against its enclosing mode source; it never lowers an `AbilityIr`
/// merely to decide whether a restrictive qualifier was swallowed.
fn guard_unsupported_mode_qualifiers_ir(
    ability: &mut AbilityIr,
    kind: AbilityKind,
    ctx: &ParseContext,
) {
    let lower = ability.source_text.to_lowercase();
    let has_unsupported_qualifier = ability.body.clauses.iter().any(|clause| {
        let dig_with_total_mv = matches!(&clause.parsed.effect, Effect::Dig { .. })
            && nom_primitives::scan_contains(&lower, "with total mana value");
        let put_counter_with_thats_a = matches!(
            &clause.parsed.effect,
            Effect::PutCounterAll { .. } | Effect::PutCounter { .. }
        ) && nom_primitives::scan_contains(&lower, "that's a ");
        dig_with_total_mv || put_counter_with_thats_a
    });

    if !has_unsupported_qualifier {
        return;
    }

    let source = ability.source_text.clone();
    ability.body = EffectChainIr::single_clause(
        &source,
        kind,
        parsed_clause(Effect::unimplemented(
            "modal_mode_unsupported_qualifier",
            &source,
        )),
        None,
        ctx.actor.clone(),
        ctx.in_trigger,
    );
}

/// Parse the "choose N" count from the modal header line.
///
/// Returns (min_choices, max_choices). Examples:
/// - "choose one —" → (1, 1)
/// - "choose two —" → (2, 2)
/// - "choose one or both —" → (1, 2)
/// - "choose one or more —" → (1, usize::MAX) (capped to mode_count at construction)
/// - "choose any number of —" → (1, usize::MAX)
// `ModalCountSpec` is module-private; this helper is only ever called from
// within `oracle_modal.rs` (header parsing + its own tests), so it is module-
// private to keep the return type's visibility consistent (CR-neutral — no
// rules impact).
fn parse_modal_choose_count(lower: &str) -> ModalCountSpec {
    let lower = lower.trim();
    let lower = lower.strip_prefix("you may ").unwrap_or(lower).trim_start();

    // Scan for override phrases at word boundaries using nom combinators.
    if let Some(spec) = scan_modal_count_override(lower) {
        return spec;
    }
    // Extract the number word after "choose " using the shared nom combinator.
    if let Some(rest) = lower.strip_prefix("choose ") {
        if let Ok((_, n)) = nom_primitives::parse_number(rest) {
            return ModalCountSpec::Fixed {
                min: n as usize,
                max: n as usize,
            };
        }
    }
    // Default fallback
    ModalCountSpec::Fixed { min: 1, max: 1 }
}

/// Strip an "ability word — " prefix from a line.
/// Ability words are italicized flavor prefixes before an em dash, e.g.:
/// "Landfall — Whenever a land enters..." → "Whenever a land enters..."
/// "Spell mastery — If there are two or more..." → "If there are two or more..."
pub(super) fn strip_ability_word(line: &str) -> Option<String> {
    split_short_label_prefix(line, 4).map(|(_, rest)| rest.to_string())
}

/// Strip an ability word prefix and also return the ability word name (lowercased).
/// Used for mapping known ability words to typed conditions (B7).
pub(super) fn strip_ability_word_with_name(line: &str) -> Option<(String, String)> {
    split_short_label_prefix(line, 4).map(|(name, rest)| (name.to_lowercase(), rest.to_string()))
}

/// CR 207.2d: flavor words (Universes Beyond) are italic ability-word prefixes
/// with no rules meaning; unlike the in-game ability words enumerated by CR
/// 207.2c (which are <=2 words), flavor-word names routinely run 5-6 words
/// ("Woman Who Walked the Earth", "Deal with the Black Guardian"). At the 4-word
/// cap these never strip, so the body behind them never reaches the relevant
/// sub-parser.
///
/// This heuristic cap governs the Priority-6b trigger-dispatch path (oracle.rs),
/// where the post-strip remainder is re-validated structurally rather than by a
/// length-independent guard: its activated branch is gated on
/// `ability_word_to_condition` (known ability words, <=2 words) and its trigger
/// branch re-validates via `has_trigger_prefix`. The 6-word ceiling bounds how
/// far an em-dash sentence may be treated as a label on that path.
///
/// The activated-ability cost-label path and the additional-cost line use the wider
/// `FLAVOR_WORD_COST_LABEL_MAX_WORDS` instead — see that constant for why a word
/// count is the wrong guard there.
///
/// All other consumers keep the 4-word `strip_ability_word*` cap.
pub(super) const FLAVOR_WORD_MAX_WORDS: usize = 6;

/// CR 207.2d: the activated-ability cost-label path
/// (`oracle::strip_activated_cost_label`) re-validates the stripped remainder
/// through `cost_prefix_is_activated`, a length-independent guard requiring mana
/// symbols or a cost-starter verb. Because that guard — not the word count — is
/// what distinguishes a genuine flavor-word cost label from an ordinary em-dash
/// line, the word count is the wrong filter here: capping it merely drops valid
/// labels whose names happen to be long. Universes Beyond flavor names run
/// arbitrarily long ("I've Come Up with a New Recipe!", 7 words — Ignis
/// Scientia; "The Most Important Punch in History", 6 words — Duggan), so this
/// path is uncapped and leans entirely on `cost_prefix_is_activated`.
///
/// The additional-cost line (`oracle_casting::additional_cost_line_text`) uses
/// the same uncapped split for the same reason: its remainder is re-validated
/// by the "as an additional cost to cast this spell" opener, and the label by
/// `label_names_rules_term`.
pub(super) const FLAVOR_WORD_COST_LABEL_MAX_WORDS: usize = usize::MAX;

pub(super) fn strip_flavor_word_with_name(line: &str) -> Option<(String, String)> {
    split_short_label_prefix(line, FLAVOR_WORD_MAX_WORDS)
        .map(|(name, rest)| (name.to_lowercase(), rest.to_string()))
}

/// Known ability-word names. Per CR 207.2c, ability words are italicized flavor
/// markers that tie together cards with similar functionality but have no rules
/// meaning — their body text must parse through ordinary trigger/effect/static
/// machinery. The list below unions CR 207.2c (the rulebook enumeration) with
/// the five new SOS ability words whose bodies carry real rules text inside
/// the parenthesized reminder. Paradigm is NOT an ability word — it's a real
/// keyword and lives in `oracle_keyword.rs`.
///
/// Used exclusively by parser dispatch (Pattern A: `<word> (body)` reminder
/// extraction). The list must stay lowercase and pre-trimmed so nom `tag()`
/// can match it on a lowercased input slice.
pub(super) const ABILITY_WORD_NAMES: &[&str] = &[
    // CR 207.2c
    "adamant",
    "addendum",
    "alliance",
    "battalion",
    "bloodrush",
    "celebration",
    "channel",
    "chroma",
    "cohort",
    "constellation",
    "converge",
    "council's dilemma",
    "coven",
    "delirium",
    "descend 4",
    "descend 8",
    "disappear",
    "domain",
    "eerie",
    "eminence",
    "enrage",
    "fateful hour",
    "fathomless descent",
    "ferocious",
    "flurry",
    "formidable",
    "grandeur",
    // CR 207.2c: Adventures in the Forgotten Realms (AFR) flavor ability word —
    // not in the rulebook enumeration, but italicized and rules-meaningless in
    // exactly the same way (Pixie Guide: "Grant an Advantage — If you would roll
    // one or more dice, instead roll that many dice plus one and ignore the
    // lowest roll."). Peeling it lets the body reach the ordinary parser.
    "grant an advantage",
    "hellbent",
    "heroic",
    "imprint",
    "inspired",
    "join forces",
    "kinship",
    "landfall",
    "lieutenant",
    "magecraft",
    "metalcraft",
    "morbid",
    "pack tactics",
    "paradox",
    "parley",
    // CR 207.2c: Warhammer 40,000 Commander (40K) flavor ability words — no rules meaning.
    "proclamator hailer",
    "protector",
    "radiance",
    "raid",
    "rally",
    "renew",
    "revolt",
    "secret council",
    "spell mastery",
    "strive",
    "survival",
    "sweep",
    "tempting offer",
    "threshold",
    "undergrowth",
    "valiant",
    "vivid",
    "void",
    "will of the council",
    // SOS additions (flavor markers only — all rules live inside the reminder)
    "increment",
    "infusion",
    "opus",
    "repartee",
];

/// CR 207.2c: Is `name` (already lowercased) a recognized ability word? Used by
/// callers that have already split an em-dash label and need to confirm it is a
/// flavor ability word (no rules meaning) before re-dispatching the body through
/// the ordinary trigger/static machinery — e.g. token-granted abilities whose
/// quoted text begins "Landfall — Whenever a land you control enters, ...".
pub(super) fn is_known_ability_word(name: &str) -> bool {
    ABILITY_WORD_NAMES.contains(&name)
}

/// Match a known ability-word name at the start of a lowercased input, enforcing
/// a trailing word boundary. Returns the remainder after the name.
///
/// CR 207.2c: Ability words have no rules meaning; this combinator is purely
/// for parser dispatch — it lets the reminder-body extractor distinguish
/// `Increment (Whenever ...)` from random lines that happen to start with an
/// open paren.
pub(super) fn parse_known_ability_word_name(
    input: &str,
) -> nom::IResult<&str, &'static str, OracleError<'_>> {
    for name in ABILITY_WORD_NAMES {
        if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>(*name).parse(input) {
            // Word-boundary guard: next char must be non-alphanumeric or end.
            if rest.is_empty() || !rest.chars().next().unwrap().is_alphanumeric() {
                return Ok((rest, *name));
            }
        }
    }
    Err(nom::Err::Error(nom::error::Error::new(
        "",
        nom::error::ErrorKind::Fail,
    )))
}

/// CR 701: the keyword actions the Comprehensive Rules list (CR 701.2–701.71, rules effective
/// September 25, 2026), lowercase; CR 701.26 gives "tap" and "untap". Regenerate from
/// `docs/MagicCompRules.txt` (fetch it with `scripts/fetch-comp-rules.sh`): every `701.N.` heading
/// with N ≥ 2, lowercased. A keyword the CR adds after these rules is read past until it is added
/// here.
const KEYWORD_ACTION_NAMES: &[&str] = &[
    "activate",
    "attach",
    "behold",
    "cast",
    "counter",
    "create",
    "destroy",
    "discard",
    "double",
    "triple",
    "exchange",
    "exile",
    "fight",
    "goad",
    "investigate",
    "mill",
    "play",
    "regenerate",
    "reveal",
    "sacrifice",
    "scry",
    "search",
    "shuffle",
    "surveil",
    "tap",
    "untap",
    "transform",
    "convert",
    "fateseal",
    "clash",
    "planeswalk",
    "set in motion",
    "abandon",
    "proliferate",
    "detain",
    "populate",
    "monstrosity",
    "vote",
    "bolster",
    "manifest",
    "support",
    "meld",
    "exert",
    "explore",
    "assemble",
    "adapt",
    "amass",
    "learn",
    "venture into the dungeon",
    "connive",
    "open an attraction",
    "roll to visit your attractions",
    "incubate",
    "the ring tempts you",
    "face a villainous choice",
    "time travel",
    "discover",
    "cloak",
    "collect evidence",
    "suspect",
    "forage",
    "manifest dread",
    "endure",
    "harness",
    "airbend",
    "earthbend",
    "waterbend",
    "blight",
    "heal",
    "recruit",
    "empower jace",
];

/// CR 702: the keyword abilities the Comprehensive Rules list (CR 702.2–702.195, rules effective
/// September 25, 2026), lowercase; CR 702.145 gives "daybound" and "nightbound", and CR 702.186a
/// writes infinity as "∞". Regenerate from `docs/MagicCompRules.txt` (fetch it with
/// `scripts/fetch-comp-rules.sh`): every `702.N.` heading with N ≥ 2, lowercased. A keyword the CR
/// adds after these rules is read past until it is added here.
const KEYWORD_ABILITY_NAMES: &[&str] = &[
    "deathtouch",
    "defender",
    "double strike",
    "enchant",
    "equip",
    "first strike",
    "flash",
    "flying",
    "haste",
    "hexproof",
    "indestructible",
    "intimidate",
    "landwalk",
    "lifelink",
    "protection",
    "reach",
    "shroud",
    "trample",
    "vigilance",
    "ward",
    "banding",
    "rampage",
    "cumulative upkeep",
    "flanking",
    "phasing",
    "buyback",
    "shadow",
    "cycling",
    "echo",
    "horsemanship",
    "fading",
    "kicker",
    "flashback",
    "madness",
    "fear",
    "morph",
    "amplify",
    "provoke",
    "storm",
    "affinity",
    "entwine",
    "modular",
    "sunburst",
    "bushido",
    "soulshift",
    "splice",
    "offering",
    "ninjutsu",
    "epic",
    "convoke",
    "dredge",
    "transmute",
    "bloodthirst",
    "haunt",
    "replicate",
    "forecast",
    "graft",
    "recover",
    "ripple",
    "split second",
    "suspend",
    "vanishing",
    "absorb",
    "aura swap",
    "delve",
    "fortify",
    "frenzy",
    "gravestorm",
    "poisonous",
    "transfigure",
    "champion",
    "changeling",
    "evoke",
    "hideaway",
    "prowl",
    "reinforce",
    "conspire",
    "persist",
    "wither",
    "retrace",
    "devour",
    "exalted",
    "unearth",
    "cascade",
    "annihilator",
    "level up",
    "rebound",
    "umbra armor",
    "infect",
    "battle cry",
    "living weapon",
    "undying",
    "miracle",
    "soulbond",
    "overload",
    "scavenge",
    "unleash",
    "cipher",
    "evolve",
    "extort",
    "fuse",
    "bestow",
    "tribute",
    "dethrone",
    "hidden agenda",
    "outlast",
    "prowess",
    "dash",
    "exploit",
    "menace",
    "renown",
    "awaken",
    "devoid",
    "ingest",
    "myriad",
    "surge",
    "skulk",
    "emerge",
    "escalate",
    "melee",
    "crew",
    "fabricate",
    "partner",
    "undaunted",
    "improvise",
    "aftermath",
    "embalm",
    "eternalize",
    "afflict",
    "ascend",
    "assist",
    "jump-start",
    "mentor",
    "afterlife",
    "riot",
    "spectacle",
    "escape",
    "companion",
    "mutate",
    "encore",
    "boast",
    "foretell",
    "demonstrate",
    "daybound",
    "nightbound",
    "disturb",
    "decayed",
    "cleave",
    "training",
    "compleated",
    "reconfigure",
    "blitz",
    "casualty",
    "enlist",
    "read ahead",
    "ravenous",
    "squad",
    "space sculptor",
    "visit",
    "prototype",
    "living metal",
    "more than meets the eye",
    "for mirrodin!",
    "toxic",
    "backup",
    "bargain",
    "craft",
    "disguise",
    "solved",
    "plot",
    "saddle",
    "spree",
    "freerunning",
    "gift",
    "offspring",
    "impending",
    "exhaust",
    "max speed",
    "start your engines!",
    "harmonize",
    "mobilize",
    "job select",
    "tiered",
    "station",
    "warp",
    "∞",
    "mayhem",
    "web-slinging",
    "firebending",
    "sneak",
    "increment",
    "paradigm",
    "power-up",
    "teamwork",
    "storied",
];

const RULES_LABEL_TERMS: &[&str] = &[
    // CR 702.37b, CR 702.33c, CR 702.106f, CR 702.124k, CR 702.22b, CR 702.89b and CR 701.49d:
    // variant names that contain no heading word.
    "megamorph",
    "multikicker",
    "double agenda",
    "choose a background",
    "bands with other",
    "totem armor",
    "venture into",
    // CR 702.124i: the "partner—[text]" ability names.
    "character select",
    "father & son",
    "friends forever",
    "survivors",
    // CR 702.159b: "Prize" opens the second paragraph of an Attraction's visit ability.
    "prize",
    // CR 719.3a: "To solve — [Condition]" is a Case's solve trigger.
    "to solve",
    // CR 711.2 + CR 716.2a: the level symbol and a Class's "Level N —".
    "level",
    // CR 700.2 + CR 614.12c: a bullet opens a mode or an anchor-word ability.
    "•",
    // Keywords the engine models that the CR does not list (`Keyword::Augment`,
    // `Keyword::DoubleTeam`, `Keyword::Specialize`, `Keyword::StartingIntensity`).
    "augment",
    "double team",
    "specialize",
    "starting intensity",
];

/// A listed term at the start of `input`, ending at a word boundary.
fn parse_listed_rules_term(input: &str) -> OracleResult<'_, ()> {
    KEYWORD_ACTION_NAMES
        .iter()
        .chain(KEYWORD_ABILITY_NAMES)
        .chain(RULES_LABEL_TERMS)
        .find_map(|term| {
            value(
                (),
                terminated(
                    tag::<_, _, OracleError<'_>>(*term),
                    not(satisfy(char::is_alphanumeric)),
                ),
            )
            .parse(input)
            .ok()
        })
        .ok_or_else(|| oracle_err(input))
}

/// CR 702.29e + CR 702.14a: a "[type]cycling" or "[type]walk" word.
fn parse_type_compound_keyword(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        pair(
            satisfy(|c: char| c.is_ascii_lowercase()),
            many_till(
                satisfy(|c: char| c.is_ascii_lowercase()),
                terminated(
                    alt((tag("cycling"), tag("walk"))),
                    not(satisfy(char::is_alphanumeric)),
                ),
            ),
        ),
    )
    .parse(input)
}

fn parse_rules_label_term(input: &str) -> OracleResult<'_, ()> {
    alt((parse_listed_rules_term, parse_type_compound_keyword)).parse(input)
}

/// CR 207.2c + CR 207.2d: whether an em-dash label contains a keyword term. The terms are a keyword
/// action (CR 701) or keyword ability (CR 702) name, a variant name, label word or engine-modeled
/// keyword in `RULES_LABEL_TERMS`, and a "[type]cycling" or "[type]walk" word.
///
/// A term matches at the label's start or after a space. It must end at the label's end or before a
/// non-alphanumeric character.
///
/// A label that contains a keyword term may be a keyword with a parameter or a variant ("Commander
/// ninjutsu", "Protection from red"), so it is never read past as an ability word or flavor word.
/// No CR 207.2c ability word contains a keyword term.
///
/// The check is fail-closed: a flavor word that contains a keyword term ("Echo of the Lost"
/// contains "echo") also answers `true`, and its line keeps its other route. `label` is lowercase.
pub(super) fn label_names_rules_term(label: &str) -> bool {
    scan_at_word_boundaries(label, parse_rules_label_term).is_some()
}

/// Pattern A (CR 207.2c): Detect a line of the form `<ability-word> (<body>)`
/// where the body text lives ONLY inside the reminder parentheses and nothing
/// follows the closing paren. This is the SOS Increment/Opus/Repartee form
/// where the printed reminder IS the rules body. Returns the extracted body
/// (contents between the parens, trimmed) so the caller can dispatch it
/// through the normal per-line parser pipeline as if the ability word
/// weren't present.
///
/// Returns `None` for:
/// - lines without a recognized ability-word prefix,
/// - lines where text follows the closing `)`,
/// - bodies containing nested parens (current Oracle text does not nest),
/// - empty bodies.
pub(super) fn extract_ability_word_reminder_body(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let lower = trimmed.to_lowercase();
    let (after_name, _name) = parse_known_ability_word_name(&lower).ok()?;
    // Require exactly " (" between the name and the body — no em-dash, no colon.
    let after_space = after_name.strip_prefix(' ')?;
    let body_start_lower = after_space.strip_prefix('(')?;
    // Body must end with ')' and nothing (besides optional whitespace) after it.
    let (body_lower, tail_lower) = body_start_lower.rsplit_once(')')?;
    if !tail_lower.trim().is_empty() {
        return None;
    }
    if body_lower.trim().is_empty() {
        return None;
    }
    // structural: not dispatch — nested-paren guard. Oracle text does not nest
    // reminder text, so this rejects only malformed input.
    if body_lower.contains('(') {
        return None;
    }
    // Compute the matching byte range in the original-case string so we return
    // the body with original capitalization preserved.
    let body_start_byte = trimmed.len() - body_start_lower.len();
    let body_end_byte = body_start_byte + body_lower.len();
    Some(trimmed[body_start_byte..body_end_byte].trim().to_string())
}

/// CR 700.2: The recognized shape of a modal header's count phrase. `Fixed`
/// holds a statically-resolved `(min, max)` pair; `Dynamic { qty }` marks a
/// "choose up to X / up to that many" header whose maximum resolves at runtime
/// from `qty` and is clamped to `mode_count` (CR 700.2d). `qty` is a full
/// `QuantityExpr` matching the sink type `ModalChoice.dynamic_max_choices:
/// Option<QuantityExpr>`: the cast-{X} subclass (CR 107.3m, The Ruinous Wrecking
/// Crew) and the repeated-optional-payment subclass (CR 603.12a, Hawkeye, Master
/// Marksman) wrap their `QuantityRef` in `QuantityExpr::Ref`, while the
/// "where X is <expr>" subclass (CR 700.2 + CR 601.2b, Bumi/Riku) carries
/// `parse_cda_quantity`'s `QuantityExpr` directly. LOW-1: `Copy` is dropped
/// because `QuantityExpr` is not `Copy`.
///
/// Known coverage gap (empty in the current corpus): the
/// `TimesCostPaidThisResolution` cap is emitted cost-agnostically here, but the
/// runtime driver (`is_synchronous_mana_pay_cost`, effects/mod.rs) only handles a
/// pure static-mana repeated cost. A future "choose up to that many." +
/// `WhenYouDo` card whose repeated cost is non-mana / X-mana would parse a cap
/// (so the `Modal_DynamicMaxDropped` swallow-detector stays silent ⇒ "supported")
/// yet fall to the generic `repeat_for` path with the wrong cap — a false-green.
/// Before such a card lands: cross-check the carrying ability's cost is
/// synchronous mana in the coverage detector, or add driver pause-resume plumbing.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ModalCountSpec {
    Fixed { min: usize, max: usize },
    Dynamic { qty: QuantityExpr },
}

/// Scan for modal count override phrases at word boundaries using nom combinators.
/// Returns the recognized `ModalCountSpec` for matching phrases.
fn scan_modal_count_override(text: &str) -> Option<ModalCountSpec> {
    super::oracle_nom::primitives::scan_at_word_boundaries(text, |input| {
        alt((
            value(
                ModalCountSpec::Fixed {
                    min: 1,
                    max: usize::MAX,
                },
                tag::<_, _, OracleError<'_>>("choose any number instead"),
            ),
            value(
                ModalCountSpec::Fixed { min: 1, max: 2 },
                tag("choose both instead"),
            ),
            value(
                ModalCountSpec::Fixed { min: 1, max: 2 },
                tag("choose two instead"),
            ),
            value(
                ModalCountSpec::Fixed { min: 1, max: 3 },
                tag("choose three instead"),
            ),
            value(ModalCountSpec::Fixed { min: 1, max: 2 }, tag("one or both")),
            value(
                ModalCountSpec::Fixed {
                    min: 1,
                    max: usize::MAX,
                },
                alt((tag("one or more"), tag("any number"))),
            ),
            // CR 700.2 + CR 700.2d + CR 601.2b: "choose up to X, where X is <expr>"
            // REDEFINES the modal maximum to a dynamic quantity other than the cast
            // {X} (Bumi: Lesson cards in your graveyard; Riku: modes chosen for the
            // triggering spell), and such cards carry no cast {X}. Parse <expr> via
            // the shared `parse_cda_quantity` where-X-is quantity parser, bounded by
            // the header/bullets terminator (em-dash U+2014, en-dash, hyphen) or
            // end-of-input; min_choices = 0. Placed BEFORE the `CostXPaid` arm so
            // the where form is claimed by the quantity parser instead of resolving
            // `CostXPaid` == 0 (which would silently make the modal choose nothing).
            // `map_opt` fails (letting `alt` fall through) when <expr> is not a
            // recognized CDA quantity, so an unrecognized where-clause falls to the
            // fixed default rather than a wrong dynamic cap.
            map_opt(
                preceded(
                    (
                        tag::<_, _, OracleError<'_>>("choose up to x"),
                        opt(tag(",")),
                        multispace0,
                        tag("where"),
                        multispace1,
                        tag("x"),
                        multispace1,
                        tag("is"),
                        multispace1,
                    ),
                    alt((
                        terminated(take_until("\u{2014}"), peek(tag("\u{2014}"))),
                        terminated(take_until("\u{2013}"), peek(tag("\u{2013}"))),
                        terminated(take_until(" -"), peek(tag(" -"))),
                        rest,
                    )),
                ),
                |expr_slice: &str| {
                    parse_cda_quantity(expr_slice.trim()).map(|qty| ModalCountSpec::Dynamic { qty })
                },
            ),
            // CR 700.2 + CR 107.3m: "choose up to X —" — the maximum is the cast
            // {X}, resolved live at runtime; `parse_number` fails on bare "x" so
            // this arm cannot shadow the numeric "choose up to N" arm below.
            //
            // A trailing ", where X is <expr>" clause is handled by the
            // where-X-is arm above (it REDEFINES X and the card carries no cast
            // {X}). The negative lookahead here stays as belt-and-suspenders so a
            // bare-{X}-with-trailing-"where" that the arm above failed to parse
            // still falls through to the fixed default rather than resolving
            // `CostXPaid` (which is 0 for a card with no {X}, silently making the
            // modal choose nothing).
            value(
                ModalCountSpec::Dynamic {
                    qty: QuantityExpr::Ref {
                        qty: QuantityRef::CostXPaid,
                    },
                },
                terminated(
                    tag::<_, _, OracleError<'_>>("choose up to x"),
                    not(preceded((opt(tag(",")), multispace0), tag("where"))),
                ),
            ),
            // CR 603.12a + CR 700.2d: "choose up to that many." (Hawkeye, Master
            // Marksman) caps the modal at the resolution-local count of repeated
            // optional payments. Accept the em-dash modal form used by Tranquil
            // Frillback while rejecting a following noun phrase (the
            // non-modal selection clauses "choose up to that many target
            // creatures you control" / "...creatures tapped this way"). Only a
            // clean termination (period / end / bullet) yields the dynamic cap,
            // so an unhandled card is never silently false-greened.
            value(
                ModalCountSpec::Dynamic {
                    qty: QuantityExpr::Ref {
                        qty: QuantityRef::TimesCostPaidThisResolution,
                    },
                },
                terminated(
                    tag::<_, _, OracleError<'_>>("choose up to that many"),
                    not(preceded(multispace0, alpha1)),
                ),
            ),
            // CR 700.2a / CR 700.2d: "choose up to N —" is a modal header where
            // min_choices = 0 (decline all modes) and max_choices = N.
            preceded(tag("choose up to "), nom_primitives::parse_number).map(|n: u32| {
                ModalCountSpec::Fixed {
                    min: 0,
                    max: n as usize,
                }
            }),
        ))
        .parse(input)
    })
}

#[cfg(test)]
mod tests {
    use crate::parser::oracle_util::normalize_card_name_refs;

    use super::*;

    #[test]
    fn inline_modal_ir_keeps_marker_and_modes_typed() {
        let modal = try_parse_inline_modal_ir(
            "Choose one — Draw a card; or Create a Treasure token.",
            &ParseContext::default(),
        )
        .expect("inline modal should parse into typed trigger IR");

        assert_eq!(modal.marker.clauses.len(), 1);
        assert!(matches!(
            modal.marker.clauses[0].parsed.effect,
            Effect::GenericEffect { .. }
        ));
        assert_eq!(modal.choice.mode_count, 2);
        assert_eq!(modal.modes.len(), 2);
        assert!(modal.modes.iter().all(|mode| {
            !matches!(
                mode.ability.body.clauses[0].parsed.effect,
                Effect::Unimplemented { .. }
            )
        }));
    }

    /// CR 700.2: "An ability is modal if it has two or more options in a
    /// bulleted list preceded by instructions for a player to choose." The
    /// bulleted list *is* the printed modal form, so an inline body whose modes
    /// arrive as bullets must split on the bullets — not only on `"; or "`.
    #[test]
    fn inline_modal_splits_bullet_delimited_modes() {
        let modes = split_inline_mode_asts(
            "• Target creature gets +2/+2 until end of turn. • You gain 2 life.",
        )
        .expect("two bullets are two modes");

        assert_eq!(modes.len(), 2);
        assert_eq!(
            modes[0].body,
            "Target creature gets +2/+2 until end of turn."
        );
        assert_eq!(modes[1].body, "You gain 2 life.");
    }

    /// Bulleted modes route through `parse_mode_ast`, the same building block
    /// the own-line path uses, so a named bullet (`• Defense! — …`) yields the
    /// same label/body split inline as it does on its own line.
    #[test]
    fn inline_modal_bullet_modes_split_label_from_body() {
        let modes = split_inline_mode_asts(
            "• Combine Powers! — Draw a card. • Defense! — You gain 3 life.",
        )
        .expect("two named bullets are two modes");

        assert_eq!(modes.len(), 2);
        assert_eq!(modes[0].label.as_deref(), Some("Combine Powers!"));
        assert_eq!(modes[0].body, "Draw a card.");
        assert_eq!(modes[1].label.as_deref(), Some("Defense!"));
        assert_eq!(modes[1].body, "You gain 3 life.");
    }

    /// Anti-widening control. Bullet splitting must not lower the bar for what
    /// counts as a modal: CR 700.2 requires *two or more* options, so a single
    /// bullet stays a plain effect chain, and a body with no bullets and no
    /// `"; or "` is still not modal.
    #[test]
    fn inline_modal_declines_bodies_with_fewer_than_two_modes() {
        assert!(split_inline_mode_asts("• Draw a card.").is_none());
        assert!(split_inline_mode_asts("Draw a card. You gain 2 life.").is_none());
        assert!(
            try_parse_inline_modal_ir("Choose one — • Draw a card.", &ParseContext::default())
                .is_none()
        );
        // No "choose" header, so the em-dash is a flavor title, not a modal head.
        assert!(try_parse_inline_modal_ir(
            "Fight! — • Draw a card. • You gain 2 life.",
            &ParseContext::default()
        )
        .is_none());
    }

    /// CR 603.3c + CR 700.2b: an inline trigger modal ("you may choose one — A;
    /// or B") lets the controller choose no mode. The trigger parser reads "you
    /// may" as trigger optionality before the modal body is parsed, so this pins
    /// that the inline modal path keeps it. The plain "choose one" trigger is the
    /// control.
    #[test]
    fn inline_modal_trigger_you_may_choose_one_is_optional() {
        for (text, optional) in [
            (
                "When this creature enters, you may choose one \u{2014} Draw a card; or You gain 2 life.",
                true,
            ),
            (
                "When this creature enters, choose one \u{2014} Draw a card; or You gain 2 life.",
                false,
            ),
        ] {
            let parsed = crate::parser::oracle::parse_oracle_text(
                text,
                "Test Creature",
                &[],
                &["Creature".into()],
                &[],
            );
            let trigger = parsed
                .triggers
                .first()
                .unwrap_or_else(|| panic!("{text}: must parse to a trigger"));
            let execute = trigger.execute.as_deref().expect("trigger has an ability");
            assert!(execute.modal.is_some(), "{text}: must be modal");
            assert_eq!(trigger.optional, optional, "{text}: trigger.optional");
            assert_eq!(execute.optional, optional, "{text}: execute.optional");
        }
    }

    #[test]
    fn extract_ability_word_reminder_body_increment() {
        // CR 207.2c: SOS Increment — reminder body IS the rules text.
        let raw = "Increment (Whenever you cast a spell, if the amount of mana you spent is greater than this creature's power or toughness, put a +1/+1 counter on this creature.)";
        let body = extract_ability_word_reminder_body(raw).expect("should extract Increment body");
        assert!(body.starts_with("Whenever you cast a spell"));
        assert!(body.ends_with("put a +1/+1 counter on this creature."));
    }

    #[test]
    fn extract_ability_word_reminder_body_rejects_em_dash_form() {
        // The Infusion em-dash form is handled by `strip_ability_word_with_name`,
        // not by this extractor.
        let raw = "Infusion — If you gained life this turn, destroy all creatures instead.";
        assert_eq!(extract_ability_word_reminder_body(raw), None);
    }

    #[test]
    fn extract_ability_word_reminder_body_rejects_trailing_text() {
        // Body must be ONLY inside the parens; text after the closing paren
        // indicates a different pattern (e.g. a keyword with inline reminder).
        let raw = "Increment (reminder) extra text";
        assert_eq!(extract_ability_word_reminder_body(raw), None);
    }

    #[test]
    fn strip_flavor_word_strips_five_and_six_word_prefixes() {
        // CR 207.2c: Universes-Beyond flavor words run 5-6 words and never strip
        // at the 4-word ability-word cap. The wider cap (used only by the
        // Priority-6b trigger dispatch) recovers the trigger body behind them.
        let (name, body) =
            strip_flavor_word_with_name("Woman Who Walked the Earth — When ~ enters, investigate.")
                .expect("5-word flavor prefix must strip at the wider cap");
        assert_eq!(name, "woman who walked the earth");
        assert_eq!(body, "When ~ enters, investigate.");

        let (name, body) = strip_flavor_word_with_name(
            "Deal with the Black Guardian — When ~ enters, you may have an opponent gain control of it.",
        )
        .expect("5-word flavor prefix must strip");
        assert_eq!(name, "deal with the black guardian");
        assert_eq!(
            body,
            "When ~ enters, you may have an opponent gain control of it."
        );

        // A genuine 6-word prefix also strips.
        let (_, body) =
            strip_flavor_word_with_name("One Two Three Four Five Six — When ~ dies, draw a card.")
                .expect("6-word prefix must strip");
        assert_eq!(body, "When ~ dies, draw a card.");
    }

    #[test]
    fn strip_ability_word_keeps_four_word_cap_for_flavor_lengths() {
        // The narrow ability-word helpers stay at the 4-word cap: a 5-word
        // prefix must NOT strip through them (only the dedicated flavor helper
        // and only on the trigger-dispatch path widens).
        assert_eq!(
            strip_ability_word_with_name(
                "Woman Who Walked the Earth — When ~ enters, investigate."
            ),
            None,
        );
        assert_eq!(
            strip_ability_word("Woman Who Walked the Earth — When ~ enters, investigate."),
            None,
        );
        // A 6-word prefix is beyond even the flavor cap and must not strip.
        assert_eq!(
            strip_flavor_word_with_name("One Two Three Four Five Six Seven — When ~ dies, draw."),
            None,
        );
    }

    fn bare_target_mode(body: &str) -> ModeAst {
        ModeAst {
            raw: format!("{body}."),
            source_text: format!("{body}."),
            source_line: None,
            label: None,
            body: body.to_string(),
            mode_cost: None,
            mode_pawprint: None,
        }
    }

    #[test]
    fn parse_shared_those_template_splits_around_anaphor() {
        let (prefix, suffix) = parse_shared_those_template(
            "Choose up to two. Return those cards from your graveyard to your hand.",
        )
        .expect("template must parse");
        assert_eq!(prefix, "Return ");
        assert_eq!(suffix, " from your graveyard to your hand.");
    }

    #[test]
    fn parse_shared_those_template_requires_effect_sentence() {
        // A bare choose-count header carries no shared effect.
        assert_eq!(parse_shared_those_template("Choose up to two."), None);
        // A second sentence without a `those <noun>` anaphor is not a template.
        assert_eq!(
            parse_shared_those_template("Choose one. You may choose the same mode more than once."),
            None
        );
    }

    #[test]
    fn distribute_shared_mode_effect_covers_card_type_axis() {
        // CR 700.2 + CR 601.2c: the card-type is the only per-mode axis; each
        // bare target gets the shared "Return … from your graveyard to your
        // hand" effect.
        let modes = vec![
            bare_target_mode("Target artifact card"),
            bare_target_mode("Target creature card"),
            bare_target_mode("Target enchantment card"),
            bare_target_mode("Target land card"),
        ];
        let out = distribute_shared_mode_effect(
            "Choose up to two. Return those cards from your graveyard to your hand.",
            modes,
        );
        assert_eq!(
            out.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(),
            vec![
                "Return target artifact card from your graveyard to your hand.",
                "Return target creature card from your graveyard to your hand.",
                "Return target enchantment card from your graveyard to your hand.",
                "Return target land card from your graveyard to your hand.",
            ]
        );
        // `raw` (the bullet text shown in `mode_descriptions`) is preserved.
        assert_eq!(out[0].raw, "Target artifact card.");
    }

    #[test]
    fn distribute_shared_mode_effect_leaves_full_effect_modes_unchanged() {
        // Standard modal modes already carry their own verb; the bare-target
        // gate must not clobber them.
        let modes = vec![
            bare_target_mode("Draw a card"),
            bare_target_mode("Gain 3 life"),
        ];
        let out = distribute_shared_mode_effect(
            "Choose one. Return those cards from your graveyard to your hand.",
            modes.clone(),
        );
        assert_eq!(out, modes, "non-bare-target modes must be left untouched");
    }

    #[test]
    fn distribute_shared_mode_effect_noop_without_shared_template() {
        // A plain modal with no shared-effect sentence is unchanged even when
        // every mode is a bare target.
        let modes = vec![
            bare_target_mode("Target artifact card"),
            bare_target_mode("Target creature card"),
        ];
        let out = distribute_shared_mode_effect("Choose up to two.", modes.clone());
        assert_eq!(out, modes);
    }

    #[test]
    fn mode_body_is_bare_target_discriminates_target_keyword() {
        assert!(mode_body_is_bare_target("Target artifact card"));
        assert!(mode_body_is_bare_target("Target creature card."));
        // A descriptor phrase is not a "target" mode.
        assert!(!mode_body_is_bare_target("Destroy target creature"));
        // A bare target with a trailing verb is not a bare target.
        assert!(!mode_body_is_bare_target("Target creature gets +1/+1"));
    }

    #[test]
    fn extract_ability_word_reminder_body_rejects_unknown_word() {
        // Non-ability-word prefixes must not trigger extraction, otherwise
        // keyword lines like "Ward (reminder)" would be falsely swallowed.
        let raw = "Wardwalk (When this creature enters, ...)";
        assert_eq!(extract_ability_word_reminder_body(raw), None);
    }

    #[test]
    fn extract_ability_word_reminder_body_preserves_original_case() {
        let raw =
            "Opus (Whenever you cast an instant or sorcery spell, put a +1/+1 counter on it.)";
        let body = extract_ability_word_reminder_body(raw).expect("should extract Opus body");
        assert!(body.starts_with("Whenever you cast an instant"));
    }

    #[test]
    fn parse_known_ability_word_enforces_word_boundary() {
        // "landfall" must match, but "landfallen" must not (different word).
        assert!(parse_known_ability_word_name("landfall — whenever").is_ok());
        assert!(parse_known_ability_word_name("landfallen").is_err());
    }

    fn fixed(min: usize, max: usize) -> ModalCountSpec {
        ModalCountSpec::Fixed { min, max }
    }

    #[test]
    fn parse_modal_header_you_may_choose_fixed_count_sets_optional_trigger() {
        // CR 608.2c: Shadrix Silverquill — "you may choose two" declines the
        // entire triggered ability; when accepted, exactly two modes are chosen.
        let header = parse_modal_header_ast(
            "you may choose two. Each mode must target a different player.",
            Some(StackAbilityKind::Triggered),
        )
        .expect("modal header recognized");
        assert_eq!(header.optionality, ModalOptionality::MayDecline);
        assert_eq!(header.min_choices, 2);
        assert_eq!(header.max_choices, 2);
        assert_eq!(
            header.constraints,
            vec![ModalSelectionConstraint::DifferentTargetPlayers]
        );
    }

    #[test]
    fn parse_modal_header_you_may_choose_up_to_does_not_set_optional_trigger() {
        // "you may choose up to N" lowers min_choices only; the trigger stays mandatory.
        let header = parse_modal_header_ast("you may choose up to two.", None)
            .expect("modal header recognized");
        assert_eq!(header.optionality, ModalOptionality::Mandatory);
        assert_eq!(header.min_choices, 0);
        assert_eq!(header.max_choices, 2);
    }

    // Blustering Barnyard's printed Oracle text, as exported to
    // `crates/engine/tests/fixtures/blustering_barnyard_pawprint.json`.
    const BLUSTERING_BARNYARD_ORACLE: &str = "Storm (Pretend it works on a land.)\n{T}: Add one mana of any color and lose life equal to the number of barnyards you control.\nChannelstorm \u{2014} {5}, Discard this card: Choose {P} worth of modes equal to the number of spells that have been cast this turn.\n{P} \u{2014} Create a 1/1 white Bird token with flying.\n{P}{P} \u{2014} Create a 2/2 white Horse token with horsemanship.\n{P}{P}{P} \u{2014} Create a 3/3 green Ox token with trample.";

    #[test]
    fn blustering_barnyard_warns_once_on_the_channelstorm_header() {
        let parsed = crate::parser::oracle::parse_oracle_text(
            BLUSTERING_BARNYARD_ORACLE,
            "Blustering Barnyard",
            &["Storm".to_owned()],
            &["Land".to_owned()],
            &["Barnyard".to_owned()],
        );
        let budget_warning_lines: Vec<_> = parsed
            .parse_warnings
            .iter()
            .filter(|warning| {
                matches!(warning, super::super::oracle_ir::diagnostic::OracleDiagnostic::SwallowedClause { detector, .. }
                    if detector == MODAL_WEIGHTED_BUDGET_EQUALS)
            })
            .map(|warning| warning.line_index())
            .collect();
        // Line 2 (zero-based) is the printed Channelstorm header.
        assert_eq!(budget_warning_lines, [2]);
    }

    #[test]
    fn parse_modal_choose_count_variants() {
        assert_eq!(parse_modal_choose_count("choose one —"), fixed(1, 1));
        assert_eq!(parse_modal_choose_count("choose two —"), fixed(2, 2));
        assert_eq!(parse_modal_choose_count("you may choose two."), fixed(2, 2));
        assert_eq!(parse_modal_choose_count("choose three —"), fixed(3, 3));
        assert_eq!(
            parse_modal_choose_count("choose one or both —"),
            fixed(1, 2)
        );
        assert_eq!(
            parse_modal_choose_count("choose one or more —"),
            fixed(1, usize::MAX)
        );
        assert_eq!(
            parse_modal_choose_count("choose any number of —"),
            fixed(1, usize::MAX)
        );
    }

    #[test]
    fn parse_modal_header_choose_one_at_random_sets_random_selection() {
        // CR 700.2b (override): "choose one at random" (Cult of Skaro) — the
        // game selects the mode, so the header records TargetSelectionMode::Random
        // while still parsing the count as one.
        let header = parse_modal_header_ast("choose one at random —", None)
            .expect("modal header recognized");
        assert_eq!(header.min_choices, 1);
        assert_eq!(header.max_choices, 1);
        assert_eq!(header.selection, TargetSelectionMode::Random);
    }

    #[test]
    fn parse_modal_header_plain_choose_one_stays_chosen() {
        // Building-block regression: ordinary modal headers default to Chosen.
        let header = parse_modal_header_ast("choose one —", None).expect("modal header recognized");
        assert_eq!(header.selection, TargetSelectionMode::Chosen);
    }

    // B3: "choose up to N —" must parse as (0, N), not fall through to the
    // default (1, 1). Without this, players are forced to pick exactly one
    // mode when the CR allows zero. Affects Biblioplex Tomekeeper and ~96
    // other cards in the corpus (grep "choose up to" card-data.json).
    #[test]
    fn parse_modal_choose_count_up_to_variants() {
        assert_eq!(parse_modal_choose_count("choose up to one —"), fixed(0, 1));
        assert_eq!(parse_modal_choose_count("choose up to two —"), fixed(0, 2));
        assert_eq!(
            parse_modal_choose_count("choose up to seven —"),
            fixed(0, 7)
        );
        assert_eq!(
            parse_modal_choose_count("you may choose up to two."),
            fixed(0, 2)
        );
    }

    // CR 700.2 + CR 107.3m: "choose up to X —" is a cast-{X} dynamic header, not
    // a numeric fixed cap. `parse_number` fails on bare "x" so it cannot shadow
    // the numeric "choose up to N" arm.
    #[test]
    fn parse_modal_choose_count_up_to_x_is_dynamic() {
        assert_eq!(
            parse_modal_choose_count("choose up to x —"),
            ModalCountSpec::Dynamic {
                qty: QuantityExpr::Ref {
                    qty: QuantityRef::CostXPaid
                }
            }
        );
    }

    // CR 603.12a + CR 700.2d: "choose up to that many." (Hawkeye, period/bare
    // form) is the repeated-optional-payment dynamic header. Revert
    // discriminator: dropping the new `value()/tag()` arm makes this fall to the
    // fixed `(1, 1)` default (`fixed(1, 1)`), failing the assertion.
    #[test]
    fn parse_modal_choose_count_up_to_that_many_period_is_dynamic() {
        assert_eq!(
            parse_modal_choose_count("choose up to that many"),
            ModalCountSpec::Dynamic {
                qty: QuantityExpr::Ref {
                    qty: QuantityRef::TimesCostPaidThisResolution
                }
            }
        );
        assert_eq!(
            parse_modal_choose_count("choose up to that many."),
            ModalCountSpec::Dynamic {
                qty: QuantityExpr::Ref {
                    qty: QuantityRef::TimesCostPaidThisResolution
                }
            }
        );
    }

    // Tranquil Frillback's em-dash header is a repeated-payment modal, while a
    // following noun phrase is a non-modal selection clause and stays fixed.
    #[test]
    fn parse_modal_choose_count_up_to_that_many_em_dash_is_dynamic_and_noun_is_not() {
        // Tranquil Frillback (em-dash continuation).
        assert_eq!(
            parse_modal_choose_count("choose up to that many \u{2014}"),
            ModalCountSpec::Dynamic {
                qty: QuantityExpr::Ref {
                    qty: QuantityRef::TimesCostPaidThisResolution
                }
            }
        );
        // Heroic Feast (non-modal selection clause).
        assert_eq!(
            parse_modal_choose_count("choose up to that many target creatures you control"),
            fixed(1, 1)
        );
    }

    // CR 700.2 + CR 700.2d + CR 601.2b: a trailing ", where X is <expr>" clause
    // REDEFINES the modal maximum to a dynamic quantity other than the cast {X}
    // (Bumi → Lesson cards in your graveyard; Riku → number of modes chosen for
    // the triggering spell). The where-X-is arm parses <expr> via
    // `parse_cda_quantity` and classifies the header as `Dynamic`, so the cap
    // resolves live at runtime (clamped to mode_count, CR 700.2d) instead of
    // silently falling to the fixed `(1, 1)` default. Revert probe: delete the
    // where-X-is arm (Part 1.3) → both fall to `fixed(1, 1)`, failing these
    // positive-shape assertions. These are the previously-pinned negatives,
    // flipped now that the redefining quantity is parsed.
    #[test]
    fn parse_modal_choose_count_up_to_x_redefined_is_dynamic() {
        use crate::types::ability::{CountScope, TypeFilter, ZoneRef};
        // Bumi, King of Three Trials — the cap is the Lesson-card graveyard count.
        assert_eq!(
            parse_modal_choose_count(
                "choose up to x, where x is the number of lesson cards in your graveyard —"
            ),
            ModalCountSpec::Dynamic {
                qty: QuantityExpr::Ref {
                    qty: QuantityRef::ZoneCardCount {
                        zone: ZoneRef::Graveyard,
                        card_types: vec![TypeFilter::Subtype("Lesson".to_string())],
                        filter: None,
                        scope: CountScope::Controller,
                    }
                }
            }
        );
        // Riku of Many Paths — the cap is the new modes-chosen event ref.
        assert_eq!(
            parse_modal_choose_count(
                "choose up to x, where x is the number of times you chose a mode for that spell —"
            ),
            ModalCountSpec::Dynamic {
                qty: QuantityExpr::Ref {
                    qty: QuantityRef::EventContextSourceModesChosen
                }
            }
        );
    }

    // Full-header integration: both cards' complete modal headers must produce
    // `min_choices == 0` (decline all) and carry a live `dynamic_max_choices`.
    // Revert probe: delete the where-X-is arm → `dynamic_max_choices` becomes
    // `None` and min_choices the fixed default, failing these assertions.
    #[test]
    fn parse_modal_header_ast_bumi_riku_carry_dynamic_max() {
        let bumi = parse_modal_header_ast(
            "choose up to x, where x is the number of lesson cards in your graveyard —",
            None,
        )
        .expect("Bumi header should parse");
        assert_eq!(bumi.min_choices, 0);
        assert!(matches!(
            bumi.dynamic_max_choices,
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ZoneCardCount { .. }
            })
        ));

        let riku = parse_modal_header_ast(
            "choose up to x, where x is the number of times you chose a mode for that spell —",
            None,
        )
        .expect("Riku header should parse");
        assert_eq!(riku.min_choices, 0);
        assert_eq!(
            riku.dynamic_max_choices,
            Some(QuantityExpr::Ref {
                qty: QuantityRef::EventContextSourceModesChosen
            })
        );
    }

    #[test]
    fn modal_header_tracks_repeatable_modes() {
        let header = parse_modal_header_ast(
            "Choose up to five {P} worth of modes. You may choose the same mode more than once.",
            None,
        )
        .expect("header should parse");
        assert!(header.allow_repeat_modes);
    }

    #[test]
    fn modal_header_detects_no_repeat_this_turn_constraint() {
        let header = parse_modal_header_ast("choose one that hasn't been chosen this turn —", None)
            .expect("header should parse");
        assert_eq!(
            header.constraints,
            vec![ModalSelectionConstraint::NoRepeatThisTurn]
        );
    }

    #[test]
    fn modal_header_detects_no_repeat_this_game_constraint() {
        let header = parse_modal_header_ast("choose one that hasn't been chosen —", None)
            .expect("header should parse");
        assert_eq!(
            header.constraints,
            vec![ModalSelectionConstraint::NoRepeatThisGame]
        );
    }

    #[test]
    fn collect_mode_asts_plus_prefix_extracts_cost_and_body() {
        let lines = vec![
            "Spree",
            "+ {2} — Draw a card.",
            "+ {R} — Deal 3 damage to target creature.",
        ];
        let modes = collect_mode_asts(&lines, 1);
        assert_eq!(modes.len(), 2);
        assert!(modes[0].mode_cost.is_some());
        assert_eq!(modes[0].body, "Draw a card.");
        assert!(modes[1].mode_cost.is_some());
    }

    /// Aerith Rescue Mission (std long-tail): a mode flavor name can exceed the
    /// 4-word ability-word cap ("Take 59 Flights of Stairs" = 5 words). The
    /// long-flavor split must strip the flavor label so the body
    /// ("Tap up to three target creatures...") reaches the effect parser,
    /// instead of the whole "Take 59 Flights of Stairs — Tap ..." text falling
    /// to `Effect::Unimplemented`. Revert-discriminating: the 3-word mode keeps
    /// parsing via `split_short_label_prefix`, but the 5-word mode's body would
    /// retain its flavor prefix without `split_mode_flavor_label`.
    /// CR 207.2c: ability/flavor words carry no rules meaning.
    #[test]
    fn collect_mode_asts_long_flavor_label_strips_to_body() {
        let lines = vec![
            "Choose one —",
            "• Take the Elevator — Create three 1/1 colorless Hero creature tokens.",
            "• Take 59 Flights of Stairs — Tap up to three target creatures. Put a stun counter on one of them.",
        ];
        let modes = collect_mode_asts(&lines, 1);
        assert_eq!(modes.len(), 2);
        assert_eq!(
            modes[0].label.as_deref(),
            Some("Take the Elevator"),
            "short (3-word) flavor label still splits"
        );
        assert_eq!(
            modes[0].body,
            "Create three 1/1 colorless Hero creature tokens."
        );
        assert_eq!(
            modes[1].label.as_deref(),
            Some("Take 59 Flights of Stairs"),
            "long (5-word) flavor label must be stripped via split_mode_flavor_label"
        );
        assert_eq!(
            modes[1].body, "Tap up to three target creatures. Put a stun counter on one of them.",
            "the long-flavor mode body must drop the flavor prefix"
        );
    }

    #[test]
    fn collect_mode_asts_standard_bullet_has_no_mode_cost() {
        let lines = vec!["Choose one —", "• Draw a card.", "• Gain 3 life."];
        let modes = collect_mode_asts(&lines, 1);
        assert_eq!(modes.len(), 2);
        assert!(modes[0].mode_cost.is_none());
        assert!(modes[1].mode_cost.is_none());
    }

    #[test]
    fn collect_mode_asts_malformed_plus_line_stops_collection() {
        // A `+` line without valid mana cost should break mode collection
        let lines = vec![
            "Spree",
            "+ Draw a card.", // no mana cost after +
        ];
        let modes = collect_mode_asts(&lines, 1);
        assert!(modes.is_empty());
    }

    #[test]
    fn parse_pawprint_run_counts_symbols() {
        // CR 700.2i: one or more "{P}" → weight.
        assert_eq!(parse_pawprint_run("{P}").unwrap().1, 1);
        assert_eq!(parse_pawprint_run("{P}{P}").unwrap().1, 2);
        assert_eq!(parse_pawprint_run("{P}{P}{P}").unwrap().1, 3);
        // A non-pawprint line (bullet) must NOT match.
        assert!(parse_pawprint_run("•").is_err());
        assert!(parse_pawprint_run("Draw a card.").is_err());
    }

    #[test]
    fn collect_mode_asts_pawprint_lines_extract_weight_and_body() {
        let lines = vec![
            "Choose up to five {P} worth of modes. You may choose the same mode more than once.",
            "{P} — Draw a card.",
            "{P}{P} — Gain 3 life.",
            "{P}{P}{P} — Deal 3 damage to any target.",
        ];
        let modes = collect_mode_asts(&lines, 1);
        assert_eq!(modes.len(), 3);
        assert_eq!(modes[0].mode_pawprint, Some(1));
        assert_eq!(modes[0].body, "Draw a card.");
        assert_eq!(modes[1].mode_pawprint, Some(2));
        assert_eq!(modes[2].mode_pawprint, Some(3));
        // Pawprint modes never carry a Spree mode cost.
        assert!(modes.iter().all(|m| m.mode_cost.is_none()));
    }

    #[test]
    fn block_mode_ir_preserves_independent_bullet_provenance() {
        let lines = ["Choose one —", "• Draw a card.", "• Gain 3 life."];
        let (block, _) = parse_oracle_block(&lines, 0).expect("modal block");
        let ir = lower_oracle_block_ir(
            block,
            "Provenance Witness",
            None,
            &mut ParseContext::default(),
        );
        let OracleBlockIr::Modal { choice, modes } = ir else {
            panic!("plain modal must remain independent document items");
        };

        assert_eq!(choice.mode_count, 2);
        assert_eq!(modes[0].source_line, Some(1));
        assert_eq!(modes[1].source_line, Some(2));
        assert!(matches!(
            modes[0].ability.body.clauses[0].parsed.effect,
            Effect::Draw { .. }
        ));
        assert!(matches!(
            modes[1].ability.body.clauses[0].parsed.effect,
            Effect::GainLife { .. }
        ));
    }

    #[test]
    fn plain_modal_document_ir_keeps_each_bullet_in_its_exact_printed_slot() {
        const ORACLE: &str = "Choose one —\n• Draw a card.\n• Gain 3 life.";
        let mut ir = parse_oracle_ir(ORACLE, "Slot Witness", &[], &[], &[]);

        assert_eq!(
            ir.items.len(),
            3,
            "header plus two independently emitted modes"
        );
        assert!(matches!(&ir.items[0].node, OracleNodeIr::Modal(_)));
        assert!(matches!(&ir.items[1].node, OracleNodeIr::Spell(_)));
        assert!(matches!(&ir.items[2].node, OracleNodeIr::Spell(_)));
        for (line, item) in ir.items.iter().enumerate() {
            let span = item.source.span();
            assert!(span.is_exact());
            assert_eq!((span.first_line, span.last_line), (line, line));
            assert_eq!(
                item.source.fragment(),
                Some(ORACLE.lines().nth(line).unwrap())
            );
        }

        let lowered = lower_oracle_ir(&mut ir);
        assert_eq!(
            lowered.modal.as_ref().map(|choice| choice.mode_count),
            Some(2)
        );
        assert_eq!(lowered.abilities.len(), 2);
        assert!(matches!(
            lowered.abilities[0].effect.as_ref(),
            Effect::Draw { .. }
        ));
        assert!(matches!(
            lowered.abilities[1].effect.as_ref(),
            Effect::GainLife { .. }
        ));
    }

    #[test]
    fn modal_document_items_keep_exact_slots_for_every_non_nested_modal_surface() {
        let cases = [
            (
                "plain",
                "Choose one —\n• Draw a card.\n• Gain 3 life.",
                &[0, 1, 2][..],
                2,
            ),
            (
                "Spree",
                "Spree\n+ {1} — Draw a card.\n+ {2} — Gain 3 life.",
                &[0, 1, 2][..],
                2,
            ),
            (
                "pawprint",
                "Choose up to five {P} worth of modes. You may choose the same mode more than once.\n{P} — Draw a card.\n{P}{P} — Gain 3 life.",
                &[0, 1, 2][..],
                2,
            ),
            (
                "ordinary Tiered",
                "Tiered (Choose one additional cost.)\n• Cure — {0} — Draw a card.\n• Cura — {1} — Gain 3 life.",
                &[0, 1, 2][..],
                2,
            ),
            ("shared-effect Tiered", VINCENTS_ORACLE, &[0, 2, 3, 4][..], 3),
        ];

        for (name, oracle, expected_lines, expected_mode_count) in cases {
            let types = vec!["Instant".to_string()];
            let card_name = if name == "Spree" {
                "Modal Slot Witness"
            } else {
                name
            };
            let mut ir = parse_oracle_ir(oracle, card_name, &[], &types, &[]);
            let span_source = normalize_card_name_refs(oracle, card_name);

            assert_eq!(
                ir.items.len(),
                expected_lines.len(),
                "{name}: header and every printed bullet must retain its own document slot"
            );
            for (item, expected_line) in ir.items.iter().zip(expected_lines) {
                let span = item.source.span();
                assert!(span.is_exact(), "{name}: slot must have an exact span");
                assert_eq!(
                    (span.first_line, span.last_line),
                    (*expected_line, *expected_line),
                    "{name}: source-order slot drift"
                );
                let expected_fragment = oracle.lines().nth(*expected_line).unwrap();
                assert_eq!(
                    item.source.fragment(),
                    Some(expected_fragment),
                    "{name}: slot must retain its verbatim printed source"
                );
                let expected_start_byte = span_source
                    .lines()
                    .take(*expected_line)
                    .map(|line| line.len() + 1)
                    .sum::<usize>();
                assert_eq!(
                    (span.start_byte, span.end_byte),
                    (
                        expected_start_byte,
                        expected_start_byte + expected_fragment.len()
                    ),
                    "{name}: exact source span must bound this header or bullet only"
                );
                assert!(
                    matches!(&item.node, OracleNodeIr::Modal(_) | OracleNodeIr::Spell(_)),
                    "{name}: migrated modal route may emit only native modal or spell IR"
                );
            }
            assert!(
                matches!(&ir.items[0].node, OracleNodeIr::Modal(_)),
                "{name}: root must retain standalone modal metadata"
            );
            assert!(
                ir.items.iter().skip(1).all(|item| matches!(
                    &item.node,
                    OracleNodeIr::Spell(ability)
                        if ability.modal.is_none()
                            && !matches!(
                                &ability.body.clauses[0].parsed.effect,
                                Effect::Unimplemented { .. }
                            )
                )),
                "{name}: every bullet must remain a native, independently lowerable ability"
            );

            let lowered = lower_oracle_ir(&mut ir);
            assert_eq!(
                lowered.modal.as_ref().map(|choice| choice.mode_count),
                Some(expected_mode_count),
                "{name}: all source modes must reach modal metadata"
            );
            assert_eq!(
                lowered.abilities.len(),
                expected_mode_count,
                "{name}: every source mode must lower exactly once"
            );
            assert!(
                lowered.abilities.iter().all(|ability| !matches!(
                    ability.effect.as_ref(),
                    Effect::Unimplemented { .. }
                )),
                "{name}: a source-preserving route must still lower each mode"
            );
        }
    }

    #[test]
    fn activated_and_triggered_modal_modes_remain_nested_with_native_provenance() {
        const ACTIVATED: &str = "{1}: Choose one —\n• Draw a card.\n• Gain 3 life.";
        let mut activated_ir = parse_oracle_ir(ACTIVATED, "Nested Activated", &[], &[], &[]);
        assert_eq!(activated_ir.items.len(), 1);
        let OracleNodeIr::Spell(activated_item) = &activated_ir.items[0].node else {
            panic!("activated modal must stay native spell IR, not pre-lowered");
        };
        let activated_modes = &activated_item
            .modal
            .as_ref()
            .expect("activated header owns native modal payload")
            .modes;
        assert_eq!(
            activated_modes
                .iter()
                .map(|mode| (mode.source_line, mode.source_text.as_str()))
                .collect::<Vec<_>>(),
            vec![(Some(1), "• Draw a card."), (Some(2), "• Gain 3 life."),],
            "nested activated modes retain bullet provenance without independent slots"
        );
        assert_eq!(activated_ir.items[0].source.span().first_line, 0);
        assert_eq!(
            activated_ir.items[0].source.fragment(),
            Some("{1}: Choose one —")
        );
        let activated = lower_oracle_ir(&mut activated_ir);
        assert_eq!(activated.abilities.len(), 1);
        assert!(matches!(
            activated.abilities[0].mode_abilities.as_slice(),
            [first, second]
                if matches!(first.effect.as_ref(), Effect::Draw { .. })
                    && matches!(second.effect.as_ref(), Effect::GainLife { .. })
        ));

        const TRIGGERED: &str =
            "Whenever Nested Trigger enters, choose one —\n• Draw a card.\n• Gain 3 life.";
        let mut triggered_ir = parse_oracle_ir(TRIGGERED, "Nested Trigger", &[], &[], &[]);
        assert_eq!(triggered_ir.items.len(), 1);
        let OracleNodeIr::Trigger(TriggerNodeIr::Parsed(trigger)) = &triggered_ir.items[0].node
        else {
            panic!("triggered modal must stay parsed trigger IR, not Assembled");
        };
        let Some(TriggerBody::Modal(modal)) = trigger.body.as_ref() else {
            panic!("plain triggered modal must retain its native modal body");
        };
        assert_eq!(
            modal
                .modes
                .iter()
                .map(|mode| (mode.source_line, mode.source_text.as_str()))
                .collect::<Vec<_>>(),
            vec![(Some(1), "• Draw a card."), (Some(2), "• Gain 3 life."),],
            "nested trigger modes retain provenance without independent document slots"
        );
        assert_eq!(triggered_ir.items[0].source.span().first_line, 0);
        assert_eq!(
            triggered_ir.items[0].source.fragment(),
            Some("Whenever ~ enters, choose one —")
        );
        let triggered = lower_oracle_ir(&mut triggered_ir);
        assert_eq!(triggered.triggers.len(), 1);
        assert!(matches!(
            triggered.triggers[0]
                .execute
                .as_deref()
                .map(|execute| execute.mode_abilities.as_slice()),
            Some([first, second])
                if matches!(first.effect.as_ref(), Effect::Draw { .. })
                    && matches!(second.effect.as_ref(), Effect::GainLife { .. })
        ));
    }

    #[test]
    fn build_modal_choice_preserves_positional_mode_costs_with_zero_for_costless_modes() {
        let modes = vec![
            ModeAst {
                raw: "Draw a card.".to_string(),
                source_text: "Draw a card.".to_string(),
                source_line: None,
                label: None,
                body: "Draw a card.".to_string(),
                mode_cost: None,
                mode_pawprint: None,
            },
            ModeAst {
                raw: "Gain 3 life.".to_string(),
                source_text: "Gain 3 life.".to_string(),
                source_line: None,
                label: None,
                body: "Gain 3 life.".to_string(),
                mode_cost: Some(ManaCost::generic(1)),
                mode_pawprint: None,
            },
            ModeAst {
                raw: "Deal 3 damage.".to_string(),
                source_text: "Deal 3 damage.".to_string(),
                source_line: None,
                label: None,
                body: "Deal 3 damage.".to_string(),
                mode_cost: Some(ManaCost::generic(2)),
                mode_pawprint: None,
            },
        ];
        let header = ModalHeaderAst {
            raw: "Choose one or more —".to_string(),
            min_choices: 1,
            max_choices: 3,
            allow_repeat_modes: false,
            constraints: vec![],
            chooser: PlayerFilter::Controller,
            selection: TargetSelectionMode::Chosen,
            dynamic_max_choices: None,
            optionality: ModalOptionality::Mandatory,
        };
        let modal = build_modal_choice(&header, &modes);
        assert_eq!(modal.mode_costs.len(), modal.mode_count);
        assert_eq!(modal.mode_costs[0], ManaCost::zero());
        assert_eq!(modal.mode_costs[1], ManaCost::generic(1));
        assert_eq!(modal.mode_costs[2], ManaCost::generic(2));
    }

    #[test]
    fn build_modal_choice_leaves_mode_costs_empty_when_no_mode_has_cost() {
        let lines = vec!["Choose one —", "• Draw a card.", "• Gain 3 life."];
        let modes = collect_mode_asts(&lines, 1);
        let header = parse_modal_header_ast(lines[0], None).expect("header should parse");
        let modal = build_modal_choice(&header, &modes);
        assert!(modal.mode_costs.is_empty());
    }

    #[test]
    fn build_modal_choice_leaves_pawprint_budget_unclamped() {
        // CR 700.2i: `max_choices` is the 5-point budget, NOT clamped to the
        // mode_count of 3. This is the cap-bug regression guard at the parser
        // level (the bug clamped 5 → 3 via `header.max_choices.min(mode_count)`).
        let lines = vec![
            "Choose up to five {P} worth of modes. You may choose the same mode more than once.",
            "{P} — Draw a card.",
            "{P}{P} — Gain 3 life.",
            "{P}{P}{P} — Deal 3 damage to any target.",
        ];
        let modes = collect_mode_asts(&lines, 1);
        let header = parse_modal_header_ast(lines[0], None).expect("header should parse");
        let modal = build_modal_choice(&header, &modes);
        assert_eq!(modal.mode_count, 3);
        assert_eq!(modal.mode_pawprints, vec![1u8, 2, 3]);
        assert_eq!(modal.max_choices, 5, "budget is uncapped, not clamped to 3");
    }

    /// T1 — CR 700.2 + CR 107.3m: The Ruinous Wrecking Crew's "choose up to X —"
    /// ETB modal (4 modes) parses to `min_choices == 0`, a `CostXPaid` dynamic
    /// max, and a static `max_choices` clamped to the mode_count of 4 (NOT the
    /// `usize::MAX` placeholder). Before the fix this header fell through to the
    /// fixed `(1, 1)` / `dynamic_max_choices: None` path.
    #[test]
    fn build_modal_choice_ruinous_choose_up_to_x_is_dynamic() {
        let lines = vec![
            "choose up to x —",
            "• Discard a card, then draw a card.",
            "• Target opponent loses 2 life.",
            "• Destroy target token.",
            "• Each player sacrifices a creature of their choice.",
        ];
        let modes = collect_mode_asts(&lines, 1);
        assert_eq!(modes.len(), 4, "all four bulleted modes collected");
        let header = parse_modal_header_ast(lines[0], Some(StackAbilityKind::Triggered))
            .expect("header should parse");
        let modal = build_modal_choice(&header, &modes);

        assert_eq!(modal.min_choices, 0, "choose up to X declines all modes");
        assert_eq!(modal.mode_count, 4);
        assert_eq!(
            modal.dynamic_max_choices,
            Some(QuantityExpr::Ref {
                qty: QuantityRef::CostXPaid
            }),
            "dynamic cap references the cast {{X}}"
        );
        assert_eq!(
            modal.max_choices, 4,
            "static placeholder is mode_count (usize::MAX clamped), not usize::MAX"
        );
        assert_ne!(
            modal.max_choices,
            usize::MAX,
            "must not serialize usize::MAX"
        );
    }

    /// T4 — serde round-trip: `dynamic_max_choices` survives serialization when
    /// `Some(CostXPaid)` and is omitted from the JSON (and round-trips to `None`)
    /// when absent, matching `skip_serializing_if = "Option::is_none"`.
    #[test]
    fn modal_choice_dynamic_max_choices_serde_round_trip() {
        let dynamic = ModalChoice {
            min_choices: 0,
            max_choices: 4,
            mode_count: 4,
            dynamic_max_choices: Some(QuantityExpr::Ref {
                qty: QuantityRef::CostXPaid,
            }),
            ..Default::default()
        };
        let json = serde_json::to_string(&dynamic).expect("serialize dynamic modal");
        assert!(
            // allow-noncombinator: serde JSON-output assertion in a test, not parser dispatch.
            json.contains("dynamic_max_choices"),
            "Some(..) field is serialized: {json}"
        );
        let back: ModalChoice = serde_json::from_str(&json).expect("deserialize dynamic modal");
        assert_eq!(back, dynamic, "dynamic round-trips identically");

        let fixed = ModalChoice {
            min_choices: 0,
            max_choices: 2,
            mode_count: 3,
            dynamic_max_choices: None,
            ..Default::default()
        };
        let json = serde_json::to_string(&fixed).expect("serialize fixed modal");
        assert!(
            // allow-noncombinator: serde JSON-output assertion in a test, not parser dispatch.
            !json.contains("dynamic_max_choices"),
            "None omits the key: {json}"
        );
        let back: ModalChoice = serde_json::from_str(&json).expect("deserialize fixed modal");
        assert_eq!(back.dynamic_max_choices, None, "absent key → None");
    }

    // ---- Ao, the Dawn Sky (SOC) — modal dies trigger integration ----

    use crate::parser::oracle::{lower_oracle_ir, parse_oracle_ir, parse_oracle_text};
    use crate::parser::oracle_ir::doc::OracleNodeIr;
    use crate::parser::oracle_ir::trigger::TriggerNodeIr;
    use crate::types::ability::{
        ChoiceType, ContinuousModification, ControllerRef, Effect, PtValue, QuantityExpr,
        QuantityRef, StaticCondition, TargetFilter, TargetSelectionMode, TriggerCondition,
    };
    use crate::types::keywords::Keyword;
    use crate::types::mana::ManaColor;
    use crate::types::replacements::ReplacementEvent;
    use crate::types::triggers::TriggerMode;
    use crate::types::zones::Zone;

    const AO_ORACLE: &str = "Flying, vigilance\nWhen Ao dies, choose one —\n\
• Look at the top seven cards of your library. Put any number of nonland permanent cards with total mana value 4 or less from among them onto the battlefield. Put the rest on the bottom of your library in a random order.\n\
• Put two +1/+1 counters on each permanent you control that's a creature or Vehicle.";

    const GENKU_ORACLE: &str = "Whenever another nontoken permanent you control leaves the battlefield, choose one that hasn't been chosen this turn. Create a creature token with those characteristics.\n\
• 2/2 white Fox with vigilance.\n\
• 1/2 blue Moonfolk with flying.\n\
• 1/1 black Rat with lifelink.\n\
{3}{W}{U}: Put a +1/+1 counter on each creature you control.";

    const OUTLAWS_MERRIMENT_ORACLE: &str = "At the beginning of your upkeep, choose one at random. Create a red and white creature token with those characteristics.\n\
• 3/1 Human Warrior with trample and haste.\n\
• 2/1 Human Cleric with lifelink and haste.\n\
• 1/2 Human Rogue with haste and \"When this token enters, it deals 1 damage to any target.\"";

    const PLAIN_CHARACTERISTIC_TOKEN_MODAL_ORACLE: &str =
        "Choose one. Create a creature token with those characteristics.\n\
• 2/2 white Fox with vigilance.\n\
• 1/1 blue Bird with flying.";

    fn assert_token_mode(
        mode: &AbilityDefinition,
        expected_pt: (i32, i32),
        expected_types: &[&str],
        expected_colors: &[ManaColor],
        expected_keywords: &[Keyword],
    ) {
        let Effect::Token {
            name,
            power: PtValue::Fixed(power),
            toughness: PtValue::Fixed(toughness),
            types,
            colors,
            keywords,
            count: QuantityExpr::Fixed { value: 1 },
            ..
        } = mode.effect.as_ref()
        else {
            panic!(
                "modal mode must be a fixed one-token Effect::Token: {:?}",
                mode.effect
            );
        };
        assert_eq!((*power, *toughness), expected_pt);
        assert_eq!(
            types,
            &expected_types
                .iter()
                .map(|s| (*s).to_string())
                .collect::<Vec<_>>()
        );
        assert_eq!(colors, expected_colors);
        assert_eq!(keywords, expected_keywords);
        assert!(!name.is_empty(), "token mode must retain its token name");
    }

    /// SHAPE / CR 700.2: Genku's exact printed characteristic-only modes are
    /// lowered through the TriggeredModal path into complete token effects.
    #[test]
    fn genku_full_oracle_expands_triggered_modal_token_modes() {
        let parsed = parse_oracle_text(GENKU_ORACLE, "Genku, Future Shaper", &[], &[], &[]);
        assert_eq!(parsed.triggers.len(), 1, "reach: Genku has one trigger");
        let trigger = &parsed.triggers[0];
        let execute = trigger.execute.as_deref().expect("reach: trigger body");
        let modal = execute.modal.as_ref().expect("reach: TriggeredModal");
        assert_eq!(modal.selection, TargetSelectionMode::Chosen);
        assert!(modal
            .constraints
            .iter()
            .any(|constraint| matches!(constraint, ModalSelectionConstraint::NoRepeatThisTurn)));
        assert_eq!(execute.mode_abilities.len(), 3);
        for mode in &execute.mode_abilities {
            assert!(
                !chain_has_unimplemented(mode),
                "mode must be complete: {mode:?}"
            );
        }
        assert_token_mode(
            &execute.mode_abilities[0],
            (2, 2),
            &["Creature", "Fox"],
            &[ManaColor::White],
            &[Keyword::Vigilance],
        );
        assert_token_mode(
            &execute.mode_abilities[1],
            (1, 2),
            &["Creature", "Moonfolk"],
            &[ManaColor::Blue],
            &[Keyword::Flying],
        );
        assert_token_mode(
            &execute.mode_abilities[2],
            (1, 1),
            &["Creature", "Rat"],
            &[ManaColor::Black],
            &[Keyword::Lifelink],
        );
    }

    /// SHAPE / CR 700.2b: Outlaws' Merriment uses the same characteristic-only
    /// TriggeredModal form. All three modes are characteristic-only token
    /// bullets; the quoted trigger in the third mode belongs on the created
    /// token as a GrantTrigger.
    #[test]
    fn outlaws_merriment_full_oracle_expands_random_triggered_modal() {
        let parsed = parse_oracle_text(
            OUTLAWS_MERRIMENT_ORACLE,
            "Outlaws' Merriment",
            &[],
            &[],
            &[],
        );
        assert_eq!(parsed.triggers.len(), 1, "reach: upkeep trigger");
        let execute = parsed.triggers[0]
            .execute
            .as_deref()
            .expect("reach: trigger body");
        let modal = execute.modal.as_ref().expect("reach: TriggeredModal");
        assert_eq!(modal.selection, TargetSelectionMode::Random);
        assert_eq!(execute.mode_abilities.len(), 3);
        for mode in &execute.mode_abilities {
            assert!(
                !chain_has_unimplemented(mode),
                "mode must be complete: {mode:?}"
            );
        }
        assert_token_mode(
            &execute.mode_abilities[0],
            (3, 1),
            &["Creature", "Human", "Warrior"],
            &[ManaColor::Red, ManaColor::White],
            &[Keyword::Trample, Keyword::Haste],
        );
        assert_token_mode(
            &execute.mode_abilities[1],
            (2, 1),
            &["Creature", "Human", "Cleric"],
            &[ManaColor::Red, ManaColor::White],
            &[Keyword::Lifelink, Keyword::Haste],
        );

        let Effect::Token {
            types,
            colors,
            power: PtValue::Fixed(power),
            toughness: PtValue::Fixed(toughness),
            keywords,
            static_abilities,
            ..
        } = execute.mode_abilities[2].effect.as_ref()
        else {
            panic!(
                "third mode must create a token, not resolve its quoted damage directly: {:?}",
                execute.mode_abilities[2].effect
            );
        };
        assert_eq!((*power, *toughness), (1, 2));
        assert_eq!(
            types,
            &["Creature", "Human", "Rogue"]
                .iter()
                .map(|s| (*s).to_string())
                .collect::<Vec<_>>()
        );
        assert_eq!(colors, &[ManaColor::Red, ManaColor::White]);
        assert_eq!(keywords, &[Keyword::Haste]);
        assert!(
            static_abilities.iter().any(|static_ability| {
                static_ability.modifications.iter().any(|modification| {
                    matches!(modification, ContinuousModification::GrantTrigger { .. })
                })
            }),
            "quoted ETB ability must be a GrantTrigger: {static_abilities:?}"
        );
    }

    #[test]
    fn characteristic_only_token_plain_modal_preserves_source_and_lowers_token() {
        let lines: Vec<_> = PLAIN_CHARACTERISTIC_TOKEN_MODAL_ORACLE.lines().collect();
        let (block, _) = parse_oracle_block(&lines, 0).expect("plain modal block");
        let ir = lower_oracle_block_ir(block, "Source Witness", None, &mut ParseContext::default());
        let OracleBlockIr::Modal { modes, .. } = ir else {
            panic!("characteristic-only block must remain a plain modal");
        };
        assert_eq!(
            modes[0].source_text, "• 2/2 white Fox with vigilance.",
            "mode provenance must retain the printed bullet"
        );
        assert_eq!(
            modes[0].ability.source_text, "2/2 white Fox with vigilance.",
            "mode AbilityIr source must retain the characteristic-only body"
        );

        let mode = lower_ability_ir(&modes[0].ability);
        assert_token_mode(
            &mode,
            (2, 2),
            &["Creature", "Fox"],
            &[ManaColor::White],
            &[Keyword::Vigilance],
        );
    }

    #[test]
    fn characteristic_only_token_modal_expansion_fails_closed_on_malformed_mode() {
        let header = "choose one. Create a creature token with those characteristics.";
        assert!(
            super::super::oracle_effect::token::parse_characteristic_only_token_modal_mode(
                header,
                "not a characteristic",
                &ParseContext::default(),
            )
            .is_none(),
            "malformed characteristic-only mode must not synthesize a token effect"
        );
    }

    #[test]
    fn characteristic_only_token_modal_expansion_preserves_valid_non_token_effect() {
        let header = "choose one. Create a creature token with those characteristics.";
        let mode = "Deal 1 damage to any target.";
        assert!(
            super::super::oracle_effect::token::parse_characteristic_only_token_modal_mode(
                header,
                mode,
                &ParseContext::default(),
            )
            .is_none(),
            "ordinary non-token mode must not match the token parser"
        );

        let oracle = format!("{header}\n• {mode}\n• You gain 1 life.");
        let lines: Vec<_> = oracle.lines().collect();
        let (block, _) = parse_oracle_block(&lines, 0).expect("plain modal block");
        let OracleBlockIr::Modal { modes, .. } = lower_oracle_block_ir(
            block,
            "Boundary Witness",
            None,
            &mut ParseContext::default(),
        ) else {
            panic!("ordinary modes must remain a plain modal");
        };
        let mode_ability = lower_ability_ir(&modes[0].ability);
        assert!(
            matches!(
                mode_ability.effect.as_ref(),
                Effect::DealDamage {
                    amount: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Any,
                    ..
                }
            ),
            "valid non-token mode must remain DealDamage: {:?}",
            mode_ability.effect
        );
    }

    #[test]
    fn ao_dies_trigger_parses_as_changeszone_graveyard() {
        // CR 700.4: "dies" == "is put into a graveyard from the battlefield".
        // CR 603.6c + CR 603.10a: dies triggers look back to before-death state.
        // Verifies the self-ref fix for 2-char comma-form legendary names
        // ("Ao" in "Ao, the Dawn Sky").
        let parsed = parse_oracle_text(AO_ORACLE, "Ao, the Dawn Sky", &[], &[], &[]);
        assert_eq!(parsed.triggers.len(), 1, "expected a single dies trigger");
        let trigger = &parsed.triggers[0];
        assert_eq!(trigger.mode, TriggerMode::ChangesZone);
        assert_eq!(trigger.origin, Some(Zone::Battlefield));
        assert_eq!(trigger.destination, Some(Zone::Graveyard));
        assert!(matches!(trigger.valid_card, Some(TargetFilter::SelfRef)));
        assert_eq!(trigger.trigger_zones, vec![Zone::Graveyard]);
    }

    #[test]
    fn ao_dies_trigger_wraps_modal_with_two_modes() {
        // CR 700.2: modal triggered ability — the "choose one —" header binds
        // to the dies trigger and produces a ModalChoice with two modes.
        let parsed = parse_oracle_text(AO_ORACLE, "Ao, the Dawn Sky", &[], &[], &[]);
        let trigger = parsed.triggers.first().expect("expected a dies trigger");
        let execute = trigger
            .execute
            .as_deref()
            .expect("trigger should have an execute body");
        let modal = execute
            .modal
            .as_ref()
            .expect("execute should carry modal metadata");
        assert_eq!(modal.min_choices, 1);
        assert_eq!(modal.max_choices, 1);
        assert_eq!(modal.mode_count, 2);
        assert_eq!(execute.mode_abilities.len(), 2);
    }

    #[test]
    fn ao_mode_bodies_guarded_as_unimplemented() {
        // Both modes carry filter qualifiers the parser silently drops:
        //   - mode 1: "with total mana value 4 or less" (no budgeted-selection
        //     primitive yet; Dig would otherwise admit unlimited-MV cards).
        //   - mode 2: "that's a creature or Vehicle" (relative clause dropped;
        //     PutCounterAll would otherwise apply to every permanent you
        //     control, not just creatures/Vehicles).
        // CR 700.2 requires the mode effect to faithfully match printed text;
        // the guard replaces each mode with Effect::Unimplemented preserving
        // the original body for coverage reporting.
        let parsed = parse_oracle_text(AO_ORACLE, "Ao, the Dawn Sky", &[], &[], &[]);
        let execute = parsed.triggers[0]
            .execute
            .as_deref()
            .expect("trigger execute");
        for mode in &execute.mode_abilities {
            assert!(
                matches!(*mode.effect, Effect::Unimplemented { .. }),
                "mode should be guarded as Unimplemented: {:?}",
                mode.effect
            );
        }
    }

    const RUINOUS_ORACLE: &str = "The Ruinous Wrecking Crew enters with X +1/+1 counters on it.\n\
When The Ruinous Wrecking Crew enters, choose up to X —\n\
• Discard a card, then draw a card.\n\
• Target opponent loses 2 life.\n\
• Destroy target token.\n\
• Each player sacrifices a creature of their choice.";

    /// T1 (production path) — CR 700.2b + CR 107.3m: the full oracle pipeline
    /// lowers The Ruinous Wrecking Crew's "choose up to X —" ETB into a modal
    /// triggered ability whose `ModalChoice` carries `min_choices == 0`, the
    /// `CostXPaid` dynamic max, and a static `max_choices` of `mode_count` (4),
    /// not the `usize::MAX` placeholder. Before the fix the same header lowered
    /// to a fixed `(1, 1)` cap with `dynamic_max_choices: None`.
    #[test]
    fn ruinous_choose_up_to_x_lowers_to_dynamic_modal() {
        let parsed = parse_oracle_text(
            RUINOUS_ORACLE,
            "The Ruinous Wrecking Crew",
            &[],
            &["Creature".to_string()],
            &[],
        );
        let modal = parsed
            .triggers
            .iter()
            .find_map(|t| t.execute.as_deref().and_then(|e| e.modal.as_ref()))
            .expect("ETB modal trigger with modal metadata");
        assert_eq!(modal.min_choices, 0, "choose up to X declines all modes");
        assert_eq!(modal.mode_count, 4);
        assert_eq!(
            modal.dynamic_max_choices,
            Some(QuantityExpr::Ref {
                qty: QuantityRef::CostXPaid
            }),
            "live cap references the cast {{X}}"
        );
        assert_eq!(
            modal.max_choices, 4,
            "static placeholder clamped to mode_count"
        );
        assert_ne!(modal.max_choices, usize::MAX);
    }

    const FROSTCLIFF_SIEGE_ORACLE: &str = "As this enchantment enters, choose Jeskai or Temur.\n\
• Jeskai — Whenever one or more creatures you control deal combat damage to a player, draw a card.\n\
• Temur — Creatures you control get +1/+0 and have trample and haste.";

    #[test]
    fn frostcliff_siege_anchor_word_modal_lowers_choice_and_linked_gates() {
        // CR 614.12c + CR 607.2d: anchor-word permanents lower to one
        // as-enters labeled choice and one chosen-label gate on each linked
        // ability. This is parser-only so it does not depend on generated
        // card-data.json being present in the checkout.
        let parsed = parse_oracle_text(FROSTCLIFF_SIEGE_ORACLE, "Frostcliff Siege", &[], &[], &[]);

        assert_eq!(parsed.replacements.len(), 1);
        let replacement = &parsed.replacements[0];
        assert_eq!(replacement.event, ReplacementEvent::Moved);
        assert_eq!(replacement.destination_zone, Some(Zone::Battlefield));
        let execute = replacement.execute.as_ref().expect("choice execute");
        match execute.effect.as_ref() {
            Effect::Choose {
                choice_type: ChoiceType::Labeled { options },
                persist,
                ..
            } => {
                assert!(*persist);
                assert_eq!(options, &vec!["Jeskai".to_string(), "Temur".to_string()]);
            }
            other => panic!("expected persisted labeled choose, got {other:?}"),
        }

        assert_eq!(parsed.triggers.len(), 1);
        assert_eq!(
            parsed.triggers[0].mode,
            TriggerMode::DamageDoneOnceByController
        );
        assert!(matches!(
            parsed.triggers[0]
                .execute
                .as_ref()
                .map(|ability| ability.effect.as_ref()),
            Some(Effect::Draw { .. })
        ));
        assert!(matches!(
            parsed.triggers[0].condition.as_ref(),
            Some(TriggerCondition::ChosenLabelIs { label }) if label == "Jeskai"
        ));

        assert_eq!(parsed.statics.len(), 1);
        assert!(matches!(
            parsed.statics[0].condition.as_ref(),
            Some(StaticCondition::ChosenLabelIs { label }) if label == "Temur"
        ));
        assert_eq!(parsed.statics[0].modifications.len(), 4);
    }

    #[test]
    fn frostcliff_siege_document_ir_is_native_and_preserves_all_bullet_lines() {
        let mut ir = parse_oracle_ir(FROSTCLIFF_SIEGE_ORACLE, "Frostcliff Siege", &[], &[], &[]);
        assert_eq!(
            ir.items.len(),
            3,
            "header replacement plus both anchor modes"
        );
        assert!(matches!(&ir.items[0].node, OracleNodeIr::Replacement(_)));
        assert!(matches!(
            &ir.items[1].node,
            OracleNodeIr::Trigger(TriggerNodeIr::Parsed(_))
        ));
        assert!(matches!(&ir.items[2].node, OracleNodeIr::Static(_)));
        for (line, item) in ir.items.iter().enumerate() {
            assert!(item.source.span().is_exact());
            assert_eq!(
                (item.source.span().first_line, item.source.span().last_line),
                (line, line)
            );
            assert_eq!(
                item.source.fragment(),
                Some(match line {
                    0 => "As ~ enters, choose Jeskai or Temur.",
                    _ => FROSTCLIFF_SIEGE_ORACLE.lines().nth(line).unwrap(),
                })
            );
        }

        let lowered = lower_oracle_ir(&mut ir);
        assert_eq!(lowered.replacements.len(), 1);
        assert_eq!(lowered.triggers.len(), 1);
        assert_eq!(lowered.statics.len(), 1);
        assert!(matches!(
            lowered.triggers[0].condition.as_ref(),
            Some(TriggerCondition::ChosenLabelIs { label }) if label == "Jeskai"
        ));
        assert!(matches!(
            lowered.statics[0].condition.as_ref(),
            Some(StaticCondition::ChosenLabelIs { label }) if label == "Temur"
        ));
    }

    #[test]
    fn as_enters_anchor_mode_that_has_no_native_grammar_is_an_honest_residual() {
        const ORACLE: &str = "As this enchantment enters, choose A or B.\n\
• A — Whenever Anchor Residual enters, draw a card.\n\
• B — This deliberately unsupported anchor body.";
        let mut ir = parse_oracle_ir(ORACLE, "Anchor Residual", &[], &[], &[]);
        assert_eq!(
            ir.items.len(),
            3,
            "unsupported labeled bullet still owns a slot"
        );
        assert!(matches!(&ir.items[0].node, OracleNodeIr::Replacement(_)));
        assert!(matches!(
            &ir.items[1].node,
            OracleNodeIr::Trigger(TriggerNodeIr::Parsed(_))
        ));
        let OracleNodeIr::Spell(residual) = &ir.items[2].node else {
            panic!("unsupported anchor bullet must not disappear or pre-lower");
        };
        assert!(matches!(
            &residual.body.clauses[0].parsed.effect,
            Effect::Unimplemented { .. }
        ));
        assert_eq!(
            ir.items[2].source.fragment(),
            Some("• B — This deliberately unsupported anchor body.")
        );

        let lowered = lower_oracle_ir(&mut ir);
        assert_eq!(lowered.abilities.len(), 1);
        assert!(matches!(
            lowered.abilities[0].effect.as_ref(),
            Effect::Unimplemented { .. }
        ));
    }

    #[test]
    fn triggered_modal_spell_pronoun_uses_complete_trigger_body_context() {
        const ORACLE: &str = "Whenever you cast a spell, choose one —\n\
• Return it to its owner's hand.\n\
• Draw a card.";
        let mut ir = parse_oracle_ir(ORACLE, "Spell Context Witness", &[], &[], &[]);
        assert!(matches!(
            ir.items.as_slice(),
            [item] if matches!(&item.node, OracleNodeIr::Trigger(TriggerNodeIr::Parsed(_)))
        ));

        let lowered = lower_oracle_ir(&mut ir);
        let first_mode = &lowered.triggers[0]
            .execute
            .as_ref()
            .expect("triggered modal execute")
            .mode_abilities[0];
        match first_mode.effect.as_ref() {
            Effect::Bounce { target, .. } => assert_eq!(
                target,
                &TargetFilter::TriggeringSource,
                "spell-cast 'it' must remain the triggering spell, not a parent target"
            ),
            other => panic!("expected spell-return mode, got {other:?}"),
        }
    }

    #[test]
    fn modal_siblings_start_from_a_complete_fresh_context() {
        const SCRY_ORACLE: &str = "When you choose to put two or more cards on the bottom of your library while scrying, choose one —\n\
• Exile that many cards from the bottom of your library.\n\
• Draw a card.";
        let mut scry_ir = parse_oracle_ir(SCRY_ORACLE, "Scry Context Witness", &[], &[], &[]);
        let OracleNodeIr::Trigger(TriggerNodeIr::Parsed(trigger)) = &scry_ir.items[0].node else {
            panic!("completed-scry modal must retain parsed trigger IR");
        };
        let Some(TriggerBody::Modal(modal)) = trigger.body.as_ref() else {
            panic!("completed-scry modal must retain its nested mode payload");
        };
        assert!(matches!(
            &modal.modes[0].ability.body.clauses[0].parsed.effect,
            Effect::ExileTop {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::TriggeringScryBottomCount,
                },
                ..
            }
        ));
        assert!(matches!(
            &modal.modes[1].ability.body.clauses[0].parsed.effect,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            }
        ));
        let scry_lowered = lower_oracle_ir(&mut scry_ir);
        assert!(matches!(
            scry_lowered.triggers[0]
                .execute
                .as_ref()
                .expect("completed-scry modal execute")
                .mode_abilities[0]
                .effect
                .as_ref(),
            Effect::ExileTop {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::TriggeringScryBottomCount,
                },
                ..
            }
        ));

        const DAMAGE_ORACLE: &str =
            "Whenever Context Witness deals combat damage to a player, choose one —\n\
• Draw a card.\n\
• Destroy target creature that player controls.";
        let mut damage_ir = parse_oracle_ir(DAMAGE_ORACLE, "Context Witness", &[], &[], &[]);
        let OracleNodeIr::Trigger(TriggerNodeIr::Parsed(trigger)) = &damage_ir.items[0].node else {
            panic!("damage modal must retain parsed trigger IR");
        };
        let Some(TriggerBody::Modal(modal)) = trigger.body.as_ref() else {
            panic!("damage modal must retain nested mode payload");
        };
        let mut opponent_controlled_object_trigger = trigger.clone();
        opponent_controlled_object_trigger.partial_def.valid_target = Some(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::Opponent),
        ));
        assert_eq!(
            modal_relative_player_scope_for_trigger(&opponent_controlled_object_trigger),
            None,
            "an opponent-controlled object is not the damaged player"
        );
        assert!(matches!(
            &modal.modes[0].ability.body.clauses[0].parsed.effect,
            Effect::Draw {
                target: TargetFilter::Controller,
                ..
            }
        ));
        assert!(matches!(
            &modal.modes[1].ability.body.clauses[0].parsed.effect,
            Effect::Destroy {
                target: TargetFilter::Typed(filter),
                ..
            } if filter.controller == Some(ControllerRef::TriggeringPlayer)
        ));
        let damage_lowered = lower_oracle_ir(&mut damage_ir);
        assert!(matches!(
            damage_lowered.triggers[0]
                .execute
                .as_ref()
                .expect("damage modal execute")
                .mode_abilities[1]
                .effect
                .as_ref(),
            Effect::Destroy {
                target: TargetFilter::Typed(filter),
                ..
            } if filter.controller == Some(ControllerRef::TriggeringPlayer)
        ));

        const NONCOMBAT_DAMAGE_ORACLE: &str =
            "Whenever Context Witness deals noncombat damage to an opponent, choose one —\n\
• Draw a card.\n\
• Destroy target creature that player controls.";
        const THRESHOLD_DAMAGE_ORACLE: &str =
            "Whenever Context Witness deals combat 3 or more damage to a player, choose one —\n\
• Draw a card.\n\
• Destroy target creature that player controls.";
        for oracle in [NONCOMBAT_DAMAGE_ORACLE, THRESHOLD_DAMAGE_ORACLE] {
            let mut ir = parse_oracle_ir(oracle, "Context Witness", &[], &[], &[]);
            let OracleNodeIr::Trigger(TriggerNodeIr::Parsed(trigger)) = &ir.items[0].node else {
                panic!("damage modal sibling must retain parsed trigger IR");
            };
            let Some(TriggerBody::Modal(modal)) = trigger.body.as_ref() else {
                panic!("damage modal sibling must retain nested mode payload");
            };
            assert!(matches!(
                &modal.modes[1].ability.body.clauses[0].parsed.effect,
                Effect::Destroy {
                    target: TargetFilter::Typed(filter),
                    ..
                } if filter.controller == Some(ControllerRef::TriggeringPlayer)
            ));
            let lowered = lower_oracle_ir(&mut ir);
            assert!(matches!(
                lowered.triggers[0]
                    .execute
                    .as_ref()
                    .expect("damage modal sibling execute")
                    .mode_abilities[1]
                    .effect
                    .as_ref(),
                Effect::Destroy {
                    target: TargetFilter::Typed(filter),
                    ..
                } if filter.controller == Some(ControllerRef::TriggeringPlayer)
            ));
        }

        const NON_SELF_DAMAGE_ORACLE: &str =
            "Whenever a creature deals combat damage to a player, choose one —\n\
• Draw a card.\n\
• Destroy target creature that player controls.";
        let mut non_self_damage_ir =
            parse_oracle_ir(NON_SELF_DAMAGE_ORACLE, "Context Witness", &[], &[], &[]);
        let OracleNodeIr::Trigger(TriggerNodeIr::Parsed(non_self_trigger)) =
            &non_self_damage_ir.items[0].node
        else {
            panic!("non-self damage modal must retain parsed trigger IR");
        };
        assert!(matches!(
            &non_self_trigger.partial_def.valid_source,
            Some(TargetFilter::Typed(_))
        ));
        assert_eq!(
            modal_relative_player_scope_for_trigger(non_self_trigger),
            None,
            "non-self damage triggers keep their established context"
        );
        let Some(TriggerBody::Modal(non_self_modal)) = non_self_trigger.body.as_ref() else {
            panic!("non-self damage modal must retain nested mode payload");
        };
        assert!(matches!(
            &non_self_modal.modes[1].ability.body.clauses[0].parsed.effect,
            Effect::Destroy {
                target: TargetFilter::Typed(filter),
                ..
            } if filter.controller == Some(ControllerRef::TriggeringPlayer)
        ));
        let non_self_lowered = lower_oracle_ir(&mut non_self_damage_ir);
        assert!(matches!(
            non_self_lowered.triggers[0]
                .execute
                .as_ref()
                .expect("non-self damage modal execute")
                .mode_abilities[1]
                .effect
                .as_ref(),
            Effect::Destroy {
                target: TargetFilter::Typed(filter),
                ..
            } if filter.controller == Some(ControllerRef::TriggeringPlayer)
        ));

        const CAST_ORACLE: &str = "Whenever you cast a spell, choose one —\n\
• Return it to its owner's hand.\n\
• Exile it.";
        let mut cast_ir = parse_oracle_ir(CAST_ORACLE, "Cast Context Witness", &[], &[], &[]);
        let cast_lowered = lower_oracle_ir(&mut cast_ir);
        let cast_modes = &cast_lowered.triggers[0]
            .execute
            .as_ref()
            .expect("spell-cast modal execute")
            .mode_abilities;
        assert!(matches!(
            cast_modes.as_slice(),
            [first, second]
                if matches!(first.effect.as_ref(), Effect::Bounce {
                    target: TargetFilter::TriggeringSource,
                    ..
                }) && matches!(second.effect.as_ref(), Effect::ChangeZone {
                    target: TargetFilter::TriggeringSource,
                    ..
                })
        ));

        const ACTOR_ORACLE: &str = "Choose one —\n\
• You may sacrifice a creature.\n\
• Any opponent may sacrifice a creature of their choice.";
        let mut actor_ir = parse_oracle_ir(ACTOR_ORACLE, "Actor Context Witness", &[], &[], &[]);
        assert!(matches!(
            &actor_ir.items[1].node,
            OracleNodeIr::Spell(ability)
                if matches!(
                    &ability.body.clauses[0].parsed.effect,
                    Effect::Sacrifice {
                        target: TargetFilter::Typed(filter),
                        ..
                    } if filter.controller == Some(ControllerRef::You)
                )
        ));
        assert!(matches!(
            &actor_ir.items[2].node,
            OracleNodeIr::Spell(ability)
                if matches!(
                    &ability.body.clauses[0].parsed.effect,
                    Effect::Sacrifice {
                        target: TargetFilter::Typed(filter),
                        ..
                    } if filter.controller == Some(ControllerRef::Opponent)
                )
        ));
        let actor_lowered = lower_oracle_ir(&mut actor_ir);
        assert!(matches!(
            actor_lowered.abilities.as_slice(),
            [first, second]
                if matches!(first.effect.as_ref(), Effect::Sacrifice {
                    target: TargetFilter::Typed(filter),
                    ..
                } if filter.controller == Some(ControllerRef::You))
                    && matches!(second.effect.as_ref(), Effect::Sacrifice {
                        target: TargetFilter::Typed(filter),
                        ..
                    } if filter.controller == Some(ControllerRef::Opponent))
        ));
    }

    // ---- Final Act (SOC / M3C) — "Choose one or more —" modal spell ----

    const FINAL_ACT_ORACLE: &str = "Choose one or more —\n\
• Destroy all creatures.\n\
• Destroy all planeswalkers.\n\
• Destroy all battles.\n\
• Exile all graveyards.\n\
• Each opponent loses all counters.";

    #[test]
    fn final_act_parses_as_one_or_more_modal_with_five_modes() {
        // CR 700.2 + CR 700.2d: "Choose one or more —" produces a modal with
        // min_choices = 1 and max_choices = mode_count (all five). Each mode
        // lowers to a concrete, supported effect — no Unimplemented fallbacks.
        let parsed = parse_oracle_text(FINAL_ACT_ORACLE, "Final Act", &[], &[], &[]);
        let modal = parsed.modal.as_ref().expect("Final Act is modal");
        assert_eq!(modal.min_choices, 1);
        assert_eq!(modal.max_choices, 5);
        assert_eq!(modal.mode_count, 5);
        assert!(!modal.allow_repeat_modes);
        assert_eq!(parsed.abilities.len(), 5);

        // Mode 1: Destroy all creatures
        assert!(matches!(
            &*parsed.abilities[0].effect,
            Effect::DestroyAll { .. }
        ));
        // Mode 2: Destroy all planeswalkers
        assert!(matches!(
            &*parsed.abilities[1].effect,
            Effect::DestroyAll { .. }
        ));
        // Mode 3: Destroy all battles
        assert!(matches!(
            &*parsed.abilities[2].effect,
            Effect::DestroyAll { .. }
        ));
        // Mode 4: Exile all graveyards (ChangeZoneAll from graveyard to exile)
        assert!(matches!(
            &*parsed.abilities[3].effect,
            Effect::ChangeZoneAll { .. }
        ));
        // Mode 5: Each opponent loses all counters
        assert!(
            matches!(
                &*parsed.abilities[4].effect,
                Effect::LoseAllPlayerCounters { .. }
            ),
            "mode 5 should parse as LoseAllPlayerCounters, got {:?}",
            parsed.abilities[4].effect
        );
    }

    #[test]
    fn pip_boy_modal_that_creature_resolves_to_triggering_source() {
        // CR 608.2k + CR 301.5a: Pip-Boy 3000's "Whenever equipped creature
        // attacks ... • Pick a Perk — Put a +1/+1 counter on that creature."
        // The modal parent is a `GenericEffect` with no target, so binding
        // "that creature" to `ParentTarget` would leave the counter unbound.
        // The trigger subject (`AttachedTo`) must thread through modal mode
        // parsing so anaphora resolve to `TriggeringSource`.
        const PIP_BOY: &str = "Whenever equipped creature attacks, choose one —\n\
• Sort Inventory — Draw a card, then discard a card.\n\
• Pick a Perk — Put a +1/+1 counter on that creature.\n\
• Check Map — Untap up to two target lands.\nEquip {2}";
        let parsed = parse_oracle_text(PIP_BOY, "Pip-Boy 3000", &[], &[], &[]);
        let trigger = parsed.triggers.first().expect("attacks trigger");
        let execute = trigger.execute.as_deref().expect("modal execute");
        let mode2 = &execute.mode_abilities[1];
        match &*mode2.effect {
            Effect::PutCounter { target, .. } => assert_eq!(
                target,
                &TargetFilter::TriggeringSource,
                "mode 2 'that creature' must bind to TriggeringSource, not ParentTarget"
            ),
            other => panic!("expected PutCounter, got {other:?}"),
        }
    }

    // ---- Chooser-prefixed modal headers (CR 700.2e) ----

    #[test]
    fn you_choose_one_modal_parses_as_controller_chooser() {
        // CR 700.2a: "You choose one —" is the controller-chooser alias of a
        // bare `Choose one —`. On HEAD this produces `modal: None`.
        const ORACLE: &str = "You choose one —\n• Draw a card.\n• You gain 3 life.";
        let parsed = parse_oracle_text(ORACLE, "Test You Choose", &[], &[], &[]);
        let modal = parsed.modal.as_ref().expect("should parse as modal");
        assert_eq!(modal.chooser, PlayerFilter::Controller);
        assert_eq!((modal.min_choices, modal.max_choices), (1, 1));
        assert_eq!(parsed.abilities.len(), 2);
        for ability in &parsed.abilities {
            assert!(
                !matches!(*ability.effect, Effect::Unimplemented { .. }),
                "mode should lower to a concrete effect: {:?}",
                ability.effect
            );
        }
    }

    #[test]
    fn an_opponent_chooses_one_modal() {
        // CR 700.2e: "An opponent chooses one —" routes the mode choice to the
        // opponent. On HEAD this produces `modal: None`.
        const ORACLE: &str = "An opponent chooses one —\n• Draw a card.\n• You gain 3 life.";
        let parsed = parse_oracle_text(ORACLE, "Test Opponent Choose", &[], &[], &[]);
        let modal = parsed.modal.as_ref().expect("should parse as modal");
        assert_eq!(modal.chooser, PlayerFilter::Opponent);
        assert_eq!((modal.min_choices, modal.max_choices), (1, 1));
        assert_eq!(modal.mode_count, 2);
        assert_eq!(parsed.abilities.len(), 2);
    }

    #[test]
    fn an_opponent_chooses_two_modal() {
        // The shared count recognizer still resolves the count on the
        // post-prefix remainder: "an opponent chooses two —" → (2, 2).
        const ORACLE: &str = "An opponent chooses two —\n\
• Draw a card.\n• You gain 3 life.\n• You lose 3 life.";
        let parsed = parse_oracle_text(ORACLE, "Test Opponent Choose Two", &[], &[], &[]);
        let modal = parsed.modal.as_ref().expect("should parse as modal");
        assert_eq!(modal.chooser, PlayerFilter::Opponent);
        assert_eq!((modal.min_choices, modal.max_choices), (2, 2));
        assert_eq!(modal.mode_count, 3);
    }

    #[test]
    fn target_opponent_chooses_stays_unhandled() {
        // DEFERRED (plan 03): "Target opponent chooses one —" needs a real
        // `TargetRef::Player` declared in the casting flow before the CR
        // 601.2b mode choice. Plan 03 adds no `target opponent chooses` arm —
        // the card keeps `modal: None`. Regression guard, not a HEAD-failing
        // test.
        const ORACLE: &str = "Target opponent chooses one —\n• Draw a card.\n• You gain 3 life.";
        let parsed = parse_oracle_text(ORACLE, "Test Target Opponent", &[], &[], &[]);
        assert!(
            parsed.modal.is_none(),
            "targeted-chooser modal is deferred and must stay unhandled"
        );
    }

    #[test]
    fn each_opponent_chooses_stays_unhandled() {
        // DEFERRED (plan 03): "Each opponent chooses one —" has one
        // independent chooser per opponent — a single-`PlayerId` chooser
        // cannot represent it. Plan 03 adds no `each opponent chooses` arm.
        const ORACLE: &str = "Each opponent chooses one —\n• Draw a card.\n• You gain 3 life.";
        let parsed = parse_oracle_text(ORACLE, "Test Each Opponent", &[], &[], &[]);
        assert!(
            parsed.modal.is_none(),
            "each-opponent-chooser modal is deferred and must stay unhandled"
        );
    }

    #[test]
    fn chooser_prefix_without_bullets_is_not_modal() {
        // Biggest Risk mitigation: a non-bulleted sentence containing
        // "you choose …" must NOT be misclassified as a modal block —
        // `parse_oracle_block` gates on a non-empty bullet list.
        const ORACLE: &str =
            "When this creature enters, you choose a card in your hand and discard it.";
        let parsed = parse_oracle_text(ORACLE, "Test No Bullets", &[], &[], &[]);
        assert!(
            parsed.modal.is_none(),
            "a chooser clause with no bulleted modes must not parse as modal"
        );
    }

    #[test]
    fn parse_modal_chooser_prefix_recognizes_both_arms() {
        assert_eq!(
            parse_modal_chooser_prefix("you choose one —").map(|(_, c)| c),
            Ok(PlayerFilter::Controller)
        );
        assert_eq!(
            parse_modal_chooser_prefix("an opponent chooses two —").map(|(_, c)| c),
            Ok(PlayerFilter::Opponent)
        );
        // Deferred forms are not recognized.
        assert!(parse_modal_chooser_prefix("target opponent chooses one —").is_err());
        assert!(parse_modal_chooser_prefix("each opponent chooses one —").is_err());
    }

    #[test]
    fn final_act_mode5_is_player_scoped_to_each_opponent() {
        // CR 608.2: "Each opponent loses all counters" — the outer
        // `player_scope = Opponent` drives per-opponent iteration; the inner
        // target is `TargetFilter::Controller` so the iterating player is
        // addressed.
        use crate::types::ability::PlayerFilter;
        let parsed = parse_oracle_text(FINAL_ACT_ORACLE, "Final Act", &[], &[], &[]);
        let mode5 = &parsed.abilities[4];
        assert_eq!(mode5.player_scope, Some(PlayerFilter::Opponent));
        assert!(matches!(
            &*mode5.effect,
            Effect::LoseAllPlayerCounters {
                target: TargetFilter::Controller,
            }
        ));
    }

    // --- Caesar, Legion's Emperor (issue #2857): reflexive optional-cost
    // gated modal trigger ---

    const CAESAR_ORACLE: &str = "Whenever you attack, you may sacrifice another creature. When you do, choose two —\n\
        • Create two 1/1 red and white Soldier creature tokens with haste that are tapped and attacking.\n\
        • You draw a card and you lose 1 life.\n\
        • Caesar deals damage equal to the number of creature tokens you control to target opponent.";

    #[test]
    fn match_when_you_do_absorbs_trailing_comma() {
        // CR 603.12: the reflexive connector combinator consumes "when you do"
        // and an optional trailing ", ".
        let (rest, ()) =
            nom_condition::match_when_you_do("when you do, choose two").expect("matches connector");
        assert_eq!(rest, "choose two");
        let (rest, ()) = nom_condition::match_when_you_do("when you do").expect("matches bare");
        assert_eq!(rest, "");
        assert!(nom_condition::match_when_you_do("if you do").is_err());
    }

    #[test]
    fn split_reflexive_optional_cost_extracts_trigger_and_cost() {
        // CR 603.12 + CR 700.2b: Caesar's trigger header splits into the bare
        // attack trigger and the sentence-cased sacrifice cost; the "you may "
        // marker and the trailing ". When you do" connector are stripped.
        let (trigger, cost) = split_reflexive_optional_cost(
            "Whenever you attack, you may sacrifice another creature. When you do",
        )
        .expect("Caesar's reflexive header must split");
        assert_eq!(trigger, "Whenever you attack");
        assert_eq!(cost, "Sacrifice another creature");
    }

    #[test]
    fn split_reflexive_optional_cost_rejects_plain_triggered_modal() {
        // Pip-Boy 3000's trigger has no "you may" optional cost nor a
        // "when you do" reflexive connector — it stays a plain triggered modal.
        assert_eq!(
            split_reflexive_optional_cost("Whenever equipped creature attacks"),
            None
        );
        // A "you may" with no reflexive connector is not a gated modal header.
        assert_eq!(
            split_reflexive_optional_cost("Whenever you attack, you may draw a card"),
            None
        );
    }

    /// CR 603.12: the classifier answers on the reflexive CONNECTOR, so the
    /// `"you may "` marker only chooses between the two parent shapes.
    ///
    /// Table-driven on purpose: the marker and the connector are independent
    /// axes, and the shipped defect was exactly one cell of this table — a
    /// connector with no marker — being read as "no reflexive at all".
    #[test]
    fn classify_reflexive_modal_parent_keys_on_the_connector_not_the_marker() {
        let rows: &[(&str, Option<ReflexiveModalParent>, &str)] = &[
            // Marker + connector: Caesar. The instruction leaves `trigger_line`
            // because a resolution payment is not something the trigger parser
            // can lower on its own.
            (
                "Whenever you attack, you may sacrifice another creature. When you do",
                Some(ReflexiveModalParent::MayPay(
                    "Sacrifice another creature".to_string(),
                )),
                "Whenever you attack",
            ),
            // Connector, NO marker: Cemetery Desecrator. The instruction stays
            // in `trigger_line`, but its connector is removed before the
            // ordinary trigger parser lowers the mandatory parent chain.
            (
                "When this creature enters or dies, exile another card from a graveyard. When you do",
                Some(ReflexiveModalParent::Mandatory),
                "When this creature enters or dies, exile another card from a graveyard",
            ),
            // Dialogue Tree is a sorcery, not a triggered parent. Its terminal
            // connector must stay intact so this targeted reflexive repair does
            // not alter the non-triggered modal route.
            (
                "Scry 1. When you do",
                None,
                "Scry 1. When you do",
            ),
            // Neither: Pip-Boy 3000 stays a plain triggered modal.
            (
                "Whenever equipped creature attacks",
                None,
                "Whenever equipped creature attacks",
            ),
            // Marker, NO connector: a plain optional effect, not a reflexive.
            (
                "Whenever you attack, you may draw a card",
                None,
                "Whenever you attack, you may draw a card",
            ),
        ];
        for (line, expected_parent, expected_trigger) in rows {
            let (trigger, parent) = classify_reflexive_modal_parent(line.to_string());
            assert_eq!(&parent, expected_parent, "parent for {line:?}");
            assert_eq!(&trigger.as_str(), expected_trigger, "trigger for {line:?}");
        }
    }

    /// CR 603.12 + CR 608.2c: a mandatory instruction printed before the mode
    /// list is kept and the modal becomes its reflexive body — the
    /// same shape Caesar's optional parent produces, minus the decline.
    ///
    /// Guards the class, not the card: `Mandatory` carries no card-specific
    /// text, so any printed instruction the trigger parser can lower reaches
    /// this shape.
    #[test]
    fn a_mandatory_parent_keeps_its_instruction_under_the_mode_list() {
        let parsed = parse_oracle_text(
            "When this creature enters, exile another card from a graveyard. When you do, choose one —\n• Draw a card.\n• You gain 2 life.",
            "Class Probe",
            &[],
            &["Creature".to_string()],
            &[],
        );
        let execute = parsed
            .triggers
            .first()
            .and_then(|t| t.execute.as_ref())
            .expect("the enters trigger must carry an execute");
        assert!(
            matches!(*execute.effect, Effect::ChangeZone { .. }),
            "the printed instruction must survive as the parent effect, got {:?}",
            execute.effect
        );
        assert!(
            !execute.optional,
            "a mandatory instruction is not an offer and must not be marked optional"
        );
        let sub = execute
            .sub_ability
            .as_ref()
            .expect("the mode list must hang off the instruction as its reflexive body");
        assert_eq!(sub.condition, Some(AbilityCondition::WhenYouDo));
        assert_eq!(sub.mode_abilities.len(), 2, "both modes must survive");
    }

    /// CR 603.12: the connector may be followed by an intervening condition
    /// before the mode list ("When you do, if you control five or more …,
    /// choose one —"). The modal header split then leaves the trigger line
    /// ending on the bare connector, which is the second surface this class
    /// takes — The Cobra King, whose Cobra Coil token was dropped the same way
    /// Cemetery Desecrator's exile was.
    ///
    /// The guard must be retained alongside the marker, so the runtime checks
    /// it before it creates the reflexive modal trigger.
    #[test]
    fn a_mandatory_parent_survives_a_condition_between_connector_and_modes() {
        let parsed = parse_oracle_text(
            "At the beginning of each player's upkeep, create a 1/1 blue Serpent creature token named Cobra Coil. When you do, if you control five or more Snakes and/or Serpents, choose one —\n• Strike first — Target Snake or Serpent you control fights target creature an opponent controls.\n• Strike hard — Put a +1/+1 counter on each Snake and Serpent you control.",
            "The Cobra King",
            &[],
            &["Legendary".to_string(), "Creature".to_string()],
            &["Snake".to_string()],
        );
        let execute = parsed
            .triggers
            .first()
            .and_then(|t| t.execute.as_ref())
            .expect("the upkeep trigger must carry an execute");
        assert!(
            matches!(*execute.effect, Effect::Token { .. }),
            "the printed token instruction must survive as the parent effect, got {:?}",
            execute.effect
        );
        let sub = execute
            .sub_ability
            .as_ref()
            .expect("the mode list must hang off the instruction as its reflexive body");
        let Some(AbilityCondition::And { conditions }) = sub.condition.as_ref() else {
            panic!(
                "the reflexive connector and header guard must form a flat conjunction, got {:?}",
                sub.condition
            );
        };
        assert!(
            conditions
                .iter()
                .any(|condition| matches!(condition, AbilityCondition::WhenYouDo)),
            "the conjunction must retain the reflexive creation marker"
        );
        assert!(
            conditions.iter().any(|condition| matches!(
                condition,
                AbilityCondition::QuantityCheck {
                    comparator: crate::types::ability::Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: 5 },
                    ..
                }
            )),
            "the conjunction must retain Cobra King's five-or-more threshold"
        );
        assert_eq!(sub.mode_abilities.len(), 2, "both modes must survive");
    }

    /// An unmodeled intervening-if guard is not equivalent to an absent guard.
    /// Keep this syntactically modal reflexive form explicitly unsupported
    /// rather than lowering it as an unconditional `WhenYouDo` connector.
    #[test]
    fn unmodeled_reflexive_modal_guard_stays_unimplemented() {
        let parsed = parse_oracle_text(
            "When this creature enters, draw a card. When you do, if the moon is full, choose one —\n• Draw a card.\n• You gain 2 life.",
            "Reflexive Guard Probe",
            &[],
            &["Creature".to_string()],
            &[],
        );
        let execute = parsed
            .triggers
            .first()
            .and_then(|trigger| trigger.execute.as_ref())
            .expect("the trigger must reach the reflexive modal lowering path");
        let Effect::Unimplemented { name, description } = execute.effect.as_ref() else {
            panic!(
                "an unmodeled reflexive guard must not become a bare WhenYouDo modal: {execute:?}"
            );
        };
        assert_eq!(name, "modal_reflexive_condition");
        assert!(
            description
                .as_deref()
                .is_some_and(|fragment| fragment.contains("if the moon is full")), // allow-noncombinator: assertion over diagnostic output, not parsing dispatch
            "the unsupported effect must retain the unmodeled guard fragment"
        );
        assert!(
            execute.sub_ability.is_none(),
            "the parser must not attach an unconditional modal beneath the parent"
        );
    }

    /// CR 706.3b: result-table rows belong to the mandatory printed die-roll
    /// parent, even when its CR 603.12 reflexive body is a modal marker.
    #[test]
    fn mandatory_roll_die_parent_retains_its_result_table() {
        let parsed = parse_oracle_text(
            "When this creature enters, roll a d20. When you do, choose one —\n• Draw a card.\n• You gain 2 life.\n1—10 | Draw a card.\n11—20 | You gain 2 life.",
            "Roll Parent Probe",
            &[],
            &["Creature".to_string()],
            &[],
        );
        let execute = parsed
            .triggers
            .first()
            .and_then(|trigger| trigger.execute.as_ref())
            .expect("the enters trigger must carry its mandatory parent");
        let Effect::RollDie { results, .. } = execute.effect.as_ref() else {
            panic!(
                "the printed roll must remain the parent effect, got {:?}",
                execute.effect
            );
        };
        assert_eq!(
            results.len(),
            2,
            "the parent roll must retain both immediately following result rows"
        );
        assert_eq!(
            results
                .iter()
                .map(|branch| (branch.min, branch.max))
                .collect::<Vec<_>>(),
            vec![(1, 10), (11, 20)],
            "the result ranges must remain attached to the printed parent roll"
        );
        assert_eq!(
            execute
                .sub_ability
                .as_ref()
                .and_then(|sub| sub.condition.clone()),
            Some(AbilityCondition::WhenYouDo),
            "the mode list remains the parent roll's reflexive body"
        );
    }

    #[test]
    fn caesar_lowers_to_reflexive_gated_modal() {
        // CR 603.12 + CR 700.2b: Caesar's attack trigger must lower to an
        // `Effect::Sacrifice { optional }` whose `WhenYouDo` sub_ability carries
        // the choose-two modal with three modes — NOT a bare modal attached
        // directly to the trigger (which would fire the modes unconditionally).
        let parsed = parse_oracle_text(
            CAESAR_ORACLE,
            "Caesar, Legion's Emperor",
            &[],
            &["Legendary".to_string(), "Creature".to_string()],
            &["Human".to_string(), "Soldier".to_string()],
        );
        let trigger = parsed
            .triggers
            .first()
            .expect("Caesar has an attack trigger");
        let execute = trigger
            .execute
            .as_deref()
            .expect("attack trigger has an execute chain");

        assert!(
            matches!(&*execute.effect, Effect::Sacrifice { .. }),
            "the attack trigger executes an optional Sacrifice, got {:?}",
            execute.effect
        );
        assert!(
            execute.optional,
            "the sacrifice is optional ('you may'), not a mandatory PayCost gate"
        );

        let modal_sub = execute
            .sub_ability
            .as_deref()
            .expect("the sacrifice has a WhenYouDo modal sub-ability");
        assert_eq!(
            modal_sub.condition,
            Some(AbilityCondition::WhenYouDo),
            "the modal is gated on WhenYouDo so it resolves only after the sacrifice"
        );
        let modal = modal_sub
            .modal
            .as_ref()
            .expect("the WhenYouDo sub carries the modal choice");
        assert_eq!(modal.mode_count, 3, "choose-two over three modes");
        assert_eq!(modal.min_choices, 2);
        assert_eq!(modal.max_choices, 2);
        assert_eq!(
            modal_sub.mode_abilities.len(),
            3,
            "one AbilityDefinition per mode"
        );
    }

    #[test]
    fn caesar_reflexive_modal_is_native_before_lowering() {
        let mut ir = parse_oracle_ir(
            CAESAR_ORACLE,
            "Caesar, Legion's Emperor",
            &[],
            &["Legendary".to_string(), "Creature".to_string()],
            &["Human".to_string(), "Soldier".to_string()],
        );
        let [item] = ir.items.as_slice() else {
            panic!("Caesar's block must remain one nested trigger document item");
        };
        let OracleNodeIr::Trigger(TriggerNodeIr::Parsed(trigger)) = &item.node else {
            panic!("Caesar must not escape through a pre-lowered trigger node");
        };
        assert_eq!(item.source.span().first_line, 0);
        assert_eq!(
            item.source.fragment(),
            Some("Whenever you attack, you may sacrifice another creature. When you do, choose two —")
        );
        let Some(TriggerBody::Reflexive(reflexive)) = trigger.body.as_ref() else {
            panic!("Caesar must retain its native reflexive-payment trigger body");
        };
        assert_eq!(
            reflexive.connector,
            ReflexiveConnector::Condition(AbilityCondition::WhenYouDo),
            "Caesar's native IR must retain its printed reflexive connector"
        );
        let modal = reflexive
            .modal
            .as_ref()
            .expect("Caesar's reflexive payment owns the native modal payload");
        assert_eq!(
            (
                modal.choice.min_choices,
                modal.choice.max_choices,
                modal.choice.mode_count
            ),
            (2, 2, 3),
            "Caesar preserves its choose-two-of-three gate before lowering"
        );
        assert_eq!(
            modal
                .modes
                .iter()
                .map(|mode| (mode.source_line, mode.source_text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (Some(1), "• Create two 1/1 red and white Soldier creature tokens with haste that are tapped and attacking."),
                (Some(2), "• You draw a card and you lose 1 life."),
                (Some(3), "• ~ deals damage equal to the number of creature tokens you control to target opponent."),
            ],
            "Caesar's bullet provenance stays nested under the sole trigger item"
        );
        assert!(
            modal.modes.iter().all(|mode| !matches!(
                &mode.ability.body.clauses[0].parsed.effect,
                Effect::Unimplemented { .. }
            )),
            "every native Caesar mode must remain lowerable"
        );

        let lowered = lower_oracle_ir(&mut ir);
        assert!(
            lowered.abilities.is_empty(),
            "nested Caesar bullets must not become standalone spell abilities"
        );
        let payment = lowered.triggers[0]
            .execute
            .as_deref()
            .expect("Caesar trigger has its optional payment");
        assert!(payment.optional, "Caesar's sacrifice payment is optional");
        assert!(matches!(payment.effect.as_ref(), Effect::Sacrifice { .. }));
        let gated_modal = payment
            .sub_ability
            .as_deref()
            .expect("payment must gate the modal under its result");
        assert_eq!(gated_modal.condition, Some(AbilityCondition::WhenYouDo));
        assert!(matches!(
            gated_modal.mode_abilities.as_slice(),
            [first, second, third]
                if matches!(first.effect.as_ref(), Effect::Token { .. })
                    && matches!(second.effect.as_ref(), Effect::Draw { .. })
                    && matches!(third.effect.as_ref(), Effect::DealDamage { .. })
        ));
    }

    // ---- Vincent's Limit Break (FIN) — Tiered shared-effect chosen-P/T ----

    const VINCENTS_ORACLE: &str = "Tiered (Choose one additional cost.)\n\
        Until end of turn, target creature you control gains \"When this creature dies, return it to the battlefield tapped under its owner's control\" and has the chosen base power and toughness.\n\
        \u{2022} Galian Beast \u{2014} {0} \u{2014} 3/2.\n\
        \u{2022} Death Gigas \u{2014} {1} \u{2014} 5/2.\n\
        \u{2022} Hellmasker \u{2014} {3} \u{2014} 7/2.";

    /// Each Tiered mode lowers to `GenericEffect { static_abilities: [one
    /// continuous grant] }`; return that grant's layer-7b modifications.
    fn mode_modifications(
        ability: &AbilityDefinition,
    ) -> &[crate::types::ability::ContinuousModification] {
        match ability.effect.as_ref() {
            Effect::GenericEffect {
                static_abilities, ..
            } => {
                &static_abilities
                    .first()
                    .expect("mode has one static grant")
                    .modifications
            }
            other => panic!("mode must lower to a GenericEffect grant, got {other:?}"),
        }
    }

    /// A1–A5: the shared-effect Tiered arm distributes the chosen base P/T into
    /// every mode and lowers each to a full effect (no `Unimplemented`, no
    /// dropped `SetPower`/`SetToughness`).
    #[test]
    fn vincents_limit_break_tiered_shared_pt_distributes_set_pt() {
        use crate::types::ability::ContinuousModification;
        use crate::types::mana::ManaCost;

        let parsed = parse_oracle_text(
            VINCENTS_ORACLE,
            "Vincent's Limit Break",
            &[],
            &["Instant".to_string()],
            &[],
        );

        // A1: Tiered modal — choose exactly one of three modes with the per-mode
        // additional costs {0}/{1}/{3} (CR 702.183a). Revert-red: pre-fix modal==None.
        let modal = parsed
            .modal
            .as_ref()
            .expect("Tiered shared-effect block must parse as modal");
        assert_eq!(modal.min_choices, 1);
        assert_eq!(modal.max_choices, 1);
        assert_eq!(modal.mode_count, 3);
        assert_eq!(
            modal.mode_costs,
            vec![ManaCost::zero(), ManaCost::generic(1), ManaCost::generic(3)]
        );
        // Tier flavor names survive verbatim as mode descriptions (they are
        // labels on the bullets, not tokens/effects).
        assert_eq!(
            modal.mode_descriptions,
            vec![
                "Galian Beast \u{2014} {0} \u{2014} 3/2.",
                "Death Gigas \u{2014} {1} \u{2014} 5/2.",
                "Hellmasker \u{2014} {3} \u{2014} 7/2.",
            ]
        );

        // A2: one full effect per mode, zero Unimplemented. Revert-red: pre-fix the
        // 3 bullets fall through to standalone `Effect::Unimplemented`.
        assert_eq!(parsed.abilities.len(), 3, "one lowered ability per tier");
        assert!(
            parsed
                .abilities
                .iter()
                .all(|a| !matches!(a.effect.as_ref(), Effect::Unimplemented { .. })),
            "no mode may be Unimplemented"
        );

        // A3: CORE silent-drop fix — each mode sets its tier's base P/T at layer 7b
        // (CR 613.4b). Revert-red: pre-fix the "the chosen base power and toughness"
        // anaphor produced NO SetPower anywhere. Reach-guard: paired with A2.
        for (i, (p, t)) in [(3, 2), (5, 2), (7, 2)].iter().enumerate() {
            let mods = mode_modifications(&parsed.abilities[i]);
            assert!(
                mods.contains(&ContinuousModification::SetPower { value: *p }),
                "mode {i} must set power {p}: {mods:?}"
            );
            assert!(
                mods.contains(&ContinuousModification::SetToughness { value: *t }),
                "mode {i} must set toughness {t}: {mods:?}"
            );
        }

        // A4: wrong-tier hostile — Galian (mode 0) must carry ONLY its own power.
        let mode0 = mode_modifications(&parsed.abilities[0]);
        assert!(!mode0.contains(&ContinuousModification::SetPower { value: 5 }));
        assert!(!mode0.contains(&ContinuousModification::SetPower { value: 7 }));

        // A5: keep-green — the granted "When this creature dies, return it ...
        // tapped" trigger survives the distribution on every mode.
        for (i, a) in parsed.abilities.iter().enumerate() {
            let mods = mode_modifications(a);
            assert!(
                mods.iter()
                    .any(|m| matches!(m, ContinuousModification::GrantTrigger { .. })),
                "mode {i} must retain the dies-return GrantTrigger: {mods:?}"
            );
        }
    }

    /// A6: anaphor gate — a standard Tiered spell (bullets carry their own
    /// effects, no shared effect line, no "the chosen base power and toughness")
    /// must NOT be hijacked by the new arm; the generic Tiered path handles it.
    #[test]
    fn standard_tiered_not_hijacked_by_shared_pt_arm() {
        let text = "Tiered (Choose one additional cost.)\n\
            \u{2022} Cure \u{2014} {0} \u{2014} Target permanent gains hexproof and indestructible until end of turn.\n\
            \u{2022} Cura \u{2014} {1} \u{2014} Target permanent gains hexproof and indestructible until end of turn. You gain 3 life.\n\
            \u{2022} Curaga \u{2014} {3}{W} \u{2014} Permanents you control gain hexproof and indestructible until end of turn. You gain 6 life.";
        let parsed = parse_oracle_text(
            text,
            "Restoration Magic",
            &[],
            &["Instant".to_string()],
            &[],
        );
        let modal = parsed
            .modal
            .as_ref()
            .expect("standard Tiered still parses as modal");
        assert_eq!(modal.mode_count, 3);
        assert_eq!(modal.mode_costs.len(), 3);
        assert!(
            parsed
                .abilities
                .iter()
                .all(|a| !matches!(a.effect.as_ref(), Effect::Unimplemented { .. })),
            "standard Tiered modes must be unaffected by the shared-effect arm"
        );
    }

    // ---- #7031 — modal mode-body subject filter (`mode_anaphor_subject`) ----

    fn chain_has_unimplemented(ability: &AbilityDefinition) -> bool {
        matches!(*ability.effect, Effect::Unimplemented { .. })
            || ability
                .sub_ability
                .as_ref()
                .is_some_and(|s| chain_has_unimplemented(s))
    }

    const SAURON_DINO_DEVOTEE_ORACLE: &str = "Flying\nWhenever Sauron enters or attacks, choose one —\n• Cure Cancer — You gain 3 life.\n• Turn People into Dinosaurs — Put a saurian counter on another target creature. It's a green Dinosaur with base power and toughness 5/5 for as long as it has a saurian counter on it.";

    /// SHAPE (R8, #7031): Sauron, Dino Devotee's mode-2 second sentence
    /// ("It's a green Dinosaur with base power and toughness 5/5 for as long
    /// as it has a saurian counter on it") lowers to the full animation
    /// payload bound to the MODE'S TARGET — the CR 608.2c nearest antecedent
    /// introduced by the mode's own first sentence. Revert-fail: with the
    /// mode-body subject filter reverted, the leaked `SelfRef` subject makes
    /// the contracted-copula honest-bind gate decline and the clause falls to
    /// `Effect::Unimplemented`, failing both the zero-Unimplemented
    /// reach-guard and the modification-set equality.
    #[test]
    fn sauron_dino_devotee_mode_body_animation_binds_parent_target() {
        use crate::types::ability::{ContinuousModification, FilterProp, TypeFilter};
        use crate::types::card_type::{CoreType, SubtypeSet};
        use crate::types::counter::{CounterMatch, CounterType};
        use crate::types::mana::ManaColor;
        use crate::types::Duration;

        let parsed = parse_oracle_text(
            SAURON_DINO_DEVOTEE_ORACLE,
            "Sauron, Dino Devotee",
            &[],
            &[],
            &[],
        );
        let trigger = parsed
            .triggers
            .first()
            .expect("enters-or-attacks trigger present");
        let execute = trigger.execute.as_deref().expect("modal execute");
        assert_eq!(execute.mode_abilities.len(), 2, "two modes");

        // Zero-Unimplemented reach-guard: makes every negative below
        // non-vacuous (an Unimplemented chain would short-circuit them).
        for (i, mode) in execute.mode_abilities.iter().enumerate() {
            assert!(
                !chain_has_unimplemented(mode),
                "mode {i} must lower with zero Unimplemented: {mode:?}"
            );
        }

        // Mode-2 head: the counter placement that introduces the antecedent.
        let mode2 = &execute.mode_abilities[1];
        match mode2.effect.as_ref() {
            Effect::PutCounter {
                counter_type,
                target: TargetFilter::Typed(filter),
                ..
            } => {
                assert_eq!(counter_type, &CounterType::Generic("saurian".to_string()));
                assert_eq!(filter.type_filters, vec![TypeFilter::Creature]);
                assert!(
                    filter.properties.contains(&FilterProp::Another),
                    "'another target creature' keeps the Another property"
                );
            }
            other => panic!("mode 2 head must be PutCounter on a typed target, got {other:?}"),
        }

        // Mode-2 second sentence: the restored animation payload.
        let sub = mode2
            .sub_ability
            .as_deref()
            .expect("mode 2 second sentence present");
        // CR 611.2b: the peeled `for as long as` duration survives on the
        // sub-ability wrapper, exactly where the pre-fix export carried it.
        let expected_condition = StaticCondition::RecipientHasCounters {
            counters: CounterMatch::OfType(CounterType::Generic("saurian".to_string())),
            minimum: 1,
            maximum: None,
        };
        assert_eq!(
            sub.duration,
            Some(Duration::ForAsLongAs {
                condition: expected_condition
            }),
            "wrapper duration must be ForAsLongAs{{RecipientHasCounters saurian >= 1}}"
        );
        match sub.effect.as_ref() {
            Effect::GenericEffect {
                static_abilities,
                target,
                ..
            } => {
                assert_eq!(
                    target,
                    &Some(TargetFilter::ParentTarget),
                    "the animation must bind the MODE'S TARGET (CR 608.2c)"
                );
                let grant = static_abilities.first().expect("one continuous grant");
                assert_eq!(
                    grant.affected,
                    Some(TargetFilter::ParentTarget),
                    "affected must be the mode's target, never the trigger source"
                );
                // CR 613.4b (base P/T, Layer 7b) + CR 613.1e (color, Layer 5) +
                // CR 613.1d (type, Layer 4) + CR 205.1a (subtype replacement:
                // RemoveAllSubtypes precedes the granted subtype).
                assert_eq!(
                    grant.modifications,
                    vec![
                        ContinuousModification::SetPower { value: 5 },
                        ContinuousModification::SetToughness { value: 5 },
                        ContinuousModification::SetColor {
                            colors: vec![ManaColor::Green]
                        },
                        ContinuousModification::AddType {
                            core_type: CoreType::Creature
                        },
                        ContinuousModification::RemoveAllSubtypes {
                            set: SubtypeSet::Creature
                        },
                        ContinuousModification::AddSubtype {
                            subtype: "Dinosaur".to_string()
                        },
                    ],
                    "the exact v0.35.2 animation payload must be restored"
                );
            }
            other => panic!("mode 2 second sentence must be GenericEffect, got {other:?}"),
        }
    }

    const DISCIPLE_OF_PERDITION_ORACLE: &str = "When this creature dies, choose one. If you have exactly 13 life, you may choose both instead.\n• You draw a card and you lose 1 life.\n• Exile target opponent's graveyard. That player loses 1 life.";

    /// SHAPE (R8b, #7031 second discriminating card): Disciple of Perdition's
    /// mode-2 "That player loses 1 life" binds to the TARGETED OPPONENT
    /// (`ParentTargetController` — the CR 608.2c anaphor to the player target
    /// chosen earlier in the same mode), restoring the verified v0.35.2
    /// binding. Revert-fail: with the filter reverted the leaked trigger
    /// subject flips the "that player" arm to `TriggeringPlayer` — the silent
    /// misbind #6811 introduced (verified in the pre-fix export).
    #[test]
    fn disciple_of_perdition_that_player_binds_to_targeted_opponent() {
        let parsed = parse_oracle_text(
            DISCIPLE_OF_PERDITION_ORACLE,
            "Disciple of Perdition",
            &[],
            &[],
            &[],
        );
        let trigger = parsed.triggers.first().expect("dies trigger present");
        let execute = trigger.execute.as_deref().expect("modal execute");
        assert_eq!(execute.mode_abilities.len(), 2, "two modes");
        // Zero-Unimplemented reach-guard for the binding assertion below.
        for (i, mode) in execute.mode_abilities.iter().enumerate() {
            assert!(
                !chain_has_unimplemented(mode),
                "mode {i} must lower with zero Unimplemented: {mode:?}"
            );
        }

        let mode2 = &execute.mode_abilities[1];
        // Reach-guard: the head is the graveyard exile that introduces the
        // player-target antecedent.
        assert!(
            matches!(mode2.effect.as_ref(), Effect::ChangeZoneAll { .. }),
            "mode 2 head must be the graveyard exile, got {:?}",
            mode2.effect
        );
        let sub = mode2
            .sub_ability
            .as_deref()
            .expect("mode 2 second sentence present");
        match sub.effect.as_ref() {
            Effect::LoseLife { target, .. } => {
                assert_eq!(
                    target,
                    &Some(TargetFilter::ParentTargetController),
                    "'That player' must bind to the targeted opponent \
                     (ParentTargetController), not TriggeringPlayer"
                );
            }
            other => panic!("mode 2 second sentence must be LoseLife, got {other:?}"),
        }
    }

    const BLIZZARD_SPECTER_ORACLE: &str = "Flying\nWhenever this creature deals combat damage to a player, choose one —\n• That player returns a permanent they control to its owner's hand.\n• That player discards a card.";

    /// SHAPE (R8b negative sibling): Blizzard Specter's "That player" modes
    /// KEEP their `TriggeringPlayer` binding — the DamageDone trigger scope
    /// (`modal_relative_player_scope_for_trigger`; CR 608.2c back-reference to
    /// the damaged player established by the trigger event) is re-seeded per
    /// mode and outranks the cleared subject in the "that player" rung ladder.
    /// This proves the subject filter clears ONLY the subject axis, not the
    /// trigger-established player scope.
    #[test]
    fn blizzard_specter_that_player_keeps_triggering_player_scope() {
        let parsed = parse_oracle_text(BLIZZARD_SPECTER_ORACLE, "Blizzard Specter", &[], &[], &[]);
        let trigger = parsed
            .triggers
            .first()
            .expect("combat-damage trigger present");
        let execute = trigger.execute.as_deref().expect("modal execute");
        assert_eq!(execute.mode_abilities.len(), 2, "two modes");
        // Zero-Unimplemented reach-guard.
        for (i, mode) in execute.mode_abilities.iter().enumerate() {
            assert!(
                !chain_has_unimplemented(mode),
                "mode {i} must lower with zero Unimplemented: {mode:?}"
            );
        }

        // Mode 1: "That player returns a permanent they control ..." — the
        // bounce is scoped to the damaged player's permanents.
        match execute.mode_abilities[0].effect.as_ref() {
            Effect::Bounce {
                target: TargetFilter::Typed(filter),
                ..
            } => {
                assert_eq!(
                    filter.controller,
                    Some(ControllerRef::TriggeringPlayer),
                    "mode 1 'that player' must stay the damaged player"
                );
            }
            other => panic!("mode 1 must be Bounce of a typed permanent, got {other:?}"),
        }
        // Mode 2: "That player discards a card."
        match execute.mode_abilities[1].effect.as_ref() {
            Effect::Discard { target, .. } => {
                assert_eq!(
                    target,
                    &TargetFilter::TriggeringPlayer,
                    "mode 2 'that player' must stay the damaged player"
                );
            }
            other => panic!("mode 2 must be Discard, got {other:?}"),
        }
    }

    // R7 — `mode_anaphor_subject` building-block arms. The inline `"; or"`
    // modal form funnels through the same `parse_modal_mode_irs` seam as the
    // bullet form, so these arms exercise the filter at its production entry.

    fn lower_inline_modes(body: &str, ctx: &ParseContext) -> Vec<AbilityDefinition> {
        let modal = try_parse_inline_modal_ir(body, ctx).expect("inline modal must parse");
        modal
            .modes
            .iter()
            .map(|mode| lower_ability_ir(&mode.ability))
            .collect()
    }

    /// Extract the single continuous grant's affected filter of a
    /// `GenericEffect` chain node.
    fn generic_effect_affected(ability: &AbilityDefinition) -> TargetFilter {
        match ability.effect.as_ref() {
            Effect::GenericEffect {
                static_abilities, ..
            } => static_abilities
                .first()
                .expect("one continuous grant")
                .affected
                .clone()
                .expect("grant carries an affected filter"),
            other => panic!("expected GenericEffect, got {other:?}"),
        }
    }

    const INLINE_MODAL_WITH_INTERNAL_REFERENT: &str = "Choose one — Draw a card; or Put a +1/+1 counter on target creature. It gains flying until end of turn.";
    const INLINE_MODAL_WITHOUT_INTERNAL_REFERENT: &str =
        "Choose one — Draw a card; or It gains flying until end of turn.";

    /// R7(a): a `SelfRef` trigger subject is CLEARED at the mode seam, so the
    /// mode-internal typed referent binds the mode-body "It" (CR 608.2c —
    /// the mode's own earlier instruction is the nearest antecedent).
    #[test]
    fn mode_anaphor_subject_clears_self_subject_for_mode_internal_referent() {
        let ctx = ParseContext {
            subject: Some(TargetFilter::SelfRef),
            in_trigger: true,
            ..Default::default()
        };
        let modes = lower_inline_modes(INLINE_MODAL_WITH_INTERNAL_REFERENT, &ctx);
        assert_eq!(modes.len(), 2);
        for (i, mode) in modes.iter().enumerate() {
            assert!(
                !chain_has_unimplemented(mode),
                "mode {i} must lower with zero Unimplemented: {mode:?}"
            );
        }
        let sub = modes[1]
            .sub_ability
            .as_deref()
            .expect("mode 2 second sentence present");
        assert_eq!(
            generic_effect_affected(sub),
            TargetFilter::ParentTarget,
            "cleared self-subject: mode-body 'It' binds the mode's own target"
        );
    }

    /// R7(b): a mode-local target is the nearest typed antecedent, even when
    /// the surrounding trigger has a typed subject — the mode-body "It"
    /// resolves to that target, not the triggering object.
    #[test]
    fn mode_anaphor_subject_retains_typed_subject() {
        let ctx = ParseContext {
            subject: Some(TargetFilter::Typed(TypedFilter::creature())),
            in_trigger: true,
            ..Default::default()
        };
        let modes = lower_inline_modes(INLINE_MODAL_WITH_INTERNAL_REFERENT, &ctx);
        let sub = modes[1]
            .sub_ability
            .as_deref()
            .expect("mode 2 second sentence present");
        assert_eq!(
            generic_effect_affected(sub),
            TargetFilter::ParentTarget,
            "mode-local target: mode-body 'It' binds the preceding target creature"
        );
    }

    /// R7(c): an `object_pronoun_ref` pin (for example, a specific untargeted
    /// object previously referred to by a trigger condition; CR 608.2k)
    /// SURVIVES the subject filter — with no
    /// mode-internal referent preceding the pronoun, `parent_target_available`
    /// is false, the ParentTarget branch cannot fire, and `resolve_it_pronoun`
    /// still serves the pin.
    #[test]
    fn mode_anaphor_subject_preserves_object_pronoun_pin_without_referent() {
        let ctx = ParseContext {
            subject: Some(TargetFilter::SelfRef),
            object_pronoun_ref: Some(TargetFilter::SelfRef),
            in_trigger: true,
            ..Default::default()
        };
        let modes = lower_inline_modes(INLINE_MODAL_WITHOUT_INTERNAL_REFERENT, &ctx);
        assert_eq!(
            generic_effect_affected(&modes[1]),
            TargetFilter::SelfRef,
            "with no mode-internal referent the pinned object still serves 'It'"
        );
    }

    /// R7(d): with a mode-internal typed referent PRECEDING the pronoun, the
    /// mode-internal referent outranks the pin — the CR 608.2c
    /// nearest-antecedent reading within the mode's own instruction sequence
    /// (Oracle templating uses "this card"/the card name, not "it", when the
    /// source is meant across an intervening referent). The combination
    /// (SelfRef/Any subject + zone-pin + modal body) is pool-empty today; this
    /// pin makes the precedence deliberate so a future contradicting card
    /// forces a conscious change.
    #[test]
    fn mode_anaphor_subject_mode_internal_referent_outranks_pin() {
        let ctx = ParseContext {
            subject: Some(TargetFilter::SelfRef),
            object_pronoun_ref: Some(TargetFilter::SelfRef),
            in_trigger: true,
            ..Default::default()
        };
        let modes = lower_inline_modes(INLINE_MODAL_WITH_INTERNAL_REFERENT, &ctx);
        let sub = modes[1]
            .sub_ability
            .as_deref()
            .expect("mode 2 second sentence present");
        assert_eq!(
            generic_effect_affected(sub),
            TargetFilter::ParentTarget,
            "a mode-internal referent preceding the pronoun outranks the pin"
        );
    }

    #[test]
    fn label_names_rules_term_finds_every_listed_term_at_a_word_boundary() {
        let mut mismatches = Vec::new();
        for term in KEYWORD_ACTION_NAMES
            .iter()
            .chain(KEYWORD_ABILITY_NAMES)
            .chain(RULES_LABEL_TERMS)
        {
            for label in [term.to_string(), format!("old {term} 4")] {
                if !label_names_rules_term(&label) {
                    mismatches.push(label);
                }
            }
        }
        for label in [
            "swampcycling",
            "desertwalk",
            "legendary landwalk",
            "goblin offering",
        ] {
            if !label_names_rules_term(label) {
                mismatches.push(label.to_string());
            }
        }
        // "increment" is a CR 702.191 keyword the table lists.
        let ability_words = ABILITY_WORD_NAMES
            .iter()
            .filter(|w| **w != "increment")
            .copied();
        for label in [
            "wind walk",
            "fallen warrior",
            "frenzied metabolism",
            "titanic",
            "wardens unite",
            "flashpoint",
            "echoing call",
            "one two three four five",
            "grant an advantage",
        ]
        .into_iter()
        .chain(ability_words)
        {
            if label_names_rules_term(label) {
                mismatches.push(format!("not a term: {label}"));
            }
        }
        assert!(mismatches.is_empty(), "{mismatches:?}");
    }
}
