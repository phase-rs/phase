use std::borrow::Cow;

use crate::game::engine::EngineError;
use crate::game::filter::{matches_target_filter, FilterContext};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::types::ability::{
    battlefield_departure_slot, extract_target_filter_from_effect, Effect, EffectScope,
    ResolvedAbility, TapStateChange, TargetChoiceTiming, TargetFilter, TargetRef,
};
use crate::types::actions::GameAction;
use crate::types::events::GameEvent;
use crate::types::game_state::{
    AutoPassMode, AutoPassRequest, FirstPass, GameState, PassTurnShortcut, PassedTrigger,
    PriorityPassingMode, StackEntry, StackEntryKind, TurnBoundary, WaitingFor,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef, TrackedSetId};
use crate::types::phase::Phase;
use crate::types::player::PlayerId;

use super::effects::stack_reach::resolution_board;
use super::effects::{bind_scoped_seat, player_scope_members};
use super::mana_sources;
use super::players;
use super::precast_copy_shortcut;
use super::targeting::{object_targets, resolve_event_context_target_for_event_or_state};
use super::turn_control;
use super::turns;

/// Handle a priority pass from the current priority player (CR 117.4).
///
/// Uses a BTreeSet (priority_passes) to track which individual seats have
/// passed consecutively. CR 117.4 + CR 117.6 + CR 805.5b: when all players pass
/// in succession — every living member of every team under shared team turns,
/// since a team passes only when no player on it wishes to act — the top
/// object on the stack resolves (or the phase advances if the stack is empty).
/// Any non-pass action clears the set (handled by callers via `reset_priority`).
/// `current_seat` is the player who *holds* priority (the semantic seat), which
/// the caller must supply — it is NOT necessarily `state.priority_player`. Under
/// a turn-control effect (CR 724, e.g. Mindslaver) these differ: per CR 724.5
/// the controller makes the controlled player's decisions and per CR 724.8 still
/// makes their own, so `priority_player` (re-derived as the authorized submitter
/// by `sync_priority_player_from_waiting_for`) collapses onto the controller for
/// *both* seats. Tracking that submitter here would let `priority_passes` never
/// accumulate more than one entry, so "all players pass in succession" could
/// never be satisfied — an infinite soft-lock. Pass the seat from `waiting_for`.
pub fn handle_priority_pass(
    current_seat: PlayerId,
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> WaitingFor {
    handle_priority_pass_with_limit(current_seat, state, events, None).waiting_for
}

/// The observable result of one CR 117.4 priority-pass boundary.
pub(crate) struct PriorityPassOutcome {
    pub(crate) waiting_for: WaitingFor,
    pub(crate) step: PriorityPassStep,
}

/// Which rule a priority pass followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PriorityPassStep {
    /// CR 117.3d: not every player has passed, so the next player receives priority.
    HandOff { to: PlayerId },
    /// CR 117.4: all players passed with a non-empty stack. `consumed` is the exact
    /// count returned by the stack resolver; a resolution can create triggers, so a
    /// stack-length delta is not a trustworthy authorization cursor.
    Resolved { consumed: u32 },
    /// CR 117.4 + CR 500.2: all players passed with an empty stack, ending the step.
    StepEnded { transition: StepTransition },
}

/// Whether a step end's phase transition committed or waits on a live resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepTransition {
    Advanced,
    /// The transition (the cleanup step, or a leave that ends the turn) waits until a
    /// live resolution settles; the engine pipeline settles it and retries once.
    Deferred,
}

impl StepTransition {
    fn from_deferral(deferred: bool) -> Self {
        if deferred {
            Self::Deferred
        } else {
            Self::Advanced
        }
    }
}

impl PriorityPassStep {
    pub(crate) fn consumed(&self) -> u32 {
        match self {
            Self::Resolved { consumed } => *consumed,
            Self::HandOff { .. } | Self::StepEnded { .. } => 0,
        }
    }

    pub(crate) fn transition_deferred(&self) -> bool {
        match self {
            Self::StepEnded { transition } => *transition == StepTransition::Deferred,
            Self::HandOff { .. } | Self::Resolved { .. } => false,
        }
    }
}

/// The identity of the top stack entry. An ability entry has no object, and its
/// id is never reused.
pub(crate) fn stack_top_ref(state: &GameState) -> Option<ObjectIncarnationRef> {
    state.stack.back().map(|top| stack_entry_ref(state, top))
}

fn stack_entry_ref(state: &GameState, entry: &StackEntry) -> ObjectIncarnationRef {
    state.objects.get(&entry.id).map_or_else(
        || ObjectIncarnationRef::of(entry.id, 0),
        ObjectIncarnationRef::from_object,
    )
}

/// What a seat's pass changes in its Pass turn record.
///
/// CR 117.3d: a pass over the entry it kept ends the kept window; a pass over
/// something above that entry leaves it kept. A pass over an opposing trigger
/// remembers it. A pass over a spell or an activated or keyword ability forgets
/// them all: a player started something new, so a later trigger is not the
/// earlier chain coming round.
pub(crate) fn note_pass(state: &mut GameState, seat: PlayerId) {
    let top = stack_top_ref(state);
    let trigger = opposing_trigger_on_top(state, seat);
    let entry = state.stack.back().map(|top| top.id);
    let started_by_a_player = state.stack.back().is_some_and(|top| match top.kind {
        StackEntryKind::Spell { .. }
        | StackEntryKind::ActivatedAbility { .. }
        | StackEntryKind::KeywordAction { .. } => true,
        StackEntryKind::TriggeredAbility { .. } | StackEntryKind::CombatDamage { .. } => false,
    });
    if let Some(kept) = state
        .pass_turn_shortcuts
        .get(&seat)
        .and_then(|record| record.released_window)
    {
        // The kept window ends with the seat's pass over it, or with the entry
        // leaving the stack another way. A pass over something above keeps it.
        if Some(kept) == top || !stack_holds(state, kept) {
            state.pass_turn_shortcuts.remove(&seat);
        }
        return;
    }
    if let Some(record) = state.pass_turn_shortcuts.get_mut(&seat) {
        if record.held_for == top {
            record.held_for = None;
        }
        if started_by_a_player {
            record.passed_triggers.clear();
        }
        if let Some((entry, trigger)) = entry.zip(trigger) {
            match record
                .passed_triggers
                .iter_mut()
                .find(|passed| passed.same_trigger(&trigger))
            {
                Some(passed) => passed.count_pass(entry, trigger.later_from),
                None => record.passed_triggers.push(trigger),
            }
        }
    }
}

fn stack_holds(state: &GameState, entry: ObjectIncarnationRef) -> bool {
    state
        .stack
        .iter()
        .any(|held| stack_entry_ref(state, held) == entry)
}

/// CR 117.3d + CR 724.5: whether the live window is one `seat` took back by
/// cancelling a held Pass turn, and the same player still answers for the seat.
pub(crate) fn window_kept_after_cancel(state: &GameState, seat: PlayerId) -> bool {
    state.pass_turn_shortcuts.get(&seat).is_some_and(|record| {
        record.released_window.is_some()
            && record.released_window == stack_top_ref(state)
            && record.installer == turn_control::authorized_submitter_for_player(state, seat)
    })
}

/// Whether a live stack-resolution session is covering `seat`'s armed
/// reaction-aware Pass turn: the request and record are intact underneath it.
/// The explicit request is read on its own; the seat's standing priority mode
/// cannot suppress it (`pass_turn_shortcut`).
pub(crate) fn overlaid_pass_turn(state: &GameState, seat: PlayerId) -> bool {
    state
        .stack_resolution_session
        .as_ref()
        .zip(state.pass_turn_shortcuts.get(&seat))
        .is_some_and(|(session, record)| {
            record.released_window.is_none()
                && session.auto_pass_overlay.baseline.get(&seat) == Some(&record.mode)
        })
}

/// The opposing triggered ability on top of the stack, from `seat`'s side.
pub(crate) fn opposing_trigger_on_top(state: &GameState, seat: PlayerId) -> Option<PassedTrigger> {
    let top = state.stack.back()?;
    let StackEntryKind::TriggeredAbility {
        source_name,
        description,
        ..
    } = &top.kind
    else {
        return None;
    };
    super::topology::is_opponent(state, seat, top.controller).then(|| PassedTrigger {
        controller: top.controller,
        source_name: source_name.clone(),
        description: description.clone(),
        later_from: state.next_object_id,
        rounds: 1,
        // Comparison-only projection; a live record always carries `None`.
        loop_eligible_entries: None,
    })
}

/// The pass leaves the step's priority window open while its phase transition
/// waits for a live resolution to settle.
fn deferred_transition_outcome(state: &GameState) -> PriorityPassOutcome {
    PriorityPassOutcome {
        waiting_for: state.waiting_for.clone(),
        step: PriorityPassStep::StepEnded {
            transition: StepTransition::Deferred,
        },
    }
}

/// The step end after `auto_advance_reporting_deferral`, typed by its deferral.
fn step_end_outcome(state: &mut GameState, events: &mut Vec<GameEvent>) -> PriorityPassOutcome {
    let (waiting_for, deferred) = turns::auto_advance_reporting_deferral(state, events);
    PriorityPassOutcome {
        waiting_for,
        step: PriorityPassStep::StepEnded {
            transition: StepTransition::from_deferral(deferred),
        },
    }
}

pub(crate) fn handle_priority_pass_with_limit(
    current_seat: PlayerId,
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    stack_resolution_limit: Option<u32>,
) -> PriorityPassOutcome {
    // Record this seat's pass (CR 117.4). CR 117.6 + CR 805.5b: teams rather
    // than individual players have priority, and a team passes only when no
    // player on it wishes to act — so the tracked pass is the INDIVIDUAL
    // seat, and the team advances only when every living member has passed.
    state.priority_passes.insert(current_seat);
    note_pass(state, current_seat);
    // CR 117.3d: a pass gives the next player priority.
    state.trigger_placements.priority_received();

    // Also maintain legacy counter for transition period. Saturating: under
    // unanimous team pass a window legitimately accumulates one pass per
    // living member per round, so a cumulative counter must never panic on a
    // long game — it only tracks consecutiveness, and every all-passed event
    // resets it via `clear_priority_passes`.
    state.priority_pass_count = state.priority_pass_count.saturating_add(1);
    // CR 117.3d: every pass is witnessed, including the one that completes a
    // round and clears the records above (`undo_window::crossed_boundary`).
    state.priority_passes_recorded = state.priority_passes_recorded.wrapping_add(1);

    // CR 805.5b: all teams pass in succession exactly when every living player
    // has passed. For individual-turn formats this is the plain APNAP set, so
    // the check below preserves the single-pass-per-seat behavior exactly.
    let all_living = super::topology::all_living_players_in_team_order(state);
    let all_passed = all_living
        .iter()
        .all(|player| state.priority_passes.contains(player));

    if all_passed {
        // CR 117.4: All living players have passed consecutively.
        clear_priority_passes(state);

        // CR 608.2n + CR 117.4: a popped spell can still owe its final part
        // with no lower stack entry. Complete it instead of ending the phase.
        if state.stack.is_empty() && !super::stack::resolving_spell_owes_completion(state) {
            // Cleanup -> Untap is owned by the phase interpreter, but only
            // after the resolution pipeline has retired every popped carrier
            // and typed continuation.  Returning the current Priority window
            // lets `engine::pass_priority_once_with_pipeline` perform that
            // settlement before asking the turn interpreter to retry.
            if state.phase == Phase::Cleanup && turns::phase_transition_requires_settlement(state) {
                return deferred_transition_outcome(state);
            }
            // CR 510.4: The combat damage step's turn-based action runs in two
            // sub-steps when a first-strike/double-strike creature is present, and
            // each ends with a CR 510.3 priority window. After the first-strike
            // sub-step `resolve_combat_damage` returns (`regular_damage_done ==
            // false`) whatever filled that window: a CR 603.3b trigger-ordering
            // prompt, a trigger on the stack, or nothing. Once the stack is empty
            // and all players have passed (CR 117.4), combat damage is INCOMPLETE —
            // the MANDATORY second (regular) sub-step has not run. Re-enter the
            // combat-damage turn-based action (auto_advance re-calls
            // resolve_combat_damage, which runs only the regular sub-step) instead
            // of advancing to end of combat (which would silently skip the regular
            // damage, violating CR 510.4). `regular_damage_done` is set true before
            // the regular sub-step's own trigger processing, so the gate fires at
            // most once and then advances normally — no infinite loop.
            if turns::regular_damage_pending(state) {
                step_end_outcome(state, events)
            } else if state.phase == crate::types::phase::Phase::Cleanup {
                // CR 514.3a: Triggered abilities that triggered during the
                // cleanup step (e.g. Stolen Uniform's "when you lose control
                // of that Equipment this turn") have resolved and the stack is
                // empty — "another cleanup step begins", repeating the
                // CR 514.1/514.2 turn-based actions, rather than advancing to
                // the next turn. Re-enter `auto_advance`, whose Cleanup arm
                // re-runs `execute_cleanup`; once no further trigger fires it
                // returns `None` and advances normally (the until-EOT control
                // TCE is already pruned, so no new loss event re-fires — the
                // one-shot trigger is gone, guaranteeing termination).
                // CR 514.3a + CR 500.5: begin a new step, including mana settlement.
                turns::begin_repeated_cleanup(state, events);
                step_end_outcome(state, events)
            } else {
                // CR 117.4: Empty stack — advance to next phase. CR 500.1 +
                // CR 500.8: a leave that ends the turn (the final step of a
                // unit added after the cleanup step) defers while a
                // resolution is live; the step's priority window stays open
                // for the engine pipeline's retry.
                match turns::advance_phase_once(state, events) {
                    turns::AdvancePhaseOnce::Deferred => {
                        return deferred_transition_outcome(state);
                    }
                    turns::AdvancePhaseOnce::Entry(_) => {}
                }
                step_end_outcome(state, events)
            }
        } else {
            // CR 117.4 + CR 608.2n: finish an installed completion before
            // resolving another object. Otherwise a batch-safe run of identical
            // triggers may consume K entries; an ordinary resolution consumes one.
            let traced = super::play_trace::stack_before_resolution(state);
            let consumed =
                super::stack::resolve_next_with_limit(state, events, stack_resolution_limit);
            if let Some(before) = traced {
                super::play_trace::record_resolutions(state, &before, consumed);
            }

            // After resolve_next: the stack shrank by `consumed` entries.
            // Update auto-pass baselines by the SAME amount so trigger-growth
            // detection stays accurate across apply() calls (§7.2 / R6).
            // CR 805.5b: overlay entries are exactly the session
            // representatives' own keys (self-membership). A teammate's own
            // key keeps its trigger-growth baseline accurate across apply()
            // calls even while the representative's session runs.
            let session_representative_auto_pass_keys = state
                .stack_resolution_session
                .as_ref()
                .map(|session| {
                    state
                        .auto_pass
                        .keys()
                        .copied()
                        .filter(|player| session.representatives.contains(player))
                        .collect::<std::collections::BTreeSet<_>>()
                })
                .unwrap_or_default();
            for (&player, mode) in state.auto_pass.iter_mut() {
                if let AutoPassMode::UntilStackEmpty {
                    initial_stack_len, ..
                } = mode
                {
                    if !session_representative_auto_pass_keys.contains(&player) {
                        let consumed = usize::try_from(consumed)
                            .expect("a stack resolver count fits the engine's native index size");
                        *initial_stack_len = initial_stack_len.saturating_sub(consumed);
                    }
                }
            }

            // If resolve_top set an interactive WaitingFor (e.g. RevealChoice,
            // ScryChoice, SearchChoice), preserve it instead of overwriting
            // with Priority. Only reset to Priority if the effect didn't
            // request player interaction.
            let waiting_for = if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                reset_priority(state);
                WaitingFor::Priority {
                    player: state.active_player,
                }
            } else {
                state.waiting_for.clone()
            };
            PriorityPassOutcome {
                waiting_for,
                step: PriorityPassStep::Resolved { consumed },
            }
        }
    } else {
        // CR 117.3d + CR 117.6 + CR 805.5b: the seat passed. When its team
        // still has a living member who has not passed, the TEAM retains
        // priority — any teammate may still act — but the window moves to
        // the member who still owes a decision, not back to the
        // representative. Parking on an already-passed representative
        // soft-locks every single-seat consumer: human clients prompt the
        // waiting seat (the decision owner) and key their auto-pass beat off
        // `priority_player` (the authorized submitter), so the passed
        // representative re-passes its recorded pass forever while the
        // teammate who owes a decision is never prompted (the window must
        // name a seat whose pass can still advance the team). Otherwise
        // priority moves to the next team in turn order.
        // Advance from the semantic seat that just passed, canonicalized to
        // its priority representative, not from `priority_player` — under
        // CR 724 turn-control the latter is the controller, which would
        // mis-seat the cursor.
        let canonical_seat = super::topology::priority_pass_representative(state, current_seat);
        let next = if super::topology::team_has_passed(state, canonical_seat) {
            next_priority_player(state, canonical_seat)
        } else {
            super::topology::next_team_passer(state, canonical_seat)
        };
        state.priority_player = next;

        events.push(GameEvent::PriorityPassed { player_id: next });

        PriorityPassOutcome {
            waiting_for: WaitingFor::Priority { player: next },
            step: PriorityPassStep::HandOff { to: next },
        }
    }
}

/// CR 117.3d: "If a player has priority and chooses not to take any actions,
/// that player passes." Passing is available to the holder of any live priority
/// window; this is the single authority for the two conditions under which the
/// engine nevertheless refuses one.
///
/// CR 724.5: under a turn-control effect the authorized submitter for the
/// holder's seat is the controller, so the live `priority_player` must be
/// compared against that mapped submitter, never against the seat itself.
///
/// CR 733.2a-c: a shortened shortcut proposal (CR 733.2a-b), on either route, obliges the
/// player who now has priority to "make a different game choice than what was
/// originally proposed" (CR 733.2c). The runtime models that obligation as a
/// divergence latch, and a bare pass can never discharge it.
///
/// Both the `(Priority, PassPriority)` reducer arm and
/// `pass_priority_structurally_legal` below call this, so no fast path can drift
/// from the reducer.
pub fn pass_priority_legality(state: &GameState, player: PlayerId) -> Result<(), EngineError> {
    // CR 805.5a: any living teammate may pass when the team holds priority —
    // the window opens on the representative, but the reducer records the
    // acting member's pass individually. Without this, the guard rejects
    // exactly the passes the reducer's teammate arm accepts. The holder
    // itself is excluded so the CR 724.5 submitter-sync check below still
    // fires for it on shared windows.
    let strict_teammate_of_holder = match &state.waiting_for {
        WaitingFor::Priority { player: holder }
            if *holder != player && super::topology::side_takes_shared_turn(state, *holder) =>
        {
            super::topology::team_members(state, *holder).contains(&player)
        }
        _ => false,
    };
    if !strict_teammate_of_holder
        && state.priority_player != turn_control::authorized_submitter_for_player(state, player)
    {
        return Err(EngineError::NotYourPriority);
    }
    if precast_copy_shortcut::blocks_pass(state, player) {
        return Err(EngineError::ActionNotAllowed(
            "A shortened shortcut requires a different meaningful action before passing"
                .to_string(),
        ));
    }
    Ok(())
}

/// CR 117.4 + CR 733.2c: whether the engine may offer `owner` a pass in the live
/// window: the seat has not passed and its own legality check accepts one (a
/// shortened shortcut requires a different meaningful action first). The pass
/// destination and the pass submission are published only where this holds, so
/// no control advertises a pass the reducer would reject.
pub(crate) fn pass_offered(state: &GameState, owner: PlayerId) -> bool {
    !state.priority_passes.contains(&owner) && pass_priority_legality(state, owner).is_ok()
}

/// `true` iff a bare `PassPriority` by `player` is legal **and** the pass
/// boundary is decidable without simulating it.
///
/// This is the single predicate shared by every structural fast path for a pass
/// — the AI legality hatch (`ai_support::filter`) and the `phase-ai` forward
/// projection. Both must ask exactly this question; a caller that re-derives a
/// weaker approximation reintroduces the drift `pass_priority_legality` exists to
/// prevent.
///
/// CR 118.3b + CR 119.4 + CR 616.1: a parked deferred-life or cost-move payment
/// root makes the pass boundary drain a continuation
/// (`engine::resume_pending_continuation_if_priority`, whose own annotation on
/// that seam cites these same three rules), and that drain's failure modes are
/// not modelled here. Both fallible `?` sites in the drain are gated on exactly
/// these two fields being `Some`, so refusing on either is a sound, O(1)
/// over-approximation for roots that are already parked when this runs.
///
/// **Scope limit — read before "simplifying" this.** This test is evaluated
/// BEFORE the pass boundary. The drain reads these fields AFTER
/// `handle_priority_pass_with_limit` has resolved the top of the stack (CR
/// 117.4), so a root parked BY that resolution is not visible here. The
/// mitigating argument is that parking such a root coincides with installing a
/// live non-`Priority` prompt, and each fallible drain site re-tests
/// `WaitingFor::Priority` immediately before firing, so it is skipped at that
/// boundary and caught here at the next window. The local half of that argument
/// is visible in `handle_priority_pass_with_limit` above: after a CR 117.4
/// resolution it returns `state.waiting_for.clone()` untouched and only resets
/// to `Priority` when the resolved effect requested no interaction. Two links
/// are read rather than proved, though — the `PaidWithDeferredSubstitution`
/// variant's doc contract in `game::life_costs`, and that the installed prompt
/// still stands at the drain instant (the drains are not the first thing after
/// the resolution: `engine::sync_waiting_for` and the Priority-gated infallible
/// `effects::drain_pending_continuation` / `effects::resume_resolution_frames`
/// run before them). So the remainder is a known, booked residual rather than a
/// closed window.
///
/// **Note the direction**: this is a test on the *fields*, not on
/// `ai_support::classify_payment_continuation`'s verdict — that verdict can be
/// `NotAffiliated` while a field is still `Some` (see
/// `ai_support::payment_continuation::classify_parked_cost_move_root` and
/// `classify_deferred_life_root`), so a verdict test would be strictly weaker
/// and would let a fallible drain through.
///
/// Conservative by design, mirroring `ai_support::structurally_valid_search_selection`:
/// `false` only costs a simulation, so any shape this does not fully model returns
/// `false` rather than guessing.
pub fn pass_priority_structurally_legal(state: &GameState, player: PlayerId) -> bool {
    if state.pending_deferred_life_cost_resume.is_some() || state.pending_cost_move_resume.is_some()
    {
        return false;
    }
    pass_priority_legality(state, player).is_ok()
}

/// CR 117.1 + CR 724.5: whether `player` has set Full Control, a standing
/// refusal to have any priority window passed for them. Preference ownership
/// follows the authorized submitter, as it does in `auto_pass_recommended`, so
/// a controlled seat answers with its controller's preference.
pub(crate) fn holds_full_control(state: &GameState, player: PlayerId) -> bool {
    state.priority_passing_mode(turn_control::authorized_submitter_for_player(state, player))
        == PriorityPassingMode::FullControl
}

/// CR 117.3d + CR 724.5: whether `player`'s window is answered by a standing
/// `AutoPass` preference. Ownership follows the authorized submitter, exactly
/// as for Full Control, so a controlled seat answers with its controller's mode
/// and no other seat's consent is ever read.
pub(crate) fn holds_auto_pass(state: &GameState, player: PlayerId) -> bool {
    state.priority_passing_mode(turn_control::authorized_submitter_for_player(state, player))
        == PriorityPassingMode::AutoPass
}

/// Rewrite the [`PassTurnShortcut`] record of `seat` after a direct request was
/// stored into `auto_pass`. Every install replaces the record: it exists only
/// for a request armed with [`FirstPass::UnlessResponse`] that ends at the end
/// of the current turn. A request that carries `Unconditional` is the plain
/// request it always was, so no record is written.
///
/// The explicit intent is authoritative: it is read once, here, at install and
/// is not re-interpreted through the seat's standing priority mode. A preference
/// synchronization write (or a later mode change) neither downgrades the armed
/// request nor revives an earlier meaning; only a new `SetAutoPass` install
/// replaces it. Standing `AutoPass` still outranks the request when the window
/// is decided (`engine::pass_turn_hands_back`), and Full Control still keeps
/// every window.
/// A kept window is not mode-gated: only choosing AutoPass drops it.
pub(crate) fn record_pass_turn_shortcut(
    state: &mut GameState,
    seat: PlayerId,
    request: AutoPassRequest,
) {
    state.pass_turn_shortcuts.remove(&seat);
    let AutoPassRequest::UntilTurnBoundary {
        until: TurnBoundary::EndOfCurrentTurn,
        first_pass: FirstPass::UnlessResponse,
    } = request
    else {
        return;
    };
    let Some(mode) = state.auto_pass.get(&seat).copied() else {
        return;
    };
    let installer = turn_control::authorized_submitter_for_player(state, seat);
    state.pass_turn_shortcuts.insert(
        seat,
        PassTurnShortcut {
            installer,
            mode,
            consumed_step: None,
            held_for: None,
            passed_triggers: Vec::new(),
            released_window: None,
        },
    );
}

/// The reaction-aware Pass turn record that governs `seat`'s windows right now.
///
/// `Some` while the record exists and the seat's live request is still the
/// end-of-turn request the record was written for. The seat's standing
/// priority-passing mode is deliberately not consulted: an explicit
/// `UnlessResponse` install keeps its authoritative meaning for its lifetime,
/// and a preference write cannot downgrade it. Anything else (no record, a
/// different or replaced request) is `None`: base behaviour.
pub(crate) fn pass_turn_shortcut(state: &GameState, seat: PlayerId) -> Option<&PassTurnShortcut> {
    let record = state.pass_turn_shortcuts.get(&seat)?;
    (record.released_window.is_none()
        && state.auto_pass.get(&seat) == Some(&record.mode)
        && matches!(
            record.mode,
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn
            }
        ))
    .then_some(record)
}

/// The reaction-aware record of `seat` whose end-of-turn request is still the
/// live one, whatever the seat's current mode: the fact of who installed the
/// request, which cancellation follows. [`pass_turn_shortcut`] is the same
/// live-request test without the installer check; ownership of a request does
/// not depend on the mode, so a mode change cannot move a delegated request out
/// of its installer's reach.
///
/// CR 724.1 + CR 724.5: the installer's authority over the seat is part of the
/// record being live. Once the installer is no longer the seat's submitter
/// (control ended, the controller conceded or was eliminated), the record is
/// [`pass_turn_record_expired`], not anyone's to cancel through a delegation,
/// and the seat answers for itself again.
///
/// Scope: reaction-aware records only. A plain request (`Unconditional`) writes
/// no record, so nothing here knows who installed it; it keeps the behaviour it
/// has on main (the owner inherits it when control ends and cancels it as its
/// own). An explicit `UnlessResponse` writes a record whatever the seat's
/// standing priority mode, so ownership never depends on a preference.
pub(crate) fn pass_turn_record(state: &GameState, seat: PlayerId) -> Option<&PassTurnShortcut> {
    let record = pass_turn_record_any_authority(state, seat)?;
    (record.installer == turn_control::authorized_submitter_for_player(state, seat))
        .then_some(record)
}

/// Whether `seat`'s reaction-aware end-of-turn record was written by a player
/// who no longer has authority over the seat (CR 724.1 + CR 724.5: a
/// controlling player's decisions end with the control). Independent of the
/// seat's own priority-passing mode: such a record is not honoured whatever the
/// seat now prefers. Only requests that carry a record are covered; a plain
/// request has no installer on record and is not expired by this.
pub(crate) fn pass_turn_record_expired(state: &GameState, seat: PlayerId) -> bool {
    pass_turn_record_any_authority(state, seat).is_some_and(|record| {
        record.installer != turn_control::authorized_submitter_for_player(state, seat)
    })
}

fn pass_turn_record_any_authority(state: &GameState, seat: PlayerId) -> Option<&PassTurnShortcut> {
    let record = state.pass_turn_shortcuts.get(&seat)?;
    (record.released_window.is_none()
        && state.auto_pass.get(&seat) == Some(&record.mode)
        && matches!(
            record.mode,
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn
            }
        ))
    .then_some(record)
}

/// The seats whose turn-boundary request `actor`'s `CancelAutoPass` would
/// withdraw (CR 724.5): the actor's own request, unless a controlling player
/// installed it for the actor's seat, and every request the actor installed
/// for a seat it controls. The single source of both the cancel handler and
/// the published `passTurnCancelSeats`.
pub(crate) fn pass_turn_cancel_seats(state: &GameState, actor: PlayerId) -> Vec<PlayerId> {
    let delegated_in =
        pass_turn_record(state, actor).is_some_and(|record| record.installer != actor);
    let mut seats: Vec<PlayerId> = Vec::new();
    if !delegated_in
        && matches!(
            state.auto_pass.get(&actor),
            Some(AutoPassMode::UntilTurnBoundary { .. })
        )
    {
        seats.push(actor);
    }
    seats.extend(state.pass_turn_shortcuts.keys().copied().filter(|&seat| {
        seat != actor
            && pass_turn_record(state, seat).is_some_and(|record| record.installer == actor)
    }));
    seats
}

/// Whether `player`'s window carries a legacy interruption latch. No new stack
/// activity sets it any more (`AutoPass` passes responses to opposing spells and
/// abilities too); it is restored only from a saved game or a journaled record
/// written under the previous reading, which holds one window until the actor
/// answers (`GameState::priority_passing_interrupted`).
pub(crate) fn auto_pass_interrupted(state: &GameState, player: PlayerId) -> bool {
    state.priority_passing_interrupted(turn_control::authorized_submitter_for_player(state, player))
}

/// The standing `AutoPass` answer for one priority window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StandingAutoPass {
    /// CR 117.3d: the player's preference passes this window.
    Passes,
    /// The window is the player's to answer.
    Holds,
}

/// CR 117.3d: AutoPass yields ordinary priority, even with playable cards and
/// even over an opponent's new spell or ability. Only a CR 733.2c precast copy
/// shortcut (a pass that is not legal, `pass_priority_legality`) or a legacy
/// latch restored from an older record holds the window. It outranks a live
/// stack-resolution session and a bounded Pass turn request of the same seat
/// (`engine::priority_auto_pass_decision`, `engine::select_auto_pass_drive`);
/// required choices are separate prompts, never priority passes. `None` leaves
/// the window to its owner's normal recommendation or bounded session.
pub(crate) fn auto_pass_standing(state: &GameState, player: PlayerId) -> Option<StandingAutoPass> {
    if !holds_auto_pass(state, player) {
        return None;
    }
    // CR 733.2c: a shortcut replay applies the transcript's recorded, explicit
    // actions; a standing pass never adds a pass of its own while it is replayed.
    Some(
        if auto_pass_interrupted(state, player)
            || precast_copy_shortcut::blocks_pass(state, player)
            || state.precast_shortcut_runtime.materializing
        {
            StandingAutoPass::Holds
        } else {
            StandingAutoPass::Passes
        },
    )
}

/// The Standard ladder's standing answer for `player`'s priority window while
/// `window_top` is the top of the stack (CR 117.1 + CR 117.3d).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StandingPriorityPass {
    /// CR 117.1: Full Control refuses to have any window passed for this player.
    Withheld,
    /// CR 117.3d: the player stands committed to pass this window — a yield to
    /// the top triggered ability, or the player's own object on top when it is
    /// not `Held`.
    Granted,
    /// CR 117.1d + CR 605.3a: the window is kept for a mana activation. Either
    /// the player's own object is on top, and resolving it moves a permanent
    /// whose mana ability they can activate now off the battlefield (CR 400.7),
    /// so that activation is lost; or the object is their own activated ability
    /// that untaps its own source while that source is untapped with a {T} mana
    /// ability an untap would give again, so the untap is wasted unless they
    /// tap it first (CR 701.26b).
    ///
    /// The departure reason is kept unconditionally: the mana stays until the
    /// step ends (CR 106.4), and what it can pay for once the object resolves
    /// (a sorcery-speed spell after a karoo returns itself) is not castable now,
    /// so no castability test here can tell.
    ///
    /// Opponent objects are not covered; they fall to the ladder.
    Held,
    /// No standing answer; the window needs a fresh decision.
    Undecided,
}

/// CR 117.1 + CR 117.3d: the single authority for the Standard ladder's
/// standing rungs, shared by `ai_support::auto_pass_recommended` (a
/// recommendation the client submits as `PassPriority`) and the
/// stack-resolution session, which executes it for every window it passes
/// (`engine::stack_resolution_session_participant_authorizes_pass`), and by
/// the turn-boundary auto-pass interrupt (`engine::priority_auto_pass_decision`).
pub(crate) fn standing_priority_pass(
    state: &GameState,
    player: PlayerId,
    window_top: Option<&StackEntry>,
) -> StandingPriorityPass {
    if holds_full_control(state, player) {
        return StandingPriorityPass::Withheld;
    }
    match window_top {
        // CR 117.3d: a yield is a pre-committed pass.
        Some(top) if state.is_priority_yielded(player, top) => StandingPriorityPass::Granted,
        // An own object on top is the ladder's MTGA-parity standing pass (it
        // outranks castability, see `auto_pass_recommended`): whatever the
        // player could do now, they can still do once it resolves — except
        // activate a mana ability of a permanent it moves off the battlefield,
        // or, when it is their activated ability untapping its own source, tap
        // that source for mana while the untap can still give that mana a
        // second time.
        Some(top) if top.controller == player => {
            if resolution_forecloses_mana_activation(state, player, top) {
                StandingPriorityPass::Held
            } else {
                StandingPriorityPass::Granted
            }
        }
        Some(_) | None => StandingPriorityPass::Undecided,
    }
}

/// CR 117.1d + CR 605.3a: whether resolving `top` closes off a mana activation
/// `player` can make now, the two reasons [`StandingPriorityPass::Held`] names.
fn resolution_forecloses_mana_activation(
    state: &GameState,
    player: PlayerId,
    top: &StackEntry,
) -> bool {
    resolution_can_remove_activatable_mana_source(state, player, top)
        || resolution_untaps_ready_mana_source(state, player, top)
}

/// CR 117.1d + CR 605.3a + CR 400.7: whether resolving `top` can move a
/// permanent with a mana ability `player` can activate now off the battlefield.
/// Once it moves, the permanent is a new object (CR 400.7) and that mana is out
/// of reach, so this is the one window in which the activation is possible.
///
/// An instruction's battlefield departures are named by
/// [`battlefield_departure_slot`]; [`DepartureReach::of`] decides which objects
/// each one can move. The chain is read on the board `stack::resolve_top`
/// prepares just before its first instruction runs
/// (`stack_reach::resolution_board`), so trigger-event references, the event
/// batch and the resolving entry read exactly what resolution will.
fn resolution_can_remove_activatable_mana_source(
    state: &GameState,
    player: PlayerId,
    top: &StackEntry,
) -> bool {
    let Some(root) = top.ability() else {
        return false;
    };
    if !chain_has_battlefield_departure(root) {
        return false;
    }
    let explicit = super::mana_abilities::ManaActivationPurpose::Explicit;
    let sources: Vec<ObjectId> = mana_sources::mana_actions_for_player(state, player, explicit)
        .iter()
        .filter_map(GameAction::source_object)
        .collect();
    if sources.is_empty() {
        return false;
    }
    // `None`: `resolve_top` would not run the chain as it stands (a false
    // intervening-if, a missing required target), or a declared target is no
    // longer legal. A partly illegal target set still resolves for its legal
    // targets (CR 608.2b), so that case keeps the standing pass: an accepted
    // under-approximation.
    let Some((board, prepared)) = resolution_board(state, top, root) else {
        return false;
    };
    let mut departures = Vec::new();
    collect_battlefield_departures(&prepared, &[], &mut departures);
    let reaches: Vec<DepartureReach<'_>> = departures
        .into_iter()
        .filter_map(|departure| DepartureReach::of(&board, player, departure))
        .collect();
    sources
        .iter()
        .any(|&source| reaches.iter().any(|reach| reach.contains(&board, source)))
}

/// CR 701.26b + CR 605.3a: whether resolving `top`, `player`'s own activated
/// ability, untaps its own source while that source is untapped with a {T}
/// mana ability an untap would give again, judged from the source alone
/// (`mana_sources::untap_would_repeat_mana`, which holds when in doubt). Only
/// tapped permanents can be untapped, so the untap does nothing unless they tap
/// it first, and this is the window to do it. Basalt Monolith: "{3}: Untap this
/// artifact." under Rings of Brighthearth, with the copy resolved and the
/// original still on the stack. Only the entry and its source are read.
fn resolution_untaps_ready_mana_source(
    state: &GameState,
    player: PlayerId,
    top: &StackEntry,
) -> bool {
    // An activated ability is on the stack because a player activated it
    // (CR 602.2), or as a copy of one (CR 707.10: Rings of Brighthearth's copy
    // isn't activated), so this stop is one per object of a line the player
    // started. A triggered ability goes on the stack by itself (CR 603.2 +
    // CR 603.3); holding for it would stop Wilderness Reclamation every end step.
    // A spell, or an untap of anything but the ability's own source, keeps the
    // pass.
    let ability = match &top.kind {
        StackEntryKind::ActivatedAbility { ability, .. } => ability,
        StackEntryKind::Spell { .. }
        | StackEntryKind::TriggeredAbility { .. }
        | StackEntryKind::KeywordAction { .. }
        | StackEntryKind::CombatDamage { .. } => return false,
    };
    untapped_source(state, ability)
        .and_then(|source| state.objects.get(&source))
        .is_some_and(|source| mana_sources::untap_would_repeat_mana(source, player))
}

/// CR 701.26b + CR 605.3a: the untap reason of [`StandingPriorityPass::Held`]
/// alone: `player`'s own activated ability on top wastes an untap on its own
/// mana source. For a window another player's consent to resolve the stack
/// would pass; it reads only the entry and its source, never the departure
/// reason's board scan.
pub(crate) fn own_top_wastes_an_untap(
    state: &GameState,
    player: PlayerId,
    top: &StackEntry,
) -> bool {
    top.controller == player && resolution_untaps_ready_mana_source(state, player, top)
}

/// The object `ability` untaps when it is a plain "Untap this artifact." /
/// "Untap this creature." and nothing else: one unconditional, untargeted,
/// non-optional instruction with no "unless" payment, player scope or branch
/// after it (Basalt Monolith, Grim
/// Monolith, Devoted Druid, Soliton). It is bound as the resolver binds it
/// (`ResolvedAbility::self_ref_binding`): none once the source has left the
/// battlefield, even if it came back (CR 400.7). An ability that does more
/// (Eater of the Dead's exile, Harsh Deceiver's reveal) keeps the pass, so the
/// hold never turns on a condition, a target or a hidden card.
fn untapped_source(state: &GameState, ability: &ResolvedAbility) -> Option<ObjectId> {
    let plain_self_untap = matches!(
        ability.effect,
        Effect::SetTapState {
            state: TapStateChange::Untap,
            scope: EffectScope::Single,
            target: TargetFilter::SelfRef,
        }
    ) && ability.sub_ability.is_none()
        && ability.else_ability.is_none()
        && ability.coin_branches.is_none()
        && ability.condition.is_none()
        && ability.targets.is_empty()
        && !ability.optional
        && ability.optional_for.is_none()
        && ability.unless_pay.is_none()
        && ability.player_scope.is_none()
        && ability.repeat_for.is_none();
    plain_self_untap
        .then(|| ability.self_ref_binding(state))
        .flatten()
}

/// Whether any instruction in `ability`'s chain can move battlefield objects to
/// another zone — the structural gate before any board is read.
fn chain_has_battlefield_departure(ability: &ResolvedAbility) -> bool {
    battlefield_departure_slot(&ability.effect).is_some()
        || [&ability.sub_ability, &ability.else_ability]
            .into_iter()
            .flatten()
            .any(|branch| chain_has_battlefield_departure(branch))
}

/// The objects one battlefield-departure instruction can move, as far as they
/// are known before it resolves.
enum DepartureReach<'a> {
    /// Exactly these objects: the targets chosen for an announced slot, or the
    /// object an event reference names.
    Objects(Vec<ObjectId>),
    /// Anything `filter` describes, read in `context`'s frame.
    Described {
        filter: &'a TargetFilter,
        context: Box<Cow<'a, ResolvedAbility>>,
    },
}

impl<'a> DepartureReach<'a> {
    /// - An announced target slot (CR 115.1 + CR 601.2c / CR 602.2b /
    ///   CR 603.3d) moves only the objects chosen for it, which are fixed on the
    ///   stack; with none chosen it moves nothing.
    /// - A reference to a target an earlier instruction declared ("destroy
    ///   it", CR 608.2c) moves that target: the instruction's own targets when
    ///   it already holds some (an event referent seeded as the trigger was put
    ///   on the stack), else the targets its ancestors declared, which the
    ///   resolver hands down only as the chain resolves (a slot reference reads
    ///   them all). With none declared, "it" names an object the chain
    ///   produces as it resolves, so it reaches nothing foreseeable (an
    ///   accepted under-approximation).
    /// - A reference to the triggering event's object ("sacrifice that
    ///   creature", CR 608.2k) moves that object.
    /// - Otherwise the instruction's objects are chosen or determined as it
    ///   resolves (CR 608.2d), so anything its filter describes can be moved. A
    ///   `player_scope` instruction applies once per scoped player with that
    ///   player as its controller (CR 109.5), so it reaches `player`'s
    ///   permanents only when `player` is in scope, read from `player`'s own
    ///   iteration. Membership is read from the instruction's own targets, so a
    ///   scope anchored on a target declared above it reads none (an accepted
    ///   under-approximation).
    ///
    /// `None` when the instruction can move none of `player`'s permanents.
    fn of(state: &GameState, player: PlayerId, departure: Departure<'a>) -> Option<Self> {
        let Departure {
            ability,
            filter,
            ancestor_targets,
        } = departure;
        let announced_targets = ability.target_choice_timing == TargetChoiceTiming::Stack
            && extract_target_filter_from_effect(&ability.effect)
                .is_some_and(|slot| !slot.is_context_ref());
        if announced_targets {
            return Some(Self::Objects(object_targets(&ability.targets).collect()));
        }
        let parent_target = matches!(
            filter,
            TargetFilter::ParentTarget | TargetFilter::ParentTargetSlot { .. }
        );
        if parent_target {
            let own: Vec<ObjectId> = object_targets(&ability.targets).collect();
            if !own.is_empty() {
                return Some(Self::Objects(own));
            }
            if !ancestor_targets.is_empty() {
                return Some(Self::Objects(ancestor_targets));
            }
            // With nothing declared, "it" is an object the chain produces as it
            // resolves (the card it looked at or revealed) or one the resolver
            // falls back to; neither is foreseeable here.
            return None;
        }
        if filter.is_context_ref() {
            if let Some(TargetRef::Object(id)) = resolve_event_context_target_for_event_or_state(
                state,
                filter,
                ability.source_id,
                state.current_trigger_event.as_ref(),
            ) {
                return Some(Self::Objects(vec![id]));
            }
        }
        // `Any` is the operand of an instruction that names no population of its
        // own (the card a search found, put into a hand); it describes no
        // permanent this instruction moves off the battlefield. Likewise a
        // referent the chain itself produces as it resolves ("those cards" its
        // reveal publishes, "that token" it creates, CR 608.2c) names nothing
        // yet: read now, it would name an earlier resolution's objects.
        if is_chain_produced_referent(filter) {
            return None;
        }
        let Some(scope) = &ability.player_scope else {
            return Some(Self::Described {
                filter,
                context: Box::new(Cow::Borrowed(ability)),
            });
        };
        let apnap =
            players::apnap_order_from(state, ability.starting_with.clone(), ability.controller);
        if !player_scope_members(state, scope, ability, apnap).contains(&player) {
            return None;
        }
        Some(Self::Described {
            filter,
            context: Box::new(Cow::Owned(bind_scoped_seat(
                ability,
                ability.controller,
                player,
            ))),
        })
    }

    fn contains(&self, state: &GameState, object: ObjectId) -> bool {
        match self {
            Self::Objects(objects) => objects.contains(&object),
            Self::Described { filter, context } => {
                matches_target_filter(state, object, filter, &FilterContext::from_ability(context))
            }
        }
    }
}

/// CR 608.2c: an operand naming no population of its own (`Any`) or one the
/// resolving chain publishes as it goes: the chain's tracked-set sentinel and
/// the last created / revealed / zone-changed objects. A concrete tracked set,
/// published before this object was put on the stack, is not one of them.
fn is_chain_produced_referent(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Any
        | TargetFilter::LastCreated
        | TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged => true,
        TargetFilter::TrackedSet { id } | TargetFilter::TrackedSetFiltered { id, .. } => {
            *id == TrackedSetId(0)
        }
        _ => false,
    }
}

/// One instruction that can move battlefield objects to another zone.
struct Departure<'a> {
    ability: &'a ResolvedAbility,
    /// The slot naming the objects it can move.
    filter: &'a TargetFilter,
    /// Object targets declared by the instructions above it in its chain — what
    /// a parent-target reference ("it") inherits as the chain resolves.
    ancestor_targets: Vec<ObjectId>,
}

/// Every instruction in `ability`'s chain (its sub-abilities and else branches)
/// that can move battlefield objects to another zone. `ancestor_targets` are the
/// object targets declared above `ability`.
fn collect_battlefield_departures<'a>(
    ability: &'a ResolvedAbility,
    ancestor_targets: &[ObjectId],
    departures: &mut Vec<Departure<'a>>,
) {
    if let Some(filter) = battlefield_departure_slot(&ability.effect) {
        departures.push(Departure {
            ability,
            filter,
            ancestor_targets: ancestor_targets.to_vec(),
        });
    }
    let mut inherited = ancestor_targets.to_vec();
    inherited.extend(object_targets(&ability.targets));
    for branch in [&ability.sub_ability, &ability.else_ability]
        .into_iter()
        .flatten()
    {
        collect_battlefield_departures(branch, &inherited, departures);
    }
}

/// Determine the next player to receive priority, using APNAP order (CR 101.4).
///
/// `current` is the semantic seat that just passed (the player who held
/// priority), which under CR 724 turn-control is distinct from
/// `state.priority_player` (the authorized submitter). Callers must pass the
/// seat, not the submitter.
///
/// For non-team formats: next living player in seat order after `current`.
/// For shared-team-turn formats: CR 117.6 + CR 805.5b make priority and pass
/// bookkeeping team-level, ordered by each team's representative. A team is
/// skipped only when every living member has passed — one teammate's pass
/// never passes for the team.
fn next_priority_player(state: &GameState, current: PlayerId) -> PlayerId {
    let canonical_current = super::topology::priority_pass_representative(state, current);
    // CR 101.4 + CR 117.3d: `participants` is APNAP order, which already honors
    // `turn_direction`, so the main walk below inherits the reversal. The two
    // fallbacks (passer not in `participants`, or all have passed) resolve "the
    // next player in turn order" (CR 117.3d) and so must also honor direction.
    let participants = super::topology::priority_pass_participants(state);
    let Some(current_idx) = participants.iter().position(|&id| id == canonical_current) else {
        return players::next_player_in_turn_order(state, canonical_current);
    };
    for offset in 1..=participants.len() {
        let idx = (current_idx + offset) % participants.len();
        let candidate = participants[idx];
        if !super::topology::team_has_passed(state, candidate) {
            return candidate;
        }
    }
    players::next_player_in_turn_order(state, canonical_current)
}

/// CR 117.4: Clear consecutive priority pass bookkeeping without changing who holds priority.
pub(crate) fn clear_priority_passes(state: &mut GameState) {
    state.priority_passes.clear();
    state.priority_pass_count = 0;
}

/// CR 117.4 + CR 117.5 + CR 603.3 + CR 603.3d: after a priority holder's mana ability
/// (`activator`), the pass sequence restarts when the action's settlement put a
/// triggered ability on the stack, is putting one there with `activator` as the
/// player owed priority afterward (a construction prompt, or a settlement pause
/// with the triggered ability waiting), or removed `activator` from the game.
/// The activation was an action taken after the recorded passes (CR 117.1b), so
/// they were not passes "in succession" with any later one (CR 117.4), and every
/// player may respond to the placed ability. When `activator` left the game,
/// CR 800.4a sends priority to the next player in turn order (done by
/// `elimination`); the recorded passes predate the activator's action, so the
/// sequence restarts for that player too (CR 117.4). Otherwise the pass record is
/// left as it was: unchanged existing behavior for a mana ability that places
/// nothing.
pub(crate) fn restart_pass_sequence_after_mana_ability(
    state: &mut GameState,
    activator: PlayerId,
    stack_before: &im::Vector<StackEntry>,
) {
    // Identity, not count: another player's objects can leave the stack in the
    // same settlement (CR 800.4a), so an equal-length stack can hold a new ability.
    let placed = state
        .stack
        .iter()
        .any(|entry| !stack_before.iter().any(|prior| prior.id == entry.id));
    let placing = state.pending_trigger_construction_priority_recipient == Some(activator)
        && (super::triggers::is_trigger_construction_prompt(&state.waiting_for)
            || super::engine_priority::settlement_pause_holds_triggers(state));
    let activator_left_game = !players::is_alive(state, activator);
    if placed || placing || activator_left_game {
        clear_priority_passes(state);
    }
}

/// A probe asks what a seat could do, or replays its recorded actions. Neither
/// may execute a live shortcut as an implicit second action on the scratch state.
pub(crate) fn clear_pass_automation_for_probe(state: &mut GameState) {
    state.auto_pass.clear();
    state.pass_turn_shortcuts.clear();
    state.priority_passing_modes.clear();
    state.priority_passing_returns.clear();
    state.priority_passing_interrupted.clear();
    state.stack_resolution_session = None;
    state.resolve_all_consent_run = None;
}

/// A standing `AutoPass` preference lasts until its owner's next turn begins.
/// That lifetime is this engine's product rule for the preference, not a
/// Comprehensive Rules rule: CR 117.3d is the pass the mode makes for the
/// player, and under shared team turns the owner's turn is the team's turn
/// (CR 805.4 + CR 805.4a). Call when a turn begins, before anyone receives
/// priority: it ends the mode for every owner on the side whose turn it is.
///
/// Each seat on that side also crosses an expiry boundary, whether or not it held
/// Auto-pass, so an Auto-pass pick made before the boundary and arriving after it
/// is recognised as stale (`Player::auto_pass_boundary`).
pub(crate) fn expire_standing_auto_pass_for_turn(state: &mut GameState) {
    let active_rep = super::topology::priority_pass_representative(state, state.active_player);
    let side: Vec<PlayerId> = state
        .players
        .iter()
        .map(|player| player.id)
        .filter(|&seat| super::topology::priority_pass_representative(state, seat) == active_rep)
        .collect();
    for seat in side {
        state.cross_auto_pass_boundary(seat);
    }
    let owners: Vec<PlayerId> = state
        .priority_passing_modes
        .iter()
        .filter(|&(&owner, &mode)| {
            mode == PriorityPassingMode::AutoPass
                && super::topology::priority_pass_representative(state, owner) == active_rep
        })
        .map(|(&owner, _)| owner)
        .collect();
    for owner in owners {
        state.end_standing_auto_pass(owner);
    }
}

/// Reset priority bookkeeping and grant priority to the active player.
/// Callers own the concrete rule that grants priority for their flow.
pub fn reset_priority(state: &mut GameState) {
    state.priority_player = state.active_player;
    clear_priority_passes(state);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::ResolvedAbility;
    use crate::types::format::FormatConfig;
    use crate::types::game_state::{CastingVariant, StackEntry};
    use crate::types::identifiers::{CardId, ObjectId, TriggerFiring};

    fn setup() -> GameState {
        let mut state = GameState::new_two_player(42);
        state.turn_number = 1;
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.priority_pass_count = 0;
        state.priority_passes.clear();
        state
    }

    fn setup_three_player() -> GameState {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
        state.turn_number = 1;
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.priority_passes.clear();
        state
    }

    // --- 2-player backward compatibility ---

    #[test]
    fn two_player_single_pass_gives_priority_to_opponent() {
        let mut state = setup();
        let mut events = Vec::new();

        let result = handle_priority_pass(state.priority_player, &mut state, &mut events);

        assert!(matches!(
            result,
            WaitingFor::Priority {
                player: PlayerId(1)
            }
        ));
        assert_eq!(state.priority_player, PlayerId(1));
        assert!(state.priority_passes.contains(&PlayerId(0)));
    }

    #[test]
    fn two_player_both_pass_empty_stack_advances_phase() {
        let mut state = setup();
        state.priority_passes.insert(PlayerId(0));
        state.priority_pass_count = 1;
        state.priority_player = PlayerId(1);

        let mut events = Vec::new();
        let result = handle_priority_pass(state.priority_player, &mut state, &mut events);

        // Should advance past combat to PostCombatMain
        assert!(matches!(result, WaitingFor::Priority { .. }));
    }

    #[test]
    fn empty_stack_phase_wrap_propagates_cleanup_deferral() {
        let mut state = setup();
        state.phase = Phase::End;
        state.priority_player = PlayerId(1);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(1),
        };
        state.priority_passes.insert(PlayerId(0));
        state.priority_pass_count = 1;
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(1),
            source_id: ObjectId(1),
            controller: PlayerId(0),
            kind: crate::types::game_state::StackEntryKind::TriggeredAbility {
                source_id: ObjectId(1),
                ability: Box::new(ResolvedAbility::new(
                    crate::types::ability::Effect::NoOp,
                    vec![],
                    ObjectId(1),
                    PlayerId(0),
                )),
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
        state.resolving_trigger_firing = Some(TriggerFiring::Ordinary);

        let outcome =
            handle_priority_pass_with_limit(PlayerId(1), &mut state, &mut Vec::new(), None);

        assert_eq!(
            outcome.step,
            PriorityPassStep::StepEnded {
                transition: StepTransition::Deferred
            }
        );
        assert_eq!(state.phase, Phase::Cleanup);
        assert!(matches!(
            outcome.waiting_for,
            WaitingFor::Priority {
                player: PlayerId(1)
            }
        ));
    }

    #[test]
    fn two_player_both_pass_non_empty_stack_resolves_top() {
        let mut state = setup();
        state.priority_passes.insert(PlayerId(0));
        state.priority_pass_count = 1;
        state.priority_player = PlayerId(1);

        use crate::game::zones::create_object;
        use crate::types::zones::Zone;
        let created_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Lightning Bolt".to_string(),
            Zone::Stack,
        );

        state.stack.push_back(StackEntry {
            id: created_id,
            source_id: created_id,
            controller: PlayerId(0),
            kind: crate::types::game_state::StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        state
            .objects
            .get_mut(&created_id)
            .unwrap()
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Instant);

        let mut events = Vec::new();
        let result = handle_priority_pass(state.priority_player, &mut state, &mut events);

        assert!(matches!(
            result,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        ));
        assert!(state.priority_passes.is_empty());
        assert!(state.stack.is_empty());
    }

    #[test]
    fn priority_resets_to_active_player() {
        let mut state = setup();
        state.priority_player = PlayerId(1);
        state.priority_passes.insert(PlayerId(0));
        state.priority_passes.insert(PlayerId(1));
        state.priority_pass_count = 2;

        reset_priority(&mut state);

        assert_eq!(state.priority_player, PlayerId(0));
        assert!(state.priority_passes.is_empty());
        assert_eq!(state.priority_pass_count, 0);
    }

    #[test]
    fn clear_priority_passes_preserves_priority_player() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(1);
        state.priority_passes.insert(PlayerId(0));
        state.priority_passes.insert(PlayerId(1));
        state.priority_pass_count = 2;

        clear_priority_passes(&mut state);

        assert!(state.priority_passes.is_empty());
        assert_eq!(state.priority_pass_count, 0);
        assert_eq!(state.priority_player, PlayerId(1));
    }

    // --- 3-player N-player priority ---

    #[test]
    fn three_player_first_pass_does_not_resolve_stack() {
        let mut state = setup_three_player();
        let mut events = Vec::new();

        let result = handle_priority_pass(state.priority_player, &mut state, &mut events);

        // P0 passes, priority goes to P1
        assert!(matches!(
            result,
            WaitingFor::Priority {
                player: PlayerId(1)
            }
        ));
        assert_eq!(state.priority_player, PlayerId(1));
        assert_eq!(state.priority_passes.len(), 1);
    }

    #[test]
    fn three_player_two_passes_does_not_resolve_stack() {
        let mut state = setup_three_player();
        let mut events = Vec::new();

        // P0 passes
        handle_priority_pass(state.priority_player, &mut state, &mut events);
        // P1 passes
        let result = handle_priority_pass(state.priority_player, &mut state, &mut events);

        // Still not all 3 have passed, priority goes to P2
        assert!(matches!(
            result,
            WaitingFor::Priority {
                player: PlayerId(2)
            }
        ));
        assert_eq!(state.priority_passes.len(), 2);
    }

    #[test]
    fn three_player_all_pass_advances_phase() {
        let mut state = setup_three_player();
        let mut events = Vec::new();

        // P0 passes
        handle_priority_pass(state.priority_player, &mut state, &mut events);
        // P1 passes
        handle_priority_pass(state.priority_player, &mut state, &mut events);
        // P2 passes - all 3 have passed
        let result = handle_priority_pass(state.priority_player, &mut state, &mut events);

        // Should advance phase (empty stack)
        assert!(matches!(result, WaitingFor::Priority { .. }));
        assert!(state.priority_passes.is_empty());
    }

    #[test]
    fn three_player_pass_outcome_names_the_rule_it_followed() {
        let mut state = setup_three_player();
        let mut events = Vec::new();
        let hand_off = handle_priority_pass_with_limit(PlayerId(0), &mut state, &mut events, None);
        assert_eq!(hand_off.step, PriorityPassStep::HandOff { to: PlayerId(1) });
        assert_eq!(
            events,
            vec![GameEvent::PriorityPassed {
                player_id: PlayerId(1)
            }]
        );

        use crate::game::zones::create_object;
        use crate::types::zones::Zone;
        let bolt = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Lightning Bolt".to_string(),
            Zone::Stack,
        );
        state
            .objects
            .get_mut(&bolt)
            .unwrap()
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Instant);
        state.stack.push_back(StackEntry {
            id: bolt,
            source_id: bolt,
            controller: PlayerId(0),
            kind: crate::types::game_state::StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        handle_priority_pass_with_limit(PlayerId(1), &mut state, &mut events, None);
        let resolved = handle_priority_pass_with_limit(PlayerId(2), &mut state, &mut events, None);
        assert_eq!(resolved.step, PriorityPassStep::Resolved { consumed: 1 });
        assert!(state.stack.is_empty());

        for seat in [PlayerId(0), PlayerId(1)] {
            handle_priority_pass_with_limit(seat, &mut state, &mut events, None);
        }
        let ended = handle_priority_pass_with_limit(PlayerId(2), &mut state, &mut events, None);
        assert_eq!(
            ended.step,
            PriorityPassStep::StepEnded {
                transition: StepTransition::Advanced
            }
        );
        assert_ne!(state.phase, Phase::PreCombatMain);
    }

    #[test]
    fn three_player_action_clears_priority_passes() {
        let mut state = setup_three_player();
        state.priority_passes.insert(PlayerId(0));
        state.priority_passes.insert(PlayerId(1));

        // Simulate an action resetting priority
        reset_priority(&mut state);

        assert!(state.priority_passes.is_empty());
        assert_eq!(state.priority_player, PlayerId(0));
    }

    #[test]
    fn three_player_skips_eliminated_player() {
        let mut state = setup_three_player();
        // Eliminate P1
        state.players[1].is_eliminated = true;
        state.eliminated_players.push(PlayerId(1));
        let mut events = Vec::new();

        // P0 passes
        let result = handle_priority_pass(state.priority_player, &mut state, &mut events);

        // Should skip P1 and go to P2
        assert!(matches!(
            result,
            WaitingFor::Priority {
                player: PlayerId(2)
            }
        ));
    }

    #[test]
    fn three_player_two_living_all_pass_resolves() {
        let mut state = setup_three_player();
        // Eliminate P1
        state.players[1].is_eliminated = true;
        state.eliminated_players.push(PlayerId(1));
        let mut events = Vec::new();

        // P0 passes -> P2
        handle_priority_pass(state.priority_player, &mut state, &mut events);
        // P2 passes -> both living players passed
        let result = handle_priority_pass(state.priority_player, &mut state, &mut events);

        // Should advance phase (2 living players both passed)
        assert!(matches!(result, WaitingFor::Priority { .. }));
    }

    // --- 2HG team-based priority ---

    #[test]
    fn two_hg_priority_uses_team_apnap_order() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.turn_number = 1;
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.priority_passes.clear();
        let mut events = Vec::new();

        // CR 805.5b: one teammate's pass never passes for the team — P0 passes,
        // the active team retains priority, and the window moves to P1, who
        // still owes a decision (parking back on the passed P0 would leave
        // every single-seat consumer re-passing a recorded pass forever).
        let result = handle_priority_pass(PlayerId(0), &mut state, &mut events);
        assert!(matches!(
            result,
            WaitingFor::Priority {
                player: PlayerId(1)
            }
        ));
        assert_eq!(state.priority_player, PlayerId(1));
        assert!(state.priority_passes.contains(&PlayerId(0)));
        assert!(!state.priority_passes.contains(&PlayerId(1)));

        // P1 (teammate) passes — now the team passes to the opposing team's
        // representative in APNAP order.
        let result = handle_priority_pass(PlayerId(1), &mut state, &mut events);
        assert!(matches!(
            result,
            WaitingFor::Priority {
                player: PlayerId(2)
            }
        ));
        assert_eq!(state.priority_player, PlayerId(2));
    }

    #[test]
    fn two_hg_two_team_passes_advance_empty_stack() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.turn_number = 1;
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.priority_passes.clear();
        let mut events = Vec::new();

        // CR 805.5b: all four living players pass — active team (P0, P1), then
        // opposing team (P2, P3) — advancing the empty stack.
        handle_priority_pass(PlayerId(0), &mut state, &mut events);
        handle_priority_pass(PlayerId(1), &mut state, &mut events);
        handle_priority_pass(PlayerId(2), &mut state, &mut events);
        let result = handle_priority_pass(PlayerId(3), &mut state, &mut events);

        assert!(matches!(result, WaitingFor::Priority { .. }));
        assert!(state.priority_passes.is_empty());
    }

    #[test]
    fn two_hg_stale_teammate_pass_records_individually_and_stays_on_team() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.turn_number = 1;
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(1);
        state.priority_passes.clear();
        let mut events = Vec::new();

        // A stale teammate seat's pass records that individual — not the
        // representative — and the team retains priority on its rep.
        let result = handle_priority_pass(state.priority_player, &mut state, &mut events);

        assert_eq!(
            result,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        );
        assert!(state.priority_passes.contains(&PlayerId(1)));
        assert!(!state.priority_passes.contains(&PlayerId(0)));
    }

    // --- pass legality authority (CR 117.3d / CR 724.5 / CR 733.2c) ---

    /// T1. `pass_priority_legality` is the single expression of the reducer's two
    /// pass guards. Each arm is asserted separately so a delegation that drops
    /// one of them cannot pass on the strength of the other.
    #[test]
    fn pass_priority_legality_expresses_both_reducer_guards() {
        // (a) A fresh two-player state: P0 holds priority and is its own
        // authorized submitter, no divergence latch — the pass is legal.
        let state = setup();
        assert!(pass_priority_legality(&state, PlayerId(0)).is_ok());

        // (b) CR 724.5: `priority_player` no longer maps to the seat's
        // authorized submitter.
        let mut desynced = setup();
        desynced.priority_player = PlayerId(1);
        assert!(matches!(
            pass_priority_legality(&desynced, PlayerId(0)),
            Err(EngineError::NotYourPriority)
        ));

        // (c) CR 733.2c: a shortened shortcut obliges its owner to make
        // a different game choice; a bare pass can never discharge it.
        let mut latched = setup();
        latched.precast_shortcut_runtime.must_diverge = Some(PlayerId(0));
        let Err(EngineError::ActionNotAllowed(message)) =
            pass_priority_legality(&latched, PlayerId(0))
        else {
            panic!("a latched divergence obligation must reject a bare pass");
        };
        assert!(
            message.contains("shortened shortcut"),
            "the reducer's exact message must be preserved by the extraction, got {message:?}"
        );
    }

    /// T1c. CR 805.5a: on a shared-team window the guard admits every living
    /// teammate — the reducer records the acting member's pass individually —
    /// while still refusing the opposing team.
    #[test]
    fn pass_priority_legality_admits_teammates_on_a_parked_window() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        assert!(pass_priority_legality(&state, PlayerId(0)).is_ok());
        assert!(
            pass_priority_legality(&state, PlayerId(1)).is_ok(),
            "a teammate may pass on the team's parked window"
        );
        assert!(matches!(
            pass_priority_legality(&state, PlayerId(2)),
            Err(EngineError::NotYourPriority)
        ));

        // The holder itself still goes through the submitter-sync check: a
        // desynced priority_player rejects even on a shared window.
        let mut desynced = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        desynced.active_player = PlayerId(0);
        desynced.priority_player = PlayerId(2);
        desynced.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        assert!(matches!(
            pass_priority_legality(&desynced, PlayerId(0)),
            Err(EngineError::NotYourPriority)
        ));
    }

    /// T1b. `pass_priority_structurally_legal` is the authority PLUS the
    /// parked-continuation field gate — not an alias for
    /// `pass_priority_legality(..).is_ok()`.
    ///
    /// Each `false` case re-asserts that `pass_priority_legality` is still `Ok`
    /// in the same state. That paired positive is the non-vacuity partner: it
    /// proves the refusal came from the field gate and not from the authority,
    /// so collapsing the two functions into one goes red here.
    ///
    /// The gate is `Option::is_some` on the two fields, so it is deliberately
    /// variant-agnostic; the variants below are the cheapest constructible
    /// representatives. `DeferredLifeCostResume::ManaRoot` is one of the two
    /// fallible deferred-life roots that motivate the gate.
    #[test]
    fn pass_priority_structurally_legal_adds_the_parked_continuation_gate() {
        use crate::types::game_state::{
            DeferredLifeCostResume, ManaAbilityResume, PendingCostMoveResume,
        };

        let clean = setup();
        assert!(pass_priority_structurally_legal(&clean, PlayerId(0)));

        let mut deferred_life = setup();
        deferred_life.pending_deferred_life_cost_resume = Some(DeferredLifeCostResume::ManaRoot {
            player: PlayerId(0),
            resume: Box::new(ManaAbilityResume::Priority),
            remaining_life_payments: vec![],
            resume_at_resolution_depth: 0,
        });
        assert!(!pass_priority_structurally_legal(
            &deferred_life,
            PlayerId(0)
        ));
        assert!(
            pass_priority_legality(&deferred_life, PlayerId(0)).is_ok(),
            "the refusal must come from the field gate, not from the authority"
        );

        let mut cost_move = setup();
        cost_move.pending_cost_move_resume = Some(PendingCostMoveResume::LoyaltyActivation {
            player: PlayerId(0),
            pw_id: crate::types::identifiers::ObjectId(1),
            resolved: Box::new(ResolvedAbility::new(
                crate::types::ability::Effect::NoOp,
                vec![],
                crate::types::identifiers::ObjectId(1),
                PlayerId(0),
            )),
            ability_index: 0,
            paused_removal: None,
        });
        assert!(!pass_priority_structurally_legal(&cost_move, PlayerId(0)));
        assert!(
            pass_priority_legality(&cost_move, PlayerId(0)).is_ok(),
            "the refusal must come from the field gate, not from the authority"
        );
    }

    #[test]
    fn resolve_preserves_interactive_waiting_for() {
        use crate::game::zones::create_object;
        use crate::types::ability::{Effect, TargetFilter, TargetRef};
        use crate::types::zones::Zone;

        let mut state = setup();
        state.priority_passes.insert(PlayerId(0));
        state.priority_pass_count = 1;
        state.priority_player = PlayerId(1);

        // Create a triggered ability on the stack with RevealHand effect
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Deep-Cavern Bat".to_string(),
            Zone::Battlefield,
        );

        // Add a card to opponent's hand so RevealChoice is meaningful
        let hand_card = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Lightning Bolt".to_string(),
            Zone::Hand,
        );
        let _ = hand_card;

        let ability = ResolvedAbility::new(
            Effect::RevealHand {
                target: TargetFilter::Any,
                card_filter: TargetFilter::Any,
                count: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                choice_optional: false,
                reveal: true,
                cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
                choice_count: None,
            },
            vec![TargetRef::Player(PlayerId(1))],
            source_id,
            PlayerId(0),
        );

        state.stack.push_back(StackEntry {
            id: source_id,
            source_id,
            controller: PlayerId(0),
            kind: crate::types::game_state::StackEntryKind::TriggeredAbility {
                source_id,
                ability: Box::new(ability),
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

        let mut events = Vec::new();
        let result = handle_priority_pass(state.priority_player, &mut state, &mut events);

        // RevealHand should set RevealChoice, and priority pass should preserve it
        assert!(
            matches!(result, WaitingFor::RevealChoice { .. }),
            "Expected RevealChoice, got {:?}",
            result
        );
    }

    fn spell_entry(id: u64, controller: PlayerId, card_id: CardId) -> StackEntry {
        StackEntry {
            id: ObjectId(id),
            source_id: ObjectId(id),
            controller,
            kind: crate::types::game_state::StackEntryKind::Spell {
                card_id,
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        }
    }

    /// A triggered ability whose latched source card is `card_id`.
    fn trigger_entry(id: u64, controller: PlayerId, card_id: CardId) -> StackEntry {
        let source_id = ObjectId(id);
        let mut ability = ResolvedAbility::new(
            crate::types::ability::Effect::NoOp,
            vec![],
            source_id,
            controller,
        );
        ability.set_test_trigger_source_recursive(2, card_id);
        StackEntry {
            id: source_id,
            source_id,
            controller,
            kind: crate::types::game_state::StackEntryKind::TriggeredAbility {
                source_id,
                ability: Box::new(ability),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        }
    }

    fn yield_all_copies(state: &mut GameState, card_id: CardId) {
        state.add_priority_yield(
            PlayerId(0),
            crate::types::game_state::YieldTarget::AllCopies {
                card_id,
                trigger_description: None,
            },
        );
    }

    #[test]
    fn standing_pass_is_withheld_under_full_control() {
        let mut state = setup();
        state
            .priority_passing_modes
            .insert(PlayerId(0), PriorityPassingMode::FullControl);
        let own_top = spell_entry(1, PlayerId(0), CardId(1));

        assert_eq!(
            standing_priority_pass(&state, PlayerId(0), Some(&own_top)),
            StandingPriorityPass::Withheld
        );
        assert_eq!(
            standing_priority_pass(&state, PlayerId(0), None),
            StandingPriorityPass::Withheld
        );
    }

    #[test]
    fn standing_pass_is_granted_for_an_own_object_or_a_yielded_trigger() {
        let mut state = setup();
        let own_top = spell_entry(1, PlayerId(0), CardId(1));
        assert_eq!(
            standing_priority_pass(&state, PlayerId(0), Some(&own_top)),
            StandingPriorityPass::Granted
        );

        let yielded_top = trigger_entry(2, PlayerId(1), CardId(77));
        yield_all_copies(&mut state, CardId(77));
        assert_eq!(
            standing_priority_pass(&state, PlayerId(0), Some(&yielded_top)),
            StandingPriorityPass::Granted
        );
    }

    #[test]
    fn standing_pass_is_undecided_without_a_standing_rung() {
        let mut state = setup();
        let opponent_top = trigger_entry(1, PlayerId(1), CardId(77));
        assert_eq!(
            standing_priority_pass(&state, PlayerId(0), Some(&opponent_top)),
            StandingPriorityPass::Undecided
        );
        assert_eq!(
            standing_priority_pass(&state, PlayerId(0), None),
            StandingPriorityPass::Undecided
        );

        // Reach guard: P1 controls this trigger, so only the yield rung can
        // grant it, and the stored yield does.
        yield_all_copies(&mut state, CardId(77));
        assert_eq!(
            standing_priority_pass(&state, PlayerId(0), Some(&opponent_top)),
            StandingPriorityPass::Granted
        );
        // Yields match only triggered abilities (`GameState::is_priority_yielded`),
        // so the same stored yield does not cover a spell from that card.
        let opponent_spell = spell_entry(2, PlayerId(1), CardId(77));
        assert_eq!(
            standing_priority_pass(&state, PlayerId(0), Some(&opponent_spell)),
            StandingPriorityPass::Undecided
        );
    }

    mod removable_mana_source {
        use super::*;
        use crate::game::ability_utils::build_resolved_from_def;
        use crate::game::scenario::GameScenario;
        use crate::types::ability::{
            BounceSelection, ControllerRef, Effect, PlayerFilter, TypedFilter,
        };
        use crate::types::game_state::StackEntryKind;
        use crate::types::mana::ManaColor;
        use crate::types::zones::{EtbTapState, Zone};

        const TRIGGER_SOURCE: ObjectId = ObjectId(900);

        /// P0 controls an untapped Forest (a mana source P0 can activate now)
        /// and P1 controls a Forest of its own.
        fn board() -> (GameState, ObjectId, ObjectId) {
            let mut scenario = GameScenario::new();
            let forest = scenario.add_basic_land(PlayerId(0), ManaColor::Green);
            let opponent_forest = scenario.add_basic_land(PlayerId(1), ManaColor::Green);
            (scenario.build().state().clone(), forest, opponent_forest)
        }

        fn your_lands() -> TargetFilter {
            TargetFilter::Typed(TypedFilter::land().controller(ControllerRef::You))
        }

        fn top(controller: PlayerId, source: ObjectId, ability: ResolvedAbility) -> StackEntry {
            StackEntry {
                id: ObjectId(901),
                source_id: source,
                controller,
                kind: StackEntryKind::TriggeredAbility {
                    source_id: source,
                    ability: Box::new(ability),
                    condition: None,
                    trigger_event: None,
                    description: None,
                    source_name: String::new(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            }
        }

        fn activated_top(
            controller: PlayerId,
            source: ObjectId,
            ability: ResolvedAbility,
        ) -> StackEntry {
            StackEntry {
                id: ObjectId(901),
                source_id: source,
                controller,
                kind: StackEntryKind::ActivatedAbility {
                    source_id: source,
                    ability: Box::new(ability),
                },
            }
        }

        fn with_trigger_event(mut entry: StackEntry, event: GameEvent) -> StackEntry {
            if let StackEntryKind::TriggeredAbility { trigger_event, .. } = &mut entry.kind {
                *trigger_event = Some(event);
            }
            entry
        }

        fn own_top(effect: Effect, targets: Vec<TargetRef>) -> StackEntry {
            top(
                PlayerId(0),
                TRIGGER_SOURCE,
                ResolvedAbility::new(effect, targets, TRIGGER_SOURCE, PlayerId(0)),
            )
        }

        fn verdict(state: &GameState, top: &StackEntry) -> StandingPriorityPass {
            standing_priority_pass(state, PlayerId(0), Some(top))
        }

        /// Guildless Commons / karoo class: "return a land you control to its
        /// owner's hand", chosen as the trigger resolves.
        fn return_a_land_you_control() -> Effect {
            Effect::Bounce {
                target: your_lands(),
                destination: None,
                selection: BounceSelection::AtResolution,
            }
        }

        #[test]
        fn own_resolution_time_bounce_of_your_land_holds_while_the_land_can_tap() {
            let (mut state, forest, _) = board();
            let bounce = own_top(return_a_land_you_control(), vec![]);
            assert_eq!(verdict(&state, &bounce), StandingPriorityPass::Held);

            // Reach guard: the predicate consults activatability — with the
            // Forest tapped there is no mana left to lose, so the pass stands.
            state.objects.get_mut(&forest).unwrap().tapped = true;
            assert_eq!(verdict(&state, &bounce), StandingPriorityPass::Granted);
        }

        #[test]
        fn opponent_resolution_time_bounce_stays_undecided() {
            let (state, _, _) = board();
            let bounce = top(
                PlayerId(1),
                TRIGGER_SOURCE,
                ResolvedAbility::new(
                    return_a_land_you_control(),
                    vec![],
                    TRIGGER_SOURCE,
                    PlayerId(1),
                ),
            );
            assert_eq!(verdict(&state, &bounce), StandingPriorityPass::Undecided);
        }

        /// Basalt Monolith, verbatim.
        const BASALT_MONOLITH: &str = "This artifact doesn't untap during your untap step.\n{T}: Add {C}{C}{C}.\n{3}: Untap this artifact.";
        /// Hardbristle Bandit, verbatim.
        const HARDBRISTLE_BANDIT: &str = "{T}: Add one mana of any color.\nWhenever you commit a crime, untap this creature. This ability triggers only once each turn. (Targeting opponents, anything they control, and/or cards in their graveyards is a crime.)";

        /// An untapped Basalt Monolith for each player, and P0's untapped
        /// Hardbristle Bandit.
        fn printed_untaps() -> (GameState, ObjectId, ObjectId, ObjectId) {
            let mut scenario = GameScenario::new();
            let monolith = scenario
                .add_artifact_from_oracle(PlayerId(0), "Basalt Monolith", BASALT_MONOLITH)
                .id();
            let opponent_monolith = scenario
                .add_artifact_from_oracle(PlayerId(1), "Basalt Monolith", BASALT_MONOLITH)
                .id();
            let bandit = scenario
                .add_creature_from_oracle(
                    PlayerId(0),
                    "Hardbristle Bandit",
                    1,
                    1,
                    HARDBRISTLE_BANDIT,
                )
                .id();
            let state = scenario.build().state().clone();
            (state, monolith, opponent_monolith, bandit)
        }

        /// Monolith's printed "{3}: Untap this artifact.", activated by its
        /// controller.
        fn monolith_untap(state: &GameState, monolith: ObjectId) -> StackEntry {
            let source = &state.objects[&monolith];
            let untap = source
                .abilities
                .iter()
                .find(|ability| matches!(&*ability.effect, Effect::SetTapState { .. }))
                .expect("Monolith's printed untap");
            activated_top(
                source.controller,
                monolith,
                build_resolved_from_def(untap, monolith, source.controller),
            )
        }

        /// The Bandit's printed "Whenever you commit a crime, untap this
        /// creature.", triggered.
        fn bandit_untap(state: &GameState, bandit: ObjectId) -> StackEntry {
            let source = &state.objects[&bandit];
            let untap = source
                .trigger_definitions
                .iter_all()
                .find_map(|entry| entry.definition.execute.as_deref())
                .expect("the Bandit's printed trigger");
            top(
                source.controller,
                bandit,
                build_resolved_from_def(untap, bandit, source.controller),
            )
        }

        /// CR 701.26b: the untap does nothing to a permanent that is already
        /// untapped, so the window is held until it has been tapped.
        #[test]
        fn own_activated_untap_holds_only_while_its_object_can_tap_for_mana() {
            let (mut state, monolith, _, _) = printed_untaps();
            let untap = monolith_untap(&state, monolith);
            state.stack.push_back(untap.clone());
            assert_eq!(verdict(&state, &untap), StandingPriorityPass::Held);

            state.objects.get_mut(&monolith).unwrap().tapped = true;
            assert_eq!(verdict(&state, &untap), StandingPriorityPass::Granted);
        }

        #[test]
        fn opponent_activated_untap_stays_undecided() {
            let (mut state, _, opponent_monolith, _) = printed_untaps();
            let untap = monolith_untap(&state, opponent_monolith);
            state.stack.push_back(untap.clone());
            assert_eq!(verdict(&state, &untap), StandingPriorityPass::Undecided);
        }

        #[test]
        fn full_control_outranks_the_untap_hold() {
            let (mut state, monolith, _, _) = printed_untaps();
            state
                .priority_passing_modes
                .insert(PlayerId(0), PriorityPassingMode::FullControl);
            let untap = monolith_untap(&state, monolith);
            state.stack.push_back(untap.clone());
            assert_eq!(verdict(&state, &untap), StandingPriorityPass::Withheld);
        }

        /// CR 603.2 + CR 603.3: a triggered ability goes on the stack with no
        /// player act, so the Bandit's untap of itself keeps the pass while
        /// the Bandit can tap for mana, as Monolith's activated one would not.
        #[test]
        fn own_triggered_untap_keeps_the_pass_while_its_object_can_tap_for_mana() {
            let (state, monolith, _, bandit) = printed_untaps();
            let mut activated_state = state.clone();
            let activated = monolith_untap(&activated_state, monolith);
            activated_state.stack.push_back(activated.clone());
            assert_eq!(
                verdict(&activated_state, &activated),
                StandingPriorityPass::Held
            );

            assert!(
                mana_sources::untap_would_repeat_mana(&state.objects[&bandit], PlayerId(0)),
                "reach: the Bandit could tap for mana again"
            );
            let mut triggered_state = state;
            let triggered = bandit_untap(&triggered_state, bandit);
            triggered_state.stack.push_back(triggered.clone());
            assert_eq!(
                verdict(&triggered_state, &triggered),
                StandingPriorityPass::Granted
            );
        }

        /// The classifier keeps the own-object pass for instructions that move
        /// nothing off the battlefield, even with an activatable land in play.
        #[test]
        fn own_non_departure_instructions_keep_the_pass() {
            let (state, _, _) = board();
            // Reach guard: this board does hold for a departure instruction.
            assert_eq!(
                verdict(&state, &own_top(return_a_land_you_control(), vec![])),
                StandingPriorityPass::Held
            );
            // Amulet of Vigor: "untap it".
            let untap = own_top(
                Effect::SetTapState {
                    target: TargetFilter::TriggeringSource,
                    scope: crate::types::ability::EffectScope::Single,
                    state: crate::types::ability::TapStateChange::Untap,
                },
                vec![],
            );
            assert_eq!(verdict(&state, &untap), StandingPriorityPass::Granted);

            // Patron of the Moon: lands from hand onto the battlefield.
            let put_lands = own_top(
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: Some(Zone::Hand),
                    destination: Zone::Battlefield,
                    target: TargetFilter::Typed(TypedFilter::land()),
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: EtbTapState::Tapped,
                    enters_attacking: false,
                    up_to: true,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
                vec![],
            );
            assert_eq!(verdict(&state, &put_lands), StandingPriorityPass::Granted);

            // A search's "put that card into your hand": no origin, an `Any`
            // operand naming the found card.
            let found_card_to_hand = own_top(
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: Zone::Hand,
                    target: TargetFilter::Any,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
                vec![],
            );
            assert_eq!(
                verdict(&state, &found_card_to_hand),
                StandingPriorityPass::Granted
            );
        }

        /// Coral Atoll class: the land's own trigger sacrifices it.
        #[test]
        fn own_self_sacrifice_of_the_mana_land_holds() {
            let (state, forest, _) = board();
            let sacrifice_self = top(
                PlayerId(0),
                forest,
                ResolvedAbility::new(
                    Effect::Sacrifice {
                        target: TargetFilter::SelfRef,
                        count: crate::types::ability::QuantityExpr::Fixed { value: 1 }.into(),
                        min_count: 0,
                    },
                    vec![],
                    forest,
                    PlayerId(0),
                ),
            );
            assert_eq!(verdict(&state, &sacrifice_self), StandingPriorityPass::Held);
        }

        /// CR 608.2k: "sacrifice that permanent" names the triggering event's
        /// object, which the trigger's stack entry carries.
        #[test]
        fn own_event_reference_departure_holds_only_for_the_named_mana_source() {
            let (mut state, forest, opponent_forest) = board();
            let sacrifice_that = |object_id| {
                with_trigger_event(
                    own_top(
                        Effect::Sacrifice {
                            target: TargetFilter::TriggeringSource,
                            count: crate::types::ability::QuantityExpr::Fixed { value: 1 }.into(),
                            min_count: 0,
                        },
                        vec![],
                    ),
                    GameEvent::PermanentUntapped { object_id },
                )
            };
            assert_eq!(
                verdict(&state, &sacrifice_that(forest)),
                StandingPriorityPass::Held
            );
            assert_eq!(
                verdict(&state, &sacrifice_that(opponent_forest)),
                StandingPriorityPass::Granted
            );
            state.objects.get_mut(&forest).unwrap().tapped = true;
            assert_eq!(
                verdict(&state, &sacrifice_that(forest)),
                StandingPriorityPass::Granted
            );
        }

        /// CR 608.2k: a filter axis relative to the triggering event ("lands
        /// that player controls") is read in the resolver's frame.
        #[test]
        fn own_event_relative_mass_destruction_holds_only_for_that_player() {
            let (state, _, _) = board();
            let destroy_that_players_lands = |player_id| {
                with_trigger_event(
                    own_top(
                        Effect::DestroyAll {
                            target: TargetFilter::Typed(
                                TypedFilter::land().controller(ControllerRef::TriggeringPlayer),
                            ),
                            cant_regenerate: false,
                        },
                        vec![],
                    ),
                    GameEvent::CardsDrawn {
                        player_id,
                        count: 1,
                        hand_slot: None,
                    },
                )
            };
            assert_eq!(
                verdict(&state, &destroy_that_players_lands(PlayerId(0))),
                StandingPriorityPass::Held
            );
            assert_eq!(
                verdict(&state, &destroy_that_players_lands(PlayerId(1))),
                StandingPriorityPass::Granted
            );
        }

        /// CR 608.2c: "target land's controller sacrifices it" names the target
        /// the first instruction declared; on the stack only the chain root
        /// carries it.
        #[test]
        fn own_parent_target_departure_holds_only_for_the_declared_land() {
            let (state, forest, opponent_forest) = board();
            let sacrifice_it = |target| {
                let mut ability = ResolvedAbility::new(
                    Effect::TargetOnly {
                        target: TargetFilter::Typed(TypedFilter::land()),
                    },
                    vec![TargetRef::Object(target)],
                    TRIGGER_SOURCE,
                    PlayerId(0),
                );
                ability.sub_ability = Some(Box::new(ResolvedAbility::new(
                    Effect::Sacrifice {
                        target: TargetFilter::ParentTarget,
                        count: crate::types::ability::QuantityExpr::Fixed { value: 1 }.into(),
                        min_count: 0,
                    },
                    vec![],
                    TRIGGER_SOURCE,
                    PlayerId(0),
                )));
                top(PlayerId(0), TRIGGER_SOURCE, ability)
            };
            assert_eq!(
                verdict(&state, &sacrifice_it(forest)),
                StandingPriorityPass::Held
            );
            assert_eq!(
                verdict(&state, &sacrifice_it(opponent_forest)),
                StandingPriorityPass::Granted
            );
        }

        /// "Tap target land. Return it to its owner's hand." — a `Bounce` of the
        /// parent target reads the declared land, not its filter.
        #[test]
        fn own_parent_target_bounce_holds_only_for_the_declared_land() {
            let (state, forest, opponent_forest) = board();
            let tap_then_return_it = |target| {
                let mut ability = ResolvedAbility::new(
                    Effect::TargetOnly {
                        target: TargetFilter::Typed(TypedFilter::land()),
                    },
                    vec![TargetRef::Object(target)],
                    TRIGGER_SOURCE,
                    PlayerId(0),
                );
                ability.sub_ability = Some(Box::new(ResolvedAbility::new(
                    Effect::Bounce {
                        target: TargetFilter::ParentTarget,
                        destination: None,
                        selection: BounceSelection::Targeted,
                    },
                    vec![],
                    TRIGGER_SOURCE,
                    PlayerId(0),
                )));
                top(PlayerId(0), TRIGGER_SOURCE, ability)
            };
            assert_eq!(
                verdict(&state, &tap_then_return_it(forest)),
                StandingPriorityPass::Held
            );
            assert_eq!(
                verdict(&state, &tap_then_return_it(opponent_forest)),
                StandingPriorityPass::Granted
            );
        }

        /// A target declared after the departing instruction is not what its
        /// "it" names, and with nothing declared above it "it" is an object the
        /// chain produces as it resolves ("look at the top card ... put it into
        /// your hand"), so it falls back to neither the event nor the source.
        #[test]
        fn undeclared_parent_target_reaches_nothing() {
            let (state, forest, _) = board();
            let sacrifice_it_otherwise_destroy = |source, later_target| {
                let mut ability = ResolvedAbility::new(
                    Effect::Sacrifice {
                        target: TargetFilter::ParentTarget,
                        count: crate::types::ability::QuantityExpr::Fixed { value: 1 }.into(),
                        min_count: 0,
                    },
                    vec![],
                    source,
                    PlayerId(0),
                );
                ability.else_ability = Some(Box::new(ResolvedAbility::new(
                    Effect::TargetOnly {
                        target: TargetFilter::Typed(TypedFilter::land()),
                    },
                    vec![TargetRef::Object(later_target)],
                    source,
                    PlayerId(0),
                )));
                top(PlayerId(0), source, ability)
            };
            // The else branch targets P0's Forest; the root "it" does not read it.
            assert_eq!(
                verdict(
                    &state,
                    &sacrifice_it_otherwise_destroy(TRIGGER_SOURCE, forest)
                ),
                StandingPriorityPass::Granted
            );
            // The Forest's own trigger, nothing declared: no source fallback.
            let found_it_to_hand = with_trigger_event(
                top(
                    PlayerId(0),
                    forest,
                    ResolvedAbility::new(
                        Effect::Bounce {
                            target: TargetFilter::ParentTarget,
                            destination: None,
                            selection: BounceSelection::Targeted,
                        },
                        vec![],
                        forest,
                        PlayerId(0),
                    ),
                ),
                GameEvent::PermanentUntapped { object_id: forest },
            );
            assert_eq!(
                verdict(&state, &found_it_to_hand),
                StandingPriorityPass::Granted
            );
            // Reach guard: the same board holds once a target is declared above.
            assert_eq!(
                verdict(&state, &own_top(return_a_land_you_control(), vec![])),
                StandingPriorityPass::Held
            );
        }

        /// CR 608.2c: "put the rest on the bottom" moves the cards this chain
        /// reveals, not whatever an earlier resolution last published.
        #[test]
        fn chain_published_referents_do_not_read_an_earlier_resolution() {
            let (mut state, forest, _) = board();
            let rest_on_bottom = own_top(
                Effect::ChangeZoneAll {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    origin: None,
                    destination: Zone::Library,
                    target: TargetFilter::TrackedSet {
                        id: TrackedSetId(0),
                    },
                    enters_under: None,
                    enter_tapped: EtbTapState::Unspecified,
                    enters_attacking: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    library_position: None,
                    library_shuffle: crate::types::ability::LibraryShuffleMode::default(),
                    random_order: false,
                    host_restriction: None,
                },
                vec![],
            );
            assert_eq!(
                verdict(&state, &rest_on_bottom),
                StandingPriorityPass::Granted
            );
            // An earlier resolution published a set holding the Forest.
            crate::game::effects::publish_tracked_set(&mut state, vec![forest]);
            state.chain_tracked_set_id = None;
            assert_eq!(
                verdict(&state, &rest_on_bottom),
                StandingPriorityPass::Granted
            );
            // Reach guard: a concrete set published before this object holds.
            let concrete = crate::game::targeting::latest_tracked_set_id(&state)
                .expect("the set was published");
            let sacrifice_those = own_top(
                Effect::Sacrifice {
                    target: TargetFilter::TrackedSet { id: concrete },
                    count: crate::types::ability::QuantityExpr::Fixed { value: 1 }.into(),
                    min_count: 0,
                },
                vec![],
            );
            assert_eq!(
                verdict(&state, &sacrifice_those),
                StandingPriorityPass::Held
            );
        }

        /// Armageddon class: an own mass destruction of lands.
        #[test]
        fn own_mass_destruction_of_lands_holds() {
            let (state, _, _) = board();
            let armageddon = own_top(
                Effect::DestroyAll {
                    target: TargetFilter::Typed(TypedFilter::land()),
                    cant_regenerate: false,
                },
                vec![],
            );
            assert_eq!(verdict(&state, &armageddon), StandingPriorityPass::Held);
        }

        /// An announced target slot moves only what was chosen for it.
        #[test]
        fn own_targeted_destruction_holds_only_for_the_chosen_land() {
            let (state, forest, opponent_forest) = board();
            let destroy = |targets| {
                own_top(
                    Effect::Destroy {
                        target: TargetFilter::Typed(TypedFilter::land()),
                        cant_regenerate: false,
                    },
                    targets,
                )
            };
            assert_eq!(
                verdict(&state, &destroy(vec![TargetRef::Object(forest)])),
                StandingPriorityPass::Held
            );
            assert_eq!(
                verdict(&state, &destroy(vec![TargetRef::Object(opponent_forest)])),
                StandingPriorityPass::Granted
            );
            // "Up to one target land" with no target chosen moves nothing.
            let mut up_to_one = destroy(vec![]);
            up_to_one.ability_mut().unwrap().optional_targeting = true;
            // Reach guard: the board is prepared, so the verdict comes from
            // the empty announced slot, not from a refused resolution.
            assert!(resolution_board(&state, &up_to_one, up_to_one.ability().unwrap()).is_some());
            assert_eq!(verdict(&state, &up_to_one), StandingPriorityPass::Granted);
        }

        /// CR 109.5: a `player_scope` sacrifice applies with each scoped player as
        /// its controller, so "you control" names the scoped player's lands.
        #[test]
        fn player_scoped_sacrifice_holds_only_when_you_are_in_scope() {
            let (state, _, _) = board();
            let scoped_sacrifice = |scope| {
                let mut ability = ResolvedAbility::new(
                    Effect::Sacrifice {
                        target: your_lands(),
                        count: crate::types::ability::QuantityExpr::Fixed { value: 1 }.into(),
                        min_count: 0,
                    },
                    vec![],
                    TRIGGER_SOURCE,
                    PlayerId(0),
                );
                ability.player_scope = Some(scope);
                top(PlayerId(0), TRIGGER_SOURCE, ability)
            };
            // Liliana's Triumph shape: "each opponent sacrifices".
            assert_eq!(
                verdict(&state, &scoped_sacrifice(PlayerFilter::Opponent)),
                StandingPriorityPass::Granted
            );
            // "Each player sacrifices".
            assert_eq!(
                verdict(&state, &scoped_sacrifice(PlayerFilter::All)),
                StandingPriorityPass::Held
            );
        }
    }
}
