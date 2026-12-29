//! `KeepablesByLandCount` — baseline land-count + castability mulligan policy.
//!
//! CR 103.5: deciding whether to keep or mulligan an opening hand. This
//! policy is the deck-agnostic baseline — it checks land count, color
//! availability, and early castability.
//!
//! The minimum kept-hand size is NOT this policy's concern — it belongs to
//! `card_floor::MulliganCardFloor`, the single process-level authority, whose
//! `ForceKeep` outranks every verdict below.
//!
//! CR 103.5: every mulligan draws a full starting-size hand before any cards go
//! on the bottom, so the land floor below applies to the drawn hand at every
//! mulligan depth. A one-land seven stays one land after
//! bottoming and leaves the AI stuck on lands for the whole game.
//!
//! Outcomes are translated into structured `MulliganScore` verdicts:
//! - Post-2-mulligan lenient accept (land floor met + has spell) →
//!   `Score { +2.0 }`. Lenient means "no flood or curve checks", not "one land";
//!   a castable nonland mana source (dork or rock) counts toward the floor.
//! - Post-2-mulligan lenient reject (below the land floor or no spell) →
//!   `ForceMulligan`.
//! - Full-size hand with bad land ratio → `ForceMulligan`.
//! - Full-size hand with no early-castable spell → `ForceMulligan`.
//! - Two-lander kept at seven cards without a bridge to a third mana source —
//!   a cheap castable mana source, or enough cheap plays (two on the play, one
//!   on the draw) → `ForceMulligan`.
//! - Full-size hand that passes all checks → `Score { +3.0 }`.

use std::collections::BTreeMap;

use engine::game::cost_payability::AbilityCostPayability;
use engine::game::filter::{matches_target_filter, FilterContext};
use engine::game::game_object::GameObject;
use engine::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, AdditionalCost, Effect, TargetFilter,
    TriggerDefinition,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::player::PlayerId;

use crate::features::mana_ramp::is_mana_dork_parts;
use crate::features::DeckFeatures;
use crate::plan::PlanSnapshot;
use crate::policies::registry::{PolicyId, PolicyReason};

use super::{
    has_spell_face, is_land_source, modal_back_face, HandProjection, MulliganPolicy, MulliganScore,
    TurnOrder,
};

pub struct KeepablesByLandCount;

/// Land sources a hand of six or more cards must hold to be kept. Below this
/// the AI cannot make its second land drop without drawing into it.
const MIN_LAND_SOURCES: i64 = 2;

/// Highest mana value that counts as a "cheap play" for a two-land hand: a spell
/// the hand can cast on curve before it needs a third land.
const CHEAP_PLAY_MAX_MANA_VALUE: u32 = 2;

/// Land floor for a hand of `hand_size` cards. Short hands (a variant that deals
/// fewer than six) only need one land; everything else needs two.
fn min_land_sources(hand_size: usize) -> i64 {
    if hand_size >= 6 {
        MIN_LAND_SOURCES
    } else {
        1
    }
}

/// Cheap plays a two-land seven needs before it is a keep. On the play there is
/// no extra draw before the third land drop, so the hand must do more by itself.
fn required_cheap_plays(turn_order: TurnOrder) -> usize {
    match turn_order {
        TurnOrder::OnPlay => 2,
        TurnOrder::OnDraw => 1,
    }
}

/// CR 103.5 + CR 103.5c: whether keeping now keeps every card drawn — no
/// bottoming. True for the opening seven, and for the first mulligan when it is
/// free. Off the mulligan step there is no discount to read, so none applies.
fn keep_retains_whole_hand(state: &GameState, hand_size: usize, mulligans_taken: u8) -> bool {
    let free_first = matches!(
        state.waiting_for,
        WaitingFor::MulliganDecision {
            free_first_mulligan: true,
            ..
        }
    );
    engine::game::mulligan::kept_hand_size_after(mulligans_taken, free_first) >= hand_size
}

/// The player whose hand is being evaluated: the controller of its cards.
fn hand_player(hand: &[ObjectId], state: &GameState) -> Option<PlayerId> {
    hand.iter()
        .find_map(|id| state.objects.get(id).map(|object| object.controller))
}

fn land_cards(hand: &[ObjectId], state: &GameState) -> Vec<ObjectId> {
    hand.iter()
        .copied()
        .filter(|id| state.objects.get(id).is_some_and(is_land_source))
        .collect()
}

/// Test-only view of whether the production forecast admits a specific
/// fetched land onto the projected battlefield.
#[cfg(test)]
pub(crate) fn forecast_includes_fetched(
    state: &GameState,
    hand: &[ObjectId],
    fetched_id: ObjectId,
) -> bool {
    let Some(player) = hand_player(hand, state) else {
        return false;
    };
    land_forecast(state, player, hand)
        .assignments
        .iter()
        .any(|assignment| {
            assignment
                .lands
                .state()
                .objects
                .get(&fetched_id)
                .is_some_and(|object| object.zone == engine::types::zones::Zone::Battlefield)
        })
}

/// The land floor the mulligan policy applied to a drawn hand of `hand_size`.
pub(crate) fn open_hand_land_floor(hand_size: usize) -> i64 {
    min_land_sources(hand_size)
}

/// The mana sources a keep at this hand uses to meet its floor: every land
/// source plus any castable renewable nonland source. Shared with London
/// bottom selection so a keep never bottoms the sources that justified it.
pub(crate) fn hand_mana_source_ids(hand: &[ObjectId], state: &GameState) -> Vec<ObjectId> {
    let Some(player) = hand_player(hand, state) else {
        return Vec::new();
    };
    let forecast = land_forecast(state, player, hand);
    let land_count = land_cards(hand, state).len() as u32;
    let mut sources = Vec::new();
    for assignment in &forecast.assignments {
        for &source in &assignment.viable_hand_sources {
            if !sources.contains(&source) {
                sources.push(source);
            }
        }
    }
    if land_count == 0 {
        return sources;
    }
    for &id in hand {
        let Some(object) = state.objects.get(&id) else {
            continue;
        };
        if is_land_source(object) {
            continue;
        }
        if forecast.assignments.iter().any(|assignment| {
            has_castable_face(
                std::slice::from_ref(&assignment.lands),
                state,
                hand,
                player,
                object,
                land_count,
                SpellFaceRole::ManaSource,
            )
        }) && !sources.contains(&id)
        {
            sources.push(id);
        }
    }
    sources
}

fn is_creature_face(obj: &GameObject) -> bool {
    obj.card_types.core_types.contains(&CoreType::Creature)
        || modal_back_face(obj)
            .is_some_and(|face| face.card_types.core_types.contains(&CoreType::Creature))
}

/// Which spell faces a castability count admits.
#[derive(Debug, Clone, Copy)]
enum SpellFaceRole {
    /// Any spell face.
    AnySpell,
    /// A nonland permanent with a renewable mana ability (dork or rock). A
    /// one-shot source (Lotus Petal) is not a standing source and cannot stand in
    /// for a land.
    ManaSource,
}

impl SpellFaceRole {
    fn admits(self, core_types: &[CoreType], abilities: &[AbilityDefinition]) -> bool {
        match self {
            SpellFaceRole::AnySpell => true,
            SpellFaceRole::ManaSource => {
                is_mana_dork_parts(core_types, abilities)
                    && abilities
                        .iter()
                        .any(engine::game::mana_abilities::is_renewable_mana_ability)
            }
        }
    }
}

/// The bounded opening-hand board projections. Each assignment fixes one
/// legal land face for every modal land card and one legal basic fetched by a
/// fetch land, so a Pathway never supplies both faces in one line (CR 712.9)
/// and a fetch with no legal library target supplies nothing (CR 701.23a).
struct LandAssignment {
    lands: HandProjection,
    early: Vec<HandProjection>,
    /// Hand cards responsible for this assignment's viable mana-producing
    /// lands: a producing land itself, or a fetch land whose legal search
    /// result supplies the producing basic.
    viable_hand_sources: Vec<ObjectId>,
}

struct LandForecast {
    assignments: Vec<LandAssignment>,
}

#[derive(Clone, Copy)]
struct LandOption {
    use_back: bool,
    fetched: Option<ObjectId>,
    fetched_available_early: bool,
}

struct AssignmentPlan {
    cards: Vec<(ObjectId, bool)>,
    fetched_owners: Vec<(ObjectId, ObjectId, bool)>,
}

fn land_forecast(state: &GameState, player: PlayerId, hand: &[ObjectId]) -> LandForecast {
    let land_ids = land_cards(hand, state);
    let default_projection = land_ids
        .iter()
        .any(|id| state.objects.get(id).is_some_and(land_has_activated_search))
        .then(|| {
            let mut projection = HandProjection::for_cards(state, player, land_ids.iter().copied());
            {
                let projected = projection.state_mut();
                projected.active_player = player;
                projected.priority_player = player;
                projected.phase = engine::types::phase::Phase::PreCombatMain;
                projected.stack.clear();
                projected.waiting_for = WaitingFor::Priority { player };
            }
            projection
        });
    let needed_colors = hand_needed_color_letters(hand, state);
    let fetch_copy_cap = land_ids.len().max(1);
    let library: Vec<ObjectId> = state.players[player.0 as usize]
        .library
        .iter()
        .copied()
        .collect();
    let mut choices: Vec<(ObjectId, Vec<LandOption>)> = Vec::new();
    for &id in &land_ids {
        let Some(object) = state.objects.get(&id) else {
            continue;
        };
        let front_is_land = object.card_types.core_types.contains(&CoreType::Land);
        let back = modal_back_face(object)
            .filter(|face| face.card_types.core_types.contains(&CoreType::Land));
        let back_is_land = back.is_some();
        let mut face_options = Vec::new();
        if front_is_land
            && !object
                .trigger_definitions
                .iter_all()
                .any(|entry| trigger_destructively_changes_board(&entry.definition))
        {
            face_options.push(false);
        }
        if back_is_land {
            let Some(face) = modal_back_face(object) else {
                unreachable!("back_is_land checked above");
            };
            if !face
                .trigger_definitions
                .iter_all()
                .any(trigger_destructively_changes_board)
            {
                face_options.push(true);
            }
        }
        if face_options.is_empty() {
            // A land whose entry trigger destroys or removes lands without a
            // fetch is not a stable mana source; the forecast does not project it.
            continue;
        }
        let mut land_options = Vec::new();
        for use_back in face_options {
            let filter = if use_back {
                let face = modal_back_face(object).expect("back_is_land checked above");
                land_search_filter(
                    &face.abilities,
                    face.trigger_definitions.iter_all(),
                    default_projection.as_ref().map(HandProjection::state),
                    player,
                    id,
                )
            } else {
                land_search_filter(
                    &object.abilities,
                    object
                        .trigger_definitions
                        .iter_all()
                        .map(|entry| &entry.definition),
                    default_projection.as_ref().map(HandProjection::state),
                    player,
                    id,
                )
            };
            let matched: Vec<ObjectId> = filter
                .map(|filter| {
                    let ctx = FilterContext::from_source_with_controller(id, player);
                    let mut groups: BTreeMap<String, Vec<ObjectId>> = BTreeMap::new();
                    for candidate in &library {
                        let Some(library_object) = state.objects.get(candidate) else {
                            continue;
                        };
                        if library_object.zone != engine::types::zones::Zone::Library
                            || !matches_target_filter(state, *candidate, filter, &ctx)
                        {
                            continue;
                        }
                        let signature = format!(
                            "{:?}|{:?}",
                            library_object.card_types, library_object.abilities
                        );
                        groups.entry(signature).or_default().push(*candidate);
                    }
                    let mut ordered: Vec<(String, Vec<ObjectId>)> = groups.into_iter().collect();
                    ordered.sort_by_key(|(_, candidates)| {
                        let relevant = candidates.first().is_some_and(|candidate| {
                            state.objects.get(candidate).is_some_and(|object| {
                                object.card_types.subtypes.iter().any(|subtype| {
                                    subtype_color_letter(subtype)
                                        .is_some_and(|letter| needed_colors.contains(&letter))
                                })
                            })
                        });
                        !relevant
                    });
                    ordered
                        .into_iter()
                        .take(16)
                        .flat_map(|(_, candidates)| candidates.into_iter().take(fetch_copy_cap))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            // CR 701.23b: a hidden-zone search may find nothing even when a
            // legal card is present, so keep the no-fetch branch as a partial
            // assignment (competing fetch lands can decline a used copy).
            land_options.push(LandOption {
                use_back,
                fetched: None,
                fetched_available_early: true,
            });
            for fetched in matched {
                let Some(min_lands) = filter.and_then(|filter| {
                    fetch_min_turn_lands(state, player, id, use_back, filter, fetched, &land_ids)
                }) else {
                    continue;
                };
                land_options.push(LandOption {
                    use_back,
                    fetched: Some(fetched),
                    fetched_available_early: min_lands < 3,
                });
            }
        }
        choices.push((id, land_options));
    }

    const MAX_ASSIGNMENTS: usize = 32;
    let mut plans: Vec<AssignmentPlan> = Vec::new();
    fn extend_assignments(
        index: usize,
        choices: &[(ObjectId, Vec<LandOption>)],
        current: &mut Vec<(ObjectId, bool)>,
        fetched_owners: &mut Vec<(ObjectId, ObjectId, bool)>,
        used_library: &mut Vec<ObjectId>,
        out: &mut Vec<AssignmentPlan>,
    ) {
        if out.len() >= MAX_ASSIGNMENTS {
            return;
        }
        if index == choices.len() {
            out.push(AssignmentPlan {
                cards: current.clone(),
                fetched_owners: fetched_owners.clone(),
            });
            return;
        }
        let (id, options) = &choices[index];
        for option in options {
            if let Some(fetched) = option.fetched {
                if used_library.contains(&fetched) {
                    continue;
                }
                used_library.push(fetched);
                fetched_owners.push((fetched, *id, option.fetched_available_early));
            }
            current.push((*id, option.use_back));
            if let Some(fetched) = option.fetched {
                current.push((fetched, false));
            }
            extend_assignments(
                index + 1,
                choices,
                current,
                fetched_owners,
                used_library,
                out,
            );
            if option.fetched.is_some() {
                current.pop();
                fetched_owners.pop();
            }
            current.pop();
            if option.fetched.is_some() {
                used_library.pop();
            }
        }
    }
    let mut current = Vec::new();
    let mut fetched_owners = Vec::new();
    let mut used_library = Vec::new();
    extend_assignments(
        0,
        &choices,
        &mut current,
        &mut fetched_owners,
        &mut used_library,
        &mut plans,
    );
    if plans.is_empty() {
        plans.push(AssignmentPlan {
            cards: Vec::new(),
            fetched_owners: Vec::new(),
        });
    }

    let assignments = plans
        .into_iter()
        .map(|plan| {
            let lands =
                HandProjection::for_cards_with_faces(state, player, plan.cards.iter().copied());
            let early = early_projections_for_plan(state, player, &plan, &lands, &land_ids);
            let producing_ids: Vec<ObjectId> =
                engine::game::mana_sources::activatable_mana_source_selections(
                    lands.state(),
                    player,
                )
                .into_iter()
                .map(|selection| selection.source.object_id)
                .collect();
            let mut viable_hand_sources = Vec::new();
            for (projected_id, _) in &plan.cards {
                if !producing_ids.contains(projected_id) {
                    continue;
                }
                let hand_source = plan
                    .fetched_owners
                    .iter()
                    .find_map(|(fetched, owner, _)| (*fetched == *projected_id).then_some(*owner))
                    .unwrap_or(*projected_id);
                if !viable_hand_sources.contains(&hand_source) {
                    viable_hand_sources.push(hand_source);
                }
            }
            LandAssignment {
                lands,
                early,
                viable_hand_sources,
            }
        })
        .collect();
    LandForecast { assignments }
}

const MAX_EARLY_BOARDS: usize = 32;

/// Turn-three development boards for assignments involving an entry-sacrifice
/// land. Playing at most one land per turn allows at most three hand lands to
/// enter (CR 305.2); each selected line resolves its entry replacements
/// against the lands already on the battlefield (CR 614.12a).
fn early_projections_for_plan(
    state: &GameState,
    player: PlayerId,
    plan: &AssignmentPlan,
    lands: &HandProjection,
    hand_land_ids: &[ObjectId],
) -> Vec<HandProjection> {
    let mut hand_cards: Vec<(ObjectId, bool)> = plan
        .cards
        .iter()
        .copied()
        .filter(|(id, _)| hand_land_ids.contains(id))
        .collect();
    let has_entry_sacrifice = |id: ObjectId, use_back: bool| {
        state.objects.get(&id).is_some_and(|object| {
            super::entry_sacrifice_lands_replacement_for_face(object, use_back).is_some()
        })
    };
    let unavailable_fetched: Vec<ObjectId> = plan
        .fetched_owners
        .iter()
        .filter(|(_, _, available)| !available)
        .map(|(fetched, _, _)| *fetched)
        .collect();
    if !hand_cards
        .iter()
        .any(|(id, use_back)| has_entry_sacrifice(*id, *use_back))
    {
        let mut early = lands.clone().with_progression_mana();
        for fetched in unavailable_fetched {
            if let Some(object) = early.state_mut().objects.get_mut(&fetched) {
                object.tapped = true;
            }
        }
        return vec![early];
    }
    // Play the ordinary lands first, then entry-sacrifice lands, so the
    // resulting line actually pays the sacrifice cost when it can.
    hand_cards.sort_by_key(|(id, use_back)| has_entry_sacrifice(*id, *use_back));
    let fetched_for = |owner: ObjectId| {
        plan.fetched_owners
            .iter()
            .filter_map(|(fetched, fetch_owner, _)| (*fetch_owner == owner).then_some(*fetched))
            .collect::<Vec<_>>()
    };
    let mut boards = Vec::new();
    for size in (1..=hand_cards.len().min(3)).rev() {
        let mut indices: Vec<usize> = (0..size).collect();
        loop {
            if boards.len() >= MAX_EARLY_BOARDS {
                break;
            }
            let mut cards = Vec::new();
            for index in &indices {
                let (id, use_back) = hand_cards[*index];
                cards.push((id, use_back));
                for fetched in fetched_for(id) {
                    cards.push((fetched, false));
                }
            }
            let mut board =
                HandProjection::for_cards_with_faces_applying_entries(state, player, cards);
            for fetched in &unavailable_fetched {
                if let Some(object) = board.state_mut().objects.get_mut(fetched) {
                    object.tapped = true;
                }
            }
            boards.push(if size < 3 {
                board.with_progression_mana()
            } else {
                board
            });
            if !next_combination(&mut indices, hand_cards.len()) {
                break;
            }
        }
        if boards.len() >= MAX_EARLY_BOARDS {
            break;
        }
    }
    if boards.is_empty() {
        boards.push(lands.clone().with_progression_mana());
    }
    boards
}

fn next_combination(indices: &mut [usize], len: usize) -> bool {
    let count = indices.len();
    for position in (0..count).rev() {
        if indices[position] != position + len - count {
            indices[position] += 1;
            for next in position + 1..count {
                indices[next] = indices[next - 1] + 1;
            }
            return true;
        }
    }
    false
}

fn trigger_destructively_changes_board(trigger: &TriggerDefinition) -> bool {
    trigger.execute.as_deref().is_some_and(|ability| {
        ability_chain_reduces_board(ability) && !ability_chain_searches_library(ability)
    })
}

fn ability_chain_reduces_board(ability: &AbilityDefinition) -> bool {
    effect_reduces_board(&ability.effect)
        || ability
            .sub_ability
            .as_deref()
            .is_some_and(ability_chain_reduces_board)
        || ability
            .else_ability
            .as_deref()
            .is_some_and(ability_chain_reduces_board)
}

fn effect_reduces_board(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::Sacrifice { .. } | Effect::Destroy { .. } | Effect::ChangeZone { .. }
    )
}

/// CR 305.2 + CR 614.12a: verify a fetch result on a legal turn-three board
/// (at most three lands from hand), paying the fetch ability and then the
/// fetched land's entry sacrifice cost on that same board.
fn fetch_min_turn_lands(
    state: &GameState,
    player: PlayerId,
    fetch_id: ObjectId,
    fetch_use_back: bool,
    filter: &TargetFilter,
    fetched_id: ObjectId,
    hand_land_ids: &[ObjectId],
) -> Option<u8> {
    let fetch_object = state.objects.get(&fetch_id)?;
    let (activated_abilities, triggered_search) = if fetch_use_back {
        let face = modal_back_face(fetch_object)?;
        (
            activated_search_indices(&face.abilities, filter),
            face.trigger_definitions.iter_all().any(|entry| {
                entry
                    .execute
                    .as_deref()
                    .and_then(ability_chain_search_filter)
                    .is_some_and(|found| std::ptr::eq(found, filter))
            }),
        )
    } else {
        (
            activated_search_indices(&fetch_object.abilities, filter),
            fetch_object.trigger_definitions.iter_all().any(|entry| {
                entry
                    .definition
                    .execute
                    .as_deref()
                    .and_then(ability_chain_search_filter)
                    .is_some_and(|found| std::ptr::eq(found, filter))
            }),
        )
    };
    if activated_abilities.is_empty() && !triggered_search {
        return None;
    }
    let fetched_entry_cost = state
        .objects
        .get(&fetched_id)
        .and_then(super::entry_sacrifice_lands_replacement_for_object);
    let other_lands: Vec<ObjectId> = hand_land_ids
        .iter()
        .copied()
        .filter(|candidate| *candidate != fetch_id)
        .collect();
    for size in 0..=other_lands.len().min(2) {
        let mut indices: Vec<usize> = (0..size).collect();
        loop {
            let mut selected: Vec<(ObjectId, bool)> = indices
                .iter()
                .map(|index| {
                    let id = other_lands[*index];
                    let use_back = state.objects.get(&id).is_some_and(|object| {
                        !object.card_types.core_types.contains(&CoreType::Land)
                            && modal_back_face(object).is_some_and(|face| {
                                face.card_types.core_types.contains(&CoreType::Land)
                            })
                    });
                    (id, use_back)
                })
                .collect();
            selected.push((fetch_id, fetch_use_back));
            selected.sort_by_key(|(id, use_back)| {
                state.objects.get(id).is_some_and(|object| {
                    super::entry_sacrifice_lands_replacement_for_face(object, *use_back).is_some()
                })
            });
            let mut board =
                HandProjection::for_cards_with_faces_applying_entries(state, player, selected);
            {
                let projected = board.state_mut();
                projected.active_player = player;
                projected.priority_player = player;
                projected.phase = engine::types::phase::Phase::PreCombatMain;
                projected.stack.clear();
                projected.waiting_for = WaitingFor::Priority { player };
            }
            if board
                .state()
                .objects
                .get(&fetch_id)
                .is_some_and(|object| object.zone == engine::types::zones::Zone::Battlefield)
                && fetch_candidate_board_viable(
                    &board,
                    player,
                    fetch_id,
                    fetched_id,
                    fetched_entry_cost.as_ref(),
                    &activated_abilities,
                    triggered_search,
                )
            {
                return Some(1 + size as u8);
            }
            if !next_combination(&mut indices, other_lands.len()) {
                break;
            }
        }
    }
    None
}

fn activated_search_indices(abilities: &[AbilityDefinition], filter: &TargetFilter) -> Vec<usize> {
    abilities
        .iter()
        .enumerate()
        .filter_map(|(index, ability)| {
            (ability.kind == AbilityKind::Activated
                && !engine::game::mana_abilities::is_mana_ability(ability)
                && ability_chain_search_filter(ability)
                    .is_some_and(|found| std::ptr::eq(found, filter)))
            .then_some(index)
        })
        .collect()
}

fn fetch_candidate_board_viable(
    board: &HandProjection,
    player: PlayerId,
    fetch_id: ObjectId,
    fetched_id: ObjectId,
    fetched_entry_cost: Option<&(TargetFilter, u32)>,
    activated_abilities: &[usize],
    triggered_search: bool,
) -> bool {
    let activation_legal = |projected: &HandProjection| {
        activated_abilities.iter().any(|ability_index| {
            engine::game::casting::can_activate_ability_now(
                projected.state(),
                player,
                fetch_id,
                *ability_index,
            )
        })
    };
    if let Some((entry_filter, count)) = fetched_entry_cost {
        let ctx = FilterContext::from_source_with_controller(fetched_id, player);
        let reserve_candidates: Vec<ObjectId> = board
            .state()
            .battlefield
            .iter()
            .copied()
            .filter(|candidate| {
                *candidate != fetch_id
                    && board.state().objects.get(candidate).is_some_and(|object| {
                        object.controller == player
                            && !object.tapped
                            && matches_target_filter(board.state(), *candidate, entry_filter, &ctx)
                    })
            })
            .collect();
        if reserve_candidates.len() < *count as usize {
            return false;
        }
        if activated_abilities.is_empty() {
            return triggered_search;
        }
        let mut indices: Vec<usize> = (0..*count as usize).collect();
        loop {
            let mut reserved_board = board.clone();
            for index in &indices {
                if let Some(object) = reserved_board
                    .state_mut()
                    .objects
                    .get_mut(&reserve_candidates[*index])
                {
                    object.tapped = true;
                }
            }
            if activation_legal(&reserved_board) {
                return true;
            }
            if !next_combination(&mut indices, reserve_candidates.len()) {
                break;
            }
        }
        false
    } else if activated_abilities.is_empty() {
        triggered_search
    } else {
        activation_legal(board)
    }
}

fn land_has_activated_search(object: &GameObject) -> bool {
    let front = object.abilities.iter().any(|ability| {
        ability.kind == AbilityKind::Activated
            && !engine::game::mana_abilities::is_mana_ability(ability)
            && ability_chain_search_filter(ability).is_some()
    });
    let back = modal_back_face(object).is_some_and(|face| {
        face.abilities.iter().any(|ability| {
            ability.kind == AbilityKind::Activated
                && !engine::game::mana_abilities::is_mana_ability(ability)
                && ability_chain_search_filter(ability).is_some()
        })
    });
    front || back
}

/// The search filter of an activated or triggered land ability (Evolving
/// Wilds, Brokers Hideout). An activated fetch counts only when its activation
/// cost is payable on the projected lands (CR 602.1); an entry-triggered fetch
/// has no activation cost of its own.
fn land_search_filter<'a>(
    abilities: &'a [AbilityDefinition],
    triggers: impl Iterator<Item = &'a TriggerDefinition>,
    projection_state: Option<&GameState>,
    player: PlayerId,
    land_id: ObjectId,
) -> Option<&'a TargetFilter> {
    for (ability_index, ability) in abilities.iter().enumerate() {
        if ability.kind != AbilityKind::Activated
            || engine::game::mana_abilities::is_mana_ability(ability)
        {
            continue;
        }
        let Some(filter) = ability_chain_search_filter(ability) else {
            continue;
        };
        if let Some(projection_state) = projection_state {
            if engine::game::casting::can_activate_ability_now(
                projection_state,
                player,
                land_id,
                ability_index,
            ) {
                return Some(filter);
            }
        }
    }
    triggers
        .filter_map(|trigger| trigger.execute.as_deref())
        .find_map(ability_chain_search_filter)
}

fn hand_needed_color_letters(hand: &[ObjectId], state: &GameState) -> Vec<char> {
    let mut needed = Vec::new();
    let mut add_cost = |cost: &ManaCost| {
        if let ManaCost::Cost { shards, .. } = cost {
            for shard in shards {
                for letter in shard.symbol().chars() {
                    if matches!(letter, 'W' | 'U' | 'B' | 'R' | 'G') && !needed.contains(&letter) {
                        needed.push(letter);
                    }
                }
            }
        }
    };
    for id in hand {
        let Some(object) = state.objects.get(id) else {
            continue;
        };
        if is_land_source(object) {
            continue;
        }
        add_cost(&object.mana_cost);
        if let Some(face) = modal_back_face(object) {
            add_cost(&face.mana_cost);
        }
    }
    needed
}

fn subtype_color_letter(subtype: &str) -> Option<char> {
    match subtype {
        "Plains" => Some('W'),
        "Island" => Some('U'),
        "Swamp" => Some('B'),
        "Mountain" => Some('R'),
        "Forest" => Some('G'),
        _ => None,
    }
}

fn ability_chain_search_filter(ability: &AbilityDefinition) -> Option<&TargetFilter> {
    match &*ability.effect {
        Effect::SearchLibrary { filter, .. }
            if crate::features::landfall::target_filter_references_land(filter) =>
        {
            Some(filter)
        }
        _ => ability
            .sub_ability
            .as_deref()
            .and_then(ability_chain_search_filter)
            .or_else(|| {
                ability
                    .else_ability
                    .as_deref()
                    .and_then(ability_chain_search_filter)
            }),
    }
}

fn ability_chain_searches_library(ability: &AbilityDefinition) -> bool {
    matches!(*ability.effect, Effect::SearchLibrary { .. })
        || ability
            .sub_ability
            .as_deref()
            .is_some_and(ability_chain_searches_library)
        || ability
            .else_ability
            .as_deref()
            .is_some_and(ability_chain_searches_library)
}

impl MulliganPolicy for KeepablesByLandCount {
    fn id(&self) -> PolicyId {
        PolicyId::KeepablesByLandCount
    }

    fn evaluate(
        &self,
        hand: &[ObjectId],
        state: &GameState,
        _features: &DeckFeatures,
        _plan: &PlanSnapshot, // input-unused: land-count policy uses mulligan count directly
        turn_order: TurnOrder,
        mulligans_taken: u8,
    ) -> MulliganScore {
        let hand_size = hand.len();

        let Some(player) = hand_player(hand, state) else {
            return MulliganScore::Score {
                delta: 0.0,
                reason: PolicyReason::new("hand_no_controller"),
            };
        };
        let forecast = land_forecast(state, player, hand);
        let mut first_mulligan_reason = None;
        for assignment in &forecast.assignments {
            let score =
                evaluate_assignment(hand, state, player, turn_order, mulligans_taken, assignment);
            match score {
                MulliganScore::ForceMulligan { reason } => {
                    if first_mulligan_reason.is_none() {
                        first_mulligan_reason = Some(reason);
                    }
                }
                keep => return keep,
            }
        }
        MulliganScore::ForceMulligan {
            reason: first_mulligan_reason.unwrap_or_else(|| {
                PolicyReason::new("hand_no_legal_land_assignment")
                    .with_fact("hand_size", hand_size as i64)
            }),
        }
    }
}

fn evaluate_assignment(
    hand: &[ObjectId],
    state: &GameState,
    player: PlayerId,
    turn_order: TurnOrder,
    mulligans_taken: u8,
    assignment: &LandAssignment,
) -> MulliganScore {
    let hand_size = hand.len();
    let lands = std::slice::from_ref(&assignment.lands);
    let early_lands = assignment.early.as_slice();

    let land_count: i64 = assignment.viable_hand_sources.len() as i64;
    let mut land_only_count: i64 = 0;
    let mut spell_count: i64 = 0;

    for &oid in hand.iter() {
        let Some(obj) = state.objects.get(&oid) else {
            continue;
        };
        if has_spell_face(obj) {
            spell_count += 1;
        } else {
            land_only_count += 1;
        }
    }

    let min_lands = min_land_sources(hand_size);
    // Nonland cards only: a land source is already spent reaching the land
    // count, so its spell face cannot also be the play that follows it.
    let nonland_cards = || {
        hand.iter()
            .filter_map(|oid| state.objects.get(oid))
            .filter(|obj| !is_land_source(obj))
    };

    // After 2+ mulligans, be lenient about flood and curve (bottoming sheds
    // surplus lands), but still require the land floor: the redraw is seven
    // cards, and a one-lander stays a one-lander after bottoming. A mana
    // source the hand's lands can cast stands in for a land.
    if mulligans_taken >= 2 {
        let has_spell = spell_count >= 1;
        let mana_sources = if land_count >= 1 {
            nonland_cards()
                .filter(|obj| {
                    has_castable_face(
                        lands,
                        state,
                        hand,
                        player,
                        obj,
                        land_count as u32,
                        SpellFaceRole::ManaSource,
                    )
                })
                .count() as i64
        } else {
            0
        };
        if land_count + mana_sources >= min_lands && has_spell {
            return MulliganScore::Score {
                delta: 2.0,
                reason: PolicyReason::new("hand_lenient_after_mulligans")
                    .with_fact("hand_size", hand_size as i64)
                    .with_fact("land_count", land_count)
                    .with_fact("mana_sources", mana_sources)
                    .with_fact("mulligans_taken", mulligans_taken as i64),
            };
        }
        return MulliganScore::ForceMulligan {
            reason: PolicyReason::new("hand_lenient_reject")
                .with_fact("hand_size", hand_size as i64)
                .with_fact("mulligans_taken", mulligans_taken as i64)
                .with_fact("land_count", land_count)
                .with_fact("mana_sources", mana_sources)
                .with_fact("min_lands", min_lands)
                .with_fact("has_spell", i64::from(has_spell)),
        };
    }

    let opening_excess = super::keep_opening_excess(hand, state);
    let opening_excess_i64 = opening_excess as i64;
    let land_ok = if hand_size >= 6 {
        land_count >= min_lands && land_only_count.saturating_sub(opening_excess_i64) <= 5
    } else {
        land_count >= min_lands && spell_count >= 1
    };

    if !land_ok {
        let kind = if land_count < min_lands {
            "hand_too_few_lands"
        } else {
            "hand_too_many_lands"
        };
        return MulliganScore::ForceMulligan {
            reason: PolicyReason::new(kind)
                .with_fact("hand_size", hand_size as i64)
                .with_fact("land_count", land_count)
                .with_fact("mulligans_taken", mulligans_taken as i64),
        };
    }

    // Castability check: count spells castable in the first 3 turns given
    // available land colors and expected mana progression.
    let castable_early = hand
        .iter()
        .filter_map(|oid| state.objects.get(oid))
        .filter(|obj| {
            has_castable_face(
                early_lands,
                state,
                hand,
                player,
                obj,
                land_count as u32 + 1,
                SpellFaceRole::AnySpell,
            )
        })
        .count();

    if castable_early == 0 && spell_count > 0 {
        return MulliganScore::ForceMulligan {
            reason: PolicyReason::new("hand_no_early_castable")
                .with_fact("hand_size", hand_size as i64)
                .with_fact("land_count", land_count)
                .with_fact("spell_count", spell_count),
        };
    }

    // A seven-card keep with exactly two lands needs a bridge to a third mana
    // source: a cheap castable dork or rock, or enough cheap plays to use the
    // turns before the third land. Otherwise it stalls on two and should
    // mulligan for three. Once a keep bottoms cards, the floor above is enough.
    let effective_hand_size = hand_size.saturating_sub(opening_excess);
    if effective_hand_size >= 7
        && land_count == MIN_LAND_SOURCES
        && keep_retains_whole_hand(state, effective_hand_size, mulligans_taken)
    {
        let cheap_mana_sources = count_cheap_plays(
            assignment,
            state,
            hand,
            player,
            CHEAP_PLAY_MAX_MANA_VALUE,
            SpellFaceRole::ManaSource,
            1,
        );
        let required = required_cheap_plays(turn_order);
        let cheap_plays = if cheap_mana_sources > 0 {
            required
        } else {
            count_cheap_plays(
                assignment,
                state,
                hand,
                player,
                CHEAP_PLAY_MAX_MANA_VALUE,
                SpellFaceRole::AnySpell,
                required,
            )
        };
        if cheap_mana_sources == 0 && cheap_plays < required {
            return MulliganScore::ForceMulligan {
                reason: PolicyReason::new("hand_two_lands_no_cheap_plays")
                    .with_fact("hand_size", hand_size as i64)
                    .with_fact("land_count", land_count)
                    .with_fact("cheap_plays", cheap_plays as i64)
                    .with_fact("required", required as i64),
            };
        }
    }

    MulliganScore::Score {
        delta: 3.0,
        reason: PolicyReason::new("hand_has_land_range")
            .with_fact("hand_size", hand_size as i64)
            .with_fact("land_count", land_count)
            .with_fact("castable_early", castable_early as i64),
    }
}

/// CR 701.21a: a cheap play that sacrifices its land source consumes that
/// source for later plays in the same development line. Count selectable cheap
/// plays greedily up to `limit`, preferring casts that consume no source, and
/// carry each consumed source plus its resulting mana forward.
fn count_cheap_plays(
    assignment: &LandAssignment,
    state: &GameState,
    hand: &[ObjectId],
    player: PlayerId,
    max_mana_value: u32,
    role: SpellFaceRole,
    limit: usize,
) -> usize {
    if limit == 0 {
        return 0;
    }
    let mut remaining_state = assignment.lands.state().clone();
    let mut candidates: Vec<ObjectId> = hand
        .iter()
        .copied()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|object| !is_land_source(object))
        })
        .collect();
    let mut counted = 0usize;
    let mut projection = HandProjection::from_state(&remaining_state, player);
    let has_sacrificial_source = remaining_state
        .battlefield
        .iter()
        .copied()
        .any(|id| object_has_self_removing_mana_ability(&remaining_state, id));
    if !has_sacrificial_source {
        for id in candidates {
            let Some(object) = state.objects.get(&id) else {
                continue;
            };
            if has_castable_face(
                std::slice::from_ref(&projection),
                state,
                hand,
                player,
                object,
                max_mana_value,
                role,
            ) {
                counted += 1;
                if counted >= limit {
                    break;
                }
            }
        }
        return counted;
    }

    while counted < limit && !candidates.is_empty() {
        let mut best: Option<(ObjectId, Vec<ObjectId>)> = None;
        for &id in &candidates {
            let Some(object) = state.objects.get(&id) else {
                continue;
            };
            if !has_castable_face(
                std::slice::from_ref(&projection),
                state,
                hand,
                player,
                object,
                max_mana_value,
                role,
            ) {
                continue;
            }
            let consumed = consumed_sources_for_cheap_face(
                &remaining_state,
                state,
                hand,
                player,
                object,
                max_mana_value,
                role,
            );
            if best
                .as_ref()
                .is_none_or(|(_, best_consumed)| consumed.len() < best_consumed.len())
            {
                best = Some((id, consumed));
                if best
                    .as_ref()
                    .is_some_and(|(_, consumed)| consumed.is_empty())
                {
                    break;
                }
            }
        }
        let Some((id, consumed)) = best else {
            break;
        };
        candidates.retain(|candidate| *candidate != id);
        counted += 1;
        if counted >= limit {
            break;
        }
        let spell_cost = state.objects.get(&id).and_then(|object| {
            castable_face_cost(
                &projection,
                state,
                hand,
                player,
                object,
                max_mana_value,
                role,
            )
        });
        if consumed.is_empty() {
            if let Some(cost) = spell_cost.as_ref() {
                pay_cost_from_pool_if_possible(&mut remaining_state, player, cost);
                projection = HandProjection::from_state(&remaining_state, player);
            }
            continue;
        }
        for source_id in consumed {
            activate_self_removing_mana_ability(&mut remaining_state, player, source_id);
        }
        if let Some(cost) = spell_cost.as_ref() {
            pay_cost_from_pool_if_possible(&mut remaining_state, player, cost);
        }
        projection = HandProjection::from_state(&remaining_state, player);
    }
    counted
}

fn castable_face_cost(
    projection: &HandProjection,
    state: &GameState,
    hand: &[ObjectId],
    player: PlayerId,
    object: &GameObject,
    max_mana_value: u32,
    role: SpellFaceRole,
) -> Option<ManaCost> {
    let front_cost = match &object.mana_cost {
        ManaCost::NoCost => engine::game::keywords::effective_suspend_cost(state, object.id),
        cost => Some(cost.clone()),
    };
    if let Some(cost) = front_cost {
        if spell_face_is_castable(
            std::slice::from_ref(projection),
            state,
            hand,
            player,
            object.id,
            false,
            &object.card_types.core_types,
            &object.abilities,
            &cost,
            object.additional_cost.as_ref(),
            max_mana_value,
            role,
        ) {
            return Some(cost);
        }
    }
    modal_back_face(object).and_then(|face| {
        spell_face_is_castable(
            std::slice::from_ref(projection),
            state,
            hand,
            player,
            object.id,
            true,
            &face.card_types.core_types,
            &face.abilities,
            &face.mana_cost,
            face.additional_cost.as_ref(),
            max_mana_value,
            role,
        )
        .then(|| face.mana_cost.clone())
    })
}

fn activate_self_removing_mana_ability(
    state: &mut GameState,
    player: PlayerId,
    source_id: ObjectId,
) {
    if let Some(object) = state.objects.get_mut(&source_id) {
        object.tapped = false;
    }
    let ability_index = state.objects.get(&source_id).and_then(|object| {
        object.abilities.iter().position(|ability| {
            ability.kind == AbilityKind::Activated
                && engine::game::mana_abilities::is_mana_ability(ability)
                && ability.cost.as_ref().is_some_and(ability_cost_removes_self)
        })
    });
    if let Some(ability_index) = ability_index {
        let _ = engine::game::engine::apply_for_simulation(
            state,
            player,
            GameAction::ActivateAbility {
                source_id,
                ability_index,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
        );
    }
    if state
        .objects
        .get(&source_id)
        .is_some_and(|object| object.zone == engine::types::zones::Zone::Battlefield)
    {
        if let Some(object) = state.objects.get_mut(&source_id) {
            object.zone = engine::types::zones::Zone::Graveyard;
            object.tapped = true;
        }
        state
            .battlefield
            .retain(|battlefield_id| *battlefield_id != source_id);
    }
    state.waiting_for = WaitingFor::Priority { player };
    state.priority_player = player;
}

fn pay_cost_from_pool_if_possible(state: &mut GameState, player: PlayerId, cost: &ManaCost) {
    let Some(player_data) = state.players.iter_mut().find(|p| p.id == player) else {
        return;
    };
    if player_data.mana_pool.is_empty() {
        return;
    }
    let mut pool = player_data.mana_pool.clone();
    if engine::game::mana_payment::pay_from_pool(&mut pool, cost).is_ok() {
        player_data.mana_pool = pool;
    }
}

fn consumed_sources_for_cheap_face(
    current_state: &GameState,
    state: &GameState,
    hand: &[ObjectId],
    player: PlayerId,
    object: &GameObject,
    max_mana_value: u32,
    role: SpellFaceRole,
) -> Vec<ObjectId> {
    let disabled = without_self_removing_mana_abilities(current_state, None);
    let disabled_projection = HandProjection::from_state(&disabled, player);
    if has_castable_face(
        std::slice::from_ref(&disabled_projection),
        state,
        hand,
        player,
        object,
        max_mana_value,
        role,
    ) {
        return Vec::new();
    }
    let sacrificial: Vec<ObjectId> = current_state
        .battlefield
        .iter()
        .copied()
        .filter(|id| object_has_self_removing_mana_ability(current_state, *id))
        .collect();
    for &candidate in &sacrificial {
        let only_candidate = without_self_removing_mana_abilities(current_state, Some(candidate));
        let projection = HandProjection::from_state(&only_candidate, player);
        if has_castable_face(
            std::slice::from_ref(&projection),
            state,
            hand,
            player,
            object,
            max_mana_value,
            role,
        ) {
            return vec![candidate];
        }
    }
    sacrificial
}

fn without_self_removing_mana_abilities(
    state: &GameState,
    keep_source: Option<ObjectId>,
) -> GameState {
    let mut filtered = state.clone();
    let battlefield_ids: Vec<ObjectId> = filtered.battlefield.iter().copied().collect();
    for id in battlefield_ids {
        if Some(id) == keep_source {
            continue;
        }
        if let Some(object) = filtered.objects.get_mut(&id) {
            let abilities = std::sync::Arc::make_mut(&mut object.abilities);
            abilities.retain(|ability| {
                !(ability.kind == AbilityKind::Activated
                    && engine::game::mana_abilities::is_mana_ability(ability)
                    && ability.cost.as_ref().is_some_and(ability_cost_removes_self))
            });
        }
    }
    filtered
}

fn object_has_self_removing_mana_ability(state: &GameState, id: ObjectId) -> bool {
    state.objects.get(&id).is_some_and(|object| {
        object.abilities.iter().any(|ability| {
            ability.kind == AbilityKind::Activated
                && engine::game::mana_abilities::is_mana_ability(ability)
                && ability.cost.as_ref().is_some_and(ability_cost_removes_self)
        })
    })
}

fn ability_cost_removes_self(cost: &AbilityCost) -> bool {
    match cost {
        AbilityCost::Sacrifice(cost) => matches!(cost.target, TargetFilter::SelfRef),
        AbilityCost::Exile { filter, .. } => matches!(filter, Some(TargetFilter::SelfRef)),
        AbilityCost::Composite { costs } => costs.iter().any(ability_cost_removes_self),
        _ => false,
    }
}

/// Whether `obj` has a spell face of `role` (its front, or an MDFC's back
/// face) with mana value at most `max_mana_value` that the engine's payment
/// authority can pay from the projected hand lands.
fn has_castable_face(
    lands: &[HandProjection],
    state: &GameState,
    hand: &[ObjectId],
    player: PlayerId,
    obj: &GameObject,
    max_mana_value: u32,
    role: SpellFaceRole,
) -> bool {
    // CR 202.1b + CR 118.6: a card with no mana cost cannot be cast for it.
    // CR 702.62a: a suspend card is usable from hand by paying its suspend cost
    // and exiling it (Ancestral Vision), so that cost stands in for it.
    let front_cost = match &obj.mana_cost {
        ManaCost::NoCost => engine::game::keywords::effective_suspend_cost(state, obj.id),
        cost => Some(cost.clone()),
    };
    front_cost.is_some_and(|cost| {
        spell_face_is_castable(
            lands,
            state,
            hand,
            player,
            obj.id,
            false,
            &obj.card_types.core_types,
            &obj.abilities,
            &cost,
            obj.additional_cost.as_ref(),
            max_mana_value,
            role,
        )
    }) || modal_back_face(obj).is_some_and(|face| {
        spell_face_is_castable(
            lands,
            state,
            hand,
            player,
            obj.id,
            true,
            &face.card_types.core_types,
            &face.abilities,
            &face.mana_cost,
            face.additional_cost.as_ref(),
            max_mana_value,
            role,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn spell_face_is_castable(
    lands: &[HandProjection],
    state: &GameState,
    hand: &[ObjectId],
    player: PlayerId,
    source_id: ObjectId,
    use_back_face: bool,
    core_types: &[CoreType],
    abilities: &[AbilityDefinition],
    mana_cost: &ManaCost,
    additional_cost: Option<&AdditionalCost>,
    max_mana_value: u32,
    role: SpellFaceRole,
) -> bool {
    // CR 202.1b + CR 118.6: a face with no mana cost has an unpayable cost and
    // cannot be cast for it.
    if core_types.contains(&CoreType::Land)
        || matches!(mana_cost, ManaCost::NoCost)
        || mana_cost.mana_value() > max_mana_value
        || !role.admits(core_types, abilities)
    {
        return false;
    }
    lands.iter().any(|projection| {
        // CR 712.8c: only the face that will be face up on the stack is
        // evaluated for castability, so the payer sees the selected face's
        // types (Ancient Ziggurat cannot pay for an artifact back face because
        // the front face is a creature).
        let fitted = use_back_face.then(|| projection.with_face_swapped(source_id, true));
        let projection = fitted.as_ref().unwrap_or(projection);
        if !projection.can_pay_cost(source_id, mana_cost)
            || !additional_cost_payable(projection, player, source_id, mana_cost, additional_cost)
        {
            return false;
        }
        match role {
            SpellFaceRole::AnySpell => true,
            SpellFaceRole::ManaSource => renewable_source_activatable(
                projection,
                state,
                hand,
                player,
                source_id,
                use_back_face,
                max_mana_value,
            ),
        }
    })
}

/// CR 601.2f + CR 601.2h: additional costs are part of the total cost, so a
/// spell whose extra cost the projected board cannot pay is not castable.
fn additional_cost_payable(
    projection: &HandProjection,
    player: PlayerId,
    source_id: ObjectId,
    spell_cost: &ManaCost,
    additional: Option<&AdditionalCost>,
) -> bool {
    let payable = |cost: &AbilityCost| {
        if !cost.is_payable_for_spell(projection.state(), player, source_id) {
            return false;
        }
        let total = match ability_cost_mana(cost) {
            Some(extra) => engine::game::restrictions::add_mana_cost(spell_cost, &extra),
            None => return true,
        };
        projection.can_pay_cost(source_id, &total)
    };
    match additional {
        Some(AdditionalCost::Required(cost)) => payable(cost),
        Some(AdditionalCost::Choice(costs)) => costs.iter().any(payable),
        None | Some(AdditionalCost::Optional { .. } | AdditionalCost::Kicker { .. }) => true,
    }
}

fn ability_cost_mana(cost: &AbilityCost) -> Option<ManaCost> {
    match cost {
        AbilityCost::Mana { cost } => Some(cost.clone()),
        AbilityCost::Composite { costs } => {
            let mana = costs
                .iter()
                .filter_map(ability_cost_mana)
                .fold(ManaCost::NoCost, |total, extra| {
                    engine::game::restrictions::add_mana_cost(&total, &extra)
                });
            (!matches!(mana, ManaCost::NoCost)).then_some(mana)
        }
        _ => None,
    }
}

/// CR 602.2b + CR 601.2h: the engine's activation authority decides whether the
/// projected hand can pay the source's activation cost. Springleaf Drum's
/// "{T}, Tap an untapped creature you control" needs a creature the hand can
/// actually deploy; a hand without one does not count the Drum as a source.
/// When the directly projected source yields zero mana (an unkicked
/// Everflowing Chalice), an affordable cast through the engine's deployment
/// path is probed before rejecting it.
fn renewable_source_activatable(
    lands_projection: &HandProjection,
    state: &GameState,
    hand: &[ObjectId],
    player: PlayerId,
    source_id: ObjectId,
    use_back_face: bool,
    max_mana_value: u32,
) -> bool {
    let Some(object) = lands_projection.state().objects.get(&source_id) else {
        return false;
    };
    let Some(ability_index) = renewable_mana_ability_index(object) else {
        return false;
    };
    let mut cards: Vec<ObjectId> = vec![source_id];
    for &id in hand {
        if cards.contains(&id) {
            continue;
        }
        let Some(candidate) = state.objects.get(&id) else {
            continue;
        };
        if is_creature_face(candidate)
            && has_castable_face(
                std::slice::from_ref(lands_projection),
                state,
                hand,
                player,
                candidate,
                max_mana_value,
                SpellFaceRole::AnySpell,
            )
        {
            cards.push(id);
        }
    }
    let mut projection = lands_projection.with_cards_on_battlefield(cards);
    if activation_produces_mana(projection.state_mut(), player, source_id, ability_index) {
        return true;
    }
    deploy_source_via_cast_produces_mana(lands_projection, player, source_id, use_back_face)
}

fn renewable_mana_ability_index(object: &GameObject) -> Option<usize> {
    object.abilities.iter().position(|ability| {
        ability.kind == AbilityKind::Activated
            && engine::game::mana_abilities::is_renewable_mana_ability(ability)
    })
}

fn activation_produces_mana(
    state: &mut GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability_index: usize,
) -> bool {
    let result = engine::game::engine::apply_for_simulation(
        state,
        player,
        GameAction::ActivateAbility {
            source_id,
            ability_index,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        },
    );
    let Ok(result) = result else {
        return false;
    };
    // A zero-output activation (Everflowing Chalice with no charge counters)
    // succeeds without adding mana; only an activation that actually yields a
    // unit (or pauses to choose its color or pay the rest of its cost) counts.
    result
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::ManaAdded { .. }))
        || matches!(
            result.waiting_for,
            WaitingFor::ChooseManaColor { .. } | WaitingFor::PayCost { .. }
        )
}

/// Probe an affordable deployment through CastSpell and the real entry path,
/// accepting offered optional kicker payments (CR 702.33c) as far as the board
/// can pay, then resolve the source onto the battlefield before measuring its
/// activation.
fn deploy_source_via_cast_produces_mana(
    lands_projection: &HandProjection,
    player: PlayerId,
    source_id: ObjectId,
    use_back_face: bool,
) -> bool {
    let mut deployed = lands_projection.state().clone();
    let Some(source) = deployed.objects.get_mut(&source_id) else {
        return false;
    };
    if source.zone != engine::types::zones::Zone::Hand {
        return false;
    }
    let card_id = source.card_id;
    if use_back_face {
        source.modal_back_face = true;
    }
    source.cast_face_committed = true;
    deployed.active_player = player;
    deployed.priority_player = player;
    deployed.phase = engine::types::phase::Phase::PreCombatMain;
    deployed.waiting_for = WaitingFor::Priority { player };
    deployed.stack.clear();
    if engine::game::engine::apply_as_current_for_simulation(
        &mut deployed,
        GameAction::CastSpell {
            object_id: source_id,
            card_id,
            targets: Vec::new(),
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        },
    )
    .is_err()
    {
        return false;
    }
    let mut steps = 0;
    while steps < 32 {
        steps += 1;
        match &deployed.waiting_for {
            WaitingFor::OptionalCostChoice { .. } => {
                if engine::game::engine::apply_as_current_for_simulation(
                    &mut deployed,
                    GameAction::DecideOptionalCost { index: 0 },
                )
                .is_err()
                {
                    return false;
                }
            }
            WaitingFor::Priority { .. } => {
                match deployed.objects.get(&source_id).map(|source| source.zone) {
                    Some(engine::types::zones::Zone::Battlefield) => break,
                    Some(engine::types::zones::Zone::Graveyard) => return false,
                    _ => {}
                }
                if engine::game::engine::apply_as_current_for_simulation(
                    &mut deployed,
                    GameAction::PassPriority,
                )
                .is_err()
                {
                    return false;
                }
            }
            _ => return false,
        }
    }
    if steps >= 32 {
        return false;
    }
    let Some(ability_index) = deployed
        .objects
        .get(&source_id)
        .and_then(renewable_mana_ability_index)
    else {
        return false;
    };
    activation_produces_mana(&mut deployed, player, source_id, ability_index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::game::printed_cards::snapshot_object_face;
    use engine::game::zones::create_object;
    use engine::types::card::LayoutKind;
    use engine::types::card_type::{CardType, CoreType};
    use engine::types::game_state::GameState;
    use engine::types::identifiers::CardId;
    use engine::types::mana::{ManaCost, ManaCostShard};
    use engine::types::player::PlayerId;
    use engine::types::zones::Zone;

    struct HandCard {
        name: String,
        core_types: Vec<CoreType>,
        subtypes: Vec<String>,
        mana_cost: ManaCost,
    }

    fn setup_game(hand_objs: Vec<HandCard>) -> GameState {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        // Clear auto-initialized hand (if any).
        state.players[player.0 as usize].hand.clear();
        for (idx, card) in hand_objs.into_iter().enumerate() {
            let oid = create_object(
                &mut state,
                CardId(1000 + idx as u64),
                player,
                card.name,
                Zone::Hand,
            );
            let obj = state.objects.get_mut(&oid).expect("just created");
            obj.card_types = CardType {
                supertypes: Vec::new(),
                core_types: card.core_types,
                subtypes: card.subtypes,
            };
            obj.mana_cost = card.mana_cost;
        }
        state
    }

    fn land(name: &str, subtype: &str) -> HandCard {
        HandCard {
            name: name.to_string(),
            core_types: vec![CoreType::Land],
            subtypes: vec![subtype.to_string()],
            mana_cost: ManaCost::NoCost,
        }
    }

    fn spell_cheap(name: &str, color: ManaCostShard) -> HandCard {
        HandCard {
            name: name.to_string(),
            core_types: vec![CoreType::Creature],
            subtypes: Vec::new(),
            mana_cost: ManaCost::Cost {
                shards: vec![color],
                generic: 0,
            },
        }
    }

    fn plan() -> PlanSnapshot {
        PlanSnapshot::default()
    }

    fn features() -> DeckFeatures {
        DeckFeatures::default()
    }

    fn add_modal_back_face(
        state: &mut GameState,
        object_id: ObjectId,
        core_types: Vec<CoreType>,
        subtypes: Vec<&str>,
        mana_cost: ManaCost,
    ) {
        let object = state.objects.get_mut(&object_id).expect("hand card");
        let mut back_face = snapshot_object_face(object);
        back_face.card_types = CardType {
            supertypes: Vec::new(),
            core_types,
            subtypes: subtypes.into_iter().map(String::from).collect(),
        };
        back_face.mana_cost = mana_cost;
        back_face.layout_kind = Some(LayoutKind::Modal);
        object.back_face = Some(back_face);
    }

    #[test]
    fn full_hand_with_ok_lands_keeps() {
        // 7-card hand: 3 Mountains + 4 Red creatures, all early-castable.
        let state = setup_game(vec![
            land("Mountain 1", "Mountain"),
            land("Mountain 2", "Mountain"),
            land("Mountain 3", "Mountain"),
            spell_cheap("Bolt 1", ManaCostShard::Red),
            spell_cheap("Bolt 2", ManaCostShard::Red),
            spell_cheap("Bolt 3", ManaCostShard::Red),
            spell_cheap("Bolt 4", ManaCostShard::Red),
        ]);
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            0,
        );
        match score {
            MulliganScore::Score { delta, reason } => {
                assert!(delta > 0.0);
                assert_eq!(reason.kind, "hand_has_land_range");
            }
            _ => panic!("expected Score"),
        }
    }

    #[test]
    fn spell_front_mdfc_land_back_counts_as_source_and_spell() {
        // One front spell / back Mountain MDFC plus an Island supplies two
        // viable land plays and a Red spell. The back face supplies the only
        // red source, so both face metadata and spell-face accounting matter.
        let mut state = setup_game(vec![
            spell_cheap("Modal Bolt", ManaCostShard::Red),
            land("Island", "Island"),
            spell_cheap("Bolt 1", ManaCostShard::Red),
            spell_cheap("Bolt 2", ManaCostShard::Red),
            spell_cheap("Bolt 3", ManaCostShard::Red),
            spell_cheap("Bolt 4", ManaCostShard::Red),
            spell_cheap("Bolt 5", ManaCostShard::Red),
        ]);
        let modal = state.players[0].hand[0];
        add_modal_back_face(
            &mut state,
            modal,
            vec![CoreType::Land],
            vec!["Mountain"],
            ManaCost::NoCost,
        );
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();

        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            0,
        );

        match score {
            MulliganScore::Score { reason, .. } => {
                assert_eq!(reason.kind, "hand_has_land_range");
                assert!(reason.facts.contains(&("land_count", 2)));
                assert!(reason.facts.contains(&("castable_early", 6)));
            }
            _ => panic!("expected MDFC hand to keep"),
        }
    }

    #[test]
    fn modal_spell_faces_prevent_flexible_hands_from_looking_flooded() {
        // These five MDFCs are spells as well as viable land sources. Treating
        // them as land-only would falsely reject the seven-card hand as flooded.
        let mut state = setup_game(vec![
            land("Island 1", "Island"),
            land("Island 2", "Island"),
            spell_cheap("Modal 1", ManaCostShard::Red),
            spell_cheap("Modal 2", ManaCostShard::Red),
            spell_cheap("Modal 3", ManaCostShard::Red),
            spell_cheap("Modal 4", ManaCostShard::Red),
            spell_cheap("Modal 5", ManaCostShard::Red),
        ]);
        let modal_ids: Vec<_> = state.players[0].hand.iter().copied().skip(2).collect();
        for modal in modal_ids {
            add_modal_back_face(
                &mut state,
                modal,
                vec![CoreType::Land],
                vec!["Mountain"],
                ManaCost::NoCost,
            );
        }
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();

        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            0,
        );

        assert!(matches!(
            score,
            MulliganScore::Score { ref reason, .. } if reason.kind == "hand_has_land_range"
        ));
    }

    #[test]
    fn lenient_mulligan_accepts_land_front_mdfc_spell_back() {
        // Face orientation is not a policy concern: a front-land MDFC with a
        // spell back face satisfies the post-mulligan land-and-spell floor.
        let mut state = setup_game(vec![
            land("Modal Land", "Island"),
            land("Island 1", "Island"),
            land("Island 2", "Island"),
            land("Island 3", "Island"),
            land("Island 4", "Island"),
        ]);
        let modal = state.players[0].hand[0];
        add_modal_back_face(
            &mut state,
            modal,
            vec![CoreType::Instant],
            Vec::new(),
            ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 0,
            },
        );
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();

        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            2,
        );

        assert!(matches!(
            score,
            MulliganScore::Score { ref reason, .. } if reason.kind == "hand_lenient_after_mulligans"
        ));
    }

    #[test]
    fn full_hand_no_lands_force_mulligan() {
        let state = setup_game(vec![
            spell_cheap("Bolt 1", ManaCostShard::Red),
            spell_cheap("Bolt 2", ManaCostShard::Red),
            spell_cheap("Bolt 3", ManaCostShard::Red),
            spell_cheap("Bolt 4", ManaCostShard::Red),
            spell_cheap("Bolt 5", ManaCostShard::Red),
            spell_cheap("Bolt 6", ManaCostShard::Red),
            spell_cheap("Bolt 7", ManaCostShard::Red),
        ]);
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            0,
        );
        assert!(matches!(score, MulliganScore::ForceMulligan { .. }));
    }

    #[test]
    fn full_hand_all_lands_force_mulligan() {
        let state = setup_game(vec![
            land("Mountain 1", "Mountain"),
            land("Mountain 2", "Mountain"),
            land("Mountain 3", "Mountain"),
            land("Mountain 4", "Mountain"),
            land("Mountain 5", "Mountain"),
            land("Mountain 6", "Mountain"),
            land("Mountain 7", "Mountain"),
        ]);
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            0,
        );
        assert!(matches!(score, MulliganScore::ForceMulligan { .. }));
    }

    #[test]
    fn full_hand_wrong_colors_force_mulligan() {
        // 3 Islands + 4 Red creatures — no Red mana available; 0 castable early.
        let state = setup_game(vec![
            land("Island 1", "Island"),
            land("Island 2", "Island"),
            land("Island 3", "Island"),
            spell_cheap("Bolt 1", ManaCostShard::Red),
            spell_cheap("Bolt 2", ManaCostShard::Red),
            spell_cheap("Bolt 3", ManaCostShard::Red),
            spell_cheap("Bolt 4", ManaCostShard::Red),
        ]);
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            0,
        );
        match score {
            MulliganScore::ForceMulligan { reason } => {
                assert_eq!(reason.kind, "hand_no_early_castable");
            }
            _ => panic!("expected ForceMulligan"),
        }
    }

    #[test]
    fn lenient_after_two_mulligans() {
        // 5-card hand at mulligans_taken == 2 → the lenient branch. A short hand
        // falls under the one-land floor; seven-card hands need two (see
        // `seven_card_one_lander_is_mulliganed_at_every_depth`).
        let state = setup_game(vec![
            land("Mountain", "Mountain"),
            spell_cheap("Bolt 1", ManaCostShard::Red),
            spell_cheap("Bolt 2", ManaCostShard::Red),
            spell_cheap("Bolt 3", ManaCostShard::Red),
            spell_cheap("Bolt 4", ManaCostShard::Red),
        ]);
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            2,
        );
        // mulligans_taken == 2 → the lenient branch: one land meets a short
        // hand's floor, and the hand carries a spell.
        match score {
            MulliganScore::Score { reason, .. } => {
                assert_eq!(reason.kind, "hand_lenient_after_mulligans");
            }
            _ => panic!("expected Score"),
        }
    }

    /// The projected lands answer through the engine's own payment authority:
    /// one Plains pays a white cost and no land does not.
    #[test]
    fn projected_lands_pay_through_the_engine() {
        let state = setup_game(vec![
            land("Plains", "Plains"),
            spell_costing("White One", ManaCostShard::White, 0),
        ]);
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        let projection = HandProjection::for_cards(&state, PlayerId(0), [hand[0]]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        };
        assert!(projection.can_pay_cost(hand[1], &cost));
        let empty = HandProjection::for_cards(&state, PlayerId(0), []);
        assert!(!empty.can_pay_cost(hand[1], &cost));
    }

    /// CR 107.4e: `{2/W}` is one white mana or two mana of any type, so a single
    /// Plains pays it and no land does not. The engine's payment authority owns
    /// the answer.
    #[test]
    fn mono_hybrid_symbol_is_payable_from_one_white_source() {
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::TwoWhite],
            generic: 0,
        };
        let mut cards = vec![land("Plains", "Plains")];
        cards.push(HandCard {
            name: "Mono Hybrid".to_string(),
            core_types: vec![CoreType::Creature],
            subtypes: Vec::new(),
            mana_cost: cost.clone(),
        });
        let state = setup_game(cards);
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        let spell_id = hand[1];
        let lands = HandProjection::for_cards(
            &state,
            PlayerId(0),
            hand.iter()
                .copied()
                .filter(|id| is_land_source(&state.objects[id])),
        );
        assert!(lands.can_pay_cost(spell_id, &cost));
        let no_lands = HandProjection::for_cards(&state, PlayerId(0), []);
        assert!(!no_lands.can_pay_cost(spell_id, &cost));
    }

    /// A five-Plains hand holding Spectral Procession
    /// (`{2/W}{2/W}{2/W}`, mana value 6) must keep it as an early play; the
    /// two-units-per-symbol reading demanded six white sources and mulliganed.
    #[test]
    fn five_plains_keep_spectral_procession_as_an_early_play() {
        let mut cards: Vec<HandCard> = (0..5)
            .map(|i| land(&format!("Plains {i}"), "Plains"))
            .collect();
        cards.push(HandCard {
            name: "Spectral Procession".to_string(),
            core_types: vec![CoreType::Sorcery],
            subtypes: Vec::new(),
            mana_cost: ManaCost::Cost {
                shards: vec![
                    ManaCostShard::TwoWhite,
                    ManaCostShard::TwoWhite,
                    ManaCostShard::TwoWhite,
                ],
                generic: 0,
            },
        });
        cards.push(spell_costing("Big Spell", ManaCostShard::White, 7));
        let state = setup_game(cards);
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnPlay,
            0,
        );
        match score {
            MulliganScore::Score { reason, .. } => {
                assert_eq!(reason.kind, "hand_has_land_range")
            }
            MulliganScore::ForceMulligan { reason } => {
                panic!(
                    "a five-Plains Spectral Procession hand must not be forced; got {}",
                    reason.kind
                )
            }
            MulliganScore::ForceKeep { reason } => {
                panic!("unexpected keep: {}", reason.kind)
            }
        }
    }

    /// F2: a cost's colours are drawn from a per-source budget, not a set. A
    /// `{R}{R}` card cannot be the cheap play for a hand whose only red source
    /// is one Mountain, so this two-lander is mulliganed instead of kept on a
    /// colour that is merely present.
    #[test]
    fn two_red_cost_needs_two_red_sources() {
        let mut cards = vec![land("Mountain", "Mountain"), land("Island", "Island")];
        cards.push(HandCard {
            name: "Ash Zealot".to_string(),
            core_types: vec![CoreType::Creature],
            subtypes: Vec::new(),
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Red, ManaCostShard::Red],
                generic: 0,
            },
        });
        for i in 0..4 {
            cards.push(spell_costing(
                &format!("Three Drop {i}"),
                ManaCostShard::Red,
                2,
            ));
        }
        let state = setup_game(cards);
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        let score = KeepablesByLandCount.evaluate(
            &hand,
            &state,
            &features(),
            &plan(),
            TurnOrder::OnDraw,
            0,
        );
        match score {
            MulliganScore::ForceMulligan { reason } => {
                assert_eq!(reason.kind, "hand_two_lands_no_cheap_plays")
            }
            MulliganScore::Score { reason, .. } => {
                panic!(
                    "a {{R}}{{R}} bridge needs two red sources; got {}",
                    reason.kind
                )
            }
            MulliganScore::ForceKeep { reason } => {
                panic!("unexpected keep: {}", reason.kind)
            }
        }
    }

    fn spell_costing(name: &str, color: ManaCostShard, generic: u32) -> HandCard {
        HandCard {
            name: name.to_string(),
            core_types: vec![CoreType::Creature],
            subtypes: Vec::new(),
            mana_cost: ManaCost::Cost {
                shards: vec![color],
                generic,
            },
        }
    }

    /// `lands` Mountains, `cheap` red one-drops, and red three-drops filling
    /// the rest of a seven-card hand.
    fn seven_card_hand(lands: usize, cheap: usize) -> GameState {
        let mut cards = Vec::new();
        for i in 0..lands {
            cards.push(land(&format!("Mountain {i}"), "Mountain"));
        }
        for i in 0..cheap {
            cards.push(spell_cheap(&format!("One Drop {i}"), ManaCostShard::Red));
        }
        for i in 0..(7 - lands - cheap) {
            cards.push(spell_costing(
                &format!("Three Drop {i}"),
                ManaCostShard::Red,
                2,
            ));
        }
        setup_game(cards)
    }

    fn evaluate(state: &GameState, turn_order: TurnOrder, mulligans_taken: u8) -> MulliganScore {
        let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
        KeepablesByLandCount.evaluate(
            &hand,
            state,
            &features(),
            &plan(),
            turn_order,
            mulligans_taken,
        )
    }

    fn reason_kind(score: &MulliganScore) -> &'static str {
        match score {
            MulliganScore::ForceKeep { reason }
            | MulliganScore::ForceMulligan { reason }
            | MulliganScore::Score { reason, .. } => reason.kind,
        }
    }

    #[test]
    fn seven_card_one_lander_is_mulliganed_at_every_depth() {
        // A London redraw is always seven cards, so the land floor must hold at
        // every depth the card floor has not yet taken over: a one-land seven
        // stays one land after bottoming.
        let state = seven_card_hand(1, 6);
        for mulligans_taken in 0..=3 {
            for turn_order in [TurnOrder::OnPlay, TurnOrder::OnDraw] {
                let score = evaluate(&state, turn_order, mulligans_taken);
                assert!(
                    matches!(score, MulliganScore::ForceMulligan { .. }),
                    "one-lander must mulligan at depth {mulligans_taken} {turn_order:?}, got {score:?}"
                );
            }
        }
    }

    #[test]
    fn seven_card_two_lander_is_lenient_after_two_mulligans() {
        // Past two mulligans the curve check is waived; two lands is enough.
        let state = seven_card_hand(2, 0);
        let score = evaluate(&state, TurnOrder::OnPlay, 2);
        assert_eq!(reason_kind(&score), "hand_lenient_after_mulligans");
    }

    #[test]
    fn free_seven_two_lander_needs_cheap_plays_on_the_play() {
        for (cheap, keeps) in [(0, false), (1, false), (2, true), (5, true)] {
            let score = evaluate(&seven_card_hand(2, cheap), TurnOrder::OnPlay, 0);
            if keeps {
                assert_eq!(reason_kind(&score), "hand_has_land_range", "cheap={cheap}");
            } else {
                assert!(
                    matches!(
                        score,
                        MulliganScore::ForceMulligan { ref reason }
                            if reason.kind == "hand_two_lands_no_cheap_plays"
                    ),
                    "cheap={cheap}: expected two-land mulligan, got {score:?}"
                );
            }
        }
    }

    #[test]
    fn free_seven_two_lander_needs_one_cheap_play_on_the_draw() {
        let score = evaluate(&seven_card_hand(2, 0), TurnOrder::OnDraw, 0);
        assert_eq!(reason_kind(&score), "hand_two_lands_no_cheap_plays");
        let score = evaluate(&seven_card_hand(2, 1), TurnOrder::OnDraw, 0);
        assert_eq!(reason_kind(&score), "hand_has_land_range");
    }

    #[test]
    fn cheap_plays_must_be_castable_with_the_hands_colors() {
        // Two Islands and two red one-drops: the one-drops are cheap but not
        // castable, so the hand has no bridge to a third land. The blue
        // three-drops keep it clear of the no-early-castable check.
        let mut cards = vec![land("Island 1", "Island"), land("Island 2", "Island")];
        cards.push(spell_cheap("Red One Drop 1", ManaCostShard::Red));
        cards.push(spell_cheap("Red One Drop 2", ManaCostShard::Red));
        for i in 0..3 {
            cards.push(spell_costing(
                &format!("Blue Three Drop {i}"),
                ManaCostShard::Blue,
                2,
            ));
        }
        let state = setup_game(cards);
        let score = evaluate(&state, TurnOrder::OnPlay, 0);
        assert_eq!(reason_kind(&score), "hand_two_lands_no_cheap_plays");
    }

    #[test]
    fn three_landers_and_post_mulligan_two_landers_skip_the_cheap_play_check() {
        // Three lands: the curve check does not apply.
        let score = evaluate(&seven_card_hand(3, 0), TurnOrder::OnPlay, 0);
        assert_eq!(reason_kind(&score), "hand_has_land_range");
        // After one mulligan, two lands with only three-drops is kept.
        let score = evaluate(&seven_card_hand(2, 0), TurnOrder::OnPlay, 1);
        assert_eq!(reason_kind(&score), "hand_has_land_range");
    }

    use engine::types::ability::{
        AbilityCost, AbilityKind, Effect, ManaContribution, ManaProduction, QuantityExpr,
        SacrificeCost, TargetFilter,
    };
    use engine::types::mana::ManaColor;

    fn mana_ability(produced: ManaProduction, cost: AbilityCost) -> AbilityDefinition {
        let mut ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced,
                restrictions: Vec::new(),
                grants: Vec::new(),
                expiry: None,
                target: None,
            },
        );
        ability.cost = Some(cost);
        ability
    }

    /// Llanowar Elves: "{T}: Add {G}."
    fn llanowar_elves_ability() -> AbilityDefinition {
        mana_ability(
            ManaProduction::Fixed {
                colors: vec![ManaColor::Green],
                contribution: ManaContribution::Base,
            },
            AbilityCost::Tap,
        )
    }

    /// Sol Ring and Mana Crypt: "{T}: Add {C}{C}."
    fn add_two_colorless_ability() -> AbilityDefinition {
        mana_ability(
            ManaProduction::Colorless {
                count: QuantityExpr::Fixed { value: 2 },
            },
            AbilityCost::Tap,
        )
    }

    /// Lotus Petal: "{T}, Sacrifice this artifact: Add one mana of any color."
    fn lotus_petal_ability() -> AbilityDefinition {
        mana_ability(
            ManaProduction::AnyOneColor {
                count: QuantityExpr::Fixed { value: 1 },
                color_options: vec![
                    ManaColor::White,
                    ManaColor::Blue,
                    ManaColor::Black,
                    ManaColor::Red,
                    ManaColor::Green,
                ],
                contribution: ManaContribution::Base,
            },
            AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Tap,
                    AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
                ],
            },
        )
    }

    fn give_ability(state: &mut GameState, object_id: ObjectId, ability: AbilityDefinition) {
        let object = state.objects.get_mut(&object_id).expect("hand card");
        std::sync::Arc::make_mut(&mut object.abilities).push(ability);
    }

    fn artifact(name: &str, generic: u32) -> HandCard {
        HandCard {
            name: name.to_string(),
            core_types: vec![CoreType::Artifact],
            subtypes: Vec::new(),
            mana_cost: ManaCost::Cost {
                shards: Vec::new(),
                generic,
            },
        }
    }

    fn on_mulligan_step(state: &mut GameState, free_first_mulligan: bool) {
        state.waiting_for = WaitingFor::MulliganDecision {
            pending: Vec::new(),
            free_first_mulligan,
            declared: Vec::new(),
        };
    }

    /// Forest, Forest, Llanowar Elves, and four green four-drops.
    fn two_forests_and_a_dork() -> GameState {
        let mut cards = vec![land("Forest 1", "Forest"), land("Forest 2", "Forest")];
        cards.push(spell_cheap("Llanowar Elves", ManaCostShard::Green));
        for i in 0..4 {
            cards.push(spell_costing(
                &format!("Four Drop {i}"),
                ManaCostShard::Green,
                3,
            ));
        }
        let mut state = setup_game(cards);
        let dork = state.players[0].hand[2];
        give_ability(&mut state, dork, llanowar_elves_ability());
        state
    }

    #[test]
    fn a_cheap_mana_dork_bridges_a_two_lander_to_its_third_source() {
        // One cheap play is short of the two required on the play, but the play
        // is a mana source: the dork is the third source the rule asks for.
        let score = evaluate(&two_forests_and_a_dork(), TurnOrder::OnPlay, 0);
        assert_eq!(reason_kind(&score), "hand_has_land_range");
    }

    #[test]
    fn registry_keeps_a_ramp_two_lander_with_a_dork() {
        use crate::features::ManaRampFeature;
        use crate::policies::mulligan::MulliganRegistry;

        let ramp = DeckFeatures {
            mana_ramp: ManaRampFeature {
                dork_count: 8,
                commitment: 0.8,
                ..Default::default()
            },
            ..DeckFeatures::default()
        };
        let keeps = |state: &mut GameState| {
            // The card floor only participates on the mulligan step, so the
            // registry test must run there to assert the production aggregate.
            state.waiting_for = WaitingFor::MulliganDecision {
                pending: Vec::new(),
                free_first_mulligan: false,
                declared: Vec::new(),
            };
            let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
            MulliganRegistry::default()
                .evaluate_hand(&hand, state, &ramp, &plan(), TurnOrder::OnPlay, 0)
                .keep
        };
        assert!(keeps(&mut two_forests_and_a_dork()));
        // Reach guard: the same deck still mulligans two lands and only
        // three-drops on the play.
        assert!(!keeps(&mut seven_card_hand(2, 0)));
    }

    #[test]
    fn lenient_branch_counts_a_castable_mana_rock_toward_the_land_floor() {
        // One Mountain plus Sol Ring: two mana sources.
        let mut cards = vec![land("Mountain", "Mountain")];
        cards.push(artifact("Sol Ring", 1));
        for i in 0..5 {
            cards.push(spell_costing(
                &format!("Three Drop {i}"),
                ManaCostShard::Red,
                2,
            ));
        }
        let mut state = setup_game(cards);
        // Reach guard: without the mana ability the rock is an ordinary spell
        // and the one-lander is rejected.
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnPlay, 2)),
            "hand_lenient_reject"
        );
        let rock = state.players[0].hand[1];
        give_ability(&mut state, rock, add_two_colorless_ability());
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnPlay, 2)),
            "hand_lenient_after_mulligans"
        );
    }

    #[test]
    fn a_land_source_mdfc_is_not_also_the_cheap_play() {
        // Mountain + Spikefield Hazard // Spikefield Cave ({R} instant / land):
        // two land sources only if the MDFC is played as a land, so its {R}
        // front is not a cheap play.
        let mut cards = vec![
            land("Mountain", "Mountain"),
            HandCard {
                name: "Spikefield Hazard".to_string(),
                core_types: vec![CoreType::Instant],
                subtypes: Vec::new(),
                mana_cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::Red],
                    generic: 0,
                },
            },
        ];
        for i in 0..5 {
            cards.push(spell_costing(
                &format!("Three Drop {i}"),
                ManaCostShard::Red,
                2,
            ));
        }
        let mut state = setup_game(cards);
        let modal = state.players[0].hand[1];
        add_modal_back_face(
            &mut state,
            modal,
            vec![CoreType::Land],
            vec!["Mountain"],
            ManaCost::NoCost,
        );
        let score = evaluate(&state, TurnOrder::OnDraw, 0);
        assert_eq!(reason_kind(&score), "hand_two_lands_no_cheap_plays");
    }

    #[test]
    fn an_mdfc_back_face_can_be_the_cheap_play() {
        // Two Mountains, Toralf, God of Fury ({2}{R}{R}) // Toralf's Hammer
        // ({1}{R} artifact), and three-drops: on the draw the back face is the
        // one cheap play.
        let mut cards = vec![
            land("Mountain 1", "Mountain"),
            land("Mountain 2", "Mountain"),
        ];
        cards.push(HandCard {
            name: "Toralf, God of Fury".to_string(),
            core_types: vec![CoreType::Creature],
            subtypes: vec!["God".to_string()],
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Red, ManaCostShard::Red],
                generic: 2,
            },
        });
        for i in 0..4 {
            cards.push(spell_costing(
                &format!("Three Drop {i}"),
                ManaCostShard::Red,
                2,
            ));
        }
        let mut state = setup_game(cards);
        // Reach guard: with only the four-mana front the hand has no cheap play.
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnDraw, 0)),
            "hand_two_lands_no_cheap_plays"
        );
        let modal = state.players[0].hand[2];
        add_modal_back_face(
            &mut state,
            modal,
            vec![CoreType::Artifact],
            Vec::new(),
            ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            },
        );
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnDraw, 0)),
            "hand_has_land_range"
        );
    }

    #[test]
    fn a_free_first_mulligan_keeps_seven_so_the_two_land_check_applies() {
        // CR 103.5c: after a free first mulligan the keep is still seven cards.
        let mut state = seven_card_hand(2, 0);
        on_mulligan_step(&mut state, true);
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnPlay, 1)),
            "hand_two_lands_no_cheap_plays"
        );
        // Without the discount the depth-one keep is six cards and the check
        // does not apply.
        on_mulligan_step(&mut state, false);
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnPlay, 1)),
            "hand_has_land_range"
        );
    }

    #[test]
    fn texas_opening_accounts_for_bottomed_cards_in_land_limits_and_two_land_check() {
        use engine::types::format::MulliganRule;
        use engine::types::game_state::{MulliganDecisionEntry, MulliganDecisionPhase};

        // 6 lands + 4 castable spells under Texas Mulligan: bottoming 3 lands leaves
        // 3 lands and 4 spells, so the hand is kept instead of force-mulliganed.
        let mut six_land_cards: Vec<HandCard> = (0..6)
            .map(|i| land(&format!("Forest {i}"), "Forest"))
            .collect();
        for i in 0..4 {
            six_land_cards.push(spell_costing(
                &format!("Two Drop {i}"),
                ManaCostShard::Green,
                1,
            ));
        }
        let mut six_land_state = setup_game(six_land_cards);
        six_land_state.format_config.mulligan_rule = MulliganRule::DrawTenKeepSeven;
        six_land_state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![MulliganDecisionEntry {
                player: PlayerId(0),
                mulligan_count: 0,
                free_reveals_taken: 0,
                phase: MulliganDecisionPhase::Declare,
            }],
            free_first_mulligan: false,
            declared: Vec::new(),
        };
        assert_eq!(
            reason_kind(&evaluate(&six_land_state, TurnOrder::OnPlay, 0)),
            "hand_has_land_range"
        );

        // 2 lands + 8 three-drops (castable by turn 3, none cheap MV <= 2) under
        // Texas Mulligan: keeping still leaves a 2-land 7-card hand with no cheap
        // plays, so it matches London's verdict.
        let mut two_land_cards = vec![land("Forest 1", "Forest"), land("Forest 2", "Forest")];
        for i in 0..8 {
            two_land_cards.push(spell_costing(
                &format!("Three Drop {i}"),
                ManaCostShard::Green,
                2,
            ));
        }
        let mut two_land_state = setup_game(two_land_cards);
        two_land_state.format_config.mulligan_rule = MulliganRule::DrawTenKeepSeven;
        two_land_state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![MulliganDecisionEntry {
                player: PlayerId(0),
                mulligan_count: 0,
                free_reveals_taken: 0,
                phase: MulliganDecisionPhase::Declare,
            }],
            free_first_mulligan: false,
            declared: Vec::new(),
        };
        assert_eq!(
            reason_kind(&evaluate(&two_land_state, TurnOrder::OnPlay, 0)),
            "hand_two_lands_no_cheap_plays"
        );
    }

    #[test]
    fn a_one_shot_mana_source_does_not_stand_in_for_a_land() {
        // Lotus Petal is spent when used, so it is no third source and does not
        // lift a one-lander over the floor.
        let mut two_lands = vec![land("Forest 1", "Forest"), land("Forest 2", "Forest")];
        two_lands.push(artifact("Lotus Petal", 0));
        for i in 0..4 {
            two_lands.push(spell_costing(
                &format!("Four Drop {i}"),
                ManaCostShard::Green,
                3,
            ));
        }
        let mut state = setup_game(two_lands);
        let petal = state.players[0].hand[2];
        give_ability(&mut state, petal, lotus_petal_ability());
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnPlay, 0)),
            "hand_two_lands_no_cheap_plays"
        );

        let mut one_land = vec![land("Forest", "Forest"), artifact("Lotus Petal", 0)];
        for i in 0..5 {
            one_land.push(spell_costing(
                &format!("Three Drop {i}"),
                ManaCostShard::Green,
                2,
            ));
        }
        let mut state = setup_game(one_land);
        let petal = state.players[0].hand[1];
        give_ability(&mut state, petal, lotus_petal_ability());
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnPlay, 2)),
            "hand_lenient_reject"
        );
        // Reach guard: Mana Crypt, a renewable {0} rock, in the same slot lifts it.
        let mut one_land = vec![land("Forest", "Forest"), artifact("Mana Crypt", 0)];
        for i in 0..5 {
            one_land.push(spell_costing(
                &format!("Three Drop {i}"),
                ManaCostShard::Green,
                2,
            ));
        }
        let mut state = setup_game(one_land);
        let crypt = state.players[0].hand[1];
        give_ability(&mut state, crypt, add_two_colorless_ability());
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnPlay, 2)),
            "hand_lenient_after_mulligans"
        );
    }

    /// A hand card with no mana cost whose only way to be played is its printed
    /// Suspend `count`—`cost` (CR 702.62a).
    fn suspend_card(
        state: &mut GameState,
        name: &str,
        core_type: CoreType,
        count: u32,
        cost: ManaCost,
    ) -> ObjectId {
        use engine::types::keywords::{Keyword, SuspendCount};
        let object_id = create_object(
            state,
            CardId(2000),
            PlayerId(0),
            name.to_string(),
            Zone::Hand,
        );
        let object = state.objects.get_mut(&object_id).expect("just created");
        object.card_types = CardType {
            supertypes: Vec::new(),
            core_types: vec![core_type],
            subtypes: Vec::new(),
        };
        object.mana_cost = ManaCost::NoCost;
        let suspend = Keyword::Suspend {
            count: SuspendCount::Fixed(count),
            cost,
        };
        object.keywords.push(suspend.clone());
        object.base_keywords.push(suspend);
        object_id
    }

    /// Swamp, Swamp, and four {2}{B} three-drops (six cards).
    fn two_swamps_and_three_drops() -> GameState {
        let mut cards = vec![land("Swamp 1", "Swamp"), land("Swamp 2", "Swamp")];
        for i in 0..4 {
            cards.push(spell_costing(
                &format!("Three Drop {i}"),
                ManaCostShard::Black,
                2,
            ));
        }
        setup_game(cards)
    }

    #[test]
    fn a_card_without_a_mana_cost_counts_only_through_its_suspend_cost() {
        // Living End: no mana cost, "Suspend 3—{2}{B}{B}". Its mana value of zero
        // does not make it a cheap play; its four-mana suspend cost is not cheap.
        let mut state = two_swamps_and_three_drops();
        suspend_card(
            &mut state,
            "Living End",
            CoreType::Sorcery,
            3,
            ManaCost::Cost {
                shards: vec![ManaCostShard::Black, ManaCostShard::Black],
                generic: 2,
            },
        );
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnDraw, 0)),
            "hand_two_lands_no_cheap_plays"
        );

        // Ancestral Vision: no mana cost, "Suspend 4—{U}". Suspending it on turn
        // one is the cheap play.
        let mut cards = vec![land("Island 1", "Island"), land("Island 2", "Island")];
        for i in 0..4 {
            cards.push(HandCard {
                name: format!("Vendilion Clique {i}"),
                core_types: vec![CoreType::Creature],
                subtypes: Vec::new(),
                mana_cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
                    generic: 1,
                },
            });
        }
        let mut state = setup_game(cards);
        suspend_card(
            &mut state,
            "Ancestral Vision",
            CoreType::Sorcery,
            4,
            ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 0,
            },
        );
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnDraw, 0)),
            "hand_has_land_range"
        );
    }
    // -----------------------------------------------------------------------
    // F1: the engine's own payability. A dual land supplies one unit, so it
    // cannot pay two symbols; a land that makes two mana can.
    // -----------------------------------------------------------------------

    fn stone_rains(count: usize) -> Vec<HandCard> {
        (0..count)
            .map(|i| spell_costing(&format!("Stone Rain {i}"), ManaCostShard::Red, 2))
            .collect()
    }

    fn dual_land(name: &str, subtypes: &[&str]) -> HandCard {
        HandCard {
            name: name.to_string(),
            core_types: vec![CoreType::Land],
            subtypes: subtypes.iter().map(|s| s.to_string()).collect(),
            mana_cost: ManaCost::NoCost,
        }
    }

    fn strix() -> HandCard {
        HandCard {
            name: "Baleful Strix".to_string(),
            core_types: vec![CoreType::Creature],
            subtypes: Vec::new(),
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Blue, ManaCostShard::Black],
                generic: 0,
            },
        }
    }

    fn ash_zealot() -> HandCard {
        HandCard {
            name: "Ash Zealot".to_string(),
            core_types: vec![CoreType::Creature],
            subtypes: Vec::new(),
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Red, ManaCostShard::Red],
                generic: 0,
            },
        }
    }

    /// Underground Sea ({T}: Add {U} or {B}.) plus a Mountain cannot pay
    /// Baleful Strix's {U}{B}: one source supplies one symbol, and the Mountain
    /// supplies neither. The hand has no cheap play and mulligans.
    #[test]
    fn a_dual_land_cannot_pay_two_symbols_from_one_source() {
        let mut cards = vec![
            dual_land("Underground Sea", &["Island", "Swamp"]),
            land("Mountain", "Mountain"),
            strix(),
        ];
        cards.extend(stone_rains(4));
        let state = setup_game(cards);
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnDraw, 0)),
            "hand_two_lands_no_cheap_plays"
        );
    }

    /// Separate blue and black sources pay the Strix, so the same shell keeps.
    #[test]
    fn separate_blue_and_black_sources_pay_the_strix() {
        let mut cards = vec![land("Island", "Island"), land("Swamp", "Swamp"), strix()];
        cards.extend(stone_rains(4));
        let state = setup_game(cards);
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnDraw, 0)),
            "hand_has_land_range"
        );
    }

    /// Dwarven Ruins' "{T}, Sacrifice this land: Add {R}{R}" pays both symbols
    /// of Ash Zealot, so the two-lander keeps on the draw.
    #[test]
    fn a_land_that_makes_two_mana_pays_a_two_symbol_cost() {
        let mut cards = vec![
            land("Dwarven Ruins", "Ruins"),
            land("Island", "Island"),
            ash_zealot(),
        ];
        cards.extend(stone_rains(4));
        let mut state = setup_game(cards);
        let ruins = state.players[0].hand[0];
        give_ability(
            &mut state,
            ruins,
            mana_ability(
                ManaProduction::Fixed {
                    colors: vec![ManaColor::Red, ManaColor::Red],
                    contribution: ManaContribution::Base,
                },
                AbilityCost::Composite {
                    costs: vec![
                        AbilityCost::Tap,
                        AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
                    ],
                },
            ),
        );
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnDraw, 0)),
            "hand_has_land_range"
        );
    }

    // -----------------------------------------------------------------------
    // F2: a renewable source counts only when its activation cost is payable.
    // -----------------------------------------------------------------------

    fn springleaf_drum_ability() -> AbilityDefinition {
        mana_ability(
            ManaProduction::AnyOneColor {
                count: QuantityExpr::Fixed { value: 1 },
                color_options: vec![
                    ManaColor::White,
                    ManaColor::Blue,
                    ManaColor::Black,
                    ManaColor::Red,
                    ManaColor::Green,
                ],
                contribution: ManaContribution::Base,
            },
            AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Tap,
                    AbilityCost::TapCreatures {
                        requirement: engine::types::ability::TapCreaturesRequirement::count(1),
                        filter: TargetFilter::Typed(
                            engine::types::ability::TypedFilter::creature()
                                .controller(engine::types::ability::ControllerRef::You),
                        ),
                        direction: engine::types::ability::TapStateChange::Tap,
                    },
                ],
            },
        )
    }

    /// Springleaf Drum ("{T}, Tap an untapped creature you control") needs a
    /// creature. Without one it is not a bridge on the play, even though the
    /// Drum itself is a cheap play.
    #[test]
    fn springleaf_drum_without_a_creature_is_not_a_bridge() {
        let mut cards = vec![
            land("Mountain 1", "Mountain"),
            land("Mountain 2", "Mountain"),
            artifact("Springleaf Drum", 1),
        ];
        cards.extend(stone_rains(4));
        let mut state = setup_game(cards);
        let drum = state.players[0].hand[2];
        give_ability(&mut state, drum, springleaf_drum_ability());
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnPlay, 0)),
            "hand_two_lands_no_cheap_plays"
        );
    }

    /// With a deployable one-drop creature, the same Drum counts and the hand
    /// keeps on the play.
    #[test]
    fn springleaf_drum_with_a_creature_counts_as_a_bridge() {
        let mut cards = vec![
            land("Mountain 1", "Mountain"),
            land("Mountain 2", "Mountain"),
            artifact("Springleaf Drum", 1),
            spell_cheap("Goblin One Drop", ManaCostShard::Red),
        ];
        cards.extend(stone_rains(3));
        let mut state = setup_game(cards);
        let drum = state.players[0].hand[2];
        give_ability(&mut state, drum, springleaf_drum_ability());
        assert_eq!(
            reason_kind(&evaluate(&state, TurnOrder::OnPlay, 0)),
            "hand_has_land_range"
        );
    }
}
