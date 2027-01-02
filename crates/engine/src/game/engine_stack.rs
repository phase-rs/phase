use crate::types::ability::{Effect, ResolvedAbility, TargetFilter, TargetRef};
use crate::types::events::{GameEvent, PlayerActionKind};
use crate::types::game_state::{
    GameState, TargetSelectionConstraint, TargetSelectionProgress, TargetSelectionSlot, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;

use super::ability_utils::{
    assign_selected_slots_in_chain, assign_targets_in_chain, choose_target_for_ability,
    declared_targets_in_chain, distribution_targets, record_announced_division,
    require_pristine_target_selection, validate_selected_targets_for_ability,
    TargetSelectionAdvance,
};
use super::casting_targets::extract_distribution_total;
use super::effects;
use super::engine::{
    finish_trigger_construction_at_priority_boundary, resume_pending_continuation_if_priority,
    EngineError,
};
use super::triggers::PendingTrigger;
use super::{casting, priority, triggers};

/// Both owned parameters are `Box`ed deliberately, not incidentally.
/// `PendingTrigger::ability` and `GameState::pending_trigger` are both already
/// `Box`es, and every caller's source is one; taking them by value here would
/// move a 5,264 B `ResolvedAbility` and a 744 B `PendingTrigger` through this
/// frame only to re-box both, buying two allocations and a free for nothing.
/// Threading the boxes keeps the frame at two pointers (plus the `Copy`
/// span owner). See `engine/src/types/game_state_size.rs` for the stack budget
/// these sizes count against.
///
/// CR 601.2c + CR 603.3d + CR 700.13: the targets becoming targets and the
/// crime this construction commits are this finisher's span; `span_owner` says
/// who collects it (exactly once, CR 603.2c).
pub(super) fn finalize_trigger_target_selection(
    state: &mut GameState,
    trigger: Box<PendingTrigger>,
    ability: Box<ResolvedAbility>,
    events: &mut Vec<GameEvent>,
    span_owner: triggers::ConstructionSpanOwner,
    matching: ModeDilemmaMatching,
) -> WaitingFor {
    let span_start = events.len();
    let matched_at_mode_choice =
        matching == ModeDilemmaMatching::AtModeChoice && ability.context.mode_chooser.is_some();
    let placement = place_trigger_targets(state, trigger, ability, events, matching);
    // CR 603.2e + CR 603.3b: match the finisher's own span now and queue what it triggered before the drain. Those abilities triggered during the placement process under way, so the drain places that process first and then these together with the other abilities that triggered during it. While an instant or sorcery is still resolving, the drain is refused (CR 608.2n) and these are placed later together with that resolution's other triggered abilities, not after them.
    if matched_at_mode_choice {
        // CR 603.2c + CR 603.3b: the observers were matched and the process joined at the mode choice; this span holds only the target-lock events.
        triggers::queue_resumed_construction_span(state, events, span_start);
    } else {
        triggers::queue_construction_span(state, events, span_start, span_owner);
    }
    match placement {
        FinalizedPlacement::Returned(waiting_for) => *waiting_for,
        FinalizedPlacement::OnStack { controller } => {
            priority::clear_priority_passes(state);
            debug_assert!(
                !triggers::is_pending_trigger_construction_active(state),
                "deferred-trigger drain entered with construction still active",
            );
            match span_owner {
                // CR 113.2c + CR 603.2 + CR 603.3b: After the active trigger is on
                // the stack, drain any siblings that were deferred because this one
                // needed input (e.g., the second Boggart Prankster's "you attack"
                // trigger waiting behind the first). If a deferred trigger itself
                // needs input, hand back its WaitingFor; otherwise continue to
                // Priority. CR 603.2c: the windows of that drain run on the action
                // buffer, so their ranges are claimed.
                triggers::ConstructionSpanOwner::Finisher => triggers::drain_on_action_buffer(
                    state,
                    events,
                    triggers::drain_deferred_triggers_after_trigger_construction,
                )
                .unwrap_or(WaitingFor::Priority { player: controller }),
                // CR 603.3b: inside a dispatch window, the enclosing dispatcher's
                // end-of-batch drain places the queue after the batch's remaining
                // siblings; no nested window runs inside this one.
                triggers::ConstructionSpanOwner::EnclosingWindow => {
                    WaitingFor::Priority { player: controller }
                }
            }
        }
    }
}

/// CR 603.2: when a modal trigger's
/// dilemma observers are matched relative to the finisher that completes it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ModeDilemmaMatching {
    /// The mode choice and the finisher are one step: the finisher emits the
    /// dilemma inside its own span.
    AtFinisher,
    /// A target prompt separated them: the observers were matched (and the
    /// placement process joined) at the mode choice, so the finisher owes only
    /// the placement bookkeeping.
    AtModeChoice,
}

/// Private control flow of the finisher, not a rules or wire enum.
enum FinalizedPlacement {
    /// Construction ended without a drain: the division prompt (CR 601.2d) or a
    /// dangling-cursor recovery (CR 608.1). Boxed so the common `OnStack`
    /// return does not carry a `WaitingFor`-sized frame.
    Returned(Box<WaitingFor>),
    /// The entry is finalized on the stack and the crime committed (CR 700.13).
    OnStack { controller: PlayerId },
}

/// The finisher's placement body: emit the targeting events, announce a
/// division, finalize the on-stack entry and commit the crime.
fn place_trigger_targets(
    state: &mut GameState,
    mut trigger: Box<PendingTrigger>,
    mut ability: Box<ResolvedAbility>,
    events: &mut Vec<GameEvent>,
    matching: ModeDilemmaMatching,
) -> FinalizedPlacement {
    // CR 603.3c: the trigger faces its dilemma at mode choice. When mode choice
    // and finisher are one step the finisher emits
    // it inside its own span; when a target prompt separated them it was emitted and
    // matched at the mode choice (`AtModeChoice`) and only the history and log
    // bookkeeping happens here, at stack placement.
    if let Some(chooser) = ability.context.mode_chooser.take() {
        if matching == ModeDilemmaMatching::AtFinisher {
            super::ability_utils::emit_face_dilemma_event(chooser, events);
        }
        super::ability_utils::record_face_dilemma_after_stack_placement(
            state,
            Some(chooser),
            events,
        );
    }
    let assigned_targets = declared_targets_in_chain(&ability);
    let crime_candidate =
        casting::targets_commit_crime(state, &assigned_targets, trigger.controller);
    casting::emit_targeting_events(
        state,
        &assigned_targets,
        trigger.source_id,
        trigger.controller,
        Some(crate::types::events::Targeter::Ability(
            crate::types::events::AbilityTargeter {
                kind: crate::types::ability::StackAbilityKind::Triggered,
                // CR 603.3d: the entry was pushed before its targets were chosen.
                stack_entry: state.pending_trigger_entry,
            },
        )),
        events,
    );

    // CR 601.2d: Division is announced only among the distributing effect's own targets, not sibling-effect targets (which still become targets above).
    let dist_targets = distribution_targets(&ability);

    let controller = trigger.controller;
    let distribute = trigger.distribute.clone();
    trigger.ability = ability;

    // CR 601.2d + CR 603.3d: When a triggered ability divides damage or
    // counters among its targets, the controller announces that division while
    // putting the ability on the stack, after targets have been chosen.
    if let Some(unit) = distribute {
        if let Some(total) =
            extract_distribution_total(state, &trigger.ability, &trigger.ability.effect)
        {
            match dist_targets.as_slice() {
                [] => record_announced_division(&mut trigger.ability, Vec::new()),
                [target] => {
                    record_announced_division(&mut trigger.ability, vec![(target.clone(), total)]);
                }
                _ => {
                    // CR 601.2d: Distribution still outstanding. Entry is already
                    // on the stack with empty `distribution`; mutate the on-stack
                    // ability's targets (so they match what was just chosen) and
                    // keep `pending_trigger_entry` set until division completes.
                    if !triggers::mutate_pending_trigger_entry(state, &trigger.ability) {
                        // Unexpected dangling cursor: the entry is gone before the
                        // division prompt could open. Recover per CR 608.1
                        // (resolution selects the spell or ability on top of the
                        // stack, so an entry absent from it is never selected to
                        // begin resolving) — record the diagnostic, abandon, hand
                        // back priority. Matches the DistributeAmong-return
                        // convention below; the next priority pass re-normalizes
                        // (CR 117.3b would give the active player).
                        triggers::abandon_ceased_pending_trigger(state, &trigger.ability);
                        priority::clear_priority_passes(state);
                        return FinalizedPlacement::Returned(Box::new(WaitingFor::Priority {
                            player: controller,
                        }));
                    }
                    state.pending_trigger = Some(trigger);
                    priority::clear_priority_passes(state);
                    return FinalizedPlacement::Returned(Box::new(WaitingFor::DistributeAmong {
                        player: controller,
                        total,
                        targets: dist_targets,
                        unit,
                        scope: crate::types::game_state::DistributionScope::AnnouncedTargets,
                    }));
                }
            }
        }
    }

    // CR 603.3c + CR 603.3d: Construction complete. The entry is already on
    // the stack (pushed by the pause-path that started selection); mutate its
    // ability with the resolved targets/distribution and clear
    // `pending_trigger_entry` so the resolver may now fire this entry.
    if !triggers::finalize_pending_trigger_entry(state, &trigger.ability) {
        // Unexpected dangling cursor: the entry is no longer on the stack.
        // Recover per CR 608.1 (resolution selects the spell or ability on top of
        // the stack, so an entry absent from it is never selected to begin
        // resolving) — record the diagnostic, abandon the dead trigger, and hand
        // control back rather than panic. Returns Priority for the controller
        // (matching the DistributeAmong convention above); the next priority pass
        // re-normalizes (CR 117.3b would give active player).
        triggers::abandon_ceased_pending_trigger(state, &trigger.ability);
        priority::clear_priority_passes(state);
        return FinalizedPlacement::Returned(Box::new(WaitingFor::Priority { player: controller }));
    }

    casting::commit_crime_after_stack_placement(state, crime_candidate, controller, events);
    FinalizedPlacement::OnStack { controller }
}

/// CR 706.2 + CR 603.12: Re-stamp the pending trigger's carried die-roll
/// result into resolution scope before computing or validating targets, so a
/// dynamic `TargetSelectionConstraint::Total` cap whose value is
/// `EventContextAmount` ("where X is the result") resolves against the rolled
/// number during the legality check or the step-by-step choose walk. The next
/// `apply()` clears `die_result_this_resolution`, so this cannot leak.
pub(super) fn restamp_pending_die_result(state: &mut GameState) {
    state.die_result_this_resolution = state.pending_trigger.as_ref().and_then(|t| t.die_result);
}

pub(super) fn handle_trigger_target_selection_select_targets(
    state: &mut GameState,
    selection: &TargetSelectionProgress,
    target_slots: &[TargetSelectionSlot],
    target_constraints: &[TargetSelectionConstraint],
    targets: Vec<TargetRef>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let Some(pending) = state.pending_trigger.as_ref() else {
        return Err(EngineError::InvalidAction("No pending trigger".to_string()));
    };
    // Read the firing batch before pushing its context into `state`.
    let pending_trigger_event = pending.trigger_event.clone();
    let pending_trigger_events = if state.pending_trigger_event_batch.is_empty() {
        pending_trigger_event.iter().cloned().collect::<Vec<_>>()
    } else {
        state.pending_trigger_event_batch.clone()
    };
    let pending_match_count = pending.subject_match_count;
    let damage_total = pending.damage_total;
    // CR 601.2c + CR 603.2c: A variable target count ("up to X target creatures,
    // where X is the number milled this way") is fixed when the ability is put on
    // the stack and does not change. Re-stamp the full firing event context into
    // resolution scope so target legality recomputation sees the same event player
    // and subject count as the original prompt. Wrap the pristine check,
    // validation, and assignment: each can recompute `target_slot_specs`.
    // Restore the resolution-local trigger context even on rejection. This
    // mirrors the choose-target walk and the auto-target path's
    // push/restore_trigger_event_context in triggers.rs.
    let context_snapshot = super::triggers::push_trigger_event_context(
        state,
        pending_trigger_event.as_ref(),
        &pending_trigger_events,
        pending_match_count,
        damage_total,
    );
    // The pristine check can depend on the die result too. Keep the restamp
    // inside the snapshot until the submission has passed all checks.
    restamp_pending_die_result(state);
    let select_result = (|| {
        let pending = state
            .pending_trigger
            .as_ref()
            .expect("pushing the event context preserves the pending trigger");
        require_pristine_target_selection(
            state,
            &pending.ability,
            target_slots,
            target_constraints,
            selection,
        )?;
        validate_selected_targets_for_ability(
            state,
            &pending.ability,
            target_slots,
            &targets,
            target_constraints,
        )?;
        let mut ability = pending.ability.clone();
        assign_targets_in_chain(state, &mut ability, &targets)?;
        Ok::<_, EngineError>(ability)
    })();
    super::triggers::restore_trigger_event_context(state, context_snapshot);
    let ability = select_result?;
    restamp_pending_die_result(state);
    // CR 603.3d: Consume the pending trigger only after the fallible assignment
    // succeeds. `apply()` does not roll back on Err and `sync_waiting_for` never
    // runs after an Err, so taking the trigger before assignment would strand
    // `waiting_for = TriggerTargetSelection` with no pending trigger, bricking
    // every later action. Taking after success leaves state recoverable.
    let trigger = state
        .pending_trigger
        .take()
        .ok_or_else(|| EngineError::InvalidAction("No pending trigger".to_string()))?;

    let produced = finalize_trigger_target_selection(
        state,
        trigger,
        ability,
        events,
        triggers::ConstructionSpanOwner::Finisher,
        ModeDilemmaMatching::AtModeChoice,
    );
    // Round-20 seam 3: wrapping at the action seam — not per return inside
    // `finalize_trigger_target_selection` — covers all five of its returns
    // uniformly and keeps the `engine_modes` delegation, which runs inside
    // trigger dispatch, from consuming the recipient. CR 603.12a: the last
    // target of a reflexive sized by a completed repeated-payment frame retires
    // that frame and resumes its still-resolving owner.
    finish_trigger_construction_at_priority_boundary(state, events, produced)
}

/// CR 601.2c + CR 603.3d + CR 115.6: Finish a triggered ability's target step
/// from its selected slots. This is the single completion authority for an
/// answered final target prompt, a departure sweep that finds the target step
/// complete with nothing left to announce (every slot that lost its legal
/// targets was an optional "up to N" declaration, including a min-0
/// `multi_target`, so no target remains to choose), and the construction-time
/// walk that auto-skips every remaining declaration
/// (`begin_pending_trigger_target_selection`'s early finish, which uses
/// [`complete_trigger_target_selection_inner`] and keeps its own caller's
/// wait).
///
/// Re-establishes the firing event context and assigns the whole chain before
/// consuming the pending carrier. A failed assignment leaves construction
/// recoverable. Finalizes the entry with `AtModeChoice`: a modal trigger's
/// dilemma already matched its observers at mode choice, so placement records
/// only the history.
pub(super) fn complete_trigger_target_selection(
    state: &mut GameState,
    selected_slots: &[Option<TargetRef>],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let produced = complete_trigger_target_selection_inner(state, selected_slots, events)?;
    // CR 603.12a: the last target of a reflexive sized by a completed
    // repeated-payment frame retires that frame and resumes its still-resolving
    // owner. Only a caller whose answer IS the reducer action's construction
    // step owes this boundary; an inner caller (the construction-time walk)
    // has a caller that owns the wait and the continuation.
    finish_trigger_construction_at_priority_boundary(state, events, produced)
}

/// CR 601.2c + CR 603.3d + CR 115.6: [`complete_trigger_target_selection`] up
/// to and including the placement finisher, without the CR 603.12a
/// priority-boundary tail. Returns the finisher's own wait: `Priority` when the
/// entry is now on the stack and no deferred sibling needs input, or the prompt
/// a deferred sibling surfaced from the finisher's drain (the caller must
/// surface it in place of its own wait).
pub(super) fn complete_trigger_target_selection_inner(
    state: &mut GameState,
    selected_slots: &[Option<TargetRef>],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let Some(pending) = state.pending_trigger.as_ref() else {
        return Err(EngineError::InvalidAction("No pending trigger".to_string()));
    };
    let mut ability = pending.ability.clone();
    let pending_trigger_event = pending.trigger_event.clone();
    let pending_trigger_events = if state.pending_trigger_event_batch.is_empty() {
        pending_trigger_event.iter().cloned().collect::<Vec<_>>()
    } else {
        state.pending_trigger_event_batch.clone()
    };
    let pending_match_count = pending.subject_match_count;
    let damage_total = pending.damage_total;
    let context_snapshot = super::triggers::push_trigger_event_context(
        state,
        pending_trigger_event.as_ref(),
        &pending_trigger_events,
        pending_match_count,
        damage_total,
    );
    // CR 601.2c + CR 603.3d + CR 115.6: an empty declaration is legal only if
    // every link can be assigned without a target.
    let assign_result = assign_selected_slots_in_chain(state, &mut ability, selected_slots);
    super::triggers::restore_trigger_event_context(state, context_snapshot);
    assign_result?;
    let trigger = state
        .pending_trigger
        .take()
        .ok_or_else(|| EngineError::InvalidAction("No pending trigger".to_string()))?;
    Ok(finalize_trigger_target_selection(
        state,
        trigger,
        ability,
        events,
        triggers::ConstructionSpanOwner::Finisher,
        ModeDilemmaMatching::AtModeChoice,
    ))
}

pub(super) fn handle_trigger_target_selection_choose_target(
    state: &mut GameState,
    waiting_for: WaitingFor,
    target: Option<TargetRef>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let (
        player,
        trigger_controller,
        trigger_event,
        trigger_events,
        target_slots,
        mode_labels,
        target_constraints,
        selection,
        source_id,
        description,
    ) = match waiting_for {
        WaitingFor::TriggerTargetSelection {
            player,
            trigger_controller,
            trigger_event,
            trigger_events,
            target_slots,
            mode_labels,
            target_constraints,
            selection,
            source_id,
            description,
        } => (
            player,
            trigger_controller,
            trigger_event,
            trigger_events,
            target_slots,
            mode_labels,
            target_constraints,
            selection,
            source_id,
            description,
        ),
        _ => {
            return Err(EngineError::InvalidAction(
                "Not waiting for trigger target selection".to_string(),
            ));
        }
    };

    restamp_pending_die_result(state);

    let Some(pending_trigger) = state.pending_trigger.as_ref() else {
        return Err(EngineError::InvalidAction("No pending trigger".to_string()));
    };
    // Clone the ability and read the firing batch's subject count before mutating
    // `current_trigger_match_count`, ending the shared borrow of `pending_trigger`.
    let walk_ability = pending_trigger.ability.clone();
    let pending_trigger_event = pending_trigger.trigger_event.clone();
    let pending_trigger_events = if state.pending_trigger_event_batch.is_empty() {
        pending_trigger_event.iter().cloned().collect::<Vec<_>>()
    } else {
        state.pending_trigger_event_batch.clone()
    };
    let pending_match_count = pending_trigger.subject_match_count;
    let damage_total = pending_trigger.damage_total;

    // CR 601.2c + CR 603.2c: Re-stamp the firing batch's subject count into
    // resolution scope for the ENTIRE step-by-step walk, not only final assignment.
    // Each `ChooseTarget` builds the *next* slot's legal-target set via
    // `build_target_selection_progress_for_ability`, which recomputes
    // `target_slot_specs` and so re-resolves `multi_target.max = EventContextAmount`.
    // With `current_trigger_match_count == None` mid-walk the bounds collapse to 0,
    // the per-slot `TargetSlotSpec`s vanish, and the CR 601.2c same-instance
    // distinctness filter is silently bypassed via the `slot.legal_targets`
    // fallback in `legal_targets_for_spec_slot`. Save/restore (not a bare stamp)
    // because `current_trigger_match_count` is not cleared at `apply()` start.
    // Mirrors the Complete branch below and the auto-target path's
    // push/restore_trigger_event_context in triggers.rs.
    let context_snapshot = super::triggers::push_trigger_event_context(
        state,
        pending_trigger_event.as_ref(),
        &pending_trigger_events,
        pending_match_count,
        damage_total,
    );
    let advance = choose_target_for_ability(
        state,
        &walk_ability,
        &target_slots,
        &target_constraints,
        &selection,
        target,
    );
    super::triggers::restore_trigger_event_context(state, context_snapshot);

    match advance? {
        // CR 700.2b: preserve the inbound mode labels unchanged across the
        // step-by-step walk — the slot→mode mapping does not change.
        TargetSelectionAdvance::InProgress(selection) => Ok(WaitingFor::TriggerTargetSelection {
            player,
            trigger_controller,
            trigger_event,
            trigger_events,
            target_slots,
            mode_labels,
            target_constraints,
            selection,
            source_id,
            description,
        }),
        TargetSelectionAdvance::Complete(selected_slots) => {
            // CR 601.2c + CR 603.3d: the one completion authority, shared with
            // the departure sweep that finds the rebuilt walk already complete.
            complete_trigger_target_selection(state, &selected_slots, events)
        }
    }
}

pub(super) fn handle_multi_target_selection(
    state: &mut GameState,
    waiting_for: WaitingFor,
    selected: &[crate::types::identifiers::ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let (player, legal_targets, min_targets, max_targets, pending_ability) = match waiting_for {
        WaitingFor::MultiTargetSelection {
            player,
            legal_targets,
            min_targets,
            max_targets,
            pending_ability,
        } => (
            player,
            legal_targets,
            min_targets,
            max_targets,
            pending_ability.as_ref().clone(),
        ),
        _ => {
            return Err(EngineError::InvalidAction(
                "Not waiting for multi-target selection".to_string(),
            ));
        }
    };

    if selected.len() < min_targets || selected.len() > max_targets {
        return Err(EngineError::InvalidAction(format!(
            "Must select between {} and {} targets, got {}",
            min_targets,
            max_targets,
            selected.len()
        )));
    }

    let mut selected_ids = std::collections::HashSet::<ObjectId>::new();
    for id in selected {
        if !legal_targets.contains(id) {
            return Err(EngineError::InvalidAction(
                "Selected target not in legal set".to_string(),
            ));
        }
        // CR 115.3: The same target can't be chosen multiple times for one
        // instance of the word "target" on a spell or ability.
        if !selected_ids.insert(*id) {
            return Err(EngineError::InvalidAction(
                "Selected target more than once".to_string(),
            ));
        }
    }

    let mut ability = pending_ability;
    ability.set_unpinned_targets(selected.iter().map(|&id| TargetRef::Object(id)).collect());
    // CR 608.2d + CR 701.21a: the accepting player has now picked, so the sacrifice names
    // those permanents. Its class filter ("two creatures") would ask for them again.
    if let Effect::Sacrifice { target, .. } = &mut ability.effect {
        *target = TargetFilter::ParentTarget;
    }

    state.set_waiting_for(WaitingFor::Priority { player });
    state.priority_player = player;
    let events_before = events.len();
    let _ = effects::resolve_ability_chain(state, &ability, events, 0);
    // CR 608.2c + CR 118.12: "if a player does" reads the instruction, not the
    // acceptance. An accepted instruction that resolved without doing anything
    // retracts the mark its accept parked on the printed tail. A replacement
    // choice has not finished the instruction, so it is not judged yet.
    if matches!(state.waiting_for, WaitingFor::Priority { .. })
        && !effects::mandatory_parent_effect_performed(&ability.effect, &events[events_before..])
    {
        if let Some(acceptor) = ability.context.accepting_player {
            crate::game::effects::edit_player_actions_this_way(state, |set| {
                set.remove(&(acceptor, PlayerActionKind::AcceptedOptionalEffect))
            });
            if let Some(frame) = state
                .active_ability_continuation_frame_mut()
                .filter(|frame| frame.pending.chain.context.accepting_player == Some(acceptor))
            {
                frame
                    .pending
                    .chain
                    .set_optional_effect_performed_recursive(false);
            }
        }
    }
    resume_pending_continuation_if_priority(state, events)?;

    Ok(state.waiting_for.clone())
}
