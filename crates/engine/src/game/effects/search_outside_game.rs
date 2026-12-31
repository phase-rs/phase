use std::collections::HashSet;

use crate::game::deck_loading;
use crate::game::effects::change_zone::{self, ZoneMoveResult};
use crate::game::filter::{
    chosen_quality_sets_satisfy_relation, face_effective_mana_value, face_shared_quality_values,
    matches_target_filter, matches_target_filter_against_face, object_shared_quality_values_public,
    FilterContext,
};
use crate::game::quantity::resolve_quantity_with_targets;
use crate::game::zones;
use crate::types::ability::{
    BasicLandType, Comparator, Effect, EffectError, EffectKind, LibraryShuffleMode,
    OutsideGameSourcePool, ResolvedAbility, SearchSelectionConstraint, SharedQuality,
    SharedQualityRelation, TargetFilter,
};
use crate::types::actions::OutsideGameSelection;
use crate::types::card::{CardFace, LayoutKind};
use crate::types::card_printing::DeckSection;
use crate::types::card_type::{CardType, CoreType, Supertype};
use crate::types::events::GameEvent;
use crate::types::game_state::{
    GameState, OutsideGameCardUse, OutsideGameChoiceEntry, OutsideGameChoiceSource,
    OutsideGameChoiceStage, OutsideGameSelectionMode, WaitingFor,
};
use crate::types::identifiers::{CardId, ObjectId};
use crate::types::mana::ManaCost;
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

/// MTR 7.2 + CR 305.6 + CR 400.11a: Limited formats with sideboards
/// include an arbitrary number of the five basic lands (Plains, Island,
/// Swamp, Mountain, Forest) outside the game. Commander Draft has
/// `SideboardPolicy::Forbidden` and must not offer the Limited supply.
pub(crate) fn has_limited_basic_land_supply(state: &GameState) -> bool {
    state.format_config.format == crate::types::format::GameFormat::Limited
        && !matches!(
            state.format_config.sideboard_policy,
            crate::types::format::SideboardPolicy::Forbidden
        )
}

/// CR 305.6: Resolve a `CardFace` for one of the five Limited basic lands.
/// Prefers `state.card_db`, then `state.card_face_registry`, falling back to
/// the canonical CR 305.6 basic land face with its intrinsic tap mana ability
/// synthesized by `database::synthesis::synthesize_basic_land_mana`.
fn limited_basic_land_face(state: &GameState, land_type: BasicLandType) -> CardFace {
    let name = land_type.as_subtype_str();
    if let Some(face) = state
        .card_db
        .as_deref()
        .and_then(|db| db.get_face_by_name(name))
    {
        return face.clone();
    }
    if let Some(face) = state.card_face_registry.get(&name.to_lowercase()) {
        return face.clone();
    }
    let mut face = CardFace {
        name: name.to_string(),
        mana_cost: ManaCost::NoCost,
        card_type: CardType {
            supertypes: vec![Supertype::Basic],
            core_types: vec![CoreType::Land],
            subtypes: vec![name.to_string()],
        },
        color_identity: vec![land_type.mana_color()],
        ..Default::default()
    };
    crate::database::synthesis::synthesize_basic_land_mana(&mut face);
    face
}

/// CR 701.20a + CR 709.4a + CR 712.1 + CR 713.1: Full printed identity for an
/// outside-the-game `CardFace` shown in choice prompts and public reveals
/// (`"Front // Back"` for split, transform, modal, and meld cards, matching
/// `private_library::public_pile_identity`; single face name otherwise).
pub(crate) fn outside_game_face_display_name(state: &GameState, face: &CardFace) -> String {
    if face.metadata.off_stack_names.len() > 1 {
        return face.metadata.off_stack_names.join(" // ");
    }
    if let Some((front, back)) =
        crate::game::printed_cards::resolve_outside_game_printed_pair(state, face)
    {
        if matches!(
            back.layout_kind,
            Some(LayoutKind::Split | LayoutKind::Transform | LayoutKind::Modal | LayoutKind::Meld)
        ) {
            return format!("{} // {}", front.name, back.name);
        }
    }
    face.metadata
        .off_stack_face
        .as_deref()
        .unwrap_or(face)
        .name
        .clone()
}

/// CR 701.20a + CR 709.4a + CR 712.1 + CR 713.1: Full printed identity for a live
/// `GameObject` shown in outside-game choice prompts or direct wish reveals.
pub(crate) fn outside_game_object_display_name(
    obj: &crate::game::game_object::GameObject,
) -> String {
    if let Some(back) = obj.back_face.as_ref() {
        if matches!(
            back.layout_kind,
            Some(LayoutKind::Split | LayoutKind::Transform | LayoutKind::Modal | LayoutKind::Meld)
        ) {
            return format!("{} // {}", obj.name, back.name);
        }
    }
    obj.name.clone()
}

/// CR 400.11a + CR 406.3 + CR 702.139a + CR 724.4 + MTR 7.2: Single authority
/// assembling the eligible outside-game candidate pool (sideboard, Limited basic
/// land supply, revealed unused companion, and format/pool-gated owned face-up
/// exile). Shared by `resolve` and `optional_search_is_infeasible` so
/// feasibility and prompting never drift.
fn collect_outside_game_candidates(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
    source_pool: OutsideGameSourcePool,
    supply_count: u32,
) -> Vec<OutsideGameChoiceEntry> {
    // CR 724.4: Controlling another player does NOT allow viewing their
    // sideboard or choosing any card from outside the game for them. Public
    // in-game face-up exile candidates (CR 406.3) remain accessible below.
    let controlled_by_another =
        crate::game::turn_control::is_controlled_by_another_player(state, ability.controller);

    let mut choices: Vec<OutsideGameChoiceEntry> = if controlled_by_another {
        Vec::new()
    } else {
        // CR 400.11a: Sideboard half of the candidate pool. Absent when no deck
        // pool is registered for the controller (casual play / no sideboard).
        let mut outside: Vec<OutsideGameChoiceEntry> = state
            .deck_pools
            .iter()
            .find(|pool| pool.player == ability.controller)
            .map(|pool| {
                pool.current_sideboard
                    .iter()
                    .enumerate()
                    .filter_map(|(sideboard_index, entry)| {
                        let available_count = available_sideboard_count(
                            state,
                            ability.controller,
                            sideboard_index,
                            entry.count,
                        );
                        // CR 407.3: an ante card may not be in a sideboard in the
                        // first place, and may not be brought in from outside the
                        // game — so it is not offered.
                        (available_count > 0
                            && matches_target_filter_against_face(&entry.card, filter)
                            && crate::game::ante::admits_face_from_outside_game(state, &entry.card))
                        .then(|| OutsideGameChoiceEntry {
                            source: OutsideGameChoiceSource::Sideboard {
                                sideboard_index,
                                card: entry.card.clone(),
                            },
                            count: available_count,
                            name: outside_game_face_display_name(state, &entry.card),
                            max_selectable: None,
                            conflict_keys: Vec::new(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        // MTR 7.2 + CR 305.6 + CR 400.11a: Limited events with sideboards
        // include an arbitrary supply of the five basic lands (Plains, Island,
        // Swamp, Mountain, Forest — never Wastes or Snow-Covered basics).
        if has_limited_basic_land_supply(state) {
            let finite_supply = supply_count.max(1);
            for &land_type in BasicLandType::all() {
                let face = limited_basic_land_face(state, land_type);
                if matches_target_filter_against_face(&face, filter)
                    && crate::game::ante::admits_face_from_outside_game(state, &face)
                {
                    outside.push(OutsideGameChoiceEntry {
                        source: OutsideGameChoiceSource::LimitedBasicLand {
                            land_type,
                            card: Box::new(face),
                        },
                        count: finite_supply,
                        name: land_type.as_subtype_str().to_string(),
                        max_selectable: None,
                        conflict_keys: Vec::new(),
                    });
                }
            }
        }

        // CR 702.139a + CR 400.11: a revealed companion that has not been put into
        // hand yet is still a card outside the game. It left the sideboard pool at
        // the reveal, so it is offered here, filtered and ante-gated like a
        // sideboard card.
        if let Some(companion) =
            crate::game::companion::outside_game_companion(state, ability.controller)
        {
            let face = &companion.card.card;
            if matches_target_filter_against_face(face, filter)
                && crate::game::ante::admits_face_from_outside_game(state, face)
            {
                outside.push(OutsideGameChoiceEntry {
                    source: OutsideGameChoiceSource::Companion {
                        card: Box::new(face.clone()),
                    },
                    count: 1,
                    name: outside_game_face_display_name(state, face),
                    max_selectable: None,
                    conflict_keys: Vec::new(),
                });
            }
        }

        outside
    };

    // CR 406.3 + CR 400.11 + CR 724.4: Karn/Coax-class (and pre-M10 Wish scope)
    // — also append face-up exile cards the controller owns and that match the
    // filter. Exile is an in-game public zone, so it remains accessible even
    // while another player controls the controller's turn.
    if crate::game::wish_scope::effective_pool(state, source_pool).includes_face_up_exile() {
        let exile_candidates = collect_face_up_exile_candidates(state, ability, filter);
        choices.extend(exile_candidates);
    }

    choices
}

/// CR 400.11 + CR 406.3 + CR 702.139a + MTR 7.2: Single authority mapping an
/// `OutsideGameSelection` back to its offered `OutsideGameChoiceEntry`.
/// Exhaustive over `OutsideGameChoiceSource` so any new source variant forces
/// lockstep handling.
pub(crate) fn find_choice_entry<'a>(
    choices: &'a [OutsideGameChoiceEntry],
    selection: &OutsideGameSelection,
) -> Option<&'a OutsideGameChoiceEntry> {
    choices.iter().find(|entry| match &entry.source {
        OutsideGameChoiceSource::Sideboard {
            sideboard_index: a, ..
        } => matches!(
            selection,
            OutsideGameSelection::Sideboard { sideboard_index: b } if a == b
        ),
        OutsideGameChoiceSource::FaceUpExile { object_id: a } => matches!(
            selection,
            OutsideGameSelection::FaceUpExile { object_id: b } if a == b
        ),
        OutsideGameChoiceSource::BoosterPack { pack_slot: a, .. } => matches!(
            selection,
            OutsideGameSelection::BoosterPack { pack_slot: b } if a == b
        ),
        OutsideGameChoiceSource::Companion { .. } => {
            matches!(selection, OutsideGameSelection::Companion)
        }
        OutsideGameChoiceSource::LimitedBasicLand { land_type: a, .. } => matches!(
            selection,
            OutsideGameSelection::LimitedBasicLand { land_type: b } if a == b
        ),
    })
}

/// CR 201.2a + CR 709.4a: Public name-value extractor for an outside-game
/// choice entry (returns both halves' lowercased names for off-stack split
/// cards, or an empty set for nameless objects). Shared by AI candidate
/// generation and fallback selection.
pub fn entry_name_values(
    state: &GameState,
    entry: &OutsideGameChoiceEntry,
) -> Option<HashSet<String>> {
    entry_shared_quality_values(state, entry, &SharedQuality::Name)
}

/// CR 608.2c + CR 201.2b + CR 709.4a: Populate engine-authored `max_selectable`
/// and sorted deterministic `conflict_keys` on every offered entry so the client
/// renders selection caps and mutual exclusion without interpreting rules.
pub(crate) fn annotate_outside_game_choices(
    state: &GameState,
    choices: &mut [OutsideGameChoiceEntry],
    constraint: &SearchSelectionConstraint,
) {
    match constraint {
        SearchSelectionConstraint::SharesQualities {
            qualities,
            relation: SharedQualityRelation::DoesNotShare,
        } => {
            let requires_name = qualities.contains(&SharedQuality::Name);
            for entry in choices {
                if requires_name
                    && entry_shared_quality_values(state, entry, &SharedQuality::Name)
                        .is_none_or(|names| names.is_empty())
                {
                    entry.max_selectable = Some(0);
                    entry.conflict_keys = Vec::new();
                    continue;
                }
                let mut conflict_keys: Vec<String> = Vec::new();
                for quality in qualities {
                    if let Some(values) = entry_shared_quality_values(state, entry, quality) {
                        for value in values {
                            conflict_keys.push(format!("{quality:?}:{value}"));
                        }
                    }
                }
                conflict_keys.sort();
                conflict_keys.dedup();
                entry.max_selectable = if conflict_keys.is_empty() {
                    None
                } else {
                    Some(entry.count.min(1))
                };
                entry.conflict_keys = conflict_keys;
            }
        }
        SearchSelectionConstraint::None
        | SearchSelectionConstraint::SharesQualities {
            relation: SharedQualityRelation::Shares,
            ..
        }
        | SearchSelectionConstraint::TotalManaValue { .. }
        | SearchSelectionConstraint::MatchEachFilter { .. } => {
            for entry in choices {
                entry.max_selectable = None;
                entry.conflict_keys.clear();
            }
        }
    }
}

fn entry_shared_quality_values(
    state: &GameState,
    entry: &OutsideGameChoiceEntry,
    quality: &SharedQuality,
) -> Option<HashSet<String>> {
    match &entry.source {
        OutsideGameChoiceSource::Sideboard { card, .. } => Some(face_shared_quality_values(
            card,
            quality,
            &state.all_creature_types,
        )),
        OutsideGameChoiceSource::Companion { card }
        | OutsideGameChoiceSource::BoosterPack { card, .. }
        | OutsideGameChoiceSource::LimitedBasicLand { card, .. } => Some(
            face_shared_quality_values(card, quality, &state.all_creature_types),
        ),
        OutsideGameChoiceSource::FaceUpExile { object_id } => {
            let obj = state.objects.get(object_id)?;
            Some(object_shared_quality_values_public(
                obj,
                quality,
                &state.all_creature_types,
            ))
        }
    }
}

fn entry_effective_mana_value(state: &GameState, entry: &OutsideGameChoiceEntry) -> Option<u32> {
    match &entry.source {
        OutsideGameChoiceSource::Sideboard { card, .. } => Some(face_effective_mana_value(card)),
        OutsideGameChoiceSource::Companion { card }
        | OutsideGameChoiceSource::BoosterPack { card, .. }
        | OutsideGameChoiceSource::LimitedBasicLand { card, .. } => {
            Some(face_effective_mana_value(card))
        }
        OutsideGameChoiceSource::FaceUpExile { object_id } => {
            Some(state.objects.get(object_id)?.effective_mana_value())
        }
    }
}

fn entry_matches_filter(
    state: &GameState,
    entry: &OutsideGameChoiceEntry,
    filter: &TargetFilter,
) -> bool {
    match &entry.source {
        OutsideGameChoiceSource::Sideboard { card, .. } => {
            matches_target_filter_against_face(card, filter)
        }
        OutsideGameChoiceSource::Companion { card }
        | OutsideGameChoiceSource::BoosterPack { card, .. }
        | OutsideGameChoiceSource::LimitedBasicLand { card, .. } => {
            matches_target_filter_against_face(card, filter)
        }
        OutsideGameChoiceSource::FaceUpExile { object_id } => {
            matches_target_filter(state, *object_id, filter, &FilterContext::neutral())
        }
    }
}

fn assign_each_entry_to_distinct_slot(
    state: &GameState,
    entries: &[&OutsideGameChoiceEntry],
    filters: &[TargetFilter],
    used: &mut [bool],
    idx: usize,
) -> bool {
    if idx == entries.len() {
        return true;
    }
    (0..filters.len()).any(|slot_idx| {
        if used[slot_idx] || !entry_matches_filter(state, entries[idx], &filters[slot_idx]) {
            return false;
        }
        used[slot_idx] = true;
        let matched = assign_each_entry_to_distinct_slot(state, entries, filters, used, idx + 1);
        used[slot_idx] = false;
        matched
    })
}

/// CR 608.2c + CR 201.2b + CR 202.3d: Single authority validating an
/// outside-game selection against `SearchSelectionConstraint`. Shared by
/// `resolve`, `optional_search_is_infeasible`, `engine_resolution_choices`,
/// `ai_support`, and `phase-ai`.
pub fn selection_satisfies_constraint(
    state: &GameState,
    choices: &[OutsideGameChoiceEntry],
    selections: &[OutsideGameSelection],
    constraint: &SearchSelectionConstraint,
) -> bool {
    let mut resolved: Vec<&OutsideGameChoiceEntry> = Vec::with_capacity(selections.len());
    for sel in selections {
        let Some(entry) = find_choice_entry(choices, sel) else {
            return false;
        };
        if let OutsideGameChoiceSource::FaceUpExile { object_id } = entry.source {
            if !state.objects.contains_key(&object_id) {
                return false;
            }
        }
        resolved.push(entry);
    }

    match constraint {
        SearchSelectionConstraint::None => true,
        SearchSelectionConstraint::SharesQualities {
            qualities,
            relation,
        } => qualities.iter().all(|quality| {
            let mut sets: Vec<HashSet<String>> = Vec::with_capacity(resolved.len());
            for entry in &resolved {
                let Some(values) = entry_shared_quality_values(state, entry, quality) else {
                    return false;
                };
                sets.push(values);
            }
            chosen_quality_sets_satisfy_relation(&sets, quality, *relation)
        }),
        // CR 202.3d + CR 709.4b: Combined off-stack mana value across selected cards.
        SearchSelectionConstraint::TotalManaValue { comparator, value } => {
            let mut total: i32 = 0;
            for entry in &resolved {
                let Some(mv) = entry_effective_mana_value(state, entry) else {
                    return false;
                };
                total += mv as i32;
            }
            comparator.evaluate(total, *value)
        }
        SearchSelectionConstraint::MatchEachFilter { filters } => {
            if resolved.len() > filters.len() {
                return false;
            }
            let mut used = vec![false; filters.len()];
            assign_each_entry_to_distinct_slot(state, &resolved, filters, &mut used, 0)
        }
    }
}

/// CR 101.3 + CR 608.2d: Returns true iff there exists at least one legal
/// selection of exactly `count` cards from `choices` satisfying `constraint`.
pub fn has_legal_selection(
    state: &GameState,
    choices: &[OutsideGameChoiceEntry],
    count: usize,
    constraint: &SearchSelectionConstraint,
) -> bool {
    has_legal_selection_with_stats(state, choices, count, constraint).0
}

#[cfg(test)]
fn has_legal_selection_counting_visits(
    state: &GameState,
    choices: &[OutsideGameChoiceEntry],
    count: usize,
    constraint: &SearchSelectionConstraint,
) -> (bool, usize) {
    has_legal_selection_with_stats(state, choices, count, constraint)
}

fn has_legal_selection_with_stats(
    state: &GameState,
    choices: &[OutsideGameChoiceEntry],
    count: usize,
    constraint: &SearchSelectionConstraint,
) -> (bool, usize) {
    if count == 0 {
        return (
            selection_satisfies_constraint(state, choices, &[], constraint),
            0,
        );
    }
    if matches!(constraint, SearchSelectionConstraint::None) {
        let total: usize = choices.iter().map(|c| c.count as usize).sum();
        return (total >= count, 0);
    }

    if matches!(
        constraint,
        SearchSelectionConstraint::MatchEachFilter { filters } if count > filters.len()
    ) {
        return (false, 0);
    }

    // CR 201.2b + CR 709.4a: Under `DoesNotShare` containing `Name`, a single
    // physical sideboard slot can never be picked twice (and multi-name split
    // cards must be validated pairwise via backtracking rather than naive
    // distinct-name string counting).
    let distinct_names = matches!(
        constraint,
        SearchSelectionConstraint::SharesQualities {
            qualities,
            relation: SharedQualityRelation::DoesNotShare,
        } if qualities.contains(&SharedQuality::Name)
    );

    // General bounded backtracking over the expanded pool.
    let mut pool: Vec<OutsideGameSelection> = Vec::new();
    for choice in choices {
        let sel = match &choice.source {
            OutsideGameChoiceSource::Sideboard {
                sideboard_index, ..
            } => OutsideGameSelection::Sideboard {
                sideboard_index: *sideboard_index,
            },
            OutsideGameChoiceSource::FaceUpExile { object_id } => {
                OutsideGameSelection::FaceUpExile {
                    object_id: *object_id,
                }
            }
            OutsideGameChoiceSource::BoosterPack { pack_slot, .. } => {
                OutsideGameSelection::BoosterPack {
                    pack_slot: *pack_slot,
                }
            }
            OutsideGameChoiceSource::Companion { .. } => OutsideGameSelection::Companion,
            OutsideGameChoiceSource::LimitedBasicLand { land_type, .. } => {
                OutsideGameSelection::LimitedBasicLand {
                    land_type: *land_type,
                }
            }
        };
        let copies = match &choice.source {
            OutsideGameChoiceSource::Sideboard { .. }
            | OutsideGameChoiceSource::LimitedBasicLand { .. } => {
                let cap = if distinct_names { 1 } else { count };
                (choice.count as usize).min(cap)
            }
            OutsideGameChoiceSource::FaceUpExile { .. }
            | OutsideGameChoiceSource::BoosterPack { .. }
            | OutsideGameChoiceSource::Companion { .. } => 1,
        };
        for _ in 0..copies {
            pool.push(sel.clone());
        }
    }
    if pool.len() < count {
        return (false, 0);
    }

    fn partial_prefix_can_extend(
        state: &GameState,
        choices: &[OutsideGameChoiceEntry],
        picked: &[OutsideGameSelection],
        constraint: &SearchSelectionConstraint,
    ) -> bool {
        match constraint {
            SearchSelectionConstraint::None => true,
            SearchSelectionConstraint::SharesQualities { .. } => {
                picked.len() < 2
                    || selection_satisfies_constraint(state, choices, picked, constraint)
            }
            // Mana values are non-negative, so any prefix already exceeding an
            // upper bound can never satisfy the constraint after adding cards.
            SearchSelectionConstraint::TotalManaValue {
                comparator: comparator @ (Comparator::LE | Comparator::LT | Comparator::EQ),
                value,
            } => {
                let mut total: i32 = 0;
                for sel in picked {
                    let Some(entry) = find_choice_entry(choices, sel) else {
                        return false;
                    };
                    let Some(mv) = entry_effective_mana_value(state, entry) else {
                        return false;
                    };
                    total += mv as i32;
                }
                if matches!(comparator, Comparator::LT) {
                    total < *value
                } else {
                    total <= *value
                }
            }
            SearchSelectionConstraint::TotalManaValue { .. } => true,
            SearchSelectionConstraint::MatchEachFilter { .. } => {
                selection_satisfies_constraint(state, choices, picked, constraint)
            }
        }
    }

    struct LegalSelectionSearch<'a> {
        state: &'a GameState,
        choices: &'a [OutsideGameChoiceEntry],
        pool: &'a [OutsideGameSelection],
        count: usize,
        constraint: &'a SearchSelectionConstraint,
        picked: Vec<OutsideGameSelection>,
        visits: usize,
    }

    impl LegalSelectionSearch<'_> {
        fn run(&mut self, start: usize) -> bool {
            self.visits += 1;
            if self.picked.len() == self.count {
                return selection_satisfies_constraint(
                    self.state,
                    self.choices,
                    &self.picked,
                    self.constraint,
                );
            }
            let needed = self.count - self.picked.len();
            if self.pool.len() - start < needed {
                return false;
            }
            for i in start..=(self.pool.len() - needed) {
                // Identical sideboard copies are contiguous in `pool`; skip duplicate
                // branches at the same recursion depth.
                if i > start && self.pool[i] == self.pool[i - 1] {
                    continue;
                }
                if let SearchSelectionConstraint::MatchEachFilter { filters } = self.constraint {
                    let Some(entry) = find_choice_entry(self.choices, &self.pool[i]) else {
                        continue;
                    };
                    if !filters
                        .iter()
                        .any(|filter| entry_matches_filter(self.state, entry, filter))
                    {
                        continue;
                    }
                }
                self.picked.push(self.pool[i].clone());
                let pruned = self.picked.len() < self.count
                    && !partial_prefix_can_extend(
                        self.state,
                        self.choices,
                        &self.picked,
                        self.constraint,
                    );
                if !pruned && self.run(i + 1) {
                    return true;
                }
                self.picked.pop();
            }
            false
        }
    }

    let mut search = LegalSelectionSearch {
        state,
        choices,
        pool: &pool,
        count,
        constraint,
        picked: Vec::with_capacity(count),
        visits: 0,
    };
    let found = search.run(0);
    (found, search.visits)
}

/// CR 101.3 + CR 608.2d: Feasibility probe for optional `Effect::SearchOutsideGame`
/// instructions ("You may reveal exactly two cards you own with different names...").
/// Returns `true` when no legal non-empty selection exists so the optional effect
/// declines automatically without opening a prompt or emitting `EffectResolved`.
pub(crate) fn optional_search_is_infeasible(state: &GameState, ability: &ResolvedAbility) -> bool {
    let Effect::SearchOutsideGame {
        filter,
        count,
        source_pool,
        selection_constraint,
        ..
    } = &ability.effect
    else {
        return false;
    };
    let (inner_count, up_to) = count.peel_up_to();
    let resolved_count = resolve_quantity_with_targets(state, inner_count, ability).max(0) as usize;
    if resolved_count == 0 {
        return true;
    }
    let supply_count =
        resolved_count.clamp(1, crate::types::interaction::MAX_INTERACTION_LIST_LEN) as u32;
    let choices =
        collect_outside_game_candidates(state, ability, filter, *source_pool, supply_count);
    if up_to {
        choices.is_empty()
    } else {
        !has_legal_selection(state, &choices, resolved_count, selection_constraint)
    }
}

pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Effect::SearchOutsideGame {
        filter,
        count,
        reveal,
        destination,
        source_pool,
        selection_constraint,
        opponent_choice,
    } = &ability.effect
    else {
        return Ok(());
    };

    // CR 701.20a: Two-stage `opponent_choice` reveals the Stage 1 cards to all
    // players so Stage 2 (`ChooseRevealedSubset`) can legally expose them;
    // reject a misconfigured `opponent_choice` with `reveal: false`.
    if opponent_choice.is_some() && !*reveal {
        return Err(EffectError::InvalidParam(
            "opponent_choice requires reveal: true (CR 701.20a)".to_string(),
        ));
    }

    let (inner_count, up_to) = count.peel_up_to();
    let count = resolve_quantity_with_targets(state, inner_count, ability).max(0) as usize;
    let supply_count = count.clamp(1, crate::types::interaction::MAX_INTERACTION_LIST_LEN) as u32;
    let mut choices =
        collect_outside_game_candidates(state, ability, filter, *source_pool, supply_count);

    // CR 101.3 + CR 608.2d: An exact-count outside-game instruction that has no
    // legal selection (e.g., fewer than 2 distinct-named cards outside the game)
    // is impossible and does nothing — never clamp exact `count` down or open
    // an unsatisfiable prompt.
    let effective_count = if up_to {
        if choices.is_empty() || count == 0 {
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::SearchOutsideGame,
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(());
        }
        let available_total: usize = choices.iter().map(|choice| choice.count as usize).sum();
        count.min(available_total)
    } else {
        if count == 0 || !has_legal_selection(state, &choices, count, selection_constraint) {
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::SearchOutsideGame,
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(());
        }
        count
    };

    let stage = match opponent_choice {
        Some(oc) => OutsideGameChoiceStage::RevealForSubsetChoice {
            chooser: oc.chooser,
            choose_count: oc.count as usize,
        },
        None => OutsideGameChoiceStage::Direct,
    };

    annotate_outside_game_choices(state, &mut choices, selection_constraint);

    state.set_waiting_for(WaitingFor::OutsideGameChoice {
        player: ability.controller,
        source_id: ability.source_id,
        count: effective_count,
        choices,
        reveal: *reveal,
        up_to,
        destination: *destination,
        constraint: selection_constraint.clone(),
        stage,
        selection_mode: OutsideGameSelectionMode::from_constraint(selection_constraint),
    });
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::SearchOutsideGame,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

/// CR 406.3 + CR 400.11: Collect face-up exile cards owned by the activating
/// ability's controller that match `filter`. Each candidate is a unique
/// in-game object, so the per-entry `count` is fixed at 1.
fn collect_face_up_exile_candidates(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
) -> Vec<OutsideGameChoiceEntry> {
    let controller = ability.controller;
    let ctx = crate::game::filter::FilterContext::from_ability(ability);
    // CR 607.2a: a pile filter's direct `ExiledBySource` membership reads the link store once for this scan, not per candidate.
    let pile = crate::game::filter::scan_linked_pile(state, filter, &ctx);
    let ctx = ctx.scoped_to(&pile);
    // CR 406.3: A card's default face state in exile is face-up; the
    // `face_down: true` marker means the card is exiled face-down.
    // CR 108.2 + CR 109.1: the candidates are CARDS in exile, so iterate the
    // card-level `targeting::zone_card_ids` listing; the CR 723.3c retained
    // prepare copy is not a card.
    crate::game::targeting::zone_card_ids(state, Zone::Exile)
        .into_iter()
        .filter_map(|object_id| {
            let object = state.objects.get(&object_id)?;
            if object.owner != controller {
                return None;
            }
            if object.face_down {
                return None;
            }
            if !crate::game::filter::matches_target_filter(state, object_id, filter, &ctx) {
                return None;
            }
            Some(OutsideGameChoiceEntry {
                source: OutsideGameChoiceSource::FaceUpExile { object_id },
                count: 1,
                name: outside_game_object_display_name(object),
                max_selectable: None,
                conflict_keys: Vec::new(),
            })
        })
        .collect()
}

/// CR 406.3 + CR 400.11 + CR 614.1: Move a face-up exile object into
/// `destination`. The object retains its identity (no new object created);
/// because exile is an in-game zone, the move routes through the normal
/// `ChangeZone` replacement pipeline.
pub(crate) fn put_face_up_exile_into(
    state: &mut GameState,
    object_id: ObjectId,
    destination: Zone,
    source_id: ObjectId,
    controller: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<ZoneMoveResult, EffectError> {
    if !state.exile.contains(&object_id) {
        return Err(EffectError::InvalidParam(
            "face-up exile object not in exile zone".to_string(),
        ));
    }
    let Some(object) = state.objects.get(&object_id) else {
        return Err(EffectError::InvalidParam(
            "face-up exile object missing".to_string(),
        ));
    };
    if object.face_down {
        return Err(EffectError::InvalidParam(
            "exile object is face-down".to_string(),
        ));
    }
    let ctx = change_zone::ChangeZoneIterationCtx {
        source_id,
        controller,
        performed_by: controller,
        origin: Some(Zone::Exile),
        destination,
        enter_transformed: false,
        enters_under_player: None,
        duration: None,
        track_exiled_by_source: false,
        face_down_in_exile: crate::types::ability::ExileConcealment::Public,
        // Search-from-outside brings cards in face up.
        face_down_profile: None,
        with_entry_effect: None,
        host_restriction: None,
        library_placement: None,
        library_shuffle: LibraryShuffleMode::PerObject,
        enter_attached_to: None,
    };
    // Search-from-outside carries no entry modifications: no counters, no
    // tapped/attacking rider, and no moved-object type gate.
    let member = crate::types::game_state::ChangeZoneMemberEntry {
        object_id,
        enter_with_counters: Vec::new(),
        enter_tapped: crate::types::zones::EtbTapState::Unspecified,
        enters_attacking: false,
    };
    Ok(change_zone::process_one_zone_move(
        state, &ctx, &member, events,
    ))
}

pub(crate) fn put_sideboard_entry_into_game(
    state: &mut GameState,
    player: PlayerId,
    sideboard_index: usize,
    destination: Zone,
) -> Result<crate::types::identifiers::ObjectId, EffectError> {
    let (card_face, printing) = {
        let pool = state
            .deck_pools
            .iter()
            .find(|pool| pool.player == player)
            .ok_or(EffectError::PlayerNotFound)?;
        let Some(entry) = pool.current_sideboard.get(sideboard_index) else {
            return Err(EffectError::InvalidParam(
                "sideboard index out of range".to_string(),
            ));
        };
        if available_sideboard_count(state, player, sideboard_index, entry.count) == 0 {
            return Err(EffectError::InvalidParam(
                "sideboard card already brought into game".to_string(),
            ));
        }
        // CR 400.11b + CR 203.1 + CR 206.1: the brought-in card keeps its owner's printing
        // (display-only). Read before the bookkeeping below, so the copy being brought in
        // counts as not yet taken.
        let printing = deck_loading::outside_game_copy_printing(
            pool,
            &state.outside_game_cards_brought_in,
            crate::game::match_flow::game_on_board(state),
            DeckSection::Sideboard,
            &entry.card,
        );
        (entry.card.clone(), printing)
    };

    // CR 407.3: refuse BEFORE the bookkeeping below, not at materialization —
    // that increment consumes one of the entry's available uses, and a card
    // the rules never let into the game must not spend one.
    if !crate::game::ante::admits_face_from_outside_game(state, &card_face) {
        return Err(EffectError::InvalidParam(format!(
            "{} can't be brought into the game from outside the game while not playing for ante \
             (CR 407.3)",
            card_face.name
        )));
    }

    if let Some(used) = state
        .outside_game_cards_brought_in
        .iter_mut()
        .find(|used| used.player == player && used.sideboard_index == sideboard_index)
    {
        used.count += 1;
    } else {
        state
            .outside_game_cards_brought_in
            .push(OutsideGameCardUse {
                player,
                sideboard_index,
                count: 1,
            });
    }

    // The CR 407.3 gate above already cleared this face, so the authority's own
    // check cannot refuse here; map it rather than unwrap so a future divergence
    // between the two surfaces as an error instead of a panic.
    let object_id =
        put_outside_game_face_into(state, player, &card_face, destination).ok_or_else(|| {
            EffectError::InvalidParam(format!(
                "{} can't be brought into the game from outside the game (CR 407.3)",
                card_face.name
            ))
        })?;
    deck_loading::stamp_created_card_shared(state, object_id, printing);
    Ok(object_id)
}

/// CR 400.11b: Bring one card from OUTSIDE the game into `destination` as a new
/// object owned by `player`.
///
/// Single authority for the outside-the-game half of "some effects bring cards
/// into a game from outside the game": outside the game is not a zone
/// (CR 400.11), so there is no origin object to move and no `ChangeZone`
/// replacement pipeline to run — the card is materialized from its printed face.
/// Shared by the sideboard/wishboard pool and by booster packs, which differ
/// only in where the face came from and in the bookkeeping their pool requires.
///
/// Returns `None` when CR 407.3 forbids the card from being brought in from
/// outside the game — see [`crate::game::ante`]. Because this is the one place
/// every outside-game source materializes through, enforcing it here means a
/// source added later cannot bypass the rule by forgetting to ask; the offer
/// sites filter the class out too, so a `None` here is defense in depth rather
/// than a path a player can reach.
pub(crate) fn put_outside_game_face_into(
    state: &mut GameState,
    player: PlayerId,
    card_face: &crate::types::card::CardFace,
    destination: Zone,
) -> Option<ObjectId> {
    if !crate::game::ante::admits_face_from_outside_game(state, card_face) {
        return None;
    }
    let primary_face = card_face
        .metadata
        .off_stack_face
        .as_deref()
        .unwrap_or(card_face);
    let card_id = CardId(state.next_object_id);
    let obj_id = zones::create_object(
        state,
        card_id,
        player,
        primary_face.name.clone(),
        destination,
    );
    crate::game::printed_cards::initialize_printed_card_from_face(state, obj_id, card_face);
    Some(obj_id)
}

fn available_sideboard_count(
    state: &GameState,
    player: PlayerId,
    sideboard_index: usize,
    sideboard_count: u32,
) -> u32 {
    let used = state
        .outside_game_cards_brought_in
        .iter()
        .find(|used| used.player == player && used.sideboard_index == sideboard_index)
        .map_or(0, |used| used.count);
    sideboard_count.saturating_sub(used)
}

// CR 205: card-type/face filtering for sideboard entries now delegates to the
// shared `crate::game::filter::matches_target_filter_against_face` building block
// (used here and by `Effect::CreateTokenCopyFromPool`), so face-vs-filter logic
// lives in exactly one place.

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::game::deck_loading::DeckEntry;
    use crate::game::effects;
    use crate::game::zones::create_object;
    use crate::types::ability::{OutsideGameSourcePool, QuantityExpr, TypeFilter, TypedFilter};
    use crate::types::actions::{GameAction, OutsideGameSelection};
    use crate::types::card::CardFace;
    use crate::types::card_type::{CardType, CoreType};
    use crate::types::game_state::PlayerDeckPool;

    fn face(name: &str, core_type: CoreType) -> CardFace {
        CardFace {
            name: name.to_string(),
            card_type: CardType {
                core_types: vec![core_type],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn entry(name: &str, core_type: CoreType, count: u32) -> DeckEntry {
        DeckEntry {
            card: face(name, core_type),
            count,
        }
    }

    /// CR 400.11a: Build a sideboard-source `OutsideGameChoiceEntry` from a
    /// `DeckEntry`. Used by tests to seed the offered-choices list.
    fn sideboard_choice(sideboard_index: usize, entry: &DeckEntry) -> OutsideGameChoiceEntry {
        OutsideGameChoiceEntry {
            source: OutsideGameChoiceSource::Sideboard {
                sideboard_index,
                card: entry.card.clone(),
            },
            count: entry.count,
            name: entry.card.name.clone(),
            max_selectable: None,
            conflict_keys: Vec::new(),
        }
    }

    fn state_with_sideboard(sideboard: Vec<DeckEntry>) -> GameState {
        let mut state = GameState::new_two_player(42);
        state.deck_pools = vec![PlayerDeckPool {
            player: PlayerId(0),
            current_sideboard: Arc::new(sideboard),
            ..Default::default()
        }];
        state
    }

    fn wish_chain(source_id: crate::types::identifiers::ObjectId) -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(
            Effect::SearchOutsideGame {
                filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Sorcery)),
                count: QuantityExpr::up_to(QuantityExpr::Fixed { value: 1 }),
                reveal: true,
                destination: Zone::Hand,
                source_pool: OutsideGameSourcePool::Sideboard,
                selection_constraint: SearchSelectionConstraint::None,
                opponent_choice: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        ability.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Exile,
                target: TargetFilter::SelfRef,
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
            vec![],
            source_id,
            PlayerId(0),
        )));
        ability
    }

    #[test]
    fn choosing_sideboard_sorcery_preserves_match_sideboard_and_exiles_source() {
        let mut state = state_with_sideboard(vec![
            entry("Pyroclasm", CoreType::Sorcery, 2),
            entry("Lightning Bolt", CoreType::Instant, 1),
        ]);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Burning Wish".to_string(),
            Zone::Stack,
        );
        let mut events = Vec::new();

        effects::resolve_ability_chain(&mut state, &wish_chain(source), &mut events, 0).unwrap();
        match &state.waiting_for {
            WaitingFor::OutsideGameChoice {
                choices,
                count,
                reveal,
                up_to,
                ..
            } => {
                assert_eq!(*count, 1);
                assert!(*reveal);
                assert!(*up_to);
                assert_eq!(choices.len(), 1);
                assert!(matches!(
                    &choices[0].source,
                    OutsideGameChoiceSource::Sideboard {
                        sideboard_index: 0,
                        ..
                    }
                ));
            }
            other => panic!("expected OutsideGameChoice, got {other:?}"),
        }

        crate::game::apply_as_current(
            &mut state,
            GameAction::ChooseOutsideGameCards {
                selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 0 }],
            },
        )
        .unwrap();

        let hand_names: Vec<_> = state.players[0]
            .hand
            .iter()
            .filter_map(|id| state.objects.get(id).map(|obj| obj.name.as_str()))
            .collect();
        assert_eq!(hand_names, vec!["Pyroclasm"]);
        assert_eq!(state.deck_pools[0].current_sideboard[0].count, 2);
        assert_eq!(state.outside_game_cards_brought_in.len(), 1);
        assert_eq!(state.outside_game_cards_brought_in[0].player, PlayerId(0));
        assert_eq!(state.outside_game_cards_brought_in[0].sideboard_index, 0);
        assert_eq!(state.outside_game_cards_brought_in[0].count, 1);
        assert!(state.players[0].hand.iter().all(|id| *id != source));
        assert!(state.exile.contains(&source));

        let second_source = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Burning Wish".to_string(),
            Zone::Stack,
        );
        let mut second_events = Vec::new();
        effects::resolve_ability_chain(
            &mut state,
            &wish_chain(second_source),
            &mut second_events,
            0,
        )
        .unwrap();
        match &state.waiting_for {
            WaitingFor::OutsideGameChoice { choices, .. } => {
                assert_eq!(choices.len(), 1);
                assert_eq!(choices[0].count, 1);
            }
            other => panic!("expected OutsideGameChoice, got {other:?}"),
        }
    }

    #[test]
    fn no_matching_sideboard_card_still_runs_continuation() {
        let mut state = state_with_sideboard(vec![entry("Lightning Bolt", CoreType::Instant, 1)]);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Burning Wish".to_string(),
            Zone::Stack,
        );
        let mut events = Vec::new();

        effects::resolve_ability_chain(&mut state, &wish_chain(source), &mut events, 0).unwrap();

        assert!(!matches!(
            state.waiting_for,
            WaitingFor::OutsideGameChoice { .. }
        ));
        assert!(state.exile.contains(&source));
    }

    #[test]
    fn single_copy_brought_into_game_is_not_offered_again() {
        let mut state = state_with_sideboard(vec![entry("Pyroclasm", CoreType::Sorcery, 1)]);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Burning Wish".to_string(),
            Zone::Stack,
        );
        let mut events = Vec::new();

        effects::resolve_ability_chain(&mut state, &wish_chain(source), &mut events, 0).unwrap();
        crate::game::apply_as_current(
            &mut state,
            GameAction::ChooseOutsideGameCards {
                selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 0 }],
            },
        )
        .unwrap();

        let second_source = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Burning Wish".to_string(),
            Zone::Stack,
        );
        let mut second_events = Vec::new();
        effects::resolve_ability_chain(
            &mut state,
            &wish_chain(second_source),
            &mut second_events,
            0,
        )
        .unwrap();

        assert!(!matches!(
            state.waiting_for,
            WaitingFor::OutsideGameChoice { .. }
        ));
        assert_eq!(state.deck_pools[0].current_sideboard[0].count, 1);
        assert_eq!(state.outside_game_cards_brought_in[0].count, 1);
    }

    #[test]
    fn illegal_sideboard_selection_is_rejected() {
        let mut state = state_with_sideboard(vec![entry("Pyroclasm", CoreType::Sorcery, 1)]);
        state.waiting_for = WaitingFor::OutsideGameChoice {
            player: PlayerId(0),
            source_id: ObjectId(0),
            choices: vec![sideboard_choice(
                0,
                &state.deck_pools[0].current_sideboard[0].clone(),
            )],
            count: 1,
            reveal: true,
            up_to: false,
            destination: Zone::Hand,
            constraint: SearchSelectionConstraint::None,
            stage: OutsideGameChoiceStage::Direct,
            selection_mode: OutsideGameSelectionMode::Standard,
        };

        let result = crate::game::apply_as_current(
            &mut state,
            GameAction::ChooseOutsideGameCards {
                selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 1 }],
            },
        );

        assert!(result.is_err());
    }

    #[test]
    fn duplicate_sideboard_selection_up_to_available_count_is_accepted() {
        let mut state = state_with_sideboard(vec![entry("Pyroclasm", CoreType::Sorcery, 2)]);
        state.waiting_for = WaitingFor::OutsideGameChoice {
            player: PlayerId(0),
            source_id: ObjectId(0),
            choices: vec![sideboard_choice(
                0,
                &state.deck_pools[0].current_sideboard[0].clone(),
            )],
            count: 2,
            reveal: true,
            up_to: false,
            destination: Zone::Hand,
            constraint: SearchSelectionConstraint::None,
            stage: OutsideGameChoiceStage::Direct,
            selection_mode: OutsideGameSelectionMode::Standard,
        };

        crate::game::apply_as_current(
            &mut state,
            GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                ],
            },
        )
        .unwrap();

        let hand_names: Vec<_> = state.players[0]
            .hand
            .iter()
            .filter_map(|id| state.objects.get(id).map(|obj| obj.name.as_str()))
            .collect();
        assert_eq!(hand_names, vec!["Pyroclasm", "Pyroclasm"]);
        assert_eq!(state.outside_game_cards_brought_in[0].count, 2);
        assert_eq!(state.deck_pools[0].current_sideboard[0].count, 2);
    }

    #[test]
    fn duplicate_sideboard_selection_exceeding_available_count_is_rejected() {
        let mut state = state_with_sideboard(vec![entry("Pyroclasm", CoreType::Sorcery, 2)]);
        state.waiting_for = WaitingFor::OutsideGameChoice {
            player: PlayerId(0),
            source_id: ObjectId(0),
            choices: vec![sideboard_choice(
                0,
                &state.deck_pools[0].current_sideboard[0].clone(),
            )],
            count: 3,
            reveal: true,
            up_to: false,
            destination: Zone::Hand,
            constraint: SearchSelectionConstraint::None,
            stage: OutsideGameChoiceStage::Direct,
            selection_mode: OutsideGameSelectionMode::Standard,
        };

        let result = crate::game::apply_as_current(
            &mut state,
            GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                ],
            },
        );

        assert!(result.is_err());
        assert!(state.players[0].hand.is_empty());
        assert!(state.outside_game_cards_brought_in.is_empty());
    }

    #[test]
    fn ai_generates_outside_game_choice_action() {
        let mut state = state_with_sideboard(vec![entry("Pyroclasm", CoreType::Sorcery, 1)]);
        state.waiting_for = WaitingFor::OutsideGameChoice {
            player: PlayerId(0),
            source_id: ObjectId(0),
            choices: vec![sideboard_choice(
                0,
                &state.deck_pools[0].current_sideboard[0].clone(),
            )],
            count: 1,
            reveal: true,
            up_to: false,
            destination: Zone::Hand,
            constraint: SearchSelectionConstraint::None,
            stage: OutsideGameChoiceStage::Direct,
            selection_mode: OutsideGameSelectionMode::Standard,
        };

        let actions = crate::ai_support::legal_actions(&state);

        assert!(actions.iter().any(|action| matches!(
            action,
            GameAction::ChooseOutsideGameCards {
                selections
            } if selections.as_slice() == [OutsideGameSelection::Sideboard { sideboard_index: 0 }]
        )));
    }

    #[test]
    fn ai_generates_duplicate_outside_game_indices_for_available_copies() {
        let mut state = state_with_sideboard(vec![entry("Pyroclasm", CoreType::Sorcery, 2)]);
        state.waiting_for = WaitingFor::OutsideGameChoice {
            player: PlayerId(0),
            source_id: ObjectId(0),
            choices: vec![sideboard_choice(
                0,
                &state.deck_pools[0].current_sideboard[0].clone(),
            )],
            count: 2,
            reveal: true,
            up_to: false,
            destination: Zone::Hand,
            constraint: SearchSelectionConstraint::None,
            stage: OutsideGameChoiceStage::Direct,
            selection_mode: OutsideGameSelectionMode::Standard,
        };

        let actions = crate::ai_support::legal_actions(&state);

        let expected = vec![
            OutsideGameSelection::Sideboard { sideboard_index: 0 },
            OutsideGameSelection::Sideboard { sideboard_index: 0 },
        ];
        assert!(actions.iter().any(|action| matches!(
            action,
            GameAction::ChooseOutsideGameCards { selections } if selections == &expected
        )));
    }

    /// CR 406.3 + CR 400.11: Karn-class disjunction (-2 ability) — a face-up
    /// artifact in the controller's exile zone must appear as a candidate
    /// alongside any sideboard cards, and choosing it must move that specific
    /// in-game object into the controller's hand.
    // CR 400.7: Conceptually a new object on zone change; the engine preserves
    // ObjectId as an implementation-level optimization, consistent with all
    // other inter-zone moves.
    #[test]
    fn karn_minus_two_pulls_face_up_exile_artifact_to_hand() {
        let mut state = state_with_sideboard(vec![entry("Pithing Needle", CoreType::Artifact, 0)]);
        // Seed a face-up artifact in the controller's exile zone.
        let exiled = create_object(
            &mut state,
            CardId(50),
            PlayerId(0),
            "Pithing Needle".to_string(),
            Zone::Exile,
        );
        if let Some(obj) = state.objects.get_mut(&exiled) {
            obj.card_types = CardType {
                core_types: vec![CoreType::Artifact],
                ..Default::default()
            };
            obj.face_down = false;
        }

        // Karn-class source on the battlefield; activate -2.
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Karn, the Great Creator".to_string(),
            Zone::Battlefield,
        );
        let ability = ResolvedAbility::new(
            Effect::SearchOutsideGame {
                filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact)),
                count: QuantityExpr::up_to(QuantityExpr::Fixed { value: 1 }),
                reveal: true,
                destination: Zone::Hand,
                source_pool: OutsideGameSourcePool::SideboardAndFaceUpExile,
                selection_constraint: SearchSelectionConstraint::None,
                opponent_choice: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        match &state.waiting_for {
            WaitingFor::OutsideGameChoice { choices, .. } => {
                // The face-up exile object must appear in the choice list.
                let has_exile_choice = choices.iter().any(|choice| {
                    matches!(
                        &choice.source,
                        OutsideGameChoiceSource::FaceUpExile { object_id } if *object_id == exiled
                    )
                });
                assert!(
                    has_exile_choice,
                    "Karn-class must offer face-up exile artifact, got {:?}",
                    choices
                );
            }
            other => panic!("expected OutsideGameChoice, got {other:?}"),
        }

        crate::game::apply_as_current(
            &mut state,
            GameAction::ChooseOutsideGameCards {
                selections: vec![OutsideGameSelection::FaceUpExile { object_id: exiled }],
            },
        )
        .unwrap();

        // CR 406.3: The object retains its identity and is now in Hand.
        assert!(
            state.players[0].hand.iter().any(|id| *id == exiled),
            "exile object must be in hand after Karn-class resolution"
        );
        assert!(
            !state.exile.contains(&exiled),
            "exile object must have left the exile zone"
        );
        let obj_zone = state.objects.get(&exiled).map(|obj| obj.zone);
        assert_eq!(
            obj_zone,
            Some(Zone::Hand),
            "moved object's zone must equal Hand"
        );
    }

    /// CR 406.3 + CR 400.11: When the Karn-class disjunction's other branch
    /// (sideboard) is exercised, the sideboard pipeline still resolves —
    /// proving the source pool is additive, not replacing.
    #[test]
    fn karn_minus_two_pulls_sideboard_artifact_to_hand() {
        let mut state = state_with_sideboard(vec![entry("Pithing Needle", CoreType::Artifact, 1)]);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Karn, the Great Creator".to_string(),
            Zone::Battlefield,
        );
        let ability = ResolvedAbility::new(
            Effect::SearchOutsideGame {
                filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact)),
                count: QuantityExpr::up_to(QuantityExpr::Fixed { value: 1 }),
                reveal: true,
                destination: Zone::Hand,
                source_pool: OutsideGameSourcePool::SideboardAndFaceUpExile,
                selection_constraint: SearchSelectionConstraint::None,
                opponent_choice: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        crate::game::apply_as_current(
            &mut state,
            GameAction::ChooseOutsideGameCards {
                selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 0 }],
            },
        )
        .unwrap();

        let hand_names: Vec<_> = state.players[0]
            .hand
            .iter()
            .filter_map(|id| state.objects.get(id).map(|obj| obj.name.as_str()))
            .collect();
        assert_eq!(hand_names, vec!["Pithing Needle"]);
        assert_eq!(state.outside_game_cards_brought_in[0].count, 1);
    }

    #[test]
    fn visibility_redacts_opponent_outside_game_choices() {
        let mut state = state_with_sideboard(vec![
            entry("Pyroclasm", CoreType::Sorcery, 2),
            entry("Grapeshot", CoreType::Sorcery, 1),
        ]);
        state.waiting_for = WaitingFor::OutsideGameChoice {
            player: PlayerId(0),
            source_id: ObjectId(0),
            choices: vec![
                sideboard_choice(0, &state.deck_pools[0].current_sideboard[0].clone()),
                sideboard_choice(1, &state.deck_pools[0].current_sideboard[1].clone()),
            ],
            count: 1,
            reveal: true,
            up_to: false,
            destination: Zone::Hand,
            constraint: SearchSelectionConstraint::None,
            stage: OutsideGameChoiceStage::Direct,
            selection_mode: OutsideGameSelectionMode::Standard,
        };
        state
            .outside_game_cards_brought_in
            .push(OutsideGameCardUse {
                player: PlayerId(0),
                sideboard_index: 0,
                count: 1,
            });

        let self_view = crate::game::filter_state_for_viewer(&state, PlayerId(0));
        let opponent_view = crate::game::filter_state_for_viewer(&state, PlayerId(1));

        assert_eq!(self_view.outside_game_cards_brought_in.len(), 1);
        assert!(opponent_view.outside_game_cards_brought_in.is_empty());
        match self_view.waiting_for {
            WaitingFor::OutsideGameChoice { choices, count, .. } => {
                assert_eq!(count, 1);
                assert_eq!(choices[0].name, "Pyroclasm");
                assert_eq!(choices[0].count, 2);
                assert_eq!(choices.len(), 2);
            }
            other => panic!("expected OutsideGameChoice, got {other:?}"),
        }
        match opponent_view.waiting_for {
            WaitingFor::OutsideGameChoice { choices, count, .. } => {
                assert_eq!(count, 0);
                assert!(choices.is_empty());
            }
            other => panic!("expected OutsideGameChoice, got {other:?}"),
        }
    }

    // ---------------------------------------------------------------------
    // Pre-M10 Wish reach (`game::wish_scope`).
    //
    // The modern Wish cycle declares `OutsideGameSourcePool::Sideboard`. Under
    // a format declaring `WishOutsideGameScope::PreM10ReachesExile` the same
    // ability reaches owned face-up exile too, because pre-M10 those cards were
    // "removed from the game" and that counted as outside it. Every assertion
    // is paired against the identical board under a modern format, so a failure
    // to widen and a failure to set the board up are distinguishable.
    // ---------------------------------------------------------------------

    fn with_wish_scope(
        state: &mut GameState,
        scope: crate::types::custom_format::WishOutsideGameScope,
    ) {
        let rules = crate::types::custom_format::test_rules_with_legacy(
            crate::types::custom_format::LegacyRuleSet {
                wish_scope: scope,
                ..crate::types::custom_format::LegacyRuleSet::default()
            },
        );
        state.format_config = crate::types::format::FormatConfig::for_custom_rules(&rules);
    }

    /// A Wish-class ability: the real `Sideboard` pool the parser produces for
    /// the cycle, not the Karn-class widened one.
    fn wish_for_artifact(source: crate::types::identifiers::ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::SearchOutsideGame {
                filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact)),
                count: QuantityExpr::up_to(QuantityExpr::Fixed { value: 1 }),
                reveal: true,
                destination: Zone::Hand,
                source_pool: OutsideGameSourcePool::Sideboard,
                selection_constraint: SearchSelectionConstraint::None,
                opponent_choice: None,
            },
            vec![],
            source,
            PlayerId(0),
        )
    }

    /// Seeds one face-up exiled artifact owned by `owner`, and a Wish source.
    fn wish_board(owner: PlayerId, face_down: bool) -> (GameState, ObjectId, ResolvedAbility) {
        let mut state = state_with_sideboard(vec![entry("Pithing Needle", CoreType::Artifact, 1)]);
        let exiled = create_object(
            &mut state,
            CardId(50),
            owner,
            "Pithing Needle".to_string(),
            Zone::Exile,
        );
        if let Some(obj) = state.objects.get_mut(&exiled) {
            obj.card_types = CardType {
                core_types: vec![CoreType::Artifact],
                ..Default::default()
            };
            obj.face_down = face_down;
        }
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Burnt Offering".to_string(),
            Zone::Battlefield,
        );
        let ability = wish_for_artifact(source);
        (state, exiled, ability)
    }

    fn offers_face_up_exile(state: &GameState, exiled: ObjectId) -> bool {
        match &state.waiting_for {
            WaitingFor::OutsideGameChoice { choices, .. } => choices.iter().any(|choice| {
                matches!(
                    &choice.source,
                    OutsideGameChoiceSource::FaceUpExile { object_id } if *object_id == exiled
                )
            }),
            _ => false,
        }
    }

    /// CR 400.11 + CR 400.11a + CR 701.23j, relaxed: the whole point of the
    /// axis, asserted on one board under both scopes.
    #[test]
    fn a_wish_reaches_face_up_exile_only_under_the_pre_m10_scope() {
        let (mut modern, exiled, ability) = wish_board(PlayerId(0), false);
        with_wish_scope(
            &mut modern,
            crate::types::custom_format::WishOutsideGameScope::PostM10SideboardOnly,
        );
        let mut events = Vec::new();
        effects::resolve_ability_chain(&mut modern, &ability, &mut events, 0).unwrap();
        assert!(
            !offers_face_up_exile(&modern, exiled),
            "CR 400.11: exile is an in-game zone, so a modern Wish cannot see it"
        );

        let (mut legacy, exiled, ability) = wish_board(PlayerId(0), false);
        with_wish_scope(
            &mut legacy,
            crate::types::custom_format::WishOutsideGameScope::PreM10ReachesExile,
        );
        let mut events = Vec::new();
        effects::resolve_ability_chain(&mut legacy, &ability, &mut events, 0).unwrap();
        assert!(
            offers_face_up_exile(&legacy, exiled),
            "pre-M10: a removed-from-the-game card the Wish's controller owns is \
             outside the game and may be chosen, got {:?}",
            legacy.waiting_for
        );

        // And it actually comes back, not merely appears in a list.
        crate::game::apply_as_current(
            &mut legacy,
            GameAction::ChooseOutsideGameCards {
                selections: vec![OutsideGameSelection::FaceUpExile { object_id: exiled }],
            },
        )
        .unwrap();
        assert_eq!(
            legacy.objects.get(&exiled).map(|obj| obj.zone),
            Some(Zone::Hand)
        );
        assert!(!legacy.exile.contains(&exiled));
    }

    /// CR 108.2 + CR 109.1 + CR 723.3c: the face-up exile half of the pool
    /// offers CARDS. A non-card copy of a card (the CR 723.3c retained prepare
    /// copy's shape: `is_copy`, not a token, owned by the Wish's controller)
    /// in exile is not offered, while the real card of the same type is.
    #[test]
    fn exile_card_population_wish_offers_only_cards_in_exile() {
        let (mut state, exiled, ability) = wish_board(PlayerId(0), false);
        let copy = create_object(
            &mut state,
            CardId(51),
            PlayerId(0),
            "Retained Copy".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&copy).unwrap();
            obj.card_types = CardType {
                core_types: vec![CoreType::Artifact],
                ..Default::default()
            };
            obj.is_copy = true;
        }
        with_wish_scope(
            &mut state,
            crate::types::custom_format::WishOutsideGameScope::PreM10ReachesExile,
        );
        effects::resolve_ability_chain(&mut state, &ability, &mut Vec::new(), 0).unwrap();
        assert!(
            offers_face_up_exile(&state, exiled),
            "reach guard: the real exiled card is offered, got {:?}",
            state.waiting_for
        );
        assert!(
            !offers_face_up_exile(&state, copy),
            "the non-card copy is not a card in exile"
        );
    }

    /// The widening is additive: the sideboard half of the pool is untouched.
    /// Without this, replacing the pool rather than widening it would pass the
    /// test above.
    #[test]
    fn the_pre_m10_scope_keeps_the_sideboard_half_of_the_pool() {
        let (mut state, exiled, ability) = wish_board(PlayerId(0), false);
        with_wish_scope(
            &mut state,
            crate::types::custom_format::WishOutsideGameScope::PreM10ReachesExile,
        );
        let mut events = Vec::new();
        effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        let WaitingFor::OutsideGameChoice { choices, .. } = &state.waiting_for else {
            panic!("expected OutsideGameChoice, got {:?}", state.waiting_for);
        };
        assert!(
            choices.iter().any(|choice| matches!(
                &choice.source,
                OutsideGameChoiceSource::Sideboard {
                    sideboard_index: 0,
                    ..
                }
            )),
            "the sideboard entry must still be offered: {choices:?}"
        );
        assert!(offers_face_up_exile(&state, exiled));
    }

    /// The legacy scope widens WHICH pool is consulted, never what that pool
    /// admits. A card the collector already refuses — one the controller does
    /// not own, or one exiled face down — stays refused, which is what makes
    /// the modern face-up-exile pool a faithful model of pre-M10 "removed from
    /// the game": you could not name a card you did not own or could not see.
    #[test]
    fn the_pre_m10_scope_admits_no_card_the_modern_pool_would_refuse() {
        for (label, owner, face_down) in [
            ("owned by an opponent", PlayerId(1), false),
            ("exiled face down", PlayerId(0), true),
        ] {
            let (mut state, exiled, ability) = wish_board(owner, face_down);
            with_wish_scope(
                &mut state,
                crate::types::custom_format::WishOutsideGameScope::PreM10ReachesExile,
            );
            let mut events = Vec::new();
            effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
            assert!(
                !offers_face_up_exile(&state, exiled),
                "{label}: must not be offered even under the legacy scope"
            );
        }
    }

    /// CR 201.2b + CR 202.3d + CR 709.4b/c + CR 110.4 + CR 702.73a + CR 208.1:
    /// Verify `selection_satisfies_constraint` across ALL 10 `SharedQuality`
    /// variants under BOTH `DoesNotShare` and `Shares`, plus `TotalManaValue`
    /// and backtracking `MatchEachFilter`.
    #[test]
    fn selection_satisfies_constraint_covers_all_variants() {
        use crate::types::ability::{Comparator, PtValue};
        use crate::types::card::CardMetadata;
        use crate::types::card_type::Supertype;
        use crate::types::keywords::Keyword;
        use crate::types::mana::{ManaColor, ManaCost, ManaCostShard};

        let mut state = GameState::new_two_player(99);
        state.all_creature_types = vec![
            "Elf".to_string(),
            "Goblin".to_string(),
            "Shrine".to_string(),
        ];

        let mut elf = CardFace {
            name: "Llanowar Elves".to_string(),
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 0,
            },
            card_type: CardType {
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Elf".to_string()],
                ..Default::default()
            },
            power: Some(PtValue::Fixed(1)),
            toughness: Some(PtValue::Fixed(1)),
            ..Default::default()
        };
        let mut goblin = CardFace {
            name: "Goblin Guide".to_string(),
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            },
            card_type: CardType {
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Goblin".to_string()],
                ..Default::default()
            },
            power: Some(PtValue::Fixed(2)),
            toughness: Some(PtValue::Fixed(2)),
            ..Default::default()
        };
        let mut changeling = CardFace {
            name: "Universal Automaton".to_string(),
            mana_cost: ManaCost::Cost {
                shards: vec![],
                generic: 1,
            },
            card_type: CardType {
                core_types: vec![CoreType::Artifact, CoreType::Creature],
                ..Default::default()
            },
            power: Some(PtValue::Fixed(1)),
            toughness: Some(PtValue::Fixed(1)),
            keywords: vec![Keyword::Changeling],
            ..Default::default()
        };
        let mut kindred_instant = CardFace {
            name: "Tarfire".to_string(),
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            },
            card_type: CardType {
                core_types: vec![CoreType::Tribal, CoreType::Instant],
                subtypes: vec!["Goblin".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let mut kindred_sorcery = CardFace {
            name: "Fodder Launch".to_string(),
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 3,
            },
            card_type: CardType {
                core_types: vec![CoreType::Tribal, CoreType::Sorcery],
                subtypes: vec!["Goblin".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let mut forest_a = CardFace {
            name: "Forest".to_string(),
            card_type: CardType {
                supertypes: vec![Supertype::Basic],
                core_types: vec![CoreType::Land],
                subtypes: vec!["Forest".to_string()],
            },
            ..Default::default()
        };
        let mut breeding_pool = CardFace {
            name: "Breeding Pool".to_string(),
            card_type: CardType {
                core_types: vec![CoreType::Land],
                subtypes: vec!["Forest".to_string(), "Island".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let mut mountain = CardFace {
            name: "Mountain".to_string(),
            card_type: CardType {
                supertypes: vec![Supertype::Basic],
                core_types: vec![CoreType::Land],
                subtypes: vec!["Mountain".to_string()],
            },
            ..Default::default()
        };
        // Split card Assault // Battery: combined MV 5, colors R + G, types Sorcery.
        let mut split_card = CardFace {
            name: "Assault // Battery".to_string(),
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            },
            card_type: CardType {
                core_types: vec![CoreType::Sorcery],
                ..Default::default()
            },
            metadata: CardMetadata {
                off_stack_mana_value_override: Some(5),
                off_stack_mana_costs: vec![
                    ManaCost::Cost {
                        shards: vec![ManaCostShard::Red],
                        generic: 0,
                    },
                    ManaCost::Cost {
                        shards: vec![ManaCostShard::Green],
                        generic: 3,
                    },
                ],
                off_stack_names: vec!["Assault".to_string(), "Battery".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let mut honden_cleansing_fire = CardFace {
            name: "Honden of Cleansing Fire".to_string(),
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::White],
                generic: 3,
            },
            card_type: CardType {
                supertypes: vec![Supertype::Legendary],
                core_types: vec![CoreType::Enchantment],
                subtypes: vec!["Shrine".to_string()],
            },
            ..Default::default()
        };
        let mut honden_seeing_winds = CardFace {
            name: "Honden of Seeing Winds".to_string(),
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 4,
            },
            card_type: CardType {
                supertypes: vec![Supertype::Legendary],
                core_types: vec![CoreType::Enchantment],
                subtypes: vec!["Shrine".to_string()],
            },
            ..Default::default()
        };
        // Keep `color_override` exercised as well.
        let mut override_black = CardFace {
            name: "Slaughter Pact".to_string(),
            mana_cost: ManaCost::Cost {
                shards: vec![],
                generic: 0,
            },
            color_override: Some(vec![ManaColor::Black]),
            card_type: CardType {
                core_types: vec![CoreType::Instant],
                ..Default::default()
            },
            ..Default::default()
        };
        // Prevent unused-mut lints by moving into entries.
        let faces = [
            &mut elf,
            &mut goblin,
            &mut changeling,
            &mut kindred_instant,
            &mut kindred_sorcery,
            &mut forest_a,
            &mut breeding_pool,
            &mut mountain,
            &mut split_card,
            &mut honden_cleansing_fire,
            &mut honden_seeing_winds,
            &mut override_black,
        ];
        let choices: Vec<OutsideGameChoiceEntry> = faces
            .into_iter()
            .enumerate()
            .map(|(idx, f)| OutsideGameChoiceEntry {
                source: OutsideGameChoiceSource::Sideboard {
                    sideboard_index: idx,
                    card: f.clone(),
                },
                count: 2,
                name: f.name.clone(),
                max_selectable: None,
                conflict_keys: Vec::new(),
            })
            .collect();
        let sb = |idx: usize| OutsideGameSelection::Sideboard {
            sideboard_index: idx,
        };
        let check = |sels: &[OutsideGameSelection], c: &SearchSelectionConstraint| {
            selection_satisfies_constraint(&state, &choices, sels, c)
        };
        let sq = |q: SharedQuality, r: SharedQualityRelation| {
            SearchSelectionConstraint::SharesQualities {
                qualities: vec![q],
                relation: r,
            }
        };

        // 1. Name (CR 201.2b)
        assert!(!check(
            &[sb(0), sb(0)],
            &sq(SharedQuality::Name, SharedQualityRelation::DoesNotShare)
        ));
        assert!(check(
            &[sb(0), sb(1)],
            &sq(SharedQuality::Name, SharedQualityRelation::DoesNotShare)
        ));
        assert!(check(
            &[sb(0), sb(0)],
            &sq(SharedQuality::Name, SharedQualityRelation::Shares)
        ));
        assert!(!check(
            &[sb(0), sb(1)],
            &sq(SharedQuality::Name, SharedQualityRelation::Shares)
        ));

        // 2. ManaValue (including CR 202.3d + CR 709.4b split combined MV 5 vs MV 1)
        assert!(!check(
            &[sb(0), sb(1)],
            &sq(
                SharedQuality::ManaValue,
                SharedQualityRelation::DoesNotShare
            )
        ));
        assert!(check(
            &[sb(0), sb(8)],
            &sq(
                SharedQuality::ManaValue,
                SharedQualityRelation::DoesNotShare
            )
        ));
        assert!(check(
            &[sb(0), sb(1)],
            &sq(SharedQuality::ManaValue, SharedQualityRelation::Shares)
        ));
        assert!(!check(
            &[sb(0), sb(8)],
            &sq(SharedQuality::ManaValue, SharedQualityRelation::Shares)
        ));

        // 3. Power (1 vs 1 vs 2)
        assert!(!check(
            &[sb(0), sb(2)],
            &sq(SharedQuality::Power, SharedQualityRelation::DoesNotShare)
        ));
        assert!(check(
            &[sb(0), sb(1)],
            &sq(SharedQuality::Power, SharedQualityRelation::DoesNotShare)
        ));
        assert!(check(
            &[sb(0), sb(2)],
            &sq(SharedQuality::Power, SharedQualityRelation::Shares)
        ));
        assert!(!check(
            &[sb(0), sb(1)],
            &sq(SharedQuality::Power, SharedQualityRelation::Shares)
        ));

        // 4. Toughness (1 vs 1 vs 2)
        assert!(!check(
            &[sb(0), sb(2)],
            &sq(
                SharedQuality::Toughness,
                SharedQualityRelation::DoesNotShare
            )
        ));
        assert!(check(
            &[sb(0), sb(1)],
            &sq(
                SharedQuality::Toughness,
                SharedQualityRelation::DoesNotShare
            )
        ));
        assert!(check(
            &[sb(0), sb(2)],
            &sq(SharedQuality::Toughness, SharedQualityRelation::Shares)
        ));
        assert!(!check(
            &[sb(0), sb(1)],
            &sq(SharedQuality::Toughness, SharedQualityRelation::Shares)
        ));

        // 5. TotalPowerToughness (2 vs 2 vs 4)
        assert!(!check(
            &[sb(0), sb(2)],
            &sq(
                SharedQuality::TotalPowerToughness,
                SharedQualityRelation::DoesNotShare
            )
        ));
        assert!(check(
            &[sb(0), sb(1)],
            &sq(
                SharedQuality::TotalPowerToughness,
                SharedQualityRelation::DoesNotShare
            )
        ));
        assert!(check(
            &[sb(0), sb(2)],
            &sq(
                SharedQuality::TotalPowerToughness,
                SharedQualityRelation::Shares
            )
        ));
        assert!(!check(
            &[sb(0), sb(1)],
            &sq(
                SharedQuality::TotalPowerToughness,
                SharedQualityRelation::Shares
            )
        ));

        // 6. CreatureType (including CR 702.73a Changeling colliding with Elf)
        assert!(!check(
            &[sb(0), sb(2)],
            &sq(
                SharedQuality::CreatureType,
                SharedQualityRelation::DoesNotShare
            )
        ));
        assert!(check(
            &[sb(0), sb(1)],
            &sq(
                SharedQuality::CreatureType,
                SharedQualityRelation::DoesNotShare
            )
        ));
        assert!(check(
            &[sb(0), sb(2)],
            &sq(SharedQuality::CreatureType, SharedQualityRelation::Shares)
        ));
        assert!(!check(
            &[sb(0), sb(1)],
            &sq(SharedQuality::CreatureType, SharedQualityRelation::Shares)
        ));

        // 7. Color (CR 709.4b split R+G collides with Green Elf; color_override Black collides with Fodder Launch)
        assert!(!check(
            &[sb(0), sb(8)],
            &sq(SharedQuality::Color, SharedQualityRelation::DoesNotShare)
        ));
        assert!(check(
            &[sb(0), sb(1)],
            &sq(SharedQuality::Color, SharedQualityRelation::DoesNotShare)
        ));
        assert!(check(
            &[sb(4), sb(11)],
            &sq(SharedQuality::Color, SharedQualityRelation::Shares)
        ));
        assert!(!check(
            &[sb(0), sb(11)],
            &sq(SharedQuality::Color, SharedQualityRelation::Shares)
        ));

        // 8. CardType (Elf + Goblin share Creature; Elf + Forest don't)
        assert!(!check(
            &[sb(0), sb(1)],
            &sq(SharedQuality::CardType, SharedQualityRelation::DoesNotShare)
        ));
        assert!(check(
            &[sb(0), sb(5)],
            &sq(SharedQuality::CardType, SharedQualityRelation::DoesNotShare)
        ));
        assert!(check(
            &[sb(0), sb(1)],
            &sq(SharedQuality::CardType, SharedQualityRelation::Shares)
        ));
        assert!(!check(
            &[sb(0), sb(5)],
            &sq(SharedQuality::CardType, SharedQualityRelation::Shares)
        ));

        // 9. LandType (Forest + Breeding Pool share Forest; Forest + Mountain don't)
        assert!(!check(
            &[sb(5), sb(6)],
            &sq(SharedQuality::LandType, SharedQualityRelation::DoesNotShare)
        ));
        assert!(check(
            &[sb(5), sb(7)],
            &sq(SharedQuality::LandType, SharedQualityRelation::DoesNotShare)
        ));
        assert!(check(
            &[sb(5), sb(6)],
            &sq(SharedQuality::LandType, SharedQualityRelation::Shares)
        ));
        assert!(!check(
            &[sb(5), sb(7)],
            &sq(SharedQuality::LandType, SharedQualityRelation::Shares)
        ));

        // 10. PermanentType (CR 110.4: Tribal/Kindred is NOT a permanent type!)
        assert!(check(
            &[sb(3), sb(4)],
            &sq(
                SharedQuality::PermanentType,
                SharedQualityRelation::DoesNotShare
            )
        ));
        assert!(!check(
            &[sb(3), sb(4)],
            &sq(SharedQuality::PermanentType, SharedQualityRelation::Shares)
        ));
        assert!(!check(
            &[sb(0), sb(1)],
            &sq(
                SharedQuality::PermanentType,
                SharedQualityRelation::DoesNotShare
            )
        ));
        assert!(check(
            &[sb(0), sb(1)],
            &sq(SharedQuality::PermanentType, SharedQualityRelation::Shares)
        ));

        // TotalManaValue (Assault // Battery MV 5 + Elf MV 1 = 6)
        let tmv = SearchSelectionConstraint::TotalManaValue {
            comparator: Comparator::LE,
            value: 5,
        };
        assert!(!check(&[sb(8), sb(0)], &tmv));
        assert!(check(&[sb(0), sb(1)], &tmv));

        // MatchEachFilter backtracking: [Land-or-Shrine, Shrine] with real printed
        // Honden of Cleansing Fire + Honden of Seeing Winds + Forest + Mountain.
        // Putting Honden of Seeing Winds first forces backtracking from slot 0 -> slot 1
        // so Forest can take slot 0.
        let land_or_shrine = TargetFilter::Or {
            filters: vec![
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Land)),
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Subtype("Shrine".to_string()))),
            ],
        };
        let shrine_only =
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Subtype("Shrine".to_string())));
        let mef = SearchSelectionConstraint::MatchEachFilter {
            filters: vec![land_or_shrine, shrine_only],
        };
        assert!(check(&[sb(5), sb(10)], &mef));
        assert!(check(&[sb(10), sb(5)], &mef));
        assert!(check(&[sb(9), sb(10)], &mef));
        assert!(!check(&[sb(5), sb(7)], &mef));
    }

    /// CR 101.3 + CR 608.2d defense-in-depth: Direct `resolve` of an exact-2
    /// distinct-names `SearchOutsideGame` on an infeasible pool (`[Lightning Bolt x4]`)
    /// must NOT clamp `count` down to 1 or open an unsatisfiable prompt.
    #[test]
    fn exact_count_infeasible_pool_never_clamps_or_opens_prompt() {
        let mut state = state_with_sideboard(vec![entry("Lightning Bolt", CoreType::Instant, 4)]);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Extrapolate the Impossible".to_string(),
            Zone::Stack,
        );
        let ability = ResolvedAbility::new(
            Effect::SearchOutsideGame {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 2 },
                reveal: true,
                destination: Zone::Hand,
                source_pool: OutsideGameSourcePool::Sideboard,
                selection_constraint: SearchSelectionConstraint::SharesQualities {
                    qualities: vec![SharedQuality::Name],
                    relation: SharedQualityRelation::DoesNotShare,
                },
                opponent_choice: Some(crate::types::ability::OutsideGameOpponentChoice {
                    chooser: crate::types::ability::Chooser::Opponent,
                    count: 1,
                }),
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        assert!(
            !matches!(state.waiting_for, WaitingFor::OutsideGameChoice { .. }),
            "infeasible exact-2 pool must not open OutsideGameChoice, got {:?}",
            state.waiting_for
        );
    }

    /// Check 7a disclosure: No printed card currently reveals duplicate
    /// sideboard copies for an opponent to choose two; nearest printed card is
    /// `Extrapolate the Impossible`. This test covers the general two-stage
    /// class "reveal three cards you own from outside the game. An opponent
    /// chooses two of them. You put those cards into your hand."
    ///
    /// CR 400.11b + CR 701.20a + CR 608.2d: Stage 1 must coalesce repeated
    /// `Sideboard { sideboard_index }` selections into one Stage 2 entry with
    /// incremented `count`, preserve multiplicity in `CardsRevealed::card_names`,
    /// and compute `effective_choose` from total revealed copies so Stage 2 can
    /// pick two copies while leaving the third outside the game.
    #[test]
    fn stage1_coalesces_duplicate_sideboard_entries_for_multi_pick_stage2() {
        let mut state = state_with_sideboard(vec![entry("Lightning Bolt", CoreType::Instant, 3)]);
        let source = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Synthetic Multi-Copy Wish".to_string(),
            Zone::Stack,
        );
        let ability = ResolvedAbility::new(
            Effect::SearchOutsideGame {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 3 },
                reveal: true,
                destination: Zone::Hand,
                source_pool: OutsideGameSourcePool::Sideboard,
                selection_constraint: SearchSelectionConstraint::None,
                opponent_choice: Some(crate::types::ability::OutsideGameOpponentChoice {
                    chooser: crate::types::ability::Chooser::Opponent,
                    count: 2,
                }),
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // Stage 1: controller reveals all 3 copies of sideboard slot 0.
        let stage1 = crate::game::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                ],
            },
        )
        .expect("Stage 1 duplicate reveal should succeed");

        assert!(
            stage1.events.iter().any(|ev| matches!(
                ev,
                GameEvent::CardsRevealed { player, card_names, .. }
                    if *player == PlayerId(0)
                        && card_names
                            == &[
                                "Lightning Bolt".to_string(),
                                "Lightning Bolt".to_string(),
                                "Lightning Bolt".to_string(),
                            ]
            )),
            "CR 701.20a: CardsRevealed must report all 3 revealed copies, got {:?}",
            stage1.events
        );

        // Stage 2: single coalesced sideboard entry with count == 3 and choose count == 2.
        match &state.waiting_for {
            WaitingFor::OutsideGameChoice {
                player,
                choices,
                count,
                stage,
                ..
            } => {
                assert_eq!(*player, PlayerId(1));
                assert_eq!(*count, 2);
                assert_eq!(
                    *stage,
                    OutsideGameChoiceStage::ChooseRevealedSubset { owner: PlayerId(0) }
                );
                assert_eq!(choices.len(), 1);
                assert_eq!(choices[0].count, 3);
                assert_eq!(choices[0].name, "Lightning Bolt");
            }
            other => panic!("expected coalesced Stage 2 OutsideGameChoice, got {other:?}"),
        }

        // Opponent picks 2 of the 3 copies -> 2 enter P0's hand, 1 stays outside the game.
        crate::game::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                ],
            },
        )
        .expect("Stage 2 pick of 2 coalesced copies must succeed");

        let p0_hand_bolts = state.players[0]
            .hand
            .iter()
            .filter(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|o| o.name == "Lightning Bolt")
            })
            .count();
        assert_eq!(p0_hand_bolts, 2);
        assert_eq!(state.outside_game_cards_brought_in.len(), 1);
        assert_eq!(state.outside_game_cards_brought_in[0].sideboard_index, 0);
        assert_eq!(state.outside_game_cards_brought_in[0].count, 2);
    }

    /// Backtracking pruning check: 15 real printed mono-type `Creature` cards
    /// x 4 copies (60-card infeasible pool) for a non-`Name` constraint
    /// (`DoesNotShare([CardType])`, `count = 4`) must return `false` in <= 20
    /// recursive visits (16 visits with both duplicate-copy skip and prefix
    /// pruning; removing either optimization exceeds 20 visits immediately),
    /// while swapping 3 slots to real printed non-creatures flips it to `true`.
    #[test]
    fn has_legal_selection_prunes_60_card_infeasible_pool_for_non_name_constraint() {
        let state = GameState::new_two_player(42);
        const REAL_CREATURES: [&str; 15] = [
            "Grizzly Bears",
            "Runeclaw Bear",
            "Llanowar Elves",
            "Savannah Lions",
            "Hill Giant",
            "Gray Ogre",
            "Pearled Unicorn",
            "Coral Merfolk",
            "Scathe Zombies",
            "Craw Wurm",
            "Mons's Goblin Raiders",
            "Merfolk of the Pearl Trident",
            "Fugitive Wizard",
            "Goblin Piker",
            "Elvish Warrior",
        ];
        let mut choices: Vec<OutsideGameChoiceEntry> = REAL_CREATURES
            .into_iter()
            .enumerate()
            .map(|(idx, name)| {
                let face = CardFace {
                    name: name.to_string(),
                    card_type: CardType {
                        core_types: vec![CoreType::Creature],
                        ..Default::default()
                    },
                    ..Default::default()
                };
                OutsideGameChoiceEntry {
                    source: OutsideGameChoiceSource::Sideboard {
                        sideboard_index: idx,
                        card: face,
                    },
                    count: 4,
                    name: name.to_string(),
                    max_selectable: None,
                    conflict_keys: Vec::new(),
                }
            })
            .collect();
        let constraint = SearchSelectionConstraint::SharesQualities {
            qualities: vec![SharedQuality::CardType],
            relation: SharedQualityRelation::DoesNotShare,
        };
        let (feasible, visits) =
            has_legal_selection_counting_visits(&state, &choices, 4, &constraint);
        assert!(!feasible);
        assert!(
            visits <= 20,
            "duplicate-copy skip + partial-prefix pruning must bound 60-card infeasible pool to <= 20 visits, got {visits}"
        );

        // Paired positive reach-guard: swap 3 slots to real printed non-creatures -> feasible.
        for (slot, name, core_type) in [
            (12, "Lightning Bolt", CoreType::Instant),
            (13, "Divination", CoreType::Sorcery),
            (14, "Forest", CoreType::Land),
        ] {
            choices[slot].name = name.to_string();
            if let OutsideGameChoiceSource::Sideboard { card, .. } = &mut choices[slot].source {
                card.name = name.to_string();
                card.card_type.core_types = vec![core_type];
            }
        }
        let (pos_feasible, pos_visits) =
            has_legal_selection_counting_visits(&state, &choices, 4, &constraint);
        assert!(pos_feasible);
        assert!(pos_visits > 0);
    }

    /// CR 701.20a: Two-stage `opponent_choice` requires `reveal: true` both at
    /// `resolve` time and as defense-in-depth at Stage 1 `RevealForSubsetChoice`
    /// submission so unrevealed cards can never enter public Stage 2.
    #[test]
    fn opponent_choice_requires_reveal_true_at_resolve_and_stage1() {
        let make_ability = |source, reveal| {
            ResolvedAbility::new(
                Effect::SearchOutsideGame {
                    filter: TargetFilter::Any,
                    count: QuantityExpr::Fixed { value: 2 },
                    reveal,
                    destination: Zone::Hand,
                    source_pool: OutsideGameSourcePool::Sideboard,
                    selection_constraint: SearchSelectionConstraint::SharesQualities {
                        qualities: vec![SharedQuality::Name],
                        relation: SharedQualityRelation::DoesNotShare,
                    },
                    opponent_choice: Some(crate::types::ability::OutsideGameOpponentChoice {
                        chooser: crate::types::ability::Chooser::Opponent,
                        count: 1,
                    }),
                },
                vec![],
                source,
                PlayerId(0),
            )
        };

        // 1. `resolve` rejects `reveal: false` with `opponent_choice: Some(_)`.
        let mut state_bad = state_with_sideboard(vec![
            entry("Doom Blade", CoreType::Instant, 1),
            entry("Dark Ritual", CoreType::Instant, 1),
        ]);
        let src_bad = create_object(
            &mut state_bad,
            CardId(110),
            PlayerId(0),
            "Extrapolate the Impossible".to_string(),
            Zone::Stack,
        );
        let mut events_bad = Vec::new();
        let err = resolve(
            &mut state_bad,
            &make_ability(src_bad, false),
            &mut events_bad,
        );
        assert!(
            matches!(err, Err(EffectError::InvalidParam(_))),
            "CR 701.20a: resolve must reject opponent_choice with reveal: false, got {err:?}"
        );

        // 2. Stage 1 submission rejects `reveal: false` defense-in-depth without advancing to Stage 2.
        let mut state_stage1_bad = state_with_sideboard(vec![
            entry("Doom Blade", CoreType::Instant, 1),
            entry("Dark Ritual", CoreType::Instant, 1),
        ]);
        let choices = vec![
            sideboard_choice(
                0,
                &state_stage1_bad.deck_pools[0].current_sideboard[0].clone(),
            ),
            sideboard_choice(
                1,
                &state_stage1_bad.deck_pools[0].current_sideboard[1].clone(),
            ),
        ];
        state_stage1_bad.waiting_for = WaitingFor::OutsideGameChoice {
            player: PlayerId(0),
            source_id: ObjectId(111),
            choices,
            count: 2,
            reveal: false,
            up_to: false,
            destination: Zone::Hand,
            constraint: SearchSelectionConstraint::SharesQualities {
                qualities: vec![SharedQuality::Name],
                relation: SharedQualityRelation::DoesNotShare,
            },
            stage: OutsideGameChoiceStage::RevealForSubsetChoice {
                chooser: crate::types::ability::Chooser::Opponent,
                choose_count: 1,
            },
            selection_mode: OutsideGameSelectionMode::DifferentNames,
        };
        let stage1_err = crate::game::apply_as_current(
            &mut state_stage1_bad,
            crate::types::actions::GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::Sideboard { sideboard_index: 1 },
                ],
            },
        );
        assert!(
            stage1_err.is_err(),
            "CR 701.20a: Stage 1 RevealForSubsetChoice must reject reveal: false"
        );
        assert!(
            !matches!(
                state_stage1_bad.waiting_for,
                WaitingFor::OutsideGameChoice {
                    stage: OutsideGameChoiceStage::ChooseRevealedSubset { .. },
                    ..
                }
            ),
            "rejected Stage 1 must not advance to public ChooseRevealedSubset"
        );

        // 3. Paired positive reach-guard: identical setup with `reveal: true` opens Stage 1 and advances to Stage 2.
        let mut state_ok = state_with_sideboard(vec![
            entry("Doom Blade", CoreType::Instant, 1),
            entry("Dark Ritual", CoreType::Instant, 1),
        ]);
        let src_ok = create_object(
            &mut state_ok,
            CardId(112),
            PlayerId(0),
            "Extrapolate the Impossible".to_string(),
            Zone::Stack,
        );
        let mut events_ok = Vec::new();
        resolve(&mut state_ok, &make_ability(src_ok, true), &mut events_ok)
            .expect("reveal: true with opponent_choice must open Stage 1");
        crate::game::apply_as_current(
            &mut state_ok,
            crate::types::actions::GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::Sideboard { sideboard_index: 1 },
                ],
            },
        )
        .expect("reveal: true Stage 1 must advance to Stage 2");
        assert!(matches!(
            state_ok.waiting_for,
            WaitingFor::OutsideGameChoice {
                stage: OutsideGameChoiceStage::ChooseRevealedSubset { owner: PlayerId(0) },
                ..
            }
        ));
    }

    /// Check 7a disclosure: No printed card currently has an `up_to` two-stage
    /// reveal-from-outside-the-game-for-opponent-choice ability; nearest printed
    /// card is `Extrapolate the Impossible`. Tests the general `up_to` Stage 1
    /// empty-selection seam.
    ///
    /// CR 701.20a: Declining an `up_to` Stage 1 reveal with `[]` must emit zero
    /// `CardsRevealed` events, while revealing a card on the paired positive
    /// branch emits `CardsRevealed`.
    #[test]
    fn stage1_up_to_empty_selection_emits_no_cards_revealed_event() {
        let make_stage1 = || {
            let mut state =
                state_with_sideboard(vec![entry("Lightning Bolt", CoreType::Instant, 1)]);
            let source = create_object(
                &mut state,
                CardId(102),
                PlayerId(0),
                "Synthetic Up-To Wish".to_string(),
                Zone::Stack,
            );
            let ability = ResolvedAbility::new(
                Effect::SearchOutsideGame {
                    filter: TargetFilter::Any,
                    count: QuantityExpr::UpTo {
                        max: Box::new(QuantityExpr::Fixed { value: 2 }),
                    },
                    reveal: true,
                    destination: Zone::Hand,
                    source_pool: OutsideGameSourcePool::Sideboard,
                    selection_constraint: SearchSelectionConstraint::None,
                    opponent_choice: Some(crate::types::ability::OutsideGameOpponentChoice {
                        chooser: crate::types::ability::Chooser::Opponent,
                        count: 1,
                    }),
                },
                vec![],
                source,
                PlayerId(0),
            );
            let mut events = Vec::new();
            effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
            state
        };

        // Empty selection -> zero CardsRevealed events, returns directly to Priority.
        let mut empty_state = make_stage1();
        let empty_res = crate::game::apply_as_current(
            &mut empty_state,
            crate::types::actions::GameAction::ChooseOutsideGameCards { selections: vec![] },
        )
        .expect("up_to Stage 1 accepts empty selection");
        assert!(
            !empty_res
                .events
                .iter()
                .any(|ev| matches!(ev, GameEvent::CardsRevealed { .. })),
            "CR 701.20a: empty Stage 1 selection must not emit CardsRevealed, got {:?}",
            empty_res.events
        );
        assert!(matches!(
            empty_state.waiting_for,
            WaitingFor::Priority { player } if player == PlayerId(0)
        ));

        // Paired positive reach-guard: selecting 1 card emits CardsRevealed.
        let mut pos_state = make_stage1();
        let pos_res = crate::game::apply_as_current(
            &mut pos_state,
            crate::types::actions::GameAction::ChooseOutsideGameCards {
                selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 0 }],
            },
        )
        .expect("up_to Stage 1 accepts 1-card reveal");
        assert!(pos_res.events.iter().any(|ev| matches!(
            ev,
            GameEvent::CardsRevealed { card_names, .. }
                if card_names == &["Lightning Bolt".to_string()]
        )));
    }

    #[test]
    fn turn_control_excludes_outside_game_candidates_but_preserves_public_face_up_exile() {
        let mut state = state_with_sideboard(vec![
            entry("Doom Blade", CoreType::Instant, 1),
            entry("Dark Ritual", CoreType::Instant, 1),
        ]);
        state.active_player = PlayerId(0);
        state.turn_decision_controller = Some(PlayerId(1));

        let exiled_eldrazi = create_object(
            &mut state,
            CardId(201),
            PlayerId(0),
            "Eldrazi Displacer".to_string(),
            Zone::Exile,
        );
        state.objects.get_mut(&exiled_eldrazi).unwrap().card_types = CardType {
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Eldrazi".to_string()],
            ..Default::default()
        };

        let src = create_object(
            &mut state,
            CardId(202),
            PlayerId(0),
            "Wish Probe".to_string(),
            Zone::Stack,
        );

        // F1: Sideboard-only Extrapolate is infeasible under turn control and resolves
        // without opening an unanswerable OutsideGameChoice prompt.
        let extrapolate = ResolvedAbility::new(
            Effect::SearchOutsideGame {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 2 },
                reveal: true,
                destination: Zone::Hand,
                source_pool: OutsideGameSourcePool::Sideboard,
                selection_constraint: SearchSelectionConstraint::SharesQualities {
                    qualities: vec![SharedQuality::Name],
                    relation: SharedQualityRelation::DoesNotShare,
                },
                opponent_choice: Some(crate::types::ability::OutsideGameOpponentChoice {
                    chooser: crate::types::ability::Chooser::Opponent,
                    count: 1,
                }),
            },
            vec![],
            src,
            PlayerId(0),
        );
        assert!(
            optional_search_is_infeasible(&state, &extrapolate),
            "CR 724.4: sideboard-only search must be infeasible under turn control"
        );
        let mut events = Vec::new();
        resolve(&mut state, &extrapolate, &mut events).unwrap();
        assert!(
            !matches!(state.waiting_for, WaitingFor::OutsideGameChoice { .. }),
            "CR 724.4: direct resolve under turn control must not open OutsideGameChoice"
        );

        // F2: Coax-class SideboardOrFaceUpExile keeps ONLY the face-up exiled Eldrazi.
        let coax = ResolvedAbility::new(
            Effect::SearchOutsideGame {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Subtype("Eldrazi".to_string())],
                    ..Default::default()
                }),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: true,
                destination: Zone::Hand,
                source_pool: OutsideGameSourcePool::SideboardAndFaceUpExile,
                selection_constraint: SearchSelectionConstraint::None,
                opponent_choice: None,
            },
            vec![],
            src,
            PlayerId(0),
        );
        assert!(
            !optional_search_is_infeasible(&state, &coax),
            "CR 406.3: public face-up exiled Eldrazi remains legal under turn control"
        );
        events.clear();
        resolve(&mut state, &coax, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::OutsideGameChoice { choices, count, .. } => {
                assert_eq!(*count, 1);
                assert_eq!(choices.len(), 1);
                assert!(matches!(
                    choices[0].source,
                    OutsideGameChoiceSource::FaceUpExile { object_id } if object_id == exiled_eldrazi
                ));
            }
            other => panic!("expected OutsideGameChoice with FaceUpExile only, got {other:?}"),
        }
    }

    #[test]
    fn limited_basic_land_supply_respects_format_filter_turn_control_and_different_names() {
        let make_limited = |format_config| {
            let mut state = GameState::new(format_config, 2, 42);
            state.deck_pools = vec![PlayerDeckPool {
                player: PlayerId(0),
                current_sideboard: Arc::new(Vec::new()),
                ..Default::default()
            }];
            state
        };

        let make_wish = |src: ObjectId, filter: TargetFilter, count: i32, distinct: bool| {
            ResolvedAbility::new(
                Effect::SearchOutsideGame {
                    filter,
                    count: QuantityExpr::Fixed { value: count },
                    reveal: true,
                    destination: Zone::Hand,
                    source_pool: OutsideGameSourcePool::Sideboard,
                    selection_constraint: if distinct {
                        SearchSelectionConstraint::SharesQualities {
                            qualities: vec![SharedQuality::Name],
                            relation: SharedQualityRelation::DoesNotShare,
                        }
                    } else {
                        SearchSelectionConstraint::None
                    },
                    opponent_choice: None,
                },
                vec![],
                src,
                PlayerId(0),
            )
        };

        // 1. Limited Living Wish (creature or land) offers all 5 basic lands even with empty sideboard.
        let mut limited = make_limited(crate::types::format::FormatConfig::limited());
        let src = create_object(
            &mut limited,
            CardId(301),
            PlayerId(0),
            "Living Wish".to_string(),
            Zone::Stack,
        );
        let living_wish = make_wish(
            src,
            TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::AnyOf(vec![
                    TypeFilter::Creature,
                    TypeFilter::Land,
                ])],
                ..Default::default()
            }),
            1,
            false,
        );
        let mut events = Vec::new();
        resolve(&mut limited, &living_wish, &mut events).unwrap();
        match &limited.waiting_for {
            WaitingFor::OutsideGameChoice { choices, .. } => {
                let names: Vec<&str> = choices.iter().map(|c| c.name.as_str()).collect();
                assert_eq!(
                    names,
                    vec!["Plains", "Island", "Swamp", "Mountain", "Forest"]
                );
                assert!(choices
                    .iter()
                    .all(|c| matches!(c.source, OutsideGameChoiceSource::LimitedBasicLand { .. })));
            }
            other => {
                panic!("expected 5 LimitedBasicLand choices for Limited Living Wish, got {other:?}")
            }
        }

        // 2. Limited Burning Wish (sorcery) offers 0 basics.
        let mut limited_bw = make_limited(crate::types::format::FormatConfig::limited());
        let src_bw = create_object(
            &mut limited_bw,
            CardId(302),
            PlayerId(0),
            "Burning Wish".to_string(),
            Zone::Stack,
        );
        let burning_wish = make_wish(
            src_bw,
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Sorcery)),
            1,
            false,
        );
        assert!(optional_search_is_infeasible(&limited_bw, &burning_wish));

        // 3. Commander Draft has SideboardPolicy::Forbidden -> 0 basics offered.
        let mut cmd_draft = make_limited(crate::types::format::FormatConfig::commander_draft());
        let src_cd = create_object(
            &mut cmd_draft,
            CardId(303),
            PlayerId(0),
            "Extrapolate".to_string(),
            Zone::Stack,
        );
        let extrapolate_cd = make_wish(src_cd, TargetFilter::Any, 2, true);
        assert!(
            !has_limited_basic_land_supply(&cmd_draft),
            "CommanderDraft must not grant Limited basic-land supply"
        );
        assert!(optional_search_is_infeasible(&cmd_draft, &extrapolate_cd));

        // 4. Limited under Mindslaver offers 0 basics (CR 724.4).
        let mut limited_controlled = make_limited(crate::types::format::FormatConfig::limited());
        limited_controlled.active_player = PlayerId(0);
        limited_controlled.turn_decision_controller = Some(PlayerId(1));
        let src_mc = create_object(
            &mut limited_controlled,
            CardId(304),
            PlayerId(0),
            "Extrapolate".to_string(),
            Zone::Stack,
        );
        let extrapolate_mc = make_wish(src_mc, TargetFilter::Any, 2, true);
        assert!(
            optional_search_is_infeasible(&limited_controlled, &extrapolate_mc),
            "CR 724.4: Limited basic-land supply must be excluded under turn control"
        );

        // 5. Physical sideboard Forest + LimitedBasicLand(Forest) share conflict_keys and
        //    are rejected under DifferentNames.
        let mut limited_dup = make_limited(crate::types::format::FormatConfig::limited());
        limited_dup.deck_pools[0].current_sideboard =
            Arc::new(vec![entry("Forest", CoreType::Land, 1)]);
        let src_dup = create_object(
            &mut limited_dup,
            CardId(305),
            PlayerId(0),
            "Extrapolate".to_string(),
            Zone::Stack,
        );
        let extrapolate_dup = make_wish(src_dup, TargetFilter::Any, 2, true);
        events.clear();
        resolve(&mut limited_dup, &extrapolate_dup, &mut events).unwrap();
        let WaitingFor::OutsideGameChoice { choices, .. } = &limited_dup.waiting_for else {
            panic!("expected OutsideGameChoice");
        };
        let sb_forest = choices
            .iter()
            .find(|c| matches!(c.source, OutsideGameChoiceSource::Sideboard { .. }))
            .expect("physical sideboard Forest present");
        let supply_forest = choices
            .iter()
            .find(|c| {
                matches!(
                    c.source,
                    OutsideGameChoiceSource::LimitedBasicLand {
                        land_type: BasicLandType::Forest,
                        ..
                    }
                )
            })
            .expect("LimitedBasicLand Forest present");
        assert_eq!(sb_forest.conflict_keys, vec!["Name:forest".to_string()]);
        assert_eq!(supply_forest.conflict_keys, vec!["Name:forest".to_string()]);
        assert!(
            crate::game::apply_as_current(
                &mut limited_dup,
                GameAction::ChooseOutsideGameCards {
                    selections: vec![
                        OutsideGameSelection::Sideboard { sideboard_index: 0 },
                        OutsideGameSelection::LimitedBasicLand {
                            land_type: BasicLandType::Forest,
                        },
                    ],
                },
            )
            .is_err(),
            "CR 201.2b: physical Forest + LimitedBasicLand(Forest) must be rejected"
        );
    }

    #[test]
    fn limited_basic_land_fallback_uses_synthesize_basic_land_mana() {
        let state = GameState::new(crate::types::format::FormatConfig::limited(), 2, 42);
        assert!(
            state.card_db.is_none(),
            "reach-guard: fallback path must run with no card_db"
        );
        assert!(
            state.card_face_registry.is_empty(),
            "reach-guard: fallback path must run with empty card_face_registry"
        );

        for &land_type in BasicLandType::all() {
            let fallback = limited_basic_land_face(&state, land_type);
            let mut expected = CardFace {
                name: land_type.as_subtype_str().to_string(),
                mana_cost: ManaCost::NoCost,
                card_type: CardType {
                    supertypes: vec![Supertype::Basic],
                    core_types: vec![CoreType::Land],
                    subtypes: vec![land_type.as_subtype_str().to_string()],
                },
                color_identity: vec![land_type.mana_color()],
                ..Default::default()
            };
            crate::database::synthesis::synthesize_basic_land_mana(&mut expected);

            assert_eq!(
                fallback.abilities.len(),
                1,
                "CR 305.6: {} fallback must have exactly one intrinsic tap mana ability",
                land_type.as_subtype_str()
            );
            assert_eq!(
                fallback.abilities,
                expected.abilities,
                "CR 305.6: {} fallback abilities must match synthesize_basic_land_mana",
                land_type.as_subtype_str()
            );
        }
    }
}
