//! Wire-payload bounds for in-game `GameAction` bodies on the native WebSocket
//! path.
//!
//! The engine validates action *legality*, but a client controls the *size* of
//! the lists and strings inside a `GameAction`, and those reach clone-heavy
//! reducers before legality is fully resolved. This mirrors
//! `draft_action_payload_guard` (which bounds `DraftAction` lists) for the main
//! game action: reject adversarial multi-thousand-entry payloads up front.
//!
//! The cap is deliberately generous — far above any realistic game state,
//! including degenerate token-army boards — so it never rejects legitimate play;
//! it only blocks payloads engineered to force large allocations/clones.
use engine::types::actions::{
    DebugAction, DebugTokenRequest, GameAction, MAX_DEBUG_COUNTER_AMOUNT, MAX_DEBUG_CREATE_COUNT,
    MAX_DEBUG_LIFE_AMOUNT,
};
use engine::types::counter::CounterType;
use engine::types::game_state::{ManaChoice, ProductionOverride};
use engine::types::mana::{ManaRestriction, ManaSourceSelection, SpellCostCriterion};
use engine::types::proposed_event::TokenCharacteristics;
use serde::Serialize;

/// Max number of entries accepted in any single client-supplied action list
/// (targets, attackers, blockers, selections, reorder permutations, pile
/// partitions, distributions, ...). Chosen far above any realistic action list
/// while still rejecting adversarial payloads.
pub const MAX_ACTION_LIST_LEN: usize = 10_000;

/// Max length, in bytes, of a free-form choice string on the wire (a chosen
/// option / named card / mode label). Comfortably above the longest real card
/// name.
pub const MAX_CHOICE_LEN: usize = 256;

/// Max serialized size for nested AST payloads in debug bodies.
/// Client-supplied strings, vectors, or filters must not
/// forward arbitrarily large payloads into the engine reducers.
pub const MAX_DEBUG_AST_JSON_LEN: usize = 16 * 1024;

/// Max cumulative bytes accepted across all free-form strings in one semantic
/// mana-source selection. Individual strings remain subject to
/// [`MAX_CHOICE_LEN`].
pub const MAX_MANA_SELECTION_STRING_BYTES: usize = 16 * 1024;

fn bound_list(field: &str, len: usize) -> Result<(), String> {
    if len > MAX_ACTION_LIST_LEN {
        return Err(format!(
            "{field} has {len} entries; at most {MAX_ACTION_LIST_LEN} allowed"
        ));
    }
    Ok(())
}

fn bound_batch_count(field: &str, count: u32) -> Result<(), String> {
    bound_list(field, count as usize)
}

fn bound_string(field: &str, value: &str) -> Result<(), String> {
    if value.len() > MAX_CHOICE_LEN {
        return Err(format!(
            "{field} is {} bytes; at most {MAX_CHOICE_LEN} allowed",
            value.len()
        ));
    }
    Ok(())
}

#[derive(Default)]
struct ManaSelectionPayloadBudget {
    entries: usize,
    string_bytes: usize,
}

impl ManaSelectionPayloadBudget {
    fn consume_list(&mut self, field: &str, len: usize) -> Result<(), String> {
        bound_list(field, len)?;
        self.entries = self
            .entries
            .checked_add(len)
            .ok_or_else(|| format!("{field} makes the cumulative entry count overflow"))?;
        if self.entries > MAX_ACTION_LIST_LEN {
            return Err(format!(
                "{field} makes the cumulative entry count {}; at most {MAX_ACTION_LIST_LEN} allowed",
                self.entries
            ));
        }
        Ok(())
    }

    fn consume_string(&mut self, field: &str, value: &str) -> Result<(), String> {
        bound_string(field, value)?;
        self.string_bytes = self
            .string_bytes
            .checked_add(value.len())
            .ok_or_else(|| format!("{field} makes the cumulative string byte count overflow"))?;
        if self.string_bytes > MAX_MANA_SELECTION_STRING_BYTES {
            return Err(format!(
                "{field} makes the cumulative string byte count {}; at most {MAX_MANA_SELECTION_STRING_BYTES} allowed",
                self.string_bytes
            ));
        }
        Ok(())
    }
}

fn guard_production_override_payload(
    field: &str,
    production_override: &ProductionOverride,
    budget: &mut ManaSelectionPayloadBudget,
) -> Result<(), String> {
    match production_override {
        ProductionOverride::SingleColor(_) => {}
        ProductionOverride::Combination(mana) => {
            budget.consume_list(&format!("{field}.Combination"), mana.len())?;
        }
    }
    Ok(())
}

fn guard_mana_restrictions_payload(
    field: &str,
    restrictions: &[ManaRestriction],
    budget: &mut ManaSelectionPayloadBudget,
) -> Result<(), String> {
    budget.consume_list(field, restrictions.len())?;
    let mut pending: Vec<_> = restrictions.iter().collect();
    while let Some(restriction) = pending.pop() {
        match restriction {
            ManaRestriction::OnlyForSpellType(spell_type) => {
                budget.consume_string(
                    "TapLandForMana.selection.restrictions.spell_type",
                    spell_type,
                )?;
            }
            ManaRestriction::OnlyForCreatureType(creature_type) => {
                budget.consume_string(
                    "TapLandForMana.selection.restrictions.creature_type",
                    creature_type,
                )?;
            }
            ManaRestriction::OnlyForTypeSpellsOrAbilities {
                spell_type,
                ability: _,
            } => {
                budget.consume_string(
                    "TapLandForMana.selection.restrictions.spell_type",
                    spell_type,
                )?;
            }
            ManaRestriction::OnlyForSpellMatchingCostCriteria {
                spell_type,
                criteria,
            } => {
                if let Some(spell_type) = spell_type {
                    budget.consume_string(
                        "TapLandForMana.selection.restrictions.spell_type",
                        spell_type,
                    )?;
                }
                budget.consume_list(
                    "TapLandForMana.selection.restrictions.criteria",
                    criteria.len(),
                )?;
                for criterion in criteria {
                    match criterion {
                        SpellCostCriterion::ManaValue {
                            comparator: _,
                            value: _,
                        }
                        | SpellCostCriterion::HasXInCost => {}
                    }
                }
            }
            ManaRestriction::OnlyForAny(children) => {
                budget.consume_list(
                    "TapLandForMana.selection.restrictions.OnlyForAny",
                    children.len(),
                )?;
                pending.extend(children);
            }
            ManaRestriction::OnlyForSpell
            | ManaRestriction::OnlyForSpellColor(_)
            | ManaRestriction::OnlyForActivation
            | ManaRestriction::OnlyForTaggedActivation(_)
            | ManaRestriction::OnlyForXCosts
            | ManaRestriction::OnlyForSpellWithKeywordKind(_)
            | ManaRestriction::OnlyForSpellWithKeywordKindFromZone(_, _)
            | ManaRestriction::OnlyForSpellWithManaValue {
                comparator: _,
                value: _,
            }
            | ManaRestriction::OnlyForSpellWithColorCount {
                comparator: _,
                count: _,
            }
            | ManaRestriction::OnlyForSpellFromZone(_)
            | ManaRestriction::CannotCastSpellFromZone(_)
            | ManaRestriction::OnlyForFaceDownSpell
            | ManaRestriction::OnlyForSpellProperty(_)
            | ManaRestriction::OnlyForSpecialAction(_)
            | ManaRestriction::Impossible
            | ManaRestriction::ConvokePayment => {}
        }
    }
    Ok(())
}

fn guard_mana_source_selection_payload(selection: &ManaSourceSelection) -> Result<(), String> {
    let mut budget = ManaSelectionPayloadBudget::default();
    if let Some(atomic_combination) = &selection.atomic_combination {
        budget.consume_list(
            "TapLandForMana.selection.atomic_combination",
            atomic_combination.len(),
        )?;
    }
    guard_mana_restrictions_payload(
        "TapLandForMana.selection.restrictions",
        &selection.restrictions,
        &mut budget,
    )?;
    budget.consume_list(
        "TapLandForMana.selection.taps_for_mana",
        selection.taps_for_mana.len(),
    )?;
    for (index, tap) in selection.taps_for_mana.iter().enumerate() {
        guard_production_override_payload(
            &format!("TapLandForMana.selection.taps_for_mana[{index}].production_override"),
            &tap.production_override,
            &mut budget,
        )?;
    }
    Ok(())
}

fn bound_serialized_json<T: Serialize>(field: &str, value: &T) -> Result<(), String> {
    struct LimitingWriter {
        written: usize,
    }

    impl std::io::Write for LimitingWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let Some(written) = self.written.checked_add(buf.len()) else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "serialized size overflow",
                ));
            };
            self.written = written;
            if self.written > MAX_DEBUG_AST_JSON_LEN {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "serialized size limit exceeded",
                ));
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut writer = LimitingWriter { written: 0 };
    serde_json::to_writer(&mut writer, value)
        .map_err(|err| format!("{field} size validation failed or exceeded limit: {err}"))
}

fn guard_counter_type_payload(field: &str, counter_type: &CounterType) -> Result<(), String> {
    match counter_type {
        CounterType::Generic(name) => bound_string(&format!("{field}.Generic"), name)?,
        CounterType::Plus1Plus1
        | CounterType::Minus1Minus1
        | CounterType::PowerToughness { .. }
        | CounterType::Loyalty
        | CounterType::Defense
        | CounterType::Stun
        | CounterType::Lore
        | CounterType::Time
        | CounterType::Fade
        | CounterType::Age
        | CounterType::Shield
        | CounterType::Finality
        | CounterType::Keyword(_) => {}
    }
    Ok(())
}

fn guard_enter_with_counters_payload(
    field: &str,
    enter_with_counters: &[(CounterType, u32)],
) -> Result<(), String> {
    bound_list(field, enter_with_counters.len())?;
    for (index, (counter_type, _)) in enter_with_counters.iter().enumerate() {
        guard_counter_type_payload(&format!("{field}[{index}].counter_type"), counter_type)?;
    }
    Ok(())
}

fn guard_mana_choice_payload(field: &str, choice: &ManaChoice) -> Result<(), String> {
    match choice {
        ManaChoice::SingleColor(_) => {}
        ManaChoice::Combination(mana) => {
            bound_list(field, mana.len())?;
        }
    }
    Ok(())
}

fn guard_token_characteristics_payload(
    field: &str,
    characteristics: &TokenCharacteristics,
) -> Result<(), String> {
    bound_string(
        &format!("{field}.display_name"),
        &characteristics.display_name,
    )?;
    bound_list(
        &format!("{field}.core_types"),
        characteristics.core_types.len(),
    )?;
    bound_list(&format!("{field}.subtypes"), characteristics.subtypes.len())?;
    for subtype in &characteristics.subtypes {
        bound_string(&format!("{field}.subtypes[]"), subtype)?;
    }
    bound_list(
        &format!("{field}.supertypes"),
        characteristics.supertypes.len(),
    )?;
    bound_list(&format!("{field}.colors"), characteristics.colors.len())?;
    bound_list(&format!("{field}.keywords"), characteristics.keywords.len())?;
    for (index, keyword) in characteristics.keywords.iter().enumerate() {
        bound_serialized_json(&format!("{field}.keywords[{index}]"), keyword)?;
    }
    Ok(())
}

fn guard_debug_token_request_payload(request: &DebugTokenRequest) -> Result<(), String> {
    match request {
        DebugTokenRequest::Preset {
            preset_id,
            enter_with_counters,
            ..
        } => {
            bound_string("Debug.CreateToken.request.preset_id", preset_id)?;
            guard_enter_with_counters_payload(
                "Debug.CreateToken.request.enter_with_counters",
                enter_with_counters,
            )?;
        }
        DebugTokenRequest::Custom {
            characteristics,
            enter_with_counters,
            ..
        } => {
            guard_token_characteristics_payload(
                "Debug.CreateToken.request.characteristics",
                characteristics,
            )?;
            guard_enter_with_counters_payload(
                "Debug.CreateToken.request.enter_with_counters",
                enter_with_counters,
            )?;
        }
    }
    Ok(())
}

fn guard_debug_action_payload(action: &DebugAction) -> Result<(), String> {
    match action {
        DebugAction::CreateCard {
            card_name, count, ..
        } => {
            bound_string("Debug.CreateCard.card_name", card_name)?;
            bound_batch_count("Debug.CreateCard.count", *count)?;
            if *count > MAX_DEBUG_CREATE_COUNT {
                return Err(format!(
                    "Debug.CreateCard.count {count} exceeds the maximum {MAX_DEBUG_CREATE_COUNT}"
                ));
            }
        }
        DebugAction::AddMana { mana, .. } => {
            bound_list("Debug.AddMana.mana", mana.len())?;
        }
        DebugAction::CreateToken { request, count, .. } => {
            bound_batch_count("Debug.CreateToken.count", *count)?;
            if *count > MAX_DEBUG_CREATE_COUNT {
                return Err(format!(
                    "Debug.CreateToken.count {count} exceeds the maximum {MAX_DEBUG_CREATE_COUNT}"
                ));
            }
            guard_debug_token_request_payload(request)?;
        }
        DebugAction::CreateTokenCopy { count, .. } => {
            bound_batch_count("Debug.CreateTokenCopy.count", *count)?;
            if *count > MAX_DEBUG_CREATE_COUNT {
                return Err(format!(
                    "Debug.CreateTokenCopy.count {count} exceeds the maximum {MAX_DEBUG_CREATE_COUNT}"
                ));
            }
        }
        DebugAction::ModifyCounters { counter_type, .. } => {
            guard_counter_type_payload("Debug.ModifyCounters.counter_type", counter_type)?;
        }
        DebugAction::GrantKeyword { keyword, .. } => {
            bound_serialized_json("Debug.GrantKeyword.keyword", keyword)?;
        }
        DebugAction::RemoveKeyword { keyword, .. } => {
            bound_serialized_json("Debug.RemoveKeyword.keyword", keyword)?;
        }
        DebugAction::GainLife { amount, .. } | DebugAction::LoseLife { amount, .. } => {
            if *amount > MAX_DEBUG_LIFE_AMOUNT {
                return Err(format!(
                    "Debug.LifeChange.amount {amount} exceeds the maximum {MAX_DEBUG_LIFE_AMOUNT}"
                ));
            }
        }
        // `counter_kind` is a unit-variant enum (a bounded scalar), so only the
        // count needs a bound.
        DebugAction::GivePlayerCounters { count, .. } | DebugAction::GiveEnergy { count, .. } => {
            if *count > MAX_DEBUG_COUNTER_AMOUNT {
                return Err(format!(
                    "Debug.CounterGain.count {count} exceeds the maximum {MAX_DEBUG_COUNTER_AMOUNT}"
                ));
            }
        }
        DebugAction::MoveToZone { .. }
        | DebugAction::RemoveObject { .. }
        | DebugAction::Sacrifice { .. }
        | DebugAction::Reveal { .. }
        | DebugAction::DrawCards { .. }
        | DebugAction::Mill { .. }
        | DebugAction::ShuffleLibrary { .. }
        | DebugAction::Proliferate { .. }
        | DebugAction::SetBasePowerToughness { .. }
        | DebugAction::SetTapped { .. }
        | DebugAction::SetPrepared { .. }
        | DebugAction::SetController { .. }
        | DebugAction::SetSummoningSickness { .. }
        | DebugAction::SetFaceState { .. }
        | DebugAction::Attach { .. }
        | DebugAction::Detach { .. }
        | DebugAction::SetLife { .. }
        | DebugAction::ModifyPlayerCounters { .. }
        | DebugAction::ModifyEnergy { .. }
        | DebugAction::SetInfiniteMana { .. }
        | DebugAction::SetPhase { .. }
        | DebugAction::RunStateBasedActions => {}
    }
    Ok(())
}

/// Validate client-supplied `GameAction` payload sizes before engine dispatch.
/// Variants carrying only bounded scalars (object ids, indices, booleans) are
/// listed explicitly so newly added variants must be classified at compile time.
pub fn guard_game_action_payload(action: &GameAction) -> Result<(), String> {
    match action {
        GameAction::SetReplacementAutoChoice { selector } => {
            if let Some(id) = selector {
                bound_string("SetReplacementAutoChoice.selector", &id.0)?;
            }
        }
        GameAction::ChooseReplacementAndRemember { choice } => {
            if let engine::types::actions::ReplacementAutoChoice::Order { order } = choice {
                bound_list("ChooseReplacementAndRemember.order", order.len())?;
            }
        }

        // Un-card actions: the only client-supplied free-form text is the spoken
        // word or number of a gesture.
        GameAction::UnAction { action } => {
            if let engine::types::un_actions::UnAction::PerformTell {
                tell: engine::types::un_actions::UnTell::Said { text },
            } = action
            {
                bound_string("UnAction.PerformTell.text", text)?;
            }
        }

        GameAction::CastSpell { targets, .. } => {
            bound_list("CastSpell.targets", targets.len())?;
        }
        GameAction::SelectTargets { targets } => {
            bound_list("SelectTargets.targets", targets.len())?;
        }
        GameAction::DeclareAttackers { attacks, bands } => {
            bound_list("DeclareAttackers.attacks", attacks.len())?;
            // CR 702.22c: bound both the number of declared bands and the size
            // of each individual band so a malicious client cannot send an
            // unbounded nested payload.
            bound_list("DeclareAttackers.bands", bands.len())?;
            for (index, band) in bands.iter().enumerate() {
                bound_list(&format!("DeclareAttackers.bands[{index}]"), band.len())?;
            }
        }
        GameAction::DeclareBlockers { assignments } => {
            bound_list("DeclareBlockers.assignments", assignments.len())?;
        }
        GameAction::AssignCombatDamage { assignments, .. } => {
            bound_list("AssignCombatDamage.assignments", assignments.len())?;
        }
        GameAction::AssignBlockerDamage { assignments } => {
            bound_list("AssignBlockerDamage.assignments", assignments.len())?;
        }
        GameAction::ReorderHand { order } => {
            bound_list("ReorderHand.order", order.len())?;
        }
        GameAction::OrderTriggers { order } => {
            bound_list("OrderTriggers.order", order.len())?;
        }
        // CR 601.2b + CR 601.2f: the caster's elected reduction order and hybrid
        // announcement. The engine rejects a non-permutation and an illegal
        // announcement, but bound the transport payload here too — both list
        // lengths and each index, so a client cannot force an allocation with a
        // huge index before the engine ever sees it.
        GameAction::OrderCostReductions {
            order,
            hybrid_announcement,
        } => {
            bound_list("OrderCostReductions.order", order.len())?;
            for index in order {
                bound_list("OrderCostReductions.order index", *index)?;
            }
            bound_list(
                "OrderCostReductions.hybrid_announcement",
                hybrid_announcement.len(),
            )?;
        }
        GameAction::ArrangeLibraryTop { arrangements } => {
            let mut budget = ManaSelectionPayloadBudget::default();
            budget.consume_list("ArrangeLibraryTop.arrangements", arrangements.len())?;
            for arrangement in arrangements {
                budget.consume_list("ArrangeLibraryTop.top", arrangement.top.len())?;
                budget.consume_list("ArrangeLibraryTop.bottom", arrangement.bottom.len())?;
            }
        }
        GameAction::SelectCards { cards } => {
            bound_list("SelectCards.cards", cards.len())?;
        }
        GameAction::SelectCoinFlips { keep_indices } => {
            bound_list("SelectCoinFlips.keep_indices", keep_indices.len())?;
        }
        // CR 706.6: a client-supplied set of die-roll indices to ignore. The
        // engine re-validates every index against `ignorable_indices`; this is
        // the coarse WS-level length bound, mirroring the coin-flip sibling.
        GameAction::SelectDieRolls { ignore_indices } => {
            bound_list("SelectDieRolls.ignore_indices", ignore_indices.len())?;
        }
        GameAction::SelectModes { indices } => {
            bound_list("SelectModes.indices", indices.len())?;
        }
        // CR 733.2a: a client-supplied loop-shortcut declaration. The prior comment here
        // ("`count` is a small enum — nothing unbounded") was FALSE: `IterationCount::Fixed`
        // wraps an unbounded `u32` and IS the real DoS vector — bounded here as a coarse
        // WS-level belt (mirrors `ChooseManaColor.count`; the engine's MAX_SHORTCUT_CYCLES is
        // the authoritative cap). The nested template vecs (a `Targets` pin's `Vec<TargetPin>`,
        // each `Scheduled` pin's schedule `Vec`, and each schedule step's `Ranking` — three
        // levels, not two, since a step's subject became a list) are bounded as
        // DEFENSE-IN-DEPTH: the
        // 8 KB inbound WS frame cap (phase-server/src/main.rs:409/1420) already keeps a remote
        // nested payload to a few hundred structs, and this guard runs POST-deserialize
        // (client_message_wire_guard.rs:50), so it bounds downstream compute/clone work — not
        // the transient serde allocation — for in-process callers that bypass the frame cap.
        // Exhaustive matches (no wildcard) force a future variant to be classified here.
        GameAction::DeclareShortcut { count, template } => {
            use engine::analysis::decision_template::{
                IterationCount, PinnedDecision, Ranking, TargetPin, TargetSchedule,
            };
            // Exhaustive (no wildcard): a future `IterationCount` count variant build-breaks
            // here so its wire bound is a conscious decision, not a silent gap.
            match count {
                IterationCount::Fixed(n) => bound_batch_count("DeclareShortcut.count", *n)?,
                IterationCount::WithoutEnd => {}
            }
            if let Some(template) = template {
                bound_list("DeclareShortcut.template.decisions", template.decisions.len())?;
                for decision in &template.decisions {
                    match decision {
                        PinnedDecision::Targets { targets, .. } => {
                            bound_list("DeclareShortcut.template.targets", targets.len())?;
                            for target in targets {
                                // CR 733.2a: each schedule STEP now carries a `Ranking` — its
                                // own `Vec<AnnouncementSubject>` — so the outer schedule bound
                                // no longer covers the whole payload. Every arm bounds its
                                // rankings, INCLUDING `Constant`: it was a no-op only while it
                                // carried no vector, and leaving it out would make the one arm
                                // a hostile client can send unbounded. `Ranking::iter` is the
                                // newtype's length surface (the field is private).
                                let bound_ranking = |ranking: &Ranking| {
                                    bound_list(
                                        "DeclareShortcut.template.ranking",
                                        ranking.iter().count(),
                                    )
                                };
                                match target {
                                    TargetPin::Scheduled(TargetSchedule::Constant(r)) => {
                                        bound_ranking(r)?;
                                    }
                                    TargetPin::Scheduled(TargetSchedule::RoundRobin(v)) => {
                                        bound_list("DeclareShortcut.template.schedule", v.len())?;
                                        for ranking in v {
                                            bound_ranking(ranking)?;
                                        }
                                    }
                                    TargetPin::Scheduled(TargetSchedule::Piecewise(v)) => {
                                        bound_list("DeclareShortcut.template.schedule", v.len())?;
                                        for (_, ranking) in v {
                                            bound_ranking(ranking)?;
                                        }
                                    }
                                    TargetPin::ByIdentity(_) | TargetPin::Player(_) => {}
                                }
                            }
                        }
                        PinnedDecision::Order { .. }
                        | PinnedDecision::Mode { .. }
                        | PinnedDecision::MayChoice { .. }
                        | PinnedDecision::UnlessBreak { .. }
                        // CR 608.2d: a mana-color pin carries a fixed enum, no unbounded payload.
                        | PinnedDecision::ManaColor { .. }
                        | PinnedDecision::ConvokeTaps { .. }
                        | PinnedDecision::CleanupDiscard { .. } => {}
                    }
                }
            }
        }
        GameAction::ChooseOutsideGameCards { selections } => {
            bound_list("ChooseOutsideGameCards.selections", selections.len())?;
        }
        GameAction::ChooseCounterMoveDistribution { selections } => {
            bound_list("ChooseCounterMoveDistribution.selections", selections.len())?;
        }
        GameAction::ChooseCountersToRemove { response } => match response {
            engine::types::game_state::CounterRemovalResponse::Decline => {}
            engine::types::game_state::CounterRemovalResponse::Remove(rows) => {
                bound_list("ChooseCountersToRemove.response.rows", rows.len())?;
            }
        },
        GameAction::CrewVehicle { creature_ids, .. } => {
            bound_list("CrewVehicle.creature_ids", creature_ids.len())?;
        }
        GameAction::SaddleMount { creature_ids, .. } => {
            bound_list("SaddleMount.creature_ids", creature_ids.len())?;
        }
        GameAction::SubmitSideboard { main, sideboard } => {
            bound_list("SubmitSideboard.main", main.len())?;
            bound_list("SubmitSideboard.sideboard", sideboard.len())?;
            for (index, card) in main.iter().enumerate() {
                if card.name.len() > MAX_CHOICE_LEN {
                    return Err(format!(
                        "SubmitSideboard.main[{index}].name is {} bytes; at most {MAX_CHOICE_LEN} allowed",
                        card.name.len()
                    ));
                }
            }
            for (index, card) in sideboard.iter().enumerate() {
                if card.name.len() > MAX_CHOICE_LEN {
                    return Err(format!(
                        "SubmitSideboard.sideboard[{index}].name is {} bytes; at most {MAX_CHOICE_LEN} allowed",
                        card.name.len()
                    ));
                }
            }
        }
        GameAction::SubmitPilePartition { pile_a, .. } => {
            bound_list("SubmitPilePartition.pile_a", pile_a.len())?;
        }
        GameAction::SelectCategoryPermanents { choices } => {
            bound_list("SelectCategoryPermanents.choices", choices.len())?;
        }
        GameAction::ChooseKeptCreatures { kept } => {
            bound_list("ChooseKeptCreatures.kept", kept.len())?;
        }
        GameAction::ChooseKeptPermanents { kept } => {
            bound_list("ChooseKeptPermanents.kept", kept.len())?;
        }
        GameAction::SubmitPhyrexianChoices { choices } => {
            bound_list("SubmitPhyrexianChoices.choices", choices.len())?;
        }
        GameAction::ChooseManaColor { choice, count } => {
            guard_mana_choice_payload("ChooseManaColor.choice", choice)?;
            bound_batch_count("ChooseManaColor.count", *count)?;
        }
        GameAction::PayManaAbilityMana { payment } => {
            bound_list("PayManaAbilityMana.payment", payment.len())?;
        }
        GameAction::SetPhaseStops { stops } => {
            bound_list("SetPhaseStops.stops", stops.len())?;
        }
        GameAction::SetPriorityPassingMode { .. } => {}
        GameAction::TapLandForMana { selection, .. } | GameAction::ActivateManaSource { selection } => {
            guard_mana_source_selection_payload(selection)?;
        }
        GameAction::DistributeAmong { distribution, .. } => {
            bound_list("DistributeAmong.distribution", distribution.len())?;
        }
        GameAction::ChooseRemoveCounterCostDistribution { distribution } => {
            bound_list(
                "ChooseRemoveCounterCostDistribution.distribution",
                distribution.len(),
            )?;
            for (index, choice) in distribution.iter().enumerate() {
                guard_counter_type_payload(
                    &format!("ChooseRemoveCounterCostDistribution.distribution[{index}].counter_type"),
                    &choice.counter_type,
                )?;
            }
        }
        GameAction::RetargetSpell { new_targets, .. } => {
            bound_list("RetargetSpell.new_targets", new_targets.len())?;
        }
        // CR 702.106a / CR 702.106f: an agenda names at most two cards; the
        // reducer validates the exact count, this only bounds the wire payload.
        GameAction::ChooseSecretAgendaNames { names } => {
            if names.len() > 2 {
                return Err(format!(
                    "ChooseSecretAgendaNames.names has {} entries; at most 2 allowed",
                    names.len()
                ));
            }
            for (index, name) in names.iter().enumerate() {
                bound_string(&format!("ChooseSecretAgendaNames.names[{index}]"), name)?;
            }
        }
        GameAction::ChooseOption { choice, .. } => {
            bound_string("ChooseOption.choice", choice)?;
        }
        GameAction::EndContinuousEffect {
            source_name, cost, ..
        } => {
            bound_string("EndContinuousEffect.source_name", source_name)?;
            if let engine::types::mana::ManaCost::Cost { shards, .. } = cost {
                bound_list("EndContinuousEffect.cost.shards", shards.len())?;
            }
        }
        GameAction::CastSpellAsWebSlinging {
            web_slinging_cost, ..
        } => {
            if let Some(engine::types::mana::ManaCost::Cost { shards, .. }) = web_slinging_cost {
                bound_list(
                    "CastSpellAsWebSlinging.web_slinging_cost.shards",
                    shards.len(),
                )?;
            }
        }
        GameAction::SubmitSpellbookDraft { card } => {
            bound_string("SubmitSpellbookDraft.card", card)?;
        }
        GameAction::Debug(debug_action) => {
            guard_debug_action_payload(debug_action)?;
        }
        GameAction::PassPriority
        | GameAction::BeginResolveAll { .. }
        | GameAction::RespondResolveAllConsent { .. }
        | GameAction::RevokeResolveAllConsent { .. }
        | GameAction::PlayLand { .. }
        | GameAction::Foretell { .. }
        | GameAction::ActivateAbility { .. }
        | GameAction::ChooseUntap { .. }
        | GameAction::ChooseExert { .. }
        | GameAction::ChooseEnlist { .. }
        | GameAction::ChooseClashOpponent { .. }
        | GameAction::ChooseZoneOpponentChooser { .. }
        | GameAction::ChoosePileOpponent { .. }
        | GameAction::ChooseAnnouncingOpponent { .. }
        | GameAction::ChooseGiftRecipient { .. }
        | GameAction::ChooseAssistPlayer { .. }
        | GameAction::CommitAssistPayment { .. }
        | GameAction::MulliganDecision { .. }
        | GameAction::BackToManaPayment
        | GameAction::UntapLandForMana { .. }
        | GameAction::SpendPoolMana { .. }
        | GameAction::UnspendPoolMana { .. }
        | GameAction::ChooseTarget { .. }
        | GameAction::ChooseReplacement { .. }
        | GameAction::ChooseEntryController { .. }
        | GameAction::CancelCast
        | GameAction::Equip { .. }
        | GameAction::ActivateStation { .. }
        | GameAction::Transform { .. }
        | GameAction::PlayFaceDown { .. }
        | GameAction::TurnFaceUp { .. }
        | GameAction::ChoosePlayDraw { .. }
        | GameAction::ChooseStartingPlayer { .. }
        | GameAction::ChooseDrawStepPlayer { .. }
        | GameAction::ChoosePile { .. }
        | GameAction::SubmitBid { .. }
        | GameAction::SubmitVoteCandidate { .. }
        | GameAction::ChooseBranch { .. }
        | GameAction::SubmitLifeRedistribution { .. }
        | GameAction::ChooseDamageSource { .. }
        | GameAction::DecideOptionalCost { .. }
        | GameAction::RespondToSpliceOffer { .. }
        | GameAction::ChooseAdventureFace { .. }
        | GameAction::ChooseModalFace { .. }
        | GameAction::ChooseAlternativeCast { .. }
        | GameAction::ChooseCastingVariant { .. }
        | GameAction::KeepAllCopyTargets
        | GameAction::ChoosePermanentTypeSlot { .. }
        | GameAction::ActivateNinjutsu { .. }
        | GameAction::CastSpellAsSneak { .. }
        | GameAction::CastSpellForFree { .. }
        | GameAction::CastSpellAsMiracle { .. }
        | GameAction::CastSpellAsMadness { .. }
        | GameAction::DecideOptionalEffect { .. }
        | GameAction::ChooseResolutionOptionalPaymentBranch { .. }
        | GameAction::DecideOptionalEffectAndRemember { .. }
        | GameAction::PayUnlessCost { .. }
        | GameAction::SayPhrase { .. }
        | GameAction::ChooseUnlessCostBranch { .. }
        | GameAction::ChooseActivationCostBranch { .. }
        | GameAction::PayCombatTax { .. }
        | GameAction::ChooseRingBearer { .. }
        | GameAction::ChoosePair { .. }
        | GameAction::ChooseDungeon { .. }
        | GameAction::ChooseDungeonRoom { .. }
        | GameAction::UnlockRoomDoor { .. }
        | GameAction::ChooseRoomDoor { .. }
        | GameAction::TapForConvoke { .. }
        | GameAction::HarmonizeTap { .. }
        | GameAction::DeclareCompanion { .. }
        | GameAction::CompanionToHand
        | GameAction::RollPlanarDie
        | GameAction::DiscoverChoice { .. }
        | GameAction::GraveyardPaidCastChoice { .. }
        | GameAction::CascadeChoice { .. }
        | GameAction::RippleChoice { .. }
        | GameAction::FreeCastWindowChoice { .. }
        | GameAction::ChooseTopOrBottom { .. }
        | GameAction::ChooseMeldPair { .. }
        | GameAction::ChooseEntryAttackTarget { .. }
        // CR 702.140c: mutate merge side carries a single typed enum — nothing
        // client-controlled to bound.
        | GameAction::ChooseMutateMergeSide { .. }
        // CR 702.99a: cipher encode carries a single optional object id — nothing
        // unbounded to validate.
        | GameAction::CipherEncode { .. }
        | GameAction::ChooseLegend { .. }
        | GameAction::ChooseBattleProtector { .. }
        | GameAction::SetAutoPass { .. }
        | GameAction::CancelAutoPass
        | GameAction::SubmitPayAmount { .. }
        | GameAction::LearnDecision { .. }
        | GameAction::ChooseX { .. }
        | GameAction::CastPreparedCopy { .. }
        | GameAction::ChooseSpecializeColor { .. }
        | GameAction::CastParadigmCopy { .. }
        | GameAction::PassParadigmOffer
        | GameAction::GrantDebugPermission { .. }
        | GameAction::RevokeDebugPermission { .. }
        | GameAction::SetPriorityYield { .. }
        | GameAction::SetMayTriggerAutoChoice { .. }
        | GameAction::SetTriggerOrderTemplate { .. }
        | GameAction::SetLoopRecordingKey { .. }
        // CR 733.2b/c: a typed enum + a single `u32` — nothing unbounded.
        | GameAction::RespondToShortcut { .. }
        // CR 733.2a-c: opaque epoch/route/breakpoint ids and a typed response
        // carry only bounded scalars.
        | GameAction::PrecastCopyShortcut { .. }
        // CR 733.2a: the decline is payloadless — nothing to bound.
        | GameAction::DeclineShortcut
        | GameAction::Concede { .. } => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::game::combat::AttackTarget;
    use engine::types::game_state::ReplacementAutoChoiceId;
    use engine::types::identifiers::ObjectId;
    use engine::types::mana::{ManaCost, ManaCostShard};

    #[test]
    fn replacement_removal_bounds_opaque_selector_strings() {
        assert_eq!(
            guard_game_action_payload(&GameAction::SetReplacementAutoChoice {
                selector: Some(ReplacementAutoChoiceId("r".to_owned() + &"a".repeat(64)))
            }),
            Ok(())
        );
        assert_eq!(
            guard_game_action_payload(&GameAction::SetReplacementAutoChoice { selector: None }),
            Ok(())
        );
        assert!(
            guard_game_action_payload(&GameAction::SetReplacementAutoChoice {
                selector: Some(ReplacementAutoChoiceId("x".repeat(MAX_CHOICE_LEN + 1)))
            })
            .is_err()
        );
    }

    #[test]
    fn blocking_attacker_choice_uses_the_admitted_choose_target_action() {
        let action = GameAction::ChooseTarget {
            target: Some(engine::types::ability::TargetRef::Object(ObjectId(7))),
        };
        assert_eq!(guard_game_action_payload(&action), Ok(()));
    }

    #[test]
    fn bounded_meld_actions_are_accepted() {
        for action in [
            GameAction::ChooseMeldPair {
                source_id: ObjectId(1),
                partner_id: ObjectId(2),
            },
            GameAction::ChooseEntryAttackTarget {
                target: AttackTarget::Planeswalker(ObjectId(3)),
            },
        ] {
            assert_eq!(guard_game_action_payload(&action), Ok(()));
        }
    }

    #[test]
    fn web_slinging_cost_payload_is_bounded() {
        let action = |symbols| GameAction::CastSpellAsWebSlinging {
            hand_object: engine::types::identifiers::ObjectId(1),
            card_id: engine::types::identifiers::CardId(1),
            creature_to_return: engine::types::identifiers::ObjectId(2),
            web_slinging_cost: Some(ManaCost::Cost {
                shards: vec![ManaCostShard::White; symbols],
                generic: 0,
            }),
            payment_mode: Default::default(),
        };
        assert_eq!(guard_game_action_payload(&action(3)), Ok(()));
        assert!(guard_game_action_payload(&action(MAX_ACTION_LIST_LEN + 1)).is_err());
    }

    #[test]
    fn end_continuous_effect_presentation_payload_is_bounded() {
        let action = GameAction::EndContinuousEffect {
            group: engine::types::game_state::EndEffectGroupId(1),
            source_name: "Calming Licid".to_string(),
            cost: ManaCost::Cost {
                shards: vec![ManaCostShard::White],
                generic: 0,
            },
        };
        assert_eq!(guard_game_action_payload(&action), Ok(()));

        let oversized_name = GameAction::EndContinuousEffect {
            group: engine::types::game_state::EndEffectGroupId(1),
            source_name: "x".repeat(MAX_CHOICE_LEN + 1),
            cost: ManaCost::zero(),
        };
        assert!(guard_game_action_payload(&oversized_name).is_err());

        let oversized_cost = GameAction::EndContinuousEffect {
            group: engine::types::game_state::EndEffectGroupId(1),
            source_name: "Calming Licid".to_string(),
            cost: ManaCost::Cost {
                shards: vec![ManaCostShard::White; MAX_ACTION_LIST_LEN + 1],
                generic: 0,
            },
        };
        assert!(guard_game_action_payload(&oversized_cost).is_err());
    }
}
