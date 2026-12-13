use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, PendingCostMoveResume, WaitingFor};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;

use super::engine::{begin_pending_trigger_target_selection, check_exile_returns, EngineError};
use super::match_flow;
use super::players;
use super::sba;
use super::triggers;
use super::triggers::DeferredTriggerDrainPolicy;

/// CR 608.2n: whether a paused spell's final part ran before this pass began.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SpellFinalPartBoundary {
    AtPassTop,
    RanBeforePass,
}

pub(super) fn run_post_action_pipeline(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    default_wf: &WaitingFor,
    skip_trigger_scan: bool,
    skip_deferred_trigger_drain: bool,
) -> Result<WaitingFor, EngineError> {
    run_post_action_pipeline_after_ordinary_action(
        state,
        events,
        default_wf,
        skip_trigger_scan,
        skip_deferred_trigger_drain,
        None,
    )
}

/// CR 117.3c + CR 117.4 + CR 117.5: a completed priority action starts
/// a new pass sequence before state-based actions and trigger construction.
pub(super) fn run_post_action_pipeline_after_ordinary_action(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    default_wf: &WaitingFor,
    skip_trigger_scan: bool,
    skip_deferred_trigger_drain: bool,
    ordinary_action_actor: Option<PlayerId>,
) -> Result<WaitingFor, EngineError> {
    if ordinary_action_actor.is_some() {
        super::priority::clear_priority_passes(state);
    }
    let produced = run_post_action_pipeline_from_with_policy(
        state,
        events,
        0,
        default_wf,
        skip_trigger_scan,
        if skip_deferred_trigger_drain {
            DeferredTriggerDrainPolicy::Skip
        } else {
            DeferredTriggerDrainPolicy::AdmitsAnnouncedCasts
        },
        None,
        SpellFinalPartBoundary::AtPassTop,
        None,
        None,
        ordinary_action_actor,
    )?;
    if let Some(actor) = ordinary_action_actor {
        if triggers::is_settlement_pass_prompt(&produced) {
            let recipient = priority_recipient_after_departure(state, Some(actor));
            triggers::preserve_trigger_construction_priority_recipient(state, recipient);
        }
    }
    Ok(produced)
}

/// Run the normal post-action settlement while scanning only events produced at
/// or after `event_start`. Use for nested resume paths that carry earlier
/// payment/choice events in the same output buffer.
pub(crate) fn run_post_action_pipeline_from(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    event_start: usize,
    default_wf: &WaitingFor,
    skip_trigger_scan: bool,
    skip_deferred_trigger_drain: bool,
) -> Result<WaitingFor, EngineError> {
    run_post_action_pipeline_from_with_policy(
        state,
        events,
        event_start,
        default_wf,
        skip_trigger_scan,
        if skip_deferred_trigger_drain {
            DeferredTriggerDrainPolicy::Skip
        } else {
            DeferredTriggerDrainPolicy::AdmitsAnnouncedCasts
        },
        None,
        SpellFinalPartBoundary::AtPassTop,
        None,
        None,
        None,
    )
}

/// CR 603.3b + CR 603.7 + CR 608.2g: A cast during resolution can end at
/// its parent's next prompt. Collect both observers of the suffix but keep
/// placement behind that resolution.
pub(super) fn run_post_action_pipeline_for_paused_resolution_cast(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    event_start: usize,
    waiting_for: &WaitingFor,
) -> Result<WaitingFor, EngineError> {
    run_post_action_pipeline_from_with_policy(
        state,
        events,
        event_start,
        waiting_for,
        false,
        DeferredTriggerDrainPolicy::Skip,
        None,
        SpellFinalPartBoundary::AtPassTop,
        Some(event_start),
        None,
        None,
    )
}

/// CR 603.2c + CR 603.3b: replay history is already collected; only the
/// canonical continuation's suffix joins this completed resolution's batch.
pub(crate) fn run_post_action_pipeline_for_canonical_tail(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    continuation_event_start: usize,
    default_wf: &WaitingFor,
    completed_resolution: Option<ObjectId>,
) -> Result<WaitingFor, EngineError> {
    run_post_action_pipeline_from_with_policy(
        state,
        events,
        continuation_event_start,
        default_wf,
        false,
        DeferredTriggerDrainPolicy::AdmitsAnnouncedCasts,
        None,
        SpellFinalPartBoundary::AtPassTop,
        Some(continuation_event_start),
        completed_resolution,
        None,
    )
}

/// CR 603.3b: an ordinary choice that retired its exact parent joins the
/// answer's observers to everything retained during that resolution.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_post_action_pipeline_after_resumed_resolution(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    event_start: usize,
    default_wf: &WaitingFor,
    skip_trigger_scan: bool,
    skip_deferred_trigger_drain: bool,
    completed_resolution: ObjectId,
) -> Result<WaitingFor, EngineError> {
    run_post_action_pipeline_from_with_policy(
        state,
        events,
        event_start,
        default_wf,
        skip_trigger_scan,
        if skip_deferred_trigger_drain {
            DeferredTriggerDrainPolicy::Skip
        } else {
            DeferredTriggerDrainPolicy::AdmitsAnnouncedCasts
        },
        None,
        SpellFinalPartBoundary::AtPassTop,
        Some(0),
        Some(completed_resolution),
        None,
    )
}

/// CR 603.3b + CR 608.2g: the post-announcement boundary for a terminal Ripple
/// batch whose final free cast completed through an answered triggered-mana
/// prompt. The reducer arm that answers that prompt returns its `ActionResult`
/// directly, so the ordinary epilogue never runs and the marker would keep the
/// batch queued while priority went to the non-active caster.
///
/// The marker's `final_cast` and the paused external `pending_cast` both name
/// the cast, so this boundary runs only for the one cast the terminal batch
/// awaits. Settling the marker collects that cast's `SpellCast` observers into
/// the queued batch; the pipeline then places the whole batch above the spells
/// and hands the active player priority (CR 117.3b + CR 117.5).
pub(super) fn run_post_action_pipeline_after_resumed_resolution_cast(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    event_start: usize,
    wait: &WaitingFor,
    cast_object: ObjectId,
    completed_resolution: ObjectId,
) -> Result<WaitingFor, EngineError> {
    // CR 603.3b + CR 608.2g: the marker must still name this cast and the
    // resolution carrier must still be the terminal batch's parent. Anything
    // else is not this boundary, so keep the frame's wait untouched.
    if !matches!(wait, WaitingFor::Priority { .. })
        || state
            .pending_resolution_completion
            .as_ref()
            .and_then(|completion| completion.final_cast)
            != Some(cast_object)
        || state.resolving_stack_entry.as_ref().map(|entry| entry.id) != Some(completed_resolution)
    {
        return Ok(wait.clone());
    }
    // CR 601.2i: the cast announced inside the resumed payment is this action's
    // `SpellCast`; without that event there is no announcement to settle (a
    // decline that reverses the cast never emits one).
    let announced_here = (event_start..events.len()).any(|index| {
        matches!(
            &events[index],
            GameEvent::SpellCast { object_id, .. } if *object_id == cast_object
        )
    });
    if !announced_here {
        return Ok(wait.clone());
    }
    // CR 603.2c: the answered action's announcement already claimed this
    // `SpellCast`, so settle queues it once and this pass's scan skips it.
    state.waiting_for = wait.clone();
    if !settle_pending_resolution_completion(state, events) {
        return Ok(state.waiting_for.clone());
    }
    // CR 608.2c: a carrier that did not settle keeps the terminal obligation
    // installed; leave the wait for the ordinary settlement to finish it.
    if state
        .resolving_stack_entry
        .as_ref()
        .is_some_and(|entry| entry.id == completed_resolution)
    {
        return Ok(state.waiting_for.clone());
    }
    let WaitingFor::Priority { player } = state.waiting_for.clone() else {
        return Ok(state.waiting_for.clone());
    };
    // CR 117.3b + CR 117.5: the active player holds the post-resolution
    // priority window; persist the seat across any construction prompt.
    triggers::preserve_trigger_construction_priority_recipient(state, player);
    // `run_post_action_pipeline_after_settlement_answer` scans from 0 with the
    // `ExcludesAnnouncedCasts` drain and no completed resolution, so it cannot
    // select this action's announced-cast batch; call the core wrapper directly.
    let produced = run_post_action_pipeline_from_with_policy(
        state,
        events,
        event_start,
        &WaitingFor::Priority { player },
        false,
        DeferredTriggerDrainPolicy::AdmitsAnnouncedCasts,
        Some(player),
        SpellFinalPartBoundary::AtPassTop,
        Some(event_start),
        Some(completed_resolution),
        None,
    )?;
    Ok(triggers::finish_trigger_construction_action(
        state, events, produced,
    ))
}

/// CR 117.3c + CR 117.5 + CR 605.4a: the settled-Priority convergence wrapper.
///
/// The one caller family is a handler that returns its `ActionResult` directly,
/// bypassing the reducer's ordinary epilogue, after a sidecar-owned accepted
/// triggered-mana occurrence resumed a **direct `ManaAbilityResume::Priority`
/// root or a top-level special action** (CR 116.2) with no live
/// cast/resolution/payment owner left. Its `settled_priority` is that root's own
/// exact reconstructed wait, and it is exhaustively validated here rather than
/// trusted.
///
/// It differs from the ordinary wrappers in exactly three ways: its drain policy
/// does not select the announced-cast batch; the carried recipient
/// governs the no-choice stack-growth exit and is persisted before any ordering
/// or construction step can pause; and its own return is a finisher call, which
/// is Round-20 seam 7 — this wrapper must never hand back a non-prompt
/// `Priority` with the recipient still installed.
pub(crate) fn run_post_action_pipeline_from_settled_priority(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    event_start: usize,
    settled_priority: &WaitingFor,
) -> Result<WaitingFor, EngineError> {
    let WaitingFor::Priority { player } = *settled_priority else {
        debug_assert!(
            false,
            "settled-Priority convergence requires the root's exact Priority wait, \
             got {settled_priority:?}",
        );
        return Ok(settled_priority.clone());
    };
    triggers::preserve_trigger_construction_priority_recipient(state, player);
    let produced = run_post_action_pipeline_from_with_policy(
        state,
        events,
        event_start,
        settled_priority,
        false,
        DeferredTriggerDrainPolicy::ExcludesAnnouncedCasts,
        Some(player),
        SpellFinalPartBoundary::AtPassTop,
        None,
        None,
        None,
    )?;
    Ok(triggers::finish_trigger_construction_action(
        state, events, produced,
    ))
}

/// CR 117.3c + CR 117.5 + CR 704.3 + CR 603.3b: settle a completed announcement.
/// State-based actions run, then the announcement's triggers are placed as one
/// batch with their choices, then the announcer receives priority (re-pointed
/// by CR 800.4a when they have left the game).
///
/// The drain policy excludes the announced-cast batch, preserving the collector,
/// origin, and stamp the completion-side post-drain pass had: the queue still
/// holds the announcement's own `SpellCast` context. The finisher runs exactly
/// once per reducer action here, at the outermost return, so a durable recipient
/// installed across an ordering prompt cannot survive the action (Round-20).
pub(crate) fn run_post_action_pipeline_after_announcement(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    event_start: usize,
    default_wf: &WaitingFor,
    skip_trigger_scan: bool,
    skip_deferred_trigger_drain: bool,
    owed: PlayerId,
) -> Result<WaitingFor, EngineError> {
    // CR 800.4a: a departed announcer cannot hold the seat; the same authority
    // the pass uses for every named recipient re-points it to the next living
    // player in turn order.
    let owed = priority_recipient_after_departure(state, Some(owed));
    triggers::preserve_trigger_construction_priority_recipient(state, owed);
    let produced = run_post_action_pipeline_from_with_policy(
        state,
        events,
        event_start,
        default_wf,
        skip_trigger_scan,
        if skip_deferred_trigger_drain {
            DeferredTriggerDrainPolicy::Skip
        } else {
            DeferredTriggerDrainPolicy::ExcludesAnnouncedCasts
        },
        Some(owed),
        SpellFinalPartBoundary::AtPassTop,
        None,
        None,
        None,
    )?;
    let produced = triggers::finish_trigger_construction_action(state, events, produced);
    // Invariant as the negation of the drain gate, not a hand list.
    debug_assert!(
        !matches!(produced, WaitingFor::Priority { .. })
            || state.deferred_triggers.is_empty()
            || !triggers::can_drain_deferred_triggers(
                state,
                DeferredTriggerDrainPolicy::ExcludesAnnouncedCasts,
            ),
        "an announcement settlement returned Priority with a placeable queue: {:?}",
        state.deferred_triggers,
    );
    Ok(produced)
}

/// CR 117.3c + CR 117.5 + CR 704.3 + CR 903.9a + CR 616.1: settle the action that
/// answered a pause the announcement settlement opened. The seat captured when
/// the announcement completed is still owed; this pass runs state-based actions,
/// places the parked batch, and only then hands the owed player priority.
pub(super) fn run_post_action_pipeline_after_settlement_answer(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    default_wf: &WaitingFor,
    skip_trigger_scan: bool,
    skip_deferred_trigger_drain: bool,
    owed: PlayerId,
) -> Result<WaitingFor, EngineError> {
    // The engine's CR 117.3c continuation of a departed recipient (the same
    // authority every settlement uses; CR 800.4a removes the leaver's objects).
    let owed = priority_recipient_after_departure(state, Some(owed));
    triggers::preserve_trigger_construction_priority_recipient(state, owed);
    let produced = run_post_action_pipeline_from_with_policy(
        state,
        events,
        0,
        default_wf,
        skip_trigger_scan,
        if skip_deferred_trigger_drain {
            DeferredTriggerDrainPolicy::Skip
        } else {
            DeferredTriggerDrainPolicy::ExcludesAnnouncedCasts
        },
        Some(owed),
        SpellFinalPartBoundary::AtPassTop,
        None,
        None,
        None,
    )?;
    Ok(triggers::finish_trigger_construction_action(
        state, events, produced,
    ))
}

/// CR 608.2n + CR 117.5: the pass pipeline after `stack::resolve_top`'s net
/// ran a resolution's final part in this pass. Identical to
/// `run_post_action_pipeline` except that the final part ran before the pass
/// (`SpellFinalPartBoundary::RanBeforePass`).
pub(super) fn run_post_action_pipeline_after_spell_final_part(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    default_wf: &WaitingFor,
    skip_trigger_scan: bool,
) -> Result<WaitingFor, EngineError> {
    run_post_action_pipeline_from_with_policy(
        state,
        events,
        0,
        default_wf,
        skip_trigger_scan,
        DeferredTriggerDrainPolicy::AdmitsAnnouncedCasts,
        None,
        SpellFinalPartBoundary::RanBeforePass,
        None,
        None,
        None,
    )
}

/// CR 117.3b + CR 117.3c + CR 117.5: a carried recipient or completed ordinary actor
/// receives priority after automatic placement or a construction prompt.
#[allow(clippy::too_many_arguments)]
fn run_post_action_pipeline_from_with_policy(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    event_start: usize,
    default_wf: &WaitingFor,
    skip_trigger_scan: bool,
    drain_policy: DeferredTriggerDrainPolicy,
    carried_priority_recipient: Option<PlayerId>,
    final_part_boundary: SpellFinalPartBoundary,
    delayed_event_start: Option<usize>,
    completed_resolution: Option<ObjectId>,
    ordinary_action_actor: Option<PlayerId>,
) -> Result<WaitingFor, EngineError> {
    #[cfg(feature = "test-support")]
    crate::game::perf_counters::record_post_action_pipeline_pass();
    // CR 514.1 + CR 514.2: finish staged delivery before cleanup SBAs or expiry.
    let cleanup = matches!(default_wf, WaitingFor::Priority { .. })
        && matches!(state.waiting_for, WaitingFor::Priority { .. })
        && state.pending_replacement.is_none()
        && state
            .pending_cleanup_discards
            .as_ref()
            .is_some_and(|batch| batch.choices.is_empty());
    if cleanup {
        let batch = state
            .pending_cleanup_discards
            .take()
            .expect("paused cleanup delivery");
        if super::turns::deliver_cleanup_discards(state, *batch, event_start, events) {
            return Ok(state.waiting_for.clone());
        }
    }
    super::announcement_triggers::stage_announcement_trigger_events(state, events, event_start);
    let settled = run_post_action_pipeline_core(
        state,
        events,
        event_start,
        default_wf,
        skip_trigger_scan,
        drain_policy,
        carried_priority_recipient,
        final_part_boundary,
        delayed_event_start,
        completed_resolution,
        ordinary_action_actor,
    );
    // The pass scanned the buffer through its end; later announcement staging
    // in this action starts after it.
    state.announcement_event_scope = state.announcement_event_scope.advanced_to(events.len());
    if cleanup {
        super::engine_resolution_choices::advance_after_cleanup_settlement(
            state, events, &settled?,
        );
        Ok(state.waiting_for.clone())
    } else {
        settled
    }
}

#[allow(clippy::too_many_arguments)]
fn run_post_action_pipeline_core(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    event_start: usize,
    default_wf: &WaitingFor,
    skip_trigger_scan: bool,
    drain_policy: DeferredTriggerDrainPolicy,
    carried_priority_recipient: Option<PlayerId>,
    final_part_boundary: SpellFinalPartBoundary,
    delayed_event_start: Option<usize>,
    completed_resolution: Option<ObjectId>,
    ordinary_action_actor: Option<PlayerId>,
) -> Result<WaitingFor, EngineError> {
    // CR 608.2c + CR 608.2n: an instant or sorcery whose instructions paused
    // is put into its owner's graveyard as the final part of its resolution,
    // once those instructions are done. This boundary completes it, before the
    // scan below; the final part's triggers wait for this pass's batch.
    let mut effective_default = default_wf.clone();
    // CR 117.3b + CR 117.5: set only when this pass retires its exact carrier.
    let mut completion_recipient = None;
    let carrier_before_final_part = state.resolving_stack_entry.as_ref().map(|entry| entry.id);
    let final_part_ran = super::engine::run_spell_final_part_if_due(state, events)
        || final_part_boundary == SpellFinalPartBoundary::RanBeforePass;
    if carrier_before_final_part.is_some()
        && state.resolving_stack_entry.is_none()
        && matches!(state.waiting_for, WaitingFor::Priority { .. })
    {
        effective_default = state.waiting_for.clone();
        completion_recipient = completed_priority_recipient(state);
    }
    let completed_resolution_batch = completed_resolution.is_some();
    let payment_owned = state.payment_transaction.is_some() || state.payment_transaction_replay;

    // CR 117.3c + CR 117.5: the player this pass is scheduled to hand priority
    // back to across an ordering or construction prompt, when one is explicitly
    // known. A settled convergence's carried recipient takes precedence over the
    // ordinary priority-window actor. For a departed non-active recipient,
    // apply the CR 800.4a next-seat handoff to the deferred CR 117.3c grant;
    // CR 800.4j governs a departed active player.
    let priority_recipient = carried_priority_recipient.or(ordinary_action_actor);

    // Capture stack depth before any trigger/SBA processing so we can detect
    // whether new triggered abilities were added during this pipeline pass.
    let stack_before = state.stack.len();
    // Only a batch parked by an SBA-owned player choice joins the answer's
    // trigger events. Other deferred queues are construction tails whose
    // ordinary drains must neither absorb later events nor rescan delayed
    // triggers.
    let deferred_trigger_batch_was_sba_choice_parked =
        triggers::has_sba_choice_trigger_batch(state);
    // CR 603.3b: the queue boundary between contexts that predate this pass and
    // the ones its own collectors are about to append. `take_sba_choice_trigger_batch`
    // needs it because an answer-generated trigger is collected as `Ordinary`
    // too — origin alone cannot tell it apart from a construction tail that was
    // already queued when the choice opened.
    let deferred_triggers_before_answer = state.deferred_triggers.len();
    let mut consumed_trigger_events =
        std::mem::take(&mut state.consumed_before_priority_trigger_events);
    let mut delayed_trigger_events = Vec::new();
    // Where this pass's delayed scan starts in `events`: the whole buffer,
    // unless the announced-cast batch below already scanned a prefix of it.
    // None retains old wrappers' whole-buffer Priority scan. Some(start)
    // additionally owns delivery before a further prompt, including Some(0)
    // on abort. The bound itself never proves carrier completion.
    let mut delayed_scan_start = delayed_event_start.unwrap_or(0);
    // CR 603.3 + CR 603.3b: the cast observers latched during a finished
    // resolution are put on the stack with this action's fresh observers as
    // ONE batch, above the cast spells; the fresh observers join the queue
    // instead of being dispatched ahead of it.
    let announced_cast_batch = drain_policy == DeferredTriggerDrainPolicy::AdmitsAnnouncedCasts
        && matches!(state.waiting_for, WaitingFor::Priority { .. })
        && triggers::deferred_triggers_hold_announced_casts(state);

    // CR 603.2: Triggered abilities trigger at the moment the event occurs.
    // Scan for triggers BEFORE SBAs so that objects still on the battlefield
    // (e.g., a creature that just took lethal damage) are found by the scan.
    // This follows the same pattern as process_combat_damage_triggers in combat_damage.rs.
    //
    // CR 614.12a + CR 707.9: Mid-entry choice deferral (`CopyTargetChoice`,
    // `ChooseOneOfBranch` enters-counter, and `NamedChoice` as-enters-choose)
    // captures the entering object's `ZoneChanged` event into
    // `state.deferred_entry_events` for replay once the choice resolves. The
    // original event remains in `events` for the frontend animation, but it
    // MUST NOT reach `process_triggers` / `collect_triggers_into_deferred`
    // here — the replay in `replay_deferred_entry_events` owns the single
    // authoritative trigger scan for those events. Without this exclusion, the
    // entry ZoneChanged is collected once here (into `deferred_triggers` via
    // `collect_triggers_into_deferred` when `waiting_for` is `NamedChoice`)
    // and fired a second time by the replay, causing double-fire for ETB
    // observers like Soul Warden (issue #830).
    // CR 603.3b + CR 608.2g: A terminal resolution completion can be installed while a
    // replacement-resume action is finalizing its deferred free cast. That
    // action may have already handled ordinary zone-event triggers, but its
    // just-emitted `SpellCast` still has to join the terminal batch before B's
    // parked trigger drains.
    //
    // CR 603.3 + CR 603.3b + CR 603.6d: a handler that processed its triggers
    // inline set `skip_trigger_scan`; a settled, un-owned as-enters entry it
    // left parked is released into the queue here, ahead of this pass's SBA
    // loop, so the drain below places it.
    if skip_trigger_scan {
        crate::game::engine_replacement::collect_settled_entry_continuation_triggers(state);
    }
    if !skip_trigger_scan || state.pending_resolution_completion.is_some() {
        if !skip_trigger_scan {
            // CR 603.2 + CR 613.1b: control changes the layer pass derived during
            // this action join this scan, so they are collected with the action's
            // other events as one CR 603.3b batch.
            super::layers::publish_layer_control_changes(state, events);
        }
        // A paused logical zone-change owner has already Segment-collected its
        // retained ZoneChanged occurrences into deferred trigger contexts. Do
        // not rediscover those records through the generic post-action scan;
        // its batched definitions remain reserved for final settlement.
        let mut retained_logical_zone_events = retained_logical_zone_events(state);
        if payment_owned || delayed_event_start.is_some() {
            retained_logical_zone_events.extend(retained_cost_events(state));
        }
        // A completed logical owner has already collected its segment and
        // settlement contexts into the deferred queue, and a paused owner that
        // drained may instead have claimed them in the consumed ledger.
        // `filter_already_collected_trigger_events_from` is the single authority
        // for both (CR 603.2c), shared with the search-delivery park family so
        // the two collectors cannot drift.
        let mut unconsumed_events = triggers::uncollected_trigger_events_from(
            state,
            events,
            event_start,
            &consumed_trigger_events,
        );
        unconsumed_events.retain(|event| {
            !matches!(event, GameEvent::PhaseChanged { .. })
                && !crate::game::engine_replacement::entry_event_is_parked(state, event)
                && !retained_logical_zone_events.contains(event)
        });
        delayed_trigger_events = events[event_start..]
            .iter()
            .filter(|event| {
                !matches!(event, GameEvent::PhaseChanged { .. })
                    && !crate::game::engine_replacement::entry_event_is_parked(state, event)
                    && !retained_logical_zone_events.contains(event)
            })
            .cloned()
            .collect();
        if skip_trigger_scan {
            unconsumed_events.retain(|event| matches!(event, GameEvent::SpellCast { .. }));
            delayed_trigger_events.retain(|event| matches!(event, GameEvent::SpellCast { .. }));
        } else {
            // CR 603.6a + CR 611.3c: entries of an entering instruction that is
            // still suspended wait for it; entries held from earlier answers of
            // one that has completed join this scan ahead of this action's own.
            unconsumed_events = unconsumed_events.settle_entry_batch(state);
            unconsumed_events.prepend_released_entries(
                crate::game::engine_replacement::release_settled_entry_continuation(state),
            );
        }
        // CR 603.10 + CR 608.2c: the action's battlefield departures, found in
        // its whole raw list. A departure an earlier collector claimed is
        // absent from the slice below, yet its object observed every event of
        // the action before it.
        let action_departures = triggers::ActionDepartures::from_positions(
            events,
            event_start,
            unconsumed_events.positions(),
            unconsumed_events.leading(),
        );
        let filtered_events = unconsumed_events.events;
        let mut released_entry_origin = None;
        // CR 603.3b: If the resolution step that just ran paused for a player
        // resolution-choice (Scry/Surveil/Dig/Search/...), the triggered
        // abilities it generated (e.g. "whenever you scry, ...") must NOT be
        // collected and ordered now — doing so overwrites the pending choice's
        // WaitingFor (the `OrderTriggers` PromptForChoice arm clobbers
        // `ScryChoice` when 2+ same-controller triggers fire). Park them in
        // `deferred_triggers`; they are drained below once the action settles
        // back to Priority. Mirrors `batch_or_drain_observer_triggers`' B2 branch.
        // CR 603.3b: Terminal-resolution observers join the deferred batch so
        // they are ordered only after the resolving ability has completed.
        // CR 704.3 + CR 117.5 + CR 510.3a: triggered abilities waiting to be put
        // on the stack are put there only when a player WOULD receive priority,
        // and combat-damage triggers specifically go on the stack BEFORE the
        // active player gets priority (CR 510.3a). A parked replacement
        // (a CR 616.1 ordering choice, a CR 616.1b entry-controller choice, or
        // any prompt raised while answering one) is a mid-event pause: the event
        // that triggered these abilities has not finished happening and no player
        // receives priority for the choice. Park the batch instead, so it reaches
        // the stack as ONE CR 603.3b batch once the answer settles resolution
        // back to Priority — splitting it would deny the controller the ordering
        // choice over the whole batch.
        //
        // Keyed on `state.pending_replacement`, NOT on a
        // `WaitingFor::ReplacementChoice` match and NOT by admitting that variant
        // to `engine_resolution_choices::handles`:
        //   * The field is set BEFORE the wait is installed. `replacement.rs`'s
        //     pipeline_loop parks the record and returns `NeedsChoice` with no
        //     write to `waiting_for`; the caller installs the wait afterwards. A
        //     `matches!` on the variant is blind inside that window; the field is
        //     not. It also covers `EntryControllerChoice`, which `handles` does
        //     not admit either.
        //   * `handles` is consulted by four other seams (the reducer's dispatch
        //     arm in engine.rs, `replacement.rs::park_waiting_for`,
        //     `triggers.rs::resolution_completion_can_settle`, and
        //     `park_cast_during_resolution_cast_observers`). Admitting
        //     `ReplacementChoice` there would silently re-home the replacement
        //     pause's whole action-dispatch surface and would make a CHAINED
        //     replacement choice fail to install its own candidate list.
        //
        // Not over-broad: on the ANSWERING path the field is already cleared —
        // `continue_replacement_impl` `.take()`s it as its first statement — so
        // the disjunct is inert at the reducer's own pipeline call and bites only
        // at the unguarded `pass_priority_once_with_pipeline` seam.
        if super::engine_resolution_choices::handles(&state.waiting_for)
            // CR 603.3b + CR 608.2d: a resolution paused on one of its own
            // choices has not reached a priority boundary, so its earlier
            // siblings' triggers must not be ordered yet. `handles` is an
            // action-dispatch predicate and misses the direct-choice frame
            // family (`OptionalEffectChoice`, `OpponentMayChoice`,
            // `ProliferateChoice`, the resolution `PayCost`); the frame stack
            // answers structurally for all of them.
            || triggers::resolution_frame_is_live_off_priority(state)
            || state.waiting_for.is_mana_ability_continuation()
            || state.pending_replacement.is_some()
            || state.pending_resolution_completion.is_some()
            || deferred_trigger_batch_was_sba_choice_parked
            // CR 603.3 + CR 603.3b: a pass that completed a paused resolution
            // puts everything that triggered since a player last received
            // priority — the parked triggers, its final part's and this
            // answer's — on the stack as one batch, through the drain below.
            || final_part_ran
            || payment_owned
            || completed_resolution_batch
            // CR 603.3 + CR 603.3d: while trigger construction or APNAP
            // ordering is live (e.g. a step-entry trigger paused for
            // `TriggerTargetSelection`), park unclaimed ordinary triggers into
            // `deferred_triggers` instead of re-entering
            // `process_triggers_observing` mid-construction.
            || triggers::is_pending_trigger_construction_active(state)
            || state.pending_trigger.is_some()
            || state.pending_trigger_order.is_some()
        {
            triggers::collect_triggers_into_deferred_observing(
                state,
                &filtered_events,
                Some(action_departures),
            );
        } else if announced_cast_batch && state.game_end.is_none() {
            // The action's delayed observers join the batch in the single
            // delayed scan before the combined drain below.
            triggers::collect_triggers_into_deferred_observing(
                state,
                &filtered_events,
                Some(action_departures),
            );
        } else if state.game_end.is_none() {
            // CR 104.1: only while the game is still going. Once this action
            // has recorded a result on `GameState::game_end` (e.g. a CR 104.4b
            // draw declared mid-resolution), the game has already ended, so
            // abilities that triggered on the action's events never go on the
            // stack.
            if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                released_entry_origin = Some(pass_hold_origin(state));
                hold_pass_triggers(state, &filtered_events, Some(action_departures));
            } else {
                triggers::process_triggers_observing(
                    state,
                    &filtered_events,
                    Some(action_departures),
                    events,
                );
            }
        }
        if !skip_trigger_scan && state.game_end.is_none() {
            let first_new_context = state.deferred_triggers.len();
            triggers::collect_released_entry_delayed_observers(state, &filtered_events, events);
            if let Some(origin) = released_entry_origin {
                triggers::stamp_deferred_triggers_from(state, first_new_context, origin);
            }
        }
    }

    // CR 704.3: SBA/trigger loop. SBAs may generate events (e.g., ZoneChanged for
    // dying creatures) that need trigger processing. Repeat until no new SBAs fire,
    // matching the loop pattern in process_combat_damage_triggers.
    //
    // Gate on `Priority`: `process_triggers` may have paused on `OrderTriggers`
    // or a resolution-choice handler may already own `waiting_for` — running SBAs
    // in those states would clobber the open prompt (same failure mode as #2420).
    //
    // CR 704.4 + CR 616.1: this gate also covers the replacement-order-choice
    // case — a `WaitingFor::ReplacementChoice` is not `Priority`, so the loop
    // never runs SBAs while resolution is paused on one. That matters because a
    // `ReplacementChoice` is a mid-resolution pause: the triggering event (e.g. a
    // permanent's "enters with X +1/+1 counters" ETB placement, doubled/incremented
    // by two or more order-material replacements like Branching Evolution + Ozolith,
    // so CR 616.1 makes the application order the controller's choice) has not
    // finished happening — the counters are not on the object yet. CR 704.4
    // ("state-based actions pay no attention to what happens during the resolution
    // of a spell or ability") means checking SBAs now would wrongly send a
    // still-entering 0/0 to the graveyard (CR 704.5f) before its counters land. The
    // loop runs on the next pipeline pass, once the choice is answered and
    // resolution settles back to Priority.
    //
    // Player-loss SBAs remain covered mid-choice by `reconcile_terminal_result`
    // (engine.rs), which deliberately runs the SBA loop even while paused on a
    // replacement choice so the engine never waits on a player who has already
    // lost (#962). That path is safe against the 0/0-destruction described above
    // because `check_state_based_actions` itself honors the same CR 704.4
    // exemption: it returns before the object-destroying SBAs whenever
    // `pending_replacement` is set, so the mid-choice player-loss net processes
    // the loss without sending the still-entering permanent to the graveyard.
    while matches!(state.waiting_for, WaitingFor::Priority { .. }) {
        let events_before = events.len();
        // CR 702.145c + CR 702.145f: a permanent whose face disagrees with day or night
        // transforms (not a state-based action). Run here, after this action's triggers were
        // scanned above: CR 603.10 checks an entry's triggers against the objects immediately
        // after it, so an entering token's own enters triggers see the face it entered with.
        // CR 603.10: its Transformed events are checked against the objects as they exist
        // immediately after the transform, so they are collected before this iteration's SBA
        // check can remove a transformed permanent or an observer (CR 704.5f + CR 111.7: a
        // token that dies has ceased to exist when the SBA batch is collected). They are
        // placed with this iteration's SBA batch below (CR 603.3b + CR 117.5). This
        // iteration's SBA check sees the face it turned to.
        super::day_night::keep_faces_in_agreement(state, events);
        let mut iteration_contexts = Vec::new();
        if events.len() > events_before {
            consumed_trigger_events.extend(std::mem::take(
                &mut state.consumed_before_priority_trigger_events,
            ));
            let transform_events = triggers::filter_already_collected_trigger_events_from(
                state,
                events,
                events_before,
                &consumed_trigger_events,
            );
            iteration_contexts = triggers::collect_pending_triggers(state, &transform_events);
        }
        let sba_events_start = events.len();
        let departure_queued = sba::check_state_based_actions_in_pass(state, events);
        let departure_first_queued = state
            .deferred_triggers
            .len()
            .saturating_sub(departure_queued);
        if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            // CR 603.3b + CR 903.9a: an SBA batch can open a resumable
            // non-priority choice (for example, a commander-zone return choice)
            // before the ordinary priority-path collector runs. Preserve every
            // trigger from the completed SBA batch until that choice is
            // answered; otherwise its ZoneChanged events are never scanned.
            // CR 104.1: GameOver is terminal, so elimination's cleanup must not
            // be repopulated from the events that ended the game.
            let origin = parked_batch_origin(&state.waiting_for);
            if !matches!(state.waiting_for, WaitingFor::GameOver { .. })
                && events.len() > events_before
            {
                // CR 800.4d: a triggered ability that would be controlled by a player who has
                // left the game isn't put on the stack. The transform contexts were held
                // outside the queue, so this check's elimination prune didn't reach them.
                iteration_contexts =
                    triggers::retire_departed_controller_contexts(state, iteration_contexts);
                consumed_trigger_events.extend(std::mem::take(
                    &mut state.consumed_before_priority_trigger_events,
                ));
                let sba_events = triggers::filter_already_collected_trigger_events_from(
                    state,
                    events,
                    sba_events_start,
                    &consumed_trigger_events,
                );
                // A player's departure in that batch queued its own triggers
                // (CR 603.10a); they wait behind the choice under the batch's origin.
                triggers::stamp_deferred_triggers_from(state, departure_first_queued, origin);
                iteration_contexts.extend(triggers::collect_pending_triggers(state, &sba_events));
                triggers::queue_parked_trigger_contexts(state, iteration_contexts, origin);
                // CR 603.2c: occurrences a collector claimed for every collector
                // (a player's departure, collected once against the observers
                // latched before it) are not offered to the delayed scan again.
                // Ordinary-only zone-change claims leave occurrences eligible
                // for delayed collection. Preserve their full-buffer ordinals.
                let unclaimed_sba = triggers::unclaimed_trigger_events_from(
                    events,
                    events_before,
                    triggers::TriggerCollectionRequester::Delayed,
                    &consumed_trigger_events,
                );
                let first_sba_delayed = state.deferred_triggers.len();
                triggers::collect_unclaimed_delayed_triggers_into_deferred(
                    state,
                    events,
                    &unclaimed_sba,
                );
                // Fold the SBA delayed claims into the pass-local accumulator now so an
                // intervening `check_exile_returns` pass cannot drop them before the
                // `paused_exit_owns_delayed` scan below runs (CR 603.2c).
                consumed_trigger_events.extend(std::mem::take(
                    &mut state.consumed_before_priority_trigger_events,
                ));
                triggers::stamp_deferred_triggers_from(state, first_sba_delayed, origin);
            }
            // CR 117.5 + CR 603.3b: the boundary's queued batch waits behind the
            // choice with the SBA batch, under the same origin.
            triggers::stamp_priority_boundary_batch(state, origin);
            break;
        }
        if events.len() > events_before {
            // CR 800.4d: a triggered ability that would be controlled by a player who has
            // left the game isn't put on the stack. The transform contexts were held
            // outside the queue, so this check's elimination prune didn't reach them.
            iteration_contexts =
                triggers::retire_departed_controller_contexts(state, iteration_contexts);
            consumed_trigger_events.extend(std::mem::take(
                &mut state.consumed_before_priority_trigger_events,
            ));
            let sba_events = triggers::filter_already_collected_trigger_events_from(
                state,
                events,
                sba_events_start,
                &consumed_trigger_events,
            );
            iteration_contexts.extend(triggers::collect_pending_triggers(state, &sba_events));
            // CR 603.3b: SBA-generated triggers join the terminal batch rather
            // than being ordered before its final cast trigger is collected.
            // CR 117.5 + CR 603.3b: in the pass that ran a spell's final part,
            // they join that resolution's batch the same way.
            let origin = if state.pending_resolution_completion.is_some()
                || announced_cast_batch
                || final_part_ran
                || payment_owned
                || completed_resolution_batch
            {
                triggers::DeferredTriggerBatchOrigin::Ordinary
            } else {
                pass_hold_origin(state)
            };
            // A player's departure in that batch queued its own triggers
            // (CR 603.10a); they join the batch like the rest.
            triggers::stamp_deferred_triggers_from(state, departure_first_queued, origin);
            triggers::queue_parked_trigger_contexts(state, iteration_contexts, origin);
            if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
        } else {
            break;
        }
    }

    // CR 610.3: "until this leaves" returns are immediate one-shot effects.
    // A resolving effect can remove the source and then pause for a later
    // SearchChoice (Boseiju) or other resolution choice. Process the return
    // before that choice is surfaced; otherwise the source's ZoneChanged
    // event is lost with this pipeline pass and its exiled card never returns.
    let events_before_exile_returns = events.len();
    let deferred_trigger_count_before_exile_returns = state.deferred_triggers.len();
    // CR 104.1: only while the game is still going. Once this action has recorded
    // a result on `GameState::game_end`, the game has already ended, so a source
    // that left the battlefield must not move its linked exiled card back through
    // the zone-change pipeline. The reachable case is the game-ending elimination
    // itself: CR 800.4a sweeps every object the losing player owns off the
    // battlefield BEFORE `end_game` records the result, so the source's
    // `ZoneChanged` is already sitting in this batch when the pass runs.
    // `game_end` is the authority here, not `waiting_for`: a later step of the
    // same action can overwrite the wait (a CR 616.1 replacement-order prompt on
    // the resolving spell's own zone move), and only
    // `engine::reconcile_terminal_result` restores it at the action boundary. The
    // collection block below is keyed on the events this call appends, so it goes
    // inert with it rather than needing a second guard.
    if state.game_end.is_none() {
        check_exile_returns(state, events);
        // CR 117.5 + CR 603.2: a control change derived since the scan above
        // (an exile return re-attaching an Aura) joins this boundary's batch
        // through the collection below, before placement. Under any other wait
        // the action-return drain collects it.
        if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            super::layers::publish_layer_control_changes(state, events);
        }
    }
    if events.len() > events_before_exile_returns {
        let exile_return_events: Vec<_> = events[events_before_exile_returns..].to_vec();
        let consumed_exile_return_events =
            std::mem::take(&mut state.consumed_before_priority_trigger_events);
        let unconsumed_exile_return_events = triggers::filter_consumed_trigger_events(
            &exile_return_events,
            triggers::TriggerCollectionRequester::Ordinary,
            &consumed_exile_return_events,
        );
        // CR 603.3b: Exile-return triggers also join a terminal batch so they
        // cannot be ordered before the final cast trigger is collected, and
        // join the batch of a resolution whose final part ran in this pass.
        triggers::collect_triggers_into_deferred(state, &unconsumed_exile_return_events);
        // CR 117.5 + CR 603.3b: at a priority boundary they, with whatever the
        // returns queued, are that boundary's batch.
        if matches!(state.waiting_for, WaitingFor::Priority { .. })
            && state.pending_resolution_completion.is_none()
            && !announced_cast_batch
            && !final_part_ran
            && !payment_owned
            && !completed_resolution_batch
        {
            triggers::stamp_deferred_triggers_from(
                state,
                deferred_trigger_count_before_exile_returns,
                triggers::DeferredTriggerBatchOrigin::PriorityBoundary,
            );
        }
    }

    // CR 117.5 + CR 603.3b + CR 603.8: a pass that settles at Priority places
    // ONE batch: the boundary partition, the queue its arm may drain, its
    // delayed triggers and the state triggers.
    // Each arm only selects which queued contexts may join; placement is the
    // single `place_priority_batch` call.
    let carrier_before_terminal = state.resolving_stack_entry.as_ref().map(|entry| entry.id);
    let completion_settled = settle_pending_resolution_completion(state, events);
    if completion_settled
        && carrier_before_terminal.is_some()
        && state.resolving_stack_entry.is_none()
        && matches!(state.waiting_for, WaitingFor::Priority { .. })
    {
        effective_default = state.waiting_for.clone();
        completion_recipient = completed_priority_recipient(state);
    }
    // CR 608.2c: a staged payment still owns this instruction, so its pass places no batch.
    if !payment_owned && matches!(state.waiting_for, WaitingFor::Priority { .. }) {
        let mut answer_delayed_events: Option<&[GameEvent]> = None;
        let sba_choice_answer = !completion_settled
            && deferred_trigger_batch_was_sba_choice_parked
            && !state.deferred_triggers.is_empty();
        // CR 603.3b: the SBA-choice partition and its answer's triggers are one
        // batch. Taken first: its positional prefix must not shrink.
        let mut batch = if sba_choice_answer {
            triggers::take_sba_choice_trigger_batch(state, deferred_triggers_before_answer)
        } else {
            Vec::new()
        };
        // CR 117.5 + CR 603.3b: the boundary's own partition joins ungated, and
        // its ownership is consumed before any whole-queue take below.
        batch.append(&mut triggers::take_priority_boundary_batch(state));
        // CR 603.3 + CR 603.3b: release a settled, un-owned as-enters entry into
        // the queue before the gate reads it, so it shares this drain with the
        // triggers already queued. Collecting is safe under every gate; only
        // placement is gated.
        crate::game::engine_replacement::collect_settled_entry_continuation_triggers(state);
        let queue_drains = if completion_settled {
            triggers::stack_object_announcement_drain_allowed(state)
        } else {
            triggers::can_drain_deferred_triggers(state, drain_policy)
        };
        if queue_drains {
            batch.append(&mut state.deferred_triggers);
        }
        // CR 603.12: the `Any` scope over an empty slice would expire every
        // live reflexive delayed trigger, so only real answer events select it.
        if sba_choice_answer && !delayed_trigger_events.is_empty() {
            answer_delayed_events = Some(&delayed_trigger_events);
        }
        // CR 104.1: once the game has ended nothing more triggers.
        if state.game_end.is_none() {
            let delayed_input = unclaimed_delayed_trigger_input(
                state,
                events,
                delayed_scan_start,
                &mut consumed_trigger_events,
                delayed_event_start,
            );
            batch.extend(triggers::collect_unclaimed_delayed_trigger_contexts(
                state,
                events,
                &delayed_input,
            ));
            delayed_scan_start = events.len();
            let state_triggers = triggers::collect_state_triggers(state, &batch);
            batch.extend(state_triggers);
        }
        if let Some(wf) = place_priority_batch(state, batch, answer_delayed_events, events) {
            state.waiting_for = wf;
        }
    }

    if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
        // CR 603.2 + CR 603.2c + CR 603.3 + CR 603.7 + CR 608.2d: an action that
        // pauses off-Priority (mid-resolution choice frame, frameless resolution
        // choice, mid-resolution replacement, SBA-owned choice, payment, or further
        // canonical prompt) must collect delayed triggers watching its already-
        // produced events now into `deferred_triggers`; the answer runs on a fresh
        // event buffer. Skip once the game has ended (CR 104.1) or while a combat
        // damage batch is parked (CR 510.2 + CR 510.3a — combat_damage owns both
        // ordinary and delayed triggers for that batch).
        let paused_exit_owns_delayed = delayed_event_start.is_some()
            || payment_owned
            || triggers::resolution_frame_is_live_off_priority(state)
            || state.waiting_for.is_mana_ability_continuation()
            || super::engine_resolution_choices::handles(&state.waiting_for)
            || state.pending_replacement.is_some()
            || state.resolving_stack_entry.is_some()
            // CR 603.2c + CR 603.3 + CR 603.3b + CR 603.3d + CR 603.7 + CR 603.7a:
            // when a step-entry trigger or `place_priority_batch` pauses on trigger
            // construction or ordering, collect delayed triggers watching unclaimed
            // action events (such as step-entry TBA events or pre-pause batch
            // events) into `deferred_triggers` before the action buffer drops.
            // `delayed_scan_start` and `unclaimed_delayed_trigger_input` prevent
            // double-scanning events already scanned before `place_priority_batch`.
            || triggers::is_pending_trigger_construction_active(state)
            || state.pending_trigger.is_some()
            || state.pending_trigger_order.is_some();
        if paused_exit_owns_delayed
            && state.game_end.is_none()
            && !matches!(state.waiting_for, WaitingFor::GameOver { .. })
            && !state.combat_damage_batch_parked()
        {
            let delayed_input = unclaimed_delayed_trigger_input(
                state,
                events,
                delayed_scan_start,
                &mut consumed_trigger_events,
                delayed_event_start,
            );
            let first_new_context = state.deferred_triggers.len();
            triggers::collect_unclaimed_delayed_triggers_into_deferred(
                state,
                events,
                &delayed_input,
            );
            // CR 603.3b + CR 903.9a + CR 704.5j + CR 310.11: pre-SBA delayed
            // triggers collected behind an SBA-owned choice join that choice's
            // combined trigger batch.
            if sba_choice_requires_combined_trigger_batch(&state.waiting_for) {
                triggers::stamp_deferred_triggers_from(
                    state,
                    first_new_context,
                    triggers::DeferredTriggerBatchOrigin::StateBasedActionChoice,
                );
            }
        }
        if matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
            match_flow::handle_game_over_transition(state);
        }
        persist_carried_recipient_across_prompt(state, priority_recipient, completion_recipient);
        state.consumed_before_priority_trigger_events.clear();
        return Ok(state.waiting_for.clone());
    }

    // CR 800.4: If SBAs eliminated the player who was about to receive priority,
    // respect the reassignment that eliminate_player() already performed.
    if let Some(player) = effective_default.acting_player() {
        if !players::is_alive(state, player) {
            state.consumed_before_priority_trigger_events.clear();
            // CR 603.3c + CR 603.3d: a trigger this pass placed still announces its choices.
            if let Some(waiting_for) = begin_pending_trigger_target_selection(state, events)? {
                state.waiting_for = waiting_for;
                persist_carried_recipient_across_prompt(
                    state,
                    priority_recipient,
                    completion_recipient,
                );
            }
            return Ok(state.waiting_for.clone());
        }
    }

    let delayed_input = unclaimed_delayed_trigger_input(
        state,
        events,
        delayed_scan_start,
        &mut consumed_trigger_events,
        delayed_event_start,
    );
    if payment_owned {
        triggers::collect_unclaimed_delayed_triggers_into_deferred(state, events, &delayed_input);
        state.consumed_before_priority_trigger_events.clear();
        return Ok(state.waiting_for.clone());
    }
    let delayed_events = triggers::check_delayed_triggers(state, &delayed_input.events);
    events.extend(delayed_events);
    state.consumed_before_priority_trigger_events.clear();

    // CR 603.3b: check_delayed_triggers may have paused the batch on a same-controller
    // ordering choice; surface it before the priority fallthrough clobbers it. Scoped
    // to OrderTriggers so the Breeches target-selection pause (which sets
    // pending_trigger and is re-derived at begin_pending_trigger_target_selection)
    // is untouched.
    if matches!(state.waiting_for, WaitingFor::OrderTriggers { .. }) {
        persist_carried_recipient_across_prompt(state, priority_recipient, completion_recipient);
        return Ok(state.waiting_for.clone());
    }

    if let Some(waiting_for) = begin_pending_trigger_target_selection(state, events)? {
        state.waiting_for = waiting_for.clone();
        persist_carried_recipient_across_prompt(state, priority_recipient, completion_recipient);
        return Ok(waiting_for);
    }

    if state.stack.len() > stack_before {
        // CR 117.5: trigger placement precedes the scheduled priority grant.
        let outgoing = flush_pending_priority_intercepts(
            state,
            WaitingFor::Priority {
                player: priority_recipient_after_departure(state, priority_recipient),
            },
            effective_default.acting_player(),
        );
        return Ok(outgoing);
    }

    super::layers::flush_layers(state);

    Ok(flush_pending_priority_intercepts(
        state,
        effective_default.clone(),
        effective_default.acting_player(),
    ))
}

/// CR 603.2 + CR 603.2c + CR 603.7: the input of a post-action pass's delayed
/// scan: `events[start..]` minus every occurrence a collector has claimed. The
/// claims still in the pass ledger are folded into `consumed` first. The
/// announced-cast batch and the final scan both read through here; the final
/// scan starts where the batch's scan ended, so no occurrence is scanned twice
/// whatever ordinals the batch's own claims carry. The kept events remember
/// their buffer positions, so a claim the batch's scan publishes is the
/// full-buffer occurrence it matched (CR 603.2c).
pub(super) fn unclaimed_delayed_trigger_input(
    state: &mut GameState,
    events: &[GameEvent],
    start: usize,
    consumed: &mut Vec<triggers::ConsumedTriggerEventOccurrence>,
    delivery_start: Option<usize>,
) -> triggers::UnclaimedTriggerEvents {
    consumed.extend(std::mem::take(
        &mut state.consumed_before_priority_trigger_events,
    ));
    let mut input = triggers::unclaimed_trigger_events_from(
        events,
        start,
        triggers::TriggerCollectionRequester::Delayed,
        consumed,
    );
    // CR 603.2c + CR 614.12a: off-Priority pauses (including frameless choices
    // like `DiscardToHandSize` and mid-entry `NamedChoice`/`CopyTargetChoice`)
    // must omit `PhaseChanged`, parked entries, and retained logical-zone/cost
    // events so they are neither triggered prematurely nor double-scanned on
    // settlement.
    if delivery_start.is_some()
        || state.payment_transaction.is_some()
        || state.payment_transaction_replay
        || !matches!(state.waiting_for, WaitingFor::Priority { .. })
    {
        let mut retained = retained_logical_zone_events(state);
        retained.extend(retained_cost_events(state));
        input.retain(|event| {
            !matches!(event, GameEvent::PhaseChanged { .. })
                && !crate::game::engine_replacement::entry_event_is_parked(state, event)
                && !retained.contains(event)
        });
    }
    input
}

/// CR 603.2c: exact cost occurrences still retained by their typed payment
/// owner, including suspended parent mana cursors, await that owner's scan.
pub(crate) fn retained_cost_events(state: &GameState) -> Vec<GameEvent> {
    state
        .pending_cost_move_resume
        .as_ref()
        .map(PendingCostMoveResume::retained_cost_events)
        .unwrap_or_default()
}

/// CR 603.3b: place a priority boundary's one batch, returning the prompt it
/// opens. `answer_delayed_events` carries an SBA-choice answer's events, which
/// select the `Any` delayed-trigger scope.
fn place_priority_batch(
    state: &mut GameState,
    batch: Vec<triggers::PendingTriggerContext>,
    answer_delayed_events: Option<&[GameEvent]>,
    events: &mut Vec<GameEvent>,
) -> Option<WaitingFor> {
    if batch.is_empty() && answer_delayed_events.is_none() {
        return None;
    }
    let outcome = match answer_delayed_events {
        Some(delayed) => triggers::process_collected_triggers_with_sba_answer_events(
            state, batch, delayed, events,
        ),
        None => triggers::process_collected_triggers_with_delayed_phase_events(
            state,
            batch,
            &[],
            events,
        ),
    };
    outcome
        .prompt
        .filter(|wf| !matches!(wf, WaitingFor::Priority { .. }))
}

/// CR 603.2 + CR 603.3: queue a batch of triggered abilities that an action
/// collected itself, staged so it could be admitted or refused whole, with the
/// batch the current wait parks. At a priority boundary that is the boundary's
/// own batch, placed by the pass that follows; during any other decision the
/// batch waits until a player would next receive priority, exactly as that
/// wait's own triggers would.
///
/// CR 603.2c: `events` were collected once, here, so they are claimed for the
/// ordinary collector: neither the following priority pass nor a paused
/// announcement's carrier collects them again. `events` is the action's whole
/// event buffer, so its indices are the occurrences the claim records.
pub(crate) fn queue_collected_triggers(
    state: &mut GameState,
    events: &[GameEvent],
    collection: triggers::PendingActivationTriggerCollection,
) {
    let origin = parked_batch_origin(&state.waiting_for);
    let mut contexts = Vec::new();
    collection.commit_into(state, &mut contexts);
    let first_new_context = state.deferred_triggers.len();
    state.deferred_triggers.extend(contexts);
    triggers::stamp_deferred_triggers_from(state, first_new_context, origin);
    super::announcement_triggers::claim_ordinary_collected_span(state, events, 0, events.len());
}

/// The origin a boundary batch parks with behind `waiting_for`: SBA-owned
/// choices merge with their answer; any other wait keeps the batch its own.
/// The single authority for both parkers: this pipeline's SBA pass and the
/// turn interpreter's step-entry park (`turns::park_step_entry_triggers`).
pub(crate) fn parked_batch_origin(
    waiting_for: &WaitingFor,
) -> triggers::DeferredTriggerBatchOrigin {
    if sba_choice_requires_combined_trigger_batch(waiting_for) {
        triggers::DeferredTriggerBatchOrigin::StateBasedActionChoice
    } else {
        triggers::DeferredTriggerBatchOrigin::PriorityBoundary
    }
}

/// CR 117.5 + CR 603.3b: hold a pass's triggers for the boundary's one batch.
/// A resolving spell that still owes its final part owns their placement.
/// `action_departures` carries the action's raw-list battlefield departures
/// (CR 603.10 + CR 608.2c); `None` derives them from `events`.
fn hold_pass_triggers(
    state: &mut GameState,
    events: &[GameEvent],
    action_departures: Option<triggers::ActionDepartures>,
) {
    triggers::collect_parked_triggers_into_deferred_observing(
        state,
        events,
        pass_hold_origin(state),
        action_departures,
    );
}

/// Unfinished instructions or terminal delivery own this resolution's placement.
fn pass_hold_origin(state: &GameState) -> triggers::DeferredTriggerBatchOrigin {
    if super::stack::resolving_spell_owes_completion(state) {
        triggers::DeferredTriggerBatchOrigin::Ordinary
    } else {
        triggers::DeferredTriggerBatchOrigin::PriorityBoundary
    }
}

/// CR 903.9a + CR 704.5j + CR 310.11: SBA-owned commander, legend, and
/// battle-protector choices park a trigger batch that must merge with answer
/// events before CR 603.3b ordering. Replacement choices are instead owned by
/// `pending_replacement`'s resolution path and must not join this batch.
fn sba_choice_requires_combined_trigger_batch(waiting_for: &WaitingFor) -> bool {
    matches!(
        waiting_for,
        WaitingFor::CommanderZoneChoice { .. }
            | WaitingFor::ChooseLegend { .. }
            | WaitingFor::BattleProtectorChoice { .. }
    )
}

/// Re-point a named priority recipient who has left the game to the next player
/// in turn order still in it. For a departed non-active recipient, apply the
/// CR 800.4a next-seat handoff to the deferred CR 117.3c grant; CR 800.4j
/// governs a departed active player. With no named recipient, the active
/// player receives the priority — or, once the active player has left, the next
/// player in turn order still in it (`living_priority_seat`).
fn priority_recipient_after_departure(state: &GameState, recipient: Option<PlayerId>) -> PlayerId {
    match recipient {
        Some(player) if players::is_alive(state, player) => player,
        Some(player) => players::next_player_in_turn_order(state, player),
        None => super::engine::living_priority_seat(state),
    }
}

/// CR 117.3c + CR 117.5: persist a priority recipient across any ordering or
/// trigger-construction prompt this pipeline pass just installed, so the
/// construction finisher can hand priority back to that player once the batch
/// has finished announcing. The recipient is either a settled convergence's
/// carried player or the ordinary priority-window actor of this pass.
///
/// CR 117.3b + CR 117.5: a pass that retired its exact resolving carrier
/// supplies that completion's synchronized active-player recipient here as
/// well, so constructing the batch it completes cannot hand priority to the
/// trigger controller instead. A carried recipient takes precedence.
///
/// CR 800.4a + CR 800.4j: either source can name a player who has left the
/// game: the early sites read them before this pass's state-based actions, and
/// elimination re-points only an already installed recipient. The persisted
/// player is always re-pointed here, so a recipient this pass eliminated cannot
/// be installed dead.
///
/// With no recipient — every ordinary wrapper that retired no carrier and had
/// no non-active actor — this is a no-op, and the existing
/// active-player/controller fallbacks at each construction seam are untouched.
/// When ordering opens, the same player is stored in both authorities:
/// `PendingTriggerOrder::resume_after_ordering` (which
/// `handle_order_triggers` consumes and then drops) and the durable recipient
/// (which stays authoritative across every early return after that order
/// carrier is taken).
fn persist_carried_recipient_across_prompt(
    state: &mut GameState,
    priority_recipient: Option<PlayerId>,
    completion_recipient: Option<PlayerId>,
) {
    let Some(player) = priority_recipient
        .or(completion_recipient)
        .map(|player| priority_recipient_after_departure(state, Some(player)))
    else {
        return;
    };
    if !triggers::is_trigger_construction_prompt(&state.waiting_for) {
        return;
    }
    if matches!(state.waiting_for, WaitingFor::OrderTriggers { .. }) {
        triggers::preserve_order_triggers_resume(state, WaitingFor::Priority { player });
    }
    triggers::preserve_trigger_construction_priority_recipient(state, player);
}

/// CR 117.3b: the player a completed resolution's synchronized wait gives
/// priority to. CR 117.4: none when the settlement granted no priority because
/// a player had already passed in that window; the pass succession, not the
/// completion, owns that window's recipient.
fn completed_priority_recipient(state: &GameState) -> Option<PlayerId> {
    if !super::engine::completed_resolution_grants_priority(state) {
        return None;
    }
    match &state.waiting_for {
        WaitingFor::Priority { player } => Some(*player),
        _ => None,
    }
}

/// The zone-change occurrences a paused logical zone-change owner retains for
/// its own final settlement (CR 603.2c: collected once, by that owner). Under a
/// merged permanent's linked component child this includes the announcing owner
/// beneath it (CR 730.3).
pub(crate) fn retained_logical_zone_events(state: &GameState) -> Vec<GameEvent> {
    state
        .resolution_stack
        .parked_zone_change_owners()
        .into_iter()
        .flat_map(|(group, paused_current)| {
            group
                .all_origin_occurrences
                .iter()
                .map(|occurrence| occurrence.event.clone())
                .chain(
                    paused_current
                        .into_iter()
                        .flat_map(|paused| paused.delivery_events.iter().cloned()),
                )
        })
        .collect()
}

/// CR 603.3b + CR 608.2g: settles a terminal resolution marker only after its
/// final free cast has actually been announced. The drain uses the
/// stack-announcement boundary so B/C's triggers may be ordered above their
/// still-stacked spells, rather than the ordinary resolution drain's spell guard.
pub(super) fn settle_pending_resolution_completion(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> bool {
    let Some(completion) = state.pending_resolution_completion.as_ref() else {
        return false;
    };
    let final_cast = completion.final_cast;
    if !matches!(state.waiting_for, WaitingFor::Priority { .. })
        || !triggers::resolution_completion_can_settle(state)
    {
        return false;
    }
    if final_cast.is_some_and(|object_id| {
        !state
            .objects
            .get(&object_id)
            .is_some_and(|object| object.zone == crate::types::zones::Zone::Stack)
    }) {
        return false;
    }
    let Some(carrier) = state.resolving_stack_entry.as_ref().map(|entry| entry.id) else {
        return false;
    };
    // CR 608.2c: remove only this terminal marker while checking every other
    // instruction owner. Refusal leaves the terminal obligation installed.
    let completion = state.pending_resolution_completion.take();
    if !super::engine::resolution_instructions_are_done(state) {
        state.pending_resolution_completion = completion;
        return false;
    }
    if matches!(
        state.resolving_stack_outcome,
        Some(crate::types::game_state::StackReportDebt::SpellDelivery { .. })
    ) {
        state.pending_resolution_completion = completion;
        return false;
    }
    ensure_terminal_cast_spell_triggers_collected(state, final_cast);
    // CR 608.2n: the rippled spell's own final part runs first, through the
    // single final-part authority; should it park a question of its own, the
    // carrier stays and the parked triggers wait for the ordinary
    // priority-boundary drain instead of the post-announcement one. A carrier
    // that owes no final part is retired here as at any completed resolution.
    if super::stack::resolving_spell_owes_completion(state) {
        super::engine::run_spell_final_part_if_due(state, events);
    } else {
        super::engine::settle_resolving_stack_entry_after_continuation_resume(state);
    }
    state
        .resolving_stack_entry
        .as_ref()
        .is_none_or(|entry| entry.id != carrier)
}

/// CR 603.2 + CR 603.3b + CR 608.2g: replacement-resume casts can complete
/// below the ordinary event-scan seam. At terminal Ripple settlement, recover
/// the one authoritative SpellCast event from the fully announced spell if it
/// has not already been collected into this ordering batch.
fn ensure_terminal_cast_spell_triggers_collected(
    state: &mut GameState,
    final_cast: Option<ObjectId>,
) {
    let Some(object_id) = final_cast else {
        return;
    };
    let already_collected = state.deferred_triggers.iter().any(|context| {
        matches!(
            context.pending.trigger_event.as_ref(),
            Some(GameEvent::SpellCast { object_id: event_id, .. }) if *event_id == object_id
        )
    });
    if already_collected {
        return;
    }
    let Some(object) = state.objects.get(&object_id) else {
        return;
    };
    let event = GameEvent::spell_cast(state, object, object.controller);
    triggers::collect_triggers_into_deferred(state, &[event]);
}

fn flush_pending_priority_intercepts(
    state: &mut GameState,
    outgoing: WaitingFor,
    semantic_caster: Option<crate::types::player::PlayerId>,
) -> WaitingFor {
    let outgoing = super::effects::paradigm::flush_pending_remaining_offers(state, outgoing);
    let outgoing = flush_pending_miracle_offer(state, outgoing);
    match semantic_caster {
        Some(caster) => {
            super::precast_copy_shortcut::maybe_offer_after_cast_triggers(state, caster, outgoing)
        }
        None => outgoing,
    }
}

/// CR 702.94a + CR 603.11: Intercept a `WaitingFor::Priority` and replace it
/// with the head of `pending_miracle_offers` as `WaitingFor::MiracleReveal`,
/// dropping the queued offer so a subsequent Priority flush picks up the next
/// one (or returns the original Priority if the queue is empty).
///
/// Pass-through for any non-Priority `WaitingFor`: miracle prompts only
/// interrupt the normal priority window, not nested choices (mana payment,
/// target selection, etc.) that must complete before priority is granted.
///
/// Stale-offer filtering: offers whose `object_id` is no longer in the offer
/// player's hand (moved/exiled/destroyed between queue time and flush) are
/// discarded without prompting — the reveal is offered "as you draw it" per
/// CR 702.94a, and the card can no longer be revealed from hand.
fn flush_pending_miracle_offer(state: &mut GameState, outgoing: WaitingFor) -> WaitingFor {
    if !matches!(outgoing, WaitingFor::Priority { .. }) {
        return outgoing;
    }
    // `pop_next_live_miracle_offer` already drains stale entries internally,
    // so a single pop is sufficient here. Consume the offer regardless of the
    // player's eventual accept/decline so the queue progresses even if the
    // same spell's resolution queued multiple offers for the same player.
    match pop_next_live_miracle_offer(state) {
        Some(offer) => WaitingFor::MiracleReveal {
            player: offer.player,
            object_id: offer.object_id,
            cost: offer.cost,
        },
        None => outgoing,
    }
}

/// Pop the next `MiracleOffer` whose `object_id` is still in the player's
/// hand. Stale offers (card left the hand) are discarded. Returns `None`
/// when the queue is empty or contains only stale entries.
fn pop_next_live_miracle_offer(
    state: &mut GameState,
) -> Option<crate::types::game_state::MiracleOffer> {
    while !state.pending_miracle_offers.is_empty() {
        let offer = state.pending_miracle_offers.remove(0);
        let still_in_hand = state.objects.get(&offer.object_id).is_some_and(|obj| {
            obj.zone == crate::types::zones::Zone::Hand && obj.owner == offer.player
        });
        if still_in_hand {
            return Some(offer);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::collections::{HashSet, VecDeque};

    use super::*;
    use crate::game::triggers::{
        ConsumedTriggerEventOccurrence, ConsumedTriggerEventScope, DeferredTriggerBatchOrigin,
    };
    use crate::game::zones::create_object;
    use crate::types::ability::{
        DelayedTriggerCondition, DelayedTriggerLifetime, Effect, QuantityExpr, ResolvedAbility,
        TargetFilter, TriggerDefinition, TurnUpCostSource, WheneverEventExpiry,
    };
    use crate::types::card_type::{CoreType, Supertype};
    use crate::types::game_state::{
        CombatDamageSubStep, DelayedTrigger, ExileLink, ExileLinkKind, GameEnd,
        LogicalZoneChangeOccurrence, PendingBatchDeliveries, PendingCombatLifelink,
        PendingCostMoveCompletion, PendingCostMoveResume, PendingReplacement,
        ReplacementChoiceKind, TurnFaceUpMoveKind, ZoneChangeRecord, ZoneDeliveryExileTracking,
    };
    use crate::types::identifiers::{CardId, ObjectIncarnationRef};
    use crate::types::phase::Phase;
    use crate::types::proposed_event::ProposedEvent;
    use crate::types::triggers::TriggerMode;
    use crate::types::zones::{EtbTapState, Zone};

    fn minimal_zone_changed(object_id: ObjectId, from: Zone, to: Zone) -> GameEvent {
        GameEvent::ZoneChanged {
            object_id,
            from: Some(from),
            to,
            record: Box::new(ZoneChangeRecord::test_minimal(object_id, Some(from), to)),
        }
    }

    fn minimal_pending_replacement(proposed: ProposedEvent) -> PendingReplacement {
        PendingReplacement {
            damage_delivery_owner: None,
            settled_damage_guards: Vec::new(),
            proposed,
            token_substitute: None,
            sacrifice_provenance: None,
            destroy_provenance: None,
            candidates: Vec::new(),
            search_found_candidates: Vec::new(),
            ordering_peers: Vec::new(),
            depth: 0,
            is_optional: false,
            choice_player: None,
            exile_controller: None,
            exile_duration: None,
            exile_tracking: ZoneDeliveryExileTracking::None,
            excess_recipient: None,
            lifelink_bonus: 0,
            source_incarnation: None,
            may_cost_paid: false,
            may_cost_remaining: None,
            delivery_boundary: None,
            unrepresentable_life_change: Default::default(),
        }
    }

    fn dummy_delayed_ability(source_id: ObjectId, controller: PlayerId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
            Vec::new(),
            source_id,
            controller,
        )
    }

    #[test]
    fn unclaimed_delayed_input_filters_phase_changed_only_off_priority() {
        let events = vec![GameEvent::PhaseChanged {
            phase: Phase::Cleanup,
        }];

        // Frameless off-Priority wait: DiscardToHandSize omits PhaseChanged.
        let mut discard_state = GameState::new_two_player(1);
        discard_state.waiting_for = WaitingFor::DiscardToHandSize {
            player: PlayerId(0),
            count: 1,
            cards: Vec::new(),
        };
        let mut consumed = Vec::new();
        let discard_input =
            unclaimed_delayed_trigger_input(&mut discard_state, &events, 0, &mut consumed, None);
        assert!(
            discard_input.events.is_empty(),
            "DiscardToHandSize off-Priority pause must filter PhaseChanged, got {:?}",
            discard_input.events
        );

        // Resolution-choice off-Priority wait: ScryChoice omits PhaseChanged.
        let mut scry_state = GameState::new_two_player(2);
        scry_state.waiting_for = WaitingFor::ScryChoice {
            player: PlayerId(0),
            cards: Vec::new(),
        };
        let mut consumed = Vec::new();
        let scry_input =
            unclaimed_delayed_trigger_input(&mut scry_state, &events, 0, &mut consumed, None);
        assert!(
            scry_input.events.is_empty(),
            "ScryChoice off-Priority pause must filter PhaseChanged, got {:?}",
            scry_input.events
        );

        // Positive reach-guard: at Priority (with delivery_start = None and no payment
        // transaction), PhaseChanged is retained for step/phase delayed triggers.
        let mut priority_state = GameState::new_two_player(3);
        priority_state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let mut consumed = Vec::new();
        let priority_input =
            unclaimed_delayed_trigger_input(&mut priority_state, &events, 0, &mut consumed, None);
        assert_eq!(
            priority_input.events.len(),
            1,
            "Priority scan must retain PhaseChanged for phase-based delayed triggers"
        );
    }

    #[test]
    fn unclaimed_delayed_input_omits_parked_entries_retained_zone_and_cost_events_off_priority() {
        let unrelated_event = minimal_zone_changed(ObjectId(99), Zone::Battlefield, Zone::Exile);

        // (1) Parked mid-entry event (`CopyTargetChoice` + `park_pending_entry`).
        let mut entry_state = GameState::new_two_player(10);
        let parked_entry = minimal_zone_changed(ObjectId(1), Zone::Stack, Zone::Battlefield);
        crate::game::engine_replacement::park_pending_entry(&mut entry_state, parked_entry.clone());
        entry_state.waiting_for = WaitingFor::CopyTargetChoice {
            player: PlayerId(0),
            source_id: ObjectId(1),
            valid_targets: Vec::new(),
            max_mana_value: None,
            purpose: Default::default(),
        };
        let entry_events = vec![parked_entry, unrelated_event.clone()];
        let mut consumed = Vec::new();
        let entry_input = unclaimed_delayed_trigger_input(
            &mut entry_state,
            &entry_events,
            0,
            &mut consumed,
            None,
        );
        assert_eq!(
            entry_input.events,
            vec![unrelated_event.clone()],
            "CopyTargetChoice must omit parked entry while keeping unrelated events"
        );

        // (2) Retained logical zone-change occurrence inside a parked `BatchDelivery` frame.
        let mut batch_state = GameState::new_two_player(11);
        let retained_zone_event =
            minimal_zone_changed(ObjectId(2), Zone::Battlefield, Zone::Graveyard);
        let mut group = batch_state.allocate_logical_zone_change_group(&[]);
        group
            .latch_immediately_before(Vec::new(), Vec::new())
            .expect("empty batch group latches");
        group
            .all_origin_occurrences
            .push(LogicalZoneChangeOccurrence {
                ordinal: 0,
                event: retained_zone_event.clone(),
            });
        batch_state
            .resolution_stack
            .park_batch_owner(PendingBatchDeliveries {
                component_delivery_parent: None,
                library_reorder: None,
                logical_zone_change_group: group,
                paused_current: None,
                remaining: Vec::new(),
                destination: Zone::Graveyard,
                source_id: None,
                enter_tapped: EtbTapState::Unspecified,
                exile_tracking: ZoneDeliveryExileTracking::None,
                library_placement: None,
                completion: None,
                replacement_applied: HashSet::new(),
                requests: Vec::new(),
                attempted: Vec::new(),
                zone_change_record_start: batch_state.zone_changes_this_turn.len(),
                deferred_events: Vec::new(),
                staged: None,
                pre_entry_battlefield: None,
            })
            .expect("park batch delivery owner");
        batch_state.waiting_for = WaitingFor::ReplacementChoice {
            player: PlayerId(0),
            candidate_count: 2,
            candidates: Vec::new(),
            kind: ReplacementChoiceKind::Order,
            last_applied_decides: false,
            remember_identity: None,
        };
        let batch_events = vec![retained_zone_event, unrelated_event.clone()];
        let mut consumed = Vec::new();
        let batch_input = unclaimed_delayed_trigger_input(
            &mut batch_state,
            &batch_events,
            0,
            &mut consumed,
            None,
        );
        assert_eq!(
            batch_input.events,
            vec![unrelated_event.clone()],
            "parked BatchDelivery must omit retained logical zone event while keeping unrelated events"
        );

        // (3) Retained cost event on `PendingCostMoveResume::Cast`.
        let mut cast_cost_state = GameState::new_two_player(12);
        let cast_cost_event = minimal_zone_changed(ObjectId(3), Zone::Hand, Zone::Exile);
        cast_cost_state.pending_cost_move_resume = Some(PendingCostMoveResume::Cast {
            player: PlayerId(0),
            pending: None,
            chosen: vec![ObjectId(3)],
            paused_at_index: 0,
            destination: Zone::Exile,
            completion: PendingCostMoveCompletion::FinishPending,
            requested_cost_count: None,
            deferred_cost_events: vec![cast_cost_event.clone()],
            departure_record_indices: Vec::new(),
        });
        cast_cost_state.waiting_for = WaitingFor::ReplacementChoice {
            player: PlayerId(0),
            candidate_count: 2,
            candidates: Vec::new(),
            kind: ReplacementChoiceKind::Order,
            last_applied_decides: false,
            remember_identity: None,
        };
        let cast_cost_events = vec![cast_cost_event, unrelated_event.clone()];
        let mut consumed = Vec::new();
        let cast_cost_input = unclaimed_delayed_trigger_input(
            &mut cast_cost_state,
            &cast_cost_events,
            0,
            &mut consumed,
            None,
        );
        assert_eq!(
            cast_cost_input.events,
            vec![unrelated_event.clone()],
            "PendingCostMoveResume::Cast must omit deferred_cost_events while keeping unrelated events"
        );

        // (4) Retained cost event on `PendingCostMoveResume::TurnFaceUpCostMove`.
        let mut turn_up_state = GameState::new_two_player(13);
        let turn_up_cost_event = minimal_zone_changed(ObjectId(4), Zone::Battlefield, Zone::Hand);
        turn_up_state.pending_cost_move_resume = Some(PendingCostMoveResume::TurnFaceUpCostMove {
            player: PlayerId(0),
            source: ObjectIncarnationRef::of(ObjectId(40), 1),
            cost_source: TurnUpCostSource::Morph,
            move_kind: TurnFaceUpMoveKind::ReturnToHand,
            chosen: vec![ObjectId(4)],
            paused_at_index: 0,
            remaining_cost: None,
            deferred_cost_events: vec![turn_up_cost_event.clone()],
            departure_record_indices: Vec::new(),
        });
        turn_up_state.waiting_for = WaitingFor::ReplacementChoice {
            player: PlayerId(0),
            candidate_count: 2,
            candidates: Vec::new(),
            kind: ReplacementChoiceKind::Order,
            last_applied_decides: false,
            remember_identity: None,
        };
        let turn_up_events = vec![turn_up_cost_event, unrelated_event.clone()];
        let mut consumed = Vec::new();
        let turn_up_input = unclaimed_delayed_trigger_input(
            &mut turn_up_state,
            &turn_up_events,
            0,
            &mut consumed,
            None,
        );
        assert_eq!(
            turn_up_input.events,
            vec![unrelated_event],
            "PendingCostMoveResume::TurnFaceUpCostMove must omit deferred_cost_events while keeping unrelated events"
        );
    }

    #[test]
    fn paused_pipeline_skips_delayed_collection_when_combat_batch_parked_or_game_ended() {
        let make_state = |seed: u64| -> (GameState, Vec<GameEvent>) {
            let mut state = GameState::new_two_player(seed);
            let watched = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Watched Permanent".to_string(),
                Zone::Graveyard,
            );
            state.delayed_triggers.push(DelayedTrigger::new(
                DelayedTriggerCondition::WhenDiesOrExiled {
                    filter: TargetFilter::SpecificObject { id: watched },
                    lifetime: DelayedTriggerLifetime::Persistent,
                },
                Box::new(dummy_delayed_ability(watched, PlayerId(0))),
                PlayerId(0),
                watched,
                true,
            ));
            let replacement_wf = WaitingFor::ReplacementChoice {
                player: PlayerId(0),
                candidate_count: 2,
                candidates: Vec::new(),
                kind: ReplacementChoiceKind::Order,
                last_applied_decides: false,
                remember_identity: None,
            };
            state.pending_replacement =
                Some(minimal_pending_replacement(ProposedEvent::LifeGain {
                    player_id: PlayerId(0),
                    amount: 1,
                    applied: HashSet::new(),
                    damage_source: Default::default(),
                }));
            state.waiting_for = replacement_wf;
            let events = vec![minimal_zone_changed(
                watched,
                Zone::Battlefield,
                Zone::Graveyard,
            )];
            (state, events)
        };

        // Guard 1: parked combat damage batch owns delayed triggers; pipeline must skip.
        let (mut combat_state, mut combat_events) = make_state(20);
        combat_state.pending_combat_lifelink = Some(Box::new(PendingCombatLifelink {
            remaining: VecDeque::new(),
            staged_gains: Vec::new(),
            awaiting_staged_gain: false,
            batch_events: Vec::new(),
            damage_to_players: Vec::new(),
            prevention_tally: Vec::new(),
            sub_step: CombatDamageSubStep::Regular,
            replacement: None,
            unpreventable_counter_riders: Vec::new(),
            phase_c_remnant: None,
        }));
        let wf = combat_state.waiting_for.clone();
        run_post_action_pipeline(&mut combat_state, &mut combat_events, &wf, true, false)
            .expect("pipeline succeeds with combat batch parked");
        assert!(
            combat_state.deferred_triggers.is_empty(),
            "combat_damage_batch_parked must skip paused-exit delayed collection"
        );
        assert_eq!(
            combat_state.delayed_triggers.len(),
            1,
            "delayed trigger must remain unconsumed while combat damage batch owns it"
        );

        // Guard 2: ended game (`game_end.is_some()`) must skip paused-exit delayed collection.
        let (mut ended_state, mut ended_events) = make_state(21);
        ended_state.game_end = Some(GameEnd {
            winner: Some(PlayerId(0)),
        });
        let wf = ended_state.waiting_for.clone();
        run_post_action_pipeline(&mut ended_state, &mut ended_events, &wf, true, false)
            .expect("pipeline succeeds when game has ended");
        assert!(
            ended_state.deferred_triggers.is_empty(),
            "game_end.is_some() must skip paused-exit delayed collection"
        );
        assert_eq!(
            ended_state.delayed_triggers.len(),
            1,
            "delayed trigger must remain unconsumed after game end"
        );

        // Positive reach-guard: identical ReplacementChoice (`pending_replacement.is_some()`)
        // with neither guard active collects the delayed trigger into `deferred_triggers`.
        let (mut active_state, mut active_events) = make_state(22);
        let wf = active_state.waiting_for.clone();
        run_post_action_pipeline(&mut active_state, &mut active_events, &wf, true, false)
            .expect("pipeline succeeds on active ReplacementChoice");
        assert!(
            active_state.delayed_triggers.is_empty(),
            "one-shot delayed trigger must be consumed on active ReplacementChoice pause"
        );
        assert_eq!(
            active_state.deferred_triggers.len(),
            1,
            "active ReplacementChoice pause must collect the delayed trigger into deferred_triggers"
        );
    }

    /// CR 603.2c: synthetic occurrence-bookkeeping unit probe for equal events
    /// spanning the SBA-choice branch, `check_exile_returns`, and the paused-exit
    /// delayed scan. Uses a hand-installed repeating `Destroyed` watcher on a
    /// synthetic `Watcher Emblem` plus a pre-seeded duplicate `CreatureDestroyed`
    /// event so occurrence 0 vs occurrence 1 rebasing is directly observable;
    /// Death Frenzy ("Whenever a creature dies this turn, you gain 1 life.") is
    /// the nearest printed repeating death watcher, exercised through public game
    /// actions in `trigger_batch_after_sba::sba_death_with_exile_return_fires_death_frenzy_once_behind_legend_choice`.
    #[test]
    fn sba_choice_preserves_full_buffer_occurrence_for_repeating_delayed_triggers() {
        let setup = |seed: u64| -> (GameState, ObjectId, ObjectId, GameEvent) {
            let mut state = GameState::new_two_player(seed);
            state.waiting_for = WaitingFor::Priority {
                player: PlayerId(0),
            };
            // Victim creature with lethal damage so SBA destroys it (CR 704.5g) and emits
            // `GameEvent::CreatureDestroyed { object_id: victim, source_id: None }`.
            let victim = create_object(
                &mut state,
                CardId(100),
                PlayerId(0),
                "Doomed Bear".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&victim).unwrap();
                obj.card_types.core_types.push(CoreType::Creature);
                obj.base_power = Some(2);
                obj.base_toughness = Some(2);
                obj.power = Some(2);
                obj.toughness = Some(2);
                obj.damage_marked = 2;
            }
            // Exiled card linked "until victim leaves the battlefield" so
            // `check_exile_returns` runs and emits a `ZoneChanged` event between
            // the SBA choice branch and the paused-exit delayed scan.
            let exiled = create_object(
                &mut state,
                CardId(101),
                PlayerId(0),
                "Exiled Relic".to_string(),
                Zone::Exile,
            );
            state
                .objects
                .get_mut(&exiled)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Artifact);
            state.exile_links.push(ExileLink {
                exiled_id: exiled,
                source_id: victim,
                kind: ExileLinkKind::UntilSourceLeaves {
                    return_zone: Zone::Battlefield,
                },
                supplier: None,
            });
            // Two legendary permanents with the same name so the same SBA pass
            // opens `WaitingFor::ChooseLegend` (CR 704.5j).
            for card_num in [102u64, 103u64] {
                let legend = create_object(
                    &mut state,
                    CardId(card_num),
                    PlayerId(0),
                    "Twin Legend".to_string(),
                    Zone::Battlefield,
                );
                let obj = state.objects.get_mut(&legend).unwrap();
                obj.card_types.supertypes.push(Supertype::Legendary);
                obj.card_types.core_types.push(CoreType::Artifact);
            }
            // Repeating `WheneverEvent` delayed trigger watching `CreatureDestroyed`.
            let source = create_object(
                &mut state,
                CardId(104),
                PlayerId(0),
                "Watcher Emblem".to_string(),
                Zone::Command,
            );
            let mut trigger_def = TriggerDefinition::new(TriggerMode::Destroyed);
            trigger_def.valid_card = Some(TargetFilter::Any);
            let mut ability = dummy_delayed_ability(source, PlayerId(0));
            let source_obj = state.objects.get(&source).unwrap();
            ability.trigger_source = Some(triggers::trigger_source_context_for_latch(
                &state, source_obj,
            ));
            state.delayed_triggers.push(DelayedTrigger::new(
                DelayedTriggerCondition::WheneverEvent {
                    trigger: Box::new(trigger_def),
                    expiry: WheneverEventExpiry::EndOfTurn,
                },
                Box::new(ability),
                PlayerId(0),
                source,
                false,
            ));
            let destroy_event = GameEvent::CreatureDestroyed {
                object_id: victim,
                source_id: None,
            };
            (state, victim, exiled, destroy_event)
        };

        // Case A: occurrence 0 is unclaimed before `events_before`, SBA emits equal
        // occurrence 1 and opens `ChooseLegend`, and `check_exile_returns` returns
        // `exiled` between the SBA branch and the paused-exit scan.
        // Result: exactly 2 deferred trigger contexts (1 per occurrence — no drop
        // and no double-fire), both stamped `StateBasedActionChoice`.
        let (mut state_a, _victim_a, exiled_a, event_a) = setup(30);
        let mut events_a = vec![event_a.clone()];
        let wf_a = run_post_action_pipeline(
            &mut state_a,
            &mut events_a,
            &WaitingFor::Priority {
                player: PlayerId(0),
            },
            true,
            false,
        )
        .expect("pipeline succeeds opening ChooseLegend");
        assert!(
            matches!(wf_a, WaitingFor::ChooseLegend { .. }),
            "SBA pass must open ChooseLegend, got {wf_a:?}"
        );
        assert_eq!(
            state_a.objects[&exiled_a].zone,
            Zone::Battlefield,
            "reach-guard: check_exile_returns must have run and returned the linked card"
        );
        assert_eq!(
            events_a.iter().filter(|e| **e == event_a).count(),
            2,
            "reach-guard: buffer must contain 2 equal CreatureDestroyed occurrences"
        );
        assert_eq!(
            state_a.deferred_triggers.len(),
            2,
            "each of the 2 equal occurrences must fire the repeating delayed trigger exactly once"
        );
        assert!(
            state_a
                .deferred_triggers
                .iter()
                .all(|ctx| ctx.batch_origin == DeferredTriggerBatchOrigin::StateBasedActionChoice),
            "both SBA-pass and pre-SBA delayed triggers behind ChooseLegend must be stamped StateBasedActionChoice"
        );

        // Case B: occurrence 0 was already claimed before the pass. If SBA delayed
        // collection rebased occurrence ordinals to the sub-slice (`occurrence: 0`
        // instead of full-buffer `occurrence: 1`), the paused-exit scan would see
        // occurrence 1 unclaimed and double-fire it (yielding 2 contexts instead of 1).
        let (mut state_b, _victim_b, exiled_b, event_b) = setup(31);
        state_b
            .consumed_before_priority_trigger_events
            .push(ConsumedTriggerEventOccurrence {
                event: event_b.clone(),
                occurrence: 0,
                scope: ConsumedTriggerEventScope::AllCollectors,
            });
        let mut events_b = vec![event_b.clone()];
        let wf_b = run_post_action_pipeline(
            &mut state_b,
            &mut events_b,
            &WaitingFor::Priority {
                player: PlayerId(0),
            },
            true,
            false,
        )
        .expect("pipeline succeeds opening ChooseLegend with occurrence 0 pre-claimed");
        assert!(
            matches!(wf_b, WaitingFor::ChooseLegend { .. }),
            "SBA pass must open ChooseLegend, got {wf_b:?}"
        );
        assert_eq!(
            state_b.objects[&exiled_b].zone,
            Zone::Battlefield,
            "reach-guard: check_exile_returns must have run"
        );
        assert_eq!(
            state_b.deferred_triggers.len(),
            1,
            "full-buffer occurrence 1 claim must prevent double-firing when occurrence 0 was pre-claimed"
        );
        assert_eq!(
            state_b.deferred_triggers[0].batch_origin,
            DeferredTriggerBatchOrigin::StateBasedActionChoice,
            "SBA delayed trigger must be stamped StateBasedActionChoice"
        );
    }

    use crate::types::events::StackResolutionOutcome;
    use crate::types::game_state::{CastingVariant, StackEntry, StackEntryKind, StackReportDebt};
    use crate::types::identifiers::ObjectId;

    #[test]
    fn completion_debts_hold_the_ordinary_batch() {
        let mut state = GameState::new_two_player(42);
        for debt in [
            StackReportDebt::Instructions { entry: ObjectId(1) },
            StackReportDebt::SpellDelivery {
                spell: ObjectIncarnationRef::of(ObjectId(1), 0),
                destination: Zone::Graveyard,
                outcome: StackResolutionOutcome::Resolved,
            },
        ] {
            state.resolving_stack_outcome = Some(debt);
            assert!(matches!(
                pass_hold_origin(&state),
                triggers::DeferredTriggerBatchOrigin::Ordinary
            ));
        }
        state.resolving_stack_outcome = None;
        assert!(matches!(
            pass_hold_origin(&state),
            triggers::DeferredTriggerBatchOrigin::PriorityBoundary
        ));
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(1),
            source_id: ObjectId(1),
            controller: state.active_player,
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        state.resolving_spell_final_part =
            Some(crate::types::game_state::OwedSpellFinalPart { spell: ObjectId(1) });
        assert!(matches!(
            pass_hold_origin(&state),
            triggers::DeferredTriggerBatchOrigin::Ordinary
        ));
    }

    #[test]
    fn priority_alone_does_not_settle_terminal_delivery() {
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(1);
        state.waiting_for = WaitingFor::Priority {
            player: state.active_player,
        };
        state.resolving_stack_entry = Some(StackEntry {
            id: source,
            source_id: source,
            controller: state.active_player,
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        state.resolving_stack_outcome = Some(StackReportDebt::SpellDelivery {
            spell: ObjectIncarnationRef::of(source, 0),
            destination: Zone::Graveyard,
            outcome: StackResolutionOutcome::Resolved,
        });
        state.pending_resolution_completion =
            Some(crate::types::game_state::PendingResolutionCompletion {
                player: state.active_player,
                source_id: source,
                final_cast: None,
            });
        let marker = state.pending_resolution_completion.clone();
        let debt = state.resolving_stack_outcome;
        let mut events = Vec::new();
        assert!(!settle_pending_resolution_completion(
            &mut state,
            &mut events
        ));
        assert_eq!(state.pending_resolution_completion, marker);
        assert_eq!(state.resolving_stack_outcome, debt);
        assert_eq!(state.resolving_stack_entry.as_ref().unwrap().id, source);
        assert!(events.is_empty());
    }
    #[test]
    fn an_unfinished_instruction_marker_survives_but_a_completed_one_publishes() {
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(1);
        state.waiting_for = WaitingFor::Priority {
            player: state.active_player,
        };
        state.resolving_stack_entry = Some(StackEntry {
            id: source,
            source_id: source,
            controller: state.active_player,
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        state.resolving_stack_outcome = Some(StackReportDebt::Instructions { entry: source });
        state.pending_resolution_completion =
            Some(crate::types::game_state::PendingResolutionCompletion {
                player: state.active_player,
                source_id: source,
                final_cast: Some(ObjectId(2)),
            });
        let marker = state.pending_resolution_completion.clone();
        let mut events = Vec::new();
        assert!(!settle_pending_resolution_completion(
            &mut state,
            &mut events
        ));
        assert_eq!(state.pending_resolution_completion, marker);
        assert!(events.is_empty());
        state
            .pending_resolution_completion
            .as_mut()
            .unwrap()
            .final_cast = None;
        assert!(settle_pending_resolution_completion(
            &mut state,
            &mut events
        ));
        assert_eq!(
            events,
            [GameEvent::StackResolved {
                object_id: source,
                outcome: StackResolutionOutcome::Resolved
            }]
        );
        assert!(state.resolving_stack_entry.is_none());
        assert!(state.resolving_stack_outcome.is_none());
        assert!(state.pending_resolution_completion.is_none());
    }

    #[test]
    fn seam_1a_trigger_construction_pause_parks_ordinary_triggers_without_pushing_above_pending_entry(
    ) {
        let setup_watcher = |seed: u64| {
            let mut state = GameState::new_two_player(seed);
            let watcher = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Draw Watcher".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&watcher).unwrap();
                obj.card_types.core_types.push(CoreType::Enchantment);
                obj.base_card_types = obj.card_types.clone();
                let mut trig = TriggerDefinition::new(TriggerMode::Drawn);
                trig.execute = Some(Box::new(crate::types::ability::AbilityDefinition::new(
                    crate::types::ability::AbilityKind::Spell,
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                        player: TargetFilter::Controller,
                    },
                )));
                obj.trigger_definitions.push(trig);
            }
            crate::game::trigger_index::reindex_object_triggers(&mut state, watcher);
            let drawn = create_object(
                &mut state,
                CardId(2),
                PlayerId(0),
                "Drawn Card".to_string(),
                Zone::Hand,
            );
            let draw_event = GameEvent::CardDrawn {
                player_id: PlayerId(0),
                object_id: drawn,
                nth_in_turn: 1,
                nth_in_step: 1,
            };
            (state, watcher, draw_event)
        };

        // Positive reach-guard: without an active trigger construction pause,
        // the same watcher + CardDrawn event puts the trigger onto the stack.
        let (mut guard_state, guard_watcher, guard_event) = setup_watcher(91341);
        guard_state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let mut guard_events = vec![guard_event];
        run_post_action_pipeline(
            &mut guard_state,
            &mut guard_events,
            &WaitingFor::Priority {
                player: PlayerId(0),
            },
            false,
            false,
        )
        .expect("reach-guard pipeline succeeds");
        assert_eq!(
            guard_state.stack.len(),
            1,
            "reach-guard: Draw Watcher must trigger onto the stack when Priority is open"
        );
        assert_eq!(guard_state.stack[0].source_id, guard_watcher);

        // Seam 1A under test: while trigger construction (`pending_trigger_entry` +
        // `pending_trigger` + `TriggerTargetSelection`) is live, unclaimed ordinary
        // triggers must park into `deferred_triggers` instead of pushing above the
        // in-construction stack entry.
        let (mut state, watcher, draw_event) = setup_watcher(91342);
        let pending_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Pending Trigger Source".to_string(),
            Zone::Battlefield,
        );
        let entry_id = ObjectId(state.next_object_id);
        state.next_object_id += 1;
        state.stack.push_back(StackEntry {
            id: entry_id,
            source_id: pending_source,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: pending_source,
                ability: Box::new(dummy_delayed_ability(pending_source, PlayerId(0))),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });
        state.pending_trigger_entry = Some(entry_id);
        state.pending_trigger = Some(Box::new(triggers::PendingTrigger::ordinary(
            pending_source,
            PlayerId(0),
            None,
            Box::new(dummy_delayed_ability(pending_source, PlayerId(0))),
            1,
        )));
        let target_prompt = WaitingFor::TriggerTargetSelection {
            player: PlayerId(0),
            trigger_controller: Some(PlayerId(0)),
            trigger_event: None,
            trigger_events: Vec::new(),
            target_slots: vec![crate::types::game_state::TargetSelectionSlot {
                legal_targets: vec![
                    crate::types::ability::TargetRef::Object(watcher),
                    crate::types::ability::TargetRef::Object(pending_source),
                ],
                optional: false,
                chooser: None,
                effect_kind: crate::types::ability::EffectKind::NoOp,
                effect_detail: crate::types::game_state::TargetEffectDetail::None,
            }],
            mode_labels: Vec::new(),
            target_constraints: Vec::new(),
            selection: crate::types::game_state::TargetSelectionProgress::default(),
            source_id: Some(pending_source),
            description: None,
        };
        state.waiting_for = target_prompt.clone();

        let mut events = vec![draw_event];
        let wf = run_post_action_pipeline(
            &mut state,
            &mut events,
            &WaitingFor::Priority {
                player: PlayerId(0),
            },
            false,
            false,
        )
        .expect("pipeline succeeds while trigger construction is paused");

        assert_eq!(wf, target_prompt);
        assert_eq!(
            state.stack.len(),
            1,
            "Seam 1A: ordinary trigger must NOT push onto the stack above pending_trigger_entry"
        );
        assert_eq!(state.stack[0].id, entry_id);
        assert_eq!(
            state.deferred_triggers.len(),
            1,
            "Seam 1A: ordinary trigger must park into deferred_triggers"
        );
        assert_eq!(state.deferred_triggers[0].pending.source_id, watcher);
    }

    #[test]
    fn seam_1b_place_priority_batch_pause_collects_post_scan_delayed_triggers_without_double_collect(
    ) {
        let make_creature = |state: &mut GameState, id_seed: u64, owner: PlayerId, name: &str| {
            let obj_id = create_object(
                state,
                CardId(id_seed),
                owner,
                name.to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.power = Some(2);
            obj.toughness = Some(2);
            obj.base_power = Some(2);
            obj.base_toughness = Some(2);
            obj_id
        };

        // Positive case: `place_priority_batch` dispatches Trigger #1 (P0 auto-targets sole
        // P0 creature, emitting `BecomesTarget` AFTER `delayed_scan_start`) and then pauses on
        // Trigger #2 (P1 targets one of P1's two creatures -> `TriggerTargetSelection`).
        // Meanwhile, a pre-batch `CardDrawn` event was ALREADY scanned before
        // `place_priority_batch`. Seam 1B must collect the post-scan `BecomesTarget` delayed
        // trigger into `deferred_triggers` exactly once and NOT double-collect the pre-batch
        // `CardDrawn` delayed trigger.
        let mut state = GameState::new_two_player(91343);
        let p0_creature = make_creature(&mut state, 1, PlayerId(0), "P0 Solo Creature");
        let p1_creature_a = make_creature(&mut state, 2, PlayerId(1), "P1 Creature A");
        let p1_creature_b = make_creature(&mut state, 3, PlayerId(1), "P1 Creature B");
        let drawn_card = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Drawn Card".to_string(),
            Zone::Hand,
        );

        let post_scan_delayed_src = p1_creature_a;
        // Post-scan delayed trigger (watches BecomesTarget emitted by Trigger #1 inside place_priority_batch).
        let mut becomes_target_def = TriggerDefinition::new(TriggerMode::BecomesTarget);
        becomes_target_def.valid_card = Some(TargetFilter::Any);
        let mut post_scan_ability = dummy_delayed_ability(post_scan_delayed_src, PlayerId(0));
        post_scan_ability.trigger_source = Some(triggers::trigger_source_context_for_latch(
            &state,
            state.objects.get(&post_scan_delayed_src).unwrap(),
        ));
        state.delayed_triggers.push(DelayedTrigger::new(
            DelayedTriggerCondition::WheneverEvent {
                trigger: Box::new(becomes_target_def),
                expiry: WheneverEventExpiry::EndOfTurn,
            },
            Box::new(post_scan_ability),
            PlayerId(0),
            post_scan_delayed_src,
            false,
        ));

        // Trigger #1 (P0): targets a creature P0 controls (sole legal target: p0_creature -> auto-locks, emits BecomesTarget).
        let mut trig1_ability = ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Typed(
                    crate::types::ability::TypedFilter::creature()
                        .controller(crate::types::ability::ControllerRef::You),
                ),
            },
            Vec::new(),
            p0_creature,
            PlayerId(0),
        );
        trig1_ability.targets = Vec::new();
        let trig1 = triggers::PendingTriggerContext::single(triggers::PendingTrigger::ordinary(
            p0_creature,
            PlayerId(0),
            None,
            Box::new(trig1_ability),
            1,
        ));

        // Trigger #2 (P1): targets a creature P1 controls (2 legal targets: p1_creature_a, p1_creature_b -> pauses on TriggerTargetSelection).
        let trig2_ability = ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Typed(
                    crate::types::ability::TypedFilter::creature()
                        .controller(crate::types::ability::ControllerRef::You),
                ),
            },
            Vec::new(),
            p1_creature_a,
            PlayerId(1),
        );
        let trig2 = triggers::PendingTriggerContext::single(triggers::PendingTrigger::ordinary(
            p1_creature_a,
            PlayerId(1),
            None,
            Box::new(trig2_ability),
            2,
        ));

        // Put Trigger #1 (P0) and Trigger #2 (P1) into deferred_triggers so each player has
        // exactly 1 trigger in the batch (no OrderTriggers prompt): Trigger #1 auto-targets and
        // emits BecomesTarget, then Trigger #2 pauses on TriggerTargetSelection for P1.
        state.deferred_triggers.push(trig1);
        state.deferred_triggers.push(trig2);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let mut events = vec![GameEvent::CardDrawn {
            player_id: PlayerId(0),
            object_id: drawn_card,
            nth_in_turn: 1,
            nth_in_step: 1,
        }];
        let wf = run_post_action_pipeline(
            &mut state,
            &mut events,
            &WaitingFor::Priority {
                player: PlayerId(0),
            },
            false,
            false,
        )
        .expect("pipeline succeeds and pauses on Trigger #2 target selection");

        assert!(
            matches!(
                wf,
                WaitingFor::TriggerTargetSelection { player: PlayerId(1), ref target_slots, .. }
                    if target_slots.len() == 1
                        && target_slots[0].legal_targets.contains(&crate::types::ability::TargetRef::Object(p1_creature_a))
                        && target_slots[0].legal_targets.contains(&crate::types::ability::TargetRef::Object(p1_creature_b))
            ),
            "Trigger #2 must pause on TriggerTargetSelection for P1, got {wf:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::BecomesTarget { .. })),
            "reach-guard: Trigger #1 auto-targeting must have emitted BecomesTarget into events"
        );
        assert_eq!(
            state.deferred_triggers.len(),
            1,
            "Seam 1B must collect the post-scan BecomesTarget delayed trigger into deferred_triggers"
        );
        assert_eq!(
            state.deferred_triggers[0].pending.source_id,
            post_scan_delayed_src
        );

        // Non-double-collection check: a pre-batch CardDrawn delayed trigger already scanned
        // before `place_priority_batch` (triggering `OrderTriggers` for P0's 2 triggers) must NOT
        // be collected a second time by Seam 1B at the `OrderTriggers` pause.
        let mut dedup_state = GameState::new_two_player(91344);
        let dedup_src = make_creature(&mut dedup_state, 10, PlayerId(0), "Dedup Source");
        let dedup_drawn = create_object(
            &mut dedup_state,
            CardId(11),
            PlayerId(0),
            "Dedup Drawn".to_string(),
            Zone::Hand,
        );
        let mut dedup_ability = dummy_delayed_ability(dedup_src, PlayerId(0));
        dedup_ability.trigger_source = Some(triggers::trigger_source_context_for_latch(
            &dedup_state,
            dedup_state.objects.get(&dedup_src).unwrap(),
        ));
        dedup_state.delayed_triggers.push(DelayedTrigger::new(
            DelayedTriggerCondition::WheneverEvent {
                trigger: Box::new(TriggerDefinition::new(TriggerMode::Drawn)),
                expiry: WheneverEventExpiry::EndOfTurn,
            },
            Box::new(dedup_ability),
            PlayerId(0),
            dedup_src,
            false,
        ));
        // Existing deferred trigger for P0 + the pre-batch CardDrawn delayed trigger = 2 P0
        // triggers -> `place_priority_batch` pauses on `OrderTriggers` (`pending_trigger_order.is_some()`).
        dedup_state
            .deferred_triggers
            .push(triggers::PendingTriggerContext::single(
                triggers::PendingTrigger::ordinary(
                    dedup_src,
                    PlayerId(0),
                    None,
                    Box::new(dummy_delayed_ability(dedup_src, PlayerId(0))),
                    1,
                ),
            ));
        dedup_state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let mut dedup_events = vec![GameEvent::CardDrawn {
            player_id: PlayerId(0),
            object_id: dedup_drawn,
            nth_in_turn: 1,
            nth_in_step: 1,
        }];
        let dedup_wf = run_post_action_pipeline(
            &mut dedup_state,
            &mut dedup_events,
            &WaitingFor::Priority {
                player: PlayerId(0),
            },
            false,
            false,
        )
        .expect("pipeline pauses on OrderTriggers");
        assert!(
            matches!(dedup_wf, WaitingFor::OrderTriggers { .. }),
            "reach-guard: 2 P0 triggers must open OrderTriggers, got {dedup_wf:?}"
        );
        assert!(
            dedup_state.deferred_triggers.is_empty(),
            "Seam 1B must NOT double-collect the pre-batch CardDrawn delayed trigger already scanned before place_priority_batch"
        );

        // Hostile guards on Seam 1B: `game_end.is_some()` and `combat_damage_batch_parked()`
        // must still suppress paused-exit delayed collection even while trigger construction is live.
        let make_paused_construction_state = |seed: u64| {
            let mut s = GameState::new_two_player(seed);
            let src = make_creature(&mut s, 20, PlayerId(0), "Guard Src");
            let drawn = create_object(
                &mut s,
                CardId(21),
                PlayerId(0),
                "Guard Drawn".to_string(),
                Zone::Hand,
            );
            let mut guard_ability = dummy_delayed_ability(src, PlayerId(0));
            guard_ability.trigger_source = Some(triggers::trigger_source_context_for_latch(
                &s,
                s.objects.get(&src).unwrap(),
            ));
            s.delayed_triggers.push(DelayedTrigger::new(
                DelayedTriggerCondition::WhenNextEvent {
                    trigger: Box::new(TriggerDefinition::new(TriggerMode::Drawn)),
                    or_trigger: None,
                    lifetime: DelayedTriggerLifetime::ThisTurn,
                },
                Box::new(guard_ability),
                PlayerId(0),
                src,
                true,
            ));
            s.pending_trigger = Some(Box::new(triggers::PendingTrigger::ordinary(
                src,
                PlayerId(0),
                None,
                Box::new(dummy_delayed_ability(src, PlayerId(0))),
                1,
            )));
            s.waiting_for = WaitingFor::TriggerTargetSelection {
                player: PlayerId(0),
                trigger_controller: Some(PlayerId(0)),
                trigger_event: None,
                trigger_events: Vec::new(),
                target_slots: Vec::new(),
                mode_labels: Vec::new(),
                target_constraints: Vec::new(),
                selection: crate::types::game_state::TargetSelectionProgress::default(),
                source_id: Some(src),
                description: None,
            };
            let ev = vec![GameEvent::CardDrawn {
                player_id: PlayerId(0),
                object_id: drawn,
                nth_in_turn: 1,
                nth_in_step: 1,
            }];
            (s, ev)
        };

        // Guard 1: game_end suppresses collection.
        let (mut ended, mut ended_ev) = make_paused_construction_state(91345);
        ended.game_end = Some(GameEnd {
            winner: Some(PlayerId(0)),
        });
        let ended_wf = ended.waiting_for.clone();
        run_post_action_pipeline(&mut ended, &mut ended_ev, &ended_wf, false, false)
            .expect("ended game pipeline succeeds");
        assert!(
            ended.deferred_triggers.is_empty(),
            "Hostile guard: game_end must suppress Seam 1B delayed collection"
        );

        // Guard 2: combat_damage_batch_parked suppresses collection.
        let (mut combat_parked, mut combat_ev) = make_paused_construction_state(91346);
        combat_parked.pending_combat_lifelink = Some(Box::new(PendingCombatLifelink {
            remaining: VecDeque::new(),
            staged_gains: Vec::new(),
            awaiting_staged_gain: false,
            batch_events: Vec::new(),
            damage_to_players: Vec::new(),
            prevention_tally: Vec::new(),
            sub_step: CombatDamageSubStep::Regular,
            replacement: None,
            unpreventable_counter_riders: Vec::new(),
            phase_c_remnant: None,
        }));
        let combat_wf = combat_parked.waiting_for.clone();
        run_post_action_pipeline(&mut combat_parked, &mut combat_ev, &combat_wf, false, false)
            .expect("combat-parked pipeline succeeds");
        assert!(
            combat_parked.deferred_triggers.is_empty(),
            "Hostile guard: combat_damage_batch_parked() must suppress Seam 1B delayed collection"
        );
    }
}

#[cfg(test)]
mod announcement_settlement_tests {
    use super::*;
    use crate::types::format::FormatConfig;

    const P0: PlayerId = PlayerId(0);
    const P1: PlayerId = PlayerId(1);
    const P2: PlayerId = PlayerId(2);

    /// A wait in the closed construction-prompt census, so the persist function
    /// takes the installing branch.
    fn construction_prompt(player: PlayerId) -> WaitingFor {
        WaitingFor::NamedChoice {
            player,
            choice_type: crate::types::ability::ChoiceType::OddOrEven,
            options: Vec::new(),
            source: None,
            persist_player: None,
            free_entry: None,
            decision_subject_id: None,
        }
    }

    /// For a departed non-active recipient, apply the CR 800.4a next-seat
    /// handoff to the deferred CR 117.3c grant; CR 800.4j governs a departed
    /// active player. Re-point before installing the recipient across the
    /// construction prompt: installing the dead player would strand the batch
    /// because elimination only repairs a field that is already installed.
    #[test]
    fn a_dead_carried_recipient_is_repointed_across_a_construction_prompt() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 0x5A17);
        state.waiting_for = construction_prompt(P1);
        state.players[P1.0 as usize].is_eliminated = true;
        persist_carried_recipient_across_prompt(&mut state, Some(P1), None);
        assert_eq!(
            state.pending_trigger_construction_priority_recipient,
            Some(P2),
            "For a departed non-active recipient, apply the CR 800.4a next-seat handoff to the deferred CR 117.3c grant; CR 800.4j governs a departed active player."
        );
    }

    /// A live carried recipient is installed unchanged, so the settled
    /// convergence's own validated recipient is never rewritten.
    #[test]
    fn a_live_carried_recipient_is_installed_unchanged() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 0x5A18);
        state.waiting_for = construction_prompt(P0);
        persist_carried_recipient_across_prompt(&mut state, Some(P0), None);
        assert_eq!(
            state.pending_trigger_construction_priority_recipient,
            Some(P0)
        );
    }

    /// CR 800.4a: the announcement settlement's first act re-points the owed
    /// seat, so a completion whose announcer left the game hands priority to the
    /// next living player in turn order rather than installing a dead one. With
    /// no owed seat the existing active-player fallback is unchanged.
    #[test]
    fn an_announcement_settlement_repoints_a_departed_announcer() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 0x5A19);
        state.players[P1.0 as usize].is_eliminated = true;
        assert_eq!(priority_recipient_after_departure(&state, Some(P1)), P2);
        assert_eq!(priority_recipient_after_departure(&state, Some(P0)), P0);
        assert_eq!(priority_recipient_after_departure(&state, None), P0);
    }
}
