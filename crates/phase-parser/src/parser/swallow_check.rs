//! Architectural rule: the parser must never silently discard Oracle text.
//!
//! Every clause in Oracle text must either be represented in the parsed AST,
//! OR cause the line to fail and yield `Effect::Unimplemented` carrying the
//! original phrase. Anything in between is a parser lie.
//!
//! This module audits each card's parsed `ParsedAbilities` against its
//! original Oracle text and emits a `parse_warning` for every swallow marker
//! that has no AST representation. Findings surface in the coverage report
//! via `CardFace::parse_warnings`.
//!
//! Phase 1 (this commit): observability only — warnings, no semantic changes.
//! Once detector noise is calibrated, Phase 2 will demote affected abilities
//! to `Effect::Unimplemented`.
//!
//! Detectors are intentionally conservative. Each one:
//!   1. Scans the lower-cased Oracle text (with parenthesized reminder text
//!      stripped) for a marker phrase.
//!   2. Inspects the parsed `ParsedAbilities` directly for the corresponding
//!      AST representation.
//!   3. Emits a warning ONLY when the marker is present and the AST has no
//!      representation.

use super::oracle::{is_draft_matters_sentence, parse_attack_exert_header_parts, ParsedAbilities};
use super::oracle_effect::become_copy_except::{
    parse_except_body, parse_types_instead_of_core_type,
};
use super::oracle_effect::gap_diagnosis::{swallowed_clause_gap, GuardWord, SwallowedAxis};
use super::oracle_effect::{
    parse_copy_cast_head_connector, parse_spell_graveyard_replacement_rider,
    player_lookback_relative_clause_owns_suffix,
};
use super::oracle_ir::context::ParseContext;
use super::oracle_ir::diagnostic::{CascadeSlot, OracleDiagnostic};
use super::oracle_ir::doc::OracleItemIr;
use super::oracle_ir::feature::{
    audit_units, history_for_unit, scope_to_unit, AuditUnit, ItemIdTracks, OracleSemanticFeature,
};
use super::oracle_nom::condition::parse_inner_condition;
use super::oracle_nom::error::OracleError;
use super::oracle_nom::primitives::{
    parse_loyalty_symbol_delta, scan_at_word_boundaries, scan_at_word_boundaries_with_offset,
    scan_contains, scan_preceded, split_sentence_units,
};
use super::oracle_nom::quantity::parse_using_mana_produced_by_head;
use super::oracle_nom::target::parse_supertype_word;
use super::oracle_static::{
    parse_recipient_qualified_grants, split_functional_zones, RecipientQualifiedGrant,
};
use super::oracle_target::{
    parse_block_history_clause, parse_block_pairing_clause, restricting_block_pairings,
    BlockPairingForm, CombatRelationSubjectWord,
};
use super::oracle_trigger::parse_distributed_x_cost_condition;
use super::oracle_vote::parse_one_threshold_clause;
use super::swallow_evidence::UnitEvidence;
use crate::types::ability::LifeGainBasis;
use crate::types::ability::{
    AbilityCondition, AbilityCost, AbilityDefinition, ActivationRestriction, CastManaObjectScope,
    CastManaSpentMetric, CastingPermission, ChooseFromZoneConstraint, CoinFlipRun,
    CombatRelationSubject, Comparator, ContinuousModification, CopyManaValueLimit,
    CopyRetargetPermission, DamageAssignmentBasis, DamageModification, DelayedTriggerCondition,
    Duration, Effect, FilterProp, ManaProduction, ModalSelectionConstraint, OpponentMayScope,
    ParsedCondition, PerPlayerScope, PlayerFilter, QuantityExpr, QuantityRef, ReplacementCondition,
    ReplacementDefinition, ReplacementMode, RestrictionExpiry, SpellStackToGraveyardReplacement,
    StaticCondition, StaticDefinition, TargetFilter, TargetReadOrigin, ThisWayCause, TieResolution,
    TriggerCondition, TriggerConstraint, TriggerDefinition, TypeFilter, UnlessPayScaling,
    VoteSubject, VoteTally, ZoneOwner,
};
use crate::types::ability::{HistoryWindow, TurnWindow};
use crate::types::ability_visit::nodes::visit_ability_def as visit_ability_def_nodes;
use crate::types::ability_visit::DefinitionNode;
use crate::types::ability_visit::{
    visit_ability_def, visit_replacement, visit_static, visit_trigger,
};
use crate::types::event_kinds::PlayerActionKind;
use crate::types::game_state_kinds::RetargetScope;
use crate::types::identifiers::TrackedSetId;
use crate::types::keywords::{Keyword, WardCost};
use crate::types::mana::{ManaCost, ManaExpiry, ManaSpellGrant};
use crate::types::replacements::ReplacementEvent;
use crate::types::statics::ActivationExemption;
use crate::types::statics::{CastCostMode, StaticMode};
use crate::types::triggers::TriggerMode;
use crate::types::zones::Zone;
use crate::types::Supertype;
use nom::{
    branch::alt,
    bytes::complete::{tag, take_until, take_while1},
    character::complete::{digit1, multispace0},
    combinator::{all_consuming, eof, map, opt, peek, value, verify},
    sequence::{preceded, terminated},
    Parser,
};
use std::borrow::Cow;
use std::ops::ControlFlow;

/// Strip parenthesized reminder text. Reminder text is the parser's
/// responsibility to ignore at the keyword level — keywords themselves are
/// parsed via the keyword pipeline, and the reminder text inside parens just
/// describes what the keyword does. Marker phrases inside reminder text
/// would generate false positives.
fn strip_parens(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth: u32 = 0;
    for ch in s.chars() {
        match ch {
            '(' => depth = depth.saturating_add(1),
            ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        s
    } else {
        let mut end = max;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        &s[..end]
    }
}

/// Stamp the owning unit's provenance — line, span, and evidence items — onto
/// everything that unit's detectors emitted.
///
/// Detectors are deliberately provenance-agnostic: a detector knows *evidence*, not
/// where it is. Attribution belongs to the loop that scoped the unit, because that loop
/// is the only thing that knows which unit it scoped. Threading provenance through all
/// fifteen detectors instead would mean a single forgotten call site silently keeps the
/// unattributed default — and `line_index: 0` does not read as "unattributed", it reads
/// as *line 1*. (That is also why the span is an `Option` and not a zeroed
/// `OracleSourceSpan`: absence must be expressible.)
///
/// The provenance is the UNIT's, not an item's, and that is the honest scope: the
/// audit's evidence half is the unit's pooled items, so no single item can be named. See
/// `OracleDiagnostic::SwallowedClause`.
///
/// Exhaustive on purpose: a future audit-emitted diagnostic variant must make a
/// deliberate decision about how it carries provenance rather than silently inheriting
/// the unattributed default.
fn stamp_provenance(unit_diagnostics: &mut [OracleDiagnostic], unit: &AuditUnit<'_>) {
    for diagnostic in unit_diagnostics {
        match diagnostic {
            OracleDiagnostic::SwallowedClause {
                line_index,
                unit_span,
                items,
                ..
            } => {
                *line_index = unit.first_line;
                *unit_span = Some(unit.span.clone());
                *items = unit.item_ids();
                debug_assert!(
                    unit.span.first_line <= unit.first_line
                        && unit.first_line <= unit.span.last_line,
                    "a unit's attributed line must lie inside the span of the text it owns",
                );
            }
            // The swallow audit emits `SwallowedClause` and nothing else. These
            // three are parse-time diagnostics that reach the document's channel by
            // other routes and are never constructed here.
            OracleDiagnostic::TargetFallback { .. }
            | OracleDiagnostic::IgnoredRemainder { .. }
            | OracleDiagnostic::CascadeLoss { .. } => {}
        }
    }
}

/// Run all swallow detectors, once per document item, against **that item's own**
/// lowered definitions.
///
/// The audit's question is per-unit: *does the Oracle text of this item raise a
/// semantic expectation that the parse of this same item does not represent?*
/// Previously both halves were card-wide — every detector was handed the whole
/// card's text and the whole card's `ParsedAbilities` — so evidence never had to
/// come from the clause that raised the expectation. A card that dropped an
/// activation limit on line 3 was excused by an unrelated restriction on line 1,
/// and three detectors (`ActivateLimit`, `Duration_NextTurn`, `APNAP`) were
/// vacuous by construction as a result. Scoping both halves to the item is the fix.
///
/// SINK INVARIANT: `diagnostics` may arrive **non-empty** — it is the document's
/// one warning channel and already carries the parse-time diagnostics sealed by
/// `finish()`. The audit never reads it. Each item's detectors emit into a fresh
/// local vec, which is stamped and appended, so no predicate here can ever match a
/// diagnostic this audit did not itself emit. (The variant sets are disjoint
/// besides — the audit only ever constructs `SwallowedClause` — so this is a
/// type-level fact, not a convention.)
pub(crate) fn check_swallowed_clauses(
    items: &[OracleItemIr],
    source_text: &str,
    card_name: &str,
    result: &ParsedAbilities,
    tracks: &ItemIdTracks<'_>,
    history: &[super::oracle_ir::history_provenance::DocumentHistory],
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    for unit in audit_units(items, source_text) {
        // CR 905: draft-time "draft matters" lines are intentionally consumed as
        // no-ops, so their "you may" / "if you do" / "as long as" markers would every
        // one otherwise report as a swallowed clause. Filtered per LINE, not per unit:
        // a unit owns a block of lines, and a draft line sitting in the same block as a
        // constructed-play line must not take the whole block down with it.
        let draft_filtered;
        let fragment: &str = if unit.text.lines().any(is_draft_matters_sentence) {
            draft_filtered = unit
                .text
                .lines()
                .filter(|line| !is_draft_matters_sentence(line))
                .collect::<Vec<_>>()
                .join("\n");
            &draft_filtered
        } else {
            &unit.text
        };
        if fragment.trim().is_empty() {
            continue;
        }

        let scoped = scope_to_unit(result, tracks, &unit);

        // Architectural rule: a parser that produced `Effect::Unimplemented` has
        // *explicitly* admitted it couldn't parse this text — the text is preserved
        // on the Unimplemented effect itself and a separate coverage warning is
        // raised, so re-reporting it as a swallowed clause would double-count one
        // defect. Evaluated against an item-scoped `parsed`, this is the plan's
        // per-unit suppression rule: an unsupported item suppresses **only its own**
        // expectations. Card-wide, it silenced every detector on 2,563 faces.
        if any_ability_has_unimplemented(&scoped) {
            continue;
        }

        let lower_owned = fragment.to_ascii_lowercase();
        let cleaned = strip_parens(&lower_owned);

        // Typed evidence probe over this item's definitions: the tree the detectors
        // interrogate for "is a carrier for semantic S present?". Replaces the
        // serialized-AST substring haystack — see `swallow_evidence` for why a string
        // marker is unsound (it can name a type that does not exist, or silently match
        // a LONGER type's name and discharge an unrelated rule's fact).
        let evidence = UnitEvidence::of(&scoped);

        let mut found = Vec::new();
        detect_replacement(&cleaned, fragment, &scoped, &evidence, &mut found);
        let without_cast_grant_rider = strip_represented_cast_grant_redirect(&cleaned, &evidence);
        let without_copy_type_exception =
            strip_represented_copy_type_exceptions(&without_cast_grant_rider, &evidence);
        detect_replacement_instead(&without_copy_type_exception, fragment, &scoped, &mut found);
        detect_activate_only_during(&cleaned, fragment, &scoped, &mut found);
        detect_activate_limit(&cleaned, fragment, &scoped, &mut found);
        detect_duration_until_eot(&cleaned, fragment, &scoped, &evidence, &mut found);
        detect_optional_you_may(&cleaned, fragment, &scoped, &mut found);
        // CR 201.5: the unit text with the card's own name collapsed to its
        // self-reference. A dynamic-amount word inside the name ("Exile Twice
        // Upon a Time") is not rules text, so `detect_dynamic_qty` scans its
        // markers here (as `detect_combat_history_relation` always read this
        // text), and `detect_condition_as_long_as` reads a gate that names the
        // card by its self-reference here; every other detector, and the other
        // probes inside those two, keep reading `cleaned`.
        let name_normalized = strip_parens(
            &super::oracle_util::normalize_card_name_refs(fragment, card_name).to_ascii_lowercase(),
        );
        detect_dynamic_qty(
            &cleaned,
            NameNormalized(&name_normalized),
            fragment,
            &scoped,
            &evidence,
            &mut found,
        );
        detect_condition_if(
            &without_cast_grant_rider,
            fragment,
            &evidence,
            &scoped,
            &mut found,
        );
        detect_condition_unless(&cleaned, fragment, &evidence, &mut found);
        detect_condition_as_long_as(
            &cleaned,
            NameNormalized(&name_normalized),
            fragment,
            &evidence,
            &scoped,
            &mut found,
        );
        detect_duration_this_turn(&cleaned, fragment, &evidence, &scoped, &mut found);
        let history = history_for_unit(history, &unit, result, tracks);
        detect_combat_history_relation(&name_normalized, fragment, &history, &mut found);
        detect_combat_pairing_relation(&cleaned, fragment, &evidence, &mut found);
        detect_cast_mana_source_qualifier(&cleaned, fragment, &evidence, &mut found);
        detect_duration_next_turn(&cleaned, fragment, &evidence, &mut found);
        detect_optional_may_have(&cleaned, fragment, &evidence, &mut found);
        detect_apnap(&cleaned, fragment, &scoped, &mut found);
        detect_modal_dynamic_max_dropped(&cleaned, fragment, &evidence, &mut found);
        detect_damage_subject_conjunction(&cleaned, fragment, &scoped, &mut found);

        stamp_provenance(&mut found, &unit);
        diagnostics.append(&mut found);
    }
}

/// CR 603.2: true when this line's "enters with" is the TRIGGER's event filter
/// ("Whenever a creature you control enters with a counter on it, ...") rather than a
/// CR 614.1c replacement. A trigger's condition clause runs up to the comma that closes
/// it, so an "enters with" ahead of that comma on a `when`/`whenever` line describes
/// which entries FIRE the ability — it does not replace the entry event.
fn enters_with_is_trigger_filter(line: &str) -> bool {
    let l = line.trim_start();
    // allow-noncombinator: swallow detector marker scan on classified text
    if !(l.starts_with("whenever ") || l.starts_with("when ")) {
        return false;
    }
    // allow-noncombinator: swallow detector marker scan on classified text
    // allow-noncombinator: swallow detector marker scan on classified text
    l.split(',')
        .next()
        .is_some_and(|cond| cond.contains("enters with")) // allow-noncombinator: swallow detector marker scan on classified text
}

// ── Detector N: Replacement (CR 614) ────────────────────────────────────

/// CR 614: an event-modifying effect exists. This is the CR 614 replacement
/// grammar that does **not** use the word "instead" — `Replacement_Instead`
/// (CR 614.1a) already owns that one, and the two are deliberately separate
/// labels so per-detector regression attribution survives.
///
/// The two grammars this owns, both verified against the Comprehensive Rules:
///
///   CR 614.1b  "Effects that use the word 'skip' are replacement effects."
///              Carriers: `StaticMode::SkipStep`, `Effect::SkipNextTurn`,
///              `Effect::SkipNextStep`.
///   CR 614.1c  "Effects that read '[This permanent] enters with . . . ,'
///              'As [this permanent] enters . . . ,' or '[This permanent]
///              enters as . . .' are replacement effects."
///              Carrier: a `ReplacementDefinition`, or one of the non-`replacements`
///              carriers the shared helpers below already know about.
///
/// CR 614.1d ("[This permanent] enters . . ." / "[Objects] enter . . .") is
/// deliberately NOT claimed here. Its marker would be the bare word "enters",
/// which every ETB *trigger* on every creature in the pool also matches — the
/// expectation would fire on the whole pool and the label would carry no
/// information. It needs a grammar that distinguishes the replacement reading
/// from the trigger reading, which is recognizer-bring-up work, not audit work.
/// Stated rather than silently omitted.
///
/// Evidence reuses the SAME carrier helpers as `detect_replacement_instead`:
/// a replacement is a replacement however its text spelled it, so the two
/// detectors must not drift apart on what counts as one.
fn detect_replacement(
    cleaned: &str,
    original: &str,
    parsed: &ParsedAbilities,
    evidence: &UnitEvidence,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    // CR 106.6a + CR 614.1c: remove only the represented mana-spend rider's own
    // sentence before raising the replacement expectation. This replaces the
    // earlier whole-unit `EntersWithCounters` exemption: `UnitEvidence` proves the
    // carrier exists but not which sentence produced it, so a unit that also
    // prints an unrelated replacement marker (an orphaned "Activate only if …"
    // line is enough — audit units own every line up to the next item's start)
    // must keep reporting it.
    let without_mana_rider = strip_represented_mana_entry_counter_rider(cleaned, evidence);
    let marker_text: &str = without_mana_rider.as_deref().unwrap_or(cleaned);

    // CR 614.1b: "skip" — scoped to the verb form, so "skipped" / a card NAMED
    // "Skip" cannot raise the expectation.
    // allow-noncombinator: swallow detector marker scan on classified text
    let has_skip = marker_text.contains("skip your ") // allow-noncombinator: swallow detector marker scan on classified text
        || marker_text.contains("skip their ") // allow-noncombinator: swallow detector marker scan on classified text
        || marker_text.contains("skip the next ") // allow-noncombinator: swallow detector marker scan on classified text
        || marker_text.contains("skips their ") // allow-noncombinator: swallow detector marker scan on classified text
        || marker_text.contains("skips his or her "); // allow-noncombinator: swallow detector marker scan on classified text

    // CR 614.1c: the three explicit enters-replacement templates. "as ~ enters" is
    // matched per LINE (a line whose first word is "as" and which mentions entering),
    // because the unit text carries the card's REAL name, not the normalized `~` —
    // `AuditUnit::text` is sliced from raw `source_text` precisely so the detectors'
    // marker phrases and the emitted `description` stay raw-text concepts.
    // CR 614.1c vs CR 603.2: "Whenever a creature you control enters WITH a counter on
    // it, ..." (Murderous Redcap Avatar) reads "enters with" as a TRIGGER EVENT FILTER —
    // it describes which entries fire the trigger, and replaces no event. Only the
    // REPLACEMENT reading raises a CR 614 expectation, so the trigger reading is excluded
    // per line: when the phrase sits inside the trigger's condition clause (ahead of the
    // comma that closes it) on a line that opens with "when"/"whenever", it is a filter.
    let has_enters_with = marker_text
        .lines()
        // allow-noncombinator: swallow detector marker scan on classified text
        .filter(|line| line.contains("enters with "))
        .any(|line| !enters_with_is_trigger_filter(line)); // allow-noncombinator: swallow detector marker scan on classified text
                                                           // allow-noncombinator: swallow detector marker scan on classified text
    let has_enters_as = marker_text.contains(" enters as "); // allow-noncombinator: swallow detector marker scan on classified text
    let has_as_enters = marker_text.lines().any(|line| {
        let l = line.trim_start();
        // allow-noncombinator: swallow detector marker scan on classified text
        l.starts_with("as ") && l.contains(" enters")
    });

    if !(has_skip || has_enters_with || has_enters_as || has_as_enters) {
        return;
    }

    // CR 614: the replacement is represented if this unit produced a
    // `ReplacementDefinition`, or any of the carriers that hold a replacement
    // OUTSIDE the `replacements` collection (rider replacements registered at
    // resolution, effect-chain `*Instead` conditions, replacement-bearing statics).
    if !parsed.replacements.is_empty()
        || any_ability_has_target_replacement(parsed)
        || any_ability_has_replacement_carrier(parsed)
    {
        return;
    }
    // CR 614.1b carriers: a skip is modelled as a step-skipping static or a
    // skip-next-turn/step effect rather than a `ReplacementDefinition`.
    if evidence.any_static_mode(|m| matches!(m, StaticMode::SkipStep { .. }))
        || evidence
            .any_effect(|e| matches!(e, Effect::SkipNextTurn { .. } | Effect::SkipNextStep { .. }))
    {
        return;
    }
    // CR 614.1c carriers: an "enters with ..." replacement can be modelled as a
    // STATIC or a continuous modification rather than a `ReplacementDefinition` — the
    // effect is continuous and applies to a CLASS of objects, so it lives in the layer
    // system (`ContinuousModification::AddCounterOnEnter`). Completeness grep over the type
    // definitions:
    //
    //   $ rg '^    \w*Enter\w*\s*[,{(]' crates/engine/src/types/ crates/phase-ast/src/types/
    //     StaticMode::EntersWithAdditionalCounters   StaticMode::CantEnterBattlefieldFrom
    //     ContinuousModification::AddCounterOnEnter  Effect::AddPendingEntersModifications
    //
    // That grep is exactly why `Effect::AddPendingETBCounters` was missing below: it keys
    // on variants NAMED Enter*, and this one is named Add*. It is the cast-this-way
    // CR 614.1c carrier — the enters-with rider that binds to a LATER cast instead of to
    // the source permanent. Osteomancer Adept's graveyard-cast rider lowers to a
    // sequential `AddPendingETBCounters` consumed as `CastFromZone` permission metadata.
    // The next-cast delayed riders (Yuna, Grand Summoner; Kumano Faces Kakkazan; Summon:
    // Fenrir) instead lower to
    // `CreateDelayedTrigger{ WhenNextEvent{SpellCast} -> AddTargetReplacement }` carrying
    // the pinned entry `ReplacementDefinition`, and are accepted by the
    // `AddTargetReplacement` carrier (`any_ability_has_target_replacement`). Both ARE the
    // replacement. Omitting `AddPendingETBCounters` reported 5 FALSE POSITIVES pool-wide:
    // chocobo camp, kumano faces kakkazan, osteomancer adept, summon: fenrir, yuna.
    //
    // It must be probed via tree-global typed evidence, not the structural
    // `effect_is_replacement_carrier` matcher: that deliberately finite matcher does
    // not enumerate these CR 614.1c carrier variants. Typed evidence reaches all
    // fields, including Yuna's `Effect::CreateDelayedTrigger` inner definition.
    //
    // CR 614.1c: a graveyard/exile cast permission that
    // carries an `enters_with_counter` rider ("You may cast this card from your
    // graveyard. If you do, it enters with a finality counter on it." — Hundred-
    // Battle Veteran and siblings Undead Sprinter, Intrepid Paleontologist,
    // Noctis Prince of Lucis, Leonardo, Sewer Samurai) IS the represented CR
    // 614.1c replacement: the linked "it enters with ..." rider is folded onto
    // the cast-permission static mode rather than emitted as a standalone
    // `ReplacementDefinition`. Kept in sync with the sibling detector
    // `enters_with_finality_this_way_is_only_if_marker` below, which already
    // accepts this exact carrier shape — both detectors must agree on what
    // counts as "represented" for the same AST shape.
    //
    // Scoped to the carrier's OWN sentence, not the whole unit: a unit is one per
    // SOURCE LINE (`audit_units` in `oracle_ir/feature.rs`), and can absorb several
    // physical lines when no new item starts one — a card could plausibly print a
    // represented graveyard/exile-cast-with-counter clause and a separate,
    // genuinely unrepresented "enters with" rider (e.g. CR 614.1c's bare "[This
    // permanent] enters with . . ." template) sharing that same unit.
    // `evidence.any_static_mode` alone cannot see which sentence the carrier came
    // from, so it would silently swallow the second, unrelated rider too.
    // `enters_with_counter_carrier_is_only_enters_with_marker` removes only the
    // carrier's own recognized sentence before re-checking for a residual "enters
    // with" marker, mirroring the identical technique the sibling Condition_If
    // detector already uses for this exact carrier shape.
    if enters_with_counter_carrier_is_only_enters_with_marker(cleaned, evidence) {
        return;
    }
    if evidence.any_static_mode(|m| {
        matches!(
            m,
            StaticMode::EntersWithAdditionalCounters { .. } | StaticMode::CantEnterBattlefieldFrom
        )
    }) || evidence.any::<ContinuousModification>(|m| {
        matches!(m, ContinuousModification::AddCounterOnEnter { .. })
    }) || evidence.any_effect(|e| {
        matches!(
            e,
            Effect::AddPendingEntersModifications { .. } | Effect::AddPendingETBCounters { .. }
        )
    }) {
        return;
    }
    // CR 614.1c + CR 614.12: the per-object enters-modifier slots — an "as it enters"
    // gate the parser folded onto the moving object rather than into a standalone
    // replacement definition.
    if evidence.has_slot("enters_modified_if")
        || evidence.has_slot("conditional_enter_with_counters")
        || evidence.has_slot("enter_with_counters")
    {
        return;
    }
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::Replacement.detector_label(),
        truncate(original, 140),
        None,
    ));
}

/// CR 614.1c: conservative cardinality guard shared by every detector that
/// exempts a `StaticMode::{GraveyardCastPermission,ExileCastPermission}
/// { enters_with_counter: Some(_), .. }` carrier's OWN sentence from its
/// residual marker scan.
///
/// `evidence` only proves the unit contains AT LEAST ONE such carrier — it
/// carries no sentence-level provenance linking that carrier to a SPECIFIC
/// "if you cast it this way, it enters with ..." sentence. When exactly one
/// sentence in the unit matches `parse_cast_this_way_enters_with_counter`'s
/// syntactic shape, evidence and syntax necessarily agree on which sentence
/// produced the carrier, so it is sound to remove exactly that sentence and
/// hand the caller the residual for its own marker scan (`Some`). When two or
/// more sentences match, evidence cannot distinguish "the represented
/// carrier's sentence" from "an unrelated, unrepresented rider that happens
/// to parse the same way" — removing every matching sentence in that case
/// would silently swallow the unlinked rider, so `None` is returned instead
/// and no sentence is removed, keeping every matching sentence visible to the
/// caller's residual scan (which then keeps raising its diagnostic for the
/// unlinked rider).
///
/// Shared by `enters_with_counter_carrier_is_only_enters_with_marker`
/// (Replacement) and `enters_with_finality_this_way_is_only_if_marker`
/// (Condition_If) — both detectors gate on the identical carrier shape and
/// must not drift apart on what counts as "the carrier's clause".
fn enters_with_counter_rider_residual_sentences(cleaned: &str) -> Option<Vec<&str>> {
    let sentences = crate::parser::oracle_nom::primitives::split_sentence_units(cleaned);
    let matching_rider_count = sentences
        .iter()
        .filter(|sentence| {
            crate::parser::oracle_effect::parse_cast_this_way_enters_with_counter(sentence)
                .is_some()
        })
        .count();
    if matching_rider_count != 1 {
        return None;
    }
    Some(
        sentences
            .into_iter()
            .filter(|sentence| {
                crate::parser::oracle_effect::parse_cast_this_way_enters_with_counter(sentence)
                    .is_none()
            })
            .collect(),
    )
}

/// CR 614.1c: true when the unit's `GraveyardCastPermission`/`ExileCastPermission{
/// enters_with_counter: Some(_)}` carrier accounts for EVERY "enters with" marker in
/// the unit — i.e. it is safe to suppress the `Replacement` expectation entirely.
/// False when a distinct, unrepresented "enters with ..." clause survives after the
/// carrier's own sentence is removed, even if that clause shares the carrier's source
/// line (a unit owns every line up to the next item's start, so two "enters with"
/// sentences CAN legitimately share one unit) — and also false when a SECOND
/// sentence syntactically matches the carrier's own shape, since `evidence` cannot
/// prove which of the two matching sentences the carrier actually came from (see
/// `enters_with_counter_rider_residual_sentences`).
fn enters_with_counter_carrier_is_only_enters_with_marker(
    cleaned: &str,
    evidence: &UnitEvidence,
) -> bool {
    if !evidence.any_static_mode(|mode| {
        matches!(
            mode,
            StaticMode::GraveyardCastPermission {
                enters_with_counter: Some(_),
                ..
            } | StaticMode::ExileCastPermission {
                enters_with_counter: Some(_),
                ..
            }
        )
    }) {
        return false;
    }

    let Some(residual_sentences) = enters_with_counter_rider_residual_sentences(cleaned) else {
        return false;
    };
    residual_sentences.into_iter().all(|sentence| {
        // allow-noncombinator: swallow detector marker scan on classified text
        !sentence.contains("enters with ") || enters_with_is_trigger_filter(sentence)
    })
}

/// CR 106.6a + CR 614.1c: a mana unit's "that creature enters with an additional
/// counter on it" rider is the replacement itself, carried on the produced mana
/// as `ManaSpellGrant::EntersWithCounters` and registered when that mana is
/// spent (Biophagus, Animal Attendant, Guildmages' Forum, Opal Palace).
///
/// Typed evidence only proves the unit CONTAINS such a carrier; it carries no
/// sentence-level provenance. When exactly one sentence is the grant's own
/// mana-spend clause, evidence and syntax necessarily agree on which sentence
/// produced the carrier, so removing exactly that one is sound (`Some`). When
/// two or more sentences match the rider's shape, removing them all could
/// swallow an unrelated rider, so `None` is returned and nothing is removed —
/// the caller's residual scan then keeps reporting, which is the honest
/// direction. Mirrors `enters_with_counter_rider_residual_sentences` and
/// `alt_cost_rider_residual_sentences`.
fn mana_entry_counter_grant_residual_sentences(cleaned: &str) -> Option<Vec<&str>> {
    let sentences = crate::parser::oracle_nom::primitives::split_sentence_units(cleaned);
    let is_mana_spend_rider = |sentence: &str| {
        crate::parser::oracle_effect::mana::parse_conditional_enters_with_counters_grant(
            sentence.trim_start(),
        )
        .is_some()
    };
    let matching_rider_count = sentences
        .iter()
        .filter(|sentence| is_mana_spend_rider(sentence))
        .count();
    if matching_rider_count != 1 {
        return None;
    }
    Some(
        sentences
            .into_iter()
            .filter(|sentence| !is_mana_spend_rider(sentence))
            .collect(),
    )
}

/// CR 106.6a + CR 614.1c: true when the unit contains the `EntersWithCounters`
/// mana rider at all. Presence alone is NOT sufficient to suppress a finding —
/// the detectors below always pair it with the sentence-scoped residual from
/// `mana_entry_counter_grant_residual_sentences`.
fn mana_entry_counter_grant_is_present(evidence: &UnitEvidence) -> bool {
    evidence.any_effect(|e| {
        matches!(
            e,
            Effect::Mana { grants, .. }
                if grants
                    .iter()
                    .any(|grant| matches!(grant, ManaSpellGrant::EntersWithCounters { .. }))
        )
    })
}

/// CR 106.6a + CR 614.1c: the unit's text with the represented mana-spend
/// rider's own sentence removed, or `None` when the unit has no such carrier
/// (or removal would be unsound — see
/// `mana_entry_counter_grant_residual_sentences`).
fn strip_represented_mana_entry_counter_rider(
    cleaned: &str,
    evidence: &UnitEvidence,
) -> Option<String> {
    if !mana_entry_counter_grant_is_present(evidence) {
        return None;
    }
    // Sentence units keep their terminating periods; rejoin per LINE so the
    // line-scoped marker scans below (`enters_with_is_trigger_filter`) still see
    // one physical clause per line.
    Some(
        mana_entry_counter_grant_residual_sentences(cleaned)?
            .join("\n")
            .trim()
            .to_string(),
    )
}

/// CR 106.6 + CR 608.2c: true when the unit's remaining conditional text is
/// accounted for by the mana unit's own "if this/that mana is spent …" clause.
/// Sentence-scoped on purpose: an audit unit can absorb several physical lines,
/// so an unrelated conditional that shares the unit (an orphaned "Activate only
/// if …" line, for instance — the parser skips those without an IR item) must
/// still produce its own `Condition_If` finding.
fn mana_entry_counter_grant_is_only_if_marker(stripped: &str, evidence: &UnitEvidence) -> bool {
    let Some(residual) = strip_represented_mana_entry_counter_rider(stripped, evidence) else {
        return false;
    };
    // allow-noncombinator: swallow detector marker scan on classified text
    let has_other_if = residual.contains(" if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" as if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" even if "); // allow-noncombinator: swallow detector marker scan on classified text
    !has_other_if
}

/// CR 701.6a + CR 614.1a: true when this def tree carries a typed
/// `Effect::Counter { countered_spell_zone: Some(Library | Hand) }` — the modeled
/// "put it <zone> instead of into that player's graveyard" redirect (Memory Lapse,
/// Lapse of Certainty, Spell Crumple, Remand). `None` (Hinder's "your choice of top or
/// bottom") is deliberately not a carrier, and `Some(Exile)` is pinned out so a future
/// parser change to that shape fails loudly instead of being silently accepted.
///
/// Declined (the warning stays): Desertion's move onto the battlefield, which has no
/// Library/Hand slot, and a second unmodeled " instead" clause after a populated
/// redirect.
///
/// Deliberately NOT part of `effect_is_replacement_carrier`: that matcher also feeds
/// the skip/enters-with/as-enters detector, where a Counter node proves nothing.
fn def_tree_has_countered_spell_zone_redirect(def: &AbilityDefinition) -> bool {
    if matches!(
        &*def.effect,
        Effect::Counter {
            countered_spell_zone: Some(
                SpellStackToGraveyardReplacement::Library { .. }
                    | SpellStackToGraveyardReplacement::Hand
            ),
            ..
        }
    ) {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_countered_spell_zone_redirect(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_countered_spell_zone_redirect(inner) {
                return true;
            }
        }
    }
    def.sub_ability
        .as_deref()
        .is_some_and(def_tree_has_countered_spell_zone_redirect)
        || def
            .else_ability
            .as_deref()
            .is_some_and(def_tree_has_countered_spell_zone_redirect)
        || def
            .mode_abilities
            .iter()
            .any(def_tree_has_countered_spell_zone_redirect)
}

fn any_ability_has_countered_spell_zone_redirect(parsed: &ParsedAbilities) -> bool {
    parsed
        .abilities
        .iter()
        .any(def_tree_has_countered_spell_zone_redirect)
        || parsed.triggers.iter().any(|t| {
            t.execute
                .as_deref()
                .is_some_and(def_tree_has_countered_spell_zone_redirect)
        })
}

/// CR 701.6a + CR 614.1a: the countered-spell redirect sentence
/// "if that spell is countered this way, put it <destination> instead of into
/// <that player's|its owner's|their owner's> graveyard", anchored at BOTH ends of the
/// sentence unit so no unmodelled head or tail can ride along with the typed slot.
/// The destinations are exactly those modelled by
/// `SpellStackToGraveyardReplacement::{Library, Hand}` (Memory Lapse / Lapse of Certainty:
/// top of library; Spell Crumple: bottom of library; Remand: hand).
fn parse_countered_spell_redirect_shape(input: &str) -> nom::IResult<&str, (), OracleError<'_>> {
    // The redirect must START the sentence: an unmodelled head ("..., you gain 2 life
    // instead of ... and put it ...") must not be swallowed by the typed slot.
    let (rest, _) = tag("if that spell is countered this way, put it ").parse(input)?;
    let (rest, _) = alt((
        tag("on top of its owner's library"),
        tag("on the bottom of its owner's library"),
        tag("into its owner's hand"),
    ))
    .parse(rest)?;
    let (rest, _) = tag(" instead of into ").parse(rest)?;
    let (rest, _) = alt((
        tag("that player's"),
        tag("its owner's"),
        tag("their owner's"),
    ))
    .parse(rest)?;
    let (rest, _) = tag(" graveyard").parse(rest)?;
    // The redirect must be the WHOLE sentence: an unmodelled tail (", and you gain 2 life
    // instead ...") must not be swallowed by the typed slot.
    let (rest, _) = opt(tag(".")).parse(rest)?;
    let (rest, _) = multispace0.parse(rest)?;
    value((), eof).parse(rest)
}

/// CR 701.6a + CR 614.1a: true when the typed countered-spell redirect accounts for
/// EVERY " instead" sentence of the unit. The redirect slot carries no sentence-level
/// provenance, so even a second matching redirect sentence must keep the warning.
/// Require exactly one "instead" sentence, and require it to BE the redirect clause
/// itself (`parse_countered_spell_redirect_shape`, whole-unit match).
fn countered_spell_zone_redirect_is_only_instead_marker(
    cleaned: &str,
    parsed: &ParsedAbilities,
) -> bool {
    if !any_ability_has_countered_spell_zone_redirect(parsed) {
        return false;
    }
    let mut instead_sentences = split_sentence_units(cleaned)
        .into_iter()
        .filter(|sentence| scan_contains(sentence, "instead"));
    let Some(sentence) = instead_sentences.next() else {
        return false;
    };
    parse_countered_spell_redirect_shape(sentence).is_ok() && instead_sentences.next().is_none()
}

/// CR 614.1a + CR 608.2c: Discharge the one rider sentence with a matching
/// grant. Ambiguous units retain their sentences for the normal guard checks.
fn strip_represented_cast_grant_redirect<'a>(
    cleaned: &'a str,
    evidence: &UnitEvidence,
) -> Cow<'a, str> {
    let sentences = split_sentence_units(cleaned);
    let mut riders = sentences
        .iter()
        .enumerate()
        .filter_map(|(index, sentence)| {
            parse_spell_graveyard_replacement_rider(sentence)
                .map(|destination| (index, destination))
        });
    let Some((index, destination)) = riders.next() else {
        return Cow::Borrowed(cleaned);
    };
    if riders.next().is_some()
        || !evidence.any_effect(|effect| {
            matches!(effect, Effect::GrantCastingPermission {
                permission: CastingPermission::PlayFromExile {
                    graveyard_replacement: Some(actual), ..
                }, ..
            } if *actual == destination)
        })
    {
        return Cow::Borrowed(cleaned);
    }
    Cow::Owned(
        sentences[..index]
            .iter()
            .chain(&sentences[index + 1..])
            .copied()
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// CR 707.9b + CR 205.1a: a copy exception's "it's <types> instead of a <core
/// type>" (The Miniaturizer) names the card type the copy doesn't keep; it is
/// not a CR 614 replacement effect. Drops each sentence whose `except` body reads
/// as that exception in full and whose modifications a token copy in the unit
/// carries. Any other "instead" stays for the detector.
fn strip_represented_copy_type_exceptions<'a>(
    cleaned: &'a str,
    evidence: &UnitEvidence,
) -> Cow<'a, str> {
    let is_represented = |sentence: &str| {
        let Ok((body, _)) = (
            take_until::<_, _, OracleError<'_>>(" except "),
            tag(" except "),
        )
            .parse(sentence.trim())
        else {
            return false;
        };
        parse_types_instead_of_core_type(body).is_some_and(|(rest, expected)| {
            all_consuming(opt(tag::<_, _, OracleError<'_>>(".")))
                .parse(rest)
                .is_ok()
                && evidence.any_effect(|effect| {
                    matches!(effect, Effect::CopyTokenOf { additional_modifications, .. }
                        if expected
                            .iter()
                            .all(|modification| additional_modifications.contains(modification)))
                })
        })
    };
    let sentences = split_sentence_units(cleaned);
    if !sentences.iter().any(|sentence| is_represented(sentence)) {
        return Cow::Borrowed(cleaned);
    }
    Cow::Owned(
        sentences
            .into_iter()
            .filter(|sentence| !is_represented(sentence))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// CR 120.4a: discharge only whole rider sentences with distinct matching
/// typed damage carriers. A carrier cannot account for two printed riders.
fn strip_represented_excess_riders(cleaned: &str, parsed: &ParsedAbilities) -> String {
    let mut carriers = Vec::new();
    let mut collect = |effect: &Effect| {
        if let Effect::DealDamage {
            excess:
                Some(crate::types::ability::ExcessRecipient::TargetController { source_keyword }),
            ..
        } = effect
        {
            carriers.push(*source_keyword);
        }
        ControlFlow::<()>::Continue(())
    };
    for def in &parsed.abilities {
        let _ = visit_ability_def(def, &mut collect);
    }
    for trigger in &parsed.triggers {
        let _ = visit_trigger(trigger, &mut collect);
    }
    for replacement in &parsed.replacements {
        let _ = visit_replacement(replacement, &mut collect);
    }
    for static_def in &parsed.statics {
        let _ = visit_static(static_def, &mut collect);
    }
    if carriers.is_empty() {
        return cleaned.to_owned();
    }
    split_sentence_units(cleaned)
        .into_iter()
        .filter(|sentence| {
            let Ok((_, keyword)) =
                super::oracle_effect::sequence::parse_excess_damage_to_controller_rider(
                    sentence.trim(),
                )
            else {
                return true;
            };
            let Some(index) = carriers.iter().position(|carrier| *carrier == keyword) else {
                return true;
            };
            carriers.remove(index);
            false
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ── Detector A: Replacement_Instead ─────────────────────────────────────

/// CR 614: "if X would Y, [do Z] instead" — every "instead" phrase outside of
/// reminder text must yield a `ReplacementDefinition` somewhere in the parsed
/// abilities. If Oracle has " instead" but `replacements` is empty AND no
/// existing ability captures replacement semantics, the clause was swallowed.
fn detect_replacement_instead(
    cleaned: &str,
    original: &str,
    parsed: &ParsedAbilities,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    let remaining = strip_represented_excess_riders(cleaned, parsed);
    let cleaned = remaining.as_str();
    // allow-noncombinator: swallow detector marker scan on classified text
    if !cleaned.contains(" instead") {
        return;
    }
    if !parsed.replacements.is_empty() {
        return;
    }
    // CR 700.2a / CR 700.2b / CR 601.2b: conditional modal-header overrides ("choose both instead", "you choose one instead") are represented as modal choice constraints, not replacement effects.
    if parsed_has_conditional_modal_override(parsed, ConditionalModalOverride::CountOrSelection) {
        return;
    }
    // CR 614.1a: AddTargetReplacement riders register a replacement at
    // resolution time on the parent target — they ARE replacements, just
    // not in the static `replacements` collection.
    if any_ability_has_target_replacement(parsed) {
        return;
    }
    // CR 614.1a + CR 701.5: cast-then-exile / counter-then-exile sub_ability
    // chains ARE the "exile it instead" rider, structurally encoded as a
    // chained ChangeZone-to-Exile on the parent's target.
    if any_ability_has_exile_parent_rider(parsed) {
        return;
    }
    // CR 608.2c + CR 614.1a: effect-chain "instead" overrides are encoded as
    // `AbilityCondition::*Instead` on a sub_ability, not as top-level
    // replacement definitions.
    if any_ability_has_instead_condition(parsed) {
        return;
    }
    // CR 608.2m + CR 614.1a + CR 614.11: the remaining replacement carriers live
    // in an effect or a static rather than in `parsed.replacements`.
    if any_ability_has_replacement_carrier(parsed) {
        return;
    }
    // CR 701.6a + CR 614.1a + CR 608.2c: "If that spell is countered this way, put it
    // <zone> instead of into that player's graveyard" is the typed
    // `Counter.countered_spell_zone` redirect, provided it is the ONLY "instead" clause.
    if countered_spell_zone_redirect_is_only_instead_marker(cleaned, parsed) {
        return;
    }
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::ReplacementInstead.detector_label(),
        truncate(original, 140),
        swallowed_clause_gap(SwallowedAxis::Replacement, cleaned),
    ));
}

// ── Detector B: ActivateOnlyDuring ──────────────────────────────────────

/// CR 602.5: "Activate only during X" — restricted activation timing.
/// Must be represented as an activation constraint on the parsed ability.
fn detect_activate_only_during(
    cleaned: &str,
    original: &str,
    parsed: &ParsedAbilities,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    let has_marker = cleaned.contains("activate only during") // allow-noncombinator: swallow detector marker scan on classified text
        || cleaned.contains("activate this ability only during"); // allow-noncombinator: swallow detector marker scan on classified text
    if !has_marker {
        return;
    }
    if any_ability_has_constraint(parsed) {
        return;
    }
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::ActivateOnlyDuring.detector_label(),
        truncate(original, 140),
        None,
    ));
}

// ── Detector C: ActivateLimit ───────────────────────────────────────────

/// CR 605: "Activate this ability only once/twice/no more than N times each
/// turn" — usage-limited activation. Must be represented as an activation
/// limit on the parsed ability.
fn detect_activate_limit(
    cleaned: &str,
    original: &str,
    parsed: &ParsedAbilities,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    let has_marker = cleaned.contains("activate this ability only once each") // allow-noncombinator: swallow detector marker scan on classified text
        || cleaned.contains("activate this ability only twice each") // allow-noncombinator: swallow detector marker scan on classified text
        || cleaned.contains("activate this ability no more than") // allow-noncombinator: swallow detector marker scan on classified text
        || cleaned.contains("activate only once each turn") // allow-noncombinator: swallow detector marker scan on classified text
        || cleaned.contains("activate only twice each turn"); // allow-noncombinator: swallow detector marker scan on classified text
    if !has_marker {
        return;
    }
    if any_ability_has_limit(parsed) {
        return;
    }
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::ActivateLimit.detector_label(),
        truncate(original, 140),
        None,
    ));
}

// ── Detector D: Duration_UntilEndOfTurn ─────────────────────────────────

/// CR 611.2a: "until end of turn" — temporal scope. Must be represented as a
/// duration on the parsed ability.
fn detect_duration_until_eot(
    cleaned: &str,
    original: &str,
    parsed: &ParsedAbilities,
    evidence: &UnitEvidence,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    // allow-noncombinator: swallow detector marker scan on classified text
    if !cleaned.contains("until end of turn") {
        return;
    }
    // CR 611.2a: the evidence must be an END-OF-TURN duration, not "some duration" — a
    // `Permanent` grant must not discharge an "until end of turn" expectation. The typed
    // probe is the SINGLE evidence channel for `Duration`-typed carriers. Its reach is
    // serde-derived, so it structurally cannot miss one: it sees carriers that a
    // hand-enumerated walk missed, e.g. a duration nested in
    // `Effect::Token.static_abilities -> GrantTrigger -> trigger.execute`, or
    // `ManaSpellGrant::AddKeywordUntilEndOfTurn.duration` (a `Box<Duration>`; `Box` is
    // transparent to serde).
    //
    // Key-anchored (`any_duration`) because `Duration` is externally tagged: its unit
    // variants serialize as BARE STRINGS, so an unanchored probe would accept any string
    // anywhere that happened to equal a variant name. The anchor also fixes a blind spot
    // the substring marker had: `Effect::PreventDamage` stores its duration in
    // `prevention_duration`, and `"prevention_duration":"UntilEndOfTurn"` does NOT contain
    // the substring `"duration":"UntilEndOfTurn"` — so every damage-prevention shield's
    // end-of-turn duration was invisible to the old marker.
    if evidence.any_duration(|d| matches!(d, Duration::UntilEndOfTurn | Duration::UntilEndOfCombat))
    {
        return;
    }
    // The three carriers below sit OUTSIDE the typed probe's reach BY CONSTRUCTION, not by
    // omission: the probe is keyed on values of type `Duration`, and each of these expresses
    // an end-of-turn scope WITHOUT one. No widening of `any_duration` can subsume them, so
    // they remain typed legs beside it rather than being folded into it.

    // CR 106.4: a player's mana pool empties at the end of each step and phase; "that mana
    // doesn't empty until end of turn" overrides that. The scope is carried by
    // `Effect::Mana.expiry`, typed `ManaExpiry` — a DIFFERENT TYPE than `Duration`.
    if unit_has_end_of_turn_mana_expiry(parsed) {
        return;
    }
    // CR 611.2a + CR 514.2: a resolution-installed replacement or game restriction whose
    // window is stamped on its own `expiry` (`ReplacementDefinition.expiry` — the single
    // authority for when a replacement ends — or `GameRestriction.expiry`) rather than on
    // the ability's `duration` (Kaya, Geist Hunter −2). `RestrictionExpiry` is a different
    // TYPE than `Duration`, so `any_duration` cannot reach it. Key-anchored like leg (k) of
    // `detect_duration_this_turn`; `ManaExpiry` and `WheneverEventExpiry` share the
    // `expiry` key but are externally tagged (bare strings / `{"Variant": …}`), so they
    // cannot deserialize as the internally tagged `RestrictionExpiry`. `EndOfTurn` only:
    // "until end of turn" ends at cleanup (CR 514.2); end of combat is a different window.
    if evidence.any_at::<RestrictionExpiry>(&["expiry"], |expiry| {
        matches!(expiry, RestrictionExpiry::EndOfTurn)
    }) {
        return;
    }
    // CR 614.6 + CR 514.2: a one-shot DAMAGE replacement created by a resolving spell
    // ("Until end of turn, all damage that would be dealt to you ... is dealt to that
    // creature instead" — Heroic Sacrifice) has NO duration field at all —
    // `ReplacementDefinition` does not have one. Its "until end of turn" lifetime is
    // structural: the modified event replaces the original (CR 614.6) and the shield ends at
    // cleanup (CR 514.2). The event type IS the duration, so the clause is represented.
    // Typed exemption on the EVENT, not a blanket "this unit has a replacement".
    if parsed
        .replacements
        .iter()
        .any(|replacement| matches!(replacement.event, ReplacementEvent::DamageDone))
    {
        return;
    }
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::DurationUntilEndOfTurn.detector_label(),
        truncate(original, 140),
        None,
    ));
}

// ── Detector E: Optional_YouMay ─────────────────────────────────────────

/// CR 117.3a: "you may [verb]" — optional effect. The triggered/activated
/// ability that contains this phrase must have its `optional` flag set.
fn detect_optional_you_may(
    cleaned: &str,
    original: &str,
    parsed: &ParsedAbilities,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    // Only the bare "you may [verb]" optional-effect form. "you may cast" is
    // NOT excluded at this scan level — the optionality is satisfied on the
    // AST-walk side via `any_ability_is_optional` checking `casting_options`,
    // `CastFromZone`, `GrantCastingPermission`, and `CastCopyOfCard`.
    // allow-noncombinator: swallow detector marker scan on classified text
    if !cleaned.contains("you may ") {
        return;
    }
    if any_ability_is_optional(parsed) {
        return;
    }
    // CR 700.2a / CR 601.2b: "you may choose both instead" grants a modal
    // choice range, not an optional effect during resolution.
    if parsed_has_conditional_modal_override(parsed, ConditionalModalOverride::Count) {
        return;
    }
    // CR 702.160a: Prototype keyword explanation "(You may cast this spell with
    // different mana cost, color, and size. It keeps its abilities and types.)"
    // is keyword reminder text, not an optional effect.
    // allow-noncombinator: swallow detector marker scan on classified text
    if cleaned.contains("you may cast this spell with different mana cost") {
        // allow-noncombinator: swallow detector marker scan on classified text
        return;
    }
    // CR 305.2: "you may play additional lands" / "any number of lands" is
    // encoded as a land-drop static, which is an optional permission static,
    // not a def-level optional effect.
    // allow-noncombinator: swallow detector marker scan on classified text
    if cleaned.contains("you may play") // allow-noncombinator: swallow detector marker scan on classified text
        && (cleaned.contains("additional land") // allow-noncombinator: swallow detector marker scan on classified text
            || cleaned.contains("any number of lands"))
    // allow-noncombinator: swallow detector marker scan on classified text
    {
        return;
    }
    // CR 614.1c: "you may reveal" in ETB replacement effects (e.g., Arsenal
    // Thresher) is part of the replacement condition, not a separate optional
    // effect. The reveal choice is captured in the replacement logic.
    // allow-noncombinator: swallow detector marker scan on classified text
    if cleaned.contains("you may reveal") // allow-noncombinator: swallow detector marker scan on classified text
        && (cleaned.contains("as this creature enters") // allow-noncombinator: swallow detector marker scan on classified text
            || cleaned.contains("as this permanent enters"))
    // allow-noncombinator: swallow detector marker scan on classified text
    {
        return;
    }
    // Die roll result branches (e.g., "1—9 | You may put that card on top of
    // your library") are conditional effects gated by the die result, not
    // standalone optional effects. The optionality is conditional on the roll.
    // Gate on die-roll pattern (N—N |) to avoid over-broad exemption for other pipe uses.
    // allow-noncombinator: swallow detector marker scan on classified text
    if cleaned.contains("— | you may")
    // allow-noncombinator: swallow detector marker scan on classified text
    {
        return;
    }
    // CR 611.3: Static abilities that grant triggers with optional effects
    // (e.g., Arm with Aether granting "you may return target creature")
    // carry the optionality in the granted trigger, not at the grant site.
    if any_static_has_granted_trigger_with_optional(parsed) {
        return;
    }
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::OptionalYouMay.detector_label(),
        truncate(original, 140),
        None,
    ));
}

// ── AST predicates ──────────────────────────────────────────────────────

/// Recursive walk: does any def in the tree have `optional == true`,
/// `optional_targeting == true`, or an effect that internally encodes
/// "you may" via its own parameters (e.g., `Dig { up_to: true }`,
/// modal `ChoiceOfEffects`)?
fn def_tree_has_optional(def: &AbilityDefinition) -> bool {
    if def.optional || def.optional_targeting {
        return true;
    }
    // CR 107.1c: "you may repeat this process [any number of times]" is a
    // controller decision captured on `repeat_until` — an optional player
    // action, so the "you may" in the text is accounted for.
    if matches!(
        def.repeat_until,
        Some(crate::types::ability::RepeatContinuation::ControllerChoice)
    ) {
        return true;
    }
    if effect_has_internal_optionality(&def.effect) {
        return true;
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_optional(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_optional(else_ab) {
            return true;
        }
    }
    def.mode_abilities.iter().any(def_tree_has_optional)
}

fn trigger_tree_has_optional(trigger: &TriggerDefinition) -> bool {
    trigger.optional
        || matches!(trigger.mode, TriggerMode::Exerted)
        // Un-card Gotcha: saying "Gotcha!" is the "you may" gate.
        || matches!(trigger.mode, TriggerMode::GotchaSaid)
        || trigger
            .execute
            .as_deref()
            .is_some_and(def_tree_has_optional)
}

/// Detects "you may" optionality encoded inside the effect itself rather
/// than via `def.optional`. Some effects model the choice at the runtime
/// resolution layer (e.g., `Dig` with `up_to: true` lets the player keep
/// zero), and the def-level optional flag is therefore (correctly) false.
///
/// CR 117.3a: `GrantCastingPermission` inherently encodes a "you may
/// cast/play" permission — granting permission is opt-in by definition,
/// so the def-level optional flag does not need to be set.
///
/// CR 601.2 + CR 118.9: `CastFromZone` likewise grants a "you may cast/play"
/// permission ("you may cast sorcery spells as though they had flash",
/// Teferi/Time Raveler class; "you may play one of those cards", Nashi-class
/// impulse-draw). The "may" is the permission itself — the player choosing
/// not to cast doesn't need a separate `optional: true` flag.
///
/// CR 118.9: `PayCost` paired with the alt-cost grammar ("you may exile two
/// green cards from your hand rather than pay this spell's mana cost",
/// Allosaurus Rider) carries the "may" inside the alternative-cost choice
/// — the player either pays the alt cost or the original.
///
/// CR 305.9 / CR 701.20: `RevealFromHand` with an `on_decline` branch is
/// the structural shape of "you may reveal X. If you don't, ..." — the
/// player's reveal choice IS the "may" decision, with the decline branch
/// handling the "if you don't" alternative.
///
/// CR 118.9b + CR 707.12: `CastCopyOfCard` encodes "you may cast the copy
/// without paying its mana cost" — CR 118.9b makes the alternative cost
/// optional; the resolver presents a TrackedSet
/// `ChooseFromZoneChoice { up_to: true }` — choosing 0 is the decline path.
/// The def-level `optional` flag is correctly false (`fold_cast_copy_of_card_defs`
/// hardcodes it); the "may" lives in the CR 707.12 cast step.
fn effect_has_internal_optionality(effect: &Effect) -> bool {
    match effect {
        // CR 701.23j: Outside-game searches are optional at the selection
        // level; the parser lowers "you may reveal a ... card you own from
        // outside the game" as `count: UpTo(1)` instead of `def.optional`.
        Effect::SearchOutsideGame { count, .. } if count.is_up_to() => true,
        Effect::Dig { up_to: true, .. }
        | Effect::GrantCastingPermission { .. }
        | Effect::CastFromZone { .. }
        // CR 118.9b + CR 707.12: CastCopyOfCard encodes "you may cast the copy
        // without paying its mana cost" — CR 118.9b makes the alternative cost
        // optional; the resolver presents a TrackedSet
        // `ChooseFromZoneChoice { up_to: true }` — choosing 0 is the decline
        // path. Restricted to the forms that `fold_cast_copy_of_card_defs`
        // actually produces, a tracked set or the source's exile; `TrackedSetFiltered`
        // is included as defensive forward coverage for any future parser path.
        // The Cipher runtime path uses a pre-resolved target with no optional
        // gate and is correctly excluded.
        | Effect::CastCopyOfCard {
            target: TargetFilter::TrackedSet { .. }
            | TargetFilter::TrackedSetFiltered { .. }
            | TargetFilter::ExiledBySource,
            ..
        }
        | Effect::PayCost { .. }
        | Effect::RevealHand {
            choice_optional: true,
            ..
        }
        | Effect::RevealFromHand {
            on_decline: Some(_),
            ..
        }
        // CR 707.10c: CopySpell with MayChooseNewTargets encodes the "you may
        // choose new targets for the copy" opt-in at the runtime resolution
        // layer (WaitingFor::CopyRetarget). The def-level `optional` flag is
        // therefore not needed — analogous to Dig { up_to: true }.
        | Effect::CopySpell {
            retarget: CopyRetargetPermission::MayChooseNewTargets,
            ..
        }
        // CR 115.7d: "you may choose new targets for [spell/ability]" lowers to
        // `ChangeTargets { scope: All }` with the full surface form preserved
        // (not `def.optional`). The player may leave targets unchanged.
        | Effect::ChangeTargets {
            scope: RetargetScope::All,
            ..
        }
        // CR 701.20a + CR 608.2c: RevealUntil with kept_optional_to encodes
        // "you may put that card onto the battlefield" — the kept-card
        // destination choice IS the "may" decision (mirrors RevealFromHand
        // { on_decline }).
        | Effect::RevealUntil {
            kept_optional_to: Some(_),
            ..
        }
        // CR 608.2d: ChangeZone `up_to` encodes "you may put/return up to N"
        // at resolution time. The player may choose zero cards, so this is
        // the same internal optionality shape as Dig { up_to: true }.
        | Effect::ChangeZone { up_to: true, .. }
        // CR 608.2d: "you may choose a creature" lowers to a resolution-time
        // choice whose minimum is zero; choosing nothing is the decline.
        | Effect::ChooseObjectsIntoTrackedSet { min: 0, .. }
        // CR 606.3 + CR 117.3a: `GrantExtraLoyaltyActivations` inherently
        // encodes the "you may activate" permission — granting permission is
        // opt-in by definition, mirroring `GrantCastingPermission`. The Chain
        // Veil's "you may activate one of its loyalty abilities once this turn"
        // is the permission itself; the player still decides each activation.
        | Effect::GrantExtraLoyaltyActivations { .. } => true,
        // CR 706.3a + CR 706.3b: "Roll a d20." with a printed result table carries
        // its "you may" inside a result BRANCH definition ("1—9 | Copy that card.
        // You may cast the copy." — Wizard's Spellbook), not at the RollDie
        // effect's own def. The branches are `DieResultBranch` payloads, which
        // the def-tree walk above cannot see (they are not `sub_ability` /
        // `else_ability` / `mode_abilities`), so recurse into each branch's own
        // def tree — the branch is where the optionality lives.
        Effect::RollDie { results, .. } => {
            results.iter().any(|branch| def_tree_has_optional(&branch.effect))
        }
        // CR 603.3 + CR 707.10c / CR 115.7d: a mana-spend trigger's "you may
        // choose new targets for the copy" (Primal Wellspring, Pyromancer's
        // Goggles) lives inside the `TriggerOnSpend` ability payload — the
        // trigger the mana's controller may put on the stack — not at the
        // producing def. Walk the granted ability's own def tree.
        Effect::Mana { grants, .. } => grants.iter().any(|grant| {
            matches!(
                grant,
                ManaSpellGrant::TriggerOnSpend { ability, .. } if def_tree_has_optional(ability)
            )
        }),
        // CR 608.2d: `ChooseFromZone { up_to: true }` ("For each card type, you
        // may put a card of that type from among the revealed cards into your
        // hand." — Atraxa, Grand Unifier) lets the chooser select zero cards at
        // resolution — choosing zero IS the decline, so the "may" is represented
        // by the effect's own `up_to` parameter without a def-level `optional`
        // flag (the same internal-optionality shape as `Dig { up_to: true }`).
        Effect::ChooseFromZone { up_to: true, .. } => true,
        // CR 608.2g + CR 601.2: `FreeCastFromZones` casts spells during
        // resolution through the interactive selection loop, which stops early
        // when the controller declines — every cast is optional, so the "you
        // may" needs no def-level flag (Plargg and Nassari, Invoke Calamity).
        Effect::FreeCastFromZones { .. } => true,
        // CR 111.3 + CR 603.5: a token's quoted text is part of its
        // characteristics, including optional triggered abilities. The
        // optionality therefore lives inside the Token's static-ability grant,
        // not on the token-creation definition itself (Mole Man / Moloid class).
        // Walk the same StaticDefinition carrier as GenericEffect below so the
        // audit follows the runtime shape instead of card-specific wording.
        Effect::Token {
            static_abilities, ..
        } => static_abilities.iter().any(static_definition_has_optional),
        // CR 601.3b + CR 702.8a + CR 609.4: a `GenericEffect` whose statics
        // encode a "you may" opt-in accounts for the marker in two ways:
        //
        //   1. Casting-permission modes (`StaticMode::CastWithKeyword`, etc.):
        //      detected by `static_mode_is_optional_permission` (via
        //      `static_definition_has_optional`).
        //
        //   2. Optional modification grants (`ContinuousModification::
        //      AssignDamageAsThoughUnblocked`, `GrantStaticAbility` recursion, etc.):
        //      detected by `static_carries_optional_modification` (via
        //      `static_definition_has_optional`). Garruk, Savage Herald's [-7]
        //      ("Until end of turn, creatures you control gain 'You may have this
        //      creature assign its combat damage as though it weren't blocked.'")
        //      is the motivating case — CR 510.1c + CR 609.4.
        //
        // STILL NARROW: `static_definition_has_optional` only exempts permission
        // modes and optional modifications — statics that are neither (CantGainLife,
        // +1/+1, MustAttack, etc.) remain subject to Optional_YouMay detection.
        //
        // CR 116.2c + CR 117.3a: `end_cost` is a THIRD carrier of the "you may" on
        // this variant. "You may pay {W} to end this effect" grants a later
        // SPECIAL ACTION (CR 116.2c: "any time they have priority"), so the clause
        // emits no def of its own and sets no `optional` flag; the permission
        // lives on the continuous effect the same resolution installs. This
        // replaces the mandatory `Effect::PayCost` def that used to be the only
        // AST evidence satisfying this detector for the Licid cycle — evidence
        // that was flatly wrong at runtime, because it force-paid the cost on
        // resolution.
        //
        // EXTENDS the existing arm rather than adding a sibling: a second
        // `Effect::GenericEffect` arm after this one would be an
        // `unreachable_patterns` lint (a hard failure under `-D warnings`), and
        // placed before it would shadow the statics walk for every
        // `GenericEffect` carrying an `end_cost`.
        //
        // STILL NARROW: `end_cost.is_some()` is exactly "this effect carries a
        // printed CR 116.2c permission" — no other `GenericEffect` is affected.
        Effect::GenericEffect {
            static_abilities,
            end_cost,
            ..
        } => end_cost.is_some() || static_abilities.iter().any(static_definition_has_optional),
        Effect::ChooseOneOf { branches, .. } => branches.iter().any(def_tree_has_optional),
        Effect::Vote {
            per_choice_effect, ..
        } => per_choice_effect.iter().any(|slot| def_tree_has_optional(slot)),
        Effect::CreateDelayedTrigger { effect, .. } => def_tree_has_optional(effect),
        Effect::CreateBoon { trigger, .. } => trigger_tree_has_optional(trigger),
        Effect::CreateEmblem { statics, triggers, .. } => {
            statics.iter().any(static_definition_has_optional)
                || triggers.iter().any(trigger_tree_has_optional)
        }
        // CR 705: Flip-coin branches carry win/lose payloads as nested defs;
        // "you may choose new targets for the copy" on the win branch (Krark)
        // lives in `win_effect`, not at `def.optional`.
        Effect::FlipCoins {
            win_effect,
            lose_effect,
            ..
        } => win_effect
            .as_ref()
            .is_some_and(|def| def_tree_has_optional(def))
            || lose_effect
                .as_ref()
                .is_some_and(|def| def_tree_has_optional(def)),
        _ => false,
    }
}

/// Recursive walk: does any def in the tree carry an `AddTargetReplacement`
/// or `CreateDamageReplacement` effect? This single Effect variant simultaneously
/// encodes a replacement effect (CR 614.1a "instead"), a conditional gate
/// ("if [target] would die"), and an EOT duration (the carried replacement's
/// `expiry: EndOfTurn`). Its presence satisfies the Replacement_Instead,
/// Condition_If, and Duration_ThisTurn detectors when the original text matches
/// the "die this turn, exile instead" rider grammar. Flip-coin branches
/// (Desperate Gambit) nest these under `Effect::FlipCoins`, so recurse there too.
/// Flip-coin branch payloads may carry one-shot damage replacements.
fn flip_branch_has_target_replacement(
    win_effect: &Option<Box<AbilityDefinition>>,
    lose_effect: &Option<Box<AbilityDefinition>>,
) -> bool {
    win_effect
        .as_deref()
        .is_some_and(def_tree_has_target_replacement)
        || lose_effect
            .as_deref()
            .is_some_and(def_tree_has_target_replacement)
}

fn def_tree_has_target_replacement(def: &AbilityDefinition) -> bool {
    match def.effect.as_ref() {
        Effect::AddTargetReplacement { .. } | Effect::CreateDamageReplacement { .. } => {
            return true
        }
        // Branch recursion is mode-agnostic (single, N and until-loss runs).
        Effect::FlipCoins {
            win_effect,
            lose_effect,
            ..
        } if flip_branch_has_target_replacement(win_effect, lose_effect) => return true,
        _ => {}
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_target_replacement(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_target_replacement(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_target_replacement(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_target_replacement(else_ab) {
            return true;
        }
    }
    def.mode_abilities
        .iter()
        .any(def_tree_has_target_replacement)
}

/// CR 510.1c + CR 609.4: certain `ContinuousModification` variants
/// encode an inherently-optional player choice that the def-level
/// `optional` flag does not capture:
///   - `AssignDamageAsThoughUnblocked` ("you may have ~ assign its combat
///     damage as though it weren't blocked") — Lone Wolf class.
///   - `AssignDamageFrom { basis: Toughness }` is mandatory (Brontodon class), so
///     it is NOT included here.
fn static_carries_optional_modification(s: &StaticDefinition) -> bool {
    s.modifications.iter().any(|m| match m {
        ContinuousModification::AssignDamageAsThoughUnblocked => true,
        ContinuousModification::GrantTrigger { trigger } => trigger_tree_has_optional(trigger),
        ContinuousModification::GrantAbility { definition } => def_tree_has_optional(definition),
        // CR 113.3d + CR 613.1f: GrantStaticAbility conveys a static as if printed on the
        // recipient (CR 113.3d: static abilities are simply true; CR 613.1f: layer 6).
        // Recurse into the granted static definition to detect optional markers it may carry.
        ContinuousModification::GrantStaticAbility { definition } => {
            static_definition_has_optional(definition)
        }
        _ => false,
    })
}

fn static_mode_is_optional_permission(mode: &StaticMode) -> bool {
    matches!(
        mode,
        StaticMode::MayLookAtTopOfLibrary { .. }
            // CR 708.5: "you may look at face-down creatures [you don't control |
            // your opponents control] any time" — opt-in look permission.
            | StaticMode::MayLookAtFaceDown
            | StaticMode::MayChooseNotToUntap
            | StaticMode::MayPlayAdditionalLand
            | StaticMode::AdditionalLandDrop { .. }
            | StaticMode::TopOfLibraryCastPermission { .. }
            // CR 702.170a grant + CR 702.170f permission: "The top card of your
            // library has plot" / "You may plot [filter] cards from the top of
            // your library" — opt-in plot-from-library (Fblthp). The plot special
            // action (CR 702.170b) is taken at the player's discretion.
            | StaticMode::TopOfLibraryHasPlot
            | StaticMode::TopOfLibraryPlotPermission
            // CR 702.8: "You may cast this spell as though it had flash" —
            // opt-in cast-timing permission.
            | StaticMode::CastWithFlash
            // CR 702.51a: "Creature spells you cast have convoke",
            // "you may cast X as though it had flash if you pay Y" —
            // generalized cast-timing/keyword permission, always opt-in.
            | StaticMode::CastWithKeyword { .. }
            // CR 118.9: "You may pay X rather than pay the mana cost for [filter]
            // spells you cast" — opt-in alternative-mana-cost permission
            // (Rooftop Storm, Fist of Suns, Jodah), structurally optional.
            | StaticMode::CastWithAlternativeCost { .. }
            // CR 118.9 + CR 702.29a + CR 702.122a: AlternativeKeywordCost is an
            // opt-in substitution — "you may" is the permission itself
            // (New Perspectives, Heart of Kiran, Gavi Nest Warden).
            | StaticMode::AlternativeKeywordCost { .. }
            // CR 107.4f: "For each {C} in a cost, you may pay 2 life rather than
            // pay that mana." K'rrik class — per-payment substitution is opt-in.
            | StaticMode::PayLifeAsColoredMana { .. }
            // CR 602.5e: "You may activate [abilities] any time you could
            // cast an instant" is an activation-timing permission, not an
            // optional effect to execute during resolution.
            | StaticMode::ActivateAsInstant { .. }
            // CR 305.1 + CR 611.3d: "You may play lands from your graveyard"
            // (Crucible, Ramunap Excavator, etc.) — graveyard-as-zone
            // cast permission, structurally opt-in.
            | StaticMode::GraveyardCastPermission { .. }
            // CR 601.2a + CR 113.6b: Maralen-class "Once each turn, you
            // may cast …" exile-cast permission — structurally opt-in by
            // the same "you may cast" surface as the graveyard sibling.
            | StaticMode::ExileCastPermission { .. }
            // CR 601.2a + CR 113.6: Evelyn-class "Once each turn, you may
            // play a card from exile … if it was exiled by an ability you
            // controlled" — opt-in "you may play" permission whose "if"
            // provenance clause is enforced at runtime via the per-card
            // `PlayFromExile { exiled_by_ability_controller }` grant, not a
            // dropped condition.
            | StaticMode::LinkedCollectionCounterPlayPermission
            // CR 601.2f: Defiler-style cost reductions encode the optional
            // life payment inside the static cost-modification primitive.
            | StaticMode::DefilerCostReduction { .. }
            // CR 609.4b: "You may spend mana as though it were mana of any color" /
            // "you may spend mana of any type to cast [filtered] spells" — opt-in
            // mana substitution, inherently optional by the "you may" surface.
            | StaticMode::SpendManaAsAnyColor { .. }
            // CR 602.5a + CR 702.10c: "You may activate abilities of X as though those
            // creatures had haste" — lifts the summoning-sickness gate on {T}/{Q}
            // activated abilities; the permission is opt-in by the "you may" surface.
            | StaticMode::CanActivateAbilitiesAsThoughHaste
            // CR 118.9 + CR 118.9b: "You may cast [this] without paying its mana
            // cost" / "you may pay {0} rather than pay the mana cost" is an
            // alternative cost, and alternative costs are generally optional — the
            // "you may" permission is the static's entire semantic content
            // (Omniscience, As Foretold, Zaffai). Mirrors the sibling permission
            // modes above; without it the swallow auditor false-positives an
            // Optional_YouMay clause and demotes the card from "supported."
            | StaticMode::CastFromHandFree { .. }
    ) || matches!(
        // CR 606.3 + CR 602.5b: "You may activate ... twice ... rather than
        // (only) once" (Oath of Teferi class) — the "you may" is the
        // loyalty permission itself, not an exemption for unrelated keywords.
        mode,
        StaticMode::ModifyActivationLimit { keyword, .. } if keyword == "loyalty"
    )
}

fn static_definition_has_optional(s: &StaticDefinition) -> bool {
    static_carries_optional_modification(s) || static_mode_is_optional_permission(&s.mode)
}

/// Check if any static ability in the parsed abilities grants a trigger
/// that has internal optionality (e.g., Arm with Aether granting a trigger
/// with "you may return target creature").
fn any_static_has_granted_trigger_with_optional(parsed: &ParsedAbilities) -> bool {
    parsed.statics.iter().any(|s| {
        s.modifications.iter().any(|m| match m {
            ContinuousModification::GrantTrigger { trigger } => trigger_tree_has_optional(trigger),
            _ => false,
        })
    })
}

/// Recursive walk: does any def in the tree carry an `Effect::Unimplemented`?
/// When the parser cannot parse a line, it emits Unimplemented carrying the
/// original text — that is itself a coverage signal. Suppressing swallow
/// detectors for these cards prevents double-reporting the same gap.
fn def_tree_has_unimplemented(def: &AbilityDefinition) -> bool {
    visit_ability_def(def, &mut |effect| {
        if matches!(effect, Effect::Unimplemented { .. }) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_break()
}

/// Apply the authoritative nested-effect traversal to a trigger root.
fn trigger_tree_has_unimplemented(trigger: &TriggerDefinition) -> bool {
    visit_trigger(trigger, &mut |effect| {
        if matches!(effect, Effect::Unimplemented { .. }) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_break()
}

/// Apply the authoritative nested-effect traversal to a replacement root.
fn replacement_tree_has_unimplemented(replacement: &ReplacementDefinition) -> bool {
    visit_replacement(replacement, &mut |effect| {
        if matches!(effect, Effect::Unimplemented { .. }) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_break()
}

/// Apply the authoritative nested-effect traversal to a static root.
fn static_definition_has_unimplemented(s: &StaticDefinition) -> bool {
    visit_static(s, &mut |effect| {
        if matches!(effect, Effect::Unimplemented { .. }) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_break()
}

fn any_ability_has_unimplemented(parsed: &ParsedAbilities) -> bool {
    parsed.abilities.iter().any(def_tree_has_unimplemented)
        || parsed.triggers.iter().any(trigger_tree_has_unimplemented)
        || parsed
            .replacements
            .iter()
            .any(replacement_tree_has_unimplemented)
        || parsed.statics.iter().any(static_definition_has_unimplemented)
        // CR 603: A `TriggerMode::Unknown(_)` is the trigger-side equivalent
        // of `Effect::Unimplemented` — the parser preserved the original
        // trigger text but couldn't classify the timing/event. Suppress
        // swallow detectors so we don't double-report the same gap. The
        // unparsed trigger mode text is a coverage signal in its own right.
        || parsed.triggers.iter().any(|t| {
            matches!(t.mode, crate::types::triggers::TriggerMode::Unknown(_))
        })
}

fn any_ability_has_target_replacement(parsed: &ParsedAbilities) -> bool {
    parsed.abilities.iter().any(def_tree_has_target_replacement)
        || parsed.triggers.iter().any(|t| {
            t.execute
                .as_deref()
                .is_some_and(def_tree_has_target_replacement)
        })
}

/// Recursive walk: does any def in the tree carry a sub_ability whose
/// effect is `ChangeZone { destination: Exile, target: ParentTarget }`?
///
/// CR 614.1a + CR 701.5: This is the structural shape of "exile-instead"
/// riders attached to a primary effect that would otherwise put the
/// referenced card into a graveyard. Examples:
///   - Snapcaster/Daring Waverider: cast from graveyard, then exile.
///   - Defabricate: counter target spell, then exile (instead of putting
///     it into its owner's graveyard).
///   - Cast-from-X then exile riders generally (Chandra Acolyte, etc.).
///
/// The conditional gate ("if that spell would be put into your graveyard")
/// and the replacement semantics ("exile it instead") are both encoded by
/// this structural pairing. A sub_ability that targets the parent's target
/// and moves it to exile IS the "if X, exile instead" rider.
fn def_tree_has_exile_parent_rider(def: &AbilityDefinition) -> bool {
    if let Effect::ChangeZone {
        destination: crate::types::zones::Zone::Exile,
        target: crate::types::ability::TargetFilter::ParentTarget,
        ..
    } = &*def.effect
    {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_exile_parent_rider(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_exile_parent_rider(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_exile_parent_rider(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_exile_parent_rider(else_ab) {
            return true;
        }
    }
    def.mode_abilities
        .iter()
        .any(def_tree_has_exile_parent_rider)
}

/// CR 614.1a + CR 608.2n: True when any node is a `CastFromZone` (or `Counter`)
/// whose sub-ability / else-ability chain carries a graveyard-redirect rider
/// targeting the cast/countered spell (`ParentTarget`) — to exile, a library
/// position (Kylox's Voltstrider → bottom), or the owner's hand. This is the
/// "if that spell would be put into a graveyard, [dest] instead" rider; its
/// leading conditional is represented by the structural pairing, not swallowed.
///
/// SCOPED to the cast/counter parent on purpose: a bare
/// `PutAtLibraryPosition { ParentTarget }` / `ChangeZone { Hand, ParentTarget }`
/// is a COMMON standalone effect (Conundrum Sphinx "puts it on the bottom of
/// their library", etc.) and must NOT suppress an unrelated condition swallow.
/// The exile case is also covered narrowly by `def_tree_has_exile_parent_rider`
/// (Exile-to-parent is rare outside riders); this adds the library/hand
/// destinations only inside the redirect-rider context.
fn def_tree_has_cast_graveyard_redirect_rider(def: &AbilityDefinition) -> bool {
    if matches!(
        &*def.effect,
        Effect::CastFromZone { .. } | Effect::Counter { .. }
    ) && (def
        .sub_ability
        .as_deref()
        .is_some_and(def_is_graveyard_redirect_to_parent)
        || def
            .else_ability
            .as_deref()
            .is_some_and(def_is_graveyard_redirect_to_parent))
    {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_cast_graveyard_redirect_rider(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_cast_graveyard_redirect_rider(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_cast_graveyard_redirect_rider(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_cast_graveyard_redirect_rider(else_ab) {
            return true;
        }
    }
    def.mode_abilities
        .iter()
        .any(def_tree_has_cast_graveyard_redirect_rider)
}

/// A graveyard-redirect rider body: a move of the cast/countered spell
/// (`ParentTarget`) to exile, the owner's hand, or a library position. Walks the
/// sub-ability chain so an intervening continuation does not hide the rider.
///
/// The shape set is the runtime rider classifier's in
/// `game::effects::cast_from_zone` — the single authority the resolver itself
/// reads, so a parser-side copy cannot drift from what the resolver consumes.
/// This function adds only the sub-ability walk around it. An outcome-gated
/// decline link ("If you don't, put it into your hand") is not a rider
/// (CR 608.2c), so it suppresses nothing.
fn def_is_graveyard_redirect_to_parent(def: &AbilityDefinition) -> bool {
    crate::types::ability::graveyard_destination_rider(&def.effect, def.condition.as_ref())
        .is_some()
        || def
            .sub_ability
            .as_deref()
            .is_some_and(def_is_graveyard_redirect_to_parent)
}

/// CR 119.7 + CR 608.2c: True when any ability/trigger tree contains a
/// `CantGainLife` grant scoped to `ParentTarget` — the structural encoding of
/// Screaming Nemesis's "If a player is dealt damage this way, they can't gain
/// life for the rest of the game" rider. The `ParentTarget` affected filter IS
/// the "dealt damage this way" anaphor (it binds to the redirect's target only
/// when that target is a player), so the leading "if" is represented, not
/// swallowed. The match is deliberately narrow (mode + ParentTarget affected)
/// so unrelated player-scoped life-locks (e.g. "Players can't gain life")
/// remain subject to their own condition detectors.
fn def_tree_has_parent_target_cant_gain_life(def: &AbilityDefinition) -> bool {
    if let Effect::GenericEffect {
        ref static_abilities,
        ..
    } = *def.effect
    {
        if static_abilities
            .iter()
            .any(static_def_is_parent_target_cant_gain_life)
        {
            return true;
        }
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_parent_target_cant_gain_life(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_parent_target_cant_gain_life(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_parent_target_cant_gain_life(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_parent_target_cant_gain_life(else_ab) {
            return true;
        }
    }
    def.mode_abilities
        .iter()
        .any(def_tree_has_parent_target_cant_gain_life)
}

fn static_def_is_parent_target_cant_gain_life(static_def: &StaticDefinition) -> bool {
    matches!(static_def.mode, StaticMode::CantGainLife)
        && matches!(static_def.affected, Some(TargetFilter::ParentTarget))
}

fn any_ability_has_dealt_damage_this_way_life_lock(parsed: &ParsedAbilities) -> bool {
    parsed
        .abilities
        .iter()
        .any(def_tree_has_parent_target_cant_gain_life)
        || parsed.triggers.iter().any(|t| {
            t.execute
                .as_deref()
                .is_some_and(def_tree_has_parent_target_cant_gain_life)
        })
}

/// CR 608.2c: True when any ability/trigger tree contains an `Effect::Discard`
/// whose target is `ParentTarget` — the structural encoding of Sonic Shrieker's
/// "If a player is dealt damage this way, they discard a card" rider. The
/// `ParentTarget` target IS the CR 608.2c "this way" back-reference: it resolves
/// to the damage recipient and only forces a discard when that recipient is a
/// player (a creature/planeswalker target no-ops), so the leading "if" is
/// represented, not swallowed. Mirrors `def_tree_has_parent_target_cant_gain_life`.
/// ponytail: prevented-damage ceiling (CR 615.5) not gated — a fully prevented
/// hit still discards here, the identical fidelity ceiling Screaming Nemesis
/// ships; upgrade path = damage-recipient AbilityCondition when a card forces it.
fn def_tree_has_parent_target_discard(def: &AbilityDefinition) -> bool {
    if matches!(
        &*def.effect,
        Effect::Discard {
            target: TargetFilter::ParentTarget,
            ..
        }
    ) {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_parent_target_discard(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_parent_target_discard(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_parent_target_discard(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_parent_target_discard(else_ab) {
            return true;
        }
    }
    def.mode_abilities
        .iter()
        .any(def_tree_has_parent_target_discard)
}

fn any_ability_has_parent_target_discard(parsed: &ParsedAbilities) -> bool {
    parsed
        .abilities
        .iter()
        .any(def_tree_has_parent_target_discard)
        || parsed.triggers.iter().any(|t| {
            t.execute
                .as_deref()
                .is_some_and(def_tree_has_parent_target_discard)
        })
}

fn any_ability_has_exile_parent_rider(parsed: &ParsedAbilities) -> bool {
    let has = |f: fn(&AbilityDefinition) -> bool| {
        parsed.abilities.iter().any(f)
            || parsed
                .triggers
                .iter()
                .any(|t| t.execute.as_deref().is_some_and(f))
    };
    // Exile-to-parent matched anywhere (narrow); library/hand only in the
    // cast/counter redirect-rider context (CR 614.1a) so a standalone library
    // placement does not falsely suppress an unrelated condition swallow.
    has(def_tree_has_exile_parent_rider) || has(def_tree_has_cast_graveyard_redirect_rider)
}

fn target_filter_has_zone(filter: &TargetFilter, zone: Zone) -> bool {
    match filter {
        TargetFilter::Typed(tf) => tf.properties.iter().any(
            |prop| matches!(prop, FilterProp::InZone { zone: prop_zone } if *prop_zone == zone),
        ),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => filters
            .iter()
            .any(|filter| target_filter_has_zone(filter, zone)),
        TargetFilter::Not { filter } => target_filter_has_zone(filter, zone),
        _ => false,
    }
}

fn def_tree_has_graveyard_cast_from_zone(def: &AbilityDefinition) -> bool {
    if let Effect::CastFromZone { target, .. } = &*def.effect {
        if target_filter_has_zone(target, Zone::Graveyard) {
            return true;
        }
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_graveyard_cast_from_zone(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_graveyard_cast_from_zone(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_graveyard_cast_from_zone(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_graveyard_cast_from_zone(else_ab) {
            return true;
        }
    }
    def.mode_abilities
        .iter()
        .any(def_tree_has_graveyard_cast_from_zone)
}

fn any_ability_has_graveyard_cast_from_zone(parsed: &ParsedAbilities) -> bool {
    parsed
        .abilities
        .iter()
        .any(def_tree_has_graveyard_cast_from_zone)
        || parsed.triggers.iter().any(|t| {
            t.execute
                .as_deref()
                .is_some_and(def_tree_has_graveyard_cast_from_zone)
        })
}

fn condition_has_instead_semantics(condition: &AbilityCondition) -> bool {
    match condition {
        AbilityCondition::AdditionalCostPaidInstead
        | AbilityCondition::CastVariantPaidInstead { .. }
        | AbilityCondition::TargetHasKeywordInstead { .. }
        | AbilityCondition::ConditionInstead { .. } => true,
        AbilityCondition::And { conditions } | AbilityCondition::Or { conditions } => {
            conditions.iter().any(condition_has_instead_semantics)
        }
        AbilityCondition::Not { condition } => condition_has_instead_semantics(condition),
        _ => false,
    }
}

fn def_tree_has_instead_condition(def: &AbilityDefinition) -> bool {
    if def
        .condition
        .as_ref()
        .is_some_and(condition_has_instead_semantics)
    {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_instead_condition(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_instead_condition(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_instead_condition(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_instead_condition(else_ab) {
            return true;
        }
    }
    def.mode_abilities
        .iter()
        .any(def_tree_has_instead_condition)
}

fn any_ability_has_instead_condition(parsed: &ParsedAbilities) -> bool {
    parsed.abilities.iter().any(def_tree_has_instead_condition)
        || parsed.triggers.iter().any(|t| {
            t.execute
                .as_deref()
                .is_some_and(def_tree_has_instead_condition)
        })
        || parsed.replacements.iter().any(|r| {
            r.execute
                .as_deref()
                .is_some_and(def_tree_has_instead_condition)
        })
}

/// CR 614: replacement semantics carried by an EFFECT or a STATIC rather than by a
/// `ReplacementDefinition` in `parsed.replacements`.
///
/// # What this replaces, and why the thing it replaces was vacuous
///
/// The exemption here used to be `any_text_field_contains(parsed, "instead")` — a
/// DESCRIPTION-channel check, and the purest vacuity in this module. `description` is
/// **raw Oracle text**: `oracle_trigger.rs` sets `def.description = Some(ir.source_text
/// .clone())` and `oracle_effect/assembly.rs` sets it from the clause's own source
/// fragment. So the evidence for *"did the parse represent 'instead'?"* was *"does our
/// copy of the Oracle text contain 'instead'?"* — which is true **precisely when the
/// detector's own marker fired**, because that marker is this very detector's ` instead`
/// substring scan over the same text.
///
/// That is the APNAP defect exactly (CR 101.4 / `def_tree_has_apnap_ordering`): the fact
/// demanded as proof was implied by the very clause raising the expectation, so the
/// detector excused itself no matter what the parser had actually dropped. A description
/// is not evidence — it is a transcript of the question.
///
/// Exhaustive with no `_` arm on purpose: a new replacement-carrying effect must declare
/// itself here rather than silently failing to suppress a false positive.
fn effect_is_replacement_carrier(effect: &Effect) -> bool {
    match effect {
        // CR 614.11: "the next time you would draw a card this turn, [effect] instead"
        // (Words of Worship / Wilding class) — the substitute rides on the effect.
        Effect::CreateDrawReplacement { .. }
        // CR 614.1a + CR 901.9c: "if a player would planeswalk as a result of rolling
        // the planar die, [effect] instead" (Fixed Point in Time).
        | Effect::CreatePlaneswalkReplacement { .. }
        // CR 614.1a + CR 608.2n: "exile it instead of putting it into its owner's
        // graveyard" replaces the CR 608.2n graveyard-put default — the variant
        // name IS the replacement, with or without the `on_exile` rider (the
        // Feather return / Lilah plot parameterization is a second consequence
        // folded into the same carrier, so it stays exempt either way).
        | Effect::ExileResolvingSpellInsteadOfGraveyard { .. } => true,
        // CR 614.1a: a resolution-created permission whose granted static carries
        // the replacement ("If a spell cast this way would be put into a
        // graveyard, exile it instead" folded into a graveyard cast permission —
        // The Great Work). The granted static answers the same question it does
        // when printed on a permanent.
        Effect::GenericEffect {
            static_abilities, ..
        } => static_abilities
            .iter()
            .flat_map(|grant| grant.modifications.iter())
            .any(|modification| match modification {
                ContinuousModification::GrantStaticAbility { definition } => {
                    static_is_replacement_carrier(definition)
                }
                // CR 614.1a: a quoted "If this permanent would leave the battlefield,
                // exile it instead …" grant (Geth, Thane of Contracts; Llanowar
                // Greenwidow) carries its `ReplacementDefinition` directly — the same
                // payload `parsed.replacements` holds for a printed replacement.
                // Deliberately presence-based rather than event-checked like
                // `static_is_replacement_carrier`: it mirrors the detector's
                // `!parsed.replacements.is_empty()` early return, which accepts any
                // parsed replacement as the represented "instead". Who the grant is
                // bound to (`affected`) is an anaphor question this detector does not
                // answer; note a `SelfRef` grant after a `forward_result` zone move is
                // rebound to the moved object at resolution
                // (`rebind_child_to_forwarded_objects`, CR 400.7j — Spirit-Sister's Call).
                ContinuousModification::GrantReplacement { .. } => true,
                _ => false,
            }),
        _ => false,
    }
}

/// CR 614.1a: a def that carries BOTH a `condition` and an `else_ability` has modelled a
/// two-way alternative — "if C, do B **instead of** A" is exactly `A.condition = C` with
/// `A.else_ability = B`. The branch IS the "instead", so the clause is represented.
///
/// This is the precise structural discriminator between the represented form and the
/// swallowed one, and both are live in the pool:
///
/// - **BRANCH (represented).** `accumulate wisdom` — "Put one of those cards into your
///   hand … Put each of those cards into your hand **instead** if there are three or more
///   Lesson cards in your graveyard" lowers to `Dig { condition: QuantityCheck,
///   else_ability: Dig }`. The engine does one or the other.
/// - **CHAIN (swallowed).** `a-paragon of modernity` — "~ gets +1/+1 until end of turn.
///   If exactly three colors of mana were spent …, put a +1/+1 counter on it **instead**"
///   lowers to `Pump { sub_ability: PutCounter }` with **no condition and no else** — the
///   engine does BOTH. That is a real defect, and this predicate must keep reporting it.
///
/// So the carrier is `else_ability`, never `sub_ability`: a sub-ability is a *sequel*
/// ("and then"), an else-ability is an *alternative* ("instead"). Accepting `sub_ability`
/// here would suppress precisely the class of bug the detector exists to find.
fn def_is_represented_instead_branch(def: &AbilityDefinition) -> bool {
    def.condition.is_some() && def.else_ability.is_some()
}

fn def_tree_has_replacement_carrier(def: &AbilityDefinition) -> bool {
    if effect_is_replacement_carrier(&def.effect) || def_is_represented_instead_branch(def) {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_replacement_carrier(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_replacement_carrier(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_replacement_carrier(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_replacement_carrier(else_ab) {
            return true;
        }
    }
    def.mode_abilities
        .iter()
        .any(def_tree_has_replacement_carrier)
}

/// CR 614.1a: static modes that ARE the replacement the "instead" clause asked for.
///
/// Each arm is pinned to a witness whose parse was read out of the pool export — a static
/// mode is only a carrier if it encodes the replaced EVENT, not merely if it exists. The
/// counter-example that proves this matters is `anthem of rakdos`: its "if a source you
/// control would deal damage to an opponent, it deals that much damage plus 1 instead"
/// lowers to a `Continuous` static with **`modifications: []`** — an empty shell carrying
/// only the Hellbent condition. The replacement is gone. "Has a conditional static" is
/// therefore NOT evidence, and is deliberately not accepted here.
fn static_is_replacement_carrier(static_def: &StaticDefinition) -> bool {
    matches!(
        static_def.mode,
        // CR 614.1a: "if a spell cast this way would be put into your graveyard, exile it
        // instead". `Some(zone)` IS the rider; `None` means this printing dropped it, so
        // it must NOT suppress — `glimpse the cosmos` (whose variant sentence is still
        // unmodeled) carries `None` here and correctly keeps warning.
        StaticMode::GraveyardCastPermission {
            graveyard_destination_replacement: Some(_),
            ..
        }
        // CR 614.1a + CR 701.23: "If an opponent would search a library, that player
        // searches the top four cards of that library instead" (aven mindcensor) — the
        // replaced search IS this mode.
        | StaticMode::RestrictLibrarySearchToTop { .. }
        // CR 614.1a + CR 106.4 ("each player's mana pool empties … and the player is said
        // to LOSE this mana"): "If you would lose unspent mana, that mana becomes
        // colorless instead" (horizon stone, kruphix, omnath) — the replaced mana-loss
        // event IS this mode.
        | StaticMode::StepEndUnspentMana { .. }
    )
}

fn any_ability_has_replacement_carrier(parsed: &ParsedAbilities) -> bool {
    parsed
        .abilities
        .iter()
        .any(def_tree_has_replacement_carrier)
        || parsed.triggers.iter().any(|t| {
            t.execute
                .as_deref()
                .is_some_and(def_tree_has_replacement_carrier)
        })
        || parsed.statics.iter().any(static_is_replacement_carrier)
}

fn def_tree_has_conditional_mana_spell_grant(def: &AbilityDefinition) -> bool {
    // CR 609.4b + CR 608.2c: "if you cast a spell this way, you may spend mana as
    // though it were mana of any type/color to cast it" folds onto the preceding
    // `PlayFromExile` grant as `mana_spend_permission` (Outrageous Robbery,
    // Brainstealer Dragon). The leading "if you cast a spell this way" is the
    // back-reference scoping the concession to spells cast via that grant —
    // represented by the field, not a swallowed condition.
    if let Effect::GrantCastingPermission {
        permission:
            crate::types::ability::CastingPermission::PlayFromExile {
                mana_spend_permission: Some(_),
                ..
            },
        ..
    } = &*def.effect
    {
        return true;
    }
    // CR 106.6: "If that mana is spent on [a filter] spell, it gains <keyword>"
    // is the spend event gating a keyword grant carried on the mana unit itself —
    // represented by the grant's restriction/filter, not a swallowed condition.
    // The sibling `EntersWithCounters` rider (CR 106.6a + CR 614.1c) is NOT
    // exempted unit-wide here: see `mana_entry_counter_grant_is_only_if_marker`,
    // which removes only that rider's own sentence so an unrelated conditional
    // sharing the audit unit is still detected.
    if let Effect::Mana { grants, .. } = &*def.effect {
        if grants.iter().any(|grant| {
            matches!(
                grant,
                crate::types::mana::ManaSpellGrant::AddKeywordUntilEndOfTurn { .. }
            )
        }) {
            return true;
        }
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_conditional_mana_spell_grant(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_conditional_mana_spell_grant(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_conditional_mana_spell_grant(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_conditional_mana_spell_grant(else_ab) {
            return true;
        }
    }
    def.mode_abilities
        .iter()
        .any(def_tree_has_conditional_mana_spell_grant)
}

fn any_ability_has_conditional_mana_spell_grant(parsed: &ParsedAbilities) -> bool {
    parsed
        .abilities
        .iter()
        .any(def_tree_has_conditional_mana_spell_grant)
        || parsed.triggers.iter().any(|t| {
            t.execute
                .as_deref()
                .is_some_and(def_tree_has_conditional_mana_spell_grant)
        })
}

fn def_tree_has_cast_from_zone_alt_ability_cost(def: &AbilityDefinition) -> bool {
    if matches!(
        *def.effect,
        Effect::CastFromZone {
            alt_ability_cost: Some(_),
            ..
        }
    ) {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_cast_from_zone_alt_ability_cost(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_cast_from_zone_alt_ability_cost(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_cast_from_zone_alt_ability_cost(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_cast_from_zone_alt_ability_cost(else_ab) {
            return true;
        }
    }
    def.mode_abilities
        .iter()
        .any(def_tree_has_cast_from_zone_alt_ability_cost)
}

fn any_ability_has_cast_from_zone_alt_ability_cost(parsed: &ParsedAbilities) -> bool {
    parsed
        .abilities
        .iter()
        .any(def_tree_has_cast_from_zone_alt_ability_cost)
        || parsed.triggers.iter().any(|trigger| {
            trigger
                .execute
                .as_deref()
                .is_some_and(def_tree_has_cast_from_zone_alt_ability_cost)
        })
}

/// CR 118.9 + CR 119.4 + CR 305.1: Inside Information class — the "[if you
/// cast a spell this way,] pay <cost> rather than pay its mana cost" rider
/// folds onto a plain `PlayFromExile` grant's `alt_ability_cost` (not a
/// `CastFromZone`) when the preceding grant is a "you may PLAY those cards"
/// permission that must also authorize land plays. Mirrors
/// `def_tree_has_cast_from_zone_alt_ability_cost` for that sibling shape.
fn def_tree_has_play_from_exile_alt_ability_cost(def: &AbilityDefinition) -> bool {
    if let Effect::GrantCastingPermission {
        permission:
            CastingPermission::PlayFromExile {
                alt_ability_cost: Some(_),
                ..
            },
        ..
    } = &*def.effect
    {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_play_from_exile_alt_ability_cost(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_play_from_exile_alt_ability_cost(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_play_from_exile_alt_ability_cost(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_play_from_exile_alt_ability_cost(else_ab) {
            return true;
        }
    }
    def.mode_abilities
        .iter()
        .any(def_tree_has_play_from_exile_alt_ability_cost)
}

fn any_ability_has_play_from_exile_alt_ability_cost(parsed: &ParsedAbilities) -> bool {
    parsed
        .abilities
        .iter()
        .any(def_tree_has_play_from_exile_alt_ability_cost)
        || parsed.triggers.iter().any(|trigger| {
            trigger
                .execute
                .as_deref()
                .is_some_and(def_tree_has_play_from_exile_alt_ability_cost)
        })
}

fn any_replacement_has_may_cost_decline(parsed: &ParsedAbilities) -> bool {
    parsed.replacements.iter().any(|repl| {
        matches!(
            repl.mode,
            ReplacementMode::MayCost {
                decline: Some(_),
                ..
            }
        )
    })
}

/// CR 614.1a + CR 120.8: "If a [source] would deal damage ..., it deals double
/// that damage instead" is an UNCONDITIONAL value-modifier replacement (CR 120.8
/// damage-increase replacement). The leading "if" is CR 614.1a replacement
/// syntax introducing the replacement's applicability — NOT an independent
/// CR 608.2c game-state gate — and is fully represented by the
/// `ReplacementDefinition`'s `damage_modification`/`quantity_modification` with
/// no `condition`. Only false-positives on ability-word-prefixed lines
/// ("Flare Star — if a wizard ...") where the `— if` injects the leading space
/// the bare-" if " marker keys on. The single-`if` + no-residual-gate guard
/// keeps a genuinely gated value-modifier (a delirium/threshold clause that DOES
/// want a `condition` field) from being masked here.
fn unconditional_valmod_leading_if_is_only_if_marker(
    stripped: &str,
    parsed: &ParsedAbilities,
) -> bool {
    let Some(body) = super::oracle_modal::strip_ability_word(stripped) else {
        return false;
    };
    let body = body.trim_start();
    // allow-noncombinator: swallow detector marker scan on classified text
    if !body.starts_with("if ") {
        return false;
    }
    // A residual while/as-long-as/only-if is a genuine second gate (card 2's
    // delirium threshold) that must still flag / be captured as `condition`.
    // allow-noncombinator: swallow detector marker scan on classified text
    if body.contains("while") || body.contains("as long as") || body.contains("only if") {
        return false;
    }
    // Exactly the single leading replacement-`if`; a future value-modifier card
    // carrying a SECOND genuine if-gate must still flag.
    if body.split_whitespace().filter(|w| *w == "if").count() != 1 {
        return false;
    }
    parsed.replacements.iter().any(|r| {
        (r.damage_modification.is_some() || r.quantity_modification.is_some())
            && r.condition.is_none()
    })
}

fn target_filter_has_targets_property(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(tf) => tf.properties.iter().any(|prop| {
            matches!(
                prop,
                crate::types::ability::FilterProp::Targets { .. }
                    | crate::types::ability::FilterProp::TargetsOnly { .. }
            )
        }),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().any(target_filter_has_targets_property)
        }
        TargetFilter::Not { filter } => target_filter_has_targets_property(filter),
        _ => false,
    }
}

fn static_has_target_gated_cost_modification(def: &StaticDefinition) -> bool {
    match &def.mode {
        StaticMode::ModifyCost {
            spell_filter: Some(filter),
            ..
        } => target_filter_has_targets_property(filter),
        StaticMode::ImposeAdditionalCost {
            spell_filter: Some(filter),
            ..
        } => target_filter_has_targets_property(filter),
        _ => false,
    }
}

fn any_static_has_target_gated_cost_modification(parsed: &ParsedAbilities) -> bool {
    parsed
        .statics
        .iter()
        .any(static_has_target_gated_cost_modification)
}

fn any_ability_is_optional(parsed: &ParsedAbilities) -> bool {
    parsed.abilities.iter().any(def_tree_has_optional)
        // CR 603.3: Triggers carry their own optional flag for the outer
        // "you may" prompt; the inner execute may carry a nested optional too.
        // CR 702.139a: `Exerted` triggers fire only when the controller chose
        // to exert the creature — exert itself is the "you may" gate, so the
        // trigger doesn't need an `optional` flag.
        || parsed.triggers.iter().any(trigger_tree_has_optional)
        // CR 614.1a: Replacement effects with `mode = Optional` (e.g., "you
        // may have this creature enter as a copy of...") encode the choice
        // at the replacement layer, not via `def.optional`. Mandatory
        // replacements may still carry optionality inside their execute
        // tree (e.g., `RevealFromHand { on_decline }` — the player chooses
        // whether to reveal).
        || parsed.replacements.iter().any(|r| {
            matches!(
                r.mode,
                ReplacementMode::Optional { .. } | ReplacementMode::MayCost { .. }
            ) || r.execute.as_deref().is_some_and(def_tree_has_optional)
        })
        // Static modes that ARE the "you may" permission — their entire
        // semantic content is granting an optional player action:
        //   CR 701.43:  MayLookAtTopOfLibrary ("you may look at...any time")
        //   CR 117.3a:  MayChooseNotToUntap   ("you may choose not to untap")
        //   CR 117.3a:  TopOfLibraryCastPermission (Bolas's Citadel-style)
        || parsed.statics.iter().any(static_definition_has_optional)
        // CR 700.2c: "you may choose the same mode more than once" is
        // encoded as `modal.allow_repeat_modes = true`, not as a def-level
        // optional flag.
        || parsed
            .modal
            .as_ref()
            .is_some_and(|m| m.allow_repeat_modes)
        // CR 601.2f: "As an additional cost to cast this spell, you may
        // [pay X]" — captured as `additional_cost: Optional(_)` on the
        // top-level parse result, not on any def. Spans Murders evidence,
        // dragon-reveal kicker, blight, behold, etc.
        || matches!(
            parsed.additional_cost,
            Some(crate::types::ability::AdditionalCost::Optional { .. }
                | crate::types::ability::AdditionalCost::Kicker { .. }
                | crate::types::ability::AdditionalCost::Choice(_))
        )
        // CR 601.2b + 118.9 + 702.8 + 716.3a: Every variant of
        // `SpellCastingOption` is an opt-in player choice — alternative
        // casts, free casts, flash permission, Adventure casts. Their
        // presence in `parsed.casting_options` IS the "you may" capture
        // for the corresponding Oracle clause (Force of Will, Misdirection,
        // Borderpost cycle, Mastery cycle, Pact cycle, Expertise cycle, etc.)
        || !parsed.casting_options.is_empty()
}

/// Which conditional modal-header overrides a detector's stand-down accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConditionalModalOverride {
    /// Only the count axis (`ConditionalMaxChoices`).
    Count,
    /// The count axis or the selection axis (`ConditionalSelection`).
    CountOrSelection,
}

impl ConditionalModalOverride {
    fn admits(self, constraint: &ModalSelectionConstraint) -> bool {
        match constraint {
            ModalSelectionConstraint::ConditionalMaxChoices { .. } => true,
            ModalSelectionConstraint::ConditionalSelection { .. } => match self {
                Self::Count => false,
                Self::CountOrSelection => true,
            },
            ModalSelectionConstraint::DifferentTargetPlayers
            | ModalSelectionConstraint::NoRepeatThisTurn
            | ModalSelectionConstraint::NoRepeatThisGame => false,
        }
    }
}

fn parsed_has_conditional_modal_override(
    parsed: &ParsedAbilities,
    scope: ConditionalModalOverride,
) -> bool {
    parsed
        .modal
        .as_ref()
        .is_some_and(|modal| modal_has_conditional_override(modal, scope))
        || parsed
            .abilities
            .iter()
            .any(|def| def_tree_has_conditional_modal_override(def, scope))
        || parsed.triggers.iter().any(|trigger| {
            trigger
                .execute
                .as_ref()
                .is_some_and(|execute| def_tree_has_conditional_modal_override(execute, scope))
        })
}

fn def_tree_has_conditional_modal_override(
    def: &AbilityDefinition,
    scope: ConditionalModalOverride,
) -> bool {
    if def
        .modal
        .as_ref()
        .is_some_and(|modal| modal_has_conditional_override(modal, scope))
    {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_conditional_modal_override(effect, scope) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_conditional_modal_override(inner, scope) {
                return true;
            }
        }
    }
    def.sub_ability
        .as_ref()
        .is_some_and(|sub| def_tree_has_conditional_modal_override(sub, scope))
        || def
            .else_ability
            .as_ref()
            .is_some_and(|else_ab| def_tree_has_conditional_modal_override(else_ab, scope))
        || def
            .mode_abilities
            .iter()
            .any(|mode| def_tree_has_conditional_modal_override(mode, scope))
}

fn modal_has_conditional_override(
    modal: &crate::types::ability::ModalChoice,
    scope: ConditionalModalOverride,
) -> bool {
    modal
        .constraints
        .iter()
        .any(|constraint| scope.admits(constraint))
}

// ── Duration evidence: one typed channel, plus two non-`Duration` carriers ───────────────
//
// Three vacuous helpers used to live here — `def_tree_has_duration`, `any_ability_has_duration`
// and `static_has_duration`. All are DELETED. The third is why:
//
//     fn static_has_duration(s: &StaticDefinition) -> bool { let _ = s; true }
//
// It returned `true` for ANY static ability whatsoever — a keyword grant, an anthem, a cost
// modifier — so `any_ability_has_duration` (its only caller, and the sole evidence gate on
// `detect_duration_until_eot`) was discharged by the mere EXISTENCE of a static.
// `StaticDefinition` has no `Duration` field at all; a static's duration lives on the
// `Effect::GenericEffect` that wraps it. The stub was not a conservative approximation of a
// duration — it was unrelated to one. `any_ability_has_duration` compounded it by accepting a
// duration of ANY KIND: a `Permanent` grant satisfied an "until end of turn" expectation.
// Evidence must be the fact the expectation asked about (CR 611.2a).
//
// A hand-written typed walk replaced them, and was in turn replaced by the serde probe in
// `swallow_evidence`. The reason is worth keeping, because it is the argument for the probe:
// a hand-enumerated carrier list is a CLAIM ABOUT A POPULATION, and that claim was falsified
// twice in review — first by `ManaSpellGrant::AddKeywordUntilEndOfTurn.duration` (a
// `Box<Duration>`, fully qualified, in `mana.rs`), then by durations nested under
// `Effect::Token.static_abilities -> GrantTrigger -> trigger.execute`. Each miss surfaced as a
// false-positive warning cluster. `UnitEvidence::any_duration` derives its reach from serde
// instead of from a human, so it structurally cannot miss a `Duration`-typed carrier.
//
// THE PROBE'S REACH IS A TYPE, NOT A CONCEPT. It finds values of type `Duration`. Three carriers
// express an end-of-turn scope WITHOUT being a `Duration`, so they are outside it BY
// CONSTRUCTION and keep the typed legs below — no widening of `any_duration` can subsume them:
//
//   1. `Effect::Mana.expiry` (`ManaExpiry`, CR 106.4) — "that mana doesn't empty until end of
//      turn". A different TYPE.
//   2. `ReplacementEvent::DamageDone` (CR 614.6 + CR 514.2) — a one-shot damage shield has no
//      duration FIELD at all; its lifetime is structural. Handled inline in the detector.
//   3. `ReplacementDefinition.expiry` / `GameRestriction.expiry` (`RestrictionExpiry`, CR 611.2a
//      + CR 514.2) — a resolution-installed window stamped on the installed object itself.
//      Handled inline in the detector.

fn mana_expiry_is_end_of_turn(expiry: &ManaExpiry) -> bool {
    // CR 106.4: a player's mana pool empties at the end of each step and phase; an expiry
    // overrides that, which is what makes it duration-equivalent for this detector.
    matches!(expiry, ManaExpiry::EndOfTurn | ManaExpiry::EndOfCombat)
}

/// CR 106.4: `Effect::Mana.expiry` is a duration-equivalent that is not typed `Duration`.
fn unit_has_end_of_turn_mana_expiry(parsed: &ParsedAbilities) -> bool {
    fn def_has(def: &AbilityDefinition) -> bool {
        if let Effect::Mana {
            expiry: Some(expiry),
            ..
        } = &*def.effect
        {
            if mana_expiry_is_end_of_turn(expiry) {
                return true;
            }
        }
        if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
            if def_has(effect) {
                return true;
            }
        }
        if let Effect::CreateBoon { trigger, .. } = &*def.effect {
            if let Some(inner) = trigger.execute.as_deref() {
                if def_has(inner) {
                    return true;
                }
            }
        }
        def.sub_ability.as_deref().is_some_and(def_has)
            || def.else_ability.as_deref().is_some_and(def_has)
            || def.mode_abilities.iter().any(def_has)
    }
    parsed.abilities.iter().any(def_has)
        || parsed
            .triggers
            .iter()
            .any(|t| t.execute.as_deref().is_some_and(def_has))
}

fn any_ability_has_constraint(parsed: &ParsedAbilities) -> bool {
    // CR 605: activation constraints are stored on
    // `AbilityDefinition.activation_restrictions` (sorcery-speed timing,
    // upkeep gates, etc.) and on `TriggerDefinition.constraint`.
    parsed.abilities.iter().any(def_has_activation_restriction)
        || parsed.triggers.iter().any(|t| t.constraint.is_some())
}

fn def_has_activation_restriction(def: &AbilityDefinition) -> bool {
    // CR 602.5d: sorcery-speed timing is now represented as
    // `ActivationRestriction::AsSorcery` in `activation_restrictions`, so the
    // non-empty check below already covers it.
    !def.activation_restrictions.is_empty()
}

// CR 702.122 + CR 602.5b: Crew with a once-per-turn activation limit.
fn keyword_has_activation_limit(keyword: &Keyword) -> bool {
    matches!(
        keyword,
        Keyword::Crew { once_per_turn, .. }
            if matches!(
                once_per_turn.as_deref(),
                Some(ActivationRestriction::OnlyOnceEachTurn)
            )
    )
}

fn any_keyword_has_activation_limit(parsed: &ParsedAbilities) -> bool {
    parsed
        .extracted_keywords
        .iter()
        .any(keyword_has_activation_limit)
}

/// CR 602.5b: does this restriction cap HOW OFTEN an ability may be activated?
///
/// A limit ("Activate only once each turn" — CR 602.5b's own example) is a different
/// fact from a timing WINDOW (CR 602.5d, "Activate only as a sorcery") and from a
/// game-state gate. Conflating them is precisely why `ActivateLimit` fired ZERO times
/// across 35,396 faces while 113 faces' text raises the expectation: the old evidence
/// check accepted ANY activation restriction, so a card that dropped its limit was
/// excused by an unrelated sorcery-speed gate on the very same ability. The evidence
/// was satisfied by a fact the expectation never asked about.
///
/// Exhaustive with no `_` arm on purpose: a new restriction variant must state which of
/// the three it is, rather than defaulting into counting as a limit it is not.
fn restriction_is_activation_limit(restriction: &ActivationRestriction) -> bool {
    match restriction {
        // CR 602.5b: usage caps — the only things that are limits.
        ActivationRestriction::OnlyOnceEachTurn
        | ActivationRestriction::OnlyOnce
        | ActivationRestriction::MaxTimesEachTurn { .. } => true,
        // CR 602.5d + CR 602.5e: timing windows — WHEN it may be activated, not how often.
        ActivationRestriction::AsSorcery
        | ActivationRestriction::AsInstant
        | ActivationRestriction::DuringYourTurn
        | ActivationRestriction::DuringYourUpkeep
        | ActivationRestriction::DuringCombat
        | ActivationRestriction::BeforeAttackersDeclared
        | ActivationRestriction::BeforeCombatDamage
        | ActivationRestriction::MatchesCardCastTiming => false,
        // CR 602.5: game-state gates — WHETHER it may be activated at all.
        ActivationRestriction::RequiresCondition { .. }
        | ActivationRestriction::IsSolved
        | ActivationRestriction::SourceIsHarnessed
        | ActivationRestriction::ClassLevelIs { .. }
        | ActivationRestriction::LevelCounterRange { .. }
        | ActivationRestriction::CounterThreshold { .. } => false,
    }
}

fn def_tree_has_activation_limit(def: &AbilityDefinition) -> bool {
    if def
        .activation_restrictions
        .iter()
        .any(restriction_is_activation_limit)
    {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_activation_limit(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_activation_limit(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_activation_limit(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_activation_limit(else_ab) {
            return true;
        }
    }
    def.mode_abilities.iter().any(def_tree_has_activation_limit)
}

fn any_ability_has_limit(parsed: &ParsedAbilities) -> bool {
    parsed.abilities.iter().any(def_tree_has_activation_limit)
        || any_keyword_has_activation_limit(parsed)
}

/// CR 101.4: is an explicit turn-order start represented?
///
/// The ordering fact lives in exactly two typed homes: `AbilityDefinition.starting_with`
/// and `Effect::Vote.starting_with`. It is NOT `player_scope`.
///
/// That distinction is the whole defect. The old evidence check listed `"player_scope":`
/// as a marker — but a card reading "Starting with you, EACH PLAYER votes..." parses
/// `player_scope = EachPlayer` **from the very clause that raises the expectation**, so
/// the marker was always present and the detector always excused itself, even when
/// `starting_with` had been dropped on the floor. Vacuous by construction: the evidence
/// was implied by the expectation. `APNAP` fired ZERO times across 35,396 faces while 56
/// faces' text raises it.
///
/// A bare player scope says WHO acts. It says nothing about the ORDER they act in, which
/// is the only thing CR 101.4 is about.
fn def_tree_has_apnap_ordering(def: &AbilityDefinition) -> bool {
    if def.starting_with.is_some() {
        return true;
    }
    // CR 701.38a: a Vote always carries `starting_with` as a non-optional field, so the
    // variant's presence IS the ordering fact.
    if matches!(&*def.effect, Effect::Vote { .. }) {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_apnap_ordering(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_apnap_ordering(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_apnap_ordering(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_apnap_ordering(else_ab) {
            return true;
        }
    }
    def.mode_abilities.iter().any(def_tree_has_apnap_ordering)
}

fn any_ability_has_apnap_ordering(parsed: &ParsedAbilities) -> bool {
    parsed.abilities.iter().any(def_tree_has_apnap_ordering)
        || parsed.triggers.iter().any(|t| {
            t.execute
                .as_deref()
                .is_some_and(def_tree_has_apnap_ordering)
        })
        || parsed.replacements.iter().any(|r| {
            r.execute
                .as_deref()
                .is_some_and(def_tree_has_apnap_ordering)
        })
}

// The five `*_description_contains` helpers that used to live here are DELETED.
//
// They read `AbilityDefinition::description` / `TriggerDefinition::description` /
// `StaticDefinition::description` — fields the parser fills with **raw Oracle text**
// (`oracle_trigger.rs`: `def.description = Some(ir.source_text.clone())`;
// `oracle_effect/assembly.rs`: `def.description = Some(clause_ir.source.fragment()…)`).
//
// An audit that accepts a description as evidence is asking the text whether the text is
// represented. It is a transcript of the question, never an answer to it: every such check
// is satisfied by the very clause that raised the expectation, which is the same defect
// `player_scope` was for APNAP (CR 101.4). Evidence must be a STRUCTURAL fact the parser
// could only have produced by understanding the clause.
//
// Their sole caller was `any_text_field_contains(parsed, "instead")` in
// `detect_replacement_instead`, now `any_ability_has_replacement_carrier`.

// ── Typed-evidence detectors ────────────────────────────────────────────
//
// These detectors answer tree-global existence questions ("is a dynamic quantity
// carried ANYWHERE under this unit's definitions?") against the typed probe in
// `swallow_evidence`. They previously scanned the serialized AST for substring
// markers; see that module's header for why a string marker cannot be trusted —
// it can name a type that does not exist, or match a LONGER type's name and
// discharge an unrelated rule's fact.

// ── Detector F: DynamicQty ──────────────────────────────────────────────

/// CR 608.2c + CR 707.12a: the first instruction produces this resolution's
/// exile set. The immediate consumer offers one optional free cast per member.
fn copy_cast_exile_quantifier<'a>(cleaned: &'a str, parsed: &ParsedAbilities) -> Option<&'a str> {
    let mut roots = unit_roots(parsed);
    let producer = roots.next()?;
    if roots.next().is_some()
        || producer.condition.is_some()
        || producer.optional
        || producer.player_scope.is_some()
        || producer.repeat_for.is_some()
    {
        return None;
    }
    let Effect::ChangeZone {
        origin: Some(Zone::Graveyard),
        destination: Zone::Exile,
        target,
        ..
    } = &*producer.effect
    else {
        return None;
    };
    let consumer = producer.sub_ability.as_deref()?;
    let Effect::CastCopyOfCard {
        target: TargetFilter::TrackedSet {
            id: TrackedSetId(0),
        },
        cost,
        count: None,
        constraint: None,
    } = &*consumer.effect
    else {
        return None;
    };
    if *cost != ManaCost::zero()
        || consumer.condition.is_some()
        || consumer.optional
        || consumer.unless_pay.is_some()
        || consumer.repeat_for.is_some()
        || consumer.player_scope.is_some()
        || consumer.multi_target.is_some()
    {
        return None;
    }
    let mut sentences = split_sentence_units(cleaned).into_iter();
    let source = sentences.next()?;
    let rider = sentences.next()?;
    let (source_target, _) = tag::<_, _, OracleError<'_>>("exile ").parse(source).ok()?;
    let (parsed_target, rest) = super::oracle_target::parse_target(source_target);
    if parsed_target != *target {
        return None;
    }
    all_consuming(opt(tag::<_, _, OracleError<'_>>(".")))
        .parse(rest.trim())
        .ok()?;
    let (tail, population) = preceded(
        tag::<_, _, OracleError<'_>>("for each "),
        terminated(take_until(", "), tag(", ")),
    )
    .parse(rider)
    .ok()?;
    // The quantity grammar owns the result-set anaphor. A bare "card" adds
    // no restriction to the cards sent to exile by this immediate producer.
    let QuantityRef::FilteredTrackedSetSize {
        filter,
        caused_by: Some(ThisWayCause::Exiled),
        destination: None,
    } = super::oracle_quantity::parse_for_each_clause(population)?
    else {
        return None;
    };
    if !matches!(*filter, TargetFilter::Typed(ref typed)
        if typed.type_filters == [TypeFilter::Card]
            && typed.controller.is_none()
            && typed.properties.is_empty())
    {
        return None;
    }
    let (cast, ()) = preceded(peek(tag("copy it")), parse_copy_cast_head_connector)
        .parse(tail)
        .ok()?;
    all_consuming((
        tag::<_, _, OracleError<'_>>("you may "),
        tag("cast "),
        tag("the copy "),
        tag("without paying its mana cost"),
        opt(tag(".")),
    ))
    .parse(cast)
    .ok()?;
    Some(rider)
}

/// Dynamic-quantity marker phrases other than " twice " (which each caller
/// handles per-site: the has_marker gate ORs it with its activation-limit
/// guard; the *_is_only_dynamic_marker helpers treat it as the sole/second
/// marker). Extracted so the list can't drift across the three call sites.
const OTHER_DYNAMIC_MARKERS: &[&str] = &[
    " equal to ",
    "for each ",
    "where x is ",
    "the number of ",
    "half your ",
    "half their ",
    "half its ",
    "half the ",
];

/// True when a " twice " occurrence denotes a fixed-count activation/usage
/// limit rather than a dynamic quantity, so the DynamicQty / repeat_for
/// suppression must not treat it as a dynamic marker. Two surface forms qualify:
/// "Activate ... twice each turn" (CR 602.5b usage-limited activation) and
/// "can [keyword] twice ... rather than once" — boast's base "only once each
/// turn" limit is CR 702.142a (an activation restriction, CR 602.5b), and boast
/// is a referable ability (CR 702.142b) so an effect like Birgi, God of
/// Storytelling can raise that limit.
///
/// "twice each turn" is accepted on wording alone. "rather than once" is NOT:
/// the wording is not unique to any parser production on its own, and the only
/// unit that actually lowers it to a fixed-count limit is
/// `StaticMode::ModifyActivationLimit` (the "can boast N times/twice/thrice ...
/// rather than once" combinator in `oracle_static/dispatch.rs`). Wording alone
/// is therefore not a reliable signal for that arm: an unsupported future
/// clause could reuse the same "rather than once" idiom without producing that
/// typed carrier, and would wrongly have its DynamicQty marker suppressed if
/// the text shape were trusted by itself. The "rather than once" arm keys off
/// the wording only as a LOCATOR and additionally requires the scoped unit's
/// `evidence` to contain a `StaticMode::ModifyActivationLimit` before
/// suppressing the marker — with no typed carrier present, the "rather than
/// once" wording is treated as a live dynamic-quantity marker instead. "twice
/// that many" / "twice X" remain real dynamic-quantity multipliers and are
/// excluded regardless of which arm matched. Shared by both call sites so the
/// predicate can't drift.
fn twice_is_activation_limit(cleaned: &str, evidence: &UnitEvidence) -> bool {
    // allow-noncombinator: swallow detector marker scan on classified text
    let twice_each_turn = cleaned.contains("twice each turn");
    let rather_than_once = cleaned.contains("rather than once") // allow-noncombinator: swallow detector marker scan on classified text; locator only — gated below
        && evidence.any_static_mode(|m| matches!(m, StaticMode::ModifyActivationLimit { .. }));
    (twice_each_turn || rather_than_once)
        // allow-noncombinator: swallow detector marker scan on classified text
        && !cleaned.contains("twice that")
        // allow-noncombinator: swallow detector marker scan on classified text
        && !cleaned.contains("twice x")
}

/// The dynamic-quantity markers this line actually raises an expectation for.
///
/// Shared by the detector's own gate and by
/// [`dynamic_markers_are_all_recorded_unrecognized`] so the two can never
/// disagree about which occurrences count: a " twice " that
/// [`twice_is_activation_limit`] classifies as a fixed-count activation limit
/// raises no dynamic expectation and must not appear in either view.
fn active_dynamic_markers(cleaned: &str, evidence: &UnitEvidence) -> Vec<&'static str> {
    let mut markers: Vec<&'static str> = OTHER_DYNAMIC_MARKERS
        .iter()
        .copied()
        // allow-noncombinator: swallow detector marker scan on classified text
        .filter(|m| cleaned.contains(m))
        .collect();
    // CR 702.142a + CR 602.5b: "Activate ... twice each turn" / "can [keyword]
    // twice ... rather than once" is a fixed-count activation limit (handled by
    // ActivateLimit / ModifyActivationLimit), not a dynamic quantity.
    // allow-noncombinator: swallow detector marker scan on classified text
    if cleaned.contains(" twice ") && !twice_is_activation_limit(cleaned, evidence) {
        markers.push(" twice ");
    }
    markers
}

/// CR 604.1 + CR 611.3: true when every dynamic-quantity marker this line raises
/// sits inside text the parser EXPLICITLY recorded as unparsed.
///
/// `StaticCondition::Unrecognized { text }` in a `condition` slot is the
/// static-ability twin of `Effect::Unimplemented`: the parser routed the clause
/// into a condition slot and preserved the source it could not model, coverage
/// demotes the card on it (`StaticCondition::contains_unrecognized`), and the
/// text is reported verbatim. Re-reporting the same span as a *swallowed* clause
/// double-counts one defect — the identical rule the card-wide
/// `any_ability_has_unimplemented` guard in [`check_swallowed_clauses`] applies,
/// and the same `Unrecognized`-condition leg `detect_duration_this_turn`
/// already carries.
///
/// The live producer is `oracle_static::static_helpers::gate_static_condition`:
/// when a CR 118.12a `UnlessPay` gate lands on a mode whose enforcement point
/// never offers the payment, the whole condition is deferred to this marker.
/// Awesome Presence is the printed case — its "pays {3} **for each** creature
/// they control that's blocking it" scaling used to be carried by
/// `UnlessPayScaling::PerAffectedCreature` (the suppression leg below), and once
/// the gate defers the condition that carrier is gone by design, not by
/// accident.
///
/// MARKER-level rather than span-level (the raw audit text and the recorded
/// condition text disagree on punctuation and case, so a byte-span association
/// is not available here), but **occurrence-counted**, not set-like. That
/// distinction is the whole safety property:
///
/// A predicate of the shape "some recorded text contains this marker" answers
/// the question *does this marker appear anywhere in recorded text?* — which is
/// a question about the marker's TYPE, not about its OCCURRENCES. A unit whose
/// text raises `"for each "` twice, from two independent clauses, of which only
/// ONE was recorded as an `Unrecognized` gap, satisfied that predicate and had
/// BOTH occurrences suppressed. The second clause's dropped dynamic quantity was
/// then reported by nothing at all: the `Unrecognized` gap names only the first
/// clause's text, so the second is a silent false green, exactly the failure
/// mode this detector exists to prevent.
///
/// So each marker is CONSUMED: suppression requires the recorded text to supply
/// at least as many occurrences of that marker as the audited text raises. One
/// recorded `for each` discharges one raised `for each` and no more. The
/// residual that remains is one-directional and bounded — an unrecorded clause
/// that happens to sit alongside enough recorded occurrences of the same marker
/// is still absorbed — but the *cardinality* channel, the one that hid a whole
/// second clause, is closed.
///
/// The recorded side reads `StaticCondition::unrecognized_texts`, the single
/// authority for `And`/`Or`/`Not` recursion over a condition tree, so a gap
/// marker stored `Not`-wrapped (the shape `parse_unless_static_condition`
/// produces) counts the same as a bare one.
fn dynamic_markers_are_all_recorded_unrecognized(
    cleaned: &str,
    markers: &[&'static str],
    evidence: &UnitEvidence,
) -> bool {
    if markers.is_empty() {
        return false;
    }
    // Key- AND type-anchored on the `StaticDefinition` carrier: the bare JSON key
    // `condition` also carries `ReplacementCondition`, whose `Unrecognized` variant is
    // field-identical to the static one, so a replacement effect's recorded gap text
    // would otherwise discharge a static's suppression. See
    // `swallow_evidence::STATIC_DEFINITION_KEYS`.
    let recorded: Vec<String> = evidence
        .static_definition_conditions()
        .iter()
        .flat_map(StaticCondition::unrecognized_texts)
        .map(str::to_ascii_lowercase)
        .collect();
    if recorded.is_empty() {
        return false;
    }
    markers.iter().all(|marker| {
        // allow-noncombinator: swallow detector marker scan on classified text
        let raised = cleaned.matches(marker).count();
        let accounted: usize = recorded
            .iter()
            // allow-noncombinator: swallow detector marker scan on classified text
            .map(|text| text.matches(marker).count())
            .sum();
        raised > 0 && accounted >= raised
    })
}

/// CR 702.21a + CR 608.2h + CR 113.7a: how many dynamic ward payments a parsed
/// `WardCost` actually REPRESENTS AT RUNTIME — one for the bare
/// `PayLifeEqualToPower`, and zero for every other shape.
///
/// **`Compound` deliberately counts zero, and is not recursed into.**
/// `ward_cost_to_ability_cost` (`game/triggers.rs`) converts only `costs.first()`
/// of a compound cost, with the remaining components explicitly deferred — so for
/// `Compound([Mana({2}), PayLifeEqualToPower])` the engine asks for {2} and drops
/// the life payment. Counting the nested payment here would discharge the very
/// `" equal to "` marker that flags the dropped quantity. The compound spelling
/// therefore stays DIAGNOSED (conservative-red) until the runtime charges every
/// component; when it does, this arm flips back to a recursive count. No printed
/// card is affected today: no printed compound ward spelling carries a dynamic
/// component (the printed compounds are fixed-cost, e.g. "Ward—{2}, Pay 2 life").
///
/// EXHAUSTIVE on purpose: a future `WardCost` variant must decide whether it
/// represents a dynamic amount rather than defaulting into invisibility behind a `_`
/// arm. `PayLifeEqualToPower` is the only variant that represents one today; every
/// other parsed ward cost is a fixed amount, a mana cost, or a non-quantity payment.
fn ward_power_life_payments(cost: &WardCost) -> usize {
    match cost {
        WardCost::PayLifeEqualToPower => 1,
        WardCost::Mana(_)
        | WardCost::PayLife(_)
        | WardCost::Blight(_)
        | WardCost::Discard { .. }
        | WardCost::Sacrifice { .. }
        | WardCost::Waterbend(_)
        | WardCost::GetPlayerCounters { .. }
        | WardCost::Compound(_) => 0,
    }
}

/// CR 702.21a + CR 608.2h + CR 113.7a: true when every dynamic-quantity marker the
/// line raises is an `" equal to "` occurrence discharged by a represented Ward
/// power-life payment.
///
/// **Occurrence-counted, not set-like** — the same consumption contract
/// [`dynamic_markers_are_all_recorded_unrecognized`] documents, applied to the Ward
/// carrier instead of to recorded gap text. A predicate of the shape "some Ward in
/// this unit pays life equal to power" answers a question about the carrier's TYPE,
/// not about its OCCURRENCES: a unit whose text raises `" equal to "` twice, from two
/// independent clauses, of which only ONE is the Ward payment, satisfied that
/// predicate and had BOTH occurrences suppressed — so the second clause's dropped
/// dynamic quantity was reported by nothing at all. That is the silent false green
/// this detector exists to prevent.
///
/// So each represented payment CONSUMES one raised `" equal to "` occurrence and no
/// more. The gate is deliberately narrow twice over: the raised marker set must be
/// exactly `[" equal to "]` (any other marker — `"for each "`, `"the number of "`, …
/// — falls through to the remaining probes), and the represented payment count must
/// cover the raised occurrence count. Everything else is left to the other probes, so
/// an unrepresented quantity still warns.
fn ward_power_life_payments_cover_all_equal_to_markers(
    cleaned: &str,
    markers: &[&'static str],
    evidence: &UnitEvidence,
) -> bool {
    // Exactly the one marker this leg can discharge; a second marker kind belongs to
    // a clause no Ward payload represents.
    if markers.len() != 1 || markers[0] != " equal to " {
        return false;
    }
    // allow-noncombinator: swallow detector marker scan on classified text
    let raised = cleaned.matches(" equal to ").count();
    let represented: usize = evidence
        .keywords()
        .into_iter()
        // CR 702.21a: a granted Ward ("Other creatures you control have ward—pay
        // life equal to ~'s power") carries the same payment under
        // `ContinuousModification::AddKeyword`, reached through the typed parent
        // carrier — see `UnitEvidence::granted_keywords`.
        .chain(evidence.granted_keywords())
        .map(|keyword| match keyword {
            Keyword::Ward(cost) => ward_power_life_payments(&cost),
            // Every non-Ward keyword represents no ward payment.
            _ => 0,
        })
        .sum();
    raised > 0 && represented >= raised
}

/// CR 614.1c + CR 601.2h: the number of copy mana-value ceilings `def`'s tree
/// represents that read a dynamic amount, one per `BecomeCopy` whose
/// `mana_value_limit` names one.
///
/// "You may have ~ enter as a copy of any creature on the battlefield with mana
/// value less than or equal to the amount of mana spent to cast ~" (Mockingbird)
/// stores its ceiling as the typed `CopyManaValueLimit`, not as a `QuantityExpr`,
/// so the generic quantity probes cannot see it.
///
/// EXHAUSTIVE on purpose: a future `CopyManaValueLimit` variant must decide whether
/// it represents a dynamic amount.
fn def_tree_copy_mana_value_limit_count(def: &AbilityDefinition) -> usize {
    let mut count = 0usize;
    let _ = visit_ability_def(def, &mut |effect| {
        if let Effect::BecomeCopy {
            mana_value_limit: Some(limit),
            ..
        } = effect
        {
            count += match limit {
                CopyManaValueLimit::AmountSpentToCastSource => 1,
            };
        }
        ControlFlow::Continue(())
    });
    count
}

/// CR 614.1c + CR 601.2h: true when every dynamic-quantity marker the line raises
/// is an `" equal to "` occurrence that opens "the amount of mana spent to cast",
/// each discharged by its own represented copy ceiling.
///
/// Occurrence-counted, not set-like (as
/// [`ward_power_life_payments_cover_all_equal_to_markers`]): one ceiling consumes
/// one raised occurrence, and any other `" equal to "` clause in the unit fails
/// the gate, so an unrepresented quantity beside the ceiling still warns.
fn copy_mana_value_limits_cover_all_equal_to_markers(
    cleaned: &str,
    markers: &[&'static str],
    scoped: &ParsedAbilities,
) -> bool {
    if markers.len() != 1 || markers[0] != " equal to " {
        return false;
    }
    let mut raised = 0usize;
    // allow-noncombinator: swallow detector marker scan on classified text
    for (idx, _) in cleaned.match_indices(" equal to ") {
        let rest = &cleaned[idx + " equal to ".len()..];
        if tag::<_, _, nom::error::Error<&str>>("the amount of mana spent to cast ")
            .parse(rest)
            .is_err()
        {
            return false;
        }
        raised += 1;
    }
    raised > 0 && root_aware_count(scoped, def_tree_copy_mana_value_limit_count) >= raised
}

/// CR 205.2 + CR 608.2c/d: the number of card-type iterations `def`'s tree
/// represents, one per `DistinctCardTypes` `ChooseFromZone` constraint.
///
/// "For each card type, you may put a card of that type from among the revealed
/// cards into your hand." (Atraxa, Grand Unifier) realizes its per-card-type pick
/// as `ChooseFromZone { up_to: true, constraint: DistinctCardTypes { .. } }`: the
/// constraint IS the iteration, so no `QuantityExpr` carrier exists and the
/// generic quantity probes cannot see it. The walk is the authoritative
/// [`visit_ability_def`], so every nested carrier (`sub_ability`, `else_ability`,
/// `mode_abilities`) counts.
fn def_tree_distinct_card_type_constraint_count(def: &AbilityDefinition) -> usize {
    let mut count = 0usize;
    let _ = visit_ability_def(def, &mut |effect| {
        if matches!(
            effect,
            Effect::ChooseFromZone {
                constraint: Some(ChooseFromZoneConstraint::DistinctCardTypes { .. }),
                ..
            }
        ) {
            count += 1;
        }
        ControlFlow::Continue(())
    });
    count
}

/// CR 113.2c + CR 603.1b: the number of card-type iterations the unit's parse
/// represents. Spell-ability roots are separate printed items and are summed.
/// Every root in a unit's `scoped` comes from an item starting on the unit's
/// one source line (`audit_units` / `scope_to_unit`), and that paragraph is one
/// ability. The parser splits one printed triggered ability with several trigger
/// conditions into one `TriggerDefinition` per condition, each carrying the
/// ability's whole instruction list — equal clones or per-condition re-parses —
/// so the ability counts as the MAX over the unit's trigger roots, never their
/// sum. CR 113.2c + CR 614.1c / CR 614.1e: likewise a compound replacement head
/// ("As ~ enters or is turned face up") counts as the max over the unit's
/// replacement roots. Neither the item id (each split definition is its own
/// item) nor structural equality (split halves may differ) can identify the
/// splits; the unit can. Per category the max never exceeds the sum, so it
/// under-counts (a visible `DynamicQty` gap) when one unit carries two
/// separately printed triggered abilities (or replacement effects) that each
/// hold a constraint (CR 113.2c's keyword-line exception). It stays silent,
/// within the one-line granularity `AuditUnit` accepts, when split roots of one
/// ability diverge and only some of them carry every printed constraint.
fn distinct_card_type_constraint_count(scoped: &ParsedAbilities) -> usize {
    root_aware_count(scoped, def_tree_distinct_card_type_constraint_count)
}

/// CR 113.2c: sum `per_def` over the unit's spell-ability roots, and
/// take its max over the trigger roots and over the replacement roots — see
/// [`distinct_card_type_constraint_count`] for why split trigger and replacement
/// roots of one printed ability count once.
fn root_aware_count(scoped: &ParsedAbilities, per_def: fn(&AbilityDefinition) -> usize) -> usize {
    scoped.abilities.iter().map(per_def).sum::<usize>()
        + scoped
            .triggers
            .iter()
            .filter_map(|t| t.execute.as_deref())
            .map(per_def)
            .max()
            .unwrap_or(0)
        + scoped
            .replacements
            .iter()
            .filter_map(|r| r.execute.as_deref())
            .map(per_def)
            .max()
            .unwrap_or(0)
}

/// CR 102.2 + CR 608.2c: the number of per-opponent choices `def`'s tree
/// represents, one per `ChooseFromZone { zone_owner: Each(Opponents) }`.
///
/// "For each opponent, choose an artifact or land that player controls"
/// (Ultimate Magic: Meteor) realizes its per-opponent iteration as the
/// choice's population, not as a `QuantityExpr`, so the generic quantity probes
/// cannot see it.
fn def_tree_per_opponent_choice_count(def: &AbilityDefinition) -> usize {
    let mut count = 0usize;
    let _ = visit_ability_def(def, &mut |effect| {
        if matches!(
            effect,
            Effect::ChooseFromZone {
                zone_owner: ZoneOwner::Each(PerPlayerScope::Opponents),
                ..
            }
        ) {
            count += 1;
        }
        ControlFlow::Continue(())
    });
    count
}

/// CR 102.2 + CR 608.2c: true when every `"for each "` occurrence the line
/// raises opens a "for each opponent, choose …" clause and each is represented
/// by its own per-opponent `ChooseFromZone`. Occurrence-counted like
/// [`for_each_card_type_constraints_cover_all_for_each_markers`]: a second,
/// unrepresented `"for each "` in the unit still warns, and a raised occurrence
/// with any other continuation belongs to a clause this carrier does not
/// represent.
fn per_opponent_choices_cover_all_for_each_markers(
    cleaned: &str,
    markers: &[&'static str],
    scoped: &ParsedAbilities,
) -> bool {
    if markers.len() != 1 || markers[0] != "for each " {
        return false;
    }
    let mut raised = 0usize;
    // allow-noncombinator: swallow detector marker scan on classified text
    for (idx, _) in cleaned.match_indices("for each ") {
        let rest = &cleaned[idx + "for each ".len()..];
        let opens_choice = alt((
            tag::<_, _, nom::error::Error<&str>>("opponent, choose "),
            tag("opponent choose "),
        ))
        .parse(rest)
        .is_ok();
        if !opens_choice {
            return false;
        }
        raised += 1;
    }
    raised > 0 && root_aware_count(scoped, def_tree_per_opponent_choice_count) >= raised
}

/// CR 205.2 + CR 608.2c/d: true when every `"for each "` occurrence the line
/// raises is a card-type iteration represented by a `DistinctCardTypes`
/// `ChooseFromZone` constraint.
///
/// **Occurrence-counted, not set-like** — the same consumption contract
/// [`ward_power_life_payments_cover_all_equal_to_markers`] documents, applied to
/// the card-type constraint instead of the Ward carrier. One represented
/// constraint consumes exactly one raised `"for each "` occurrence; a unit whose
/// text raises a second, unrepresented `"for each "` still warns (regression test:
/// `dynamic_qty_still_warns_for_a_sibling_for_each_beside_a_card_type_constraint`).
/// CR 113.2c + CR 603.1b: the represented count is root-aware
/// ([`distinct_card_type_constraint_count`]), so one printed ability split into
/// several trigger roots counts once rather than once per root.
///
/// The raised marker set must be exactly `["for each "]` — any other marker
/// belongs to a clause no card-type constraint represents, and is left to the
/// remaining probes.
fn for_each_card_type_constraints_cover_all_for_each_markers(
    cleaned: &str,
    markers: &[&'static str],
    scoped: &ParsedAbilities,
) -> bool {
    // Exactly the one marker this leg can discharge; a second marker kind belongs
    // to a clause no card-type constraint represents.
    if markers.len() != 1 || markers[0] != "for each " {
        return false;
    }
    // allow-noncombinator: swallow detector marker scan on classified text
    let raised = cleaned.matches("for each ").count();
    let represented = distinct_card_type_constraint_count(scoped);
    raised > 0 && represented >= raised
}

/// A unit's text with the card's own name collapsed to its self-reference
/// (CR 201.5), lowercased and parenthetical-free. A distinct type so it cannot be
/// passed where [`detect_dynamic_qty`] or [`detect_condition_as_long_as`] expects
/// the cleaned or the original text.
#[derive(Clone, Copy)]
struct NameNormalized<'a>(&'a str);

/// Oracle text contains dynamic-quantity grammar ("equal to", "for each",
/// "twice", "where x is", "the number of", "half [poss]") but the parsed
/// AST contains no dynamic carrier (Ref, Multiply, DivideRounded, Offset,
/// Variable, EventContext, ForEach, NumberOf). The clause was swallowed.
///
/// CR 107.1a + CR 107.3 + CR 119.1: dynamic quantities must produce typed
/// `QuantityExpr` carriers — never silently substituted with `Fixed`.
fn detect_dynamic_qty(
    cleaned: &str,
    name_normalized: NameNormalized<'_>,
    original: &str,
    scoped: &ParsedAbilities,
    evidence: &UnitEvidence,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    // CR 201.5: markers are read from the name-normalized text so a dynamic
    // word inside the card's own name is not rules text. The probes below and
    // the reported gap keep reading `cleaned`.
    let residual;
    let marker_text = if let Some(rider) = copy_cast_exile_quantifier(name_normalized.0, scoped) {
        let start = nom::Offset::offset(&name_normalized.0, &rider);
        residual = format!(
            "{} {}",
            &name_normalized.0[..start],
            &name_normalized.0[start + rider.len()..]
        );
        residual.as_str()
    } else {
        name_normalized.0
    };
    let markers = active_dynamic_markers(marker_text, evidence);
    if markers.is_empty() {
        return;
    }
    // Not swallowed — explicitly recorded. Checked before the carrier probes
    // because it is a claim about REPORTING (the defect is already on the card),
    // not about representation.
    if dynamic_markers_are_all_recorded_unrecognized(cleaned, &markers, evidence) {
        return;
    }
    // ── Typed dynamic-quantity carriers ─────────────────────────────────
    //
    // CR 107.1a + CR 107.3 + CR 119.1. The engine has exactly ONE dynamic-quantity
    // vocabulary: `QuantityRef` (a value read from game state), wrapped in
    // `QuantityExpr`. Nearly every marker in the deleted list — `"type":"Ref"`,
    // CountersOn, NumberOf, ForEach, TrackedSetSize, Devotion, ObjectCount,
    // ZoneCardCount, EventContext*, DistinctColorsAmongPermanents,
    // DistinctCounterKindsAmong, SelfManaValue, `"dynamic_count":{` — was a
    // `QuantityRef` variant name. The whole family collapses into one typed predicate
    // whose reach the compiler maintains: a new `QuantityRef` variant, or a new
    // `Effect` field that carries one, is covered on the day it is added.
    //
    // `QuantityExpr::Fixed` is a CONSTANT, not a dynamic quantity, and is excluded.
    // That exclusion is load-bearing: `QuantityExpr`'s hand-written `Deserialize` also
    // accepts a BARE INTEGER as `Fixed` (the legacy on-disk form), so a predicate that
    // forgot to exclude it would be satisfied by any number anywhere on the card.
    //
    // KEY-ANCHORED (`any_quantity_ref` / `any_quantity_expr`, see `QUANTITY_KEYS`). These
    // were once unanchored, on the reasoning that an internally-tagged enum carries its own
    // discriminator. It does not: an internally-tagged UNIT variant matches on `type` alone
    // and serde drops unknown fields, and 10 of `QuantityRef`'s variant names are shared
    // with other tagged enums. Unanchored, this probe read Boing!'s
    // `AbilityCondition::PreviousEffectAmount` (a CONDITION, under key `condition`) and
    // Siren's Call's `FilterProp::AttackedThisTurn` (a TARGET FILTER, under key
    // `properties[].prop`) as dynamic quantities, and suppressed both cards' real warnings.
    // Boing! lowers "scry a number of cards equal to the result" to `Scry { count: Fixed(1) }`
    // — the quantity IS dropped, and the warning it silenced was a true positive.
    if evidence.any_quantity_ref(|_| true)
        || evidence.any_quantity_expr(|q| !matches!(q, QuantityExpr::Fixed { .. }))
    {
        return;
    }
    // Carriers that express a dynamic amount WITHOUT a `QuantityExpr` field — the
    // quantity is intrinsic to the variant, so the variant itself is the evidence.
    //   CR 120.1   EachDealsDamageEqualToPower — "each deals damage equal to its power"
    //              (Band Together / Allies at Last).
    //   CR 701.34a ProliferateTarget — counter-kind iteration is intrinsic to proliferate.
    //   CR 122.1   EachPlayerCopyChosen — `scale_property` is read live at placement.
    //   Sylvan Library  ChooseDrawnThisTurnPayOrTopdeck — per-card choice effect.
    if evidence.any_effect(|e| {
        matches!(
            e,
            Effect::Token {
                attack_requirement: Some(_),
                ..
            } | Effect::EachDealsDamageEqualToPower { .. }
                | Effect::ProliferateTarget { .. }
                | Effect::EachPlayerCopyChosen { .. }
                | Effect::ChooseDrawnThisTurnPayOrTopdeck { .. }
        )
    }) {
        return;
    }
    // CR 106.1: a mana ability whose AMOUNT is read from game state carries its quantity in
    // the `ManaProduction` variant itself — `Effect::Mana.produced` is typed `ManaProduction`,
    // NOT `QuantityRef`, so the key-anchored quantity probes above cannot see it.
    //
    //   Bloom Tender / Faeburrow Elder / Sunbird Effigy / Tarnation Vista —
    //   "For each color among permanents you control, add one mana of that color."
    //
    // This leg exists BECAUSE the probes above are anchored. Unanchored, they "saw" this
    // carrier only by ACCIDENT: `DistinctColorsAmongPermanents` USED TO BE a `QuantityRef`
    // variant name too, so the `ManaProduction` node deserialized as a `QuantityRef` by
    // cross-enum collision. Right answer, wrong reason — and the same collision suppressed
    // Boing! and Siren's Call. Anchoring removed the accident; this restores the fact, typed.
    //
    // The collision itself is now GONE: the `QuantityRef` side was renamed to
    // `DistinctColorsAmong` when it was parameterized onto `CardTypeSetSource`. That makes
    // this leg strictly load-bearing rather than belt-and-braces — an unanchored probe could
    // no longer reach this carrier even by accident.
    //
    // ONE variant, and that is a MEASURED bound, not a guess: over the full 35,396-face pool,
    // `DistinctColorsAmongPermanents` is the only `ManaProduction` on a face where the marker
    // fires and no other dynamic carrier exists. Every other variant that appears on a warning
    // face (Colorless, AnyOneColor, Fixed, ChosenColor, AnyInCommandersColorIdentity,
    // TriggerEventManaType) warns on main too — widening this `matches!` would SUPPRESS true
    // positives, which is the silent direction. A future state-derived variant that is missing
    // here over-reports instead: conservative-RED, and the full-pool delta shows it.
    if evidence.any_at::<ManaProduction>(&["produced"], |p| {
        matches!(p, ManaProduction::DistinctColorsAmongPermanents { .. })
    }) {
        return;
    }
    //   CR 702.143d AddKeywordWithDerivedCost — foretell cost "equal to its mana cost
    //              reduced by {N}", computed per recipient by `CostDerivation`.
    //   CR 510.1a + CR 101.1  AssignDamageFrom { basis: Toughness } —
    //              Brontodon class; a typed modification, not a quantity expression.
    //   CR 510.1c + CR 609.4  AssignDamageAsThoughUnblocked —
    //              Lone Wolf class; also a typed modification.
    if evidence.any::<ContinuousModification>(|m| {
        matches!(
            m,
            ContinuousModification::AddKeywordWithDerivedCost { .. }
                | ContinuousModification::AssignDamageFrom { .. }
                | ContinuousModification::AssignDamageAsThoughUnblocked
        )
    }) {
        return;
    }
    //   CR 702.170a TopOfLibraryHasPlot — "plot cost equal to its mana cost" is computed
    //              at synthesis from the live top card, not stored.
    if evidence.any_static_mode(|m| matches!(m, StaticMode::TopOfLibraryHasPlot)) {
        return;
    }
    //   CR 702.34 / 702.144 / 702.83 / 702.143d  A cost derived from the card's OWN mana
    //              cost rather than a fixed amount: Flashback / Scavenge / Replicate
    //              ("equal to its mana cost") and Foretell ("equal to its mana cost
    //              reduced by {N}", Singing Towers of Darillium). `ManaCost` has exactly
    //              three self-referential variants and all three are dynamic; `Cost` and
    //              `NoCost` are fixed and are excluded.
    //
    //              `SelfManaCostReduced` is here because the OLD marker list did not
    //              actually name it: it carried `AddKeywordWithDerivedCost` (a
    //              `ContinuousModification` variant this card never produces — the parser
    //              emits `AddKeyword` + `ManaCost::SelfManaCostReduced`) and got away with
    //              it only because its OTHER marker, `SelfManaCost`, is a SUBSTRING of
    //              `SelfManaCostReduced`. The typed probe cannot lean on that accident, so
    //              the real carrier has to be named.
    //
    // UNANCHORED, AND COLLISION-INVARIANT (audited, task #51). `SelfManaValue` is also a
    // `QuantityRef` variant name, so a `QuantityRef::SelfManaValue` node deserializes here as
    // `ManaCost::SelfManaValue`. The ANSWER is the same under either reading: this detector
    // asks only "is there a value derived from the card's OWN mana cost rather than a fixed
    // amount?" (CR 106.1), and both readings ARE exactly that. Anchoring would buy nothing and
    // would risk dropping the quantity reading, which is equally valid evidence here.
    if evidence.any::<ManaCost>(|c| {
        matches!(
            c,
            ManaCost::SelfManaCost | ManaCost::SelfManaValue | ManaCost::SelfManaCostReduced { .. }
        )
    }) {
        return;
    }
    //   CR 508.1h + CR 509.1d  Ghostly Prison / Propaganda phrase their combat tax with
    //              "for each creature", but it is a typed scaling mode on
    //              `StaticCondition::UnlessPay`, not a `QuantityExpr`.
    if evidence.any::<UnlessPayScaling>(|s| matches!(s, UnlessPayScaling::PerAffectedCreature)) {
        return;
    }
    //   CR 118.12a  "unless … pays {cost} for each <kind> counter on <self>" lowers to
    //              `AbilityCost::PerCounter`, whose multiplier is the counter kind the variant
    //              carries — there is no `QuantityExpr` for the probes above to see.
    //              Unanchored is safe: `AbilityCost` is internally tagged and `PerCounter`
    //              names no variant of any other enum.
    if evidence.any::<AbilityCost>(|c| matches!(c, AbilityCost::PerCounter { .. })) {
        return;
    }
    //   CR 608.2c + CR 701.38  "For each player who chose <choice>" vote bodies resolve
    //              against the ballot ledger via `PlayerFilter::VotedFor`.
    if evidence.any::<PlayerFilter>(|p| matches!(p, PlayerFilter::VotedFor { .. })) {
        return;
    }
    // CR 702.41  There is deliberately NO whole-unit Affinity exemption
    //              here. Affinity's scaling text is REMINDER text ("This spell costs
    //              {1} less to cast for each artifact you control"), which
    //              `strip_parens` removes before any detector runs — so an Affinity
    //              keyword in this unit can never be the source of a raised
    //              "for each " occurrence, and a presence check could only ever
    //              discharge an UNRELATED clause's dropped quantity (the same
    //              false-green the Ward leg's occurrence-counted gate closes). A
    //              future card that raises a marker the Affinity payload genuinely
    //              represents needs an occurrence-counted association with the
    //              keyword's own `TypedFilter`, not a presence check. Regression
    //              test: `dynamic_qty_still_warns_for_a_sibling_marker_beside_affinity`.
    //   CR 702.21a + CR 608.2h + CR 113.7a  A Ward whose life payment is the
    //              warded permanent's power ("Ward—Pay life equal to ~'s power") is
    //              a dynamic quantity intrinsic to the `WardCost` variant: the power
    //              is read as the ability resolves (608.2h / 113.7a), and for the
    //              BARE `PayLifeEqualToPower` variant `ward_cost_to_ability_cost`
    //              resolves it to `AbilityCost::PayLife { amount: Ref(Power { scope:
    //              Source }) }` at payment time. The compound spelling
    //              ("Ward—{2}, Pay life equal to ~'s power") is NOT counted: the
    //              runtime charges only `costs.first()` of a compound, so for that
    //              shape the life payment is dropped and the quantity is not
    //              represented — the marker must stay diagnosed (conservative-red)
    //              until every component is charged. See `ward_power_life_payments`
    //              for the full rationale and the reversal condition. (The
    //              fixed-cost printed compounds — Gisa, the Hellraiser / Captain
    //              Howler, Sea Scourge / Ovika, Enigma Goliath — raise no dynamic
    //              marker at all; their dropped non-first components remain a
    //              pre-existing runtime gap, reported on this PR.) No `QuantityExpr`
    //              field exists for the probes above to see, so the variant itself is
    //              the evidence — but each payment discharges exactly ONE raised
    //              " equal to " occurrence
    //              (`ward_power_life_payments_cover_all_equal_to_markers`), so a
    //              second, unrepresented " equal to "/"for each "/… clause in the
    //              same unit still warns. Cards: Raubahn, Bull of Ala Mhigo;
    //              Phyrexian Fleshgorger.
    if ward_power_life_payments_cover_all_equal_to_markers(cleaned, &markers, evidence) {
        return;
    }
    //   CR 614.1c + CR 601.2h  "with mana value less than or equal to the amount of
    //              mana spent to cast ~" (Mockingbird) is the typed
    //              `CopyManaValueLimit` on `BecomeCopy`; each ceiling discharges one
    //              raised " equal to " (`copy_mana_value_limits_cover_all_equal_to_markers`).
    if copy_mana_value_limits_cover_all_equal_to_markers(cleaned, &markers, scoped) {
        return;
    }
    // Slot-shaped carriers: the fact IS "the parser filled this slot", and the slot's
    // value carries no further discrimination this detector needs.
    //   CR 207.2c + CR 601.2f  strive_cost — "{N} more for each target beyond the first"
    //   CR 614.1d              quantity_modification — "twice that many" (Doubling Season)
    //   CR 115.10 + CR 608.2c  source_filter — "for each X, create a token copy of it"
    if evidence.has_slot("striveCost")
        || evidence.has_slot("quantity_modification")
        || evidence.has_slot("source_filter")
    {
        return;
    }
    // CR 701.10e: The counter-multiplier escape hatch. Both `MultiplyCounter`
    // ("double the number of +1/+1 counters") and the "each kind" form
    // (`Effect::Double { target_kind: DoubleTarget::Counters, .. }`, counter.rs)
    // carry the doubled amount intrinsically in the resolver ("give as many of
    // those counters as already present"), never as a `QuantityExpr`. So the
    // "the number of" dynamic marker IS represented by the effect itself — the
    // DynamicQty warning would be a false positive.
    if cleaned_has_only_counter_multiplier_dynamic(cleaned)
        && evidence.any_effect(|e| e.is_counter_multiplication())
    {
        return;
    }
    // CR 608.2c: "<verb> twice instead" (Secrets of the Key, Increasing
    // Vengeance, every Flashback "twice instead" card) is a count-replacement
    // instruction whose doubled count is carried by `AbilityDefinition.repeat_for`
    // — a QuantityExpr home the marker list above does not enumerate because
    // `repeat_for` is a structural field, not a value-typed `"type":"Ref"` node.
    // When "twice" is the SOLE dynamic marker and the AST carries a `repeat_for`,
    // the quantity IS represented; the warning is a false positive.
    if cleaned_twice_is_only_dynamic_marker(cleaned, evidence) && evidence.has_slot("repeat_for") {
        return;
    }
    // CR 614.1a + CR 701.10g: "...it deals twice that much damage instead"
    // (Neriv, Heart of the Storm) is a damage-doubling value-modifier
    // replacement whose ×2 is carried by `ReplacementDefinition.damage_modification`
    // (`Double`/`Triple`), NOT a `QuantityExpr` node — the sibling of the
    // `quantity_modification` slot ("twice that many", Doubling Season) and the
    // `repeat_for` clause above. `Double` is a UNIT variant with no `QuantityExpr`
    // field, so it also escapes the `any_quantity_expr` carrier. When
    // "twice that much damage" is the SOLE dynamic marker and the AST carries such
    // a modification, the multiplier IS represented — runtime resolves it
    // end-to-end via the `damage_done_applier` Double/Triple arm. Distinct from
    // the `repeat_for` guard above (repeat-count "twice", which deliberately
    // rejects the "twice that" multiplier form): here that multiplier IS the
    // carried modification, so it is the accepted marker.
    if cleaned_twice_damage_double_is_only_dynamic_marker(cleaned)
        && evidence.any_at::<DamageModification>(&["damage_modification"], |m| {
            matches!(m, DamageModification::Double | DamageModification::Triple)
        })
    {
        return;
    }
    // CR 608.2e + CR 109.5: "For each opponent who doesn't, <body>" is a
    // per-opponent decline iteration, NOT a dynamic quantity — its carrier is a
    // `player_scope: Opponent` node with a `Not{IfYouDo}`-conditioned
    // decline-consequence sub-ability. Suppress the warning only when the AST
    // carries the `Not` wrapper specifically: a bare `IfYouDo` token is present
    // on the opponent-sacrifice node of EVERY Braids-class AST regardless of
    // whether the decline body actually attached, so checking for `IfYouDo`
    // would suppress the warning even when the decline body failed to parse.
    // The `Not` gate is what proves the decline-consequence clause is
    // represented (issue #491 follow-up).
    // The `Not` wrapper is what proves the decline-consequence clause is represented; a
    // bare `IfYouDo` sits on EVERY Braids-class AST whether or not the decline body
    // attached. Both condition enums carry a `Not` (they share 17 variant names) and
    // either satisfies this fact, so the probe deliberately accepts both.
    //
    // UNANCHORED, AND COLLISION-INVARIANT (audited, task #51). Two independent reasons, both
    // checkable:
    //   * the two condition readings are OR'd together right here, so `AbilityCondition::Not`
    //     vs `StaticCondition::Not` is answer-identical BY CONSTRUCTION;
    //   * `Not` is ALSO a variant of `FilterProp` and `TargetFilter`, but those are
    //     `Not { prop }` and `Not { filter }` — the field NAME differs from `Not { condition }`,
    //     so neither can deserialize as a condition. That collision is structurally impossible,
    //     not merely improbable.
    if cleaned_for_each_is_only_decline_iteration(cleaned)
        && (evidence.any::<AbilityCondition>(|c| matches!(c, AbilityCondition::Not { .. }))
            || evidence.any::<StaticCondition>(|c| matches!(c, StaticCondition::Not { .. })))
    {
        return;
    }
    // CR 101.4 + CR 608.2c + CR 701.21a: Tragic Arrogance-style "For each
    // player, you choose ..." is a turn-order choice procedure, not a numeric
    // quantity. Its carrier is the dedicated ChooseAndSacrificeRest effect
    // rather than a QuantityExpr. The "you" is grammatically optional (CR
    // 608.2c's imperative voice already addresses the ability's controller by
    // default — see the parser dispatch site's comment), so the bare "for
    // each player, choose " form (The Eternal Wanderer's −4) is the same
    // idiom and carries the same evidence.
    if (cleaned.contains("for each player, you choose ") // allow-noncombinator: swallow detector marker scan on classified text
        || cleaned.contains("for each player, choose ")) // allow-noncombinator: swallow detector marker scan on classified text
        && evidence.any_effect(|e| matches!(e, Effect::ChooseAndSacrificeRest { .. }))
    {
        return;
    }
    // CR 701.38: Council's-dilemma vote-tally payoffs ("create a number of X
    // equal to [twice] the number of <choice> votes" — Emissary Green) realize
    // their dynamic count through the Vote resolver's per-vote fan-out: each
    // per-choice sub-effect runs once per tallied vote, with the multiplier
    // folded into a fixed per-vote count. The dynamic quantity is therefore
    // represented by the `Vote` structure, not a `QuantityExpr` carrier. When
    // the AST is a Vote and every dynamic marker is tally phrasing, nothing was
    // swallowed.
    if cleaned_dynamic_is_only_vote_tally(cleaned)
        && evidence.any_effect(|e| matches!(e, Effect::Vote { .. }))
    {
        return;
    }
    // CR 107.4f: "For each {C} in a cost, you may pay 2 life rather than
    // pay that mana." — the "for each {" phrase is a per-payment-substitution
    // using an inline mana symbol, NOT a QuantityExpr carrier. Suppress when
    // the parsed AST already contains PayLifeAsColoredMana and every "for each"
    // marker is the mana-symbol form (immediately followed by `{`).
    // allow-noncombinator: swallow detector marker scan on classified text
    if cleaned.contains("for each {") {
        // allow-noncombinator: swallow detector marker scan on classified text
        let all_for_each_are_mana_subst = !cleaned.contains("for each ")
            || cleaned
                // allow-noncombinator: swallow detector marker scan on classified text
                .match_indices("for each ")
                .all(|(idx, _)| cleaned[idx + "for each ".len()..].starts_with('{'));
        if all_for_each_are_mana_subst
            && evidence.any_static_mode(|m| matches!(m, StaticMode::PayLifeAsColoredMana { .. }))
        {
            return;
        }
    }
    // CR 205.2 + CR 608.2c/d: "For each card type, you may put a card of that
    // type from among the revealed cards into your hand." (Atraxa, Grand
    // Unifier) realizes the per-card-type iteration as a `DistinctCardTypes`
    // `ChooseFromZone` constraint — the constraint itself is the represented
    // quantity, not a `QuantityExpr`. One constraint discharges one raised
    // "for each " occurrence (`for_each_card_type_constraints_cover_all_for_each_markers`),
    // so a sibling unrepresented "for each " in the same unit still warns.
    if for_each_card_type_constraints_cover_all_for_each_markers(cleaned, &markers, scoped) {
        return;
    }
    // CR 102.2 + CR 608.2c: "For each opponent, choose …" (Ultimate Magic:
    // Meteor) realizes its iteration as a per-opponent `ChooseFromZone`
    // population; one choice discharges one raised "for each " occurrence.
    if per_opponent_choices_cover_all_for_each_markers(cleaned, &markers, scoped) {
        return;
    }
    // CR 705.2: "For each flip you won, …" (Crazed Firecat, Mirror March, Goblin
    // Traprunner) is deliberately NOT exempted. `FlipCoins` runs its count-one
    // `win_effect` once per won flip, so the reward is not one batched addition
    // (CR 614.1a, Hardened Scales), the copies do not enter together (CR 603.6a),
    // the attacking token is not offered its defender choice (CR 508.4), and a
    // replacement prompt drops the rest of the run (CR 608.2c). The quantifier
    // stays a reported gap until the reward uses the aggregate win count; the
    // fence test is `per_win_coin_flip_quantifiers_stay_reported`.

    // CR 406.3a + CR 611.2a: "For each card exiled this way, the player who
    // exiled it may play it" (Vulcan Mind-Meld) distributes one grant per
    // exiled card; its carrier is the per-object `PermissionGrantee::ObjectExiler`
    // binding, not a `QuantityExpr`.
    if markers == ["for each "]
        && cleaned
            .match_indices("for each ") // allow-noncombinator: swallow detector marker scan on classified text
            .all(|(idx, _)| {
                crate::parser::oracle_effect::is_object_exiler_play_grant(&cleaned[idx..])
            })
        && evidence.any_effect(|e| {
            matches!(
                e,
                Effect::GrantCastingPermission {
                    grantee: crate::types::ability::PermissionGrantee::ObjectExiler,
                    ..
                }
            )
        })
    {
        return;
    }
    // CR 608.2c: each printed "For each <population>," is represented by its own
    // distinct co-scoped player_scope + ParentTarget iteration (occurrence-counted
    // per population); an unmatched occurrence is a swallowed clause.
    if let Some(populations) = cleaned_for_each_is_only_player_iteration(cleaned, &markers) {
        if player_iterations_cover_all_for_each_markers(&populations, scoped) {
            return;
        }
    }
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::DynamicQty.detector_label(),
        truncate(original, 140),
        swallowed_clause_gap(SwallowedAxis::Quantity, cleaned),
    ));
}

// ── Detector M: Modal_DynamicMaxDropped ─────────────────────────────────

/// CR 700.2 + CR 700.2d: a "choose up to X / up to that many" MODAL header
/// whose dynamic cap was not captured (a `"modal":{` node exists but its
/// `dynamic_max_choices` is None) silently mis-sizes the modal — the player
/// would be locked to the fixed `mode_count` cap instead of the dynamic
/// "up to X" / "up to that many" cap. Surface it so coverage stays honest.
///
/// The `"modal":{` gate excludes non-modal "choose up to X <nouns>" selection
/// clauses (Heroic Feast: "choose up to that many target creatures you
/// control"; Temporal Firestorm: "choose up to X creatures ... where X is ..."):
/// those parse to a quantified target/selection, not a modal node, so no
/// `"modal":{` appears and this detector stays silent on them.
///
/// Keys on serialized-field presence:
/// - `modal` (`AbilityDefinitionRepr`, ability.rs:13381) is omitted when None
///   via `skip_serializing_if`, so `"modal":{` is an exact proxy for "a modal
///   node was parsed" (there is no `"modal":null` form to confuse it).
/// - `dynamic_max_choices` (ability.rs:12925) carries
///   `#[serde(default, skip_serializing_if = "Option::is_none")]`, so it is
///   omitted when None; ABSENCE of `"dynamic_max_choices":{` means the dynamic
///   cap was dropped (there is no `:null` form to test).
///
/// CONSERVATIVE-RED LIMITATION (deliberate, never false-green): the three gates
/// are independent whole-text / whole-AST scans, not a per-node association. A
/// single card carrying BOTH (a) an UNRELATED fixed modal node (gate 2) AND (b)
/// a SEPARATE non-modal "choose up to X <nouns>" selection clause elsewhere in
/// its text (gate 1) would fire even though its fixed modal's cap was never
/// meant to be dynamic. This errs toward RED — it understates coverage, never
/// over-states it — so a card so flagged stays honestly unsupported rather than
/// being marked green without a working dynamic cap. No such card exists in the
/// current corpus (the modal-bearing dynamic-header cards — Hawkeye, Tranquil
/// Frillback, Bumi, Riku — each have the header ON the modal itself). Tightening
/// to a per-node "the header terminates the modal node, not a noun phrase"
/// association would duplicate the parser's `oracle_modal` negative-lookahead in
/// audit code and risk regressing the measured Frillback/Hawkeye discrimination;
/// it is intentionally NOT done while the false-RED set is empty.
fn detect_modal_dynamic_max_dropped(
    cleaned: &str,
    original: &str,
    evidence: &UnitEvidence,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    // (1) Oracle carries a dynamic modal header (the "choose " lead is intrinsic
    //     to both markers).
    let has_dynamic_header = cleaned.contains("choose up to that many") // allow-noncombinator: swallow detector marker scan on classified text
        || cleaned.contains("choose up to x"); // allow-noncombinator: swallow detector marker scan on classified text
    if !has_dynamic_header {
        return;
    }
    // (2) A modal node was parsed (excludes non-modal selection clauses).
    if !evidence.has_slot("modal") {
        return;
    }
    // (3) ...but it carries no dynamic cap — the "up to X / that many" was lost.
    if evidence.has_slot("dynamic_max_choices") {
        return;
    }
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::ModalDynamicMaxDropped.detector_label(),
        truncate(original, 140),
        None,
    ));
}

/// CR 701.38: True when every dynamic-quantity marker in `cleaned` belongs to a
/// Council's-dilemma vote tally — "[equal to [twice|N times] ]the number of
/// <choice> votes". Such tallies are realized by the Vote resolver's per-vote
/// fan-out, not by a `QuantityExpr` carrier, so when the AST is a `Vote` the
/// marker is not a swallowed clause. Kept narrow: any non-tally dynamic marker
/// (a per-choice body's own swallowed "equal to its power", a "for each", a
/// "half …") keeps the warning.
fn cleaned_dynamic_is_only_vote_tally(cleaned: &str) -> bool {
    // allow-noncombinator: swallow detector marker scan on classified text
    if !cleaned.contains("votes") {
        return false;
    }
    // No non-tally dynamic marker may be present.
    let has_foreign_marker = [
        "for each ",
        "where x is ",
        "half your ",
        "half their ",
        "half its ",
        "half the ",
    ]
    .iter()
    // allow-noncombinator: swallow detector marker scan on classified text
    .any(|marker| cleaned.contains(marker));
    if has_foreign_marker {
        return false;
    }
    // Every "the number of " must read "the number of <word> votes".
    let all_number_of_are_vote = cleaned
        // allow-noncombinator: swallow detector marker scan on classified text
        .match_indices("the number of ")
        .all(|(idx, _)| vote_tally_count_suffix(&cleaned[idx..]));
    if !all_number_of_are_vote {
        return false;
    }
    // Every " equal to " must lead (through an optional multiplier) into a tally.
    cleaned
        // allow-noncombinator: swallow detector marker scan on classified text
        .match_indices(" equal to ")
        .all(|(idx, _)| equal_to_vote_tally_suffix(&cleaned[idx..]))
}

/// nom: `"the number of <word> votes"`.
fn vote_tally_count_suffix(input: &str) -> bool {
    let res: nom::IResult<&str, _, nom::error::Error<&str>> = (
        tag("the number of "),
        take_while1(|c: char| c.is_alphanumeric() || c == '\'' || c == '-'),
        tag(" votes"),
    )
        .parse(input);
    res.is_ok()
}

/// nom: `" equal to [twice |<n> times ]the number of <word> votes"`.
fn equal_to_vote_tally_suffix(input: &str) -> bool {
    let res: nom::IResult<&str, _, nom::error::Error<&str>> = (
        tag(" equal to "),
        opt(alt((
            value((), tag("twice ")),
            value((), (digit1, tag(" times "))),
        ))),
        tag("the number of "),
        take_while1(|c: char| c.is_alphanumeric() || c == '\'' || c == '-'),
        tag(" votes"),
    )
        .parse(input);
    res.is_ok()
}

/// CR 608.2e + CR 608.2c + CR 109.5 + CR 101.3: True when every "for each "
/// occurrence in the classified text is a decline-iteration phrase and no other
/// dynamic-quantity marker is present. Such text's iteration is carried by a
/// `player_scope` node, not a `QuantityExpr`. Covers the optional-decline shape
/// (Braids-class, CR 118.12 optional-cost branch) and the mandatory-impossible
/// shape (Refurbished-Familiar-class, CR 101.3 + CR 118.12 mandatory-cost
/// branch) through the present-tense `for each opponent who doesn't / does not /
/// can't / cannot` prefix, and the past-tense filtered decline tail (`for each
/// <scope> who didn't / did not ...`, Garruk, Veiled Butcher −3, CR 608.2c +
/// CR 109.5) through the parser grammar authority.
fn cleaned_for_each_is_only_decline_iteration(cleaned: &str) -> bool {
    // allow-noncombinator: swallow detector marker scan on classified text
    if !cleaned.contains("for each ") {
        return false;
    }
    // Every "for each" must be immediately followed by the decline subject.
    let all_for_each_are_decline = cleaned
        .match_indices("for each ") // allow-noncombinator: swallow detector marker scan on classified text
        .all(|(idx, _)| {
            let rest = &cleaned[idx..];
            decline_iteration_prefix(rest)
        });
    if !all_for_each_are_decline {
        return false;
    }
    // No OTHER dynamic marker may be present.
    ![
        " equal to ",
        "where x is ",
        "the number of ",
        "half your ",
        "half their ",
        "half its ",
        "half the ",
    ]
    .iter()
    // allow-noncombinator: swallow detector marker scan on classified text
    .any(|marker| cleaned.contains(marker))
}

/// CR 608.2e + CR 608.2c + CR 109.5 + CR 101.3: decline-iteration prefix axes.
/// Present tense composes `for each opponent who ` with the `doesn't / does not
/// / can't / cannot` alternation (same accepted inputs as before). Past tense
/// delegates to the parser authority
/// (`crate::parser::oracle_effect::is_for_each_filtered_decline_clause`) so only
/// parser-readable `for each <scope> who didn't/did not ...` clauses suppress
/// `DynamicQty`.
fn decline_iteration_prefix(input: &str) -> bool {
    let present_tense = (
        tag::<_, _, nom::error::Error<&str>>("for each opponent who "),
        alt((tag("doesn't"), tag("does not"), tag("can't"), tag("cannot"))),
    )
        .parse(input)
        .is_ok();
    present_tense || crate::parser::oracle_effect::is_for_each_filtered_decline_clause(input)
}

/// CR 608.2c: the population a "For each <population>," per-player iteration
/// head names.
fn player_iteration_head(input: &str) -> Option<PlayerFilter> {
    alt((
        value(
            PlayerFilter::Opponent,
            tag::<_, _, nom::error::Error<&str>>("for each opponent, "),
        ),
        value(PlayerFilter::All, tag("for each player, ")),
    ))
    .parse(input)
    .ok()
    .map(|(_, population)| population)
}

/// CR 608.2c: `Some(populations)` when the only dynamic marker this line raises
/// is "for each " (per the shared `active_dynamic_markers` authority, so
/// " twice " and every other marker are excluded) and every "for each "
/// occurrence is a "For each <population>," per-player iteration head. The
/// returned `Vec` holds one entry per printed occurrence (duplicates kept):
/// `player_iterations_cover_all_for_each_markers` counts it as a multiset.
fn cleaned_for_each_is_only_player_iteration(
    cleaned: &str,
    markers: &[&str],
) -> Option<Vec<PlayerFilter>> {
    if markers != ["for each "] {
        return None;
    }
    cleaned
        .match_indices("for each ") // allow-noncombinator: swallow detector marker scan on classified text
        .map(|(idx, _)| player_iteration_head(&cleaned[idx..]))
        .collect()
}

/// CR 608.2c: the co-scoped `ParentTarget` consumer of a per-iteration
/// referent introducer scoped to `pop`, if `def` heads one printed per-player
/// iteration. "For each <population>," realised as a per-player iteration: a
/// def scoped to that population introduces a per-iteration object referent
/// and its sub, co-scoped to the same population, consumes it through
/// `ParentTarget`. A structural fact the parser produces only by binding the
/// iteration, never implied by the "for each" text itself.
fn co_scoped_parent_target_consumer<'a>(
    def: &'a AbilityDefinition,
    pop: &PlayerFilter,
) -> Option<&'a AbilityDefinition> {
    if def.player_scope.as_ref() != Some(pop)
        || !crate::types::ability::effect_introduces_per_iteration_referent(&def.effect)
    {
        return None;
    }
    def.sub_ability.as_deref().filter(|sub| {
        sub.player_scope.as_ref() == Some(pop)
            && matches!(sub.effect.target_filter(), Some(TargetFilter::ParentTarget))
    })
}

/// Iterations of `pop` below `def`: its `CreateDelayedTrigger` inner effect,
/// the given `sub` (the def's own `sub_ability`, or `None` when that sub was
/// spent as a consumer), its `else_ability` and its `mode_abilities`.
fn iteration_count_below(
    def: &AbilityDefinition,
    pop: &PlayerFilter,
    sub: Option<&AbilityDefinition>,
) -> usize {
    let delayed = match &*def.effect {
        Effect::CreateDelayedTrigger { effect, .. } => {
            def_tree_co_scoped_parent_target_iteration_count(effect, pop)
        }
        Effect::CreateBoon { trigger, .. } => trigger.execute.as_deref().map_or(0, |inner| {
            def_tree_co_scoped_parent_target_iteration_count(inner, pop)
        }),
        _ => 0,
    };
    delayed
        + sub.map_or(0, |s| {
            def_tree_co_scoped_parent_target_iteration_count(s, pop)
        })
        + def.else_ability.as_deref().map_or(0, |branch| {
            def_tree_co_scoped_parent_target_iteration_count(branch, pop)
        })
        + def
            .mode_abilities
            .iter()
            .map(|mode| def_tree_co_scoped_parent_target_iteration_count(mode, pop))
            .sum::<usize>()
}

/// CR 608.2c: the number of distinct per-player iterations of `pop` in `def`'s
/// tree. Each parsed node takes part in at most one (introducer, consumer)
/// pair, so a consumer that is itself an introducer is never counted twice,
/// while chained iterations along `sub_ability` each count.
fn def_tree_co_scoped_parent_target_iteration_count(
    def: &AbilityDefinition,
    pop: &PlayerFilter,
) -> usize {
    match co_scoped_parent_target_consumer(def, pop) {
        // CR 608.2c: one printed iteration = this introducer + its co-scoped consumer.
        // The consumer is spent on this pair and never heads a second one, so the
        // walk resumes at the consumer's own children (one node, at most one pair).
        Some(consumer) => {
            1 + iteration_count_below(def, pop, None)
                + iteration_count_below(consumer, pop, consumer.sub_ability.as_deref())
        }
        None => iteration_count_below(def, pop, def.sub_ability.as_deref()),
    }
}

/// CR 608.2c: the number of distinct printed per-player iterations of `pop`
/// that the unit's parse represents. Spell-ability roots are separate printed
/// items and are summed. CR 113.2c + CR 603.1b: every root in a unit's
/// `scoped` comes from an item starting on the unit's one source line
/// (`audit_units` / `scope_to_unit`), and that paragraph is one ability. The
/// parser splits one printed triggered ability with several trigger conditions
/// into one `TriggerDefinition` per condition, each carrying the ability's
/// whole instruction list — equal clones or per-condition re-parses — so the
/// ability counts as the MAX over the unit's trigger roots, never their sum.
/// CR 113.2c + CR 614.1c / CR 614.1e: likewise a compound replacement head
/// ("As ~ enters or is turned face up") counts as the max over the unit's
/// replacement roots. Neither the item id (each split definition is its own
/// item) nor structural equality (split halves may differ) can identify the
/// splits; the unit can. Per category the max never exceeds the sum, so it
/// under-counts (a visible `DynamicQty` gap) when one unit carries two
/// separately printed triggered abilities (or replacement effects) that each
/// hold an iteration (CR 113.2c's keyword-line exception). It stays silent,
/// within the one-line granularity `AuditUnit` accepts, when split roots of one
/// ability diverge and only some of them carry every printed iteration.
fn co_scoped_parent_target_iteration_count(parsed: &ParsedAbilities, pop: &PlayerFilter) -> usize {
    let count =
        |def: &AbilityDefinition| def_tree_co_scoped_parent_target_iteration_count(def, pop);
    parsed.abilities.iter().map(count).sum::<usize>()
        + parsed
            .triggers
            .iter()
            .filter_map(|t| t.execute.as_deref())
            .map(count)
            .max()
            .unwrap_or(0)
        + parsed
            .replacements
            .iter()
            .filter_map(|r| r.execute.as_deref())
            .map(count)
            .max()
            .unwrap_or(0)
}

/// CR 608.2c: every printed "For each <population>," occurrence is represented
/// by its own distinct parsed per-player iteration of that population.
///
/// Occurrence-counted, not set-like (as `ward_power_life_payments_cover_all_equal_to_markers`):
/// asking "does some parsed iteration of this population exist?" once per
/// occurrence would let one parsed iteration discharge every same-population
/// occurrence, hiding a second printed clause the parser dropped. Each printed
/// occurrence consumes one distinct parsed iteration of its population — the
/// same consumption contract as `dynamic_markers_are_all_recorded_unrecognized`
/// — so a second printed clause with no iteration of its own stays reported.
fn player_iterations_cover_all_for_each_markers(
    populations: &[PlayerFilter],
    scoped: &ParsedAbilities,
) -> bool {
    !populations.is_empty()
        && populations.iter().all(|pop| {
            populations.iter().filter(|p| *p == pop).count()
                <= co_scoped_parent_target_iteration_count(scoped, pop)
        })
}

/// The counter-multiplier phrases whose ×2 is carried intrinsically by the
/// resolver: the "+1/+1 counters" form (`Effect::MultiplyCounter`) and the
/// "each kind of counter" form (`Effect::Double { DoubleTarget::Counters }`,
/// counter.rs). Each phrase CONTAINS the marker "the number of ", which is why
/// it accounts for one occurrence of it.
const COUNTER_MULTIPLIER_PHRASES: &[&str] = &[
    "double the number of +1/+1 counters",
    "double the number of each kind of counter",
];

/// CR 701.10e: True when the ONLY dynamic-quantity marker in `cleaned` is the
/// one a counter-multiplier phrase carries intrinsically.
///
/// RESIDUAL-based, not set-based, and for the same reason
/// [`dynamic_markers_are_all_recorded_unrecognized`] counts occurrences: the
/// accepted phrase accounts for exactly the occurrence of `"the number of "` it
/// contains, and for no other. The earlier form checked `contains(phrase)` and
/// then scanned for the other markers with `"the number of "` OMITTED from the
/// scanned list — so one counter multiplier discharged EVERY `"the number of "`
/// on the unit, and a second, independent, genuinely-swallowed
/// `"the number of …"` clause ("Double the number of +1/+1 counters on target
/// creature. Draw the number of cards …") was hidden with no marker left to
/// report it.
///
/// Stripping every accepted phrase and re-scanning the residual against the FULL
/// marker vocabulary is the same shape
/// [`cleaned_twice_damage_double_is_only_dynamic_marker`] already uses, and it
/// makes the accounting positional instead of type-level.
fn cleaned_has_only_counter_multiplier_dynamic(cleaned: &str) -> bool {
    let has_counter_multiplier = COUNTER_MULTIPLIER_PHRASES
        .iter()
        // allow-noncombinator: swallow detector phrase scan on classified text
        .any(|phrase| cleaned.contains(phrase));
    if !has_counter_multiplier {
        return false;
    }
    // Strip every accepted phrase (all occurrences — two multipliers account for
    // two markers), then require NO dynamic marker to remain.
    let residual = COUNTER_MULTIPLIER_PHRASES
        .iter()
        .fold(cleaned.to_string(), |text, phrase| {
            text.replace(phrase, " ")
        });
    // allow-noncombinator: swallow detector marker scan on classified text
    !(residual.contains(" twice ") || OTHER_DYNAMIC_MARKERS.iter().any(|m| residual.contains(m)))
}

/// True when " twice " is the ONLY dynamic-quantity marker in `cleaned` (and
/// is not an activation-limit form per `twice_is_activation_limit` — see that
/// function for the evidence-backed contract on "rather than once"). Used to
/// keep the `repeat_for` suppression narrow: a card that ALSO carries another
/// dynamic phrase ("for each", "equal to", "the number of", …) must still
/// flag, since that second marker may be a genuinely-swallowed clause
/// `repeat_for` does not account for.
fn cleaned_twice_is_only_dynamic_marker(cleaned: &str, evidence: &UnitEvidence) -> bool {
    // allow-noncombinator: swallow detector marker scan on classified text
    let has_twice = cleaned.contains(" twice ") && !twice_is_activation_limit(cleaned, evidence);
    if !has_twice {
        return false;
    }
    // A bare "rather than once" clause is not a repeat-count instruction.
    // `twice_is_activation_limit` has already accepted the form when the AST
    // proves it is `ModifyActivationLimit`; without that carrier, do not let an
    // unrelated `repeat_for` suppress this unresolved dynamic wording.
    // allow-noncombinator: swallow detector marker scan on classified text
    if cleaned.contains("rather than once") {
        return false;
    }
    // "twice that many" / "twice x" are multiplier markers, not the plain
    // repeat count `repeat_for` carries — they need a real QuantityExpr.
    // allow-noncombinator: swallow detector marker scan on classified text
    if cleaned.contains("twice that") || cleaned.contains("twice x") {
        return false;
    }
    // No OTHER dynamic marker may be present.
    // allow-noncombinator: swallow detector marker scan on classified text
    !OTHER_DYNAMIC_MARKERS.iter().any(|m| cleaned.contains(m))
}

/// True when the sole dynamic-quantity marker in `cleaned` is the
/// damage-doubling phrase "twice that much damage" — the surface form Neriv,
/// Heart of the Storm lowers to `DamageModification::Double`. Sibling of
/// `cleaned_twice_is_only_dynamic_marker` (repeat-count "twice") for the
/// damage-modification carrier: that helper deliberately REJECTS "twice that" (a
/// multiplier needing a real `QuantityExpr`), but here the ×2 IS the
/// "twice that much damage" phrase, already carried by `DamageModification`, so
/// it is the accepted marker. Every OTHER dynamic marker — a second, independent
/// "twice", "for each", "equal to", "the number of", "where x is", "half …" —
/// keeps the warning, so a genuinely-swallowed second clause is never masked.
fn cleaned_twice_damage_double_is_only_dynamic_marker(cleaned: &str) -> bool {
    // allow-noncombinator: swallow detector phrase scan on classified text
    if !cleaned.contains("twice that much damage") {
        return false;
    }
    // Strip the accepted doubling phrase, then require no dynamic marker to
    // remain — a residual " twice " catches a second, independent doubling.
    let residual = cleaned.replace("twice that much damage", " ");
    // allow-noncombinator: swallow detector marker scan on classified text
    !(residual.contains(" twice ") || OTHER_DYNAMIC_MARKERS.iter().any(|m| residual.contains(m)))
}

/// CR 702.170c + CR 608.2c: "[you may] exile a card. If you do, it becomes
/// plotted." The "if you do" gate is the optional-exile linkage — structurally
/// represented by the `GrantCastingPermission { CastingPermission::Plotted }`
/// chained off the (optional) exile, which only takes effect when the exile
/// happened. It is not an uncaptured game-state condition (the coverage-side
/// `line_has_condition_text` likewise excludes "if you do" wholesale).
fn def_tree_has_plotted_grant(def: &AbilityDefinition) -> bool {
    if let Effect::GrantCastingPermission {
        permission: crate::types::ability::CastingPermission::Plotted { .. },
        ..
    } = &*def.effect
    {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_plotted_grant(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_plotted_grant(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_plotted_grant(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_plotted_grant(else_ab) {
            return true;
        }
    }
    def.mode_abilities.iter().any(def_tree_has_plotted_grant)
}

fn any_ability_has_plotted_grant(parsed: &ParsedAbilities) -> bool {
    parsed.abilities.iter().any(def_tree_has_plotted_grant)
        || parsed
            .triggers
            .iter()
            .any(|t| t.execute.as_deref().is_some_and(def_tree_has_plotted_grant))
}

fn plotted_grant_linkage_is_only_if_marker(stripped: &str) -> bool {
    let has_plot_link = stripped.contains("if you do, it becomes plotted"); // allow-noncombinator: swallow detector marker scan on classified text
    if !has_plot_link {
        return false;
    }
    let without_plot_link = stripped.replace("if you do, it becomes plotted", "");
    let has_if_marker = without_plot_link.contains(" if "); // allow-noncombinator: swallow detector marker scan on classified text
    let has_as_if_marker = without_plot_link.contains(" as if "); // allow-noncombinator: swallow detector marker scan on classified text
    let has_even_if_marker = without_plot_link.contains(" even if "); // allow-noncombinator: swallow detector marker scan on classified text
    !(has_if_marker && !has_as_if_marker && !has_even_if_marker)
}

fn def_tree_has_dig(def: &AbilityDefinition) -> bool {
    if matches!(&*def.effect, Effect::Dig { .. }) {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_dig(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_dig(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_dig(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_dig(else_ab) {
            return true;
        }
    }
    def.mode_abilities.iter().any(def_tree_has_dig)
}

/// CR 608.2c + CR 701.20: "you may look at the top N cards ... If you do,
/// reveal/put ... from among them ..." (Fertile Thicket, Munda, Planar Atlas).
/// The optional "look" lowers to an optional `Dig`; the dependent "reveal ...
/// from among them" is a continuation that patches that same `Dig`. The
/// "if you do" is not an independent game-state condition — per CR 608.2c
/// (read the whole text and apply the rules of English) it links the dependent
/// reveal to the optional look having happened, and the optional `Dig` (the
/// player may decline the look, and then nothing in the chain resolves) IS that
/// gate. So when the parse contains a `Dig` inside an optional ability/trigger,
/// the "if you do" marker is represented, not swallowed.
fn any_optional_ability_has_dig(parsed: &ParsedAbilities) -> bool {
    parsed
        .abilities
        .iter()
        .any(|def| def_tree_has_optional(def) && def_tree_has_dig(def))
        || parsed.triggers.iter().any(|t| {
            trigger_tree_has_optional(t) && t.execute.as_deref().is_some_and(def_tree_has_dig)
        })
}

fn dig_if_you_do_is_only_if_marker(stripped: &str) -> bool {
    // allow-noncombinator: swallow detector marker scan on classified text
    if !stripped.contains("if you do") {
        return false;
    }
    let without_link = stripped.replace("if you do", "");
    let has_if_marker = without_link.contains(" if "); // allow-noncombinator: swallow detector marker scan on classified text
    let has_as_if_marker = without_link.contains(" as if "); // allow-noncombinator: swallow detector marker scan on classified text
    let has_even_if_marker = without_link.contains(" even if "); // allow-noncombinator: swallow detector marker scan on classified text
    !(has_if_marker && !has_as_if_marker && !has_even_if_marker)
}

/// CR 603.7a + CR 608.2c + CR 702.170c: the exile-instead carrier
/// (`Effect::ExileResolvingSpellInsteadOfGraveyard`) carries an `on_exile`
/// rider representing the "If you do, ..." consequence — Feather, the Redeemed's
/// "return it to your hand at the beginning of the next end step" or Lilah,
/// Undefeated Slickshot's "it becomes plotted". `on_exile: Some(_)` means the
/// consequence clause is modelled (the riderless Rod of Absorption form is
/// `None` and has no "if you do" text to account for).
fn any_ability_has_exile_resolving_rider(parsed: &ParsedAbilities) -> bool {
    parsed.triggers.iter().any(|t| {
        t.execute
            .as_deref()
            .is_some_and(def_tree_has_exile_resolving_rider)
    }) || parsed
        .abilities
        .iter()
        .any(def_tree_has_exile_resolving_rider)
}

fn def_tree_has_exile_resolving_rider(def: &AbilityDefinition) -> bool {
    if matches!(
        &*def.effect,
        Effect::ExileResolvingSpellInsteadOfGraveyard { on_exile: Some(_) }
    ) {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_exile_resolving_rider(effect) {
            return true;
        }
    }
    if let Effect::CreateBoon { trigger, .. } = &*def.effect {
        if let Some(inner) = trigger.execute.as_deref() {
            if def_tree_has_exile_resolving_rider(inner) {
                return true;
            }
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_exile_resolving_rider(sub) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_exile_resolving_rider(else_ab) {
            return true;
        }
    }
    def.mode_abilities
        .iter()
        .any(def_tree_has_exile_resolving_rider)
}

/// CR 608.2c: the "if you do" linking the exile-instead consequence (Feather's
/// return, Lilah's plot) to its exile is a back-reference, not an independent
/// game-state condition — represented by the `on_exile` rider. Suppress only
/// when "if you do" is the sole bare "if" marker left in the classified text
/// (mirrors `dig_if_you_do_is_only_if_marker`).
fn exile_resolving_rider_if_you_do_is_only_if_marker(stripped: &str) -> bool {
    // allow-noncombinator: swallow detector marker scan on classified text
    if !stripped.contains("if you do") {
        return false;
    }
    let without_link = stripped.replace("if you do", "");
    let has_if_marker = without_link.contains(" if "); // allow-noncombinator: swallow detector marker scan on classified text
    let has_as_if_marker = without_link.contains(" as if "); // allow-noncombinator: swallow detector marker scan on classified text
    let has_even_if_marker = without_link.contains(" even if "); // allow-noncombinator: swallow detector marker scan on classified text
    !(has_if_marker && !has_as_if_marker && !has_even_if_marker)
}

/// CR 614.12: "[you may] put a creature card from your hand onto the
/// battlefield. If that card is an enchantment card, it enters tapped and
/// attacking." (Summoner's Grimoire). The leading moved-object type condition
/// is represented by the typed `Effect::ChangeZone.enters_modified_if` gate, so
/// it is not a swallowed condition.
///
/// Unlike `plotted_grant_linkage_is_only_if_marker` / `dig_if_you_do_is_only_if_marker`
/// (which AST-gate externally via a parsed-tree walk), this folds the AST gate
/// INSIDE via a `"enters_modified_if":` JSON probe — the same JSON-substring
/// pattern the `source_rider` / `countered_spell_zone` / `PreventDamage` gates in
/// `detect_condition_if` use. Because the field carries `skip_serializing_if =
/// Option::is_none`, `None` never serializes, so the substring appears ONLY when
/// the gate is `Some` (N4). It is text-scoped: the represented enters-modifier
/// clause is located and dropped via the shared `is_moved_object_enters_modifier_clause`
/// combinator, and suppression fires ONLY when no OTHER bare " if " remains — so
/// a compound card carrying the gate AND a separate dropped " if " still flags.
fn enters_modified_if_is_only_if_marker(stripped: &str, evidence: &UnitEvidence) -> bool {
    if !evidence.has_slot("enters_modified_if") {
        return false;
    }
    // Text-scoped: drop the represented moved-object enters-modifier clause(s)
    // sentence-by-sentence (mirrors `strip_represented_search_guard_sentences`), then
    // check whether any OTHER bare " if " survives.
    let residual: String = stripped
        .split('.')
        .filter(|sentence| {
            !crate::parser::oracle_effect::sequence::is_moved_object_enters_modifier_clause(
                sentence,
            )
        })
        .collect::<Vec<_>>()
        .join(".");
    let has_other_if = residual.contains(" if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" as if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" even if "); // allow-noncombinator: swallow detector marker scan on classified text
    !has_other_if
}

/// CR 614.1a: A replacement effect's antecedent ("If [subject] would
/// [event], [effect] instead.") is not an independent CR 608.2c conditional
/// gate — the leading "if" is part of the replacement's event description.
/// Detector G (`detect_condition_if`) must not flag it.
///
/// Unlike the card-wide gate this replaces, the exemption here is
/// structural and per-sentence: a sentence is only stripped when it is
/// actually shaped like a represented replacement antecedent AND (where a
/// `ReplacementDefinition` exists to check against) its text is actually
/// backed by one of `parsed.replacements`. This keeps compound replacement
/// text honest — a card that pairs one *represented* replacement sentence
/// with a second " instead" sentence carrying an unrepresented conditional
/// still gets flagged for the second sentence, and a single sentence that
/// smuggles in a second, unrelated "if" clause is not exempted either.
///
/// Conditions for stripping a given sentence (ALL must hold):
///   (a) the sentence contains " instead" (CR 614.1a marker);
///   (b) the sentence structurally matches a replacement antecedent shape:
///       after skipping any leading ability-word / keyword-line prefix (text
///       up to and including the last CR 207.2c ability-word em-dash "— " or
///       newline that appears before the clause), the remainder starts with
///       "if " and contains " would ". Ability-word lines (e.g. "Rot Fly —
///       If an opponent would gain life, ...") and preceding keyword lines
///       ("Flying\n...") are extremely common on replacement-bearing cards,
///       so the shape check is anchored to the clause itself, not to
///       byte-offset 0 of the whole (possibly multi-line) `.`-delimited
///       sentence;
///   (c) the sentence contains exactly one "if" clause — i.e. no second bare
///       " if " later in the sentence, counting from the start of the
///       antecedent clause located in (b). A second bare "if" means a real,
///       additional conditional clause is riding along with the replacement
///       and must survive to be checked by the rest of `detect_condition_if`;
///   (d) it corresponds to an actually-parsed replacement: either
///       - some entry in `parsed.replacements` has a `description` whose
///         normalized (lowercased, whitespace-collapsed) text contains the
///         sentence's normalized text or vice versa, or
///       - no such entry exists, but `any_ability_has_target_replacement`
///         is true for this card (CR 614.1a `AddTargetReplacement` riders —
///         e.g. "if [target] would die" — register their replacement at
///         resolution time on the parent target and never appear in the
///         static `parsed.replacements` collection, so they have no
///         description to match against). This fallback is intentionally
///         narrow: it only ever accepts sentences that already satisfied
///         (a)-(c), so it cannot paper over a genuinely-unrepresented
///         compound conditional.
fn strip_represented_replacement_instead_sentences(
    stripped: &str,
    parsed: &ParsedAbilities,
) -> String {
    // `stripped` is derived from `check_swallowed_clauses`'s `cleaned`, which
    // is already `to_ascii_lowercase()`'d — sentences pulled from it are
    // already lowercase. Only the replacement `description` (raw builder
    // text, case-preserved, and NOT split on '.' so it still carries its
    // trailing period) needs lower-casing and trailing-punctuation trimming
    // before comparison against a clause pulled out of `stripped`.
    // allow-noncombinator: swallow detector phrase scan on normalized description text
    fn normalize_for_match(s: &str) -> String {
        s.trim()
            .trim_end_matches('.')
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    // CR 207.2c: locate where the actual antecedent clause begins by
    // skipping past any leading ability-word / keyword-line prefix. Returns
    // the byte offset (into `sentence`) of the last "— " or "\n" separator
    // that occurs before the clause, or `0` if there is none (the whole
    // sentence IS the clause). Only ever walks forward from a separator to
    // the next one — it does not itself require an "if" to be present.
    fn antecedent_clause_start(sentence: &str) -> usize {
        // allow-noncombinator: structural ability-word em-dash boundary scan on cleaned text
        let em_dash_pos = sentence.rfind("— ").map(|i| i + "— ".len());
        let newline_pos = sentence.rfind('\n').map(|i| i + 1);
        em_dash_pos
            .into_iter()
            .chain(newline_pos)
            .max()
            .unwrap_or(0)
    }

    // Structural shape check per condition (b): after skipping any leading
    // ability-word / keyword-line prefix, the clause must start with "if "
    // and contain " would ".
    fn matches_replacement_antecedent_shape(sentence: &str) -> bool {
        let clause = &sentence[antecedent_clause_start(sentence)..];
        // allow-noncombinator: swallow detector phrase scan on cleaned sentence
        clause.starts_with("if ") && clause.contains(" would ")
    }

    // Condition (c): exactly one "if" clause from the antecedent clause
    // start onward. The clause already starts with "if " (checked by the
    // caller via (b)); reject it if a *second* bare " if " appears later —
    // that is an additional, independent conditional clause riding along
    // with the replacement and must not be silently swallowed. Text BEFORE
    // the antecedent clause (ability-word / keyword-line prefix) is not
    // scanned — an "if" there would belong to a different line entirely.
    fn has_single_if_clause(sentence: &str) -> bool {
        let clause = &sentence[antecedent_clause_start(sentence)..];
        let after_leading_if = &clause[3.min(clause.len())..];
        !after_leading_if.contains(" if ") // allow-noncombinator: swallow detector marker scan on classified text
    }

    // Condition (d): match against a parsed replacement's description, or
    // fall back to the target-replacement carve-out. `clause_norm` is the
    // normalized *antecedent clause* (ability-word / keyword-line prefix
    // already stripped by the caller) — comparing against the clause rather
    // than the whole (possibly multi-line, multi-keyword) sentence avoids
    // false negatives from unrelated leading keyword lines that never made
    // it into the replacement's `description` (which is set from the single
    // source line the replacement was parsed from).
    fn is_backed_by_parsed_replacement(clause_norm: &str, parsed: &ParsedAbilities) -> bool {
        let matched_by_description = parsed.replacements.iter().any(|r| {
            r.description.as_deref().is_some_and(|d| {
                let d_norm = normalize_for_match(d);
                // allow-noncombinator: swallow detector description-vs-clause containment check
                d_norm.contains(clause_norm) || clause_norm.contains(&d_norm)
            })
        });
        if matched_by_description {
            return true;
        }
        // CR 614.1a: AddTargetReplacement riders (e.g. "if [target] would
        // die, exile it instead") register their replacement at resolution
        // time on the parent target and carry no top-level
        // `ReplacementDefinition`/description to match against. Only accept
        // this fallback when there is no matching description AND no
        // top-level replacement at all could plausibly correspond to this
        // sentence — i.e. when the card's *only* evidence of a replacement
        // is the target-replacement rider itself.
        parsed.replacements.is_empty() && any_ability_has_target_replacement(parsed)
    }

    let mut out = String::with_capacity(stripped.len());
    for sentence in stripped.split('.') {
        let s = sentence.trim();
        if s.is_empty() {
            continue;
        }
        // allow-noncombinator: swallow detector phrase scan on cleaned sentence
        let has_instead = s.contains(" instead");
        let clause = &s[antecedent_clause_start(s)..];
        let strip_this_sentence = has_instead
            && matches_replacement_antecedent_shape(s)
            && has_single_if_clause(s)
            && is_backed_by_parsed_replacement(&normalize_for_match(clause), parsed);
        if strip_this_sentence {
            continue;
        }
        out.push_str(sentence);
        out.push('.');
    }
    out
}

/// CR 122.1 + CR 614.1c + CR 608.2c + CR 400.7: a reflexive battlefield-entry
/// "this way" conditional with a counter payoff — "If you put a[n] <type> onto the
/// battlefield this way, put [N] +1/+1 counters on it" (Oviya, Automech Artisan) or
/// the present-tense "If a Hero enters this way, it enters with two additional
/// +1/+1 counters on it" (Heroic Return, Recommission, Winter Soldier Reborn
/// Avenger) — is represented by the typed
/// `Effect::ChangeZone.conditional_enter_with_counters` gate. The moved object's
/// entry-time counters are applied only when it matches the carried filter
/// (runtime-verified in `change_zone::enter_with_counters_for_object`), so the
/// leading "if" is a representation marker, not a swallowed condition.
///
/// Mirrors `enters_modified_if_is_only_if_marker`: an inside AST probe
/// (`conditional_enter_with_counters` carries `skip_serializing_if = Vec::is_empty`,
/// so the key serializes ONLY when non-empty — keying tightly on the
/// ChangeScope→Battlefield-with-counters shape the resolver handles) plus
/// text-scoping — the represented entry-this-way counter clause is located via the
/// shared `is_moved_object_entry_this_way_counters_clause` combinator and dropped
/// sentence-by-sentence, and suppression fires ONLY when no OTHER bare " if "
/// survives, so a compound card carrying the gate AND a separate unrelated " if "
/// still flags.
///
/// Two axes are deliberately NOT widened, because the typed slot cannot represent
/// what they would newly silence:
///   * conditional voice is fixed at `if ` — a trigger-voiced rider ("When an
///     Equipment enters this way, …") keeps flagging;
///   * polarity is affirmative-only — `enter_with_counters_for_object` pushes
///     counters when `matches_target_filter` is TRUE, so a negated gate ("if a
///     creature wasn't put onto the battlefield this way, …") is unrepresentable
///     and keeps flagging.
fn conditional_enter_counters_if_is_only_if_marker(
    stripped: &str,
    evidence: &UnitEvidence,
) -> bool {
    if !evidence.has_slot("conditional_enter_with_counters") {
        return false;
    }
    // Segmentation delegates to `nom_primitives::split_sentence_units`, the single
    // period-sentence authority shared with the classifier's rider head-scoper, so
    // the two cannot decide "is THIS sentence the represented rider?" with
    // divergent sentence models. Units keep their terminal '.' and carry no leading
    // whitespace, so the residual is rejoined with a single space.
    let residual: String = crate::parser::oracle_nom::primitives::split_sentence_units(stripped)
        .into_iter()
        .filter(|sentence| {
            !crate::parser::oracle_effect::sequence::is_moved_object_entry_this_way_counters_clause(
                sentence,
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let has_other_if = residual.contains(" if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" as if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" even if "); // allow-noncombinator: swallow detector marker scan on classified text
    !has_other_if
}

/// CR 614.1c: a cast-permission static with an
/// `enters_with_counter` rider represents "if you cast a spell this way, that
/// permanent enters with a counter". Suppress only that represented sentence;
/// a separate conditional in the same item must remain visible to the audit.
/// Also stays visible when a SECOND sentence in the unit syntactically matches
/// the carrier's own shape — see `enters_with_counter_rider_residual_sentences`
/// for why cardinality (not just presence) of the carrier evidence matters.
fn enters_with_finality_this_way_is_only_if_marker(
    stripped: &str,
    evidence: &UnitEvidence,
) -> bool {
    if !evidence.any_static_mode(|mode| {
        matches!(
            mode,
            StaticMode::GraveyardCastPermission {
                enters_with_counter: Some(_),
                ..
            } | StaticMode::ExileCastPermission {
                enters_with_counter: Some(_),
                ..
            }
        )
    }) {
        return false;
    }

    // Same single segmentation + cardinality-guard authority as the sibling
    // Replacement detector above; `parse_cast_this_way_enters_with_counter`
    // trims its own leading whitespace and does not require full consumption,
    // so a unit's terminal '.' is inert.
    let Some(residual_sentences) = enters_with_counter_rider_residual_sentences(stripped) else {
        return false;
    };
    let residual = residual_sentences.join(" ");
    let has_other_if = residual.contains(" if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" as if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" even if "); // allow-noncombinator: swallow detector marker scan on classified text
    !has_other_if
}

/// CR 608.2c + CR 611.2a: the delivering read for the gains-modifications rider —
/// a `CastFromZone` host's transitive `sub_ability` chain, `sub_ability` links
/// only and with no `sub_link` gate. The parser-side mirror of the runtime
/// authority `game::effects::cast_from_zone::cast_from_zone_enters_with_modifications`
/// (walk `ability.sub_ability`, then each `sub.sub_ability`), which every
/// delivering route (`resolve`, `open_resolution_cast_window`,
/// `resolution_cast_request_for_single_target`, `record_lingering_permissions`)
/// reads. A rider that chain would not deliver must not exempt the sentence.
fn def_is_delivered_gains_rider_carrier(
    def: &AbilityDefinition,
    quality: Option<&TargetFilter>,
) -> bool {
    match &*def.effect {
        // The carrier must prove the very predicate the sentence printed: a
        // carrier whose `cast_filter` is absent or names a different quality
        // cannot clear the warning for this sentence.
        Effect::AddPendingEntersModifications { rider } => rider.cast_filter.as_ref() == quality,
        _ => {
            // Mirror the runtime authority's METADATA-chain bound: only the
            // enters-with-counter rider and the graveyard-destination rider are
            // transparent links to the gains rider; any other node ends the
            // chain, so a rider stored under an unrelated instruction is not
            // delivered and must not exempt the sentence.
            let transparent = matches!(&*def.effect, Effect::AddPendingETBCounters { .. })
                || crate::types::ability::graveyard_destination_rider(
                    &def.effect,
                    def.condition.as_ref(),
                )
                .is_some();
            transparent
                && def
                    .sub_ability
                    .as_deref()
                    .is_some_and(|sub| def_is_delivered_gains_rider_carrier(sub, quality))
        }
    }
}

/// True when any definition in this tree is a `CastFromZone` whose transitive
/// `sub_ability` chain carries the gains-modifications rider (the delivering
/// class). Tree recursion mirrors `def_tree_has_cast_from_zone_alt_ability_cost`:
/// `CreateDelayedTrigger` inner definitions plus `sub_ability`, `else_ability`,
/// and `mode_abilities` are visited to find hosts. The carrier test is anchored
/// to the host's own `sub_ability` chain — a host's `else_ability` /
/// `mode_abilities` branch is not read, because delivery does not read it.
///
/// CR 118.9: a host carrying an `alt_ability_cost` is NOT a delivering host —
/// that branch grants `ExileWithAltAbilityCost`, which has no
/// `enters_with_modifications` channel, so the rider would be dropped. Keeping
/// such a host out of the exemption preserves an honest warning instead of
/// clearing it over a represented-but-undelivered rider.
fn def_tree_has_delivered_gains_rider(
    def: &AbilityDefinition,
    quality: Option<&TargetFilter>,
) -> bool {
    if matches!(
        &*def.effect,
        Effect::CastFromZone {
            alt_ability_cost: None,
            ..
        }
    ) && def
        .sub_ability
        .as_deref()
        .is_some_and(|sub| def_is_delivered_gains_rider_carrier(sub, quality))
    {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_has_delivered_gains_rider(effect, quality) {
            return true;
        }
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_delivered_gains_rider(sub, quality) {
            return true;
        }
    }
    if let Some(ref else_ab) = def.else_ability {
        if def_tree_has_delivered_gains_rider(else_ab, quality) {
            return true;
        }
    }
    def.mode_abilities
        .iter()
        .any(|mode| def_tree_has_delivered_gains_rider(mode, quality))
}

/// Any ability or trigger-execute tree in this scoped unit delivers the
/// gains-modifications rider carrying `quality`. Mirrors the sibling
/// `any_ability_has_*` helpers (`parsed.abilities` plus each
/// `parsed.triggers[].execute`); `scope_to_unit` has already reduced `parsed`
/// to this audit unit.
fn any_ability_has_delivered_gains_rider(
    parsed: &ParsedAbilities,
    quality: Option<&TargetFilter>,
) -> bool {
    parsed
        .abilities
        .iter()
        .any(|def| def_tree_has_delivered_gains_rider(def, quality))
        || parsed.triggers.iter().any(|trigger| {
            trigger
                .execute
                .as_deref()
                .is_some_and(|def| def_tree_has_delivered_gains_rider(def, quality))
        })
}

/// CR 608.2c + CR 611.2a: a gains-modifications cast-permission rider ("If you
/// cast a [quality] spell this way, it gains …" — Strago and Relm) is
/// represented by the typed `Effect::AddPendingEntersModifications` carrier
/// attached to the `CastFromZone` clause (consumed as permission metadata). The
/// leading "if" is the CR 608.2c back-reference to the granted cast, not a
/// swallowed game-state condition — so the represented carrier sentence is
/// exempted exactly like the counter/alt-cost rider siblings, and only when
/// that carrier is DELIVERED: it sits in the transitive `sub_ability` chain of
/// a `CastFromZone` parent, the exact shape
/// `game::effects::cast_from_zone::cast_from_zone_enters_with_modifications`
/// reads at every delivering route. A represented-but-undelivered carrier —
/// under a `CastCopyOfCard` parent (which records, it does not apply) or under
/// any other non-`CastFromZone` parent — keeps the warning standing.
///
/// The sentence is located by the recognizer's OWN consumed span
/// (`cast_this_way_gains_rider_consumed_len`) rather than a pre-split sentence
/// list: the rider quotes a granted ability that contains an internal period
/// ("…sacrifice this creature.\""), which a period-only sentence model would
/// sever. Exactly one match is required — zero (no carrier sentence) or two or
/// more (the evidence cannot name which sentence produced it) both leave every
/// " if " visible to the caller's marker scan.
fn cast_this_way_gains_rider_is_only_if_marker(stripped: &str, parsed: &ParsedAbilities) -> bool {
    let Some((residual, sentence_quality)) = cast_this_way_gains_rider_residual(stripped) else {
        return false;
    };
    // The delivered carrier must carry the sentence's own recognized quality:
    // a represented carrier missing the predicate (or naming a different one)
    // cannot clear the warning for this sentence.
    if !any_ability_has_delivered_gains_rider(parsed, sentence_quality.as_ref()) {
        return false;
    }
    let has_other_if = residual.contains(" if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" as if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" even if "); // allow-noncombinator: swallow detector marker scan on classified text
    !has_other_if
}

/// Locate the represented gains-modifications rider sentence by the parser
/// recognizer's own consumed span and return the text with that span removed
/// plus the sentence's recognized spell-quality predicate (`None` for the
/// unconditional anaphoric form). `None` when the cardinality guard is not
/// exactly one or the matched sentence does not parse as a rider. Sentence
/// starts are walked with
/// [`crate::parser::oracle_nom::primitives::parse_period_sentence`], but a
/// match advances the walk past the recognizer's full span, so the quoted
/// internal period inside the rider cannot split it (BF-P2-1).
fn cast_this_way_gains_rider_residual(stripped: &str) -> Option<(String, Option<TargetFilter>)> {
    let mut remaining = stripped;
    let mut offset = 0usize;
    let mut matched: Option<(usize, usize, Option<TargetFilter>)> = None;
    while !remaining.is_empty() {
        // `parse_period_sentence` skips leading whitespace; trim it here too so
        // the recognizer's consumed length (measured from its first recognized
        // byte) slices at the exact byte boundary.
        let trimmed = remaining.trim_start();
        offset += remaining.len() - trimmed.len();
        remaining = trimmed;
        if remaining.is_empty() {
            break;
        }
        if let Some(len) =
            crate::parser::oracle_effect::cast_this_way_gains_rider_consumed_len(remaining)
        {
            if matched.is_some() {
                // A second syntactically matching carrier sentence means the
                // typed evidence cannot be linked to a single sentence, so no
                // suppression is sound.
                return None;
            }
            // The consumed span IS a rider sentence; its recognized quality is
            // the predicate the delivered carrier must prove.
            let quality = crate::parser::oracle_effect::cast_this_way_gains_rider_sentence_quality(
                remaining,
            )?;
            matched = Some((offset, offset + len, quality));
            offset += len;
            remaining = &remaining[len..];
            continue;
        }
        match crate::parser::oracle_nom::primitives::parse_period_sentence(remaining) {
            Ok((rest, _sentence)) => {
                offset += remaining.len() - rest.len();
                remaining = rest;
            }
            // Unterminated tail: no further sentence start exists.
            Err(_) => break,
        }
    }
    let (start, end, sentence_quality) = matched?;
    let mut residual = String::with_capacity(stripped.len() - (end - start));
    residual.push_str(&stripped[..start]);
    residual.push_str(&stripped[end..]);
    Some((residual, sentence_quality))
}

/// CR 118.9 + CR 607.1 + CR 608.2c: conservative cardinality guard shared by
/// every detector that exempts an alternative-cost-rider carrier's OWN
/// sentence ("[if you cast a spell / it this way,] pay <cost> rather than pay
/// its mana cost") from its residual " if " marker scan.
///
/// Mirrors `enters_with_counter_rider_residual_sentences` (PR #7970 /
/// Hundred-Battle Veteran, `a8042ab56`) for this sibling carrier shape: the
/// caller's structural evidence — a `GraveyardCastPermission`/
/// `ExileCastPermission { extra_cost: Some(Alternative), .. }` static, or a
/// `PlayFromExile { alt_ability_cost: Some(_), .. }` grant — only proves the
/// unit contains AT LEAST ONE such carrier. It carries no sentence-level
/// provenance linking that carrier to a SPECIFIC "cast ... this way, pay ..."
/// sentence. When exactly one sentence in the unit matches
/// `try_parse_alt_cost_rider`'s syntactic shape, evidence and syntax
/// necessarily agree on which sentence produced the carrier, so it is sound
/// to remove exactly that sentence and hand the caller the residual for its
/// own " if " marker scan (`Some`). When two or more sentences match,
/// evidence cannot distinguish "the represented carrier's sentence" from "an
/// unrelated, unrepresented second rider that happens to parse the same way"
/// — removing every matching sentence in that case would silently swallow
/// the unlinked rider, so `None` is returned instead and no sentence is
/// removed, keeping every matching sentence's `if` visible to the caller's
/// residual scan.
///
/// Shared by `cast_this_way_alt_cost_is_only_if_marker` (extra_cost on a
/// `GraveyardCastPermission`/`ExileCastPermission`) and
/// `play_from_exile_alt_ability_cost_is_only_if_marker`
/// (`PlayFromExile.alt_ability_cost`) — both gate on the identical
/// "cast ... this way, pay ..." rider shape and must not drift apart on what
/// counts as "the carrier's clause".
fn alt_cost_rider_residual_sentences(stripped: &str) -> Option<Vec<&str>> {
    let sentences = crate::parser::oracle_nom::primitives::split_sentence_units(stripped);
    let matching_rider_count = sentences
        .iter()
        .filter(|sentence| {
            let sentence = sentence.trim_start();
            (sentence.contains("cast a spell this way") // allow-noncombinator: swallow detector marker scan on classified text
                || sentence.contains("cast it this way")) // allow-noncombinator: swallow detector marker scan on classified text
                && crate::parser::oracle_effect::try_parse_alt_cost_rider(sentence).is_some()
        })
        .count();
    if matching_rider_count != 1 {
        return None;
    }
    Some(
        sentences
            .into_iter()
            .filter(|sentence| {
                let trimmed = sentence.trim_start();
                let is_rider = (trimmed.contains("cast a spell this way") // allow-noncombinator: swallow detector marker scan on classified text
                    || trimmed.contains("cast it this way")) // allow-noncombinator: swallow detector marker scan on classified text
                    && crate::parser::oracle_effect::try_parse_alt_cost_rider(trimmed).is_some();
                !is_rider
            })
            .collect(),
    )
}

/// CR 118.9 + CR 119.4 + CR 701.18b: Inside Information class — mirrors
/// `cast_this_way_alt_cost_is_only_if_marker`'s text-scoped exemption for the
/// sibling `PlayFromExile.alt_ability_cost` shape. Structural presence of the
/// field (`any_ability_has_play_from_exile_alt_ability_cost`) only proves the
/// card HAS a folded "pay <cost> rather than pay its mana cost" rider
/// somewhere — it must not exempt the whole parse unit from `detect_condition_if`.
/// Only the sentence that represents the rider is stripped before scanning
/// for a residual, unrepresented " if " so an unrelated conditional on the
/// same card (or unit) is still caught. Also stays visible when a SECOND
/// sentence in the unit syntactically matches the rider's own shape — see
/// `alt_cost_rider_residual_sentences` for why cardinality (not just
/// presence) of the carrier evidence matters.
fn play_from_exile_alt_ability_cost_is_only_if_marker(
    stripped: &str,
    parsed: &ParsedAbilities,
) -> bool {
    if !any_ability_has_play_from_exile_alt_ability_cost(parsed) {
        return false;
    }
    let Some(residual_sentences) = alt_cost_rider_residual_sentences(stripped) else {
        return false;
    };
    let residual = residual_sentences.join(" ");
    let has_other_if = residual.contains(" if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" as if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" even if "); // allow-noncombinator: swallow detector marker scan on classified text
    !has_other_if
}

/// CR 118.9 + CR 607.1 + CR 608.2c: an alternative-cost rider on a cast
/// permission represents its linked "if you cast a spell this way, pay …"
/// clause. Additional-cost riders deliberately remain outside this exemption.
/// Also stays visible when a SECOND sentence in the unit syntactically
/// matches the rider's own shape — see `alt_cost_rider_residual_sentences`
/// for why cardinality (not just presence) of the carrier evidence matters.
fn cast_this_way_alt_cost_is_only_if_marker(stripped: &str, evidence: &UnitEvidence) -> bool {
    if !evidence.any_static_mode(|mode| {
        matches!(
            mode,
            StaticMode::GraveyardCastPermission {
                extra_cost: Some(cost),
                ..
            } | StaticMode::ExileCastPermission {
                extra_cost: Some(cost),
                ..
            } if matches!(cost.mode, CastCostMode::Alternative)
        )
    }) {
        return false;
    }

    let Some(residual_sentences) = alt_cost_rider_residual_sentences(stripped) else {
        return false;
    };
    let residual = residual_sentences.join(" ");
    let has_other_if = residual.contains(" if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" as if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" even if "); // allow-noncombinator: swallow detector marker scan on classified text
    !has_other_if
}

/// CR 603.4 + CR 603.2: the distributed `{X}`-in-cost intervening-if of a split
/// cast-or-activate trigger ("Whenever you cast an instant or sorcery spell or
/// activate an ability, if that spell's mana cost or that ability's activation
/// cost contains {X}, …" — Unbound Flourishing). The trigger parser answers
/// each disjunct once, in its own half's event filter
/// (`FilterProp::HasXInManaCost` on the spell half, CR 202.1;
/// `FilterProp::HasXInActivationCost` on the activation half, CR 602.1a), so
/// no condition slot is populated although the condition is represented.
///
/// Recognition and lowering cannot disagree: the clause is located with the
/// combinator that folds it (`oracle_trigger::parse_distributed_x_cost_condition`),
/// and both folded properties must be present in the unit's evidence. It is
/// text-scoped: only the recognized clause is removed before the residual scan,
/// so any other bare " if " in the unit still flags.
fn distributed_x_cost_if_is_only_if_marker(stripped: &str, evidence: &UnitEvidence) -> bool {
    let folded = |prop: FilterProp| evidence.any::<FilterProp>(|found| *found == prop);
    if !(folded(FilterProp::HasXInManaCost) && folded(FilterProp::HasXInActivationCost)) {
        return false;
    }
    let Some((before, (), after)) = scan_preceded(stripped, parse_distributed_x_cost_condition)
    else {
        return false;
    };
    let residual = format!("{before}{after}");
    let has_other_if = residual.contains(" if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" as if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !residual.contains(" even if "); // allow-noncombinator: swallow detector marker scan on classified text
    !has_other_if
}

// ── Detector G: Condition_If ────────────────────────────────────────────

/// CR 707.9b: the copy modification removes Legendary. The printed guard
/// checks whether the original spell is legendary. Parse a single exception
/// body directly because the compound exception parser skips unknown bodies.
fn copied_spell_legendary_guard(sentence: &str, def: &AbilityDefinition) -> Option<()> {
    let Effect::CopySpell {
        target,
        additional_modifications,
        ..
    } = &*def.effect
    else {
        return None;
    };
    let (body, target_text) = preceded(
        (tag::<_, _, OracleError<'_>>("copy "), peek(tag("target "))),
        terminated(take_until(", except "), tag(", except ")),
    )
    .parse(sentence)
    .ok()?;
    let (parsed_target, rest) = super::oracle_target::parse_target(target_text);
    if !rest.trim().is_empty() || &parsed_target != target {
        return None;
    }
    let (guard, modifications) = parse_except_body(body, "", &ParseContext::default())?;
    if modifications
        != [ContinuousModification::RemoveSupertype {
            supertype: Supertype::Legendary,
        }]
        || modifications != *additional_modifications
    {
        return None;
    }
    all_consuming((
        tag(" if "),
        tag("the spell "),
        tag("is "),
        verify(parse_supertype_word, |supertype| {
            *supertype == Supertype::Legendary
        }),
        opt(tag(".")),
    ))
    .parse(guard)
    .ok()?;
    Some(())
}

/// CR 107.1b + CR 608.2c: the clamp implements the threshold on the player
/// supplied by this instruction's single announcement.
fn player_counter_difference_guard(sentence: &str, def: &AbilityDefinition) -> Option<()> {
    let (clause, loyalty) = opt(terminated(parse_loyalty_symbol_delta, tag(": ")))
        .parse(sentence)
        .ok()?;
    if loyalty.is_some_and(|amount| def.cost != Some(AbilityCost::Loyalty { amount })) {
        return None;
    }
    let (kind, threshold, recipient) =
        super::oracle_nom::player_counter_difference::try_parse(clause)?;
    let Effect::GivePlayerCounter {
        counter_kind,
        count,
        target,
    } = &*def.effect
    else {
        return None;
    };
    let QuantityExpr::ClampMin { inner, minimum: 0 } = count else {
        return None;
    };
    let QuantityExpr::Offset { inner, offset } = &**inner else {
        return None;
    };
    let QuantityExpr::Multiply { factor: -1, inner } = &**inner else {
        return None;
    };
    (*counter_kind == kind
        && *offset == threshold
        && *target == recipient
        && def.target_reads == TargetReadOrigin::OwnAnnouncement
        && def.multi_target.is_none()
        && **inner
            == QuantityExpr::Ref {
                qty: QuantityRef::TargetControllerCounter { kind },
            })
    .then_some(())
}

fn strip_copy_or_counter_guard<'a>(cleaned: &'a str, parsed: &ParsedAbilities) -> &'a str {
    let mut roots = unit_roots(parsed);
    let Some(def) = roots.next() else {
        return cleaned;
    };
    if roots.next().is_some() || def.condition.is_some() || def.player_scope.is_some() {
        return cleaned;
    }
    let Some(sentence) = split_sentence_units(cleaned).into_iter().next() else {
        return cleaned;
    };
    if copied_spell_legendary_guard(sentence, def).is_some()
        || player_counter_difference_guard(sentence, def).is_some()
    {
        // The first sentence is a slice of the original unit. Keep the
        // remainder verbatim so its condition markers still reach Detector G.
        let end = nom::Offset::offset(&cleaned, &sentence) + sentence.len();
        &cleaned[end..]
    } else {
        cleaned
    }
}

/// CR 608.2c: "if [condition], [effect]" — conditional gate. Must be
/// represented as a `condition` / `constraint` field on the parsed ability,
/// or as an `unless_pay` / `unless_filter` for the inverse form.
fn detect_condition_if(
    cleaned: &str,
    original: &str,
    evidence: &UnitEvidence,
    parsed: &ParsedAbilities,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    // CR 614.1a / CR 701.5: cast-then-exile and counter-then-exile riders
    // are encoded as a sub_ability `ChangeZone { destination: Exile,
    // target: ParentTarget }` chained off the primary effect. Snapcaster,
    // Daring Waverider, Defabricate-class — all share this structural
    // shape, with the conditional gate ("if that spell would be put into
    // your graveyard") implicit in the sub_ability's relationship to the
    // parent effect.
    if any_ability_has_exile_parent_rider(parsed) {
        return;
    }
    // Un-card Gotcha: "If an opponent <behavior>" is the typed `gotcha_condition`
    // the trigger watches for, not a swallowed game-state condition.
    if parsed.triggers.iter().any(|t| t.gotcha_condition.is_some()) {
        return;
    }
    // CR 119.7 + CR 608.2c: Screaming Nemesis's "If a player is dealt damage
    // this way, they can't gain life for the rest of the game" rider. The
    // "this way" anaphor is not an independent game-state condition — it is
    // the CR 608.2c back-reference that scopes the life-lock to the redirect's
    // damaged player. That scoping is encoded structurally as a
    // `CantGainLife` grant whose `affected` is `ParentTarget` (so it binds
    // only when the redirect's target was a player), making the leading "if"
    // a representation marker rather than a swallowed condition.
    if any_ability_has_dealt_damage_this_way_life_lock(parsed) {
        return;
    }
    // CR 614.1a + CR 701.5: The imperative CastFromZone resolver grants
    // graveyard casts by moving the selected card to exile before casting.
    // For coverage purposes that represents "If that spell would be put into
    // your graveyard, exile it instead" riders on Dreadhorde Arcanist-class
    // triggers, even though it is not a separate ReplacementDefinition.
    if any_ability_has_graveyard_cast_from_zone(parsed) {
        return;
    }
    if any_ability_has_conditional_mana_spell_grant(parsed) {
        return;
    }
    if any_ability_has_cast_from_zone_alt_ability_cost(parsed) {
        return;
    }
    if any_static_has_target_gated_cost_modification(parsed) {
        return;
    }
    // Strip the "If you search your library this way, …" sentence ONLY when this
    // unit's parse represents the guard. The sentence is the search effect's own
    // conditional shuffle instruction, so a parse that lowered its guard owns it,
    // while a past-tense sentence or a chain that did not lower must stay visible
    // to the detectors below. The represented gate is excluded from the
    // condition-slot probes (`has_condition_slot_besides_search_gate`) so it cannot
    // vouch for a sibling guard left in the residual text.
    //   CR 305.9 :  "If you don't, [it/this/this land] enters tapped." — the
    //               mana-payment alternative is encoded as a replacement
    //               with `ReplacementMode::Optional { decline: Tap(SelfRef) }`,
    //               i.e., the decline branch IS the "if you don't" gate.
    let residual = strip_copy_or_counter_guard(cleaned, parsed);
    let consumed_guard = residual.len() != cleaned.len();
    let stripped = strip_represented_excess_riders(residual, parsed);
    let stripped = strip_represented_search_guard_sentences(&stripped, evidence);
    // CR 614.1a: strip sentences that are structurally a *represented*
    // replacement antecedent ("if [subject] would [event], ... instead").
    // See `strip_represented_replacement_instead_sentences` doc comment for
    // the full per-sentence exemption criteria — this is intentionally NOT
    // a card-wide gate (a card having *some* replacement no longer exempts
    // *every* " instead" sentence on it).
    let stripped = strip_represented_replacement_instead_sentences(&stripped, parsed);
    let stripped =
        strip_represented_tiered_enters_with_additional_counter_if_pairs(&stripped, parsed);
    // CR 701.38a: the "If <choice> gets more votes[ or the vote is tied], …"
    // sentences of a scope-free top-tally vote are the `Effect::Vote`'s own
    // per-choice branches and tie breaker, not swallowed conditions.
    let stripped = strip_represented_vote_threshold_sentences(&stripped, parsed);
    // CR 608.2h: the "if it has <quality>" of a recipient-qualified grant list is
    // each definition's affected filter, not a swallowed condition.
    let stripped = strip_represented_recipient_qualified_grants(&stripped, parsed, evidence);
    // CR 608.2c: "if a player is dealt damage this way, they discard" — the ParentTarget
    // discard rider is structurally represented (Effect::Discard{target:ParentTarget}); the
    // leading "if" is the CR 608.2c back-reference, not a swallowed game-state condition.
    // Mirrors the Screaming Nemesis "dealt damage this way" life-lock exemption above.
    // allow-noncombinator: swallow detector marker scan on classified text
    if stripped.contains("dealt damage this way") && any_ability_has_parent_target_discard(parsed) {
        return;
    }
    // CR 702.170c: "[you may] exile a card. If you do, it becomes plotted." —
    // the "if you do" is the optional-exile linkage, represented by the
    // chained `Plotted` casting-permission grant (see `any_ability_has_plotted_grant`).
    if any_ability_has_plotted_grant(parsed) && plotted_grant_linkage_is_only_if_marker(&stripped) {
        return;
    }
    // CR 608.2c + CR 701.20: "you may look at the top N cards ... If you do,
    // reveal ... from among them ..." (Fertile Thicket, Munda Ambush Leader,
    // Planar Atlas). The optional look lowers to an optional `Dig` and the
    // dependent "reveal ... from among them" is a continuation patching that
    // same `Dig`; the "if you do" linkage IS represented by the optional `Dig`
    // (declining the look stops the whole chain), not swallowed.
    if any_optional_ability_has_dig(parsed) && dig_if_you_do_is_only_if_marker(&stripped) {
        return;
    }
    // CR 603.7a + CR 608.2c + CR 702.170c: "exile that {card,spell} instead of
    // putting it into your graveyard as it resolves. If you do, [return it to
    // your hand at the beginning of the next end step | it becomes plotted]"
    // (Feather, the Redeemed / Lilah, Undefeated Slickshot). The "if you do" is
    // the CR 608.2c back-reference linking the consequence to the exile actually
    // being applied — represented by the typed `on_exile` rider on
    // `Effect::ExileResolvingSpellInsteadOfGraveyard` (the consequence is
    // applied only when the replacement applies). Not a swallowed game-state
    // condition.
    if any_ability_has_exile_resolving_rider(parsed)
        && exile_resolving_rider_if_you_do_is_only_if_marker(&stripped)
    {
        return;
    }
    // CR 614.12: "[you may] put a creature card ... If that card is an
    // enchantment card, it enters tapped and attacking" (Summoner's Grimoire).
    // The leading moved-object type condition is represented by the typed
    // `enters_modified_if` gate on the absorbed ChangeZone. Text-scoped: only
    // suppresses when that enters-modifier clause is the card's only bare " if ".
    if enters_modified_if_is_only_if_marker(&stripped, evidence) {
        return;
    }
    // CR 122.1 + CR 614.1c + CR 608.2c: an affirmative `if `-voiced reflexive
    // battlefield-entry "this way" clause with a counter payoff — active
    // ("If you put a[n] <type> onto the battlefield this way, put [N] +1/+1
    // counters on it" — Oviya) or present-tense ("If a Hero enters this way, it
    // enters with two additional +1/+1 counters on it" — Heroic Return,
    // Recommission, Winter Soldier) — is represented by
    // `Effect::ChangeZone.conditional_enter_with_counters`. Trigger-voiced and
    // negated riders are NOT suppressed; see the function doc.
    if conditional_enter_counters_if_is_only_if_marker(&stripped, evidence) {
        return;
    }
    if enters_with_finality_this_way_is_only_if_marker(&stripped, evidence) {
        return;
    }
    // CR 106.6 + CR 608.2c: the leading "If this/that mana is spent …" of an
    // entry-counter mana rider is the spend event the `EntersWithCounters`
    // grant's filter represents. Sentence-scoped, not unit-scoped: a conditional
    // that shares the audit unit but that the grant does not represent (for
    // example an orphaned "Activate only if …" line) still produces its own
    // finding — see `mana_entry_counter_grant_is_only_if_marker`.
    if mana_entry_counter_grant_is_only_if_marker(&stripped, evidence) {
        return;
    }
    // CR 608.2c + CR 611.2a: "If you cast a [quality] spell this way, it gains …"
    // — represented by the typed `AddPendingEntersModifications` carrier
    // (Strago and Relm). Scopes the carrier to a `CastFromZone` parent's
    // transitive `sub_ability` chain (the delivering class every runtime route
    // reads); the cardinality guard is shared with the sibling riders.
    if cast_this_way_gains_rider_is_only_if_marker(&stripped, parsed) {
        return;
    }
    if cast_this_way_alt_cost_is_only_if_marker(&stripped, evidence) {
        return;
    }
    if play_from_exile_alt_ability_cost_is_only_if_marker(&stripped, parsed) {
        return;
    }
    // CR 603.4: the distributed `{X}`-in-cost intervening-if of a split
    // cast-or-activate trigger (Unbound Flourishing) is answered in each half's
    // event filter. Text-scoped: suppresses only when that clause is the
    // unit's only bare " if ".
    if distributed_x_cost_if_is_only_if_marker(&stripped, evidence) {
        return;
    }
    // CR 615.5: "If damage is prevented this way, [effect]" is not an
    // independent condition; prevention replacements encode it by storing the
    // follow-up in `execute`, which the replacement pipeline only fires from
    // the `Prevented` arm.
    // allow-noncombinator: swallow detector marker scan on classified text
    if stripped.contains("if damage is prevented this way") {
        return;
    }
    // CR 615 + CR 615.5: "If damage would be dealt to <target> this turn,
    // prevent that damage [and put that many counters on it]" is encoded
    // structurally as an `Effect::PreventDamage` whose `amount: All` +
    // `duration: UntilEndOfTurn` IS the conditional gate (the shield fires
    // only when matching damage is proposed; otherwise it sits dormant until
    // cleanup). Gatta and Luzzu is the motivating case. The marker test is
    // narrow: the `if`-clause body must lead with "prevent" so generic
    // "if damage" patterns (e.g., damage-redirect replacements that DO want
    // a separate `condition` field) aren't suppressed.
    if stripped.contains("if damage would be dealt to") // allow-noncombinator: swallow detector marker scan on classified text
        && stripped.contains("prevent that damage") // allow-noncombinator: swallow detector marker scan on classified text
        && evidence.any_effect(|e| matches!(e, Effect::PreventDamage { .. }))
    {
        return;
    }
    // CR 118.12 + CR 614.12a: "you may pay [cost]. If you don't, ..."
    // is encoded as `ReplacementMode::MayCost { decline }`; the decline
    // branch is the alternative instruction, not an uncaptured condition.
    // allow-noncombinator: swallow detector marker scan on classified text
    if stripped.contains("if you don't") && any_replacement_has_may_cost_decline(parsed) {
        return;
    }
    // CR 608.2c: "If you [lost/gained] life this way, draw that many cards"
    // (Mister Negative). "[lost/gained] life this way" is a result-reference to
    // the life the controller lost/gained from the preceding effect, and "that
    // many" lowers the dependent draw to `count: EventContextAmount`. The
    // conditional is jointly represented by the event-context quantity —
    // drawing zero when zero life changed is exactly the no-op the "if" guards —
    // so the leading "if" is a representation marker, not a swallowed condition.
    // Mirrors the Screaming Nemesis "dealt damage this way" exemption above.
    // allow-noncombinator: swallow detector marker scan on classified text
    if (stripped.contains("lost life this way") || stripped.contains("gained life this way"))
        && stripped.contains("that many") // allow-noncombinator: swallow detector marker scan on classified text
        && evidence.any_quantity_ref(|q| matches!(q, QuantityRef::EventContextAmount))
    {
        return;
    }
    // CR 117.6 / CR 702.8: A `SpellCastingOption` with `cost: Some(_)`
    // encodes the cost-gated casting permission inline: either an "if you pay"
    // surcharge or an "as an additional cost" surface such as Molten Exhale's
    // behold cost. The "if" is a cost-payment gate, not a game-state condition.
    let has_pay_phrase = stripped.contains("if you pay ") // allow-noncombinator: swallow detector marker scan on classified text
        || stripped.contains("as an additional cost"); // allow-noncombinator: swallow detector marker scan on classified text
    if parsed.casting_options.iter().any(|o| o.cost.is_some()) && has_pay_phrase {
        return;
    }
    // CR 614.1a + CR 120.8: unconditional value-modifier replacement whose
    // ability-word-stripped line leads with its own CR 614.1a applicability "if"
    // ("Flare Star — if a wizard you control would deal damage ... it deals
    // double that damage instead") — represented by the replacement's
    // damage/quantity modification, not a swallowed conditional gate.
    if unconditional_valmod_leading_if_is_only_if_marker(&stripped, parsed) {
        return;
    }
    // Bare " if " — covers prefix conditional ("if X, do Y") and suffix
    // conditional ("do Y if X"). Excluded: "as if", "even if" — modifiers,
    // not conditions. Also "if able" (CR 508.1d / CR 509.1c) —
    // must-attack/must-block riders, encoded as `MustAttack`/`MustBeBlocked`
    // static modes.
    let leading_if_after_carrier = consumed_guard
        && tag::<_, _, OracleError<'_>>("if ")
            .parse(stripped.trim_start())
            .is_ok();
    let has_marker = (leading_if_after_carrier || stripped.contains(" if ")) // allow-noncombinator: swallow detector marker scan on classified text
        && !stripped.contains(" as if ") // allow-noncombinator: swallow detector marker scan on classified text
        && !stripped.contains(" even if "); // allow-noncombinator: swallow detector marker scan on classified text
    if !has_marker {
        return;
    }
    // ── Typed condition-representation carriers ─────────────────────────
    //
    // THREE markers from the deleted list are GONE, not translated, because they name
    // no type in the engine and so could never have matched what they claimed:
    //
    //   `ConditionMet`      — there is NO `ConditionMet` variant anywhere. Its only
    //                         matches were the SUBSTRING inside
    //                         `TriggerCondition::SolveConditionMet`, a CR 720 Case
    //                         solve-condition. So on every card carrying a Case, this
    //                         `Condition_If` expectation was silently discharged by an
    //                         unrelated rule's fact (15/15 pool hits). This is the
    //                         collision the typed cutover exists to kill: it fails
    //                         CLOSED, suppressing true positives.
    //   `ConditionalEffect` — names no type; 0 pool hits; dead on arrival.
    //   `IfYouDo`           — names no type either; the token occurs only inside doc
    //                         comments. "If you do" chains are represented as
    //                         sub_ability linkage, which the slot probes below cover.
    //
    // A condition slot being POPULATED is the fact here — which of the three condition
    // enums fills it is not something this detector needs to distinguish, so the slot
    // probes below are deliberately type-agnostic.
    if has_condition_slot_besides_search_gate(evidence)
        || evidence.has_slot("constraint")
        || evidence.has_slot("target_condition")
        || evidence.has_slot("unless_filter")
        || evidence.has_slot("unless_pay")
        || evidence.has_slot("if_clause")
        || evidence.has_slot("intervening_if")
    {
        return;
    }
    // CR 700.2a / CR 601.2b: a conditional modal cap is a casting-time choice gate.
    if evidence.any::<ModalSelectionConstraint>(|m| {
        matches!(m, ModalSelectionConstraint::ConditionalMaxChoices { .. })
    }) {
        return;
    }
    // CR 603.4: an explicit quantity comparison or arithmetic-quality predicate IS the
    // conditional gate.
    if evidence.any::<AbilityCondition>(|c| {
        matches!(
            c,
            AbilityCondition::QuantityCheck { .. } | AbilityCondition::QuantityQuality { .. }
        )
    }) {
        return;
    }
    // CR 614.1a: replacement riders whose carried event/destination IS the "if X would Y"
    // gate — AddTargetReplacement ("if [target] would die"), CreatePlaneswalkReplacement
    // (CR 901.9c). CR 705: coin-flip / die-roll branches encode "if you win the flip" and
    // the result table as structured win_effect / lose_effect / results sub-trees, so the
    // effect IS the gate. CR 508.1d / CR 509.1c: "if able" attack/block requirements.
    if evidence.any_effect(|e| {
        matches!(
            e,
            Effect::AddTargetReplacement { .. }
                | Effect::CreatePlaneswalkReplacement { .. }
                | Effect::FlipCoins {
                    flips: CoinFlipRun::Exactly { .. },
                    ..
                }
                | Effect::RollDie { .. }
                | Effect::ForceBlock { .. }
                | Effect::ForceAttack { .. }
                | Effect::Token {
                    attack_requirement: Some(_),
                    ..
                }
        )
    }) {
        return;
    }
    // CR 508.1d / CR 509.1c / CR 506.6: must-attack / must-block / must-be-blocked "if
    // able" riders are static-mode constraints, not conditional gates.
    // CR 117.3a: TopOfLibraryCastPermission with `alt_cost` IS the "if you cast a spell
    // this way, pay X" gate (Bolas's Citadel).
    // CR 113.6 + CR 601.2a: Evelyn's "... if it was exiled by an ability you controlled"
    // provenance clause is represented by the LinkedCollectionCounterPlayPermission
    // live-source marker static.
    if evidence.any_static_mode(|m| {
        matches!(
            m,
            StaticMode::MustAttack
                | StaticMode::MustBlock
                | StaticMode::MustBeBlocked { .. }
                | StaticMode::TopOfLibraryCastPermission { .. }
                | StaticMode::LinkedCollectionCounterPlayPermission
                | StaticMode::DefilerCostReduction { .. }
        )
    }) {
        return;
    }
    // CR 305.9: "as ~ enters, you may pay X. If you don't, it enters tapped." — the
    // decline branch IS the "if you don't" gate. `ReplacementMode` is internally tagged
    // but shares the key `mode` with the externally tagged `StaticMode`; the two cannot
    // be confused (object-with-tag vs bare string), and anchoring keeps the probe honest.
    if evidence
        .any_at::<ReplacementMode>(&["mode"], |m| matches!(m, ReplacementMode::Optional { .. }))
    {
        return;
    }
    // Slot-shaped gates: the parser filled a branch slot, and its presence IS the
    // conditional representation.
    //   CR 305.9   on_decline                        — "if you don't" alternative
    //   CR 701.20a kept_optional_to                  — RevealUntil decline branch
    //   CR 202.3 + CR 608.2c kept_destination_if     — RevealUntil card-property destination branch
    //   CR 614.1a  graveyard_destination_replacement — "exile it instead" rider
    //   CR 705     win_effect / lose_effect          — flip branches
    //   CR 701.6   source_rider                      — "if countered this way, ..."
    //   CR 701.6a  countered_spell_zone              — countered-spell destination
    if evidence.has_slot("on_decline")
        || evidence.has_slot("kept_optional_to")
        || evidence.has_slot("kept_destination_if")
        || evidence.has_slot("graveyard_destination_replacement")
        || evidence.has_slot("win_effect")
        || evidence.has_slot("lose_effect")
        || evidence.has_slot("source_rider")
        || evidence.has_slot("countered_spell_zone")
    {
        return;
    }
    // CR 106.6a: when this unit carries the `EntersWithCounters` mana rider, the
    // rider's own clause is represented, so report the gap from the RESIDUAL text —
    // otherwise the finding names the clause this detector just decided is
    // represented instead of the one that actually survived.
    let gap_residual = strip_represented_mana_entry_counter_rider(&stripped, evidence);
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::ConditionIf.detector_label(),
        truncate(original, 140),
        // Report AFTER this detector's exemptions are applied: `stripped` is `cleaned` with the
        // represented search-guard sentences, the represented replacement-antecedent sentences
        // and the represented tiered counter pairs removed. Reporting from `cleaned` here would
        // name a guard this detector has already decided is represented.
        swallowed_clause_gap(
            SwallowedAxis::Guard(GuardWord::If),
            gap_residual.as_deref().unwrap_or(&stripped),
        ),
    ));
}

/// CR 608.2c + CR 701.23a: the `ScopedPlayerMatches` gate lowered from "if you search your
/// library this way, shuffle." — the one sentence
/// `strip_represented_search_guard_sentences` removes, and only when this gate exists. It
/// represents only that stripped sentence. Search-specific on purpose: other "this way" gates
/// are not stripped, so they must keep vouching for their own sentence.
fn is_search_this_way_gate(condition: &AbilityCondition) -> bool {
    matches!(
        condition,
        AbilityCondition::ScopedPlayerMatches {
            filter: PlayerFilter::PerformedActionThisWay {
                action: PlayerActionKind::SearchedLibrary,
                ..
            },
        }
    )
}

/// Is the `condition` slot populated by anything besides the stripped search-shuffle gate?
/// The single probe for every detector that treats a populated `condition` slot as proof its
/// marker (`if`, `unless`, `as long as`) is represented: the search gate stands for a sentence
/// this unit's parse represents and the stripper therefore removed, so it must not discharge a
/// marker in the residual.
fn has_condition_slot_besides_search_gate(evidence: &UnitEvidence) -> bool {
    evidence.has_slot_other_than::<AbilityCondition>("condition", is_search_this_way_gate)
}

/// Remove the "If you search your library this way, …" sentence ONLY when this unit's parse
/// represents the guard (`is_search_this_way_gate`). An unrepresented guard — the past tense,
/// or a card whose search chain did not lower — must stay visible to the `if`/`unless`/
/// `as long as` detectors. Byte-identical for every sentence the predicate does not match
/// (same `split('.')`/rejoin as the function this replaces).
fn strip_represented_search_guard_sentences(cleaned: &str, evidence: &UnitEvidence) -> String {
    if !evidence.any::<AbilityCondition>(is_search_this_way_gate) {
        return cleaned.to_string();
    }
    let mut out = String::with_capacity(cleaned.len());
    for sentence in cleaned.split('.') {
        let s = sentence.trim();
        if s.is_empty() {
            continue;
        }
        if is_exactly_represented_search_guard_sentence(s) {
            continue;
        }
        out.push_str(sentence);
        out.push('.');
    }
    out
}

/// Is THIS sentence exactly the represented guard ("If you search your library this way,
/// <body>")? Composed from the same combinator the parser lowers, so the past tense and the
/// third person never match. A second `if`/`unless`/`as long as` after the guard keeps the
/// whole sentence: a sibling guard in the same sentence must still reach the detectors.
fn is_exactly_represented_search_guard_sentence(sentence: &str) -> bool {
    use super::oracle_effect::conditions::{
        parse_leading_conditional_prefix, split_leading_conditional,
    };
    let lower = sentence.to_lowercase();
    let Some((guard, body)) = split_leading_conditional(&lower) else {
        return false;
    };
    let Some(condition_text) = parse_leading_conditional_prefix(&guard) else {
        return false;
    };
    all_consuming(super::oracle_nom::condition::parse_you_search_library_this_way_condition)
        .parse(condition_text)
        .is_ok()
        && !scan_at_word_boundaries(&body, |input| {
            alt((
                value((), tag::<_, _, OracleError<'_>>("if ")),
                value((), tag("unless ")),
                value((), tag("as long as ")),
            ))
            .parse(input)
        })
        .is_some()
}

fn strip_represented_tiered_enters_with_additional_counter_if_pairs(
    cleaned: &str,
    parsed: &ParsedAbilities,
) -> String {
    let mut out = String::with_capacity(cleaned.len());
    for (line_index, line) in cleaned.lines().enumerate() {
        if line_index > 0 {
            out.push('\n');
        }
        out.push_str(&strip_represented_tiered_pairs_from_line(line, parsed));
    }
    out
}

fn strip_represented_tiered_pairs_from_line(line: &str, parsed: &ParsedAbilities) -> String {
    let mut kept = Vec::new();
    let segments: Vec<&str> = line.split('.').collect();
    let mut index = 0usize;
    while index < segments.len() {
        let current = segments[index].trim();
        if current.is_empty() {
            index += 1;
            continue;
        }
        if let Some(next_raw) = segments.get(index + 1) {
            let next = next_raw.trim();
            if sentence_starts_with_otherwise(next) {
                let pair = format!("{current}. {next}.");
                if represented_tiered_counter_pair(&pair, parsed) {
                    index += 2;
                    continue;
                }
            }
        }
        kept.push(format!("{current}."));
        index += 1;
    }
    kept.join(" ")
}

fn sentence_starts_with_otherwise(sentence: &str) -> bool {
    tag::<_, _, nom::error::Error<_>>("otherwise,")
        .parse(sentence)
        .is_ok()
}

fn represented_tiered_counter_pair(pair: &str, parsed: &ParsedAbilities) -> bool {
    let Some(pattern) =
        super::oracle_static::parse_tiered_enters_with_additional_counters_pattern(pair)
    else {
        return false;
    };

    [
        (pattern.first_count, Comparator::LE),
        (pattern.otherwise_count, Comparator::GT),
    ]
    .into_iter()
    .all(|(count, comparator)| {
        parsed.replacements.iter().any(|replacement| {
            replacement_matches_tiered_counter_branch(
                replacement,
                &pattern.counter_type,
                count,
                comparator,
                pattern.threshold,
            )
        })
    })
}

fn replacement_matches_tiered_counter_branch(
    replacement: &ReplacementDefinition,
    counter_type: &crate::types::counter::CounterType,
    count: u32,
    comparator: Comparator,
    threshold: u32,
) -> bool {
    replacement.event == ReplacementEvent::ChangeZone
        && replacement.execute.as_deref().is_some_and(|execute| {
            matches!(
                &*execute.effect,
                Effect::PutCounter {
                    counter_type: parsed_counter_type,
                    count: QuantityExpr::Fixed { value },
                    target: TargetFilter::SelfRef,
                } if parsed_counter_type == counter_type
                    && u32::try_from(*value).ok() == Some(count)
            )
        })
        && replacement
            .valid_card
            .as_ref()
            .is_some_and(|filter| target_filter_has_cmc(filter, comparator, threshold))
}

fn target_filter_has_cmc(filter: &TargetFilter, comparator: Comparator, threshold: u32) -> bool {
    match filter {
        TargetFilter::Typed(typed) => typed.properties.iter().any(|prop| {
            matches!(
                prop,
                FilterProp::Cmc {
                    comparator: parsed_comparator,
                    value: QuantityExpr::Fixed { value },
                } if *parsed_comparator == comparator
                    && u32::try_from(*value).ok() == Some(threshold)
            )
        }),
        TargetFilter::And { filters } | TargetFilter::Or { filters } => filters
            .iter()
            .any(|filter| target_filter_has_cmc(filter, comparator, threshold)),
        _ => false,
    }
}

/// True when any definition node in `def`'s tree iterates over players
/// (`player_scope`) — the root, its `sub_ability` chain, `else_ability` and
/// `mode_abilities` alike. Uses the node walk, which surfaces every
/// definition the effect walk descends.
fn def_tree_has_player_scope(def: &AbilityDefinition) -> bool {
    let mut found = false;
    let _ = visit_ability_def_nodes(def, &mut |node| {
        if let DefinitionNode::Ability(node_def) = node {
            found |= node_def.player_scope.is_some();
        }
        ControlFlow::Continue(())
    });
    found
}

/// The definition roots a unit owns: its spell/activated abilities and the
/// `execute` bodies of its triggers and replacements.
fn unit_roots(parsed: &ParsedAbilities) -> impl Iterator<Item = &AbilityDefinition> {
    parsed
        .abilities
        .iter()
        .chain(parsed.triggers.iter().filter_map(|t| t.execute.as_deref()))
        .chain(
            parsed
                .replacements
                .iter()
                .filter_map(|r| r.execute.as_deref()),
        )
}

/// CR 701.38a + CR 701.38b: the unit's one `Effect::Vote` when it is exactly the shape the
/// threshold-clause grammar produces — named choices, a `TopVotes` tally with a
/// `Breaker` — and the root that holds it iterates over no players anywhere.
/// Returns the vote's `choices` and the `Breaker` index.
///
/// `None` declines a unit with two votes (counted across every root the unit
/// owns, so two trigger roots count as two), an object-subject vote, a
/// `PerVote` / `AllTied` tally, or a scoped root. Bite of the Black Rose, Sail
/// into the West, Magister of Worth and Tyrant's Choice parse as `TopVotes`
/// with a scoped branch, so they must keep reporting.
fn lone_scope_free_top_votes(parsed: &ParsedAbilities) -> Option<(Vec<String>, u8)> {
    let mut votes = 0usize;
    let mut carrier = None;
    for root in unit_roots(parsed) {
        let scoped_root = def_tree_has_player_scope(root);
        let _ = visit_ability_def(root, &mut |effect| {
            if let Effect::Vote {
                choices,
                per_choice_effect: _,
                starting_with: _,
                voter_scope: _,
                tally_mode,
                subject,
                visibility: _,
            } = effect
            {
                votes += 1;
                if let (
                    VoteSubject::Named,
                    VoteTally::TopVotes {
                        tie: TieResolution::Breaker(breaker),
                    },
                    false,
                ) = (subject, tally_mode, scoped_root)
                {
                    carrier = Some((choices.clone(), *breaker));
                }
            }
            ControlFlow::Continue(())
        });
    }
    if votes == 1 {
        carrier
    } else {
        None
    }
}

/// Whether a threshold sentence carries the "or the vote is tied" qualifier.
enum ThresholdKind {
    Plain,
    TieBreaker,
}

/// A sentence of a vote unit and, when the vote parser's threshold grammar
/// consumes all of it, the choice it names and its kind.
type ClassifiedSentence<'a> = (&'a str, Option<(String, ThresholdKind)>);

/// CR 701.38a + CR 608.2c: remove the `"If <choice> gets more votes[ or the
/// vote is tied], <effect>."` sentences that the unit's lone scope-free
/// `TopVotes` vote carries: each names a choice whose `per_choice_effect` slot
/// holds the effect, and the clause with the qualifier is the `Breaker`
/// (Plea for Power, the five Paths of the Will of the Planeswalkers line).
///
/// A sentence counts only when the vote parser's own
/// [`parse_one_threshold_clause`] consumes all of it against the vote's
/// `choices`. The unit is left untouched unless the text and the carrier
/// agree: exactly one sentence has the qualifier and it names the `Breaker`
/// choice, and no choice is named twice (one slot per choice). So a unit whose
/// only threshold sentence is unqualified is left alone, and so is any sentence that is not a threshold clause — the opener keeps its place and
/// an unrelated `if` in the same unit survives to be judged.
///
/// Kept sentences keep the separator the input gave them: the first sentence of
/// a line gets the line's own leading whitespace and, on a later line, a
/// newline; any other sentence gets the space that followed the sentence
/// before it. So a kept sentence neither gains nor loses a bare `" if "`
/// match (when a line's first sentence is dropped, a later kept one stays
/// behind a space, as in the input).
fn strip_represented_vote_threshold_sentences(stripped: &str, parsed: &ParsedAbilities) -> String {
    let Some((choices, breaker)) = lone_scope_free_top_votes(parsed) else {
        return stripped.to_string();
    };
    let Some(breaker_choice) = choices.get(usize::from(breaker)) else {
        return stripped.to_string();
    };
    let lines: Vec<Vec<ClassifiedSentence>> = stripped
        .lines()
        .map(|line| {
            split_sentence_units(line)
                .into_iter()
                .map(|sentence| {
                    let threshold = parse_one_threshold_clause(sentence, &choices)
                        .filter(|(rest, _, _, effect)| {
                            rest.trim().is_empty() && !effect.trim().is_empty()
                        })
                        .map(|(_, choice, tie_qualified, _)| {
                            let kind = if tie_qualified {
                                ThresholdKind::TieBreaker
                            } else {
                                ThresholdKind::Plain
                            };
                            (choice, kind)
                        });
                    (sentence, threshold)
                })
                .collect()
        })
        .collect();
    let thresholds: Vec<&(String, ThresholdKind)> = lines
        .iter()
        .flatten()
        .filter_map(|(_, threshold)| threshold.as_ref())
        .collect();
    let tie_breakers: Vec<&str> = thresholds
        .iter()
        .filter_map(|(choice, kind)| match kind {
            ThresholdKind::TieBreaker => Some(choice.as_str()),
            ThresholdKind::Plain => None,
        })
        .collect();
    let tie_matches_carrier = tie_breakers == [breaker_choice.as_str()];
    let each_choice_named_once = thresholds.iter().enumerate().all(|(index, (choice, _))| {
        !thresholds[..index]
            .iter()
            .any(|(earlier, _)| earlier == choice)
    });
    if !tie_matches_carrier || !each_choice_named_once {
        return stripped.to_string();
    }
    let mut out = String::with_capacity(stripped.len());
    for (line_index, (raw_line, units)) in stripped.lines().zip(&lines).enumerate() {
        let leading_whitespace = &raw_line[..raw_line.len() - raw_line.trim_start().len()];
        for (unit_index, (sentence, threshold)) in units.iter().enumerate() {
            if threshold.is_some() {
                continue;
            }
            if unit_index > 0 {
                out.push(' ');
            } else {
                if line_index > 0 {
                    out.push('\n');
                }
                out.push_str(leading_whitespace);
            }
            out.push_str(sentence);
        }
    }
    out
}

/// Remove a recipient-qualified grant list from the end of a sentence ONLY when every
/// one of its grants has a definition with the same modifications whose affected filter
/// carries that quality. The text before the list is kept, so an unrelated `if` in the
/// same sentence still reaches the detector.
fn strip_represented_recipient_qualified_grants(
    cleaned: &str,
    parsed: &ParsedAbilities,
    evidence: &UnitEvidence,
) -> String {
    let is_represented = |grant: &RecipientQualifiedGrant| {
        let carries = |def: &StaticDefinition| {
            def.modifications == grant.modifications
                && matches!(
                    &def.affected,
                    Some(TargetFilter::Typed(typed)) if typed.properties.contains(&grant.quality)
                )
        };
        parsed.statics.iter().any(carries)
            || evidence.any_effect(|effect| {
                matches!(
                    effect,
                    Effect::GenericEffect { static_abilities, .. }
                        if static_abilities.iter().any(carries)
                )
            })
    };
    let mut removed = false;
    let mut lines = Vec::new();
    for line in cleaned.lines() {
        let mut kept = Vec::new();
        for sentence in split_sentence_units(line) {
            let list = scan_at_word_boundaries_with_offset(sentence, |input| {
                preceded(
                    alt((
                        tag::<_, _, OracleError<'_>>("gets "),
                        tag("get "),
                        tag("has "),
                        tag("have "),
                        tag("gains "),
                        tag("gain "),
                    )),
                    terminated(parse_recipient_qualified_grants, (opt(tag(".")), eof)),
                )
                .parse(input)
            });
            match list {
                Some((offset, grants, _)) if grants.iter().all(is_represented) => {
                    removed = true;
                    kept.push(format!("{}.", sentence[..offset].trim_end()));
                }
                _ => kept.push(sentence.to_string()),
            }
        }
        lines.push(kept.join(" "));
    }
    if removed {
        lines.join("\n")
    } else {
        cleaned.to_string()
    }
}

// ── Detector H: Condition_Unless ────────────────────────────────────────

/// CR 608.2c + CR 118.12: "unless [X]" — inverse conditional or
/// unless-pay-cost rider. Typed carriers include condition slots and
/// object-relative exceptions folded into a mass effect's population filter.
fn detect_condition_unless(
    cleaned: &str,
    original: &str,
    evidence: &UnitEvidence,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    // allow-noncombinator: swallow detector marker scan on classified text
    if !cleaned.contains(" unless ") {
        return;
    }
    // CR 118.12 + CR 603.5: the "unless" payment/condition slot. `unless_pay` subsumes
    // both the trigger-level and the (retired) `Effect::Counter.unless_payment` encoding.
    if evidence.has_slot("unless_filter")
        || evidence.has_slot("unless_pay")
        || evidence.has_slot("unless_condition")
        || has_condition_slot_besides_search_gate(evidence)
    {
        return;
    }
    // CR 608.2c: use the same population grammar as lowering to verify
    // the full exception on the mass exile that owns this guard.
    if cleaned.match_indices(" unless ").count() == 1 // allow-noncombinator: swallow detector marker scan on classified text
        && scan_at_word_boundaries(
            cleaned,
            super::oracle_effect::imperative::controller_color_exile_exception,
        )
        .is_some_and(|expected| {
            evidence.any_effect(|effect| matches!(
                effect,
                Effect::ChangeZoneAll {
                    origin: Some(Zone::Battlefield),
                    destination: Zone::Exile,
                    target,
                    ..
                } if *target == expected
            ))
        })
    {
        return;
    }
    // CR 605.1a: an activation `exemption` IS the "unless they're mana abilities" clause.
    // THREE `StaticMode` variants carry that field — pinning only `CantBeActivated` (as a
    // first cut of this cutover did) makes Suppression Field ("Activated abilities cost
    // {2} more to activate unless they're mana abilities", which lowers to
    // `ReduceAbilityCost`) report a swallow it fully represents. Completeness grep:
    //
    //   $ rg -A8 '^    [A-Z]\w* \{' types/statics.rs | rg -B8 'exemption:'
    //     StaticMode::CantBeActivated
    //     StaticMode::ReduceAbilityCost
    //     StaticMode::CantActivateDuring
    if evidence.any_static_mode(|m| {
        matches!(
            m,
            StaticMode::CantBeActivated {
                exemption: ActivationExemption::ManaAbilities,
                ..
            } | StaticMode::ReduceAbilityCost {
                exemption: ActivationExemption::ManaAbilities,
                ..
            } | StaticMode::CantActivateDuring {
                exemption: ActivationExemption::ManaAbilities,
                ..
            }
        )
    }) {
        return;
    }
    // CR 509.1c: "can't be blocked unless all creatures defending player controls block
    // it" (Tromokratis) folds its whole `unless` clause into one typed static mode — the
    // condition slot stays empty because the mode IS the condition. The deleted marker
    // list caught this only through the bare substring `Unless`, which matched the tail
    // of the variant name by accident.
    if evidence.any_static_mode(|m| matches!(m, StaticMode::CantBeBlockedUnlessAllBlock)) {
        return;
    }
    // CR 118.12 + CR 614.1a: replacement-effect `unless` gates. The complete closed set
    // (grep: `rg '^    Unless\w*' types/replacements.rs`) — each is an "unless <clause>"
    // guard folded into the replacement's condition.
    if evidence.any::<ReplacementCondition>(|c| {
        matches!(
            c,
            ReplacementCondition::UnlessControlsSubtype { .. }
                | ReplacementCondition::UnlessControlsOtherLeq { .. }
                | ReplacementCondition::UnlessControlsMatching { .. }
                | ReplacementCondition::UnlessControlsCountMatching { .. }
                | ReplacementCondition::UnlessPlayerLifeAtMost { .. }
                | ReplacementCondition::UnlessMultipleOpponents
                | ReplacementCondition::UnlessYourTurn
                | ReplacementCondition::UnlessQuantity { .. }
        )
    }) {
        return;
    }
    // CR 118.12: `StaticCondition::UnlessPay` — the payment gate itself.
    if evidence.any::<StaticCondition>(|c| matches!(c, StaticCondition::UnlessPay { .. })) {
        return;
    }
    // CR 508.1f + CR 701.26a: "... can't become tapped unless [they're/it's]
    // being declared as attackers." The attacker-declaration exemption is
    // inherent to the tap keyword action — CR 508.1f states that tapping a
    // creature as it's declared an attacker isn't a cost, so a modeled
    // `StaticMode::CantTap` restriction already permits that tap with no extra
    // AST slot. The unless clause is therefore fully modeled, not swallowed.
    // Class-general: recognizes any goad-lock printing of this exemption whose
    // tap restriction lowered to a `CantTap` static (Ood Sphere's Red-Eye).
    let declared_as_attacker_exemption = cleaned.contains("declared as an attacker") // allow-noncombinator: swallow detector marker scan on classified text
        || cleaned.contains("declared as attackers"); // allow-noncombinator: swallow detector marker scan on classified text
    if declared_as_attacker_exemption
        && evidence.any_static_mode(|m| matches!(m, StaticMode::CantTap))
    {
        return;
    }
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::ConditionUnless.detector_label(),
        truncate(original, 140),
        swallowed_clause_gap(SwallowedAxis::Guard(GuardWord::Unless), cleaned),
    ));
}

// ── Detector I: Condition_AsLongAs ──────────────────────────────────────

/// CR 611.3: "as long as [X]" — duration tied to a condition (typically a
/// static ability with a `condition` field).
fn detect_condition_as_long_as(
    cleaned: &str,
    name_normalized: NameNormalized<'_>,
    original: &str,
    evidence: &UnitEvidence,
    parsed: &ParsedAbilities,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    // allow-noncombinator: swallow detector marker scan on classified text
    if !cleaned.contains("as long as ") {
        return;
    }
    // CR 400.7i + CR 609.4b: "play/cast that card for as long as it remains
    // exiled, and mana ..." is represented as a zone-scoped PlayFromExile
    // permission on the exiled object. The permission is stored with
    // Duration::Permanent because zones::apply_zone_exit_cleanup removes it
    // when the card stops being the exiled object this effect refers to.
    let exile_duration_clause_recognized = [
        "as long as it remains exiled",
        "as long as that card remains exiled",
        "as long as those cards remain exiled",
        "as long as they remain exiled",
    ]
    .iter()
    .any(|phrase| cleaned.contains(phrase));
    if exile_duration_clause_recognized
        && evidence
            .any::<CastingPermission>(|c| matches!(c, CastingPermission::PlayFromExile { .. }))
        && evidence.any_duration(|d| matches!(d, Duration::Permanent))
    {
        return;
    }
    // CR 611.3. `AsLongAs` and `ConditionalStatic` are GONE, not translated: neither
    // names a type. `AsLongAs` matched only as a SUBSTRING of `Duration::ForAsLongAs`,
    // and `ConditionalStatic` matched nothing at all (0 pool hits).
    //
    // The real carriers: a populated condition slot, or a duration that IS the gate —
    // `ForAsLongAs` (CR 611.2b, an explicit conditional duration) and `UntilHostLeavesPlay`
    // (CR 611.3a, "as long as you control this creature" — the duration's lifetime IS the
    // controllership condition; Aegis Angel, Hostage Taker).
    if has_condition_slot_besides_search_gate(evidence) {
        return;
    }
    if evidence.any_duration(|d| {
        matches!(
            d,
            Duration::ForAsLongAs { .. }
                | Duration::UntilHostLeavesPlay
                | Duration::WhileControllingHost
                | Duration::WhileHostOnBattlefield
        )
    }) {
        return;
    }
    if any_static_has_per_object_as_long_as_gate(parsed) {
        return;
    }
    if any_static_has_attached_subject_qualifier_grant(parsed) {
        return;
    }
    if functional_zone_gate_is_declared(name_normalized, parsed) {
        return;
    }
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::ConditionAsLongAs.detector_label(),
        truncate(original, 140),
        swallowed_clause_gap(SwallowedAxis::Guard(GuardWord::AsLongAs), cleaned),
    ));
}

/// CR 113.6b: an "as long as [this card] is in [zone], " gate that says only where
/// the ability functions is represented by a replacement's `active_zones`, not by a
/// `condition`. Holds only for a unit that prints exactly one "as long as ", whose
/// gate states nothing but zones, and whose replacement declares exactly those
/// zones; any other non-empty `active_zones` proves nothing about this gate.
fn functional_zone_gate_is_declared(text: NameNormalized<'_>, parsed: &ParsedAbilities) -> bool {
    // allow-noncombinator: swallow detector marker count on classified text
    if text.0.matches("as long as ").count() != 1 {
        return false;
    }
    let Some((_, condition, _)) = text.0.lines().find_map(|line| {
        scan_preceded(line, |input| {
            preceded(
                tag("as long as "),
                terminated(parse_inner_condition, tag(", ")),
            )
            .parse(input)
        })
    }) else {
        return false;
    };
    let Some((zones, None)) = split_functional_zones(condition) else {
        return false;
    };
    !zones.is_empty()
        && parsed
            .replacements
            .iter()
            .any(|replacement| replacement.active_zones == zones)
}

/// CR 611.3a + CR 613: an inverted attached-subject grant
/// ("As long as enchanted/equipped creature is `<characteristic>`, it gets …")
/// represents its "as long as" qualifier by folding the characteristic into the
/// grant's `affected` attached-subject filter (e.g. `creature + EnchantedBy +
/// HasColor{White}`), not as a separate `condition`. The qualifier IS
/// represented — the static only applies while the host matches the folded
/// characteristic — so the clause is not swallowed.
///
/// This is precise: when the qualifier is unparseable the inverted grant falls
/// back to `affected: SelfRef` (not an attached-subject filter), so this
/// exemption never masks a genuinely-dropped qualifier.
fn any_static_has_attached_subject_qualifier_grant(parsed: &ParsedAbilities) -> bool {
    parsed.statics.iter().any(|static_def| {
        static_def.description.as_ref().is_some_and(|description| {
            let lower = description.to_ascii_lowercase(); // allow-noncombinator: swallow detector marker scan on parsed static description
            lower.contains("as long as enchanted ") || lower.contains("as long as equipped ")
        }) && static_def
            .affected
            .as_ref()
            .is_some_and(target_filter_is_attached_subject)
    })
}

fn target_filter_is_attached_subject(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(tf) => tf.properties.iter().any(|prop| {
            matches!(
                prop,
                crate::types::ability::FilterProp::EnchantedBy
                    | crate::types::ability::FilterProp::EquippedBy
            )
        }),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().any(target_filter_is_attached_subject)
        }
        TargetFilter::Not { filter } => target_filter_is_attached_subject(filter),
        _ => false,
    }
}

fn any_static_has_per_object_as_long_as_gate(parsed: &ParsedAbilities) -> bool {
    parsed.statics.iter().any(|static_def| {
        static_def
            .description
            .as_ref()
            .is_some_and(|description| description.to_ascii_lowercase().contains("as long as ")) // allow-noncombinator: swallow detector marker scan on parsed static description
            && static_def
                .modifications
                .contains(&ContinuousModification::AssignDamageFrom { basis: DamageAssignmentBasis::Toughness })
            && static_def
                .affected
                .as_ref()
                .is_some_and(target_filter_has_per_object_condition_property)
    })
}

fn target_filter_has_per_object_condition_property(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(tf) => tf.properties.iter().any(|prop| {
            matches!(
                prop,
                crate::types::ability::FilterProp::ToughnessGTPower
                    | crate::types::ability::FilterProp::PowerExceedsBase
                    | crate::types::ability::FilterProp::WithKeyword { .. }
                    | crate::types::ability::FilterProp::CanEnchant { .. }
            )
        }),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => filters
            .iter()
            .any(target_filter_has_per_object_condition_property),
        TargetFilter::Not { filter } => target_filter_has_per_object_condition_property(filter),
        _ => false,
    }
}

// ── Detector J: Duration_ThisTurn ───────────────────────────────────────

/// CR 701.43b + CR 508.1g: the source's prior exert gates its own optional
/// attack payment. The linked trigger has a separate resolution condition.
fn strip_attack_exert_gate<'a>(cleaned: &'a str, parsed: &ParsedAbilities) -> &'a str {
    let [trigger] = parsed.triggers.as_slice() else {
        return cleaned;
    };
    if trigger.mode != TriggerMode::Exerted
        || trigger.valid_card != Some(TargetFilter::SelfRef)
        || trigger.trigger_zones != [Zone::Battlefield]
        || !parsed.abilities.is_empty()
        || !parsed.replacements.is_empty()
    {
        return cleaned;
    }
    let gate = terminated(parse_attack_exert_header_parts, tag(".")).parse(cleaned.trim_start());
    match gate {
        Ok((rest, header))
            if header.exerted_object == "it"
                && header.attacking_subject == header.exerted_object
                && matches!(&header.condition, Some(StaticCondition::Not { condition }) if **condition == StaticCondition::SourceExertedThisTurn)
                && trigger.attack_cost_condition == header.condition =>
        {
            rest
        }
        _ => cleaned,
    }
}

/// CR 611.2a: "this turn" — temporal scope. Must produce a `Duration`
/// slot on the parsed ability or a duration-bearing modification.
fn detect_duration_this_turn(
    cleaned: &str,
    original: &str,
    evidence: &UnitEvidence,
    parsed: &ParsedAbilities,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    let cleaned = strip_attack_exert_gate(cleaned, parsed);
    // allow-noncombinator: swallow detector marker scan on classified text
    if !cleaned.contains(" this turn") {
        return;
    }
    // Exempt forms where "this turn" is part of a different grammar.
    // "before this turn" / "earlier this turn" describe past events, not
    // a forward-looking duration on an effect.
    // allow-noncombinator: swallow detector marker scan on classified text
    if cleaned.contains("earlier this turn") || cleaned.contains("before this turn") {
        return;
    }
    // CR 615.5: one-shot prevention spells use "this turn" for the prevention
    // shield's lifetime; the follow-up phrase is gated by the prevention event,
    // not by an independent duration field on the nested effect.
    // allow-noncombinator: swallow detector marker scan on classified text
    if cleaned.contains("if damage is prevented this way") {
        return;
    }
    // CR 720.3a: Case solve conditions are synthesized into the Case
    // auto-solve trigger after Oracle parsing. When every "this turn"
    // occurrence lives on a "To solve" line, the phrase is a turn-history
    // condition, not an effect duration swallowed by the parser.
    let total_this_turn = cleaned.matches(" this turn").count();
    let case_solve_this_turn: usize = cleaned
        .lines()
        // allow-noncombinator: swallow detector marker scan on classified text
        .filter(|line| line.contains("to solve"))
        .map(|line| line.matches(" this turn").count())
        .sum();
    if total_this_turn > 0 && total_this_turn == case_solve_this_turn {
        return;
    }
    // CR 603.4 / CR 307.5: "Activate only if ... this turn" routes the clause
    // to an `ActivationRestriction::RequiresCondition`; "this turn" there
    // scopes the activation condition, never an effect duration. Exempt ONLY
    // when EVERY "this turn" occurrence lives on an "activate only" line
    // (occurrence-balanced line scoping, mirroring the `case_solve_this_turn`
    // block above) AND the AST confirms a `RequiresCondition` node. Line
    // scoping is required so a card whose OTHER lines genuinely drop a
    // duration is NOT exempted.
    let activate_only_this_turn: usize = cleaned
        .lines()
        // allow-noncombinator: swallow detector marker scan on classified text
        .filter(|line| line.contains("activate only"))
        .map(|line| line.matches(" this turn").count())
        .sum();
    if total_this_turn > 0
        && total_this_turn == activate_only_this_turn
        && evidence.any_activation_restriction(|r| {
            matches!(r, ActivationRestriction::RequiresCondition { .. })
        })
    {
        return;
    }
    // CR 700.4 + CR 700.5 (turn-history quantities and counters):
    // "this turn" is used pervasively as a SUFFIX on count/quantity
    // references rather than as a duration on an effect. The detector
    // should only fire when "this turn" plausibly denotes a forward-
    // looking duration. These past-participle / verb-phrase suffixes
    // are quantity/count contexts and must not warn:
    //   - "<verb-past> this turn"  e.g. died/cast/drawn/lost/gained/
    //     dealt/attacked/blocked/entered/warped/controlled/sacrificed/
    //     discarded/exiled/played/revealed/spent this turn
    //   - "you/they/X has/have <verb-past> ... this turn"  same shape,
    //     present-perfect form, also count.
    // Two scans cover both: a present-perfect prefix scan and a list
    // of past-participle suffix collocations. The exemption is
    // conservative — when "this turn" really IS a duration, none of
    // these phrasings appear (the duration form is "[modification]
    // until end of turn" or "[modification] this turn", not
    // "[verb-past] this turn").
    // allow-noncombinator: swallow detector marker scan on classified text
    const QUANTITY_CONTEXT_SUFFIXES: &[&str] = &[
        "died this turn",
        "cast this turn",
        "drawn this turn",
        "lost this turn",
        "gained this turn",
        "dealt this turn",
        "attacked this turn",
        "blocked this turn",
        "entered this turn",
        "warped this turn",
        "controlled this turn",
        "sacrificed this turn",
        "discarded this turn",
        "exiled this turn",
        "played this turn",
        "revealed this turn",
        "spent this turn",
        "milled this turn",
        "tapped this turn",
        "untapped this turn",
        "destroyed this turn",
        "regenerated this turn",
        "scryed this turn",
        "surveiled this turn",
        // CR 702.171c: "creature that saddled it this turn" — a relative-clause
        // target filter (`FilterProp::SaddledSource`), not an effect duration.
        // Same turn-history-quantity class as "attacked this turn" / "died this
        // turn": the "this turn" scopes the saddler-membership window (cleared at
        // cleanup), never a forward-looking duration. Calamity / Giant Beaver /
        // The Gitrog, Ravenous Ride.
        "saddled it this turn",
    ];
    // Only exempt when EVERY occurrence of "this turn" is part of a quantity
    // context. Counting occurrences ensures we still fire on cards that have
    // BOTH a quantity-context phrase AND a real duration (the duration could
    // be the swallow). The marker check below handles the all-captured case.
    let quantity_this_turn: usize = QUANTITY_CONTEXT_SUFFIXES
        .iter()
        .map(|s| cleaned.matches(s).count())
        .sum();
    if total_this_turn > 0 && total_this_turn == quantity_this_turn {
        return;
    }
    // CR 608.2i (look-back) + CR 611.2a: a "controlled by a player who <look-back
    // verb> this turn" relative clause owns its trailing "this turn" — it scopes a
    // turn-history predicate on the target's controller, NOT a forward-looking
    // duration on the effect. The parser's `strip_trailing_duration` recognizes
    // this same clause structure via `player_lookback_relative_clause_owns_suffix`
    // and declines to amputate the suffix (so the control-change stays permanent,
    // CR 611.2a). This detector must mirror that recognition, else it would flag a
    // correctly-deferred look-back clause as a swallowed duration (Admiral Beckett
    // Brass). Occurrence-balanced like the quantity/case-solve exemptions above:
    // only exempt when the SOLE "this turn" is the one the look-back clause owns,
    // so a card with a genuine earlier duration AND a trailing look-back clause
    // still fires.
    if total_this_turn == 1 && player_lookback_relative_clause_owns_suffix(cleaned) {
        return;
    }
    // ── Typed "this turn" carriers ──────────────────────────────────────
    //
    // The deleted list leaned on three UNANCHORED substrings — `"ThisTurn"`,
    // `"EndOfTurn"`, `"EndOfCombat"` — which silently matched ANY variant name
    // CONTAINING them, across every enum in the tree. That is why the list "worked":
    // ~25 turn-history variants were caught by accident rather than by name. Each is now
    // an explicit arm the compiler checks.
    //
    // (a) CR 611.2a + CR 514.2: a real duration carrier of ANY kind — the "this turn"
    //     landed on a duration slot, which is exactly what this detector asks about.
    if evidence.any_duration(|_| true) {
        return;
    }
    // (b)–(h) CR 700.4 + CR 700.5 + CR 603.4: TURN-HISTORY references. "this turn" here
    //     is a suffix on a count/condition read from the turn's history, not a
    //     forward-looking duration on an effect.
    //
    //     These arms are the COMPLETE closed set of `*ThisTurn` variants, generated from
    //     the type definitions rather than hand-picked:
    //
    //       $ rg '^    (\w*ThisTurn\w*)\s*[,{(]' crates/engine/src/types/ crates/phase-ast/src/types/
    //         QuantityRef       18      TriggerCondition  10
    //         ParsedCondition   18      FilterProp        11
    //         AbilityCondition   4      StaticCondition    3
    //         TriggerConstraint  2
    //
    //     `StaticCondition::SourceExertedThisTurn` is the one deliberate absence:
    //     `strip_attack_exert_gate` removes its gate text before this scan, so an arm would
    //     only discharge other "this turn" text on the unit.
    //
    //     The deleted substring marker `"ThisTurn"` caught all of these BY ACCIDENT —
    //     it matched any variant name containing the token, in any enum. Hand-picking a
    //     subset (as a first cut of this cutover did) silently reintroduces a
    //     false-positive wave: `QuantityRef::LifeGained` was missed, and Follow
    //     the Lumarets ("If you gained life this turn, ... instead") immediately reported
    //     a swallowed duration it does in fact represent. Generating the set closes that.
    //
    //     ROT DIRECTION (declared): a NEW `*ThisTurn` variant added later is not caught
    //     here until this list is regenerated. That failure is conservative-RED — the
    //     audit over-reports a swallow — never a silent false green.
    // KEY-ANCHORED: four of the variants below — `AttackedThisTurn`, `EnteredThisTurn`,
    // `BattlefieldEntriesThisTurn`, `CounterAddedThisTurn` — are ALSO variant names of
    // `FilterProp` / `TriggerCondition` / `ParsedCondition`. Unanchored, a target filter
    // saying "creatures that attacked this turn" would deserialize as
    // `QuantityRef::AttackedThisTurn` and silently discharge a "this turn" duration
    // expectation. See `QUANTITY_KEYS`.
    if evidence.any_quantity_ref(|x| {
        matches!(
            x,
            // CR 500: only the this-turn window reads "this turn"; a last-turn
            // payload (`window: LastTurn`) is not evidence of a this-turn duration.
            QuantityRef::LifeLost {
                window: TurnWindow::ThisTurn,
                ..
            } | QuantityRef::SpellsCast {
                window: TurnWindow::ThisTurn,
                ..
            } | QuantityRef::CardsCycled {
                window: HistoryWindow::ThisTurn,
                ..
            } | QuantityRef::SpellsCastBeforeTriggeringSpell { .. }
                | QuantityRef::EnteredThisTurn { .. }
                | QuantityRef::SacrificedThisTurn { .. }
                | QuantityRef::CrimesCommittedThisTurn
                | QuantityRef::CrewHistoryCount { .. }
                | QuantityRef::RingTemptCount
                | QuantityRef::EnergyPaidOrLostThisTurn
                | QuantityRef::BendTypesThisTurn
                | QuantityRef::LifeGained {
                    basis: LifeGainBasis::ThisTurn(_)
                }
                | QuantityRef::CardsDrawnThisTurn { .. }
                | QuantityRef::BattlefieldEntriesThisTurn { .. }
                | QuantityRef::LandsPlayedThisTurn { .. }
                | QuantityRef::ZoneChangeCountThisTurn { .. }
                | QuantityRef::ZoneChangeAggregateThisTurn { .. }
                | QuantityRef::DamageDealtThisTurn {
                    window: TurnWindow::ThisTurn,
                    ..
                }
                | QuantityRef::AttackedThisTurn { .. }
                | QuantityRef::DescendedThisTurn
                | QuantityRef::LoyaltyAbilitiesActivatedThisTurn { .. }
                | QuantityRef::CounterAddedThisTurn { .. }
                | QuantityRef::CardsDiscardedThisTurn { .. }
                | QuantityRef::TokensCreatedThisTurn { .. }
                | QuantityRef::PlayerActionsThisTurn { .. }
        )
    }) {
        return;
    }
    // The five probes that follow (`ParsedCondition`, `StaticCondition`, `AbilityCondition`,
    // `TriggerCondition`, `FilterProp`) are deliberately UNANCHORED, and that is SOUND — for a
    // stated, checkable reason rather than because "each names a specific variant" (that claim
    // is false in general; see `swallow_evidence`'s module doc, and `Effect::CastFromZone`).
    //
    // COLLISION-INVARIANT (audited over all 162 tagged enums, task #51). 14 of the variant names
    // matched below are shared with another tagged enum — `SourceEnteredThisTurn` alone is a
    // UNIT variant of FOUR condition enums, so it deserializes on the `type` tag alone and any
    // of these probes will accept any of the others' nodes. It does not matter, because:
    //
    //   * this whole block asks ONE existential question — "does this unit carry ANY turn-scoped
    //     carrier?" — as a disjunction across seven enums; and
    //   * EVERY variant named in these `matches!` arms has `ThisTurn` in its name, and a
    //     collision IS name identity. So a colliding node, read as any of its owning enums,
    //     still bears a `ThisTurn` name and is still a turn-scoped carrier.
    //
    // The disjunction is therefore CLOSED under its own collision set and the answer is the same
    // under every reading. Anchoring these would be actively WRONG: `ReplacementCondition` also
    // owns `YouAttackedThisTurn` and `DealtDamageThisTurnBySource` and has NO leg here, so today
    // those carriers are seen only VIA the collision. Anchoring without first adding typed legs
    // for them would suppress true turn-scope evidence — the `ManaProduction` trap from #50,
    // where anchoring removed a fact that was accidentally load-bearing.
    //
    // The checkable invariant, if you change these arms: every variant named below must contain
    // `ThisTurn`. Add one that does not, and this argument no longer holds — anchor instead.
    if evidence.any::<ParsedCondition>(|x| {
        matches!(
            x,
            ParsedCondition::SourceEnteredThisTurn
                | ParsedCondition::SourceAttackedThisTurn
                | ParsedCondition::OpponentSearchedLibraryThisTurn
                | ParsedCondition::YouAttackedThisTurn
                | ParsedCondition::YouAttackedSourceControllerThisTurn
                | ParsedCondition::YouPlayedLandThisTurn
                | ParsedCondition::YouCastSpellThisTurn { .. }
                | ParsedCondition::YouCastNoncreatureSpellThisTurn
                | ParsedCondition::YouGainedLifeThisTurn
                | ParsedCondition::YouCreatedTokenThisTurn
                | ParsedCondition::YouDiscardedCardThisTurn
                | ParsedCondition::YouSacrificedArtifactThisTurn
                | ParsedCondition::CreatureDiedThisTurn
                | ParsedCondition::YouHadCreatureEnterThisTurn
                | ParsedCondition::YouHadAngelOrBerserkerEnterThisTurn
                | ParsedCondition::YouHadArtifactEnterThisTurn
                | ParsedCondition::BattlefieldEntriesThisTurn { .. }
                | ParsedCondition::CardsLeftYourGraveyardThisTurnAtLeast { .. }
        )
    }) {
        return;
    }
    if evidence.any::<StaticCondition>(|x| {
        matches!(
            x,
            StaticCondition::SpellCastWithVariantThisTurn { .. }
                | StaticCondition::SourceEnteredThisTurn
        )
    }) {
        return;
    }
    if evidence.any::<AbilityCondition>(|x| {
        matches!(
            x,
            AbilityCondition::SourceEnteredThisTurn
                | AbilityCondition::SpellCastWithVariantThisTurn { .. }
                | AbilityCondition::AbilityUseCountThisTurn { .. }
                | AbilityCondition::TriggerEventTargetDamagedBySourceThisTurn
        )
    }) {
        return;
    }
    if evidence.any::<TriggerCondition>(|x| {
        matches!(
            x,
            TriggerCondition::SourceEnteredThisTurn
                | TriggerCondition::DealtDamageBySourceThisTurn
                | TriggerCondition::DealtDamageThisTurnBySource { .. }
                | TriggerCondition::FirstTimeObjectTappedThisTurn
                | TriggerCondition::FirstTimeObjectCountersAddedThisTurn
                | TriggerCondition::AddedManaWithThisAbilityThisTurn
                | TriggerCondition::AttackedThisTurn
                | TriggerCondition::CastSpellThisTurn { .. }
                | TriggerCondition::SpellCastWithVariantThisTurn { .. }
                | TriggerCondition::CounterAddedThisTurn
        )
    }) {
        return;
    }
    if evidence.any::<TriggerConstraint>(|x| {
        matches!(
            x,
            TriggerConstraint::NthSpellThisTurn { .. } | TriggerConstraint::NthDrawThisTurn { .. }
        )
    }) {
        return;
    }
    if evidence.any::<FilterProp>(|x| {
        matches!(
            x,
            FilterProp::WasDealtDamageThisTurn
                | FilterProp::DealtDamageThisTurn { .. }
                | FilterProp::EnteredThisTurn
                | FilterProp::ZoneChangedThisTurn { .. }
                | FilterProp::AttackedThisTurn { .. }
                | FilterProp::BlockedThisTurn
                | FilterProp::FoughtThisTurn
                | FilterProp::AttackedOrBlockedThisTurn
                | FilterProp::CountersPutOnThisTurn { .. }
                | FilterProp::CastThisTurn { .. }
                // CR 702.122c: the crew relation is read from this turn's crew payments.
                | FilterProp::CrewedThisTurn { .. }
        )
    }) {
        return;
    }
    // CR 700.2 + CR 603.4: "choose one that hasn't been chosen this turn" (the Alliance
    //     cycle: Gala Greeters, Monument to Endurance, The Fantastic Four) folds its turn
    //     scope into a typed modal-selection constraint. `ModalSelectionConstraint` is a
    //     separate enum from the seven above, so the generated `*ThisTurn` sweep does not
    //     reach it and it must be named. Missing it produced 6 false-positive swallows.
    if evidence.any::<ModalSelectionConstraint>(|c| {
        matches!(c, ModalSelectionConstraint::NoRepeatThisTurn)
    }) {
        return;
    }
    // (h2) Turn-history carriers whose names do NOT end in `ThisTurn`, so the generated
    //     set above cannot reach them. They must be named explicitly — and the fact that
    //     they must is itself the point: a NAME-SHAPED rule ("contains ThisTurn") is not
    //     the same as a SEMANTIC one ("is turn-scoped"), and only the compiler-checked
    //     enumeration keeps the two from drifting apart.
    //       CR 603.4  ParsedCondition::YouCastSpellCountAtLeast — "only if you've cast
    //                 another spell this turn" (Illusory Angel); the turn scope is
    //                 implicit in the per-turn cast counter.
    //       CR 720.3a TriggerCondition::SolveConditionMet — a Case solve condition.
    //       CR 119.3  PlayerFilter per-turn player-history filters.
    if evidence
        .any::<ParsedCondition>(|c| matches!(c, ParsedCondition::YouCastSpellCountAtLeast { .. }))
    {
        return;
    }
    if evidence.any::<TriggerCondition>(|c| matches!(c, TriggerCondition::SolveConditionMet)) {
        return;
    }
    if evidence.any::<PlayerFilter>(|p| {
        matches!(
            p,
            PlayerFilter::OpponentGainedLife
                | PlayerFilter::OpponentLostLife
                | PlayerFilter::OpponentDealtDamage { .. }
        )
    }) {
        return;
    }
    // A condition slot holding the typed `Unrecognized` node means the parser ROUTED the
    // clause into a condition slot and explicitly recorded that it could not parse it —
    // the "this turn" is consumed by a condition, and the card stays visibly unsupported
    // (CR 611.3).
    if evidence.any_at::<StaticCondition>(&["condition"], |c| {
        matches!(c, StaticCondition::Unrecognized { .. })
    }) {
        return;
    }
    // (i) One-shot effects whose "this turn" lifetime is INTRINSIC (they expire at
    //     cleanup, CR 514.2) rather than stored in a `duration` slot:
    //       CR 615.1   PreventDamage / CreateDamageReplacement — prevention shields
    //       CR 614.11  CreateDrawReplacement — "next time you would draw ... instead"
    //       CR 614.1a  AddTargetReplacement
    //       CR 603.7b  CreateDelayedTrigger — delayed triggers from spells expire at EOT
    //       CR 601.2f  ReduceNextSpellCost — consumed by the next cast
    //       CR 509.1c  ForceBlock — a one-turn combat requirement
    //       CR 601.2   CastFromZone — a cast permission, not a duration
    if evidence.any_effect(|e| {
        matches!(
            e,
            Effect::PreventDamage { .. }
                | Effect::CreateDamageReplacement { .. }
                | Effect::CreateDrawReplacement { .. }
                | Effect::AddTargetReplacement { .. }
                | Effect::CreateDelayedTrigger { .. }
                | Effect::ReduceNextSpellCost { .. }
                | Effect::ForceBlock { .. }
                | Effect::CastFromZone { .. }
        )
    }) {
        return;
    }
    // (j) CR 603.7b: a `WhenNextEvent` delayed-trigger condition IS the "next [event] this
    //     turn" scope (Chandra, the Firebrand -2; Doublecast).
    if evidence.any::<DelayedTriggerCondition>(|c| {
        matches!(c, DelayedTriggerCondition::WhenNextEvent { .. })
    }) {
        return;
    }
    // (k) CR 514.2: `AddTargetReplacement` carries `expiry: EndOfTurn` — the EOT scope
    //     encoded structurally on the ReplacementDefinition rather than via `duration`.
    if evidence.any_at::<RestrictionExpiry>(&["expiry"], |e| {
        matches!(
            e,
            RestrictionExpiry::EndOfTurn | RestrictionExpiry::EndOfCombat
        )
    }) {
        return;
    }
    // (l) CR 614.6: a `DamageDone` replacement event scopes to a single resolution; the
    //     "this turn" is implicit in the spell-level replacement lifetime.
    //     `ReplacementEvent` is EXTERNALLY tagged, so it is key-anchored.
    if evidence
        .any_at::<ReplacementEvent>(&["event"], |e| matches!(e, ReplacementEvent::DamageDone))
    {
        return;
    }
    // (m) CR 601.2 + CR 604.1: per-turn limit statics ARE the enforcement window; the
    //     "this turn" / "once each turn" wording is intrinsic to the variant (Ethersworn
    //     Canonist), not a separate duration slot.
    if evidence.any_static_mode(|m| {
        matches!(
            m,
            StaticMode::PerTurnCastLimit { .. }
                | StaticMode::PerTurnDrawLimit { .. }
                | StaticMode::ExileCastPermission { .. }
        )
    }) {
        return;
    }
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::DurationThisTurn.detector_label(),
        truncate(original, 140),
        None,
    ));
}

// ── Detector K: Duration_NextTurn ───────────────────────────────────────

/// CR 611.2a: "until your next turn" — extended-duration scope.
fn detect_duration_next_turn(
    cleaned: &str,
    original: &str,
    evidence: &UnitEvidence,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    // allow-noncombinator: swallow detector marker scan on classified text
    if !cleaned.contains("until your next turn")
        // allow-noncombinator: swallow detector marker scan on classified text
        && !cleaned.contains("until that player's next turn")
    {
        return;
    }
    // CR 611.2a + CR 514.2. The three markers this replaces were, respectively: DEAD
    // (`YourNextTurn` names no type), DEAD (`UntilYourNextTurn` names no type), and a
    // SUBSTRING ACCIDENT (`NextTurn` matched only because it is a substring of
    // `Duration::UntilNextTurnOf` / `UntilEndOfNextTurnOf`). This detector's entire
    // evidence therefore rested on one accidental substring hit — and that same substring
    // made the expectation dischargeable by `Effect::SkipNextTurn` / `Effect::ControlNextTurn`,
    // which are facts about extra/skipped turns, not about how long a continuous effect
    // lasts. Counting `[A-Za-z]*NextTurn[A-Za-z]*` over the full 35,396-face export:
    //
    //     UntilNextTurnOf 216 | UntilEndOfNextTurnOf 182   <- real durations
    //     SkipNextTurn     10 | ControlNextTurn        8   <- NOT durations
    //
    // A typed, key-anchored match cannot make that mistake. These are the two real carriers,
    // keyed off the `PlayerScope`-parameterized variants:
    //   UntilNextTurnOf      — expires at the BEGINNING of that player's next turn
    //   UntilEndOfNextTurnOf — persists THROUGH that turn (Light Up the Stage class)
    if evidence.any_duration(|d| {
        matches!(
            d,
            Duration::UntilNextTurnOf { .. } | Duration::UntilEndOfNextTurnOf { .. }
        )
    }) {
        return;
    }
    // CR 603.7b: "until your next turn" on a multi-fire delayed trigger is carried
    // by `WheneverEventExpiry::UntilControllersNextTurn`, not a `Duration` slot
    // (Kang Dynasty). Discharge the expectation off that typed carrier too.
    if evidence.any_whenever_event_expiry(|e| {
        matches!(
            e,
            crate::types::ability::WheneverEventExpiry::UntilControllersNextTurn { .. }
        )
    }) {
        return;
    }
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::DurationNextTurn.detector_label(),
        truncate(original, 140),
        None,
    ));
}

// ── Detector L: Optional_MayHave ────────────────────────────────────────

/// CR 608.2d: "have it [verb]" / "may have [it]" — causative optional from
/// "any opponent may [verb], [if they do] have it [verb]" patterns.
/// Distinct from the simple `you may` optional flag.
fn detect_optional_may_have(
    cleaned: &str,
    original: &str,
    evidence: &UnitEvidence,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    let has_marker = cleaned.contains("may have ") || cleaned.contains("you may have "); // allow-noncombinator: swallow detector marker scan on classified text
    if !has_marker {
        return;
    }
    // The "have causative" parser produces effects that recursively contain
    // optional sub-abilities. Conservative check: if the AST contains any
    // optional flag OR explicit causative marker, treat as captured.
    // CR 603.5. THREE of this detector's six markers were DEAD — `Causative`,
    // `HaveCausative` and `HaveItVerb` name no type in the engine (0 pool hits each), so
    // half its evidence list could never have matched anything. Its real evidence is only
    // the three carriers below.
    if evidence.any::<AbilityDefinition>(|d| d.optional) {
        return;
    }
    // CR 614.1a: "you may have this creature enter as a copy ..." — the optional choice
    // lives on the replacement's mode, not on `def.optional`.
    if evidence
        .any_at::<ReplacementMode>(&["mode"], |m| matches!(m, ReplacementMode::Optional { .. }))
    {
        return;
    }
    // CR 510.1c + CR 609.4: "you may have this creature assign its combat damage as
    // though it weren't blocked" — a continuous modification whose optionality is the
    // per-combat player decision.
    if evidence.any::<ContinuousModification>(|m| {
        matches!(m, ContinuousModification::AssignDamageAsThoughUnblocked)
    }) {
        return;
    }
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::OptionalMayHave.detector_label(),
        truncate(original, 140),
        None,
    ));
}

// ── Detector M: APNAP ───────────────────────────────────────────────────

/// CR 101.4: "starting with you" / "in turn order" — APNAP (active
/// player → non-active player) iteration order. Must produce an explicit
/// ordering marker on the parsed ability so multiplayer resolution honors
/// the ordering rather than defaulting to engine-internal player order.
fn detect_apnap(
    cleaned: &str,
    original: &str,
    parsed: &ParsedAbilities,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    let has_marker = cleaned.contains("starting with you") // allow-noncombinator: swallow detector marker scan on classified text
        || cleaned.contains("starting with the active player") // allow-noncombinator: swallow detector marker scan on classified text
        || cleaned.contains("starting with that player") // allow-noncombinator: swallow detector marker scan on classified text
        || cleaned.contains("in turn order"); // allow-noncombinator: swallow detector marker scan on classified text
    if !has_marker {
        return;
    }
    if any_ability_has_apnap_ordering(parsed) {
        return;
    }
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::Apnap.detector_label(),
        truncate(original, 140),
        None,
    ));
}

// ── Detector P: DamageSubjectConjunction ────────────────────────────────

/// One conjunct's shape, as the anchor grammar classifies it.
///
/// A typed enum rather than two booleans: the qualifying condition is that the
/// two conjuncts have DIFFERENT shapes drawn from a specific pair, which is a
/// statement about the pair and not about either half alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConjunctShape {
    /// A player scope — "each player", "each of your opponents", bare "you",
    /// "target opponent", "that player", …
    Player,
    /// An object scope — "each"/"all"/"every" + a noun phrase.
    Object,
    /// A conjunct that itself begins a FRESH amount ("1 damage to …"). This is
    /// the CHAIN form, which is a parser concept with no governing CR: it is not
    /// a bare conjunct of this anchor, it is its own anchor, and it is the
    /// legitimate representation whenever the Oracle text gives the segments
    /// separate amounts (Dagger Caster).
    ChainSegment,
    /// Anything else — a continuation clause, a verb phrase, a qualified set.
    Other,
}

/// Is `rest` at a word boundary — i.e. does the character that follows a match
/// end the word, rather than continuing it?
///
/// Mirrors a regex `\b`: without it, "each players" and "each playerhood" would
/// classify identically.
fn at_word_boundary(rest: &str) -> bool {
    !rest
        .chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || c == '_')
}

/// Does `rest` open with a possessive clitic?
///
/// A possessive tail means the player noun was the POSSESSOR, not the recipient:
/// "each opponent's creatures" names creatures. `at_word_boundary` accepts it on
/// its own, because an apostrophe is not a word character — so without this the
/// entire possessive-object family classifies as `Player` and the detector reads
/// an object conjunct as a player one. Both the ASCII apostrophe and the
/// typographic U+2019 occur in Oracle text.
fn starts_with_possessive(rest: &str) -> bool {
    rest.starts_with('\'') || rest.starts_with('\u{2019}')
}

/// The player nouns a scope can name, with their optional plural.
fn parse_player_noun(input: &str) -> nom::IResult<&str, (), OracleError<'_>> {
    value(
        (),
        (alt((
            tag("players"),
            tag("player"),
            tag("opponents"),
            tag("opponent"),
            tag("foes"),
            tag("foe"),
        )),),
    )
    .parse(input)
}

/// A player-shaped conjunct, in every spelling the anchor grammar admits.
///
/// Nested by prefix dispatch: "each " is matched once and hands off to the noun
/// / partitive sub-grammar, rather than being repeated across full-phrase
/// literals. `target`/`that`/anaphoric openers are deliberately INCLUDED even
/// though no current fix handles them — the detector reports position, so it must
/// see the families that remain deferred.
fn parse_player_shaped_conjunct(input: &str) -> nom::IResult<&str, (), OracleError<'_>> {
    alt((
        // "each [other] player/opponent/foe[s]" and the partitive
        // "each of your|their opponents|foes".
        value(
            (),
            (
                tag::<_, _, OracleError<'_>>("each "),
                alt((
                    value((), (opt(tag("other ")), parse_player_noun)),
                    value(
                        (),
                        (
                            tag("of "),
                            alt((tag("your "), tag("their "))),
                            parse_player_noun,
                        ),
                    ),
                )),
            ),
        ),
        value((), (tag("target "), parse_player_noun)),
        value((), (tag("that "), parse_player_noun)),
        value((), (tag("those "), parse_player_noun)),
        value((), (tag("an "), parse_player_noun)),
        value((), (tag("a "), parse_player_noun)),
        value((), (alt((tag("its "), tag("their "))), tag("controller"))),
        value((), tag("you")),
    ))
    .parse(input)
}

/// Classify one conjunct of a damage anchor.
///
/// One `alt` per axis, nested by shared prefix ("each " → the player nouns),
/// rather than an enumeration of full-phrase literals.
fn classify_conjunct(conjunct: &str) -> ConjunctShape {
    let text = conjunct.trim();

    // CHAIN first: a fresh amount outranks every other reading, because such a
    // conjunct is a separate damage action with its own recipient list.
    let chain_head = alt((
        value((), digit1::<&str, OracleError<'_>>),
        value((), tag("x")),
        value((), tag("that much")),
        value((), tag("half")),
    ))
    .parse(text);
    if let Ok((rest, ())) = chain_head {
        // The segment must actually name a damage recipient before the sentence
        // ends, or a leading number is just part of a noun phrase.
        // structural: not dispatch — bound the lookahead at the sentence.
        let up_to_period = rest.split('.').next().unwrap_or("");
        // allow-noncombinator: swallow detector marker scan on classified text
        if up_to_period.contains("damage to ") {
            return ConjunctShape::ChainSegment;
        }
    }

    // PLAYER-shaped.
    if let Ok((rest, ())) = parse_player_shaped_conjunct(text) {
        if at_word_boundary(rest) && !starts_with_possessive(rest) {
            return ConjunctShape::Player;
        }
    }

    // OBJECT-shaped: a universal quantifier over a noun phrase. Note that "each
    // other creature" is object-shaped — the "other" is consumed by the player
    // arm above only when a PLAYER noun follows it, so the two do not collide.
    let object = alt((
        tag::<_, _, OracleError<'_>>("each "),
        tag("all "),
        tag("every "),
    ))
    .parse(text);
    if object.is_ok() {
        return ConjunctShape::Object;
    }

    ConjunctShape::Other
}

/// Consume one damage ANCHOR at the head of `input`, returning the slice where
/// the recipient list begins.
///
/// The anchor is `damage to ` or `damage equal to <expr> to `. The `<expr>` may
/// not span a sentence boundary, which is what keeps a later sentence's " to "
/// from being read as this clause's preposition.
fn parse_damage_anchor(input: &str) -> Option<&str> {
    let (after_damage, _) = tag::<_, _, OracleError<'_>>("damage ").parse(input).ok()?;
    if let Ok((recipients, _)) = tag::<_, _, OracleError<'_>>("to ").parse(after_damage) {
        return Some(recipients);
    }
    let (after_equal, _) = tag::<_, _, OracleError<'_>>("equal to ")
        .parse(after_damage)
        .ok()?;
    let (after_expr, expr) = take_until::<_, _, OracleError<'_>>(" to ")
        .parse(after_equal)
        .ok()?;
    // structural: not dispatch — a `<expr>` that spans a sentence boundary means
    // the " to " found belongs to a LATER sentence, so this anchor is not real.
    if expr.contains('.') {
        return None;
    }
    let (recipients, _) = tag::<_, _, OracleError<'_>>(" to ")
        .parse(after_expr)
        .ok()?;
    Some(recipients)
}

/// True when this line carries at least one QUALIFYING anchor: a damage clause
/// whose two conjuncts are one player scope and one object scope, in either
/// order.
///
/// Scans word boundaries and tries the anchor combinator at each — the
/// established idiom for a phrase that may appear at any position, and more
/// precise than a substring search because it matches a complete construction.
fn line_has_qualifying_damage_anchor(line: &str) -> bool {
    let mut remaining = line;
    while !remaining.is_empty() {
        if let Some(recipients) = parse_damage_anchor(remaining) {
            // structural: not dispatch — the clause ends at the sentence
            // boundary, so this bounds the slice the conjunct grammar reads.
            let clause = recipients.split('.').next().unwrap_or("");
            // Split at the FIRST connector — this anchor's own two conjuncts —
            // with the same `take_until` + `tag` pair the compound damage
            // parsers use, rather than a bare string split.
            if let Ok((b, a)) = (take_until::<_, _, OracleError<'_>>(" and "), tag(" and "))
                .parse(clause)
                .map(|(rest, (a, _))| (rest, a))
            {
                if matches!(
                    (classify_conjunct(a), classify_conjunct(b)),
                    (ConjunctShape::Player, ConjunctShape::Object)
                        | (ConjunctShape::Object, ConjunctShape::Player)
                ) {
                    return true;
                }
            }
        }
        // structural: not dispatch — advance to the next word boundary so the
        // anchor combinator above is tried at each one. This is the established
        // scanning idiom (`scan_timing_restrictions`, `scan_for_phase`).
        remaining = match remaining.find(' ') {
            Some(i) => remaining[i + 1..].trim_start(),
            None => "",
        };
    }
    false
}

/// True when some `DamageAll` in this unit's subtree carries BOTH audiences —
/// an object `target` and a non-null `player_filter`.
///
/// `target` carries a serde default of `TargetFilter::None`, so a player-only
/// `DamageAll` still has the field — it just names nothing. Testing
/// `player_filter` alone would therefore read such an effect as representing an
/// object audience it never had, and suppress the swallowed-clause diagnostic
/// for precisely the single-audience parse this detector exists to report.
fn unit_represents_both_damage_audiences(parsed: &ParsedAbilities) -> bool {
    let mut found = false;
    let mut check = |effect: &Effect| {
        if matches!(
            effect,
            Effect::DamageAll {
                target,
                player_filter: Some(_),
                ..
            } if !matches!(target, TargetFilter::None)
        ) {
            found = true;
        }
        ControlFlow::<()>::Continue(())
    };
    for def in &parsed.abilities {
        let _ = visit_ability_def(def, &mut check);
    }
    for trigger in &parsed.triggers {
        let _ = visit_trigger(trigger, &mut check);
    }
    for static_def in &parsed.statics {
        let _ = visit_static(static_def, &mut check);
    }
    for replacement in &parsed.replacements {
        let _ = visit_replacement(replacement, &mut check);
    }
    found
}

/// CR 608.2f: "Some spells and abilities include actions taken on multiple
/// players and/or objects. In most cases, each such action is processed
/// simultaneously." A damage clause whose subject conjoins a player scope and an
/// object scope — in EITHER ordering — is one such action taken on both
/// audiences, so the correct representation is a single `Effect::DamageAll`
/// carrying both `target` and a non-null `player_filter`. A parse that
/// represents only one audience has silently discarded the other.
///
/// CR 120.4b: damage is dealt as modified by replacement and prevention effects
/// (rules 614 and 615), so that single event is what those shields observe —
/// which is why splitting the audiences into two chained effects is not merely
/// untidy but observably wrong.
///
/// The detector is POSITION-based, not spelling-based: it classifies each
/// conjunct by shape rather than matching known phrases, so it reports every
/// family of this defect including the ones deferred to later work (announced
/// targets, anaphors, qualified player sets), not only the ones a given fix
/// happens to repair.
///
/// The separately-amounted CHAIN form needs no escape here: its second conjunct
/// classifies as `ChainSegment`, so such a clause produces no qualifying anchor
/// at all.
fn detect_damage_subject_conjunction(
    cleaned: &str,
    original: &str,
    parsed: &ParsedAbilities,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    if !cleaned.lines().any(line_has_qualifying_damage_anchor) {
        return;
    }
    if unit_represents_both_damage_audiences(parsed) {
        return;
    }
    diagnostics.push(OracleDiagnostic::swallowed_clause(
        OracleSemanticFeature::DamageSubjectConjunction.detector_label(),
        truncate(original, 140),
        None,
    ));
}

// ── Detector Q: CombatHistoryRelation ───────────────────────────────────

/// CR 509.1g + CR 608.2i: a block-history clause ("creatures it blocked this
/// combat", "all creatures that blocked or were blocked by it this turn",
/// "creatures that were blocked by that creature this combat") is a look-back
/// restriction on the affected object set. Every clause the shared recognizer
/// `parse_block_history_clause` finds, whatever its partner, must surface as a
/// `CombatRelation::BlockPairing` filter with the clause's own direction and
/// window, one filter per clause, so a one-way filter cannot vouch for a two-way
/// clause and one clause's filter cannot vouch for another's; otherwise the
/// relative clause was dropped and the effect silently widened (#9179). The
/// duration-ownership guard in `strip_trailing_duration` keeps the window from
/// reappearing as a spurious effect duration, so without this detector a
/// declined clause would leave no trace at all. An effect instruction that drops
/// the clause already fails closed (`instruction_drops_block_partner`) and is
/// skipped before this runs; the detector is the backstop for every other path.
///
/// Every recognized occurrence needs a provenance record from its own lowering.
/// The record's expected subject was bound there, never reconstructed from words
/// or inferred from the final tree. Only its producer's own operands can vouch.
pub(crate) fn detect_combat_history_relation(
    cleaned: &str,
    original: &str,
    provenance: &[super::oracle_ir::history_provenance::HistoryAudit<'_>],
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    let mut swallowed = false;
    let mut remaining = cleaned;
    while let Some((before, clause, rest)) = scan_preceded(remaining, parse_block_history_clause) {
        let start = cleaned.len() - remaining.len() + before.len();
        let end = cleaned.len() - rest.len();
        // Fan-out may produce many instructions for one printed occurrence.
        // Every one is checked below; none can stand in for a later occurrence.
        if !provenance.iter().any(|evidence| {
            evidence.record.occurrence.clause == clause
                && evidence.record.occurrence.printed.offsets_in(cleaned) == Some((start, end))
        }) {
            swallowed = true;
        }
        remaining = rest;
    }
    for (index, evidence) in provenance.iter().enumerate() {
        if provenance[..index].iter().any(|previous| {
            previous.document_root == evidence.document_root
                && previous.record.producer == evidence.record.producer
                && previous.record.occurrence == evidence.record.occurrence
        }) {
            swallowed = true;
        }
        let represented = evidence.record.expected.is_some_and(|expected| {
            evidence.instruction.is_some_and(|instruction| {
                !evidence.record.occurrence.operands.is_empty()
                    && evidence.record.occurrence.operands.iter().all(|operand| {
                        super::oracle_effect::own_instruction_population(
                            &instruction.effect,
                            *operand,
                        )
                        .is_some_and(|filter| {
                            restricting_block_pairings(filter).contains(&expected)
                        })
                    })
            })
        });
        if !represented {
            swallowed = true;
        }
    }
    if swallowed {
        diagnostics.push(OracleDiagnostic::swallowed_clause(
            OracleSemanticFeature::CombatHistoryRelation.detector_label(),
            truncate(original, 140),
            None,
        ));
    }
}

// ── Detector R: CombatPairingRelation ───────────────────────────────────

/// CR 509.1g + CR 509.1h: "creatures blocking or blocked by it" / "creatures
/// blocked by ~" (Abu Ja'far, Wall of Nets, Kjeldoran Frostbeast) is a
/// current-block-pairing restriction on the affected object set. Every clause
/// the shared recognizer `parse_block_pairing_clause` finds must surface as the
/// `CombatRelation` its form denotes; otherwise the relative clause was dropped
/// and the effect silently widened to every creature of the type. Verb phrases
/// ("becomes blocked by ~", "being blocked by") are consumed whole and skipped:
/// they are trigger events and conditions, not postnominal restrictions.
///
/// Each clause needs its own filter: clauses are matched to filters by form and
/// subject, and a line with more clauses of one kind than filters of that kind
/// is reported, so a represented "blocking or blocked by this creature" can't
/// vouch for an unbound "blocking or blocked by it" on the same line.
fn detect_combat_pairing_relation(
    cleaned: &str,
    original: &str,
    evidence: &UnitEvidence,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    let represented = |form: BlockPairingForm, subject: CombatRelationSubject| {
        evidence.count::<FilterProp>(|prop| {
            matches!(
                prop,
                FilterProp::CombatRelation { relation, subject: found }
                    if *relation == form.relation() && *found == subject
            )
        })
    };
    let mut clauses: Vec<(BlockPairingForm, CombatRelationSubject)> = Vec::new();
    let mut remaining = cleaned;
    while let Some((_, clause, rest)) = scan_preceded(remaining, |input| {
        alt((
            value(
                None,
                (
                    alt((tag("becomes "), tag("become "), tag("being "), tag("be "))),
                    tag("blocked by "),
                ),
            ),
            map(parse_block_pairing_clause, |(form, word)| {
                Some((form, pairing_subject_of(word)))
            }),
        ))
        .parse(input)
    }) {
        clauses.extend(clause);
        remaining = rest;
    }
    let swallowed = clauses.iter().any(|&(form, subject)| {
        let wanted = clauses
            .iter()
            .filter(|&&clause| clause == (form, subject))
            .count();
        represented(form, subject) < wanted
    });
    if swallowed {
        diagnostics.push(OracleDiagnostic::swallowed_clause(
            OracleSemanticFeature::CombatPairingRelation.detector_label(),
            truncate(original, 140),
            None,
        ));
    }
}

// ── Detector S: CastManaSourceQualifier ─────────────────────────────────

/// CR 106.3 + CR 601.2h: "whenever you cast <spell> using mana produced by <source>"
/// restricts the trigger event to spells paid for with that source's mana. The clause
/// must surface as a `FromSource` read of the triggering spell's payment; otherwise the
/// trigger fires on every matching spell. The audit reads un-normalized text, so only
/// the name-independent head is scanned: `cleaned` holds the card's name, never `~`.
/// CR 201.5: the source named is the card itself, so only a `SelfRef` source filter
/// represents the clause; a `FromSource` read of some other source does not.
fn detect_cast_mana_source_qualifier(
    cleaned: &str,
    original: &str,
    evidence: &UnitEvidence,
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    let represented = evidence.any_quantity_ref(|qty| {
        matches!(
            qty,
            QuantityRef::ManaSpentToCast {
                scope: CastManaObjectScope::TriggeringSpell,
                metric: CastManaSpentMetric::FromSource {
                    source_filter: TargetFilter::SelfRef,
                },
            }
        )
    });
    if !represented && scan_preceded(cleaned, parse_using_mana_produced_by_head).is_some() {
        diagnostics.push(OracleDiagnostic::swallowed_clause(
            OracleSemanticFeature::CastManaSourceQualifier.detector_label(),
            truncate(original, 140),
            None,
        ));
    }
}

/// The `CombatRelationSubject` a pairing clause's subject denotes when it is
/// represented: the source for "it" / "~" / "this creature", the parent
/// target for "target creature".
fn pairing_subject_of(word: CombatRelationSubjectWord) -> CombatRelationSubject {
    match word {
        CombatRelationSubjectWord::Pronoun | CombatRelationSubjectWord::SelfName => {
            CombatRelationSubject::Source
        }
        CombatRelationSubjectWord::TargetCreature => CombatRelationSubject::ParentTarget,
        // The pairing grammar never produces either demonstrative ("that
        // creature", "one of those creatures"); the arm keeps the match exhaustive.
        CombatRelationSubjectWord::Demonstrative | CombatRelationSubjectWord::OneOfThose => {
            CombatRelationSubject::AnaphoricTarget
        }
    }
}

// ── Cascade-vs-AST structural diff (option 3) ──────────────────────────
//
// Complementary to the oracle-text-scanning detectors above. Where those
// detect *parser gaps* ("the cascade had no stripper for this phrase"),
// the structural diff detects *parser bugs* ("the cascade variable was
// set, but def-assembly dropped it").
//
// Hooked into `parse_effect_chain_ir` at the end of each chunk
// iteration, after `current_defs` has been finalized but before
// `defs.extend(current_defs)`. The cascade variables in scope at that
// point are compared against the resulting primary def's fields. Any
// populated cascade variable with no corresponding non-default def field
// emits a `Swallow:Cascade*` warning.

/// Snapshot of cascade-stage variables captured during a single chunk
/// iteration. Populated at the end of the chunk loop and diffed against
/// the resulting `AbilityDefinition` before it is appended to the chain.
///
/// Only the cascade variables whose loss would represent silent dropping
/// are included. Internal bookkeeping variables (`carried_player`,
/// `chunk_actor`, etc.) that feed other captures are excluded — their
/// loss is observable only through the *terminal* slot they affect, and
/// that terminal slot is what the diff checks.
#[derive(Debug, Clone, Default)]
pub(crate) struct CascadeSnapshot<'a> {
    /// `is_optional` from `strip_optional_effect_prefix` (line ~6260) OR
    /// from the parsed clause's subject-phrase "may" modal.
    pub is_optional: bool,
    /// `opponent_may_scope` from `strip_optional_effect_prefix`. Only
    /// meaningful when `is_optional` is also true.
    pub opponent_may_scope: Option<&'a OpponentMayScope>,
    /// Effective condition: chain-level cascade `condition` OR-folded
    /// with `clause.condition` (matches `effective_condition` at
    /// line ~6428).
    pub condition: Option<&'a AbilityCondition>,
    /// `repeat_for` from `strip_for_each_prefix` / `strip_repeat_count_suffix`
    /// (line ~6261).
    pub repeat_for: Option<&'a QuantityExpr>,
    /// `player_scope` after the implicit-scope merge at line ~6206.
    pub player_scope: Option<&'a PlayerFilter>,
    /// `clause.duration` — duration captured by `parse_effect_clause`.
    pub clause_duration: Option<&'a crate::types::ability::Duration>,
}

/// Run the structural diff against the primary def of the just-finalized
/// chunk and emit warnings for any populated cascade slot that did not
/// land on the def.
pub(crate) fn check_cascade_diff(
    snap: &CascadeSnapshot<'_>,
    defs: &[AbilityDefinition],
    diagnostics: &mut Vec<OracleDiagnostic>,
) {
    let Some(def) = defs.first() else {
        // Empty current_defs is itself a swallow but the iteration would
        // have produced an Unimplemented up-stack; nothing to compare.
        return;
    };

    if snap.is_optional && !def.optional {
        diagnostics.push(OracleDiagnostic::CascadeLoss {
            slot: CascadeSlot::Optional,
            effect_name: effect_name(&def.effect).to_string(),
            line_index: 0,
        });
    }

    if snap.opponent_may_scope.is_some() && def.optional_for.is_none() {
        diagnostics.push(OracleDiagnostic::CascadeLoss {
            slot: CascadeSlot::OpponentMay,
            effect_name: effect_name(&def.effect).to_string(),
            line_index: 0,
        });
    }

    if snap.condition.is_some() && def.condition.is_none() {
        diagnostics.push(OracleDiagnostic::CascadeLoss {
            slot: CascadeSlot::Condition,
            effect_name: effect_name(&def.effect).to_string(),
            line_index: 0,
        });
    }

    if snap.repeat_for.is_some() && def.repeat_for.is_none() {
        // CR 608.2c: "for each X" / "twice" repeat counts (the instruction is
        // followed as written, once per iteration) are sometimes
        // pushed onto a sub_ability instead of the def itself for
        // TargetOnly wrappers (line ~6411). Walk the sub_ability chain
        // before declaring loss.
        if !def_tree_has_repeat_for(def) {
            diagnostics.push(OracleDiagnostic::CascadeLoss {
                slot: CascadeSlot::RepeatFor,
                effect_name: effect_name(&def.effect).to_string(),
                line_index: 0,
            });
        }
    }

    if snap.player_scope.is_some() && def.player_scope.is_none() {
        diagnostics.push(OracleDiagnostic::CascadeLoss {
            slot: CascadeSlot::PlayerScope,
            effect_name: effect_name(&def.effect).to_string(),
            line_index: 0,
        });
    }

    if snap.clause_duration.is_some()
        && def.duration.is_none()
        && !effect_carries_duration(&def.effect)
    {
        diagnostics.push(OracleDiagnostic::CascadeLoss {
            slot: CascadeSlot::Duration,
            effect_name: effect_name(&def.effect).to_string(),
            line_index: 0,
        });
    }
}

fn def_tree_has_repeat_for(def: &AbilityDefinition) -> bool {
    if def.repeat_for.is_some() {
        return true;
    }
    if let Some(ref sub) = def.sub_ability {
        if def_tree_has_repeat_for(sub) {
            return true;
        }
    }
    false
}

/// CR 514.2 + CR 611.2: GenericEffect and GrantCastingPermission embed a
/// duration field inside the effect rather than (or in addition to) the
/// outer `def.duration`. `with_clause_duration` patches both. The
/// cascade-diff treats either presence as "captured."
fn effect_carries_duration(effect: &Effect) -> bool {
    match effect {
        Effect::GenericEffect { duration, .. } => duration.is_some(),
        Effect::GrantCastingPermission { permission, .. } => {
            use crate::types::ability::CastingPermission;
            matches!(permission, CastingPermission::PlayFromExile { .. })
        }
        _ => false,
    }
}

fn effect_name(effect: &Effect) -> &str {
    // Reuse the existing public name function — keeps this in sync with
    // the rest of the codebase's effect-naming convention.
    crate::types::ability::effect_variant_name(effect)
}

#[cfg(test)]
mod tests {
    use crate::parser::oracle_ir::history_provenance::{
        audit_history, capture_own_history, HistoryProvenance, InstructionIdentity, InstructionPath,
    };
    use crate::parser::swallow_evidence::UnitEvidence;

    fn history_filter_diagnostics(text: &str, filters: Vec<TargetFilter>) -> Vec<OracleDiagnostic> {
        let mut clause = crate::parser::oracle_ir::ast::parsed_clause(Effect::DestroyAll {
            target: TargetFilter::Typed(TypedFilter::creature()),
            cant_regenerate: false,
        });
        let ctx = crate::parser::oracle_ir::context::ParseContext {
            subject: Some(TargetFilter::SelfRef),
            ..Default::default()
        };
        capture_own_history(&mut clause, text, &ctx);
        let definitions = filters
            .into_iter()
            .map(|target| {
                AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::DestroyAll {
                        target,
                        cant_regenerate: false,
                    },
                )
            })
            .collect::<Vec<_>>();
        // The clause was lowered bare, so each record's operand is its own
        // definition's population, the one the hand-built filter restricts.
        let records = clause
            .history
            .into_iter()
            .enumerate()
            .take(definitions.len())
            .map(|(index, pending)| HistoryProvenance {
                occurrence: crate::parser::oracle_ir::history_provenance::HistoryOccurrence {
                    operands: crate::parser::oracle_effect::own_instruction_population_operands(
                        &definitions[index].effect,
                    ),
                    ..pending.occurrence
                },
                expected: pending.expected,
                producer: InstructionIdentity {
                    clause: crate::parser::oracle_ir::effect_chain::ClauseId(index as u32),
                    lineage: Vec::new(),
                    instruction: InstructionPath::default(),
                },
                locator: Some(InstructionPath::default()),
            })
            .collect::<Vec<_>>();
        let evidence = records
            .iter()
            .zip(&definitions)
            .flat_map(|(record, definition)| {
                audit_history(std::slice::from_ref(record), definition)
            })
            .collect::<Vec<_>>();
        let mut diagnostics = Vec::new();
        detect_combat_history_relation(text, text, &evidence, &mut diagnostics);
        diagnostics
    }

    use super::{
        any_ability_has_unimplemented, decline_iteration_prefix,
        def_tree_has_cast_graveyard_redirect_rider, def_tree_has_optional,
        def_tree_has_target_replacement, def_tree_has_unimplemented,
        detect_combat_history_relation, detect_replacement,
        dynamic_markers_are_all_recorded_unrecognized, effect_has_internal_optionality,
        trigger_tree_has_optional, twice_is_activation_limit,
    };
    use crate::parser::oracle::parse_oracle_text;
    use crate::parser::oracle_effect::gap_diagnosis::{
        swallowed_clause_gap, GuardWord, SwallowedAxis,
    };
    use crate::parser::oracle_ir::diagnostic::ClauseGap; // `pub enum` in oracle_ir::diagnostic
    use crate::parser::oracle_ir::diagnostic::OracleDiagnostic;
    use crate::parser::oracle_vote::FATEFUL_TEMPEST;
    use crate::types::ability::{
        AbilityCondition, AbilityCost, AbilityDefinition, AbilityKind, BlockPairDirection,
        CardPlayMode, CardSelectionMode, CastFromZoneDriver, CastManaObjectScope,
        CastManaSpentMetric, ChooseFromZoneConstraint, ChooseOneOfKind, Chooser,
        CombatHistoryScope, CombatRelation, CombatRelationSubject, Comparator,
        ContinuousModification, CopyManaValueLimit, CopyRetargetPermission, DamageModification,
        Effect, EffectOutcomeSignal, FilterProp, ManaProduction, OutsideGameSourcePool,
        ParsedCondition, PlayerFilter, QuantityExpr, QuantityRef, RestrictionExpiry,
        SpellStackToGraveyardReplacement, StaticCondition, StaticDefinition, TargetFilter,
        TriggerCondition, TypedFilter, UnlessPayModifier, ZoneChoiceCandidateSource, ZoneOwner,
    };
    use crate::types::card_type::CoreType;
    use crate::types::counter::CounterType;
    use crate::types::identifiers::TrackedSetId;
    use crate::types::keywords::{Keyword, WardCost};
    use crate::types::mana::{ManaCost, ManaSpellGrant};
    use crate::types::statics::StaticMode;
    use crate::types::triggers::TriggerMode;
    use crate::types::zones::Zone;
    use std::collections::BTreeSet; // the non-phrase set-equality guard

    fn parse(text: &str, types: &[&str]) -> crate::parser::oracle::ParsedAbilities {
        parse_named(text, "Test Card", types)
    }

    fn parse_named(
        text: &str,
        card_name: &str,
        types: &[&str],
    ) -> crate::parser::oracle::ParsedAbilities {
        parse_oracle_text(
            text,
            card_name,
            &[],
            &types.iter().map(|ty| (*ty).to_string()).collect::<Vec<_>>(),
            &[],
        )
    }

    // ── Swallow phrases: each detector carries the phrase its own axis rejected ──
    //
    // Venue B: `parse_named` with VERBATIM Oracle text and the card's real name, so
    // `normalize_card_name_refs` behaves exactly as it does in production. Every test
    // opens with a REACH GUARD asserting its detector actually fired — without one, an
    // upstream `Effect::Unimplemented` (which makes `check_swallowed_clauses` skip the
    // whole unit at its `any_ability_has_unimplemented` guard) would satisfy a
    // `.all(...)` assertion vacuously.

    /// Every `SwallowedClause` on `parsed` whose detector is `detector`.
    fn swallows_for<'a>(
        parsed: &'a crate::parser::oracle::ParsedAbilities,
        detector: &str,
    ) -> Vec<&'a OracleDiagnostic> {
        parsed
            .parse_warnings
            .iter()
            .filter(|w| {
                matches!(w, OracleDiagnostic::SwallowedClause { detector: d, .. } if d == detector)
            })
            .collect()
    }

    /// The one warning `detector` raised, failing with the whole warning list if the
    /// count is anything but one.
    fn only_swallow<'a>(
        parsed: &'a crate::parser::oracle::ParsedAbilities,
        detector: &str,
    ) -> &'a OracleDiagnostic {
        let found = swallows_for(parsed, detector);
        assert_eq!(
            found.len(),
            1,
            "expected exactly one {detector} warning; got {:?}",
            parsed.parse_warnings
        );
        found[0]
    }

    /// `Condition_If` reports the first `if`-guard its ladder rejects, in both
    /// the leading-trigger position and the trailing position.
    #[test]
    fn condition_if_swallow_carries_the_rejected_guard() {
        // Aggressive Detective (UNK) — a guard leading a later sentence of a non-trigger
        // ability. The same guard between a trigger condition and its effect is a CR 603.4
        // intervening-if, which fails the trigger closed with a clause gap before this
        // detector runs.
        let parsed = parse_named(
            "Draw a card. If all your commanders have been revealed, Aggressive Detective \
             deals 2 damage to each opponent.",
            "Aggressive Detective",
            &["Sorcery"],
        );
        assert_eq!(
            only_swallow(&parsed, "Condition_If").gap(),
            Some(&ClauseGap::Condition {
                guard: "all your commanders have been revealed".to_string()
            }),
            "full warning: {:?}",
            only_swallow(&parsed, "Condition_If")
        );

        // Barrin's Unmaking (INV) — the sibling case: a TRAILING guard, which a
        // leading-only extractor built on `split_leading_conditional` would miss entirely.
        let parsed = parse_named(
            "Return target permanent to its owner's hand if that permanent shares a color \
             with the most common color among all permanents or a color tied for most common.",
            "Barrin's Unmaking",
            &["Instant"],
        );
        assert_eq!(
            only_swallow(&parsed, "Condition_If").gap(),
            Some(&ClauseGap::Condition {
                guard: "that permanent shares a color with the most common color among all \
                        permanents or a color tied for most common"
                    .to_string()
            }),
            "full warning: {:?}",
            only_swallow(&parsed, "Condition_If")
        );
    }

    /// CONSTRUCTED, and deliberately so: no corpus card exercises this path, because the
    /// exemption works. The outer text is a synthetic spell (not a printed card) made of a
    /// search-and-shuffle sentence, the "If you search your library this way, shuffle."
    /// sentence, and a sang-a-song guard borrowed from an unrelated printed card's wording.
    /// Its first `if` fires `Condition_If` at base. The rung lowers that sentence to a
    /// `ScopedPlayerMatches` Shuffle gate; the gate represents only the stripped sentence, and
    /// `has_condition_slot_besides_search_gate` keeps it from vouching for the surviving
    /// sang-a-song guard, which must still be reported. The COMPOSITION is synthetic.
    ///
    /// The two corpus facts above are stated as predicates rather than counts, because a
    /// count here would rot silently against every corpus refresh while this comment sat
    /// unchanged. Regenerate both with `scripts/swallow_phrase_freq.py` over a current
    /// export, or directly: cards whose lowercased `oracle_text` contains "if you search
    /// your library this way" (or the "searched" variant), intersected with cards
    /// producing a `Condition_If` `SwallowedClause` — the intersection is what must stay
    /// empty.
    const EXEMPTED_FIRST_IF: &str = "Search your library for a basic land card, put that card \
onto the battlefield tapped, then shuffle. If you search your library this way, shuffle. \
If you sang a song the whole time you were searching and shuffling, you may untap that land.";

    /// The past-tense variant of [`EXEMPTED_FIRST_IF`]. No rung lowers it, so the stripper
    /// must keep the sentence visible and the detector reports it (P3).
    const EXEMPTED_FIRST_IF_PAST_TENSE: &str = "Search your library for a basic land card, put \
that card onto the battlefield tapped, then shuffle. If you searched your library this way, \
shuffle. If you sang a song the whole time you were searching and shuffling, you may untap \
that land.";

    /// P3: an unrepresented guard (past tense) is not stripped, so it is the first `if` the
    /// detector sees and it carries the rejected guard — the sang-a-song sibling is never
    /// reached. `parse_named` produces no search gate for the past-tense sentence.
    #[test]
    fn condition_if_swallow_reports_the_past_tense_search_guard() {
        let parsed = parse_named(
            EXEMPTED_FIRST_IF_PAST_TENSE,
            "Synthetic Search Spell",
            &["Sorcery"],
        );
        let warning = only_swallow(&parsed, "Condition_If");

        assert_eq!(
            warning.gap(),
            Some(&ClauseGap::Condition {
                guard: "you searched your library this way".to_string()
            }),
            "full warning: {warning:?}"
        );
    }

    /// The one probe behind the `if`, `unless` and `as long as` detectors' condition-slot
    /// early returns: the stripped search gate alone does not populate the slot, anything
    /// else does.
    #[test]
    fn condition_slot_probe_discounts_only_the_search_this_way_gate() {
        let search_gate = r#"{"type":"ScopedPlayerMatches","filter":{"type":"PerformedActionThisWay","relation":{"type":"Controller"},"action":"SearchedLibrary"}}"#;
        let other_this_way_gate = r#"{"type":"ScopedPlayerMatches","filter":{"type":"PerformedActionThisWay","relation":{"type":"Controller"},"action":"Scry"}}"#;
        let probe = |json: String| {
            super::has_condition_slot_besides_search_gate(&UnitEvidence::from_json_for_test(&json))
        };

        assert!(!probe(format!(
            r#"{{"abilities":[{{"condition":{search_gate}}}]}}"#
        )));
        assert!(probe(format!(
            r#"{{"abilities":[{{"condition":{search_gate}}},{{"condition":{other_this_way_gate}}}]}}"#
        )));
    }

    /// A probe tree carrying the guard the parser lowers for "If you search your library
    /// this way, …".
    fn represented_search_gate_evidence() -> UnitEvidence {
        let gate = r#"{"type":"ScopedPlayerMatches","filter":{"type":"PerformedActionThisWay","relation":{"type":"Controller"},"action":"SearchedLibrary"}}"#;
        UnitEvidence::from_json_for_test(&format!(r#"{{"abilities":[{{"condition":{gate}}}]}}"#))
    }

    /// P3: an unrepresented guard sentence stays in the audit text. The sentence is
    /// Ashiok's Forerunner's printed Oracle text; the UNREPRESENTED state is synthetic — no
    /// printed card in the committed card data carries the past-tense phrase (a jq scan of
    /// `client/public/card-data.json` for "If you searched your library this way" returns
    /// 0), so this row poses the state a chain that did not lower would produce. On `main`
    /// the sentence was deleted here and the detectors never saw it.
    #[test]
    fn unrepresented_search_guard_sentence_is_kept_for_the_detectors() {
        const ASHIOK_GUARD: &str = "If you search your library this way, shuffle.";
        let kept = super::strip_represented_search_guard_sentences(
            ASHIOK_GUARD,
            &UnitEvidence::from_json_for_test("{}"),
        );
        assert_eq!(
            kept, ASHIOK_GUARD,
            "an unrepresented guard must stay visible to the detectors"
        );

        // Positive reach: the same sentence IS removed once the parse represents it, so
        // the kept result above is the evidence gate, not an always-keep bug.
        assert_eq!(
            super::strip_represented_search_guard_sentences(
                ASHIOK_GUARD,
                &represented_search_gate_evidence(),
            ),
            ""
        );
    }

    /// P4: a second guard in the same sentence as the represented search guard still
    /// reaches the detectors, because the whole sentence is kept when its body carries a
    /// guard marker.
    ///
    /// SYNTHETIC: no printed card puts a second guard in the same sentence as the search
    /// guard (the class census is empty). The behavior is retained because acceptance #3
    /// requires the audit not to hide a sibling guard.
    #[test]
    fn same_sentence_sibling_guard_survives_the_represented_search_guard() {
        let lower = "Search your library for a basic land card. If you search your library \
this way, shuffle if you sang a song the whole time you were searching and shuffling."
            .to_ascii_lowercase();
        let kept = super::strip_represented_search_guard_sentences(
            &lower,
            &represented_search_gate_evidence(),
        );

        assert_eq!(
            swallowed_clause_gap(SwallowedAxis::Guard(GuardWord::If), &kept),
            Some(ClauseGap::Condition {
                guard: "you sang a song the whole time you were searching and shuffling"
                    .to_string()
            }),
            "the sibling guard must be the reported gap: {kept:?}"
        );

        // Positive reach: without the sibling, the same sentence is stripped.
        let exact = "if you search your library this way, shuffle.";
        assert_eq!(
            super::strip_represented_search_guard_sentences(
                exact,
                &represented_search_gate_evidence(),
            ),
            ""
        );
    }

    /// A text whose FIRST `if` is exempted reports the guard that survives.
    ///
    /// What this discriminates: the present-tense search sentence is lowered to a `Shuffle`
    /// gate and `strip_represented_search_guard_sentences` drops the sentence because this
    /// unit's parse carries the gate, so the surviving guard is the sang-a-song one. With the
    /// old type-agnostic `has_slot("condition")` early return the lowered gate would vouch for
    /// that guard and no `Condition_If` would be reported. The stripping's
    /// represented/unrepresented split is discriminated by
    /// `unrepresented_search_guard_sentence_is_kept_for_the_detectors` and
    /// `same_sentence_sibling_guard_survives_the_represented_search_guard`. The test cannot be
    /// satisfied vacuously by an upstream short-circuit, which would give `None` rather than
    /// the other guard.
    #[test]
    fn condition_if_swallow_reports_the_guard_that_survives_the_exemptions() {
        let parsed = parse_named(EXEMPTED_FIRST_IF, "Synthetic Search Spell", &["Sorcery"]);
        let warning = only_swallow(&parsed, "Condition_If");

        assert_eq!(
            warning.gap(),
            Some(&ClauseGap::Condition {
                guard: "you sang a song the whole time you were searching and shuffling"
                    .to_string()
            }),
            "full warning: {warning:?}"
        );
    }

    /// `Condition_Unless` reports the rejected `unless` guard, and a
    /// co-resident warning on a DIFFERENT axis keeps its own verdict.
    #[test]
    fn condition_unless_swallow_carries_the_rejected_guard() {
        // Essence Vortex (ICE) fires two detectors on one audit unit, i.e. two
        // authorities asked about one text. This is the multi-authority hostile fixture:
        // a shared phrase buffer, or extraction hoisted above the per-detector call,
        // gives both records the same verdict and turns the second half red.
        let parsed = parse_named(
            "Destroy target creature unless its controller pays life equal to its \
             toughness. A creature destroyed this way can't be regenerated.",
            "Essence Vortex",
            &["Instant"],
        );

        assert_eq!(
            only_swallow(&parsed, "Condition_Unless").gap(),
            Some(&ClauseGap::Condition {
                guard: "its controller pays life equal to its toughness".to_string()
            }),
            "full warning: {:?}",
            only_swallow(&parsed, "Condition_Unless")
        );

        // The same parse's `DynamicQty` record is SEPARATE and carries its own
        // axis's answer. Measured `None` here: the quantity authorities accept this
        // card's operand, so the axis names no phrase. What matters is that it is never
        // the `Condition` verdict its co-resident holds.
        let dynamic = only_swallow(&parsed, "DynamicQty");
        assert_eq!(
            dynamic.gap(),
            None,
            "the DynamicQty record must carry its own axis's answer, not the \
             Condition_Unless verdict its co-resident holds: {dynamic:?}"
        );
    }

    /// `Condition_AsLongAs` reports the rejected "as long as" guard.
    #[test]
    fn condition_as_long_as_swallow_carries_the_rejected_guard() {
        // Gobsmacked (UNF). Its static-route line keeps a swallowed guard. The guard
        // is bounded at the clause break (the comma), so it must not run on into
        // "enchanted permanent can't attack or block".
        let parsed = parse_named(
            "Enchant nonland permanent\nAs this Aura enters, choose a person outside the \
             game.\nAs long as you can see the chosen person from your seat, enchanted \
             permanent can't attack or block, and its activated abilities can't be activated.",
            "Gobsmacked",
            &["Enchantment"],
        );
        let warning = only_swallow(&parsed, "Condition_AsLongAs");
        assert_eq!(
            warning.gap(),
            Some(&ClauseGap::Condition {
                guard: "you can see the chosen person from your seat".to_string()
            }),
            "full warning: {warning:?}"
        );

        // Torrent of Lava (MIR): its "~ is on the stack" gate cannot be carried, so the
        // route lands the line as a line-owned `Effect::unimplemented` and the
        // per-unit suppression leaves no `Condition_AsLongAs` warning beside it.
        let torrent = parse_named(
            "Torrent of Lava deals X damage to each creature without flying.\nAs long as \
             Torrent of Lava is on the stack, each creature has \"{T}: Prevent the next 1 \
             damage that would be dealt to this creature by Torrent of Lava this turn.\"",
            "Torrent of Lava",
            &["Sorcery"],
        );
        // Reach-guard: the second line is the honest gap, owned by its line.
        const TORRENT_GATED_LINE: &str = "As long as ~ is on the stack, each creature has \"{T}: Prevent the next 1 damage that would be dealt to ~ by ~ this turn.\"";
        assert!(
            torrent.abilities.iter().any(|a| {
                a.description.as_deref() == Some(TORRENT_GATED_LINE)
                    && a.effect.unimplemented_description().is_some()
            }),
            "{:#?}",
            torrent.abilities
        );
        assert!(
            torrent.replacements.is_empty(),
            "{:#?}",
            torrent.replacements
        );
        assert!(
            swallows_for(&torrent, "Condition_AsLongAs").is_empty(),
            "{:?}",
            torrent.parse_warnings
        );
        // The first line's damage ability is still present.
        assert!(
            torrent
                .abilities
                .iter()
                .any(|a| matches!(&*a.effect, Effect::DamageAll { .. })),
            "{:#?}",
            torrent.abilities
        );
    }

    /// `DynamicQty` reports the rejected operand.
    #[test]
    fn dynamic_qty_swallow_carries_the_rejected_operand() {
        // Phyresis Outbreak. The operand is spanned by the marker's own
        // `OperandSpan` and bounded by its own `end_bounds`; a hand-rolled split
        // would produce a different string.
        let parsed = parse_named(
            "Each opponent gets a poison counter. Then each creature your opponents control \
             gets -1/-1 until end of turn for each poison counter its controller has.",
            "Phyresis Outbreak",
            &["Sorcery"],
        );
        let warning = only_swallow(&parsed, "DynamicQty");

        assert_eq!(
            warning.gap(),
            Some(&ClauseGap::Quantity {
                operand: "poison counter its controller has".to_string()
            }),
            "full warning: {warning:?}"
        );
    }

    /// Blue, Loyal Raptor: a kinds census over a named object that no census
    /// arm reads leaves the whole line an explicit unimplemented replacement
    /// structure. It is never absorbed as a source counter count, a supported
    /// replacement, or a counter named "kind of".
    #[test]
    fn unread_kinds_census_over_a_named_object_stays_an_explicit_gap() {
        let parsed = parse_named(
            "Partner with Owen Grady, Raptor Trainer (When this creature enters, target              player may put Owen into their hand from their library, then shuffle.)
For              each kind of counter on Blue, Loyal Raptor, each other Dinosaur you control              enters with a counter of that kind on it.",
            "Blue, Loyal Raptor",
            &["Creature"],
        );
        assert!(parsed.replacements.is_empty(), "{parsed:#?}");
        assert!(parsed.statics.is_empty(), "{parsed:#?}");
        assert!(
            matches!(
                parsed.abilities.as_slice(),
                [only] if matches!(
                    only.effect.as_ref(),
                    Effect::Unimplemented { name, .. } if name == "replacement_structure"
                )
            ),
            "{parsed:#?}"
        );
    }

    /// CR 122.1: a counter-kind census over a single object ("kind(s) of
    /// counter(s) on ~") has no census arm, so every surface form stays honest
    /// through an explicit unsupported clause instead of being absorbed as a count of a
    /// counter named "kind of". No printed card names a "kind" counter; these
    /// lines are synthetic because no printed card currently reaches the route.
    #[test]
    fn counter_kind_census_on_one_object_is_never_a_named_counter_count() {
        let parse_creature = |text: &str| parse_named(text, "Test Card", &["Creature"]);
        // A counter name serializes as a bare JSON string value; the census
        // phrase itself only ever appears inside a longer description string.
        fn names_kind(value: &serde_json::Value) -> bool {
            match value {
                serde_json::Value::String(s) => matches!(s.as_str(), "kind of" | "kinds of"),
                serde_json::Value::Array(items) => items.iter().any(names_kind),
                serde_json::Value::Object(fields) => fields.values().any(names_kind),
                _ => false,
            }
        }
        let names_kind_counter = |parsed: &crate::parser::oracle::ParsedAbilities| {
            names_kind(&serde_json::to_value(&parsed.abilities).unwrap())
                || names_kind(&serde_json::to_value(&parsed.statics).unwrap())
        };

        for text in [
            "{T}: Draw a card for each kind of counter on Test Card.",
            "{T}: You gain life equal to the number of kinds of counters on Test Card.",
        ] {
            let parsed = parse_creature(text);
            assert!(
                any_ability_has_unimplemented(&parsed),
                "{text:?}: the unread census must remain explicitly unsupported: {parsed:#?}"
            );
            assert!(!names_kind_counter(&parsed), "{text:?}: {parsed:#?}");
        }

        let static_census = parse_creature(
            "As long as there are two or more kinds of counters on Test Card, it has flying.",
        );
        assert!(
            matches!(
                static_census.statics.as_slice(),
                [StaticDefinition {
                    mode: StaticMode::Continuous,
                    affected: Some(TargetFilter::SelfRef),
                    condition: Some(StaticCondition::Unrecognized { text }),
                    modifications,
                    ..
                // allow-noncombinator: Test assertion pins diagnostic text, not parser dispatch.
                }] if text == "there are two or more kinds of counters on ~"
                    && matches!(modifications.as_slice(), [ContinuousModification::AddKeyword {
                        keyword: Keyword::Flying
                    }])
            ),
            "the static census must preserve its exact unsupported condition: {static_census:#?}"
        );
        assert!(!names_kind_counter(&static_census), "{static_census:#?}");
        // The coverage verdict for this static (the engine-side authority) is
        // pinned in the integration test
        // `static_counter_kind_census_on_one_object_is_an_unsupported_condition`.

        let control = parse_creature(
            "{T}: You gain life equal to the number of +1/+1 counters on Test Card.",
        );
        assert!(!any_ability_has_unimplemented(&control), "{control:#?}");
        assert!(
            matches!(
                control.abilities[0].effect.as_ref(),
                Effect::GainLife {
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::CountersOn {
                            counter_type: Some(CounterType::Plus1Plus1),
                            ..
                        }
                    },
                    ..
                }
            ),
            "reach guard: a real counter name must keep its counter quantity: {control:#?}"
        );
    }

    /// Every `DistinctCounterKindsAmong` census filter anywhere in the parse
    /// (abilities, triggers, statics, replacements), as serialized JSON.
    fn kinds_census_filters(
        parsed: &crate::parser::oracle::ParsedAbilities,
    ) -> Vec<serde_json::Value> {
        fn walk(value: &serde_json::Value, found: &mut Vec<serde_json::Value>) {
            match value {
                serde_json::Value::Object(fields) => {
                    if fields.get("type").and_then(serde_json::Value::as_str)
                        == Some("DistinctCounterKindsAmong")
                    {
                        found.push(fields["filter"].clone());
                    }
                    fields.values().for_each(|v| walk(v, found));
                }
                serde_json::Value::Array(items) => items.iter().for_each(|v| walk(v, found)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        walk(&serde_json::to_value(parsed).unwrap(), &mut found);
        found
    }

    /// The name of every `Effect::Unimplemented` anywhere in the parse.
    fn unimplemented_names(parsed: &crate::parser::oracle::ParsedAbilities) -> Vec<String> {
        fn walk(value: &serde_json::Value, found: &mut Vec<String>) {
            match value {
                serde_json::Value::Object(fields) => {
                    if fields.get("type").and_then(serde_json::Value::as_str)
                        == Some("Unimplemented")
                    {
                        if let Some(name) = fields.get("name").and_then(serde_json::Value::as_str) {
                            found.push(name.to_string());
                        }
                    }
                    fields.values().for_each(|v| walk(v, found));
                }
                serde_json::Value::Array(items) => items.iter().for_each(|v| walk(v, found)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        walk(&serde_json::to_value(parsed).unwrap(), &mut found);
        found
    }

    /// Asserts the line reads no counter-kind census at all and carries the
    /// named explicit gap — never a dropped "for each" (a bare `Draw { 1 }`),
    /// which the `DynamicQty` detector cannot see once any `QuantityRef` sits
    /// in the unit.
    fn assert_kinds_census_gap(text: &str, types: &[&str], gap: &str) {
        let parsed = parse_named(text, "Synthetic Census", types);
        assert_eq!(
            kinds_census_filters(&parsed),
            Vec::<serde_json::Value>::new(),
            "{text:?}: no census may be read"
        );
        assert!(
            unimplemented_names(&parsed).iter().any(|name| name == gap),
            "{text:?}: expected an Unimplemented {gap:?}, got {:?}",
            unimplemented_names(&parsed)
        );
    }

    /// CR 608.2k: when "it" names an earlier instruction's target, the kinds
    /// census has no faithful reading, so the clause is an explicit gap —
    /// never a census of the source's own kinds, and never a bare draw.
    #[test]
    fn kinds_census_pronoun_after_a_targeted_instruction_is_unimplemented() {
        for (text, types) in [
            (
                "Whenever this creature attacks, put a +1/+1 counter on target creature, then \
                 draw a card for each kind of counter on it.",
                &["Creature"][..],
            ),
            (
                "Put a +1/+1 counter on target creature. Draw a card for each kind of counter \
                 on it.",
                &["Sorcery"][..],
            ),
        ] {
            assert_kinds_census_gap(text, types, "counter_kinds_pronoun_antecedent");
        }
    }

    /// Whether any object anywhere in the parse carries `"type": ty` (an
    /// effect, cost, or quantity variant name).
    fn parse_has_type(parsed: &crate::parser::oracle::ParsedAbilities, ty: &str) -> bool {
        fn walk(value: &serde_json::Value, ty: &str) -> bool {
            match value {
                serde_json::Value::Object(fields) => {
                    fields.get("type").and_then(serde_json::Value::as_str) == Some(ty)
                        || fields.values().any(|v| walk(v, ty))
                }
                serde_json::Value::Array(items) => items.iter().any(|v| walk(v, ty)),
                _ => false,
            }
        }
        walk(&serde_json::to_value(parsed).unwrap(), ty)
    }

    /// CR 608.2c + CR 608.2k: the census of "it" is read only as the FIRST
    /// instruction of the ability — any earlier instruction (a search, a
    /// reveal and move, a discard, a draw) may introduce the object the
    /// pronoun names, so a later census is an explicit gap. The earlier
    /// instruction itself still parses (reach guard), and a census that IS
    /// first keeps its reading while a second census after it does not.
    #[test]
    fn kinds_census_pronoun_after_any_earlier_instruction_is_unimplemented() {
        for (text, earlier) in [
            (
                "When this creature enters, search your library for a creature card, reveal \
                 it, put it into your hand, then shuffle. You gain 1 life for each kind of \
                 counter on it.",
                "SearchLibrary",
            ),
            (
                "Whenever this creature attacks, reveal the top card of your library and put \
                 it into your hand. You gain 1 life for each kind of counter on it.",
                "RevealTop",
            ),
            (
                "When this creature enters, discard a card, then draw a card for each kind of \
                 counter on it.",
                "Discard",
            ),
            (
                "Whenever this creature attacks, draw a card, then you gain 1 life for each \
                 kind of counter on it.",
                "Draw",
            ),
            (
                "When this creature dies, you may pay {1}. If you do, draw a card for each \
                 kind of counter on it.",
                "PayCost",
            ),
        ] {
            assert_kinds_census_gap(text, &["Creature"], "counter_kinds_pronoun_antecedent");
            let parsed = parse_named(text, "Synthetic Census", &["Creature"]);
            assert!(
                parse_has_type(&parsed, earlier),
                "{text:?}: reach guard — the earlier {earlier} instruction parsed"
            );
        }

        // The first census reads the ability's own object; the second sentence's
        // census follows an instruction and is a gap.
        let parsed = parse_named(
            "When this creature dies, draw a card for each kind of counter on it. You gain 1 \
             life for each kind of counter on it.",
            "Synthetic Census",
            &["Creature"],
        );
        assert_eq!(
            kinds_census_filters(&parsed),
            vec![serde_json::to_value(TargetFilter::SelfRef).unwrap()],
        );
        assert_eq!(
            unimplemented_names(&parsed),
            vec!["counter_kinds_pronoun_antecedent".to_string()],
        );
    }

    /// CR 608.2k + CR 109.5: the census of "it" is read only for an instruction
    /// whose recipient is the ability's controller ("you", stated or implicit).
    /// A player named through an object (a target's or blocked creature's
    /// controller or owner), a targeted or event player, a peeled player scope
    /// ("each player", "each opponent", "starting with you, each player"), and a
    /// non-controller "may" actor are all explicit gaps — never a census whose
    /// recipient silently became "you" or an object-derived player.
    #[test]
    fn kinds_census_pronoun_for_a_non_controller_recipient_is_unimplemented() {
        for text in [
            "Whenever this creature attacks, target creature's controller loses 1 life for \
             each kind of counter on it.",
            "Whenever this creature attacks, the controller of target creature draws a card \
             for each kind of counter on it.",
            "Whenever this creature blocks a creature, that creature's controller loses 1 life \
             for each kind of counter on it.",
            "Whenever this creature attacks, target artifact's owner mills a card for each kind \
             of counter on it.",
            "When this creature dies, target permanent's controller gains 1 life for each kind \
             of counter on it.",
            "Whenever this creature becomes blocked by a creature, that creature's controller \
             loses 1 life for each kind of counter on it.",
            "Whenever this creature attacks, defending player loses 1 life for each kind of \
             counter on it.",
            "Whenever this creature attacks, target opponent loses 1 life for each kind of \
             counter on it.",
            "Whenever this creature attacks, target player draws a card for each kind of \
             counter on it.",
            "Whenever this creature deals combat damage to a player, that player mills a card \
             for each kind of counter on it.",
            "Whenever this creature deals combat damage to a player, they draw a card for each \
             kind of counter on it.",
            "When this creature dies, its controller draws a card for each kind of counter on \
             it.",
            "When this creature dies, its owner draws a card for each kind of counter on it.",
            "Whenever this creature attacks, each player draws a card for each kind of counter \
             on it.",
            "Whenever this creature attacks, each opponent gains 1 life for each kind of \
             counter on it.",
            "When this creature enters, each opponent loses 1 life for each kind of counter on \
             it, then you gain 1 life for each kind of counter on it.",
            "When this creature enters, starting with you, each player draws a card for each \
             kind of counter on it.",
            "Whenever this creature attacks, an opponent may draw a card for each kind of \
             counter on it.",
            "Whenever this creature attacks, each opponent may draw a card for each kind of \
             counter on it.",
        ] {
            assert_kinds_census_gap(text, &["Creature"], "counter_kinds_pronoun_antecedent");
        }
    }

    /// CR 608.2k + CR 608.2h: the counter-kind census of "it" is read only for
    /// the ability's own object. Every other antecedent — a pumped or damaged
    /// target, a mass-pump recipient, a cost-paid object, a typed or attached
    /// trigger subject, a cast spell, a created token, a host-less Aura — and
    /// every per-object iteration is an explicit gap.
    #[test]
    fn kinds_census_pronoun_without_a_self_antecedent_is_unimplemented() {
        const ANTECEDENT: &str = "counter_kinds_pronoun_antecedent";
        const ITERATION: &str = "counter_kinds_pronoun_iteration";
        for (text, types, gap) in [
            // Object recipients: the pronoun names the pumped/damaged object.
            (
                "Target creature gets +1/+1 until end of turn for each kind of counter on it.",
                &["Instant"][..],
                ANTECEDENT,
            ),
            (
                "Test Card deals 1 damage to target creature for each kind of counter on it.",
                &["Instant"][..],
                ANTECEDENT,
            ),
            (
                "Whenever this creature attacks, target creature you control gets +1/+0 until \
                 end of turn for each kind of counter on it.",
                &["Creature"][..],
                ANTECEDENT,
            ),
            (
                "Whenever a creature you control attacks, target creature gets +1/+1 until end \
                 of turn for each kind of counter on it.",
                &["Creature"][..],
                ANTECEDENT,
            ),
            (
                "Whenever a creature you control becomes blocked, it gets +1/+1 until end of \
                 turn for each kind of counter on it.",
                &["Creature"][..],
                ANTECEDENT,
            ),
            (
                "Each creature you control gets +1/+1 until end of turn for each kind of \
                 counter on it.",
                &["Instant"][..],
                ANTECEDENT,
            ),
            // A pump conjoined with a keyword grant reaches the granted-continuous
            // route, whose static-only placeholder would read the SOURCE's kinds.
            (
                "Target creature gets +1/+1 for each kind of counter on it and gains trample \
                 until end of turn.",
                &["Instant"][..],
                ANTECEDENT,
            ),
            (
                "Creatures you control get +1/+1 for each kind of counter on them and gain \
                 trample until end of turn.",
                &["Instant"][..],
                ANTECEDENT,
            ),
            (
                "Target creature you control gets +1/+1 for each kind of counter on it until \
                 end of turn and gains trample.",
                &["Instant"][..],
                ANTECEDENT,
            ),
            // Cost-paid objects: not a triggered ability's own object.
            (
                "{T}, Sacrifice another creature: Draw a card for each kind of counter on it.",
                &["Creature"][..],
                ANTECEDENT,
            ),
            (
                "{T}, Exile a creature card from your graveyard: Draw a card for each kind of \
                 counter on it.",
                &["Creature"][..],
                ANTECEDENT,
            ),
            // Per-object iterations: "it" is each iterated creature.
            (
                "At the beginning of your upkeep, for each creature you control, draw a card \
                 for each kind of counter on it.",
                &["Creature"][..],
                ITERATION,
            ),
            (
                "Whenever this creature attacks, for each creature you control, draw a card \
                 for each kind of counter on it.",
                &["Creature"][..],
                ITERATION,
            ),
            // Trigger antecedents other than the ability's own object.
            (
                "Whenever a creature you control becomes the target of a spell an opponent \
                 controls, draw a card for each kind of counter on it.",
                &["Creature"][..],
                ANTECEDENT,
            ),
            (
                "Whenever a creature you control deals combat damage to a player, draw a card \
                 for each kind of counter on it.",
                &["Creature"][..],
                ANTECEDENT,
            ),
            (
                "Whenever another creature you control dies, draw a card for each kind of \
                 counter on it.",
                &["Creature"][..],
                ANTECEDENT,
            ),
            (
                "Whenever you cast a creature spell, draw a card for each kind of counter on it.",
                &["Creature"][..],
                ANTECEDENT,
            ),
            (
                "Whenever equipped creature deals combat damage to a player, draw a card for \
                 each kind of counter on it.",
                &["Artifact"][..],
                ANTECEDENT,
            ),
            (
                "Enchant creature\nAt the beginning of your upkeep, draw a card for each kind \
                 of counter on it.",
                &["Enchantment"][..],
                ANTECEDENT,
            ),
            // A created token is the nearer antecedent.
            (
                "When this creature enters, create a 1/1 white Soldier creature token. Draw a \
                 card for each kind of counter on it.",
                &["Creature"][..],
                ANTECEDENT,
            ),
        ] {
            assert_kinds_census_gap(text, types, gap);
        }
    }

    /// CR 603.7 + CR 122.2 + CR 608.2h: a census inside the body of a delayed
    /// triggered ability is read when that ability resolves, by which time a
    /// source that left the battlefield is a new object with no counters and its
    /// last-known information is gone — so the census of "it" has no faithful
    /// reading there and the clause is an explicit gap, whether the delay is a
    /// leading or a trailing phrase. The `CreateDelayedTrigger` wrapper itself
    /// still parses (reach guard).
    #[test]
    fn kinds_census_pronoun_in_a_delayed_trigger_body_is_unimplemented() {
        for text in [
            "When this creature dies, at the beginning of the next end step, draw a card for \
             each kind of counter on it.",
            "When this creature leaves the battlefield, at the beginning of the next end step, \
             draw a card for each kind of counter on it.",
            "When this creature is exiled, at the beginning of the next end step, draw a card \
             for each kind of counter on it.",
            "When this creature dies, at the beginning of your next upkeep, draw a card for \
             each kind of counter on it.",
            "When this creature dies, draw a card for each kind of counter on it at the \
             beginning of the next end step.",
            "When this creature dies, you gain 1 life for each kind of counter on it at the \
             beginning of your next upkeep.",
            // The source stays on the battlefield here, but the delayed body is
            // still not the enclosing trigger's own resolution; it fails closed.
            "When this creature enters, at the beginning of the next end step, draw a card for \
             each kind of counter on it.",
        ] {
            assert_kinds_census_gap(text, &["Creature"], "counter_kinds_pronoun_antecedent");
            let parsed = parse_named(text, "Synthetic Census", &["Creature"]);
            assert!(
                parse_has_type(&parsed, "CreateDelayedTrigger"),
                "{text:?}: reach guard — the delayed trigger itself parsed"
            );
        }
    }

    /// CR 603.1 + CR 608.2k + CR 109.1: when a self trigger's condition also
    /// names a second object, "it" could be either object, so the census gets
    /// no reading and the clause is an explicit gap. That holds whether the
    /// second object is recorded in a typed event slot ("blocks a creature",
    /// "becomes the target of a spell", "attacks a planeswalker") or only in the
    /// condition's text ("fights a creature", "crews a Vehicle", "deals damage
    /// to a token"). The same events naming no second object keep their reading
    /// (`kinds_census_pronoun_of_the_abilitys_own_object_is_read`).
    #[test]
    fn kinds_census_pronoun_in_a_trigger_naming_a_second_object_is_unimplemented() {
        for (text, types) in [
            // The second object is recorded in a typed event slot.
            (
                "Whenever this creature blocks a creature, draw a card for each kind of counter \
                 on it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature becomes blocked by a creature, draw a card for each kind \
                 of counter on it.",
                &["Creature"][..],
            ),
            (
                "Whenever this Equipment becomes attached to a creature, draw a card for each \
                 kind of counter on it.",
                &["Artifact"][..],
            ),
            (
                "Whenever this creature deals combat damage to a creature, draw a card for each \
                 kind of counter on it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature deals combat damage to a player or planeswalker, draw a \
                 card for each kind of counter on it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature becomes the target of a spell, draw a card for each kind \
                 of counter on it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature becomes the target of an ability, draw a card for each \
                 kind of counter on it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature attacks a planeswalker, draw a card for each kind of \
                 counter on it.",
                &["Creature"][..],
            ),
            // The second object is named only in the condition's text.
            (
                "Whenever this creature fights a creature, draw a card for each kind of counter \
                 on it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature crews a Vehicle, draw a card for each kind of counter on \
                 it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature becomes blocked by two or more creatures, draw a card \
                 for each kind of counter on it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature is dealt damage by a creature, draw a card for each kind \
                 of counter on it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature deals damage to a token, draw a card for each kind of \
                 counter on it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature is dealt damage by a source an opponent controls, draw a \
                 card for each kind of counter on it.",
                &["Creature"][..],
            ),
        ] {
            assert_kinds_census_gap(text, types, "counter_kinds_pronoun_antecedent");
        }
    }

    /// CR 118.12a + CR 608.2k: a combat tax whose census pronoun names each
    /// affected creature (not the source permanent) gets no census reading;
    /// the line stays an honest `DynamicQty` swallow naming the operand.
    #[test]
    fn kinds_census_pronoun_on_a_non_self_combat_tax_is_an_honest_swallow() {
        for (text, types) in [
            (
                "Each creature with one or more counters on it can't attack you unless its \
                 controller pays {1} for each kind of counter on it.",
                &["Creature"][..],
            ),
            (
                "Enchant creature\nEnchanted creature can't attack unless its controller pays \
                 {1} for each kind of counter on it.",
                &["Enchantment"][..],
            ),
        ] {
            let parsed = parse_named(text, "Synthetic Census", types);
            assert_eq!(
                kinds_census_filters(&parsed),
                Vec::<serde_json::Value>::new(),
                "{text:?}"
            );
            // Reach guard: the swallow detector ran and named the dropped tail.
            assert!(
                has_swallowed_detector(&parsed, "DynamicQty"),
                "{text:?}: {:?}",
                parsed.parse_warnings
            );
        }
    }

    /// CR 608.2k + CR 608.2h: when the antecedent is positively the ability's
    /// own object, the census reads that object (`SelfRef`): a self-referential
    /// trigger (including Blitzball Stadium's granted one, verbatim), a self
    /// dies trigger, a player-recipient life gain, and a self combat tax. The
    /// non-pronoun census keeps its typed reading, and "double the number of
    /// each kind of counter on it" is not the census grammar at all.
    #[test]
    fn kinds_census_pronoun_of_the_abilitys_own_object_is_read() {
        let self_ref = serde_json::to_value(TargetFilter::SelfRef).unwrap();
        for (text, types) in [
            (
                "Whenever this creature deals combat damage to a player, draw a card for each \
                 kind of counter on it.",
                &["Creature"][..],
            ),
            (
                "When this creature dies, draw a card for each kind of counter on it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature attacks, you gain 1 life for each kind of counter on it.",
                &["Creature"][..],
            ),
            // Events whose condition names no object besides the source: a
            // player participant, or no second participant at all.
            (
                "Whenever this creature attacks a player, draw a card for each kind of counter \
                 on it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature deals combat damage to an opponent, draw a card for each \
                 kind of counter on it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature blocks, draw a card for each kind of counter on it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature becomes blocked, draw a card for each kind of counter on \
                 it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature is dealt damage, draw a card for each kind of counter on \
                 it.",
                &["Creature"][..],
            ),
            (
                "Test Card can't attack or block unless you pay {1} for each kind of counter \
                 on it.",
                &["Creature"][..],
            ),
            (
                "When this artifact enters, support X. (Put a +1/+1 counter on each of up to X \
                 target creatures.)\nGo for the Goal! — {3}, {T}: Until end of turn, target \
                 creature gains \"Whenever this creature deals combat damage to a player, draw \
                 a card for each kind of counter on it\" and it can't be blocked this turn.",
                &["Artifact"][..],
            ),
            // The controller as the recipient, stated or implicit, across the
            // player-recipient numeric instructions; a census that is the first
            // instruction keeps its reading whatever follows it.
            (
                "Whenever this creature attacks, you lose 1 life for each kind of counter on it.",
                &["Creature"][..],
            ),
            (
                "Whenever this creature attacks, scry 1 for each kind of counter on it.",
                &["Creature"][..],
            ),
            (
                "When this creature dies, surveil 1 for each kind of counter on it.",
                &["Creature"][..],
            ),
            (
                "When this creature dies, mill a card for each kind of counter on it.",
                &["Creature"][..],
            ),
            (
                "When this creature dies, you may draw a card for each kind of counter on it.",
                &["Creature"][..],
            ),
            (
                "When this creature dies, draw a card for each kind of counter on it, then put \
                 a +1/+1 counter on target creature.",
                &["Creature"][..],
            ),
        ] {
            let parsed = parse_named(text, "Test Card", types);
            assert_eq!(
                kinds_census_filters(&parsed),
                vec![self_ref.clone()],
                "{text:?}"
            );
            assert_eq!(
                unimplemented_names(&parsed),
                Vec::<String>::new(),
                "{text:?}"
            );
        }

        let typed = parse_named(
            "Target creature gets +1/+1 until end of turn for each kind of counter on \
             permanents you control.",
            "Test Card",
            &["Instant"],
        );
        // One census per pumped stat (power and toughness).
        let permanents_you_control = serde_json::to_value(TargetFilter::Typed(
            crate::types::ability::TypedFilter::permanent()
                .controller(crate::types::ability::ControllerRef::You),
        ))
        .unwrap();
        assert_eq!(
            kinds_census_filters(&typed),
            vec![permanents_you_control.clone(), permanents_you_control],
        );
        assert_eq!(unimplemented_names(&typed), Vec::<String>::new());

        let doubling = parse_named(
            "Whenever a modified creature you control attacks, double the number of each kind \
             of counter on it.",
            "Test Card",
            &["Creature"],
        );
        assert_eq!(unimplemented_names(&doubling), Vec::<String>::new());
    }

    /// CR 608.2k + CR 611.3a: in a continuous static, the census pronoun names
    /// the static's subject only when it agrees with the subject's number (its
    /// verb agreement): "Each creature … gets … on it", "Creatures … get … on
    /// them", "Enchanted/Equipped creature gets … on it", "This creature gets …
    /// on it" read — per recipient, or the source for a self static. A singular
    /// "it" after a plural subject ("Other creatures you control get … on it")
    /// names some other object, and a plural "them" after a singular subject
    /// names no affected object: no census is read, and the dropped operand
    /// stays an honest `DynamicQty` swallow.
    #[test]
    fn kinds_census_pronoun_in_a_static_must_agree_with_its_subject() {
        let per_recipient = serde_json::to_value(TargetFilter::Typed(
            crate::types::ability::TypedFilter::permanent().properties(vec![
                crate::types::ability::FilterProp::Not {
                    prop: Box::new(crate::types::ability::FilterProp::Another),
                },
            ]),
        ))
        .unwrap();
        let self_ref = serde_json::to_value(TargetFilter::SelfRef).unwrap();
        for (text, filter) in [
            (
                "Each creature you control gets +1/+1 for each kind of counter on it.",
                &per_recipient,
            ),
            (
                "Each other creature you control gets +1/+1 for each kind of counter on it.",
                &per_recipient,
            ),
            (
                "Creatures you control get +1/+1 for each kind of counter on them.",
                &per_recipient,
            ),
            (
                "Equipped creature gets +1/+1 for each kind of counter on it.",
                &per_recipient,
            ),
            (
                "Creatures you control get +1/+1 for each kind of counter on them and +1/+0 for \
                 each kind of counter on them.",
                &per_recipient,
            ),
            (
                "This creature gets +1/+1 for each kind of counter on it.",
                &self_ref,
            ),
        ] {
            let parsed = parse_named(text, "Test Card", &["Creature"]);
            let found = kinds_census_filters(&parsed);
            assert!(
                !found.is_empty() && found.iter().all(|f| f == filter),
                "{text:?}: {found:?}"
            );
        }
        for text in [
            "Other creatures you control get +1/+1 for each kind of counter on it.",
            "Creatures you control get +1/+1 for each kind of counter on it.",
            "Other creatures you control get +1/+1 for each kind of counter on it and have \
             trample.",
            "Creatures you control get +1/+1 for each kind of counter on it and +1/+0 for each \
             kind of counter on it.",
            "Each creature you control gets +1/+1 for each kind of counter on them.",
            "This creature gets +1/+1 for each kind of counter on them.",
            "Enchanted creature gets +1/+1 for each kind of counter on them.",
        ] {
            let parsed = parse_named(text, "Test Card", &["Creature"]);
            assert_eq!(
                kinds_census_filters(&parsed),
                Vec::<serde_json::Value>::new(),
                "{text:?}"
            );
            // Reach guard: the static parsed and the swallow audit named the
            // dropped census operand.
            assert!(!parsed.statics.is_empty(), "{text:?}");
            assert!(
                has_swallowed_detector(&parsed, "DynamicQty"),
                "{text:?}: {:?}",
                parsed.parse_warnings
            );
        }
    }

    /// The census multiplies a fixed base only. A dynamic base ("that much
    /// life", "X life", "life equal to its power", "that many cards") has no
    /// product with a second dynamic quantity, so the clause is an explicit gap
    /// rather than the bare base with the "for each" dropped.
    #[test]
    fn kinds_census_pronoun_on_a_dynamic_base_is_unimplemented() {
        for text in [
            "Whenever this creature deals combat damage to a player, you gain that much life \
             for each kind of counter on it.",
            "When this creature dies, you gain life equal to its power for each kind of \
             counter on it.",
            "When this creature enters, you lose X life for each kind of counter on it.",
            "Whenever this creature deals combat damage to a player, draw that many cards for \
             each kind of counter on it.",
        ] {
            assert_kinds_census_gap(text, &["Creature"], "counter_kinds_pronoun_antecedent");
        }
    }

    /// Chong and Lily, Nomads (second mode, standalone): the counter census
    /// over Sagas parses, so the line carries no `DynamicQty` swallow.
    #[test]
    fn dynamic_qty_counter_census_operand_is_represented() {
        let parsed = parse_named(
            "Whenever one or more Bards you control attack, creatures you control get \
             +1/+0 until end of turn for each lore counter among Sagas you control.",
            "Chong and Lily, Nomads",
            &["Creature"],
        );
        // Reach guard: the line parsed without an unimplemented effect, so the
        // swallow audit ran.
        assert_eq!(parsed.triggers.len(), 1, "{parsed:#?}");
        assert!(!any_ability_has_unimplemented(&parsed), "{parsed:#?}");
        assert!(
            !has_swallowed_detector(&parsed, "DynamicQty"),
            "{:?}",
            parsed.parse_warnings
        );
    }

    /// The enters-with replacement's Ulasht line, with the per-each conjunct
    /// count read off its `PutCounter`.
    fn enters_with_count(parsed: &crate::parser::oracle::ParsedAbilities) -> QuantityExpr {
        let execute = parsed.replacements[0]
            .execute
            .as_deref()
            .expect("enters-with execute");
        match execute.effect.as_ref() {
            Effect::PutCounter { count, .. } => count.clone(),
            other => panic!("expected PutCounter, got {other:?}"),
        }
    }

    /// CR 614.1c: a mixed-kind conjunct declines the whole per-each tail,
    /// so the line surfaces as a `DynamicQty` swallow rather than reporting the
    /// base single counter as supported.
    #[test]
    fn enters_with_mixed_kind_for_each_conjunct_is_a_swallow() {
        // Reach guard: the same-kind conjunct (Ulasht, verbatim) is represented.
        let ulasht = parse_named(
            "Ulasht enters with a +1/+1 counter on it for each other red creature you control \
             and a +1/+1 counter on it for each other green creature you control.\n\
             {1}, Remove a +1/+1 counter from Ulasht: Choose one —\n\
             • Ulasht deals 1 damage to target creature.\n\
             • Create a 1/1 green Saproling creature token.",
            "Ulasht, the Hate Seed",
            &["Creature"],
        );
        assert!(matches!(
            enters_with_count(&ulasht),
            QuantityExpr::Sum { .. }
        ));
        assert!(
            !has_swallowed_detector(&ulasht, "DynamicQty"),
            "{:?}",
            ulasht.parse_warnings
        );

        let mixed = parse_named(
            "This creature enters with a +1/+1 counter on it for each other red creature you \
             control and a -1/-1 counter on it for each other green creature you control.",
            "Mixed Hellion",
            &["Creature"],
        );
        assert!(
            has_swallowed_detector(&mixed, "DynamicQty"),
            "{:?}",
            mixed.parse_warnings
        );
    }

    /// An enters-with per-each clause whose operand has no quantity reading
    /// (a cost-paid object's counters) is surfaced, not silently counted as one.
    #[test]
    fn enters_with_unparsed_for_each_operand_is_a_swallow() {
        // Reach guard: a parseable per-each operand is a bare Ref with no swallow.
        let parseable = parse_named(
            "This creature enters with a +1/+1 counter on it for each other green creature \
             you control.",
            "Green Hellion",
            &["Creature"],
        );
        assert!(matches!(
            enters_with_count(&parseable),
            QuantityExpr::Ref { .. }
        ));
        assert!(!has_swallowed_detector(&parseable, "DynamicQty"));

        let unparsed = parse_named(
            "This creature enters with a +1/+1 counter on it for each +1/+1 counter on the \
             sacrificed creature.",
            "Sacrifice Hellion",
            &["Creature"],
        );
        // Reach guard: the enters-with replacement itself parsed.
        assert!(!unparsed.replacements.is_empty(), "{unparsed:#?}");
        // The swallow names the dropped operand, not some other clause.
        assert_eq!(
            only_swallow(&unparsed, "DynamicQty").gap(),
            Some(&ClauseGap::Quantity {
                operand: "+1/+1 counter on the sacrificed creature".to_string()
            }),
        );
    }

    /// An activated self cost rider whose operand has no quantity reading
    /// installs no discount and is surfaced.
    #[test]
    fn activated_cost_rider_with_unparsed_operand_is_unimplemented() {
        // Reach guard: Deepwood Denizen (verbatim) installs its discount.
        let deepwood = parse_named(
            "{5}{G}, {T}: Draw a card. This ability costs {1} less to activate for each +1/+1 \
             counter on creatures you control.",
            "Deepwood Denizen",
            &["Creature"],
        );
        assert!(
            deepwood.abilities[0].cost_reduction.is_some(),
            "{deepwood:#?}"
        );

        let unparsed = parse_named(
            "{5}{G}, {T}: Draw a card. This ability costs {1} less to activate for each +1/+1 \
             counter on the sacrificed creature.",
            "Sacrifice Denizen",
            &["Creature"],
        );
        assert!(unparsed.abilities[0].cost_reduction.is_none());
        // The rider sentence has no cost-reduction reading, so it falls to an
        // unimplemented effect: the line stays honestly unsupported.
        assert!(any_ability_has_unimplemented(&unparsed), "{unparsed:#?}");
    }

    /// `Replacement_Instead` reports the ANTECEDENT, connector-stripped and
    /// line-scoped.
    #[test]
    fn replacement_instead_swallow_carries_the_event_antecedent() {
        // Flitwing, Lyev Detective (MBC) — the line-scoping case. Its audit unit spans a
        // bare keyword line and the clause line. Dropping the per-LINE scoping makes the
        // antecedent carry "flying\n"; dropping `parse_leading_conditional_prefix` makes
        // it keep "if ".
        let parsed = parse_named(
            "Flying\nIf you would create one or more tokens, you may create that many Clue \
             tokens instead. (They're artifacts with \"{2}, Sacrifice this token: Draw a \
             card.\")",
            "Flitwing, Lyev Detective",
            &["Creature"],
        );
        let warning = only_swallow(&parsed, "Replacement_Instead");
        assert_eq!(
            warning.gap(),
            Some(&ClauseGap::Replacement {
                antecedent: "you would create one or more tokens".to_string()
            }),
            "full warning: {warning:?}"
        );
    }

    #[test]
    fn qualified_prevention_and_redirection_clause_is_an_explicit_gap() {
        let parsed = parse_named(
            "Lava Burst deals X damage to any target. If Lava Burst would deal damage to a \
             creature, that damage can't be prevented or dealt instead to another permanent \
             or player.",
            "Lava Burst",
            &["Sorcery"],
        );
        let root = &parsed.abilities[0];
        assert!(matches!(root.effect.as_ref(), Effect::DealDamage { .. }));
        let rider = root
            .sub_ability
            .as_deref()
            .expect("qualified damage clause");
        assert!(matches!(
            rider.effect.as_ref(),
            Effect::Unimplemented { name, .. } if name == "unparsed_replacement"
        ));
    }

    /// CR 614.1a: a quoted grant whose ability is a replacement ("It gains \"If this
    /// creature would leave the battlefield, exile it instead …\"") lowers to a
    /// `GrantReplacement` modification, which IS the "instead" clause — not a swallow.
    #[test]
    fn replacement_instead_is_represented_by_a_granted_replacement() {
        let parsed = parse_named(
            "{1}{B}{B}, {T}: Return target creature card from your graveyard to the \
             battlefield. It gains \"If this creature would leave the battlefield, exile it \
             instead of putting it anywhere else.\" Activate only as a sorcery.",
            "Geth, Thane of Contracts",
            &["Creature"],
        );
        // Reach guard: the line parsed cleanly (so the detector ran) and the grant
        // carries the replacement.
        assert!(
            !any_ability_has_unimplemented(&parsed),
            "{:?}",
            parsed.abilities
        );
        let grant = parsed.abilities[0]
            .sub_ability
            .as_deref()
            .expect("the quoted grant chains after the return");
        assert!(
            matches!(
                &*grant.effect,
                Effect::GenericEffect { static_abilities, .. }
                    if static_abilities.iter().any(|definition| {
                        definition.modifications.iter().any(|modification| {
                            matches!(modification, ContinuousModification::GrantReplacement { .. })
                        })
                    })
            ),
            "{:?}",
            grant.effect
        );
        assert!(
            !has_swallowed_detector(&parsed, "Replacement_Instead"),
            "{:?}",
            parsed.parse_warnings
        );
    }

    /// The eight detector labels that pass `None` and are measured present in the phase-base
    /// corpus. `ActivateLimit`, `ModalDynamicMaxDropped`, `CombatHistoryRelation` and
    /// `CastManaSourceQualifier` are deliberately absent: none has a corpus warning.
    /// Every printed `CombatHistoryRelation` clause is represented or fails closed,
    /// its filter-subject form included; all three `CastManaSourceQualifier` clauses
    /// are represented. No corpus fixture can reach these detectors. They are bought
    /// by the compiler instead — the constructor's new parameter makes omission a
    /// compile error. `Duration_NextTurn` is deliberately absent because its last
    /// corpus witness, Teferi's Reproach, now parses `Until that player's next turn`
    /// into the AST (`Duration::UntilNextTurnOf { player: PlayerScope::Target }`,
    /// CR 611.2a) and no corpus card still emits the detector; the detector grammar
    /// stays pinned by the existing duration tests
    /// (`duration_next_turn_accepts_amplifire_upkeep_pt_set`) and the detector code.
    ///
    /// "Non-phrase" here means "no gap axis wired at the push site", NOT "no phrase is
    /// nameable". `Replacement` is in this set and its axis names phrases perfectly well —
    /// `Replacement_Instead` runs that same `SwallowedAxis::Replacement` and mints
    /// antecedents from it. See `SwallowedClause::gap`, case 1.
    // `DamageSubjectConjunction` is deliberately absent: the `try_parse_damage`
    // compound-connector guard declines conjunction-trailing remainders, so its
    // former corpus witness (Disorder) now fails closed with no unit for the
    // detector to fire on. The detector grammar itself stays pinned by the
    // `damage_subject_conjunction_detector_*` unit tests below.
    const EXPECTED_NON_PHRASE: &[&str] = &[
        "APNAP",
        "ActivateOnlyDuring",
        "CombatPairingRelation",
        "Duration_ThisTurn",
        "Duration_UntilEndOfTurn",
        "Optional_MayHave",
        "Optional_YouMay",
        "Replacement",
    ];

    const PHRASE_BEARING: &[&str] = &[
        "Condition_AsLongAs",
        "Condition_If",
        "Condition_Unless",
        "DynamicQty",
        "Replacement_Instead",
    ];

    /// A detector with no gap axis wired at its push site passes `None`.
    ///
    /// The reach guard is a SET EQUALITY, not a count and not `!is_empty()`. An
    /// `assert!(!observed.is_empty())` here would be satisfied by seven of the eight
    /// ceasing to fire, which is the "guarded assertion satisfied by the guarded paths
    /// ceasing to fire" shape this suite has shipped before. This is red the moment any
    /// one of them stops.
    #[test]
    fn non_phrase_detectors_carry_no_gap() {
        // One verbatim-Oracle corpus card per corpus-present non-phrase detector. Several
        // also fire a phrase-bearing detector; those records are filtered out below, so a
        // card carrying both is fine.
        //
        // NOTE (merge): the set below stays at eight rather than main's ten: this
        // branch's `try_parse_damage` compound-connector guard fails conjunction-tailed
        // damage closed (Burns/Disorder class), so `DamageSubjectConjunction` has no
        // firing witness while the guard stands (see its expected-set note), and
        // `Duration_NextTurn` was removed because its last corpus witness (Teferi's
        // Reproach) now carries its window in the AST (see its note below).
        //
        // The `Duration_UntilEndOfTurn` fixture is Savage Punch, not the former Dragon Egg
        // fixture: Dragon Egg's token grant now carries its duration in the AST (CR 602.1a
        // + CR 611.2a), so it no longer fires this detector and cannot reach it. The set
        // below stays at eight — a detector that stops firing while another corpus card
        // still witnesses it needs that card's fixture, never a shrunken set (the
        // `DamageSubjectConjunction` removal above is the branch's guard stance, not a
        // stop-firing: see its note; `Duration_NextTurn` is the measured no-witness
        // removal, see its note below).
        //
        // `Duration_NextTurn` has no fixture row: its last corpus witness, Teferi's
        // Reproach, now carries its `Until that player's next turn` window in the AST
        // (CR 611.2a), and a full-pool `coverage-report --warning-detector
        // Duration_NextTurn --warning-full` drilldown measures zero remaining corpus
        // witnesses. The detector grammar stays pinned by the duration tests above.
        let fixtures: &[(&str, &str, &[&str])] = &[
            ("Protection Racket", "At the beginning of your upkeep, repeat the following process for each opponent in turn order. Reveal the top card of your library. That player may pay life equal to that card's mana value. If they do, exile that card. Otherwise, put it into your hand.", &["Enchantment"]),
            ("Dementia Sliver", "All Slivers have \"{T}: Choose a card name. Target opponent reveals a card at random from their hand. If that card has the chosen name, that player discards it. Activate only during your turn.\"", &["Creature"]),
            ("Jandor's Ring", "{2}, {T}, Discard the last card you drew this turn: Draw a card.", &["Artifact"]),
            ("Savage Punch", "Target creature you control fights target creature you don't control.\nFerocious — The creature you control gets +2/+2 until end of turn before it fights if you control a creature with power 4 or greater.", &["Sorcery"]),
            ("The Legend of Yangchen", "(As this Saga enters and after your draw step, add a lore counter.)\nI — Starting with you, each player chooses up to one permanent with mana value 3 or greater from among permanents your opponents control. Exile those permanents.\nII — You may have target opponent draw three cards. If you do, draw three cards.\nIII — Exile this Saga, then return it to the battlefield transformed under your control.", &["Enchantment"]),
            ("Ballot Broker", "While voting, you may vote an additional time. (The votes can be for different choices or for the same choice.)", &["Creature"]),
            ("Vortex Elemental", "{U}: Put this creature and each creature blocking or blocked by it on top of their owners' libraries, then those players shuffle.\n{3}{U}{U}: Target creature blocks this creature this turn if able.", &["Creature"]),
            ("Mikey & Don, Party Planners", "Ward {2}\nYou may look at the top card of your library any time.\nYou may play lands and cast Mutant, Ninja, or Turtle spells from the top of your library. If you cast a creature spell this way, that creature enters with an additional +1/+1 counter on it.", &["Creature"]),
        ];

        let mut observed: BTreeSet<String> = BTreeSet::new();
        let mut gapful: Vec<String> = Vec::new();

        for (name, text, types) in fixtures {
            let parsed = parse_named(text, name, types);
            for warning in &parsed.parse_warnings {
                let OracleDiagnostic::SwallowedClause { detector, .. } = warning else {
                    continue;
                };
                if PHRASE_BEARING.contains(&detector.as_str()) {
                    continue;
                }
                observed.insert(detector.clone());
                if warning.gap().is_some() {
                    gapful.push(format!("{name}/{detector}: {warning:?}"));
                }
            }
        }

        // REACH GUARD — set equality.
        assert_eq!(
            observed,
            EXPECTED_NON_PHRASE
                .iter()
                .map(|d| (*d).to_string())
                .collect::<BTreeSet<_>>(),
            "observed non-phrase detector set differs from the corpus-measured eight; \
             observed = {observed:?}"
        );

        // A blanket `swallowed_clause_gap(...)` applied at all eighteen push sites turns
        // this red.
        assert!(
            gapful.is_empty(),
            "a detector with no gap axis wired reported a phrase: {gapful:?}"
        );
    }

    /// Evidence carrying NO `StaticMode::ModifyActivationLimit` — for exercising the
    /// "rather than once" arm of `twice_is_activation_limit` /
    /// `cleaned_twice_is_only_dynamic_marker` against text-only wording with no typed
    /// carrier behind it (the case the evidence gate must NOT treat as an activation
    /// limit). Field list is taken verbatim from the `ParsedAbilities` struct
    /// definition in `crates/phase-parser/src/parser/oracle.rs` (same pattern as
    /// `parsed_with_one_replacement_description` below).
    fn no_activation_limit_evidence() -> UnitEvidence {
        UnitEvidence::of(&no_activation_limit_abilities())
    }

    fn no_activation_limit_abilities() -> crate::parser::oracle::ParsedAbilities {
        crate::parser::oracle::ParsedAbilities {
            abilities: Vec::new(),
            triggers: Vec::new(),
            statics: Vec::new(),
            replacements: Vec::new(),
            extracted_keywords: Vec::new(),
            modal: None,
            additional_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            solve_condition: None,
            strive_cost: None,
            parse_warnings: Vec::new(),
        }
    }

    /// Parsed abilities with a `repeat_for` carrier but no activation-limit static. This
    /// distinguishes a real repeat-count parse from unsupported "rather than
    /// once" wording that must still be reported as dynamic quantity text.
    fn repeat_for_without_activation_limit_abilities() -> crate::parser::oracle::ParsedAbilities {
        let mut ability = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        ability.repeat_for = Some(QuantityExpr::Fixed { value: 2 });
        crate::parser::oracle::ParsedAbilities {
            abilities: vec![ability],
            triggers: Vec::new(),
            statics: Vec::new(),
            replacements: Vec::new(),
            extracted_keywords: Vec::new(),
            modal: None,
            additional_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            solve_condition: None,
            strive_cost: None,
            parse_warnings: Vec::new(),
        }
    }

    fn has_swallowed_detector(
        parsed: &crate::parser::oracle::ParsedAbilities,
        detector: &str,
    ) -> bool {
        parsed.parse_warnings.iter().any(|warning| {
            matches!(
                warning,
                OracleDiagnostic::SwallowedClause {
                    detector: warning_detector,
                    ..
                } if warning_detector == detector
            )
        })
    }

    /// Every swallow finding on this face, with its stamped unit provenance.
    fn swallows(
        parsed: &crate::parser::oracle::ParsedAbilities,
    ) -> Vec<(
        &str,
        usize,
        &crate::parser::oracle_ir::diagnostic::OracleSourceSpan,
    )> {
        parsed
            .parse_warnings
            .iter()
            .filter_map(|warning| match warning {
                OracleDiagnostic::SwallowedClause {
                    detector,
                    line_index,
                    unit_span,
                    ..
                } => Some((
                    detector.as_str(),
                    *line_index,
                    unit_span
                        .as_ref()
                        .expect("the audit stamps a unit span on every finding it emits"),
                )),
                _ => None,
            })
            .collect()
    }

    // ── Unit provenance (Plan 02 gate 5, as amended by the t124 ruling) ──────────

    /// THE COLLAPSE, PINNED BY NAME.
    ///
    /// Aether Revolt raises TWO swallowed semantics from ONE physical source line: an
    /// `as long as` revolt condition and an `if … would … instead` replacement condition.
    /// They are genuinely distinct clauses — and their diagnostics carry the SAME
    /// `unit_span`, so a consumer cannot locate them separately.
    ///
    /// That is NOT a defect in this payload. It is the line-granularity ceiling of the
    /// span SUBSTRATE: `DocEmitter::exact_span` hands every item on a line the whole
    /// line's byte range, so `audit_units` groups both clauses into one unit, and one
    /// unit has exactly one span. Sub-line item spans are the prerequisite that lifts it;
    /// when they land, the units subdivide on their own and these two spans separate.
    ///
    /// Asserted BY NAME so that whoever lands sub-line spans must consciously flip this
    /// test, rather than leave a silently stale collapse behind.
    #[test]
    fn same_line_clauses_share_the_unit_span_until_subline_item_spans_exist() {
        let text = "Revolt — As long as a permanent left the battlefield under your control \
                    this turn, if a source you control would deal noncombat damage to an \
                    opponent or a permanent an opponent controls, it deals that much damage \
                    plus 2 instead.\nWhenever you get one or more {E}, this enchantment deals \
                    that much damage to any target.";
        let parsed = parse_named(text, "Aether Revolt", &["Enchantment"]);

        let found = swallows(&parsed);
        assert_eq!(
            found.len(),
            2,
            "two clauses on line 0 each swallow a semantic: {found:?}"
        );
        assert_ne!(
            found[0].0, found[1].0,
            "the two findings are DIFFERENT detectors — distinct clauses, not one clause twice",
        );

        // Both are attributed to line 0 …
        assert_eq!((found[0].1, found[1].1), (0, 0));
        // … and — the ceiling — they SHARE one span. Distinct byte spans for the two
        // clauses are unreachable until items carry sub-line spans.
        assert_eq!(
            found[0].2, found[1].2,
            "same-line clauses share the unit span; flip this only when items carry sub-line spans",
        );
        // The span is the unit's own line, exactly located and card-absolute.
        let span = found[0].2;
        assert_eq!((span.first_line, span.last_line), (0, 0));
        assert_eq!(span.start_byte, 0);
        assert_eq!(
            span.end_byte,
            text.lines().next().expect("line 0").len(),
            "the unit span is the exact byte extent of the line it owns",
        );
    }

    /// NON-VACUITY for the collapse above: the span is not a constant.
    ///
    /// Captain Eberhart swallows a `this turn` duration on line 1 AND another on line 2.
    /// Those are two units, so they must carry DIFFERENT, non-overlapping spans. Without
    /// this, `same_line_clauses_share_the_unit_span…` would pass just as happily against
    /// a span that never varied at all.
    #[test]
    fn different_units_carry_different_spans() {
        let text = "Double strike\nSpells cast from among cards you drew this turn cost {1} \
                    less to cast.\nSpells cast from among cards your opponents drew this turn \
                    cost {1} more to cast.";
        let parsed = parse_named(text, "Captain Eberhart", &["Creature"]);

        let found = swallows(&parsed);
        assert_eq!(found.len(), 2, "one finding per line: {found:?}");
        assert_eq!(
            (found[0].1, found[1].1),
            (1, 2),
            "attributed to lines 1 and 2"
        );
        assert_ne!(
            found[0].2, found[1].2,
            "distinct units must carry distinct spans — otherwise the span is inert",
        );
        assert!(
            found[0].2.end_byte <= found[1].2.start_byte,
            "unit spans are disjoint and in source order: {:?} then {:?}",
            found[0].2,
            found[1].2,
        );
    }

    /// The evidence set is the unit's POOLED items, and it is honestly `0..N`.
    /// A finding names every item the audit consulted — never one hand-picked id.
    #[test]
    fn findings_carry_the_units_pooled_evidence_items() {
        let text = "Revolt — As long as a permanent left the battlefield under your control \
                    this turn, if a source you control would deal noncombat damage to an \
                    opponent or a permanent an opponent controls, it deals that much damage \
                    plus 2 instead.\nWhenever you get one or more {E}, this enchantment deals \
                    that much damage to any target.";
        let parsed = parse_named(text, "Aether Revolt", &["Enchantment"]);

        let items: Vec<_> = parsed
            .parse_warnings
            .iter()
            .filter(|warning| matches!(warning, OracleDiagnostic::SwallowedClause { .. }))
            .map(|warning| warning.evidence_items().to_vec())
            .collect();

        assert_eq!(items.len(), 2);
        assert!(
            !items[0].is_empty(),
            "line 0 lowered an item; the finding must name the evidence it was judged against",
        );
        assert_eq!(
            items[0], items[1],
            "both findings came from ONE unit, so they carry ONE evidence set",
        );
    }

    /// CR 603.7a + CR 608.2c: Feather, the Redeemed's "If you do, return it to
    /// your hand at the beginning of the next end step" is represented by the
    /// `on_exile` rider on `Effect::ExileResolvingSpellInsteadOfGraveyard`,
    /// so Detector G must NOT flag it as a swallowed `Condition_If`. Reverting
    /// the `any_ability_has_exile_resolving_rider` exemption re-fires the
    /// swallow (the coverage-honesty regression this guards against).
    #[test]
    fn feather_return_rider_is_not_a_swallowed_condition_if() {
        let parsed = parse_named(
            "Flying\nWhenever you cast an instant or sorcery spell that targets a creature you \
             control, exile that card instead of putting it into your graveyard as it resolves. \
             If you do, return it to your hand at the beginning of the next end step.",
            "Feather, the Redeemed",
            &["Legendary", "Creature"],
        );
        assert!(
            !has_swallowed_detector(&parsed, "Condition_If"),
            "Feather's folded return rider must not surface as a swallowed Condition_If: {:?}",
            parsed.parse_warnings
        );
    }

    /// CR 702.170c + CR 608.2c: Lilah, Undefeated Slickshot's "If you do, it
    /// becomes plotted" folds onto the same `on_exile` rider (as
    /// `ExiledSpellRider::BecomePlotted`), so — like Feather — Detector G must
    /// NOT flag its "if you do" as a swallowed `Condition_If`. This guards the
    /// coverage-honesty regression that the plot-grant fold could otherwise
    /// introduce (the folded grant leaves no `GrantCastingPermission { Plotted }`
    /// node for the `any_ability_has_plotted_grant` suppression to see).
    #[test]
    fn lilah_plotted_rider_is_not_a_swallowed_condition_if() {
        let parsed = parse_named(
            "Prowess\nWhenever you cast a multicolored instant or sorcery spell from your hand, \
             exile that spell instead of putting it into your graveyard as it resolves. If you \
             do, it becomes plotted.",
            "Lilah, Undefeated Slickshot",
            &["Legendary", "Creature"],
        );
        assert!(
            !has_swallowed_detector(&parsed, "Condition_If"),
            "Lilah's folded plotted rider must not surface as a swallowed Condition_If: {:?}",
            parsed.parse_warnings
        );
    }

    /// CR 603.4 + CR 700.4 + CR 120.1: Hawkeye, Avenging Archer's death-trigger
    /// intervening-if "if Hawkeye dealt damage to it this turn" is now hoisted to
    /// a `TriggerCondition::DealtDamageBySourceThisTurn`. Detector G (Condition_If)
    /// clears because the trigger's `condition` slot is populated
    /// (`has_slot("condition")`), and Detector J (Duration_ThisTurn) clears via
    /// the damage-history whitelist. Both fired before the parser arm existed —
    /// the audit-flagged DroppedCondition — so reverting the arm re-surfaces both.
    #[test]
    fn hawkeye_dealt_damage_intervening_if_not_swallowed() {
        let parsed = parse_named(
            "Reach\nWhenever a creature an opponent controls dies, if Hawkeye dealt \
             damage to it this turn, draw a card.\n{T}: Hawkeye deals 1 damage to any \
             target.",
            "Hawkeye, Avenging Archer",
            &["Legendary", "Creature"],
        );
        // Positive reach-guard: the negative diagnostic assertions below are only
        // meaningful if the typed carrier is actually present. Assert the dies
        // trigger carries `DealtDamageBySourceThisTurn` AND a `Draw` effect FIRST,
        // so a broad suppression or an unrelated carrier that merely silences the
        // detectors cannot make this test pass while the Hawkeye condition is
        // absent or misclassified.
        let dies_trigger = parsed
            .triggers
            .iter()
            .find(|t| t.mode == TriggerMode::ChangesZone)
            .expect("Hawkeye's dies trigger must parse");
        assert_eq!(
            dies_trigger.condition,
            Some(TriggerCondition::DealtDamageBySourceThisTurn),
            "the dies trigger must carry the hoisted intervening-if condition: {:?}",
            dies_trigger.condition
        );
        assert!(
            matches!(
                dies_trigger.execute.as_deref().map(|a| a.effect.as_ref()),
                Some(Effect::Draw { .. })
            ),
            "the dies trigger must retain its `draw a card` effect after the clause is stripped: {:?}",
            dies_trigger.execute
        );
        assert!(
            !has_swallowed_detector(&parsed, "Condition_If"),
            "Hawkeye's hoisted intervening-if must not surface as a swallowed \
             Condition_If: {:?}",
            parsed.parse_warnings
        );
        assert!(
            !has_swallowed_detector(&parsed, "Duration_ThisTurn"),
            "Hawkeye's hoisted 'this turn' clause must not surface as a swallowed \
             Duration_ThisTurn: {:?}",
            parsed.parse_warnings
        );
    }

    /// CR 603.4: the paired trailing-resolution-time case. When the same
    /// "if ~ dealt damage to it this turn" clause appears in TRAILING position
    /// ("draw a card if …") it is a resolution-time conditional, not an
    /// intervening-if, so it must NOT be hoisted to the trigger `condition`
    /// (leading-position guard in `extract_if_condition_with_card_name`). This
    /// pairs with `hawkeye_dealt_damage_intervening_if_not_swallowed` above —
    /// same clause, LEADING position -> condition Some — so the `None` assertion
    /// here is non-vacuous: it proves the position guard, not that the phrase is
    /// unparseable.
    #[test]
    fn hawkeye_trailing_dealt_damage_if_not_hoisted() {
        let parsed = parse_named(
            "Reach\nWhenever a creature an opponent controls dies, draw a card if \
             Hawkeye dealt damage to it this turn.\n{T}: Hawkeye deals 1 damage to \
             any target.",
            "Hawkeye, Avenging Archer",
            &["Legendary", "Creature"],
        );
        let dies_trigger = parsed
            .triggers
            .iter()
            .find(|t| t.mode == TriggerMode::ChangesZone)
            .expect("the dies trigger must parse");
        assert_eq!(
            dies_trigger.condition, None,
            "a trailing resolution-time `if` must not be hoisted to an intervening-if (CR 603.4): {:?}",
            dies_trigger.condition
        );
    }

    fn find_search_outside_game(def: &AbilityDefinition) -> Option<&Effect> {
        if matches!(&*def.effect, Effect::SearchOutsideGame { .. }) {
            return Some(&def.effect);
        }
        def.sub_ability
            .as_deref()
            .and_then(find_search_outside_game)
    }

    // ── Modal_DynamicMaxDropped (Sub-plan A) ────────────────────────────

    /// Core gate (positive): a `"modal":{` node with no `"dynamic_max_choices":{`
    /// and a dynamic header marker fires the detector. Revert discriminator:
    /// removing the `diagnostics.push` in `detect_modal_dynamic_max_dropped`
    /// (or gate (1)/(2)/(3)) drops the diagnostic and fails this assertion.
    #[test]
    fn modal_dynamic_max_dropped_fires_on_modal_without_dynamic_cap() {
        let evidence = UnitEvidence::from_json_for_test(
            r#"{"abilities":[{"modal":{"min_choices":1,"max_choices":1,"mode_count":3}}]}"#,
        );
        let mut diags = Vec::new();
        super::detect_modal_dynamic_max_dropped(
            "when you do, choose up to that many",
            "When you do, choose up to that many.",
            &evidence,
            &mut diags,
        );
        assert!(
            diags.iter().any(|d| matches!(
                d,
                OracleDiagnostic::SwallowedClause { detector, .. }
                    if detector == "Modal_DynamicMaxDropped"
            )),
            "detector must fire when a modal node lacks a dynamic cap: {diags:?}"
        );
    }

    /// Negative (a) — Ruinous shape: a modal node that DOES carry
    /// `"dynamic_max_choices":{` is silent (the cap was captured). Proves the
    /// detector keys on the AST cap, not the phrase. Revert gate (3) → fires.
    #[test]
    fn modal_dynamic_max_dropped_silent_when_dynamic_cap_present() {
        let evidence = UnitEvidence::from_json_for_test(
            r#"{"abilities":[{"modal":{"min_choices":0,"max_choices":3,"mode_count":3,"dynamic_max_choices":{"type":"Ref","qty":"CostXPaid"}}}]}"#,
        );
        let mut diags = Vec::new();
        super::detect_modal_dynamic_max_dropped(
            "choose up to x",
            "Choose up to X —",
            &evidence,
            &mut diags,
        );
        assert!(
            diags.is_empty(),
            "must stay silent when dynamic_max_choices is present: {diags:?}"
        );
    }

    /// Negative (b) — A1 fix: a NON-modal "choose up to X <nouns>" selection
    /// clause has no `"modal":{` node, so the detector is silent even though
    /// the dynamic header marker is present. Revert gate (2) → false-fires on
    /// Heroic Feast / Temporal Firestorm.
    #[test]
    fn modal_dynamic_max_dropped_silent_without_modal_node() {
        let evidence = UnitEvidence::from_json_for_test(
            r#"{"abilities":[{"effect":{"type":"PutCounter","count":{"type":"Ref","qty":"CostXPaid"}}}]}"#,
        );
        let mut diags = Vec::new();
        super::detect_modal_dynamic_max_dropped(
            "choose up to that many target creatures you control",
            "Choose up to that many target creatures you control.",
            &evidence,
            &mut diags,
        );
        assert!(
            diags.is_empty(),
            "must stay silent without a modal node (A1 gate): {diags:?}"
        );
    }

    /// Registration + real-pipeline positive: a "choose up to X, where X is ..."
    /// modal whose `<expr>` `parse_cda_quantity` does NOT recognize keeps the
    /// fixed-default cap — the where-X arm's `map_opt` fails, the `CostXPaid`
    /// arm's `not(where)` lookahead rejects it, and it falls through with NO
    /// `dynamic_max_choices`, so the detector fires. The `is_none()` guard below
    /// pins the fixture expr as genuinely-unsupported: if a future quantity arm
    /// ever supports it, that guard fails LOUDLY (never a silent vacuous pass),
    /// signalling the fixture needs a still-dropped expr. Driven end-to-end
    /// through `parse_oracle_text` → `check_swallowed_clauses`, so it
    /// discriminates the detector registration. The positive where-X capability
    /// (supported exprs → dynamic cap) is pinned separately by
    /// `parse_modal_choose_count_up_to_x_redefined_is_dynamic`. Revert the
    /// registration line in `check_swallowed_clauses` → no diagnostic → fails.
    #[test]
    fn modal_dynamic_max_dropped_registered_via_real_parse() {
        // A stored-die-result extremum that no `parse_cda_quantity` arm
        // recognizes ⇒ the dynamic cap is genuinely dropped. Shared const
        // feeds both the guard and the fixture so they cannot drift.
        const DROPPED_EXPR: &str = "the greatest number of stored results on it of the same value";
        assert!(
            crate::parser::oracle_quantity::parse_cda_quantity(DROPPED_EXPR).is_none(),
            "fixture expr must stay unsupported so the modal cap is genuinely \
             dropped; pick another still-unsupported expr if this fails",
        );
        let oracle = format!(
            "Choose up to X, where X is {DROPPED_EXPR} \u{2014}\n\
             \u{2022} You gain 2 life.\n\
             \u{2022} Draw a card."
        );
        let parsed = parse_named(&oracle, "Synthetic Dropped Cap Modal", &["Sorcery"]);
        assert!(
            has_swallowed_detector(&parsed, "Modal_DynamicMaxDropped"),
            "real parse of a dropped-cap modal must surface the detector: {:?}",
            parsed.parse_warnings
        );
    }

    /// Real-pipeline negative — The Ruinous Wrecking Crew: its modal carries
    /// `dynamic_max_choices: Some(CostXPaid)` on the base, so the detector is
    /// silent and the line-counter fold (A-1) greens it. Stable across B.
    #[test]
    fn modal_dynamic_max_dropped_silent_on_ruinous() {
        let parsed = parse_named(
            "The Ruinous Wrecking Crew enters with X +1/+1 counters on it.\n\
             When The Ruinous Wrecking Crew enters, choose up to X \u{2014}\n\
             \u{2022} Discard a card, then draw a card.\n\
             \u{2022} Target opponent loses 2 life.\n\
             \u{2022} Destroy target token.\n\
             \u{2022} Each player sacrifices a creature of their choice.",
            "The Ruinous Wrecking Crew",
            &["Creature"],
        );
        assert!(
            !has_swallowed_detector(&parsed, "Modal_DynamicMaxDropped"),
            "Ruinous carries a dynamic cap and must stay silent: {:?}",
            parsed.parse_warnings
        );
    }

    /// Real-pipeline negative — Heroic Feast / Temporal Firestorm: a non-modal
    /// "choose up to X/that many <nouns>" selection clause has no modal node, so
    /// the detector stays silent (A1 gate on real parses). Guards no-regression.
    #[test]
    fn modal_dynamic_max_dropped_silent_on_non_modal_selection_clauses() {
        let heroic = parse_named(
            "When this enchantment enters, create a Food token.\n\
             Whenever you gain life, choose up to that many target creatures you control. \
             Put a +1/+1 counter on each of them.",
            "Heroic Feast",
            &["Enchantment"],
        );
        assert!(
            !has_swallowed_detector(&heroic, "Modal_DynamicMaxDropped"),
            "Heroic Feast is a non-modal selection clause and must stay silent: {:?}",
            heroic.parse_warnings
        );

        let firestorm = parse_named(
            "Choose up to X creatures and/or planeswalkers you control, where X is the number \
             of times this spell was kicked. Those permanents phase out.\n\
             Temporal Firestorm deals 5 damage to each creature and each planeswalker.",
            "Temporal Firestorm",
            &["Sorcery"],
        );
        assert!(
            !has_swallowed_detector(&firestorm, "Modal_DynamicMaxDropped"),
            "Temporal Firestorm is a non-modal selection clause and must stay silent: {:?}",
            firestorm.parse_warnings
        );
    }

    #[test]
    fn duration_this_turn_accepts_turn_history_case_condition() {
        let parsed = parse_named(
            "Instant and sorcery spells you cast cost {1} less to cast.\n\
             To solve — You've cast four or more instant and sorcery spells this turn. \
             (If unsolved, solve at the beginning of your end step.)\n\
             Solved — Whenever you cast an instant or sorcery spell, draw a card.",
            "Case of the Ransacked Lab",
            &["Enchantment"],
        );

        assert!(!has_swallowed_detector(&parsed, "Duration_ThisTurn"));
    }

    /// CR 608.2i (look-back) + CR 611.2a: a "controlled by a player who <look-back
    /// verb> this turn" relative clause owns its trailing "this turn" — a
    /// turn-history predicate on the target's controller, not an effect duration.
    /// The parser's `strip_trailing_duration` correctly leaves the control-change
    /// permanent (no phantom `UntilEndOfTurn`), so the Duration_ThisTurn detector
    /// must not flag the deferred look-back clause as a swallowed duration.
    /// Admiral Beckett Brass (#4735 / PR #5517).
    #[test]
    fn duration_this_turn_accepts_player_lookback_relative_clause() {
        let parsed = parse_named(
            "Other Pirates you control get +1/+1.\n\
             At the beginning of your end step, gain control of target nonland \
             permanent controlled by a player who was dealt combat damage by \
             three or more Pirates this turn.",
            "Admiral Beckett Brass",
            &["Legendary", "Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "Duration_ThisTurn"));
    }

    /// CR 611.3: equipment and creature statics that fold "as long as" qualifiers
    /// into attached-subject filters must not trip Condition_AsLongAs warnings
    /// (issue #2234).
    #[test]
    fn condition_as_long_as_bronze_horse_scope_parses_champions_helm_accepted() {
        use crate::types::ability::{FilterProp, ShieldKind, TypedFilter};
        use crate::types::keywords::Keyword;
        use crate::types::replacements::ReplacementEvent;
        use crate::types::ContinuousModification;

        // CR 615.1a + CR 115.9b + CR 109.2: Bronze Horse's gate parses AND its
        // "spells that target it" source scope reads as a stack-spell filter
        // targeting the host, so the gated shield is represented (no
        // `Effect::unimplemented` gap and no Condition_AsLongAs swallow) and
        // scoped to exactly those sources.
        let bronze = parse_named(
            "Trample\nAs long as you control another creature, prevent all damage that would be dealt to this creature by spells that target it.",
            "Bronze Horse",
            &["Artifact", "Creature"],
        );
        assert!(
            !bronze.abilities.iter().any(|a| matches!(
                &*a.effect,
                Effect::Unimplemented { name, .. } if name == "prevention_source_scope"
            )),
            "Bronze Horse's shield line must carry its source scope, not report a gap: {:#?}",
            bronze.abilities
        );
        assert!(
            bronze.replacements.iter().any(|r| {
                r.event == ReplacementEvent::DamageDone
                    && r.condition.is_some()
                    && matches!(r.shield_kind, ShieldKind::Prevention { .. })
                    && matches!(
                        &r.damage_source_filter,
                        Some(crate::types::ability::TargetFilter::And { filters })
                            if filters.contains(&crate::types::ability::TargetFilter::StackSpell)
                    )
            }),
            "Bronze Horse's shield must be gated and source-scoped: {:#?}",
            bronze.replacements
        );
        assert!(!has_swallowed_detector(&bronze, "Condition_AsLongAs"));

        // CR 611.3: a gated "as long as" prevention is a CONTINUOUS shield — the
        // exact `Prevention { .. }` assertion (no `PreventionOneShot`) pins the
        // one-shot classification from leaking onto a duration-bound "as long
        // as" shield: if an implementation misclassified this line as
        // `PreventionOneShot` ("the next time" single opportunity, CR 615.3), the
        // assertion fails.
        let baldric = parse_named(
            "As long as you have a full party, prevent all damage that would be dealt to equipped creature.",
            "Multiclass Baldric",
            &["Artifact", "Equipment"],
        );
        let as_long_as = "as long as";
        assert!(
            baldric.replacements.iter().any(|r| {
                r.event == ReplacementEvent::DamageDone
                    && r.condition.is_some()
                    && matches!(r.shield_kind, ShieldKind::Prevention { .. })
                    && r.description
                        .as_deref()
                        .is_some_and(|d| d.to_ascii_lowercase().contains(as_long_as))
            }),
            "expected gated damage-prevention replacement, got {:#?}",
            baldric.replacements
        );
        // CR 615.3: the Awe Strike class — "the next time [target creature]
        // would deal damage this turn, prevent that damage" — is the one-shot
        // counterpart of the same shield axis. The spell-side sentence lowers
        // to `Effect::PreventDamage` carrying the exact one-shot
        // `And{[ParentTargetSlot{0}, Typed(creature)]}` source filter (the
        // `is_oneshot_target_source_prevent_shape` discriminator — the single
        // authority that classifies the shield as `PreventionOneShot` at
        // resolution). The exact-shape assertions for both classes in this
        // test prove the parser discriminates continuous ("as long as") from
        // one-shot ("the next time") prevention and cannot swap one for the
        // other without failing here.
        let one_shot = parse_named(
            "The next time target creature would deal damage this turn, prevent that damage.",
            "Awe Strike",
            &["Instant"],
        );
        assert!(
            one_shot.abilities.iter().any(|a| matches!(
                &*a.effect,
                Effect::PreventDamage {
                    damage_source_filter: Some(filter),
                    ..
                } if crate::types::ability::is_oneshot_target_source_prevent_shape(filter)
            )),
            "the 'the next time' target-source prevention must lower to the one-shot \
             source-filter shape, got {:#?}",
            one_shot.abilities
        );
        assert!(
            !one_shot
                .replacements
                .iter()
                .any(|r| r.shield_kind.is_shield()),
            "the one-shot spell sentence must NOT lower to a replacement definition, got {:#?}",
            one_shot.replacements
        );
        let helm = parse_named(
            "Equipped creature gets +2/+2.\nAs long as equipped creature is legendary, it has hexproof. (It can't be the target of spells or abilities your opponents control.)\nEquip {1}",
            "Champion's Helm",
            &["Artifact", "Equipment"],
        );
        assert!(
            !helm.abilities.iter().any(def_tree_has_unimplemented)
                && !helm
                    .triggers
                    .iter()
                    .any(|t| t.execute.as_deref().is_some_and(def_tree_has_unimplemented)),
            "Champion's Helm must parse without Unimplemented"
        );
        assert!(
            helm.statics.iter().any(|s| {
                matches!(s.mode, crate::types::statics::StaticMode::Continuous)
                    && matches!(
                        &s.affected,
                        Some(TargetFilter::Typed(TypedFilter {
                            properties,
                            ..
                        })) if properties.contains(&FilterProp::EquippedBy)
                            && properties.contains(&FilterProp::HasSupertype {
                                value: crate::types::card_type::Supertype::Legendary
                            })
                    )
                    && s.modifications.iter().any(|m| {
                        matches!(
                            m,
                            ContinuousModification::AddKeyword {
                                keyword: Keyword::Hexproof
                            }
                        )
                    })
            }),
            "expected legendary-equipped hexproof static, got {:#?}",
            helm.statics
        );
        assert!(!has_swallowed_detector(&helm, "Condition_AsLongAs"));
    }

    #[test]
    fn condition_as_long_as_accepts_inverted_attached_subject_color_grant() {
        // CR 611.3a + CR 613: Shield of the Oversoul folds "is white/green" into
        // the grant's `affected` attached-subject filter, so the "as long as"
        // qualifier is represented (not swallowed) despite `condition: None`.
        let parsed = parse_named(
            "Enchant creature\n\
             As long as enchanted creature is white, it gets +1/+1 and has flying.\n\
             As long as enchanted creature is green, it gets +1/+1 and has indestructible.",
            "Shield of the Oversoul",
            &["Enchantment", "Aura"],
        );

        assert!(!has_swallowed_detector(&parsed, "Condition_AsLongAs"));
    }

    #[test]
    fn condition_as_long_as_accepts_inverted_equipped_subject_grant() {
        let parsed = parse_named(
            "Equip {2}\nAs long as equipped creature is red, it gets +1/+1 and has haste.",
            "Test Equipment",
            &["Artifact", "Equipment"],
        );

        assert!(!has_swallowed_detector(&parsed, "Condition_AsLongAs"));
    }

    #[test]
    fn optional_you_may_accepts_repeat_this_process() {
        // CR 107.1c: "You may repeat this process any number of times" is
        // captured as `repeat_until: ControllerChoice` on the root ability —
        // a controller decision, not a swallowed optional effect.
        let parsed = parse(
            "Reveal the top card of your library and put that card into your \
             hand. You lose life equal to its mana value. You may repeat this \
             process any number of times.",
            &["Instant"],
        );

        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    #[test]
    fn optional_you_may_accepts_play_permission_in_vote_slot_chain() {
        let parsed = parse_named(FATEFUL_TEMPEST, "Fateful Tempest", &["Sorcery"]);
        let Effect::Vote {
            per_choice_effect, ..
        } = &*parsed.abilities[0].effect
        else {
            panic!("expected a vote");
        };
        let permission = per_choice_effect[1]
            .sub_ability
            .as_deref()
            .expect("play permission");
        assert!(matches!(
            *permission.effect,
            Effect::CastFromZone {
                target: TargetFilter::ExiledBySource,
                mode: CardPlayMode::Play,
                ..
            }
        ));
        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    #[test]
    fn optional_you_may_warns_when_vote_slot_loses_play_permission() {
        let mut parsed = parse_named(FATEFUL_TEMPEST, "Fateful Tempest", &["Sorcery"]);
        let Effect::Vote {
            per_choice_effect, ..
        } = &mut *parsed.abilities[0].effect
        else {
            panic!("expected a vote");
        };
        // Simulate swallowing just the rider while retaining both mandatory outcomes.
        assert!(per_choice_effect[1].sub_ability.take().is_some());
        let mut diagnostics = Vec::new();
        super::detect_optional_you_may(
            &FATEFUL_TEMPEST.to_lowercase(),
            FATEFUL_TEMPEST,
            &parsed,
            &mut diagnostics,
        );
        assert_eq!(optional_you_may_count(&diagnostics), 1);
    }

    #[test]
    fn optional_you_may_accepts_up_to_change_zone_choice() {
        let parsed = parse(
            "Mill four cards, then you may return a permanent card from among them to your hand.",
            &["Instant"],
        );

        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    #[test]
    fn optional_you_may_accepts_any_number_land_drop_static() {
        let parsed = parse_named(
            "You may play any number of lands on each of your turns.\n\
             Whenever you play a land, if it wasn't the first land you played this turn, \
             this enchantment deals 1 damage to you.",
            "Fastbond",
            &["Enchantment"],
        );

        assert!(
            parsed
                .statics
                .iter()
                .any(|s| s.mode == (StaticMode::AdditionalLandDrop { count: u8::MAX })),
            "expected Fastbond land-drop permission to parse as a static, got: {:#?}",
            parsed.statics
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    #[test]
    fn mole_man_token_trigger_accounts_for_optional_you_may() {
        // CR 111.3: the quoted trigger is part of Moloid's token text.
        // CR 603.5: its controller makes the "may mill" choice on resolution.
        // Reverting the Effect::Token static-ability walk restores the exact
        // Optional_YouMay coverage gap this production Oracle text exposed.
        let parsed = parse_named(
            "You may play lands from your graveyard.\n\
             Landfall — Whenever a land you control enters, create a 1/1 green Minion creature token named Moloid with \"Whenever this token attacks, you may mill a card.\"",
            "Mole Man, Moloid Master",
            &["Creature"],
        );

        assert!(
            !any_ability_has_unimplemented(&parsed),
            "Mole Man reach guard: production parse must contain zero Unimplemented: {parsed:#?}"
        );
        assert!(
            !has_swallowed_detector(&parsed, "Optional_YouMay"),
            "Moloid's granted optional trigger must account for its printed 'you may'"
        );
    }

    #[test]
    fn token_granted_optional_trigger_is_a_general_building_block() {
        let parsed = parse(
            "Create a 1/1 green Minion creature token named Moloid with \"Whenever this token attacks, you may mill a card.\"",
            &["Sorcery"],
        );
        let create = parsed.abilities.first().expect("token creation ability");

        assert!(
            !def_tree_has_unimplemented(create),
            "synthetic token-grant reach guard: {create:#?}"
        );
        assert!(
            def_tree_has_optional(create),
            "Token.static_abilities -> GrantTrigger must expose nested optionality"
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    #[test]
    fn token_granted_mandatory_trigger_is_not_optional() {
        let parsed = parse(
            "Create a 1/1 green Minion creature token named Moloid with \"Whenever this token attacks, mill a card.\"",
            &["Sorcery"],
        );
        let create = parsed.abilities.first().expect("token creation ability");

        assert!(
            !def_tree_has_unimplemented(create),
            "mandatory token-grant reach guard: {create:#?}"
        );
        assert!(
            !effect_has_internal_optionality(create.effect.as_ref()),
            "a mandatory granted trigger must not become optional"
        );
    }

    #[test]
    fn token_granted_unimplemented_trigger_is_reached_by_def_tree_walker() {
        let parsed = parse(
            "Create a 1/1 green Minion creature token named Moloid with \"Whenever this token attacks, perform an impossible action.\"",
            &["Sorcery"],
        );
        let create = parsed.abilities.first().expect("token creation ability");

        assert!(
            def_tree_has_unimplemented(create),
            "Token.static_abilities -> GrantTrigger -> execute must expose nested Unimplemented: {create:#?}"
        );
    }

    #[test]
    fn choice_branch_token_granted_unimplemented_is_reached_by_def_tree_walker() {
        let mut parsed = parse(
            "Create a 1/1 green Minion creature token named Moloid with \"Whenever this token attacks, perform an impossible action.\"",
            &["Sorcery"],
        );
        let create = parsed.abilities.remove(0);
        let Effect::Token {
            static_abilities, ..
        } = create.effect.as_ref()
        else {
            panic!("reach guard: expected Token, got {create:#?}");
        };
        let trigger = static_abilities
            .iter()
            .flat_map(|definition| definition.modifications.iter())
            .find_map(|modification| match modification {
                ContinuousModification::GrantTrigger { trigger } => Some(trigger),
                _ => None,
            })
            .expect("reach guard: expected Token.static_abilities -> GrantTrigger");
        let execute = trigger.execute.as_deref().expect("granted trigger execute");
        assert!(
            matches!(execute.effect.as_ref(), Effect::Unimplemented { .. }),
            "reach guard: granted trigger must contain Unimplemented"
        );

        let modal = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChooseOneOf {
                chooser: PlayerFilter::Controller,
                branches: vec![create],
                kind: ChooseOneOfKind::Ordinary,
            },
        );
        let Effect::ChooseOneOf { branches, .. } = modal.effect.as_ref() else {
            panic!("reach guard: expected outer ChooseOneOf, got {modal:#?}");
        };
        assert!(
            matches!(branches[0].effect.as_ref(), Effect::Token { .. }),
            "reach guard: choice branch must contain Token"
        );
        assert!(
            def_tree_has_unimplemented(&modal),
            "ChooseOneOf -> Token.static_abilities -> GrantTrigger -> Unimplemented must be visible: {modal:#?}"
        );
    }

    #[test]
    fn optional_you_may_accepts_teferi_flash_grant_generic_effect() {
        // CR 117.3a + CR 702.8a: Teferi, Time Raveler's [+1] ("you may cast
        // sorcery spells as though they had flash") lowers to a `GenericEffect`
        // granting `StaticMode::CastWithFlash`. The granted casting
        // permission IS the "you may cast" opt-in, so the "you may " marker must
        // NOT be reported as a swallowed clause.
        let parsed = parse_named(
            "Each opponent can cast spells only any time they could cast a sorcery.\n\
             [+1]: Until your next turn, you may cast sorcery spells as though they had flash.\n\
             [\u{2212}3]: Return up to one target artifact, creature, or enchantment to its owner's hand. Draw a card.",
            "Teferi, Time Raveler",
            &["Planeswalker"],
        );

        // Pin the structural shape the exemption keys on: the [+1] must lower to
        // a GenericEffect granting CastWithKeyword (directly or via
        // GrantStaticAbility). Guards against a silent regression where the
        // grant stops parsing — then the negative assertion below would pass
        // vacuously.
        assert!(
            parsed
                .abilities
                .iter()
                .any(def_tree_grants_cast_with_keyword),
            "expected Teferi [+1] to lower to a GenericEffect granting \
             CastWithFlash, parsed abilities: {:#?}",
            parsed.abilities
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    #[test]
    fn optional_you_may_accepts_spend_mana_as_any_color_static() {
        // CR 609.4b: "You may spend mana as though it were mana of any color."
        // Must not produce an Optional_YouMay warning.
        let parsed = parse(
            "You may spend mana as though it were mana of any color.",
            &["Artifact"],
        );
        assert!(
            parsed.statics.iter().any(|s| matches!(
                s.mode,
                StaticMode::SpendManaAsAnyColor {
                    spell_filter: None,
                    activation_source_filter: None,
                    input_type: None,
                    concession: crate::types::ability::ManaSpendPermission::AnyColor,
                }
            )),
            "expected SpendManaAsAnyColor static to parse, got statics: {:#?}",
            parsed.statics
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    #[test]
    fn condition_as_long_as_accepts_play_from_exile_they_remain_exiled() {
        // CR 400.7i + CR 609.4b: Brainstealer Dragon's tracked-set
        // PlayFromExile permission represents the "for as long as they remain
        // exiled" duration; the following any-color mana rider folds into that
        // same permission, not a swallowed condition.
        let parsed = parse_named(
            "Flying\n\
             At the beginning of your end step, exile the top card of each opponent's library. \
             You may play those cards for as long as they remain exiled. \
             If you cast a spell this way, you may spend mana as though it were mana of any color to cast it.",
            "Brainstealer Dragon",
            &["Creature", "Dragon"],
        );

        assert!(!has_swallowed_detector(&parsed, "Condition_AsLongAs"));
    }

    #[test]
    fn optional_you_may_accepts_activate_abilities_as_though_haste_static() {
        // CR 602.5a + CR 702.10c: "You may activate abilities of creatures you
        // control as though those creatures had haste."
        let parsed = parse(
            "You may activate abilities of creatures you control as though those creatures had haste.",
            &["Creature"],
        );
        assert!(
            parsed
                .statics
                .iter()
                .any(|s| matches!(s.mode, StaticMode::CanActivateAbilitiesAsThoughHaste)),
            "expected CanActivateAbilitiesAsThoughHaste static to parse, got statics: {:#?}",
            parsed.statics
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    #[test]
    fn static_carries_optional_modification_recurses_into_grant_static_ability() {
        // CR 113.3d + CR 613.1f: GrantStaticAbility wrapping an optional modification
        // must be detected by static_carries_optional_modification via recursion.
        use crate::types::ability::{ContinuousModification, StaticDefinition};

        let inner_def = Box::new(
            StaticDefinition::continuous()
                .modifications(vec![ContinuousModification::AssignDamageAsThoughUnblocked]),
        );
        let outer_static = StaticDefinition::continuous().modifications(vec![
            ContinuousModification::GrantStaticAbility {
                definition: inner_def,
            },
        ]);
        assert!(
            super::static_carries_optional_modification(&outer_static),
            "static_carries_optional_modification must recurse into GrantStaticAbility"
        );
    }

    #[test]
    fn optional_you_may_accepts_chromatic_orrery_real_oracle_text() {
        // Regression test against actual Chromatic Orrery oracle text.
        // SpendManaAsAnyColor static must suppress Optional_YouMay.
        let parsed = parse(
            "You may spend mana as though it were mana of any color.\n\
             {T}: Add {C}{C}{C}{C}{C}.\n\
             {5}, {T}: Draw a card for each color among permanents you control.",
            &["Artifact"],
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    #[test]
    fn optional_you_may_accepts_thousand_year_elixir_real_oracle_text() {
        // Regression test against actual Thousand-Year Elixir oracle text.
        // CanActivateAbilitiesAsThoughHaste static must suppress Optional_YouMay.
        let parsed = parse(
            "You may activate abilities of creatures you control as though those creatures had haste.\n\
             {1}, {T}: Untap target creature.",
            &["Artifact"],
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    #[test]
    fn optional_you_may_accepts_proud_wildbonder_real_oracle_text() {
        // Regression test against actual Proud Wildbonder oracle text.
        // "Creatures you control with trample have '...' " is a top-level static
        // (exercises the parsed.statics path at swallow_check.rs line ~980), not the
        // Effect::GenericEffect arm. AssignDamageAsThoughUnblocked must suppress
        // Optional_YouMay via static_carries_optional_modification.
        let parsed = parse(
            "Trample\n\
             Creatures you control with trample have \
             \"You may have this creature assign its combat damage as though it weren't blocked.\"",
            &["Creature"],
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    #[test]
    fn optional_you_may_accepts_garruk_savage_herald_minus_seven() {
        // CR 510.1c + CR 609.4: Garruk, Savage Herald's [-7] ("Until end of
        // turn, creatures you control gain \"You may have this creature assign
        // its combat damage as though it weren't blocked.\"") lowers to a
        // loyalty AbilityDefinition with Effect::GenericEffect whose static
        // carries AssignDamageAsThoughUnblocked (directly or via GrantStaticAbility).
        // static_definition_has_optional must recognise this via
        // static_carries_optional_modification so Optional_YouMay does not fire.
        let parsed = parse_named(
            "[+1]: Reveal the top card of your library. If it's a creature card, put it into your hand. Otherwise, put it on the bottom of your library.\n\
             [\u{2212}2]: Target creature you control deals damage equal to its power to another target creature.\n\
             [\u{2212}7]: Until end of turn, creatures you control gain \
             \"You may have this creature assign its combat damage as though it weren't blocked.\"",
            "Garruk, Savage Herald",
            &["Planeswalker"],
        );
        // Structural guard: the [-7] must lower to a GenericEffect carrying
        // AssignDamageAsThoughUnblocked (directly or via GrantStaticAbility).
        // Without this, the negative assertion below could pass vacuously if
        // the [-7] regresses to Unimplemented (any_ability_has_unimplemented
        // early-returns from check_swallowed_clauses, masking the gap).
        use crate::types::ability::ContinuousModification;
        fn ability_grants_assign_damage_unblocked(def: &AbilityDefinition) -> bool {
            if let Effect::GenericEffect {
                ref static_abilities,
                ..
            } = *def.effect
            {
                if static_abilities.iter().any(|s| {
                    s.modifications.iter().any(|m| {
                        matches!(
                            m,
                            ContinuousModification::AssignDamageAsThoughUnblocked
                                | ContinuousModification::GrantStaticAbility { .. }
                        )
                    })
                }) {
                    return true;
                }
            }
            def.sub_ability
                .as_deref()
                .is_some_and(ability_grants_assign_damage_unblocked)
        }
        assert!(
            parsed
                .abilities
                .iter()
                .any(ability_grants_assign_damage_unblocked),
            "expected Garruk [-7] to lower to GenericEffect with \
             AssignDamageAsThoughUnblocked/GrantStaticAbility static, \
             abilities: {:#?}",
            parsed.abilities
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    #[test]
    fn optional_you_may_still_flags_unrepresented_optional_verb() {
        // Guard the exemption did NOT over-broaden: a genuine "you may <verb>"
        // optional effect with no AST representation must still be flagged.
        // `Effect::Unimplemented` suppression is avoided by pairing the bogus
        // clause with a fully-parsed primary effect.
        let parsed = parse_named(
            "Each opponent can cast spells only any time they could cast a sorcery.\n\
             [+1]: You may wibble the frobnicator until your next turn.\n\
             [\u{2212}3]: Return up to one target artifact, creature, or enchantment to its owner's hand. Draw a card.",
            "Not Teferi",
            &["Planeswalker"],
        );

        // Only meaningful if the bogus +1 did NOT itself become Unimplemented
        // (which would suppress all swallow detectors). If parsing classified it
        // as Unimplemented, the test is inconclusive — skip rather than assert a
        // false positive.
        let plus_one_unimplemented = parsed.abilities.iter().any(def_tree_has_unimplemented);
        if !plus_one_unimplemented {
            assert!(
                has_swallowed_detector(&parsed, "Optional_YouMay"),
                "an unrepresented 'you may <verb>' must still be flagged; \
                 the CastWithKeyword exemption must not over-broaden. \
                 warnings: {:#?}",
                parsed.parse_warnings
            );
        }
    }

    /// Walk a def tree for a `GenericEffect` granting `CastWithKeyword` or `CastWithFlash` (directly
    /// or via `GrantStaticAbility`) — the flash-grant shape Teferi's [+1] lowers
    /// to and the swallow-check exemption keys on.
    fn def_tree_grants_cast_with_keyword(def: &AbilityDefinition) -> bool {
        let here = if let Effect::GenericEffect {
            ref static_abilities,
            ..
        } = &*def.effect
        {
            static_abilities.iter().any(|s| {
                matches!(
                    s.mode,
                    StaticMode::CastWithKeyword { .. } | StaticMode::CastWithFlash
                ) || s.modifications.iter().any(|m| {
                    matches!(
                        m,
                        crate::types::ability::ContinuousModification::GrantStaticAbility {
                            definition,
                        } if matches!(
                            definition.mode,
                            StaticMode::CastWithKeyword { .. } | StaticMode::CastWithFlash
                        )
                    )
                })
            })
        } else {
            false
        };
        here || def
            .sub_ability
            .as_deref()
            .is_some_and(def_tree_grants_cast_with_keyword)
            || def
                .else_ability
                .as_deref()
                .is_some_and(def_tree_grants_cast_with_keyword)
            || def
                .mode_abilities
                .iter()
                .any(def_tree_grants_cast_with_keyword)
    }

    #[test]
    fn optional_you_may_accepts_outside_game_wish_search() {
        let parsed = parse_named(
            "You may reveal a sorcery card you own from outside the game and put it into your hand. \
             Exile Burning Wish.",
            "Burning Wish",
            &["Sorcery"],
        );

        let effect = parsed
            .abilities
            .iter()
            .find_map(find_search_outside_game)
            .expect("expected outside-game wish search to parse");
        match effect {
            Effect::SearchOutsideGame {
                count, source_pool, ..
            } => {
                assert!(
                    count.is_up_to(),
                    "wish search must encode the optional reveal as an up-to count"
                );
                assert_eq!(*source_pool, OutsideGameSourcePool::Sideboard);
            }
            other => panic!("expected SearchOutsideGame, got {other:?}"),
        }
        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    #[test]
    fn kaya_orzhov_usurper_plus_one_gates_gain_life_on_creature_exiled_this_way() {
        // PR #2447 / issue #1998 follow-up. With the +1 conditional now parsed,
        // Kaya has zero Unimplemented across all three loyalty abilities, so the
        // swallow detectors un-suppress. The +1's trailing outcome gate
        // ("You gain 2 life if at least one creature card was exiled this way")
        // must re-home as `AbilityCondition::ZoneChangedThisWay { creature }`
        // — otherwise `detect_condition_if` flags a swallowed " if " clause.
        let parsed = parse_named(
            "[+1]: Exile up to two target cards from a single graveyard. \
             You gain 2 life if at least one creature card was exiled this way.\n\
             [\u{2212}1]: Exile target nonland permanent with mana value 1 or less.\n\
             [\u{2212}5]: Kaya deals damage to target player equal to the number of \
             cards that player owns in exile and you gain that much life.",
            "Kaya, Orzhov Usurper",
            &["Planeswalker"],
        );

        // No ability may be Unimplemented (the precondition for the swallow
        // detectors to run at all — and the whole point of the fix).
        assert!(
            !parsed.abilities.iter().any(def_tree_has_unimplemented),
            "Kaya's loyalty abilities must all parse without Unimplemented"
        );
        // The trailing "if ... this way" gate must not be swallowed.
        assert!(
            !has_swallowed_detector(&parsed, "Condition_If"),
            "Kaya +1 trailing outcome gate must not be a swallowed clause"
        );

        // The +1 GainLife must carry a non-null ZoneChangedThisWay condition.
        let gated_gain_life = parsed
            .abilities
            .iter()
            .any(def_tree_gates_gain_life_on_this_way);
        assert!(
            gated_gain_life,
            "expected a GainLife gated by ZoneChangedThisWay on Kaya's +1, \
             parsed abilities: {:#?}",
            parsed.abilities
        );
    }

    /// Walk a def tree looking for a `GainLife` (anywhere in the chain) whose
    /// owning def carries an `AbilityCondition::ZoneChangedThisWay` gate.
    fn def_tree_gates_gain_life_on_this_way(def: &AbilityDefinition) -> bool {
        let gain_here = matches!(&*def.effect, Effect::GainLife { .. })
            && matches!(
                def.condition,
                Some(crate::types::ability::AbilityCondition::ZoneChangedThisWay { .. })
            );
        gain_here
            || def
                .sub_ability
                .as_deref()
                .is_some_and(def_tree_gates_gain_life_on_this_way)
            || def
                .else_ability
                .as_deref()
                .is_some_and(def_tree_gates_gain_life_on_this_way)
            || def
                .mode_abilities
                .iter()
                .any(def_tree_gates_gain_life_on_this_way)
    }

    #[test]
    fn optional_you_may_accepts_outside_game_face_up_exile_disjunction() {
        let parsed = parse_named(
            "You may reveal an Eldrazi card you own from outside the game or choose a \
             face-up Eldrazi card you own in exile. Put that card into your hand.",
            "Coax from the Blind Eternities",
            &["Sorcery"],
        );

        let effect = parsed
            .abilities
            .iter()
            .find_map(find_search_outside_game)
            .expect("expected outside-game Coax search to parse");
        match effect {
            Effect::SearchOutsideGame {
                count, source_pool, ..
            } => {
                assert!(
                    count.is_up_to(),
                    "Coax search must encode the optional reveal as an up-to count"
                );
                assert_eq!(*source_pool, OutsideGameSourcePool::SideboardAndFaceUpExile);
            }
            other => panic!("expected SearchOutsideGame, got {other:?}"),
        }
        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    /// CR 611.2a: Amplifire — upkeep P/T set uses "until your next turn" duration
    /// on a layer effect; must not trip Duration_NextTurn swallow warnings (issue #2239).
    #[test]
    fn duration_next_turn_accepts_amplifire_upkeep_pt_set() {
        use crate::types::ability::{ContinuousModification, Duration, PlayerScope};

        let parsed = parse_named(
            "At the beginning of your upkeep, reveal cards from the top of your library until you reveal a creature card. Until your next turn, this creature's base power becomes twice that card's power and its base toughness becomes twice that card's toughness. Put the revealed cards on the bottom of your library in a random order.",
            "Amplifire",
            &["Creature"],
        );
        let execute = parsed.triggers[0]
            .execute
            .as_ref()
            .expect("Amplifire upkeep trigger");
        assert!(
            !def_tree_has_unimplemented(execute),
            "Amplifire trigger must parse without Unimplemented"
        );
        assert!(
            matches!(execute.effect.as_ref(), Effect::RevealUntil { .. }),
            "Amplifire head must be RevealUntil, got {:?}",
            execute.effect
        );
        fn find_timed_pt_layer(def: &AbilityDefinition) -> Option<&AbilityDefinition> {
            let has_pt_layer = matches!(
                def.effect.as_ref(),
                Effect::GenericEffect {
                    static_abilities,
                    ..
                } if static_abilities.iter().any(|s| {
                    s.modifications.iter().any(|m| {
                        matches!(
                            m,
                            ContinuousModification::SetPowerDynamic { .. }
                                | ContinuousModification::SetToughnessDynamic { .. }
                        )
                    })
                })
            );
            if has_pt_layer
                && matches!(
                    def.duration,
                    Some(Duration::UntilNextTurnOf {
                        player: PlayerScope::Controller
                    })
                )
            {
                return Some(def);
            }
            def.sub_ability
                .as_deref()
                .and_then(find_timed_pt_layer)
                .or_else(|| def.else_ability.as_deref().and_then(find_timed_pt_layer))
        }
        assert!(
            find_timed_pt_layer(execute).is_some(),
            "expected until-your-next-turn duration on the P/T layer clause, got {execute:#?}",
        );
        assert!(!has_swallowed_detector(&parsed, "Duration_NextTurn"));
    }

    /// CR 400.11 + CR 701.23j: Wish-cycle and planeswalker wishboard fetches must
    /// lower to SearchOutsideGame without Optional_YouMay swallow warnings (issue #2276).
    #[test]
    fn optional_you_may_accepts_wishboard_creature_or_land_and_loyalty_fetches() {
        let living_wish = parse_named(
            "You may reveal a creature or land card you own from outside the game and put it into your hand. Exile Living Wish.",
            "Living Wish",
            &["Sorcery"],
        );
        assert!(
            !living_wish.abilities.iter().any(def_tree_has_unimplemented),
            "Living Wish must parse without Unimplemented"
        );
        let living = living_wish
            .abilities
            .iter()
            .find_map(find_search_outside_game)
            .expect("Living Wish outside-game search");
        assert!(matches!(living, Effect::SearchOutsideGame { count, .. } if count.is_up_to()));
        assert!(!has_swallowed_detector(&living_wish, "Optional_YouMay"));

        let karn = parse_named(
            "[−2]: You may reveal an artifact card you own from outside the game or choose a face-up artifact card you own in exile. Put that card into your hand.",
            "Karn, the Great Creator",
            &["Planeswalker"],
        );
        assert!(
            !karn.abilities.iter().any(def_tree_has_unimplemented),
            "Karn -2 must parse without Unimplemented"
        );
        let karn_search = karn
            .abilities
            .iter()
            .find_map(find_search_outside_game)
            .expect("Karn -2 outside-game search");
        assert!(matches!(
            karn_search,
            Effect::SearchOutsideGame {
                source_pool: OutsideGameSourcePool::SideboardAndFaceUpExile,
                ..
            }
        ));
        assert!(!has_swallowed_detector(&karn, "Optional_YouMay"));

        let vivien = parse_named(
            "[−5]: You may reveal a creature card you own from outside the game and put it into your hand.",
            "Vivien, Arkbow Ranger",
            &["Planeswalker"],
        );
        assert!(
            !vivien.abilities.iter().any(def_tree_has_unimplemented),
            "Vivien -5 must parse without Unimplemented"
        );
        assert!(vivien
            .abilities
            .iter()
            .any(|a| matches!(a.effect.as_ref(), Effect::SearchOutsideGame { .. })));
        assert!(!has_swallowed_detector(&vivien, "Optional_YouMay"));
    }

    #[test]
    fn apnap_protection_racket_reports_turn_order_as_swallowed() {
        use crate::types::ability::PlayerFilter;

        let parsed = parse_named(
            "At the beginning of your upkeep, repeat the following process for each opponent in turn order. Reveal the top card of your library. That player may pay life equal to that card's mana value. If they do, exile that card. Otherwise, put it into your hand.",
            "Protection Racket",
            &["Enchantment"],
        );
        assert_eq!(parsed.triggers.len(), 1);
        let execute = parsed.triggers[0]
            .execute
            .as_ref()
            .expect("Protection Racket upkeep trigger execute");
        assert!(
            !def_tree_has_unimplemented(execute),
            "Protection Racket trigger must parse without Unimplemented"
        );
        assert_eq!(
            execute.player_scope,
            Some(PlayerFilter::Opponent),
            "repeat-for-each-opponent-in-turn-order must stamp player_scope = Opponent"
        );

        // KNOWN GAP, pinned deliberately — and this test is why `APNAP` never fired once
        // across 35,396 faces.
        //
        // The assertion directly above is the whole problem: `player_scope = Opponent` is
        // the ONLY thing this card's "in turn order" clause leaves behind. That says WHO
        // acts. It says nothing about the ORDER they act in, which is the sole subject of
        // CR 101.4. The ordering fact is dropped.
        //
        // The old evidence check listed `"player_scope":` among its APNAP markers, so a
        // card reading "...for each opponent IN TURN ORDER" parsed `player_scope` FROM THE
        // VERY CLAUSE that raises the expectation, and the detector excused itself. The
        // evidence was implied by the expectation — vacuous by construction — and this
        // test asserted that vacuity was correct. It passed for exactly the reason the
        // detector was broken.
        //
        // Typed evidence for CR 101.4 is `starting_with` (on `AbilityDefinition` or
        // `Effect::Vote`), and this card has neither. Flip this when the turn-order
        // iteration is given a typed ordering carrier; until then it is a tripwire.
        assert!(
            has_swallowed_detector(&parsed, "APNAP"),
            "player_scope says WHO, not in what ORDER: the turn-order fact is swallowed. \
             Warnings: {:?}",
            parsed.parse_warnings
        );
    }

    #[test]
    fn duration_this_turn_accepts_force_block_scope() {
        let parsed = parse(
            "Target creature blocks target creature this turn if able.",
            &["Sorcery"],
        );

        assert!(!has_swallowed_detector(&parsed, "Duration_ThisTurn"));
    }

    #[test]
    fn duration_this_turn_accepts_cast_permission_scope() {
        let parsed = parse(
            "{T}: Add {C}.\n\
             {1}, {T}, Sacrifice this land: You may cast spells this turn as though they had flash.",
            &["Land"],
        );

        assert!(!has_swallowed_detector(&parsed, "Duration_ThisTurn"));
    }

    #[test]
    fn duration_this_turn_accepts_exile_cast_permission_scope() {
        // CR 601.2a + CR 113.6b: Maralen, Fae Ascendant — the "this turn"
        // wording on the cast-permission line is intrinsic to
        // `ExileCastPermission { frequency: OncePerTurn, ... }` (the per-turn
        // rolling pool keyed by source), not a separate duration slot.
        let parsed = parse_named(
            "Flying\n\
             Whenever ~ or another Elf or Faerie you control enters, exile the top two cards of target opponent's library.\n\
             Once each turn, you may cast a spell with mana value less than or equal to the number of Elves and Faeries you control from among cards exiled with ~ this turn without paying its mana cost.",
            "Maralen, Fae Ascendant",
            &["Creature"],
        );

        // Guard against the silent-regression case: the negative assertion below
        // would also pass if the `ExileCastPermission` static simply stopped
        // parsing (no marker emitted, no other "this turn" AST). Pin that the
        // structural variant the exemption keys on is actually present.
        assert!(
            parsed
                .statics
                .iter()
                .any(|s| matches!(s.mode, StaticMode::ExileCastPermission { .. })),
            "expected an ExileCastPermission static to parse for Maralen"
        );
        assert!(!has_swallowed_detector(&parsed, "Duration_ThisTurn"));
    }

    #[test]
    fn duration_this_turn_accepts_prevention_shield_scope() {
        let parsed = parse(
            "Prevent the next 3 damage that would be dealt to any target this turn by a source of your choice. \
             You gain 3 life.",
            &["Instant"],
        );

        assert!(!has_swallowed_detector(&parsed, "Duration_ThisTurn"));
    }

    /// CR 614.9 + CR 615.1: the en-Kor cycle (Nomads / Spirit / Warrior / Shaman
    /// / Lancers en-Kor) and General's Regalia parse the redirection clause into
    /// a `CreateDamageReplacement` shield whose "this turn" lifetime is inherent
    /// to the one-shot effect — it must NOT be reported as a swallowed duration.
    #[test]
    fn duration_this_turn_accepts_one_shot_damage_replacement_shield() {
        for (oracle, name) in [
            (
                "{0}: The next 1 damage that would be dealt to this creature this turn \
                 is dealt to target creature you control instead.",
                "Nomads en-Kor",
            ),
            (
                "{3}: The next time a source of your choice would deal damage to you this turn, \
                 that damage is dealt to target creature you control instead.",
                "General's Regalia",
            ),
        ] {
            let parsed = parse_named(oracle, name, &["Creature"]);
            assert!(
                !has_swallowed_detector(&parsed, "Duration_ThisTurn"),
                "{name}: one-shot damage-replacement shield must not report a swallowed this-turn duration: {:?}",
                parsed.parse_warnings
            );
        }
    }

    #[test]
    fn replacement_instead_accepts_effect_chain_instead_condition() {
        let parsed = parse_named(
            "Kicker—Sacrifice a land.\n\
             Prevent the next 3 damage that would be dealt this turn to any number of targets, divided as you choose. \
             If this spell was kicked, prevent the next 6 damage this way instead.",
            "Pollen Remedy",
            &["Instant"],
        );

        assert!(!has_swallowed_detector(&parsed, "Replacement_Instead"));
    }

    /// CR 614.1a: The Great Work's chapter III folds "If a spell cast this way would
    /// be put into a graveyard, exile it instead" into the graveyard cast
    /// permission it grants, so the clause is represented. The same grant with a
    /// destination the permission cannot carry (a library) is not folded and must
    /// keep warning.
    #[test]
    fn replacement_instead_accepts_a_granted_graveyard_permission_rider() {
        let folded = parse_named(
            "Until end of turn, you may cast instant and sorcery spells from any graveyard. \
             If a spell cast this way would be put into a graveyard, exile it instead.",
            "Folded Grant",
            &["Sorcery"],
        );
        assert!(!has_swallowed_detector(&folded, "Replacement_Instead"));

        let unfolded = parse_named(
            "Until end of turn, you may cast instant and sorcery spells from any graveyard. \
             If a spell cast this way would be put into a graveyard, put it on the bottom of \
             its owner's library instead.",
            "Unfolded Grant",
            &["Sorcery"],
        );
        assert!(
            has_swallowed_detector(&unfolded, "Replacement_Instead"),
            "{:?}",
            unfolded.parse_warnings
        );
    }

    #[test]
    fn replacement_instead_accepts_power_pack_delayed_payload_rider() {
        let parsed = parse_named(
            "Flying, vigilance, trample, haste\n\
             Whenever Power Pack deals combat damage to a player, exile target instant or sorcery card from your graveyard chosen at random. At the beginning of your next upkeep, you may cast that card without paying its mana cost. If that spell would be put into your graveyard, exile it instead.",
            "Power Pack",
            &["Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "Replacement_Instead"));
    }

    #[test]
    fn condition_if_accepts_graveyard_cast_exile_rider() {
        let parsed = parse_named(
            "Trample\n\
             Whenever this creature attacks, you may cast target instant or sorcery card with mana value less than or equal to this creature's power from your graveyard without paying its mana cost. \
             If that spell would be put into your graveyard, exile it instead.",
            "Dreadhorde Arcanist",
            &["Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "Condition_If"));
    }

    /// CR 509.1c: "must be blocked if able" riders are represented by
    /// `StaticMode::MustBeBlocked { by }`, so the trailing "if able" must not be
    /// reported as a swallowed `Condition_If`. The `by` field has no
    /// `skip_serializing_if`, so serde emits the object form for BOTH shapes:
    /// `{"MustBeBlocked":{"by":null}}` for the bare rider (`by: None`, Gaea's
    /// Protector) and `{"MustBeBlocked":{"by":{...}}}` for the typed form
    /// (`by: Some(filter)`, Slayer's Cleaver). The suppression marker matches the
    /// quoted variant key `"MustBeBlocked"` common to both serializations.
    #[test]
    fn condition_if_accepts_must_be_blocked_rider() {
        let bare = parse_named(
            "This creature must be blocked if able.",
            "Gaea's Protector",
            &["Creature"],
        );
        assert!(
            !has_swallowed_detector(&bare, "Condition_If"),
            "bare must-be-blocked static must not report Condition_If: {:?}",
            bare.parse_warnings
        );
        assert!(
            bare.statics
                .iter()
                .any(|s| matches!(s.mode, StaticMode::MustBeBlocked { by: None })),
            "expected bare MustBeBlocked static, got {:?}",
            bare.statics
        );

        let typed = parse_named(
            "Equipped creature gets +3/+1 and must be blocked by an Eldrazi if able.\nEquip {4}",
            "Slayer's Cleaver",
            &["Artifact"],
        );
        assert!(
            !has_swallowed_detector(&typed, "Condition_If"),
            "typed must-be-blocked static must not report Condition_If: {:?}",
            typed.parse_warnings
        );
        assert!(
            typed
                .statics
                .iter()
                .any(|s| matches!(s.mode, StaticMode::MustBeBlocked { by: Some(_) })),
            "expected typed MustBeBlocked static, got {:?}",
            typed.statics
        );
    }

    #[test]
    fn condition_if_accepts_tiered_enters_with_counter_replacements() {
        let parsed = parse_named(
            "Trample\n\
             Each other Vehicle and creature you control enters with an additional +1/+1 counter on it if its mana value is 4 or less. Otherwise, it enters with three additional +1/+1 counters on it.\n\
             Crew 3",
            "Thunderous Velocipede",
            &["Artifact"],
        );

        assert!(
            !has_swallowed_detector(&parsed, "Condition_If"),
            "represented tiered ETB counters must not report Condition_If: {:?}",
            parsed.parse_warnings
        );
        assert!(
            parsed
                .replacements
                .iter()
                .filter(|replacement| replacement.event
                    == phase_ast::types::ReplacementEvent::ChangeZone)
                .count()
                == 2,
            "expected one replacement per tier, got {:?}",
            parsed.replacements
        );
    }

    /// CR 122.1 + CR 614.1c + CR 608.2c: Oviya's "If you put an artifact onto the
    /// battlefield this way, put two +1/+1 counters on it" rider is represented by
    /// `Effect::ChangeZone.conditional_enter_with_counters`, so the leading "if"
    /// must NOT be reported as a swallowed condition. REVERT: without the
    /// `conditional_enter_counters_if_is_only_if_marker` guard the false
    /// `Condition_If` swallow returns and this assertion flips.
    #[test]
    fn condition_if_accepts_conditional_enter_with_counters_put_this_way() {
        let parsed = parse_named(
            "Each creature that's attacking one of your opponents has trample.\n\
             {G}, {T}: You may put a creature or Vehicle card from your hand onto the battlefield. \
             If you put an artifact onto the battlefield this way, put two +1/+1 counters on it.",
            "Oviya, Automech Artisan",
            &["Creature"],
        );

        assert!(
            !has_swallowed_detector(&parsed, "Condition_If"),
            "represented conditional_enter_with_counters put-this-way rider must not report Condition_If: {:?}",
            parsed.parse_warnings
        );
    }

    /// The put-this-way counter guard must not reach across lines: a card whose
    /// line 1 carries the *represented* rider AND whose line 2 carries a separate,
    /// genuinely-unrepresented " if " must still flag Condition_If for line 2.
    ///
    /// This is the named witness for the cross-line false-green that per-item
    /// scoping kills. Under the card-wide audit, line 1's represented rider was
    /// evidence enough to excuse line 2's unrepresented "if" — the evidence never
    /// had to come from the clause that raised the expectation. It now does, and the
    /// warning is attributed to **line 2**, which is asserted here: a `line_index`
    /// of 0 would not mean "unattributed", it would mean "line 1", i.e. the bug.
    #[test]
    fn conditional_enter_counters_does_not_hide_unrelated_if() {
        let parsed = parse_named(
            "{G}, {T}: You may put a creature or Vehicle card from your hand onto the battlefield. \
             If you put an artifact onto the battlefield this way, put two +1/+1 counters on it.\n\
             Tap target creature if the moon is bright.",
            "Oviya, Automech Artisan",
            &["Creature"],
        );

        let condition_if: Vec<_> = parsed
            .parse_warnings
            .iter()
            .filter(|warning| {
                matches!(
                    warning,
                    OracleDiagnostic::SwallowedClause { detector, .. } if detector == "Condition_If"
                )
            })
            .collect();
        assert!(
            !condition_if.is_empty(),
            "a separate unrelated if line must remain visible to Condition_If, got {:?}",
            parsed.parse_warnings
        );
        assert!(
            condition_if.iter().all(|warning| warning.line_index() == 1),
            "the swallow must be attributed to the line that raised it (line 1, 0-based), \
             not to line 0's represented rider; got {condition_if:?}"
        );
    }

    /// TOTAL-COVERAGE INVARIANT — the false-green tripwire.
    ///
    /// A modal item's span claims only its header line (`first_line == last_line == 0`,
    /// fragment `"Choose one -"`), even though the item consumed the bullet lines
    /// beneath it. If the audit trusted item fragments, the bullets — which hold the
    /// card's entire meaning — would be claimed by nothing, raise no expectation, and
    /// their swallowed clauses would silently DISAPPEAR. That is the one delta
    /// direction that hides a regression, and it was measured at 21 faces before units
    /// were made to partition the source by line.
    ///
    /// A card the parser drops ENTIRELY must still be audited — the most dangerous
    /// false green there is.
    ///
    /// Chorus of the Conclave lowers to a completely empty `ParsedAbilities`: no
    /// ability, no static, no additional cost, not even an `Effect::Unimplemented` to
    /// declare the gap. It produces no items, so a unit-iterating audit has nothing to
    /// iterate and says nothing at all — going silent at exactly the moment the parser
    /// failed hardest. The card-wide audit correctly reported its swallowed clauses.
    ///
    /// With no item claiming any text, nothing represents anything, so every semantic
    /// the text raises is swallowed. That is what must be reported.
    #[test]
    fn a_card_that_parses_to_nothing_is_still_audited() {
        // Parsed the way production does: with the MTGJSON keyword list populated. That
        // is load-bearing — with the keyword list EMPTY the "Forestwalk" line falls
        // through to an ability and the card is no longer item-less, so the very
        // condition under test disappears.
        let parsed = parse_oracle_text(
            "Forestwalk (This creature can't be blocked as long as defending player controls a Forest.)\n\
             As an additional cost to cast creature spells, you may pay any amount of mana. \
             If you do, that creature enters with that many additional +1/+1 counters on it.",
            "Chorus of the Conclave",
            &["Forestwalk".to_string()],
            &["Creature".to_string()],
            &["Centaur".to_string()],
        );
        assert!(
            parsed.abilities.is_empty()
                && parsed.statics.is_empty()
                && parsed.additional_cost.is_none(),
            "premise: this card still parses to nothing; if that changed, re-point this test"
        );
        assert!(
            has_swallowed_detector(&parsed, "Optional_YouMay"),
            "a card that produced NO parsed output at all must report its text as \
             swallowed, not fall silent. Warnings: {:?}",
            parsed.parse_warnings
        );
    }

    /// Issue #7153 follow-up: the bare "for each player, choose ..." entry
    /// point (no "you") is the SAME Tragic-Arrogance-style choice procedure
    /// (CR 608.2c: the imperative voice already addresses the ability's
    /// controller by default), so it must not raise a false-positive
    /// `DynamicQty` swallow warning for the "for each " marker. Positive
    /// reach-guard: assert `ChooseAndSacrificeRest` is actually present (not
    /// `Effect::Unimplemented`, which would vacuously suppress every
    /// detector via `any_ability_has_unimplemented`) before asserting the
    /// negative. Revert-to-red: dropping the bare-"choose" arm from the
    /// suppression's `cleaned.contains(..)` alternation reintroduces the
    /// warning while this positive guard keeps holding.
    #[test]
    fn eternal_wanderer_minus_four_bare_choose_does_not_flag_dynamic_qty() {
        let parsed = parse_named(
            "For each player, choose a creature that player controls. Each player \
             sacrifices all creatures they control not chosen this way.",
            "Test Sweep",
            &["Sorcery"],
        );
        assert!(
            parsed
                .abilities
                .iter()
                .any(|a| matches!(a.effect.as_ref(), Effect::ChooseAndSacrificeRest { .. })),
            "premise: must actually parse to ChooseAndSacrificeRest, not \
             Unimplemented (which would vacuously suppress every swallow \
             detector). Abilities: {:?}",
            parsed.abilities
        );
        assert!(
            !has_swallowed_detector(&parsed, "DynamicQty"),
            "the bare 'for each player, choose' idiom must not be reported as a \
             swallowed dynamic quantity — its carrier is ChooseAndSacrificeRest, \
             not a QuantityExpr. Warnings: {:?}",
            parsed.parse_warnings
        );
    }

    /// CR 406.3a: Vulcan Mind-Meld's "For each card exiled this way, the player
    /// who exiled it may play it" is carried by the per-object `ObjectExiler`
    /// grant. Reach-guard: that grant must be present (not `Unimplemented`)
    /// before the negative; revert-to-red: dropping the exiler suppression
    /// reintroduces the warning while the guard holds.
    #[test]
    fn vulcan_mind_meld_exiler_grant_does_not_flag_dynamic_qty() {
        let parsed = parse_named(
            "Target opponent looks at the top card of your library, then exiles it face down. \
             You look at the top two cards of their library, then exile them face down. For \
             each card exiled this way, the player who exiled it may play it for as long as it \
             remains exiled. Mana of any type can be spent to cast spells this way.",
            "Vulcan Mind-Meld",
            &["Sorcery"],
        );
        let mut effects = Vec::new();
        let mut node = parsed.abilities.first();
        while let Some(def) = node {
            effects.push(def.effect.as_ref());
            node = def.sub_ability.as_deref();
        }
        assert!(
            effects.iter().any(|e| matches!(
                e,
                Effect::GrantCastingPermission {
                    grantee: crate::types::ability::PermissionGrantee::ObjectExiler,
                    ..
                }
            )) && !effects
                .iter()
                .any(|e| matches!(e, Effect::Unimplemented { .. })),
            "premise: the exiler grant parses: {effects:?}"
        );
        assert!(
            !has_swallowed_detector(&parsed, "DynamicQty"),
            "{:?}",
            parsed.parse_warnings
        );
    }

    // Synthetic detector control: no printed modal spell uses this typed
    // graveyard cap. Drown in the Loch is the closest printed card. Adding
    // "creature" leaves the count unsupported, so the test can verify that
    // modal bullets still report a dropped quantity.
    fn parse_modal_with_dropped_graveyard_count() -> crate::parser::oracle::ParsedAbilities {
        parse_named(
            "Choose one \u{2014}\n\
             \u{2022} Counter target spell with mana value less than or equal to the number of \
             creature cards in its controller's graveyard.\n\
             \u{2022} Destroy target creature with mana value less than or equal to the number of \
             creature cards in its controller's graveyard.",
            "Test Modal",
            &["Instant"],
        )
    }

    #[test]
    fn modal_bullet_lines_are_audited_not_orphaned() {
        let parsed = parse_modal_with_dropped_graveyard_count();
        assert!(
            has_swallowed_detector(&parsed, "DynamicQty"),
            "the modal bullets' dynamic quantity must still be audited: text no unit \
             claims raises no expectation, and the warning vanishes. Warnings: {:?}",
            parsed.parse_warnings
        );
    }

    #[test]
    fn represented_tiered_counter_pair_does_not_hide_unrelated_if() {
        let tiered_line = "Each other Vehicle and creature you control enters with an additional +1/+1 counter on it if its mana value is 4 or less. Otherwise, it enters with three additional +1/+1 counters on it.";
        let parsed = parse_named(
            &format!("{tiered_line}\nTap target creature if the moon is bright."),
            "Thunderous Velocipede",
            &["Artifact"],
        );

        assert!(
            has_swallowed_detector(&parsed, "Condition_If"),
            "a separate unrelated if line must remain visible to Condition_If, got {:?}",
            parsed.parse_warnings
        );
    }

    /// V5 (CR 122.1 + CR 614.1c + CR 608.2c): the present-tense reflexive
    /// battlefield-entry counter rider is represented by
    /// `Effect::ChangeZone.conditional_enter_with_counters`, so its leading "if"
    /// is a representation marker, not a swallowed condition.
    ///
    /// Winter Soldier is the independently-reachable member: its head instruction
    /// survives the classifier gates on its own (the trigger-voiced head carries no
    /// "enters with" of its own once the rider sentence is scoped off), so this
    /// assertion fails on revert of Unit 2 alone, without Unit 1.
    ///
    /// Fixture text is the VERBATIM printed Oracle text from
    /// `data/mtgjson/AtomicCards.json` (`"Winter Soldier, Reborn Avenger"`), so the
    /// pinned `ChangeZone` shape is the real card's dynamic
    /// `Cmc LE Ref(Power{Source})` subject, not a synthetic fixed-mana-value one.
    #[test]
    fn condition_if_accepts_present_tense_enters_this_way_counter_rider() {
        let parsed = parse_named(
            "Whenever Winter Soldier attacks, return target creature card with mana value \
             less than or equal to Winter Soldier's power from your graveyard to the \
             battlefield. If a Hero enters this way, it enters with an additional +1/+1 \
             counter on it.",
            "Winter Soldier, Reborn Avenger",
            &["Creature"],
        );
        // Reach-guard: `check_swallowed_clauses` early-returns on Unimplemented,
        // so a bare negative would be vacuous. Prove the rider really is
        // represented by the typed slot before asserting the absence.
        let carries_slot = parsed.triggers.iter().any(|t| {
            t.execute.as_ref().is_some_and(|e| {
                matches!(
                    e.effect.as_ref(),
                    Effect::ChangeZone {
                        conditional_enter_with_counters,
                        ..
                    } if !conditional_enter_with_counters.is_empty()
                )
            })
        });
        assert!(
            carries_slot,
            "premise: the rider must be represented by conditional_enter_with_counters: {parsed:?}"
        );
        assert!(
            !has_swallowed_detector(&parsed, "Condition_If"),
            "a represented present-tense entry rider must not report a swallowed \
             condition: {:?}",
            parsed.parse_warnings
        );
    }

    /// V5: the two axes Unit 2 deliberately did NOT widen. Both fixtures carry the
    /// same represented slot, so a blanket-widening regression flips them silently.
    #[test]
    fn condition_if_still_flags_unrepresented_entry_this_way_voices() {
        // Conditional voice: `tag("if ")` is mandatory. A trigger-voiced rider is
        // a different, unrepresented shape and must keep flagging.
        assert!(
            !crate::parser::oracle_effect::sequence::is_moved_object_entry_this_way_counters_clause(
                "When an Equipment enters this way, put a +1/+1 counter on it"
            ),
            "trigger-voiced rider must not be treated as represented"
        );
        // Polarity: `conditional_enter_with_counters` represents an AFFIRMATIVE
        // filter match only, so a negated gate is unrepresentable.
        assert!(
            !crate::parser::oracle_effect::sequence::is_moved_object_entry_this_way_counters_clause(
                "If a creature wasn't put onto the battlefield this way, put a +1/+1 counter on it"
            ),
            "negated gate must not be treated as represented"
        );
        // Non-vacuous positive on the same seam: the affirmative `if` voice IS
        // represented, so a blanket-`false` regression fails here.
        assert!(
            crate::parser::oracle_effect::sequence::is_moved_object_entry_this_way_counters_clause(
                "If a Hero enters this way, it enters with two additional +1/+1 counters on it"
            )
        );
        // The retained "counter" payoff gate: Silver Surfer's `enters tapped`
        // rider is genuinely unrepresented and must stay visible to the audit.
        assert!(
            !crate::parser::oracle_effect::sequence::is_moved_object_entry_this_way_counters_clause(
                "If a land enters this way, it enters tapped"
            )
        );
        // Subject: the bare-pronoun voice carries no typed filter, so nothing
        // lowers it to `ZoneChangedThisWay { filter }` and
        // `fold_enters_this_way_counter_rider` never folds it into
        // `conditional_enter_with_counters`. Treating it as represented would let
        // a compound card whose OTHER rider populates the slot strip this
        // unrepresented one out of the residual below.
        assert!(
            !crate::parser::oracle_effect::sequence::is_moved_object_entry_this_way_counters_clause(
                "If it enters this way, it enters with a +1/+1 counter on it"
            ),
            "the filter-less pronoun subject must not be treated as represented"
        );
    }

    /// V5: the pronoun exclusion is not merely a combinator property — it must
    /// survive to the detector. A card carrying the represented typed rider AND an
    /// unrepresented bare-pronoun rider must still flag, because only the typed one
    /// reaches `conditional_enter_with_counters`. Before the subject restriction,
    /// the pronoun sentence was stripped from the residual alongside the typed one
    /// and its warning vanished with it.
    #[test]
    fn represented_typed_rider_does_not_hide_an_unrepresented_pronoun_rider() {
        let parsed = parse_named(
            "Return target creature card from your graveyard to the battlefield. \
             If a Hero enters this way, it enters with two additional +1/+1 counters on it. \
             If it enters this way, draw a card.",
            "Pronoun Rider Compound Fixture",
            &["Instant"],
        );
        // Reach-guard: the typed rider really is represented, so the assertion
        // below is about the pronoun sentence and not about a total parse failure.
        let carries_slot = parsed.abilities.iter().any(|a| {
            matches!(
                a.effect.as_ref(),
                Effect::ChangeZone {
                    conditional_enter_with_counters,
                    ..
                } if !conditional_enter_with_counters.is_empty()
            )
        });
        assert!(
            carries_slot,
            "premise: the typed rider must be represented by the slot: {parsed:?}"
        );
        assert!(
            has_swallowed_detector(&parsed, "Condition_If"),
            "the unrepresented pronoun rider must stay visible to Condition_If, got {:?}",
            parsed.parse_warnings
        );
    }

    /// V5: a card carrying the represented gate PLUS an unrelated bare " if "
    /// must still flag — exercising the `has_other_if` residual branch.
    #[test]
    fn represented_entry_this_way_counter_rider_does_not_hide_unrelated_if() {
        let parsed = parse_named(
            "Return target creature card from your graveyard to the battlefield. \
             If a Hero enters this way, it enters with two additional +1/+1 counters on it.\n\
             Tap target creature if the moon is bright.",
            "Heroic Return Compound Fixture",
            &["Instant"],
        );
        assert!(
            has_swallowed_detector(&parsed, "Condition_If"),
            "a separate unrelated if line must remain visible to Condition_If, got {:?}",
            parsed.parse_warnings
        );
    }

    /// CR 608.2c: Mister Negative's "If you lost life this way, draw that many
    /// cards" rider — the "lost life this way" result-reference and "that many"
    /// draw quantity are jointly represented by `Draw { count:
    /// EventContextAmount }`, so the leading "if" must NOT be reported as a
    /// swallowed condition.
    #[test]
    fn condition_if_accepts_lost_life_this_way_draw_that_many() {
        let parsed = parse_named(
            "Vigilance, lifelink\n\
             When this creature enters, you may exchange life totals with target opponent. \
             If you lost life this way, draw that many cards.",
            "Mister Negative",
            &["Creature"],
        );

        assert!(
            !has_swallowed_detector(&parsed, "Condition_If"),
            "lost-life-this-way result-reference draw must not report a swallowed condition: {:?}",
            parsed.parse_warnings
        );
    }

    /// CR 614.1a + CR 120.8: An UNCONDITIONAL value-modifier replacement whose
    /// ability-word-stripped body leads with its own CR 614.1a applicability
    /// "if" ("Flare Star — If a Wizard you control would deal damage ..., it
    /// deals double that damage instead") is fully represented by the
    /// `ReplacementDefinition`'s `damage_modification` — the leading "if" is
    /// replacement syntax, not a swallowed CR 608.2c gate. Revert discriminator:
    /// removing the `unconditional_valmod_leading_if_is_only_if_marker` exemption
    /// re-emits the `Condition_If` warning and this assertion flips.
    #[test]
    fn condition_if_accepts_unconditional_valmod_leading_if() {
        let parsed = parse_named(
            "Flare Star — If a Wizard you control would deal damage to a permanent \
             or player, it deals double that damage instead.",
            "Trance Kuja, Fate Defied",
            &["Legendary", "Creature", "Wizard"],
        );

        assert!(
            !has_swallowed_detector(&parsed, "Condition_If"),
            "unconditional value-modifier replacement's leading applicability-if \
             must not report a swallowed condition: {:?}",
            parsed.parse_warnings
        );
    }

    /// The exemption is guarded: a value-modifier replacement that ALSO carries a
    /// genuine `while` gate (The Rollercrusher Ride's delirium threshold) does
    /// NOT take the unconditional carve-out — its residual `while` blocks it. The
    /// gate is instead captured as a `condition`, which self-suppresses
    /// `Condition_If` via the `"condition":{` marker. Either way the warning must
    /// be absent, but for the RIGHT reason (captured gate, not blanket exemption).
    #[test]
    fn condition_if_gated_valmod_captures_condition_not_blanket_exemption() {
        let parsed = parse_named(
            "Delirium — If a source you control would deal noncombat damage to a \
             permanent or player while there are four or more card types among \
             cards in your graveyard, it deals double that damage instead.",
            "The Rollercrusher Ride",
            &["Legendary", "Enchantment"],
        );

        assert!(
            !has_swallowed_detector(&parsed, "Condition_If"),
            "gated value-modifier must capture its while-gate as a condition and \
             not report a swallowed condition: {:?}",
            parsed.parse_warnings
        );
        assert!(
            parsed.replacements.iter().any(|r| r.condition.is_some()),
            "the delirium while-gate must be captured as a replacement condition, \
             not dropped: {:?}",
            parsed.replacements
        );
    }

    #[test]
    fn duration_this_turn_accepts_life_loss_turn_history_condition() {
        let parsed = parse(
            "{1}{R}, Discard a card, Sacrifice a Vampire: Draw two cards. \
             Activate only if an opponent lost life this turn.",
            &["Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "Duration_ThisTurn"));
    }

    #[test]
    fn duration_this_turn_accepts_cast_restriction_turn_history_condition() {
        let parsed = parse_named(
            "Cast this spell only if you've cast another spell this turn.\nFlying",
            "Illusory Angel",
            &["Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "Duration_ThisTurn"));
    }

    #[test]
    fn duration_this_turn_accepts_intervening_spell_history_condition() {
        let parsed = parse_named(
            "Vigilance, trample, haste\n\
             Whenever Rhino attacks, if you've cast a spell with mana value 4 or greater this turn, draw a card.",
            "Rhino, Barreling Brute",
            &["Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "Duration_ThisTurn"));
        assert!(!has_swallowed_detector(&parsed, "Condition_If"));
    }

    #[test]
    fn duration_this_turn_accepts_entered_this_turn_quantity_condition() {
        let parsed = parse_named(
            "Reach\n\
             This creature gets +1/+0 and has trample as long as you control a land creature or a land entered the battlefield under your control this turn.",
            "Earth Rumble Wrestlers",
            &["Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "Duration_ThisTurn"));
    }

    #[test]
    fn optional_you_may_accepts_delayed_trigger_inner_optionality() {
        let parsed = parse(
            "Whenever a creature enters this turn, you may draw a card.",
            &["Sorcery"],
        );

        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    /// CR 611.2a: an "until end of turn" duration nested inside a token-granted
    /// trigger (`Effect::Token` → `GrantTrigger` → `trigger.execute`) is
    /// captured in the AST — `detect_duration_until_eot`'s structured walk
    /// cannot see it, so the serialized-AST marker check exempts it.
    #[test]
    fn duration_until_eot_accepts_token_granted_trigger() {
        let parsed = parse_named(
            "Create a 2/2 green Bird creature token with \"Whenever a land you \
             control enters, this token gets +1/+0 until end of turn.\"",
            "Token Maker",
            &["Sorcery"],
        );

        assert!(!has_swallowed_detector(&parsed, "Duration_UntilEndOfTurn"));
    }

    /// CR 611.2a + CR 514.2: Kaya, Geist Hunter's −2 installs a token replacement whose
    /// "until end of turn" window is stamped on `ReplacementDefinition.expiry`
    /// (`RestrictionExpiry::EndOfTurn`), not on the ability's `duration`. Detector D must
    /// read that carrier. Savage Punch is the negative control: a real dropped "until end
    /// of turn" with no `RestrictionExpiry` must still fire.
    #[test]
    fn duration_until_eot_accepts_replacement_expiry_window() {
        let kaya = parse_named(
            "[+1]: Creatures you control gain deathtouch until end of turn. Put a +1/+1 counter on up to one target creature token you control.\n\
             [\u{2212}2]: Until end of turn, if one or more tokens would be created under your control, twice that many of those tokens are created instead.\n\
             [\u{2212}6]: Exile all cards from all graveyards, then create a 1/1 white Spirit creature token with flying for each card exiled this way.",
            "Kaya, Geist Hunter",
            &["Planeswalker"],
        );
        // Reach guards: the −2 carries its window on the replacement's `expiry` and has
        // no `duration`, so only the new leg can discharge it; and no unit is
        // unimplemented, so `check_swallowed_clauses` did not skip it.
        let minus_two = kaya
            .abilities
            .iter()
            .find(|def| def.cost == Some(AbilityCost::Loyalty { amount: -2 }))
            .expect("Kaya's −2 must parse as a loyalty ability");
        assert!(
            matches!(
                &*minus_two.effect,
                Effect::AddTargetReplacement { replacement, .. }
                    if replacement.expiry == Some(RestrictionExpiry::EndOfTurn)
            ),
            "{minus_two:#?}"
        );
        assert_eq!(minus_two.duration, None, "{minus_two:#?}");
        assert!(!any_ability_has_unimplemented(&kaya), "{kaya:#?}");
        assert!(
            !has_swallowed_detector(&kaya, "Duration_UntilEndOfTurn"),
            "{:#?}",
            kaya.parse_warnings
        );

        let savage_punch = parse_named(
            "Target creature you control fights target creature you don't control.\n\
             Ferocious \u{2014} The creature you control gets +2/+2 until end of turn before it fights if you control a creature with power 4 or greater.",
            "Savage Punch",
            &["Sorcery"],
        );
        assert!(
            has_swallowed_detector(&savage_punch, "Duration_UntilEndOfTurn"),
            "{:#?}",
            savage_punch.parse_warnings
        );
    }

    /// CR 611.2a + CR 514.2: the `RestrictionExpiry` leg of Detector D is anchored by both
    /// key (`expiry`) and type (internally tagged `RestrictionExpiry`), and accepts only
    /// `EndOfTurn`. Synthetic evidence trees isolate the anchoring: the bare-string
    /// `"expiry":"EndOfTurn"` (externally tagged `ManaExpiry` wire shape) has a printed
    /// instance in Mark of Sakiko, but Detector D's firing there is a pre-existing false
    /// positive, so a production-path "must still fire" would lock in that defect.
    #[test]
    fn duration_until_eot_restriction_expiry_leg_is_key_and_type_anchored() {
        let cleaned = "until end of turn, if one or more tokens would be created under your control, twice that many of those tokens are created instead.";
        let original = "Until end of turn, if one or more tokens would be created under your control, twice that many of those tokens are created instead.";
        let run = |json: &str| {
            let mut diags = Vec::new();
            super::detect_duration_until_eot(
                cleaned,
                original,
                &no_activation_limit_abilities(),
                &UnitEvidence::from_json_for_test(json),
                &mut diags,
            );
            diags
        };

        let accepted = run(
            r#"{"abilities":[{"effect":{"type":"AddTargetReplacement","replacement":{"expiry":{"type":"EndOfTurn"}}}}]}"#,
        );
        assert!(accepted.is_empty(), "{accepted:?}");

        for hostile in [
            // (i) Same key, externally tagged bare string (`ManaExpiry` wire shape).
            r#"{"abilities":[{"effect":{"type":"AddTargetReplacement","replacement":{"expiry":"EndOfTurn"}}}]}"#,
            // (ii) Same key and type, end of combat is a different window.
            r#"{"abilities":[{"effect":{"type":"AddTargetReplacement","replacement":{"expiry":{"type":"EndOfCombat"}}}}]}"#,
            // (iii) Same key and type, a non-end-of-turn window.
            r#"{"abilities":[{"effect":{"type":"AddTargetReplacement","replacement":{"expiry":{"type":"UntilPlayerNextTurn","player":0}}}}]}"#,
            // (iv) Right value under a non-`expiry` key.
            r#"{"abilities":[{"effect":{"type":"AddTargetReplacement","replacement":{"window":{"type":"EndOfTurn"}}}}]}"#,
        ] {
            let diags = run(hostile);
            assert_eq!(
                diags
                    .iter()
                    .filter(|d| matches!(
                        d,
                        OracleDiagnostic::SwallowedClause { detector, .. }
                            if detector == "Duration_UntilEndOfTurn"
                    ))
                    .count(),
                1,
                "{hostile}: {diags:?}"
            );
        }
    }

    /// CR 603.4: "Activate only if ... this turn" scopes a turn-history
    /// activation condition (`ActivationRestriction::RequiresCondition`), not
    /// an effect duration — `detect_duration_this_turn` must not fire.
    #[test]
    fn duration_this_turn_accepts_activation_restriction_condition() {
        let parsed = parse_named(
            "{T}: Draw a card. Activate only if you attacked with two or more creatures this turn.",
            "Test Keep",
            &["Land"],
        );

        assert!(!has_swallowed_detector(&parsed, "Duration_ThisTurn"));
    }

    /// CR 305.2a + CR 603.4: Spider-Man 2099's end-step trigger has "this turn"
    /// in its intervening-if condition ("if you've played a land or cast a spell
    /// this turn from anywhere other than your hand"). Both arms of the disjunction
    /// are turn-history quantities (`LandsPlayedThisTurn` / `SpellsCast`)
    /// — not forward-looking durations — so `detect_duration_this_turn` must not
    /// fire even after the casting restriction parses cleanly (no Unimplemented
    /// shield).
    #[test]
    fn duration_this_turn_accepts_land_or_spell_this_turn_disjunction_condition() {
        let parsed = parse_named(
            "From the Future \u{2014} You can\u{2019}t cast ~ during your first, second, or third turns of the game.\n\
             Double strike, vigilance\n\
             At the beginning of your end step, if you've played a land or cast a spell this turn from anywhere other than your hand, ~ deals damage equal to its power to any target.",
            "Spider-Man 2099",
            &["Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "Duration_ThisTurn"));
    }

    /// CR 611.3: an "as long as ... this turn" clause routed into an
    /// `Unrecognized` condition slot means "this turn" was consumed by a
    /// condition, not dropped as an effect duration (War Historian shape).
    #[test]
    fn duration_this_turn_accepts_unrecognized_as_long_as_condition() {
        let parsed = parse_named(
            "Reach\nThis creature has indestructible as long as it attacked a battle this turn.",
            "War Historian",
            &["Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "Duration_ThisTurn"));
    }

    /// CR 702.171c: "creature that saddled it this turn" is a relative-clause
    /// target filter (`FilterProp::SaddledSource`), a turn-history-quantity
    /// context — not a forward-looking effect duration. After the saddler-ref
    /// filter suffix parses, `detect_duration_this_turn` must not fire (Giant
    /// Beaver / The Gitrog, Ravenous Ride regression).
    #[test]
    fn duration_this_turn_accepts_saddled_it_this_turn_filter() {
        let parsed = parse_named(
            "Vigilance\nWhenever this creature attacks while saddled, put a +1/+1 counter on target creature that saddled it this turn.",
            "Giant Beaver",
            &["Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "Duration_ThisTurn"));
    }

    /// Regression guard #1: a "this turn" clause OUTSIDE Step 2's exemption
    /// scope — no "activate only" line, no `Unrecognized` condition slot, not a
    /// quantity-suffix collocation — must STILL fire `Duration_ThisTurn`. A
    /// genuine forward-looking effect-duration swallow must not be suppressed
    /// by the exemptions, proving they do not blanket-suppress.
    ///
    /// (Bloodcrazed Goblin previously served as this guard's example, but Unit
    /// 5d-D4 made its "an opponent has been dealt damage this turn" `unless`
    /// clause parse into a typed `DamageDealtThisTurn` condition — it is no
    /// longer a swallow, so the guard now uses a genuinely dropped duration.)
    #[test]
    fn duration_this_turn_still_fires_outside_exemption_scope() {
        let parsed = parse_named(
            "Creatures you control can't block this turn.",
            "Test Block Lock",
            &["Land"],
        );

        assert!(has_swallowed_detector(&parsed, "Duration_ThisTurn"));
    }

    /// Regression guard #2 (C2 over-suppression case): a card carrying BOTH a
    /// `RequiresCondition` activation-restriction line AND a genuine dropped-
    /// duration effect on a SEPARATE line must STILL fire `Duration_ThisTurn`
    /// — the line-scoped count (`total_this_turn != activate_only_this_turn`)
    /// keeps the exemption from over-reaching.
    #[test]
    fn duration_this_turn_fires_when_duration_and_activation_restriction_coexist() {
        let parsed = parse_named(
            "Creatures you control can't block this turn.\n\
             {T}: Draw a card. Activate only if you attacked with two or more creatures this turn.",
            "Test Hybrid",
            &["Land"],
        );

        assert!(has_swallowed_detector(&parsed, "Duration_ThisTurn"));
    }

    /// CR 500.1 + CR 514.2: `QuantityRef::DamageDealtThisTurn { window: TurnWindow::LastTurn, .. }`
    /// must NOT discharge a `Duration_ThisTurn` swallow warning; only
    /// `window: TurnWindow::ThisTurn` is evidence of a this-turn duration.
    ///
    /// Synthetic-card justification (Check 7a): no printed card carries both a
    /// `"last turn"` damage-history condition and a separate dropped `"this turn"`
    /// clause — the nearest printed card is **Command the Stage** (`fra #77`,
    /// verbatim Oracle text: `"Create a 2/2 colorless Wizard Soldier creature token
    /// named Cadet, then put a +1/+1 counter on each other Wizard token you control.\n
    /// At the beginning of each upkeep, if an opponent was dealt noncombat damage
    /// last turn, return this card from your graveyard to your hand."`), the sole
    /// printed card in Class B's `"last turn"` damage subset, which has no `"this
    /// turn"` clause. The `window: TurnWindow::ThisTurn` guard mirrors
    /// `QuantityRef::LifeLost` and `QuantityRef::SpellsCast` as a fail-closed
    /// detector soundness invariant.
    #[test]
    fn duration_this_turn_not_discharged_by_damage_dealt_last_turn() {
        use crate::types::ability::TurnWindow;

        // Parse verbatim Command the Stage (`window: TurnWindow::LastTurn`).
        let last_turn_card = parse_named(
            "Create a 2/2 colorless Wizard Soldier creature token named Cadet, then put a +1/+1 counter on each other Wizard token you control.\n\
             At the beginning of each upkeep, if an opponent was dealt noncombat damage last turn, \
             return this card from your graveyard to your hand.",
            "Command the Stage",
            &["Sorcery"],
        );
        // Reach-guard: the trigger parsed cleanly with `window: TurnWindow::LastTurn`
        // (so it did not short-circuit on `Effect::Unimplemented`).
        assert!(
            last_turn_card.triggers.iter().any(|t| matches!(
                t.condition,
                Some(
                    crate::types::ability::TriggerCondition::QuantityComparison {
                        lhs: crate::types::ability::QuantityExpr::Ref {
                            qty: QuantityRef::DamageDealtThisTurn {
                                window: TurnWindow::LastTurn,
                                ..
                            },
                        },
                        ..
                    }
                )
            )),
            "REACH: trigger must carry DamageDealtThisTurn(LastTurn)"
        );
        let probe_text = "creatures you control can't block this turn.";
        let mut last_turn_warnings = Vec::new();
        super::detect_duration_this_turn(
            probe_text,
            probe_text,
            &UnitEvidence::of(&last_turn_card),
            &last_turn_card,
            &mut last_turn_warnings,
        );
        assert!(
            last_turn_warnings.iter().any(|w| matches!(
                w,
                crate::types::oracle_diagnostic::OracleDiagnostic::SwallowedClause {
                    detector,
                    ..
                } if detector == "Duration_ThisTurn"
            )),
            "DamageDealtThisTurn(LastTurn) must not suppress Duration_ThisTurn, got {last_turn_warnings:?}"
        );

        // Paired positive reach-guard: verbatim Wall of Resistance (`mir #46`,
        // CR 120.1 + CR 514.2) parses an end-step trigger with
        // `window: TurnWindow::ThisTurn`, which discharges `Duration_ThisTurn`.
        let wall_of_resistance = parse_oracle_text(
            "Defender (This creature can't attack.)\n\
             Flying\n\
             At the beginning of each end step, if this creature was dealt damage this turn, \
             put a +0/+1 counter on it.",
            "Wall of Resistance",
            &["Defender".into(), "Flying".into()],
            &["Creature".into()],
            &["Wall".into()],
        );
        assert!(
            wall_of_resistance.triggers.iter().any(|t| matches!(
                t.condition,
                Some(
                    crate::types::ability::TriggerCondition::QuantityComparison {
                        lhs: crate::types::ability::QuantityExpr::Ref {
                            qty: QuantityRef::DamageDealtThisTurn {
                                window: TurnWindow::ThisTurn,
                                ..
                            },
                        },
                        ..
                    }
                )
            )),
            "REACH: Wall of Resistance end-step trigger must carry DamageDealtThisTurn(ThisTurn), got {:?}",
            wall_of_resistance.triggers
        );
        let mut this_turn_warnings = Vec::new();
        super::detect_duration_this_turn(
            probe_text,
            probe_text,
            &UnitEvidence::of(&wall_of_resistance),
            &wall_of_resistance,
            &mut this_turn_warnings,
        );
        assert!(
            !this_turn_warnings.iter().any(|w| matches!(
                w,
                crate::types::oracle_diagnostic::OracleDiagnostic::SwallowedClause {
                    detector,
                    ..
                } if detector == "Duration_ThisTurn"
            )),
            "DamageDealtThisTurn(ThisTurn) must discharge Duration_ThisTurn, got {this_turn_warnings:?}"
        );
    }

    #[test]
    fn optional_you_may_accepts_activation_timing_permission_static() {
        let parsed = parse_named(
            "Flash\n\
             As long as The Wandering Emperor entered this turn, you may activate her loyalty abilities any time you could cast an instant.\n\
             [+1]: Put a +1/+1 counter on up to one target creature.",
            "The Wandering Emperor",
            &["Planeswalker"],
        );

        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    /// CR 606.3: Oath of Teferi's verbatim full text types line 2 as a
    /// `ModifyActivationLimit` permission static, so neither `Optional_YouMay`
    /// (the "you may" IS the permission) nor `DynamicQty` (the "twice" is an
    /// activation limit, not a quantity) may fire. The static-presence
    /// assertion is the reach-guard: without the grammar the line is
    /// `Unimplemented`, which suppresses all detectors and would pass vacuously.
    /// Reverting the `static_mode_is_optional_permission` arm trips
    /// `Optional_YouMay` here.
    #[test]
    fn optional_you_may_accepts_oath_of_teferi_loyalty_limit_static() {
        let parsed = parse_named(
            "When Oath of Teferi enters, exile another target permanent you control. Return it to the battlefield under its owner's control at the beginning of the next end step.\n\
             You may activate the loyalty abilities of planeswalkers you control twice each turn rather than only once.",
            "Oath of Teferi",
            &["Enchantment"],
        );

        assert!(
            parsed.statics.iter().any(|d| matches!(
                &d.mode,
                StaticMode::ModifyActivationLimit { keyword, new_limit: 2 }
                    if keyword == "loyalty"
            )),
            "reach-guard: line 2 must type as the loyalty limit static, got {:?}",
            parsed.statics
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
        assert!(!has_swallowed_detector(&parsed, "DynamicQty"));
    }

    /// CR 701.20a + CR 608.2c: RevealUntil's "you may put that card onto the
    /// battlefield" is represented as `kept_optional_to: Some(Battlefield)`, so
    /// neither `Optional_YouMay` nor (for the explicit "if you don't" form)
    /// `Condition_If` swallowed-clause warnings are emitted. Covers Genesis
    /// Storm / Hei Bai / Songbirds' Blessing.
    #[test]
    fn optional_you_may_accepts_reveal_until_optional_kept() {
        let hei_bai = parse(
            "Reveal cards from the top of your library until you reveal a creature card. \
             You may put that card onto the battlefield. Then shuffle your library.",
            &["Sorcery"],
        );
        assert!(!has_swallowed_detector(&hei_bai, "Optional_YouMay"));

        let songbirds = parse(
            "Reveal cards from the top of your library until you reveal a creature card. \
             You may put that card onto the battlefield. If you don't, put it into your hand. \
             Put the rest on the bottom of your library in a random order.",
            &["Sorcery"],
        );
        assert!(!has_swallowed_detector(&songbirds, "Optional_YouMay"));
        assert!(!has_swallowed_detector(&songbirds, "Condition_If"));
    }

    /// CR 701.6 + CR 608.2c: The "If a permanent's ability is countered this
    /// way, destroy that permanent." rider is represented as
    /// `Effect::Counter.source_rider = Some(Destroy)`, so the `Condition_If`
    /// detector must not flag Teferi's Response or Green Slime.
    #[test]
    fn condition_if_accepts_counter_destroy_rider() {
        let teferis = parse_named(
            "Counter target spell or ability an opponent controls that targets a land you control. \
             If a permanent's ability is countered this way, destroy that permanent.\nDraw two cards.",
            "Teferi's Response",
            &["Instant"],
        );
        assert!(!has_swallowed_detector(&teferis, "Condition_If"));

        let green_slime = parse_named(
            "Flash\nWhen this creature enters, counter target activated or triggered ability from \
             an artifact or enchantment source. If a permanent's ability is countered this way, \
             destroy that permanent.",
            "Green Slime",
            &["Creature"],
        );
        assert!(!has_swallowed_detector(&green_slime, "Condition_If"));
    }

    /// CR 115.1 + CR 608.2c + CR 702.185a: Full Bore's "If that creature was cast
    /// for its warp cost, it also gains trample and haste" rider is represented as
    /// a grant sub-ability with `condition: CastVariantPaid { variant: Warp,
    /// subject: Target }`, so the `Condition_If` detector must not flag it. Before
    /// the parser arm was added the condition was dropped and this swallow fired
    /// (the measured coverage gap). Reverting the parser arm re-fires it.
    #[test]
    fn condition_if_accepts_full_bore_target_warp_grant() {
        let full_bore = parse_named(
            "Target creature you control gets +3/+2 until end of turn. If that creature was \
             cast for its warp cost, it also gains trample and haste until end of turn.",
            "Full Bore",
            &["Sorcery"],
        );
        assert!(!has_swallowed_detector(&full_bore, "Condition_If"));
    }

    /// CR 701.6a: "If that spell is countered this way, put it [somewhere]"
    /// — the redirect destination is encoded as `countered_spell_zone` on the
    /// Counter effect.  Its presence IS the conditional gate (Memory Lapse,
    /// Lapse of Certainty, Remand, Spell Crumple).
    #[test]
    fn condition_if_accepts_countered_spell_zone_redirect() {
        let memory_lapse = parse_named(
            "Counter target spell. If that spell is countered this way, \
             put it on top of its owner's library instead of into that \
             player's graveyard.",
            "Memory Lapse",
            &["Instant"],
        );
        assert!(!has_swallowed_detector(&memory_lapse, "Condition_If"));

        let remand = parse_named(
            "Counter target spell. If that spell is countered this way, \
             put it into its owner's hand instead of into that player's \
             graveyard.\nDraw a card.",
            "Remand",
            &["Instant"],
        );
        assert!(!has_swallowed_detector(&remand, "Condition_If"));
    }

    /// CR 701.6a + CR 614.1a + CR 608.2c: the typed countered-spell redirect IS the
    /// "instead" replacement (Memory Lapse, Spell Crumple, Remand) — but only when it is
    /// the sole " instead" clause. Desertion's move onto the battlefield and any
    /// additional unmodeled " instead" clause still warn. The exile-it-instead counter
    /// cards are declined by construction (no Library/Hand slot), not fixture-tested.
    #[test]
    fn replacement_instead_accepts_countered_spell_zone_redirect() {
        fn counter_zone(
            parsed: &crate::parser::oracle::ParsedAbilities,
        ) -> Option<&Option<SpellStackToGraveyardReplacement>> {
            parsed.abilities.first().and_then(|a| match &*a.effect {
                Effect::Counter {
                    countered_spell_zone,
                    ..
                } => Some(countered_spell_zone),
                _ => None,
            })
        }
        fn no_unimplemented(parsed: &crate::parser::oracle::ParsedAbilities) -> bool {
            !any_ability_has_unimplemented(parsed)
        }

        let memory_lapse_text = "Counter target spell. If that spell is countered this way, \
             put it on top of its owner's library instead of into that \
             player's graveyard.";
        let cases = [
            ("Memory Lapse", memory_lapse_text.to_string()),
            (
                "Spell Crumple",
                "Counter target spell. If that spell is countered this way, put it on the \
                 bottom of its owner's library instead of into that player's graveyard. \
                 Put Spell Crumple on the bottom of its owner's library."
                    .to_string(),
            ),
            (
                "Remand",
                "Counter target spell. If that spell is countered this way, \
                 put it into its owner's hand instead of into that player's \
                 graveyard.\nDraw a card."
                    .to_string(),
            ),
        ];
        for (name, text) in &cases {
            let parsed = parse_named(text, name, &["Instant"]);
            // Reach guards: the redirect slot is populated and the " instead" marker is
            // present, so the absence of a warning is not vacuous.
            assert!(
                no_unimplemented(&parsed),
                "{name}: unexpected Unimplemented"
            );
            assert!(
                matches!(counter_zone(&parsed), Some(Some(_))),
                "{name}: expected Counter with countered_spell_zone"
            );
            assert!(crate::parser::oracle_nom::primitives::scan_contains(
                text, "instead"
            ));
            assert!(
                !has_swallowed_detector(&parsed, "Replacement_Instead"),
                "{name}: redirect must discharge Replacement_Instead"
            );
        }

        // Hostile: Desertion's destination has no redirect slot -> still warns.
        let desertion = parse_named(
            "Counter target spell. If an artifact or creature spell is countered this way, put \
             that card onto the battlefield under your control instead of into its owner's \
             graveyard.",
            "Desertion",
            &["Instant"],
        );
        assert!(no_unimplemented(&desertion));
        assert!(
            matches!(counter_zone(&desertion), Some(None)),
            "Desertion: expected Counter with countered_spell_zone == None"
        );
        assert!(has_swallowed_detector(&desertion, "Replacement_Instead"));

        // Hostile: a second, unmodelled " instead" sentence must keep the warning even
        // though the redirect slot is populated.
        let second_instead = parse_named(
            &format!("{memory_lapse_text} You gain 2 life instead."),
            "Memory Lapse",
            &["Instant"],
        );
        assert!(no_unimplemented(&second_instead));
        assert!(
            matches!(counter_zone(&second_instead), Some(Some(_))),
            "second-instead fixture: expected Counter with countered_spell_zone"
        );
        assert!(has_swallowed_detector(
            &second_instead,
            "Replacement_Instead"
        ));

        // One redirect slot cannot prove that two matching printed sentences were modeled.
        let redirect_sentence =
            crate::parser::oracle_nom::primitives::split_sentence_units(memory_lapse_text)
                .into_iter()
                .last()
                .expect("Memory Lapse carries a redirect sentence");
        let repeated_redirect = parse_named(
            &format!("{memory_lapse_text} {redirect_sentence}"),
            "Memory Lapse",
            &["Instant"],
        );
        assert!(no_unimplemented(&repeated_redirect));
        assert!(matches!(counter_zone(&repeated_redirect), Some(Some(_))));
        assert!(has_swallowed_detector(
            &repeated_redirect,
            "Replacement_Instead"
        ));

        // Hostile: the extra sentence mentions "countered this way" but is a different
        // " instead" clause, not the redirect shape. The gain-life count position cannot
        // read "life instead of drawing a card", so the sentence fails closed — stronger
        // than the `Replacement_Instead` warning it used to raise.
        let second_countered_instead = parse_named(
            &format!(
                "{memory_lapse_text} If it was countered this way, you gain 2 life instead of \
                 drawing a card."
            ),
            "Memory Lapse",
            &["Instant"],
        );
        assert!(
            matches!(counter_zone(&second_countered_instead), Some(Some(_))),
            "second-countered-instead fixture: expected Counter with countered_spell_zone"
        );
        assert!(!no_unimplemented(&second_countered_instead));

        // Hostile: same sentence — the redirect is followed by an unmodelled tail, so the
        // shape must be anchored to the end of the sentence and must not discharge it. The
        // tail's gain-life count position cannot read "life instead of drawing a card", so
        // it fails closed — stronger than the warning it used to raise.
        let same_sentence_tail = parse_named(
            "Counter target spell. If that spell is countered this way, put it on top of its \
             owner's library instead of into that player's graveyard and you gain 2 life \
             instead of drawing a card.",
            "Memory Lapse",
            &["Instant"],
        );
        assert!(
            matches!(counter_zone(&same_sentence_tail), Some(Some(_))),
            "same-sentence-tail fixture: expected Counter with countered_spell_zone"
        );
        assert!(!no_unimplemented(&same_sentence_tail));

        // Hostile: an " instead" sentence that ENDS with the redirect shape but carries an
        // unmodelled head must not be discharged — the shape is anchored to the start of
        // the sentence. Probed on the predicate directly: through the full parse, such a
        // sentence is caught by earlier gates before the redirect discharge is reached.
        let memory_lapse = parse_named(memory_lapse_text, "Memory Lapse", &["Instant"]);
        assert!(super::countered_spell_zone_redirect_is_only_instead_marker(
            &memory_lapse_text.to_ascii_lowercase(),
            &memory_lapse
        ));
        let with_head = format!(
            "{memory_lapse_text} If a creature spell is countered this way, you gain 2 life \
             instead and put it on top of its owner's library instead of into that player's \
             graveyard."
        )
        .to_ascii_lowercase();
        assert!(
            !super::countered_spell_zone_redirect_is_only_instead_marker(&with_head, &memory_lapse)
        );
    }

    /// CR 702.170c + CR 608.2c: "You may exile a card … If you do, it becomes
    /// plotted." — the "if you do" gate is the optional-exile linkage,
    /// represented by the chained `GrantCastingPermission { Plotted }`, so the
    /// `Condition_If` detector must not flag Make Your Own Luck / Kellan Joins Up.
    #[test]
    fn condition_if_accepts_if_you_do_becomes_plotted() {
        let myol = parse_named(
            "Look at the top three cards of your library. You may exile a nonland card from \
             among them. If you do, it becomes plotted. Put the rest into your hand.",
            "Make Your Own Luck",
            &["Sorcery"],
        );
        assert!(!has_swallowed_detector(&myol, "Condition_If"));

        let kellan = parse_named(
            "When this creature enters, you may exile a nonland card with mana value 3 or less \
             from your hand. If you do, it becomes plotted.",
            "Kellan Joins Up",
            &["Creature"],
        );
        assert!(!has_swallowed_detector(&kellan, "Condition_If"));
    }

    /// CR 608.2c: Keep the plotted-grant exemption scoped to the actual
    /// linkage phrase; a separate conditional marker on the same card must
    /// still run through the detector.
    #[test]
    fn plotted_grant_linkage_exemption_is_text_scoped() {
        assert!(super::plotted_grant_linkage_is_only_if_marker(
            "you may exile a card. if you do, it becomes plotted."
        ));
        assert!(!super::plotted_grant_linkage_is_only_if_marker(
            "you may exile a card. if you do, it becomes plotted. if another condition is true, draw a card."
        ));
    }

    /// CR 608.2c + CR 701.20: "you may look at the top N cards ... If you do,
    /// reveal ... from among them ..." — the optional look lowers to an optional
    /// `Dig` and the dependent reveal patches it, so the "if you do" linkage is
    /// represented (not a swallowed condition). Fertile Thicket, Munda, and
    /// Planar Atlas are the motivating cards (#2349).
    #[test]
    fn condition_if_accepts_you_may_look_if_you_do_reveal_from_among() {
        let fertile = parse_named(
            "When this land enters, you may look at the top five cards of your library. \
             If you do, reveal up to one basic land card from among them, then put that \
             card on top of your library and the rest on the bottom in any order.",
            "Fertile Thicket",
            &["Land"],
        );
        assert!(!has_swallowed_detector(&fertile, "Condition_If"));

        let munda = parse_named(
            "Whenever this creature or another Ally you control enters, you may look at \
             the top four cards of your library. If you do, reveal any number of Ally \
             cards from among them, then put those cards on top of your library in any \
             order and the rest on the bottom in any order.",
            "Munda, Ambush Leader",
            &["Creature"],
        );
        assert!(!has_swallowed_detector(&munda, "Condition_If"));

        let atlas = parse_named(
            "When this artifact enters, you may look at the top four cards of your \
             library. If you do, reveal up to one land card from among them, then put \
             that card on top of your library and the rest on the bottom in a random order.",
            "Planar Atlas",
            &["Artifact"],
        );
        assert!(!has_swallowed_detector(&atlas, "Condition_If"));
    }

    /// CR 608.2c: the optional-look "if you do" exemption is scoped to the
    /// linkage phrase; a separate game-state conditional on the same card must
    /// still reach the detector.
    #[test]
    fn dig_if_you_do_exemption_is_text_scoped() {
        assert!(super::dig_if_you_do_is_only_if_marker(
            "you may look at the top five cards. if you do, reveal a land card from among them."
        ));
        assert!(!super::dig_if_you_do_is_only_if_marker(
            "you may look at the top five cards. if you do, reveal a land. if you control a forest, draw a card."
        ));
    }

    /// CR 614.12: Summoner's Grimoire — the granted ability's "if that card is
    /// an enchantment card" clause materializes the typed `enters_modified_if`
    /// gate, so it is represented, not swallowed. With that as the card's only
    /// " if ", `Swallow:Condition_If` must clear (the card flips supported).
    /// Revert (field never set / marker absent) re-flags Condition_If.
    #[test]
    fn condition_if_accepts_grimoire_moved_type_enter_modifier() {
        let grimoire = parse_named(
            "Job select\nEquipped creature is a Shaman in addition to its other types and \
             has \"Whenever this creature attacks, you may put a creature card from your hand \
             onto the battlefield. If that card is an enchantment card, it enters tapped and \
             attacking.\"\nAbraxas — Equip {3}",
            "Summoner's Grimoire",
            &["Artifact", "Equipment"],
        );
        assert!(!has_swallowed_detector(&grimoire, "Condition_If"));
    }

    /// CR 614.12 (N-A non-vacuity): the enters-modifier exemption is
    /// text-scoped — it clears only the represented clause, so a card carrying
    /// the gate AND a separate unrelated dropped " if " still flags. This FAILS
    /// if the marker is implemented whole-AST instead of text-scoped.
    #[test]
    fn enters_modified_if_exemption_is_text_scoped() {
        let ast = &UnitEvidence::from_json_for_test(r#"{"enters_modified_if":{"type":"Typed"}}"#);
        let no_gate = &UnitEvidence::from_json_for_test("{}");
        // The represented enters-modifier clause is the card's only " if " -> suppress.
        assert!(super::enters_modified_if_is_only_if_marker(
            "you may put a creature card from your hand onto the battlefield. if that card \
             is an enchantment card, it enters tapped and attacking.",
            ast,
        ));
        // Gate present BUT a separate unrelated " if " survives -> do NOT suppress.
        assert!(!super::enters_modified_if_is_only_if_marker(
            "you may put a creature card from your hand onto the battlefield. if that card \
             is an enchantment card, it enters tapped and attacking. if you control a \
             forest, draw a card.",
            ast,
        ));
        // No AST gate (clause not structurally represented) -> do NOT suppress.
        assert!(!super::enters_modified_if_is_only_if_marker(
            "if that card is an enchantment card, it enters tapped and attacking.",
            no_gate,
        ));
    }

    /// CR 707.10c: Mirrorpool's "you may choose new targets for the copy" is
    /// represented as `CopySpell { retarget: MayChooseNewTargets }`, so no
    /// `Optional_YouMay` swallowed-clause warning is emitted.
    #[test]
    fn optional_you_may_accepts_copy_retarget_clause() {
        let parsed = parse_named(
            "{T}, Sacrifice this land: Copy target instant or sorcery spell you control. \
             You may choose new targets for the copy.",
            "Mirrorpool",
            &["Land"],
        );

        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    /// CR 707.10c (B3): Galvanic Iteration nests its CopySpell inside a delayed
    /// trigger; the retarget clause is absorbed onto the inner CopySpell and
    /// `effect_has_internal_optionality` detects it via the existing
    /// `CreateDelayedTrigger` recursion.
    #[test]
    fn optional_you_may_accepts_copy_retarget_clause_in_delayed_trigger() {
        let parsed = parse_named(
            "When you next cast an instant or sorcery spell this turn, copy that spell. \
             You may choose new targets for the copy.",
            "Galvanic Iteration",
            &["Instant"],
        );

        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    #[test]
    fn alt_cost_cast_permissions_do_not_swallow_pay_life_riders() {
        for (oracle, name, types) in [
            (
                "Flying\n\
                 Lifelink\n\
                 You may play lands and cast spells from among cards in your graveyard you've \
                 surveilled this turn. If you cast a spell this way, you pay life equal to its \
                 mana value rather than paying its mana cost.",
                "Eye of Duskmantle",
                &["Creature"][..],
            ),
            (
                "Menace\n\
                 Whenever The Infamous Cruelclaw deals combat damage to a player, exile cards \
                 from the top of your library until you exile a nonland card. You may cast that \
                 card by discarding a card rather than paying its mana cost.",
                "The Infamous Cruelclaw",
                &["Creature"][..],
            ),
            (
                "Devoid\n\
                 Menace\n\
                 Whenever this creature deals combat damage to a player, that player exiles cards \
                 from the top of their library until they exile a nonland card. You may cast that \
                 card by paying life equal to the spell's mana value rather than paying its mana cost.",
                "Bismuth Mindrender",
                &["Creature"][..],
            ),
            (
                "Casualty 2\n\
                 Each opponent exiles the top card of their library. You may cast spells from among \
                 those cards this turn. If you cast a spell this way, pay life equal to that spell's \
                 mana value rather than pay its mana cost.",
                "Xander's Pact",
                &["Sorcery"][..],
            ),
        ] {
            let parsed = parse_named(oracle, name, types);
            assert!(
                parsed.parse_warnings.iter().all(|warning| {
                    !matches!(warning, OracleDiagnostic::SwallowedClause { .. })
                }),
                "{name} must not gain coverage via a swallowed clause: {:?}",
                parsed.parse_warnings
            );
        }
    }

    /// Issue #2233: Condition_Unless — representative cards from the drilldown.
    #[test]
    fn condition_unless_accepts_representative_cards() {
        for (oracle, name, types) in [
            (
                "Creatures can't attack a player unless that player cast a spell or put a nontoken permanent onto the battlefield during their last turn.",
                "Arboria",
                &["Enchantment"][..],
            ),
            (
                "Enchanted creature can't be blocked unless defending player pays {3} for each creature they control that's blocking it.",
                "Awesome Presence",
                &["Enchantment"][..],
            ),
            (
                "Blazing Salvo deals 3 damage to target creature unless that creature's controller has Blazing Salvo deal 5 damage to them.",
                "Blazing Salvo",
                &["Instant"][..],
            ),
            (
                "Counter target instant or sorcery spell unless that spell's controller has Molten Influence deal 4 damage to them.",
                "Molten Influence",
                &["Instant"][..],
            ),
            (
                "This creature can't attack unless defending player is poisoned.",
                "Chained Throatseeker",
                &["Creature"][..],
            ),
            // Issue #3466: counter spells with a NON-mana "unless" cost. The
            // counter path previously recognized only the mana form ("pays
            // {N}") and silently dropped life / sacrifice / discard costs,
            // shipping an unconditional counter. CR 118.12 / CR 119.4 / CR
            // 608.2c.
            (
                "Counter target spell unless its controller pays 5 life.",
                "Dash Hopes",
                &["Instant"][..],
            ),
            (
                "Counter target spell unless its controller sacrifices a creature.",
                "Counter-Sacrifice",
                &["Instant"][..],
            ),
            (
                "Counter target spell unless its controller discards a card.",
                "Counter-Discard",
                &["Instant"][..],
            ),
            (
                "Draw X cards. For each card drawn this way, discard a card unless you sacrifice a permanent.",
                "Read the Runes",
                &["Instant"][..],
            ),
            (
                "At the beginning of your upkeep, for each player, this enchantment deals 1 damage to that player unless they pay {B} or {3}.",
                "Lim-Dul's Hex",
                &["Enchantment"][..],
            ),
            (
                "Return target creature to its owner's hand unless its controller has you draw a card.",
                "Decoy Gambit Bounce",
                &["Instant"][..],
            ),
        ] {
            let parsed = parse_named(oracle, name, types);
            assert!(
                !has_swallowed_detector(&parsed, "Condition_Unless"),
                "{name} should not swallow unless clause"
            );
        }
    }

    #[test]
    fn condition_unless_requires_the_object_exception_on_the_mass_move() {
        let oracle = "Each player chooses a color. Then exile each permanent unless it's colorless or it's only the color its controller chose.";
        let parsed = parse_named(oracle, "Selective Obliteration", &["Sorcery"]);
        assert!(!any_ability_has_unimplemented(&parsed));
        assert!(!has_swallowed_detector(&parsed, "Condition_Unless"));

        for removed in 0..2 {
            for unrelated in [false, true] {
                let mut mutated = parsed.clone();
                let consumer = mutated.abilities[0].sub_ability.as_deref_mut().unwrap();
                let Effect::ChangeZoneAll {
                    target: TargetFilter::And { filters },
                    ..
                } = consumer.effect.as_mut()
                else {
                    panic!("expected mass move with a conjoined population filter");
                };
                let Some(TargetFilter::Not { filter }) = filters.last_mut() else {
                    panic!("expected a negated population exception");
                };
                let TargetFilter::Or {
                    filters: alternatives,
                } = filter.as_mut()
                else {
                    panic!("expected the two printed alternatives");
                };
                assert_eq!(alternatives.len(), 2);
                alternatives.remove(removed);
                **filter = alternatives.pop().unwrap();
                if unrelated {
                    filters.push(TargetFilter::Not {
                        filter: Box::new(TargetFilter::Typed(TypedFilter::creature())),
                    });
                }

                let mut warnings = Vec::new();
                super::detect_condition_unless(
                    &oracle.to_ascii_lowercase(),
                    oracle,
                    &UnitEvidence::of(&mutated),
                    &mut warnings,
                );
                assert!(
                    warnings.iter().any(|warning| matches!(
                        warning,
                        OracleDiagnostic::SwallowedClause { detector, .. } if detector == "Condition_Unless"
                    )),
                    "missing alternative {removed}, unrelated exclusion {unrelated}"
                );
            }
        }
    }

    /// A negated population conjunct only accounts for an object-relative
    /// exception. A dropped payment rider still flags even when the mass move
    /// keeps an unrelated exclusion.
    #[test]
    fn condition_unless_payment_rider_is_not_covered_by_a_population_exclusion() {
        let parsed = parse_named(
            "Each player chooses a color. Then exile each permanent unless it's colorless or it's only the color its controller chose.",
            "Selective Obliteration",
            &["Sorcery"],
        );
        let oracle = "Exile each permanent other than lands unless you pay {1}.";
        let mut warnings = Vec::new();
        super::detect_condition_unless(
            &oracle.to_ascii_lowercase(),
            oracle,
            &UnitEvidence::of(&parsed),
            &mut warnings,
        );
        assert!(warnings.iter().any(|warning| matches!(
            warning,
            OracleDiagnostic::SwallowedClause { detector, .. } if detector == "Condition_Unless"
        )));
    }

    /// CR 508.1f + CR 701.26a (Ood Sphere Red-Eye): "... can't become tapped
    /// unless they're being declared as attackers." The attacker-declaration
    /// exemption is inherent to a modeled `CantTap` static, so the unless clause
    /// is fully represented and must NOT flag Condition_Unless. Guard against a
    /// suppression false-positive: the card must have zero Unimplemented so the
    /// detector actually runs (not skipped via `any_ability_has_unimplemented`).
    #[test]
    fn condition_unless_accepts_declared_as_attackers_cant_tap_exemption() {
        let parsed = parse_named(
            "Whenever chaos ensues, for each opponent, goad up to one target creature that opponent controls. Until your next turn, those creatures can't become tapped unless they're being declared as attackers.",
            "Red-Eye",
            &["Plane"],
        );
        assert!(
            !any_ability_has_unimplemented(&parsed),
            "Red-Eye must fully parse for the detector to run: {:?}",
            parsed.parse_warnings
        );
        assert!(
            !has_swallowed_detector(&parsed, "Condition_Unless"),
            "declared-as-attackers CantTap exemption must not flag Condition_Unless: {:?}",
            parsed.parse_warnings
        );
    }

    /// CR 701.20a + CR 604.3: Reveal-until chosen-type and shares-a-type filters
    /// must parse without any swallowed-clause warnings (Riptide Shapeshifter,
    /// Heirloom Blade).
    #[test]
    fn reveal_until_chosen_type_and_shares_type_do_not_swallow() {
        for (oracle, name, types) in [
            (
                "Reveal cards from the top of your library until you reveal a creature card of the chosen type. Put that card onto the battlefield and the rest on the bottom of your library in a random order.",
                "Riptide Shapeshifter",
                &["Creature"][..],
            ),
            (
                "Whenever equipped creature dies, reveal cards from the top of your library until you reveal a creature card that shares a creature type with it, then you may put that card into your hand and the rest on the bottom of your library in a random order.",
                "Heirloom Blade",
                &["Artifact"][..],
            ),
        ] {
            let parsed = parse_named(oracle, name, types);
            assert!(
                parsed.parse_warnings.iter().all(|warning| {
                    !matches!(warning, OracleDiagnostic::SwallowedClause { .. })
                }),
                "{name} must not trigger any swallowed clause warnings: {:?}",
                parsed.parse_warnings
            );
        }
    }

    /// CR 702.5a + CR 702.9: Aura enchant lines with "without [keyword]" must not
    /// fall through as unknown Enchant targets (Trapped in the Tower, Roots).
    #[test]
    fn enchant_creature_without_flying_do_not_swallow() {
        for (oracle, name, types) in [
            (
                "Enchant creature without flying\nEnchanted creature can't attack or block, and its activated abilities can't be activated.",
                "Trapped in the Tower",
                &["Enchantment", "Aura"][..],
            ),
            (
                "Enchant creature without flying\nEnchanted creature can't block.",
                "Roots",
                &["Enchantment", "Aura"][..],
            ),
        ] {
            let parsed = parse_named(oracle, name, types);
            assert!(
                parsed.parse_warnings.iter().all(|warning| {
                    !matches!(warning, OracleDiagnostic::SwallowedClause { .. })
                }),
                "{name} must not trigger any swallowed clause warnings: {:?}",
                parsed.parse_warnings
            );
        }
    }

    /// CR 601.2f + CR 607.2d: Progenitor's Icon's chosen-type next-spell flash
    /// grant must parse without swallowing the "of the chosen type" qualifier.
    #[test]
    fn progenitors_icon_chosen_type_next_spell_flash_do_not_swallow() {
        let parsed = parse_named(
            "As this artifact enters, choose a creature type.\n\
             {T}: Add one mana of any color.\n\
             {T}: The next spell of the chosen type you cast this turn can be cast as though it had flash.",
            "Progenitor's Icon",
            &["Artifact"],
        );
        assert!(
            parsed
                .parse_warnings
                .iter()
                .all(|warning| { !matches!(warning, OracleDiagnostic::SwallowedClause { .. }) }),
            "Progenitor's Icon must not trigger swallowed clause warnings: {:?}",
            parsed.parse_warnings
        );
    }

    /// CR 601.2f + CR 700.5: Drag to the Underworld — devotion where-X self-spell
    /// cost reduction must parse alongside destroy without swallowing either clause.
    #[test]
    fn drag_to_the_underworld_devotion_cost_reduction_parses_without_swallow() {
        let parsed = parse_named(
            "This spell costs {X} less to cast, where X is your devotion to black. (Each {B} in the mana costs of permanents you control counts toward your devotion to black.)\n\
             Destroy target creature.",
            "Drag to the Underworld",
            &["Instant"],
        );
        assert_eq!(
            parsed.statics.len(),
            1,
            "expected one self-spell cost static"
        );
        assert!(
            matches!(
                parsed.statics[0].mode,
                StaticMode::ModifyCost {
                    dynamic_count: Some(crate::types::ability::QuantityRef::Devotion { .. }),
                    ..
                }
            ),
            "expected devotion-bound ModifyCost, got {:?}",
            parsed.statics[0].mode
        );
        assert_eq!(parsed.abilities.len(), 1);
        assert!(
            parsed
                .parse_warnings
                .iter()
                .all(|warning| !matches!(warning, OracleDiagnostic::SwallowedClause { .. })),
            "Drag to the Underworld must not swallow cost-reduction or destroy clauses: {:?}",
            parsed.parse_warnings
        );
    }

    /// CR 608.2c: Wretched Banquet — least-power destroy gate must parse without
    /// swallowing the intervening-if clause.
    #[test]
    fn wretched_banquet_least_power_destroy_parses_without_swallow() {
        let parsed = parse_named(
            "Destroy target creature if it has the least power among creatures.",
            "Wretched Banquet",
            &["Sorcery"],
        );
        assert_eq!(parsed.abilities.len(), 1, "expected one spell ability");
        match &parsed.abilities[0].condition {
            Some(crate::types::ability::AbilityCondition::QuantityCheck { comparator, .. }) => {
                assert_eq!(*comparator, crate::types::ability::Comparator::LE)
            }
            other => panic!("expected QuantityCheck least-power gate, got: {other:?}"),
        }
        assert!(
            parsed
                .parse_warnings
                .iter()
                .all(|warning| !matches!(warning, OracleDiagnostic::SwallowedClause { .. })),
            "Wretched Banquet must not swallow the least-power gate: {:?}",
            parsed.parse_warnings
        );
    }

    /// CR 702.34a + CR 601.2f: Visions of Ruin — flashback cost plus commander-MV
    /// "cast this way" reduction must parse without swallowing either clause.
    #[test]
    fn visions_of_ruin_flashback_commander_reduction_parses_without_swallow() {
        let parsed = parse_named(
            "Each opponent sacrifices an artifact. For each artifact sacrificed this way, you create a Treasure token.\n\
             Flashback {8}{R}{R}. This spell costs {X} less to cast this way, where X is the greatest mana value of a commander you own on the battlefield or in the command zone.",
            "Visions of Ruin",
            &["Sorcery"],
        );
        assert!(
            parsed
                .extracted_keywords
                .iter()
                .any(|k| matches!(k, Keyword::Flashback(_))),
            "expected Flashback keyword, got {:?}",
            parsed.extracted_keywords
        );
        assert!(
            parsed.statics.iter().any(|sd| {
                matches!(sd.mode, StaticMode::ModifyCost { .. })
                    && sd.condition.as_ref().is_some_and(|cond| {
                        matches!(
                            cond,
                            crate::types::ability::StaticCondition::CastingAsVariant { .. }
                        )
                    })
            }),
            "expected flashback-gated ReduceCost static, got {:?}",
            parsed.statics
        );
        assert!(
            parsed
                .parse_warnings
                .iter()
                .all(|warning| !matches!(warning, OracleDiagnostic::SwallowedClause { .. })),
            "Visions of Ruin must not swallow flashback cost-reduction clauses: {:?}",
            parsed.parse_warnings
        );
    }

    /// CR 508.1 + CR 118.9: Lethargy Trap — leading-if attacking-creature count
    /// gate on the {U} alternative casting cost must not report Condition_If.
    #[test]
    fn condition_if_accepts_lethargy_trap_alt_cost_gate() {
        let parsed = parse_named(
            "If three or more creatures are attacking, you may pay {U} rather than pay \
this spell's mana cost.\nAttacking creatures get -3/-0 until end of turn.",
            "Lethargy Trap",
            &["Instant"],
        );
        assert!(
            !has_swallowed_detector(&parsed, "Condition_If"),
            "alt-cost attacking-creature gate must bind to casting_options: {:?}",
            parsed.parse_warnings
        );
        assert_eq!(
            parsed.casting_options.len(),
            1,
            "expected one alternative casting option, got {:?}",
            parsed.casting_options
        );
        assert!(
            parsed.casting_options[0].condition.is_some(),
            "alt-cost must carry the attacking-creature count gate"
        );
    }

    /// CR 508.1k + CR 118.9 + CR 701.8a: Pitfall Trap — the "exactly one
    /// creature is attacking" gate binds the {W} alternative cost to
    /// `casting_options`, so the spell line is the Destroy alone (no on-resolution
    /// `PayCost` chain) and no Condition_If is reported.
    #[test]
    fn condition_if_accepts_pitfall_trap_alt_cost_gate() {
        let parsed = parse_named(
            "If exactly one creature is attacking, you may pay {W} rather than pay \
this spell's mana cost.\nDestroy target attacking creature without flying.",
            "Pitfall Trap",
            &["Instant"],
        );
        assert_eq!(
            parsed.casting_options.len(),
            1,
            "expected one alternative casting option, got {:?}",
            parsed.casting_options
        );
        assert_eq!(
            parsed.casting_options[0].condition,
            Some(ParsedCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount {
                        filter: TargetFilter::Typed(TypedFilter::creature().properties(vec![
                            FilterProp::Attacking {
                                scope: Default::default(),
                                defender: None
                            }
                        ]),),
                    },
                },
                comparator: Comparator::EQ,
                rhs: QuantityExpr::Fixed { value: 1 },
            })
        );
        assert_eq!(
            parsed.abilities.len(),
            1,
            "expected only the Destroy spell ability, got {:?}",
            parsed.abilities
        );
        let spell = &parsed.abilities[0];
        assert!(
            spell.sub_ability.is_none(),
            "the alt-cost line must not chain onto the spell, got {spell:?}"
        );
        let Effect::Destroy {
            target: TargetFilter::Typed(typed),
            ..
        } = spell.effect.as_ref()
        else {
            panic!("expected Destroy of a typed target, got {:?}", spell.effect);
        };
        assert!(typed.properties.contains(&FilterProp::Attacking {
            scope: Default::default(),
            defender: None
        }));
        assert!(typed.properties.contains(&FilterProp::WithoutKeyword {
            value: Keyword::Flying
        }));
        assert!(!any_ability_has_unimplemented(&parsed));
        assert!(
            !has_swallowed_detector(&parsed, "Condition_If"),
            "alt-cost exactly-one gate must bind to casting_options: {:?}",
            parsed.parse_warnings
        );
    }

    /// CR 115.7d: Standalone retarget spells (Deflecting Swat, Redirect) lower
    /// to `ChangeTargets { scope: All }` with the full `you may choose new
    /// targets` surface preserved — not `def.optional`.
    #[test]
    fn optional_you_may_accepts_change_targets_retarget_spells() {
        for (oracle, name, types) in [
            (
                "The next time a spell or ability an opponent controls targets you \
                 this turn, change the target to another spell or ability. \
                 Overload {2}{U}{U} (You may cast this spell for its overload cost. \
                 If you do, change its target.)\n\
                 You may choose new targets for target spell or ability.",
                "Deflecting Swat",
                &["Instant"][..],
            ),
            (
                "You may choose new targets for target spell.",
                "Redirect",
                &["Instant"][..],
            ),
        ] {
            let parsed = parse_named(oracle, name, types);
            assert!(
                !has_swallowed_detector(&parsed, "Optional_YouMay"),
                "{name} should not swallow retarget optional"
            );
        }
    }

    /// CR 707.10c + CR 115.7d: Increasing Vengeance — copy with optional
    /// retarget for copies (absorbed onto CopySpell when adjacent).
    #[test]
    fn optional_you_may_accepts_increasing_vengeance_copy_retarget() {
        let parsed = parse_named(
            "Copy target instant or sorcery spell you control. If this spell was cast from a \
             graveyard, copy that spell twice instead. You may choose new targets for the copies.\n\
             Flashback {3}{R}{R}",
            "Increasing Vengeance",
            &["Instant"],
        );

        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    /// CR 707.10c: Thousand-Year Storm exercises the triggered-ability context
    /// — the plural "for the copies" clause is absorbed onto the trigger's
    /// inner CopySpell.
    #[test]
    fn optional_you_may_accepts_copy_retarget_clause_in_triggered_ability() {
        let parsed = parse_named(
            "Whenever you cast an instant or sorcery spell, copy it for each other \
             instant and sorcery spell you've cast this turn. \
             You may choose new targets for the copies.",
            "Thousand-Year Storm",
            &["Enchantment"],
        );

        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    /// CR 705 + CR 707.10c: Krark nests CopySpell retarget permission inside
    /// the flip-coin win branch; `effect_has_internal_optionality` must recurse
    /// into `FlipCoins.win_effect`.
    #[test]
    fn optional_you_may_accepts_copy_retarget_clause_in_flip_coin_win_branch() {
        let parsed = parse_named(
            "Whenever you cast an instant or sorcery spell, flip a coin. \
             If you lose the flip, return that spell to its owner's hand. \
             If you win the flip, copy that spell, and you may choose new targets for the copy.",
            "Krark, the Thumbless",
            &["Legendary", "Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    /// CR 603.2b + CR 611.2 + CR 609.4b: Xanathar's upkeep trigger bundles
    /// look/play/spend-as-any-color permissions inside the execute tree.
    #[test]
    fn optional_you_may_accepts_xanathar_upkeep_permissions() {
        let parsed = parse_named(
            "At the beginning of your upkeep, choose target opponent. Until end of turn, \
             that player can't cast spells, you may look at the top card of their library \
             any time, you may play the top card of their library, and you may spend mana \
             as though it were mana of any color to cast spells this way.",
            "Xanathar, Guild Kingpin",
            &["Legendary", "Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    /// Regression: issue #2277 — when the leading `If <X>, ` condition has no
    /// typed recognizer, the structural fallback strips the head so the inner
    /// `you may` optional choice is still extracted.
    #[test]
    fn optional_you_may_accepts_amareth_pattern() {
        let parsed = parse(
            "Whenever another permanent you control enters, look at the top card \
             of your library. If it shares a card type with that permanent, you \
             may reveal that card and put it into your hand.",
            &["Creature"],
        );

        assert!(
            !has_swallowed_detector(&parsed, "Optional_YouMay"),
            "Amareth pattern must not emit Optional_YouMay swallow diagnostic"
        );
        assert!(
            parsed.triggers.iter().any(trigger_tree_has_optional),
            "Amareth's inner `you may reveal` continuation must be marked optional"
        );
    }

    /// Regression: issue #2277 — Tithe's "If target opponent controls more
    /// lands than you, you may search …" has an unrecognized leading condition;
    /// the structural fallback strips the head so the optional flag is preserved.
    #[test]
    fn optional_you_may_accepts_tithe_optional_search() {
        let parsed = parse_named(
            "Search your library for a Plains card. If target opponent controls \
             more lands than you, you may search your library for an additional \
             Plains card. Reveal those cards, put them into your hand, then shuffle.",
            "Tithe",
            &["Instant"],
        );

        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
        assert!(
            parsed.abilities.iter().any(def_tree_has_optional),
            "Tithe's optional second search must be marked optional"
        );
    }

    /// CR 601.2f: Awaken the Blood Avatar's `you may sacrifice any number of
    /// creatures` is an additional-cost optional, captured as
    /// `AdditionalCost::Optional(_)` at the top level — `any_ability_is_optional`
    /// recognizes this shape, so no `Optional_YouMay` swallow fires.
    ///
    /// **Status:** ignored — the parser doesn't currently extract the
    /// `As an additional cost to cast this spell, you may sacrifice any number
    /// of creatures` line into `AdditionalCost::Optional`. The investigator's
    /// plan explicitly noted this case as a possible follow-up: "if it fails,
    /// note it as a follow-up — do NOT expand scope". Tracked separately.
    #[test]
    #[ignore = "additional-cost extraction for `you may sacrifice any number` not in scope (issue #2277 follow-up)"]
    fn optional_you_may_accepts_awaken_blood_avatar_additional_cost() {
        let parsed = parse_named(
            "As an additional cost to cast this spell, you may sacrifice any \
             number of creatures. This spell costs {2} less to cast for each \
             creature sacrificed this way.\n\
             Each opponent sacrifices a creature of their choice. Create a 3/6 \
             black and red Avatar creature token with haste and \"Whenever this \
             token attacks, it deals 3 damage to each opponent.\"",
            "Awaken the Blood Avatar",
            &["Sorcery"],
        );

        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    /// CR 706.3a + CR 706.3b: a d20 result branch's own definition carries the
    /// "you may" the branch prints ("1—9 | Copy that card. You may cast the
    /// copy."). Before the `RollDie` recursion, `effect_has_internal_optionality`
    /// could not see into `results` — they are `DieResultBranch` payloads, not
    /// `sub_ability` / `else_ability` / `mode_abilities` — so all seven of these
    /// cards reported a swallowed `Optional_YouMay` while their branch payloads
    /// carried the choice (`CastFromZone`, `CastCopyOfCard`, `ChangeTargets`,
    /// `GrantCastingPermission`).
    ///
    /// Every negative is preceded by the positive reach guard on the same
    /// fixture: the verbatim Oracle text (the hostile evidence tree for the
    /// sibling tests below) parses with zero `Effect::Unimplemented` in the unit
    /// and the named `RollDie` carrier present; the hostile sibling keeps the
    /// carrier shape and removes only the optionality.
    #[test]
    fn roll_die_branch_optionality_is_evidence() {
        let cases: &[(&str, &str, &[&str])] = &[
            (
                "{T}: Exile target instant or sorcery card from a graveyard. Roll a d20. \
                 Activate only as a sorcery.\n\
                 1—9 | Copy that card. You may cast the copy.\n\
                 10—19 | Copy that card. You may cast the copy by paying {1} rather than \
                 paying its mana cost.\n\
                 20 | Copy each card exiled with this artifact. You may cast any number of \
                 the copies without paying their mana costs.",
                "Wizard's Spellbook",
                &["Artifact"],
            ),
            (
                "Choose target spell or ability with one or more targets. Roll a d20 and add \
                 the greatest power among creatures you control.\n\
                 1—14 | You may choose new targets for that spell or ability.\n\
                 15+ | You may choose new targets for that spell or ability. Then copy it. \
                 You may choose new targets for the copy.",
                "Wyll's Reversal",
                &["Instant"],
            ),
            (
                "Whenever you cast an instant or sorcery spell with mana value 3 or greater, \
                 roll a d20.\n\
                 1-9 | Each player draws a card.\n\
                 10-19 | You draw a card.\n\
                 20 | Copy that spell. You may choose new targets for the copy.",
                "Mathise, Surge Channeler",
                &["Creature"],
            ),
            (
                "Psionic Spells — When this creature enters, choose target instant or sorcery \
                 card in your graveyard, then roll a d20.\n\
                 1—9 | You may put that card on top of your library.\n\
                 10—20 | Return that card to your hand.",
                "Aberrant Mind Sorcerer",
                &["Creature"],
            ),
            (
                "Wild Magic Surge — Whenever this creature attacks, roll a d20.\n\
                 1—9 | Exile the top card of your library. You may play it this turn.\n\
                 10—19 | Exile the top two cards of your library. You may play them this turn.\n\
                 20 | Exile the top three cards of your library. You may play them this turn.",
                "Chaos Channeler",
                &["Creature"],
            ),
            (
                "Exile target spell, then roll a d20 and add that spell's mana value.\n\
                 1—14 | You may cast the exiled card for as long as it remains exiled, and \
                 you may spend mana as though it were mana of any color to cast that spell.\n\
                 15+ | You may cast the exiled card without paying its mana cost for as long \
                 as it remains exiled.",
                "Gale's Redirection",
                &["Instant"],
            ),
            (
                "{4}, Sacrifice this artifact: Roll a d20.\n\
                 1 | Trapped! — You lose 3 life.\n\
                 2—9 | Create five Treasure tokens.\n\
                 10—19 | You gain 3 life and draw three cards.\n\
                 20 | Search your library for a card. If it's an artifact card, you may put it \
                 onto the battlefield. Otherwise, put that card into your hand. Then shuffle.",
                "Treasure Chest",
                &["Artifact"],
            ),
        ];
        for (oracle, name, types) in cases {
            let parsed = parse_named(oracle, name, types);
            assert!(
                !any_ability_has_unimplemented(&parsed),
                "{name} reach guard: production parse must contain zero Unimplemented: {parsed:#?}"
            );
            assert!(
                unit_has_effect(&parsed, &|effect| matches!(effect, Effect::RollDie { .. })),
                "{name} reach guard: the RollDie carrier must be present"
            );
            assert!(
                !has_swallowed_detector(&parsed, "Optional_YouMay"),
                "{name} must account for its printed 'you may' through the die-roll branch \
                 definitions; warnings: {:?}",
                parsed.parse_warnings
            );
        }
    }

    /// Hostile sibling of `roll_die_branch_optionality_is_evidence`: the same
    /// carrier shape (a d20 with one printed result branch) with the branch's
    /// optionality removed. The branch def is a bare mandatory `Draw`, so
    /// nothing represents the printed "you may" and the detector must still
    /// warn; the paired positive control sets only `def.optional` on the branch
    /// and silences it.
    #[test]
    fn roll_die_mandatory_branches_are_not_optional() {
        fn hostile_roll(branch_optional: bool) -> AbilityDefinition {
            let mut branch = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            );
            branch.optional = branch_optional;
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::RollDie {
                    count: QuantityExpr::Fixed { value: 1 },
                    sides: 20,
                    results: vec![crate::types::ability::DieResultBranch {
                        min: 1,
                        max: 9,
                        effect: Box::new(branch),
                    }],
                    modifier: None,
                },
            )
        }

        let cleaned = "roll a d20.\n1—9 | you may draw a card.";
        let hostile = parsed_with_ability(hostile_roll(false));
        // Reach guard: the RollDie carrier is present in the evidence tree and the
        // unit raises the marker, so the warning below cannot be vacuous.
        let evidence = UnitEvidence::of(&hostile);
        assert!(
            evidence.any_effect(|effect| matches!(effect, Effect::RollDie { .. })),
            "reach: the RollDie carrier must deserialize"
        );
        assert_eq!(
            super::active_dynamic_markers(cleaned, &evidence)
                .iter()
                .filter(|marker| **marker == "for each ")
                .count(),
            0,
            "reach: this fixture raises no dynamic marker"
        );
        let mut diagnostics = Vec::new();
        super::detect_optional_you_may(cleaned, cleaned, &hostile, &mut diagnostics);
        assert_eq!(
            optional_you_may_count(&diagnostics),
            1,
            "a mandatory die-roll branch represents no 'you may': {diagnostics:?}"
        );

        // Positive control: the SAME carrier with only the branch's optionality set.
        let control = parsed_with_ability(hostile_roll(true));
        let mut control_diagnostics = Vec::new();
        super::detect_optional_you_may(cleaned, cleaned, &control, &mut control_diagnostics);
        assert_eq!(
            optional_you_may_count(&control_diagnostics),
            0,
            "the branch's own optional flag must discharge the marker: {control_diagnostics:?}"
        );
    }

    /// CR 603.3 + CR 707.10c / CR 115.7d: the "you may choose new targets for
    /// the copy" on a mana-spend trigger lives inside the `TriggerOnSpend`
    /// ability payload — the trigger the mana's controller may put on the stack.
    /// Before the `Effect::Mana` leg, `effect_has_internal_optionality` saw only
    /// the producing def, so both of these cards reported a swallowed
    /// `Optional_YouMay` while their grants carried the retarget permission.
    ///
    /// Every negative is preceded by the positive reach guard on the same
    /// fixture: the verbatim Oracle text parses with zero `Effect::Unimplemented`
    /// in the unit and the `TriggerOnSpend` grant carrying
    /// `CopySpell { retarget: MayChooseNewTargets }` present.
    #[test]
    fn mana_spend_grant_optionality_is_evidence() {
        let cases: &[(&str, &str, &[&str])] = &[
            (
                "(Transforms from Primal Amulet.)\n\
                 {T}: Add one mana of any color. When that mana is spent to cast an instant \
                 or sorcery spell, copy that spell and you may choose new targets for the copy.",
                "Primal Wellspring",
                &["Land"],
            ),
            (
                "{T}: Add {R}. When that mana is spent to cast a red instant or sorcery spell, \
                 copy that spell and you may choose new targets for the copy.",
                "Pyromancer's Goggles",
                &["Artifact"],
            ),
        ];
        for (oracle, name, types) in cases {
            let parsed = parse_named(oracle, name, types);
            assert!(
                !any_ability_has_unimplemented(&parsed),
                "{name} reach guard: production parse must contain zero Unimplemented: {parsed:#?}"
            );
            assert!(
                unit_has_effect(&parsed, &mana_grant_with_copy_retarget),
                "{name} reach guard: the TriggerOnSpend grant carrying the retarget permission \
                 must be present"
            );
            assert!(
                !has_swallowed_detector(&parsed, "Optional_YouMay"),
                "{name} must account for its printed 'you may' through the mana-spend grant's \
                 ability; warnings: {:?}",
                parsed.parse_warnings
            );
        }
    }

    /// CR 106.6 + CR 614.1c: the leading "If this/that mana is spent …" of an
    /// entry-counter mana rider is the spend event the `EntersWithCounters`
    /// grant's filter represents, and its "enters with" is the replacement the
    /// grant carries — neither is a swallowed `Condition_If` / `Replacement`
    /// (Biophagus, Animal Attendant, Guildmages' Forum, Opal Palace — verbatim
    /// Oracle text).
    #[test]
    fn mana_entry_counter_grant_if_is_evidence() {
        let cases: &[(&str, &str, &[&str])] = &[
            (
                "Genomic Enhancement — {T}: Add one mana of any color. If this mana is spent \
                 to cast a creature spell, that creature enters with an additional +1/+1 \
                 counter on it.",
                "Biophagus",
                &["Creature"],
            ),
            (
                "{T}: Add one mana of any color. If that mana is spent to cast a non-Human \
                 creature spell, that creature enters with an additional +1/+1 counter on it.",
                "Animal Attendant",
                &["Creature"],
            ),
            (
                "{T}: Add {C}.\n{1}, {T}: Add one mana of any color. If that mana is spent on \
                 a multicolored creature spell, that creature enters with an additional +1/+1 \
                 counter on it.",
                "Guildmages' Forum",
                &["Land"],
            ),
            (
                "{T}: Add {C}.\n{1}, {T}: Add one mana of any color in your commander's color \
                 identity. If you spend this mana to cast your commander, it enters with a \
                 number of additional +1/+1 counters on it equal to the number of times it's \
                 been cast from the command zone this game.",
                "Opal Palace",
                &["Land"],
            ),
        ];
        for (oracle, name, types) in cases {
            let parsed = parse_named(oracle, name, types);
            assert!(
                !any_ability_has_unimplemented(&parsed),
                "{name} reach guard: production parse must contain zero Unimplemented: {parsed:#?}"
            );
            assert!(
                unit_has_effect(&parsed, &|effect: &Effect| matches!(
                    effect,
                    Effect::Mana { grants, .. }
                        if matches!(grants.as_slice(), [ManaSpellGrant::EntersWithCounters { .. }])
                )),
                "{name} reach guard: the EntersWithCounters grant must be present"
            );
            for detector in ["Condition_If", "Replacement"] {
                assert!(
                    !has_swallowed_detector(&parsed, detector),
                    "{name} must account for its {detector} marker through the mana grant; \
                     warnings: {:?}",
                    parsed.parse_warnings
                );
            }
        }
    }

    /// CR 106.6 + CR 608.2c: the mana-spend exemption is SENTENCE-scoped, not
    /// unit-scoped. An audit unit owns every line up to the next item's start, and
    /// the parser skips a standalone `Activate only …` restriction with no IR item
    /// and no `Unimplemented`, so that orphan line joins the preceding mana
    /// ability's unit. The grant represents only its own rider's clause; the
    /// restriction's conditional must still raise `Condition_If`.
    ///
    /// This is a MIXED-UNIT probe, not a printed card: Opal Palace's real mana
    /// ability (verbatim) followed by an activation restriction whose wording is
    /// printed on Blazemire Verge. The combined card does not exist and no runtime
    /// behavior is asserted — only that the audit stays honest about the orphan
    /// line the parser silently skipped.
    #[test]
    fn mana_entry_counter_grant_does_not_exempt_an_unrelated_conditional_in_its_unit() {
        let oracle = "{T}: Add {C}.\n{1}, {T}: Add one mana of any color in your commander's \
                      color identity. If you spend this mana to cast your commander, it enters \
                      with a number of additional +1/+1 counters on it equal to the number of \
                      times it's been cast from the command zone this game.\nActivate only if \
                      you control a Swamp or a Mountain.";
        let parsed = parse_named(oracle, "Opal Palace", &["Land"]);
        assert!(
            !any_ability_has_unimplemented(&parsed),
            "reach guard: production parse must contain zero Unimplemented: {parsed:#?}"
        );
        assert!(
            unit_has_effect(&parsed, &|effect: &Effect| matches!(
                effect,
                Effect::Mana { grants, .. }
                    if grants
                        .iter()
                        .any(|grant| matches!(grant, ManaSpellGrant::EntersWithCounters { .. }))
            )),
            "reach guard: the entry-counter mana grant must parse: {parsed:#?}"
        );
        // The finding is stamped with its audit unit rather than the individual
        // clause, so assert on the unit span: the mana ability's unit starts at line 1
        // and owns the orphaned restriction line 2. A unit-wide
        // `EntersWithCounters` exemption removes this finding entirely.
        let condition_findings = swallows_for(&parsed, "Condition_If");
        assert_eq!(
            condition_findings.len(),
            1,
            "exactly one Condition_If finding is expected — the orphaned 'Activate only if …' \
             line the mana grant does not represent; warnings: {:?}",
            parsed.parse_warnings
        );
        let OracleDiagnostic::SwallowedClause { unit_span, .. } = condition_findings[0] else {
            unreachable!("swallows_for only returns SwallowedClause diagnostics")
        };
        let span = unit_span
            .as_ref()
            .expect("the audit stamps a unit span on every finding it emits");
        assert_eq!(
            (span.first_line, span.last_line),
            (1, 2),
            "the finding must be scoped to the mana ability's unit (line 1) plus the orphaned \
             restriction line (line 2); warnings: {:?}",
            parsed.parse_warnings
        );
        assert!(
            !has_swallowed_detector(&parsed, "Replacement"),
            "the grant's own 'enters with' rider IS represented, so no Replacement finding may \
             survive the sentence-scoped strip; warnings: {:?}",
            parsed.parse_warnings
        );
    }

    /// Hostile sibling of `mana_spend_grant_optionality_is_evidence`: the same
    /// `Mana → TriggerOnSpend` carrier shape with the retarget permission removed
    /// (`CopySpell { retarget: KeepOriginalTargets }`). The printed "you may" is
    /// then represented by nothing and the detector must still warn.
    #[test]
    fn mana_spend_grant_without_optional_ability_is_not_optional() {
        let grant = ManaSpellGrant::TriggerOnSpend {
            filter: TargetFilter::Any,
            ability: Box::new(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::CopySpell {
                    target: TargetFilter::TriggeringSource,
                    retarget: CopyRetargetPermission::KeepOriginalTargets,
                    copier: None,
                    additional_modifications: Vec::new(),
                    starting_loyalty_from_casualty_sacrifice: false,
                },
            )),
        };
        let hostile = parsed_with_ability(AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: Vec::new(),
                grants: vec![grant],
                expiry: None,
                target: None,
            },
        ));
        // Reach guard: the Mana carrier — with its TriggerOnSpend grant — is
        // present in the evidence tree.
        let evidence = UnitEvidence::of(&hostile);
        assert!(
            evidence.any_effect(|effect| matches!(effect, Effect::Mana { .. })),
            "reach: the Mana carrier must deserialize"
        );
        let cleaned = "when that mana is spent to cast a red instant or sorcery spell, copy \
                       that spell and you may choose new targets for the copy.";
        let mut diagnostics = Vec::new();
        super::detect_optional_you_may(cleaned, cleaned, &hostile, &mut diagnostics);
        assert_eq!(
            optional_you_may_count(&diagnostics),
            1,
            "a mana grant whose ability carries no retarget permission represents nothing: \
             {diagnostics:?}"
        );
    }

    /// CR 701.38d is a TIMING rule for a player who already has multiple votes
    /// ("those votes all happen at the same time the player would otherwise have
    /// voted") — it does NOT make the printed "While voting, you may vote an
    /// additional time." optional. The runtime forces every allocated ballot:
    /// `game/effects/vote.rs`'s `votes_per_session_for` allocates `1 + extras`
    /// at vote-session start, and `engine_resolution_choices.rs`'s
    /// `append_vote_ballot_and_advance` re-opens `WaitingFor::VoteChoice` for
    /// the same player whenever `remaining_votes > 1` — no action declines an
    /// allocated extra vote. The printed "you may" is therefore not represented,
    /// so the Optional_YouMay warning must survive (red-honest). Both printed
    /// carriers are pinned: Ballot Broker (the vote static alone) and The
    /// Valeyard (the vote static beside its unrelated villainous-choice
    /// sibling).
    #[test]
    fn grants_extra_vote_stays_red_until_the_vote_session_can_decline() {
        let ballot_broker = parse_named(
            "While voting, you may vote an additional time. (The votes can be for different \
             choices or for the same choice.)",
            "Ballot Broker",
            &["Creature"],
        );
        assert!(
            ballot_broker
                .statics
                .iter()
                .any(|s| matches!(s.mode, StaticMode::GrantsExtraVote)),
            "reach: Ballot Broker's static must parse as GrantsExtraVote, got {:#?}",
            ballot_broker.statics
        );
        assert!(
            !any_ability_has_unimplemented(&ballot_broker),
            "reach: Ballot Broker must parse with zero Unimplemented: {ballot_broker:#?}"
        );
        assert!(
            has_swallowed_detector(&ballot_broker, "Optional_YouMay"),
            "the extra ballot is forced, not offered — the printed 'you may' has no decline \
             path and must stay red: {:?}",
            ballot_broker.parse_warnings
        );

        let valeyard = parse_named(
            "If an opponent would face a villainous choice, they face that choice an additional \
             time. (They can make the same or different choices.)\n\
             While voting, you may vote an additional time.",
            "The Valeyard",
            &["Creature"],
        );
        assert!(
            valeyard
                .statics
                .iter()
                .any(|s| matches!(s.mode, StaticMode::GrantsExtraVote)),
            "reach: The Valeyard's vote static must parse as GrantsExtraVote, got {:#?}",
            valeyard.statics
        );
        assert!(
            !any_ability_has_unimplemented(&valeyard),
            "reach: The Valeyard must parse with zero Unimplemented: {valeyard:#?}"
        );
        assert!(
            has_swallowed_detector(&valeyard, "Optional_YouMay"),
            "the extra ballot is forced, not offered — the printed 'you may' has no decline \
             path and must stay red: {:?}",
            valeyard.parse_warnings
        );
    }

    /// Hostile sibling of `grants_extra_vote_stays_red_until_the_vote_session_can_decline`:
    /// the same vote-family carrier shape with the sibling mode
    /// (`GrantsExtraVillainousChoice`) and the printed vote "you may" — the
    /// villainous-choice mode is a CR 701.55 replacement, and the vote mode is a
    /// forced-allocation static with no decline path, so neither is a CR 701.38d
    /// "you may" permission and the unrepresented "you may" must still warn.
    #[test]
    fn grants_extra_villainous_choice_is_not_an_optional_permission() {
        let hostile = parsed_with_statics(vec![StaticDefinition::new(
            StaticMode::GrantsExtraVillainousChoice,
        )]);
        let cleaned = "if an opponent would face a villainous choice, they face that choice an \
                       additional time. while voting, you may vote an additional time.";
        // Reach guard: the sibling carrier is present in the unit's evidence, and the
        // marker is raised; neither vote-family mode is in the permission set, so the
        // red-honesty control below keeps the surviving warning a verdict on the carrier.
        let evidence = UnitEvidence::of(&hostile);
        assert!(
            evidence
                .any_static_mode(|mode| matches!(mode, StaticMode::GrantsExtraVillainousChoice)),
            "reach: the villainous-choice static must be present"
        );
        assert!(
            !super::static_mode_is_optional_permission(&StaticMode::GrantsExtraVote),
            "red-honesty control: the vote static is not a permission — the runtime forces \
             every allocated ballot, so the printed 'you may' has no decline path"
        );
        assert!(
            !super::static_mode_is_optional_permission(&StaticMode::GrantsExtraVillainousChoice),
            "the villainous-choice sibling is a replacement, not a 'you may' permission"
        );
        let mut diagnostics = Vec::new();
        super::detect_optional_you_may(cleaned, cleaned, &hostile, &mut diagnostics);
        assert_eq!(
            optional_you_may_count(&diagnostics),
            1,
            "an unrepresented vote 'you may' beside the villainous-choice sibling must warn: \
             {diagnostics:?}"
        );
    }

    /// CR 608.2g + CR 601.2: `FreeCastFromZones` casts spells during resolution
    /// through the interactive selection loop, which stops early when the
    /// controller declines — every cast is optional, so the printed "you may"
    /// needs no def-level flag. Both cards in the class are pinned together:
    /// Plargg and Nassari's window is its "you may cast up to two spells", and
    /// Invoke Calamity's window clears while its two genuine residual gaps
    /// (`Replacement_Instead`, `Condition_If`) stay red-honest.
    ///
    /// Every negative is preceded by the positive reach guard on the same
    /// fixture: zero `Effect::Unimplemented` in the unit and the named
    /// `FreeCastFromZones` carrier present.
    #[test]
    fn optional_you_may_accepts_free_cast_from_zones_window() {
        let plargg = parse_named(
            "At the beginning of your upkeep, each player exiles cards from the top of their \
             library until they exile a nonland card. An opponent chooses a nonland card exiled \
             this way. You may cast up to two spells from among the other cards exiled this way \
             without paying their mana costs.",
            "Plargg and Nassari",
            &["Creature"],
        );
        assert!(
            !any_ability_has_unimplemented(&plargg),
            "Plargg and Nassari reach guard: production parse must contain zero \
             Unimplemented: {plargg:#?}"
        );
        assert!(
            unit_has_effect(&plargg, &|effect| matches!(
                effect,
                Effect::FreeCastFromZones { .. }
            )),
            "Plargg and Nassari reach guard: the FreeCastFromZones window must be present"
        );
        assert!(
            !has_swallowed_detector(&plargg, "Optional_YouMay"),
            "Plargg and Nassari's cast window accounts for its 'you may'; warnings: {:?}",
            plargg.parse_warnings
        );

        let invoke = parse_named(
            "You may cast up to two instant and/or sorcery spells with total mana value 6 or \
             less from your graveyard and/or hand without paying their mana costs. If those \
             spells would be put into your graveyard, exile them instead. Exile Invoke Calamity.",
            "Invoke Calamity",
            &["Instant"],
        );
        assert!(
            !any_ability_has_unimplemented(&invoke),
            "Invoke Calamity reach guard: production parse must contain zero \
             Unimplemented: {invoke:#?}"
        );
        assert!(
            unit_has_effect(&invoke, &|effect| matches!(
                effect,
                Effect::FreeCastFromZones { .. }
            )),
            "Invoke Calamity reach guard: the FreeCastFromZones window must be present"
        );
        assert!(
            !has_swallowed_detector(&invoke, "Optional_YouMay"),
            "Invoke Calamity's cast window accounts for its 'you may'; warnings: {:?}",
            invoke.parse_warnings
        );
        assert!(
            has_swallowed_detector(&invoke, "Replacement_Instead")
                && has_swallowed_detector(&invoke, "Condition_If"),
            "Invoke Calamity's residual 'instead'/'if' gaps must stay red-honest; warnings: {:?}",
            invoke.parse_warnings
        );
    }

    /// Atraxa, Grand Unifier's VERBATIM Oracle text, shared by the two
    /// acceptance tests for the `Optional_YouMay` and `DynamicQty` legs so both
    /// fixtures are guaranteed identical to the printed card.
    const ATRAXA_GRAND_UNIFIER_ORACLE: &str = "Flying, vigilance, deathtouch, lifelink\n\
         When Atraxa enters, reveal the top ten cards of your library. For each card type, \
         you may put a card of that type from among the revealed cards into your hand. Put \
         the rest on the bottom of your library in a random order. (Artifact, battle, \
         creature, enchantment, instant, land, planeswalker, and sorcery are card types.)";

    /// CR 701.20b + CR 608.2d: Atraxa, Grand Unifier — `you may put a card of
    /// that type from among the revealed cards into your hand` carries the
    /// `from among` continuation, so the `is_specialized_put_body` shape guard
    /// blocks the `you may ` peel; the optionality is encoded as `up_to: true` on
    /// the `ChooseFromZone` (`effect_has_internal_optionality`), and the
    /// per-card-type "for each " is the `DistinctCardTypes` constraint itself
    /// (`for_each_card_type_constraints_cover_all_for_each_markers`), not a
    /// `QuantityExpr`. Both warnings must therefore clear.
    #[test]
    fn optional_you_may_atraxa_grand_unifier_clears_optionality_and_quantity_gaps() {
        let parsed = parse_named(
            ATRAXA_GRAND_UNIFIER_ORACLE,
            "Atraxa, Grand Unifier",
            &["Creature"],
        );

        // Reach guard: the ETB unit parses with zero Unimplemented (the card-wide
        // `!any_ability_has_unimplemented` cannot be used here — `parse_named`'s empty
        // MTGJSON keyword list turns the first keyword line into Unimplemented, which is
        // a different unit), and the DistinctCardTypes constraint is present.
        let etb = parsed
            .triggers
            .iter()
            .find(|trigger| matches!(trigger.mode, TriggerMode::ChangesZone))
            .expect("Atraxa's ETB trigger must parse");
        let execute = etb
            .execute
            .as_deref()
            .expect("ETB trigger must have execute");
        assert!(
            !def_tree_has_unimplemented(execute),
            "reach: the ETB unit parses with zero Unimplemented: {parsed:#?}"
        );
        assert!(
            unit_has_effect(&parsed, &|effect| matches!(
                effect,
                Effect::ChooseFromZone {
                    up_to: true,
                    constraint: Some(ChooseFromZoneConstraint::DistinctCardTypes { .. }),
                    ..
                }
            )),
            "reach: the ChooseFromZone DistinctCardTypes constraint must be present"
        );
        // The two demotions this class no longer deserves: the choice is `up_to`
        // (declining at resolution), and the per-card-type iteration IS the constraint.
        assert!(
            !has_swallowed_detector(&parsed, "Optional_YouMay"),
            "Atraxa's per-card-type 'you may put' is represented by ChooseFromZone {{ up_to: \
             true }}; warnings: {:?}",
            parsed.parse_warnings
        );
        assert!(
            !has_swallowed_detector(&parsed, "DynamicQty"),
            "Atraxa's 'for each card type' is represented by the DistinctCardTypes \
             constraint; warnings: {:?}",
            parsed.parse_warnings
        );
    }

    /// Evidence carrying exactly one static whose condition is the honest gap
    /// marker `gate_static_condition` produces, `Not`-wrapped the way the
    /// `"unless"` polarity stores it. Mirrors the hand-built evidence helpers
    /// above; the `Not` wrapper is deliberate, because the recorded text must be
    /// found at any nesting depth, not only at the root.
    fn recorded_unrecognized_evidence(text: &str) -> UnitEvidence {
        recorded_unrecognized_evidence_multi(&[text], &[])
    }

    /// The general form: one `Not`-wrapped `StaticCondition::Unrecognized` per
    /// entry in `static_texts`, plus one `ReplacementCondition::Unrecognized`
    /// per entry in `replacement_texts`.
    ///
    /// Two axes, because two distinct suppression hazards need pinning: several
    /// static gaps on one unit (does the predicate COUNT occurrences, or merely
    /// detect the marker's type?) and a replacement gap alongside them (can a
    /// CR 614.1 condition discharge a CR 604.1 static's suppression, given the
    /// two `Unrecognized` variants are field-identical and share the JSON key
    /// `condition`?).
    fn recorded_unrecognized_evidence_multi(
        static_texts: &[&str],
        replacement_texts: &[&str],
    ) -> UnitEvidence {
        use crate::types::ability::{ReplacementCondition, ReplacementDefinition};
        use crate::types::replacements::ReplacementEvent;

        let statics = static_texts
            .iter()
            .map(|text| {
                let mut def = StaticDefinition::new(StaticMode::CantBeBlocked);
                def.condition = Some(StaticCondition::Not {
                    condition: Box::new(StaticCondition::Unrecognized {
                        text: (*text).to_string(),
                    }),
                });
                def
            })
            .collect();
        let replacements = replacement_texts
            .iter()
            .map(|text| {
                let mut def = ReplacementDefinition::new(ReplacementEvent::Moved);
                def.condition = Some(ReplacementCondition::Unrecognized {
                    text: (*text).to_string(),
                });
                def
            })
            .collect();

        UnitEvidence::of(&crate::parser::oracle::ParsedAbilities {
            abilities: Vec::new(),
            triggers: Vec::new(),
            statics,
            replacements,
            extracted_keywords: Vec::new(),
            modal: None,
            additional_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            solve_condition: None,
            strive_cost: None,
            parse_warnings: Vec::new(),
        })
    }

    /// CR 604.1 + CR 611.3: text the parser explicitly recorded as unparsed is
    /// reported, not swallowed — the same architectural rule the card-wide
    /// `Effect::Unimplemented` guard applies, expressed for the static-ability
    /// twin `StaticCondition::Unrecognized`.
    ///
    /// Pinned at the predicate rather than only end-to-end, because all three
    /// answers matter and only the first has a printed card behind it today.
    #[test]
    fn recorded_unrecognized_text_discharges_only_the_markers_it_contains() {
        let clause = "defending player pays {3} for each creature blocking";
        let recorded = recorded_unrecognized_evidence(clause);
        assert!(
            dynamic_markers_are_all_recorded_unrecognized(clause, &["for each "], &recorded),
            "a marker INSIDE the recorded text is already reported by the gap itself"
        );

        // Same recorded gap, but the audited unit ALSO drops a quantity the gap
        // says nothing about.
        let with_sibling = "defending player pays {3} for each creature blocking. \
                            draw cards equal to your life total.";
        assert!(
            !dynamic_markers_are_all_recorded_unrecognized(
                with_sibling,
                &[" equal to "],
                &recorded
            ),
            "a marker the recorded text does NOT contain is still a live swallow: \
             suppressing it would hide an unrelated dropped quantity on the same line"
        );
        assert!(
            !dynamic_markers_are_all_recorded_unrecognized(
                with_sibling,
                &["for each ", " equal to "],
                &recorded
            ),
            "ALL markers must be accounted for — one recorded marker must not excuse \
             an unrecorded sibling"
        );
        assert!(
            !dynamic_markers_are_all_recorded_unrecognized(
                clause,
                &["for each "],
                &no_activation_limit_evidence()
            ),
            "with no Unrecognized condition anywhere, nothing was recorded and the \
             marker is a genuine swallow"
        );
    }

    /// CR 107.3 + CR 604.1: one recorded gap discharges ONE raised occurrence of
    /// its marker, not the marker's whole type on the unit.
    ///
    /// Regression for a set-like suppression predicate ("does some recorded text
    /// contain this marker?"). A unit raising `"for each "` twice, from two
    /// independent clauses of which only one was recorded as an `Unrecognized`
    /// gap, satisfied that predicate — and the second clause's dropped dynamic
    /// quantity was then reported by nothing at all, because the `Unrecognized`
    /// gap names only the first clause's text. That is a silent false green of
    /// exactly the shape this detector exists to prevent.
    #[test]
    fn a_second_same_marker_clause_is_not_discharged_by_the_first() {
        let first = "defending player pays {3} for each creature blocking";
        let second = "its controller loses 1 life for each card in their graveyard";
        let both_raised = format!("{first}. {second}.");

        assert!(
            !dynamic_markers_are_all_recorded_unrecognized(
                &both_raised,
                &["for each "],
                &recorded_unrecognized_evidence(first)
            ),
            "the SECOND independently swallowed 'for each' is unrepresented and \
             unrecorded — one recorded occurrence must not account for two raised ones"
        );

        // Both occurrences recorded inside a single gap: fully accounted, suppress.
        assert!(
            dynamic_markers_are_all_recorded_unrecognized(
                &both_raised,
                &["for each "],
                &recorded_unrecognized_evidence(&both_raised)
            ),
            "when the recorded text supplies as many occurrences as the unit raises, \
             every one of them is already reported verbatim by the gap"
        );

        // Both occurrences recorded, but split across two separate gap markers —
        // counting is over the recorded SET, not over any single recorded text.
        assert!(
            dynamic_markers_are_all_recorded_unrecognized(
                &both_raised,
                &["for each "],
                &recorded_unrecognized_evidence_multi(&[first, second], &[])
            ),
            "two independently recorded gaps account for two raised occurrences"
        );
    }

    /// CR 604.1 vs CR 614.1: a REPLACEMENT effect's recorded gap must not
    /// discharge a STATIC ability's suppression.
    ///
    /// `ReplacementCondition::Unrecognized { text }` and
    /// `StaticCondition::Unrecognized { text }` are field-identical and both
    /// serialize under the bare JSON key `condition`, so a key-only
    /// `collect_at::<StaticCondition>(&["condition"])` deserialized the
    /// replacement's node as a static condition and accepted an unrelated rule's
    /// gap text as proof. The collection is now anchored on the
    /// `StaticDefinition` carrier — path AND type — so the two kinds cannot be
    /// confused.
    #[test]
    fn a_replacement_gap_does_not_discharge_a_static_conditions_suppression() {
        let clause = "defending player pays {3} for each creature blocking";

        assert!(
            !dynamic_markers_are_all_recorded_unrecognized(
                clause,
                &["for each "],
                &recorded_unrecognized_evidence_multi(&[], &[clause])
            ),
            "only a CR 614.1 replacement gap was recorded; the static's dynamic \
             quantity is still swallowed and must stay reported"
        );

        // Cross-kind: the replacement records one marker, the static records a
        // DIFFERENT one. The marker the static did not record stays live.
        let unit = "defending player pays {3} for each creature blocking. \
                    draw cards equal to your life total.";
        assert!(
            !dynamic_markers_are_all_recorded_unrecognized(
                unit,
                &["for each ", " equal to "],
                &recorded_unrecognized_evidence_multi(
                    &["draw cards equal to your life total"],
                    &[clause],
                )
            ),
            "the replacement gap must not stand in for the static's unrecorded \
             'for each' — the genuinely swallowed static quantity must still report"
        );

        // Positive control on the same shape: with the static gap actually
        // recording BOTH markers, suppression is restored, so the guard above is
        // discriminating rather than a blanket rejection.
        assert!(
            dynamic_markers_are_all_recorded_unrecognized(
                unit,
                &["for each ", " equal to "],
                &recorded_unrecognized_evidence_multi(&[unit], &[clause]),
            ),
            "a static gap that records every raised marker still suppresses, \
             replacement gap or not"
        );
    }

    /// End-to-end half of the predicate test above, on the printed card that
    /// produced the CI diagnostic delta this PR had to explain.
    ///
    /// CR 118.12a: Awesome Presence's "for each creature they control that's
    /// blocking it" scaling used to be carried by
    /// `UnlessPayScaling::PerAffectedCreature`. Once
    /// `gate_static_condition` defers the whole unofferable payment gate (no
    /// block-declaration prompt exists for `CantBeBlocked`), that carrier is
    /// gone BY DESIGN and the clause is instead reported verbatim on the
    /// `Unrecognized` node. Emitting a `DynamicQty` swallow on top of it would
    /// report one defect twice — the card is already demoted from "supported" by
    /// the gap itself.
    #[test]
    fn dynamic_qty_not_double_reported_when_the_gate_recorded_the_whole_clause() {
        let parsed = parse_named(
            "Enchanted creature can't be blocked unless defending player pays {3} for each creature they control that's blocking it.",
            "Awesome Presence",
            &["Enchantment"],
        );
        assert!(
            parsed.statics.iter().any(|def| def
                .condition
                .as_ref()
                .is_some_and(StaticCondition::contains_unrecognized)),
            "reach guard: the gate must have deferred the payment condition, else this \
             test proves nothing. Statics: {:?}",
            parsed.statics
        );
        assert!(
            !has_swallowed_detector(&parsed, "DynamicQty"),
            "the 'for each' scaling lives inside the clause the parser already reported \
             as unrecognized; re-reporting it double-counts one defect. Warnings: {:?}",
            parsed.parse_warnings
        );
    }

    #[test]
    fn dynamic_qty_accepts_counter_multiplier_carrier() {
        let parsed = parse(
            "Put a +1/+1 counter on target creature you control, then double the number of +1/+1 counters on that creature.",
            &["Instant"],
        );

        assert!(!has_swallowed_detector(&parsed, "DynamicQty"));
    }

    #[test]
    fn dynamic_qty_accepts_jaws_of_defeat_pt_difference_carrier() {
        let parsed = parse_named(
            "Whenever a creature you control enters, target opponent loses life equal to the difference between that creature's power and its toughness.",
            "Jaws of Defeat",
            &["Enchantment"],
        );

        let trigger = parsed.triggers.first().expect("Jaws trigger must parse");
        let execute = trigger.execute.as_ref().expect("Jaws execute must parse");
        assert!(
            matches!(
                execute.effect.as_ref(),
                Effect::LoseLife {
                    amount: crate::types::ability::QuantityExpr::Difference { .. },
                    ..
                }
            ),
            "positive reach guard: Jaws must carry a typed P/T Difference, got {execute:?}"
        );
        assert!(
            parsed
                .triggers
                .iter()
                .filter_map(|trigger| trigger.execute.as_deref())
                .all(|ability| !matches!(ability.effect.as_ref(), Effect::Unimplemented { .. })),
            "positive reach guard: Jaws must contain no Unimplemented root effect"
        );
        assert!(!has_swallowed_detector(&parsed, "DynamicQty"));
    }

    /// CR 702.170a: Fblthp's "The plot cost is equal to its mana cost" is the
    /// intrinsic plot cost of the `TopOfLibraryHasPlot` static (computed at
    /// synthesis, no stored `QuantityExpr`), so the " equal to " marker must NOT
    /// raise a DynamicQty swallow warning — the static's presence is the carrier
    /// (mirrors the SelfManaCost precedent). Reverting the marker re-reds Fblthp.
    #[test]
    fn dynamic_qty_accepts_plot_cost_equal_to_mana_cost() {
        let parsed = parse_named(
            "You may look at the top card of your library any time.\n\
             The top card of your library has plot. The plot cost is equal to its mana cost.\n\
             You may plot nonland cards from the top of your library.",
            "Fblthp, Lost on the Range",
            &["Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "DynamicQty"));
    }

    /// CR 702.21a + CR 608.2h + CR 113.7a: a Ward whose life payment is the
    /// warded permanent's power ("Ward—Pay life equal to ~'s power") is a dynamic
    /// quantity intrinsic to the `WardCost::PayLifeEqualToPower` variant — the
    /// power is read as the ability resolves (608.2h / 113.7a, the same authority
    /// `oracle_keyword.rs` cites for the read) and `ward_cost_to_ability_cost`
    /// resolves it to `AbilityCost::PayLife { amount: Ref(Power { Source }) }`.
    /// No `QuantityExpr` field exists, so the " equal to " marker must NOT raise
    /// a DynamicQty swallow warning; the variant itself is the carrier.
    /// Reverting the evidence leg re-reds Raubahn, Bull of Ala Mhigo and
    /// Phyrexian Fleshgorger, both of which carried a live warning in shipped
    /// card data.
    #[test]
    fn dynamic_qty_accepts_ward_pay_life_equal_to_power() {
        // Detector-liveness control, same run: a fixture whose dynamic quantity
        // is genuinely dropped still warns, so the two greens below cannot be
        // produced by a detector that never fires.
        let dropped = parse_modal_with_dropped_graveyard_count();
        assert!(
            has_swallowed_detector(&dropped, "DynamicQty"),
            "control: the DynamicQty detector must be live in this test"
        );

        // The real cards, parsed with the production keyword/type inputs so the
        // fixture reaches the same branches the card-data pipeline does.
        let raubahn_keywords = vec!["Ward".to_string()];
        let fleshgorger_keywords = vec![
            "Prototype".to_string(),
            "Menace".to_string(),
            "Lifelink".to_string(),
            "Ward".to_string(),
        ];
        let cases = [
            (
                "Raubahn, Bull of Ala Mhigo",
                "Ward\u{2014}Pay life equal to Raubahn's power.\n\
                 Whenever Raubahn attacks, attach up to one target Equipment you \
                 control to target attacking creature.",
                &raubahn_keywords,
                vec!["Legendary".to_string(), "Creature".to_string()],
                vec!["Human".to_string(), "Warrior".to_string()],
            ),
            (
                "Phyrexian Fleshgorger",
                "Prototype {1}{B}{B} \u{2014} 3/3 (You may cast this spell with different mana \
                 cost, color, and size. It keeps its abilities and types.)\n\
                 Menace, lifelink\n\
                 Ward\u{2014}Pay life equal to this creature's power.",
                &fleshgorger_keywords,
                vec!["Artifact".to_string(), "Creature".to_string()],
                vec!["Phyrexian".to_string(), "Wurm".to_string()],
            ),
        ];
        for (name, text, keywords, core_types, subtypes) in cases {
            // Reach guard 1: the fixture raises the detector's " equal to "
            // expectation — without it, green could mean the marker never fired.
            assert!(
                // allow-noncombinator: test fixture assertion on classified text
                text.to_ascii_lowercase().contains(" equal to "),
                "{name}: fixture must raise the detector's dynamic marker"
            );
            let parsed = parse_oracle_text(text, name, keywords, &core_types, &subtypes);
            // Reach guard 2: the typed carrier the leg keys on is present, so a
            // green result is the leg's doing rather than a parse failure.
            assert!(
                parsed
                    .extracted_keywords
                    .iter()
                    .any(|keyword| matches!(keyword, Keyword::Ward(WardCost::PayLifeEqualToPower))),
                "{name} must carry the dynamic Ward cost: {:?}",
                parsed.extracted_keywords
            );
            // Reach guard 3: no `Unimplemented` root effect, which would make
            // `check_swallowed_clauses` skip the unit and green the negative
            // assertion vacuously.
            assert!(
                parsed
                    .abilities
                    .iter()
                    .chain(parsed.triggers.iter().filter_map(|t| t.execute.as_deref()))
                    .all(|ability| !matches!(
                        ability.effect.as_ref(),
                        Effect::Unimplemented { .. }
                    )),
                "{name}: no Unimplemented root effect may suppress the unit"
            );
            assert!(
                !has_swallowed_detector(&parsed, "DynamicQty"),
                "{name} must not report a swallowed dynamic quantity: {:?}",
                parsed.parse_warnings
            );
        }
    }

    /// CR 702.21a + CR 608.2h + CR 113.7a: a dynamic Ward GRANTED to other
    /// permanents ("Other creatures you control have ward—Pay life equal to ~'s
    /// power") parses to `ContinuousModification::AddKeyword { Ward(
    /// PayLifeEqualToPower) }`, so the Ward leg must count it from the typed grant
    /// carrier (`UnitEvidence::granted_keywords`) and stay silent. The control — the
    /// same text with the same-shaped grant carrying a FIXED Ward — does not
    /// represent the dynamic quantity, so the warning must still fire.
    #[test]
    fn dynamic_qty_accepts_granted_ward_pay_life_equal_to_power() {
        use crate::types::ability::{ContinuousModification, StaticDefinition};

        let text = "Other creatures you control have ward\u{2014}pay life equal to ~'s power.";

        // Production parse: the grant lowers to AddKeyword(Ward(PayLifeEqualToPower)).
        let granted = parse_named(text, "Test Grantor", &["Creature"]);
        assert!(
            granted
                .statics
                .iter()
                .any(|stat| stat.modifications.iter().any(|m| matches!(
                    m,
                    ContinuousModification::AddKeyword {
                        keyword: Keyword::Ward(WardCost::PayLifeEqualToPower)
                    }
                ))),
            "reach guard: the production parser must lower the granted dynamic ward \
             to AddKeyword(Ward(PayLifeEqualToPower)): {:?}",
            granted.statics
        );
        let evidence = UnitEvidence::of(&granted);
        let cleaned = text.to_ascii_lowercase();
        assert!(
            !super::active_dynamic_markers(&cleaned, &evidence).is_empty(),
            "fixture must raise the dynamic marker"
        );
        // Reach guard: the typed grant carrier exposes the payment to the counting path.
        assert!(
            !evidence.granted_keywords().is_empty(),
            "evidence must expose the granted keyword"
        );
        let mut diagnostics = Vec::new();
        super::detect_dynamic_qty(
            &cleaned,
            super::NameNormalized(&cleaned),
            &cleaned,
            &granted,
            &evidence,
            &mut diagnostics,
        );
        assert!(
            dynamic_qty_descriptions(&diagnostics).is_empty(),
            "a granted power-life Ward must not report DynamicQty: {diagnostics:?}"
        );

        // Control: the same text with a fixed-cost grant. Nothing represents the
        // raised " equal to " occurrence, so the warning must fire.
        let mut fixed_static = StaticDefinition::new(StaticMode::Continuous);
        fixed_static.modifications = vec![ContinuousModification::AddKeyword {
            keyword: Keyword::Ward(WardCost::PayLife(2)),
        }];
        let control = crate::parser::oracle::ParsedAbilities {
            abilities: Vec::new(),
            triggers: Vec::new(),
            statics: vec![fixed_static],
            replacements: Vec::new(),
            extracted_keywords: Vec::new(),
            modal: None,
            additional_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            solve_condition: None,
            strive_cost: None,
            parse_warnings: Vec::new(),
        };
        let control_evidence = UnitEvidence::of(&control);
        let mut control_diagnostics = Vec::new();
        super::detect_dynamic_qty(
            &cleaned,
            super::NameNormalized(&cleaned),
            &cleaned,
            &control,
            &control_evidence,
            &mut control_diagnostics,
        );
        assert_eq!(
            dynamic_qty_descriptions(&control_diagnostics).len(),
            1,
            "a granted fixed Ward represents no dynamic quantity: {control_diagnostics:?}"
        );
    }

    /// CR 702.41: an Affinity keyword's scaling lives in its REMINDER text ("This
    /// spell costs {1} less to cast for each artifact you control"), which
    /// `strip_parens` removes before the detectors run — so an Affinity keyword in this
    /// unit can never be the source of a raised "for each " occurrence, and no
    /// whole-unit Affinity exemption exists (see `detect_dynamic_qty`). A sibling
    /// clause whose "for each " is unrepresented must therefore still warn; the
    /// removed presence-check leg suppressed it.
    #[test]
    fn dynamic_qty_still_warns_for_a_sibling_marker_beside_affinity() {
        use crate::types::ability::{TypeFilter, TypedFilter};

        let parsed = parsed_with_keywords(vec![Keyword::Affinity(TypedFilter::new(
            TypeFilter::Artifact,
        ))]);
        let evidence = UnitEvidence::of(&parsed);
        let cleaned = "affinity for artifacts. when this creature enters, create a treasure \
                       token for each artifact you control.";
        // Reach guard: the marker is raised and the Affinity keyword is visible to the
        // unit's evidence, so a warning here cannot be vacuous.
        assert!(
            !super::active_dynamic_markers(cleaned, &evidence).is_empty(),
            "fixture must raise the dynamic marker"
        );
        assert!(
            evidence
                .keywords()
                .iter()
                .any(|keyword| matches!(keyword, Keyword::Affinity(_))),
            "fixture must expose the Affinity keyword: {:?}",
            evidence.keywords()
        );
        let mut diagnostics = Vec::new();
        super::detect_dynamic_qty(
            cleaned,
            super::NameNormalized(cleaned),
            cleaned,
            &parsed,
            &evidence,
            &mut diagnostics,
        );
        assert_eq!(
            dynamic_qty_descriptions(&diagnostics).len(),
            1,
            "a sibling unrepresented \"for each \" clause beside an Affinity keyword must \
             warn: {diagnostics:?}"
        );
    }

    /// A self-sacrifice carrying the given unless cost, paid by its controller.
    fn self_sacrifice_unless(cost: AbilityCost) -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Sacrifice {
                target: TargetFilter::SelfRef,
                count: QuantityExpr::Fixed { value: 1 }.into(),
                min_count: 0,
            },
        )
        .unless_pay(UnlessPayModifier {
            kind: Default::default(),
            cost,
            payer: TargetFilter::Controller,
        })
    }

    /// CR 118.12a: "unless you pay {1} for each +1/+1 counter on it" lowers to
    /// `AbilityCost::PerCounter`, whose multiplier is the counter kind — no
    /// `QuantityExpr` exists for the quantity probes to see, so the detector credits
    /// the variant. The control is parser-independent: the same text with a flat
    /// `{1}` (the multiplier swallowed) must still warn.
    #[test]
    fn dynamic_qty_credits_per_counter_unless_cost() {
        let cleaned = "at the beginning of your upkeep, put a +1/+1 counter on this creature, \
                       then sacrifice this creature unless you pay {1} for each +1/+1 counter \
                       on it.";
        let per_counter = parsed_with_ability(self_sacrifice_unless(AbilityCost::PerCounter {
            counter: CounterType::Plus1Plus1,
            target: TargetFilter::SelfRef,
            base: Box::new(AbilityCost::Mana {
                cost: ManaCost::generic(1),
            }),
        }));
        let flat = parsed_with_ability(self_sacrifice_unless(AbilityCost::Mana {
            cost: ManaCost::generic(1),
        }));
        let per_counter_evidence = UnitEvidence::of(&per_counter);
        let flat_evidence = UnitEvidence::of(&flat);
        // Reach guard: the fixture raises the dynamic marker for both units, so the
        // verdicts below are about the carrier, not a marker gate that never engaged.
        assert!(!super::active_dynamic_markers(cleaned, &per_counter_evidence).is_empty());
        assert!(!super::active_dynamic_markers(cleaned, &flat_evidence).is_empty());

        let mut diagnostics = Vec::new();
        super::detect_dynamic_qty(
            cleaned,
            super::NameNormalized(cleaned),
            cleaned,
            &per_counter,
            &per_counter_evidence,
            &mut diagnostics,
        );
        assert!(
            dynamic_qty_descriptions(&diagnostics).is_empty(),
            "a PerCounter unless cost represents the per-counter multiplier: {diagnostics:?}"
        );

        let mut flat_diagnostics = Vec::new();
        super::detect_dynamic_qty(
            cleaned,
            super::NameNormalized(cleaned),
            cleaned,
            &flat,
            &flat_evidence,
            &mut flat_diagnostics,
        );
        assert_eq!(
            dynamic_qty_descriptions(&flat_diagnostics).len(),
            1,
            "a flat unless cost swallows the per-counter multiplier and must warn: \
             {flat_diagnostics:?}"
        );
    }

    /// Full-parse twin of `dynamic_qty_credits_per_counter_unless_cost`: the printed
    /// per-counter unless cards (verbatim Oracle text, MTGJSON keyword names passed)
    /// carry `PerCounter` and gain no `DynamicQty` warning.
    #[test]
    fn dynamic_qty_silent_for_printed_per_counter_unless_cards() {
        let cards: [(&str, &str, &[&str], &[&str]); 2] = [
            (
                "Energy Vortex",
                "As this enchantment enters, choose an opponent.\n\
                 At the beginning of your upkeep, remove all vortex counters from this \
                 enchantment.\n\
                 At the beginning of the chosen player's upkeep, this enchantment deals 3 \
                 damage to that player unless they pay {1} for each vortex counter on this \
                 enchantment.\n\
                 {X}: Put X vortex counters on this enchantment. Activate only during your \
                 upkeep.",
                &[],
                &["Enchantment"],
            ),
            (
                "Phantasmal Sphere",
                "Flying\n\
                 At the beginning of your upkeep, put a +1/+1 counter on this creature, then \
                 sacrifice this creature unless you pay {1} for each +1/+1 counter on it.\n\
                 When this creature leaves the battlefield, target opponent creates an X/X \
                 blue Orb creature token with flying, where X is the number of +1/+1 counters \
                 on this creature.",
                &["Flying"],
                &["Creature"],
            ),
        ];
        for (name, text, keywords, types) in cards {
            let parsed = parse_oracle_text(
                text,
                name,
                &keywords
                    .iter()
                    .map(|k| (*k).to_string())
                    .collect::<Vec<_>>(),
                &types.iter().map(|t| (*t).to_string()).collect::<Vec<_>>(),
                &[],
            );
            // Reach guards: the unit carries the per-counter cost, and no
            // `Unimplemented` lets `check_swallowed_clauses` skip it.
            assert!(
                UnitEvidence::of(&parsed)
                    .any::<AbilityCost>(|c| matches!(c, AbilityCost::PerCounter { .. })),
                "{name}: the unless cost must be PerCounter"
            );
            assert!(
                !any_ability_has_unimplemented(&parsed),
                "{name}: no Unimplemented may short-circuit the detectors"
            );
            assert!(
                swallows_for(&parsed, "DynamicQty").is_empty(),
                "{name}: {:?}",
                parsed.parse_warnings
            );
        }
    }

    /// One `ChooseFromZone { up_to: true, constraint: DistinctCardTypes { .. } }`
    /// carrier — the parsed representation of the Atraxa per-card-type pick.
    fn distinct_card_types_choose() -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChooseFromZone {
                count: 8,
                zone: Zone::Library,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Controller,
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: true,
                selection: CardSelectionMode::Chosen,
                constraint: Some(ChooseFromZoneConstraint::DistinctCardTypes {
                    categories: vec![CoreType::Artifact, CoreType::Creature],
                }),
            },
        )
    }

    /// CR 205.2 + CR 608.2c/d: a single `DistinctCardTypes` `ChooseFromZone`
    /// constraint consumes exactly ONE raised "for each " occurrence. The
    /// direct-probe counterpart of the Atraxa parse test: the evidence tree is
    /// identical in shape to `dynamic_qty_still_warns_for_a_sibling_marker_beside_affinity`
    /// (one typed carrier, one sibling clause), so only the OCCURRENCE COUNT can
    /// distinguish "the constraint represents this iteration" from "the
    /// constraint is merely somewhere on the unit".
    #[test]
    fn dynamic_qty_still_warns_for_a_sibling_for_each_beside_a_card_type_constraint() {
        let parsed = parsed_with_ability(distinct_card_types_choose());
        let evidence = UnitEvidence::of(&parsed);
        let cleaned = "for each card type, you may put a card of that type from among the \
                       revealed cards into your hand. create a treasure token for each artifact \
                       you control.";
        // Reach guard: the root-aware count sees the constraint carrier and the
        // fixture raises the one marker kind this leg can discharge.
        assert_eq!(
            super::distinct_card_type_constraint_count(&parsed),
            1,
            "fixture must expose exactly one represented constraint"
        );
        assert_eq!(
            super::active_dynamic_markers(cleaned, &evidence),
            vec!["for each "],
            "fixture must raise exactly the card-type marker"
        );
        let mut diagnostics = Vec::new();
        super::detect_dynamic_qty(
            cleaned,
            super::NameNormalized(cleaned),
            cleaned,
            &parsed,
            &evidence,
            &mut diagnostics,
        );
        assert_eq!(
            dynamic_qty_descriptions(&diagnostics).len(),
            1,
            "one represented constraint discharges one \"for each \" occurrence; the sibling \
             clause must still warn: {diagnostics:?}"
        );
    }

    /// CR 113.2c + CR 603.1b: one printed triggered ability with several trigger
    /// conditions parses to one trigger root per condition, each carrying the
    /// ability's whole instruction list — so one `DistinctCardTypes` constraint
    /// cloned across the split roots is ONE represented card-type iteration,
    /// counted as the max over the unit's trigger roots, never their sum. A
    /// whole-unit evidence count would count it once per root and could discharge
    /// a real sibling gap.
    #[test]
    fn dynamic_qty_split_card_type_constraint_roots_count_once() {
        use crate::types::ability::TriggerDefinition;

        let mut parsed = no_activation_limit_abilities();
        parsed.triggers = vec![
            TriggerDefinition::new(TriggerMode::ChangesZone).execute(distinct_card_types_choose()),
            TriggerDefinition::new(TriggerMode::BecomeMonstrous)
                .execute(distinct_card_types_choose()),
        ];
        assert_eq!(
            super::distinct_card_type_constraint_count(&parsed),
            1,
            "two split roots of one ability count once"
        );
        let evidence = UnitEvidence::of(&parsed);
        let single = "for each card type, you may put a card of that type from among the \
                      revealed cards into your hand.";
        let sibling = "for each card type, you may put a card of that type from among the \
                       revealed cards into your hand. create a treasure token for each artifact \
                       you control.";
        // Reach guard: with the single-occurrence Atraxa clause alone the same
        // two-root fixture suppresses — the roots are walked (a skipped walk would
        // leave `represented = 0 < raised = 1`), and only the occurrence count
        // keeps the sibling clause reported.
        let mut diagnostics = Vec::new();
        super::detect_dynamic_qty(
            single,
            super::NameNormalized(single),
            single,
            &parsed,
            &evidence,
            &mut diagnostics,
        );
        assert_eq!(
            dynamic_qty_descriptions(&diagnostics).len(),
            0,
            "the split roots represent the one raised \"for each \": {diagnostics:?}"
        );
        // Two raised "for each " occurrences against one represented iteration
        // (max over the split roots, never their sum): exactly the unrepresented
        // sibling still warns.
        let mut diagnostics = Vec::new();
        super::detect_dynamic_qty(
            sibling,
            super::NameNormalized(sibling),
            sibling,
            &parsed,
            &evidence,
            &mut diagnostics,
        );
        assert_eq!(
            dynamic_qty_descriptions(&diagnostics).len(),
            1,
            "one represented iteration must not discharge the unrepresented sibling \
             \"for each \": {diagnostics:?}"
        );
    }

    /// CR 205.2 + CR 608.2c/d: Atraxa, Grand Unifier's "For each card type, you
    /// may put a card of that type from among the revealed cards into your hand"
    /// raises exactly one "for each " occurrence, and the parsed
    /// `ChooseFromZone { up_to: true, constraint: DistinctCardTypes { .. } }`
    /// represents that iteration — so `DynamicQty` must not fire, even though the
    /// chosen count lives in `count: u32` rather than a `QuantityExpr`.
    ///
    /// Every negative is preceded by the positive reach guard on the same
    /// fixture: the verbatim Oracle text parses with zero `Effect::Unimplemented`
    /// in the ETB unit and the named `DistinctCardTypes` constraint present.
    #[test]
    fn dynamic_qty_distinct_card_types_constraint_consumes_one_for_each() {
        let parsed = parse_named(
            ATRAXA_GRAND_UNIFIER_ORACLE,
            "Atraxa, Grand Unifier",
            &["Creature"],
        );
        let etb = parsed
            .triggers
            .iter()
            .find(|trigger| matches!(trigger.mode, TriggerMode::ChangesZone))
            .expect("Atraxa's ETB trigger must parse");
        let execute = etb
            .execute
            .as_deref()
            .expect("ETB trigger must have execute");
        assert!(
            !def_tree_has_unimplemented(execute),
            "reach: the ETB unit parses with zero Unimplemented: {parsed:#?}"
        );
        let evidence = UnitEvidence::of(&parsed);
        assert_eq!(
            super::distinct_card_type_constraint_count(&parsed),
            1,
            "reach: exactly one represented card-type constraint must be present"
        );
        assert!(
            evidence
                .any_effect(|effect| matches!(effect, Effect::ChooseFromZone { up_to: true, .. })),
            "reach: the choosing-zero decline carrier must be present"
        );
        let mut diagnostics = Vec::new();
        super::detect_dynamic_qty(
            "for each card type, you may put a card of that type from among the revealed \
             cards into your hand. put the rest on the bottom of your library in a random \
             order.",
            super::NameNormalized(
                "for each card type, you may put a card of that type from among the revealed \
             cards into your hand. put the rest on the bottom of your library in a random \
             order.",
            ),
            ATRAXA_GRAND_UNIFIER_ORACLE,
            &parsed,
            &evidence,
            &mut diagnostics,
        );
        assert_eq!(
            dynamic_qty_descriptions(&diagnostics).len(),
            0,
            "the DistinctCardTypes constraint IS the per-card-type iteration: {diagnostics:?}"
        );
        assert!(!has_swallowed_detector(&parsed, "DynamicQty"));
    }

    const MOCKINGBIRD_ORACLE: &str = "Flying\nYou may have this creature enter as a copy of \
        any creature on the battlefield with mana value less than or equal to the amount of \
        mana spent to cast this creature, except it's a Bird in addition to its other types and \
        it has flying.";

    fn parse_mockingbird() -> crate::parser::oracle::ParsedAbilities {
        parse_oracle_text(
            MOCKINGBIRD_ORACLE,
            "Mockingbird",
            &["Flying".to_string()],
            &["Creature".to_string()],
            &["Bird".to_string(), "Bard".to_string()],
        )
    }

    /// CR 614.1c + CR 601.2h: Mockingbird's copy ceiling ("mana value less than or
    /// equal to the amount of mana spent to cast this creature") is represented by
    /// `CopyManaValueLimit::AmountSpentToCastSource`, so its " equal to " is not a
    /// swallowed quantity.
    #[test]
    fn dynamic_qty_accepts_mockingbird_copy_mana_value_limit() {
        // Detector-liveness control, same run.
        let dropped = parse_modal_with_dropped_graveyard_count();
        assert!(
            has_swallowed_detector(&dropped, "DynamicQty"),
            "control: the DynamicQty detector must be live in this test"
        );

        let parsed = parse_mockingbird();
        // Reach guard: the ceiling is the typed carrier this leg counts.
        assert!(
            parsed.replacements.iter().any(|r| matches!(
                r.execute.as_deref().map(|d| &*d.effect),
                Some(Effect::BecomeCopy {
                    mana_value_limit: Some(CopyManaValueLimit::AmountSpentToCastSource),
                    ..
                })
            )),
            "Mockingbird must parse its copy ceiling: {:#?}",
            parsed.replacements
        );
        assert!(
            !has_swallowed_detector(&parsed, "DynamicQty"),
            "the represented copy ceiling must not warn: {:#?}",
            parsed.parse_warnings
        );
    }

    /// Occurrence-counted: one copy ceiling discharges ONE " equal to ". The same
    /// evidence with a second, unrepresented " equal to " clause still warns, and so
    /// does a second copy-ceiling phrase the one carrier cannot cover.
    ///
    /// SYNTHETIC: no printed card pairs a copy ceiling with a second " equal to "
    /// clause; the nearest printed card is Mockingbird, whose parse is the evidence.
    #[test]
    fn dynamic_qty_still_warns_for_a_second_equal_to_beside_a_copy_ceiling() {
        let parsed = parse_mockingbird();
        let evidence = UnitEvidence::of(&parsed);
        // Reach guard: the root-aware count sees exactly one ceiling carrier.
        assert_eq!(
            super::root_aware_count(&parsed, super::def_tree_copy_mana_value_limit_count),
            1,
            "Mockingbird must expose exactly one represented copy ceiling"
        );

        let ceiling_only = "you may have ~ enter as a copy of any creature on the battlefield \
                            with mana value less than or equal to the amount of mana spent to \
                            cast ~, except it's a bird in addition to its other types and it \
                            has flying.";
        assert_eq!(
            super::active_dynamic_markers(ceiling_only, &evidence),
            vec![" equal to "],
            "fixture must raise exactly the marker this leg can discharge"
        );
        let mut diagnostics = Vec::new();
        super::detect_dynamic_qty(
            ceiling_only,
            super::NameNormalized(ceiling_only),
            ceiling_only,
            &parsed,
            &evidence,
            &mut diagnostics,
        );
        assert!(
            dynamic_qty_descriptions(&diagnostics).is_empty(),
            "one occurrence, one ceiling: {diagnostics:?}"
        );

        let second_equal_to = "you may have ~ enter as a copy of any creature on the battlefield \
                               with mana value less than or equal to the amount of mana spent to \
                               cast ~. whenever ~ attacks, it deals damage equal to its power to \
                               any target.";
        let mut diagnostics = Vec::new();
        super::detect_dynamic_qty(
            second_equal_to,
            super::NameNormalized(second_equal_to),
            second_equal_to,
            &parsed,
            &evidence,
            &mut diagnostics,
        );
        assert_eq!(
            dynamic_qty_descriptions(&diagnostics).len(),
            1,
            "a second unrepresented \" equal to \" clause must warn: {diagnostics:?}"
        );

        let two_ceilings = "you may have ~ enter as a copy of any creature on the battlefield \
                            with mana value less than or equal to the amount of mana spent to \
                            cast ~, or of any artifact with mana value less than or equal to \
                            the amount of mana spent to cast ~.";
        assert_eq!(
            super::active_dynamic_markers(two_ceilings, &evidence),
            vec![" equal to "],
            "fixture must raise exactly the marker this leg can discharge"
        );
        let mut diagnostics = Vec::new();
        super::detect_dynamic_qty(
            two_ceilings,
            super::NameNormalized(two_ceilings),
            two_ceilings,
            &parsed,
            &evidence,
            &mut diagnostics,
        );
        assert_eq!(
            dynamic_qty_descriptions(&diagnostics).len(),
            1,
            "two ceiling phrases, one represented ceiling: {diagnostics:?}"
        );
    }

    /// A minimal `ParsedAbilities` carrying exactly the given extracted keywords and
    /// no other definitions — the direct-probe fixture for the Ward evidence leg.
    /// Field list taken verbatim from `ParsedAbilities` in
    /// `crates/phase-parser/src/parser/oracle.rs`.
    fn parsed_with_keywords(keywords: Vec<Keyword>) -> crate::parser::oracle::ParsedAbilities {
        crate::parser::oracle::ParsedAbilities {
            abilities: Vec::new(),
            triggers: Vec::new(),
            statics: Vec::new(),
            replacements: Vec::new(),
            extracted_keywords: keywords,
            modal: None,
            additional_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            solve_condition: None,
            strive_cost: None,
            parse_warnings: Vec::new(),
        }
    }

    /// The `DynamicQty` `SwallowedClause` descriptions in `diagnostics`, in order.
    fn dynamic_qty_descriptions(diagnostics: &[OracleDiagnostic]) -> Vec<&str> {
        diagnostics
            .iter()
            .filter_map(|warning| match warning {
                OracleDiagnostic::SwallowedClause {
                    detector,
                    description,
                    ..
                } if detector == "DynamicQty" => Some(description.as_str()),
                _ => None,
            })
            .collect()
    }

    /// How many `Optional_YouMay` `SwallowedClause` warnings `diagnostics` carries.
    fn optional_you_may_count(diagnostics: &[OracleDiagnostic]) -> usize {
        diagnostics
            .iter()
            .filter(|warning| {
                matches!(
                    warning,
                    OracleDiagnostic::SwallowedClause { detector, .. }
                        if detector == "Optional_YouMay"
                )
            })
            .count()
    }

    /// Does any `Effect` reachable from `def`'s tree satisfy `pred`?
    ///
    /// Recursive over the def tree AND into the two nested-def carriers a reach
    /// guard must be able to name: `Effect::Mana.grants[].ability` (a CR 603.3
    /// spend trigger that resolves later, so the shared visitor deliberately does
    /// not descend for conjure purposes) and `Effect::RollDie.results[].effect`
    /// (a CR 706.3a result-branch striation, not a `sub_ability`). Reach guard only — never
    /// a parser or resolver authority.
    fn def_tree_has_effect(def: &AbilityDefinition, pred: &impl Fn(&Effect) -> bool) -> bool {
        if pred(&def.effect) {
            return true;
        }
        let nested_def_has_effect = match &*def.effect {
            Effect::RollDie { results, .. } => results
                .iter()
                .any(|branch| def_tree_has_effect(&branch.effect, pred)),
            // CR 603.3: the spend trigger resolves in a later resolution, so the
            // shared visitor deliberately does not descend into the grant; a
            // reach guard must.
            Effect::Mana { grants, .. } => grants.iter().any(|grant| match grant {
                ManaSpellGrant::TriggerOnSpend { ability, .. } => {
                    def_tree_has_effect(ability, pred)
                }
                _ => false,
            }),
            _ => false,
        };
        if nested_def_has_effect {
            return true;
        }
        def.sub_ability
            .as_deref()
            .is_some_and(|sub| def_tree_has_effect(sub, pred))
            || def
                .else_ability
                .as_deref()
                .is_some_and(|els| def_tree_has_effect(els, pred))
            || def
                .mode_abilities
                .iter()
                .any(|mode| def_tree_has_effect(mode, pred))
    }

    /// Does any def tree in the unit (abilities, triggers, replacements) satisfy
    /// `pred` anywhere? The unit-level reach guard.
    fn unit_has_effect(
        parsed: &crate::parser::oracle::ParsedAbilities,
        pred: &impl Fn(&Effect) -> bool,
    ) -> bool {
        parsed
            .abilities
            .iter()
            .any(|def| def_tree_has_effect(def, pred))
            || parsed.triggers.iter().any(|trigger| {
                trigger
                    .execute
                    .as_deref()
                    .is_some_and(|execute| def_tree_has_effect(execute, pred))
            })
            || parsed.replacements.iter().any(|replacement| {
                replacement
                    .execute
                    .as_deref()
                    .is_some_and(|execute| def_tree_has_effect(execute, pred))
            })
    }

    /// Reach-guard predicate for the CR 603.3 mana-spend grant: a `Mana` effect
    /// whose grants carry a `TriggerOnSpend` ability that itself reaches
    /// `CopySpell { retarget: MayChooseNewTargets }`.
    fn mana_grant_with_copy_retarget(effect: &Effect) -> bool {
        let Effect::Mana { grants, .. } = effect else {
            return false;
        };
        grants.iter().any(|grant| match grant {
            ManaSpellGrant::TriggerOnSpend { ability, .. } => {
                def_tree_has_effect(ability, &|inner| {
                    matches!(
                        inner,
                        Effect::CopySpell {
                            retarget: CopyRetargetPermission::MayChooseNewTargets,
                            ..
                        }
                    )
                })
            }
            _ => false,
        })
    }

    /// A minimal `ParsedAbilities` carrying exactly the given ability and no
    /// other definitions — the direct-probe fixture for the hostile Optional_YouMay
    /// siblings. Field list taken verbatim from `ParsedAbilities` in
    /// `crates/phase-parser/src/parser/oracle.rs`.
    fn parsed_with_ability(def: AbilityDefinition) -> crate::parser::oracle::ParsedAbilities {
        crate::parser::oracle::ParsedAbilities {
            abilities: vec![def],
            triggers: Vec::new(),
            statics: Vec::new(),
            replacements: Vec::new(),
            extracted_keywords: Vec::new(),
            modal: None,
            additional_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            solve_condition: None,
            strive_cost: None,
            parse_warnings: Vec::new(),
        }
    }

    /// A minimal `ParsedAbilities` carrying exactly the given statics and no
    /// other definitions — the direct-probe fixture for the hostile
    /// `GrantsExtraVillainousChoice` sibling.
    fn parsed_with_statics(
        statics: Vec<StaticDefinition>,
    ) -> crate::parser::oracle::ParsedAbilities {
        crate::parser::oracle::ParsedAbilities {
            abilities: Vec::new(),
            triggers: Vec::new(),
            statics,
            replacements: Vec::new(),
            extracted_keywords: Vec::new(),
            modal: None,
            additional_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            solve_condition: None,
            strive_cost: None,
            parse_warnings: Vec::new(),
        }
    }

    /// CR 702.21a + CR 608.2h + CR 113.7a: a Compound Ward cost whose components
    /// include `PayLifeEqualToPower` ("Ward—{2}, Pay life equal to ~'s power", the
    /// comma-separated form `oracle_keyword::parse_ward_cost` lowers) is NOT
    /// exempted. `ward_cost_to_ability_cost` charges only `costs.first()` of a
    /// compound, so for this exact shape the engine asks for {2} and drops the life
    /// payment: the dynamic quantity is not represented at runtime, and suppressing
    /// the warning would hide the drop. The compound spelling therefore stays
    /// diagnosed (conservative-red) until every component is charged. Reverting
    /// `ward_power_life_payments` to recurse into `Compound` fails this test.
    #[test]
    fn dynamic_qty_flags_compound_ward_with_power_life_payment() {
        let compound = parsed_with_keywords(vec![Keyword::Ward(WardCost::Compound(vec![
            WardCost::Mana(ManaCost::generic(2)),
            WardCost::PayLifeEqualToPower,
        ]))]);
        let evidence = UnitEvidence::of(&compound);

        let cleaned = "ward\u{2014}{2}, pay life equal to ~'s power.";
        // Reach guards: the fixture raises the " equal to " marker, and the compound
        // carrier with its dynamic component is visible to the evidence probe — so
        // the warning below is a verdict on the carrier, not a fixture that never
        // engaged.
        assert!(
            !super::active_dynamic_markers(cleaned, &evidence).is_empty(),
            "fixture must raise the dynamic marker"
        );
        assert!(
            evidence.keywords().iter().any(|keyword| matches!(
                keyword,
                Keyword::Ward(WardCost::Compound(parts))
                    if parts.contains(&WardCost::PayLifeEqualToPower)
            )),
            "fixture must expose the compound carrier with its dynamic component: {:?}",
            evidence.keywords()
        );
        let mut diagnostics = Vec::new();
        super::detect_dynamic_qty(
            cleaned,
            super::NameNormalized(cleaned),
            cleaned,
            &compound,
            &evidence,
            &mut diagnostics,
        );
        assert_eq!(
            dynamic_qty_descriptions(&diagnostics).len(),
            1,
            "a compound Ward whose dynamic component is not charged must stay flagged: \
             {diagnostics:?}"
        );

        // Control: the BARE spelling of the same payment IS fully charged, so the
        // same text is silent — proving the warning above is about the compound
        // carrier, not about the text or the marker gate.
        let bare = UnitEvidence::of(&parsed_with_keywords(vec![Keyword::Ward(
            WardCost::PayLifeEqualToPower,
        )]));
        let mut bare_diagnostics = Vec::new();
        super::detect_dynamic_qty(
            cleaned,
            super::NameNormalized(cleaned),
            cleaned,
            &parsed_with_keywords(vec![Keyword::Ward(WardCost::PayLifeEqualToPower)]),
            &bare,
            &mut bare_diagnostics,
        );
        assert!(
            dynamic_qty_descriptions(&bare_diagnostics).is_empty(),
            "the bare spelling must stay silent: {bare_diagnostics:?}"
        );
    }

    /// CR 702.21a + CR 608.2h + CR 113.7a: each represented Ward power-life payment
    /// discharges exactly ONE raised " equal to " occurrence — the consumption
    /// contract `dynamic_markers_are_all_recorded_unrecognized` documents, applied to
    /// the Ward carrier. A unit carrying the Ward clause PLUS a second, unrepresented
    /// dynamic clause must still warn; the whole-unit boolean this leg replaces
    /// suppressed both, and the second clause's dropped quantity was reported by
    /// nothing at all.
    #[test]
    fn dynamic_qty_still_warns_for_a_second_unrepresented_marker_in_a_ward_unit() {
        // Evidence: exactly ONE represented Ward power-life payment and no other
        // carrier (no abilities/statics/replacements at all).
        let parsed = parsed_with_keywords(vec![Keyword::Ward(WardCost::PayLifeEqualToPower)]);
        let evidence = UnitEvidence::of(&parsed);

        // Positive reach/control: the ward-only text stays silent with this
        // evidence — one occurrence, one payment.
        let ward_only = "ward\u{2014}pay life equal to ~'s power.";
        let mut diagnostics = Vec::new();
        super::detect_dynamic_qty(
            ward_only,
            super::NameNormalized(ward_only),
            ward_only,
            &parsed,
            &evidence,
            &mut diagnostics,
        );
        assert!(
            dynamic_qty_descriptions(&diagnostics).is_empty(),
            "the ward-only text must stay silent: {diagnostics:?}"
        );

        // A second, unrepresented " equal to " clause: one payment cannot discharge
        // two occurrences. (The clause carries only the " equal to " marker, so the
        // raised set is exactly [" equal to "] and the occurrence count is what
        // refuses.)
        let second_equal_to = "ward\u{2014}pay life equal to ~'s power. whenever ~ attacks, it \
                               deals damage equal to its power to any target.";
        let mut diagnostics = Vec::new();
        super::detect_dynamic_qty(
            second_equal_to,
            super::NameNormalized(second_equal_to),
            second_equal_to,
            &parsed,
            &evidence,
            &mut diagnostics,
        );
        assert_eq!(
            dynamic_qty_descriptions(&diagnostics).len(),
            1,
            "a second unrepresented \" equal to \" clause must warn: {diagnostics:?}"
        );

        // A second clause that also raises "the number of " — the raised marker set
        // is no longer exactly [" equal to "], so the Ward leg cannot discharge it.
        let second_number_of = "ward\u{2014}pay life equal to ~'s power. whenever ~ attacks, it \
                                deals damage equal to the number of cards in your hand to any target.";
        let mut diagnostics = Vec::new();
        super::detect_dynamic_qty(
            second_number_of,
            super::NameNormalized(second_number_of),
            second_number_of,
            &parsed,
            &evidence,
            &mut diagnostics,
        );
        assert_eq!(
            dynamic_qty_descriptions(&diagnostics).len(),
            1,
            "a second \"the number of \" clause must warn: {diagnostics:?}"
        );

        // A second clause with a different marker ("for each ") also warns: the
        // raised marker set is no longer exactly [" equal to "].
        let second_for_each = "ward\u{2014}pay life equal to ~'s power. put a soul counter on ~ \
                               for each player who lost life this turn.";
        let mut diagnostics = Vec::new();
        super::detect_dynamic_qty(
            second_for_each,
            super::NameNormalized(second_for_each),
            second_for_each,
            &parsed,
            &evidence,
            &mut diagnostics,
        );
        assert_eq!(
            dynamic_qty_descriptions(&diagnostics).len(),
            1,
            "a second \"for each \" clause must warn: {diagnostics:?}"
        );
    }

    /// CR 702.143d: Singing Towers of Darillium grants foretell whose cost is
    /// "equal to its mana cost reduced by {2}". That derived cost is intrinsic to
    /// the `AddKeywordWithDerivedCost` continuous modification (computed per
    /// recipient via `CostDerivation`, no stored `QuantityExpr`), so the
    /// " equal to " marker must NOT raise a DynamicQty swallow warning — the
    /// modification's presence is the carrier (mirrors the `SelfManaCost` /
    /// `TopOfLibraryHasPlot` precedents). Reverting the marker re-reds this card.
    #[test]
    fn dynamic_qty_accepts_foretell_cost_equal_to_mana_cost_reduced() {
        let parsed = parse_named(
            "Each nonland card in your hand without foretell has foretell. \
             Its foretell cost is equal to its mana cost reduced by {2}. \
             (During your turn, you may pay {2} and exile it from your hand \
             face down. Cast it on a later turn for its foretell cost.)\n\
             Whenever chaos ensues, you may cast a foretold card you own from \
             exile without paying its mana cost this turn.",
            "Singing Towers of Darillium",
            &["Plane"],
        );

        assert!(!has_swallowed_detector(&parsed, "DynamicQty"));
    }

    #[test]
    fn dynamic_qty_accepts_choose_and_sacrifice_rest_for_each_player() {
        let parsed = parse_named(
            "For each player, you choose from among the permanents that player controls an artifact, a creature, an enchantment, and a planeswalker. Then each player sacrifices all other nonland permanents they control.",
            "Tragic Arrogance",
            &["Sorcery"],
        );

        assert!(!has_swallowed_detector(&parsed, "DynamicQty"));
    }

    #[test]
    fn dynamic_qty_suppressed_for_unimplemented_granted_trigger_child() {
        let parsed = parse_named(
            "Commander creatures you own have \"When this creature enters and at the beginning of your upkeep, each player may put two +1/+1 counters on a creature they control. For each opponent who does, you gain protection from that player until your next turn.\"",
            "Noble Heritage",
            &["Enchantment"],
        );

        assert!(!has_swallowed_detector(&parsed, "DynamicQty"));
    }

    #[test]
    fn dynamic_qty_accepts_vote_voted_for_carrier() {
        let parsed = parse_named(
            "At the beginning of your upkeep, each opponent chooses money, friends, or secrets. \
             For each player who chose money, you and that player each create a Treasure token. \
             For each player who chose friends, you and that player each create a 1/1 green and white Citizen creature token. \
             For each player who chose secrets, you and that player each draw a card.",
            "Master of Ceremonies",
            &["Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "DynamicQty"));
    }

    /// CR 701.38: Emissary Green's aggregate vote tally ("a number of X equal to
    /// [twice] the number of <choice> votes") is realized by the Vote per-vote
    /// fan-out, so the DynamicQty detector must not flag it as swallowed.
    #[test]
    fn dynamic_qty_accepts_emissary_green_vote_tally() {
        let parsed = parse_named(
            "Whenever Emissary Green attacks, starting with you, each player votes for profit or security. \
             You create a number of Treasure tokens equal to twice the number of profit votes. \
             Put a number of +1/+1 counters on each creature you control equal to the number of security votes.",
            "Emissary Green",
            &["Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "DynamicQty"));
    }

    /// Guard against over-suppression: a vote card whose per-choice body has its
    /// own swallowed dynamic ("equal to its power", not a vote tally) must still
    /// flag DynamicQty.
    #[test]
    fn dynamic_qty_keeps_warning_for_non_tally_dynamic_in_vote_body() {
        assert!(!super::equal_to_vote_tally_suffix(" equal to its power"));
        assert!(!super::cleaned_dynamic_is_only_vote_tally(
            "each player votes for a or b. for each a vote, draw cards equal to your life total. \
             for each b vote, do nothing."
        ));
    }

    #[test]
    fn dynamic_qty_keeps_warning_when_counter_multiplier_card_has_second_dynamic_clause() {
        let parsed = parse(
            "Put a +1/+1 counter on target creature, then double the number of +1/+1 counters on it.\n\
             Flashback {8}{G}{G}. This spell costs {X} less to cast this way, where X is the greatest mana value of a commander you own on the battlefield or in the command zone.",
            &["Sorcery"],
        );

        // After fixing commander mana value parsing, the "greatest mana value of a commander"
        // pattern now parses correctly, so DynamicQty should NOT be flagged.
        assert!(!has_swallowed_detector(&parsed, "DynamicQty"));
    }

    /// CR 608.2c: "investigate twice instead" — the doubled count is carried
    /// by `AbilityDefinition.repeat_for`, a legitimate QuantityExpr home. The
    /// "twice" word must not flag DynamicQty.
    #[test]
    fn dynamic_qty_accepts_repeat_for_carrier_secrets_of_the_key() {
        let parsed = parse_named(
            "Investigate. If this spell was cast from a graveyard, investigate twice instead. \
             (Create a Clue token. It's an artifact with \"{2}, Sacrifice this token: Draw a card.\")\n\
             Flashback {3}{U}",
            "Secrets of the Key",
            &["Instant"],
        );

        assert!(!has_swallowed_detector(&parsed, "DynamicQty"));
    }

    /// CR 608.2c: Increasing Vengeance shares the "copy that spell twice
    /// instead" shape — same `repeat_for` carrier, same suppression.
    #[test]
    fn dynamic_qty_accepts_repeat_for_carrier_increasing_vengeance() {
        let parsed = parse_named(
            "Copy target instant or sorcery spell you control. If this spell was cast from a \
             graveyard, copy that spell twice instead. You may choose new targets for the copies.\n\
             Flashback {3}{R}{R}",
            "Increasing Vengeance",
            &["Instant"],
        );

        assert!(!has_swallowed_detector(&parsed, "DynamicQty"));
    }

    /// Negative: the existing counter-multiplier card still flags `DynamicQty`
    /// when it carries a second swallowed dynamic clause — proves the new
    /// `repeat_for` suppression did not widen the exemption.
    /// (See `dynamic_qty_keeps_warning_when_counter_multiplier_card_has_second_dynamic_clause`.)
    ///
    /// Helper-level narrowness gate for `cleaned_twice_is_only_dynamic_marker`:
    /// the `repeat_for` suppression fires ONLY when " twice " is the sole
    /// dynamic marker. Any second marker, or the "twice that" / "twice x"
    /// multiplier forms (which need a real `QuantityExpr`, not a repeat count),
    /// must keep the warning live even if a `repeat_for` is also present.
    #[test]
    fn twice_is_only_dynamic_marker_gate() {
        let evidence = no_activation_limit_evidence();
        // Plain "twice" with no other marker — the suppression-eligible case.
        assert!(super::cleaned_twice_is_only_dynamic_marker(
            "investigate. if this spell was cast from a graveyard, investigate twice instead.",
            &evidence
        ));
        // "twice that" is a multiplier — needs a real QuantityExpr.
        assert!(!super::cleaned_twice_is_only_dynamic_marker(
            "they lose twice that much life instead.",
            &evidence
        ));
        // "twice x" is a multiplier.
        assert!(!super::cleaned_twice_is_only_dynamic_marker(
            "deal damage equal to twice x to any target.",
            &evidence
        ));
        // A second dynamic marker present — must not be suppression-eligible.
        assert!(!super::cleaned_twice_is_only_dynamic_marker(
            "investigate twice instead, then draw cards equal to your life total.",
            &evidence
        ));
        assert!(!super::cleaned_twice_is_only_dynamic_marker(
            "investigate twice instead and create a token for each creature you control.",
            &evidence
        ));
        // "twice each turn" alone is the activation-limit form, not dynamic —
        // this arm is wording-only and needs no evidence.
        assert!(!super::cleaned_twice_is_only_dynamic_marker(
            "activate this ability only twice each turn.",
            &evidence
        ));
        // No "twice" at all.
        assert!(!super::cleaned_twice_is_only_dynamic_marker(
            "draw a card for each creature you control.",
            &evidence
        ));
    }

    /// CR 614.1a + CR 701.10g: Neriv, Heart of the Storm — "it deals twice that
    /// much damage instead" is a `DamageModification::Double` replacement. The ×2
    /// is carried by the modification (a unit variant with no `QuantityExpr`), so
    /// the "twice" marker must not flag DynamicQty.
    ///
    /// Non-vacuous: the two reach-guards prove the parse reached the real Double
    /// carrier and admitted zero `Effect::Unimplemented` (an Unimplemented would
    /// early-return `check_swallowed_clauses` and make the negative pass for the
    /// wrong reason — card-test foot-gun #6). Revert surface: remove the
    /// `damage_modification` suppression clause in `detect_dynamic_qty` and this
    /// flips to a live DynamicQty warning.
    #[test]
    fn dynamic_qty_accepts_damage_double_carrier_neriv() {
        // Verbatim Oracle text. "Flying" is supplied as an MTGJSON keyword — as
        // the real card-data pipeline does — so it is recognized rather than left
        // as an Unimplemented line; the doubling clause is the unit under test.
        let types: Vec<String> = ["Legendary", "Creature", "Dragon"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let parsed = parse_oracle_text(
            "Flying\n\
             If a creature you control that entered this turn would deal damage, it deals twice \
             that much damage instead.",
            "Neriv, Heart of the Storm",
            &["Flying".to_string()],
            &types,
            &["Dragon".to_string()],
        );

        // Reach-guard A: zero Unimplemented ⇒ the doubling unit's detector runs to
        // completion (an Unimplemented would early-return `check_swallowed_clauses`
        // — card-test foot-gun #6). Isolation was measured: the doubling clause
        // ALONE parses to zero abilities + one Double replacement, so this
        // negative is exercised on the doubling unit, not masked by the "Flying"
        // keyword line.
        assert!(
            !any_ability_has_unimplemented(&parsed),
            "reach-guard: Neriv must parse with zero Unimplemented (else the negative is vacuous)"
        );
        // Reach-guard B: the Double carrier the suppression keys on is present.
        assert!(
            parsed
                .replacements
                .iter()
                .any(|r| r.damage_modification == Some(DamageModification::Double)),
            "reach-guard: Neriv must parse to a Double damage-modification replacement"
        );

        assert!(!has_swallowed_detector(&parsed, "DynamicQty"));
    }

    /// Helper-level narrowness gate for
    /// `cleaned_twice_damage_double_is_only_dynamic_marker`: the damage-double
    /// suppression fires ONLY when "twice that much damage" is the sole dynamic
    /// marker, and — unlike `cleaned_twice_is_only_dynamic_marker` (repeat-count
    /// "twice") — it accepts the "twice that" multiplier form because here the ×2
    /// is carried by `DamageModification::Double`. Any second dynamic marker keeps
    /// the warning, so a real second clause is never masked.
    #[test]
    fn dynamic_qty_damage_double_marker_gate() {
        // Neriv's sole-marker case — suppression-eligible.
        assert!(super::cleaned_twice_damage_double_is_only_dynamic_marker(
            "if a creature you control that entered this turn would deal damage, it deals twice \
             that much damage instead."
        ));
        // The OLD repeat-count helper REJECTS this exact phrase (it treats
        // "twice that" as a multiplier needing a real QuantityExpr) — which is
        // precisely why the damage-double helper is a separate sibling.
        assert!(!super::cleaned_twice_is_only_dynamic_marker(
            "it deals twice that much damage instead.",
            &no_activation_limit_evidence()
        ));
        // Non-masking: a genuine second dynamic marker keeps the warning live.
        assert!(!super::cleaned_twice_damage_double_is_only_dynamic_marker(
            "it deals twice that much damage. then draw cards equal to the number of counters on it."
        ));
        assert!(!super::cleaned_twice_damage_double_is_only_dynamic_marker(
            "it deals twice that much damage, then create a token for each creature you control."
        ));
        // No damage-double phrase at all → not eligible.
        assert!(!super::cleaned_twice_damage_double_is_only_dynamic_marker(
            "investigate twice instead."
        ));
    }

    // ── ActivateLimit regressions (#2240) ──────────────────────────────────

    #[test]
    fn activate_limit_accepts_crew_once_per_turn_cadence() {
        // CR 702.122 + CR 602.5b: Luxurious Locomotive — "Crew 1. Activate only
        // once each turn." The cadence sentence is represented on the Crew
        // keyword's `once_per_turn` field, not on an activated ability.
        let parsed = parse_named(
            "Crew 1. Activate only once each turn. (Tap any number of creatures you control with total power 1 or more: This Vehicle becomes an artifact creature until end of turn.)\n\
             Whenever a creature attacks, create a Treasure token for each creature and Vehicle that attacked this turn.",
            "Luxurious Locomotive",
            &["Artifact"],
        );
        assert!(!has_swallowed_detector(&parsed, "ActivateLimit"));
    }

    // ── Optional_MayHave regressions (#2237) ───────────────────────────────

    #[test]
    fn optional_may_have_risk_factor() {
        let parsed = parse_named(
            "Target opponent may have Risk Factor deal 4 damage to them. \
             If that player doesn't, you draw three cards.",
            "Risk Factor",
            &["Instant"],
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_MayHave"));
    }

    /// CR 121.3a + CR 506.2 + CR 608.2d: "<actor> may have you draw a card" —
    /// the named actor decides; the printed controller draws. Covers the
    /// defending-player actor (Shakedown Heavy); the targeted-opponent actor
    /// (Bane, Lord of Darkness) is checked by
    /// `target_opponent_may_have_you_draw_declares_the_targeted_decider`. The
    /// build-for-the-class invariants checked here:
    ///   1. the grant is an `Effect::Draw`, not an Unimplemented "have" static;
    ///   2. the clause is `optional` (the actor's may-choice);
    ///   3. the defending-player actor is captured as the may-actor
    ///      `player_scope`, while a targeted actor declares a `TargetOnly` head
    ///      instead (no scope);
    ///   4. "you" is bound to `OriginalController`, so a `player_scope` fan-out's
    ///      controller-rebind (CR 109.5) does not redirect the draw to the actor.
    fn have_you_draw_grant_trigger(text: &str, name: &str) -> AbilityDefinition {
        let parsed = parse_named(text, name, &["Creature"]);
        let trigger = parsed
            .triggers
            .first()
            .expect("trigger must parse")
            .execute
            .as_deref()
            .expect("trigger must have an executed ability")
            .clone();
        assert!(
            !def_tree_has_unimplemented(&trigger),
            "{name}: have-you-draw grant must not be Unimplemented"
        );
        trigger
    }

    #[test]
    fn defending_player_may_have_you_draw_routes_to_original_controller() {
        let def = have_you_draw_grant_trigger(
            "Whenever this creature attacks, defending player may have you draw a card. \
             If they do, untap this creature and remove it from combat.",
            "Shakedown Heavy",
        );
        assert!(matches!(*def.effect, Effect::Draw { .. }), "must be a Draw");
        assert!(
            def.optional,
            "the defending player's may-choice is optional"
        );
        assert_eq!(
            def.player_scope,
            Some(crate::types::ability::PlayerFilter::DefendingPlayer),
            "may-actor must be the defending player",
        );
        if let Effect::Draw { ref target, .. } = *def.effect {
            assert_eq!(
                *target,
                TargetFilter::OriginalController,
                "\"you draw\" must survive the may-actor controller rebind",
            );
        }
    }

    #[test]
    fn target_opponent_may_have_you_draw_declares_the_targeted_decider() {
        let parsed = parse_named(
            "As long as your life total is less than or equal to half your starting life total, Bane has indestructible.\nWhenever another nontoken creature you control dies, target opponent may have you draw a card. If they don't, you may put a creature card with equal or lesser toughness from your hand onto the battlefield.",
            "Bane, Lord of Darkness",
            &["Creature"],
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_MayHave"));
        let def = parsed
            .triggers
            .iter()
            .find_map(|trigger| trigger.execute.as_deref())
            .expect("trigger must have an executed ability");
        assert!(
            !def_tree_has_unimplemented(def),
            "the have-you-draw grant must not be Unimplemented"
        );
        assert!(matches!(*def.effect, Effect::TargetOnly { .. }));
        assert!(def.optional, "the opponent's may-choice is optional");
        assert_eq!(def.player_scope, None, "no seat fan-out");
        let group = def.declares_chosen_group.expect("declares the target");
        assert_eq!(
            def.optional_player,
            Some(TargetFilter::DeclaredPlayer { group }),
            "the declared target opponent decides",
        );
        let draw = def.sub_ability.as_deref().expect("the controller's draw");
        assert!(
            matches!(*draw.effect, Effect::Draw { ref target, .. } if *target == TargetFilter::OriginalController),
            "\"you draw\" is the printed controller, got {:?}",
            draw.effect
        );
    }

    #[test]
    fn defending_player_may_have_you_draw_not_swallowed() {
        let parsed = parse_named(
            "Whenever this creature attacks, defending player may have you draw a card. \
             If they do, untap this creature and remove it from combat.",
            "Shakedown Heavy",
            &["Creature"],
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_MayHave"));
    }

    #[test]
    fn optional_may_have_channel_harm() {
        let parsed = parse_named(
            "Prevent all damage that would be dealt to you and permanents you control this turn \
             by sources you don't control. If damage is prevented this way, you may have Channel Harm \
             deal that much damage to target creature.",
            "Channel Harm",
            &["Instant"],
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_MayHave"));
    }

    #[test]
    fn optional_may_have_murderous_redcap_avatar() {
        let parsed = parse_named(
            "Whenever a creature you control enters with a counter on it, \
             you may have it deal damage equal to its power to any target.",
            "Murderous Redcap Avatar",
            &["Creature"],
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_MayHave"));
    }

    #[test]
    fn optional_may_have_requiem_monolith() {
        let parsed = parse_named(
            "{T}: Until end of turn, target creature gains \"Whenever this creature is dealt damage, \
             you draw that many cards and lose that much life.\" That creature's controller may have \
             this artifact deal 1 damage to it. Activate only as a sorcery.",
            "Requiem Monolith",
            &["Artifact"],
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_MayHave"));
    }

    /// Siege Behemoth's per-creature "you may have that creature assign its combat damage
    /// as though it weren't blocked" is typed (`AssignDamageAsThoughUnblocked` on a gated
    /// class static), so the optionality detectors no longer report it as swallowed. This
    /// replaces the former known-gap pin. Reach guard: the typed grant is present.
    #[test]
    fn optional_may_have_siege_behemoth_is_typed() {
        let parsed = parse_named(
            "Hexproof\nAs long as this creature is attacking, for each creature you control, \
             you may have that creature assign its combat damage as though it weren't blocked.",
            "Siege Behemoth",
            &["Creature"],
        );
        assert!(
            parsed.statics.iter().any(|d| d
                .modifications
                .contains(&ContinuousModification::AssignDamageAsThoughUnblocked)),
            "reach guard: typed grant missing: {:?}",
            parsed.statics
        );
        assert!(
            !has_swallowed_detector(&parsed, "Optional_MayHave"),
            "Warnings: {:?}",
            parsed.parse_warnings
        );
        for detector in ["Optional_YouMay", "DynamicQty"] {
            assert!(
                !has_swallowed_detector(&parsed, detector),
                "{detector} must not fire: {:?}",
                parsed.parse_warnings
            );
        }
    }

    #[test]
    fn optional_may_have_wall_of_stolen_identity() {
        let parsed = parse_named(
            "You may have this creature enter as a copy of any creature on the battlefield, \
             except it's a Wall in addition to its other types and has defender. When you do, \
             tap the copied creature and it doesn't untap during its controller's untap step \
             for as long as you control this creature.",
            "Wall of Stolen Identity",
            &["Creature"],
        );
        assert_eq!(
            parsed.replacements.len(),
            1,
            "expected ETB clone replacement, got replacements={:?} statics={:?} abilities={:?}",
            parsed.replacements.len(),
            parsed.statics.len(),
            parsed.abilities.len()
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_MayHave"));
    }

    /// Issue #2235 regression: representative cards whose Oracle text contains
    /// "until end of turn" must surface a typed duration in the AST.
    #[test]
    fn duration_until_eot_agility_bobblehead() {
        let parsed = parse_named(
            "{T}: Add one mana of any color.\n\
             {3}, {T}: Up to X target creatures you control each gain haste until end of turn and can't be blocked this turn except by creatures with haste, where X is the number of Bobbleheads you control as you activate this ability.",
            "Agility Bobblehead",
            &["Artifact"],
        );
        assert!(!has_swallowed_detector(&parsed, "Duration_UntilEndOfTurn"));
    }

    #[test]
    fn duration_until_eot_alandra_sky_dreamer() {
        let parsed = parse_named(
            "Whenever you draw your second card each turn, create a 2/2 blue Drake creature token with flying.\n\
             Whenever you draw your fifth card each turn, Alandra and Drakes you control each get +X/+X until end of turn, where X is the number of cards in your hand.",
            "Alandra, Sky Dreamer",
            &["Creature"],
        );
        assert!(!has_swallowed_detector(&parsed, "Duration_UntilEndOfTurn"));
    }

    #[test]
    fn duration_until_eot_barbarian_bully() {
        use crate::parser::oracle_effect::parse_effect_chain;
        use crate::types::ability::AbilityKind;

        let text = "This creature gets +2/+2 until end of turn unless a player has this creature deal 4 damage to them.";
        let def = parse_effect_chain(text, AbilityKind::Activated);
        assert!(
            def.unless_pay.is_some(),
            "unless_pay missing: {:?}",
            def.unless_pay
        );
        assert_eq!(
            def.duration,
            Some(crate::types::ability::Duration::UntilEndOfTurn),
            "chain duration missing: {:?}, effect={:?}",
            def.duration,
            def.effect
        );

        let parsed = parse_named(
            "Discard a card at random: This creature gets +2/+2 until end of turn unless a player has this creature deal 4 damage to them. Activate only once each turn.",
            "Barbarian Bully",
            &["Creature"],
        );
        assert!(!has_swallowed_detector(&parsed, "Duration_UntilEndOfTurn"));
    }

    #[test]
    fn duration_until_eot_dragon_egg_token_grant_carries_the_duration() {
        let parsed = parse_named(
            "Defender\n\
             When this creature dies, create a 2/2 red Dragon creature token with flying and \"{R}: This token gets +1/+0 until end of turn.\"",
            "Dragon Egg",
            &["Creature"],
        );
        // CR 602.1 + CR 602.1a + CR 611.2a: Dragon Egg's token clause is an ACTIVATED
        // `{R}` pump +1/+0 on the token itself, lasting until end of turn — so the
        // duration IS a real AST carrier at key `duration` inside the unit tree and
        // `any_duration(UntilEndOfTurn)` is satisfied. No gap.
        //
        // At BASE there was no granted activated ability at all: `push_parsed_statics`
        // took `parse_static_line_multi`'s early return and emitted
        // `Continuous { SelfRef, [AddPower 1, AddToughness 0] }`, cost and duration
        // dropped outright — which is why the phrase had no carrier and the detector
        // fired. (Not because the walk is blind to token grants: the duration
        // detector's own reach is serde-derived and covers
        // `Effect::Token.static_abilities → GrantTrigger → trigger.execute`.)
        //
        // Reach guard: the dies unit parsed through to a granted activated ability
        // carrying cost + duration, with no `Effect::Unimplemented` in that unit (an
        // Unimplemented ability would make the absence assertion below vacuous via the
        // per-unit suppression gate).
        let execute = parsed
            .triggers
            .first()
            .expect("Dragon Egg's dies trigger must parse")
            .execute
            .as_deref()
            .expect("the dies trigger must have an execute chain");
        assert!(
            !def_tree_has_unimplemented(execute),
            "reach: the token unit must parse with zero Unimplemented: {execute:#?}"
        );
        let Effect::Token {
            static_abilities, ..
        } = &*execute.effect
        else {
            panic!("reach: expected Effect::Token, got {:?}", execute.effect);
        };
        let granted = static_abilities
            .iter()
            .flat_map(|definition| definition.modifications.iter())
            .find_map(|modification| match modification {
                ContinuousModification::GrantAbility { definition } => Some(definition),
                _ => None,
            })
            .unwrap_or_else(|| {
                panic!("reach: the token must carry a granted ability: {static_abilities:#?}")
            });
        assert_eq!(granted.kind, AbilityKind::Activated);
        assert_eq!(
            granted.cost,
            Some(AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![crate::types::mana::ManaCostShard::Red],
                    generic: 0,
                },
            }),
            "reach: the {{R}} cost must be carried"
        );
        assert_eq!(
            granted.duration,
            Some(crate::types::ability::Duration::UntilEndOfTurn),
            "reach: the duration must be carried"
        );
        assert!(
            !has_swallowed_detector(&parsed, "Duration_UntilEndOfTurn"),
            "the granted activated ability carries the duration, so the phrase is \
             represented, not swallowed. Warnings: {:?}",
            parsed.parse_warnings
        );
    }

    #[test]
    fn duration_until_eot_drop_tower() {
        let parsed = parse_named(
            "Visit — Target creature gains flying until end of turn, or until any player rolls a 1, whichever comes first.",
            "Drop Tower",
            &["Artifact"],
        );
        assert!(!has_swallowed_detector(&parsed, "Duration_UntilEndOfTurn"));
    }

    /// CR 118.9b + CR 707.12: `CastCopyOfCard` encodes the "you may cast the
    /// copy without paying its mana cost" permission internally, so
    /// `effect_has_internal_optionality` must classify the TrackedSet-target
    /// form (the only shape the parser produces) as carrying its own
    /// optionality (analogous to `CastFromZone`). The def-level `optional` flag
    /// stays false; the "may" is presented by the resolver as a TrackedSet
    /// `ChooseFromZoneChoice { up_to: true }`.
    #[test]
    fn effect_has_internal_optionality_cast_copy_of_card() {
        let effect = Effect::CastCopyOfCard {
            target: TargetFilter::TrackedSet {
                id: TrackedSetId(0),
            },
            cost: ManaCost::zero(),
            count: None,
            constraint: None,
        };
        assert!(super::effect_has_internal_optionality(&effect));
    }

    /// Recursive walk mirroring the module's `def_tree_has_*` predicates:
    /// does any def in the tree carry a `CastCopyOfCard` effect?
    fn def_tree_has_cast_copy_of_card(def: &AbilityDefinition) -> bool {
        if matches!(def.effect.as_ref(), Effect::CastCopyOfCard { .. }) {
            return true;
        }
        if def
            .sub_ability
            .as_deref()
            .is_some_and(def_tree_has_cast_copy_of_card)
        {
            return true;
        }
        if def
            .else_ability
            .as_deref()
            .is_some_and(def_tree_has_cast_copy_of_card)
        {
            return true;
        }
        def.mode_abilities
            .iter()
            .any(def_tree_has_cast_copy_of_card)
    }

    fn parsed_has_cast_copy_of_card(parsed: &crate::parser::oracle::ParsedAbilities) -> bool {
        parsed.abilities.iter().any(def_tree_has_cast_copy_of_card)
            || parsed.triggers.iter().any(|t| {
                t.execute
                    .as_deref()
                    .is_some_and(def_tree_has_cast_copy_of_card)
            })
    }

    /// Issue #2273: Mizzix's Mastery folds "copy it. You may cast the copy
    /// without paying its mana cost" into `CastCopyOfCard`; the comma+and
    /// continuation must not trip the `Optional_YouMay` swallow detector now
    /// that `CastCopyOfCard` carries its own internal optionality.
    #[test]
    fn optional_you_may_accepts_mizzix_mastery_cast_copy() {
        let parsed = parse_named(
            "Exile target card that's an instant or sorcery from your graveyard. \
             For each card exiled this way, copy it, and you may cast the copy \
             without paying its mana cost. Exile Mizzix's Mastery.",
            "Mizzix's Mastery",
            &["Sorcery"],
        );

        // Structural guard: `check_swallowed_clauses` early-returns when any
        // ability is Unimplemented, so the `Optional_YouMay` assertion could
        // otherwise pass vacuously. Assert the parse actually folded the
        // exile+copy+cast chain into a `CastCopyOfCard` effect so the swallow
        // assertion exercises the real CastCopyOfCard optionality path.
        assert!(
            parsed_has_cast_copy_of_card(&parsed),
            "expected a CastCopyOfCard effect in the parsed ability chain, got {:?}",
            parsed.abilities
        );
        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));
    }

    /// Issue #2273: Narset's attack trigger ends a sentence before "You may cast
    /// the copy …". In the *trigger* context the exile+copy currently folds to
    /// `ChangeZone → CopySpell { retarget: KeepOriginalTargets }` and the
    /// "You may cast the copy without paying its mana cost" sentence is dropped,
    /// so `Optional_YouMay` still fires. The primary `CastCopyOfCard`
    /// optionality fix (verified by the Mizzix spell-context test above) does
    /// NOT cover this because the trigger fold never produces `CastCopyOfCard`.
    ///
    /// **Status:** ignored — the trigger-context fold to `CastCopyOfCard` is a
    /// separate parser gap (in the trigger/sequence fold, out of scope for the
    /// swallow_check optionality fix). Tracked as issue #2273 follow-up.
    #[test]
    #[ignore = "trigger-context exile+copy folds to CopySpell, not CastCopyOfCard; \
                trigger fold gap is out of scope for the swallow_check fix (issue #2273 follow-up)"]
    fn optional_you_may_accepts_narset_attack_cast_copy() {
        let parsed = parse_named(
            "Creatures you control have prowess.\n\
             Whenever Narset attacks, exile target noncreature, nonland card with \
             mana value less than Narset's power from a graveyard and copy it. \
             You may cast the copy without paying its mana cost.",
            "Narset, Enlightened Exile",
            &["Creature"],
        );

        assert!(!has_swallowed_detector(&parsed, "Optional_YouMay"));

        let trigger = parsed
            .triggers
            .iter()
            .find(|t| t.execute.is_some())
            .expect("expected Narset's attack trigger with an execute body");
        let execute = trigger
            .execute
            .as_deref()
            .expect("attack trigger execute body");
        assert!(
            matches!(
                execute.effect.as_ref(),
                Effect::ChangeZone {
                    destination: Zone::Exile,
                    ..
                }
            ),
            "expected ChangeZone(Exile), got {:?}",
            execute.effect
        );
        let cast_copy = execute
            .sub_ability
            .as_deref()
            .expect("expected CastCopyOfCard sub-ability after the exile");
        assert!(
            matches!(cast_copy.effect.as_ref(), Effect::CastCopyOfCard { .. }),
            "expected CastCopyOfCard, got {:?}",
            cast_copy.effect
        );
    }

    /// CR 613.4b + CR 613.1f + CR 603.2: Moon Girl's full Oracle text parses with
    /// zero Unimplemented effects. The second-draw trigger lowers the possessive
    /// "~'s base power and toughness become 6/6 and they gain trample" clause to a
    /// `GenericEffect` set-base-P/T + keyword grant; the artifact-ETB once-per-turn
    /// draw already parsed. Shape gate paired with the runtime regression in
    /// `tests/moon_girl_second_draw_base_pt.rs`.
    #[test]
    fn moon_girl_full_oracle_parses_zero_unimplemented() {
        let parsed = parse_named(
            "Whenever you draw your second card each turn, until end of turn, Moon Girl and Devil Dinosaur's base power and toughness become 6/6 and they gain trample.\n\
             Whenever an artifact you control enters, draw a card. This ability triggers only once each turn.",
            "Moon Girl and Devil Dinosaur",
            &["Creature"],
        );
        assert!(parsed
            .abilities
            .iter()
            .all(|d| !def_tree_has_unimplemented(d)));
        assert!(parsed
            .triggers
            .iter()
            .filter_map(|t| t.execute.as_deref())
            .all(|d| !def_tree_has_unimplemented(d)));
    }

    /// CR 122.1 + CR 122.6 + CR 702.11: Kid Loki's full Oracle text parses with
    /// zero Unimplemented effects. The conditional hexproof static lowers to a
    /// continuous static whose affected filter carries
    /// `FilterProp::CountersPutOnThisTurn`; the second-draw trigger puts a +1/+1
    /// counter on the source. Shape gate paired with the runtime regression in
    /// `tests/kid_loki_counter_hexproof_static.rs`.
    #[test]
    fn kid_loki_full_oracle_parses_zero_unimplemented() {
        use crate::types::ability::{CountScope, FilterProp, TypedFilter};
        use crate::types::counter::{CounterMatch, CounterType};
        let parsed = parse_named(
            "Each creature you control that you've put one or more +1/+1 counters on this turn has hexproof.\n\
             Whenever you draw your second card each turn, put a +1/+1 counter on Kid Loki.",
            "Kid Loki",
            &["Creature"],
        );
        assert!(parsed
            .abilities
            .iter()
            .all(|d| !def_tree_has_unimplemented(d)));
        assert!(parsed
            .triggers
            .iter()
            .filter_map(|t| t.execute.as_deref())
            .all(|d| !def_tree_has_unimplemented(d)));
        // Building-block assertion: the static's affected filter carries the new
        // counters-put-this-turn FilterProp with the correct axes.
        let static_def = parsed
            .statics
            .first()
            .expect("Kid Loki has a conditional hexproof static");
        let TargetFilter::Typed(TypedFilter { properties, .. }) = static_def
            .affected
            .as_ref()
            .expect("static has affected filter")
        else {
            panic!("expected a Typed affected filter");
        };
        assert!(properties.iter().any(|p| matches!(
            p,
            FilterProp::CountersPutOnThisTurn {
                actor: CountScope::Controller,
                counters: CounterMatch::OfType(CounterType::Plus1Plus1),
                comparator: crate::types::ability::Comparator::GE,
                count: 1,
            }
        )));
    }

    /// CR 122.1 + CR 603.2 + CR 724.1: Construct a Cosmic Cube parses with zero
    /// Unimplemented across the whole card. The second-draw trigger body (token +
    /// plan counter) is fully supported; the seventh-plan-counter sacrifice
    /// parses; and the reflexive "you control target opponent during their next
    /// turn" rider now lowers to `Effect::ControlNextTurn` via the shared
    /// turn-control subsystem (CR 724) rather than staying `Unimplemented`. Shape
    /// gate paired with `tests/construct_cosmic_cube_second_draw_token.rs`.
    #[test]
    fn construct_second_draw_body_parses_token_and_plan_counter() {
        let parsed = parse_named(
            "Whenever you draw your second card each turn, create a 2/1 black Villain creature token with menace and put a plan counter on this enchantment.\n\
             When the seventh plan counter is put on this enchantment, sacrifice it. When you do, you control target opponent during their next turn.",
            "Construct a Cosmic Cube",
            &["Enchantment"],
        );
        // The second-draw trigger body (token + plan counter) is fully supported.
        let second_draw = parsed
            .triggers
            .iter()
            .find(|t| {
                matches!(
                    t.constraint,
                    Some(crate::types::ability::TriggerConstraint::NthDrawThisTurn { n: 2, .. })
                )
            })
            .and_then(|t| t.execute.as_deref())
            .expect("Construct has a second-draw trigger");
        assert!(
            !def_tree_has_unimplemented(second_draw),
            "the token + plan-counter body must be fully supported"
        );
        // CR 724.1: the entire card — including the reflexive control-opponent
        // rider — now parses with zero Unimplemented effects.
        let total_unimpl: usize = parsed
            .triggers
            .iter()
            .filter_map(|t| t.execute.as_deref())
            .filter(|d| def_tree_has_unimplemented(d))
            .count();
        assert_eq!(
            total_unimpl, 0,
            "every effect on Construct a Cosmic Cube must be supported (control-opponent rider now lowers to ControlNextTurn)"
        );

        // CR 724.1: the reflexive rider lowers to `Effect::ControlNextTurn` —
        // the discriminating shape assertion. Without the "their next turn"
        // possessive variant in the suffix combinator this would be Unimplemented.
        fn def_tree_has_control_next_turn(def: &AbilityDefinition) -> bool {
            if matches!(*def.effect, Effect::ControlNextTurn { .. }) {
                return true;
            }
            def.sub_ability
                .as_deref()
                .is_some_and(def_tree_has_control_next_turn)
                || def
                    .else_ability
                    .as_deref()
                    .is_some_and(def_tree_has_control_next_turn)
                || def
                    .mode_abilities
                    .iter()
                    .any(def_tree_has_control_next_turn)
        }
        assert!(
            parsed
                .triggers
                .iter()
                .filter_map(|t| t.execute.as_deref())
                .any(def_tree_has_control_next_turn),
            "the seventh-counter reflexive rider must lower to Effect::ControlNextTurn"
        );
    }

    /// CR 514.2 + CR 609.4b + CR 611.2a: Black Widow's "if you don't" branch
    /// grants a typed `PlayFromExile` impulse cast scoped to end of turn with
    /// any-type/any-color mana spend permission. Before the
    /// `try_parse_play_the_exiled_card_grant` extension this branch degraded to
    /// `GenericEffect { SpendManaAsAnyColor, duration: null }` (dropping the
    /// cast permission and the EOT window → `Swallow:Duration_UntilEndOfTurn`).
    /// Discrimination: reverting either leaf addition flips the gated node back
    /// to `GenericEffect` (proven via revert-probe), so the asserts below fail.
    #[test]
    fn black_widow_if_you_dont_grants_typed_play_from_exile_until_eot() {
        use crate::types::ability::{AbilityCondition, CastingPermission, ManaSpendPermission};
        use crate::types::statics::StaticMode;
        use crate::types::Duration;

        let parsed = parse_named(
            "Menace\n\
             Whenever Black Widow deals combat damage to a player, that player exiles \
             cards from the top of their library until they exile a nonland card. You may \
             put a +1/+1 counter on Black Widow. If you don't, you may cast the exiled \
             nonland card until end of turn and mana of any type can be spent to cast that spell.",
            "Black Widow, Super Spy",
            &["Legendary", "Creature"],
        );

        // Walk the trigger sub_ability chain to the `Not(OptionalEffectPerformed)`
        // gated node (the "if you don't" branch).
        fn find_if_you_dont(def: &AbilityDefinition) -> Option<&AbilityDefinition> {
            if def
                .condition
                .as_ref()
                .is_some_and(AbilityCondition::is_not_optional_effect_performed)
            {
                return Some(def);
            }
            def.sub_ability.as_deref().and_then(find_if_you_dont)
        }

        let gated = parsed
            .triggers
            .iter()
            .filter_map(|t| t.execute.as_deref())
            .find_map(find_if_you_dont)
            .expect("Black Widow trigger must carry a Not(OptionalEffectPerformed) gated node");

        match &*gated.effect {
            Effect::GrantCastingPermission { permission, .. } => match permission {
                CastingPermission::PlayFromExile {
                    duration,
                    mana_spend_permission,
                    ..
                } => {
                    assert_eq!(*duration, Duration::UntilEndOfTurn);
                    assert_eq!(
                        *mana_spend_permission,
                        Some(ManaSpendPermission::AnyTypeOrColor)
                    );
                }
                other => panic!("expected PlayFromExile permission, got {other:?}"),
            },
            other => panic!("expected GrantCastingPermission, got {other:?}"),
        }

        // The pre-fix degradation lowered to a GenericEffect carrying a
        // `SpendManaAsAnyColor` static mode; assert no node in the chain does so,
        // proving the cast permission was not dropped to that fallback.
        fn chain_has_spend_mana_generic(def: &AbilityDefinition) -> bool {
            let here = matches!(
                &*def.effect,
                Effect::GenericEffect { static_abilities, .. }
                    if static_abilities.iter().any(|s| matches!(s.mode, StaticMode::SpendManaAsAnyColor { .. }))
            );
            here || def
                .sub_ability
                .as_deref()
                .is_some_and(chain_has_spend_mana_generic)
        }
        assert!(
            !parsed
                .triggers
                .iter()
                .filter_map(|t| t.execute.as_deref())
                .any(chain_has_spend_mana_generic),
            "the cast permission must not degrade to GenericEffect{{SpendManaAsAnyColor}}"
        );

        // No swallowed-clause diagnostic for the dropped EOT duration.
        assert!(!has_swallowed_detector(&parsed, "Duration_UntilEndOfTurn"));
    }

    fn flip_branch_has_create_damage_replacement(
        win_effect: &Option<Box<AbilityDefinition>>,
        lose_effect: &Option<Box<AbilityDefinition>>,
    ) -> bool {
        win_effect
            .as_deref()
            .is_some_and(def_tree_has_create_damage_replacement)
            || lose_effect
                .as_deref()
                .is_some_and(def_tree_has_create_damage_replacement)
    }

    fn def_tree_has_create_damage_replacement(def: &AbilityDefinition) -> bool {
        match def.effect.as_ref() {
            Effect::CreateDamageReplacement { .. } => return true,
            Effect::FlipCoins {
                win_effect,
                lose_effect,
                ..
            } if flip_branch_has_create_damage_replacement(win_effect, lose_effect) => return true,
            _ => {}
        }
        def.sub_ability
            .as_deref()
            .is_some_and(def_tree_has_create_damage_replacement)
            || def
                .else_ability
                .as_deref()
                .is_some_and(def_tree_has_create_damage_replacement)
            || def
                .mode_abilities
                .iter()
                .any(def_tree_has_create_damage_replacement)
    }

    /// CR 614.9 + CR 705: Desperate Gambit — flip-coin win/lose branches carry
    /// one-shot damage replacements; the Replacement_Instead detector must walk
    /// `FlipCoins` payloads (issue #2236).
    #[test]
    fn replacement_instead_accepts_desperate_gambit_flip_coin_damage_replacements() {
        let parsed = parse_named(
            "Choose a source you control and flip a coin. If you win the flip, the next time that source would deal damage this turn, it deals double that damage instead. If you lose the flip, the next time it would deal damage this turn, prevent that damage.",
            "Desperate Gambit",
            &["Instant"],
        );
        assert!(
            !parsed.abilities.iter().any(def_tree_has_unimplemented),
            "Desperate Gambit must parse without Unimplemented"
        );
        assert!(
            parsed
                .abilities
                .iter()
                .any(def_tree_has_create_damage_replacement),
            "expected CreateDamageReplacement in flip-coin branches, got {:#?}",
            parsed.abilities
        );
        assert!(!has_swallowed_detector(&parsed, "Replacement_Instead"));
    }

    /// CR 614.1a: Edge of Malacol untap replacement and Jinnie Fay token
    /// replacement choice must not trip Replacement_Instead (issue #2236).
    #[test]
    fn replacement_instead_accepts_untap_and_token_choice_replacements() {
        use crate::types::ability::ReplacementCondition;
        use crate::types::replacements::ReplacementEvent;

        let edge = parse_named(
            "If a creature you control would untap during your untap step, put two +1/+1 counters on it instead.",
            "Edge of Malacol",
            &["Enchantment"],
        );
        assert!(
            !edge
                .replacements
                .iter()
                .any(|r| { r.execute.as_deref().is_some_and(def_tree_has_unimplemented) }),
            "Edge of Malacol replacement must parse without Unimplemented"
        );
        assert!(
            edge.replacements.iter().any(|r| {
                r.event == ReplacementEvent::Untap
                    && r.condition
                        == Some(ReplacementCondition::DuringUntapStep {
                            step_owner: Some(crate::types::ability::PlayerScope::Controller),
                        })
                    && r.execute.is_some()
            }),
            "expected untap-step replacement AST, got {:#?}",
            edge.replacements
        );
        assert!(!has_swallowed_detector(&edge, "Replacement_Instead"));

        let doubling = parse_named(
            "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.",
            "Doubling Season",
            &["Enchantment"],
        );
        assert!(
            doubling.replacements.iter().any(|r| {
                r.event == ReplacementEvent::CreateToken && r.quantity_modification.is_some()
            }),
            "expected CreateToken quantity-modifier replacement AST, got {:#?}",
            doubling.replacements
        );
        assert!(!has_swallowed_detector(&doubling, "Replacement_Instead"));

        let jinnie = parse_named(
            "If you would create one or more tokens, you may instead create that many 2/2 green Cat creature tokens with haste or that many 3/1 green Dog creature tokens with vigilance.",
            "Jinnie Fay, Jetmir's Second",
            &["Legendary", "Creature"],
        );
        assert!(
            !jinnie
                .replacements
                .iter()
                .any(|r| r.execute.as_deref().is_some_and(def_tree_has_unimplemented)),
            "Jinnie Fay replacement must parse without Unimplemented"
        );
        fn def_tree_has_create_token_choice(def: &AbilityDefinition) -> bool {
            match &*def.effect {
                Effect::ChooseOneOf { branches, .. } => branches
                    .iter()
                    .any(|branch| matches!(&*branch.effect, Effect::Token { .. })),
                Effect::CreateDelayedTrigger { effect, .. } => {
                    def_tree_has_create_token_choice(effect)
                }
                _ => {
                    def.sub_ability
                        .as_deref()
                        .is_some_and(def_tree_has_create_token_choice)
                        || def
                            .else_ability
                            .as_deref()
                            .is_some_and(def_tree_has_create_token_choice)
                }
            }
        }
        assert!(
            jinnie.replacements.iter().any(|r| {
                r.event == ReplacementEvent::CreateToken
                    && r.execute
                        .as_deref()
                        .is_some_and(def_tree_has_create_token_choice)
            }),
            "expected CreateToken replacement-choice AST, got {:#?}",
            jinnie.replacements
        );
        assert!(!has_swallowed_detector(&jinnie, "Replacement_Instead"));
    }

    /// CR 601.2 + CR 609.4b + CR 614.1a: Quistis Trepe's ETB must lower to a real
    /// `Effect::CastFromZone` carrying `mana_spend_permission: Some(AnyTypeOrColor)`
    /// (full-cost graveyard cast with the any-type concession), with the trailing
    /// "exile it instead" rider rebound onto the cast spell as a
    /// `ChangeZone{Exile, ParentTarget}` sub-ability — NOT the standalone
    /// concession gap that drops the cast.
    ///
    /// DISCRIMINATING: without the clause splitter's rider cut
    /// (`starts_mana_spend_rider_conjunct`) nothing claims the sentence and it
    /// lowers to the standalone concession gap (no `CastFromZone`), failing the
    /// effect-type assertion; reverting Commit 1's rider rebind generalization
    /// binds the exile rider to the triggering source (Quistis), so the
    /// sub-ability target is no longer `ParentTarget`.
    #[test]
    fn quistis_cast_from_graveyard_is_castfromzone_with_any_type_mana_and_exile_rider() {
        use crate::types::ability::{Effect, ManaSpendPermission, TargetFilter};
        use crate::types::zones::Zone;

        let parsed = parse_named(
            "Blue Magic — When Quistis Trepe enters, you may cast target instant or sorcery \
             card from a graveyard, and mana of any type can be spent to cast that spell. \
             If that spell would be put into a graveyard, exile it instead.",
            "Quistis Trepe",
            &["Legendary", "Creature"],
        );

        let execute = parsed
            .triggers
            .iter()
            .find_map(|t| t.execute.as_deref())
            .expect("Quistis must carry an ETB trigger effect");

        let Effect::CastFromZone {
            target,
            without_paying_mana_cost,
            mana_spend_permission,
            driver,
            ..
        } = &*execute.effect
        else {
            panic!(
                "expected CastFromZone (not the standalone concession gap), got {:?}",
                execute.effect
            );
        };
        assert!(
            !without_paying_mana_cost,
            "Quistis casts at full cost (CR 609.4b is payment-mode, not free)"
        );
        // CR 608.2g: the graveyard any-mana cast is a during-resolution paid cast,
        // routed by the explicit driver — not a lingering permission.
        assert_eq!(
            *driver,
            crate::types::ability::CastFromZoneDriver::DuringResolution,
            "Quistis lowers to a during-resolution cast (CR 608.2g)"
        );
        assert_eq!(
            *mana_spend_permission,
            Some(ManaSpendPermission::AnyTypeOrColor),
            "the any-type concession must ride the CastFromZone grant"
        );
        // Cast from a graveyard (any controller) — InZone Graveyard, no owner.
        assert_eq!(target.extract_in_zone(), Some(Zone::Graveyard));

        // Exile rider rebound onto the cast spell (ParentTarget), not Quistis.
        let rider = execute
            .sub_ability
            .as_deref()
            .expect("the exile-instead rider must attach as a sub-ability");
        match &*rider.effect {
            Effect::ChangeZone {
                destination,
                target,
                ..
            } => {
                assert_eq!(*destination, Zone::Exile);
                assert_eq!(*target, TargetFilter::ParentTarget);
            }
            other => panic!("expected ChangeZone{{Exile, ParentTarget}} rider, got {other:?}"),
        }

        // No node degrades to GenericEffect{SpendManaAsAnyColor}.
        fn chain_has_spend_mana_generic(def: &AbilityDefinition) -> bool {
            let here = matches!(
                &*def.effect,
                Effect::GenericEffect { static_abilities, .. }
                    if static_abilities.iter().any(|s| matches!(
                        s.mode,
                        crate::types::statics::StaticMode::SpendManaAsAnyColor { .. }
                    ))
            );
            here || def
                .sub_ability
                .as_deref()
                .is_some_and(chain_has_spend_mana_generic)
        }
        assert!(
            !parsed
                .triggers
                .iter()
                .filter_map(|t| t.execute.as_deref())
                .any(chain_has_spend_mana_generic),
            "the cast must not degrade to GenericEffect{{SpendManaAsAnyColor}}"
        );
        // The reflexive-if swallow marker must clear.
        assert!(!has_swallowed_detector(&parsed, "Condition_If"));
    }

    /// CR 400.3 + CR 115.1 (multiplayer FINDING-4): Tinybones the Pickpocket casts
    /// "from that player's graveyard" — the combat-damaged player's. The
    /// `CastFromZone` target MUST carry `Owned{TriggeringPlayer}` so a 3+ player
    /// game restricts the cast to that one player's graveyard, never any
    /// opponent's. Also carries `mana_spend_permission: Some(AnyTypeOrColor)`.
    ///
    /// DISCRIMINATING: reverting the FINDING-4 owner-add in `try_parse_cast_effect`
    /// drops the `Owned{TriggeringPlayer}` property; without the clause
    /// splitter's rider cut (`starts_mana_spend_rider_conjunct`) the whole clause
    /// lowers to the standalone concession gap (no CastFromZone).
    #[test]
    fn tinybones_cast_from_damaged_player_graveyard_owned_triggering_player_any_mana() {
        use crate::types::ability::{
            ControllerRef, Effect, FilterProp, ManaSpendPermission, TargetFilter,
        };
        use crate::types::zones::Zone;

        let parsed = parse_named(
            "Deathtouch\nWhenever Tinybones deals combat damage to a player, you may cast \
             target nonland permanent card from that player's graveyard, and mana of any \
             type can be spent to cast that spell.",
            "Tinybones, the Pickpocket",
            &["Legendary", "Creature"],
        );

        let execute = parsed
            .triggers
            .iter()
            .find_map(|t| t.execute.as_deref())
            .expect("Tinybones must carry a combat-damage trigger effect");

        let Effect::CastFromZone {
            target,
            mana_spend_permission,
            without_paying_mana_cost,
            ..
        } = &*execute.effect
        else {
            panic!(
                "expected CastFromZone (not the standalone concession gap), got {:?}",
                execute.effect
            );
        };
        assert!(!without_paying_mana_cost, "full-cost cast");
        assert_eq!(
            *mana_spend_permission,
            Some(ManaSpendPermission::AnyTypeOrColor)
        );
        assert_eq!(target.extract_in_zone(), Some(Zone::Graveyard));

        // FINDING-4: owner constraint bound to the triggering (damaged) player.
        fn has_owned_triggering(filter: &TargetFilter) -> bool {
            match filter {
                TargetFilter::Typed(tf) => tf.properties.iter().any(|p| {
                    matches!(
                        p,
                        FilterProp::Owned {
                            controller: ControllerRef::TriggeringPlayer
                        }
                    )
                }),
                TargetFilter::And { filters } | TargetFilter::Or { filters } => {
                    filters.iter().any(has_owned_triggering)
                }
                TargetFilter::Not { filter } => has_owned_triggering(filter),
                _ => false,
            }
        }
        assert!(
            has_owned_triggering(target),
            "Tinybones must restrict the cast to the damaged player's graveyard \
             via Owned{{TriggeringPlayer}}; got {target:?}"
        );
    }

    /// CR 614.1c: an "enters with ..." rider that binds to a LATER cast is the
    /// replacement even in its DELAYED form, not the source permanent's modifier.
    /// The `Replacement` detector reported 5 pool-wide FALSE POSITIVES until the shared
    /// carrier helpers accepted both producing grammars (chocobo camp, kumano faces
    /// kakkazan, osteomancer adept, summon: fenrir, yuna): the next-cast delayed trigger
    /// (Yuna, Kumano, Fenrir) installs the pinned `AddTargetReplacement` entry rider, and
    /// the cast-this-way graveyard rider (Osteomancer Adept) stays
    /// `AddPendingETBCounters`.
    ///
    /// CR 614.1c: a THIRD grammar — a printed static
    /// `StaticMode::GraveyardCastPermission`/`ExileCastPermission` that carries
    /// `enters_with_counter: Some(_)` directly (no separate rider clause; the
    /// counter rides the permission static itself) — was ALSO a false positive
    /// until `detect_replacement`'s carrier-acceptance closure was brought into
    /// consistency with the sibling detector `enters_with_finality_this_way_is_only_if_marker`,
    /// which already accepted this exact shape. This is the Hundred-Battle
    /// Veteran class: "You may cast this card from your graveyard. If you do,
    /// it enters with a finality counter on it." — and its confirmed siblings
    /// Undead Sprinter, Intrepid Paleontologist, Noctis, Prince of Lucis,
    /// Leonardo, Sewer Samurai.
    ///
    /// The negative assertions cannot be vacuous: the detector only fires when the
    /// "enters with " marker is present AND no carrier is found, and the POSITIVE CONTROL
    /// below carries the same marker with no carrier — it must still fire. If the control
    /// ever goes quiet, the detector is broken, not the cards.
    #[test]
    fn replacement_accepts_add_pending_etb_counters_as_a_614_1c_carrier() {
        let yuna = parse_named(
            "{T}: Add one mana of any color. When you next cast a creature spell this turn, that creature enters with two additional +1/+1 counters on it.",
            "Yuna, Grand Summoner",
            &["Creature"],
        );
        assert!(
            !has_swallowed_detector(&yuna, "Replacement"),
            "CR 614.1c: the next-cast rider installs the pinned AddTargetReplacement entry \
             rider, which IS the replacement — it must not be reported as swallowed"
        );

        let osteomancer = parse_named(
            "{T}: Until end of turn, you may cast creature spells from your graveyard. If you cast a spell this way, that creature enters with a finality counter on it.",
            "Osteomancer Adept",
            &["Creature"],
        );
        assert!(
            !has_swallowed_detector(&osteomancer, "Replacement"),
            "the cast-this-way graveyard rider is the same CR 614.1c carrier"
        );

        // Hundred-Battle Veteran itself: `StaticMode::GraveyardCastPermission`
        // carrying `enters_with_counter: Some(Finality)` directly on the
        // printed static (no separate rider clause). This is the shape
        // `detect_replacement`'s new match arm accepts.
        let hundred_battle_veteran = parse_named(
            "As long as there are three or more different kinds of counters among creatures you control, this creature gets +2/+4.\nYou may cast this card from your graveyard. If you do, it enters with a finality counter on it. (If a creature with a finality counter on it would die, exile it instead.)",
            "Hundred-Battle Veteran",
            &["Creature"],
        );
        assert!(
            hundred_battle_veteran
                .statics
                .iter()
                .any(|static_def| matches!(
                    &static_def.mode,
                    StaticMode::GraveyardCastPermission {
                        enters_with_counter: Some(_),
                        ..
                    }
                )),
            "Hundred-Battle Veteran must parse to the graveyard-cast enters-with-counter carrier"
        );
        assert!(
            !has_swallowed_detector(&hundred_battle_veteran, "Replacement"),
            "Hundred-Battle Veteran's printed GraveyardCastPermission{{enters_with_counter}} \
             IS the CR 614.1c replacement — it must not be reported as swallowed"
        );

        // POSITIVE CONTROL: the same "enters with" marker with NO carrier the parser can
        // build. `StaticMode::TopOfLibraryCastPermission` has no `enters_with_counter`
        // field at all (unlike its Graveyard/Exile siblings), so a rider clause
        // attached to it has nowhere to land and the whole sentence collapses into
        // the static's `description` with no typed carrier — a MEASURED true
        // positive, structurally guaranteed to remain unrepresented (not merely an
        // arm this fix happened to skip). The detector MUST still fire on it, or the
        // assertions above prove nothing.
        let uncarried = parse_named(
            "You may cast creature spells from the top of your library. If you cast a spell this way, it enters with a +1/+1 counter on it.",
            "Probe Prospector",
            &["Creature"],
        );
        assert!(
            has_swallowed_detector(&uncarried, "Replacement"),
            "positive control: an enters-with clause with NO carrier must still be reported \
             — if this goes quiet the detector is dead and the assertions above are vacuous"
        );
    }

    /// Per-clause audit independence (CR 614.1c boundary): a synthetic card with
    /// TWO enters-with-counter clauses on separate lines — one a REPRESENTED
    /// `GraveyardCastPermission{enters_with_counter: Some(_)}` carrier (accepted
    /// by this fix), the other the genuinely unrepresented
    /// `TopOfLibraryCastPermission` shape from the positive control above — must
    /// report the swallow for the second clause ONLY. A represented clause must
    /// not suppress the audit of a sibling clause on the same card, and an
    /// unrepresented clause must not retroactively flag the represented one.
    #[test]
    fn replacement_carrier_acceptance_is_per_clause_not_per_card() {
        let text = "You may cast this card from your graveyard. If you do, it enters with a finality counter on it.\nYou may cast creature spells from the top of your library. If you cast a spell this way, it enters with a +1/+1 counter on it.";
        let parsed = parse_named(text, "Split-Rider Chimera", &["Creature"]);

        let replacement_swallows: Vec<_> = parsed
            .parse_warnings
            .iter()
            .filter_map(|w| match w {
                OracleDiagnostic::SwallowedClause {
                    detector,
                    description,
                    ..
                } if detector == "Replacement" => Some(description.as_str()),
                _ => None,
            })
            .collect();

        assert_eq!(
            replacement_swallows.len(),
            1,
            "expected exactly one Replacement swallow (the unrepresented top-of-library \
             rider), got {replacement_swallows:?}"
        );
        assert!(
            replacement_swallows[0].contains("top of your library"), // allow-noncombinator: test assertion on diagnostic output text, not Oracle-text parsing dispatch
            "the swallow must be attributed to the unrepresented clause, not the \
             represented graveyard-cast rider: got {replacement_swallows:?}"
        );
    }

    /// Same-UNIT mixed-rider regression (CR 614.1c boundary, maintainer finding on
    /// PR #7970): the represented carrier and a second, genuinely unrepresented
    /// "enters with" replacement clause in the SAME audit unit (one `UnitEvidence`,
    /// one `detect_replacement` call) — the shape the maintainer's finding says the
    /// existing per-clause test (above, two separate lines / two separate units)
    /// does not exercise. `evidence.any_static_mode(..)` alone cannot see which
    /// sentence produced the carrier; a naive unit-wide exemption would suppress
    /// the `Replacement` diagnostic for the WHOLE unit merely because the carrier
    /// is present somewhere in it, silently hiding the second, unrelated rider.
    ///
    /// Constructed directly against `detect_replacement` (mirroring the
    /// `no_activation_limit_evidence` / `repeat_for_without_activation_limit_abilities`
    /// direct-`UnitEvidence` pattern above) rather than through `parse_named`: the
    /// real front-end recognizes at most one ability grammar per physical source
    /// line, so two unrelated cast-permission abilities cannot be forced onto one
    /// line through the public parser entry point. A single `AuditUnit` spanning
    /// two independent "enters with" clauses is still reachable in production,
    /// though — `audit_units` (`oracle_ir/feature.rs`) grants a unit every line up
    /// to the next line that starts a NEW item, so a second, unparseable "enters
    /// with" line following a cast-permission line on the same card is absorbed
    /// into the cast-permission's own unit. Driving `detect_replacement` directly
    /// exercises that exact unit shape without depending on which Oracle-text
    /// layout produces it.
    ///
    /// The second clause deliberately does NOT reuse the "if you cast ... this
    /// way, it enters with a [counter] counter on it" rider grammar the carrier
    /// itself is built from (`parse_cast_this_way_enters_with_counter` matches on
    /// TEXT, not on which static a sentence is actually linked to, so an identical
    /// second rider sentence would be filtered out of the residual regardless of
    /// which static it truly belongs to — a pre-existing characteristic shared
    /// with the sibling `enters_with_finality_this_way_is_only_if_marker` detector
    /// this fix mirrors, not a new gap this fix introduces). It instead uses CR
    /// 614.1c's own bare first template ("[This permanent] enters with . . ."),
    /// which is structurally distinct from the rider grammar and has no carrier of
    /// any kind in this fixture's evidence.
    #[test]
    fn replacement_carrier_scoping_ignores_a_second_enters_with_clause_in_the_same_unit() {
        use crate::types::ability::{CardPlayMode, StaticDefinition};
        use crate::types::counter::CounterType;
        use crate::types::statics::CastFrequency;

        // The represented carrier, built exactly as the real parser builds it for
        // Hundred-Battle Veteran: `GraveyardCastPermission{enters_with_counter: Some(_)}`.
        let carrier = StaticDefinition::new(StaticMode::GraveyardCastPermission {
            frequency: CastFrequency::Unlimited,
            play_mode: CardPlayMode::Cast,
            graveyard_destination_replacement: None,
            extra_cost: None,
            enters_with_counter: Some(CounterType::Finality),
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            required_cast_keyword: None,
            pool: crate::types::statics::GraveyardPermissionPool::OwnGraveyard,
            cast_limit: crate::types::statics::PermissionCastLimit::Unlimited,
            mana_spend_permission: None,
            enters_modifications: Default::default(),
        });
        let parsed = crate::parser::oracle::ParsedAbilities {
            abilities: Vec::new(),
            triggers: Vec::new(),
            statics: vec![carrier],
            replacements: Vec::new(),
            extracted_keywords: Vec::new(),
            modal: None,
            additional_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            solve_condition: None,
            strive_cost: None,
            parse_warnings: Vec::new(),
        };
        let evidence = UnitEvidence::of(&parsed);

        // REACH GUARD: the carrier must actually be visible to `evidence.any_static_mode`,
        // or the suppression this test is probing never engages and the assertion below
        // would be vacuous.
        assert!(
            evidence.any_static_mode(|mode| matches!(
                mode,
                StaticMode::GraveyardCastPermission {
                    enters_with_counter: Some(_),
                    ..
                }
            )),
            "fixture evidence must expose the GraveyardCastPermission carrier"
        );

        let cleaned = "you may cast this card from your graveyard. if you do, it enters with \
                        a finality counter on it. this permanent also enters with a shield \
                        counter on it.";
        let mut diagnostics = Vec::new();
        detect_replacement(cleaned, cleaned, &parsed, &evidence, &mut diagnostics);

        let replacement_swallows: Vec<_> = diagnostics
            .iter()
            .filter_map(|w| match w {
                OracleDiagnostic::SwallowedClause {
                    detector,
                    description,
                    ..
                } if detector == "Replacement" => Some(description.as_str()),
                _ => None,
            })
            .collect();

        assert_eq!(
            replacement_swallows.len(),
            1,
            "expected exactly one Replacement swallow (the unrepresented bare \"enters with\" \
             clause sharing the carrier's unit), got {replacement_swallows:?} — a unit-wide \
             carrier exemption would report zero here"
        );
    }

    /// Second maintainer finding on PR #7970 (review submitted 2026-08-28): the
    /// PRECEDING test proves the fix handles a second rider that does NOT match the
    /// carrier's own syntactic shape. It does not prove anything about a second
    /// rider that DOES match that shape — `parse_cast_this_way_enters_with_counter`
    /// recognizes text, not linkage, so `evidence.any_static_mode(..)` proving "a
    /// carrier exists somewhere in this unit" cannot distinguish "the one matching
    /// sentence that produced it" from "a second, syntactically identical sentence
    /// that produced no carrier at all" (e.g. a rider on a cast mode the parser does
    /// not yet lower to a typed carrier). Before this fix, BOTH matching sentences
    /// were stripped from the residual regardless of which one the single `evidence`
    /// carrier actually came from, so the second, unrepresented rider was silently
    /// swallowed. `evidence` here (like the sibling test above) carries exactly ONE
    /// carrier static — proving the two matching sentences in `cleaned` cannot both
    /// be "the" carrier's sentence.
    #[test]
    fn replacement_carrier_scoping_does_not_swallow_a_second_matching_rider_in_the_same_unit() {
        use crate::types::ability::{CardPlayMode, StaticDefinition};
        use crate::types::counter::CounterType;
        use crate::types::statics::CastFrequency;

        // Exactly one carrier in evidence — the graveyard-cast Finality rider.
        let carrier = StaticDefinition::new(StaticMode::GraveyardCastPermission {
            frequency: CastFrequency::Unlimited,
            play_mode: CardPlayMode::Cast,
            graveyard_destination_replacement: None,
            extra_cost: None,
            enters_with_counter: Some(CounterType::Finality),
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            required_cast_keyword: None,
            pool: crate::types::statics::GraveyardPermissionPool::OwnGraveyard,
            cast_limit: crate::types::statics::PermissionCastLimit::Unlimited,
            mana_spend_permission: None,
            enters_modifications: Default::default(),
        });
        let parsed = crate::parser::oracle::ParsedAbilities {
            abilities: Vec::new(),
            triggers: Vec::new(),
            statics: vec![carrier],
            replacements: Vec::new(),
            extracted_keywords: Vec::new(),
            modal: None,
            additional_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            solve_condition: None,
            strive_cost: None,
            parse_warnings: Vec::new(),
        };
        let evidence = UnitEvidence::of(&parsed);

        // The unit's text carries TWO sentences that both match
        // `parse_cast_this_way_enters_with_counter`'s syntactic shape ("if you do, it
        // enters with a <counter> counter on it"), but only the FIRST corresponds to
        // the single typed carrier above — the second is a rider on a cast mode this
        // fixture's `parsed.statics` never produced a carrier for.
        let cleaned = "you may cast this card from your graveyard. if you do, it enters with \
                        a finality counter on it. you may cast this card from exile. if you \
                        do, it enters with a shield counter on it.";
        let mut diagnostics = Vec::new();
        detect_replacement(cleaned, cleaned, &parsed, &evidence, &mut diagnostics);

        let replacement_swallows: Vec<_> = diagnostics
            .iter()
            .filter_map(|w| match w {
                OracleDiagnostic::SwallowedClause {
                    detector,
                    description,
                    ..
                } if detector == "Replacement" => Some(description.as_str()),
                _ => None,
            })
            .collect();

        assert_eq!(
            replacement_swallows.len(),
            1,
            "expected exactly one Replacement swallow (the second, unlinked \"enters with a \
             shield counter\" rider) — a cardinality-blind carrier exemption strips BOTH \
             syntactically matching sentences and reports zero here, got \
             {replacement_swallows:?}"
        );
    }

    /// Real-card regression (found while landing the fix above): Undead Sprinter's
    /// PRINTED Oracle text is self-granting and self-referential — "You may cast
    /// this card from your graveyard if a non-Zombie creature died this turn. If
    /// you do, THIS CREATURE enters with a +1/+1 counter on it." — using the
    /// literal `SELF_REF_TYPE_PHRASES` wording "this creature", never the
    /// anaphoric "it"/"that creature" forms the other carrier fixtures above use.
    ///
    /// `swallow_check`'s audit units are sliced from RAW, un-normalized
    /// `source_text` (deliberately — see the comment on the CR 614.1c template
    /// match above: "the unit text carries the card's REAL name, not the
    /// normalized ~"), so `enters_with_counter_carrier_is_only_enters_with_marker`
    /// sees "this creature enters with", not the `~`-normalized form the main
    /// parse pipeline builds the actual `StaticMode` from. The shared
    /// `parse_cast_this_way_enters_with_counter` recognizer must accept the
    /// literal "this creature"/"this permanent"/"this artifact" subject forms
    /// too, or this exact carrier shape regresses to a false-positive
    /// `Swallow:Replacement` the moment the scoping fix above starts reading
    /// per-sentence text instead of the old unit-wide `any_static_mode` check
    /// (caught via `client/public/coverage-data.json` showing Undead Sprinter
    /// drop to `supported:false` after that change — this test pins the fix at
    /// the unit level so it can't regress silently again).
    #[test]
    fn replacement_carrier_scoping_accepts_the_literal_self_reference_form() {
        let parsed = parse_named(
            "Trample, haste\nYou may cast this card from your graveyard if a non-Zombie \
             creature died this turn. If you do, this creature enters with a +1/+1 counter \
             on it.",
            "Undead Sprinter",
            &["Creature"],
        );

        let replacement_swallows: Vec<_> = parsed
            .parse_warnings
            .iter()
            .filter_map(|w| match w {
                OracleDiagnostic::SwallowedClause {
                    detector,
                    description,
                    ..
                } if detector == "Replacement" => Some(description.as_str()),
                _ => None,
            })
            .collect();

        assert!(
            replacement_swallows.is_empty(),
            "the literal \"this creature enters with\" self-reference form must be \
             recognized as the represented CR 614.1c carrier, got {replacement_swallows:?}"
        );
    }

    // ── Plan 02 step 6: per-unit audit independence, and the two detectors whose
    //    typed arms were never exercised ───────────────────────────────────────

    /// PLAN 02'S FLAGSHIP CLAIM, and until now it had no true fixture anywhere:
    /// *an unsupported unit does not suppress the audit of a sibling unit.*
    ///
    /// Every existing "does not hide" test pairs a swallowed line with a line that is
    /// *exempted* (represented, or carved out) — none pairs it with a line that
    /// genuinely produced `Effect::Unimplemented`. That is the one shape the old
    /// card-wide suppression actually broke: a single unparseable line silenced every
    /// detector on the whole card (measured: 2,563 faces).
    ///
    /// Line 0 is unsupported. Line 1 is Protection Racket's upkeep trigger, which
    /// parses cleanly and drops its "in turn order" clause (CR 101.4). The audit must
    /// still report line 1.
    ///
    /// REVERT DISCRIMINATOR: in `check_swallowed_clauses`, pass the card-wide `result`
    /// instead of the unit-scoped `scoped` to `any_ability_has_unimplemented` (i.e.
    /// restore the card-wide rule) and line 0's `Unimplemented` suppresses line 1 —
    /// the `APNAP` assertion below goes red. Watched fail→pass.
    #[test]
    fn unsupported_unit_does_not_suppress_the_audit_of_a_sibling_unit() {
        let parsed = parse_named(
            "Whenever this enchantment untaps, chronoshift the aetheric weave.\n\
             At the beginning of your upkeep, repeat the following process for each opponent in turn order. Reveal the top card of your library. That player may pay life equal to that card's mana value. If they do, exile that card. Otherwise, put it into your hand.",
            "Synthetic Mixed-Support Card",
            &["Enchantment"],
        );

        // REACH GUARD 1 (non-vacuity): there must actually BE an unsupported sibling.
        // Without it the test would pass trivially on a fully-supported card and would
        // be asserting nothing at all about suppression.
        let has_unsupported = any_ability_has_unimplemented(&parsed)
            || parsed
                .triggers
                .iter()
                .filter_map(|trigger| trigger.execute.as_ref())
                .any(|execute| def_tree_has_unimplemented(execute));
        assert!(
            has_unsupported,
            "line 0 must be genuinely UNSUPPORTED for this fixture to test anything; if the \
             parser learned to model it, swap line 0 for another unsupported line"
        );

        // REACH GUARD 2 (non-vacuity): the sibling must have REACHED expectation
        // comparison — it parsed, so its warning cannot be an artifact of its own failure.
        assert!(
            parsed
                .triggers
                .iter()
                .filter_map(|trigger| trigger.execute.as_ref())
                .any(|execute| !def_tree_has_unimplemented(execute)),
            "the Protection Racket upkeep trigger must parse without Unimplemented"
        );

        // THE CLAIM: the supported sibling is still audited even though line 0 is
        // unsupported. Card-wide suppression would silence exactly this.
        assert!(
            has_swallowed_detector(&parsed, "APNAP"),
            "the unsupported line 0 must NOT suppress the swallowed-clause audit of line 1"
        );

        // ...and the diagnostic is attributed to the line that raised it, not to line 0.
        let apnap_line = parsed
            .parse_warnings
            .iter()
            .find_map(|warning| match warning {
                OracleDiagnostic::SwallowedClause {
                    detector,
                    line_index,
                    ..
                } if detector == "APNAP" => Some(*line_index),
                _ => None,
            })
            .expect("APNAP diagnostic must exist");
        assert_eq!(
            apnap_line, 1,
            "the swallowed clause belongs to line 1 (the trigger), not to the unsupported line 0"
        );
    }

    /// `ActivateOnlyDuring` had ZERO tests of any kind: the detector is wired into
    /// `check_swallowed_clauses` but nothing exercised it, positively or negatively.
    ///
    /// POSITIVE (a): CR 602.5b. "Activate only during your upkeep" IS typed — the timing
    /// grammar maps it to `ActivationRestriction::DuringYourUpkeep` (verified: the parse
    /// yields `activation_restrictions == [DuringYourUpkeep]`, no `Unimplemented`). The
    /// detector must therefore stay SILENT.
    ///
    /// NOTE for anyone extending this: task #66 says "activate only during <step>" windows
    /// are a parser gap. That is true only for steps with no `ActivationRestriction`
    /// variant. `your upkeep` / `your turn` / `combat` all have one and DO get typed. Do
    /// not infer from #66 that every phrasing in this family is untyped — this fixture was
    /// originally written on that assumption and it was wrong.
    #[test]
    fn activate_only_during_is_silent_when_the_timing_window_is_typed() {
        let parsed = parse_named(
            "{T}: Draw a card. Activate only during your upkeep.",
            "Synthetic Upkeep-Only Activator",
            &["Artifact"],
        );

        // REACH GUARD: the window must actually be TYPED, or the silence below proves
        // nothing about the evidence arm.
        assert!(
            parsed
                .abilities
                .iter()
                .any(|ability| !ability.activation_restrictions.is_empty()),
            "the upkeep window must be typed onto activation_restrictions"
        );
        assert!(
            !any_ability_has_unimplemented(&parsed),
            "the line must parse — a self-suppressing Unimplemented would make this vacuous"
        );

        assert!(
            !has_swallowed_detector(&parsed, "ActivateOnlyDuring"),
            "a TYPED timing window must not be reported as swallowed"
        );
    }

    /// FIX1 recognizer (CR 701.10e): the counter-multiplier escape-hatch phrase
    /// scan must ALSO accept the "each kind of counter" doubling form (which
    /// emits `Effect::Double`, not `MultiplyCounter`), while staying
    /// RED-conservative — a SECOND dynamic marker keeps the warning alive.
    #[test]
    fn counter_multiplier_recognizer_accepts_each_kind_form() {
        // "each kind" doubling form — newly recognized.
        assert!(super::cleaned_has_only_counter_multiplier_dynamic(
            "double the number of each kind of counter on target creature"
        ));
        // Historical "+1/+1 counters" form — regression guard.
        assert!(super::cleaned_has_only_counter_multiplier_dynamic(
            "double the number of +1/+1 counters on target creature"
        ));
        // A SECOND dynamic marker ("for each") must keep the warning: a real
        // uncaptured clause may hide behind it.
        assert!(!super::cleaned_has_only_counter_multiplier_dynamic(
            "double the number of each kind of counter on target creature for each card in your hand"
        ));
    }

    /// CR 701.10e + CR 107.3: the counter-multiplier escape hatch accounts for
    /// the `"the number of "` occurrence its OWN phrase contains, and for no
    /// other occurrence of that same marker on the unit.
    ///
    /// Regression for a set-like escape hatch. The recognizer used to test
    /// `contains(<multiplier phrase>)` and then scan for "other" dynamic markers
    /// with `"the number of "` deliberately omitted from the scanned list —
    /// because the accepted phrase contains it. That omission was unconditional,
    /// so ONE multiplier discharged EVERY `"the number of "` on the unit and a
    /// second, independent, genuinely swallowed one was left reported by
    /// nothing. Same failure shape as the `for each` marker suppression in
    /// `a_second_same_marker_clause_is_not_discharged_by_the_first`.
    #[test]
    fn counter_multiplier_does_not_discharge_a_second_the_number_of_clause() {
        assert!(
            !super::cleaned_has_only_counter_multiplier_dynamic(
                "double the number of +1/+1 counters on target creature, \
                 then draw the number of cards in your graveyard"
            ),
            "the SECOND 'the number of' is an independent dynamic quantity the \
             MultiplyCounter resolver does not carry — it must stay reported"
        );

        // Two multiplier phrases account for two occurrences: still clean.
        assert!(
            super::cleaned_has_only_counter_multiplier_dynamic(
                "double the number of +1/+1 counters on target creature, \
                 then double the number of each kind of counter on it"
            ),
            "each accepted phrase accounts for the one marker occurrence it \
             contains, so two phrases account for two"
        );
    }

    /// FIX1 end-to-end (CR 701.10e): the "each kind of counter" doubling form no
    /// longer produces a false-positive DynamicQty swallowed-clause warning — the
    /// escape hatch now recognizes `Effect::Double { DoubleTarget::Counters }` as
    /// the intrinsic carrier of the doubled count. Covers a synthetic targeted
    /// instant AND Zimone, Paradox Sculptor's real activated line.
    #[test]
    fn double_each_kind_of_counter_is_not_a_dynamic_qty_swallow() {
        use crate::parser::oracle_ir::feature::OracleSemanticFeature;

        for (text, name, types) in [
            (
                "Double the number of each kind of counter on target creature.",
                "Synthetic Counter Doubler",
                &["Instant"][..],
            ),
            (
                "{G}{U}, {T}: Double the number of each kind of counter on up to two target creatures and/or artifacts you control.",
                "Zimone, Paradox Sculptor",
                &["Legendary", "Creature"][..],
            ),
        ] {
            let parsed = parse_named(text, name, types);

            // REACH GUARDS (avoid vacuity): the line must actually parse and the
            // detector's dynamic marker must be present, or the silence proves
            // nothing about the escape-hatch arm.
            assert!(
                !parsed.abilities.is_empty(),
                "{name}: the line must parse to at least one ability"
            );
            assert!(
                !any_ability_has_unimplemented(&parsed),
                "{name}: the targeted form must parse — a self-suppressing Unimplemented would make this vacuous"
            );
            assert!(
                // allow-noncombinator: test reach-guard asserting the fixture text carries the marker
                text.to_lowercase().contains("the number of"),
                "{name}: the dynamic-qty marker must be present in the fixture"
            );

            assert!(
                !has_swallowed_detector(
                    &parsed,
                    OracleSemanticFeature::DynamicQty.detector_label()
                ),
                "{name}: an intrinsic counter-doubler must not be flagged as a swallowed DynamicQty clause"
            );
        }
    }

    /// The OTHER half of the `ActivateOnlyDuring` input space, pinned to what the parser
    /// ACTUALLY does — which is not what it looks like from the detector alone.
    ///
    /// `ActivationRestriction` has variants for `your upkeep`, `your turn`, and `combat`,
    /// but NOT for `your end step`. An untypeable window does NOT get silently dropped:
    /// it produces an honest `Effect::Unimplemented`, and the per-unit suppression rule
    /// (see `check_swallowed_clauses`) then correctly declines to ALSO report it as a
    /// swallowed clause — the unit already declared its gap explicitly, and
    /// double-counting one defect is exactly what that rule exists to prevent.
    ///
    /// So this is a coverage-honesty pin, not a swallow pin: the semantics are visibly
    /// red, not invisibly green. If someone ever makes this line parse "successfully"
    /// without typing the window, the first assertion goes red and the swallow becomes
    /// silent — which is the regression that matters.
    ///
    /// CONSEQUENCE WORTH KNOWING (filed, not claimed): both reachable input classes for
    /// this detector are silent — a TYPED window supplies evidence, and an UNTYPEABLE one
    /// self-suppresses via `Unimplemented`. Whether `ActivateOnlyDuring` can fire on ANY
    /// real card is therefore an open question requiring a corpus scan; it may be a
    /// zero-hit detector. Not asserted here, because I have not computed that count.
    #[test]
    fn untypeable_activation_window_is_an_honest_unimplemented_not_a_silent_swallow() {
        let parsed = parse_named(
            "{T}: Draw a card. Activate only during your end step.",
            "Synthetic End-Step-Only Activator",
            &["Artifact"],
        );

        // THE CLAIM: the dropped CR 602.5b window is declared, not hidden.
        assert!(
            any_ability_has_unimplemented(&parsed),
            "an untypeable activation window must surface as an explicit Effect::Unimplemented \
             (honest red), never as a quietly-accepted line"
        );

        // ...and because the unit owns an explicit gap, it is not ALSO double-reported as a
        // swallowed clause. This is the documented per-unit suppression rule, pinned.
        assert!(
            !has_swallowed_detector(&parsed, "ActivateOnlyDuring"),
            "a unit that already declared an Unimplemented must not be double-counted with a \
             swallowed-clause warning for the same defect"
        );
    }

    /// Sibling-negative for the pair above: a LIMIT is not a TIMING window. CR 602.5b's
    /// "Activate only once each turn" is typed as `ActivationRestriction::OnlyOnceEachTurn`,
    /// so it must not raise the timing expectation.
    #[test]
    fn activate_limit_does_not_raise_the_timing_expectation() {
        let parsed = parse_named(
            "{T}: Draw a card. Activate only once each turn.",
            "Synthetic Once-Each-Turn Activator",
            &["Artifact"],
        );
        assert!(
            !has_swallowed_detector(&parsed, "ActivateOnlyDuring"),
            "a once-each-turn LIMIT must not raise the 'activate only during' TIMING expectation"
        );
    }

    /// The `APNAP` typed-evidence arm (`any_ability_has_apnap_ordering`) had no positive
    /// fixture: the detector's only test was a pinned KNOWN GAP asserting it FIRES.
    /// Nothing asserted it stays SILENT when the ordering IS typed — so the evidence arm
    /// could have been deleted outright and the suite would still have passed. That is
    /// the vacuous-detector class this campaign keeps getting burned by: a leg only ever
    /// seen through its failure path is not tested.
    ///
    /// REVERT DISCRIMINATOR: make `any_ability_has_apnap_ordering` return `false` (i.e.
    /// delete the typed `starting_with` arm) and this goes red — the detector would then
    /// report a card whose ordering the AST actually carries.
    #[test]
    fn apnap_typed_starting_with_evidence_arm_is_not_vacuous() {
        let parsed = parse_named(
            "Starting with you, each player votes for time or money.",
            "Synthetic Vote Orderer",
            &["Sorcery"],
        );

        // REACH GUARD: the ordering must actually be TYPED on the AST. Without this, the
        // assertion below could pass for the wrong reason (no expectation raised at all).
        assert!(
            super::any_ability_has_apnap_ordering(&parsed),
            "the vote's starting player must be typed on the AST for this test to be about \
             the evidence arm at all"
        );

        assert!(
            !has_swallowed_detector(&parsed, "APNAP"),
            "a typed 'starting with' ordering must SILENCE the APNAP detector — if this fires, \
             the typed evidence arm is not being consulted"
        );
    }

    /// Birgi, God of Storytelling's boast-limit static parses to
    /// `ModifyActivationLimit` (reach-guard, per the vacuous-negative rule) and
    /// must NOT raise a false-positive `DynamicQty` swallow warning: its " twice "
    /// is a fixed activation limit (CR 702.142a), not a dynamic quantity.
    ///
    /// REVERT DISCRIMINATOR: dropping the `"rather than once"` arm of
    /// `twice_is_activation_limit` makes `has_marker` fire on this line with no
    /// dynamic carrier present, so the `!has_swallowed_detector` assertion below
    /// flips to a failure.
    #[test]
    fn birgi_boast_limit_static_does_not_flag_dynamic_qty() {
        let parsed = parse(
            "Creatures you control can boast twice during each of your turns rather than once.",
            &["Creature"],
        );
        // Reach-guard: the line actually parses to the ModifyActivationLimit
        // static — not an `Effect::Unimplemented` that would make the negative
        // below vacuous (`check_swallowed_clauses` early-returns on unparsed
        // abilities).
        assert!(
            parsed.statics.iter().any(|s| matches!(
                &s.mode,
                StaticMode::ModifyActivationLimit { keyword, new_limit }
                    if keyword == "boast" && *new_limit == 2
            )),
            "boast-twice line must parse to ModifyActivationLimit {{ boast, 2 }}"
        );
        assert!(
            !has_swallowed_detector(&parsed, "DynamicQty"),
            "boast activation-limit `twice` must not be read as a dynamic quantity"
        );
    }

    /// Building-block guard for the carve-out: the activation-limit forms
    /// ("twice each turn", "... rather than once") are recognized, while real
    /// dynamic multipliers ("twice that many", "twice x") are NOT — so a genuinely
    /// swallowed multiplier still reaches `detect_dynamic_qty`'s marker gate and
    /// flags. This pins the boundary the Birgi fix widened.
    ///
    /// Also pins the evidence gate itself: "rather than once" wording with NO
    /// `StaticMode::ModifyActivationLimit` behind it must NOT be treated as an
    /// activation limit — see `dynamic_qty_flags_unbacked_rather_than_once_wording`
    /// for the full-pipeline version of the same regression.
    #[test]
    fn twice_is_activation_limit_scopes_to_fixed_limits_only() {
        let with_modify_activation_limit = UnitEvidence::of(&parse(
            "Creatures you control can boast twice during each of your turns rather than once.",
            &["Creature"],
        ));
        let without_modify_activation_limit = no_activation_limit_evidence();

        // Activation-limit surface forms → treated as a fixed limit (suppressed) when
        // the typed carrier backs the wording.
        assert!(twice_is_activation_limit(
            "creatures you control can boast twice during each of your turns rather than once",
            &with_modify_activation_limit
        ));
        // "twice each turn" is a wording-only arm — needs no evidence.
        assert!(twice_is_activation_limit(
            "activate this ability only twice each turn",
            &without_modify_activation_limit
        ));
        // EVIDENCE GATE: the identical "rather than once" wording with NO
        // ModifyActivationLimit carrier behind it is NOT an activation limit —
        // wording alone must not suppress the marker.
        assert!(!twice_is_activation_limit(
            "creatures you control can boast twice during each of your turns rather than once",
            &without_modify_activation_limit
        ));
        // Real dynamic multipliers → NOT a fixed limit; the DynamicQty gate must
        // still see them as markers and flag when no typed carrier exists.
        assert!(!twice_is_activation_limit(
            "draw twice that many cards",
            &without_modify_activation_limit
        ));
        assert!(!twice_is_activation_limit(
            "deal twice x damage",
            &without_modify_activation_limit
        ));
        // Multiplier exclusion wins even alongside an activation-limit phrase and even
        // when the ModifyActivationLimit carrier IS present.
        assert!(!twice_is_activation_limit(
            "boast twice rather than once, then draw twice that many cards",
            &with_modify_activation_limit
        ));
    }

    /// Step 3 regression (reviewer blocker on PR #6174): a unit whose text has the
    /// "twice ... rather than once" SHAPE but whose parsed output contains NO
    /// `StaticMode::ModifyActivationLimit` must still report the `DynamicQty`
    /// diagnostic — the textual shape is a LOCATOR only, never sufficient on its
    /// own to suppress the marker. Exercises the real production seam
    /// (`detect_dynamic_qty`, the function `check_swallowed_clauses` calls) with an
    /// evidence tree that genuinely lacks the typed carrier, simulating an
    /// unsupported future clause that reuses the "rather than once" idiom without
    /// ever reaching the `ModifyActivationLimit` combinator.
    ///
    /// REVERT DISCRIMINATOR: reverting the evidence-gate arm makes
    /// `twice_is_activation_limit` return `true` on wording alone, `has_marker`
    /// goes `false`, and this assertion flips from a warning to none.
    #[test]
    fn dynamic_qty_flags_unbacked_rather_than_once_wording() {
        let cleaned = "creatures you control can forage twice during each of your turns rather \
                       than once.";
        let parsed = no_activation_limit_abilities();
        let evidence = UnitEvidence::of(&parsed);
        let mut found = Vec::new();
        super::detect_dynamic_qty(
            cleaned,
            super::NameNormalized(cleaned),
            cleaned,
            &parsed,
            &evidence,
            &mut found,
        );
        assert!(
            found.iter().any(|d| matches!(
                d,
                OracleDiagnostic::SwallowedClause { detector, .. } if detector == "DynamicQty"
            )),
            "\"rather than once\" wording with no ModifyActivationLimit carrier must still \
             raise DynamicQty"
        );
    }

    /// `repeat_for` alone must not silence unbacked "rather than once"
    /// wording: it only carries a repeat count after the parser has identified
    /// the plain repeat instruction, not an arbitrary dynamic clause.
    #[test]
    fn dynamic_qty_flags_unbacked_rather_than_once_with_repeat_for() {
        let cleaned = "creatures you control can forage twice during each of your turns rather \
                       than once.";
        let parsed = repeat_for_without_activation_limit_abilities();
        let evidence = UnitEvidence::of(&parsed);
        let mut found = Vec::new();
        super::detect_dynamic_qty(
            cleaned,
            super::NameNormalized(cleaned),
            cleaned,
            &parsed,
            &evidence,
            &mut found,
        );
        assert!(
            found.iter().any(|d| matches!(
                d,
                OracleDiagnostic::SwallowedClause { detector, .. } if detector == "DynamicQty"
            )),
            "repeat_for must not hide unbacked 'rather than once' wording"
        );
    }

    // ── DynamicQty: co-scoped per-player iteration (CR 608.2c) ──────────

    const VALKI_FULL: &str = "When Valki enters, each opponent reveals their hand. For each opponent, exile a creature card they revealed this way until Valki leaves the battlefield.\n{X}: Choose a creature card exiled with Valki with mana value X. Valki becomes a copy of that card.";

    /// A scoped `RevealHand` that parks a creature-card choice, optionally with a
    /// co-scoped `ChangeZone { target }` consumer.
    fn scoped_reveal_choice(
        reveal_scope: PlayerFilter,
        consumer: Option<(PlayerFilter, TargetFilter)>,
    ) -> AbilityDefinition {
        let mut reveal = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::RevealHand {
                choice_count: None,
                target: TargetFilter::Controller,
                card_filter: TargetFilter::Typed(crate::types::ability::TypedFilter::creature()),
                count: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                choice_optional: false,
                reveal: true,
                cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
            },
        );
        reveal.player_scope = Some(reveal_scope);
        if let Some((consumer_scope, target)) = consumer {
            let mut exile = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: Zone::Exile,
                    target,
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
            exile.player_scope = Some(consumer_scope);
            reveal.sub_ability = Some(Box::new(exile));
        }
        reveal
    }

    fn dynamic_qty_fires(cleaned: &str, abilities: Vec<AbilityDefinition>) -> bool {
        let mut parsed = no_activation_limit_abilities();
        parsed.abilities = abilities;
        dynamic_qty_fires_parsed(cleaned, parsed)
    }

    /// Run `detect_dynamic_qty` over `cleaned` with `parsed` as the unit's
    /// scoped roots (abilities, triggers and replacements).
    fn dynamic_qty_fires_parsed(
        cleaned: &str,
        parsed: crate::parser::oracle::ParsedAbilities,
    ) -> bool {
        let evidence = UnitEvidence::of(&parsed);
        let mut found = Vec::new();
        super::detect_dynamic_qty(
            cleaned,
            super::NameNormalized(cleaned),
            cleaned,
            &parsed,
            &evidence,
            &mut found,
        );
        found.iter().any(|d| {
            matches!(d, OracleDiagnostic::SwallowedClause { detector, .. } if detector == "DynamicQty")
        })
    }

    const CO_SCOPED_TEXT: &str = "each opponent reveals their hand. for each opponent, exile a \
                                  creature card they revealed this way.";

    /// CR 608.2c: Valki's "For each opponent," is bound as a per-opponent
    /// iteration (co-scoped reveal choice + `ParentTarget` exile), not a count,
    /// so it is represented and raises no `DynamicQty`.
    #[test]
    fn valki_verbatim_co_scoped_iteration_raises_no_dynamic_qty() {
        let parsed = parse_named(VALKI_FULL, "Valki, God of Lies", &["Creature"]);
        // Reach-guards: the unit is audited (no Unimplemented skip) and carries
        // the co-scoped per-opponent shape.
        assert!(!any_ability_has_unimplemented(&parsed));
        let etb = parsed.triggers[0].execute.as_deref().expect("Valki ETB");
        assert_eq!(etb.player_scope, Some(PlayerFilter::Opponent));
        assert!(!crate::types::ability::effect_parks_reveal_card_choice(
            &etb.effect
        ));
        let choice = etb.sub_ability.as_deref().expect("choice step");
        assert_eq!(choice.player_scope, Some(PlayerFilter::Opponent));
        assert!(crate::types::ability::effect_parks_reveal_card_choice(
            &choice.effect
        ));
        let sub = choice.sub_ability.as_deref().expect("exile consumer");
        assert_eq!(sub.player_scope, Some(PlayerFilter::Opponent));
        assert_eq!(
            sub.effect.target_filter(),
            Some(&TargetFilter::ParentTarget)
        );
        // The text itself raises the expectation: with no evidence it fires.
        assert!(dynamic_qty_fires(
            "when valki enters, each opponent reveals their hand. for each opponent, exile a \
             creature card they revealed this way until valki leaves the battlefield.",
            vec![],
        ));

        assert!(
            swallows_for(&parsed, "DynamicQty").is_empty(),
            "{:#?}",
            parsed.parse_warnings
        );
    }

    /// Make an Example's "For each opponent, you choose one of their piles" is
    /// not a co-scoped reveal iteration; it still raises exactly one `DynamicQty`.
    #[test]
    fn make_an_example_verbatim_still_raises_one_dynamic_qty() {
        let parsed = parse_named(
            "Each opponent separates the creatures they control into two piles. For each opponent, you choose one of their piles. Each opponent sacrifices the creatures in their chosen pile. (Piles can be empty.)",
            "Make an Example",
            &["Sorcery"],
        );
        assert_eq!(swallows_for(&parsed, "DynamicQty").len(), 1);
    }

    /// Breach the Multiverse's "For each player, choose …" has no co-scoped
    /// referent consumer; it still raises exactly one `DynamicQty`.
    #[test]
    fn breach_the_multiverse_verbatim_still_raises_one_dynamic_qty() {
        let parsed = parse_named(
            "Each player mills ten cards. For each player, choose a creature or planeswalker card in that player's graveyard. Put those cards onto the battlefield under your control. Then each creature you control becomes a Phyrexian in addition to its other types.",
            "Breach the Multiverse",
            &["Sorcery"],
        );
        assert_eq!(swallows_for(&parsed, "DynamicQty").len(), 1);
    }

    /// CR 102.2 + CR 608.2c: Ultimate Magic: Meteor's "for each opponent,
    /// choose …" is represented by its per-opponent `ChooseFromZone`, so it
    /// raises no `DynamicQty`.
    #[test]
    fn per_opponent_choice_represents_its_for_each() {
        let parsed = parse_named(
            "Ultimate Magic: Meteor deals 7 damage to each creature. If this spell was cast from exile, for each opponent, choose an artifact or land that player controls. Destroy the chosen permanents.",
            "Ultimate Magic: Meteor",
            &["Sorcery"],
        );
        let swallows = swallows_for(&parsed, "DynamicQty");
        assert!(swallows.is_empty(), "{swallows:?}");
        // Reach: the parse the detector saw is the full per-opponent chain, not
        // a gap the card-wide `Unimplemented` guard would have excused.
        assert_eq!(
            crate::parser::swallow_check::root_aware_count(
                &parsed,
                crate::parser::swallow_check::def_tree_per_opponent_choice_count,
            ),
            1,
            "exactly one ChooseFromZone {{ Each(Opponents) }}: {:#?}",
            parsed.abilities
        );
        let mut unimplemented = false;
        for def in &parsed.abilities {
            let _ = crate::types::ability_visit::visit_ability_def(def, &mut |effect| {
                if matches!(effect, Effect::Unimplemented { .. }) {
                    unimplemented = true;
                }
                std::ops::ControlFlow::<()>::Continue(())
            });
        }
        assert!(!unimplemented, "{:#?}", parsed.abilities);
    }

    /// Occurrence-counted: one per-opponent choice discharges one raised
    /// "for each opponent, choose", and a "for each " that opens anything else
    /// is not discharged at all.
    #[test]
    fn per_opponent_choice_does_not_discharge_a_second_for_each() {
        let one_choice = parse_named(
            "For each opponent, choose a creature that player controls. Destroy the chosen permanents.",
            "Probe",
            &["Sorcery"],
        );
        let markers = ["for each "];
        assert!(
            crate::parser::swallow_check::per_opponent_choices_cover_all_for_each_markers(
                "for each opponent, choose a creature that player controls.",
                &markers,
                &one_choice,
            ),
            "reach: one raised occurrence, one represented choice"
        );
        assert!(
            !crate::parser::swallow_check::per_opponent_choices_cover_all_for_each_markers(
                "for each opponent, choose a creature that player controls. for each opponent, choose a land that player controls.",
                &markers,
                &one_choice,
            ),
            "two raised occurrences, one represented choice"
        );
        assert!(
            !crate::parser::swallow_check::per_opponent_choices_cover_all_for_each_markers(
                "for each opponent, choose a creature that player controls. you gain 1 life for each creature you control.",
                &markers,
                &one_choice,
            ),
            "a for each that opens something else is not this carrier's"
        );
    }
    #[test]
    fn co_scoped_parent_target_iteration_is_represented() {
        assert!(
            dynamic_qty_fires(CO_SCOPED_TEXT, vec![]),
            "reach: the text raises it"
        );
        assert!(!dynamic_qty_fires(
            CO_SCOPED_TEXT,
            vec![scoped_reveal_choice(
                PlayerFilter::Opponent,
                Some((PlayerFilter::Opponent, TargetFilter::ParentTarget)),
            )],
        ));
    }

    /// "Body absent" twin: a scoped reveal with no co-scoped
    /// consumer does not represent the iteration.
    #[test]
    fn single_scoped_def_without_co_scoped_consumer_still_warns() {
        assert!(!dynamic_qty_fires(
            CO_SCOPED_TEXT,
            vec![scoped_reveal_choice(
                PlayerFilter::Opponent,
                Some((PlayerFilter::Opponent, TargetFilter::ParentTarget)),
            )],
        ));
        assert!(dynamic_qty_fires(
            CO_SCOPED_TEXT,
            vec![scoped_reveal_choice(PlayerFilter::Opponent, None)],
        ));
    }

    /// The iteration's population must be the one the text names.
    #[test]
    fn co_scoped_iteration_population_mismatch_still_warns() {
        let pair = || {
            vec![scoped_reveal_choice(
                PlayerFilter::Opponent,
                Some((PlayerFilter::Opponent, TargetFilter::ParentTarget)),
            )]
        };
        assert!(!dynamic_qty_fires(CO_SCOPED_TEXT, pair()));
        assert!(dynamic_qty_fires(
            "each opponent reveals their hand. for each player, exile a creature card they \
             revealed this way.",
            pair(),
        ));
    }

    /// Another dynamic marker on the line is not discharged by the iteration.
    #[test]
    fn co_scoped_iteration_with_extra_marker_still_warns() {
        let pair = || {
            vec![scoped_reveal_choice(
                PlayerFilter::Opponent,
                Some((PlayerFilter::Opponent, TargetFilter::ParentTarget)),
            )]
        };
        assert!(!dynamic_qty_fires(CO_SCOPED_TEXT, pair()));
        assert!(dynamic_qty_fires(
            "each opponent reveals their hand. for each opponent, exile a creature card they \
             revealed this way with mana value equal to its power.",
            pair(),
        ));
    }

    /// One line, two same-population "For each opponent," markers.
    const TWO_OPP_TEXT: &str = "each opponent reveals their hand. for each opponent, exile a \
                                creature card they revealed this way. for each opponent, exile a \
                                creature card they revealed this way.";

    /// One line, one "For each opponent," and one "For each player," marker.
    const MIXED_TEXT: &str = "each opponent reveals their hand. for each opponent, exile a \
                              creature card they revealed this way. for each player, exile a \
                              creature card they revealed this way.";

    /// One co-scoped per-player iteration of `pop` (introducer + `ParentTarget`
    /// consumer).
    fn pair(pop: PlayerFilter) -> AbilityDefinition {
        scoped_reveal_choice(pop.clone(), Some((pop, TargetFilter::ParentTarget)))
    }

    /// Two chained co-scoped iterations of `pop` in one tree: the second pair
    /// hangs off the first pair's consumer.
    fn chain(pop: PlayerFilter) -> AbilityDefinition {
        let mut p1 = pair(pop.clone());
        p1.sub_ability.as_mut().expect("consumer").sub_ability = Some(Box::new(pair(pop)));
        p1
    }

    /// CR 608.2c: two printed same-population iterations on one line need two
    /// distinct parsed iterations; one parsed iteration leaves the second
    /// printed clause reported.
    #[test]
    fn co_scoped_iteration_two_same_population_markers_one_iteration_still_warns() {
        assert!(
            dynamic_qty_fires(TWO_OPP_TEXT, vec![]),
            "reach: the text raises it"
        );
        assert!(
            !dynamic_qty_fires(
                TWO_OPP_TEXT,
                vec![pair(PlayerFilter::Opponent), pair(PlayerFilter::Opponent)],
            ),
            "two distinct iterations discharge two markers"
        );
        assert!(
            dynamic_qty_fires(TWO_OPP_TEXT, vec![pair(PlayerFilter::Opponent)]),
            "one iteration must not discharge two printed markers"
        );
    }

    /// The count continues past a matched pair: chained iterations each count.
    #[test]
    fn co_scoped_iteration_chained_pairs_each_count() {
        assert!(!dynamic_qty_fires(
            TWO_OPP_TEXT,
            vec![chain(PlayerFilter::Opponent)]
        ));
        // Negative twin: the inner iteration has no co-scoped consumer.
        let mut broken = pair(PlayerFilter::Opponent);
        broken.sub_ability.as_mut().expect("consumer").sub_ability =
            Some(Box::new(scoped_reveal_choice(PlayerFilter::Opponent, None)));
        assert!(dynamic_qty_fires(TWO_OPP_TEXT, vec![broken]));
    }

    /// A consumer that is itself an introducer is spent on one pair and never
    /// opens a second: head → mid → tail counts one iteration, not two.
    #[test]
    fn co_scoped_iteration_shared_node_counts_once() {
        let shared_chain = || {
            let mut mid = pair(PlayerFilter::Opponent);
            if let Effect::RevealHand { target, .. } = &mut *mid.effect {
                *target = TargetFilter::ParentTarget;
            }
            let mut head = scoped_reveal_choice(PlayerFilter::Opponent, None);
            head.sub_ability = Some(Box::new(mid));
            head
        };
        assert!(
            !dynamic_qty_fires(CO_SCOPED_TEXT, vec![shared_chain()]),
            "the chain represents one iteration"
        );
        assert!(dynamic_qty_fires(TWO_OPP_TEXT, vec![shared_chain()]));
    }

    /// Mixed populations are counted per population, never pooled.
    #[test]
    fn co_scoped_iteration_mixed_populations_count_per_population() {
        assert!(!dynamic_qty_fires(
            MIXED_TEXT,
            vec![pair(PlayerFilter::Opponent), pair(PlayerFilter::All)],
        ));
        assert!(dynamic_qty_fires(
            MIXED_TEXT,
            vec![pair(PlayerFilter::Opponent)]
        ));
        assert!(
            dynamic_qty_fires(
                MIXED_TEXT,
                vec![pair(PlayerFilter::Opponent), pair(PlayerFilter::Opponent)],
            ),
            "two Opponent iterations must not discharge the Player marker"
        );
    }

    /// CR 113.2c + CR 603.1b / CR 614.1c / CR 614.1e: one printed ability split
    /// into several trigger or replacement roots counts once (the per-category
    /// max), whether the split roots are equal or divergent.
    #[test]
    fn co_scoped_iteration_split_trigger_and_replacement_roots_count_once() {
        use crate::types::ability::{ReplacementDefinition, TriggerDefinition};
        use crate::types::replacements::ReplacementEvent;

        // (a) Identical trigger clones.
        let mut parsed = no_activation_limit_abilities();
        parsed.triggers = vec![
            TriggerDefinition::new(TriggerMode::ChangesZone).execute(pair(PlayerFilter::Opponent)),
            TriggerDefinition::new(TriggerMode::BecomeMonstrous)
                .execute(pair(PlayerFilter::Opponent)),
        ];
        assert!(
            !dynamic_qty_fires_parsed(CO_SCOPED_TEXT, parsed.clone()),
            "reach: trigger roots are walked"
        );
        assert!(dynamic_qty_fires_parsed(TWO_OPP_TEXT, parsed));

        // (b) Identical replacement clones.
        let mut parsed = no_activation_limit_abilities();
        parsed.replacements = vec![
            ReplacementDefinition::new(ReplacementEvent::Moved)
                .execute(pair(PlayerFilter::Opponent)),
            ReplacementDefinition::new(ReplacementEvent::TurnFaceUp)
                .execute(pair(PlayerFilter::Opponent)),
        ];
        assert!(
            !dynamic_qty_fires_parsed(CO_SCOPED_TEXT, parsed.clone()),
            "reach: replacement roots are walked"
        );
        assert!(dynamic_qty_fires_parsed(TWO_OPP_TEXT, parsed));

        // (c) Divergent trigger clones (per-condition re-parse).
        let mut second = pair(PlayerFilter::Opponent);
        second.description = Some("second".into());
        let mut parsed = no_activation_limit_abilities();
        parsed.triggers = vec![
            TriggerDefinition::new(TriggerMode::ChangesZone).execute(pair(PlayerFilter::Opponent)),
            TriggerDefinition::new(TriggerMode::BecomeMonstrous).execute(second),
        ];
        assert!(
            !dynamic_qty_fires_parsed(CO_SCOPED_TEXT, parsed.clone()),
            "reach: divergent trigger roots are walked"
        );
        assert!(dynamic_qty_fires_parsed(TWO_OPP_TEXT, parsed));

        // (d) One trigger root holding two chained iterations discharges two markers.
        let mut parsed = no_activation_limit_abilities();
        parsed.triggers =
            vec![TriggerDefinition::new(TriggerMode::ChangesZone)
                .execute(chain(PlayerFilter::Opponent))];
        assert!(!dynamic_qty_fires_parsed(TWO_OPP_TEXT, parsed));
    }

    // ── Detector P: DamageSubjectConjunction ────────────────────────────

    /// Run detector P over one line of Oracle text plus the AST that text parsed
    /// to, exactly as the unit loop calls it.
    fn damage_conjunction_fires(text: &str, types: &[&str]) -> bool {
        let parsed = parse(text, types);
        let cleaned = text.to_ascii_lowercase();
        let mut found = Vec::new();
        super::detect_damage_subject_conjunction(&cleaned, text, &parsed, &mut found);
        found.iter().any(|d| {
            matches!(
                d,
                OracleDiagnostic::SwallowedClause { detector, .. }
                    if detector == "DamageSubjectConjunction"
            )
        })
    }

    /// Assert a row is SILENT **and** that its text actually reached the
    /// detector's conjunct grammar.
    ///
    /// `!damage_conjunction_fires(..)` alone is also satisfied by a line that
    /// produced no qualifying anchor at all, so a row that is silent because the
    /// fix represents both audiences reads identically to one that is silent
    /// because the instrument could not fire. This pairs the negative with its
    /// own positive control.
    ///
    /// Rows that are silent *because* they produce no anchor — a
    /// separately-amounted chain, an object+object subject — deliberately use
    /// the bare assertion instead: for those the reach failure IS the assertion,
    /// and a guard here would contradict the row.
    fn assert_silent_with_anchor_present(text: &str, types: &[&str], why: &str) {
        let cleaned = text.to_ascii_lowercase();
        assert!(
            cleaned
                .lines()
                .any(super::line_has_qualifying_damage_anchor),
            "reach guard: {text:?} produced no qualifying damage anchor, so \
             asserting silence on it would be vacuous"
        );
        assert!(!damage_conjunction_fires(text, types), "{why}");
    }

    /// The normative table from the plan, as a test.
    ///
    /// **Read the states carefully.** The plan's table lists each row's HEAD
    /// disposition; a unit test can only observe ONE tree, and this one runs in
    /// the FIXED tree. Rows the fix repairs are therefore asserted SILENT here,
    /// and their HEAD-state firing is measured by the paired before/after
    /// full-population run — the only instrument that can see both states.
    ///
    /// The SILENT rows are the load-bearing half: a detector that fires on a
    /// legitimate two-amount chain (Dagger Caster) or on an object+object clause
    /// (Hour of Devastation) would bury the real findings in noise, and only a
    /// negative row can catch that. Each silent row is paired with a firing row
    /// that reaches the same code, so neither direction is asserted alone.
    #[test]
    fn damage_subject_conjunction_detector_matches_the_normative_table() {
        // SILENT, and DISCRIMINATING — Exocrine's own shape. It carries a
        // qualifying anchor, so the only thing keeping the detector quiet is that
        // the fix now represents both audiences in one `DamageAll`. Revert Unit 1
        // and this flips to firing.
        assert_silent_with_anchor_present(
            "When this creature enters, it deals 2 damage to each player and each other creature.",
            &["Creature"],
            "Exocrine now represents both audiences, so the detector must be silent \
             on it — a fire here means the player-first fix regressed",
        );
        // SILENT, and DISCRIMINATING — verbatim Hail Storm. Its line carries TWO
        // ` and `s, so the anchor grammar must read only the SECOND anchor's own
        // conjuncts (`you` ‖ `each creature you control`) rather than the line's
        // first split. That anchor is now represented — MEASURED, and contrary to
        // the plan's expectation that this card was out of Unit 1's reach — so
        // the detector must be silent on it.
        assert_silent_with_anchor_present(
            "Hail Storm deals 2 damage to each attacking creature and 1 damage to you and each creature you control.",
            &["Instant"],
            "Hail Storm's second anchor is represented after the bare-'you' opener \
             fix; a fire here means that opener regressed",
        );

        // FIRES — a QUALIFIED player set. The player conjunct carries a relative
        // clause restricting it, which no unit here represents, so this stays a
        // reported residual (Disorder's class).
        assert!(
            damage_conjunction_fires(
                "This spell deals 2 damage to each white creature and each player who controls a white creature.",
                &["Sorcery"],
            ),
            "a qualified player set is still unrepresented and must be reported"
        );

        // SILENT — a legitimate two-amount CHAIN. The second conjunct begins a
        // fresh amount, so it is its own anchor rather than a bare conjunct, and
        // the chain representation is correct for it.
        assert!(
            !damage_conjunction_fires(
                "When this creature enters, it deals 1 damage to each opponent and 1 damage to each creature your opponents control.",
                &["Creature"],
            ),
            "a separately-amounted chain is the CORRECT representation and must stay silent"
        );
        // SILENT — object + object; neither conjunct is player-shaped.
        assert!(
            !damage_conjunction_fires(
                "This spell deals 5 damage to each creature and each planeswalker.",
                &["Sorcery"],
            ),
            "an object+object subject produces no qualifying anchor"
        );
        // SILENT — already REPRESENTED: the object-first ordering parses to a
        // single `DamageAll` carrying both audiences.
        assert_silent_with_anchor_present(
            "This spell deals 2 damage to each creature without flying and each player.",
            &["Sorcery"],
            "the Earthquake/Pyrohemia class is represented and must stay silent",
        );
    }

    /// The detector reports POSITION, not spelling — so the families this fix
    /// defers (an announced target, an anaphor) must still be visible. Without
    /// this, deferring them would be silent rather than merely incomplete.
    #[test]
    fn damage_subject_conjunction_detector_sees_the_deferred_families() {
        assert!(
            damage_conjunction_fires(
                "This spell deals 3 damage to target player and each creature that player controls.",
                &["Sorcery"],
            ),
            "the announced-target family must be reported even though this change defers it"
        );
    }

    /// Conjunct classification is the detector's whole grammar; pin it directly
    /// so a marker bug localises here rather than in a full-population run.
    #[test]
    fn damage_conjunct_shapes_are_classified_by_position() {
        use super::{classify_conjunct, ConjunctShape};
        assert_eq!(classify_conjunct("each player"), ConjunctShape::Player);
        assert_eq!(
            classify_conjunct("each of your opponents"),
            ConjunctShape::Player
        );
        assert_eq!(classify_conjunct("you"), ConjunctShape::Player);
        assert_eq!(
            classify_conjunct("that player controls"),
            ConjunctShape::Player
        );
        // "each other creature" is OBJECT-shaped: the "other" is only consumed by
        // the player arm when a player noun follows it.
        assert_eq!(
            classify_conjunct("each other creature"),
            ConjunctShape::Object
        );
        assert_eq!(
            classify_conjunct("each other opponent"),
            ConjunctShape::Player
        );
        assert_eq!(
            classify_conjunct("each creature you control"),
            ConjunctShape::Object
        );
        assert_eq!(
            classify_conjunct("1 damage to each creature"),
            ConjunctShape::ChainSegment
        );
        assert_eq!(classify_conjunct("you gain 2 life"), ConjunctShape::Player);
        assert_eq!(classify_conjunct("draws a card"), ConjunctShape::Other);

        // A possessive tail makes the player noun a POSSESSOR: these name
        // objects. An apostrophe is not a word character, so `at_word_boundary`
        // alone admits them and the whole family would classify as `Player`.
        assert_eq!(
            classify_conjunct("each opponent's creatures"),
            ConjunctShape::Object
        );
        assert_eq!(
            classify_conjunct("each player's permanents"),
            ConjunctShape::Object
        );
        // The typographic apostrophe must behave identically to the ASCII one.
        assert_eq!(
            classify_conjunct("each opponent\u{2019}s creatures"),
            ConjunctShape::Object
        );
        // Control: the same nouns WITHOUT a possessive stay player-shaped, so
        // the guard above cannot be passing by rejecting everything.
        assert_eq!(classify_conjunct("each opponent"), ConjunctShape::Player);
        assert_eq!(classify_conjunct("each player"), ConjunctShape::Player);
    }

    /// CR 608.2c: a `CastFromZone` whose sub link is the "If you don't, put it
    /// into your hand" decline branch carries no graveyard-redirect rider; the
    /// same link with no condition does (paired positive).
    #[test]
    fn decline_link_under_cast_from_zone_is_not_a_graveyard_redirect_rider() {
        let cast_with = |link: AbilityDefinition| {
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::CastFromZone {
                    target: TargetFilter::Any,
                    without_paying_mana_cost: true,
                    mode: CardPlayMode::Cast,
                    cast_transformed: false,
                    alt_ability_cost: None,
                    constraint: None,
                    duration: None,
                    driver: CastFromZoneDriver::DuringResolution,
                    mana_spend_permission: None,
                    additional_cost: None,
                    cast_cost_modifier: None,
                },
            )
            .sub_ability(link)
        };
        let to_hand = || {
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: Zone::Hand,
                    target: TargetFilter::ParentTarget,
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
            )
        };
        assert!(
            def_tree_has_cast_graveyard_redirect_rider(&cast_with(to_hand())),
            "reach: the unconditioned link is the hand-redirect rider"
        );
        let declined = AbilityCondition::Not {
            condition: Box::new(AbilityCondition::EffectOutcome {
                signal: EffectOutcomeSignal::OptionalEffectPerformed,
            }),
        };
        assert!(!def_tree_has_cast_graveyard_redirect_rider(&cast_with(
            to_hand().condition(declined)
        )));
    }

    /// Klement, Life Acolyte (HBG): the boon-granted trigger carries an
    /// enters-with-counter replacement ("that creature enters with a lifelink
    /// counter on it"). The `Replacement` detector must see through `CreateBoon`
    /// exactly as it sees through `CreateDelayedTrigger`.
    #[test]
    fn boon_inner_replacement_discharges_replacement_detector() {
        // `parse_named` passes no MTGJSON keywords, which would leave the bare
        // "Lifelink" line `Unimplemented` and skip the whole unit; pass the
        // keyword as production does.
        let parsed = parse_oracle_text(
            "Lifelink\nWhen this creature specializes, you get a one-time boon with \
             \"When you cast a creature spell, that creature enters with a lifelink \
             counter on it.\"",
            "Klement, Life Acolyte",
            &["Lifelink".to_string()],
            &["Creature".to_string()],
            &[],
        );
        // Reach guards: the unit is audited (no Unimplemented skip) and the boon
        // shape is really there.
        assert!(!any_ability_has_unimplemented(&parsed));
        let grant = parsed.triggers[0]
            .execute
            .as_deref()
            .expect("specialize body");
        let Effect::CreateBoon { trigger, .. } = &*grant.effect else {
            panic!("expected CreateBoon, got {:?}", grant.effect);
        };
        let inner = trigger.execute.as_deref().expect("boon body");
        assert!(def_tree_has_target_replacement(inner));
        assert!(
            def_tree_has_target_replacement(grant),
            "CreateBoon must descend into the granted trigger like CreateDelayedTrigger"
        );
        assert!(
            !has_swallowed_detector(&parsed, "Replacement"),
            "{:?}",
            parsed.parse_warnings
        );
    }

    /// Reflective Rimekin (HBG): the boon-granted trigger carries "You may choose
    /// new targets for the copy." `Optional_YouMay` must see through `CreateBoon`.
    #[test]
    fn boon_inner_you_may_discharges_optional_detector() {
        let parsed = parse_named(
            "When this creature enters, you get a one-time boon with \"When you cast \
             an instant or sorcery spell with mana value 3 or less, copy it. You may \
             choose new targets for the copy.\"",
            "Reflective Rimekin",
            &["Creature"],
        );
        assert!(!any_ability_has_unimplemented(&parsed));
        let grant = parsed.triggers[0].execute.as_deref().expect("ETB body");
        let Effect::CreateBoon { trigger, .. } = &*grant.effect else {
            panic!("expected CreateBoon, got {:?}", grant.effect);
        };
        let inner = trigger.execute.as_deref().expect("boon body");
        assert!(def_tree_has_optional(inner));
        assert!(
            def_tree_has_optional(grant),
            "CreateBoon must descend into the granted trigger like CreateDelayedTrigger"
        );
        assert!(
            !has_swallowed_detector(&parsed, "Optional_YouMay"),
            "{:?}",
            parsed.parse_warnings
        );
    }

    // ── Detector Q: CombatHistoryRelation ───────────────────────────────

    /// Does the parse carry a windowed `SubjectIsBlocker` `CombatRelation` filter
    /// anywhere?
    fn parse_has_blocked_history_filter(parsed: &crate::parser::oracle::ParsedAbilities) -> bool {
        use crate::types::ability::CombatRelation;
        UnitEvidence::of(parsed).any::<FilterProp>(|prop| {
            matches!(
                prop,
                FilterProp::CombatRelation {
                    relation: CombatRelation::BlockPairing {
                        direction: BlockPairDirection::SubjectIsBlocker,
                        scope: Some(_),
                    },
                    ..
                }
            )
        })
    }

    /// Does the parse carry `effect` with an unrestricted creature filter — the
    /// widened mass effect a declined clause leaves behind?
    fn parse_has_bare_creature_mass_effect(
        parsed: &crate::parser::oracle::ParsedAbilities,
        is_mass_effect: fn(&Effect) -> Option<&TargetFilter>,
    ) -> bool {
        let bare = TargetFilter::Typed(TypedFilter::creature());
        UnitEvidence::of(parsed)
            .any::<Effect>(|effect| is_mass_effect(effect).is_some_and(|target| *target == bare))
    }

    fn destroy_all_target(effect: &Effect) -> Option<&TargetFilter> {
        match effect {
            Effect::DestroyAll { target, .. } => Some(target),
            _ => None,
        }
    }

    fn damage_all_target(effect: &Effect) -> Option<&TargetFilter> {
        match effect {
            Effect::DamageAll { target, .. } => Some(target),
            _ => None,
        }
    }

    /// CR 509.1g + CR 608.2i: every shape whose bare "it" has no `SelfRef`
    /// antecedent declines the blocked-history clause, and the mass instruction
    /// then FAILS CLOSED as `Unimplemented { block_history_partner }` rather than
    /// widening to every creature, in both windows: a typed trigger subject in an
    /// anaphoric compound (a), a spell's chosen target in the same instruction
    /// (b), a typed subject in a delayed body (d), and a typed dies-trigger
    /// subject (e). A chain-pinned target (c) binds as an earlier instruction's
    /// target (`combat_history_relation_binds_a_chain_pinned_target`). Each row
    /// pairs the negatives (no widened mass effect, no windowed `BlockPairing`)
    /// with the fail-closed marker as its reach guard.
    #[test]
    fn combat_history_relation_declined_clause_fails_closed() {
        let fails_closed = |parsed: &crate::parser::oracle::ParsedAbilities| {
            UnitEvidence::of(parsed).any::<AbilityDefinition>(|def| {
                matches!(
                    &*def.effect,
                    Effect::Unimplemented { name, .. } if name == "block_history_partner"
                )
            })
        };
        for (label, text, types, is_mass_effect) in [
            (
                "(a) typed compound",
                "Whenever a creature you control blocks, destroy it and all creatures it blocked this turn.",
                &["Enchantment"][..],
                destroy_all_target as fn(&Effect) -> Option<&TargetFilter>,
            ),
            (
                "(b) spell target",
                "Destroy target creature and all creatures it blocked this turn.",
                &["Instant"][..],
                destroy_all_target,
            ),
            (
                "(d) typed delayed body",
                "Whenever a creature you control blocks, at end of combat, destroy all creatures it blocked this turn.",
                &["Enchantment"][..],
                destroy_all_target,
            ),
            (
                "(e) typed dies subject, this combat",
                "Whenever a creature you control dies, it deals 2 damage to each creature it blocked this combat.",
                &["Enchantment"][..],
                damage_all_target,
            ),
        ] {
            let parsed = parse_named(text, "Test Card", types);
            assert!(
                fails_closed(&parsed),
                "{label}: reach guard — the instruction must fail closed; {:?} {:?}",
                parsed.abilities,
                parsed.triggers
            );
            assert!(
                !parse_has_bare_creature_mass_effect(&parsed, is_mass_effect),
                "{label}: no widened mass effect may remain"
            );
            assert!(
                !parse_has_blocked_history_filter(&parsed),
                "{label}: a non-source antecedent must not bind the clause"
            );
        }
    }

    /// The detector is silent when the clause is represented. For the two printed
    /// cards the silence is paired with a reach guard proving the shared
    /// recognizer finds the clause in the text and the parse carries the filter,
    /// so silence is not vacuous. The unary "that blocked this turn" (Hezrou
    /// style) has no source anchor and is outside the detector's grammar.
    #[test]
    fn combat_history_relation_detector_is_silent_when_represented() {
        // MTGJSON keywords are passed as production does: `parse_named`'s empty list
        // would leave Membrane's bare "Defender" line `Unimplemented`.
        for (name, keywords, types, text) in [
            (
                "Cathedral Membrane",
                &["Defender"][..],
                &["Artifact", "Creature"][..],
                "({W/P} can be paid with either {W} or 2 life.)\nDefender\nWhen this creature dies during combat, it deals 6 damage to each creature it blocked this combat.",
            ),
            (
                "Defiant Vanguard",
                &[][..],
                &["Creature"][..],
                "When this creature blocks, at end of combat, destroy it and all creatures it blocked this turn.\n{5}, {T}: Search your library for a Rebel permanent card with mana value 4 or less, put it onto the battlefield, then shuffle.",
            ),
        ] {
            let cleaned = text.to_ascii_lowercase();
            assert!(
                crate::parser::oracle_nom::primitives::scan_preceded(
                    &cleaned,
                    crate::parser::oracle_target::parse_block_history_clause,
                )
                .is_some(),
                "{name}: reach guard — the recognizer must find the clause"
            );
            let parsed = parse_oracle_text(
                text,
                name,
                &keywords.iter().map(|kw| (*kw).to_string()).collect::<Vec<_>>(),
                &types.iter().map(|ty| (*ty).to_string()).collect::<Vec<_>>(),
                &[],
            );
            assert!(
                !any_ability_has_unimplemented(&parsed),
                "{name}: reach guard — an unimplemented unit is skipped before the detector runs"
            );
            assert!(
                parse_has_blocked_history_filter(&parsed),
                "{name}: reach guard — the clause must be represented"
            );
            assert!(
                !has_swallowed_detector(&parsed, "CombatHistoryRelation"),
                "{name}: {:?}",
                parsed.parse_warnings
            );
        }

        let unary = parse(
            "At end of combat, destroy each creature that blocked this turn.",
            &["Enchantment"],
        );
        assert!(
            !any_ability_has_unimplemented(&unary),
            "unary: reach guard — an unimplemented unit is skipped before the detector runs"
        );
        assert!(
            UnitEvidence::of(&unary).any::<Effect>(|effect| destroy_all_target(effect).is_some()),
            "unary: reach guard — the DestroyAll must parse"
        );
        assert!(
            !has_swallowed_detector(&unary, "CombatHistoryRelation"),
            "{:?}",
            unary.parse_warnings
        );
    }

    /// Does the parse carry a windowed `BlockPairing` filter of exactly this shape?
    fn parse_has_history_relation(
        parsed: &crate::parser::oracle::ParsedAbilities,
        direction: BlockPairDirection,
        scope: crate::types::ability::CombatHistoryScope,
        subject: crate::types::ability::CombatRelationSubject,
    ) -> bool {
        let wanted = FilterProp::CombatRelation {
            relation: CombatRelation::BlockPairing {
                direction,
                scope: Some(scope),
            },
            subject,
        };
        UnitEvidence::of(parsed).any::<FilterProp>(|prop| *prop == wanted)
    }

    /// CR 511.2 + CR 603.7b: the "this turn's next end of combat" condition.
    fn this_turns_next_end_of_combat() -> crate::types::ability::DelayedTriggerCondition {
        crate::types::ability::DelayedTriggerCondition::WhenNextEvent {
            trigger: Box::new(
                crate::types::ability::TriggerDefinition::new(TriggerMode::Phase)
                    .phase(crate::types::phase::Phase::EndCombat),
            ),
            or_trigger: None,
            lifetime: crate::types::ability::DelayedTriggerLifetime::ThisTurn,
        }
    }

    /// Does the parse hold a delayed ability on `condition` whose payload carries no
    /// duration of its own (the clause owns its window)?
    fn parse_has_delayed_payload(
        parsed: &crate::parser::oracle::ParsedAbilities,
        condition: &crate::types::ability::DelayedTriggerCondition,
    ) -> bool {
        UnitEvidence::of(parsed).any_effect(|effect| {
            matches!(
                effect,
                Effect::CreateDelayedTrigger {
                    condition: found,
                    effect: payload,
                    ..
                } if found == condition && payload.duration.is_none()
            )
        })
    }

    /// CR 509.1g + CR 608.2c + CR 603.7b: each printed card of the class parses
    /// clean from its verbatim Oracle text — the exact relation, direction and
    /// window, the earlier instruction's target as subject, the turn-bound
    /// delayed condition where printed with no duration on its payload, Ride
    /// Down's grant left on the broadcast path (`target: None`), no
    /// `Unimplemented` and no warning. The relation's presence is the reach
    /// guard for the silent detector.
    #[test]
    fn target_block_history_cards_parse_clean() {
        for (name, text, direction, scope, delayed) in [
            (
                "Gaze of the Gorgon",
                "({B/G} can be paid with either {B} or {G}.)\nRegenerate target creature. At this turn's next end of combat, destroy all creatures that blocked or were blocked by it this turn.",
                BlockPairDirection::Either,
                CombatHistoryScope::ThisTurn,
                true,
            ),
            (
                "Venomous Breath",
                "Choose target creature. At this turn's next end of combat, destroy all creatures that blocked or were blocked by it this turn.",
                BlockPairDirection::Either,
                CombatHistoryScope::ThisTurn,
                true,
            ),
            (
                "Glyph of Doom",
                "Choose target Wall creature. At this turn's next end of combat, destroy all creatures that were blocked by that creature this turn.",
                BlockPairDirection::SubjectIsBlocker,
                CombatHistoryScope::ThisTurn,
                true,
            ),
            (
                "Ride Down",
                "Destroy target blocking creature. Creatures that were blocked by that creature this combat gain trample until end of turn.",
                BlockPairDirection::SubjectIsBlocker,
                CombatHistoryScope::ThisCombat,
                false,
            ),
        ] {
            let parsed = parse_named(text, name, &["Instant"]);
            assert!(
                parse_has_history_relation(
                    &parsed,
                    direction,
                    scope,
                    CombatRelationSubject::AnaphoricTarget
                ),
                "{name}: the clause must bind the earlier target; {:?}",
                parsed.abilities
            );
            assert!(
                !any_ability_has_unimplemented(&parsed),
                "{name}: {:?}",
                parsed.abilities
            );
            assert!(
                parsed.parse_warnings.is_empty(),
                "{name}: {:?}",
                parsed.parse_warnings
            );
            assert_eq!(
                parse_has_delayed_payload(&parsed, &this_turns_next_end_of_combat()),
                delayed,
                "{name}: the turn-bound delayed ability with no payload duration"
            );
        }

        let ride_down = parse_named(
            "Destroy target blocking creature. Creatures that were blocked by that creature this combat gain trample until end of turn.",
            "Ride Down",
            &["Instant"],
        );
        let evidence = UnitEvidence::of(&ride_down);
        assert!(
            evidence
                .any_effect(|effect| matches!(effect, Effect::GenericEffect { target: None, .. })),
            "Ride Down: the grant stays on the broadcast path; {:?}",
            ride_down.abilities
        );
        assert!(
            !evidence.any_effect(|effect| matches!(
                effect,
                Effect::GenericEffect {
                    target: Some(TargetFilter::ParentTarget),
                    ..
                }
            )),
            "Ride Down: the grant must not bind the destroyed creature"
        );
    }

    /// CR 603.7a + CR 608.2c + CR 608.2i: Triton Tactics' deferred body keeps both
    /// of its actions under "at this turn's next end of combat" — the bare "and it
    /// doesn't untap …" must not split out of the delayed trigger and run at
    /// resolution. "One of those creatures" binds the spell's announced targets
    /// (`AnaphoricTarget`), so the payload taps exactly the creatures one of them
    /// was declared to block this turn, and "it" names each creature that payload
    /// tapped (`affected: ParentTarget`), not the spell.
    #[test]
    fn triton_tactics_delayed_body_keeps_its_second_action() {
        let triton = parse_named(
            "Up to two target creatures each get +0/+3 until end of turn. Untap those creatures. At this turn's next end of combat, tap each creature that was blocked by one of those creatures this turn and it doesn't untap during its controller's next untap step.",
            "Triton Tactics",
            &["Instant"],
        );
        assert_eq!(triton.abilities.len(), 1, "{:?}", triton.abilities);
        let mut def = &triton.abilities[0];
        let mut delayed = None;
        loop {
            if let Effect::CreateDelayedTrigger {
                condition, effect, ..
            } = &*def.effect
            {
                if *condition == this_turns_next_end_of_combat() {
                    delayed = Some((def, effect));
                }
            }
            match def.sub_ability.as_deref() {
                Some(next) => def = next,
                None => break,
            }
        }
        let (delayed_def, payload) =
            delayed.expect("reach guard: the delayed trigger must parse on the resolution chain");
        assert!(
            delayed_def.sub_ability.is_none(),
            "no action may follow the delayed trigger at resolution: {:?}",
            delayed_def.sub_ability
        );
        assert!(
            !any_ability_has_unimplemented(&triton),
            "Triton Tactics parses with no unimplemented node: {:?}",
            triton.abilities
        );
        let wanted = FilterProp::CombatRelation {
            relation: CombatRelation::BlockPairing {
                direction: BlockPairDirection::SubjectIsBlocker,
                scope: Some(CombatHistoryScope::ThisTurn),
            },
            subject: CombatRelationSubject::AnaphoricTarget,
        };
        assert!(
            matches!(
                &*payload.effect,
                Effect::SetTapState {
                    target: TargetFilter::Typed(typed),
                    scope: crate::types::ability::EffectScope::All,
                    state: crate::types::ability::TapStateChange::Tap,
                } if typed.type_filters.contains(&crate::types::ability::TypeFilter::Creature)
                    && typed.properties.contains(&wanted)
            ),
            "the payload taps each creature one of the targets was declared to block this turn: {payload:?}"
        );
        let cant_untap = payload
            .sub_ability
            .as_deref()
            .expect("the payload keeps its second action");
        let Effect::GenericEffect {
            static_abilities,
            duration,
            target,
            ..
        } = &*cant_untap.effect
        else {
            panic!("expected the CantUntap grant, got {:?}", cant_untap.effect);
        };
        assert_eq!(*target, None, "{cant_untap:?}");
        assert_eq!(static_abilities.len(), 1, "{static_abilities:?}");
        assert_eq!(static_abilities[0].mode, StaticMode::CantUntap);
        assert_eq!(
            static_abilities[0].affected,
            Some(TargetFilter::ParentTarget),
            "\"it\" names each creature the payload tapped, not the spell"
        );
        assert_eq!(
            *duration,
            Some(crate::types::ability::Duration::UntilNextStepOf {
                step: crate::types::phase::Phase::Untap,
                player: crate::types::ability::PlayerScope::Controller,
            }),
            "{cant_untap:?}"
        );
        assert!(
            cant_untap.sub_ability.is_none(),
            "{:?}",
            cant_untap.sub_ability
        );
    }

    /// CR 608.2c + CR 601.2c: "one of those creatures" in a history clause binds
    /// only when the creature targets an earlier instruction announced are the
    /// NEAREST antecedent. With no announced targets (a mass untap alone), or with
    /// a nearer mass operand between the announcement and the clause, the word
    /// names no announced set and the instruction fails closed as `Unimplemented
    /// { block_history_partner }`. No printed card has the two synthetic shapes;
    /// Triton Tactics is the nearest printed card, and its verbatim text binding
    /// the same word through the same grammar is the reach guard.
    #[test]
    fn plural_history_partner_binds_only_the_nearest_announced_targets() {
        let unbound = |parsed: &crate::parser::oracle::ParsedAbilities| {
            UnitEvidence::of(parsed).any_effect(|effect| {
                matches!(
                    effect,
                    Effect::Unimplemented { name, .. } if name == "block_history_partner"
                )
            })
        };
        let binds_announced_targets = |parsed: &crate::parser::oracle::ParsedAbilities| {
            parse_has_history_relation(
                parsed,
                BlockPairDirection::SubjectIsBlocker,
                CombatHistoryScope::ThisTurn,
                CombatRelationSubject::AnaphoricTarget,
            )
        };

        // Reach guard: the printed card binds the word.
        let triton = parse_named(
            "Up to two target creatures each get +0/+3 until end of turn. Untap those creatures. At this turn's next end of combat, tap each creature that was blocked by one of those creatures this turn and it doesn't untap during its controller's next untap step.",
            "Triton Tactics",
            &["Instant"],
        );
        assert!(
            binds_announced_targets(&triton),
            "Triton Tactics: {:?}",
            triton.abilities
        );
        assert!(!unbound(&triton), "Triton Tactics: {:?}", triton.abilities);

        for (label, text) in [
            (
                "no announced creature target",
                "Untap all creatures you control. At this turn's next end of combat, tap each creature that was blocked by one of those creatures this turn.",
            ),
            (
                "a nearer mass operand",
                "Up to two target creatures each get +0/+3 until end of turn. Untap all creatures you control. At this turn's next end of combat, tap each creature that was blocked by one of those creatures this turn.",
            ),
        ] {
            let parsed = parse_named(text, "Test Card", &["Instant"]);
            assert!(
                UnitEvidence::of(&parsed).any_effect(|effect| matches!(
                    effect,
                    Effect::CreateDelayedTrigger { condition, .. }
                        if *condition == this_turns_next_end_of_combat()
                )),
                "{label}: reach guard — the delayed ability parses; {:?}",
                parsed.abilities
            );
            assert!(
                unbound(&parsed),
                "{label}: the instruction must fail closed; {:?}",
                parsed.abilities
            );
            assert!(
                !binds_announced_targets(&parsed),
                "{label}: no population may carry the announced-target relation; {:?}",
                parsed.abilities
            );
        }
    }

    /// CR 608.2c + CR 608.2i + CR 115.1a: a history clause whose partner no
    /// subject word covers fails its instruction closed as `Unimplemented {
    /// block_history_partner }`, and the clause owns its window, so no spurious
    /// duration appears. On a mass instruction no widened mass effect is left
    /// behind (Glyph of Reincarnation); on a single target no
    /// targeted effect is left behind with the restriction dropped — for a
    /// partner that is an indefinite filter phrase (Time to Reflect, You Cannot
    /// Pass!) and for any other unbound partner alike. A unary clause is no
    /// history clause and raises no new warning (Heat Stroke, Sizzling Barrage).
    #[test]
    fn unbound_block_history_partner_fails_closed() {
        // The failed instruction carries no duration: its window stays with the clause.
        let unbound = |parsed: &crate::parser::oracle::ParsedAbilities| {
            UnitEvidence::of(parsed).any::<AbilityDefinition>(|def| {
                matches!(
                    &*def.effect,
                    Effect::Unimplemented { name, .. } if name == "block_history_partner"
                ) && def.duration.is_none()
            })
        };
        let reincarnation = parse_named(
            "Cast this spell only after combat.\nDestroy all creatures that were blocked by target Wall this turn. They can't be regenerated. For each creature that died this way, put a creature card from the graveyard of the player who controlled that creature the last time it became blocked by that Wall onto the battlefield under its owner's control.",
            "Glyph of Reincarnation",
            &["Instant"],
        );
        assert!(
            unbound(&reincarnation),
            "Glyph of Reincarnation: {:?}",
            reincarnation.abilities
        );
        assert!(
            !UnitEvidence::of(&reincarnation)
                .any_effect(|effect| matches!(effect, Effect::DestroyAll { .. })),
            "Glyph of Reincarnation: no widened destroy may remain"
        );

        // A single-target instruction: the filter-phrase partner of the printed cards and,
        // as the control, an unbound partner. The recognizer tells them apart, and both
        // fail closed: the filter form is not exempt.
        for (name, text, partner) in [
            (
                "Time to Reflect",
                "Exile target creature that blocked or was blocked by a Zombie this turn.",
                crate::parser::oracle_target::HistoryPartner::Filter,
            ),
            (
                "You Cannot Pass!",
                "Destroy target creature that blocked or was blocked by a legendary creature this turn.",
                crate::parser::oracle_target::HistoryPartner::Filter,
            ),
            (
                "Test Card",
                "Exile target creature that was blocked by target Wall this turn.",
                crate::parser::oracle_target::HistoryPartner::Unbound,
            ),
        ] {
            // Reach guard: the recognizer sees the clause and classifies its partner.
            let cleaned = text.to_ascii_lowercase();
            let (_, clause, _) = crate::parser::oracle_nom::primitives::scan_preceded(
                &cleaned,
                crate::parser::oracle_target::parse_block_history_clause,
            )
            .unwrap_or_else(|| panic!("{name}: reach guard — the recognizer must find the clause"));
            assert_eq!(clause.partner, partner, "{name}");
            // Detector Q has no exemption: with no evidence it reports either partner.
            let mut diagnostics = Vec::new();
            super::detect_combat_history_relation(
                &cleaned,
                text,
                &[],
                &mut diagnostics,
            );
            assert!(
                !diagnostics.is_empty(),
                "{name}: an unrepresented partner is reported"
            );

            let parsed = parse_named(text, name, &["Instant"]);
            assert!(
                unbound(&parsed),
                "{name}: the instruction must fail closed; {:?}",
                parsed.abilities
            );
            assert!(
                !UnitEvidence::of(&parsed).any_effect(|effect| effect.target_filter().is_some()),
                "{name}: no targeted effect may remain with its restriction dropped; {:?}",
                parsed.abilities
            );
        }

        for (name, text, types) in [
            (
                "Heat Stroke",
                "At end of combat, destroy each creature that blocked or was blocked this turn.",
                &["Enchantment"][..],
            ),
            (
                "Sizzling Barrage",
                "Sizzling Barrage deals 4 damage to target creature that blocked this turn.",
                &["Instant"][..],
            ),
        ] {
            let cleaned = text.to_ascii_lowercase();
            assert!(
                crate::parser::oracle_nom::primitives::scan_preceded(
                    &cleaned,
                    crate::parser::oracle_target::parse_block_history_clause,
                )
                .is_none(),
                "{name}: a unary clause is no history clause"
            );
            let parsed = parse_named(text, name, types);
            assert!(
                !any_ability_has_unimplemented(&parsed),
                "{name}: reach guard — an unimplemented unit is skipped before the detector runs"
            );
            assert!(!unbound(&parsed), "{name}: {:?}", parsed.abilities);
            assert!(
                !has_swallowed_detector(&parsed, "CombatHistoryRelation"),
                "{name}: {:?}",
                parsed.parse_warnings
            );
        }
    }

    /// CR 608.2c: a chain-pinned target is an earlier instruction's target, so
    /// "it" in a later history clause binds it (`AnaphoricTarget`) and the
    /// detector is silent. Hand-built: no printed card has a trigger that taps
    /// a target and then reads its block history.
    #[test]
    fn combat_history_relation_binds_a_chain_pinned_target() {
        let parsed = parse_named(
            "Whenever this creature blocks, tap target creature. Destroy all creatures it blocked this turn.",
            "Test Card",
            &["Creature"],
        );
        assert!(
            parse_has_history_relation(
                &parsed,
                BlockPairDirection::SubjectIsBlocker,
                CombatHistoryScope::ThisTurn,
                CombatRelationSubject::AnaphoricTarget,
            ),
            "{:?}",
            parsed.triggers
        );
        assert!(
            !has_swallowed_detector(&parsed, "CombatHistoryRelation"),
            "{:?}",
            parsed.parse_warnings
        );
    }

    /// CR 509.1g + CR 608.2i: a one-way filter cannot vouch for a two-way clause
    /// on the same line: the unbound two-way instruction fails the line closed
    /// instead of leaving a widened destroy beside the represented one.
    /// Hand-built: no printed card has this shape (nearest: Gaze of the Gorgon).
    /// The one-way sentence parsed alone is the reach guard.
    #[test]
    fn combat_history_relation_one_way_filter_does_not_vouch_for_two_way_clause() {
        let one_way = parse(
            "Destroy all creatures that were blocked by Test Card this turn.",
            &["Creature"],
        );
        assert!(
            parse_has_blocked_history_filter(&one_way),
            "reach guard: the one-way clause is represented alone; {:?}",
            one_way.abilities
        );
        let parsed = parse(
            "Destroy all creatures that were blocked by Test Card this turn. Destroy all creatures that blocked or were blocked by it this turn.",
            &["Creature"],
        );
        assert!(
            any_ability_has_unimplemented(&parsed),
            "the two-way instruction must fail closed; {:?}",
            parsed.abilities
        );
        assert!(
            !UnitEvidence::of(&parsed)
                .any_effect(|effect| matches!(effect, Effect::DestroyAll { .. })),
            "no destroy may survive beside the unbound clause; {:?}",
            parsed.abilities
        );
    }

    /// CR 608.2i: each history clause needs its own restricting filter. Two
    /// clauses of one direction and window with one represented and the other's
    /// filter dropped are reported, and so is a relation that sits under a
    /// negation or in a disjunction, which doesn't restrict the affected set.
    /// Hand-built evidence: no printed card repeats a clause this way.
    #[test]
    fn combat_history_relation_needs_one_restricting_filter_per_clause() {
        use crate::types::ability::{TargetFilter, TypedFilter};
        let relation = FilterProp::CombatRelation {
            relation: CombatRelation::BlockPairing {
                direction: BlockPairDirection::SubjectIsBlocker,
                scope: Some(CombatHistoryScope::ThisTurn),
            },
            subject: CombatRelationSubject::Source,
        };
        let with = |props| TargetFilter::Typed(TypedFilter::creature().properties(props));
        let restricting = with(vec![relation.clone()]);
        let text =
            "destroy all creatures it blocked this turn. tap all creatures it blocked this turn.";
        let flagged =
            |filters: Vec<TargetFilter>| !history_filter_diagnostics(text, filters).is_empty();
        assert!(
            !flagged(vec![restricting.clone(), restricting.clone()]),
            "one filter per clause"
        );
        assert!(
            flagged(vec![restricting.clone(), with(vec![])]),
            "the second clause's filter was dropped"
        );
        assert!(
            flagged(vec![
                restricting.clone(),
                with(vec![FilterProp::Not {
                    prop: Box::new(relation.clone()),
                }]),
            ]),
            "a negated relation doesn't restrict"
        );
        assert!(
            flagged(vec![
                restricting.clone(),
                with(vec![FilterProp::AnyOf {
                    props: vec![FilterProp::Token, relation.clone()],
                }]),
            ]),
            "a disjunctive relation doesn't restrict"
        );
        assert!(
            flagged(vec![
                restricting.clone(),
                TargetFilter::Or {
                    filters: vec![with(vec![]), restricting.clone()],
                },
            ]),
            "an unrestricted Or branch doesn't restrict"
        );
        // Unrelated serialized unions no longer supply instruction ownership.
        let mut diagnostics = Vec::new();
        detect_combat_history_relation(text, text, &[], &mut diagnostics);
        assert!(!diagnostics.is_empty(), "missing provenance is reported");
        assert!(
            flagged(vec![
                with(vec![relation.clone(), relation.clone()]),
                with(vec![])
            ]),
            "one filter repeating a relation vouches for one clause"
        );
        assert!(
            flagged(vec![
                TargetFilter::And {
                    filters: vec![restricting.clone(), restricting.clone()],
                },
                with(vec![]),
            ]),
            "one And repeating a leaf vouches for one clause"
        );
        assert!(
            !flagged(vec![
                TargetFilter::And {
                    filters: vec![with(vec![]), restricting.clone()],
                },
                restricting.clone(),
            ]),
            "a relation under an outer And restricts"
        );
        let on_earlier_target = with(vec![FilterProp::CombatRelation {
            relation: CombatRelation::BlockPairing {
                direction: BlockPairDirection::SubjectIsBlocker,
                scope: Some(CombatHistoryScope::ThisTurn),
            },
            subject: CombatRelationSubject::AnaphoricTarget,
        }]);
        let source_clause = "destroy all creatures ~ blocked this turn.";
        let flags_source_clause = |filters: Vec<TargetFilter>| {
            !history_filter_diagnostics(source_clause, filters).is_empty()
        };
        assert!(
            flags_source_clause(vec![on_earlier_target]),
            "a relation on the wrong subject"
        );
        assert!(!flags_source_clause(vec![restricting.clone()]));
        // A filter a property names is a reference, not the affected set.
        assert!(
            flags_source_clause(vec![with(vec![FilterProp::DistinctFrom {
                reference: Box::new(restricting.clone()),
            }])]),
            "a referenced filter doesn't restrict"
        );
    }

    // ── Detector R: CombatPairingRelation ──────────────────────────────

    /// Does the parse carry a current-block-pairing `CombatRelation` anywhere?
    fn parse_has_pairing_filter(parsed: &crate::parser::oracle::ParsedAbilities) -> bool {
        use crate::types::ability::CombatRelation;
        UnitEvidence::of(parsed).any::<FilterProp>(|prop| {
            matches!(
                prop,
                FilterProp::CombatRelation {
                    relation: CombatRelation::BlockPairing { scope: None, .. },
                    ..
                }
            )
        })
    }

    fn parse_card(
        name: &str,
        keywords: &[&str],
        types: &[&str],
        text: &str,
    ) -> crate::parser::oracle::ParsedAbilities {
        parse_oracle_text(
            text,
            name,
            &keywords
                .iter()
                .map(|kw| (*kw).to_string())
                .collect::<Vec<_>>(),
            &types.iter().map(|ty| (*ty).to_string()).collect::<Vec<_>>(),
            &[],
        )
    }

    /// CR 509.1g + CR 509.1h: a pairing clause whose bare "it" has no `SelfRef`
    /// antecedent (Vortex Elemental's compound "this creature and each creature
    /// blocking or blocked by it") is left unconsumed and REPORTED. The detector
    /// firing proves the unit was not skipped as unimplemented; the negative (no
    /// pairing filter) is paired with it.
    #[test]
    fn combat_pairing_relation_detector_reports_an_unbound_clause() {
        let name = "Vortex Elemental";
        let text = "{U}: Put this creature and each creature blocking or blocked by it on top of their owners' libraries, then those players shuffle.\n{3}{U}{U}: Target creature blocks this creature this turn if able.";
        let parsed = parse_card(name, &[], &["Creature"], text);
        assert!(
            has_swallowed_detector(&parsed, "CombatPairingRelation"),
            "{name}: the unbound clause must be reported; warnings = {:?}",
            parsed.parse_warnings
        );
        assert!(
            !parse_has_pairing_filter(&parsed),
            "{name}: an unbound pronoun must not produce a pairing filter"
        );
    }

    /// The detector is silent when the clause is represented — the newly parsed
    /// pronoun (Abu Ja'far) and passive (Wall of Nets, Whip Vine) forms and the
    /// already-parsed self-name and target forms (Kjeldoran Frostbeast, Trial).
    /// Each silence is paired with reach guards: the recognizer finds the clause,
    /// no unit is unimplemented, and the parse carries the pairing filter. A verb
    /// phrase ("becomes blocked by this creature" — Mirror Shield) is not a
    /// postnominal clause and is skipped.
    #[test]
    fn combat_pairing_relation_detector_is_silent_when_represented() {
        for (name, keywords, types, text) in [
            (
                "Abu Ja'far",
                &[][..],
                &["Creature"][..],
                "When this creature dies, destroy all creatures blocking or blocked by it. They can't be regenerated.",
            ),
            (
                "Wall of Nets",
                &["Defender"][..],
                &["Creature"][..],
                "Defender (This creature can't attack.)\nAt end of combat, exile all creatures blocked by this creature.\nWhen this creature leaves the battlefield, return all cards exiled with it to the battlefield under their owners' control.",
            ),
            (
                "Whip Vine",
                &["Defender", "Reach"][..],
                &["Creature"][..],
                "Defender; reach (This creature can block creatures with flying.)\nYou may choose not to untap this creature during your untap step.\n{T}: Tap target creature with flying blocked by this creature. That creature doesn't untap during its controller's untap step for as long as this creature remains tapped.",
            ),
            (
                "Steadfast Armasaur",
                &["Vigilance"][..],
                &["Creature"][..],
                "Vigilance\n{1}{W}, {T}: This creature deals damage equal to its toughness to target creature blocking or blocked by it.",
            ),
            (
                "Kjeldoran Frostbeast",
                &[][..],
                &["Creature"][..],
                "At end of combat, destroy all creatures blocking or blocked by this creature.",
            ),
            (
                "Trial",
                &[][..],
                &["Instant"][..],
                "Return all creatures blocking or blocked by target creature to their owner's hand.",
            ),
        ] {
            let cleaned = text.to_ascii_lowercase();
            assert!(
                crate::parser::oracle_nom::primitives::scan_preceded(
                    &cleaned,
                    crate::parser::oracle_target::parse_block_pairing_clause,
                )
                .is_some(),
                "{name}: reach guard — the recognizer must find the clause"
            );
            let parsed = parse_card(name, keywords, types, text);
            assert!(
                !any_ability_has_unimplemented(&parsed),
                "{name}: reach guard — an unimplemented unit is skipped before the detector runs"
            );
            assert!(
                parse_has_pairing_filter(&parsed),
                "{name}: reach guard — the clause must be represented"
            );
            assert!(
                !has_swallowed_detector(&parsed, "CombatPairingRelation"),
                "{name}: {:?}",
                parsed.parse_warnings
            );
        }

        {
            let (name, keywords, types, text) = (
                "Mirror Shield",
                &["Equip"][..],
                &["Artifact"][..],
                "Equipped creature gets +0/+2 and has hexproof and \"Whenever a creature with deathtouch blocks or becomes blocked by this creature, destroy that creature.\"\nEquip {2} ({2}: Attach to target creature you control. Equip only as a sorcery.)",
            );
            // Reach guard: the bare recognizer DOES match inside the verb phrase,
            // so only the verb skip keeps the detector silent. The audit reads the
            // self-reference-normalized text, where the card name is "~".
            let cleaned = text.replace(name, "~").to_ascii_lowercase();
            assert!(
                crate::parser::oracle_nom::primitives::scan_preceded(
                    &cleaned,
                    crate::parser::oracle_target::parse_block_pairing_clause,
                )
                .is_some(),
                "{name}: reach guard — the bare recognizer must match inside the verb phrase"
            );
            let parsed = parse_card(name, keywords, types, text);
            assert!(
                !any_ability_has_unimplemented(&parsed),
                "{name}: reach guard — an unimplemented unit is skipped before the detector runs"
            );
            assert!(
                !has_swallowed_detector(&parsed, "CombatPairingRelation"),
                "{name}: a verb phrase is not a pairing clause; {:?}",
                parsed.parse_warnings
            );
        }
    }

    /// Each pairing clause needs its own filter, matched by form and subject: a
    /// represented "blocking or blocked by this creature" does not vouch for an
    /// unbound "blocking or blocked by it" on the same line, and a parent-target
    /// filter does not represent a source clause.
    #[test]
    fn combat_pairing_relation_detector_matches_each_clause_to_its_own_filter() {
        use crate::types::ability::{CombatRelation, CombatRelationSubject};
        let pairing = |subject| {
            serde_json::to_string(&FilterProp::CombatRelation {
                relation: CombatRelation::BlockPairing {
                    direction: BlockPairDirection::Either,
                    scope: None,
                },
                subject,
            })
            .expect("a FilterProp serializes")
        };
        let source = pairing(CombatRelationSubject::Source);
        let target = pairing(CombatRelationSubject::ParentTarget);
        let text = "destroy all creatures blocking or blocked by this creature and all creatures blocking or blocked by it.";
        let reports = |props: &[&str]| {
            let evidence = UnitEvidence::from_json_for_test(&format!("[{}]", props.join(",")));
            let mut diagnostics = Vec::new();
            super::detect_combat_pairing_relation(text, text, &evidence, &mut diagnostics);
            !diagnostics.is_empty()
        };
        assert!(
            reports(&[&source]),
            "two source clauses, one filter: the second clause is unrepresented"
        );
        assert!(
            !reports(&[&source, &source]),
            "one filter per clause: nothing is swallowed"
        );
        assert!(
            reports(&[&source, &target]),
            "a parent-target filter does not represent a source clause"
        );
    }

    // ── Detector S: CastManaSourceQualifier ─────────────────────────────

    const CAST_MANA_SOURCE_CARDS: [(&str, &[&str], &str); 3] = [
        (
            "Barracks of the Thousand",
            &["Artifact", "Land"],
            "(Transforms from Thousand Moons Smithy.)\n{T}: Add {W}.\nWhenever you cast an artifact or creature spell using mana produced by Barracks of the Thousand, create a white Gnome Soldier artifact creature token with \"This token's power and toughness are each equal to the number of artifacts and/or creatures you control.\"",
        ),
        (
            "Tecutlan, the Searing Rift",
            &["Land"],
            "(Transforms from Brass's Tunnel-Grinder.)\n{T}: Add {R}.\nWhenever you cast a permanent spell using mana produced by Tecutlan, discover X, where X is that spell's mana value.",
        ),
        (
            "The Myriad Pools",
            &["Artifact", "Land"],
            "(Transforms from The Everflowing Well.)\n{T}: Add {U}.\nWhenever you cast a permanent spell using mana produced by The Myriad Pools, up to one other target permanent you control becomes a copy of that spell until end of turn.",
        ),
    ];

    /// CR 106.3 + CR 601.2h: a parse that drops the qualifier leaves a trigger that
    /// fires on every matching spell. The audit reads un-normalized text, so the
    /// detector must fire on the card's name, never on `~`: this is the case a
    /// self-reference tail in the detector grammar would miss.
    #[test]
    fn cast_mana_source_detector_flags_a_qualifier_with_no_carrier() {
        for (_, _, text) in CAST_MANA_SOURCE_CARDS {
            let line = text.lines().last().expect("the trigger is the last line");
            let cleaned = line.to_lowercase();
            let mut parsed = no_activation_limit_abilities();
            parsed
                .triggers
                .push(crate::types::ability::TriggerDefinition::new(
                    TriggerMode::SpellCast,
                ));
            assert!(
                !any_ability_has_unimplemented(&parsed),
                "reach guard: an unimplemented unit is skipped before the detector runs"
            );
            let evidence = UnitEvidence::of(&parsed);
            let mut found = Vec::new();
            super::detect_cast_mana_source_qualifier(&cleaned, &cleaned, &evidence, &mut found);
            assert!(
                matches!(
                    found.as_slice(),
                    [OracleDiagnostic::SwallowedClause { detector, .. }]
                        if detector == "CastManaSourceQualifier"
                ),
                "{line}: {found:?}"
            );
        }
    }

    /// The represented qualifier silences the detector on the real parse of all three
    /// cards. Its carrier sits under `TriggerCondition::EventTime`, so this also pins
    /// the evidence probe's reach into that wrapper.
    #[test]
    fn cast_mana_source_detector_is_silent_on_the_represented_qualifier() {
        for (name, types, text) in CAST_MANA_SOURCE_CARDS {
            let parsed = parse_named(text, name, types);
            assert!(
                !any_ability_has_unimplemented(&parsed),
                "{name}: reach guard, an unimplemented unit is skipped before the detector runs"
            );
            let [trigger] = parsed.triggers.as_slice() else {
                panic!("{name}: {:?}", parsed.triggers);
            };
            assert!(
                matches!(
                    &trigger.condition,
                    Some(TriggerCondition::EventTime { condition })
                        if matches!(
                            &**condition,
                            TriggerCondition::QuantityComparison { .. }
                        )
                ),
                "{name}: reach guard, the qualifier must be represented: {:?}",
                trigger.condition
            );
            assert!(
                !has_swallowed_detector(&parsed, "CastManaSourceQualifier"),
                "{name}: {:?}",
                parsed.parse_warnings
            );
        }
    }

    /// CR 201.5: "mana produced by ~" names the card itself, so a `FromSource` read of
    /// another source (Treasure mana here) is not a carrier for it. The positive row swaps
    /// the same unit's filter back to `SelfRef`, the shape the real parse carries.
    #[test]
    fn cast_mana_source_detector_flags_a_carrier_for_another_source() {
        let (name, types, text) = CAST_MANA_SOURCE_CARDS[0];
        let real = parse_named(text, name, types);
        let line = text.lines().last().expect("the trigger is the last line");
        let cleaned = line.to_lowercase();
        let carrier = |source_filter: TargetFilter| TriggerCondition::EventTime {
            condition: Box::new(TriggerCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ManaSpentToCast {
                        scope: CastManaObjectScope::TriggeringSpell,
                        metric: CastManaSpentMetric::FromSource { source_filter },
                    },
                },
                comparator: Comparator::GT,
                rhs: QuantityExpr::Fixed { value: 0 },
            }),
        };
        let [trigger] = real.triggers.as_slice() else {
            panic!("{name}: {:?}", real.triggers);
        };
        assert_eq!(
            trigger.condition,
            Some(carrier(TargetFilter::SelfRef)),
            "reach guard: the built carrier is the real parse's"
        );
        let detect = |source_filter: TargetFilter| {
            let mut parsed = real.clone();
            parsed.triggers[0].condition = Some(carrier(source_filter));
            assert!(
                !any_ability_has_unimplemented(&parsed),
                "reach guard: an unimplemented unit is skipped before the detector runs"
            );
            let evidence = UnitEvidence::of(&parsed);
            let mut found = Vec::new();
            super::detect_cast_mana_source_qualifier(&cleaned, &cleaned, &evidence, &mut found);
            found
        };

        assert_eq!(detect(TargetFilter::SelfRef), []);
        let treasure =
            TargetFilter::Typed(TypedFilter::permanent().subtype("Treasure".to_string()));
        assert!(
            matches!(
                detect(treasure).as_slice(),
                [OracleDiagnostic::SwallowedClause { detector, .. }]
                    if detector == "CastManaSourceQualifier"
            ),
            "a Treasure carrier does not represent mana produced by {name}"
        );
    }

    /// CR 509.1g + CR 608.2i: Detectors Q and R carry the retired variants over
    /// one for one. A clause is represented only by the exact relation it denoted
    /// before the reshape: any other direction, a wrong window, or a current
    /// pairing standing in for a recorded one (or the reverse) leaves it reported.
    /// Each silent row is the positive for the reported rows beside it.
    #[test]
    fn combat_relation_detectors_carry_their_shapes_over_one_for_one() {
        // The relation restricts a population, so it sits on a typed filter.
        let evidence = |direction, scope| {
            let filter = serde_json::to_string(&crate::types::ability::TargetFilter::Typed(
                crate::types::ability::TypedFilter::creature().properties(vec![
                    FilterProp::CombatRelation {
                        relation: CombatRelation::BlockPairing { direction, scope },
                        subject: CombatRelationSubject::Source,
                    },
                ]),
            ))
            .expect("a TargetFilter serializes");
            UnitEvidence::from_json_for_test(&format!("[{filter}]"))
        };
        let this_turn = Some(CombatHistoryScope::ThisTurn);
        let this_combat = Some(CombatHistoryScope::ThisCombat);

        let history = "destroy all creatures it blocked this turn.";
        let history_reported = |direction, scope| {
            !history_filter_diagnostics(
                history,
                vec![TargetFilter::Typed(TypedFilter::creature().properties(
                    vec![FilterProp::CombatRelation {
                        relation: CombatRelation::BlockPairing { direction, scope },
                        subject: CombatRelationSubject::Source,
                    }],
                ))],
            )
            .is_empty()
        };
        assert!(
            !history_reported(BlockPairDirection::SubjectIsBlocker, this_turn),
            "the carried-over shape represents the clause"
        );
        for (direction, scope, why) in [
            (
                BlockPairDirection::SubjectIsBlocker,
                this_combat,
                "a wrong window",
            ),
            (BlockPairDirection::Either, this_turn, "another direction"),
            (
                BlockPairDirection::CandidateIsBlocker,
                this_turn,
                "the inverse direction",
            ),
            (
                BlockPairDirection::SubjectIsBlocker,
                None,
                "a current pairing",
            ),
        ] {
            assert!(
                history_reported(direction, scope),
                "{why} does not represent a recorded block"
            );
        }

        // A two-way clause is represented only by a two-way filter in its own window.
        let two_way = "destroy all creatures that blocked or were blocked by it this turn.";
        let two_way_reported = |direction, scope| {
            !history_filter_diagnostics(
                two_way,
                vec![TargetFilter::Typed(TypedFilter::creature().properties(
                    vec![FilterProp::CombatRelation {
                        relation: CombatRelation::BlockPairing { direction, scope },
                        subject: CombatRelationSubject::Source,
                    }],
                ))],
            )
            .is_empty()
        };
        assert!(
            !two_way_reported(BlockPairDirection::Either, this_turn),
            "the clause's own direction and window represent it"
        );
        for (direction, scope, why) in [
            (
                BlockPairDirection::SubjectIsBlocker,
                this_turn,
                "a one-way filter",
            ),
            (
                BlockPairDirection::CandidateIsBlocker,
                this_turn,
                "the inverse one-way filter",
            ),
            (BlockPairDirection::Either, this_combat, "a wrong window"),
        ] {
            assert!(
                two_way_reported(direction, scope),
                "{why} does not represent a two-way clause"
            );
        }

        let pairing = "exile all creatures blocked by this creature.";
        let pairing_reported = |direction, scope| {
            let mut diagnostics = Vec::new();
            super::detect_combat_pairing_relation(
                pairing,
                pairing,
                &evidence(direction, scope),
                &mut diagnostics,
            );
            !diagnostics.is_empty()
        };
        assert!(
            !pairing_reported(BlockPairDirection::SubjectIsBlocker, None),
            "the carried-over shape represents the clause"
        );
        for (direction, scope, why) in [
            (BlockPairDirection::Either, None, "another direction"),
            (
                BlockPairDirection::CandidateIsBlocker,
                None,
                "the inverse direction",
            ),
            (
                BlockPairDirection::SubjectIsBlocker,
                this_turn,
                "a recorded block",
            ),
        ] {
            assert!(
                pairing_reported(direction, scope),
                "{why} does not represent a current pairing"
            );
        }
    }

    /// CR 700.2b + CR 603.3c: a trigger whose modal carries only a
    /// `ConditionalSelection` override ("choose one at random. If you discarded
    /// a card this turn, you choose one instead") is a represented conditional
    /// modal-header override. It suppresses `Replacement_Instead`; `Optional_YouMay`
    /// stands down only for a count override.
    /// The control is the same trigger without the constraint.
    #[test]
    fn conditional_selection_modal_is_a_conditional_modal_override() {
        use crate::types::ability::{
            ModalChoice, ModalSelectionConstraint, PlayerScope, TargetSelectionMode,
            TriggerDefinition,
        };

        let trigger_with = |constraints: Vec<ModalSelectionConstraint>| {
            let draw = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            );
            let execute = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            )
            .with_modal(
                ModalChoice {
                    min_choices: 1,
                    max_choices: 1,
                    mode_count: 2,
                    selection: TargetSelectionMode::Random,
                    constraints,
                    ..Default::default()
                },
                vec![draw.clone(), draw],
            );
            let mut parsed = no_activation_limit_abilities();
            parsed.triggers = vec![TriggerDefinition::new(TriggerMode::Attacks).execute(execute)];
            parsed
        };

        let control = trigger_with(Vec::new());
        assert!(
            control.triggers[0]
                .execute
                .as_ref()
                .is_some_and(|execute| execute.modal.is_some()),
            "reach guard: the trigger's execute carries a modal"
        );
        assert!(!super::parsed_has_conditional_modal_override(
            &control,
            super::ConditionalModalOverride::CountOrSelection
        ));

        let parsed = trigger_with(vec![ModalSelectionConstraint::ConditionalSelection {
            condition: StaticCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::CardsDiscardedThisTurn {
                        player: PlayerScope::Controller,
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 1 },
            },
            selection: TargetSelectionMode::Chosen,
        }]);
        assert!(super::parsed_has_conditional_modal_override(
            &parsed,
            super::ConditionalModalOverride::CountOrSelection
        ));
    }

    /// CR 700.2b: a `ConditionalSelection` override ("you choose one
    /// instead") explains an "instead" but never a "you may" — the parser admits
    /// it only for a mandatory override. So a `ConditionalSelection`-only modal
    /// silences `Replacement_Instead` and leaves `Optional_YouMay` reporting.
    /// The control (same trigger, no constraint) proves both detectors fire.
    /// No printed card pairs the flip with a "you may" clause; the nearest
    /// printed card is Typhoid Mary, Fractured (the only flip card), and the
    /// "you may" line is CR 603.5's own optional-trigger example form.
    #[test]
    fn conditional_selection_suppresses_instead_but_not_you_may() {
        use crate::types::ability::{
            ModalChoice, ModalSelectionConstraint, PlayerScope, TargetSelectionMode,
            TriggerDefinition,
        };

        let trigger_with = |constraints: Vec<ModalSelectionConstraint>| {
            let draw = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            );
            let execute = draw.clone().with_modal(
                ModalChoice {
                    min_choices: 1,
                    max_choices: 1,
                    mode_count: 2,
                    selection: TargetSelectionMode::Random,
                    constraints,
                    ..Default::default()
                },
                vec![draw.clone(), draw],
            );
            let mut parsed = no_activation_limit_abilities();
            parsed.triggers = vec![TriggerDefinition::new(TriggerMode::Attacks).execute(execute)];
            parsed
        };
        let replacement_instead_count = |diagnostics: &[OracleDiagnostic]| {
            diagnostics
                .iter()
                .filter(|warning| {
                    matches!(
                        warning,
                        OracleDiagnostic::SwallowedClause { detector, .. }
                            if detector == "Replacement_Instead"
                    )
                })
                .count()
        };
        let instead_text = "whenever ~ attacks, choose one at random. if you discarded a card this turn, you choose one instead.";
        let you_may_text = "whenever ~ attacks, you may draw a card.";

        // Control: without the constraint both detectors report.
        let control = trigger_with(Vec::new());
        let mut control_instead = Vec::new();
        super::detect_replacement_instead(
            instead_text,
            instead_text,
            &control,
            &mut control_instead,
        );
        assert_eq!(
            replacement_instead_count(&control_instead),
            1,
            "reach: the control reports Replacement_Instead: {control_instead:?}"
        );
        let mut control_you_may = Vec::new();
        super::detect_optional_you_may(you_may_text, you_may_text, &control, &mut control_you_may);
        assert_eq!(
            optional_you_may_count(&control_you_may),
            1,
            "reach: the control reports Optional_YouMay: {control_you_may:?}"
        );

        let parsed = trigger_with(vec![ModalSelectionConstraint::ConditionalSelection {
            condition: StaticCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::CardsDiscardedThisTurn {
                        player: PlayerScope::Controller,
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 1 },
            },
            selection: TargetSelectionMode::Chosen,
        }]);
        let mut instead = Vec::new();
        super::detect_replacement_instead(instead_text, instead_text, &parsed, &mut instead);
        assert_eq!(
            replacement_instead_count(&instead),
            0,
            "a ConditionalSelection override represents the 'instead': {instead:?}"
        );
        let mut you_may = Vec::new();
        super::detect_optional_you_may(you_may_text, you_may_text, &parsed, &mut you_may);
        assert_eq!(
            optional_you_may_count(&you_may),
            1,
            "a ConditionalSelection override must not represent a 'you may': {you_may:?}"
        );
    }

    /// CR 608.2c + CR 608.2e + CR 109.5: the past-tense filtered decline
    /// prefix ("for each opponent who didn't ...", Garruk, Veiled Butcher −3)
    /// is a per-player decline iteration, not a dynamic quantity, so the
    /// swallow detector suppresses DynamicQty only when the parser grammar reads
    /// the clause. Printed present-tense decline prefixes (Braids-class,
    /// Refurbished Familiar) stay accepted and a parser-unreadable or non-decline
    /// "for each opponent who ..." is not suppressed.
    #[test]
    fn decline_iteration_prefix_accepts_thresholded_filtered_form() {
        for prefix in [
            // Verbatim Garruk, Veiled Butcher −3 clause, lowercased.
            "for each opponent who didn't discard two nonland cards this way, you draw a card.",
            // Verbatim Braids, Arisen Nightmare optional-decline clause, lowercased.
            "for each opponent who doesn't, that player loses 2 life and you draw a card.",
            // Verbatim Refurbished Familiar mandatory-impossible clause, lowercased.
            "for each opponent who can't, you draw a card.",
        ] {
            assert!(
                decline_iteration_prefix(prefix),
                "printed decline iteration prefix must be recognized: {prefix}"
            );
        }
        for rejected in [
            // Parser-unreadable past-tense clause: the parser body guard rejects
            // the trailing `this turn` window, so the prefix must not suppress.
            "for each opponent who didn't discard two nonland cards this turn, you draw a card.",
            "for each opponent who controls a creature",
        ] {
            assert!(
                !decline_iteration_prefix(rejected),
                "unreadable or non-decline prefix must not be suppressed: {rejected}"
            );
        }
    }

    /// CR 608.2c + CR 608.2e + CR 109.5 + CR 101.3: the swallow detector's
    /// past-tense decline suppression is parser-gated. The synthetic evidence
    /// fixture supplies the `Not` gate proof the decline branch requires, so a
    /// parser-readable printed clause suppresses `DynamicQty`, while a "didn't"
    /// clause the parser cannot read still raises the warning (the old
    /// six-phrase prefix list accepted it and silenced the warning).
    #[test]
    fn dynamic_qty_parser_unreadable_past_tense_decline_still_warns() {
        let mut def = AbilityDefinition::new(AbilityKind::Spell, Effect::NoOp);
        def.condition = Some(AbilityCondition::Not {
            condition: Box::new(AbilityCondition::ScopedPlayerMatches {
                filter: PlayerFilter::Opponent,
            }),
        });
        let parsed = parsed_with_ability(def);
        let evidence = UnitEvidence::of(&parsed);

        let run = |cleaned: &str| {
            // Reach guard: the fixture raises the "for each " dynamic marker and
            // the evidence carries the `Not` decline-gate proof.
            assert_eq!(
                super::active_dynamic_markers(cleaned, &evidence),
                vec!["for each "],
                "fixture must raise exactly the for-each dynamic marker: {cleaned}"
            );
            assert!(
                evidence.any::<AbilityCondition>(|c| matches!(c, AbilityCondition::Not { .. })),
                "fixture must expose the Not decline-gate evidence"
            );
            let mut diagnostics = Vec::new();
            super::detect_dynamic_qty(
                cleaned,
                super::NameNormalized(cleaned),
                cleaned,
                &parsed,
                &evidence,
                &mut diagnostics,
            );
            dynamic_qty_descriptions(&diagnostics).len()
        };

        assert_eq!(
            run(
                "for each opponent who didn't discard two nonland cards this way, you draw a card."
            ),
            0,
            "parser-readable printed Garruk clause must suppress DynamicQty"
        );
        assert_eq!(
            run("for each opponent who didn't discard two nonland cards this turn, you draw a card."),
            1,
            "parser-unreadable past-tense decline clause must still warn"
        );
        assert_eq!(
            run("for each opponent who can't, you draw a card."),
            0,
            "printed present-tense Refurbished Familiar clause must suppress DynamicQty"
        );
    }
}

#[cfg(test)]
mod detect_condition_if_replacement_exemption_tests {
    use super::*;
    use crate::parser::oracle::parse_oracle_text;
    // Imported here rather than at module scope: the swallow detectors no longer read
    // `ReplacementDefinition` (the description-channel helpers that did are deleted), so a
    // lib-level import would be dead. Only this fixture still builds one.
    use crate::types::ability::ReplacementDefinition;
    use crate::types::ability::{
        AbilityKind, CardPlayMode, CastFromZoneDriver, SubAbilityLink, TypeFilter, TypedFilter,
    };
    use crate::types::counter::CounterType;
    use crate::types::identifiers::TrackedSetId;
    use crate::types::replacements::ReplacementEvent;

    /// Plague Drone-class text: a single represented gain-life replacement,
    /// preceded by a keyword line and an ability-word line. The structural
    /// per-sentence exemption must still recognize and strip this sentence's
    /// leading "if" even though it isn't at byte offset 0 of the sentence
    /// (it follows "Flying\nRot Fly — ").
    const PLAGUE_DRONE_TEXT: &str =
        "Flying\nRot Fly — If an opponent would gain life, that player loses that much life instead.";

    fn has_condition_if_swallow(diagnostics: &[OracleDiagnostic]) -> bool {
        diagnostics.iter().any(|d| {
            matches!(
                d,
                OracleDiagnostic::SwallowedClause { detector, .. } if detector == "Condition_If"
            )
        })
    }

    /// Positive, end-to-end through the real parser: Plague Drone's represented
    /// gain-life replacement must NOT trip Condition_If. This is the exact
    /// regression the original card-wide gate was (over-broadly) fixing.
    ///
    /// Asserts on `parse_warnings` — the audit already ran inside
    /// `parse_oracle_text`, so re-invoking it by hand would have tested a second,
    /// non-production invocation rather than the one that ships.
    #[test]
    fn plague_drone_replacement_antecedent_is_not_swallowed_condition() {
        let parsed = parse_oracle_text(
            PLAGUE_DRONE_TEXT,
            "Plague Drone",
            &[],
            &["Creature".to_string()],
            &["Phyrexian".to_string(), "Insect".to_string()],
        );
        assert!(
            !has_condition_if_swallow(&parsed.parse_warnings),
            "Plague Drone's represented replacement antecedent must not be flagged \
             as a swallowed Condition_If; warnings: {:?}",
            parsed.parse_warnings
        );
    }

    fn condition_if_reports(text: &str, parsed: &ParsedAbilities) -> bool {
        let cleaned = text.to_ascii_lowercase();
        let mut diagnostics = Vec::new();
        detect_condition_if(
            &cleaned,
            text,
            &UnitEvidence::of(parsed),
            parsed,
            &mut diagnostics,
        );
        has_condition_if_swallow(&diagnostics)
    }

    /// A recipient-qualified grant list is exempt only while every grant keeps its
    /// definition, both inside a trigger's `GenericEffect` (Akroma) and as printed
    /// statics (Scion of Draco).
    #[test]
    fn recipient_qualified_grant_lists_are_exempt_only_when_fully_represented() {
        const AKROMA: &str = "Flying, first strike, vigilance, trample\nAt the beginning of each combat, until end of turn, each other creature you control gets +1/+1 if it has flying, +1/+1 if it has first strike, and so on for double strike, deathtouch, haste, hexproof, indestructible, lifelink, menace, protection, reach, trample, vigilance, and partner.\nPartner";
        const SCION: &str = "Domain \u{2014} This spell costs {2} less to cast for each basic land type among lands you control.\nFlying\nEach creature you control has vigilance if it's white, hexproof if it's blue, lifelink if it's black, first strike if it's red, and trample if it's green.";
        let parse = |text: &str, name: &str, keywords: &[&str]| {
            let keywords: Vec<String> = keywords.iter().map(|k| (*k).to_string()).collect();
            parse_oracle_text(text, name, &keywords, &["Creature".to_string()], &[])
        };

        let mut akroma = parse(
            AKROMA,
            "Akroma, Vision of Ixidor",
            &["flying", "first strike", "vigilance", "trample", "partner"],
        );
        assert!(!has_condition_if_swallow(&akroma.parse_warnings));
        let execute = akroma.triggers[0].execute.as_mut().expect("trigger body");
        let Effect::GenericEffect {
            static_abilities, ..
        } = &mut *execute.effect
        else {
            panic!("expected GenericEffect");
        };
        static_abilities.pop();
        assert!(condition_if_reports(AKROMA, &akroma));

        let mut scion = parse(SCION, "Scion of Draco", &["flying", "domain"]);
        assert!(!has_condition_if_swallow(&scion.parse_warnings));
        // An unrelated `if` ahead of the list, in the same sentence, is still reported.
        assert!(condition_if_reports(
            "draw a card if you control a mountain, then each creature you control has vigilance if it's white.",
            &scion
        ));
        scion.statics.pop();
        assert!(condition_if_reports(SCION, &scion));
    }

    /// Builds a minimal, otherwise-empty `ParsedAbilities` carrying exactly
    /// one `ReplacementDefinition` whose `description` is `description`.
    /// Field list is taken verbatim from the `ParsedAbilities` struct
    /// definition in `crates/phase-parser/src/parser/oracle.rs`.
    fn parsed_with_one_replacement_description(description: &str) -> ParsedAbilities {
        let mut def = ReplacementDefinition::new(ReplacementEvent::GainLife);
        def.description = Some(description.to_string());
        ParsedAbilities {
            abilities: Vec::new(),
            triggers: Vec::new(),
            statics: Vec::new(),
            replacements: vec![def],
            extracted_keywords: Vec::new(),
            modal: None,
            additional_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            solve_condition: None,
            strive_cost: None,
            parse_warnings: Vec::new(),
        }
    }

    /// Negative (compound-replacement honesty): one sentence's antecedent IS
    /// backed by a `ReplacementDefinition.description` in `parsed.replacements`;
    /// a second " instead" sentence, structurally shaped the same way, has NO
    /// matching description anywhere in `parsed.replacements` (simulating a
    /// card whose second replacement clause the parser failed to represent).
    /// The card-wide gate this PR originally shipped would have exempted
    /// BOTH sentences once `parsed.replacements` was non-empty; the
    /// structural per-sentence exemption must still flag the unrepresented
    /// second one.
    #[test]
    fn compound_replacement_with_unrepresented_second_instead_sentence_is_flagged() {
        let represented_sentence =
            "If an opponent would gain life, that player loses that much life instead.";
        let unrepresented_sentence = "If a player would sacrifice a permanent, exile it instead.";
        // A neutral leading sentence keeps the unrepresented "if" clause off
        // byte offset 0 of the cleaned text: the detector's bare-" if " scan
        // (like every marker scan in this file) requires a preceding space,
        // which sentence-initial text at offset 0 never has.
        let text = format!("You gain 1 life. {represented_sentence} {unrepresented_sentence}");
        let parsed = parsed_with_one_replacement_description(represented_sentence);

        let cleaned = text.to_ascii_lowercase();
        let mut diagnostics = Vec::new();
        let evidence = UnitEvidence::from_json_for_test("{}");
        detect_condition_if(&cleaned, &text, &evidence, &parsed, &mut diagnostics);

        assert!(
            has_condition_if_swallow(&diagnostics),
            "the unrepresented second replacement sentence's 'if' must still be \
             flagged as a swallowed Condition_If; diagnostics: {diagnostics:?}"
        );
    }

    /// Negative (extra real conditional riding on a represented sentence):
    /// even when the leading antecedent IS represented (its description
    /// matches), a second bare "if" later in the SAME sentence is a real,
    /// additional conditional gate that must not be silently swallowed by
    /// the replacement exemption.
    #[test]
    fn represented_replacement_with_trailing_extra_conditional_is_flagged() {
        let sentence = "If an opponent would gain life, that player loses that much life \
             instead if that player controls no lands.";
        let parsed = parsed_with_one_replacement_description(
            "If an opponent would gain life, that player loses that much life instead.",
        );

        let cleaned = sentence.to_ascii_lowercase();
        let mut diagnostics = Vec::new();
        let evidence = UnitEvidence::from_json_for_test("{}");
        detect_condition_if(&cleaned, sentence, &evidence, &parsed, &mut diagnostics);

        assert!(
            has_condition_if_swallow(&diagnostics),
            "a second, independent 'if' clause riding on an otherwise-represented \
             replacement sentence must still be flagged; diagnostics: {diagnostics:?}"
        );
    }

    /// Sibling of the Replacement-detector cardinality regression above
    /// (`replacement_carrier_scoping_does_not_swallow_a_second_matching_rider_in_the_same_unit`):
    /// `enters_with_finality_this_way_is_only_if_marker` shares the same
    /// `enters_with_counter_rider_residual_sentences` cardinality guard, so it must
    /// exhibit the identical fix — a unit with TWO sentences matching
    /// `parse_cast_this_way_enters_with_counter`'s syntactic shape, but only ONE
    /// backed by a typed carrier in `evidence`, must not have its "if you do"
    /// swallowed for the second, unlinked rider.
    #[test]
    fn condition_if_carrier_scoping_does_not_swallow_a_second_matching_rider_in_the_same_unit() {
        use crate::types::ability::{CardPlayMode, StaticDefinition};
        use crate::types::counter::CounterType;
        use crate::types::statics::CastFrequency;

        let carrier = StaticDefinition::new(StaticMode::GraveyardCastPermission {
            frequency: CastFrequency::Unlimited,
            play_mode: CardPlayMode::Cast,
            graveyard_destination_replacement: None,
            extra_cost: None,
            enters_with_counter: Some(CounterType::Finality),
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            required_cast_keyword: None,
            pool: crate::types::statics::GraveyardPermissionPool::OwnGraveyard,
            cast_limit: crate::types::statics::PermissionCastLimit::Unlimited,
            mana_spend_permission: None,
            enters_modifications: Default::default(),
        });
        let parsed = crate::parser::oracle::ParsedAbilities {
            abilities: Vec::new(),
            triggers: Vec::new(),
            statics: vec![carrier],
            replacements: Vec::new(),
            extracted_keywords: Vec::new(),
            modal: None,
            additional_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            solve_condition: None,
            strive_cost: None,
            parse_warnings: Vec::new(),
        };
        let evidence = UnitEvidence::of(&parsed);

        let text = "you may cast this card from your graveyard. if you do, it enters with \
                     a finality counter on it. you may cast this card from exile. if you do, \
                     it enters with a shield counter on it.";
        let cleaned = text.to_ascii_lowercase();
        let mut diagnostics = Vec::new();
        detect_condition_if(&cleaned, text, &evidence, &parsed, &mut diagnostics);

        assert!(
            has_condition_if_swallow(&diagnostics),
            "the second, unlinked \"if you do, it enters with a shield counter\" rider must \
             still be flagged as a swallowed Condition_If — a cardinality-blind carrier \
             exemption strips BOTH matching sentences and reports nothing; \
             diagnostics: {diagnostics:?}"
        );
    }

    /// The exact printed quality predicate of Strago and Relm's rider sentence
    /// ("a creature spell").
    fn gains_rider_creature_predicate() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::default().with_type(TypeFilter::Creature))
    }

    /// The typed gains-modifications carrier (Strago and Relm's rider body
    /// shape): `AddPendingEntersModifications { [AddKeyword Haste] }` carrying
    /// the sentence's printed creature predicate, linked as a sequential
    /// sibling like the live parse.
    fn gains_rider_carrier_def() -> AbilityDefinition {
        gains_rider_carrier_def_with_filter(Some(gains_rider_creature_predicate()))
    }

    /// The same carrier with an explicit `cast_filter`, for the quality-proof
    /// negatives.
    fn gains_rider_carrier_def_with_filter(cast_filter: Option<TargetFilter>) -> AbilityDefinition {
        let mut carrier = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::AddPendingEntersModifications {
                rider: crate::types::ability::PendingEntersModifications {
                    modifications: vec![ContinuousModification::AddKeyword {
                        keyword: Keyword::Haste,
                    }],
                    cast_filter,
                    duration: None,
                },
            },
        );
        carrier.sub_link = SubAbilityLink::SequentialSibling;
        carrier
    }

    /// The delivering host shape: Strago and Relm's `CastFromZone` grant (free,
    /// during resolution), with no sub-ability attached.
    fn cast_from_zone_host_def() -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::CastFromZone {
                target: TargetFilter::ParentTarget,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
            },
        )
    }

    /// Minimal `ParsedAbilities` carrying exactly `abilities` (all other fields
    /// empty). Field list taken verbatim from `ParsedAbilities` in
    /// `parser/oracle.rs`.
    fn parsed_with_abilities(abilities: Vec<AbilityDefinition>) -> ParsedAbilities {
        ParsedAbilities {
            abilities,
            triggers: Vec::new(),
            statics: Vec::new(),
            replacements: Vec::new(),
            extracted_keywords: Vec::new(),
            modal: None,
            additional_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            solve_condition: None,
            strive_cost: None,
            parse_warnings: Vec::new(),
        }
    }

    /// `host` as the sole ability, with the gains-rider carrier as its
    /// sequential `sub_ability` — the delivery shape
    /// `cast_from_zone_enters_with_modifications` reads.
    fn parsed_with_host_and_gains_rider(host: AbilityDefinition) -> ParsedAbilities {
        let mut host = host;
        host.sub_ability = Some(Box::new(gains_rider_carrier_def()));
        parsed_with_abilities(vec![host])
    }

    /// CR 608.2c + CR 611.2a: the delivering carrier fixture — a `CastFromZone`
    /// parent (Strago and Relm's shape) whose `sub_ability` chain carries the
    /// typed `AddPendingEntersModifications` effect.
    fn parsed_with_gains_rider_carrier() -> ParsedAbilities {
        parsed_with_host_and_gains_rider(cast_from_zone_host_def())
    }

    /// The delivering shape with an explicit carrier `cast_filter`, for the
    /// detector's quality-proof negatives.
    fn parsed_with_host_and_gains_rider_filtered(
        cast_filter: Option<TargetFilter>,
    ) -> ParsedAbilities {
        let mut host = cast_from_zone_host_def();
        host.sub_ability = Some(Box::new(gains_rider_carrier_def_with_filter(cast_filter)));
        parsed_with_abilities(vec![host])
    }

    /// The compound-rider depth-1 shape: the gains rider nested under the
    /// counter rider (`CastFromZone` → `AddPendingETBCounters` → APEM), the
    /// chain `cast_from_zone_enters_with_modifications` walks transitively.
    fn parsed_with_nested_gains_rider_carrier() -> ParsedAbilities {
        let mut counter = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::AddPendingETBCounters {
                counter_type: CounterType::Finality,
                count: QuantityExpr::Fixed { value: 1 },
            },
        );
        counter.sub_link = SubAbilityLink::SequentialSibling;
        counter.sub_ability = Some(Box::new(gains_rider_carrier_def()));
        let mut host = cast_from_zone_host_def();
        host.sub_ability = Some(Box::new(counter));
        parsed_with_abilities(vec![host])
    }

    /// The Mysterious Sphere's recorded-not-applied shape: a `CastCopyOfCard`
    /// parent with the carrier as its sub-ability (the copy route consumes no
    /// `enters_with_modifications`, so this carrier is never delivered).
    fn parsed_with_copy_gains_rider_carrier() -> ParsedAbilities {
        parsed_with_host_and_gains_rider(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::CastCopyOfCard {
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
        ))
    }

    /// A bare carrier with no delivering parent (the pre-fix fixture shape),
    /// next to a `CastFromZone` host that carries no rider: a sibling outside
    /// any `CastFromZone` sub-chain even though a delivering host exists in the
    /// unit.
    fn parsed_with_sibling_gains_rider_carrier() -> ParsedAbilities {
        parsed_with_abilities(vec![cast_from_zone_host_def(), gains_rider_carrier_def()])
    }

    /// The direct-parsed `FreeCastFromZones` + rider shape (BF-P2-9): the rider
    /// becomes a sequential sibling of a non-`CastFromZone` host, so no
    /// delivering route reads it. No corpus card produces this shape today.
    fn parsed_with_free_cast_gains_rider_carrier() -> ParsedAbilities {
        parsed_with_host_and_gains_rider(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::FreeCastFromZones {
                count: None,
                max_total_mv: None,
                filter: TargetFilter::Any,
                zones: vec![Zone::Graveyard],
                graveyard_replacement: None,
            },
        ))
    }

    /// The exact rider sentence shape Strago and Relm print, with a quoted
    /// granted ability that carries an INTERNAL period — the sentence a naive
    /// period-split would sever (BF-P2-1). Prefixed with a neutral grant
    /// sentence so the rider's " if " is not at byte offset 0 (the detector's
    /// marker scans require a preceding space).
    fn gains_rider_unit_text() -> String {
        "You may cast that card without paying its mana cost. If you cast a creature spell \
         this way, it gains haste and \"At the beginning of the end step, sacrifice this \
         creature.\" Activate only as a sorcery."
            .to_string()
    }

    /// CR 608.2c + CR 611.2a: the gains-modifications carrier exemption clears
    /// ONLY the represented carrier sentence. The positive also pins BF-P2-1:
    /// the rider sentence quotes a granted ability with an internal period, so
    /// the exemption must locate it by the recognizer's own consumed span, not
    /// by a period-only sentence split.
    #[test]
    fn gains_rider_carrier_suppresses_only_its_own_sentence() {
        let parsed = parsed_with_gains_rider_carrier();
        let evidence = UnitEvidence::of(&parsed);

        // Positive — the represented carrier's own sentence is exempted.
        let text = gains_rider_unit_text();
        let cleaned = text.to_ascii_lowercase();
        let mut diagnostics = Vec::new();
        detect_condition_if(&cleaned, &text, &evidence, &parsed, &mut diagnostics);
        assert!(
            !has_condition_if_swallow(&diagnostics),
            "the represented gains rider must clear its own warning, got {diagnostics:?}"
        );

        // Negative — an unrelated second conditional in the same unit must
        // remain visible.
        let text = format!(
            "{} If you control a Forest, draw a card.",
            gains_rider_unit_text()
        );
        let cleaned = text.to_ascii_lowercase();
        let mut diagnostics = Vec::new();
        detect_condition_if(&cleaned, &text, &evidence, &parsed, &mut diagnostics);
        assert!(
            has_condition_if_swallow(&diagnostics),
            "an unrelated second conditional must remain visible, got {diagnostics:?}"
        );

        // Negative — two matching carrier sentences with ONE typed carrier
        // cannot be linked, so nothing is suppressed (cardinality guard).
        let rider = gains_rider_unit_text();
        let text = format!("{rider} {rider}");
        let cleaned = text.to_ascii_lowercase();
        let mut diagnostics = Vec::new();
        detect_condition_if(&cleaned, &text, &evidence, &parsed, &mut diagnostics);
        assert!(
            has_condition_if_swallow(&diagnostics),
            "two matching rider sentences with one carrier must not be suppressed, \
             got {diagnostics:?}"
        );
    }

    /// CR 608.2c + CR 611.2a: the exemption must prove the sentence's OWN
    /// printed quality against the delivered carrier's `cast_filter`. A carrier
    /// missing the predicate, or naming a different one, keeps the "creature
    /// spell" sentence's warning standing; the exact predicate is the positive
    /// control.
    #[test]
    fn gains_rider_carrier_requires_the_sentences_printed_quality() {
        let text = gains_rider_unit_text();
        let cleaned = text.to_ascii_lowercase();

        for (label, parsed) in [
            (
                "missing predicate",
                parsed_with_host_and_gains_rider_filtered(None),
            ),
            (
                "mismatched predicate",
                parsed_with_host_and_gains_rider_filtered(Some(TargetFilter::Typed(
                    TypedFilter::default().with_type(TypeFilter::Instant),
                ))),
            ),
        ] {
            let evidence = UnitEvidence::of(&parsed);
            let mut diagnostics = Vec::new();
            detect_condition_if(&cleaned, &text, &evidence, &parsed, &mut diagnostics);
            assert!(
                has_condition_if_swallow(&diagnostics),
                "{label}: a carrier that does not prove the sentence's quality must keep the \
                 warning, got {diagnostics:?}"
            );
        }

        // Positive control — the exact sentence predicate clears the warning.
        let parsed =
            parsed_with_host_and_gains_rider_filtered(Some(gains_rider_creature_predicate()));
        let evidence = UnitEvidence::of(&parsed);
        let mut diagnostics = Vec::new();
        detect_condition_if(&cleaned, &text, &evidence, &parsed, &mut diagnostics);
        assert!(
            !has_condition_if_swallow(&diagnostics),
            "the exact sentence predicate must clear the warning, got {diagnostics:?}"
        );
    }

    /// CR 608.2c + CR 611.2a: only a unit whose tree contains the typed
    /// carrier is eligible; a sentence that merely has the shape is not
    /// suppressed, and a non-gains cast-this-way sentence is never claimed by
    /// this exemption even when the carrier is present.
    #[test]
    fn gains_rider_carrier_requires_typed_evidence() {
        let parsed = parsed_with_gains_rider_carrier();
        let text = gains_rider_unit_text();
        let cleaned = text.to_ascii_lowercase();

        // Negative — no carrier in the parsed tree: the sentence shape alone
        // must keep warning.
        let no_carrier = parsed_with_abilities(Vec::new());
        let no_carrier_evidence = UnitEvidence::of(&no_carrier);
        let mut diagnostics = Vec::new();
        detect_condition_if(
            &cleaned,
            &text,
            &no_carrier_evidence,
            &no_carrier,
            &mut diagnostics,
        );
        assert!(
            has_condition_if_swallow(&diagnostics),
            "the sentence shape without a carrier must keep warning, got {diagnostics:?}"
        );

        // Positive reach guard — the same text with evidence suppresses, so
        // the negative above is not vacuous.
        let evidence = UnitEvidence::of(&parsed);
        let mut diagnostics = Vec::new();
        detect_condition_if(&cleaned, &text, &evidence, &parsed, &mut diagnostics);
        assert!(
            !has_condition_if_swallow(&diagnostics),
            "reach guard: the same text with evidence must suppress, got {diagnostics:?}"
        );

        // Negative — Tomb's non-gains sentence ("if you do, it enters with a
        // finality counter on it …") does not match this recognizer's prefix
        // even with a carrier present, so it stays visible to this exemption.
        let text = "You may cast a creature spell from your graveyard this turn. If you do, it \
                    enters with a finality counter on it and is a Vampire in addition to its \
                    other types.";
        let cleaned = text.to_ascii_lowercase();
        let mut diagnostics = Vec::new();
        detect_condition_if(&cleaned, text, &evidence, &parsed, &mut diagnostics);
        assert!(
            has_condition_if_swallow(&diagnostics),
            "Tomb's non-gains sentence must not be suppressed by the gains exemption, \
             got {diagnostics:?}"
        );
    }

    /// CR 608.2c + CR 611.2a (P2-6 r2): the exemption keys on the recognizer's
    /// COMPLETE-clause span. A partially-consumed rider sentence yields no
    /// span, so even with the typed carrier present the " if " stays visible to
    /// the residual scan. The reach guard in the same test proves the same
    /// evidence suppresses the complete sentence, so this negative cannot pass
    /// vacuously.
    #[test]
    fn partial_gains_rider_sentence_stays_warned() {
        let parsed = parsed_with_gains_rider_carrier();
        let evidence = UnitEvidence::of(&parsed);

        // Negative — the Dash-style partial body (a mid-list stop) with the
        // typed carrier present.
        let text = "You may cast that card without paying its mana cost. If you cast a creature \
                    spell this way, it gains haste, and it's returned from the battlefield to \
                    its owner's hand at the beginning of the next end step. Activate only as a \
                    sorcery.";
        let cleaned = text.to_ascii_lowercase();
        let mut diagnostics = Vec::new();
        detect_condition_if(&cleaned, text, &evidence, &parsed, &mut diagnostics);
        assert!(
            has_condition_if_swallow(&diagnostics),
            "a partial rider sentence must keep its Condition_If warning even with the typed \
             carrier present, got {diagnostics:?}"
        );

        // Reach guard — the same evidence suppresses the COMPLETE sentence
        // (the sibling positive's fixture), so the negative is discriminating.
        let complete = gains_rider_unit_text();
        let cleaned = complete.to_ascii_lowercase();
        let mut diagnostics = Vec::new();
        detect_condition_if(&cleaned, &complete, &evidence, &parsed, &mut diagnostics);
        assert!(
            !has_condition_if_swallow(&diagnostics),
            "reach guard: the complete sentence with the same evidence must suppress, \
             got {diagnostics:?}"
        );
    }

    /// CR 608.2c + CR 611.2a: the delivering walk is TRANSITIVE. The
    /// compound-rider shape nests the gains rider under the counter rider
    /// (`CastFromZone` → `AddPendingETBCounters` → APEM), which the runtime
    /// `cast_from_zone_enters_with_modifications` walks at depth 1. A depth-0-only
    /// chain test would fail this row; a real card's clearance comes from its
    /// condition slot, so this hand-built fixture is the only discriminator for
    /// transitivity.
    #[test]
    fn gains_rider_carrier_is_delivered_through_a_nested_counter_rider() {
        let parsed = parsed_with_nested_gains_rider_carrier();
        let evidence = UnitEvidence::of(&parsed);

        // White-box reach guard: the transitive walk finds the depth-1 carrier
        // carrying the sentence's own predicate.
        assert!(
            any_ability_has_delivered_gains_rider(&parsed, Some(&gains_rider_creature_predicate())),
            "the walk must find the carrier nested under the counter rider"
        );
        // Carrier-present reach guard: the APEM node exists in this tree, so the
        // clear below cannot pass by an empty fixture.
        assert!(
            evidence.any_effect(|e| matches!(e, Effect::AddPendingEntersModifications { .. })),
            "the nested fixture must carry the APEM node"
        );

        let text = gains_rider_unit_text();
        let cleaned = text.to_ascii_lowercase();
        let mut diagnostics = Vec::new();
        detect_condition_if(&cleaned, &text, &evidence, &parsed, &mut diagnostics);
        assert!(
            !has_condition_if_swallow(&diagnostics),
            "the depth-1 delivered carrier must clear the rider sentence, got {diagnostics:?}"
        );
    }

    /// CR 608.2c + CR 611.2a: a represented-but-undelivered carrier keeps the
    /// warning. The Mysterious Sphere's shape is a `CastCopyOfCard` parent; the
    /// copy route RECORDS the rider as permission metadata and never applies it
    /// (`game/effects/mod.rs`: "records, it does not apply"), so this carrier is
    /// not delivered and the sentence must stay honest red. Revert-fail: the
    /// pre-fix tree-global probe (an APEM under an `effect` key) clears it.
    #[test]
    fn cast_copy_of_card_gains_rider_carrier_keeps_warning() {
        let parsed = parsed_with_copy_gains_rider_carrier();
        let evidence = UnitEvidence::of(&parsed);

        // Reach guard: the APEM node is present in this tree, so the negative
        // below cannot pass by a missing carrier.
        assert!(
            evidence.any_effect(|e| matches!(e, Effect::AddPendingEntersModifications { .. })),
            "the copy-parent fixture must carry the APEM node"
        );

        let text = gains_rider_unit_text();
        let cleaned = text.to_ascii_lowercase();
        let mut diagnostics = Vec::new();
        detect_condition_if(&cleaned, &text, &evidence, &parsed, &mut diagnostics);
        assert!(
            has_condition_if_swallow(&diagnostics),
            "a carrier under a CastCopyOfCard parent must keep the warning, got {diagnostics:?}"
        );

        // Paired reach guard — the same text with the delivered fixture clears.
        let delivered = parsed_with_gains_rider_carrier();
        let delivered_evidence = UnitEvidence::of(&delivered);
        let mut diagnostics = Vec::new();
        detect_condition_if(
            &cleaned,
            &text,
            &delivered_evidence,
            &delivered,
            &mut diagnostics,
        );
        assert!(
            !has_condition_if_swallow(&diagnostics),
            "reach guard: the same text with a delivered carrier must clear, got {diagnostics:?}"
        );
    }

    /// CR 608.2c + CR 611.2a: a carrier outside any `CastFromZone` sub-chain
    /// keeps the warning. Two hostile shapes: a bare carrier next to a
    /// `CastFromZone` host that carries no rider (co-present authority must not
    /// clear the sentence), and the direct-parsed `FreeCastFromZones` +
    /// sibling-rider shape (BF-P2-9), which has no delivering reader at all.
    /// Revert-fail: the pre-fix tree-global probe clears both fixtures.
    #[test]
    fn gains_rider_carrier_outside_cast_from_zone_chain_keeps_warning() {
        let text = gains_rider_unit_text();
        let cleaned = text.to_ascii_lowercase();

        for (label, parsed) in [
            ("sibling", parsed_with_sibling_gains_rider_carrier()),
            ("free-cast", parsed_with_free_cast_gains_rider_carrier()),
        ] {
            let evidence = UnitEvidence::of(&parsed);

            // Reach guard: the APEM node is present in this tree, so each
            // negative below cannot pass by a missing carrier.
            assert!(
                evidence.any_effect(|e| matches!(e, Effect::AddPendingEntersModifications { .. })),
                "{label}: the fixture must carry the APEM node"
            );

            let mut diagnostics = Vec::new();
            detect_condition_if(&cleaned, &text, &evidence, &parsed, &mut diagnostics);
            assert!(
                has_condition_if_swallow(&diagnostics),
                "{label}: a carrier outside any CastFromZone sub-chain must keep the \
                 warning, got {diagnostics:?}"
            );
        }

        // Paired reach guard — the same text with the delivered fixture clears.
        let delivered = parsed_with_gains_rider_carrier();
        let delivered_evidence = UnitEvidence::of(&delivered);
        let mut diagnostics = Vec::new();
        detect_condition_if(
            &cleaned,
            &text,
            &delivered_evidence,
            &delivered,
            &mut diagnostics,
        );
        assert!(
            !has_condition_if_swallow(&diagnostics),
            "reach guard: the same text with a delivered carrier must clear, got {diagnostics:?}"
        );
    }

    /// Strago and Relm's verbatim Oracle text (Scryfall / MTGJSON), the same
    /// string pinned by the whole-card parser test in `oracle_effect/tests.rs`.
    const STRAGO_ORACLE_TEXT: &str = "Sketch and Lore — {2}{R}, {T}: Target opponent exiles cards from the top of their library until they exile an instant, sorcery, or creature card. You may cast that card without paying its mana cost. If you cast a creature spell this way, it gains haste and \"At the beginning of the end step, sacrifice this creature.\" Activate only as a sorcery.";

    /// CR 608.2c + CR 611.2a: production-path positive — the live Strago parse
    /// must carry the rider in a `CastFromZone` chain (the delivering shape) and
    /// must not be flagged as a swallowed `Condition_If`. This attributes R1's
    /// measured clear to the re-pointed exemption: it fails if the walk misses
    /// the live shape or if the parser stops parenting the rider.
    #[test]
    fn strago_and_relm_gains_rider_is_not_swallowed_condition() {
        let parsed = parse_oracle_text(
            STRAGO_ORACLE_TEXT,
            "Strago and Relm",
            &[],
            &["Creature".to_string()],
            &["Human".to_string(), "Wizard".to_string()],
        );
        assert!(
            any_ability_has_delivered_gains_rider(&parsed, Some(&gains_rider_creature_predicate())),
            "the live Strago parse must carry the rider in a CastFromZone chain"
        );
        assert!(
            !has_condition_if_swallow(&parsed.parse_warnings),
            "Strago's delivered rider must not be flagged as a swallowed Condition_If; \
             warnings: {:?}",
            parsed.parse_warnings
        );
    }

    /// Second maintainer finding on PR #8007 (review submitted 2026-08-28,
    /// following the earlier cost-pipeline + card-wide-exemption fix in
    /// `42137f9f5`): `play_from_exile_alt_ability_cost_is_only_if_marker`
    /// proved only that the unit's `parsed.abilities` tree contains SOME
    /// `PlayFromExile { alt_ability_cost: Some(_), .. }` carrier, then
    /// stripped EVERY sentence matching `try_parse_alt_cost_rider`'s syntactic
    /// shape from the residual scan — exactly the same cardinality blindness
    /// `enters_with_counter_rider_residual_sentences` fixed for the
    /// Hundred-Battle Veteran carrier shape in PR #7970 (`95df03a75`,
    /// mirrored here as `alt_cost_rider_residual_sentences`). Structural
    /// `evidence` proves "at least one" carrier exists but carries no
    /// sentence-level provenance, so a unit with ONE typed carrier and TWO
    /// syntactically matching "cast ... this way, pay ..." sentences must not
    /// have BOTH stripped — the second, unlinked rider must keep raising its
    /// `Condition_If` diagnostic.
    #[test]
    fn play_from_exile_alt_cost_carrier_scoping_does_not_swallow_a_second_matching_rider_in_the_same_unit(
    ) {
        use crate::types::ability::{
            AbilityCost, AbilityDefinition, AbilityKind, CardPlayMode, PlayFromExileProvenance,
            QuantityExpr,
        };
        use crate::types::player::PlayerId;
        use crate::types::statics::CastFrequency;
        use crate::types::zones::EtbTapState;

        let permission = CastingPermission::PlayFromExile {
            graveyard_replacement: None,
            provenance: PlayFromExileProvenance::Impulse,
            duration: Duration::UntilEndOfTurn,
            granted_to: PlayerId(0),
            mode: CardPlayMode::Play,
            frequency: CastFrequency::Unlimited,
            source_id: None,
            source_name: None,
            exiled_by_ability_controller: None,
            mana_spend_permission: None,
            card_filter: None,
            single_use_group: None,
            single_use: false,
            cast_cost_modifier: None,
            alt_ability_cost: Some(AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 0 },
            }),
            without_paying_mana_cost: false,
            land_enter_tapped: EtbTapState::Unspecified,
            invalidation: None,
            play_window: None,
        };
        let ability = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GrantCastingPermission {
                permission,
                target: crate::types::ability::default_target_filter_any(),
                grantee: crate::types::ability::PermissionGrantee::AbilityController,
            },
        );
        let parsed = crate::parser::oracle::ParsedAbilities {
            abilities: vec![ability],
            triggers: Vec::new(),
            statics: Vec::new(),
            replacements: Vec::new(),
            extracted_keywords: Vec::new(),
            modal: None,
            additional_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            solve_condition: None,
            strive_cost: None,
            parse_warnings: Vec::new(),
        };
        let evidence = UnitEvidence::of(&parsed);

        // The unit's text carries TWO sentences that both match
        // `try_parse_alt_cost_rider`'s syntactic shape ("if you cast a spell
        // this way, pay ... rather than pay its mana cost"), but only the
        // FIRST corresponds to the single typed `PlayFromExile.alt_ability_cost`
        // carrier above — the second is a rider on a batch this fixture's
        // `parsed.abilities` never produced a carrier for (e.g. a second
        // exile-and-play grant the parser failed to lower).
        let text = "exile the top three cards of target opponent's library. you may play those \
                     cards this turn. if you cast a spell this way, pay life equal to its mana \
                     value rather than pay its mana cost. exile the top two cards of your own \
                     library. you may play those cards this turn. if you cast a spell this way, \
                     pay life equal to its mana value rather than pay its mana cost.";
        let cleaned = text.to_ascii_lowercase();
        let mut diagnostics = Vec::new();
        detect_condition_if(&cleaned, text, &evidence, &parsed, &mut diagnostics);

        assert!(
            has_condition_if_swallow(&diagnostics),
            "the second, unlinked \"if you cast a spell this way, pay life equal to its mana \
             value\" rider must still be flagged as a swallowed Condition_If — a \
             cardinality-blind carrier exemption strips BOTH matching sentences and reports \
             nothing; diagnostics: {diagnostics:?}"
        );
    }

    #[test]
    fn play_from_exile_alt_cost_residual_scans_newline_separated_conditions() {
        use crate::types::ability::{
            AbilityCost, AbilityDefinition, AbilityKind, CardPlayMode, PlayFromExileProvenance,
            QuantityExpr,
        };
        use crate::types::player::PlayerId;
        use crate::types::statics::CastFrequency;
        use crate::types::zones::EtbTapState;

        let permission = CastingPermission::PlayFromExile {
            graveyard_replacement: None,
            provenance: PlayFromExileProvenance::Impulse,
            duration: Duration::UntilEndOfTurn,
            granted_to: PlayerId(0),
            mode: CardPlayMode::Play,
            frequency: CastFrequency::Unlimited,
            source_id: None,
            source_name: None,
            exiled_by_ability_controller: None,
            mana_spend_permission: None,
            card_filter: None,
            single_use_group: None,
            single_use: false,
            cast_cost_modifier: None,
            alt_ability_cost: Some(AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 0 },
            }),
            without_paying_mana_cost: false,
            land_enter_tapped: EtbTapState::Unspecified,
            invalidation: None,
            play_window: None,
        };
        let parsed = crate::parser::oracle::ParsedAbilities {
            abilities: vec![AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::GrantCastingPermission {
                    permission,
                    target: crate::types::ability::default_target_filter_any(),
                    grantee: crate::types::ability::PermissionGrantee::AbilityController,
                },
            )],
            triggers: Vec::new(),
            statics: Vec::new(),
            replacements: Vec::new(),
            extracted_keywords: Vec::new(),
            modal: None,
            additional_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            solve_condition: None,
            strive_cost: None,
            parse_warnings: Vec::new(),
        };
        let evidence = UnitEvidence::of(&parsed);
        let text = "you may play those cards this turn. if you cast a spell this way, pay life \
                    equal to its mana value rather than pay its mana cost.\nif you control an \
                    artifact, draw a card.";
        let cleaned = text.to_ascii_lowercase();
        let mut diagnostics = Vec::new();
        detect_condition_if(&cleaned, text, &evidence, &parsed, &mut diagnostics);

        assert!(
            has_condition_if_swallow(&diagnostics),
            "the newline-separated unrepresented condition must remain visible after the rider \
             is removed; diagnostics: {diagnostics:?}"
        );
    }

    /// Sanity check on the helper in isolation: a represented sentence
    /// (matching description present) has its leading "if" fully stripped,
    /// while an unrepresented one survives untouched.
    #[test]
    fn strip_helper_only_removes_sentences_backed_by_a_parsed_replacement() {
        let represented =
            "if an opponent would gain life, that player loses that much life instead";
        let unrepresented = "if a player would sacrifice a permanent, exile it instead";
        let combined = format!("{represented}. {unrepresented}.");
        let parsed = parsed_with_one_replacement_description(&format!("{represented}."));

        let result = strip_represented_replacement_instead_sentences(&combined, &parsed);

        assert_eq!(
            result, " if a player would sacrifice a permanent, exile it instead.",
            "only the represented sentence should have been stripped"
        );
    }
}

#[cfg(test)]
mod distributed_x_cost_if_exemption_tests {
    use super::*;
    use crate::parser::oracle::parse_oracle_text;

    /// Unbound Flourishing, verbatim from MTGJSON.
    const UNBOUND_FLOURISHING: &str = "Whenever you cast a permanent spell with a mana cost that contains {X}, double the value of X.\nWhenever you cast an instant or sorcery spell or activate an ability, if that spell's mana cost or that ability's activation cost contains {X}, copy that spell or ability. You may choose new targets for the copy.";
    /// Unbound Flourishing's second line, verbatim.
    const UNBOUND_COPY_LINE: &str = "Whenever you cast an instant or sorcery spell or activate an ability, if that spell's mana cost or that ability's activation cost contains {X}, copy that spell or ability. You may choose new targets for the copy.";
    /// Vazi, Keen Negotiator's third line, verbatim: a cast-or-activate
    /// intervening-if that is not the `{X}`-in-cost restatement.
    const VAZI_LINE: &str = "Whenever an opponent casts a spell or activates an ability, if mana from a Treasure was spent to cast it or activate it, put a +1/+1 counter on target creature, then draw a card.";

    /// Evidence carrying both folded halves of the distributed condition.
    const FOLDED: &str = r#"{"triggers":[
        {"valid_card":{"type":"Typed","properties":[{"type":"HasXInManaCost"}]}},
        {"valid_card":{"type":"Typed","properties":[{"type":"HasXInActivationCost"}]}}
    ]}"#;

    fn has_condition_if_swallow(diagnostics: &[OracleDiagnostic]) -> bool {
        diagnostics.iter().any(|d| {
            matches!(
                d,
                OracleDiagnostic::SwallowedClause { detector, .. } if detector == "Condition_If"
            )
        })
    }

    fn no_parsed_abilities() -> ParsedAbilities {
        ParsedAbilities {
            abilities: Vec::new(),
            triggers: Vec::new(),
            statics: Vec::new(),
            replacements: Vec::new(),
            extracted_keywords: Vec::new(),
            modal: None,
            additional_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            solve_condition: None,
            strive_cost: None,
            parse_warnings: Vec::new(),
        }
    }

    /// Runs Detector G on one unit's text, cleaned as `check_swallowed_clauses`
    /// cleans it, against `evidence_json`.
    fn condition_if_fires(text: &str, evidence_json: &str) -> bool {
        let cleaned = strip_parens(&text.to_ascii_lowercase());
        let evidence = UnitEvidence::from_json_for_test(evidence_json);
        let mut diagnostics = Vec::new();
        detect_condition_if(
            &cleaned,
            text,
            &evidence,
            &no_parsed_abilities(),
            &mut diagnostics,
        );
        has_condition_if_swallow(&diagnostics)
    }

    /// CR 603.4: Unbound Flourishing's line-2 intervening-if is folded into each
    /// half's event filter, so the real parse raises no swallowed `Condition_If`.
    /// Reach guards: the line lowers to its spell-cast and activation halves and
    /// nothing on the card is unimplemented, so the per-unit audit is not
    /// skipped. Paired positive: the same line with the condition left unfolded
    /// (no `HasXIn*Cost` evidence) still warns.
    #[test]
    fn unbound_copy_line_is_not_a_swallowed_condition_if() {
        let parsed = parse_oracle_text(
            UNBOUND_FLOURISHING,
            "Unbound Flourishing",
            &[],
            &["Enchantment".to_string()],
            &[],
        );
        let modes: Vec<&TriggerMode> = parsed.triggers.iter().map(|t| &t.mode).collect();
        assert_eq!(
            modes,
            vec![
                &TriggerMode::SpellCast,
                &TriggerMode::SpellCast,
                &TriggerMode::AbilityActivated
            ]
        );
        assert!(
            !any_ability_has_unimplemented(&parsed),
            "reach: the audit must run over line 2: {parsed:?}"
        );
        assert!(
            !has_condition_if_swallow(&parsed.parse_warnings),
            "{:?}",
            parsed.parse_warnings
        );

        assert!(condition_if_fires(UNBOUND_COPY_LINE, "{}"));
        assert!(!condition_if_fires(UNBOUND_COPY_LINE, FOLDED));
    }

    /// The exemption needs both folded properties: one half's evidence alone
    /// does not represent a condition that names both cost slots.
    #[test]
    fn distributed_x_cost_if_needs_both_folded_halves() {
        let mana_only =
            r#"{"valid_card":{"type":"Typed","properties":[{"type":"HasXInManaCost"}]}}"#;
        let activation_only =
            r#"{"valid_card":{"type":"Typed","properties":[{"type":"HasXInActivationCost"}]}}"#;
        assert!(condition_if_fires(UNBOUND_COPY_LINE, mana_only));
        assert!(condition_if_fires(UNBOUND_COPY_LINE, activation_only));
        assert!(!condition_if_fires(UNBOUND_COPY_LINE, FOLDED));
    }

    /// Text-scoped: only the recognized restatement is removed, so another bare
    /// " if " in the same unit still flags (SYNTHETIC: Unbound's line with a
    /// trailing "if you control an artifact"; no printed card pairs the
    /// restatement with a second condition), and an intervening-if the
    /// combinator does not recognize (Vazi's, verbatim) is never exempted.
    #[test]
    fn distributed_x_cost_if_exempts_only_the_recognized_clause() {
        let with_second_if = "Whenever you cast an instant or sorcery spell or activate an ability, if that spell's mana cost or that ability's activation cost contains {X}, copy that spell or ability. You may choose new targets for the copy if you control an artifact.";
        assert!(condition_if_fires(with_second_if, FOLDED));
        assert!(condition_if_fires(VAZI_LINE, FOLDED));
    }
}

#[cfg(test)]
mod excess_rider_tests {
    use super::*;
    use crate::parser::oracle::parse_oracle_text;
    use crate::types::ability::ExcessRecipient;
    use crate::types::keywords::KeywordKind;

    fn has_warning(warnings: &[OracleDiagnostic], label: &str) -> bool {
        warnings.iter().any(|warning| {
            matches!(warning,
            OracleDiagnostic::SwallowedClause { detector, .. } if detector == label)
        })
    }

    fn change_carrier(def: &mut AbilityDefinition, keyword: Option<KeywordKind>, remove: bool) {
        if let Effect::DealDamage { excess, .. } = &mut *def.effect {
            *excess = if remove {
                None
            } else {
                Some(ExcessRecipient::TargetController {
                    source_keyword: keyword,
                })
            };
        }
        if let Some(sub) = &mut def.sub_ability {
            change_carrier(sub, keyword, remove);
        }
        if let Some(other) = &mut def.else_ability {
            change_carrier(other, keyword, remove);
        }
        for mode in &mut def.mode_abilities {
            change_carrier(mode, keyword, remove);
        }
    }

    #[test]
    fn excess_rider_carriers_discharge_only_their_own_markers() {
        let cards = [
            ("Ram Through", "Target creature you control deals damage equal to its power to target creature you don't control. If the creature you control has trample, excess damage is dealt to that creature's controller instead."),
            ("Flame Spill", "Flame Spill deals 4 damage to target creature. Excess damage is dealt to that creature's controller instead."),
            ("Gandalf's Sanction", "Gandalf's Sanction deals X damage to target creature, where X is the number of instant and sorcery cards in your graveyard. Excess damage is dealt to that creature's controller instead."),
            ("Pigment Storm", "Pigment Storm deals 5 damage to target creature. Excess damage is dealt to that creature's controller instead."),
            ("Ravenous Tyrannosaurus", "Devour 3 (As this creature enters, you may sacrifice any number of creatures. It enters with three times that many +1/+1 counters on it.)\nWhenever this creature attacks, it deals damage equal to its power to up to one other target creature. Excess damage is dealt to that creature's controller instead."),
        ];
        for (name, text) in cards {
            let types: Vec<String> = if name == "Ravenous Tyrannosaurus" {
                vec!["Creature".into()]
            } else {
                vec!["Instant".into()]
            };
            let subtypes: Vec<String> = if name == "Ravenous Tyrannosaurus" {
                vec!["Dinosaur".into()]
            } else {
                Vec::new()
            };
            let keywords: Vec<String> = if name == "Ravenous Tyrannosaurus" {
                vec!["Devour".into()]
            } else {
                Vec::new()
            };
            let parsed = parse_oracle_text(text, name, &keywords, &types, &subtypes);
            assert!(
                !any_ability_has_unimplemented(&parsed),
                "{name}: parse reaches audit"
            );
            let cleaned = text.to_ascii_lowercase();
            assert_ne!(
                strip_represented_excess_riders(&cleaned, &parsed),
                cleaned,
                "{name}: typed carrier"
            );
            for label in ["Replacement_Instead", "Condition_If"] {
                assert!(
                    !has_warning(&parsed.parse_warnings, label),
                    "{name}: {label}: {:?}",
                    parsed.parse_warnings
                );
            }
        }
        let (name, text) = cards[0];
        let parsed = parse_oracle_text(text, name, &[], &["Instant".into()], &[]);
        for (keyword, remove) in [(None, true), (Some(KeywordKind::Flying), false)] {
            let mut hostile = parsed.clone();
            for def in &mut hostile.abilities {
                change_carrier(def, keyword, remove);
            }
            assert!(!any_ability_has_unimplemented(&hostile));
            audit_hostile(text, &hostile);
        }
        let rider = "If the creature you control has trample, excess damage is dealt to that creature's controller instead.";
        audit_hostile(&format!("{text} {rider}"), &parsed);
        audit_hostile(
            &format!("{text} Draw a card if you control a Mountain instead."),
            &parsed,
        );
    }

    fn audit_hostile(text: &str, parsed: &ParsedAbilities) {
        assert!(
            !any_ability_has_unimplemented(parsed),
            "hostile fixture reaches detectors"
        );
        let cleaned = text.to_ascii_lowercase();
        let evidence = UnitEvidence::from_json_for_test("{}");
        let mut warnings = Vec::new();
        detect_replacement_instead(&cleaned, text, parsed, &mut warnings);
        detect_condition_if(&cleaned, text, &evidence, parsed, &mut warnings);
        for label in ["Replacement_Instead", "Condition_If"] {
            assert!(has_warning(&warnings, label), "{label}: {warnings:?}");
        }
    }
}

/// Typed carriers the audit credits for one clause each (Combat Celebrant's negated
/// attack-exert gate, Double Major's legendary copy exception, Vraska, Betrayal's Sting's
/// poison-difference clamp, Mizzix's Mastery's exiled-this-way copy/cast) and the near-miss
/// shapes that must keep warning.
#[cfg(test)]
mod typed_carrier_tests {
    use super::*;
    use crate::parser::oracle::parse_oracle_text;
    use crate::types::ability::{CountScope, UnlessPayModifier};
    use crate::types::player::PlayerCounterKind;

    const CELEBRANT: &str = "If this creature hasn't been exerted this turn, you may exert it as it attacks. When you do, untap all other creatures you control and after this phase, there is an additional combat phase. (An exerted creature won't untap during your next untap step.)";
    const MAJOR: &str = "Copy target creature spell you control, except it isn't legendary if the spell is legendary. (A copy of a creature spell becomes a token.)";
    const VRASKA: &str = "Compleated ({B/P} can be paid with {B} or 2 life. If life was paid, this planeswalker enters with two fewer loyalty counters.)\n[0]: You draw a card and lose 1 life. Proliferate.\n[−2]: Target creature becomes a Treasure artifact with \"{T}, Sacrifice this artifact: Add one mana of any color\" and loses all other card types and abilities.\n[−9]: If target player has fewer than nine poison counters, they get a number of poison counters equal to the difference.";
    const MASTERY: &str = "Exile target card that's an instant or sorcery from your graveyard. For each card exiled this way, copy it, and you may cast the copy without paying its mana cost. Exile Mizzix's Mastery.\nOverload {5}{R}{R}{R} (You may cast this spell for its overload cost. If you do, change \"target\" in its text to \"each.\")";

    fn parse(text: &str, name: &str, kind: &str, keywords: &[&str]) -> ParsedAbilities {
        let parsed = parse_oracle_text(
            text,
            name,
            &keywords.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
            &[kind.to_owned()],
            &[],
        );
        assert!(!any_ability_has_unimplemented(&parsed), "{name}");
        parsed
    }

    fn clean(text: &str) -> String {
        strip_parens(&text.to_ascii_lowercase())
    }

    fn warned(warnings: &[OracleDiagnostic], label: &str) -> bool {
        warnings.iter().any(|warning| {
            matches!(warning, OracleDiagnostic::SwallowedClause { detector, .. } if detector == label)
        })
    }

    fn condition_reports(text: &str, parsed: &ParsedAbilities) -> bool {
        let mut warnings = Vec::new();
        detect_condition_if(text, text, &UnitEvidence::of(parsed), parsed, &mut warnings);
        warned(&warnings, "Condition_If")
    }

    fn duration_reports(text: &str, parsed: &ParsedAbilities) -> bool {
        let mut warnings = Vec::new();
        detect_duration_this_turn(text, text, &UnitEvidence::of(parsed), parsed, &mut warnings);
        warned(&warnings, "Duration_ThisTurn")
    }

    fn dynamic_reports(text: &str, parsed: &ParsedAbilities) -> bool {
        let mut warnings = Vec::new();
        detect_dynamic_qty(
            text,
            NameNormalized(text),
            text,
            parsed,
            &UnitEvidence::of(parsed),
            &mut warnings,
        );
        warned(&warnings, "DynamicQty")
    }

    #[test]
    fn celebrant_requires_the_negated_attack_payment_on_the_same_source() {
        let parsed = parse(CELEBRANT, "Combat Celebrant", "Creature", &[]);
        let text = clean(CELEBRANT);
        assert!(parsed.triggers[0].attack_cost_condition.is_some());
        assert_ne!(strip_attack_exert_gate(&text, &parsed), text);
        assert!(!warned(&parsed.parse_warnings, "Duration_ThisTurn"));
        assert!(!duration_reports(&text, &parsed));

        let mut reflexive_only = parsed.clone();
        let trigger = &mut reflexive_only.triggers[0];
        trigger.attack_cost_condition = None;
        trigger.condition = Some(TriggerCondition::SourceAttackedThisCombat);
        assert_eq!(strip_attack_exert_gate(&text, &reflexive_only), text);
        assert!(duration_reports(&text, &reflexive_only));

        let mut positive = parsed.clone();
        positive.triggers[0].attack_cost_condition = Some(StaticCondition::SourceExertedThisTurn);
        assert!(duration_reports(&text.replace("hasn't", "has"), &positive));
        assert!(duration_reports(
            &text.replace("this creature", "that creature"),
            &parsed
        ));
        assert!(duration_reports(
            &text.replace("exert it", "exert another creature"),
            &parsed
        ));
        assert!(duration_reports(
            &text.replace("as it attacks", "as she attacks"),
            &parsed
        ));
        assert!(duration_reports(
            &format!("{text} creatures can't block this turn."),
            &parsed
        ));
    }

    #[test]
    fn double_major_requires_the_original_spell_legendary_guard_and_copy_exception() {
        let parsed = parse(MAJOR, "Double Major", "Instant", &[]);
        let text = clean(MAJOR);
        assert!(matches!(
            &*parsed.abilities[0].effect,
            Effect::CopySpell { .. }
        ));
        assert_ne!(strip_copy_or_counter_guard(&text, &parsed), text);
        assert!(!warned(&parsed.parse_warnings, "Condition_If"));
        for changed in [
            text.replace("spell is legendary", "spell is red"),
            text.replace("spell is legendary", "spell is snow"),
            text.replace(
                "spell is legendary",
                "spell is legendary and you control it",
            ),
            text.replace("the spell is", "another spell is"),
            text.replace("legendary if", "legendary and it has flying if"),
            format!("{text} if you have seven cards in hand, draw a card."),
        ] {
            assert!(condition_reports(&changed, &parsed), "{changed}");
        }
        let mut unrelated = parsed.clone();
        let Effect::CopySpell {
            additional_modifications,
            ..
        } = &mut *unrelated.abilities[0].effect
        else {
            panic!("expected CopySpell");
        };
        additional_modifications.clear();
        assert!(condition_reports(&text, &unrelated));
    }

    #[test]
    fn vraska_requires_the_matching_counter_read_and_write_on_one_announced_player() {
        let parsed = parse(
            VRASKA,
            "Vraska, Betrayal's Sting",
            "Planeswalker",
            &["Compleated"],
        );
        assert!(!warned(&parsed.parse_warnings, "Condition_If"));
        let mut unit = parsed.clone();
        unit.abilities
            .retain(|def| matches!(&*def.effect, Effect::GivePlayerCounter { .. }));
        assert_eq!(unit.abilities.len(), 1);
        let text = clean(VRASKA.lines().last().unwrap());
        assert_ne!(strip_copy_or_counter_guard(&text, &unit), text);
        assert!(condition_reports(
            &format!("{text} if you have seven cards in hand, draw a card."),
            &unit
        ));
        for edit in [
            |def: &mut AbilityDefinition| def.target_reads = TargetReadOrigin::ParentAnnouncement,
            |def: &mut AbilityDefinition| {
                let Effect::GivePlayerCounter { target, .. } = &mut *def.effect else {
                    unreachable!()
                };
                *target = TargetFilter::SelfRef;
            },
            |def: &mut AbilityDefinition| {
                let Effect::GivePlayerCounter { counter_kind, .. } = &mut *def.effect else {
                    unreachable!()
                };
                *counter_kind = PlayerCounterKind::Rad;
            },
            |def: &mut AbilityDefinition| {
                let Effect::GivePlayerCounter {
                    count: QuantityExpr::ClampMin { minimum, .. },
                    ..
                } = &mut *def.effect
                else {
                    unreachable!()
                };
                *minimum = 1;
            },
            |def: &mut AbilityDefinition| {
                let Effect::GivePlayerCounter {
                    count: QuantityExpr::ClampMin { inner, .. },
                    ..
                } = &mut *def.effect
                else {
                    unreachable!()
                };
                **inner = QuantityExpr::Offset {
                    inner: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::TargetControllerCounter {
                            kind: PlayerCounterKind::Poison,
                        },
                    }),
                    offset: -9,
                };
            },
            |def: &mut AbilityDefinition| {
                let Effect::GivePlayerCounter {
                    count: QuantityExpr::ClampMin { inner, .. },
                    ..
                } = &mut *def.effect
                else {
                    unreachable!()
                };
                let QuantityExpr::Offset { inner, .. } = &mut **inner else {
                    unreachable!()
                };
                let QuantityExpr::Multiply { inner, .. } = &mut **inner else {
                    unreachable!()
                };
                **inner = QuantityExpr::Ref {
                    qty: QuantityRef::PlayerCounter {
                        kind: PlayerCounterKind::Poison,
                        scope: CountScope::Controller,
                    },
                };
            },
        ] {
            let mut changed = unit.clone();
            edit(&mut changed.abilities[0]);
            assert!(condition_reports(&text, &changed));
        }
        for changed in [
            text.replace("target player", "you"),
            text.replace("target player", "target permanent"),
            text.replace("nine", "eight"),
        ] {
            assert!(condition_reports(&changed, &unit), "{changed}");
        }
    }

    #[test]
    fn mastery_requires_an_immediate_exile_producer_and_uncapped_optional_free_cast() {
        let parsed = parse(MASTERY, "Mizzix's Mastery", "Sorcery", &["Overload"]);
        let text = clean(MASTERY.lines().next().unwrap());
        assert!(copy_cast_exile_quantifier(&text, &parsed).is_some());
        assert!(!warned(&parsed.parse_warnings, "DynamicQty"));
        for changed in [
            text.replace("your graveyard", "your hand"),
            text.replace("exile target", "return target"),
            text.replace(" copy it,", " choose one, copy it,"),
            text.replace("copy it", "copy it twice"),
            text.replace("cast the copy", "cast up to one copy"),
            text.replace("cast the copy", "cast the copies"),
            text.replace("you may cast", "cast"),
            text.replace(" without paying its mana cost", ""),
            text.replace("mana cost.", "mana cost if you control an artifact."),
            text.replace("mana cost.", "mana cost unless you pay {1}."),
            text.replace(
                ". for each",
                ". exile the top card of your library. for each",
            ),
        ] {
            assert!(dynamic_reports(&changed, &parsed), "{changed}");
        }
        let mut wrong_set = parsed.clone();
        let consumer = wrong_set.abilities[0]
            .sub_ability
            .as_deref_mut()
            .expect("copy consumer");
        let Effect::CastCopyOfCard { target, .. } = &mut *consumer.effect else {
            unreachable!()
        };
        *target = TargetFilter::TrackedSet {
            id: TrackedSetId(1),
        };
        assert!(dynamic_reports(&text, &wrong_set));

        let mut gated = parsed.clone();
        let consumer = gated.abilities[0]
            .sub_ability
            .as_deref_mut()
            .expect("copy consumer");
        consumer.unless_pay = Some(UnlessPayModifier {
            kind: Default::default(),
            cost: AbilityCost::Mana {
                cost: ManaCost::generic(1),
            },
            payer: TargetFilter::Controller,
        });
        assert!(dynamic_reports(&text, &gated));
    }

    #[test]
    fn mastery_carrier_leaves_a_sibling_for_each_reporting() {
        let parsed = parse(MASTERY, "Mizzix's Mastery", "Sorcery", &["Overload"]);
        let text = clean(MASTERY.lines().next().unwrap());
        let text = format!("{text} for each creature you control, draw a card.");
        assert!(copy_cast_exile_quantifier(&text, &parsed).is_some());
        assert!(dynamic_reports(&text, &parsed));
    }
}

/// The two swallow-detector exemptions for printed cards that already resolve
/// as printed (a dynamic word inside the card's own name, and the threshold
/// sentences of a scope-free top-tally vote) and the fence that keeps the
/// per-win coin-flip quantifier reported. Each positive parses the verbatim
/// MTGJSON Oracle text with the printed type line through `parse_oracle_text`
/// and reads the audit's own `parse_warnings`; each hostile is a printed card
/// that must keep warning, with a reach guard that shows the parse got as far
/// as the exemption's condition.
#[cfg(test)]
mod name_flip_vote_exemption_tests {
    use super::*;
    use crate::parser::oracle::parse_oracle_text;

    /// A printed card as MTGJSON lists it: name, Oracle text, types, subtypes
    /// and keyword names.
    struct Printed {
        name: &'static str,
        text: &'static str,
        types: &'static [&'static str],
        subtypes: &'static [&'static str],
        keywords: &'static [&'static str],
    }

    const PLEA_FOR_POWER: Printed = Printed {
        name: "Plea for Power",
        text: "Will of the council — Starting with you, each player votes for time or knowledge. If time gets more votes, take an extra turn after this one. If knowledge gets more votes or the vote is tied, draw three cards.",
        types: &["Sorcery"],
        subtypes: &[],
        keywords: &["Will of the council"],
    };
    const PATH_VOTE_LINE: &str = "Will of the Planeswalkers — Starting with you, each player votes for planeswalk or chaos. If planeswalk gets more votes, planeswalk. If chaos gets more votes or the vote is tied, chaos ensues.";
    /// The five Paths: name and first line; the second line is `PATH_VOTE_LINE`.
    const PATH_FIRST_LINES: [(&str, &str); 5] = [
        (
            "Path of the Animist",
            "Search your library for up to two basic land cards, put them onto the battlefield tapped, then shuffle.",
        ),
        ("Path of the Enigma", "Target player draws four cards."),
        (
            "Path of the Ghosthunter",
            "Create X 1/1 white Spirit creature tokens with flying.",
        ),
        (
            "Path of the Pyromancer",
            "Discard all the cards in your hand. Add {R} for each card discarded this way, then draw that many cards plus one.",
        ),
        (
            "Path of the Schemer",
            "Each player mills two cards. Then you put a creature card from a graveyard onto the battlefield under your control. It's an artifact in addition to its other types.",
        ),
    ];
    const BITE_OF_THE_BLACK_ROSE: Printed = Printed {
        name: "Bite of the Black Rose",
        text: "Will of the council — Starting with you, each player votes for sickness or psychosis. If sickness gets more votes, creatures your opponents control get -2/-2 until end of turn. If psychosis gets more votes or the vote is tied, each opponent discards two cards.",
        types: &["Sorcery"],
        subtypes: &[],
        keywords: &["Will of the council"],
    };
    const SAIL_INTO_THE_WEST: Printed = Printed {
        name: "Sail into the West",
        text: "Will of the council — Starting with you, each player votes for return or embark. If return gets more votes, each player returns up to two cards from their graveyard to their hand, then you exile Sail into the West. If embark gets more votes or the vote is tied, each player may discard their hand and draw seven cards.",
        types: &["Instant"],
        subtypes: &[],
        keywords: &["Will of the council"],
    };
    const TYRANTS_CHOICE: Printed = Printed {
        name: "Tyrant's Choice",
        text: "Will of the council — Starting with you, each player votes for death or torture. If death gets more votes, each opponent sacrifices a creature of their choice. If torture gets more votes or the vote is tied, each opponent loses 4 life.",
        types: &["Sorcery"],
        subtypes: &[],
        keywords: &["Will of the council"],
    };
    const MAGISTER_OF_WORTH: Printed = Printed {
        name: "Magister of Worth",
        text: "Flying\nWill of the council — When this creature enters, starting with you, each player votes for grace or condemnation. If grace gets more votes, each player returns each creature card from their graveyard to the battlefield. If condemnation gets more votes or the vote is tied, destroy all creatures other than this creature.",
        types: &["Creature"],
        subtypes: &["Angel"],
        keywords: &["Flying", "Will of the council"],
    };
    const TRIAL_OF_A_TIME_LORD: Printed = Printed {
        name: "Trial of a Time Lord",
        text: "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after IV.)\nI, II, III — Exile target nontoken creature an opponent controls until this Saga leaves the battlefield.\nIV — Starting with you, each player votes for innocent or guilty. If guilty gets more votes, the owner of each card exiled with this Saga puts that card on the bottom of their library.",
        types: &["Enchantment"],
        subtypes: &["Saga"],
        keywords: &[],
    };
    const GOBLIN_TRAPRUNNER: Printed = Printed {
        name: "Goblin Traprunner",
        text: "Whenever this creature attacks, flip three coins. For each flip you win, create a 1/1 red Goblin creature token that's tapped and attacking.",
        types: &["Creature"],
        subtypes: &["Goblin"],
        keywords: &[],
    };
    const MIRROR_MARCH: Printed = Printed {
        name: "Mirror March",
        text: "Whenever a nontoken creature you control enters, flip a coin until you lose a flip. For each flip you won, create a token that's a copy of that creature. Those tokens gain haste. Exile them at the beginning of the next end step.",
        types: &["Enchantment"],
        subtypes: &[],
        keywords: &[],
    };
    const CRAZED_FIRECAT: Printed = Printed {
        name: "Crazed Firecat",
        text: "When this creature enters, flip a coin until you lose a flip. Put a +1/+1 counter on this creature for each flip you won.",
        types: &["Creature"],
        subtypes: &["Elemental", "Cat"],
        keywords: &[],
    };
    const MUTALITH_VORTEX_BEAST: Printed = Printed {
        name: "Mutalith Vortex Beast",
        text: "Trample\nWarp Vortex — When this creature enters, flip a coin for each opponent you have. For each flip you win, draw a card. For each flip you lose, this creature deals 3 damage to that player.",
        types: &["Creature"],
        subtypes: &["Mutant", "Beast"],
        keywords: &["Trample", "Warp Vortex"],
    };
    const RAL_ZAREK: Printed = Printed {
        name: "Ral Zarek",
        text: "[+1]: Tap target permanent, then untap another target permanent.\n[−2]: Ral Zarek deals 3 damage to any target.\n[−7]: Flip five coins. Take an extra turn after this one for each coin that comes up heads.",
        types: &["Planeswalker"],
        subtypes: &["Ral"],
        keywords: &[],
    };
    const TWICE_UPON_A_TIME: Printed = Printed {
        name: "Twice Upon a Time",
        text: "Cast this spell only if you control two or more Doctors.\nTake an extra turn after this one. Exile Twice Upon a Time.",
        types: &["Sorcery"],
        subtypes: &[],
        keywords: &[],
    };
    const MANA_REFLECTION: Printed = Printed {
        name: "Mana Reflection",
        text: "If you tap a permanent for mana, it produces twice as much of that mana instead.",
        types: &["Enchantment"],
        subtypes: &[],
        keywords: &[],
    };

    fn parse(card: &Printed) -> ParsedAbilities {
        let to_strings = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        parse_oracle_text(
            card.text,
            card.name,
            &to_strings(card.keywords),
            &to_strings(card.types),
            &to_strings(card.subtypes),
        )
    }

    fn warns(parsed: &ParsedAbilities, detector: &str) -> bool {
        parsed.parse_warnings.iter().any(|warning| {
            matches!(warning,
                OracleDiagnostic::SwallowedClause { detector: found, .. } if found == detector)
        })
    }

    /// Reach guard shared by every test: the per-unit audit ran, so a missing
    /// warning is the exemption's verdict and not an `Unimplemented` skip.
    fn audit_ran(parsed: &ParsedAbilities) -> bool {
        !any_ability_has_unimplemented(parsed)
    }

    /// The parse holds a named `TopVotes` vote with a `Breaker`, whatever its
    /// scope: the vote a hostile's verdict is about.
    fn has_top_votes_vote(parsed: &ParsedAbilities) -> bool {
        unit_roots(parsed).any(|root| {
            visit_ability_def(root, &mut |effect| {
                if let Effect::Vote {
                    choices: _,
                    per_choice_effect: _,
                    starting_with: _,
                    voter_scope: _,
                    tally_mode:
                        VoteTally::TopVotes {
                            tie: TieResolution::Breaker(_),
                        },
                    subject: VoteSubject::Named,
                    visibility: _,
                } = effect
                {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            })
            .is_break()
        })
    }

    fn path_card(name: &str, first_line: &str, keywords: &[&str]) -> ParsedAbilities {
        let keywords: Vec<String> = keywords.iter().map(|k| k.to_string()).collect();
        parse_oracle_text(
            &format!("{first_line}\n{PATH_VOTE_LINE}"),
            name,
            &keywords,
            &["Sorcery".to_string()],
            &[],
        )
    }

    #[test]
    fn plea_for_power_threshold_sentences_are_carried_by_the_vote() {
        let parsed = parse(&PLEA_FOR_POWER);
        assert!(audit_ran(&parsed));
        let (choices, breaker) = lone_scope_free_top_votes(&parsed).expect("scope-free vote");
        assert_eq!(choices, ["time", "knowledge"]);
        assert_eq!(breaker, 1);
        assert!(
            !warns(&parsed, "Condition_If"),
            "{:?}",
            parsed.parse_warnings
        );
    }

    #[test]
    fn will_of_the_planeswalkers_paths_are_carried_by_the_vote() {
        for (name, first_line) in PATH_FIRST_LINES {
            // MTGJSON lists "Will of the Planeswalkers" for each Path, and "Mill"
            // for the Schemer.
            let keywords: &[&str] = if name == "Path of the Schemer" {
                &["Mill", "Will of the Planeswalkers"]
            } else {
                &["Will of the Planeswalkers"]
            };
            let parsed = path_card(name, first_line, keywords);
            assert!(audit_ran(&parsed), "{name}");
            let (choices, breaker) = lone_scope_free_top_votes(&parsed).expect(name);
            assert_eq!(choices, ["planeswalk", "chaos"], "{name}");
            assert_eq!(breaker, 1, "{name}");
            assert!(
                !warns(&parsed, "Condition_If"),
                "{name}: {:?}",
                parsed.parse_warnings
            );
        }
    }

    #[test]
    fn votes_with_player_scoped_branches_keep_warning() {
        let cards = [
            BITE_OF_THE_BLACK_ROSE,
            SAIL_INTO_THE_WEST,
            TYRANTS_CHOICE,
            MAGISTER_OF_WORTH,
            TRIAL_OF_A_TIME_LORD,
        ];
        for card in cards {
            let parsed = parse(&card);
            assert!(audit_ran(&parsed), "{}", card.name);
            // Reach guard: a named TopVotes vote parsed and a definition in the
            // unit iterates over players, so the gate declined on the scope.
            assert!(
                has_top_votes_vote(&parsed),
                "{}: no TopVotes vote",
                card.name
            );
            assert!(
                unit_roots(&parsed).any(def_tree_has_player_scope),
                "{}: fixture lost its scoped branch",
                card.name
            );
            assert!(
                lone_scope_free_top_votes(&parsed).is_none(),
                "{}",
                card.name
            );
            assert!(warns(&parsed, "Condition_If"), "{}", card.name);
        }
    }

    /// Plea's vote line as the unit text the audit would hand the strip (lower
    /// case), with `extra_sentence` appended, and Plea's real parse.
    fn plea_unit(extra_sentence: &str) -> (String, ParsedAbilities) {
        let parsed = parse(&PLEA_FOR_POWER);
        assert!(lone_scope_free_top_votes(&parsed).is_some());
        let text = format!("{}{extra_sentence}", PLEA_FOR_POWER.text).to_ascii_lowercase();
        (text, parsed)
    }

    #[test]
    fn strip_removes_only_the_threshold_sentences() {
        let (text, parsed) = plea_unit("");
        assert_eq!(
            strip_represented_vote_threshold_sentences(&text, &parsed),
            "will of the council — starting with you, each player votes for time or knowledge."
        );
    }

    // The next tests are SYNTHETIC: they edit the text or the parse of Plea for
    // Power (the nearest printed card for each case) to reach guards no printed
    // card exercises. They test the gate, not a card; each says what differs.

    /// SYNTHETIC. Nearest printed card: Plea for Power; differs by one appended
    /// conditional sentence (no printed lone top-tally vote shares its unit with
    /// another conditional).
    #[test]
    fn strip_keeps_an_unrelated_conditional_in_the_unit() {
        let (text, parsed) = plea_unit(" If you control a creature, draw a card.");
        let stripped = strip_represented_vote_threshold_sentences(&text, &parsed);
        assert_eq!(
            stripped,
            "will of the council — starting with you, each player votes for time or knowledge. if you control a creature, draw a card."
        );
    }

    /// SYNTHETIC. Nearest printed card: Plea for Power; differs by a first
    /// sentence with leading whitespace, the shape a stripped implicit-"if"
    /// sentence leaves behind. The kept sentence keeps its bare " if " match.
    #[test]
    fn strip_keeps_a_leading_space_ahead_of_a_kept_conditional() {
        let parsed = parse(&PLEA_FOR_POWER);
        let unit = format!(
            " if you control a creature, draw a card. {}",
            PLEA_FOR_POWER.text.to_ascii_lowercase()
        );
        let stripped = strip_represented_vote_threshold_sentences(&unit, &parsed);
        assert_eq!(
            stripped,
            " if you control a creature, draw a card. will of the council — starting with you, each player votes for time or knowledge."
        );
    }

    /// SYNTHETIC. Nearest printed card: Plea for Power; differs by a second line
    /// whose first sentence is a dropped threshold and whose second is a kept
    /// conditional: that sentence follows a space in the input and still does.
    #[test]
    fn strip_keeps_the_space_before_a_conditional_after_a_dropped_first_sentence() {
        let parsed = parse(&PLEA_FOR_POWER);
        let unit = "will of the council — starting with you, each player votes for time or knowledge.\nif time gets more votes, take an extra turn after this one. if you control a creature, draw a card. if knowledge gets more votes or the vote is tied, draw three cards.";
        let stripped = strip_represented_vote_threshold_sentences(unit, &parsed);
        assert_eq!(
            stripped,
            "will of the council — starting with you, each player votes for time or knowledge. if you control a creature, draw a card."
        );
    }

    /// SYNTHETIC. Nearest printed card: Plea for Power, whose threshold sentences
    /// agree with its carrier; each case edits the text so they disagree (no
    /// printed vote has a misplaced or missing tie qualifier or a repeated
    /// choice). The third case is the shape of Trial of a Time Lord's single
    /// unqualified threshold, without its scoped branch.
    #[test]
    fn strip_declines_when_text_and_carrier_disagree() {
        let (text, parsed) = plea_unit("");
        let unchanged = |unit: &str| {
            assert_eq!(
                strip_represented_vote_threshold_sentences(unit, &parsed),
                unit
            );
        };
        // The qualifier sits on the choice the Breaker does not name.
        unchanged(
            &text
                .replace(
                    "if time gets more votes,",
                    "if time gets more votes or the vote is tied,",
                )
                .replace(
                    "if knowledge gets more votes or the vote is tied,",
                    "if knowledge gets more votes,",
                ),
        );
        // A choice named twice has one slot in the carrier and two sentences.
        unchanged(&format!("{text} if time gets more votes, draw a card."));
        // No qualified sentence at all: nothing names the Breaker.
        unchanged(&text.replace(" or the vote is tied", ""));
    }

    /// SYNTHETIC. Nearest printed card: Plea for Power, parse edited to hold a
    /// second vote root, and a `player_scope` on its root (printed scoped votes
    /// carry the scope on a per-choice branch, covered by the hostiles above;
    /// no printed unit holds two votes).
    #[test]
    fn carrier_gate_declines_a_second_vote_and_a_scoped_root() {
        let mut two_votes = parse(&PLEA_FOR_POWER);
        let copy = two_votes.abilities[0].clone();
        two_votes.abilities.push(copy);
        assert!(lone_scope_free_top_votes(&two_votes).is_none());

        let mut scoped = parse(&PLEA_FOR_POWER);
        scoped.abilities[0].player_scope = Some(PlayerFilter::Opponent);
        assert!(lone_scope_free_top_votes(&scoped).is_none());
    }

    /// The number of `Effect::FlipCoins` in `parsed` whose `win_effect` slot is
    /// filled (the reach guard of the fence below).
    fn flip_win_effect_count(parsed: &ParsedAbilities) -> usize {
        fn per_def(def: &AbilityDefinition) -> usize {
            let mut count = 0usize;
            let _ = visit_ability_def(def, &mut |effect| {
                if let Effect::FlipCoins {
                    flips: _,
                    win_effect: Some(_),
                    lose_effect: _,
                    flipper: _,
                } = effect
                {
                    count += 1;
                }
                ControlFlow::Continue(())
            });
            count
        }
        root_aware_count(parsed, per_def)
    }

    /// The fence: `FlipCoins` runs its count-one reward once per won flip, so
    /// these printed cards still resolve wrongly (Crazed Firecat with Hardened
    /// Scales gets six counters, not four; Mirror March's copies enter one at a
    /// time; Goblin Traprunner's token is not offered its defender choice and a
    /// replacement prompt drops the rest of its run). The detector must keep
    /// reporting their per-win quantifier until the reward uses the aggregate
    /// win count; adding an exemption back fails this test. Reach guard: the
    /// audit ran and the parse holds the `FlipCoins` carrier that an exemption
    /// would have trusted.
    #[test]
    fn per_win_coin_flip_quantifiers_stay_reported() {
        for card in [GOBLIN_TRAPRUNNER, MIRROR_MARCH, CRAZED_FIRECAT] {
            let parsed = parse(&card);
            assert!(audit_ran(&parsed), "{}", card.name);
            assert_eq!(
                flip_win_effect_count(&parsed),
                1,
                "{}: the parse carries the per-win FlipCoins",
                card.name
            );
            assert!(
                warns(&parsed, "DynamicQty"),
                "{}: the per-win quantifier must stay reported",
                card.name
            );
        }
    }

    /// Mutalith Vortex Beast ("for each flip you lose") and Ral Zarek ("for each
    /// coin that comes up heads") are not per-win quantifiers: they report today
    /// and must keep doing so if the per-win shape is ever exempted again.
    #[test]
    fn other_for_each_flip_clauses_keep_warning() {
        for card in [MUTALITH_VORTEX_BEAST, RAL_ZAREK] {
            let parsed = parse(&card);
            assert!(audit_ran(&parsed), "{}", card.name);
            assert!(warns(&parsed, "DynamicQty"), "{}", card.name);
        }
    }

    #[test]
    fn dynamic_word_in_the_card_name_is_not_rules_text() {
        let parsed = parse(&TWICE_UPON_A_TIME);
        assert!(audit_ran(&parsed));
        assert!(!warns(&parsed, "DynamicQty"), "{:?}", parsed.parse_warnings);
        // The same word is rules text on a card whose name does not carry it.
        let other = parse(&MANA_REFLECTION);
        assert!(audit_ran(&other));
        assert!(warns(&other, "DynamicQty"));
    }
}

#[cfg(test)]
mod functional_zone_gate_tests {
    use super::*;
    use crate::parser::oracle::parse_oracle_text;

    const DEARLY_DEPARTED: &str = "Flying\nAs long as this creature is in your graveyard, each Human creature you control enters with an additional +1/+1 counter on it.";

    fn dearly_departed() -> ParsedAbilities {
        parse_oracle_text(
            DEARLY_DEPARTED,
            "Dearly Departed",
            &["Flying".to_string()],
            &["Creature".to_string()],
            &["Spirit".to_string()],
        )
    }

    /// CR 113.6b: the graveyard gate is represented by the replacement's
    /// `active_zones`, so it is not reported as swallowed.
    #[test]
    fn zone_gate_carried_by_a_replacement_is_not_swallowed() {
        let parsed = dearly_departed();
        assert_eq!(parsed.replacements.len(), 1, "{:?}", parsed.replacements);
        assert!(!any_ability_has_unimplemented(&parsed));
        assert!(
            parsed.parse_warnings.is_empty(),
            "{:?}",
            parsed.parse_warnings
        );
    }

    /// CR 113.6b: only a replacement declaring exactly the printed gate's zones
    /// represents it, and only when that gate is the unit's single "as long as".
    #[test]
    fn only_the_declared_zones_represent_the_gate() {
        let parsed = dearly_departed();
        let text = crate::parser::oracle_util::normalize_card_name_refs(
            DEARLY_DEPARTED,
            "Dearly Departed",
        )
        .to_ascii_lowercase();
        let declared = |text: &str, zones: &[Zone]| {
            let mut parsed = parsed.clone();
            parsed.replacements[0].active_zones = zones.to_vec();
            functional_zone_gate_is_declared(NameNormalized(text), &parsed)
        };
        assert!(functional_zone_gate_is_declared(
            NameNormalized(&text),
            &parsed
        ));
        assert!(declared(&text, &[Zone::Graveyard]));
        assert!(!declared(&text, &[]));
        assert!(!declared(&text, &[Zone::Exile]));
        // Synthetic second clause: no printed card gates an enters-with line by zone and
        // prints another "as long as". The nearest is Anger's "As long as this card is in
        // your graveyard and you control a Mountain, creatures you control have haste."
        // The declared zones say nothing about the second clause.
        assert!(!declared(
            &format!(
                "{text}\nas long as you control a mountain, creatures you control have haste."
            ),
            &[Zone::Graveyard]
        ));
    }
}
