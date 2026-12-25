use std::collections::HashSet;

use crate::game::deck_loading;
use crate::game::effects::change_zone::{self, ZoneMoveResult};
use crate::game::filter::{
    chosen_quality_sets_satisfy_relation, face_effective_mana_value, face_shared_quality_values,
    matches_target_filter, matches_target_filter_against_face, object_shared_quality_values_public,
    FilterContext,
};
use crate::game::printed_cards::apply_card_face_to_object;
use crate::game::quantity::resolve_quantity_with_targets;
use crate::game::zones;
use crate::types::ability::{
    Comparator, Effect, EffectError, EffectKind, LibraryShuffleMode, OutsideGameSourcePool,
    ResolvedAbility, SearchSelectionConstraint, SharedQuality, SharedQualityRelation, TargetFilter,
};
use crate::types::actions::OutsideGameSelection;
use crate::types::card_printing::DeckSection;
use crate::types::events::GameEvent;
use crate::types::game_state::{
    GameState, OutsideGameCardUse, OutsideGameChoiceEntry, OutsideGameChoiceSource,
    OutsideGameChoiceStage, WaitingFor,
};
use crate::types::identifiers::{CardId, ObjectId};
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

/// CR 400.11a + CR 406.3 + CR 702.139a: Single authority assembling the
/// eligible outside-game candidate pool (sideboard, revealed unused companion,
/// and format/pool-gated owned face-up exile). Shared by `resolve` and
/// `optional_search_is_infeasible` so feasibility and prompting never drift.
fn collect_outside_game_candidates(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
    source_pool: OutsideGameSourcePool,
) -> Vec<OutsideGameChoiceEntry> {
    // CR 400.11a: Sideboard half of the candidate pool. Absent when no deck
    // pool is registered for the controller (casual play / no sideboard).
    let mut choices: Vec<OutsideGameChoiceEntry> = state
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
                        name: entry.card.name.clone(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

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
            choices.push(OutsideGameChoiceEntry {
                source: OutsideGameChoiceSource::Companion {
                    card: Box::new(face.clone()),
                },
                count: 1,
                name: face.name.clone(),
            });
        }
    }

    // CR 406.3 + CR 400.11: Karn/Coax-class (and pre-M10 Wish scope) — also
    // append face-up exile cards the controller owns and that match the filter.
    if crate::game::wish_scope::effective_pool(state, source_pool).includes_face_up_exile() {
        let exile_candidates = collect_face_up_exile_candidates(state, ability, filter);
        choices.extend(exile_candidates);
    }

    choices
}

fn find_choice_entry<'a>(
    choices: &'a [OutsideGameChoiceEntry],
    selection: &OutsideGameSelection,
) -> Option<&'a OutsideGameChoiceEntry> {
    choices
        .iter()
        .find(|entry| match (&entry.source, selection) {
            (
                OutsideGameChoiceSource::Sideboard {
                    sideboard_index: a, ..
                },
                OutsideGameSelection::Sideboard { sideboard_index: b },
            ) => a == b,
            (
                OutsideGameChoiceSource::FaceUpExile { object_id: a },
                OutsideGameSelection::FaceUpExile { object_id: b },
            ) => a == b,
            (
                OutsideGameChoiceSource::BoosterPack { pack_slot: a, .. },
                OutsideGameSelection::BoosterPack { pack_slot: b },
            ) => a == b,
            (OutsideGameChoiceSource::Companion { .. }, OutsideGameSelection::Companion) => true,
            _ => false,
        })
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
        | OutsideGameChoiceSource::BoosterPack { card, .. } => Some(face_shared_quality_values(
            card,
            quality,
            &state.all_creature_types,
        )),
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
        | OutsideGameChoiceSource::BoosterPack { card, .. } => {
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
        | OutsideGameChoiceSource::BoosterPack { card, .. } => {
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
    if count == 0 {
        return selection_satisfies_constraint(state, choices, &[], constraint);
    }
    // Fast path for the common "with different names" constraint (CR 201.2b).
    if let SearchSelectionConstraint::SharesQualities {
        qualities,
        relation: SharedQualityRelation::DoesNotShare,
    } = constraint
    {
        if qualities.as_slice() == [SharedQuality::Name] {
            let distinct_names: HashSet<String> = choices
                .iter()
                .filter(|c| c.count > 0)
                .filter_map(|c| entry_shared_quality_values(state, c, &SharedQuality::Name))
                .flatten()
                .collect();
            return distinct_names.len() >= count;
        }
    }
    if matches!(constraint, SearchSelectionConstraint::None) {
        let total: usize = choices.iter().map(|c| c.count as usize).sum();
        return total >= count;
    }

    if matches!(
        constraint,
        SearchSelectionConstraint::MatchEachFilter { filters } if count > filters.len()
    ) {
        return false;
    }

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
        };
        let copies = match &choice.source {
            OutsideGameChoiceSource::Sideboard { .. } => (choice.count as usize).min(count),
            OutsideGameChoiceSource::FaceUpExile { .. }
            | OutsideGameChoiceSource::BoosterPack { .. }
            | OutsideGameChoiceSource::Companion { .. } => 1,
        };
        for _ in 0..copies {
            pool.push(sel.clone());
        }
    }
    if pool.len() < count {
        return false;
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
                comparator: Comparator::LE | Comparator::LT | Comparator::EQ,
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
                match constraint {
                    SearchSelectionConstraint::TotalManaValue {
                        comparator: Comparator::LT,
                        ..
                    } => total < *value,
                    _ => total <= *value,
                }
            }
            SearchSelectionConstraint::TotalManaValue { .. } => true,
            SearchSelectionConstraint::MatchEachFilter { .. } => {
                selection_satisfies_constraint(state, choices, picked, constraint)
            }
        }
    }

    fn search(
        state: &GameState,
        choices: &[OutsideGameChoiceEntry],
        pool: &[OutsideGameSelection],
        count: usize,
        constraint: &SearchSelectionConstraint,
        start: usize,
        picked: &mut Vec<OutsideGameSelection>,
    ) -> bool {
        if picked.len() == count {
            return selection_satisfies_constraint(state, choices, picked, constraint);
        }
        let needed = count - picked.len();
        if pool.len() - start < needed {
            return false;
        }
        for i in start..=(pool.len() - needed) {
            // Identical sideboard copies are contiguous in `pool`; skip duplicate
            // branches at the same recursion depth.
            if i > start && pool[i] == pool[i - 1] {
                continue;
            }
            if let SearchSelectionConstraint::MatchEachFilter { filters } = constraint {
                let Some(entry) = find_choice_entry(choices, &pool[i]) else {
                    continue;
                };
                if !filters
                    .iter()
                    .any(|filter| entry_matches_filter(state, entry, filter))
                {
                    continue;
                }
            }
            picked.push(pool[i].clone());
            let pruned = picked.len() < count
                && !partial_prefix_can_extend(state, choices, picked, constraint);
            if !pruned && search(state, choices, pool, count, constraint, i + 1, picked) {
                return true;
            }
            picked.pop();
        }
        false
    }

    let mut picked = Vec::with_capacity(count);
    search(state, choices, &pool, count, constraint, 0, &mut picked)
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
    let choices = collect_outside_game_candidates(state, ability, filter, *source_pool);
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

    let (inner_count, up_to) = count.peel_up_to();
    let count = resolve_quantity_with_targets(state, inner_count, ability).max(0) as usize;
    let choices = collect_outside_game_candidates(state, ability, filter, *source_pool);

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
    // card-level `targeting::zone_card_ids` listing; the CR 722.3c retained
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
                name: object.name.clone(),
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
    let card_id = CardId(state.next_object_id);
    let obj_id = zones::create_object(state, card_id, player, card_face.name.clone(), destination);
    if let Some(obj) = state.objects.get_mut(&obj_id) {
        apply_card_face_to_object(obj, card_face);
    }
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

    /// CR 108.2 + CR 109.1 + CR 722.3c: the face-up exile half of the pool
    /// offers CARDS. A non-card copy of a card (the CR 722.3c retained prepare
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
                ..Default::default()
            },
            ..Default::default()
        };
        let mut shrine_land = CardFace {
            name: "Basic Shrine".to_string(),
            card_type: CardType {
                supertypes: vec![Supertype::Basic],
                core_types: vec![CoreType::Enchantment],
                subtypes: vec!["Shrine".to_string()],
            },
            ..Default::default()
        };
        let mut nonbasic_shrine = CardFace {
            name: "Honden of Seeing Winds".to_string(),
            card_type: CardType {
                core_types: vec![CoreType::Enchantment],
                subtypes: vec!["Shrine".to_string()],
                ..Default::default()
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
            &mut shrine_land,
            &mut nonbasic_shrine,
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

        // MatchEachFilter backtracking: [basic-or-Shrine, Shrine] with [Basic Shrine, nonbasic Shrine]
        // and reversed order [nonbasic Shrine, Basic Shrine] vs impossible [Forest, Mountain].
        let basic_or_shrine = TargetFilter::Or {
            filters: vec![
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Land)),
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Subtype("Shrine".to_string()))),
            ],
        };
        let shrine_only =
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Subtype("Shrine".to_string())));
        let mef = SearchSelectionConstraint::MatchEachFilter {
            filters: vec![basic_or_shrine, shrine_only],
        };
        assert!(check(&[sb(9), sb(10)], &mef));
        assert!(check(&[sb(10), sb(9)], &mef));
        assert!(check(&[sb(9), sb(5)], &mef));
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

    /// Backtracking pruning check: 15-slot x 4-copy (60-card) infeasible pool
    /// for a non-`Name` constraint (`DoesNotShare([CardType])`, `count = 4`)
    /// must return `false` immediately via duplicate-copy skipping and
    /// partial-prefix pruning, while adding 3 distinct card types flips it to `true`.
    #[test]
    fn has_legal_selection_prunes_60_card_infeasible_pool_for_non_name_constraint() {
        let state = GameState::new_two_player(42);
        let mut choices: Vec<OutsideGameChoiceEntry> = (0..15)
            .map(|idx| {
                let face = CardFace {
                    name: format!("Bear {idx}"),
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
                    name: format!("Bear {idx}"),
                }
            })
            .collect();
        let constraint = SearchSelectionConstraint::SharesQualities {
            qualities: vec![SharedQuality::CardType],
            relation: SharedQualityRelation::DoesNotShare,
        };
        assert!(!has_legal_selection(&state, &choices, 4, &constraint));

        // Paired positive reach-guard: swap 3 slots to distinct card types -> feasible.
        for (slot, core_type) in [
            (12, CoreType::Instant),
            (13, CoreType::Sorcery),
            (14, CoreType::Land),
        ] {
            if let OutsideGameChoiceSource::Sideboard { card, .. } = &mut choices[slot].source {
                card.card_type.core_types = vec![core_type];
            }
        }
        assert!(has_legal_selection(&state, &choices, 4, &constraint));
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
}
