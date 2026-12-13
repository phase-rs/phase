use crate::game::effects::{resolve_ability_chain, search_library};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::turn_control::decision_audience_for_player;
use crate::game::zone_pipeline::{self, BatchMoveResult, ZoneMoveRequest};
use crate::types::ability::{
    Effect, EffectError, EffectKind, LibraryPosition, PlayerFilter, ResolvedAbility,
    SubAbilityLink, TargetChoiceTiming, TargetFilter,
};
use crate::types::events::{GameEvent, PlayerActionKind};
use crate::types::game_state::{
    ActiveSearchDecisionAuthority, BatchCompletion, GameState, LibrarySearchDeliveryResume,
    PendingScopedLibrarySearch, ScopedLibrarySearchCompletion, ScopedLibrarySearchPhase,
    ScopedShufflePlacement, WaitingFor,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::player::PlayerId;
use crate::types::proposed_event::SearchFoundDisposition;
use crate::types::resolved_commands::ResolvedPrivateLookCommand;
use crate::types::zones::Zone;

/// CR 101.4 + CR 701.23i: A scoped self-library search can use the simultaneous
/// protocol only when its immediate continuation is a plain parent-target
/// library-to-battlefield delivery without a reveal, or a plain
/// library-to-hand delivery with a reveal. Other search shapes retain the
/// established sequential player-scope resolver rather than being coerced into
/// a subtly different timing model.
pub(crate) fn supports_simultaneous_delivery(ability: &ResolvedAbility) -> bool {
    let Effect::SearchLibrary {
        reveal,
        target_player,
        source_zones,
        ..
    } = &ability.effect
    else {
        return false;
    };
    if target_player.is_some() || source_zones.as_slice() != [Zone::Library] {
        return false;
    }
    let Some(delivery) = ability.sub_ability.as_deref() else {
        return false;
    };
    // The simultaneous protocol deliberately delivers selected cards through
    // typed `ZoneMoveRequest`s rather than `resolve_ability_chain(delivery)`.
    // It may therefore intercept only a semantically plain delivery child;
    // otherwise a child rider, condition, optional branch, target metadata, or
    // other resolution behavior would be silently discarded. Fail closed to
    // the established sequential player-scope resolver for every richer child.
    if !is_plain_parent_target_delivery(delivery) {
        return false;
    }
    match &delivery.effect {
        Effect::ChangeZone {
            origin: Some(Zone::Library),
            destination: Zone::Battlefield,
            target: TargetFilter::ParentTarget,
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enters_attacking: false,
            up_to: false,
            enter_with_counters,
            conditional_enter_with_counters,
            face_down_profile: None,
            enters_modified_if: None,
            ..
        } if !*reveal
            && enter_with_counters.is_empty()
            && conditional_enter_with_counters.is_empty() =>
        {
            true
        }
        Effect::ChangeZone {
            actor: _,
            origin: Some(Zone::Library),
            destination: Zone::Hand,
            target: TargetFilter::ParentTarget,
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters,
            conditional_enter_with_counters,
            face_down_profile: None,
            enters_modified_if: None,
            library_shuffle: _,
        } if *reveal
            && enter_with_counters.is_empty()
            && conditional_enter_with_counters.is_empty() =>
        {
            true
        }
        _ => false,
    }
}

/// The player-scope splitter normally peels the once-after-all-searches shuffle
/// off the delivery child so the batch completion can run it after every card
/// has entered. It also peels arbitrary delivery riders into the same tail
/// shape, but those riders must *not* silently opt into this protocol: their
/// timing was not selected by the scoped-search grammar. Inspect the original
/// chain before splitting and permit only the explicitly preserved
/// `searched-this-way` shuffle tail.
pub(crate) fn has_only_detachable_shuffle_tail(ability: &ResolvedAbility) -> bool {
    let Some(delivery) = ability.sub_ability.as_deref() else {
        return false;
    };
    let Some(tail) = delivery.sub_ability.as_deref() else {
        return true;
    };
    matches!(&tail.effect, Effect::Shuffle { .. })
        && matches!(
            &tail.player_scope,
            Some(PlayerFilter::PerformedActionThisWay { .. })
        )
}

/// CR 608.2c: The simultaneous scoped-search shortcut replaces normal child
/// resolution, so only a child whose complete behavior is represented by the
/// supported `Effect::ChangeZone` fields may enter it. Every checked field
/// would otherwise require `resolve_ability_chain` to preserve behavior.
fn is_plain_parent_target_delivery(delivery: &ResolvedAbility) -> bool {
    // Trigger instantiation stamps source/definition provenance recursively on
    // every continuation. The scoped protocol consumes this child as a typed
    // `ZoneMoveRequest`, where neither provenance field changes the delivery;
    // rejecting them would make an otherwise identical triggered search fall
    // back to sequential resolution while the spell form batches correctly.
    //
    // `description` is deliberately absent from this list for the same reason.
    // It is display text for whatever prompt a link raises, never behavior the
    // `ZoneMoveRequest` would have to preserve — and since CR 608.2c chain
    // links inherit the head's printed text
    // (`ResolvedAbility::backfill_chain_description`), every delivery now
    // carries one, so its presence discriminates nothing.
    delivery.targets.is_empty()
        && delivery.multi_target.is_none()
        && delivery.player_scope.is_none()
        && delivery.starting_with.is_none()
        && has_no_resolution_riders(delivery)
}

/// CR 608.2c: true when `ability` carries no resolution-time rider (sub, else,
/// condition, choice, repeat, payment, mode, applied replacement or illegal-target
/// disposition) that a shortcut resolving only its own effect would drop.
/// Target, scope and ordering fields are the caller's own checks.
pub(crate) fn has_no_resolution_riders(ability: &ResolvedAbility) -> bool {
    ability.sub_ability.is_none()
        && ability.sub_link == SubAbilityLink::ContinuationStep
        && has_no_resolution_riders_beyond_chain(ability)
}

pub(super) fn has_no_resolution_riders_beyond_chain(ability: &ResolvedAbility) -> bool {
    ability.else_ability.is_none()
        && ability.duration.is_none()
        && ability.condition.is_none()
        && !ability.optional_targeting
        && !ability.optional
        && ability.optional_for.is_none()
        && ability.optional_player.is_none()
        && ability.target_constraints.is_empty()
        && matches!(ability.target_choice_timing, TargetChoiceTiming::Stack)
        && ability.target_selection_mode.is_chosen()
        && ability.target_chooser.is_none()
        && ability.repeat_for.is_none()
        && ability.min_x_value == 0
        && !ability.cant_be_copied
        && ability.illegal_targets_disposition.is_does_not_resolve()
        && !ability.forward_result
        && ability.unless_pay.is_none()
        && ability.distribution.is_none()
        && ability.repeat_until.is_none()
        && ability.replacement_applied.is_empty()
        && ability.modal.is_none()
        && ability.mode_abilities.is_empty()
}

/// CR 101.4 + CR 701.23i: Start an APNAP series of private self-library search
/// choices. No selected card changes zones until every scoped player has made
/// their choice, including an optional-search decline/accept decision.
#[cfg(test)]
pub(crate) fn start(
    state: &mut GameState,
    ability: &ResolvedAbility,
    matching_players: &[PlayerId],
    after_scope: Option<Box<ResolvedAbility>>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    start_with_completion(
        state,
        ability,
        matching_players,
        ScopedLibrarySearchCompletion::Deliver,
        after_scope,
        events,
    )
}

pub(super) fn start_with_completion(
    state: &mut GameState,
    ability: &ResolvedAbility,
    matching_players: &[PlayerId],
    completion: ScopedLibrarySearchCompletion,
    after_scope: Option<Box<ResolvedAbility>>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    if state.pending_scoped_library_search.is_some()
        || !state.active_library_searches.is_empty()
        || !state.active_search_decision_controls.is_empty()
    {
        return Err(EffectError::SearchAlreadyActive);
    }
    let participants: Vec<_> = matching_players
        .iter()
        .copied()
        .filter(|&player| {
            !ability.optional
                || !search_library::optional_search_is_infeasible(
                    state,
                    &bind_search_participant(ability, player),
                )
        })
        .collect();
    let acceptance_authorities = participants
        .iter()
        .copied()
        .map(|player| {
            let controller =
                crate::game::turn_control::authorized_submitter_for_player(state, player);
            (
                player,
                ActiveSearchDecisionAuthority::LatchedController { controller },
            )
        })
        .collect();
    let phase = if ability.optional {
        ScopedLibrarySearchPhase::CollectAcceptance {
            remaining_players: participants,
            accepted_players: Vec::new(),
            acceptance_authorities,
            current_player: None,
        }
    } else {
        ScopedLibrarySearchPhase::CollectAcceptance {
            remaining_players: Vec::new(),
            accepted_players: participants,
            acceptance_authorities,
            current_player: None,
        }
    };
    let pending = PendingScopedLibrarySearch {
        completion,
        ability: Box::new(ability.clone()),
        phase,
        after_scope,
    };
    if ability.optional {
        state.pending_scoped_library_search = Some(pending);
        advance_acceptance(state, events)
    } else {
        let mut prepared_state = state.clone();
        prepared_state.pending_scoped_library_search = Some(pending);
        let mut prepared_events = Vec::new();
        prepare_scoped_group(&mut prepared_state, &mut prepared_events)?;
        *state = prepared_state;
        events.extend(prepared_events);
        Ok(())
    }
}

/// Returns `true` only when the current optional prompt belongs to this
/// protocol. The ordinary optional-effect handler must continue to own every
/// other `OptionalEffectChoice`.
pub(crate) fn handle_optional_decision(
    state: &mut GameState,
    accept: bool,
    events: &mut Vec<GameEvent>,
) -> Result<bool, EffectError> {
    // CR 608.2c: A regular optional effect owns its direct-choice frame until
    // its answer is consumed. The scoped protocol has no such frame, so it
    // must not claim a coincidentally matching player/source prompt and leave
    // that ordinary frame orphaned.
    if state.active_optional_effect_frame().is_some() {
        return Ok(false);
    }
    let Some(pending) = state.pending_scoped_library_search.as_ref() else {
        return Ok(false);
    };
    let (player, source_id) = match &state.waiting_for {
        WaitingFor::OptionalEffectChoice {
            player, source_id, ..
        } => (*player, *source_id),
        _ => return Ok(false),
    };
    if pending.current_player() != Some(player) || pending.ability.source_id != source_id {
        return Ok(false);
    }

    let mut pending = state
        .pending_scoped_library_search
        .take()
        .expect("pending scoped search checked above");
    let ScopedLibrarySearchPhase::CollectAcceptance {
        accepted_players,
        current_player,
        ..
    } = &mut pending.phase
    else {
        return Ok(false);
    };
    if accept {
        accepted_players.push(player);
    }
    *current_player = None;
    state.pending_scoped_library_search = Some(pending);
    set_priority(state, player);
    advance_acceptance(state, events)?;
    Ok(true)
}

/// CR 701.23b + CR 701.23i: Validate and collect one private search selection. The normal
/// SearchChoice handler performs its zone change immediately; this branch only
/// records the answer and advances APNAP, leaving all delivery for the final
/// simultaneous batch.
#[allow(clippy::too_many_arguments)]
pub(crate) fn submit_selection(
    state: &mut GameState,
    player: PlayerId,
    library_owner: Option<PlayerId>,
    cards: &[ObjectId],
    count: usize,
    reveal: bool,
    up_to: bool,
    allows_partial_find: bool,
    constraint: &crate::types::ability::SearchSelectionConstraint,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<bool, EffectError> {
    let Some(pending) = state.pending_scoped_library_search.as_ref() else {
        return Ok(false);
    };
    if pending.current_player() != Some(player) {
        return Ok(false);
    }

    let lower_bounded = up_to || allows_partial_find || constraint.permits_partial_find();
    let valid_count = if lower_bounded {
        chosen.len() <= count
    } else {
        chosen.len() == count
    };
    if !valid_count {
        return Err(EffectError::InvalidParam(format!(
            "Must select {}{} card(s), got {}",
            if lower_bounded { "up to " } else { "exactly " },
            count,
            chosen.len()
        )));
    }
    if !search_library::selection_is_distinct_subset(chosen, cards) {
        return Err(EffectError::InvalidParam(
            "Selected search cards must be distinct and in the offered pool".to_string(),
        ));
    }
    let ScopedLibrarySearchPhase::CollectSelections {
        prepared_choices, ..
    } = &pending.phase
    else {
        return Ok(false);
    };
    let prepared = prepared_choices
        .iter()
        .find(|choice| choice.player == player)
        .ok_or_else(|| EffectError::InvalidParam("missing exact scoped candidates".to_string()))?;
    for id in chosen {
        let Some(exact) = prepared
            .candidates
            .iter()
            .find(|candidate| candidate.object_id == *id)
        else {
            return Err(EffectError::InvalidParam(
                "selected card was not in the exact scoped candidate set".to_string(),
            ));
        };
        if !prepared_candidate_is_live(state, prepared, exact) {
            return Err(EffectError::InvalidParam(
                "selected scoped search card is stale".to_string(),
            ));
        }
    }
    if !search_library::selection_satisfies_constraint(state, chosen, constraint) {
        return Err(EffectError::InvalidParam(
            "Selected cards do not satisfy the search-selection constraint".to_string(),
        ));
    }

    let announced_selection: Vec<_> = chosen
        .iter()
        .filter_map(|id| state.objects.get(id))
        .map(ObjectIncarnationRef::from_object)
        .collect();
    let pending = state
        .pending_scoped_library_search
        .as_mut()
        .expect("pending scoped search checked above");
    let ScopedLibrarySearchPhase::CollectSelections {
        prepared_choices, ..
    } = &mut pending.phase
    else {
        return Err(EffectError::InvalidParam(
            "scoped selection resumed outside CollectSelections".to_string(),
        ));
    };
    let prepared = prepared_choices
        .iter_mut()
        .find(|choice| choice.player == player)
        .expect("validated scoped choice remains prepared");
    if prepared.announced_selection.is_some() {
        return Err(EffectError::InvalidParam(
            "scoped search selection was already announced".to_string(),
        ));
    }
    prepared.announced_selection = Some(announced_selection);

    let chosen = match crate::game::engine_resolution_choices::apply_search_found_replacements(
        state,
        player,
        library_owner,
        chosen,
        crate::types::game_state::PendingSearchFoundContinuation::Scoped,
        reveal,
        events,
    ) {
        Ok(survivors) => survivors,
        Err(_) => return Ok(true),
    };
    let chosen: Vec<_> = chosen
        .iter()
        .filter_map(|id| state.objects.get(id))
        .map(ObjectIncarnationRef::from_object)
        .collect();
    let mut pending = state
        .pending_scoped_library_search
        .take()
        .expect("pending scoped search checked above");
    let ScopedLibrarySearchPhase::CollectSelections {
        selections,
        current_player,
        pending_reveals,
        ..
    } = &mut pending.phase
    else {
        return Err(EffectError::InvalidParam(
            "scoped selection resumed outside CollectSelections".to_string(),
        ));
    };
    if reveal && !chosen.is_empty() {
        pending_reveals.push((player, chosen.clone()));
    }
    selections.push((player, chosen));
    *current_player = None;
    state.pending_scoped_library_search = Some(pending);
    set_priority(state, player);
    advance_selection(state, events)?;
    Ok(true)
}

/// CR 101.4 + CR 805.6: collect all optional answers in APNAP team order
/// before the accepted searches begin.
fn advance_acceptance(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let pending = state
        .pending_scoped_library_search
        .as_ref()
        .expect("acceptance advance requires pending scoped search");
    let ScopedLibrarySearchPhase::CollectAcceptance {
        remaining_players, ..
    } = &pending.phase
    else {
        return Err(EffectError::InvalidParam(
            "acceptance cursor advanced outside CollectAcceptance".to_string(),
        ));
    };
    if let Some(prompt) = crate::game::turns::apnap_team_order_prompt(state, remaining_players) {
        crate::game::public_state::sync_waiting_for(state, &prompt);
        return Ok(());
    }
    let Some(&player) = remaining_players.first() else {
        return prepare_scoped_group(state, events);
    };
    offer_acceptance(state, player)
}

fn offer_acceptance(state: &mut GameState, player: PlayerId) -> Result<(), EffectError> {
    let (source_id, description, ability) = {
        let pending = state
            .pending_scoped_library_search
            .as_mut()
            .expect("pending scoped search checked above");
        let ScopedLibrarySearchPhase::CollectAcceptance {
            remaining_players,
            current_player,
            ..
        } = &mut pending.phase
        else {
            unreachable!("acceptance phase was checked before offering it");
        };
        let index = remaining_players
            .iter()
            .position(|&seat| seat == player)
            .ok_or_else(|| {
                EffectError::InvalidParam("No remaining search offer for that player".into())
            })?;
        remaining_players.remove(index);
        *current_player = Some(player);
        (
            pending.ability.source_id,
            pending.ability.description.clone(),
            pending.ability.clone(),
        )
    };
    let source_display_name = crate::types::display_only::DisplayOnly::new(
        crate::game::triggers::prompt_source_display_name(
            state,
            source_id,
            &ability,
            description.as_deref(),
        ),
    );
    let prompt = WaitingFor::OptionalEffectChoice {
        player,
        decision_subject_id: None,
        source_id,
        source_display_name,
        description,
        may_trigger_key: None,
        same_card_may_trigger_choice_available: false,
    };
    crate::game::public_state::sync_waiting_for(state, &prompt);
    Ok(())
}

/// CR 701.23a + CR 614.6: Record the cards whose original found events survived
/// replacement, then resume the exact scoped-search continuation.
pub(crate) fn complete_replaced_selection(
    state: &mut GameState,
    player: PlayerId,
    survivors: Vec<ObjectIncarnationRef>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let mut pending = state
        .pending_scoped_library_search
        .take()
        .ok_or_else(|| EffectError::InvalidParam("missing scoped search resume".to_string()))?;
    let ScopedLibrarySearchPhase::CollectSelections {
        prepared_choices,
        selections,
        current_player,
        pending_reveals,
        ..
    } = &mut pending.phase
    else {
        return Err(EffectError::InvalidParam(
            "scoped SearchFound resumed outside CollectSelections".to_string(),
        ));
    };
    let reveal = prepared_choices
        .iter()
        .find(|choice| choice.player == player)
        .is_some_and(|choice| choice.reveal);
    if reveal && !survivors.is_empty() {
        pending_reveals.push((player, survivors.clone()));
    }
    selections.push((player, survivors));
    *current_player = None;
    state.pending_scoped_library_search = Some(pending);
    set_priority(state, player);
    advance_selection(state, events)
}

fn bind_search_participant(template: &ResolvedAbility, player: PlayerId) -> ResolvedAbility {
    let mut scoped = template.clone();
    if scoped.original_controller.is_none() {
        scoped.set_original_controller_recursive(template.controller);
    }
    scoped.bind_resolution_actor_recursive(player);
    scoped.set_scoped_player_recursive(player);
    scoped
}

/// CR 101.4 + CR 701.23i: after every optional answer is known, prepare every
/// accepted search against one cloned snapshot and commit the complete group
/// atomically before the first APNAP selection prompt.
fn prepare_scoped_group(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let pending = state
        .pending_scoped_library_search
        .as_ref()
        .expect("scoped preparation requires pending state");
    let ScopedLibrarySearchPhase::CollectAcceptance {
        accepted_players, ..
    } = &pending.phase
    else {
        return Err(EffectError::InvalidParam(
            "scoped preparation requires CollectAcceptance".to_string(),
        ));
    };
    let accepted = accepted_players.clone();
    let template = (*pending.ability).clone();
    let mut prepared_group = Vec::with_capacity(accepted.len());
    for player in accepted.iter().copied() {
        let mut scoped = bind_search_participant(&template, player);
        scoped.optional = false;
        prepared_group.push((
            player,
            search_library::prepare_effective_search(state, &scoped)?,
        ));
    }

    let mut prepared_choices = Vec::new();
    let mut selections = Vec::new();
    for (player, prepared) in prepared_group.into_iter() {
        let Some(prepared) = prepared else {
            selections.push((player, Vec::new()));
            continue;
        };
        if prepared.effective_library_owner.is_some() {
            events.push(GameEvent::PlayerPerformedAction {
                player_id: player,
                action: PlayerActionKind::SearchedLibrary,
                look_count: None,
                scry_bottom_count: None,
                scry_top_count: None,
            });
            state.players_who_searched_library_this_turn.insert(player);
            state
                .player_actions_this_way
                .insert((player, PlayerActionKind::SearchedLibrary));
            super::record_player_action_this_turn(state, player, PlayerActionKind::SearchedLibrary);
        }
        if let Some(search) = prepared.active_search {
            let looked_at = search
                .looked_at()
                .iter()
                .map(|(_, _, identity)| identity.object_id)
                .collect::<Vec<_>>();
            state.remember_card_identities(search.learned_audience().iter().copied(), &looked_at);
            state.active_library_searches.insert(search);
        }
        if let Some(event) = prepared.hidden_event {
            events.push(event);
        }
        state
            .active_search_decision_controls
            .insert(prepared.decision);
        // CR 401.2 + CR 701.23b: A hidden stated-quality match count cannot
        // determine team order eligibility. Even with no matches, the
        // searcher submits an empty selection from their private prompt.
        let auto_completed = prepared.candidates.is_empty() && !prepared.allows_partial_find;
        prepared_choices.push(
            crate::types::game_state::PreparedScopedLibrarySearchChoice {
                player,
                library_owner: prepared.effective_library_owner,
                candidates: prepared.candidates,
                offered_count: auto_completed.then_some(0),
                announced_selection: auto_completed.then(Vec::new),
                filter: prepared.filter,
                count: prepared.count,
                reveal: prepared.reveal,
                up_to: prepared.up_to,
                allows_partial_find: prepared.allows_partial_find,
                constraint: prepared.constraint,
                ordering_hint: prepared.ordering_hint,
            },
        );
        if auto_completed {
            selections.push((player, Vec::new()));
        }
    }
    state
        .pending_scoped_library_search
        .as_mut()
        .expect("scoped pending survives atomic commit")
        .phase = ScopedLibrarySearchPhase::CollectSelections {
        prepared_choices,
        next_selection_index: 0,
        current_player: None,
        selections,
        frozen_dispositions: Vec::new(),
        pending_reveals: Vec::new(),
    };
    advance_selection(state, events)
}

/// CR 101.4 + CR 805.6: collect simultaneous search choices in APNAP team
/// order before the selected cards move together.
fn advance_selection(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let pending = state
        .pending_scoped_library_search
        .as_ref()
        .expect("selection advance requires pending scoped search");
    let ScopedLibrarySearchPhase::CollectSelections {
        prepared_choices,
        next_selection_index,
        selections,
        ..
    } = &pending.phase
    else {
        return Err(EffectError::InvalidParam(
            "selection advance requires CollectSelections".to_string(),
        ));
    };
    let eligible: Vec<_> = prepared_choices[*next_selection_index..]
        .iter()
        .map(|choice| choice.player)
        .filter(|player| !selections.iter().any(|(completed, _)| completed == player))
        .collect();
    if let Some(prompt) = crate::game::turns::apnap_team_order_prompt(state, &eligible) {
        crate::game::public_state::sync_waiting_for(state, &prompt);
        return Ok(());
    }
    let Some(&player) = eligible.first() else {
        return deliver_collected_cards(state, events);
    };
    offer_selection(state, player)
}

pub(crate) fn awaits_team_order(state: &GameState) -> bool {
    state
        .pending_scoped_library_search
        .as_ref()
        .is_some_and(|pending| {
            pending.current_player().is_none()
                && !matches!(pending.phase, ScopedLibrarySearchPhase::Delivering { .. })
        })
}

pub(crate) fn choose_team_order(
    state: &mut GameState,
    player: PlayerId,
) -> Result<(), EffectError> {
    if !crate::game::players::is_alive(state, player) {
        return Err(EffectError::InvalidParam(
            "Search chooser has left the game".into(),
        ));
    }
    let pending = state
        .pending_scoped_library_search
        .as_ref()
        .expect("search order requires a pending scoped search");
    match pending.phase {
        ScopedLibrarySearchPhase::CollectAcceptance { .. } => offer_acceptance(state, player),
        ScopedLibrarySearchPhase::CollectSelections { .. } => offer_selection(state, player),
        ScopedLibrarySearchPhase::Delivering { .. } => {
            unreachable!("delivery has no remaining search choices")
        }
    }
}

fn offer_selection(state: &mut GameState, player: PlayerId) -> Result<(), EffectError> {
    let pending = state
        .pending_scoped_library_search
        .as_mut()
        .expect("selection offer requires pending scoped search");
    let ScopedLibrarySearchPhase::CollectSelections {
        prepared_choices,
        next_selection_index,
        selections,
        ..
    } = &mut pending.phase
    else {
        unreachable!("selection phase was checked before offering it");
    };
    let offset = prepared_choices[*next_selection_index..]
        .iter()
        .position(|choice| {
            choice.player == player && !selections.iter().any(|(completed, _)| *completed == player)
        })
        .ok_or_else(|| {
            EffectError::InvalidParam("No remaining search choice for that player".into())
        })?;
    let index = *next_selection_index;
    prepared_choices.swap(index, index + offset);
    let choice = prepared_choices[index].clone();
    *next_selection_index += 1;
    let cards: Vec<ObjectId> = choice
        .candidates
        .iter()
        .filter(|identity| prepared_candidate_is_live(state, &choice, identity))
        .map(|identity| identity.object_id)
        .collect();

    // CR 701.23a + CR 701.20e: A player searching a hidden zone looks at the
    // cards in that zone, shown only to that player. Record per-viewer
    // knowledge and journal a private look for the Undo boundary; publishing
    // through the Controller reveal lease would expose the candidates to
    // every seat (visibility treats that set as public).
    let audience = decision_audience_for_player(state, choice.player);
    state.remember_card_identities(audience.iter().copied(), &cards);
    let cause = state.current_or_begin_rules_execution_node();
    let _ = state
        .resolved_rules_journal
        .record_private_look(ResolvedPrivateLookCommand {
            player: choice.player,
            card_ids: cards.clone(),
            cause,
        });

    let pending = state
        .pending_scoped_library_search
        .as_mut()
        .expect("selection advance retains pending scoped search");
    let ScopedLibrarySearchPhase::CollectSelections {
        prepared_choices,
        current_player,
        ..
    } = &mut pending.phase
    else {
        unreachable!("phase checked above")
    };
    prepared_choices
        .iter_mut()
        .find(|prepared| prepared.player == choice.player)
        .expect("advanced scoped choice remains prepared")
        .offered_count = Some(cards.len());
    *current_player = Some(choice.player);
    state.waiting_for = WaitingFor::SearchChoice {
        player: choice.player,
        library_owner: choice.library_owner,
        count: choice.count.min(cards.len()),
        cards,
        reveal: choice.reveal,
        up_to: choice.up_to,
        allows_partial_find: choice.allows_partial_find,
        constraint: choice.constraint,
        ordering_hint: choice.ordering_hint,
        split: None,
    };
    state.priority_player = choice.player;
    Ok(())
}

/// CR 701.23a + CR 400.7: A prepared search candidate must still be a matching
/// card in the searched zone and the same object incarnation when chosen.
fn prepared_candidate_is_live(
    state: &GameState,
    choice: &crate::types::game_state::PreparedScopedLibrarySearchChoice,
    identity: &crate::types::identifiers::ObjectIncarnationRef,
) -> bool {
    let Some(object) = state.objects.get(&identity.object_id) else {
        return false;
    };
    if object.incarnation != identity.incarnation {
        return false;
    }
    let Some(pending) = state.pending_scoped_library_search.as_ref() else {
        return false;
    };
    if matches!(
        pending.completion,
        ScopedLibrarySearchCompletion::ShuffleThenPlace { .. }
    ) && !choice
        .library_owner
        .is_some_and(|seat| is_live_placement_survivor(state, seat, *identity))
    {
        return false;
    }
    let ability = bind_search_participant(&pending.ability, choice.player);
    let context = crate::game::filter::FilterContext::from_ability(&ability);
    crate::game::filter::matches_target_filter_in_owner_zone(
        state,
        identity.object_id,
        &choice.filter,
        &context,
    )
}

/// CR 701.23i + CR 608.2c: Deliver every selected card as one batch after all
/// choices are made. The immediate child is verified by
/// `supports_simultaneous_delivery`, so its ParentTarget delivery is expressed
/// by the selected object set rather than by a synthetic card-specific effect.
fn deliver_collected_cards(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let pending = state
        .pending_scoped_library_search
        .as_ref()
        .expect("completion requires pending scoped search")
        .clone();
    let delivery = match &pending.completion {
        ScopedLibrarySearchCompletion::Deliver => {
            let change = pending
                .ability
                .sub_ability
                .as_ref()
                .expect("simultaneous scoped search requires a delivery child");
            let Effect::ChangeZone {
                destination,
                enter_tapped,
                ..
            } = change.effect
            else {
                return Err(EffectError::InvalidParam(
                    "Scoped search delivery child must be ChangeZone".to_string(),
                ));
            };
            Some((destination, enter_tapped))
        }
        ScopedLibrarySearchCompletion::ShuffleThenPlace { .. } => None,
    };
    let ScopedLibrarySearchPhase::CollectSelections {
        selections,
        frozen_dispositions,
        pending_reveals,
        ..
    } = &pending.phase
    else {
        return Err(EffectError::InvalidParam(
            "scoped delivery requires CollectSelections".to_string(),
        ));
    };
    let apnap = crate::game::players::apnap_order(state);
    let mut ordered: Vec<_> = frozen_dispositions.iter().collect();
    ordered.sort_by_key(|entry| {
        apnap
            .iter()
            .position(|&player| player == entry.searcher)
            .unwrap_or(apnap.len())
    });
    let mut normalized = Vec::<crate::types::game_state::FrozenScopedSearchFoundDisposition>::new();
    for frozen in ordered {
        if let Some(existing) = normalized
            .iter_mut()
            .find(|existing| existing.identity == frozen.identity)
        {
            // CR 608.2e + CR 614.6: a modified find moves the shared card
            // before its original delivery.
            // CR 608.2f + CR 614.6: two modified finds cannot move the same
            // incarnation simultaneously. Keep the APNAP-first searcher's
            // move, since it makes the later move impossible.
            match (&existing.disposition, &frozen.disposition) {
                (SearchFoundDisposition::Original, SearchFoundDisposition::Modified(_)) => {
                    *existing = frozen.clone();
                }
                (
                    SearchFoundDisposition::Original | SearchFoundDisposition::Modified(_),
                    SearchFoundDisposition::Original,
                )
                | (SearchFoundDisposition::Modified(_), SearchFoundDisposition::Modified(_)) => {}
            }
        } else {
            normalized.push(frozen.clone());
        }
    }
    let search_keys: Vec<PlayerId> = frozen_dispositions
        .iter()
        .map(|frozen| frozen.searcher)
        .chain(selections.iter().map(|(searcher, _)| *searcher))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let placement = match pending.completion {
        ScopedLibrarySearchCompletion::Deliver => None,
        ScopedLibrarySearchCompletion::ShuffleThenPlace { position } => Some(
            scoped_shuffle_placement(position, selections, frozen_dispositions),
        ),
    };
    let mut grants = Vec::new();
    let requests = normalized
        .into_iter()
        .filter_map(|frozen| {
            let object = state.objects.get(&frozen.identity.object_id)?;
            if object.incarnation != frozen.identity.incarnation {
                return None;
            }
            let (move_destination, source_id, performed_by) = match frozen.disposition {
                SearchFoundDisposition::Original => {
                    let (destination, _) = delivery?;
                    (destination, pending.ability.source_id, None)
                }
                SearchFoundDisposition::Modified(disposition) => {
                    if let Some(grant) = disposition.grant {
                        grants.push((frozen.identity, grant));
                    }
                    (
                        disposition.destination,
                        disposition.source.object_id,
                        disposition.performer(frozen.searcher),
                    )
                }
            };
            // CR 608.2c: the searcher's exile records the searcher. No
            // ownership input, as before: `performer` names nobody off Exile,
            // and an exile never rebinds entry ownership.
            let mut request =
                ZoneMoveRequest::effect(frozen.identity.object_id, move_destination, source_id)
                    .actors(crate::game::zone_pipeline::MoveActors {
                        performed_by,
                        ownership_actor: None,
                    });
            if let Some((_, enter_tapped)) = delivery {
                request.mods.enter_tapped = enter_tapped;
            }
            Some(request)
        })
        .collect();
    let completion = BatchCompletion::LibrarySearchDeliverySettled {
        resume: LibrarySearchDeliveryResume::Scoped {
            player: pending.ability.controller,
            source_id: pending.ability.source_id,
            search_keys: search_keys.clone(),
            grants,
            after_scope: pending.after_scope,
        },
    };
    // CR 701.23e + CR 101.4: no earlier APNAP participant reveals their found
    // card while later participants are still choosing. Publish the accumulated
    // terminal survivors together at the shared-delivery boundary.
    state.last_revealed_ids.clear();
    for (searcher, identities) in pending_reveals {
        let card_ids: Vec<_> = identities
            .iter()
            .filter(|identity| {
                state
                    .objects
                    .get(&identity.object_id)
                    .is_some_and(|object| object.incarnation == identity.incarnation)
            })
            .map(|identity| identity.object_id)
            .collect();
        if !card_ids.is_empty() {
            state.last_revealed_ids.extend(card_ids.iter().copied());
            for card_id in &card_ids {
                state.revealed_cards.insert(*card_id);
            }
            events.push(GameEvent::CardsRevealed {
                player: *searcher,
                card_names: card_ids
                    .iter()
                    .filter_map(|id| state.objects.get(id).map(|object| object.name.clone()))
                    .collect(),
                occurrences: state.disclosed_occurrences(&card_ids),
                card_ids,
            });
        }
    }
    state
        .pending_scoped_library_search
        .as_mut()
        .expect("scoped pending survives until delivery completion")
        .phase = ScopedLibrarySearchPhase::Delivering {
        search_keys,
        placement,
    };
    match zone_pipeline::move_objects_simultaneously_then(state, requests, Some(completion), events)
    {
        // `move_objects_simultaneously_then` owns completion for both its
        // synchronous and replacement-paused paths. Calling `finish_delivery`
        // here as well would run the searched-this-way shuffle tail twice.
        BatchMoveResult::Done | BatchMoveResult::NeedsChoice => Ok(()),
    }
}

fn scoped_shuffle_placement(
    position: LibraryPosition,
    selections: &[(PlayerId, Vec<ObjectIncarnationRef>)],
    frozen_dispositions: &[crate::types::game_state::FrozenScopedSearchFoundDisposition],
) -> ScopedShufflePlacement {
    let survivors = frozen_dispositions
        .iter()
        .filter(|row| {
            matches!(row.disposition, SearchFoundDisposition::Original)
                && !frozen_dispositions.iter().any(|other| {
                    other.identity == row.identity
                        && matches!(other.disposition, SearchFoundDisposition::Modified(_))
                })
                && selections.iter().any(|(searcher, identities)| {
                    *searcher == row.searcher && identities.contains(&row.identity)
                })
        })
        .map(|row| (row.searcher, row.identity))
        .collect();
    ScopedShufflePlacement {
        position,
        survivors,
    }
}

fn is_live_placement_survivor(
    state: &GameState,
    searcher: PlayerId,
    identity: ObjectIncarnationRef,
) -> bool {
    state
        .objects
        .get(&identity.object_id)
        .is_some_and(|object| {
            object.incarnation == identity.incarnation
                && state.object_in_players_zone(object, Zone::Library, searcher)
                && state.library_of(searcher).contains(&identity.object_id)
        })
}

/// CR 701.24b: Shuffle each participating library except its surviving finds,
/// then place the survivors within the library they were found in.
pub(crate) fn shuffle_then_place(
    state: &mut GameState,
    search_keys: &[PlayerId],
    placement: ScopedShufflePlacement,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let participants: Vec<_> = crate::game::players::apnap_order(state)
        .into_iter()
        .filter(|searcher| search_keys.contains(searcher))
        .collect();
    let mut shuffled_piles = std::collections::HashSet::new();
    for &searcher in &participants {
        let pile = state.zone_storage_seat(Zone::Library, searcher);
        // CR 400.1 (as modified by the shared-library format) + CR 101.2:
        // One player shuffles the shared pile, as with a wheel. Apply the ordinary
        // Shuffle prohibition to the actor and use the first eligible APNAP searcher.
        if super::shuffle::library_shuffle_is_suppressed(state, searcher)
            || !shuffled_piles.insert(pile)
        {
            continue;
        }
        let mut seen = std::collections::HashSet::new();
        let excluded: Vec<_> = placement
            .survivors
            .iter()
            .filter(|&&(player, identity)| {
                participants.contains(&player)
                    && state.zone_storage_seat(Zone::Library, player) == pile
                    && is_live_placement_survivor(state, player, identity)
                    && seen.insert(identity.object_id)
            })
            .map(|(_, identity)| identity.object_id)
            .collect();
        crate::game::library::resolve_and_apply_library_shuffle_excluding(
            state, searcher, &excluded, events,
        )
        .map_err(|error| EffectError::InvalidParam(error.to_string()))?;
    }
    // CR 608.2f: Apply the placements in APNAP order. In a shared pile the
    // last searcher placing a card on top leaves their card uppermost.
    let to_place: Vec<_> = participants
        .into_iter()
        .filter_map(|searcher| {
            placement.survivors.iter().find_map(|&(player, identity)| {
                (player == searcher && is_live_placement_survivor(state, searcher, identity))
                    .then_some(identity.object_id)
            })
        })
        .collect();
    // CR 608.2e + CR 701.20d: Validate the finds together. A reorder can
    // retire a shifted card's reveal and bump its incarnation during this same
    // synchronous step, so use the current incarnation when placing it.
    for id in to_place {
        let identity = ObjectIncarnationRef::from_object(&state.objects[&id]);
        zone_pipeline::place_within_own_library(state, identity, &placement.position, events);
    }
    Ok(())
}

pub(crate) fn finish_delivery_tail(
    state: &mut GameState,
    player: PlayerId,
    source_id: ObjectId,
    kind: EffectKind,
    after_scope: Option<Box<ResolvedAbility>>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    events.push(GameEvent::EffectResolved {
        kind,
        source_id,
        subject: None,
    });
    set_priority(state, player);
    if let Some(after_scope) = after_scope {
        resolve_ability_chain(state, &after_scope, events, 1)?;
    }
    Ok(())
}

fn set_priority(state: &mut GameState, player: PlayerId) {
    state.waiting_for = WaitingFor::Priority { player };
    state.priority_player = player;
}

/// CR 800.4a + CR 101.4: continue the typed APNAP cursor after elimination
/// removed the participant who owned its current prompt. All participant and
/// exact-object pruning happens in `elimination` before this entry point.
pub(crate) fn resume_after_elimination(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Some(pending) = state.pending_scoped_library_search.as_ref() else {
        return Ok(());
    };
    if pending.current_player().is_some() {
        return Ok(());
    }
    match pending.phase {
        ScopedLibrarySearchPhase::CollectAcceptance { .. } => advance_acceptance(state, events),
        ScopedLibrarySearchPhase::CollectSelections { .. } => advance_selection(state, events),
        ScopedLibrarySearchPhase::Delivering { .. } => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::engine::apply_as_current;
    use crate::game::zones::create_object;
    use crate::types::ability::{PlayerFilter, QuantityExpr, SearchSelectionConstraint};
    use crate::types::actions::GameAction;
    use crate::types::game_state::GameState;
    use crate::types::identifiers::CardId;
    use crate::types::resolution::OptionalEffectFrame;

    fn three_player_scoped_search(reveal: bool) -> (GameState, ResolvedAbility, Vec<ObjectId>) {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        let source = create_object(
            &mut state,
            CardId(60),
            PlayerId(2),
            "Three-player scoped source".to_string(),
            Zone::Battlefield,
        );
        let cards = (0..3)
            .map(|index| {
                create_object(
                    &mut state,
                    CardId(61 + index as u64),
                    PlayerId(index),
                    format!("P{index} library card"),
                    Zone::Library,
                )
            })
            .collect();
        let delivery = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Hand,
                target: TargetFilter::ParentTarget,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: Vec::new(),
                conditional_enter_with_counters: Vec::new(),
                face_down_profile: None,
                enters_modified_if: None,
            },
            Vec::new(),
            source,
            PlayerId(2),
        );
        let search = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                reveal,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                source_zones: vec![Zone::Library],
            },
            Vec::new(),
            source,
            PlayerId(2),
        )
        .sub_ability(delivery);
        (state, search, cards)
    }

    /// Supplemental hostile state staging; no player can act mid-resolution.
    #[test]
    fn scoped_submission_rechecks_prepared_identity_and_zone() {
        for stale_case in 0..4 {
            let (mut state, search, cards) = three_player_scoped_search(false);
            let sibling = create_object(
                &mut state,
                CardId(90),
                PlayerId(0),
                "Live sibling".to_string(),
                Zone::Library,
            );
            start(&mut state, &search, &[PlayerId(0)], None, &mut Vec::new()).unwrap();
            assert!(
                matches!(&state.waiting_for, WaitingFor::SearchChoice { player: PlayerId(0), cards: offered, .. }
                if offered.contains(&cards[0]) && offered.contains(&sibling))
            );
            let legal = GameAction::SelectCards {
                cards: vec![cards[0]],
            };
            assert!(!crate::ai_support::structurally_valid_search_selection(
                &state, &legal
            ));
            let mut control = state.clone();
            apply_as_current(&mut control, legal.clone()).unwrap();
            assert_eq!(control.objects[&cards[0]].zone, Zone::Hand);
            assert!(control.pending_scoped_library_search.is_none());
            assert!(matches!(control.waiting_for, WaitingFor::Priority { .. }));
            // CR 400.7: numeric membership cannot substitute for prepared identity.
            match stale_case {
                0 => state.objects.get_mut(&cards[0]).unwrap().incarnation += 1,
                1 => {
                    let pending = state.pending_scoped_library_search.as_ref().unwrap();
                    let ScopedLibrarySearchPhase::CollectSelections {
                        prepared_choices, ..
                    } = &pending.phase
                    else {
                        unreachable!()
                    };
                    let prepared_identity = *prepared_choices[0]
                        .candidates
                        .iter()
                        .find(|candidate| candidate.object_id == cards[0])
                        .unwrap();
                    assert_eq!(
                        prepared_identity,
                        ObjectIncarnationRef::from_object(&state.objects[&cards[0]])
                    );
                    assert_eq!(state.objects[&cards[0]].zone, Zone::Library);
                    assert!(state.library_of(PlayerId(0)).contains(&cards[0]));
                    // CR 400.7: a real zone departure changes incarnation as well
                    // as zone containers; keep the already-published prompt stale.
                    crate::game::zones::move_to_zone(
                        &mut state,
                        cards[0],
                        Zone::Graveyard,
                        &mut Vec::new(),
                    );
                    // Finish the staged move's action-scoped sidecars before
                    // snapshotting rejection: apply clears these before its
                    // rollback snapshot, without changing active search authority.
                    state.clear_completed_hidden_search_audiences();
                    assert_eq!(state.objects[&cards[0]].zone, Zone::Graveyard);
                    assert!(!state.library_of(PlayerId(0)).contains(&cards[0]));
                    assert!(state.graveyard_of(PlayerId(0)).contains(&cards[0]));
                    let current = ObjectIncarnationRef::from_object(&state.objects[&cards[0]]);
                    assert_eq!(current.object_id, prepared_identity.object_id);
                    assert_ne!(current.incarnation, prepared_identity.incarnation);
                    let pending = state.pending_scoped_library_search.as_ref().unwrap();
                    let ScopedLibrarySearchPhase::CollectSelections {
                        prepared_choices, ..
                    } = &pending.phase
                    else {
                        unreachable!()
                    };
                    assert!(prepared_choices[0].candidates.contains(&prepared_identity));
                    assert!(
                        matches!(&state.waiting_for, WaitingFor::SearchChoice { player: PlayerId(0), cards: offered, .. }
                        if offered.contains(&cards[0]) && offered.contains(&sibling))
                    );
                }
                2 => {
                    state.objects.remove(&cards[0]);
                }
                3 => {
                    let pending = state.pending_scoped_library_search.as_mut().unwrap();
                    let ScopedLibrarySearchPhase::CollectSelections {
                        prepared_choices, ..
                    } = &mut pending.phase
                    else {
                        unreachable!()
                    };
                    prepared_choices[0]
                        .candidates
                        .retain(|candidate| candidate.object_id != cards[0]);
                }
                _ => unreachable!(),
            }
            let before = serde_json::to_value(&state).unwrap();
            let result = apply_as_current(&mut state, legal);
            assert!(
                matches!(
                    &result,
                    Err(crate::game::engine::EngineError::InvalidAction(_))
                ),
                "stale case {stale_case}: expected rejection, got {result:?}"
            );
            assert_eq!(serde_json::to_value(&state).unwrap(), before);
            apply_as_current(
                &mut state,
                GameAction::SelectCards {
                    cards: vec![sibling],
                },
            )
            .unwrap();
            assert_eq!(state.objects[&sibling].zone, Zone::Hand);
            assert!(state.pending_scoped_library_search.is_none());
            assert!(state.stack.is_empty());
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        }
    }

    #[test]
    fn ordinary_optional_frame_prevents_scoped_protocol_prompt_collision() {
        let (mut state, mut scoped_search, _) = three_player_scoped_search(true);
        scoped_search.optional = true;
        let mut events = Vec::new();
        start(
            &mut state,
            &scoped_search,
            &[PlayerId(0)],
            None,
            &mut events,
        )
        .expect("scoped search starts its acceptance prompt");

        let mut ordinary_optional = scoped_search.clone();
        ordinary_optional.optional = true;
        ordinary_optional.set_controller_recursive(PlayerId(0));
        state.push_optional_effect_frame(OptionalEffectFrame {
            parked_poll: None,
            ability: Box::new(ordinary_optional),
            trigger_event: None,
            trigger_events: Vec::new(),
            trigger_match_count: None,
            damage_total: None,
            return_result_occurrence: None,
            replacement_action: None,
            prompt_owner: crate::types::OptionalEffectPromptOwner::Frame,
        });

        apply_as_current(
            &mut state,
            GameAction::DecideOptionalEffect { accept: true },
        )
        .expect("the ordinary optional effect owns the player action");

        assert!(state.pending_scoped_library_search.is_some());
        assert!(state.active_optional_effect_frame().is_none());
    }

    /// The scoped (multi-player) search protocol records each
    /// searcher's `SearchedLibrary` action exactly once — this is the
    /// scoped-protocol counterpart to `player_actions_this_way_accumulates_
    /// across_player_scope_iterations`, which exercises the sequential
    /// per-player path instead.
    #[test]
    fn nonoptional_scoped_search_records_each_searcher_once() {
        let (mut state, mut scoped_search, _) = three_player_scoped_search(true);
        scoped_search.player_scope = Some(PlayerFilter::All);
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &scoped_search, &mut events, 0)
            .expect("nonoptional all-player scoped search resolves");

        assert!(
            state.pending_scoped_library_search.is_some(),
            "the scoped protocol, not the sequential path, must have run"
        );

        let action = crate::types::events::PlayerActionKind::SearchedLibrary;
        for player in [PlayerId(0), PlayerId(1), PlayerId(2)] {
            assert_eq!(
                state
                    .player_actions_this_turn
                    .iter()
                    .filter(|entry| **entry == (player, action))
                    .count(),
                1,
                "{player:?} must be recorded exactly once"
            );
        }
    }

    /// The batch shortcut is deliberately limited to the two delivery shapes
    /// whose visible information and movement timing it implements itself.
    #[test]
    fn simultaneous_delivery_accepts_only_unrevealed_battlefield_or_revealed_hand() {
        let (_, revealed_hand, _) = three_player_scoped_search(true);
        assert!(
            supports_simultaneous_delivery(&revealed_hand),
            "a revealed plain library-to-hand delivery is batch-safe"
        );

        let (_, unrevealed_hand, _) = three_player_scoped_search(false);
        assert!(
            !supports_simultaneous_delivery(&unrevealed_hand),
            "an unrevealed library-to-hand delivery is outside the shortcut"
        );

        let (_, mut revealed_battlefield, _) = three_player_scoped_search(true);
        let delivery = revealed_battlefield
            .sub_ability
            .as_deref_mut()
            .expect("fixture supplies a delivery child");
        let Effect::ChangeZone { destination, .. } = &mut delivery.effect else {
            panic!("fixture delivery must be ChangeZone");
        };
        *destination = Zone::Battlefield;
        assert!(
            !supports_simultaneous_delivery(&revealed_battlefield),
            "a revealed library-to-battlefield delivery is outside the shortcut"
        );

        let (_, mut unrevealed_battlefield, _) = three_player_scoped_search(false);
        let delivery = unrevealed_battlefield
            .sub_ability
            .as_deref_mut()
            .expect("fixture supplies a delivery child");
        let Effect::ChangeZone { destination, .. } = &mut delivery.effect else {
            panic!("fixture delivery must be ChangeZone");
        };
        *destination = Zone::Battlefield;
        assert!(
            supports_simultaneous_delivery(&unrevealed_battlefield),
            "the established plain library-to-battlefield shortcut remains valid"
        );
    }

    /// A child rider cannot be represented by the typed batch move request.
    /// The scoped protocol must reject it and leave the ordinary resolver to
    /// execute both the delivery and its rider.
    #[test]
    fn delivery_rider_fails_closed_to_the_sequential_scope_resolver() {
        let player = PlayerId(0);
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            player,
            "Scoped search source".to_string(),
            Zone::Battlefield,
        );
        let land = create_object(
            &mut state,
            CardId(2),
            player,
            "Library land".to_string(),
            Zone::Library,
        );

        let rider = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 3 },
                player: TargetFilter::Controller,
            },
            vec![],
            source,
            player,
        );
        let delivery = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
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
            vec![],
            source,
            player,
        )
        .sub_ability(rider);
        let mut ability = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                source_zones: vec![Zone::Library],
            },
            vec![],
            source,
            player,
        )
        .sub_ability(delivery);
        ability.player_scope = Some(PlayerFilter::Controller);

        assert!(
            !supports_simultaneous_delivery(&ability),
            "a delivery child with a rider must not enter the batch shortcut"
        );

        let starting_life = state.players[player.0 as usize].life;
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0)
            .expect("the established scoped resolver must accept the richer chain");
        assert!(matches!(state.waiting_for, WaitingFor::SearchChoice { .. }));
        assert!(
            state.pending_scoped_library_search.is_none(),
            "the rejected shape must not leave a simultaneous-search pending state"
        );

        apply_as_current(&mut state, GameAction::SelectCards { cards: vec![land] })
            .expect("the ordinary search choice must deliver the selected card");
        assert_eq!(state.objects[&land].zone, Zone::Battlefield);
        assert_eq!(
            state.players[player.0 as usize].life,
            starting_life + 3,
            "the delivery rider must run through the fallback continuation"
        );
    }

    #[test]
    fn prepares_all_searchers_before_first_choice_and_moves_only_after_final_choice() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        let source = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Scoped source".to_string(),
            Zone::Battlefield,
        );
        let selected: Vec<_> = (0..3)
            .map(|index| {
                create_object(
                    &mut state,
                    CardId(20 + index as u64),
                    PlayerId(index as u8),
                    format!("Search card {index}"),
                    Zone::Library,
                )
            })
            .collect();
        let delivery = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::ParentTarget,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: Vec::new(),
                conditional_enter_with_counters: Vec::new(),
                face_down_profile: None,
                enters_modified_if: None,
            },
            Vec::new(),
            source,
            PlayerId(0),
        );
        let search = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                source_zones: vec![Zone::Library],
            },
            Vec::new(),
            source,
            PlayerId(0),
        )
        .sub_ability(delivery);
        let mut events = Vec::new();

        start(
            &mut state,
            &search,
            &[PlayerId(0), PlayerId(1), PlayerId(2)],
            None,
            &mut events,
        )
        .unwrap();

        assert_eq!(state.active_library_searches.iter().count(), 3);
        assert_eq!(state.active_search_decision_controls.iter().count(), 3);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::HiddenSearchViewed { .. }))
                .count(),
            3
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::SearchChoice {
                player: PlayerId(0),
                ..
            }
        ));

        for (index, object_id) in selected.iter().copied().enumerate() {
            apply_as_current(
                &mut state,
                GameAction::SelectCards {
                    cards: vec![object_id],
                },
            )
            .unwrap();
            if index < selected.len() - 1 {
                assert!(selected
                    .iter()
                    .all(|id| state.objects[id].zone == Zone::Library));
            }
        }
        assert!(selected
            .iter()
            .all(|id| state.objects[id].zone == Zone::Battlefield));
        assert!(state.active_library_searches.is_empty());
        assert!(state.active_search_decision_controls.is_empty());
    }

    #[test]
    fn reveal_waits_for_every_apnap_selection_and_shared_delivery() {
        let (mut state, search, cards) = three_player_scoped_search(true);
        let mut start_events = Vec::new();
        start(
            &mut state,
            &search,
            &[PlayerId(0), PlayerId(1), PlayerId(2)],
            None,
            &mut start_events,
        )
        .unwrap();

        for (index, card) in cards.iter().copied().enumerate() {
            let result =
                apply_as_current(&mut state, GameAction::SelectCards { cards: vec![card] })
                    .unwrap();
            let revealed: Vec<_> = result
                .events
                .iter()
                .filter_map(|event| match event {
                    GameEvent::CardsRevealed { card_ids, .. } => Some(card_ids.clone()),
                    _ => None,
                })
                .collect();
            if index < cards.len() - 1 {
                assert!(revealed.is_empty());
                assert!(cards
                    .iter()
                    .all(|object_id| state.objects[object_id].zone == Zone::Library));
            } else {
                assert_eq!(revealed.len(), cards.len());
                assert!(cards.iter().all(|object_id| {
                    revealed
                        .iter()
                        .any(|card_ids| card_ids == &vec![*object_id])
                }));
            }
        }
        assert!(cards
            .iter()
            .all(|object_id| state.objects[object_id].zone == Zone::Hand));
        assert_eq!(state.last_revealed_ids, cards);
    }

    #[test]
    fn successive_scoped_reveal_batches_replace_last_revealed_context() {
        use crate::types::game_state::FrozenScopedSearchFoundDisposition;
        use crate::types::identifiers::ObjectIncarnationRef;
        use crate::types::proposed_event::SearchFoundDisposition;

        let (mut state, search, first_cards) = three_player_scoped_search(true);
        let pending_for = |state: &GameState, ability: ResolvedAbility, cards: &[ObjectId]| {
            let selected: Vec<_> = cards
                .iter()
                .enumerate()
                .map(|(index, card)| {
                    (
                        PlayerId(index as u8),
                        ObjectIncarnationRef::from_object(&state.objects[card]),
                    )
                })
                .collect();
            PendingScopedLibrarySearch {
                completion: Default::default(),
                ability: Box::new(ability),
                phase: ScopedLibrarySearchPhase::CollectSelections {
                    prepared_choices: Vec::new(),
                    next_selection_index: 0,
                    current_player: None,
                    selections: selected
                        .iter()
                        .map(|(player, identity)| (*player, vec![*identity]))
                        .collect(),
                    frozen_dispositions: selected
                        .iter()
                        .map(|(searcher, identity)| FrozenScopedSearchFoundDisposition {
                            searcher: *searcher,
                            identity: *identity,
                            disposition: SearchFoundDisposition::Original,
                        })
                        .collect(),
                    pending_reveals: selected
                        .iter()
                        .map(|(player, identity)| (*player, vec![*identity]))
                        .collect(),
                },
                after_scope: None,
            }
        };

        state.pending_scoped_library_search =
            Some(pending_for(&state, search.clone(), &first_cards));
        deliver_collected_cards(&mut state, &mut Vec::new()).unwrap();
        assert_eq!(state.last_revealed_ids, first_cards);

        let second_cards: Vec<_> = (0..3)
            .map(|index| {
                create_object(
                    &mut state,
                    CardId(70 + index as u64),
                    PlayerId(index),
                    format!("Second P{index} library card"),
                    Zone::Library,
                )
            })
            .collect();
        state.pending_scoped_library_search = Some(pending_for(&state, search, &second_cards));
        deliver_collected_cards(&mut state, &mut Vec::new()).unwrap();

        assert_eq!(state.last_revealed_ids, second_cards);
        assert!(first_cards
            .iter()
            .all(|card| !state.last_revealed_ids.contains(card)));
    }

    #[test]
    fn eliminating_current_selection_player_advances_without_skipping() {
        let (mut state, search, _cards) = three_player_scoped_search(false);
        let mut events = Vec::new();
        start(
            &mut state,
            &search,
            &[PlayerId(0), PlayerId(1), PlayerId(2)],
            None,
            &mut events,
        )
        .unwrap();

        crate::game::elimination::eliminate_player(
            &mut state,
            PlayerId(0),
            crate::types::events::LossReason::Conceded,
            &mut events,
        );

        assert!(matches!(
            state.waiting_for,
            WaitingFor::SearchChoice {
                player: PlayerId(1),
                ..
            }
        ));
    }

    #[test]
    fn eliminating_earlier_selection_player_preserves_current_cursor() {
        let (mut state, search, cards) = three_player_scoped_search(false);
        let mut events = Vec::new();
        start(
            &mut state,
            &search,
            &[PlayerId(0), PlayerId(1), PlayerId(2)],
            None,
            &mut events,
        )
        .unwrap();
        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![cards[0]],
            },
        )
        .unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::SearchChoice {
                player: PlayerId(1),
                ..
            }
        ));

        crate::game::elimination::eliminate_player(
            &mut state,
            PlayerId(0),
            crate::types::events::LossReason::Conceded,
            &mut events,
        );

        assert!(matches!(
            state.waiting_for,
            WaitingFor::SearchChoice {
                player: PlayerId(1),
                ..
            }
        ));
        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![cards[1]],
            },
        )
        .unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::SearchChoice {
                player: PlayerId(2),
                ..
            }
        ));
    }

    fn staged_shuffle_placement() -> (
        GameState,
        BatchCompletion,
        Vec<(PlayerId, ObjectIncarnationRef)>,
    ) {
        let (mut state, mut ability, _) = three_player_scoped_search(false);
        ability.controller = PlayerId(0);
        let survivors: Vec<_> = [PlayerId(1), PlayerId(2)]
            .into_iter()
            .map(|searcher| {
                let found = create_object(
                    &mut state,
                    CardId(100),
                    searcher,
                    "Found card".into(),
                    Zone::Library,
                );
                (
                    searcher,
                    ObjectIncarnationRef::from_object(&state.objects[&found]),
                )
            })
            .collect();
        let search_keys = vec![PlayerId(2), PlayerId(1)];
        let resume = BatchCompletion::LibrarySearchDeliverySettled {
            resume: LibrarySearchDeliveryResume::Scoped {
                player: ability.controller,
                source_id: ability.source_id,
                search_keys: search_keys.clone(),
                grants: Vec::new(),
                after_scope: None,
            },
        };
        state.pending_scoped_library_search = Some(PendingScopedLibrarySearch {
            ability: Box::new(ability),
            completion: ScopedLibrarySearchCompletion::ShuffleThenPlace {
                position: LibraryPosition::Top,
            },
            phase: ScopedLibrarySearchPhase::Delivering {
                search_keys,
                placement: Some(ScopedShufflePlacement {
                    position: LibraryPosition::Top,
                    survivors: survivors.clone(),
                }),
            },
            after_scope: None,
        });
        (state, resume, survivors)
    }

    #[test]
    fn scoped_shuffle_placement_resume_finishes_once_with_or_without_suppression() {
        for suppressed in [false, true] {
            let (mut state, resume, survivors) = staged_shuffle_placement();
            if suppressed {
                use crate::types::ability::{ControllerRef, StaticDefinition, TypedFilter};
                use crate::types::statics::StaticMode;
                let source = create_object(
                    &mut state,
                    CardId(101),
                    PlayerId(1),
                    "Staged prohibition".into(),
                    Zone::Battlefield,
                );
                state
                    .objects
                    .get_mut(&source)
                    .unwrap()
                    .static_definitions
                    .push(
                        StaticDefinition::new(StaticMode::Other("CantShuffle".into())).affected(
                            TargetFilter::Typed(
                                TypedFilter::default().controller(ControllerRef::You),
                            ),
                        ),
                    );
            }
            for (searcher, identity) in &survivors {
                assert_ne!(
                    state.library_of(*searcher).front(),
                    Some(&identity.object_id)
                );
            }

            let source_id = state
                .pending_scoped_library_search
                .as_ref()
                .unwrap()
                .ability
                .source_id;
            let mut events = Vec::new();
            assert!(matches!(
                crate::game::engine_resolution_choices::run_batch_completion(
                    &mut state,
                    resume,
                    &mut events
                ),
                BatchMoveResult::Done
            ));
            let event_players: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    GameEvent::PlayerPerformedAction {
                        player_id,
                        action: PlayerActionKind::ShuffledLibrary,
                        ..
                    } => Some(*player_id),
                    _ => None,
                })
                .collect();
            let receipts: Vec<_> = state
                .resolved_rules_journal
                .entries()
                .iter()
                .filter_map(|entry| match &entry.command {
                    Some(
                        crate::types::resolved_commands::ResolvedRulesCommand::LibraryShuffle(
                            receipt,
                        ),
                    ) => Some((receipt.player, receipt.excluded.as_slice())),
                    _ => None,
                })
                .collect();
            let expected = if suppressed {
                &survivors[1..]
            } else {
                &survivors[..]
            };
            assert_eq!(
                event_players,
                expected
                    .iter()
                    .map(|(player, _)| *player)
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                receipts,
                expected
                    .iter()
                    .map(|(player, identity)| (*player, std::slice::from_ref(&identity.object_id)))
                    .collect::<Vec<_>>()
            );
            for (searcher, identity) in survivors {
                assert_eq!(
                    state.library_of(searcher).front(),
                    Some(&identity.object_id)
                );
            }
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(event, GameEvent::EffectResolved {
                kind: EffectKind::PutAtLibraryPosition, source_id: id, ..
            } if *id == source_id))
                    .count(),
                1
            );
            assert!(matches!(
                state.waiting_for,
                WaitingFor::Priority {
                    player: PlayerId(0)
                }
            ));
            assert!(state.pending_scoped_library_search.is_none());
            assert!(state.active_batch_delivery().is_none());
        }
    }

    #[test]
    fn scoped_shuffle_placement_construction_keeps_only_original_found_survivors() {
        use crate::types::game_state::FrozenScopedSearchFoundDisposition;
        use crate::types::proposed_event::BoundSearchFoundDisposition;

        let (_, _, survivors) = staged_shuffle_placement();
        let modified = SearchFoundDisposition::Modified(BoundSearchFoundDisposition {
            destination: Zone::Exile,
            source: ObjectIncarnationRef::of(ObjectId(900), 0),
            grant: None,
            actor: Default::default(),
        });
        let selections = vec![
            (survivors[0].0, vec![survivors[0].1]),
            (survivors[1].0, vec![]),
        ];
        let mut frozen = vec![
            FrozenScopedSearchFoundDisposition {
                searcher: survivors[0].0,
                identity: survivors[0].1,
                disposition: SearchFoundDisposition::Original,
            },
            FrozenScopedSearchFoundDisposition {
                searcher: survivors[1].0,
                identity: survivors[1].1,
                disposition: modified.clone(),
            },
        ];
        assert_eq!(
            scoped_shuffle_placement(LibraryPosition::Top, &selections, &frozen).survivors,
            survivors[..1]
        );

        frozen[1].identity = frozen[0].identity;
        assert!(
            scoped_shuffle_placement(LibraryPosition::Top, &selections, &frozen)
                .survivors
                .is_empty(),
            "a replacement for the same shared find also removes the original placement"
        );

        frozen[0].disposition = modified;
        let empty_selections = vec![(survivors[0].0, vec![]), (survivors[1].0, vec![])];
        assert!(
            scoped_shuffle_placement(LibraryPosition::Top, &empty_selections, &frozen)
                .survivors
                .is_empty()
        );
    }

    #[test]
    fn scoped_shuffle_placement_restore_validates_survivors_and_completion() {
        let (state, _, survivors) = staged_shuffle_placement();
        let pending = state.pending_scoped_library_search.unwrap();
        let wire = serde_json::to_value(&pending).unwrap();
        assert_eq!(
            serde_json::from_value::<PendingScopedLibrarySearch>(wire.clone()).unwrap(),
            pending
        );
        for rows in [
            vec![survivors[0], (survivors[0].0, survivors[1].1)],
            vec![(PlayerId(0), survivors[0].1)],
        ] {
            let mut invalid = wire.clone();
            invalid["phase"]["placement"]["survivors"] = serde_json::to_value(rows).unwrap();
            assert!(serde_json::from_value::<PendingScopedLibrarySearch>(invalid).is_err());
        }
        let mut shared = wire.clone();
        shared["phase"]["placement"]["survivors"] =
            serde_json::to_value([survivors[0], (survivors[1].0, survivors[0].1)]).unwrap();
        let restored =
            serde_json::from_value::<PendingScopedLibrarySearch>(shared.clone()).unwrap();
        assert_eq!(serde_json::to_value(restored).unwrap(), shared);

        let mut legacy = wire.clone();
        legacy.as_object_mut().unwrap().remove("completion");
        assert!(serde_json::from_value::<PendingScopedLibrarySearch>(legacy.clone()).is_err());
        let mut without_placement = wire;
        without_placement["phase"]
            .as_object_mut()
            .unwrap()
            .remove("placement");
        assert!(serde_json::from_value::<PendingScopedLibrarySearch>(without_placement).is_err());
        legacy["phase"].as_object_mut().unwrap().remove("placement");
        let restored =
            serde_json::from_value::<PendingScopedLibrarySearch>(legacy.clone()).unwrap();
        assert_eq!(restored.completion, ScopedLibrarySearchCompletion::Deliver);
        assert!(matches!(
            restored.phase,
            ScopedLibrarySearchPhase::Delivering {
                placement: None,
                ..
            }
        ));
        assert_eq!(serde_json::to_value(restored).unwrap(), legacy);

        let mut collecting = legacy;
        collecting["phase"] = serde_json::json!({
            "type": "collect_acceptance",
            "remaining_players": [],
            "accepted_players": [],
            "acceptance_authorities": [],
            "current_player": null
        });
        let restored =
            serde_json::from_value::<PendingScopedLibrarySearch>(collecting.clone()).unwrap();
        assert_eq!(restored.completion, ScopedLibrarySearchCompletion::Deliver);
        assert_eq!(serde_json::to_value(restored).unwrap(), collecting);
    }

    #[test]
    fn scoped_phase_deserialization_rejects_duplicate_delivery_keys() {
        let (_state, ability, _cards) = three_player_scoped_search(false);
        let pending = PendingScopedLibrarySearch {
            completion: Default::default(),
            ability: Box::new(ability),
            phase: ScopedLibrarySearchPhase::Delivering {
                placement: None,
                search_keys: vec![PlayerId(0)],
            },
            after_scope: None,
        };
        let mut wire = serde_json::to_value(pending).unwrap();
        wire["phase"]["search_keys"] = serde_json::json!([0, 0]);

        assert!(serde_json::from_value::<PendingScopedLibrarySearch>(wire).is_err());
    }

    #[test]
    fn optional_group_collects_every_answer_before_any_hidden_look() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(30),
            PlayerId(0),
            "Optional scoped source".to_string(),
            Zone::Battlefield,
        );
        create_object(
            &mut state,
            CardId(31),
            PlayerId(0),
            "P0 card".to_string(),
            Zone::Library,
        );
        create_object(
            &mut state,
            CardId(32),
            PlayerId(1),
            "P1 card".to_string(),
            Zone::Library,
        );
        let delivery = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::ParentTarget,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: Vec::new(),
                conditional_enter_with_counters: Vec::new(),
                face_down_profile: None,
                enters_modified_if: None,
            },
            Vec::new(),
            source,
            PlayerId(0),
        );
        let mut search = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                source_zones: vec![Zone::Library],
            },
            Vec::new(),
            source,
            PlayerId(0),
        )
        .sub_ability(delivery);
        search.optional = true;
        let mut events = Vec::new();
        start(
            &mut state,
            &search,
            &[PlayerId(0), PlayerId(1)],
            None,
            &mut events,
        )
        .unwrap();
        assert!(state.active_library_searches.is_empty());
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::HiddenSearchViewed { .. })));

        apply_as_current(
            &mut state,
            GameAction::DecideOptionalEffect { accept: true },
        )
        .unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::OptionalEffectChoice {
                player: PlayerId(1),
                ..
            }
        ));
        assert!(state.active_library_searches.is_empty());
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::HiddenSearchViewed { .. })));

        apply_as_current(
            &mut state,
            GameAction::DecideOptionalEffect { accept: false },
        )
        .unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::SearchChoice {
                player: PlayerId(0),
                ..
            }
        ));
        assert!(state.active_library_searches.get(&PlayerId(0)).is_some());
        assert!(state.active_library_searches.get(&PlayerId(1)).is_none());
    }

    #[test]
    fn shared_object_dispositions_use_apnap_over_storage_order() {
        use crate::types::game_state::FrozenScopedSearchFoundDisposition;
        use crate::types::identifiers::ObjectIncarnationRef;
        use crate::types::proposed_event::{BoundSearchFoundDisposition, SearchFoundDisposition};

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(40),
            PlayerId(0),
            "Scoped source".to_string(),
            Zone::Battlefield,
        );
        let shared = create_object(
            &mut state,
            CardId(41),
            PlayerId(0),
            "Shared found card".to_string(),
            Zone::Library,
        );
        let delivery = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::ParentTarget,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: Vec::new(),
                conditional_enter_with_counters: Vec::new(),
                face_down_profile: None,
                enters_modified_if: None,
            },
            Vec::new(),
            source,
            PlayerId(0),
        );
        let search = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                source_zones: vec![Zone::Library],
            },
            Vec::new(),
            source,
            PlayerId(0),
        )
        .sub_ability(delivery);
        let identity = ObjectIncarnationRef::from_object(&state.objects[&shared]);
        let replacement_source = ObjectIncarnationRef::from_object(&state.objects[&source]);
        state.pending_scoped_library_search = Some(PendingScopedLibrarySearch {
            completion: Default::default(),
            ability: Box::new(search),
            phase: ScopedLibrarySearchPhase::CollectSelections {
                prepared_choices: Vec::new(),
                next_selection_index: 0,
                current_player: None,
                selections: vec![(PlayerId(0), vec![identity]), (PlayerId(1), vec![identity])],
                frozen_dispositions: vec![
                    FrozenScopedSearchFoundDisposition {
                        searcher: PlayerId(1),
                        identity,
                        disposition: SearchFoundDisposition::Modified(
                            BoundSearchFoundDisposition {
                                destination: Zone::Hand,
                                source: replacement_source,
                                grant: None,
                                actor: Default::default(),
                            },
                        ),
                    },
                    FrozenScopedSearchFoundDisposition {
                        searcher: PlayerId(0),
                        identity,
                        disposition: SearchFoundDisposition::Modified(
                            BoundSearchFoundDisposition {
                                destination: Zone::Exile,
                                source: replacement_source,
                                grant: None,
                                actor: Default::default(),
                            },
                        ),
                    },
                ],
                pending_reveals: Vec::new(),
            },
            after_scope: None,
        });
        let mut events = Vec::new();

        deliver_collected_cards(&mut state, &mut events).unwrap();
        // CR 608.2f + CR 614.6: the active player's move consumes the incarnation.
        assert_eq!(state.objects[&shared].zone, Zone::Exile);
    }

    #[test]
    fn heterogeneous_scoped_dispositions_park_as_one_exact_simultaneous_batch() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, ReplacementDefinition, ReplacementMode,
        };
        use crate::types::game_state::FrozenScopedSearchFoundDisposition;
        use crate::types::identifiers::ObjectIncarnationRef;
        use crate::types::proposed_event::{BoundSearchFoundDisposition, SearchFoundDisposition};
        use crate::types::replacements::ReplacementEvent;

        let (mut state, search, cards) = three_player_scoped_search(false);
        let source = ObjectIncarnationRef::from_object(&state.objects[&search.source_id]);
        let first = ObjectIncarnationRef::from_object(&state.objects[&cards[0]]);
        let second = ObjectIncarnationRef::from_object(&state.objects[&cards[1]]);
        let redirect_source = create_object(
            &mut state,
            CardId(99),
            PlayerId(2),
            "Optional hand redirect".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&redirect_source)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .mode(ReplacementMode::Optional { decline: None })
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::ChangeZone {
                            actor: crate::types::ability::LibraryInstructionActor::Controller,
                            library_shuffle: Default::default(),
                            origin: None,
                            destination: Zone::Graveyard,
                            target: TargetFilter::Any,
                            owner_library: false,
                            enter_transformed: false,
                            enters_under: None,
                            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                            enters_attacking: false,
                            up_to: false,
                            enter_with_counters: Vec::new(),
                            conditional_enter_with_counters: Vec::new(),
                            face_down_profile: None,
                            enters_modified_if: None,
                        },
                    ))
                    .destination_zone(Zone::Hand),
            );
        state.pending_scoped_library_search = Some(PendingScopedLibrarySearch {
            completion: Default::default(),
            ability: Box::new(search),
            phase: ScopedLibrarySearchPhase::CollectSelections {
                prepared_choices: Vec::new(),
                next_selection_index: 0,
                current_player: None,
                selections: vec![(PlayerId(0), vec![first]), (PlayerId(1), vec![second])],
                frozen_dispositions: vec![
                    FrozenScopedSearchFoundDisposition {
                        searcher: PlayerId(0),
                        identity: first,
                        disposition: SearchFoundDisposition::Original,
                    },
                    FrozenScopedSearchFoundDisposition {
                        searcher: PlayerId(1),
                        identity: second,
                        disposition: SearchFoundDisposition::Modified(
                            BoundSearchFoundDisposition {
                                destination: Zone::Exile,
                                source,
                                grant: None,
                                // CR 608.2c: the searcher exiles the card they find.
                                actor:
                                    crate::types::ability::LibraryInstructionActor::LibraryPlayer,
                            },
                        ),
                    },
                ],
                pending_reveals: Vec::new(),
            },
            after_scope: None,
        });

        let mut initial_events = Vec::new();
        deliver_collected_cards(&mut state, &mut initial_events).unwrap();

        assert!(
            initial_events.is_empty(),
            "partial batch events stay deferred"
        );
        let parked = state
            .active_batch_delivery()
            .expect("first heterogeneous member must park");
        assert_eq!(parked.attempted, vec![cards[0], cards[1]]);
        assert_eq!(parked.requests.len(), 1);
        assert_eq!(parked.requests[0].object_id, cards[1]);
        assert_eq!(parked.requests[0].destination, Zone::Exile);
        assert!(matches!(
            parked.requests[0].cause,
            crate::types::game_state::PendingBatchZoneChangeCause::Effect { source: saved }
                if saved == source.object_id
        ));

        let result = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
            .expect("decline the first member's optional redirect");

        assert_eq!(state.objects[&cards[0]].zone, Zone::Hand);
        assert_eq!(state.objects[&cards[1]].zone, Zone::Exile);
        // CR 608.2c: the batch delivery records the searching
        // player (P1) as the exiler of the redirected member; the member that
        // kept its original disposition records nobody. Synthetic: a
        // `LibraryPlayer` exile disposition bound onto a mixed scoped search.
        assert_eq!(state.objects[&cards[1]].exiled_by, Some(PlayerId(1)));
        assert_eq!(state.objects[&cards[0]].exiled_by, None);
        let moved: Vec<_> = result
            .events
            .iter()
            .filter_map(|event| match event {
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Library),
                    record,
                    ..
                } if [cards[0], cards[1]].contains(object_id) => Some((*object_id, record.to_zone)),
                _ => None,
            })
            .collect();
        assert_eq!(
            moved.len(),
            2,
            "the resumed action exposes both moves together"
        );
        assert!(state.pending_scoped_library_search.is_none());
        assert!(state.active_batch_delivery().is_none());
    }

    /// CR 614.6 ("A modified event occurs instead") + CR 608.2c: in a
    /// shared-library (Dandân) game, the searcher's exile of a found card that
    /// a replacement redirects to the hand leaves the card with its owner. The
    /// scoped batch delivery records the searcher as performer and, explicitly,
    /// no ownership input, so the redirect cannot make the searcher (P1) the
    /// receiver or owner of the P0-owned card.
    /// Synthetic: a `LibraryPlayer` exile disposition and a mandatory
    /// exile-to-hand redirect; no printed card redirects an exile to a hand.
    ///
    /// Revert sensitivity: letting the delivery read the performer as the
    /// ownership input sends the card to P1's hand, owned by P1.
    #[test]
    fn redirected_scoped_search_exile_keeps_the_found_cards_owner() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, ReplacementDefinition, ReplacementMode,
        };
        use crate::types::game_state::FrozenScopedSearchFoundDisposition;
        use crate::types::identifiers::ObjectIncarnationRef;
        use crate::types::proposed_event::{BoundSearchFoundDisposition, SearchFoundDisposition};
        use crate::types::replacements::ReplacementEvent;

        let (mut state, search, cards) = three_player_scoped_search(false);
        state.format_config = crate::types::format::FormatConfig::dandan();
        let source = ObjectIncarnationRef::from_object(&state.objects[&search.source_id]);
        let found = ObjectIncarnationRef::from_object(&state.objects[&cards[0]]);
        let redirect_source = create_object(
            &mut state,
            CardId(98),
            PlayerId(2),
            "Exile-to-hand redirect".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&redirect_source)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .mode(ReplacementMode::Mandatory)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::ChangeZone {
                            actor: crate::types::ability::LibraryInstructionActor::Controller,
                            library_shuffle: Default::default(),
                            origin: None,
                            destination: Zone::Hand,
                            target: TargetFilter::Any,
                            owner_library: false,
                            enter_transformed: false,
                            enters_under: None,
                            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                            enters_attacking: false,
                            up_to: false,
                            enter_with_counters: Vec::new(),
                            conditional_enter_with_counters: Vec::new(),
                            face_down_profile: None,
                            enters_modified_if: None,
                        },
                    ))
                    .destination_zone(Zone::Exile),
            );
        state.pending_scoped_library_search = Some(PendingScopedLibrarySearch {
            completion: Default::default(),
            ability: Box::new(search),
            phase: ScopedLibrarySearchPhase::CollectSelections {
                prepared_choices: Vec::new(),
                next_selection_index: 0,
                current_player: None,
                selections: vec![(PlayerId(1), vec![found])],
                frozen_dispositions: vec![FrozenScopedSearchFoundDisposition {
                    searcher: PlayerId(1),
                    identity: found,
                    disposition: SearchFoundDisposition::Modified(BoundSearchFoundDisposition {
                        destination: Zone::Exile,
                        source,
                        grant: None,
                        actor: crate::types::ability::LibraryInstructionActor::LibraryPlayer,
                    }),
                }],
                pending_reveals: Vec::new(),
            },
            after_scope: None,
        });

        deliver_collected_cards(&mut state, &mut Vec::new()).unwrap();

        // Reach-guard: the redirect applied.
        assert_eq!(state.objects[&cards[0]].zone, Zone::Hand);
        assert_eq!(state.objects[&cards[0]].owner, PlayerId(0));
        assert!(state.players[0].hand.contains(&cards[0]));
        assert!(!state.players[1].hand.contains(&cards[0]));
    }

    #[test]
    fn elimination_advances_the_current_acceptance_cursor() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        let source = create_object(
            &mut state,
            CardId(50),
            PlayerId(2),
            "Surviving scoped source".to_string(),
            Zone::Battlefield,
        );
        let delivery = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Hand,
                target: TargetFilter::ParentTarget,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: Vec::new(),
                conditional_enter_with_counters: Vec::new(),
                face_down_profile: None,
                enters_modified_if: None,
            },
            Vec::new(),
            source,
            PlayerId(2),
        );
        let mut search = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                source_zones: vec![Zone::Library],
            },
            Vec::new(),
            source,
            PlayerId(2),
        )
        .sub_ability(delivery);
        search.optional = true;
        let mut events = Vec::new();
        start(
            &mut state,
            &search,
            &[PlayerId(0), PlayerId(1), PlayerId(2)],
            None,
            &mut events,
        )
        .unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::OptionalEffectChoice {
                player: PlayerId(0),
                ..
            }
        ));

        crate::game::elimination::eliminate_player(
            &mut state,
            PlayerId(0),
            crate::types::events::LossReason::Conceded,
            &mut events,
        );

        assert!(matches!(
            state.waiting_for,
            WaitingFor::OptionalEffectChoice {
                player: PlayerId(1),
                ..
            }
        ));
        let pending = state.pending_scoped_library_search.as_ref().unwrap();
        let ScopedLibrarySearchPhase::CollectAcceptance {
            remaining_players,
            acceptance_authorities,
            ..
        } = &pending.phase
        else {
            panic!("expected CollectAcceptance")
        };
        assert!(!remaining_players.contains(&PlayerId(0)));
        assert!(!acceptance_authorities
            .iter()
            .any(|(player, _)| *player == PlayerId(0)));
    }

    #[test]
    fn has_no_resolution_riders_accepts_a_bare_effect_and_refuses_each_rider() {
        let bare = || {
            ResolvedAbility::new(
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
                vec![],
                ObjectId(1),
                PlayerId(0),
            )
        };
        assert!(has_no_resolution_riders(&bare()), "reach: a bare effect");
        type Mutation = fn(&mut ResolvedAbility);
        let riders: [(&str, Mutation); 8] = [
            ("sub_ability", |a| a.sub_ability = Some(Box::new(a.clone()))),
            ("else_ability", |a| {
                a.else_ability = Some(Box::new(a.clone()))
            }),
            ("optional", |a| a.optional = true),
            ("optional_player", |a| {
                a.optional_player = Some(TargetFilter::Controller)
            }),
            ("min_x_value", |a| a.min_x_value = 1),
            ("forward_result", |a| a.forward_result = true),
            ("illegal_targets_disposition", |a| {
                a.illegal_targets_disposition =
                    crate::types::ability::IllegalTargetsDisposition::StillResolves
            }),
            ("replacement_applied", |a| {
                a.replacement_applied.insert(
                    crate::types::proposed_event::AppliedReplacementKey::Floating { index: 0 },
                );
            }),
        ];
        for (label, mutate) in riders {
            let mut ability = bare();
            mutate(&mut ability);
            assert!(!has_no_resolution_riders(&ability), "{label}");
        }
    }
}
