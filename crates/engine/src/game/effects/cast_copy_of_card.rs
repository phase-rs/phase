use std::collections::{HashMap, HashSet};

use crate::game::filter::{matches_target_filter, FilterContext};
use crate::types::ability::{
    AbilityCost, CastPermissionConstraint, ChooseFromZoneConstraint, Comparator, Effect,
    EffectError, EffectKind, QuantityExpr, ResolutionCastCleanup, ResolutionCastCost,
    ResolutionCastFacePolicy, ResolutionCastSuccessAction, ResolutionMvRejectAction,
    ResolvedAbility, TargetFilter, TargetRef,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, WaitingFor};
use crate::types::identifiers::{ObjectId, TrackedSetId};
use crate::types::player::PlayerId;
use crate::types::resolution::ResolutionFrame;
use crate::types::zones::Zone;

pub(crate) fn cast_copy_spell_cast_ledger_error(
    error: crate::types::resolved_commands::ResolvedLedgerEditReplayInvariantError,
) -> String {
    format!("failed to record cast copy: {error}")
}

/// CR 202.3d + CR 707.12: Translate an active upper-bound `TotalManaValue`
/// budget into a per-face `CastPermissionConstraint::ManaValue`. Preserves
/// `Comparator::LT` strictly (without clamping `value - 1` to `0`) so `LT 0`
/// or negative remaining budgets reject even 0-MV spells.
fn face_constraint_from_budget(
    constraint: Option<&ChooseFromZoneConstraint>,
) -> Option<CastPermissionConstraint> {
    match constraint? {
        ChooseFromZoneConstraint::TotalManaValue {
            comparator: comparator @ (Comparator::LE | Comparator::LT),
            value,
        } => Some(CastPermissionConstraint::ManaValue {
            comparator: *comparator,
            value: QuantityExpr::Fixed { value: *value },
        }),
        ChooseFromZoneConstraint::TotalManaValue {
            comparator: Comparator::GE | Comparator::GT | Comparator::EQ | Comparator::NE,
            ..
        }
        | ChooseFromZoneConstraint::DistinctCardTypes { .. }
        | ChooseFromZoneConstraint::SharesQualities { .. }
        | ChooseFromZoneConstraint::MatchEachFilter { .. } => None,
    }
}

/// CR 202.3d + CR 608.2g + CR 707.12: Deduct a committed copy's cast mana
/// value from an upper-bound `TotalManaValue` budget without clamping at `0`
/// so `LT` and `LE` remain exact if the budget is exhausted or exceeded.
pub(crate) fn deduct_total_mv_budget(
    constraint: &mut Option<ChooseFromZoneConstraint>,
    cast_mv: u32,
) {
    if let Some(ChooseFromZoneConstraint::TotalManaValue {
        comparator: Comparator::LE | Comparator::LT,
        value,
    }) = constraint
    {
        *value = value.saturating_sub(i32::try_from(cast_mv).unwrap_or(i32::MAX));
    }
}

/// Walk a parked continuation chain and deduct `cast_mv` ONLY from a parked
/// `Effect::CastCopyOfCard` resume node whose provenance matches
/// `(cleanup_source_id, player)` and `target == TargetFilter::None` (never
/// an unstarted `TrackedSet` iteration, another player's `player_scope`
/// frame, or a different source's `CastCopyOfCard`).
pub(crate) fn deduct_total_mv_budget_in_chain(
    chain: &mut ResolvedAbility,
    cleanup_source_id: ObjectId,
    player: crate::types::player::PlayerId,
    cast_mv: u32,
) {
    let mut cursor = Some(chain);
    while let Some(node) = cursor {
        if node.source_id == cleanup_source_id && node.controller == player {
            if let Effect::CastCopyOfCard {
                target: TargetFilter::None,
                constraint,
                ..
            } = &mut node.effect
            {
                deduct_total_mv_budget(constraint, cast_mv);
                return;
            }
        }
        cursor = node.sub_ability.as_deref_mut();
    }
}

/// CR 707.12: Cast a copy of a card/object. The copy is created from the
/// source object's copiable values and put onto the stack as part of casting.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (target_filter, cost, constraint) = match &ability.effect {
        Effect::CastCopyOfCard {
            target,
            cost,
            constraint,
            ..
        } => (target, cost, constraint),
        _ => return Err(EffectError::MissingParam("CastCopyOfCard".to_string())),
    };

    // CR 800.4b + CR 800.4d: a player who left the game while choosing the copies, or while
    // casting one of them, casts no further copies, and no further copies are created for them.
    // The copies they already owned left the game with them (CR 800.4a). The completion names
    // the card that v0.149.0 offered them. Only `ReplayPlayer` reads it; no viewer receives it.
    if !crate::game::players::is_alive(state, ability.controller) {
        let card = tracked_cards_to_copy(state, ability, target_filter)
            .into_iter()
            .find(|card| origin_permitted_a_copy(state, *card, ability.controller))
            .and_then(|card| state.capture_event_object_snapshot(card));
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::CastCopyOfCard,
            source_id: ability.source_id,
            subject: card.map(Box::new),
        });
        return Ok(());
    }

    let mut source_ids: Vec<ObjectId> = ability
        .targets
        .iter()
        .filter_map(|target| match target {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
        .collect();
    // The ability's own object occurrences, aligned with `source_ids` while
    // the sources are its targets (empty for a tracked-set population).
    let mut source_positions: Vec<usize> = ability
        .targets
        .iter()
        .enumerate()
        .filter(|(_, target)| matches!(target, TargetRef::Object(_)))
        .map(|(position, _)| position)
        .collect();

    if target_filter.references_exiled_by_source() {
        // CR 707.12: "copy each card exiled with …" makes every copy now, in exile. The player
        // then casts any number of them in any order (CR 707.12a), and each that isn't cast
        // ceases to exist (CR 704.5e). A card that an earlier instruction exiled (Arcane
        // Bombardment) is one of the linked cards, not the only one to copy.
        source_positions.clear();
        source_ids =
            super::copy_spell::copy_linked_exiled_cards(state, ability, target_filter, events)?;
        source_ids.retain(|id| copy_castable_from_original_zone(state, *id, ability.controller));
        if !source_ids.is_empty() {
            offer_copies(state, ability, source_ids);
            return Ok(());
        }
    } else if source_ids.is_empty() {
        source_positions.clear();
        source_ids = tracked_cards_to_copy(state, ability, target_filter);
        source_ids.retain(|id| copy_castable_from_original_zone(state, *id, ability.controller));

        if !source_ids.is_empty() {
            offer_copies(state, ability, source_ids);
            return Ok(());
        }
    }

    if source_ids.is_empty() {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::CastCopyOfCard,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    let mut current_constraint = constraint.clone();
    for (index, source_id) in source_ids.iter().copied().enumerate() {
        if !copy_castable_from_original_zone(state, source_id, ability.controller) {
            continue;
        }
        let copy_id = if is_uncast_card_copy(state, source_id) {
            source_id
        } else {
            synthesize_card_copy_for_cast(state, source_id, ability.controller)
                .map_err(EffectError::InvalidParam)?
        };

        let face_constraint = face_constraint_from_budget(current_constraint.as_ref());
        let face_policy = ResolutionCastFacePolicy::new(
            TargetFilter::Any,
            ability.source_id,
            ability.controller,
            face_constraint,
        );
        let cleanup = ResolutionCastCleanup {
            source_id: ability.source_id,
            offer_id: None,
            face_policy: face_policy.clone(),
            exiled_misses: Vec::new(),
            reject_action: ResolutionMvRejectAction::RemainExiled,
            success_action: ResolutionCastSuccessAction::BottomMisses,
            delayed_trigger_receipts: Vec::new(),
            indicated_action: None,
        };
        let resolution_cost = if cost.is_without_paying_mana() {
            ResolutionCastCost::Free
        } else {
            ResolutionCastCost::Alternative {
                cost: AbilityCost::Mana { cost: cost.clone() },
            }
        };
        let request = crate::game::casting::ResolutionCastRequest {
            face_policy,
            cast_transformed: false,
            cleanup,
            graveyard_replacement: None,
            enters_with_modifications: Default::default(),
            cost: resolution_cost,
        };

        // CR 707.12 + CR 608.2g + CR 601.2a-i + CR 118.9d: Cast each card copy
        // through the single resolution-election authority so targets, split
        // faces, X=0, mandatory additional costs, and cost modifiers are
        // enforced identically to every other during-resolution spell cast.
        match crate::game::casting::initiate_resolution_election(
            state,
            ability.controller,
            copy_id,
            request,
            events,
        ) {
            Err(crate::game::engine::EngineError::ActionNotAllowed(_)) => {
                // CR 601.2e + CR 704.5e + CR 707.12: If a copy cannot legally
                // be cast (e.g., unpayable alternative cost or casting
                // prohibition), discard any tentative reversal root, cease the
                // ephemeral copy, and continue with the remaining copies.
                if state
                    .spell_cast_reversal
                    .as_ref()
                    .is_some_and(|root| root.object_id == copy_id)
                {
                    state.spell_cast_reversal = None;
                }
                crate::game::effects::prepare::cease_ephemeral_uncast_copy(state, copy_id);
                continue;
            }
            Err(err) => {
                if state
                    .spell_cast_reversal
                    .as_ref()
                    .is_some_and(|root| root.object_id == copy_id)
                {
                    state.spell_cast_reversal = None;
                }
                crate::game::effects::prepare::cease_ephemeral_uncast_copy(state, copy_id);
                return Err(EffectError::InvalidParam(err.to_string()));
            }
            Ok(crate::game::casting::ResolutionElectionInitiation::Cast(
                crate::game::casting::ResolutionCastInitiation::Rejected(_cleanup),
            )) => {
                // CR 704.5e + CR 707.12: An uncast ephemeral copy ceases to
                // exist and consumes none of the remaining total-MV budget.
                crate::game::effects::prepare::cease_ephemeral_uncast_copy(state, copy_id);
                continue;
            }
            Ok(crate::game::casting::ResolutionElectionInitiation::Cast(
                crate::game::casting::ResolutionCastInitiation::WaitingFor(waiting),
            )) if matches!(*waiting, WaitingFor::Priority { .. }) => {
                // CR 202.3d + CR 608.2g: Synchronous commit onto the stack.
                // Gate deduction on `Zone::Stack` so a synchronous rejection
                // returning `Priority` after ceasing the copy never deducts.
                if let Some(cast_mv) = state
                    .objects
                    .get(&copy_id)
                    .filter(|obj| obj.zone == Zone::Stack)
                    .map(crate::game::game_object::GameObject::spell_mana_value)
                {
                    deduct_total_mv_budget(&mut current_constraint, cast_mv);
                }
                continue;
            }
            Ok(crate::game::casting::ResolutionElectionInitiation::Cast(
                crate::game::casting::ResolutionCastInitiation::WaitingFor(waiting),
            )) => {
                let mut resume = ability.clone();
                resume.effect = Effect::CastCopyOfCard {
                    target: TargetFilter::None,
                    cost: cost.clone(),
                    count: None,
                    constraint: current_constraint,
                };
                resume.sub_ability = None;
                // The rest of this iteration only (see the choice resume above).
                resume.repeat_for = None;
                if index + 1 < source_ids.len() {
                    if source_positions.len() == source_ids.len() {
                        // The remaining sources are this ability's own target
                        // occurrences: project them, pins included.
                        resume.project_target_occurrences(&source_positions[index + 1..]);
                    } else {
                        // A tracked-set population: fresh, unpinned.
                        resume.set_unpinned_targets(
                            source_ids[index + 1..]
                                .iter()
                                .copied()
                                .map(TargetRef::Object)
                                .collect(),
                        );
                    }
                } else {
                    resume.clear_targets();
                }
                super::append_to_pending_continuation(state, Some(Box::new(resume)));
                state.set_waiting_for(*waiting);
                return Ok(());
            }
            Ok(crate::game::casting::ResolutionElectionInitiation::PlayLandFace { .. }) => {
                crate::game::effects::prepare::cease_ephemeral_uncast_copy(state, copy_id);
                return Err(EffectError::InvalidParam(
                    "CastCopyOfCard cannot elect a land face".to_string(),
                ));
            }
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::CastCopyOfCard,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

/// CR 707.12a: ask which of the `copies` to cast, in the order in which the player names them.
/// The rest of the instruction, casting the chosen ones, waits for the answer.
fn offer_copies(state: &mut GameState, ability: &ResolvedAbility, copies: Vec<ObjectId>) {
    let Effect::CastCopyOfCard {
        cost,
        count,
        constraint,
        ..
    } = &ability.effect
    else {
        return;
    };
    // CR 707.12a: "you may cast UP TO N of the copies" caps how many of
    // the copies may be cast. `count: None` means every copy may be cast.
    // The choice is always `up_to` (the player chooses individually whether to
    // cast each copy), so the cap is the upper bound `min(N, available)`.
    let cap = count
        .as_ref()
        .map(|expr| {
            crate::game::quantity::resolve_quantity_with_targets(state, expr, ability).max(0)
                as usize
        })
        .unwrap_or(copies.len());
    let choose = cap.min(copies.len());
    let mut resume = ability.clone();
    resume.effect = Effect::CastCopyOfCard {
        target: TargetFilter::None,
        cost: cost.clone(),
        // The count cap is consumed by this choice, while an active
        // `TotalManaValue` budget stays threaded into the resumed cast
        // loop to bound split-card face election and deduct per commit
        // (CR 202.3d + CR 709.3c).
        count: None,
        constraint: constraint.clone(),
    };
    resume.sub_ability = None;
    // CR 707.12a: under a "copy that card N times" loop the
    // `repeat_for` driver owns the iterations; this resume is the rest
    // of the CURRENT iteration and must not re-enter the loop.
    resume.repeat_for = None;
    super::append_to_pending_continuation(state, Some(Box::new(resume)));
    state.set_waiting_for(WaitingFor::ChooseFromZoneChoice {
        prior_choices: Default::default(),
        player: ability.controller,
        cards: copies,
        count: choose,
        up_to: true,
        constraint: constraint.clone(),
        source_id: ability.source_id,
        reciprocal_role: None,
    });
}

/// Whether `node` is the rest of a `CastCopyOfCard` that already has its cards (see
/// [`offer_copies`]): it casts the copies that `player` names, or the ones it holds.
fn casts_copies_of_found_cards(node: &ResolvedAbility, player: PlayerId) -> bool {
    node.controller == player
        && matches!(
            node.effect,
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                ..
            }
        )
}

/// CR 707.12 + CR 800.4a: make the copies that are still owed of cards the `leaving` players own,
/// before those cards leave the game. "Copy that card. You may cast the copy" makes the copy
/// before its controller is asked, and the copy is theirs, so it stays in the game. The engine
/// makes each copy only when it is cast. Nothing but its owner's departure can take the card away
/// in between, so this is the one place where that shows. It covers:
///
/// - the cards offered at the open choice (Flawless Forgery),
/// - the chosen ones that wait while an earlier copy is being cast (Spelltwine),
/// - the repetitions of "copy that card three times" still to come (Mnemonic Deluge). All of
///   those copies already exist, so they are offered together (CR 707.12a).
///
/// An instruction that has not copied anything yet is left alone: its card is gone. Nothing is
/// copied for a player who leaves too (CR 800.4d). Returns whether it made a copy.
pub(crate) fn copy_cards_of_leaving_players(
    state: &mut GameState,
    leaving: &HashSet<PlayerId>,
) -> bool {
    let leaves = |state: &GameState, card: ObjectId| {
        !is_uncast_card_copy(state, card)
            && state
                .objects
                .get(&card)
                .is_some_and(|object| leaving.contains(&object.owner))
    };
    // Each player who still casts copies, with the leaving cards they are to be made of.
    let mut owed: Vec<(PlayerId, ObjectId)> = Vec::new();
    let mut offers_copies = false;
    if let WaitingFor::ChooseFromZoneChoice { player, cards, .. } = &state.waiting_for {
        offers_copies = state
            .active_ability_continuation()
            .is_some_and(|pending| casts_copies_of_found_cards(&pending.chain, *player));
        if offers_copies {
            owed.extend(cards.iter().map(|card| (*player, *card)));
        }
    }
    let mut repetitions: Vec<(usize, PlayerId, Vec<ObjectId>)> = Vec::new();
    for (index, frame) in state.resolution_stack.iter().enumerate() {
        match frame {
            ResolutionFrame::AbilityContinuation(frame) => {
                let nodes = std::iter::successors(Some(frame.pending.chain.as_ref()), |node| {
                    node.sub_ability.as_deref()
                });
                for node in nodes.filter(|node| casts_copies_of_found_cards(node, node.controller))
                {
                    owed.extend(node.targets.iter().filter_map(|target| match target {
                        TargetRef::Object(card) => Some((node.controller, *card)),
                        TargetRef::Player(_) => None,
                    }));
                }
            }
            ResolutionFrame::RepeatFor(frame) => {
                let Effect::CastCopyOfCard { target, .. } = &frame.ability.effect else {
                    continue;
                };
                let player = frame.ability.controller;
                let cards = tracked_cards_to_copy(state, &frame.ability, target);
                if !leaving.contains(&player) && cards.iter().any(|card| leaves(state, *card)) {
                    let times = frame.total_iterations.saturating_sub(frame.next_iteration);
                    repetitions.push((index, player, cards.repeat(times)));
                }
            }
            _ => {}
        }
    }

    let mut copies: HashMap<(PlayerId, ObjectId), ObjectId> = HashMap::new();
    for (player, card) in owed {
        if leaving.contains(&player) || copies.contains_key(&(player, card)) || !leaves(state, card)
        {
            continue;
        }
        if let Ok(copy) = synthesize_card_copy_for_cast(state, card, player) {
            copies.insert((player, card), copy);
        }
    }
    if !copies.is_empty() {
        if offers_copies {
            state.edit_waiting_for(|waiting| {
                if let WaitingFor::ChooseFromZoneChoice { player, cards, .. } = waiting {
                    for card in cards {
                        *card = copies.get(&(*player, *card)).copied().unwrap_or(*card);
                    }
                }
            });
        }
        for ability in state.resolution_stack.paused_abilities_mut() {
            let mut next = Some(ability);
            while let Some(node) = next {
                if casts_copies_of_found_cards(node, node.controller) {
                    for index in 0..node.targets.len() {
                        let TargetRef::Object(card) = node.targets[index] else {
                            continue;
                        };
                        if let Some(copy) = copies.get(&(node.controller, card)) {
                            node.set_target_at(index, TargetRef::Object(*copy), None);
                        }
                    }
                }
                next = node.sub_ability.as_deref_mut();
            }
        }
    }

    let mut made = !copies.is_empty();
    for (index, player, cards) in repetitions {
        let copies: Vec<_> = cards
            .into_iter()
            .filter_map(|card| synthesize_card_copy_for_cast(state, card, player).ok())
            .collect();
        made |= !copies.is_empty();
        let id = super::publish_new_tracked_set(state, copies, None);
        if let Some(frame) = state.resolution_stack.repeat_for_at_mut(index) {
            if let Effect::CastCopyOfCard { target, .. } = &mut frame.ability.effect {
                *target = TargetFilter::TrackedSet { id };
            }
            frame.total_iterations = frame.next_iteration + 1;
        }
    }
    made
}

/// CR 707.12: whether `id` is a copy of a card that waits in exile to be cast, rather than a
/// card to copy. The copy of a prepared permanent's spell (CR 723.3c) stays in exile and is cast
/// by its own action.
fn is_uncast_card_copy(state: &GameState, id: ObjectId) -> bool {
    state.objects.get(&id).is_some_and(|object| {
        object.is_copy
            && object.zone == Zone::Exile
            && object.copied_from_zone.is_some()
            && object.prepared_copy_source.is_none()
    })
}

/// CR 707.12 + CR 601.3 + CR 113.6f + CR 202.3d + CR 709.3a: Initial offer
/// admission for `CastCopyOfCard`. Checks only the original zone's cast-origin
/// restrictions (Haakon, Stromgald Scourge) and that at least one castable
/// spell face exists (excluding lands and off-graveyard aftermath halves).
/// Target legality and additional-cost affordability are deferred to
/// `casting::initiate_resolution_election` when each copy's turn arrives so an
/// earlier copy placed onto the stack can be a legal target for a later copy
/// (CR 608.2g).
fn copy_castable_from_original_zone(
    state: &GameState,
    source_id: ObjectId,
    caster: crate::types::player::PlayerId,
) -> bool {
    let Some(source) = state.objects.get(&source_id) else {
        return true;
    };
    let origin = crate::game::game_object::CastOrigin::effective(source);
    if !crate::game::restrictions::restrictions_permit_cast_origin(
        &source.casting_restrictions,
        caster,
        Some(origin),
    ) {
        return false;
    }
    !crate::game::casting::resolution_spell_face_mana_values(state, source_id).is_empty()
}

/// CR 608.2c: the cards that an earlier instruction tracked for `ability` to copy, if its filter
/// reads a tracked set and it holds no card itself.
fn tracked_cards_to_copy(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
) -> Vec<ObjectId> {
    let holds_a_card = ability
        .targets
        .iter()
        .any(|target| matches!(target, TargetRef::Object(_)));
    if holds_a_card || !references_tracked_set(target_filter) {
        return Vec::new();
    }
    let ctx = FilterContext::from_ability(ability);
    // CR 608.2c: Resolve the tracked-set sentinel from the resolving effect's
    // last known context before collecting the affected objects.
    let effective_filter =
        crate::game::targeting::resolve_tracked_set_sentinel(state, target_filter.clone());
    // CR 731.3c: the members, then the components this reader finds (D2, D7, D4).
    let binding = tracked_set_binding_from_filter(&effective_filter)
        .or_else(|| crate::game::targeting::latest_tracked_set_id(state).map(|id| (id, None)));
    binding
        .map(|(id, caused_by)| {
            crate::game::merge::tracked_set_found_objects(
                state,
                id,
                Some(ability),
                caused_by.as_ref(),
            )
        })
        .unwrap_or_default()
        .into_iter()
        .filter(|id| matches_target_filter(state, *id, &effective_filter, &ctx))
        .collect()
}

/// The one check v0.149.0 made on a tracked card before it offered `caster` a copy: whether the
/// card may be cast from where it is (CR 113.6f). It offered a land too. Used only to recognize
/// such an offer in an older recording; `copy_castable_from_original_zone` is today's check.
fn origin_permitted_a_copy(
    state: &GameState,
    card: ObjectId,
    caster: crate::types::player::PlayerId,
) -> bool {
    state.objects.get(&card).is_none_or(|card| {
        crate::game::restrictions::restrictions_permit_cast_origin(
            &card.casting_restrictions,
            caster,
            Some(crate::game::game_object::CastOrigin::of(card)),
        )
    })
}

/// Whether an instruction to cast a copy found a card for a player who had left the game. No
/// other `CastCopyOfCard` completion has a subject.
pub(crate) fn departed_player_had_card_to_copy(events: &[GameEvent]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::CastCopyOfCard,
                subject: Some(_),
                ..
            }
        )
    })
}

fn references_tracked_set(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::TrackedSet { .. } | TargetFilter::TrackedSetFiltered { .. } => true,
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().any(references_tracked_set)
        }
        TargetFilter::Not { filter } => references_tracked_set(filter),
        _ => false,
    }
}

/// CR 608.2c: the tracked set a (possibly composed) filter reads, with that
/// node's `caused_by` (D4).
fn tracked_set_binding_from_filter(
    filter: &TargetFilter,
) -> Option<(TrackedSetId, Option<crate::types::ability::ThisWayCause>)> {
    match filter {
        TargetFilter::TrackedSet { id } => Some((*id, None)),
        TargetFilter::TrackedSetFiltered { id, caused_by, .. } => Some((*id, *caused_by)),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().find_map(tracked_set_binding_from_filter)
        }
        TargetFilter::Not { filter } => tracked_set_binding_from_filter(filter),
        _ => None,
    }
}

/// CR 707.2 + CR 707.12 + CR 709.3c: Synthesize an ephemeral copy of
/// `source_id` physically in `Zone::Exile` for `casting::initiate_resolution_election`,
/// preserving printed characteristics (including `back_face` and characteristic
/// `replacement_definitions`) and recording its logical cast origin in
/// `copied_from_zone`. Also makes the copy that a separate instruction casts
/// (`copy_spell::copy_exiled_card`).
pub(super) fn synthesize_card_copy_for_cast(
    state: &mut GameState,
    source_id: ObjectId,
    controller: crate::types::player::PlayerId,
) -> Result<ObjectId, String> {
    let (source, origin) = {
        let Some(source) = state.objects.get(&source_id) else {
            return Err(format!("copy source {source_id:?} not found"));
        };
        (
            source.clone(),
            crate::game::game_object::CastOrigin::of(source),
        )
    };
    crate::game::ledger::validate_spell_cast_recording(state, controller)
        .map_err(cast_copy_spell_cast_ledger_error)?;

    let copy_id = ObjectId(state.next_object_id);
    state.next_object_id += 1;

    let mut copy = source;
    copy.id = copy_id;
    // allow-raw-zone: ephemeral copy birth in exile before resolution casting (CR 707.12).
    copy.zone = Zone::Exile;
    copy.controller = controller;
    copy.owner = controller;
    // CR 707.2: Strip non-copiable state (stickers, counters, status, cast
    // stamps, resolution-installed replacement riders, commander status) while
    // keeping printed `replacement_definitions` and `back_face` (CR 709.3c).
    crate::game::effects::prepare::strip_non_copiable_state(&mut copy);
    // CR 707.12a + CR 111.13 + CR 707.10f: A card copy is not a token until a
    // permanent spell copy resolves onto the battlefield.
    copy.is_token = false;
    copy.token_art = None;
    copy.is_copy = true;
    copy.prepared = None;
    copy.prepared_copy_source = None;
    copy.copied_from_zone = Some(origin);
    copy.casting_permissions.clear();
    crate::game::zones::resolve_and_apply_copy_creation(state, copy);
    Ok(copy_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, ControllerRef, FilterProp, TypedFilter,
    };
    use crate::types::card::{CardFace, LayoutKind};
    use crate::types::card_type::{CardType, CoreType, Supertype};
    use crate::types::format::FormatConfig;
    use crate::types::game_state::{StackEntry, StackEntryKind};
    use crate::types::identifiers::{CardId, TrackedSetId};
    use crate::types::mana::{ManaCost, ManaCostShard};
    use crate::types::player::PlayerId;

    fn add_exiled_spell_card(state: &mut GameState, name: &str) -> ObjectId {
        let owner = PlayerId(0);
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            name.to_string(),
            Zone::Exile,
        );
        let obj = state.objects.get_mut(&id).expect("created object exists");
        obj.card_types.core_types.push(CoreType::Instant);
        obj.abilities = Arc::new(vec![AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        )]);
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn add_printed_card_in_zone(
        state: &mut GameState,
        owner: PlayerId,
        zone: Zone,
        name: &str,
        supertypes: Vec<Supertype>,
        core_types: Vec<CoreType>,
        subtypes: Vec<&str>,
        mana_cost: ManaCost,
        oracle_text: &str,
    ) -> ObjectId {
        add_printed_card_in_zone_with_keywords(
            state,
            owner,
            zone,
            name,
            supertypes,
            core_types,
            subtypes,
            mana_cost,
            &[],
            oracle_text,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn add_printed_card_in_zone_with_keywords(
        state: &mut GameState,
        owner: PlayerId,
        zone: Zone,
        name: &str,
        supertypes: Vec<Supertype>,
        core_types: Vec<CoreType>,
        subtypes: Vec<&str>,
        mana_cost: ManaCost,
        keyword_names: &[&str],
        oracle_text: &str,
    ) -> ObjectId {
        let kw_strs: Vec<String> = keyword_names.iter().map(|k| (*k).to_string()).collect();
        let type_strs: Vec<String> = core_types.iter().map(|t| format!("{t:?}")).collect();
        let sub_strs: Vec<String> = subtypes.iter().map(|s| (*s).to_string()).collect();
        let parsed = crate::parser::oracle::parse_oracle_text(
            oracle_text,
            name,
            &kw_strs,
            &type_strs,
            &sub_strs,
        );
        let mut keywords: Vec<crate::types::keywords::Keyword> = kw_strs
            .iter()
            .filter_map(|s| {
                let kw: crate::types::keywords::Keyword = s.parse().unwrap();
                (!matches!(kw, crate::types::keywords::Keyword::Unknown(_))).then_some(kw)
            })
            .collect();
        crate::database::synthesis::merge_extracted_keywords(
            &mut keywords,
            parsed.extracted_keywords,
        );
        let face = CardFace {
            name: name.to_string(),
            mana_cost,
            card_type: CardType {
                supertypes,
                core_types,
                subtypes: sub_strs,
            },
            oracle_text: Some(oracle_text.to_string()),
            keywords,
            abilities: parsed.abilities,
            triggers: parsed.triggers,
            static_abilities: parsed.statics,
            replacements: parsed.replacements,
            additional_cost: parsed.additional_cost,
            casting_restrictions: parsed.casting_restrictions,
            ..Default::default()
        };
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            name.to_string(),
            zone,
        );
        crate::game::printed_cards::apply_card_face_to_object(
            state.objects.get_mut(&id).expect("just created"),
            &face,
        );
        id
    }

    fn add_fire_ice_in_zone(state: &mut GameState, owner: PlayerId, zone: Zone) -> ObjectId {
        let fire_text = "Fire deals 2 damage divided as you choose among one or two targets.";
        let ice_text = "Tap target permanent.\nDraw a card.";
        let fire_parsed = crate::parser::oracle::parse_oracle_text(
            fire_text,
            "Fire",
            &[],
            &["Instant".to_string()],
            &[],
        );
        let ice_parsed = crate::parser::oracle::parse_oracle_text(
            ice_text,
            "Ice",
            &[],
            &["Instant".to_string()],
            &[],
        );
        let fire_face = CardFace {
            name: "Fire".to_string(),
            mana_cost: ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Red],
            },
            card_type: CardType {
                core_types: vec![CoreType::Instant],
                ..Default::default()
            },
            oracle_text: Some(fire_text.to_string()),
            keywords: fire_parsed.extracted_keywords,
            abilities: fire_parsed.abilities,
            triggers: fire_parsed.triggers,
            static_abilities: fire_parsed.statics,
            replacements: fire_parsed.replacements,
            ..Default::default()
        };
        let ice_face = CardFace {
            name: "Ice".to_string(),
            mana_cost: ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Blue],
            },
            card_type: CardType {
                core_types: vec![CoreType::Instant],
                ..Default::default()
            },
            oracle_text: Some(ice_text.to_string()),
            keywords: ice_parsed.extracted_keywords,
            abilities: ice_parsed.abilities,
            triggers: ice_parsed.triggers,
            static_abilities: ice_parsed.statics,
            replacements: ice_parsed.replacements,
            ..Default::default()
        };
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            "Fire".to_string(),
            zone,
        );
        {
            let obj = state.objects.get_mut(&id).expect("just created");
            crate::game::printed_cards::apply_card_face_to_object(obj, &fire_face);
            let mut back = crate::game::game_object::BackFaceData::default();
            crate::game::printed_cards::apply_card_face_to_back_face(&mut back, &ice_face);
            back.layout_kind = Some(LayoutKind::Split);
            obj.back_face = Some(back);
        }
        id
    }

    #[test]
    fn cast_copy_of_card_stamps_a_fresh_cast_occurrence() {
        let mut state = GameState::new_two_player(7);
        let source_id = add_exiled_spell_card(&mut state, "Fresh Copy");
        let inherited = crate::types::game_state::CastOccurrence {
            caster: PlayerId(1),
            turn_journal_index: 19,
        };
        state.objects.get_mut(&source_id).unwrap().cast_occurrence = Some(inherited);
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(source_id)],
            ObjectId(99),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("the card copy is cast");
        let copy_id = state.stack.back().expect("copy on stack").id;
        let expected = crate::types::game_state::CastOccurrence {
            caster: PlayerId(0),
            turn_journal_index: 0,
        };

        assert_eq!(state.objects[&source_id].cast_occurrence, Some(inherited));
        assert_eq!(state.objects[&copy_id].cast_occurrence, Some(expected));
        assert_eq!(
            state
                .stack
                .back()
                .and_then(StackEntry::ability)
                .and_then(|ability| ability.cast_occurrence),
            Some(expected)
        );
        assert_eq!(state.spells_cast_this_turn_by_player[&PlayerId(0)].len(), 1);
        assert_eq!(
            state.spells_cast_this_turn_by_player[&PlayerId(0)][0].spell_object_id,
            Some(copy_id)
        );
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::SpellCast { object_id, .. } if *object_id == copy_id
        )));
    }

    #[test]
    fn spell_cast_writer_error_mappings_are_explicit_and_non_panicking_for_card_copy() {
        use crate::types::resolved_commands::{ResolvedLedgerEdit, ResolvedRulesCommand};

        let mut state = GameState::new_two_player(7);
        state.waiting_for = WaitingFor::ResolveAllReady { epoch: 41 };
        let source_id = add_exiled_spell_card(&mut state, "Overflow Copy");
        let copy_id = ObjectId(state.next_object_id);
        state.spells_cast_this_game.insert(PlayerId(0), u32::MAX);
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(source_id)],
            ObjectId(99),
            PlayerId(0),
        );
        let source_before = serde_json::to_value(&state.objects[&source_id]).unwrap();
        let stack_before = state.stack.clone();
        let next_object_id_before = state.next_object_id;
        let journal_len_before = state.resolved_rules_journal.entries().len();
        let mut events = Vec::new();

        let error = resolve(&mut state, &ability, &mut events)
            .expect_err("the real cast-copy writer must propagate ledger overflow");
        assert!(matches!(
            error,
            EffectError::InvalidParam(ref message)
                if message == "failed to record cast copy: resolved ledger command overflows a counter"
        ));
        assert_eq!(
            serde_json::to_value(&state.objects[&source_id]).unwrap(),
            source_before
        );
        assert!(!state.objects.contains_key(&copy_id));
        assert_eq!(state.stack, stack_before);
        assert_eq!(state.next_object_id, next_object_id_before);
        assert!(events.is_empty());
        assert!(state.spells_cast_this_turn_by_player.is_empty());
        assert_eq!(
            state.resolved_rules_journal.entries().len(),
            journal_len_before
        );
        assert!(!state.resolved_rules_journal.entries().iter().any(|entry| {
            matches!(
                entry.command.as_ref(),
                Some(ResolvedRulesCommand::LedgerEdit(command))
                    if matches!(command.edit, ResolvedLedgerEdit::SpellCast { .. })
            )
        }));
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ResolveAllReady { epoch: 41 }
        ));
    }

    #[test]
    fn explicit_target_casts_a_stack_copy_without_moving_source_card() {
        let mut state = GameState::new_two_player(7);
        let source_id = add_exiled_spell_card(&mut state, "Opt");
        let source_card_id = state
            .objects
            .get(&source_id)
            .expect("source exists")
            .card_id;
        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(source_id)],
            ObjectId(99),
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).expect("cast copy resolves");

        assert_eq!(
            state.objects.get(&source_id).expect("source exists").zone,
            Zone::Exile
        );
        assert_eq!(state.stack.len(), 1);
        let copy_id = state.stack.back().expect("copy on stack").id;
        let copy = state.objects.get(&copy_id).expect("copy object exists");
        assert_eq!(copy.zone, Zone::Stack);
        assert!(!copy.is_token);
        assert_eq!(copy.owner, PlayerId(0));
        assert_eq!(copy.controller, PlayerId(0));
        assert!(matches!(
            state.stack.back().expect("copy on stack").kind,
            StackEntryKind::Spell { card_id, .. } if card_id == source_card_id
        ));
        assert!(events.iter().any(|event| {
            matches!(event, GameEvent::SpellCast { object_id, .. } if *object_id == copy_id)
        }));
    }

    /// CR 707.12 (issue #5943): the copy is cast, but pays its OWN (zero)
    /// costs — the source object's cast-payment record must not carry over.
    #[test]
    fn cast_copy_resets_cast_payment_stamps() {
        let mut state = GameState::new_two_player(7);
        let source_id = add_exiled_spell_card(&mut state, "Opt");
        {
            let lki = state.objects[&source_id].snapshot_for_mana_spent();
            let obj = state.objects.get_mut(&source_id).unwrap();
            obj.mana_spent_to_cast = true;
            obj.colors_spent_to_cast
                .add(crate::types::mana::ManaColor::White, 2);
            obj.mana_spent_to_cast_amount = 2;
            obj.phyrexian_life_paid = 1;
            obj.mana_spent_source_snapshots
                .push(crate::types::game_state::ManaSpentSourceSnapshot { source_id, lki });
        }
        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(source_id)],
            ObjectId(99),
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).expect("cast copy resolves");

        let copy_id = state.stack.back().expect("copy on stack").id;
        assert_ne!(copy_id, source_id, "the copy is a distinct object");
        let copy = state.objects.get(&copy_id).expect("copy object exists");
        assert!(!copy.mana_spent_to_cast, "copy: bool must be default");
        assert!(
            copy.colors_spent_to_cast.is_empty(),
            "copy: per-color tally must be default (spend-color riders must not re-fire)"
        );
        assert_eq!(
            copy.mana_spent_to_cast_amount, 0,
            "copy: amount must be default"
        );
        assert_eq!(
            copy.phyrexian_life_paid, 0,
            "copy: Phyrexian life-payment count must be default"
        );
        assert!(
            copy.mana_spent_source_snapshots.is_empty(),
            "copy: payment-source snapshots must be default"
        );
        // Reach-guard: the SOURCE keeps its payment record.
        assert_eq!(
            state.objects[&source_id].mana_spent_to_cast_amount, 2,
            "source keeps its own payment record"
        );
        assert_eq!(
            state.objects[&source_id].phyrexian_life_paid, 1,
            "source keeps its own Phyrexian life-payment record"
        );
    }

    #[test]
    fn tracked_set_opens_up_to_choice_for_copies_to_cast() {
        let mut state = GameState::new_two_player(7);
        let first = add_exiled_spell_card(&mut state, "Opt");
        let second = add_exiled_spell_card(&mut state, "Consider");
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![first, second]);
        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            Vec::new(),
            ObjectId(99),
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).expect("choice opens");

        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice {
                player,
                cards,
                count,
                up_to,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 2);
                assert!(*up_to);
                assert_eq!(cards, &vec![first, second]);
            }
            other => panic!("expected ChooseFromZoneChoice, got {other:?}"),
        }
        assert!(state.active_ability_continuation().is_some());
        assert!(events.is_empty());
    }

    #[test]
    fn tracked_set_choice_uses_resolved_filter_id_not_latest_set() {
        let mut state = GameState::new_two_player(7);
        let first = add_exiled_spell_card(&mut state, "Opt");
        let latest = add_exiled_spell_card(&mut state, "Consider");
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![first]);
        state
            .tracked_object_sets
            .insert(TrackedSetId(2), vec![latest]);
        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(1),
                },
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            Vec::new(),
            ObjectId(99),
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).expect("choice opens");

        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert_eq!(cards, &vec![first]);
            }
            other => panic!("expected ChooseFromZoneChoice, got {other:?}"),
        }
        assert!(events.is_empty());
    }

    #[test]
    fn cast_copy_uses_spell_ability_when_non_spell_ability_is_first() {
        let mut state = GameState::new_two_player(7);
        let source_id = add_exiled_spell_card(&mut state, "Divination");
        let source = state
            .objects
            .get_mut(&source_id)
            .expect("source object exists");
        source.abilities = Arc::new(vec![
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            ),
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 2 },
                    target: TargetFilter::Controller,
                },
            ),
        ]);
        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(source_id)],
            ObjectId(99),
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).expect("cast copy resolves");

        let entry = state.stack.back().expect("copy on stack");
        match &entry.kind {
            StackEntryKind::Spell {
                ability: Some(resolved),
                ..
            } => assert!(matches!(
                resolved.effect,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 2 },
                    ..
                }
            )),
            other => panic!("expected spell with resolved Draw(2) ability, got {other:?}"),
        }
    }

    #[test]
    fn cast_copy_snapshots_printed_keywords_for_spellcast_seams() {
        use crate::types::keywords::Keyword;

        let mut state = GameState::new_two_player(7);
        let source_id = add_exiled_spell_card(&mut state, "Bloodbraid Elf");
        {
            let source = state
                .objects
                .get_mut(&source_id)
                .expect("source object exists");
            source.keywords.push(Keyword::Cascade);
        }
        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(source_id)],
            ObjectId(99),
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).expect("cast copy resolves");

        let copy_id = state.stack.back().expect("copy on stack").id;
        let copy = state.objects.get(&copy_id).expect("copy object exists");
        assert!(
            copy.cast_spell_keywords
                .iter()
                .any(|k| matches!(k, Keyword::Cascade)),
            "cast-copy of a printed-Cascade card must snapshot Cascade so the \
             post-record SpellCast seam can enqueue the trigger"
        );

        let cast_event = events
            .iter()
            .find_map(|event| match event {
                GameEvent::SpellCast { object_id, .. } if *object_id == copy_id => {
                    Some(event.clone())
                }
                _ => None,
            })
            .expect("cast-copy emits a SpellCast event for the copy");
        crate::game::triggers::process_triggers(&mut state, &[cast_event]);

        assert!(
            state.stack.iter().any(|entry| matches!(
                &entry.kind,
                StackEntryKind::TriggeredAbility { ability, .. }
                    if matches!(ability.effect, Effect::Cascade)
            )),
            "a cast copy of a printed-Cascade card should enqueue a Cascade trigger \
             via the SpellCast seam reading the cast-time keyword snapshot"
        );
    }

    /// CR 707.12 + CR 608.3a: A permanent card with an activated ability must
    /// NOT attach that activated ability as `StackEntryKind::Spell.ability` when
    /// cast as a copy.
    #[test]
    fn cast_copy_of_permanent_with_activated_ability_has_no_spell_ability() {
        use crate::types::ability::ManaProduction;
        use crate::types::mana::ManaColor;

        let mut state = GameState::new_two_player(7);
        let source_cid = CardId(state.next_object_id);
        let source_id = create_object(
            &mut state,
            source_cid,
            PlayerId(0),
            "Llanowar Elves".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&source_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.abilities = Arc::new(vec![AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![ManaColor::Green],
                        contribution: crate::types::ability::ManaContribution::Base,
                    },
                    restrictions: Vec::new(),
                    grants: Vec::new(),
                    expiry: None,
                    target: None,
                },
            )]);
        }
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(source_id)],
            ObjectId(99),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("permanent copy casts cleanly");

        let entry = state.stack.back().expect("copy on stack");
        assert!(
            matches!(entry.kind, StackEntryKind::Spell { ability: None, .. }),
            "permanent copy must carry ability: None on the stack, got {:?}",
            entry.kind
        );
    }

    /// CR 303.4a + CR 601.2e + CR 704.5e: An Aura copy rejects cleanly (ceasing
    /// its ephemeral copy) when 0 legal hosts exist, opens `TargetSelection`
    /// with 2 hosts, and commits onto the stack with 1 host.
    #[test]
    fn cast_copy_of_aura_builds_placeholder_and_filters_untargetable_copy() {
        let mut state = GameState::new_two_player(7);
        let aura_id = add_printed_card_in_zone_with_keywords(
            &mut state,
            PlayerId(0),
            Zone::Exile,
            "Pacifism",
            Vec::new(),
            vec![CoreType::Enchantment],
            vec!["Aura"],
            ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::White],
            },
            &["Enchant"],
            "Enchant creature\nEnchanted creature can't attack or block.",
        );

        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(aura_id)],
            ObjectId(99),
            PlayerId(0),
        );

        // 0 creatures on battlefield -> rejected cleanly, ephemeral copy ceases.
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("untargetable Aura rejects cleanly");
        assert!(state.stack.is_empty(), "no Aura copy pushed onto stack");
        assert!(
            !state.objects.values().any(|obj| obj.is_copy),
            "rejected ephemeral Aura copy must cease to exist (CR 704.5e)"
        );

        // 1 creature on battlefield -> auto-targets and commits onto stack.
        let bear1 = add_printed_card_in_zone(
            &mut state,
            PlayerId(0),
            Zone::Battlefield,
            "Grizzly Bears",
            Vec::new(),
            vec![CoreType::Creature],
            vec!["Bear"],
            ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Green],
            },
            "",
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("single-host Aura commits");
        assert_eq!(state.stack.len(), 1);
        assert_eq!(
            state.stack.back().unwrap().ability().unwrap().targets,
            vec![TargetRef::Object(bear1)]
        );

        // 2 creatures on battlefield -> opens WaitingFor::TargetSelection.
        let _bear2 = add_printed_card_in_zone(
            &mut state,
            PlayerId(0),
            Zone::Battlefield,
            "Grizzly Bears",
            Vec::new(),
            vec![CoreType::Creature],
            vec!["Bear"],
            ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Green],
            },
            "",
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("two-host Aura prompts");
        assert!(
            matches!(state.waiting_for, WaitingFor::TargetSelection { .. }),
            "expected TargetSelection with 2 legal hosts, got {:?}",
            state.waiting_for
        );
    }

    /// CR 107.3b + CR 202.3e + CR 601.2b: Casting `{X}` Blaze without paying
    /// its mana cost sets X = 0 via `initiate_resolution_election`, while
    /// text-defined X on verbatim Aether Burst publishes `1 + graveyard count`
    /// (NOT 0).
    #[test]
    fn cast_copy_of_x_spell_stamps_zero_and_threads_constraint() {
        let mut state = GameState::new_two_player(7);
        let blaze_id = add_printed_card_in_zone(
            &mut state,
            PlayerId(0),
            Zone::Exile,
            "Blaze",
            Vec::new(),
            vec![CoreType::Sorcery],
            Vec::new(),
            ManaCost::Cost {
                shards: vec![ManaCostShard::X, ManaCostShard::Red],
                generic: 0,
            },
            "Blaze deals X damage to any target.",
        );
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(blaze_id)],
            ObjectId(99),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("Blaze copy opens TargetSelection");
        match &state.waiting_for {
            WaitingFor::TargetSelection { pending_cast, .. } => {
                assert_eq!(pending_cast.ability.chosen_x, Some(0));
            }
            other => panic!("expected TargetSelection for Blaze copy, got {other:?}"),
        }

        // Verbatim Aether Burst: text-defined announced_x = 1 + graveyard count (2), NOT 0.
        // With zero creatures on the battlefield or in graveyards, "up to X target
        // creatures" (min 0) commits synchronously onto the stack with `chosen_x == Some(2)`.
        let mut ab_state = GameState::new_two_player(7);
        let aether_burst_text = "Return up to X target creatures to their owners' hands, where X is one plus the number of cards named Aether Burst in all graveyards as you cast this spell.";
        let _gy_ab = add_printed_card_in_zone(
            &mut ab_state,
            PlayerId(0),
            Zone::Graveyard,
            "Aether Burst",
            Vec::new(),
            vec![CoreType::Instant],
            Vec::new(),
            ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Blue],
            },
            aether_burst_text,
        );
        let exiled_ab = add_printed_card_in_zone(
            &mut ab_state,
            PlayerId(0),
            Zone::Exile,
            "Aether Burst",
            Vec::new(),
            vec![CoreType::Instant],
            Vec::new(),
            ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Blue],
            },
            aether_burst_text,
        );
        let ab_ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(exiled_ab)],
            ObjectId(99),
            PlayerId(0),
        );
        let mut ab_events = Vec::new();
        resolve(&mut ab_state, &ab_ability, &mut ab_events)
            .expect("Aether Burst copy commits onto stack");
        assert!(
            matches!(ab_state.waiting_for, WaitingFor::Priority { .. }),
            "zero legal targets for 'up to X' Aether Burst must commit synchronously, got {:?}",
            ab_state.waiting_for
        );
        assert_eq!(
            ab_state.stack.len(),
            1,
            "Aether Burst copy must be on stack"
        );
        assert_eq!(
            ab_state
                .stack
                .back()
                .and_then(|entry| entry.ability())
                .and_then(|ability| ability.chosen_x),
            Some(2),
            "Aether Burst must preserve text-defined announced_x = 1 + 1 graveyard copy"
        );

        // TotalManaValue constraint threads into WaitingFor::ChooseFromZoneChoice.
        let mut choice_state = GameState::new_two_player(7);
        let choice_blaze = add_printed_card_in_zone(
            &mut choice_state,
            PlayerId(0),
            Zone::Exile,
            "Blaze",
            Vec::new(),
            vec![CoreType::Sorcery],
            Vec::new(),
            ManaCost::Cost {
                shards: vec![ManaCostShard::X, ManaCostShard::Red],
                generic: 0,
            },
            "Blaze deals X damage to any target.",
        );
        choice_state
            .tracked_object_sets
            .insert(TrackedSetId(5), vec![choice_blaze]);
        let constrained = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(5),
                },
                cost: ManaCost::zero(),
                count: None,
                constraint: Some(ChooseFromZoneConstraint::TotalManaValue {
                    comparator: Comparator::LE,
                    value: 6,
                }),
            },
            Vec::new(),
            ObjectId(99),
            PlayerId(0),
        );
        let mut choice_events = Vec::new();
        resolve(&mut choice_state, &constrained, &mut choice_events).expect("choice opens");
        assert!(matches!(
            &choice_state.waiting_for,
            WaitingFor::ChooseFromZoneChoice {
                constraint: Some(ChooseFromZoneConstraint::TotalManaValue {
                    comparator: Comparator::LE,
                    value: 6,
                }),
                up_to: true,
                ..
            }
        ));
    }

    /// CR 202.3d + CR 704.5e: Strict `Comparator::LT` budget does not clamp at
    /// 0: `LT 0` rejects 0-MV Ornithopter and ceases its copy, while `LT 2`
    /// deducts `1` after casting Opt (leaving `LT 1`, which rejects a second
    /// 1-MV Opt and still admits 0-MV Ornithopter).
    #[test]
    fn cast_copy_strict_lt_budget_rejects_zero_mv_and_deducts_without_clamping() {
        let mut state = GameState::new_two_player(7);
        let ornithopter = add_printed_card_in_zone(
            &mut state,
            PlayerId(0),
            Zone::Exile,
            "Ornithopter",
            Vec::new(),
            vec![CoreType::Artifact, CoreType::Creature],
            vec!["Thopter"],
            ManaCost::generic(0),
            "Flying",
        );
        let lt_zero = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: Some(ChooseFromZoneConstraint::TotalManaValue {
                    comparator: Comparator::LT,
                    value: 0,
                }),
            },
            vec![TargetRef::Object(ornithopter)],
            ObjectId(99),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &lt_zero, &mut events).expect("LT 0 settles cleanly");
        assert!(
            state.stack.is_empty(),
            "LT 0 must reject even 0-MV Ornithopter"
        );
        assert!(
            !state.objects.values().any(|obj| obj.is_copy),
            "rejected Ornithopter copy must cease to exist"
        );

        let opt_text =
            "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.";
        let opt1 = add_printed_card_in_zone(
            &mut state,
            PlayerId(0),
            Zone::Exile,
            "Opt",
            Vec::new(),
            vec![CoreType::Instant],
            Vec::new(),
            ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Blue],
            },
            opt_text,
        );
        let opt2 = add_printed_card_in_zone(
            &mut state,
            PlayerId(0),
            Zone::Exile,
            "Opt",
            Vec::new(),
            vec![CoreType::Instant],
            Vec::new(),
            ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Blue],
            },
            opt_text,
        );
        let lt_two = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: Some(ChooseFromZoneConstraint::TotalManaValue {
                    comparator: Comparator::LT,
                    value: 2,
                }),
            },
            vec![
                TargetRef::Object(opt1),
                TargetRef::Object(opt2),
                TargetRef::Object(ornithopter),
            ],
            ObjectId(99),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &lt_two, &mut events).expect("LT 2 sequence settles");
        let stack_names: Vec<&str> = state
            .stack
            .iter()
            .map(|entry| state.objects[&entry.id].name.as_str())
            .collect();
        assert_eq!(
            stack_names,
            vec!["Opt", "Ornithopter"],
            "first Opt (1 < 2) commits leaving LT 1, second Opt (1 !< 1) rejects, Ornithopter (0 < 1) commits"
        );
        assert!(
            !state
                .objects
                .values()
                .any(|obj| obj.is_copy && obj.zone != Zone::Stack),
            "rejected second Opt copy must cease to exist"
        );
    }

    /// CR 202.3d + CR 608.2g + CR 704.5e: Cancelling a copy at `PayCost`
    /// deducts 0 MV from the parked budget so remaining copies still see the
    /// full budget (6 -> Hedron Archive 4 + Fire // Ice 2 both legal).
    #[test]
    fn cast_copy_explicit_targets_cancel_preserves_budget() {
        let mut state = GameState::new_two_player(7);
        let _forest = add_printed_card_in_zone(
            &mut state,
            PlayerId(0),
            Zone::Hand,
            "Forest",
            vec![Supertype::Basic],
            vec![CoreType::Land],
            vec!["Forest"],
            ManaCost::NoCost,
            "({T}: Add {G}.)",
        );
        let _island = add_printed_card_in_zone(
            &mut state,
            PlayerId(0),
            Zone::Hand,
            "Island",
            vec![Supertype::Basic],
            vec![CoreType::Land],
            vec!["Island"],
            ManaCost::NoCost,
            "({T}: Add {U}.)",
        );
        let _bear = add_printed_card_in_zone(
            &mut state,
            PlayerId(1),
            Zone::Battlefield,
            "Grizzly Bears",
            Vec::new(),
            vec![CoreType::Creature],
            vec!["Bear"],
            ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Green],
            },
            "",
        );
        let thrill = add_printed_card_in_zone(
            &mut state,
            PlayerId(0),
            Zone::Exile,
            "Thrill of Possibility",
            Vec::new(),
            vec![CoreType::Instant],
            Vec::new(),
            ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Red],
            },
            "As an additional cost to cast this spell, discard a card.\nDraw two cards.",
        );
        let hedron = add_printed_card_in_zone(
            &mut state,
            PlayerId(0),
            Zone::Exile,
            "Hedron Archive",
            Vec::new(),
            vec![CoreType::Artifact],
            Vec::new(),
            ManaCost::generic(4),
            "{T}: Add {C}{C}.\n{2}, {T}, Sacrifice this artifact: Draw two cards.",
        );
        let fire_ice = add_fire_ice_in_zone(&mut state, PlayerId(0), Zone::Exile);
        let ability = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: Some(ChooseFromZoneConstraint::TotalManaValue {
                    comparator: Comparator::LE,
                    value: 6,
                }),
            },
            vec![
                TargetRef::Object(thrill),
                TargetRef::Object(hedron),
                TargetRef::Object(fire_ice),
            ],
            ObjectId(99),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("Thrill opens PayCost");
        assert!(
            matches!(state.waiting_for, WaitingFor::PayCost { .. }),
            "expected PayCost for Thrill of Possibility, got {:?}",
            state.waiting_for
        );

        let result = crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            crate::types::actions::GameAction::CancelCast,
        )
        .expect("CancelCast aborts Thrill and resumes remaining copies");
        assert!(
            matches!(result.waiting_for, WaitingFor::ModalFaceChoice { .. }),
            "after cancelling Thrill (budget still 6) and casting Hedron Archive (4), Fire // Ice (2/2) must open ModalFaceChoice; got {:?}",
            result.waiting_for
        );
        assert_eq!(state.stack.len(), 1);
        assert_eq!(state.objects[&state.stack[0].id].name, "Hedron Archive");
        assert!(
            !state
                .objects
                .values()
                .any(|obj| obj.is_copy && obj.name == "Thrill of Possibility"),
            "cancelled Thrill copy must cease to exist"
        );
    }

    /// CR 202.3d + CR 608.2g: A synchronous commit inside `cast_copy_of_card::resolve`
    /// must never deduct from an unrelated parked outer `CastCopyOfCard`
    /// continuation (different `source_id`, another player's `controller`, or an
    /// unstarted `TrackedSet` node).
    #[test]
    fn cast_copy_synchronous_commit_leaves_unrelated_outer_continuation_budget_untouched() {
        let divination_text = "Draw two cards.";
        for (label, outer_source, outer_controller, outer_target) in [
            (
                "different source_id",
                ObjectId(777),
                PlayerId(0),
                TargetFilter::None,
            ),
            (
                "unstarted TrackedSet on same source",
                ObjectId(99),
                PlayerId(0),
                TargetFilter::TrackedSet {
                    id: TrackedSetId(1),
                },
            ),
            (
                "different player on same source",
                ObjectId(99),
                PlayerId(1),
                TargetFilter::None,
            ),
        ] {
            let mut state = GameState::new_two_player(7);
            let divination = add_printed_card_in_zone(
                &mut state,
                PlayerId(0),
                Zone::Exile,
                "Divination",
                Vec::new(),
                vec![CoreType::Sorcery],
                Vec::new(),
                ManaCost::Cost {
                    generic: 2,
                    shards: vec![ManaCostShard::Blue],
                },
                divination_text,
            );
            let outer = ResolvedAbility::new(
                Effect::CastCopyOfCard {
                    target: outer_target,
                    cost: ManaCost::zero(),
                    count: None,
                    constraint: Some(ChooseFromZoneConstraint::TotalManaValue {
                        comparator: Comparator::LE,
                        value: 6,
                    }),
                },
                Vec::new(),
                outer_source,
                outer_controller,
            );
            super::super::append_to_pending_continuation(&mut state, Some(Box::new(outer)));

            let inner = ResolvedAbility::new(
                Effect::CastCopyOfCard {
                    target: TargetFilter::None,
                    cost: ManaCost::zero(),
                    count: None,
                    constraint: None,
                },
                vec![TargetRef::Object(divination)],
                ObjectId(99),
                PlayerId(0),
            );
            let mut events = Vec::new();
            resolve(&mut state, &inner, &mut events)
                .unwrap_or_else(|e| panic!("{label}: inner cast copy failed: {e:?}"));
            assert_eq!(
                state.stack.len(),
                1,
                "{label}: Divination copy commits onto stack"
            );
            let parked = &state
                .active_ability_continuation()
                .expect("outer continuation stays parked")
                .chain
                .effect;
            assert!(
                matches!(
                    parked,
                    Effect::CastCopyOfCard {
                        constraint: Some(ChooseFromZoneConstraint::TotalManaValue {
                            comparator: Comparator::LE,
                            value: 6,
                        }),
                        ..
                    }
                ),
                "{label}: unrelated parked outer budget must stay LE 6, got {parked:?}"
            );
        }
    }

    /// CR 113.6f: v0.149.0 never offered Haakon ("You may cast this card from your graveyard, but
    /// not from anywhere else.") from exile. For a player who has left, the completion names the
    /// card only where that engine offered it. The position is built by hand: in a game, a card
    /// that this player owns leaves with them (CR 800.4a).
    #[test]
    fn a_departed_players_completion_names_only_a_card_that_was_offered() {
        for (zone, offered) in [(Zone::Exile, false), (Zone::Graveyard, true)] {
            let mut state = GameState::new_two_player(7);
            let haakon = add_printed_card_in_zone(
                &mut state,
                PlayerId(0),
                zone,
                "Haakon, Stromgald Scourge",
                vec![Supertype::Legendary],
                vec![CoreType::Creature],
                vec!["Zombie", "Knight"],
                ManaCost::Cost {
                    generic: 1,
                    shards: vec![ManaCostShard::Black, ManaCostShard::Black],
                },
                "You may cast this card from your graveyard, but not from anywhere else.\nAs long as Haakon is on the battlefield, you may cast Knight spells from your graveyard.\nWhen Haakon dies, you lose 2 life.",
            );
            state
                .tracked_object_sets
                .insert(TrackedSetId(1), vec![haakon]);
            state.players[0].is_eliminated = true;
            let ability = ResolvedAbility::new(
                Effect::CastCopyOfCard {
                    target: TargetFilter::TrackedSet {
                        id: TrackedSetId(0),
                    },
                    cost: ManaCost::zero(),
                    count: None,
                    constraint: None,
                },
                Vec::new(),
                ObjectId(99),
                PlayerId(0),
            );
            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events).expect("the instruction ends");
            assert_eq!(
                departed_player_had_card_to_copy(&events),
                offered,
                "{zone:?}"
            );
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        }
    }

    /// CR 707.12 + CR 113.6f: A copy of a graveyard card synthesized physically
    /// in exile preserves its logical graveyard origin (`copied_from_zone`) for
    /// `OnlyFromZones` (`Haakon, Stromgald Scourge`), `cast_from_zone`,
    /// `spells_cast_this_turn_by_player`, and physical exile cleanup.
    #[test]
    fn cast_copy_from_graveyard_preserves_cr707_12_origin_for_haakon() {
        let haakon_text = "You may cast this card from your graveyard, but not from anywhere else.\nAs long as Haakon is on the battlefield, you may cast Knight spells from your graveyard.\nWhen Haakon dies, you lose 2 life.";
        let mut state = GameState::new_two_player(7);
        let haakon = add_printed_card_in_zone(
            &mut state,
            PlayerId(0),
            Zone::Graveyard,
            "Haakon, Stromgald Scourge",
            vec![Supertype::Legendary],
            vec![CoreType::Creature],
            vec!["Zombie", "Knight"],
            ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            },
            haakon_text,
        );

        // Positive: P0 casts a copy of Haakon from P0's graveyard.
        let p0_cast = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(haakon)],
            ObjectId(99),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &p0_cast, &mut events)
            .expect("P0 casts copy of Haakon from own graveyard");
        assert_eq!(state.stack.len(), 1);
        let copy_id = state.stack[0].id;
        assert_eq!(state.objects[&copy_id].zone, Zone::Stack);
        assert_eq!(
            state.objects[&copy_id].cast_from_zone,
            Some(Zone::Graveyard)
        );
        assert_eq!(
            state.spells_cast_this_turn_by_player[&PlayerId(0)][0].from_zone,
            Zone::Graveyard
        );
        assert!(
            !state.exile.contains(&copy_id),
            "physical exile staging zone must not leak the committed copy"
        );

        // Negative hostile: P1 cannot cast a copy of P0's graveyard Haakon
        // (OwnGraveyard checks copied_origin.zone_owner == caster).
        let mut neg_state = GameState::new_two_player(7);
        let p0_haakon = add_printed_card_in_zone(
            &mut neg_state,
            PlayerId(0),
            Zone::Graveyard,
            "Haakon, Stromgald Scourge",
            vec![Supertype::Legendary],
            vec![CoreType::Creature],
            vec!["Zombie", "Knight"],
            ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            },
            haakon_text,
        );
        let p1_cast = ResolvedAbility::new(
            Effect::CastCopyOfCard {
                target: TargetFilter::None,
                cost: ManaCost::zero(),
                count: None,
                constraint: None,
            },
            vec![TargetRef::Object(p0_haakon)],
            ObjectId(99),
            PlayerId(1),
        );
        let mut neg_events = Vec::new();
        resolve(&mut neg_state, &p1_cast, &mut neg_events)
            .expect("P1 disallowed cast rejects cleanly");
        assert!(
            neg_state.stack.is_empty(),
            "P1 must not cast a copy of P0's graveyard Haakon"
        );
        assert!(
            !neg_state.objects.values().any(|obj| obj.is_copy),
            "rejected Haakon copy must not remain in state"
        );
    }

    /// The explicit-target copy path uses the original's graveyard for cast-origin
    /// filtering and records its sole owner in cast history.
    #[test]
    fn cast_copy_reads_the_original_graveyards_owner() {
        let caster = PlayerId(0);
        let opponent = PlayerId(1);
        let filter =
            TargetFilter::Typed(
                TypedFilter::card().properties(vec![FilterProp::CastFromZone {
                    zone: Zone::Graveyard,
                    owner: Some(ControllerRef::You),
                }]),
            );
        for (format, owner, expected_match, expected_owner) in [
            (FormatConfig::standard(), opponent, false, Some(opponent)),
            (FormatConfig::standard(), caster, true, Some(caster)),
            (FormatConfig::dandan(), opponent, true, None),
        ] {
            let mut state = GameState::new(format, 2, 7);
            let source = create_object(
                &mut state,
                CardId(99),
                caster,
                "Source".into(),
                Zone::Battlefield,
            );
            let original = add_printed_card_in_zone(
                &mut state,
                owner,
                Zone::Graveyard,
                "Think Twice",
                vec![],
                vec![CoreType::Instant],
                vec![],
                ManaCost::Cost { generic: 1, shards: vec![ManaCostShard::Blue] },
                "Draw a card.\nFlashback {2}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)",
            );
            assert_eq!(state.objects[&original].owner, owner);
            assert!(state.graveyard_of(owner).contains(&original));

            let ability = ResolvedAbility::new(
                Effect::CastCopyOfCard {
                    target: TargetFilter::None,
                    cost: ManaCost::zero(),
                    count: None,
                    constraint: None,
                },
                vec![TargetRef::Object(original)],
                source,
                caster,
            );
            resolve(&mut state, &ability, &mut Vec::new()).expect("cast the copy");
            let copy = state
                .stack
                .last()
                .expect("the cast copy is on the stack")
                .id;
            assert_eq!(state.objects[&copy].owner, caster);
            assert_eq!(state.objects[&copy].cast_from_zone, Some(Zone::Graveyard));
            assert_eq!(
                matches_target_filter(
                    &state,
                    copy,
                    &filter,
                    &FilterContext::from_source_with_controller(source, caster)
                ),
                expected_match,
                "original owner {owner:?}, recorded owner {expected_owner:?}"
            );
            let record = &state.spells_cast_this_turn_by_player[&caster][0];
            assert_eq!(record.spell_object_id, Some(copy));
            assert_eq!(record.from_zone_owner, expected_owner);
        }
    }
}
