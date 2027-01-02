use crate::game::object_reads::Reader;
use std::collections::{HashSet, VecDeque};

use crate::game::filter::{matches_target_filter_including_phased_out, FilterContext};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::replacement::{self, ReplacementResult};
use crate::types::ability::{
    ControlWindow, DelayedTriggerCondition, Duration, EffectKind, GameRestriction,
    NextTurnExpiryBoundary, ReplacementDefinition, RestrictionExpiry, TargetFilter, TurnGate,
    WheneverEventExpiry,
};
use crate::types::counter::CounterType;
use crate::types::events::GameEvent;
use crate::types::format::GameFormat;
use crate::types::game_state::{
    AutoPassMode, EmptyPoolLifeLossCause, ExtraPhase, ExtraTurn, GameState, InsertedPhaseResume,
    PendingBatchZoneChangeCause, PendingCleanupDiscards, PendingCounterAddition,
    PendingEffectResolved, PendingEmptyPoolLifeLoss, PersistedRestoreError, StagedMemberOperation,
    StepEntryResume, TurnBoundary, UntapStepProgress, WaitingFor,
};
use crate::types::identifiers::{ExtraPhaseId, ExtraTurnId, ObjectId};
use crate::types::phase::{Phase, PhaseGroup, TurnSegment};
use crate::types::player::PlayerId;
use crate::types::proposed_event::{CounterCause, ProposedEvent};
use crate::types::statics::{HandSizeModification, StaticMode, StaticModeKind};

use super::combat;
use super::combat_damage;
use super::day_night;
use super::derived_views::PassDestination;
use super::functioning_abilities::static_kind_present;
use super::priority;
use super::turn_control;

const PHASE_ORDER: [Phase; 12] = [
    Phase::Untap,
    Phase::Upkeep,
    Phase::Draw,
    Phase::PreCombatMain,
    Phase::BeginCombat,
    Phase::DeclareAttackers,
    Phase::DeclareBlockers,
    Phase::CombatDamage,
    Phase::EndCombat,
    Phase::PostCombatMain,
    Phase::End,
    Phase::Cleanup,
];

pub fn next_phase(phase: Phase) -> Phase {
    let idx = PHASE_ORDER.iter().position(|&p| p == phase).unwrap();
    PHASE_ORDER[(idx + 1) % PHASE_ORDER.len()]
}

/// CR 500.1–500.4: The final step of the phase that contains `phase`
/// (`PhaseGroup::last_step`). Anchors an inserted whole phase "after this
/// phase" (CR 500.8): the insert lands after the containing phase's last step,
/// and the turn resumes at that phase's natural successor
/// (`next_phase(last_step_of_phase(this_phase))`). The last step of one of the
/// turn's own phases, for [`final_step_of_phase_in_progress`].
fn last_step_of_phase(phase: Phase) -> Phase {
    phase.group().last_step()
}

/// CR 500.8 + CR 500.9 + CR 500.10: the last step of the phase in progress,
/// which "after this phase" anchors at. The innermost added unit that is a
/// phase decides it: a whole added phase ends with its segment's final step,
/// and a phase created to hold one step ends with that step, because its
/// other steps are skipped (CR 500.11). A step added to a phase is part of
/// that phase (CR 500.9), so it is passed over. With no added phase open, the
/// phase in progress is the turn's own phase that holds the step the outermost
/// added step was added after, or, with no added step open either, the one
/// that holds the current step.
pub(crate) fn final_step_of_phase_in_progress(state: &GameState) -> Phase {
    final_step_of_phase_holding(state, state.phase)
}

/// [`final_step_of_phase_in_progress`] with `step` as the current step.
fn final_step_of_phase_holding(state: &GameState, step: Phase) -> Phase {
    state
        .extra_phase_resume
        .iter()
        .rev()
        .find_map(|unit| match unit.segment {
            TurnSegment::Step(_) => None,
            segment @ (TurnSegment::Phase(_) | TurnSegment::CreatedPhase(_)) => {
                Some(segment.final_step())
            }
        })
        .unwrap_or_else(|| {
            last_step_of_phase(
                state
                    .extra_phase_resume
                    .first()
                    .map_or(step, |unit| unit.anchor),
            )
        })
}

/// CR 500.8 + CR 505.1a + CR 505.1b: whether the first phase of `group` this
/// turn has already ended ("after the first combat phase this turn"; "after
/// the second main phase this turn", the first postcombat main phase). Counts
/// the phases of `group` that have begun from the step each begins with; the
/// phase in progress, if it is of `group`, has not ended. A combat phase
/// always begins with its beginning of combat step (CR 506.1; CR 508.8 skips
/// only later steps) and a main phase is its own step (CR 505.2), so for these
/// groups the tally counts phases exactly. A skipped phase never began
/// (CR 500.11).
pub(crate) fn first_phase_of_turn_has_ended(state: &GameState, group: PhaseGroup) -> bool {
    let first_step = match group {
        PhaseGroup::PrecombatMain => Phase::PreCombatMain,
        PhaseGroup::Combat => Phase::BeginCombat,
        PhaseGroup::PostcombatMain => Phase::PostCombatMain,
        // CR 500.9 + CR 500.10: a beginning or ending phase can be created
        // around one added step, or gain an added step, so a count of one of
        // its steps does not count these phases. No text names them; fail
        // closed: treated as ended, so nothing is added.
        PhaseGroup::Beginning | PhaseGroup::Ending => return true,
    };
    let in_progress = u32::from(state.phase.group() == group);
    state.steps_started_this_turn.count(first_step) > in_progress
}

/// CR 500.8 + CR 500.9 + CR 500.10: the successor of the step `leaving`.
/// A step or phase queued after the step that just ended runs next, entered at
/// its segment's first step: a queued step before a queued phase, each kind
/// newest first. Every taken entry records its unit, together with the entry's
/// identity (`ExtraPhase::id`); when the final step of the unit's segment
/// ends, the turn continues as though the unit's anchor had just ended, so an
/// insert queued for that same anchor runs next and nested units unwind LIFO.
/// Otherwise the natural successor follows. An entry anchored at step X is
/// therefore taken when the next step labelled X ends, including the final
/// step of an enclosing unit (CR 505.1a: every added main phase is a
/// postcombat main phase). Returns the taken entry (for its attacker
/// restriction) and the step to enter.
fn take_scheduled_successor(
    state: &mut GameState,
    successor: ScheduledSuccessor,
) -> (Option<ExtraPhase>, Phase) {
    let unwound = match successor {
        ScheduledSuccessor::Insert { unwound, .. }
        | ScheduledSuccessor::Natural { unwound, .. } => unwound,
    };
    let depth = state.extra_phase_resume.len() - unwound;
    super::effects::edit_extra_phase_resume(state, |resume| resume.truncate(depth));
    match successor {
        ScheduledSuccessor::Natural { next, .. } => (None, next),
        ScheduledSuccessor::Insert { index, .. } => {
            let ep = state.extra_phases.remove(index);
            super::effects::edit_extra_phase_resume(state, |resume| {
                resume.push(InsertedPhaseResume {
                    anchor: ep.anchor,
                    segment: ep.segment,
                    entry: ep.id,
                });
            });
            let next = ep.segment.first_step();
            (Some(ep), next)
        }
    }
}

/// CR 500.8 + CR 500.9 + CR 500.10: whether the step in progress belongs to a
/// phase or step an effect added to the turn. [`take_scheduled_successor`]
/// records an added unit when it is taken and drops the record when the unit's
/// final step ends, and the turn boundary (`start_next_turn`) clears every
/// record, so none is open at a step of the turn's own phases.
fn in_added_unit(state: &GameState) -> bool {
    !state.extra_phase_resume.is_empty()
}

/// The successor of the step `leaving`, read without committing it (see
/// [`take_scheduled_successor`], which commits it).
#[derive(Clone, Copy)]
enum ScheduledSuccessor {
    /// Take `extra_phases[index]` after `unwound` finished inserted units end.
    Insert { unwound: usize, index: usize },
    /// No entry is due: `unwound` finished inserted units end and the natural
    /// successor `next` follows.
    Natural { unwound: usize, next: Phase },
}

impl ScheduledSuccessor {
    fn plan(state: &GameState, leaving: Phase) -> Self {
        let mut ended = leaving;
        let mut units = state.extra_phase_resume.iter().rev();
        let mut unwound = 0;
        loop {
            // CR 500.9 + CR 500.8: a step added after `ended` is part of the
            // phase in progress, and a phase added after that phase comes
            // after all of its steps, so a queued step is taken before a
            // queued phase. Within each kind the most recently created occurs
            // first.
            let queued_step = state.extra_phases.iter().rposition(|ep| {
                ep.anchor == ended
                    && match ep.segment {
                        TurnSegment::Step(_) => true,
                        TurnSegment::Phase(_) | TurnSegment::CreatedPhase(_) => false,
                    }
            });
            if let Some(index) =
                queued_step.or_else(|| state.extra_phases.iter().rposition(|ep| ep.anchor == ended))
            {
                return Self::Insert { unwound, index };
            }
            match units.next() {
                Some(unit) if unit.segment.final_step() == ended => {
                    ended = unit.anchor;
                    unwound += 1;
                }
                _ => {
                    return Self::Natural {
                        unwound,
                        next: next_phase(ended),
                    }
                }
            }
        }
    }

    /// CR 500.1 + CR 500.8 + CR 512.1: the turn ends when its ending phase
    /// ends, or when a unit inserted after it ends. `next_phase` maps only
    /// `Cleanup` to `Untap`, so a natural successor of `Untap` means the
    /// effective ended step is a cleanup step; a taken entry that begins with
    /// `Untap` (an added beginning phase, or a phase created to hold only an
    /// untap step) is part of this turn.
    fn ends_turn(self) -> bool {
        matches!(
            self,
            Self::Natural {
                next: Phase::Untap,
                ..
            }
        )
    }
}

/// CR 510.4: after first-strike damage the next damage step is still owed.
pub(super) fn regular_damage_pending(state: &GameState) -> bool {
    matches!(state.phase, Phase::CombatDamage)
        && state
            .combat
            .as_ref()
            .is_some_and(|c| !c.regular_damage_done)
}

/// CR 117.4: classify the next scheduled boundary, without performing a choice.
pub(super) fn projected_pass_step(state: &GameState) -> PassDestination {
    if regular_damage_pending(state) || state.phase == Phase::Cleanup {
        // CR 514.3a: priority in cleanup is followed by another cleanup.
        return PassDestination::Step(state.phase);
    }
    let mut leaving = state.phase;
    loop {
        let successor = ScheduledSuccessor::plan(state, leaving);
        if successor.ends_turn() {
            return PassDestination::NextTurn;
        }
        let (next, added) = match successor {
            ScheduledSuccessor::Insert { index, .. } => {
                (state.extra_phases[index].segment.first_step(), true)
            }
            ScheduledSuccessor::Natural { next, unwound } => {
                (next, unwound < state.extra_phase_resume.len())
            }
        };
        if leaving == Phase::EndCombat && state.combat.is_some() && (added || next.is_combat()) {
            // The next combat unit observes the board *after* this one ends.
            return projected_replaced_step(state);
        }
        let combat_skip = combat_step_skipped(state, next);
        if !combat_skip && replacement::begin_phase_has_replacement(state, next) {
            return projected_replaced_step(state);
        }
        if combat_skip
            || step_skip_in_unit(state, next, added).is_some()
            || (next == Phase::Draw && super::horde::is_horde_turn(state))
        {
            // An inserted or interrupted unit can change the resume stack.
            // Only that exceptional case needs to consume the schedule.
            if !state.extra_phases.is_empty() || !state.extra_phase_resume.is_empty() {
                return projected_replaced_step(state);
            }
            leaving = next;
            continue;
        }
        if next == Phase::Cleanup {
            if added || !state.extra_phases.is_empty() || !state.extra_phase_resume.is_empty() {
                return projected_replaced_step(state);
            }
            return cleanup_pass_destination(state);
        }
        return PassDestination::Step(next);
    }
}

fn cleanup_pass_destination(state: &GameState) -> PassDestination {
    if cleanup_discard_requirements(state).next().is_some() {
        return PassDestination::Step(Phase::Cleanup);
    }
    // CR 514.3a: ending continuous effects can cause an SBA or trigger;
    // a pending or delayed trigger may also require priority in cleanup.
    // CR 500.5 + CR 106.4: unspent mana empties as the end step ends, unless
    // an effect lets its player keep it (CR 101.1, e.g. Omnath, Locus of
    // Mana). A player losing unspent mana can cause triggers that cleanup
    // must put on the stack (Yurlok of Scorch Thrash with Exquisite Blood).
    // Neither retention nor those observers is read here, so any unspent
    // mana leaves the destination unknown.
    if !state.transient_continuous_effects.is_empty()
        || !state.delayed_triggers.is_empty()
        || !state.deferred_triggers.is_empty()
        || state
            .players
            .iter()
            .any(|player| player.mana_pool.total() > 0)
    {
        PassDestination::Unknown
    } else {
        PassDestination::NextTurn
    }
}

/// What the schedule of a copied game comes to next.
enum ProjectedStep {
    Begins(Phase),
    Skipped(Phase),
    TurnEnds,
    /// CR 616.1: a player chooses between replacements of its beginning.
    Unknown,
}

/// Moves `cursor`, a copy, on to its next step, without doing anything in it.
fn project_step(cursor: &mut GameState) -> ProjectedStep {
    let successor = ScheduledSuccessor::plan(cursor, cursor.phase);
    if successor.ends_turn() {
        return ProjectedStep::TurnEnds;
    }
    let (_, next) = leave_scheduled_step(cursor, successor);
    match propose_step_begin(cursor, next, &mut Vec::new()) {
        ReplacementResult::Prevented => {
            skip_past_prevented_step(cursor, next);
            return ProjectedStep::Skipped(next);
        }
        ReplacementResult::NeedsChoice(_) => return ProjectedStep::Unknown,
        ReplacementResult::Execute(_) => {}
    }
    cursor.phase = next;
    if should_skip_step_now(cursor, next)
        || (next == Phase::Draw && super::horde::is_horde_turn(cursor))
    {
        ProjectedStep::Skipped(next)
    } else {
        ProjectedStep::Begins(next)
    }
}

/// A replaced step can consume a one-shot skip or unwind a nested inserted
/// phase. Walk those transitions with the real replacement and schedule state
/// on an isolated copy. Never execute a step, draw a card or start a turn.
fn projected_replaced_step(state: &GameState) -> PassDestination {
    let mut cursor = state.clone();
    loop {
        match project_step(&mut cursor) {
            ProjectedStep::Skipped(_) => {}
            ProjectedStep::TurnEnds => return PassDestination::NextTurn,
            ProjectedStep::Unknown => return PassDestination::Unknown,
            ProjectedStep::Begins(Phase::Cleanup) if !in_added_unit(&cursor) => {
                let cleanup = cleanup_pass_destination(&cursor);
                if cleanup != PassDestination::NextTurn {
                    return cleanup;
                }
                // Natural cleanup normally names the turn boundary. An inserted unit
                // after it still belongs to this turn; follow the scheduler to it.
            }
            ProjectedStep::Begins(step) => return PassDestination::Step(step),
        }
    }
}

/// CR 500.5: Advance through phase/step successors until one phase entry has
/// been committed.
pub fn advance_phase(state: &mut GameState, events: &mut Vec<GameEvent>) {
    match advance_phase_once(state, events) {
        AdvancePhaseOnce::Entry(entry) => match *entry {
            PhaseEntryOutcome::Entered { successor } => {
                debug_assert_eq!(state.phase, successor);
            }
            PhaseEntryOutcome::Paused {
                successor,
                waiting_for,
                progress,
            } => {
                debug_assert_eq!(state.phase, successor);
                debug_assert_eq!(state.waiting_for, *waiting_for);
                debug_assert_eq!(
                    state.pending_phase_transition_progress.as_ref(),
                    Some(progress.as_ref())
                );
            }
            PhaseEntryOutcome::AwaitingBeginChoice => {}
        },
        // A turn boundary is not allowed to consume any phase or turn
        // state while a popped resolution carrier still owns the priority
        // checkpoint.  The engine priority pipeline will settle that
        // carrier and retry the same boundary.
        AdvancePhaseOnce::Deferred => {}
    }
}

/// The committed result of entering one phase. A paused entry has already
/// mutated production state; its typed cursor and prompt are the authority
/// that resumes the phase-transition drain.
pub(in crate::game) enum PhaseEntryOutcome {
    Entered {
        successor: Phase,
    },
    Paused {
        successor: Phase,
        waiting_for: Box<WaitingFor>,
        progress: Box<crate::types::game_state::PhaseTransitionProgress>,
    },
    /// CR 616.1: competing replacements of the phase's beginning await the
    /// affected player's choice. Nothing has been entered: `state.phase` is still
    /// the step left, and [`resume_phase_begin_choice`] finishes the transition.
    AwaitingBeginChoice,
}

/// The result of one committed phase transition: the step that actually began,
/// or a transition deferred with `state.phase` on the step to retry leaving.
pub(in crate::game) enum AdvancePhaseOnce {
    Entry(Box<PhaseEntryOutcome>),
    Deferred,
}

/// CR 500.11: leave the current step and proceed to the next step that actually
/// begins. A skipped step is "as though it didn't exist", so it is never
/// reported to a caller: `state.phase` never rests on a skipped step for
/// `auto_advance` to run its arm.
pub(in crate::game) fn advance_phase_once(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> AdvancePhaseOnce {
    loop {
        match advance_phase_hop(state, events) {
            PhaseHop::Entry(entry) => return AdvancePhaseOnce::Entry(entry),
            PhaseHop::Skipped => {}
            PhaseHop::Deferred => return AdvancePhaseOnce::Deferred,
        }
    }
}

/// One successor of the step being left. `Skipped` leaves `state.phase` on the
/// skipped step, so the next hop computes the successor after it.
enum PhaseHop {
    Entry(Box<PhaseEntryOutcome>),
    Skipped,
    Deferred,
}

fn advance_phase_hop(state: &mut GameState, events: &mut Vec<GameEvent>) -> PhaseHop {
    // Check before consuming an extra phase, running end-combat teardown, or
    // mutating the outgoing turn. A nested resolution continuation can leave
    // the stack empty while its popped carrier is still live; that is not a
    // legal turn boundary. CR 500.1 + CR 500.8: the boundary is wherever the
    // turn ends — the cleanup step, or the final step of a unit added after
    // it. Return an inert result and let the owner pipeline settle the
    // continuation before retrying.
    let leaving = state.phase;
    let successor = ScheduledSuccessor::plan(state, leaving);
    let turn_ends = successor.ends_turn();
    if turn_ends && phase_transition_requires_settlement(state) {
        return PhaseHop::Deferred;
    }
    // CR 500.8: Extra phases are inserted *directly after* their anchor phase
    // (e.g., Aurelia's "after this phase" extra combat is inserted after the
    // current combat phase ends — anchor = `EndCombat`), scanning from the end so
    // the most recently created phase occurs first, after any step queued at the
    // same anchor (CR 500.9) ("the most recently created
    // phase will occur first" per CR 500.8). Successor selection, including
    // CR 500.8 + CR 500.9 + CR 500.10 continuation after every inserted unit, is
    // `take_scheduled_successor`.
    let (removed, next) = leave_scheduled_step(state, successor);

    // CR 500.5 + CR 101.4: the empty-pool events this transition raises belong
    // to the ENDING phase of the outgoing turn, and replacement-choice ordering
    // is APNAP — so their order must start at the outgoing active player.
    // `start_next_turn` below rotates `active_player`, and phase entry builds
    // its queue afterwards, so the anchor has to be captured here or the
    // incoming turn's player would be asked first.
    let apnap_anchor = turn_ends.then_some(state.active_player);

    // If the turn ends, start the next one. Turn-level skip replacements
    // (CR 614.10) are handled inside `start_next_turn` — the per-phase
    // pipeline below runs only for within-turn phase advances.
    if turn_ends {
        start_next_turn(state, events);
    } else {
        match propose_step_begin(state, next, events) {
            ReplacementResult::Prevented => {
                skip_past_prevented_step(state, next);
                return PhaseHop::Skipped;
            }
            ReplacementResult::NeedsChoice(player) => {
                park_phase_begin_choice(state, next, removed, player);
                return PhaseHop::Entry(Box::new(PhaseEntryOutcome::AwaitingBeginChoice));
            }
            ReplacementResult::Execute(_) => {}
        }
    }

    PhaseHop::Entry(Box::new(begin_scheduled_step(
        state,
        next,
        removed,
        events,
        apnap_anchor,
    )))
}

/// CR 511.3: the outgoing combat ends before replacements see the proposed
/// new step. Use the same outgoing board for a projected and a committed hop.
fn leave_scheduled_step(
    state: &mut GameState,
    successor: ScheduledSuccessor,
) -> (Option<ExtraPhase>, Phase) {
    let next = take_scheduled_successor(state, successor);
    if state.phase == Phase::EndCombat && state.combat.is_some() {
        complete_end_combat_teardown(state);
    }
    next
}

/// CR 614.1b + CR 614.10 + CR 500.11: Route phase/step starts through the
/// replacement pipeline so condition-gated skip replacements can prevent the
/// phase. Simple static-based skips (`StaticMode::SkipStep`) still short-circuit
/// at dedicated call sites (`step_skip`, for untap, upkeep and draw); this path
/// handles event-context-aware replacements. CR 508.8: a combat step with nothing
/// attacking is skipped before it could begin, so it proposes no begin event.
fn propose_step_begin(
    state: &mut GameState,
    next: Phase,
    events: &mut Vec<GameEvent>,
) -> ReplacementResult {
    if combat_step_skipped(state, next) {
        return ReplacementResult::Prevented;
    }
    let proposed = ProposedEvent::begin_phase(state.active_player, next);
    replacement::replace_event(state, proposed, events)
}

/// CR 500.11: "To skip a step, phase, or turn is to proceed past it as though it
/// didn't exist." Leaves `state.phase` past what was skipped, so the next hop
/// computes the phase AFTER it. Every skip of a beginning of combat step is of
/// the whole combat phase, whose remaining steps never begin.
fn skip_past_prevented_step(state: &mut GameState, step: Phase) {
    state.phase = if step == Phase::BeginCombat {
        // CR 614.10a: a skipped added combat never opens its window.
        if let Some(InsertedPhaseResume {
            segment: TurnSegment::Phase(PhaseGroup::Combat),
            entry,
            ..
        }) = state.extra_phase_resume.last().copied()
        {
            retire_added_combat_transients(state, Some(entry));
        }
        final_step_of_skipped_phase(state, step)
    } else {
        step
    };
}

/// CR 616.1: hold the transition to `next` on the affected player's choice among
/// the replacements competing to replace its beginning. The cursor gates the turn
/// interpreter and keeps the entry `take_scheduled_successor` already committed.
fn park_phase_begin_choice(
    state: &mut GameState,
    next: Phase,
    scheduled: Option<ExtraPhase>,
    player: PlayerId,
) {
    use crate::types::game_state::{PhaseTransitionDrainState, PhaseTransitionProgress};

    state.set_waiting_for(replacement::replacement_choice_waiting_for(player, state));
    state.pending_phase_transition_progress = Some(PhaseTransitionProgress {
        remaining_players: std::collections::VecDeque::new(),
        next_phase: next,
        previous_phase: Some(state.phase),
        owed_life_loss: std::collections::VecDeque::new(),
        in_flight_life_loss: None,
        entering_cleanup: false,
        drain_state: PhaseTransitionDrainState::AwaitingBeginChoice,
        scheduled_begin: scheduled,
    });
}

/// CR 616.1: finish the transition [`park_phase_begin_choice`] held, with the
/// answered replacement pipeline's `result`. Returns the beat the game rests on.
pub(super) fn resume_phase_begin_choice(
    state: &mut GameState,
    result: ReplacementResult,
    events: &mut Vec<GameEvent>,
) -> WaitingFor {
    let Some(progress) = state.pending_phase_transition_progress.take() else {
        debug_assert!(
            false,
            "a BeginPhase choice resumed with no parked transition"
        );
        return state.waiting_for.clone();
    };
    state.set_waiting_for(WaitingFor::Priority {
        player: state.active_player,
    });
    let next = progress.next_phase;
    match result {
        ReplacementResult::Prevented => {
            skip_past_prevented_step(state, next);
            if matches!(
                advance_phase_once(state, events),
                AdvancePhaseOnce::Deferred
            ) {
                state.deferred_step_trigger_resume = None;
                return super::engine::settle_deferred_phase_transition(state, events);
            }
        }
        ReplacementResult::Execute(_) => {
            begin_scheduled_step(state, next, progress.scheduled_begin, events, None);
        }
        ReplacementResult::NeedsChoice(_) => {
            debug_assert!(false, "an unanswered BeginPhase choice is still parked");
        }
    }
    // CR 117.3a: the turn interpreter stopped at the prompt, and its owed run
    // reaches the step that began.
    resume_deferred_step_triggers(state, events).unwrap_or_else(|| state.waiting_for.clone())
}

/// CR 800.4a + CR 800.4j: the player whose choice held a phase transition left with
/// it unanswered and the turn continues, so the transition resumes for the players
/// still in the game as an answered choice's would.
pub(super) fn resume_abandoned_phase_transition(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) {
    use crate::types::game_state::PhaseTransitionDrainState;

    if state.pending_replacement.is_some() {
        return;
    }
    let Some(progress) = state.pending_phase_transition_progress.as_ref() else {
        return;
    };
    match progress.drain_state {
        // The step the held transition reached is proposed again and, unless a
        // remaining player must choose, begins.
        PhaseTransitionDrainState::AwaitingBeginChoice => {
            let next = progress.next_phase;
            let next_wait = match propose_step_begin(state, next, events) {
                ReplacementResult::NeedsChoice(player) => {
                    replacement::replacement_choice_waiting_for(player, state)
                }
                result => resume_phase_begin_choice(state, result, events),
            };
            state.set_waiting_for(next_wait);
        }
        // CR 500.5 + CR 117.3a: the remaining players' pools empty, then the step
        // begins and its beginning triggers are put on the stack before the
        // active player receives priority.
        PhaseTransitionDrainState::Ready => {
            state.set_waiting_for(WaitingFor::Priority {
                player: state.active_player,
            });
            drain_pending_phase_transition_progress(state, events);
            if let Some(resumed) = resume_deferred_step_triggers(state, events) {
                state.set_waiting_for(resumed);
            }
        }
        PhaseTransitionDrainState::AwaitingPostReplacementContinuation => {}
    }
}

/// CR 800.4a/j + CR 104.1: retire a genuinely cancelled phase-begin event,
/// or its terminal-game obligation. A surviving reconsult does not call this:
/// its transition remains parked until the ordinary replacement result arrives.
pub(super) fn abandon_phase_begin_choice(state: &mut GameState, phase: Phase) {
    let parked = state
        .pending_phase_transition_progress
        .as_ref()
        .is_some_and(|progress| {
            progress.next_phase == phase
                && progress.drain_state
                    == crate::types::game_state::PhaseTransitionDrainState::AwaitingBeginChoice
        });
    if parked {
        state.pending_phase_transition_progress = None;
        state.deferred_step_trigger_resume = None;
    }
}

/// Enter `next`, the step a committed transition reached. `scheduled` is the
/// schedule entry it came from, if any.
fn begin_scheduled_step(
    state: &mut GameState,
    next: Phase,
    scheduled: Option<ExtraPhase>,
    events: &mut Vec<GameEvent>,
    apnap_anchor: Option<PlayerId>,
) -> PhaseEntryOutcome {
    // CR 500.8 + CR 508.1c: activate the scheduled combat's attacker restriction
    // when (and only when) that BeginCombat begins. A natural combat consumes no
    // extra-phase entry, so `scheduled` is `None` and the restriction clears —
    // natural combats are never restricted. The field persists untouched through
    // DeclareAttackers/DeclareBlockers/CombatDamage (entered with next != BeginCombat)
    // and is cleared at end of combat (CR 511.3).
    // CR 611.2c: also propagate the source ObjectId so that
    // `passes_combat_attacker_restriction` can evaluate source-relative
    // restriction predicates against the scheduling spell's actual object.
    if next == Phase::BeginCombat {
        let entry = scheduled.as_ref().map(|phase| phase.id);
        if state.current_added_combat != entry
            && entry.is_some()
            && state.transient_continuous_effects.iter().any(|effect| {
                matches!(effect.duration, Duration::UntilEndOfAddedCombat { entry: bound } if bound == entry)
            })
        {
            state.layers_dirty.mark_full();
        }
        state.current_added_combat = entry;
        state.current_combat_attacker_restriction = scheduled
            .as_ref()
            .and_then(|ep| ep.attacker_restriction.clone());
        state.current_combat_attacker_restriction_source = scheduled
            .as_ref()
            .and_then(|ep| ep.attacker_restriction_source);
    }

    enter_phase(state, next, events, apnap_anchor)
}

/// CR 500.11: the final step of the skipped phase that starts at `first`, none
/// of whose steps begin. Successors go through the schedule so the phase ends
/// where an added unit (CR 500.8) says it does.
fn final_step_of_skipped_phase(state: &mut GameState, first: Phase) -> Phase {
    let mut step = first;
    while step != final_step_of_phase_holding(state, step) {
        let successor = ScheduledSuccessor::plan(state, step);
        (_, step) = take_scheduled_successor(state, successor);
    }
    step
}

/// A phase boundary must not retire a resolution owner or a typed continuation
/// by reaching `start_next_turn` first.  Keep this predicate literal instead
/// of relying on `GameState`'s loop-oriented `PartialEq`: these fields are
/// decision/continuation identity even when they are intentionally omitted
/// from that equality.
pub(crate) fn phase_transition_requires_settlement(state: &GameState) -> bool {
    state.resolving_stack_entry.is_some()
        || state.resolving_trigger_firing.is_some()
        || state.pending_resolution_completion.is_some()
        || !state.resolution_stack.is_empty()
        || state.active_ability_continuation().is_some()
        || state.active_spell_resolution().is_some()
        || state.pending_cast.is_some()
        || state.pending_liminal_entry_resume.is_some()
        || state.pending_token_battlefield_entry.is_some()
        || !super::triggers::resolution_completion_can_settle(state)
}

/// CR 725.1d: End the current turn by skipping straight to the cleanup step.
/// Discards any extra phases/steps scheduled for this turn (they are skipped)
/// and enters a fresh cleanup step — per CR 725.1d, even if the turn is ended
/// during the cleanup step, a new cleanup step begins. Drives `Effect::EndTheTurn`
/// (Time Stop, Sundial of the Infinite, Obeka, Glorious End, Discontinuity).
pub fn end_turn_to_cleanup(state: &mut GameState, events: &mut Vec<GameEvent>) {
    // CR 725.1d: "skip any phases or steps between this phase or step and the
    // cleanup step" — drop scheduled extra phases for this (now-ending) turn,
    // together with its inserted-unit records.
    discard_scheduled_units(state);
    // CR 725.1d + CR 511.3: if the turn ends during combat, all creatures are
    // removed from combat and the combat phase is over. Clear any active
    // additional-combat attacker restriction (Last Night Together / Bumi) --
    // the normal cleanup path via Phase::EndCombat or
    // end_combat_phase_to_postcombat is skipped, so we must expire the
    // restriction here even when the turn ends outside combat.
    state.current_added_combat = None;
    state.current_combat_attacker_restriction = None;
    state.current_combat_attacker_restriction_source = None;
    // CR 725.1d + CR 511.2/511.3: if the turn ends during a combat phase, the
    // combat phase is over even though it is skipped, not completed -- run the
    // same end-of-combat teardown the normal EndCombat transition uses, so
    // "until end of combat" effects, replacements, and game restrictions
    // (Champions of Minas Tirith's decline ban) expire instead of leaking
    // into a later combat. Guard on the PHASE, not on combat presence:
    // EndTheTurn already cleared `state.combat` before calling here. The
    // teardown re-clears the attacker restriction and marks layers dirty
    // (CR 611.3a: live static conditions observe the removal).
    if state.phase.is_combat() {
        complete_end_combat_teardown(state);
    }
    enter_phase(state, Phase::Cleanup, events, None);
}

/// CR 506.4 + CR 511.3 + CR 725.1d + CR 725.2d: remove every object from combat,
/// invalidating layers (CR 611.3a) only for a combat that differs from the
/// untouched default BeginCombat installs.
pub(crate) fn remove_all_from_combat(state: &mut GameState) {
    if state
        .combat
        .take()
        .is_some_and(|combat| combat != combat::CombatState::default())
    {
        state.layers_dirty.mark_full();
    }
}

/// CR 611.2a + CR 500.8: retire just the named combat, or every binding
/// when discarding the whole schedule. A successor may already be off the queue.
fn retire_added_combat_transients(state: &mut GameState, which: Option<ExtraPhaseId>) {
    state.retire_and_journal_continuous_effects(|_, effect| matches!(
        effect.duration,
        Duration::UntilEndOfAddedCombat { entry: Some(entry) } if which.is_none_or(|id| id == entry)
    ));
}

/// CR 511.2 + CR 511.3: End Combat effects expire and combat objects leave
/// combat only after the step's priority window has ended. Explicit effects
/// that skip directly out of combat use the same teardown authority.
fn complete_end_combat_teardown(state: &mut GameState) {
    remove_all_from_combat(state);
    if let Some(entry) = state.current_added_combat.take() {
        retire_added_combat_transients(state, Some(entry));
    }
    state.current_combat_attacker_restriction = None;
    state.current_combat_attacker_restriction_source = None;
    super::layers::prune_end_of_combat_effects(state);
    super::layers::prune_controller_end_combat_step_effects(state, state.active_player);
    expire_live_replacement_definitions(state, |r| {
        matches!(r.expiry, Some(RestrictionExpiry::EndOfCombat))
    });
    state.withdraw_shields(|r| matches!(r.expiry, Some(RestrictionExpiry::EndOfCombat)));
    // CR 603.7b + CR 511.2: "this combat" delayed triggers end with the
    // combat that created them (Love on the Battlefield), so a later same-turn
    // extra combat cannot refire them. Covers both end-of-combat callers
    // through this single teardown authority, mirroring the cleanup purge.
    let (expired, survivors): (Vec<_>, Vec<_>) = std::mem::take(&mut state.delayed_triggers)
        .into_iter()
        .partition(|trigger| {
            matches!(
                trigger.condition,
                DelayedTriggerCondition::WheneverEvent {
                    expiry: WheneverEventExpiry::EndOfCombat,
                    ..
                }
            )
        });
    state.delayed_triggers = survivors;
    for trigger in expired {
        super::lifecycle::record_delayed_terminal(
            trigger.provenance.firing(),
            super::lifecycle::DelayedTerminalDisposition::CleanupExpired,
        );
    }
    // CR 511.2: "this combat" game restrictions expire with every other
    // combat-scoped effect (unit 3b: Champions of Minas Tirith's decline
    // restriction is the first producer). One line covers both end-of-combat
    // callers (the EndCombat step arm and `end_combat_phase_to_postcombat`)
    // through this single teardown authority.
    state.withdraw_restrictions(|r| {
        use crate::types::ability::{GameRestriction, RestrictionExpiry};
        match r {
            GameRestriction::DamagePreventionDisabled { expiry, .. }
            | GameRestriction::ProhibitActivity { expiry, .. }
            | GameRestriction::CantEnterBattlefieldFrom { expiry, .. } => {
                matches!(expiry, RestrictionExpiry::EndOfCombat)
            }
        }
    });
}

/// Removes, from every object's live `replacement_definitions`, each definition
/// `expires` accepts. The base definitions are not touched. Called by
/// `complete_end_combat_teardown` for the end-of-combat expiry and by
/// `expire_next_turn_durations` for the "until that player's next turn" expiry.
/// Objects holding no such definition are not written, so they stay shared with
/// clones of the state.
fn expire_live_replacement_definitions(
    state: &mut GameState,
    expires: impl Fn(&ReplacementDefinition) -> bool,
) {
    state.objects.update_where(
        |_, obj| obj.replacement_definitions.iter_all().any(&expires),
        |_, obj| {
            obj.replacement_definitions.retain(|r| !expires(r));
        },
    );
}

/// CR 725.2d: End the current combat phase by removing everything from combat,
/// expiring "until end of combat" effects, and skipping straight to the
/// postcombat main phase. Mirrors the end-of-combat teardown the `EndCombat`
/// step performs (see the `Phase::EndCombat` arm of `advance_phase`), but skips
/// the intervening end-of-combat step so its "at end of combat" triggers do not
/// fire (CR 725.2e). Drives `Effect::EndCombatPhase` (Mandate of Peace).
pub fn end_combat_phase_to_postcombat(state: &mut GameState, events: &mut Vec<GameEvent>) {
    // CR 725.2d / CR 511.3: Remove all creatures and planeswalkers from combat.
    // CR 725.2d: Effects that last "until end of combat" expire through the
    // same authority as the normal End Combat transition.
    complete_end_combat_teardown(state);

    // CR 725.2d: Skip straight to the postcombat main phase, skipping any
    // intervening steps (including the end-of-combat step — CR 725.2e). Any
    // extra combat phases scheduled for this turn are also skipped, so drop
    // any inserted-unit records along with them.
    discard_scheduled_units(state);
    enter_phase(state, Phase::PostCombatMain, events, None);
}

/// CR 500.8: drop the phases and steps scheduled for the turn in progress,
/// together with the records of the added units the current step is inside,
/// for a caller that skips the rest of the turn's added units.
fn discard_scheduled_units(state: &mut GameState) {
    retire_added_combat_transients(state, None);
    state.extra_phases.clear();
    super::effects::edit_extra_phase_resume(state, Vec::clear);
}

/// CR 508.8: Mark the end-of-combat step after no creature was declared as an
/// attacker or put onto the battlefield attacking, so the caller can skip the
/// blockers and combat-damage steps through the ordinary phase interpreter.
pub(super) fn mark_empty_attackers_end_combat(state: &mut GameState, events: &mut Vec<GameEvent>) {
    state.phase = Phase::EndCombat;
    // CR 508.8 + CR 511.1: declare blockers and combat damage are skipped, but
    // the end of combat step still begins.
    record_step_begin(state, Phase::EndCombat);
    events.push(GameEvent::PhaseChanged {
        phase: Phase::EndCombat,
    });
}

/// CR 508.8: the declare blockers and combat damage steps are skipped when no
/// creature was declared as an attacker or put onto the battlefield attacking
/// this combat; every such creature is still listed or was removed. The
/// beginning of combat step creates the combat state this reads.
fn combat_step_skipped(state: &GameState, step: Phase) -> bool {
    matches!(step, Phase::DeclareBlockers | Phase::CombatDamage)
        && state.combat.as_ref().is_some_and(|combat| {
            combat.attackers.is_empty() && combat.removed_attackers_this_combat.is_empty()
        })
}

/// The declaration-continuation form of [`mark_empty_attackers_end_combat`].
/// CR 508.8 skips only Declare Blockers and Combat Damage; the normal End
/// Combat step still begins and must run its triggers and priority window.
pub(super) fn advance_after_empty_attackers(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> WaitingFor {
    // CR 508.2 + CR 508.8: abilities triggered at the beginning of this step resolve in it; the skip is decided when the step ends (`advance_phase_once`).
    if !state.stack.is_empty() {
        priority::reset_priority(state);
        return WaitingFor::Priority {
            player: super::engine::living_priority_seat(state),
        };
    }
    mark_empty_attackers_end_combat(state, events);
    auto_advance(state, events)
}

/// Enter a phase directly: set phase, run the CR 703.4q step-end empty
/// unspent mana event for each player in APNAP order through the replacement
/// pipeline, then (when the queue empties) reset priority (CR 117.3a),
/// invalidate LKI (CR 400.7), and emit `PhaseChanged`.
///
/// Called by `advance_phase` after extra-phase/replacement resolution, and
/// directly by callers that need to skip intermediate phases (e.g.,
/// CR 508.8 combat-skip when no attackers are possible).
///
/// CR 616.1 / CR 616.1e: When ≥2 step-end mana handlers apply to the same
/// emptying event, the affected player chooses ordering. Choices serialize
/// across players in APNAP order. On a pause (a player must choose), the
/// drain stores progress in `state.pending_phase_transition_progress` and
/// sets `state.waiting_for`; resume happens via the `EmptyManaPool` arm of
/// `handle_replacement_choice`, which re-calls `drain_pending_phase_transition_progress`.
/// `apnap_anchor` overrides whom CR 101.4's APNAP order starts from. `None`
/// means the current active player, which is right for every within-turn
/// advance. It is `Some` only when the transition ends the turn
/// (`advance_phase_once`'s `turn_ends`: the step left is a cleanup step, or the
/// final step of a unit inserted after one, and the next is the next turn's
/// untap step), where the turn has already rotated but the empty-pool events
/// still belong to the outgoing turn.
fn enter_phase(
    state: &mut GameState,
    next: Phase,
    events: &mut Vec<GameEvent>,
    apnap_anchor: Option<PlayerId>,
) -> PhaseEntryOutcome {
    use std::collections::VecDeque;
    let transition_start = events.len();

    // CR 500.4 + CR 510.2: a combat-damage batch parked on a CR 616.1 life-gain
    // ordering choice belongs to the combat-damage step's turn-based action. The
    // game is entering another step, so that action can no longer be performed and
    // the record is abandoned — its still-owed gains are forfeit.
    //
    // Unconditional, and it can only ever see a STRANDED record: the drain owns the
    // record by value while it runs and writes it back only on the pause path
    // (`combat_damage::drain_combat_lifelink`), so the field is `None` for the whole
    // time a drain is executing. A `Some` observed HERE is therefore necessarily a
    // record whose answer can never arrive, never a live batch — which is why this
    // clear cannot destroy work in progress. The two doors that can strand one
    // both pass through here: CR 725.1d `end_turn_to_cleanup` and CR 725.2d
    // `end_combat_phase_to_postcombat`. Without this, the stale record is drained
    // by `resolve_combat_damage`'s guard on a LATER turn's combat-damage step,
    // re-emitting that batch's events and then writing `regular_damage_done` on
    // the new combat — silently skipping that turn's combat damage (CR 510.2 /
    // CR 510.4).
    //
    // What authorises DISCARDING the batch's still-waiting CR 603.3b triggers
    // (neither CR 500.4 nor CR 510.2 addresses them):
    //   * CR 725.1d `end_turn_to_cleanup` and CR 725.2d
    //     `end_combat_phase_to_postcombat`: CR 725.1a and CR 725.2a each state
    //     that abilities which triggered before the process began but have not
    //     yet been put onto the stack CEASE TO EXIST. `effects/end_the_turn.rs`
    //     and `effects/end_combat_phase.rs` already call
    //     `end_phase::clear_preexisting_unstacked_triggers` for exactly that, so
    //     abandoning the record on these two doors is CONSISTENT with the
    //     engine's existing CR 725.1a implementation rather than in tension with
    //     it.
    state.pending_combat_lifelink = None;
    // CR 510.2 + CR 725.1a: abandoning the batch abandons its Phase C remnant
    // too — drop a combat-flagged post-loss stash with it (a non-combat stash
    // belongs to an unrelated resolution and survives). Unreachable with a
    // live prompt (prompts block phase movement), but stranding the stash
    // would pin `pending_damage_post_loss` forever.
    if state
        .pending_damage_post_loss
        .as_ref()
        .is_some_and(|stashed| stashed.is_combat)
    {
        state.pending_damage_post_loss = None;
    }
    // CR 120.3d + CR 725.1a: same abandonment mirror for a combat-flagged
    // counter stash (a non-combat stash belongs to an unrelated resolution
    // and survives).
    if state
        .pending_damage_post_counter
        .as_ref()
        .is_some_and(|stashed| stashed.is_combat)
    {
        state.pending_damage_post_counter = None;
    }

    // CR 500.1: captured BEFORE the assignment below, which is the only place
    // the outgoing phase still exists. A phase-group crossing is a property of
    // the pair, and every later reader of `state.phase` sees the destination on
    // both sides.
    let previous = state.phase;

    state.phase = next;
    // CR 500.1 + CR 500.8 + CR 500.9 + CR 500.11: every step begun this turn,
    // natural or added; a skipped one is not.
    record_step_begin(state, next);

    // CR 500.5: Mana pools empty between phases/steps. Retention-bound mana
    // (Firebending's `EndOfCombat`, mana burn's `EndOfPhaseGroup`) survives
    // until its own boundary, which is identified by the PAIR of phases — see
    // `ManaPool::clear_expired_retention_markers`.
    let entering_cleanup = next == Phase::Cleanup;

    state.pending_phase_transition_progress =
        Some(crate::types::game_state::PhaseTransitionProgress {
            remaining_players: VecDeque::from(match apnap_anchor {
                // `SpecificPlayer` and NOT `None`: with `None` the anchor
                // argument is ignored and the order falls back to the ACTIVE
                // player — which by this point is the incoming turn's, the
                // exact bug this override exists to prevent. That variant's own
                // doc names this case: a snapshotted anchor that is not the
                // active player.
                Some(anchor) => super::players::apnap_order_from(
                    state,
                    Some(
                        crate::types::ability::ControllerRef::SpecificPlayer { id: anchor }.into(),
                    ),
                    anchor,
                ),
                None => super::players::apnap_order(state),
            }),
            next_phase: next,
            previous_phase: Some(previous),
            owed_life_loss: VecDeque::new(),
            in_flight_life_loss: None,
            entering_cleanup,
            drain_state: crate::types::game_state::PhaseTransitionDrainState::Ready,
            scheduled_begin: None,
        });
    drain_pending_phase_transition_progress(state, events);
    // CR 106.4 + CR 514.3a: mana-loss observers belong to cleanup's waiting batch,
    // even though their events precede PhaseChanged. Park this segment before a
    // replacement pause returns; deferred_triggers, not an action-local index,
    // preserves it across the next action and checked save/restore.
    if entering_cleanup {
        defer_cleanup_observers(state, events, transition_start);
    }
    match state.pending_phase_transition_progress.clone() {
        Some(progress) => PhaseEntryOutcome::Paused {
            successor: next,
            waiting_for: Box::new(state.waiting_for.clone()),
            progress: Box::new(progress),
        },
        None => PhaseEntryOutcome::Entered { successor: next },
    }
}

/// CR 514.3a + CR 500.5: a repeated cleanup is a new step, including mana settlement.
pub(super) fn begin_repeated_cleanup(state: &mut GameState, events: &mut Vec<GameEvent>) {
    enter_phase(state, Phase::Cleanup, events, None);
}

/// CR 500.5 + CR 703.4q: records-then-applies the edits `plan` makes of
/// `player`'s pool; a seat no longer in the game has none.
fn edit_pool(
    state: &mut GameState,
    player: PlayerId,
    plan: impl FnOnce(
        &crate::types::mana::ManaPool,
    ) -> Vec<crate::types::resolved_commands::ResolvedPoolUnitEdit>,
) {
    let edits = state
        .players
        .iter()
        .find(|candidate| candidate.id == player)
        .map(|candidate| plan(&candidate.mana_pool))
        .unwrap_or_default();
    state
        .resolve_and_apply_mana_pool_edit(player, edits)
        .expect("each edited unit was read from the live pool");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EmptyManaPoolApplyOutcome {
    Applied,
    Deferred,
}

/// CR 106.4 + CR 703.4q: Apply the final replacement-ordered mana dispositions
/// as the step or phase ends, then apply one aggregate Yurlok-class life-loss
/// event for the mana units that were actually removed. Retained or transformed
/// units are not lost and therefore do not contribute.
pub(super) fn apply_empty_mana_pool_event(
    state: &mut GameState,
    event: ProposedEvent,
    events: &mut Vec<GameEvent>,
) -> EmptyManaPoolApplyOutcome {
    let ProposedEvent::EmptyManaPool {
        player_id, units, ..
    } = event
    else {
        debug_assert!(false, "expected EmptyManaPool event");
        return EmptyManaPoolApplyOutcome::Applied;
    };

    // CR 604.1: This is an existence query, evaluated exactly once for this
    // player's aggregate empty-pool event.
    let causes_life_loss =
        crate::game::static_abilities::player_unspent_mana_loss_causes_life_loss(state, player_id);
    // Mana burn is a property of the FORMAT, read from the same resolved rules
    // the deck gate uses, and is deliberately independent of the Yurlok-class
    // query above: a card-granted static and an older rules set are different
    // reasons to lose life, and neither implies the other.
    let burns = crate::game::mana_burn::applies(state);
    let amount =
        crate::types::mana::apply_empty_mana_pool_decisions(state, player_id, &units, events);
    state.pending_step_end_mana_handlers.clear();

    if amount == 0 {
        return EmptyManaPoolApplyOutcome::Applied;
    }

    // Both causes can apply to the same event and neither implies the other, so
    // they are queued as independent losses rather than summed: a replacement
    // effect sees two loss events in paper, and summing would show it one.
    //
    // Mana burn is ordered first so it reads in rules order — the format's own
    // rule, then a card's ability.
    let mut owed: VecDeque<PendingEmptyPoolLifeLoss> = VecDeque::new();
    if burns {
        owed.push_back(PendingEmptyPoolLifeLoss {
            player_id,
            amount,
            cause: EmptyPoolLifeLossCause::ManaBurn,
        });
    }
    if causes_life_loss {
        owed.push_back(PendingEmptyPoolLifeLoss {
            player_id,
            amount,
            cause: EmptyPoolLifeLossCause::UnspentManaStatic,
        });
    }

    discharge_owed_life_losses(state, owed, events)
}

/// Apply each life loss an empty-pool event owes, parking the remainder on the
/// phase transition if one defers.
///
/// A deferral pauses mid-event with the player ALREADY popped from the APNAP
/// queue, so anything still owed has to outlive this call or it is lost. The
/// leftovers ride on `PhaseTransitionProgress::owed_life_loss`, which
/// `drain_pending_phase_transition_progress` discharges before it moves on to
/// the next player.
pub(super) fn discharge_owed_life_losses(
    state: &mut GameState,
    mut owed: VecDeque<PendingEmptyPoolLifeLoss>,
    events: &mut Vec<GameEvent>,
) -> EmptyManaPoolApplyOutcome {
    while let Some(next) = owed.pop_front() {
        match crate::game::effects::life::apply_life_loss(
            state,
            next.player_id,
            next.amount,
            events,
        ) {
            // The ACTUAL life lost, which is not always what emptied: a
            // "can't lose life" effect takes precedence over the loss
            // (CR 101.2), and prevention or replacement effects can reduce it,
            // to zero. Narrating the pool count instead would tell a player
            // they lost life they still have.
            Ok(actual) => emit_life_loss_cause(next, actual, events),
            Err(deferred) => {
                // Either way this loss is mid-flight and must NOT be re-queued
                // — re-applying it would take the life a second time. Only what
                // has not been attempted yet is parked. The two deferral kinds
                // differ in whether the ROOT loss has already happened, and so
                // in where its cause can still be named.
                match deferred {
                    // CR 616.1: nothing applied yet. How much is lost is
                    // unknowable until the ordering choice resumes, so park the
                    // cause and let the resume path name it. See
                    // `note_empty_pool_life_loss_resolved`.
                    crate::game::effects::life::ReplacementDeferred::ReplacementChoice => {
                        park_in_flight_life_loss(state, next);
                    }
                    // CR 614.6: the root loss is DONE, for exactly `applied`;
                    // only the substitute effect is still running. Narrate it
                    // HERE, where the true figure is in hand. Parking it instead
                    // would strand the provenance, because the resume that
                    // finishes a substitute is not the one that applied the root
                    // and never hands that number back. This also matches the
                    // `Ok` arm's event ordering: there too the cause follows the
                    // substitute's own events, because the drain already ran.
                    crate::game::effects::life::ReplacementDeferred::SubstitutionContinuation {
                        applied,
                    } => {
                        emit_life_loss_cause(next, applied, events);
                        mark_phase_transition_awaiting_post_replacement(state);
                    }
                }
                park_owed_life_losses(state, owed);
                return EmptyManaPoolApplyOutcome::Deferred;
            }
        }
    }
    EmptyManaPoolApplyOutcome::Applied
}

/// Emit the event that explains a completed empty-pool life loss.
///
/// Only mana burn has one: a Yurlok-class loss is already fully described by
/// the `LifeChanged` its own resolution emits, whereas nothing else in the log
/// would say that the FORMAT is why life was lost.
fn emit_life_loss_cause(loss: PendingEmptyPoolLifeLoss, actual: u32, events: &mut Vec<GameEvent>) {
    if actual == 0 {
        return;
    }
    match loss.cause {
        EmptyPoolLifeLossCause::ManaBurn => events.push(GameEvent::ManaBurn {
            player_id: loss.player_id,
            amount: actual,
        }),
        EmptyPoolLifeLossCause::UnspentManaStatic => {}
    }
}

fn park_in_flight_life_loss(state: &mut GameState, loss: PendingEmptyPoolLifeLoss) {
    if let Some(progress) = state.pending_phase_transition_progress.as_mut() {
        progress.in_flight_life_loss = Some(loss);
    }
}

/// Emit the event explaining an empty-pool life loss that completed through the
/// CR 616.1 ordering choice rather than returning to
/// `discharge_owed_life_losses`.
///
/// Called from the replacement resume path, which handles EVERY life loss — so
/// this fires only when a parked record names this same player, and consumes it
/// either way so a later unrelated loss cannot inherit the provenance.
///
/// It must be called on EVERY terminal outcome of the choice, including
/// `Prevented`: a record left parked outlives its own event and is then claimed
/// by the next same-player loss to resume, which would log an unrelated loss as
/// mana burn. Passing `actual: 0` consumes it and emits nothing, which is the
/// correct narration for a prevented loss.
///
/// `actual` is what the pipeline really took, which is the point: a replacement
/// effect may have reduced it, even to zero.
pub(super) fn note_empty_pool_life_loss_resolved(
    state: &mut GameState,
    player_id: PlayerId,
    actual: u32,
    events: &mut Vec<GameEvent>,
) {
    let Some(progress) = state.pending_phase_transition_progress.as_mut() else {
        return;
    };
    let Some(parked) = progress.in_flight_life_loss else {
        return;
    };
    if parked.player_id != player_id {
        return;
    }
    progress.in_flight_life_loss = None;
    emit_life_loss_cause(parked, actual, events);
}

fn park_owed_life_losses(state: &mut GameState, owed: VecDeque<PendingEmptyPoolLifeLoss>) {
    if owed.is_empty() {
        return;
    }
    if let Some(progress) = state.pending_phase_transition_progress.as_mut() {
        progress.owed_life_loss = owed;
    } else {
        debug_assert!(
            false,
            "an empty-pool life loss deferred with no phase transition to park the remainder on"
        );
    }
}

pub(super) fn mark_phase_transition_awaiting_post_replacement(state: &mut GameState) {
    if let Some(progress) = state.pending_phase_transition_progress.as_mut() {
        progress.drain_state =
            crate::types::game_state::PhaseTransitionDrainState::AwaitingPostReplacementContinuation;
    }
}

/// CR 614.6: Resume the typed APNAP phase owner only after the
/// interactive substitute that suspended it has terminally left the resolution
/// stack. Merely having a pending phase cursor is insufficient: ordinary
/// empty-mana replacement choices have their own owner and resume path.
pub(super) fn resume_phase_transition_after_post_replacement(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) {
    if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
        return;
    }
    let awaiting = state
        .pending_phase_transition_progress
        .as_ref()
        .is_some_and(|progress| {
            progress.drain_state
                == crate::types::game_state::PhaseTransitionDrainState::AwaitingPostReplacementContinuation
        });
    if !awaiting || state.active_post_replacement_drains().is_some() {
        return;
    }
    if let Some(progress) = state.pending_phase_transition_progress.as_mut() {
        progress.drain_state = crate::types::game_state::PhaseTransitionDrainState::Ready;
    }
    drain_pending_phase_transition_progress(state, events);
}

/// CR 106.4 + CR 500.5 + CR 514.3a + CR 603.3b + CR 703.4q: collect and claim
/// observers of step-end mana-drain events (e.g. Yurlok of Scorch Thrash or
/// mana burn) emitted from `start` onward, routing them to the cleanup
/// deferral queue when entering cleanup and to the turn-based-action trigger
/// hold otherwise, so they join the incoming step's first batch.
fn hold_phase_transition_observers(
    state: &mut GameState,
    events: &[GameEvent],
    start: usize,
    entering_cleanup: bool,
) {
    if entering_cleanup {
        defer_cleanup_observers(state, events, start);
    } else {
        hold_turn_based_action_triggers(state, events, start);
    }
}

/// CR 106.4 + CR 500.5 + CR 603.3b + CR 703.4q: hold observers of events
/// emitted while resuming a paused phase transition (e.g. a CR 616.1 life-loss
/// replacement answer) into the incoming step's first batch before re-draining
/// the remaining players, so a second pause keeps them in the same batch.
pub(super) fn hold_resumed_phase_transition_observers(
    state: &mut GameState,
    events: &[GameEvent],
    start: usize,
) {
    if let Some(entering_cleanup) = state
        .pending_phase_transition_progress
        .as_ref()
        .map(|progress| progress.entering_cleanup)
    {
        hold_phase_transition_observers(state, events, start, entering_cleanup);
    }
}

/// CR 703.4q + CR 616.1: Per-phase APNAP-queue drain. Pops players one at a
/// time, expires reached retention markers first so those durations
/// become eligible for ordinary emptying, scans active
/// step-end mana handlers for that player, builds and dispatches a
/// `ProposedEvent::EmptyManaPool` through `replace_event`. On `Execute`,
/// applies decisions and continues. On `NeedsChoice`, sets `state.waiting_for`
/// and returns — `pending_phase_transition_progress` retains the rest of the
/// queue so the resume arm can pick up where this paused. When the queue
/// empties, calls `finish_enter_phase` to complete priority/LKI/PhaseChanged.
pub(super) fn drain_pending_phase_transition_progress(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) {
    let drain_start = events.len();
    let entering_cleanup = state
        .pending_phase_transition_progress
        .as_ref()
        .is_some_and(|progress| progress.entering_cleanup);
    drain_pending_phase_transition_segment(state, events, drain_start);
    // CR 106.4 + CR 500.5 + CR 514.3a + CR 603.3b + CR 703.4q: a drain may pause
    // once per player (CR 616.1 replacement), and each answer is
    // its own action whose buffer nothing else scans. Whatever this call appended
    // before pausing belongs to the incoming step's first batch, so hold and claim
    // it here, at the one place every pause leaves through. Claims keep this
    // idempotent with callers' own deferral of a larger range.
    if state.pending_phase_transition_progress.is_some() {
        hold_phase_transition_observers(state, events, drain_start, entering_cleanup);
    }
}

fn drain_pending_phase_transition_segment(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    drain_start: usize,
) {
    // The typed phase cursor is parked while an interactive substitute owns
    // resolution. A cursor's mere presence is not authority to drain it.
    if state
        .pending_phase_transition_progress
        .as_ref()
        .is_some_and(|progress| {
            progress.drain_state != crate::types::game_state::PhaseTransitionDrainState::Ready
        })
    {
        return;
    }

    // Finish the previous player's operation before starting anyone else's. A
    // life loss that deferred through the replacement pipeline left the rest of
    // its event parked here; the APNAP player it belongs to was popped before
    // the pause, so nothing else would ever come back for it.
    let owed = state
        .pending_phase_transition_progress
        .as_mut()
        .map(|progress| std::mem::take(&mut progress.owed_life_loss))
        .unwrap_or_default();
    if !owed.is_empty()
        && discharge_owed_life_losses(state, owed, events) == EmptyManaPoolApplyOutcome::Deferred
    {
        return;
    }

    while let Some(progress) = state.pending_phase_transition_progress.as_mut() {
        let Some(player_id) = progress.remaining_players.pop_front() else {
            // Queue empty. Copy `next_phase` out first, releasing the `progress`
            // borrow (NLL) so the clear below can re-borrow `state`.
            let next_phase = progress.next_phase;
            // CR 500.5 + CR 106.4: a taken loop's ∞ display ends with the step, after the drain
            // above emptied its mana; a producer (`mana_payment::keeps_infinite_mana`) keeps only
            // the `Mana` axes of its own pool. Runs at true queue-empty, so it also covers a player
            // whose drain paused on a step-end mana-handler ordering choice (CR 616.1).
            let marked: std::collections::BTreeSet<PlayerId> = state
                .unbounded_resources
                .keys()
                .chain(state.unbounded_loop_pile.keys())
                .chain(state.unbounded_counter_targets.keys())
                .copied()
                .collect();
            for pid in marked {
                if super::mana_payment::keeps_infinite_mana(state, pid) {
                    state.clear_unbounded_loop_keeping_mana(pid);
                } else {
                    state.clear_unbounded_loop(pid);
                }
            }
            // Queue empty → complete the phase entry.
            let entering_cleanup = state
                .pending_phase_transition_progress
                .take()
                .is_some_and(|progress| progress.entering_cleanup);
            // CR 106.4 + CR 500.5 + CR 514.3a + CR 603.3b + CR 703.4q: collect
            // and claim completed step-end mana-drain observers BEFORE
            // `finish_enter_phase` clears step-scoped LKI and emits
            // `PhaseChanged`, so they join the incoming step's first batch
            // rather than leaking unclaimed into post-action trigger dispatch.
            hold_phase_transition_observers(state, events, drain_start, entering_cleanup);
            finish_enter_phase(state, next_phase, events);
            return;
        };
        let (previous_phase, next_phase_for_retention) =
            (progress.previous_phase, progress.next_phase);
        // Mana burn (pre-M10) holds unspent mana across the steps within one of
        // CR 500.1's five phases, so it reaches the empty-pool pipeline only at
        // the phase boundary. Marking runs BEFORE the clearing pass below: on an
        // intra-phase step the marks are applied and then survive it, and at a
        // crossing nothing is marked and the pass clears the marks left by
        // earlier steps — so the units drop, and the drop count IS the burn.
        let burns = crate::game::mana_burn::applies(state);
        // CR 500.5 + CR 703.4q: End reached retention durations first, then
        // route the still-unspent units through the ordinary empty-pool event.
        // Clearing only the marker preserves composition with any other active
        // retain / transform handler and lets Yurlok count actual loss.
        if burns {
            edit_pool(state, player_id, |pool| {
                pool.retain_across_phase_group_steps(previous_phase, next_phase_for_retention)
            });
        }
        edit_pool(state, player_id, |pool| {
            pool.clear_expired_retention_markers(previous_phase, next_phase_for_retention)
        });

        // Scan active step-end mana handlers for this player. Inlines the
        // logic previously in `static_abilities::player_step_end_mana_handlers`:
        // printed statics via `battlefield_active_statics`, then spell-installed
        // riders via `transient_continuous_effects` keyed on `SpecificPlayer`.
        let scan_entries = scan_step_end_mana_handlers(state, player_id);
        state.pending_step_end_mana_handlers = scan_entries;

        // Build per-unit decision payload from the player's surviving pool.
        //
        // CR 500.5 + CR 703.4q: expiry-bound units (e.g. Klauth's "you don't
        // lose this mana as steps and phases end", Firebending's "Until end of
        // combat..." — CR 702.189a) stay excluded while their duration remains
        // active. Once it ends, the retention-expiry authority makes them
        // ordinary `None`-expiry units for this event.
        //
        // CR 614.17 + CR 614.17c: "you don't lose this mana …" is a "can't"
        // effect, not a replacement effect. It prevents the CR 106.4 /
        // CR 703.4q lose-mana event for the protected units, and per
        // CR 614.17c, once that event can't happen no other replacement
        // effect — including a step-end mana handler (Upwelling, Horizon
        // Stone, Kruphix) — can modify or replace it. So such units must NOT
        // enter the empty-pool replacement pipeline at all; emitting a `Drop`
        // decision here would empty the very mana the card promises to keep.
        // Only `None`-expiry units flow into the pipeline as Drop-disposition
        // decisions. The `enumerate` runs over the full pool so `pool_index`
        // stays aligned with the retained expiry units that remain in pool
        // order (`ManaPool::units`).
        // CR 500.5: unspent mana empties as a step/phase ends. There are TWO exemptions: the
        // developer `DebugAction::SetInfiniteMana` toggle (a documented debug departure), and the
        // Horde advanced-rule infinite mana (`horde::has_horde_infinite_mana`, a standing game
        // rule derived from the ruleset). A loop-backed ∞-mana axis is NOT exempt — it drains
        // here and is de-realized in the queue-empty pass below. Gate the keep-override on the
        // explicit debug marker or the Horde authority, never on "has a Mana axis" (a real loop
        // sets one too — MEASURED identical footprint). This is the partner of
        // `mana_payment::refill_infinite_mana`; together they keep an exempt pool full.
        let keep_for_infinite_mana = super::mana_payment::keeps_infinite_mana(state, player_id);
        let units: Vec<crate::types::mana::UnitDecision> = state
            .players
            .iter()
            .find(|p| p.id == player_id)
            .map(|p| {
                p.mana_pool
                    .units()
                    .enumerate()
                    .filter(|(_, u)| u.expiry.is_none())
                    .map(|(idx, u)| crate::types::mana::UnitDecision {
                        pool_index: idx,
                        color: u.color,
                        disposition: if keep_for_infinite_mana {
                            crate::types::mana::UnitDisposition::Keep
                        } else {
                            crate::types::mana::UnitDisposition::Drop
                        },
                    })
                    .collect()
            })
            .unwrap_or_default();

        let proposed = ProposedEvent::EmptyManaPool {
            player_id,
            units,
            applied: HashSet::new(),
        };

        match replacement::replace_event(state, proposed, events) {
            ReplacementResult::Execute(event) => {
                if apply_empty_mana_pool_event(state, event, events)
                    == EmptyManaPoolApplyOutcome::Deferred
                {
                    return;
                }
                // Continue to next player.
            }
            ReplacementResult::NeedsChoice(choosing_player) => {
                // CR 616.1: Affected player chooses ordering. Surface the
                // prompt and return — the queue (with subsequent players)
                // remains in `pending_phase_transition_progress` for resume
                // via `handle_replacement_choice`'s EmptyManaPool arm.
                state.set_waiting_for(replacement::replacement_choice_waiting_for(
                    choosing_player,
                    state,
                ));
                return;
            }
            ReplacementResult::Prevented => {
                // CR 614.5: Step-end mana handlers do not Prevent — they
                // flip dispositions on the rebuilt event. A Prevent here
                // would indicate a registry-level prevention shield aimed
                // at `LoseMana`, which no card on the current corpus
                // produces. If a future card ever prevents step-end empty-
                // mana (e.g., a hypothetical "mana doesn't empty this
                // step" replacement), this arm must be reworked to leave
                // the pool intact and continue draining the remaining
                // queue, rather than silently clearing handler scratch.
                // TODO(CR-616.1): re-evaluate when such a card lands.
                debug_assert!(
                    false,
                    "ReplacementResult::Prevented unexpected for EmptyManaPool event"
                );
                state.pending_step_end_mana_handlers.clear();
            }
        }
    }
}

/// CR 117.3a: the active player receives priority at the beginning of a step or phase only
/// "after any turn-based actions ... have been dealt with and abilities that trigger at the
/// beginning of that phase or step have been put on the stack". [`finish_enter_phase`] performs
/// neither: it grants `priority_player` and writes no beat, and [`process_phase_triggers`] runs on
/// no path but [`auto_advance`]'s phase arms. So a phase entry that completed while an interactive
/// substitute owned the beat still owes both, and [`auto_advance_once`] records that debt in
/// `deferred_step_trigger_resume` when it bails on a standing cursor.
///
/// This is the SINGLE authority that settles the debt. A resume path that reaches an ordinary
/// priority boundary calls it and adopts the returned beat; `None` means nothing was owed and the
/// caller keeps its own. The latch is dropped either way — a cleared cursor ends the debt whether
/// or not the beat was eligible to go back through the interpreter, and `stack.rs`'s quiescence
/// predicate requires it clear.
///
/// A second producer is the precombat main phase pausing on the scheme action's "as" choice;
/// it records where the arm resumes in `step_entry_resume`.
///
/// A transition the resumed run defers is settled and retried once here, as after an
/// untap-choice answer. Only a carrier that cannot settle leaves the provisional
/// `Priority { active }` window standing (see `engine::settle_deferred_phase_transition`).
pub(crate) fn resume_deferred_step_triggers(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Option<WaitingFor> {
    // A standing cursor means the entry is still unfinished, so the debt belongs to whoever
    // finishes it, not to this boundary.
    if state.pending_phase_transition_progress.is_some() {
        return None;
    }
    let owed = state.deferred_step_trigger_resume.take().is_some();
    (owed && matches!(state.waiting_for, WaitingFor::Priority { .. })).then(|| {
        // CR 514.3a + CR 603.3b: the final resumed segment joins the observers
        // retained before the pause, before cleanup's actions and SBA settlement.
        // Earlier answers were collected by the ordinary post-action pipeline;
        // this answer still owns its complete step-entry buffer.
        if state.phase == Phase::Cleanup {
            let (_, entry_events) = step_entry_events(state, events);
            defer_cleanup_observers(state, &entry_events, 0);
        } else if let Some(phase_pos) = events.iter().rposition(
            |event| matches!(event, GameEvent::PhaseChanged { phase } if *phase == state.phase),
        ) {
            // CR 106.4 + CR 500.5 + CR 603.3b + CR 703.4q: events emitted by the
            // final resumed replacement/collapse answer before `PhaseChanged`
            // belong to the incoming step's first batch.
            hold_turn_based_action_triggers(state, &events[..phase_pos], 0);
        }
        // CR 502.3 + CR 500.8: the entered step can be an added untap step whose leave ends
        // the turn while a resolution is live, so the interpreter stops with the untap done
        // and the window from before the run standing. CR 502.4: that is no window to hand
        // a player in the untap step.
        super::engine::auto_advance_settling_deferral(state, events)
    })
}

/// CR 703.4q + CR 616.1 + CR 611.2b: Scan active step-end mana handlers for
/// `player_id`. Combines printed statics on battlefield permanents and
/// spell-installed riders via `transient_continuous_effects` keyed on
/// `SpecificPlayer`.
pub(crate) fn scan_step_end_mana_handlers(
    state: &GameState,
    player_id: PlayerId,
) -> Vec<crate::types::game_state::StepEndManaScanEntry> {
    use crate::types::ability::{ContinuousModification, TargetFilter};
    use crate::types::game_state::StepEndManaScanEntry;

    let context = super::static_abilities::StaticCheckContext {
        player_id: Some(player_id),
        ..Default::default()
    };

    let mut entries: Vec<StepEndManaScanEntry> =
        super::functioning_abilities::battlefield_active_statics(state)
            .filter_map(|(source_obj, def)| {
                let StaticMode::StepEndUnspentMana { filter, action } = &def.mode else {
                    return None;
                };
                if let Some(ref affected) = def.affected {
                    if !super::static_abilities::static_filter_matches(
                        state,
                        &context,
                        affected,
                        source_obj.id,
                    ) {
                        return None;
                    }
                }
                let description = def
                    .description
                    .clone()
                    .unwrap_or_else(|| format!("{action}"));
                Some(StepEndManaScanEntry {
                    source: source_obj.id,
                    controller: player_id,
                    filter: *filter,
                    action: *action,
                    description,
                })
            })
            .collect();

    // CR 611.2b: Spell-installed handlers live in `transient_continuous_effects`
    // with `affected: SpecificPlayer { id }` and an explicit `Duration`.
    for tce in &state.transient_continuous_effects {
        let TargetFilter::SpecificPlayer { id: affected_id } = tce.affected else {
            continue;
        };
        if affected_id != player_id {
            continue;
        }
        // CR 611.2b + CR 611.3a: every gate of a resolution-created effect must
        // hold for it to apply; `transient_gate_conditions` is the authority over
        // which those are.
        if !super::layers::transient_gate_conditions(tce).all(|condition| {
            super::layers::evaluate_condition(state, condition, tce.controller, tce.source_id)
        }) {
            continue;
        }
        for modification in &tce.modifications {
            if let ContinuousModification::AddStaticMode {
                mode: StaticMode::StepEndUnspentMana { filter, action },
            } = modification
            {
                entries.push(StepEndManaScanEntry {
                    source: tce.source_id,
                    controller: tce.controller,
                    filter: *filter,
                    action: *action,
                    description: format!("{} ({action})", tce.source_name),
                });
            }
        }
    }

    entries
}

/// CR 117.3a + CR 400.7: Complete a phase entry after the per-player empty-
/// mana drain has resolved. Resets priority, invalidates LKI, clears the
/// per-step draw counter (bookkeeping for `ExceptFirstDrawInDrawStep`
/// condition machinery — not a CR rule itself), and emits `PhaseChanged`.
fn finish_enter_phase(state: &mut GameState, next: Phase, events: &mut Vec<GameEvent>) {
    // CR 500.5 + CR 611.2a + CR 500.11 + CR 603.7b: The empty-mana drain above
    // is the outgoing cleanup step's step-end mana loss, and it has now resolved
    // (including after a CR 616.1 pause). A natural entry to the Untap phase is
    // the committed turn start, so the old turn's unspent mana has emptied
    // BEFORE the new turn retires `UntilNextTurnOf` transient effects
    // (Controller and snapshot SpecificPlayer), clears goad/detain for the
    // active player, and expires `WheneverEvent { UntilControllersNextTurn,
    // ends: Start }` delayed triggers. Gating on `!in_added_unit` excludes an
    // untap step an effect added (CR 500.8–500.10), which begins no turn; a
    // skipped untap step still enters Untap and reaches this completion
    // (CR 500.11). Journaled in the new turn after the journal reset in
    // `begin_next_turn`.
    if next == Phase::Untap && !in_added_unit(state) {
        super::layers::prune_until_next_turn_effects(state, state.active_player);
        expire_until_controllers_next_turn_start_delayed_triggers(state);
    }
    // CR 703.4: a resume point belongs to the step entry that paused; a new entry ends it.
    state.step_entry_resume = None;
    for player in state.players.iter_mut() {
        // Bookkeeping (not a CR rule): `cards_drawn_this_step` is the
        // counter the `ExceptFirstDrawInDrawStep` parser-level condition
        // tests against. Reset on every step transition so the next step
        // identifies its own first draw cleanly.
        player.cards_drawn_this_step = 0;
    }

    // CR 724.2 + CR 511.3 + CR 506.8d (by analogy): phase-scoped ("next combat
    // phase") player control (Secret of Bloodbending). RELEASE runs BEFORE
    // ACTIVATE so a back-to-back extra combat phase (CR 500.8) releases the FIRST
    // phase's control before we correctly decline to rebind it — "next combat
    // phase" is the FIRST only (CR 506.8d applies to spell-casting timing; cited
    // here by analogy for the control window). The bound combat phase is over on
    // entry to any phase that is NOT a later step of it: a fresh BeginCombat (new
    // combat phase) or any non-combat phase (CR 511.3 → PostCombatMain, or
    // CR 725.1d → Cleanup on an ended turn).
    if next == Phase::BeginCombat || !next.is_combat() {
        let active_key =
            super::topology::normalize_shared_turn_recipient(state, state.active_player);
        if let Some(idx) = turn_control::active_scheduled_control_index(
            state,
            active_key,
            ControlWindow::NextCombatPhase,
        ) {
            turn_control::release_control_at(state, idx);
        }
    }
    // CR 724.2 + CR 507: ACTIVATE — the affected player's next combat phase
    // begins. CR 724.1b + Scryfall ruling 2025-10-02: the phase window carries to
    // the next combat phase the affected player actually takes (a skipped combat
    // never enters `finish_enter_phase(BeginCombat)`, so the entry persists).
    if next == Phase::BeginCombat {
        let active_key =
            super::topology::normalize_shared_turn_recipient(state, state.active_player);
        turn_control::activate_scheduled_control(state, active_key, ControlWindow::NextCombatPhase);
    }

    // CR 117.3a: Active player receives priority at the beginning of most steps and phases.
    state.priority_player = turn_control::turn_decision_maker(state);
    priority::clear_priority_passes(state);
    state.players_attacked_this_step.clear();
    // Engine policy (not a CR rule): step-scoped LKI tables are cleared on step
    // transition; the incarnation-keyed tables keep what a pending copy or a
    // live grant can still read (below).
    //
    // CR 608.2h + CR 707.2 + CR 603.7e: a copy effect that reads its own departed
    // source in a later step (Esoteric Duplicator's delayed copy of "that artifact")
    // uses the source's last known copiable values and its departure snapshot's
    // token image, so the step clear keeps the incarnations a pending carrier can
    // still read as its own copy source (the collector loop normalisation uses),
    // read before either table is pruned. CR 611.2c + CR 400.7: it also keeps the
    // last known copiable values of every donor a live grant names. The selected
    // grant carries the ability's text; a granted ability with activation
    // restrictions reads its donors' values at announcement to tell its own
    // restrictions from the grant's (Quicksilver Elemental activating, in main 2,
    // an ability it gained from a creature that died in main 1). Every other entry
    // is history.
    let readable = state.readable_own_copy_sources();
    state.lki_cache.clear();
    state.lki_copiable_values.clear();
    state.retain_readable_lki_at_step_change(&readable);
    state.clear_departed_stack_records();
    // CR 607.2b + CR 113.7a: linked-exile LKI is likewise step-scoped — it only
    // needs to outlive the resolution of the ability whose source just left.
    state.linked_exile_lki.clear();

    events.push(GameEvent::PhaseChanged { phase: next });

    // CR 904.9: Immediately after the archenemy's precombat main phase begins,
    // they set the top scheme of their scheme deck in motion (a turn-based action
    // that doesn't use the stack). No-op outside an Archenemy game, when the active
    // player isn't the archenemy, or when the scheme deck is empty.
    //
    // Horde Magic reuses the OneVsMany topology with the Horde in the archenemy
    // seat, so the two share this precombat-main entry point. Keep them mutually
    // exclusive: a Horde game seeds its reveal-and-resolve wave counter
    // (`horde::begin_wave`) instead of setting a scheme in motion.
    // (`set_in_motion` would in any case no-op on the Horde's empty
    // `scheme_deck`, but dispatching explicitly documents the overlap and keeps
    // the two runtimes distinct.)
    //
    // The Horde dispatch gates on the Horde-seat authority
    // (`horde::is_horde_turn`), NOT the one-vs-many archenemy (the primary Horde
    // seat only): two-Horde decks alternate commanders (Reading B), and the
    // secondary commander's precombat must seed its wave too.
    if next == Phase::PreCombatMain {
        if state.format_config.format == GameFormat::Horde {
            if super::horde::is_horde_turn(state) {
                crate::game::horde::begin_wave(state, events);
            }
        } else if super::topology::archenemy(state) == Some(state.active_player) {
            crate::game::archenemy::set_in_motion(state, events);
        }
    }

    // Horde Magic (advanced rule): as the Horde's post-combat main begins, seed
    // its post-combat activation queue (sibling of `begin_wave` above). No-op for
    // basic decks; the beat itself is driven one activation per priority window by
    // `horde::maybe_activate_next_ability`. Gated on the Horde-seat authority for
    // the same two-commander reason as the precombat wave above.
    if next == Phase::PostCombatMain
        && state.format_config.format == GameFormat::Horde
        && super::horde::is_horde_turn(state)
    {
        crate::game::horde::begin_post_combat_activation(state, events);
    }
}

/// CR 500.7: Enqueue an extra turn for `player` after the specified turn
/// represented by `anchor`. Both ids are team-normalized (CR 805.8). Returns
/// the identity minted for the granted turn (CR 603.7a: "that turn").
pub(crate) fn enqueue_extra_turn(
    state: &mut GameState,
    player: PlayerId,
    anchor: PlayerId,
    events: &mut Vec<GameEvent>,
) -> ExtraTurnId {
    let player = super::topology::normalize_shared_turn_recipient(state, player);
    let anchor = super::topology::normalize_shared_turn_recipient(state, anchor);
    let id = state.mint_extra_turn_id();
    state.extra_turns.push(ExtraTurn { player, anchor, id });
    events.push(GameEvent::ExtraTurnCreated {
        player_id: player,
        anchor,
    });
    id
}

/// CR 603.7a + CR 500.7: remove every delayed trigger bound to the granted
/// extra turn `turn` ("at the beginning of that turn's end step"). Called when
/// that turn is skipped (CR 614.10a: a skipped turn is never begun, so its end
/// step never occurs) or ends without the trigger having fired; either way the
/// trigger can never fire. A default id names no minted turn and retires
/// nothing.
fn retire_granted_turn_triggers(state: &mut GameState, turn: ExtraTurnId) {
    if turn == ExtraTurnId::default() {
        return;
    }
    let (expired, survivors): (Vec<_>, Vec<_>) = std::mem::take(&mut state.delayed_triggers)
        .into_iter()
        .partition(|trigger| {
            matches!(
                trigger.condition,
                DelayedTriggerCondition::AtBeginningOfGrantedTurn { turn: Some(bound), .. }
                    if bound == turn
            )
        });
    state.delayed_triggers = survivors;
    for trigger in expired {
        super::lifecycle::record_delayed_terminal(
            trigger.provenance.firing(),
            super::lifecycle::DelayedTerminalDisposition::CleanupExpired,
        );
    }
}

/// CR 614.10a + CR 611.2a: drop every transient continuous effect bound to the
/// granted extra turn `turn` (`UntilEndOfGrantedTurn`). Called at the same 3
/// sites as `retire_granted_turn_triggers`: when that turn ends or is
/// skipped (a skipped turn never activates its bound window — Final Fortune
/// ruling #8). A default id names no minted turn and retires nothing. Marks
/// `layers_dirty` when anything dropped (TCE removal is layer-visible —
/// unlike trigger retirement). The variant is never armed/pruned by
/// untap/cleanup passes.
fn retire_granted_turn_transients(state: &mut GameState, turn: ExtraTurnId) {
    if turn == ExtraTurnId::default() {
        return;
    }
    state.retire_and_journal_continuous_effects(|_, tce| {
        matches!(
            tce.duration,
            Duration::UntilEndOfGrantedTurn { turn: Some(bound) } if bound == turn
        )
    });
}

/// CR 614.10a + CR 500.7: drop every stored restriction bound to the granted
/// extra turn `turn` (`RestrictionExpiry::UntilEndOfGrantedTurn`). Called at the
/// same 3 sites as `retire_granted_turn_triggers`: when that turn ends or is
/// skipped. A skipped granted turn is never begun and never sets
/// `current_extra_turn`, so without this the dormant restriction would leak
/// until game end. A default id names no minted turn and retires nothing.
fn retire_granted_turn_restrictions(state: &mut GameState, turn: ExtraTurnId) {
    if turn == ExtraTurnId::default() {
        return;
    }
    state.withdraw_restrictions(|restriction| {
        matches!(
            restriction,
            GameRestriction::ProhibitActivity {
                expiry: RestrictionExpiry::UntilEndOfGrantedTurn { turn: bound },
                ..
            } if *bound == turn
        )
    });
}

/// CR 500.7: Select the next active player after `completed_player`'s turn ends.
///
/// Returns `(next_active, extra_turn)`, where `extra_turn` names the popped
/// queue entry's identity (`None` for a natural turn). When the extra-turn queue drains,
/// natural order resumes after the latched specified-turn anchor rather than
/// after the last extra-turn taker — so an out-of-sequence extra turn during
/// player C's turn resumes with the player after C, not after the beneficiary.
pub(crate) fn select_next_turn_after_completion(
    state: &mut GameState,
    completed_player: PlayerId,
) -> (PlayerId, Option<ExtraTurnId>) {
    if let Some(entry) = state.extra_turns.pop() {
        // First pop in a chain: latch the specified turn (nested extras must not
        // overwrite the outer CR 500.7 anchor).
        if state.extra_turn_sequence_anchor.is_none() {
            state.extra_turn_sequence_anchor = Some(entry.anchor);
        }
        let active = super::topology::normalize_shared_turn_recipient(state, entry.player);
        (active, Some(entry.id))
    } else if let Some(anchor) = state.extra_turn_sequence_anchor.take() {
        (
            super::topology::next_turn_representative(state, anchor),
            None,
        )
    } else {
        (
            super::topology::next_turn_representative(state, completed_player),
            None,
        )
    }
}

/// CR 800.4i + CR 800.4m: when turn order passes a departed player's seat, the
/// turn they would have taken would have begun. Their last-turn attack record
/// and their transient continuous effects lasting until that turn, or until its
/// end, expire then. Goad and detain marks, stored restrictions and
/// replacements, delayed triggers and casting permissions are not covered.
///
/// CR 805.4: on shared team turns a departed member's turn is their team's, so
/// these expire when that team's next turn begins: not as the walk leaves the
/// team that just finished, and also when that team takes an extra turn.
///
/// `turn_order_from` is
/// the seat turn order continues from (CR 500.7: after extra turns, the turn
/// they were added after), not necessarily the player who took the last turn.
fn expire_passed_departed_players_turn_durations(
    state: &mut GameState,
    turn_order_from: PlayerId,
    next_active: PlayerId,
) {
    let shared_team = |player| {
        super::topology::side_takes_shared_turn(state, player)
            .then(|| super::topology::team_id(state, player))
    };
    // The finishing team's members have had this turn, and the beginning
    // team's wait for that turn to begin.
    let waiting_teams = [shared_team(turn_order_from), shared_team(next_active)];
    let seat_order = &state.seat_order;
    let current_idx = seat_order
        .iter()
        .position(|&player| player == turn_order_from)
        .unwrap_or(0);
    let mut expiring = Vec::new();
    for offset in 1..=seat_order.len() {
        let idx = super::players::turn_order_index(
            current_idx,
            offset,
            seat_order.len(),
            state.turn_direction,
        );
        let candidate = seat_order[idx];
        if !super::players::is_alive(state, candidate)
            && !waiting_teams.contains(&Some(super::topology::team_id(state, candidate)))
        {
            expiring.push(candidate);
        }
        if candidate == next_active {
            break;
        }
    }
    for departed in expiring {
        expire_departed_player_turn_durations(state, departed);
    }
}

/// CR 614.10a + CR 805.8: a skipped turn never begins, so this runs only once
/// `next_active`'s turn has passed both skip checks.
fn expire_beginning_team_departed_turn_durations(state: &mut GameState, next_active: PlayerId) {
    // Departed members of the team whose turn is beginning. An individual side
    // is `next_active` alone, who has left only when a queued extra turn of theirs comes up.
    let mut expiring = super::topology::team_members_admitting(
        state,
        next_active,
        super::topology::SeatAdmission::IncludingDeparted,
    );
    expiring.retain(|&player| !super::players::is_alive(state, player));
    for departed in expiring {
        expire_departed_player_turn_durations(state, departed);
    }
}

fn expire_departed_player_turn_durations(state: &mut GameState, departed: PlayerId) {
    state.attacked_defenders_last_turn.remove(&departed);
    super::layers::prune_departed_player_turn_durations(state, departed);
}

/// CR 101.4 + CR 103.1 + CR 500.1 + CR 500.7 + CR 805.4: Display-only turn
/// projection. Slot 0 is the current live turn representative; later slots are
/// the next turns that would actually begin after extra turns, skipped turns,
/// shared-team turns, and controlled-turn cleanup are considered.
pub fn projected_turn_order(state: &GameState, max_slots: usize) -> Vec<PlayerId> {
    if max_slots == 0 {
        return Vec::new();
    }

    let current = super::topology::normalize_shared_turn_recipient(state, state.active_player);
    if max_slots == 1 {
        return vec![current];
    }

    let mut scratch = state.clone();
    let mut slots = vec![current];
    let skip_budget: usize = scratch
        .turns_to_skip
        .iter()
        .map(|&count| count as usize)
        .sum();
    let attempt_cap = max_slots
        .saturating_add(skip_budget)
        .saturating_add(scratch.extra_turns.len())
        .saturating_add(scratch.scheduled_turn_controls.len().saturating_mul(2))
        .saturating_add(16);
    let mut attempts = 0usize;

    // CR 514.2 + CR 613.1b: the live turn ends before any later one begins, and
    // "until end of turn" effects end with it, temporary control of a skip's
    // source included. The preview runs no triggers or turn-based actions.
    // CR 503.1 + CR 614.10a: an upkeep still ahead expires "until your next
    // upkeep" effects, unless it is skipped.
    if scratch.phase < Phase::Upkeep && !should_skip_step_now(&mut scratch, Phase::Upkeep) {
        let active_player = scratch.active_player;
        super::layers::prune_until_next_upkeep_effects(&mut scratch, active_player);
    }
    // CR 500.4 + CR 611.2a: an end step still ahead expires "until the next end
    // step" effects. From the end step on, those still present last until a
    // later one; one added to this turn (CR 500.9) is not seen here.
    if scratch.phase < Phase::End {
        let active_player = scratch.active_player;
        super::layers::prune_until_next_end_step_effects(&mut scratch, active_player);
    }
    end_projected_turn(&mut scratch);

    while slots.len() < max_slots && attempts < attempt_cap {
        attempts += 1;

        if !begin_projected_turn(&mut scratch) {
            continue;
        }
        let active_player = scratch.active_player;
        slots.push(active_player);

        // CR 503.1 + CR 514.2: durations that end at this projected turn's upkeep or cleanup end
        // before the next turn is selected.
        // The upkeep skip is judged on the settled board, and uses up a
        // one-shot skip on the scratch state as live play does (CR 614.10a).
        if !should_skip_step_now(&mut scratch, Phase::Upkeep) {
            super::layers::prune_until_next_upkeep_effects(&mut scratch, active_player);
        }
        super::layers::prune_until_next_end_step_effects(&mut scratch, active_player);
        end_projected_turn(&mut scratch);
    }

    slots
}

/// Ends the turn of `scratch`, a copy, without doing anything in it.
fn end_projected_turn(scratch: &mut GameState) {
    super::layers::prune_end_of_turn_effects(scratch);
    end_turn_limited_combat_phase_skips(scratch);
    // CR 500.7 + CR 611.2a: what is bound to a current extra turn ends with it.
    if let Some(ended) = scratch.current_extra_turn.take() {
        retire_granted_turn_transients(scratch, ended);
        retire_granted_turn_restrictions(scratch, ended);
    }
    super::layers::flush_layers(scratch);
}

/// Moves `scratch`, a copy whose turn has ended, on to the next turn, and says whether it begins.
fn begin_projected_turn(scratch: &mut GameState) -> bool {
    let completed_player = scratch.active_player;
    let completed_turn_key =
        super::topology::normalize_shared_turn_recipient(scratch, completed_player);
    if scratch.turn_decision_controller.is_some() {
        // CR 614.10a + CR 724.1: "next turn" control releases when that
        // controlled turn is complete; any granted follow-up extra turn is
        // scheduled before the next turn is selected.
        if let Some(idx) = turn_control::active_scheduled_control_index(
            scratch,
            completed_turn_key,
            ControlWindow::NextCombatPhase,
        ) {
            turn_control::release_control_at(scratch, idx);
        }
        let grant_extra_turn_after = turn_control::active_scheduled_control_index(
            scratch,
            completed_turn_key,
            ControlWindow::NextTurn,
        )
        .map(|idx| turn_control::release_control_at(scratch, idx).grant_extra_turn_after)
        .unwrap_or(false);
        if grant_extra_turn_after {
            let mut preview_events = Vec::new();
            enqueue_extra_turn(
                scratch,
                completed_player,
                completed_turn_key,
                &mut preview_events,
            );
        }
        scratch.active_full_turn_control = None;
        scratch.active_combat_phase_control = None;
        turn_control::recompute_active_player_control(scratch);
    }

    scratch.turn_number += 1;

    // CR 500.7: extra turns are LIFO; resume after the specified-turn anchor.
    let (next_active, extra_turn) = select_next_turn_after_completion(scratch, completed_player);
    let is_extra_turn = extra_turn.is_some();
    scratch.active_player = next_active;

    // CR 614.10: a skipped turn never emits a display slot. Leave the
    // cursor on the skipped would-be active player so the next attempt
    // mirrors `start_next_turn` recursion.
    let skip_player =
        super::topology::normalize_shared_turn_recipient(scratch, scratch.active_player);
    let idx = skip_player.0 as usize;
    if idx < scratch.turns_to_skip.len() && scratch.turns_to_skip[idx] > 0 {
        scratch.turns_to_skip[idx] -= 1;
        return false;
    }

    // CR 614.1b + CR 614.10: condition-gated skip replacements can prevent
    // the turn before it starts. This is a read-only probe; no replacement
    // state or event log is mutated for the source state.
    if replacement::begin_turn_would_be_prevented(scratch, scratch.active_player, is_extra_turn) {
        return false;
    }

    // CR 724.1: activate a full-turn control only after a non-skipped turn
    // actually begins. Newest matching scheduled control wins.
    let active_turn_key =
        super::topology::normalize_shared_turn_recipient(scratch, scratch.active_player);
    turn_control::activate_scheduled_control(scratch, active_turn_key, ControlWindow::NextTurn);
    scratch.active_combat_phase_control = None;
    turn_control::recompute_active_player_control(scratch);

    // CR 611.2a + CR 503.1 + CR 514.2: durations that end at this projected
    // turn's start, upkeep or cleanup end before the next turn is selected.
    let active_player = scratch.active_player;
    super::layers::prune_until_next_turn_effects(scratch, active_player);
    super::layers::flush_layers(scratch);
    true
}

/// A step or main phase still to come, and whether it begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepAhead {
    pub step: Phase,
    /// CR 805.4: whether it is in a turn of the player it was asked for.
    pub own_turn: bool,
    /// CR 614.10a: false when it, its phase or its turn is skipped.
    pub begins: bool,
}

/// The most turns [`steps_ahead`] looks at.
const MOST_TURNS_AHEAD: usize = 8;

/// CR 500.1 + CR 500.7 + CR 614.10a: the steps after the one in progress up to the next turn of an
/// opponent of `player`'s that begins; before the end step of an opponent's turn, only the rest of
/// that turn. A skipped combat phase is its beginning alone. `None` when a choice or a later turn
/// decides them.
pub fn steps_ahead(state: &GameState, player: PlayerId) -> Option<Vec<StepAhead>> {
    let is_opposing = |state: &GameState| super::players::is_opponents_turn(state, player);
    let ends_here = is_opposing(state) && state.phase < Phase::End;
    let mut cursor = state.clone();
    let mut steps = Vec::new();
    let mut in_turn = true;
    for _ in 0..MOST_TURNS_AHEAD {
        if in_turn {
            let own_turn = super::players::is_turn_player(&cursor, player);
            loop {
                let (step, begins) = match project_step(&mut cursor) {
                    ProjectedStep::Begins(step) => (step, true),
                    ProjectedStep::Skipped(step) => (step, false),
                    ProjectedStep::TurnEnds => break,
                    ProjectedStep::Unknown => return None,
                };
                steps.push(StepAhead {
                    step,
                    own_turn,
                    begins,
                });
                let active = cursor.active_player;
                match step {
                    Phase::Upkeep if begins => {
                        super::layers::prune_until_next_upkeep_effects(&mut cursor, active);
                    }
                    Phase::End if begins => {
                        super::layers::prune_until_next_end_step_effects(&mut cursor, active);
                    }
                    _ => continue,
                }
                super::layers::flush_layers(&mut cursor);
            }
            if ends_here {
                return Some(steps);
            }
            end_projected_turn(&mut cursor);
        }
        in_turn = begin_projected_turn(&mut cursor);
        let own_turn = super::players::is_turn_player(&cursor, player);
        if !in_turn {
            steps.extend(PHASE_ORDER.map(|step| StepAhead {
                step,
                own_turn,
                begins: false,
            }));
            continue;
        }
        if is_opposing(&cursor) {
            return Some(steps);
        }
        cursor.phase = Phase::Untap;
        cursor.combat = None;
        discard_scheduled_units(&mut cursor);
        let begins = !should_skip_step_now(&mut cursor, Phase::Untap);
        steps.push(StepAhead {
            step: Phase::Untap,
            own_turn,
            begins,
        });
    }
    None
}

/// Begin the next player's turn (CR 500.1 / CR 101.4 seat order).
pub fn start_next_turn(state: &mut GameState, events: &mut Vec<GameEvent>) {
    assert!(
        state.stack.is_empty()
            && state.resolution_stack.is_empty()
            && state.resolving_stack_entry.is_none()
            && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "start_next_turn requires an empty stack, no pending resolution carrier, and a settled \
         Priority window (turn {}, phase {:?}, stack {}, waiting_for {:?}, carrier {:?}, \
         resolution_stack {:?})",
        state.turn_number,
        state.phase,
        state.stack.len(),
        state.waiting_for,
        state.resolving_stack_entry,
        state.resolution_stack,
    );
    // CR 502.2 + CR 502.2a + CR 732.2: the next untap step checks the turn ending here. Record
    // the most spells any one of its active players cast before a skipped turn (CR 500.11 +
    // CR 614.10) restarts the boundary below with another `active_player`.
    day_night::record_previous_turn(state);
    let windows: Vec<(PlayerId, bool)> = state
        .loop_keys_held
        .keys()
        .map(|&seat| (seat, state.records_loops_for(seat)))
        .collect();
    begin_next_turn(state, events);
    // CR 102.1 + CR 805.4a + CR 733.2a: a hold scoped to some players' turns opens or closes its
    // window here with no message from its seat, so the window's evidence ends at the boundary.
    for (seat, open) in windows {
        if state.records_loops_for(seat) != open {
            super::play_trace::key_edge(state, seat);
        }
    }
}

/// The turn boundary after [`start_next_turn`]'s check and day/night record. A skipped turn
/// (CR 614.10) restarts here, so the record keeps naming the turn that actually ended.
fn begin_next_turn(state: &mut GameState, events: &mut Vec<GameEvent>) {
    // CR 805.4b: defensively drop any stale draw-step queue entries. The
    // queue is normally drained to empty before a turn ends, but a turn
    // ended early (e.g. `Effect::EndTheTurn` — Time Stop, Obeka) could in
    // principle leave it non-empty; without this it would be wrongly
    // resumed at the START of the next turn's Draw step instead of being
    // re-seeded for the new active player.
    state.pending_team_draw_step.clear();
    state.pending_draw_step_teams.clear();

    let completed_player = state.active_player;
    let completed_turn_key =
        super::topology::normalize_shared_turn_recipient(state, completed_player);
    if state.turn_decision_controller.is_some() {
        // CR 724.1: A full-turn (NextTurn) control ends at the boundary of the
        // turn it governed — route every removal through the single release
        // authority. CR 724.1b: a NextCombatPhase entry for this player is LEFT
        // IN PLACE (it binds to a combat phase, not a turn, and carries until the
        // player actually takes a combat phase). Match the active effect's
        // controller+timestamp identity so a future control for the same target
        // remains scheduled (CR 724.1a).
        if let Some(idx) = turn_control::active_scheduled_control_index(
            state,
            completed_turn_key,
            ControlWindow::NextCombatPhase,
        ) {
            turn_control::release_control_at(state, idx);
        }
        let grant_extra_turn_after = turn_control::active_scheduled_control_index(
            state,
            completed_turn_key,
            ControlWindow::NextTurn,
        )
        .map(|idx| turn_control::release_control_at(state, idx).grant_extra_turn_after)
        .unwrap_or(false);
        if grant_extra_turn_after {
            enqueue_extra_turn(state, completed_player, completed_turn_key, events);
        }
        // CR 724.1 + CR 724.2: every active window on the completed turn is done.
        // This also covers an effect that ended the turn during combat; an
        // inactive carried NextCombatPhase schedule remains untouched.
        state.active_full_turn_control = None;
        state.active_combat_phase_control = None;
        turn_control::recompute_active_player_control(state);
    }

    // CR 500.7 + CR 603.7a: the granted extra turn that just ended (if any) is
    // over; a trigger still bound to it never reached its step and can never
    // fire. Retired before the skip recursion below re-enters this function.
    if let Some(ended) = state.current_extra_turn.take() {
        retire_granted_turn_triggers(state, ended);
        retire_granted_turn_transients(state, ended);
        retire_granted_turn_restrictions(state, ended);
    }

    state.turn_number += 1;

    // CR 500.7: Determine the active player and whether this turn is an *extra*
    // turn (LIFO-popped from `state.extra_turns`) or a natural turn. When the
    // extra-turn queue drains, resume after the latched specified-turn anchor
    // (not after the last extra-turn taker). `is_extra_turn` flows into the
    // replacement pipeline so condition-gated skip effects (e.g., Stranglehold)
    // can observe it.
    // Read before the selection below takes the latched extra-turn anchor.
    let turn_order_from = state.extra_turn_sequence_anchor.unwrap_or(completed_player);
    let (next_active, extra_turn) = select_next_turn_after_completion(state, completed_player);
    let is_extra_turn = extra_turn.is_some();
    if !is_extra_turn {
        expire_passed_departed_players_turn_durations(state, turn_order_from, next_active);
    }
    state.active_player = next_active;

    // CR 614.10: Simple turn-skip counter (effect-based, e.g., Meditate, Eater of
    // Days). This is a fast path for "you skip your next turn" that doesn't need
    // the replacement pipeline — there's no event-context predicate to evaluate.
    let skip_player = super::topology::normalize_shared_turn_recipient(state, state.active_player);
    let idx = skip_player.0 as usize;
    if idx < state.turns_to_skip.len() && state.turns_to_skip[idx] > 0 {
        state.turns_to_skip[idx] -= 1;
        // CR 614.10a + CR 603.7a: a skipped granted turn is never begun, so a
        // trigger bound to it can never fire.
        if let Some(skipped) = extra_turn {
            retire_granted_turn_triggers(state, skipped);
            retire_granted_turn_transients(state, skipped);
            retire_granted_turn_restrictions(state, skipped);
        }
        // Recursively start the next turn (skipping this one entirely).
        return begin_next_turn(state, events);
    }

    // CR 614.1b + CR 614.10: Route turn-start through the replacement pipeline so
    // condition-gated skip replacements (Stranglehold's "skip extra turns") can
    // prevent the turn. `ShieldKind::None` (default) means these permanent statics
    // are never consumed — they fire whenever their predicate matches.
    let proposed = ProposedEvent::begin_turn(state.active_player, is_extra_turn);
    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Prevented => {
            // CR 614.10: Turn skipped entirely — restart for the next player.
            // CR 614.10a + CR 603.7a: as with the counter skip above, a trigger
            // bound to the skipped granted turn can never fire.
            if let Some(skipped) = extra_turn {
                retire_granted_turn_triggers(state, skipped);
                retire_granted_turn_transients(state, skipped);
                retire_granted_turn_restrictions(state, skipped);
            }
            return begin_next_turn(state, events);
        }
        ReplacementResult::Execute(_) => {
            // Normal path — turn proceeds.
        }
        ReplacementResult::NeedsChoice(_) => {
            // CR 614.1b: Skip replacements are mandatory — no Optional BeginTurn
            // replacement should ever reach here. If a parser bug routes one here,
            // clear the pending choice and proceed rather than stalling turn flow.
            state.pending_replacement = None;
            debug_assert!(
                false,
                "BeginTurn replacement unexpectedly returned NeedsChoice"
            );
        }
    }

    // CR 500.7 + CR 603.7a: the turn has committed (past both skip returns), so
    // a granted extra turn is now the turn in progress. A legacy entry saved
    // without an id names no minted turn and binds nothing.
    state.current_extra_turn = extra_turn.filter(|id| *id != ExtraTurnId::default());
    expire_beginning_team_departed_turn_durations(state, state.active_player);

    // CR 500: Track per-player turn count for "your Nth turn of the game" conditions.
    state.players[state.active_player.0 as usize].turns_taken += 1;
    // CR 613.4a + CR 604.3: `turns_taken` is a layer-7a characteristic-defining
    // input (Control Win Condition: "power and toughness are each equal to the
    // number of turns you've taken this game", `QuantityRef::TurnsTaken`). Advancing
    // the count changes that CDA's derived P/T, so the layer cache must be
    // invalidated here — otherwise a clean cache would keep the stale value until an
    // unrelated effect happens to dirty it. Mirrors the counter-ledger expiry
    // invalidation below; unconditional because the increment always changes state.
    state.layers_dirty.mark_full();

    // CR 311.5 / CR 312.4 / CR 901.6: the planar controller is normally whoever
    // the active player is. The turn has committed here (past both turn-skip
    // early-returns above), so `active_player` is final for this invocation —
    // sync the planar controller (and the active plane's `.controller`) to it.
    // No-op outside a Planechase game.
    crate::game::planechase::set_planar_controller(state, state.active_player, events);

    // CR 724.1: activate a full-turn control when its target begins their turn.
    // A NextCombatPhase entry is NOT activated here — it binds at the target's
    // next BeginCombat (CR 724.2), handled in `finish_enter_phase`.
    let active_turn_key =
        super::topology::normalize_shared_turn_recipient(state, state.active_player);
    turn_control::activate_scheduled_control(state, active_turn_key, ControlWindow::NextTurn);
    state.active_combat_phase_control = None;
    turn_control::recompute_active_player_control(state);

    // Reset priority
    state.priority_player = turn_control::turn_decision_maker(state);
    priority::clear_priority_passes(state);

    // Reset per-turn counters
    // CR 305.2: Reset per-turn land play count.
    state.lands_played_this_turn = 0;
    // CR 901.9 / CR 116.2i: planar die special-action costs reset each turn.
    state.planar_die_actions_this_turn.clear();
    // CR 601.2i + CR 603.4 + CR 800.4i: Latch each player's own spell count for
    // "a player cast two or more spells last turn" (werewolf transform clause)
    // from the per-player cast journal, BEFORE `spells_cast_this_turn_by_player`
    // is cleared below. Every player is latched, including one who has left the
    // game: CR 800.4i lets an effect find actions a departed player took. Both
    // turn-skip early returns precede this statement, so a skipped turn
    // (CR 614.10) never begins and is never latched as a zero-cast turn, and an
    // extra turn (CR 500.7) overwrites the snapshot like any other turn.
    for player in &mut state.players {
        player.spells_cast_last_turn = state
            .spells_cast_this_turn_by_player
            .get(&player.id)
            .map_or(0, |records| {
                u32::try_from(records.len()).unwrap_or(u32::MAX)
            });
    }
    // CR 500.1: Reset per-turn spell cast counters.
    state.spells_cast_this_turn = 0;
    // CR 700.13: crimes are a per-turn player record.
    for player in &mut state.players {
        player.crimes_committed_this_turn = 0;
    }
    state.triggers_fired_this_turn.clear();
    state.trigger_fire_counts_this_turn.clear();
    state.triggers_fired_this_turn_per_opponent.clear();
    // CR 603.2h: "that turn" — indicated actions reset each turn.
    state.trigger_indicated_actions_this_turn.clear();
    state.activated_abilities_this_turn.clear();
    // CR 400.7: departed per-turn tallies reset with their live twin; the
    // departed per-game table persists like its live counterpart.
    state.departed_activated_abilities_this_turn.clear();
    // CR 602.5b: "Activate only once each turn" crew restriction resets each turn.
    state.crew_activated_this_turn.clear();
    // CR 702.122a: the resolved-crew marker (the AI crew-repeat guard's
    // payoff-in-force authority) is per-turn state; reset it with the cadence set.
    state.crew_resolved_this_turn.clear();
    // CR 702.122c: "crewed ... this turn" — the per-turn crew-payment relation.
    state.crew_history_this_turn.clear();
    // CR 701.14a: "fought this turn" is per-turn history.
    state.creatures_fought_this_turn.clear();
    reset_loyalty_activation_counts(state);
    // CR 606.1 + CR 603.4: Per-player loyalty-activation history is a CR 603.4
    // "this turn" record. The cap-raising grant from
    // `Effect::GrantExtraLoyaltyActivations` (The Chain Veil class) is bounded
    // to the same turn, so both maps clear together at turn start.
    state.loyalty_abilities_activated_this_turn.clear();
    state.extra_loyalty_activations_this_turn.clear();
    // CR 701.43d: the "exerted this turn" record gates the linked "when you do"
    // trigger to once per turn; reset it alongside the other per-turn trackers.
    state.exerted_this_turn.clear();
    // CR 514 + CR 603.4: Per-ability per-turn resolution counter resets at turn
    // boundary alongside other "this turn" trackers (mirrors the cleanup of
    // `trigger_fire_counts_this_turn`).
    state.ability_resolutions_this_turn.clear();
    // CR 603.4 + CR 607.1c: "added mana with this ability this turn" is a
    // per-turn record; it resets with the other "this turn" trackers.
    state.triggered_abilities_added_mana_this_turn.clear();
    state.reset_once_per_turn_permissions();
    // P1 retention policy (not a CR rule): the resolved-rules provenance
    // journal only has consumers within a payment/announcement window, and a
    // turn transition cannot begin with a payment in flight (the stack is
    // empty, prompts are settled, and mana pools drained at step end per
    // CR 106.4). Truncating here bounds journal growth to one turn until the
    // CR 734 settlement consumer defines the real retention window.
    state.reset_resolved_rules_journal();
    // CR 514.2 + CR 500.7 + CR 805.4a: the turn has committed here (both turn-skip
    // gates returned above). Arm "until the end of that player's next turn"
    // prohibitions and casting permissions now, not at the untap step: a skipped
    // untap step (Stasis, SkipNextStep) still begins this turn. Idempotent. After
    // the journal reset, so the prohibitions' arming is journaled in the turn it
    // begins.
    arm_next_turn_restrictions(state, state.active_player);
    super::layers::arm_grantee_next_turn_casting_permissions(state, state.active_player);
    // CR 602.2: Reset the per-turn activated-ability journal ("the first
    // activated ability you activate each turn", Professor Hojo).
    state.abilities_activated_this_turn_by_player.clear();
    // CR 601.2a + CR 113.6b: Reset the rolling list of cards exiled with each
    // tracked source this turn. It is a turn-scoped slice; the persistent
    // `exile_links` pool is untouched and continues to back the open-ended
    // "cards exiled with ~" filter for sources without a per-turn cap.
    state.cards_exiled_with_source_this_turn.clear();
    // CR 608.2e: a paused fan-out's control-change capture outlives its link
    // only until its resolution ends, and no resolution spans a turn boundary.
    state.control_change_captures.clear();
    // CR 702.94a: Reset per-player first-card-drawn-this-turn tracking for miracle.
    state.first_card_drawn_this_turn.clear();
    state.cards_drawn_this_turn.clear();
    // CR 702.94a: Any miracle offers that outlived priority without being
    // flushed are stale (the "first card drawn this turn" condition no longer
    // applies after the turn ends). Drop them so we never surface a prompt for
    // a card drawn last turn.
    state.pending_miracle_offers.clear();
    state.spells_cast_this_turn_by_player.clear();
    state.lands_played_this_turn_by_player.clear();
    state.players_who_searched_library_this_turn.clear();
    state.player_actions_this_turn.clear();
    state.players_attacked_this_step.clear();
    state.players_attacked_this_turn.clear();
    state.attacking_creatures_this_turn.clear();
    state.attacked_defenders_this_turn.clear();
    state.attacked_players_directly_this_turn.clear();
    state.creature_attacked_defenders_this_turn.clear();
    state.steps_started_this_turn.clear();
    // CR 614.10 + CR 614.10a + CR 500.11: A turn-scoped combat skip that was
    // bound (`active`) to this player's PREVIOUS (now-ended) turn is satisfied —
    // release the binding so this new turn has normal combat unless another
    // pending skip rebinds below. `idx` is the player whose turn is beginning.
    // Only the `active` binding is cleared — any still-`pending` skips have not
    // yet bound to a turn and must survive (CR 614.10a: the second of two stacked
    // skips waits for the next occurrence), to be promoted below if this turn
    // isn't itself skipped.
    if let Some(slot) = state.combat_phase_skip_next_turn.get_mut(idx) {
        slot.active = false;
    }
    state.creatures_attacked_this_turn.clear();
    state.attacker_declarations_this_turn.clear();
    state.creatures_blocked_this_turn.clear();
    state.creature_blocked_attackers_this_turn.clear();
    state.players_who_created_token_this_turn.clear();
    // CR 705.3: a new turn reopens each player's "first time you flip … each
    // turn" window.
    state.players_who_flipped_coins_this_turn.clear();
    state.created_tokens_this_turn.clear();
    // CR 122.6 + CR 514.2: The `counter_added_this_turn` ledger backs the
    // turn-scoped `CountersPutOnThisTurn` filter predicate (CR 122.6 look-back),
    // which feeds continuous statics such as Kid Loki's hexproof grant. Those
    // "this turn" effects end at cleanup (CR 514.2), so clearing the ledger
    // changes layer-relevant state. Route the expiry through the layer
    // invalidation authority — mirroring the turn-boundary continuous-effect
    // prunes (`prune_until_next_turn_effects`) — guarded on a non-empty ledger so
    // we only invalidate when something actually depended on it; otherwise a
    // static that gained a keyword from a counter placed last turn stays cached.
    if !state.counter_added_this_turn.is_empty() {
        state.layers_dirty.mark_full();
    }
    state.counter_added_this_turn.clear();
    state.players_who_discarded_card_this_turn.clear();
    state.cards_discarded_this_turn_by_player.clear();
    state.players_who_sacrificed_artifact_this_turn.clear();
    state.sacrificed_permanents_this_turn.clear();
    state.zone_changes_this_turn.clear();
    // CR 603.10: keyed by the ledger index cleared above.
    state.battlefield_entry_observations.clear();
    state.instruction_boundary_marks.clear();
    state.batched_zone_change_trigger_fired.clear();
    state.battlefield_entries_this_turn.clear();
    // CR 514.2 + CR 400.7: the cleanup step is where "this turn" state ends, which is the authority
    // for this reset; CR 400.7 names the two ledgers above that it defends. Defence in depth only —
    // a parked token battlefield entry is realized within the action that settles, and every
    // prompt-abandonment path clears it, so none should reach a turn boundary. One that did would
    // write its row onto the NEXT turn's freshly cleared ledger — an "entered this turn" answer for
    // an entry that happened last turn. Mirrors the `deferred_entry_events` clears in
    // `elimination.rs` / `scenario_db.rs`.
    state.pending_token_battlefield_entry = None;
    // CR 701.26 + CR 603.4: reset per-object tap counts so "first time it became
    // tapped this turn" intervening-ifs start fresh each turn.
    state.object_tap_count_this_turn.clear();
    // CR 122.1 + CR 603.4: reset per-object counter-placement occurrence counts so
    // "first time counters have been put on it this turn" intervening-ifs start
    // fresh each turn (mirrors the tap sibling).
    state.object_counter_placement_count_this_turn.clear();
    // CR 120.1 + CR 500.1 + CR 500.7 + CR 514.2 + CR 603.4 + CR 614.10 + CR 800.4i:
    // Latch the completed turn's damage ledger for TurnWindow::LastTurn queries
    // while starting the new turn with an empty `damage_dealt_this_turn`.
    // Both turn-skip early returns precede this line, so a skipped turn
    // (CR 614.10) never overwrites the ledger, while an extra turn (CR 500.7)
    // rotates it normally. Departed players' records remain intact (CR 800.4i).
    *state.damage_dealt_last_turn = std::mem::take(&mut state.damage_dealt_this_turn);
    // CR 702.110b + CR 514: Clear the exploit ledger at cleanup.
    state.creatures_exploited_this_turn.clear();
    // CR 702.173a + CR 514: Clear the Freerunning eligibility ledger at
    // cleanup. CR 702.173a's "was dealt combat damage this turn" predicate
    // is turn-scoped, so the ledger must reset on the turn boundary.
    state
        .assassin_or_commander_dealt_combat_damage_this_turn
        .clear();
    // CR 702.76a + CR 514: Clear the Prowl creature-type ledger at cleanup — its
    // "was dealt combat damage this turn" predicate is turn-scoped too.
    state.creature_types_dealt_combat_damage_this_turn.clear();
    // CR 500.8: Clear any leftover extra phases from the previous turn.
    retire_added_combat_transients(state, None);
    state.extra_phases.clear();
    // CR 500.8: inserted-unit records are per-turn state; clear them on the
    // turn boundary. (Note: `turn_direction` is durable and is deliberately NOT
    // reset here — CR 103.1.)
    super::effects::edit_extra_phase_resume(state, Vec::clear);
    // CR 500.8 + CR 603.7b: a "that combat" trigger names a phase added to the
    // turn that just ended. Whether that phase began or was discarded
    // (CR 725.1d, CR 725.2d), it can no longer begin, so the trigger can never
    // fire; remove it with the turn's scheduled phases.
    let (expired, survivors): (Vec<_>, Vec<_>) = std::mem::take(&mut state.delayed_triggers)
        .into_iter()
        .partition(|trigger| {
            matches!(
                trigger.condition,
                DelayedTriggerCondition::AtBeginningOfAddedPhase { .. }
            )
        });
    state.delayed_triggers = survivors;
    for trigger in expired {
        super::lifecycle::record_delayed_terminal(
            trigger.provenance.firing(),
            super::lifecycle::DelayedTerminalDisposition::CleanupExpired,
        );
    }
    // CR 511.3 / CR 725.1d: Defensive reset of any combat attacker restriction
    // that may not have been cleared via the normal EndCombat or EndTheTurn
    // path (e.g., edge cases in ruleset extensions). The authoritative clear is
    // in Phase::EndCombat and end_turn_to_cleanup; this is the belt-and-suspenders
    // reset so stale restrictions never survive across turn boundaries.
    state.current_added_combat = None;
    state.current_combat_attacker_restriction = None;
    state.current_combat_attacker_restriction_source = None;
    // CR 700.14: Reset cumulative mana spent on spells for Expend triggers.
    state.mana_spent_on_spells_this_turn.clear();
    // CR 614.1c: Pending ETB counters are turn-scoped (e.g., "this turn" effects).
    state.pending_etb_counters.clear();
    state.modal_modes_chosen_this_turn.clear();
    // CR 603.4: the completed turn just ended for its shared-turn key, so
    // every recipient's "since your last turn ended" window restarts empty.
    // Other players' windows keep accumulating. Degrades to the completed
    // player alone when the format has no shared team turns.
    let window_reset_key = completed_turn_key;
    let window_reset: Vec<PlayerId> = state
        .players
        .iter()
        .map(|candidate| candidate.id)
        .filter(|id| {
            super::topology::normalize_shared_turn_recipient(state, *id) == window_reset_key
        })
        .collect();
    for player in &mut state.players {
        if window_reset.contains(&player.id) {
            player.opponent_spells_cast_since_own_last_turn = 0;
        }
        player.has_drawn_this_turn = false;
        player.lands_played_this_turn = 0;
        player.life_gained_this_turn = 0;
        // CR 603.4: Snapshot life lost before reset for "lost life during their last turn" conditions.
        player.life_lost_last_turn = player.life_lost_this_turn;
        player.life_lost_this_turn = 0;
        player.energy_paid_or_lost_this_turn = 0;
        player.descended_this_turn = false;
        // CR 603.4: Snapshot draws before reset for "if you drew a card last
        // turn" conditions, mirroring the life-lost snapshot above.
        player.cards_drawn_last_turn = player.cards_drawn_this_turn;
        player.cards_drawn_this_turn = 0;
        // CR 121.1 + CR 504.1: Per-step counter is also reset at turn start so
        // a fresh turn always begins with `cards_drawn_this_step == 0` (the
        // step-transition reset in `advance_phase` covers within-turn step
        // boundaries; this covers the Cleanup→Untap turn boundary and
        // mid-turn extra-turn insertions).
        player.cards_drawn_this_step = 0;
        player.speed_trigger_used_this_turn = false;
        player.bending_types_this_turn.clear();
    }

    // CR 614.10 + CR 614.10a + CR 500.11: Bind one pending turn-scoped combat
    // skip to this turn now that the active player's first non-skipped turn has
    // actually begun. This runs AFTER the per-turn reset region (so the `active`
    // flag it sets is not immediately re-cleared) and AFTER the `turns_to_skip`
    // fast-path early-return above (so per CR 614.10a the skip binds only to a
    // turn that isn't itself skipped). Consume one `pending` skip and mark the
    // turn `active`; any remaining pending skips wait for subsequent turns. While
    // `active`, the replacement layer prevents every combat phase of this turn.
    if let Some(slot) = state.combat_phase_skip_next_turn.get_mut(idx) {
        if slot.pending > 0 {
            slot.pending -= 1;
            slot.active = true;
        }
    }

    let active = state.active_player;
    clear_summoning_sickness_controlled_by(state);

    // CR 102.1 + CR 500.1: resolve each auto-pass boundary against the turn now
    // beginning. EndOfCurrentTurn clears at every turn start (its turn has
    // ended); MyNextTurnStart persists through opponents' turns and clears only
    // when the session owner's own next turn begins. CR 805.4 + CR 805.4a: a
    // shared team takes one turn, so that comparison is representative to
    // representative — a teammate's boundary clears when the TEAM's next turn
    // begins. (An individual seat is its own representative, preserving the
    // single-player behavior exactly.)
    // UntilStackEmpty is turn-agnostic and untouched. If the owner's next turn
    // is skipped (the `turns_to_skip` fast-path returns before this point),
    // MyNextTurnStart clears at the next non-skipped turn start — matching how
    // EndOfCurrentTurn already interacts with skips.
    let active_rep = super::topology::priority_pass_representative(state, active);
    let representatives: std::collections::BTreeMap<PlayerId, PlayerId> = state
        .auto_pass
        .keys()
        .map(|&pid| {
            (
                pid,
                super::topology::priority_pass_representative(state, pid),
            )
        })
        .collect();
    state.auto_pass.retain(|&pid, mode| match mode {
        AutoPassMode::UntilStackEmpty { .. } => true,
        AutoPassMode::UntilTurnBoundary { until } => match *until {
            TurnBoundary::EndOfCurrentTurn => false,
            TurnBoundary::MyNextTurnStart => representatives
                .get(&pid)
                .is_none_or(|&rep| rep != active_rep),
        },
    });
    // No record survives the turn: a live one lost its request above, and a
    // kept window has none.
    state
        .pass_turn_shortcuts
        .retain(|pid, record| state.auto_pass.get(pid) == Some(&record.mode));
    // Product rule for the AutoPass preference (not a CR rule; CR 117.3d is the
    // pass it makes, CR 805.4 + CR 805.4a make a team's turn each member's turn):
    // it ends for the side whose turn now begins, past both turn-skip returns above.
    priority::expire_standing_auto_pass_for_turn(state);

    events.push(GameEvent::TurnStarted {
        player_id: state.active_player,
        turn_number: state.turn_number,
    });
}

/// CR 606.3: The "loyalty ability once per turn" limit is a property of the
/// permanent ("no player has previously activated a loyalty ability of that
/// permanent that turn"), not its controller. It resets at the start of every
/// turn for every planeswalker regardless of who controls it.
/// CR 514.2: "this turn" effects end, so a permanent-scoped extra-activation
/// grant (`Effect::GrantExtraLoyaltyActivations { target: SelfRef }`) is cleared
/// with the count it extends. No loyalty ability can be activated between the
/// cleanup step and this sweep (CR 606.3 needs a main phase).
/// Objects whose count and grant are already zero are not written, so they stay
/// shared with clones of the state.
fn reset_loyalty_activation_counts(state: &mut GameState) {
    state.objects.update_where(
        |_, obj| {
            obj.loyalty_activations_this_turn != 0 || obj.extra_loyalty_activations_this_turn != 0
        },
        |_, obj| {
            obj.loyalty_activations_this_turn = 0;
            obj.extra_loyalty_activations_this_turn = 0;
        },
    );
}

/// CR 302.6: At the start of a player's turn, any permanent they have
/// controlled continuously since before this moment has now been under
/// their control "since that player's most recent turn began" — clear
/// summoning sickness. CR 805.4 + CR 805.4a: when this sweep runs on a shared
/// team turn, it covers every living member of the active team.
/// Objects the sweep does not change are not written, so they stay shared
/// with clones of the state.
fn clear_summoning_sickness_controlled_by(state: &mut GameState) {
    // CR 805.4 + CR 805.4a: whose turn it is comes from the single authority
    // (`players::turn_players`) — every living member of the active team on a
    // shared turn, only the active player otherwise.
    let clear_for: Vec<PlayerId> = super::players::turn_players(state);
    state.objects.update_where(
        |_, obj| clear_for.contains(&obj.controller) && obj.summoning_sick,
        |_, obj| {
            if clear_for.contains(&obj.controller) && obj.summoning_sick {
                obj.summoning_sick = false;
            }
        },
    );
}

/// CR 502.1 + CR 502.3: During the untap step, first the phasing turn-based
/// action runs (CR 702.26a), then the active player untaps each permanent
/// they control. CR 702.26m: If the untap step is skipped, phasing is also
/// skipped — callers must gate this whole function on `should_skip_step`.
pub fn execute_untap(state: &mut GameState, events: &mut Vec<GameEvent>) {
    execute_untap_with_choices(state, events, &HashSet::new());
}

/// CR 502.3 + CR 500.5: how completing the untap step ended, returned by
/// [`begin_untap_step`].
#[derive(Debug)]
pub enum UntapCompletion {
    /// CR 502.3: the active player determines optional declines (`UntapChoice`) or
    /// the capped group (`ChooseUntapSubset`). The CR 502.1 + CR 502.2 actions have
    /// already run and must not run again; the untap has not run.
    Determination(Box<WaitingFor>),
    /// The untap ran and the turn left the untap step.
    Advanced,
    /// The untap ran, but leaving the untap step ends the turn while a
    /// resolution is live, so the leave waits for settlement (see
    /// [`advance_phase_once`]). The step is still in progress; its untap must
    /// not run again, and the leave is retried once the resolution settles.
    LeaveDeferred,
}

/// CR 502.3 + CR 805.4: find the first active-turn player (optionally strictly
/// after `after` in `turn_players` order) who controls a tapped permanent with
/// `MayChooseNotToUntap`.
pub(crate) fn next_untap_choice_after(
    state: &GameState,
    after: Option<PlayerId>,
) -> Option<(PlayerId, Vec<ObjectId>)> {
    let turn_players = super::players::turn_players(state);
    let start_idx = match after {
        None => 0,
        Some(done) => turn_players
            .iter()
            .position(|&p| p == done)
            .map_or(turn_players.len(), |idx| idx + 1),
    };
    for &player in &turn_players[start_idx..] {
        let candidates = untap_choice_candidates(state, player);
        if !candidates.is_empty() {
            return Some((player, candidates));
        }
    }
    None
}

/// CR 502.1 + CR 502.2 + CR 502.3: run the untap step from its first turn-based action.
/// Phasing, the phase-in reconciliation, the day/night check and the layer flush happen
/// exactly once, before either CR 502.3 determination reads the board, so a permanent that
/// phased in, or that the designation turned over, is the one the active player determines
/// about (CR 502.3). A determination's answer resumes at [`resume_untap_step`], which does
/// not repeat them.
/// Both determinations it can raise record `UntapStepProgress::AfterTurnBasedActions`.
pub fn begin_untap_step(state: &mut GameState, events: &mut Vec<GameEvent>) -> UntapCompletion {
    perform_untap_step_turn_based_actions(state, events);
    // CR 502.3 + CR 805.4: on a shared team turn every living member of the
    // active team determines which permanents they control will untap.
    if let Some((player, candidates)) = next_untap_choice_after(state, None) {
        return UntapCompletion::Determination(Box::new(WaitingFor::UntapChoice {
            player,
            candidates,
            chosen_not_to_untap: Vec::new(),
            progress: UntapStepProgress::AfterTurnBasedActions,
        }));
    }
    resume_untap_step(state, events, HashSet::new())
}

/// CR 502.3: Bridge between the optional-decline prompt (`UntapChoice`) and the
/// untap turn-based action. Given the permanents the player has chosen not to
/// untap so far, this checks for a `MaxUntapPerType` cap whose eligible group
/// still exceeds its limit. If one exists, it raises
/// `WaitingFor::ChooseUntapSubset` so the active player directly determines
/// which `max` permanents untap (CR 502.3); otherwise it performs the untap
/// with the recorded declines and leaves the untap step, reporting whether the
/// leave committed or was deferred (see [`UntapCompletion`]).
/// This entry resumes after the CR 502.1 + CR 502.2 actions; CR 502.4 grants no
/// priority in between, so those actions must not repeat.
pub fn resume_untap_step(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    chosen_not_to_untap: HashSet<ObjectId>,
) -> UntapCompletion {
    // CR 502.3 + CR 805.4: enforce per-player MaxUntapPerType determinations
    // for every living member of the active team on a shared team turn.
    for player in super::players::turn_players(state) {
        if let Some((group, max)) = max_untap_subset_prompt(state, player, &chosen_not_to_untap) {
            // Persist the declines so the subset resolution can fold the unchosen
            // complement in alongside them when it finally executes the untap.
            state.pending_untap_declines = chosen_not_to_untap.into_iter().collect();
            return UntapCompletion::Determination(Box::new(WaitingFor::ChooseUntapSubset {
                player,
                group,
                max,
                progress: UntapStepProgress::AfterTurnBasedActions,
            }));
        }
    }
    untap_permanents(state, events, &chosen_not_to_untap);
    // CR 500.5: Untap completion owns one committed phase entry;
    // `advance_phase_once` proceeds past any skipped successor.
    match advance_phase_once(state, events) {
        AdvancePhaseOnce::Deferred => UntapCompletion::LeaveDeferred,
        AdvancePhaseOnce::Entry(_) => UntapCompletion::Advanced,
    }
}

/// CR 502.1 + CR 502.2 + CR 502.3: perform the whole untap step, first its
/// phasing and designation actions, then its untap with the recorded declines.
pub fn execute_untap_with_choices(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    chosen_not_to_untap: &HashSet<ObjectId>,
) {
    perform_untap_step_turn_based_actions(state, events);
    untap_permanents(state, events, chosen_not_to_untap);
}

/// CR 117.3a + CR 502.4 + CR 503.1a: hold every ability that `events[event_start..]` triggered
/// during a turn-based action performed as a step or phase begins — the untap step's actions
/// (CR 502.1 + CR 502.2 + CR 502.3), the draw (CR 504.1 + CR 703.4d), the archenemy's scheme
/// action (CR 703.4e + CR 904.9), a Saga's lore counters (CR 703.4f + CR 715.3c), rolling to visit (CR 703.4g),
/// and the state-based check before a step's first batch (CR 704.3). CR 603.3:
/// they go on the stack the next time a player would receive priority, together with that
/// boundary's own triggers (`process_phase_triggers`). CR 603.2c: the occurrences are claimed,
/// so the post-action ordinary scan does not collect them a second time. CR 800.4d is
/// inherited by living in `deferred_triggers`
/// (`elimination::prune_deferred_triggers_for_eliminated_players`).
fn hold_turn_based_action_triggers(
    state: &mut GameState,
    events: &[GameEvent],
    event_start: usize,
) {
    if events.len() == event_start {
        return;
    }
    let first_held = state.deferred_triggers.len();
    super::triggers::collect_unclaimed_triggers_into_deferred(state, events, event_start, None);
    super::triggers::claim_events_for_ordinary_collection(state, events, event_start);
    super::triggers::stamp_deferred_triggers_from(
        state,
        first_held,
        super::triggers::DeferredTriggerBatchOrigin::TurnBasedAction,
    );
}

/// CR 502.1 + CR 502.2: the untap step's first two turn-based actions.
pub(crate) fn perform_untap_step_turn_based_actions(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) {
    let phasing_start = events.len();
    // CR 500.8 + CR 500.9 + CR 500.10: an untap step an effect added — in an
    // added beginning phase, directly after an untap step, or in a phase
    // created to hold it — performs the untap step's turn-based actions, but
    // no turn begins in it.
    let begins_turn = !in_added_unit(state);

    if begins_turn {
        // Phase any phased-out player back in at the start of their next turn.
        // Player phasing is not formally governed by CR 702.26 (permanent-only);
        // this mirrors the permanent behaviour. CR 702.26m: like permanent
        // phasing below, it runs only in an actual untap step, not a skipped one.
        // `UntilNextTurnOf` deadlines retire at natural untap entry in
        // `finish_enter_phase` (after the outgoing cleanup's mana drain), not here.
        super::phasing::execute_untap_step_player_phase_in(state, events);
    }

    // CR 502.1 + CR 702.26a: Phasing happens first, before any permanents
    // untap. Simultaneous phase-in + phase-out for the active player.
    super::phasing::execute_untap_step_phasing(state, events);

    let active = state.active_player;

    if begins_turn {
        // CR 500.4 + CR 500.11: only untap-seam expiry remains here; turn-start
        // retirement of `UntilNextTurnOf` effects, goad/detain and the
        // `ends: Start` delayed trigger lives in `finish_enter_phase` at natural
        // Untap entry, so a skipped untap step still commits it.
        expire_next_turn_durations(state, active);
    } else {
        // CR 500.4: a duration that lasts until the untap step still ends in
        // an added one; a turn deadline does not.
        super::layers::prune_added_untap_step_casting_permissions(state, active);
    }
    // CR 502.1 + CR 702.26a: phasing is the first turn-based action; its triggers
    // wait with the rest of the untap step's triggers until priority.
    hold_turn_based_action_triggers(state, events, phasing_start);

    // CR 502.1 + CR 702.26c + CR 702.145c + CR 702.145f: a permanent that just phased in
    // with a face that disagrees with day or night transforms immediately, not as a
    // state-based action, against the designation phasing found.
    let reconcile_start = events.len();
    super::day_night::keep_faces_in_agreement(state, events);
    // CR 603.10 + CR 701.27f: those transforms' triggers are checked against the objects
    // immediately after them, before CR 502.2 below can turn a permanent back over (Brutal
    // Cathar's "transforms into Brutal Cathar" exists only on the face it turned to).
    // CR 502.4 + CR 503.1a: they wait for the upkeep in the deferred queue; CR 603.2c: the
    // claimed occurrences aren't collected again by this action's post-action scan.
    hold_turn_based_action_triggers(state, events, reconcile_start);
    // CR 502.2 + CR 732.2: second, check the previous turn in every untap step,
    // an added one included (`begins_turn == false`). CR 603.10 + CR 701.27f:
    // collect its transform and CR 732.1a designation triggers before CR 502.3
    // or the upkeep's SBA check can remove their source; CR 502.4 holds them.
    let transition_start = events.len();
    super::day_night::check_day_night_transition(state, events);
    hold_turn_based_action_triggers(state, events, transition_start);
    // CR 613.1 + CR 613.4c + CR 122.1a: a transform writes the new face's printed values and
    // marks layers dirty, so settle them before CR 502.3 reads power, color or type: a
    // Brutal Cathar with a +1/+1 counter is 3/3 when Meekstone decides.
    if state.layers_dirty.is_dirty() {
        super::layers::flush_layers(state);
    }
}

/// CR 502.3 + CR 805.4: the untap step's third turn-based action.
/// Under the shared team turns option, every living member of the active team
/// (`players::turn_players`) untaps their eligible permanents alongside any
/// granted non-turn-player untaps in one simultaneous deduplicated pass.
fn untap_permanents(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    chosen_not_to_untap: &HashSet<ObjectId>,
) {
    let untap_start = events.len();
    let turn_players = super::players::turn_players(state);

    // CR 502.3: Collect object IDs that have a CantUntap transient effect
    // (e.g., "doesn't untap during its controller's next untap step").
    // These permanents skip untapping this step.
    let cant_untap_ids: HashSet<ObjectId> = state
        .transient_continuous_effects
        .iter()
        .filter(|e| {
            e.modifications.iter().any(|m| {
                matches!(
                    m,
                    crate::types::ability::ContinuousModification::AddStaticMode {
                        mode: StaticMode::CantUntap,
                    }
                )
            })
        })
        .filter_map(|e| {
            if let crate::types::ability::TargetFilter::SpecificObject { id } = &e.affected {
                Some(*id)
            } else {
                None
            }
        })
        .collect();

    // CR 502.3 + CR 604.1: Also check permanent-sourced CantUntap statics
    // (including attached-subject Aura restrictions) AND filter-scoped transient
    // CantUntap (CR 611.1 — a spell/effect that installs "creatures don't untap
    // …" by typed/filter target). The `cant_untap_ids` set above only catches
    // SpecificObject transients; this loop covers the printed-static and
    // filter-scoped-transient classes so the actual untap agrees with the
    // cap-prompt group built by `untap_excluded_ids`.
    // CR 502.3 + CR 604.1: hoist the CantUntap existence gate once before the
    // per-permanent scan so the O(N) `check_static_ability` re-scan is skipped
    // for every permanent when no functioning CantUntap static exists
    // (O(N^2) -> O(N) on the every-turn untap step).
    let has_cant_untap_static = static_kind_present(state, StaticModeKind::CantUntap);
    let intrinsic_cant_untap: HashSet<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|obj| turn_players.contains(&obj.controller))
                && ((has_cant_untap_static
                    && super::static_abilities::check_static_ability(
                        state,
                        StaticMode::CantUntap,
                        &super::static_abilities::StaticCheckContext {
                            target_id: Some(*id),
                            ..Default::default()
                        },
                    ))
                    || super::static_abilities::transient_grants_static_mode_to_object(
                        state,
                        *id,
                        &StaticMode::CantUntap,
                    ))
        })
        .collect();

    // CR 502.3 + CR 805.4: Apply `MaxUntapPerType` caps (Smoke / Damping Field /
    // Winter Orb) per active-turn player. Each cap holds excess matching
    // permanents tapped. The player's declines (and CantUntap) already reduce
    // each group; the cap then forces any remaining excess beyond `max` to stay
    // tapped, in deterministic order. This is the authoritative enforcement: it
    // holds whether or not the player was prompted to determine which untap
    // (AI / auto-play paths may not decline).
    let mut max_untap_skipped: HashSet<ObjectId> = HashSet::new();
    let restrictions = max_untap_restrictions(state);
    if !restrictions.is_empty() {
        let mut already_skipped: HashSet<ObjectId> = HashSet::new();
        already_skipped.extend(chosen_not_to_untap.iter().copied());
        already_skipped.extend(cant_untap_ids.iter().copied());
        already_skipped.extend(intrinsic_cant_untap.iter().copied());
        for &player in &turn_players {
            for (filter, max) in &restrictions {
                for id in max_untap_excess(state, player, filter, *max, &already_skipped) {
                    already_skipped.insert(id);
                    max_untap_skipped.insert(id);
                }
            }
        }
    }

    // CR 502.3 + CR 702.26b + CR 805.4: a permanent that phased out earlier in
    // this step (CR 502.1) is treated as though it does not exist, so it is not
    // untapped and stays tapped. Every living member of the active team untaps
    // their eligible permanents except those held tapped by declines, CantUntap
    // (transient or intrinsic), or a MaxUntapPerType cap.
    let mut to_untap: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            state.objects.get(id).is_some_and(|obj| {
                turn_players.contains(&obj.controller) && is_untap_candidate(obj)
            })
        })
        .filter(|id| {
            !chosen_not_to_untap.contains(id)
                && !cant_untap_ids.contains(id)
                && !intrinsic_cant_untap.contains(id)
                && !max_untap_skipped.contains(id)
        })
        .collect();

    // CR 502.3 + CR 113.6: Seedborn-Muse-class grants add other players'
    // permanents to this same untap. "Then they untap them all
    // simultaneously": the active team's permanents and every granted
    // permanent form ONE set, so a permanent named by overlapping grants
    // (Seedborn Muse plus Teferi's emblem) is untapped — or, CR 122.1d, has a
    // stun counter removed instead — exactly once.
    //
    // "Doesn't untap during your untap step" restrictions (Grim Monolith) do
    // not apply to a granted permanent: this is another player's untap step,
    // not its controller's.
    let mut in_set: HashSet<ObjectId> = to_untap.iter().copied().collect();
    to_untap.extend(
        granted_untap_ids(state)
            .into_iter()
            .filter(|id| in_set.insert(*id)),
    );

    for id in to_untap {
        untap_through_replacement(state, id, events);
    }

    // CR 502.3 + CR 805.4: Prune "until controller's next untap step" effects
    // AFTER the untap step has been processed, for every living turn player so
    // each active teammate's frozen permanent skips exactly one untap.
    if turn_players.is_empty() {
        super::layers::prune_controller_untap_step_effects(state, state.active_player);
    } else {
        for &player in &turn_players {
            super::layers::prune_controller_untap_step_effects(state, player);
        }
    }
    // CR 502.3 + CR 502.4: "becomes untapped" triggers also wait for priority.
    hold_turn_based_action_triggers(state, events, untap_start);
}

/// CR 805.4 + CR 805.4a: A teammate's next turn is the team's next shared turn.
fn delayed_trigger_controller_turn(
    state: &GameState,
    controller: PlayerId,
    active: PlayerId,
) -> bool {
    use super::topology::normalize_shared_turn_recipient;

    normalize_shared_turn_recipient(state, controller)
        == normalize_shared_turn_recipient(state, active)
}

/// CR 611.2a + CR 500.4: end the durations whose deadline is the untap-step
/// seam of the turn that is beginning (the opening untap step, never one an
/// effect adds: CR 500.8–500.10): casting permissions, live replacement
/// definitions, shields and restrictions. Turn-start retirement of
/// `UntilNextTurnOf` transient effects and `UntilControllersNextTurn` start
/// delayed triggers lives in `finish_enter_phase` at natural Untap entry (after
/// the outgoing cleanup's mana drain) so a skipped untap step still ends them
/// (CR 500.11).
fn expire_next_turn_durations(state: &mut GameState, active: PlayerId) {
    // CR 500.4 + CR 611.2a: the opening untap expires casting permissions
    // that last until the next turn or until the next untap step.
    super::layers::prune_untap_step_casting_permissions(state, active);
    expire_live_replacement_definitions(
        state,
        |r| matches!(r.expiry, Some(RestrictionExpiry::UntilPlayerNextTurn { player }) if player == active),
    );
    state.withdraw_shields(|r| {
        matches!(r.expiry, Some(RestrictionExpiry::UntilPlayerNextTurn { player }) if player == active)
    });
    state.withdraw_restrictions(|restriction| match restriction {
        GameRestriction::ProhibitActivity { expiry, .. } => {
            matches!(expiry, RestrictionExpiry::UntilPlayerNextTurn { player } if *player == active)
        }
        // Not untap-anchored — CantEnterBattlefieldFrom expires at cleanup
        // (CR 514.2), withdrawn by `execute_cleanup`.
        GameRestriction::DamagePreventionDisabled { .. }
        | GameRestriction::CantEnterBattlefieldFrom { .. } => false,
    });
}

/// CR 611.2a + CR 603.7b + CR 805.4: A `WheneverEvent` delayed trigger with a
/// stated "until your next turn" duration ends at the START of its controller's
/// next turn (before priority), not at cleanup (CR 514.2). Called from
/// `finish_enter_phase` at a natural Untap entry after the outgoing cleanup's
/// mana drain (so a skipped untap step still ends it; an added untap step does
/// not); the controller match is team-aware (`delayed_trigger_controller_turn`).
/// The trigger survives the creating turn's cleanup via the retain disjunct in
/// `execute_cleanup`; it expires once `turn_number` is strictly past the
/// stamped creation floor.
fn expire_until_controllers_next_turn_start_delayed_triggers(state: &mut GameState) {
    let turn_number = state.turn_number;
    let active = state.active_player;
    let mut survivors = Vec::new();
    let mut expired = Vec::new();
    for trigger in std::mem::take(&mut state.delayed_triggers) {
        if matches!(
            &trigger.condition,
            DelayedTriggerCondition::WheneverEvent {
                expiry: WheneverEventExpiry::UntilControllersNextTurn {
                    after: TurnGate::After(floor),
                    ends: NextTurnExpiryBoundary::Start,
                },
                ..
            } if turn_number > *floor
                && delayed_trigger_controller_turn(state, trigger.controller, active)
        ) {
            expired.push(trigger);
        } else {
            survivors.push(trigger);
        }
    }
    state.delayed_triggers = survivors;
    for trigger in expired {
        super::lifecycle::record_delayed_terminal(
            trigger.provenance.firing(),
            super::lifecycle::DelayedTerminalDisposition::CleanupExpired,
        );
    }
}

/// CR 514.2 + CR 500.7 + CR 805.4a: arm every "until the end of that player's
/// next turn" prohibition at the start of that player's next turn. Converts the
/// pre-armed marker to `EndOfTurn`, so `execute_cleanup` (CR 514.2) ends it at
/// THIS turn's cleanup; CR 500.7 makes an extra turn one of those turns.
///
/// CR 805.4a: a shared team takes ONE turn and the team whose turn it is is the
/// active team, so the restricted seat need not be the side's representative
/// (`active_player`). Compare through `topology::normalize_shared_turn_recipient`;
/// the ban itself stays SEAT-specific at enforcement
/// (`combat::attack_passes_temporary_prohibition`).
///
/// CR 500.11 + CR 614.10a: a fully skipped turn does not arm — the call site is
/// after both turn-skip gates, so nothing scheduled for the skipped occurrence
/// happens. Idempotent: an armed `EndOfTurn` restriction no longer matches, so a
/// second call is a no-op and nothing is pruned twice.
pub(crate) fn arm_next_turn_restrictions(state: &mut GameState, active: PlayerId) {
    let active_key = super::topology::normalize_shared_turn_recipient(state, active);
    // The edit closure cannot read `state`, so the side's restricted seats are read
    // first; arming rewrites only `restrictions`, which the normalization never reads.
    let armed: Vec<PlayerId> = state
        .restrictions
        .iter()
        .filter_map(|restriction| match restriction {
            GameRestriction::ProhibitActivity {
                expiry: RestrictionExpiry::UntilEndOfNextTurnOf { player },
                ..
            } if super::topology::normalize_shared_turn_recipient(state, *player) == active_key => {
                Some(*player)
            }
            _ => None,
        })
        .collect();
    state.rewrite_restrictions(|restriction| {
        if let GameRestriction::ProhibitActivity { expiry, .. } = restriction {
            if matches!(expiry, RestrictionExpiry::UntilEndOfNextTurnOf { player } if armed.contains(player))
            {
                *expiry = RestrictionExpiry::EndOfTurn;
            }
        }
    });
}

/// CR 500.7 + CR 611.2a: whether a stored restriction currently has force.
///
/// Two expiries are window-gated; every other expiry is in force for its whole
/// installed lifetime (the turn machinery prunes it at its own boundary):
/// - `UntilEndOfNextTurnOf` is still PRE-ARMED and dormant until the start of
///   the restricted player's next turn converts it to `EndOfTurn`
///   (`arm_next_turn_restrictions`).
/// - `UntilEndOfGrantedTurn` holds only while the granted turn it names is the
///   turn in progress; the anaphor-binding failure case is never installed, and
///   an id that names no minted turn is fail-closed.
///
/// This is the single enforcement/HUD gate; every consumer must call it instead
/// of hand-rolling a `matches!` so a future expiry variant cannot be silently
/// treated as in force.
pub(crate) fn restriction_is_in_force(state: &GameState, expiry: &RestrictionExpiry) -> bool {
    match expiry {
        RestrictionExpiry::UntilEndOfNextTurnOf { .. } => false,
        RestrictionExpiry::UntilEndOfGrantedTurn { turn } => {
            super::layers::granted_turn_window_holds(state, Some(*turn))
        }
        RestrictionExpiry::EndOfTurn
        | RestrictionExpiry::EndOfCombat
        | RestrictionExpiry::UntilPlayerNextTurn { .. }
        | RestrictionExpiry::UntilHostLeavesPlay => true,
    }
}

/// CR 502.3: Collect the active `MaxUntapPerType` restrictions (Smoke /
/// Damping Field / Winter Orb class). Each governs the untap turn-based action
/// globally for the active player, so the source's controller is irrelevant —
/// any live source contributes its `(filter, max)` cap. Returns `(filter, max)`
/// pairs cloned out of the statics so the caller can mutate `state` afterward.
fn max_untap_restrictions(state: &GameState) -> Vec<(crate::types::ability::TargetFilter, u32)> {
    super::functioning_abilities::battlefield_active_statics(state)
        .filter_map(|(_, def)| match &def.mode {
            StaticMode::MaxUntapPerType { filter, max } => Some((filter.clone(), *max)),
            _ => None,
        })
        .collect()
}

/// CR 502.3 SAFETY NET: For a single `MaxUntapPerType { filter, max }` cap,
/// determine which of `player`'s tapped permanents matching `filter` must be
/// held tapped because the cap would otherwise be exceeded. With the bounded
/// subset selection (`WaitingFor::ChooseUntapSubset`) in place, the player's /
/// AI's chosen complement is already folded into `already_skipped`, so this
/// clamp should normally find nothing to skip. It is retained purely as a
/// safety net: if a caller reaches `execute_untap_with_choices` without having
/// resolved the subset prompt (a malformed selection, a future direct caller),
/// the cap is still enforced in deterministic battlefield order rather than
/// silently over-untapping past the CR 502.3 limit.
fn max_untap_excess(
    state: &GameState,
    player: PlayerId,
    filter: &crate::types::ability::TargetFilter,
    max: u32,
    already_skipped: &HashSet<ObjectId>,
) -> Vec<ObjectId> {
    let matching =
        max_untap_eligible_group(state, player, filter, already_skipped, &HashSet::new());
    matching.into_iter().skip(max as usize).collect()
}

/// CR 502.3: Candidates for the per-permanent optional-decline prompt
/// (`WaitingFor::UntapChoice`). This is the "you may choose not to untap"
/// Vedalken Shackles / Stoic Angel-tap class only — `StaticMode::MayChooseNotToUntap`.
/// `MaxUntapPerType` caps are a SEPARATE decision (a required bounded subset
/// selection) surfaced by [`max_untap_subset_prompt`], not folded in here.
pub fn untap_choice_candidates(state: &GameState, player: PlayerId) -> Vec<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            state.objects.get(id).is_some_and(|obj| {
                obj.controller == player
                    && obj.tapped
                    && super::functioning_abilities::active_static_definitions(state, obj).any(
                        |sd| {
                            sd.mode == StaticMode::MayChooseNotToUntap
                                && super::static_abilities::check_static_ability(
                                    state,
                                    StaticMode::MayChooseNotToUntap,
                                    &super::static_abilities::StaticCheckContext {
                                        target_id: Some(*id),
                                        ..Default::default()
                                    },
                                )
                        },
                    )
            })
        })
        .collect()
}

/// CR 502.3: "the active player determines which permanents they control will
/// untap." Compute the bounded-subset prompt for the FIRST `MaxUntapPerType`
/// cap (Smoke / Stoic Angel / Damping Field / Winter Orb class) whose eligible
/// group exceeds its cap, given the permanents already staying tapped
/// (`chosen_not_to_untap` from the decline prompt, plus CantUntap). Returns the
/// over-cap `group` and `max` so the engine raises `WaitingFor::ChooseUntapSubset`,
/// making the player/AI directly select which `max` untap — NOT a deterministic
/// excess-skip. Returns `None` when every cap's eligible group is at or under
/// its cap (no choice needed).
///
/// Only the first over-cap cap is surfaced per call; after the player resolves
/// it, the chosen complement folds into `chosen_not_to_untap` and the next cap
/// (if any) is surfaced on the following pass, so stacked caps of different
/// types each get their own player determination.
pub fn max_untap_subset_prompt(
    state: &GameState,
    player: PlayerId,
    chosen_not_to_untap: &HashSet<ObjectId>,
) -> Option<(Vec<ObjectId>, usize)> {
    // CR 502.3: with no `MaxUntapPerType` cap in play there is nothing to prompt,
    // so bail before the O(N) `untap_excluded_ids` CantUntap scan — the common
    // every-turn case has no cap and would otherwise pay for a scan whose result
    // is discarded.
    if max_untap_restrictions(state).is_empty() {
        return None;
    }
    let cant_untap = untap_excluded_ids(state, player);
    for (filter, max) in max_untap_restrictions(state) {
        let group =
            max_untap_eligible_group(state, player, &filter, chosen_not_to_untap, &cant_untap);
        if group.len() > max as usize {
            return Some((group, max as usize));
        }
    }
    None
}

/// CR 502.3: Permanents the active player controls that cannot untap regardless
/// of any cap decision (transient or intrinsic `CantUntap`). Surfacing these in
/// a max-untap choice would be misleading — the player cannot select them to
/// untap — so they are excluded from both the prompt group and the cap math.
fn untap_excluded_ids(state: &GameState, player: PlayerId) -> HashSet<ObjectId> {
    use crate::types::ability::ContinuousModification;
    let mut excluded: HashSet<ObjectId> = state
        .transient_continuous_effects
        .iter()
        .filter(|e| {
            e.modifications.iter().any(|m| {
                matches!(
                    m,
                    ContinuousModification::AddStaticMode {
                        mode: StaticMode::CantUntap,
                    }
                )
            })
        })
        .filter_map(|e| {
            if let crate::types::ability::TargetFilter::SpecificObject { id } = &e.affected {
                Some(*id)
            } else {
                None
            }
        })
        .collect();
    // CR 502.3 + CR 604.1: hoist the CantUntap existence gate once before the
    // per-permanent scan (O(N^2) -> O(N) when no functioning CantUntap exists).
    let has_cant_untap_static = static_kind_present(state, StaticModeKind::CantUntap);
    for id in state.battlefield.iter().copied() {
        let Some(obj) = state.objects.get(&id) else {
            continue;
        };
        if obj.controller != player {
            continue;
        }
        // CR 502.3 + CR 604.1: permanent-sourced printed/static CantUntap
        // (including attached-subject Aura restrictions).
        let intrinsic = has_cant_untap_static
            && super::static_abilities::check_static_ability(
                state,
                StaticMode::CantUntap,
                &super::static_abilities::StaticCheckContext {
                    target_id: Some(id),
                    ..Default::default()
                },
            );
        // CR 502.3 + CR 611.1: filter-scoped transient CantUntap (a spell/effect
        // installing "creatures don't untap …" by typed/filter target rather
        // than a single SpecificObject). Build for the whole class so any such
        // affected permanent is removed from the max-untap cap group and math —
        // the exact-id SpecificObject case is already folded in above.
        let transient_filtered = super::static_abilities::transient_grants_static_mode_to_object(
            state,
            id,
            &StaticMode::CantUntap,
        );
        if intrinsic || transient_filtered {
            excluded.insert(id);
        }
    }
    excluded
}

/// CR 502.3: The active player's tapped permanents matching a single cap's
/// `filter` that can still legally untap (not declined, not CantUntap). This is
/// the set the player chooses among when over the cap.
fn max_untap_eligible_group(
    state: &GameState,
    player: PlayerId,
    filter: &crate::types::ability::TargetFilter,
    chosen_not_to_untap: &HashSet<ObjectId>,
    cant_untap: &HashSet<ObjectId>,
) -> Vec<ObjectId> {
    use crate::game::filter::{matches_target_filter, FilterContext};
    // The max-untap filter is a printed type quality (creature / artifact /
    // nonbasic land) with no controller-relative clause; ownership is enforced
    // by the explicit `obj.controller == player` check below, so a neutral
    // context is correct (CR 502.3 caps the active player's own permanents).
    let ctx = FilterContext::neutral();
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|obj| obj.controller == player && obj.tapped)
                && !chosen_not_to_untap.contains(id)
                && !cant_untap.contains(id)
                && matches_target_filter(state, *id, filter, &ctx)
        })
        .collect()
}

/// CR 502.3 + CR 702.26b: a permanent the untap turn-based action can untap —
/// tapped, and not phased out (a phased-out permanent is treated as though it
/// does not exist).
fn is_untap_candidate(obj: &crate::game::game_object::GameObject) -> bool {
    obj.tapped && !obj.is_phased_out()
}

/// CR 502.3 + CR 113.6 + CR 114.4: the permanents that
/// `UntapsDuringEachOtherPlayersUntapStep` grants add to this untap step's
/// untap, in battlefield order and without duplicates.
///
/// A grant applies only during an untap step that is not its controller's
/// own: CR 805.4a makes every member of the active team an active player on a
/// shared team turn, so a teammate's grant does not reach that team's step.
/// Teferi's emblem prints "each opponent's untap step", which the parser gates
/// with `StaticCondition::DuringOpponentsTurn` (CR 102.3), already evaluated
/// by `game_active_statics`. Command-zone emblems are admitted there too
/// (CR 114.4).
fn granted_untap_ids(state: &GameState) -> Vec<ObjectId> {
    use crate::game::filter::matches_target_filter;

    let grants: Vec<(ObjectId, PlayerId, TargetFilter)> =
        super::functioning_abilities::game_active_statics(state)
            .filter(|(obj, def)| {
                matches!(def.mode, StaticMode::UntapsDuringEachOtherPlayersUntapStep)
                    && !super::players::is_turn_player(state, obj.controller)
            })
            .filter_map(|(obj, def)| {
                def.affected
                    .as_ref()
                    .map(|filter| (obj.id, obj.controller, filter.clone()))
            })
            .collect();
    if grants.is_empty() {
        return Vec::new();
    }

    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            grants.iter().any(|(source_id, source_controller, filter)| {
                state.objects.get(id).is_some_and(|obj| {
                    obj.controller == *source_controller && is_untap_candidate(obj)
                }) && matches_target_filter(
                    state,
                    *id,
                    filter,
                    &FilterContext::from_source_with_controller(*source_id, *source_controller),
                )
            })
        })
        .collect()
}

/// CR 502.3 + CR 614.1 + CR 122.1d: untap one permanent as part of the untap
/// step's untap, through the replacement pipeline. A stun counter replaces the
/// untap with removing one stun counter (unless CR 101.2 `CountersCantBeRemoved`
/// forbids the removal).
fn untap_through_replacement(state: &mut GameState, id: ObjectId, events: &mut Vec<GameEvent>) {
    let proposed = ProposedEvent::Untap {
        object_id: id,
        applied: HashSet::new(),
    };
    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(event) => {
            if let ProposedEvent::Untap { object_id, .. } = event {
                let has_stun = state
                    .objects
                    .get(&object_id)
                    .is_some_and(|o| o.counters(Reader::Rule).contains_key(&CounterType::Stun));
                if has_stun {
                    // CR 122.1d + CR 101.2: Skip removal when blocked by
                    // CountersCantBeRemoved (Fear of Sleep Paralysis).
                    if !super::effects::counters::counter_removal_blocked(
                        state,
                        object_id,
                        &CounterType::Stun,
                    ) {
                        super::effects::counters::apply_counter_removal(
                            state,
                            object_id,
                            CounterType::Stun,
                            1,
                            events,
                        );
                    }
                } else if crate::game::object_state::resolve_and_apply_object_edit(
                    state,
                    object_id,
                    crate::types::resolved_commands::ResolvedObjectStatus::Tapped,
                    false,
                )
                .expect("untap-step object must remain a live exact object")
                {
                    events.push(GameEvent::PermanentUntapped { object_id });
                }
            }
        }
        // "Doesn't untap during untap step" effects.
        ReplacementResult::Prevented => {}
        // Edge case for untap step; skip for now.
        ReplacementResult::NeedsChoice(_) => {}
    }
}

/// CR 121.2c + CR 121.2d + CR 805.6a: Collect the team draw groups owed during
/// this draw step, in APNAP team order:
/// 1. The active player (or active team's living members under shared team
///    turns, CR 805.4b).
/// 2. Each nonactive team/player in turn order that controls one or more
///    functioning `DrawsDuringEachOtherPlayersDrawStep` static abilities
///    (CR 113.6 + CR 114.4), preserving multiplicity when a player controls
///    multiple such grants.
///
/// `execute_draw` seeds `state.pending_draw_step_teams` with these groups on
/// first entry and delegates to `advance_draw_step_groups` (and
/// `continue_draw_step_queue` on resume after a paused replacement choice).
fn collect_draw_step_team_groups(state: &GameState) -> Vec<Vec<PlayerId>> {
    let mut groups = Vec::new();
    let active_team = super::players::turn_players(state);
    if !active_team.is_empty() {
        groups.push(active_team);
    }

    // CR 504.1 + CR 113.6 + CR 114.4: continuous statics that make their
    // controller draw during another player's draw step (Teferi, Who Slows
    // the Sunset's emblem). A grant applies only in a draw step that is not
    // its controller's own (CR 805.4a: every member of the active team is an
    // active player); its "each opponent's" scope (CR 102.3) is the
    // `DuringOpponentsTurn` condition `game_active_statics` evaluates.
    // CR 121.2c + CR 121.2d + CR 805.6a: the active team draws first, then each
    // nonactive team/player in turn order — `apnap_choice_groups` walks that
    // team order.
    for team_group in super::topology::apnap_choice_groups(state) {
        if team_group
            .iter()
            .any(|&player| super::players::is_turn_player(state, player))
        {
            continue;
        }
        let mut team_draws = Vec::new();
        for player in team_group {
            let draw_count = draw_step_grants(
                super::functioning_abilities::game_active_statics(state),
                player,
            );
            for _ in 0..draw_count {
                team_draws.push(player);
            }
        }
        if !team_draws.is_empty() {
            groups.push(team_draws);
        }
    }

    groups
}

/// CR 504.1 + CR 113.6 + CR 114.4: the draws `statics` grant `player` in another player's draw
/// step, one for each `DrawsDuringEachOtherPlayersDrawStep` it controls.
pub(crate) fn draw_step_grants<'a>(
    statics: impl Iterator<
        Item = (
            &'a crate::game::game_object::GameObject,
            &'a crate::types::ability::StaticDefinition,
        ),
    >,
    player: PlayerId,
) -> usize {
    statics
        .filter(|(obj, def)| {
            obj.controller == player
                && matches!(def.mode, StaticMode::DrawsDuringEachOtherPlayersDrawStep)
        })
        .count()
}

/// CR 805.2 + CR 805.6a: the primary player orders the living drawers,
/// even when the primary player has no draws.
pub(super) fn team_draw_order(
    state: &GameState,
    group: &[PlayerId],
) -> Option<(PlayerId, Vec<PlayerId>)> {
    let mut distinct = Vec::new();
    for &seat in group {
        if super::players::is_alive(state, seat) && !distinct.contains(&seat) {
            distinct.push(seat);
        }
    }
    if distinct.len() < 2 || !super::topology::side_takes_shared_turn(state, distinct[0]) {
        return None;
    }
    Some((
        super::topology::normalize_shared_turn_recipient(state, distinct[0]),
        distinct,
    ))
}

/// CR 121.2d + CR 805.6a: Expand a team's chosen seat ordering back into the
/// per-draw queue while keeping all draws owed to a given player contiguous.
pub(crate) fn expand_ordered_draw_group(ordered: &[PlayerId], group: &[PlayerId]) -> Vec<PlayerId> {
    let mut expanded = Vec::with_capacity(group.len());
    for &seat in ordered {
        let count = group.iter().filter(|&&p| p == seat).count();
        for _ in 0..count {
            expanded.push(seat);
        }
    }
    expanded
}

/// CR 504.1 + CR 121.2c + CR 121.2d + CR 805.6a: Drain the currently ordered
/// team's draw queue and advance through any remaining team draw groups.
/// Whenever a shared-turn team group has two or more distinct living players
/// drawing, surface `WaitingFor::ChooseDrawStepOrder` so that team chooses its
/// draw order ("in whatever order that team likes") before its seats are seeded
/// into `state.pending_team_draw_step`.
pub(crate) fn advance_draw_step_groups(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Option<WaitingFor> {
    loop {
        if !state.pending_team_draw_step.is_empty() {
            if let Some(wf) = drain_pending_team_draw_step(state, events) {
                return Some(wf);
            }
        }
        while let Some(group) = state.pending_draw_step_teams.first() {
            let living_group: Vec<PlayerId> = group
                .iter()
                .copied()
                .filter(|&p| super::players::is_alive(state, p))
                .collect();
            if living_group.is_empty() {
                state.pending_draw_step_teams.remove(0);
                continue;
            }
            if let Some((player, candidates)) = team_draw_order(state, &living_group) {
                state.pending_draw_step_teams[0] = living_group;
                let wf = WaitingFor::ChooseDrawStepOrder {
                    player,
                    candidates,
                    ordered: Vec::new(),
                };
                state.set_waiting_for(wf.clone());
                return Some(wf);
            }
            state.pending_draw_step_teams.remove(0);
            state.pending_team_draw_step = living_group;
            break;
        }
        if state.pending_team_draw_step.is_empty() {
            return None;
        }
    }
}

/// CR 504.1: During the draw step, the active player draws a card.
/// CR 614.1a: Routes through the replacement pipeline so effects like Dredge apply.
/// Returns `Some(WaitingFor)` if a team draw-order choice or a replacement
/// effect needs player interaction.
/// CR 805.4b + CR 121.2d + CR 805.6a: under the shared team turns option, every
/// player on the active team draws in whatever order that team likes, then each
/// nonactive player/team with a draw-step static draws in turn order.
pub fn execute_draw(state: &mut GameState, events: &mut Vec<GameEvent>) -> Option<WaitingFor> {
    if state.pending_team_draw_step.is_empty() && state.pending_draw_step_teams.is_empty() {
        state.pending_draw_step_teams = collect_draw_step_team_groups(state);
    }
    advance_draw_step_groups(state, events)
}

/// CR 121.2d + CR 805.6a: Answer `WaitingFor::ChooseDrawStepOrder` with the
/// team member who draws next. For 3+ player teams, re-prompts while two or
/// more seats remain unordered; once one seat remains, seeds
/// `state.pending_team_draw_step` in the team's chosen order and drains the
/// draw step through the shared continuation.
pub(crate) fn handle_choose_draw_step_player(
    state: &mut GameState,
    chosen: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, super::engine::EngineError> {
    let (candidates, mut ordered) = match &state.waiting_for {
        WaitingFor::ChooseDrawStepOrder {
            candidates,
            ordered,
            ..
        } => (candidates.clone(), ordered.clone()),
        _ => {
            return Err(super::engine::EngineError::InvalidAction(
                "draw-step order choice is not pending".to_string(),
            ));
        }
    };
    if !candidates.contains(&chosen) {
        return Err(super::engine::EngineError::InvalidAction(format!(
            "Chosen draw-step player {chosen:?} is not an eligible candidate"
        )));
    }
    ordered.push(chosen);
    let remaining: Vec<PlayerId> = candidates
        .into_iter()
        .filter(|&seat| seat != chosen && super::players::is_alive(state, seat))
        .collect();
    if remaining.len() >= 2 {
        return Ok(WaitingFor::ChooseDrawStepOrder {
            player: super::topology::normalize_shared_turn_recipient(state, remaining[0]),
            candidates: remaining,
            ordered,
        });
    }
    ordered.extend(remaining);
    let group = if !state.pending_draw_step_teams.is_empty() {
        state.pending_draw_step_teams.remove(0)
    } else {
        ordered.clone()
    };
    state.pending_team_draw_step = expand_ordered_draw_group(&ordered, &group);
    // Clear the ChooseDrawStepOrder prompt before executing draws so
    // replacement continuations and `start_draw_sequence` observe a clean
    // priority baseline when checking whether a draw paused.
    state.set_waiting_for(active_player_priority(state));
    let draw_start = events.len();
    let paused = advance_draw_step_groups(state, events);
    hold_turn_based_action_triggers(state, events, draw_start);
    if let Some(wf) = paused {
        return Ok(wf);
    }
    Ok(active_player_priority(state))
}

/// CR 504.1 + CR 805.4b: Drain `state.pending_team_draw_step` front-to-back,
/// performing each queued player's turn-based draw-step draw exactly once.
///
/// A draw that pauses on a CR 616.1 competing-replacement choice (`Some`
/// returned) leaves its player at the FRONT of the queue — NOT popped — so
/// the next call (from `handle_replacement_choice`'s epilogue, once the
/// choice resolves) retries exactly that player's draw rather than skipping
/// it or re-drawing a player who already completed. Only a fully completed
/// draw (`None` from `execute_draw_for`) advances the queue.
pub(crate) fn drain_pending_team_draw_step(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Option<WaitingFor> {
    while let Some(&player) = state.pending_team_draw_step.first() {
        if !super::players::is_alive(state, player) {
            state.pending_team_draw_step.remove(0);
            continue;
        }
        if let Some(wf) = execute_draw_for(state, player, events) {
            return Some(wf);
        }
        state.pending_team_draw_step.remove(0);
    }
    None
}

/// CR 121.2c + CR 121.2d + CR 805.4b + CR 805.6a: continue a draw step whose
/// front draw paused on a replacement choice. The paused player keeps the front
/// of `state.pending_team_draw_step` until their whole draw instruction has
/// finished, including any draws a replacement added (Quantum Riddler's "that
/// many cards plus one") and any nested substitute frames on
/// `state.resolution_stack`; only then does the queue advance to the remaining
/// seats of this team and any subsequent team draw groups. While any frame of
/// that draw instruction or another replacement choice is still live, nothing
/// advances.
pub(crate) fn continue_draw_step_queue(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Option<WaitingFor> {
    if state.pending_team_draw_step.is_empty()
        || !state.resolution_stack.is_empty()
        || state.pending_replacement.is_some()
    {
        return None;
    }
    state.pending_team_draw_step.remove(0);
    let draw_start = events.len();
    let paused = advance_draw_step_groups(state, events);
    if paused.is_some() {
        hold_turn_based_action_triggers(state, events, draw_start);
    }
    paused
}

fn execute_draw_for(
    state: &mut GameState,
    active: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Option<WaitingFor> {
    // CR 121.1 + CR 121.6b + CR 704.3: Route the mandatory draw-step draw
    // through `start_draw_sequence`, the single draw authority, so replacement
    // continuations drain in the same step and a paused individual draw resumes
    // before priority.
    //
    // CR 702.94a: A miracle card drawn as this player's first card of the turn
    // now correctly queues its reveal offer. The prior draw-step-only suppression
    // was a rules gap: Miracle does not limit the source of that first draw.
    let result = crate::game::effects::draw::start_draw_sequence(state, active, 1, events);

    if matches!(result, ReplacementResult::NeedsChoice(_)) {
        return Some(state.waiting_for.clone());
    }

    None
}

/// CR 514.2: Remove marked damage from every battlefield permanent as the
/// cleanup-step turn-based action, EXCEPT permanents matched by an active
/// "Damage isn't removed from [filter] during cleanup steps" static (Ancient
/// Adamantoise, Patient Zero, Uthgardt Fury, …), whose marked damage persists
/// across turns. Shared by both cleanup exits — the direct `execute_cleanup`
/// (no discard) and the deferred `finish_cleanup_discard` (after the active
/// player discards to maximum hand size) — so the protection holds on either
/// path.
fn clear_cleanup_damage(state: &mut GameState, events: &mut Vec<GameEvent>) {
    // CR 514.2: An active "Damage isn't removed from [filter] during cleanup
    // steps" static suppresses removal for the permanents it matches; gather
    // that protected set first.
    let damage_persists: HashSet<ObjectId> = {
        let sources: Vec<(ObjectId, PlayerId, TargetFilter)> =
            super::functioning_abilities::battlefield_active_statics(state)
                .filter(|(_, def)| matches!(def.mode, StaticMode::DamageNotRemovedDuringCleanup))
                .filter_map(|(obj, def)| {
                    def.affected
                        .as_ref()
                        .map(|f| (obj.id, obj.controller, f.clone()))
                })
                .collect();

        // CR 514.2 + CR 702.26b: removing marked damage is a turn-based cleanup
        // action over the whole battlefield, including phased-out permanents — it
        // is not targeting — so the protected membership is evaluated with the
        // phased-out-aware matcher to mirror the unconditional removal below.
        let mut protected = std::collections::HashSet::new();
        for (source_id, source_controller, filter) in sources {
            let ctx = FilterContext::from_source_with_controller(source_id, source_controller);
            for id in state.battlefield.iter().copied() {
                if matches_target_filter_including_phased_out(state, id, &filter, &ctx) {
                    protected.insert(id);
                }
            }
        }
        protected
    };

    // CR 514.2: Damage on creatures is removed at cleanup.
    let to_clear: Vec<_> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| !damage_persists.contains(id))
        .filter(|id| {
            state
                .objects
                .get(id)
                .map(|obj| obj.damage_marked(Reader::Rule) > 0)
                .unwrap_or(false)
        })
        .collect();

    for id in to_clear {
        if state.objects.contains_key(&id) {
            super::effects::remove_all_damage::heal_marked_damage(state, id);
            events.push(GameEvent::DamageCleared { object_id: id });
        }
    }
}

/// CR 514.1 + CR 805.6: every living active hand has its own maximum.
fn cleanup_discard_requirements(state: &GameState) -> impl Iterator<Item = (PlayerId, usize)> + '_ {
    super::players::turn_players(state)
        .into_iter()
        .filter_map(move |id| {
            let hand = &state.players.iter().find(|p| p.id == id)?.hand;
            let excess = hand.len().saturating_sub(maximum_hand_size(state, id)?);
            (excess != 0).then_some((id, excess))
        })
}

/// CR 514.1 + CR 402.3: an external discard answer names a complete active hand.
fn validate_cleanup_offer(
    state: &GameState,
    player: PlayerId,
    count: usize,
    cards: &[ObjectId],
) -> Result<(), String> {
    if state.phase != Phase::Cleanup
        || count == 0
        || !super::players::turn_players(state).contains(&player)
        || !state
            .players
            .iter()
            .any(|p| p.id == player && count <= p.hand.len() && p.hand_matches(cards))
    {
        return Err("invalid cleanup hand offer".into());
    }
    Ok(())
}

/// Preserve only the representative's historical offered count; reconstruct
/// teammates from the saved board, never the historical chooser's maximum.
pub(crate) fn restore_legacy_cleanup_choices(state: &mut GameState) -> Result<(), String> {
    let WaitingFor::DiscardToHandSize {
        player,
        count,
        ref cards,
    } = state.waiting_for
    else {
        return Ok(());
    };
    if state.pending_cleanup_discards.is_some() {
        return Ok(());
    }
    validate_cleanup_offer(state, player, count, cards)?;
    if player != state.active_player {
        return Err("legacy cleanup offer does not name the active representative".into());
    }
    // CR 514.1 + CR 613.7a: the old build saved one prompt for the team's
    // representative, after "until end of turn" effects had ended and before the
    // layers are rebuilt. A teammate's maximum recomputed here can therefore be
    // wrong (control that had not yet ended, grants whose timestamps are not yet
    // rebuilt) and force a discard the player never owed. Their discard cannot
    // be recovered, so refuse the save rather than invent it.
    if cleanup_discard_requirements(state).any(|(seat, _)| seat != player) {
        return Err(
            "RESTORE_INCOMPATIBLE_CLEANUP_DISCARD: old save: a teammate's cleanup discard cannot be recovered from the saved board"
                .into(),
        );
    }
    let choices: VecDeque<_> = VecDeque::from([(player, count)]);
    state.pending_cleanup_discards = Some(Box::new(PendingCleanupDiscards {
        requirements: choices.iter().copied().collect(),
        choices,
        selected: VecDeque::new(),
        legacy_offered: Some((player, count)),
    }));
    Ok(())
}

pub(crate) fn validate_cleanup_prompt(state: &GameState) -> Result<(), String> {
    let WaitingFor::DiscardToHandSize {
        player,
        count,
        ref cards,
    } = state.waiting_for
    else {
        return Ok(());
    };
    validate_cleanup_offer(state, player, count, cards)?;
    if let Some(batch) = &state.pending_cleanup_discards {
        validate_cleanup_selection(state, batch)
    } else {
        Err("cleanup offer has no frozen collection requirements".into())
    }
}

/// CR 514.1: a cleanup discard's delivery is staged in a batch.
fn staged_cleanup_delivery(state: &GameState) -> bool {
    state.resolution_stack.staged_batch_owners().any(|owner| {
        owner.staged.as_ref().is_some_and(|batch| {
            batch.members.iter().any(|member| {
                matches!(
                    member.request.cause,
                    PendingBatchZoneChangeCause::Discard { source: None, .. }
                )
            })
        })
    })
}

/// CR 514.1 + CR 514.2 + CR 104.3b: whether the cleanup step's discard is being
/// chosen or delivered, before any state-based action of the step.
pub(crate) fn cleanup_discard_in_progress(state: &GameState) -> bool {
    matches!(state.phase, Phase::Cleanup)
        && (state.pending_cleanup_discards.is_some()
            || matches!(state.waiting_for, WaitingFor::DiscardToHandSize { .. })
            || staged_cleanup_delivery(state))
}

pub(crate) fn validate_cleanup_ownership(state: &GameState) -> Result<(), String> {
    let staged = staged_cleanup_delivery(state);
    if let Some(batch) = &state.pending_cleanup_discards {
        validate_cleanup_selection(state, batch)?;
        if staged
            && (!batch.requirements.is_empty()
                || !batch.choices.is_empty()
                || !batch.selected.is_empty()
                || batch.legacy_offered.is_some())
        {
            return Err("cleanup collection coexists with staged delivery".into());
        }
        return Ok(());
    }
    if state.game_end.is_some()
        || state.match_phase != crate::types::match_config::MatchPhase::InGame
        || matches!(state.waiting_for, WaitingFor::GameOver { .. })
    {
        return Ok(());
    }
    if staged {
        return Err("staged cleanup delivery has no settlement carrier".into());
    }
    if state.phase == Phase::Cleanup
        && matches!(state.waiting_for, WaitingFor::NamedChoice { .. })
        && state.resolving_stack_entry.is_none()
        && state.pending_replacement.is_none()
        && state.pending_trigger.is_none()
        && state.stack.is_empty()
    {
        let first = cleanup_discard_requirements(state)
            .next()
            .map_or(state.active_player, |(seat, _)| seat);
        if state.waiting_for
            == team_order_prompt(
                state,
                first,
                cleanup_discard_requirements(state).map(|(seat, _)| seat),
            )
        {
            return Err("cleanup team ordering has no collection carrier".into());
        }
    }
    Ok(())
}

/// Validate both outstanding hands and pinned, still-unmoved selections.
pub(super) fn validate_cleanup_selection(
    state: &GameState,
    batch: &PendingCleanupDiscards,
) -> Result<(), String> {
    if state.phase != Phase::Cleanup {
        return Err("cleanup carrier outside cleanup".into());
    }
    if batch.choices.is_empty() {
        // CR 514.1 + CR 701.9a: the empty carrier owes settlement of the root
        // cleanup cohort, not a child batch that happens to contain a discard.
        // Owners iterate bottom first; replacement-created children sit above it.
        let owns_discards = state
            .resolution_stack
            .staged_batch_owners()
            .next()
            .is_some_and(|owner| {
                owner.staged.as_ref().is_some_and(|staged| {
                    // CR 800.4a + CR 400.7: departure/preemption abandons delivery,
                    // but keeps the original request and frozen slot. Validate
                    // those too, without requiring the old object to remain present.
                    !staged.members.is_empty()
                        && staged.members.iter().all(|member| {
                            matches!(
                                member.request.cause,
                                PendingBatchZoneChangeCause::Discard { source: None, .. }
                            ) && member.operation == StagedMemberOperation::ZoneMove
                                && member.expected_origin == Some(crate::types::zones::Zone::Hand)
                                && member.request.destination
                                    == crate::types::zones::Zone::Graveyard
                        })
                })
            });
        return if batch.requirements.is_empty()
            && batch.selected.is_empty()
            && batch.legacy_offered.is_none()
            && owns_discards
        {
            Ok(())
        } else {
            Err("cleanup delivery does not own a simultaneous discard batch".into())
        };
    }
    // CR 514.1 + CR 800.4a: a departure can remove a maximum-changing source
    // after collection began. Validate against the frozen requirements, not
    // the surviving board's newly computed maxima.
    let active = super::players::turn_players(state);
    let mut remaining = std::collections::BTreeMap::new();
    for &(seat, count) in &batch.requirements {
        if count == 0
            || !active.contains(&seat)
            || !state
                .players
                .iter()
                .any(|p| p.id == seat && count <= p.hand.len())
            || remaining.insert(seat, count).is_some()
        {
            return Err("invalid or repeated frozen cleanup requirement".into());
        }
    }
    if let Some((seat, count)) = batch.legacy_offered {
        if count == 0 || remaining.get(&seat) != Some(&count) {
            return Err("invalid legacy cleanup authority".into());
        }
        let outstanding = batch.choices.iter().filter(|(id, _)| *id == seat).count();
        let selected = batch.selected.iter().filter(|(id, _)| *id == seat).count();
        if !((outstanding == 1 && selected == 0 && batch.choices.contains(&(seat, count)))
            || (outstanding == 0 && selected == count))
        {
            return Err("orphaned or inconsistent legacy cleanup authority".into());
        }
    }
    for (seat, count) in &batch.choices {
        if remaining.remove(seat) != Some(*count) {
            return Err("invalid or repeated outstanding cleanup hand".into());
        }
    }
    let mut cards = HashSet::new();
    for (seat, card) in &batch.selected {
        let count = remaining
            .get_mut(seat)
            .ok_or("invalid selected cleanup hand")?;
        if *count == 0
            || !cards.insert(card.object_id)
            || !card.is_current(state)
            || !state
                .players
                .iter()
                .any(|p| p.id == *seat && p.hand.contains(&card.object_id))
            || !state
                .objects
                .get(&card.object_id)
                .is_some_and(|o| o.owner == *seat && o.zone == crate::types::zones::Zone::Hand)
        {
            return Err("invalid selected cleanup occurrence".into());
        }
        *count -= 1;
    }
    if remaining.values().any(|count| *count != 0) {
        return Err("incomplete selected cleanup hand".into());
    }
    let &(seat, count) = batch.choices.front().expect("nonempty");
    let matches = match &state.waiting_for {
        WaitingFor::DiscardToHandSize {
            player,
            count: offered,
            cards,
        } => {
            validate_cleanup_offer(state, *player, *offered, cards)?;
            *player == seat && *offered == count
        }
        WaitingFor::NamedChoice { .. } => {
            next_cleanup_prompt(state, &batch.choices) == state.waiting_for
        }
        _ => false,
    };
    if !matches {
        return Err("cleanup prompt does not name the outstanding choice".into());
    }
    Ok(())
}

fn cleanup_prompt(state: &GameState, player: PlayerId, count: usize) -> WaitingFor {
    let seat = state
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("turn player");
    WaitingFor::DiscardToHandSize {
        player,
        count,
        cards: seat.hand.iter().copied().collect(),
    }
}

/// CR 805.6: expose only eligible player IDs, never previous private picks.
pub(super) fn next_cleanup_prompt(
    state: &GameState,
    choices: &VecDeque<(PlayerId, usize)>,
) -> WaitingFor {
    let &(player, count) = choices.front().expect("required discard");
    if choices.len() == 1 {
        cleanup_prompt(state, player, count)
    } else {
        team_order_prompt(state, player, choices.iter().map(|(seat, _)| *seat))
    }
}

/// CR 805.6: the first unfinished APNAP group orders its eligible members.
pub(super) fn apnap_team_order_prompt(
    state: &GameState,
    eligible: &[PlayerId],
) -> Option<WaitingFor> {
    let (player, candidates) = apnap_team_order(state, eligible)?;
    Some(team_order_prompt(state, player, candidates.into_iter()))
}

/// CR 805.6: teammates choose their order within the first unfinished team.
pub(super) fn apnap_team_order(
    state: &GameState,
    eligible: &[PlayerId],
) -> Option<(PlayerId, Vec<PlayerId>)> {
    let &first = eligible.first()?;
    if !super::topology::side_takes_shared_turn(state, first) {
        return None;
    }
    let members = super::topology::team_members(state, first);
    let candidates: Vec<_> = eligible
        .iter()
        .copied()
        .filter(|seat| members.contains(seat))
        .collect();
    (candidates.len() > 1).then(|| {
        (
            super::topology::normalize_shared_turn_recipient(state, first),
            candidates,
        )
    })
}

pub(super) fn team_order_prompt(
    state: &GameState,
    member: PlayerId,
    choices: impl Iterator<Item = PlayerId>,
) -> WaitingFor {
    WaitingFor::NamedChoice {
        substituted_quality: None,
        purpose: None,
        prior_quality_choices: vec![],
        player: super::topology::normalize_shared_turn_recipient(state, member),
        choice_type: crate::types::ability::ChoiceType::player(),
        options: choices.map(|seat| seat.0.to_string()).collect(),
        source: None,
        persist_player: None,
        free_entry: None,
        decision_subject_id: None,
    }
}

pub(super) fn choose_cleanup_discarder(
    state: &mut GameState,
    seat: PlayerId,
) -> Option<WaitingFor> {
    let batch = state.pending_cleanup_discards.as_mut()?;
    let index = batch.choices.iter().position(|(owed, _)| *owed == seat)?;
    let pick = batch.choices.remove(index)?;
    batch.choices.push_front(pick);
    Some(cleanup_prompt(state, seat, pick.1))
}

/// CR 800.4a + CR 805.6: prune departed heads and reassign team ordering,
/// even when its departing chooser had no discard requirement.
pub(super) fn reconcile_cleanup_order(state: &mut GameState) {
    if !matches!(
        state.waiting_for,
        WaitingFor::NamedChoice { .. } | WaitingFor::DiscardToHandSize { .. }
    ) || !state
        .pending_cleanup_discards
        .as_ref()
        .is_some_and(|batch| {
            !batch.choices.is_empty()
                && (matches!(state.waiting_for, WaitingFor::NamedChoice { player, .. }
                    if !super::players::is_alive(state, player))
                    || batch
                        .choices
                        .iter()
                        .any(|(seat, _)| !super::players::is_alive(state, *seat))
                    || batch
                        .selected
                        .iter()
                        .any(|(seat, _)| !super::players::is_alive(state, *seat)))
        })
    {
        return;
    }
    let mut batch = state
        .pending_cleanup_discards
        .take()
        .expect("outstanding choices");
    let departed = batch.choices[0].0;
    batch
        .requirements
        .retain(|(seat, _)| super::players::is_alive(state, *seat));
    batch
        .selected
        .retain(|(seat, _)| super::players::is_alive(state, *seat));
    batch
        .choices
        .retain(|(seat, _)| super::players::is_alive(state, *seat));
    if batch
        .legacy_offered
        .is_some_and(|(seat, _)| !super::players::is_alive(state, seat))
    {
        batch.legacy_offered = None;
    }
    if batch.choices.is_empty() {
        // Synchronously consumed by the departure hook, never published or restored.
        state.set_waiting_for(WaitingFor::DiscardToHandSize {
            player: departed,
            count: 0,
            cards: Vec::new(),
        });
    } else if !matches!(state.waiting_for, WaitingFor::DiscardToHandSize { player, .. } if super::players::is_alive(state, player))
    {
        let prompt = next_cleanup_prompt(state, &batch.choices);
        state.set_waiting_for(prompt);
    }
    state.pending_cleanup_discards = Some(batch);
}

/// CR 514.1 + CR 514.3a: collect discards before expiry. `Some` retains a choice,
/// terminal wait, or exceptional priority after an SBA or waiting trigger,
/// including when no trigger can be placed on the stack.
pub fn execute_cleanup(state: &mut GameState, events: &mut Vec<GameEvent>) -> Option<WaitingFor> {
    // CR 514.3a: this step's already-latched beginning triggers share cleanup's
    // first priority boundary, including an intervening SBA-owned choice.
    super::triggers::rewrite_deferred(state, 0.., |_, context| {
        if context.batch_origin == super::triggers::DeferredTriggerBatchOrigin::TurnBasedAction {
            context.batch_origin = super::triggers::DeferredTriggerBatchOrigin::PriorityBoundary;
        }
    });
    if let Some(start) = events.iter().rposition(|event| {
        matches!(
            event,
            GameEvent::PhaseChanged {
                phase: Phase::Cleanup
            }
        )
    }) {
        defer_cleanup_observers(state, events, start);
    }
    let first = {
        let mut owed = cleanup_discard_requirements(state);
        owed.next()
            .map(|first| (first, owed.collect::<VecDeque<_>>()))
    };
    if let Some(((player, count), mut rest)) = first {
        rest.push_front((player, count));
        let prompt = next_cleanup_prompt(state, &rest);
        state.pending_cleanup_discards = Some(Box::new(PendingCleanupDiscards {
            requirements: rest.iter().copied().collect(),
            choices: rest,
            selected: VecDeque::new(),
            legacy_offered: None,
        }));
        return Some(prompt);
    }
    finish_cleanup_actions(state, events);
    settle_cleanup(state, events)
}

/// CR 514.2: expire effects and remove damage once, after discard delivery.
fn finish_cleanup_actions(state: &mut GameState, events: &mut Vec<GameEvent>) {
    // Snapshot this turn's attacks so "attacked you during their last
    // turn" (Avenge / O-Kagachi / Weathered Sentinels) can query each player's
    // most recent completed turn. CR 508.6 supplies the SEMANTICS — a player has
    // "attacked [a player]" if they declared one or more creatures attacking
    // them. That the rollover happens HERE, at cleanup, is an ENGINE choice and
    // not a CR mandate: CR 514.2 governs only damage removal and the end of
    // "until end of turn" and "this turn" effects, and no rule defines an
    // attack-history snapshot at all. Overwrite the active (ending) player's
    // entry — empty when they attacked no one, so a no-attack turn correctly
    // clears their record; other players' entries are untouched (a skipped player
    // never reaches cleanup, so it keeps its genuine last-turn record). Runs
    // before `start_next_turn` clears `attacked_defenders_this_turn`, and is
    // idempotent under a repeated cleanup step (CR 514.3): same ending player,
    // same attacks.
    let ending = state.active_player;
    let this_turn = state
        .attacked_defenders_this_turn
        .get(&ending)
        .cloned()
        .unwrap_or_default();
    state.attacked_defenders_last_turn.insert(ending, this_turn);

    // CR 514.2: "all “until end of turn” and “this turn” effects end." The typed
    // `expiry` is the SINGLE authority for that window — the same authority the
    // sibling prunes read (`complete_end_combat_teardown` for EndOfCombat, the
    // untap-step prune for UntilPlayerNextTurn, the battlefield-exit prune in
    // `layers.rs` for UntilHostLeavesPlay).
    //
    // CR 604.2 + CR 611.3b: a prevention or replacement effect created by a
    // permanent's STATIC ability is active for as long as that permanent remains
    // in the appropriate zone — it has no turn window and MUST survive this step.
    // Those definitions carry `expiry: None`; keying this prune on `shield_kind`
    // instead deleted every printed prevention card's shield at the first cleanup
    // (Solitary Confinement, Nine Lives, Fog Bank, Pariah, ...).
    //
    // CR 611.2a + CR 608.2: a continuous effect created by the RESOLUTION of a
    // spell or ability lasts as long as that spell or ability stated. Its creator
    // stamps that window (see `ReplacementDefinition::with_resolution_shield_expiry`,
    // whose EndOfTurn fallback is an engine default, NOT a CR rule — CR 611.2a's
    // own no-duration case is "until the end of the game"; see that helper's doc).
    //
    // CR 500.1 + CR 511.3: the combat phase is a phase OF a turn, so an
    // `EndOfCombat` window can never outlive the turn. `complete_end_combat_teardown`
    // prunes `EndOfCombat` from the live and pending surfaces only — never from
    // `base_replacement_definitions` — so this arm is the sole base-side catcher.
    //
    // CR 615.3 ("until they're used up or their duration has expired") is
    // deliberately NOT read here, and `shield_kind` is not read by this closure at
    // all. A consumed shield is ALREADY INERT without any prune: the object-side
    // candidate gate early-returns on `is_consumed` and the pending-registry scan
    // skips it (`game/replacement.rs`).
    //
    // CR 701.19a: a regeneration shield from a resolving spell or ability is
    // stamped `EndOfTurn` at construction (`ReplacementDefinition::regeneration_shield`)
    // and is caught by the first arm. (The annotation here previously cited
    // CR 701.19b, which is STATIC-ability regeneration — no shield, no turn
    // bound. Corrected in passing.)
    let expires_at_eot = |r: &ReplacementDefinition| {
        matches!(
            r.expiry,
            Some(RestrictionExpiry::EndOfTurn | RestrictionExpiry::EndOfCombat)
        )
    };
    expire_end_of_turn_replacement_definitions(state, expires_at_eot);
    state.withdraw_shields(expires_at_eot);

    // CR 514.2 + CR 613.1b: control-changing "until end of turn" effects end
    // here. Snapshot the objects whose controller is about to revert so the
    // reversion emits a `ControllerChanged` event, letting "when you lose
    // control of that <permanent> this turn" delayed triggers (Stolen Uniform)
    // observe the loss. The gain side already emits this event; the silent
    // layer-2 revert did not, so the loss trigger could never fire.
    //
    // CR 514.2 + CR 603.10d: every "until end of turn" effect ends in one
    // simultaneous action, so the reversion is one instruction: fix its
    // population, settle, and capture the look-back watchers and subjects
    // before any effect is pruned.
    let control_reverting: Vec<ObjectId> = state
        .transient_continuous_effects
        .iter()
        .filter(|e| {
            e.duration == crate::types::ability::Duration::UntilEndOfTurn
                && e.modifications.iter().any(|m| {
                    matches!(
                        m,
                        crate::types::ability::ContinuousModification::ChangeController
                    )
                })
        })
        .filter_map(|e| match &e.affected {
            TargetFilter::SpecificObject { id } => state.objects.contains_key(id).then_some(*id),
            _ => None,
        })
        .collect();
    let control_revert_boundary = (!control_reverting.is_empty()).then(|| {
        super::layers::flush_layers(state);
        super::effects::gain_control::InstructionBoundary::Own(
            super::effects::gain_control::capture_control_change_instruction(
                state,
                control_reverting.iter().copied(),
            ),
        )
    });

    // CR 514.2: Prune "until end of turn" transient continuous effects.
    super::layers::prune_end_of_turn_effects(state);
    end_turn_limited_combat_phase_skips(state);
    // CR 514.2: Unused "this turn" next-spell effects expire before cleanup can grant priority.
    state.pending_spell_cost_reductions.clear();
    state.pending_next_spell_modifiers.clear();
    // CR 514.2: EndOfTurn mana retention survives the End → Cleanup phase
    // boundary and expires as part of this cleanup action. The units remain in
    // the pool until the ordinary CR 500.5 / CR 703.4q cleanup-exit drain.
    let seats: Vec<PlayerId> = state.players.iter().map(|player| player.id).collect();
    for seat in seats {
        edit_pool(state, seat, |pool| {
            pool.clear_expired_end_of_turn_retention_markers()
        });
    }

    // CR 613.1b: recompute layer-2 control now the effect is gone, then emit the
    // loss event for every object whose controller actually reverted.
    // CR 603.2c: the occurrences this cleanup publishes, as positions in the
    // action's event buffer.
    let reversion_start = events.len();
    if let Some(boundary) = control_revert_boundary {
        // CR 514.2: the members' pre-revert evidence was fixed above, before
        // the prune; read it now, then publish against the reverted board.
        let members: Vec<_> = control_reverting
            .iter()
            .map(|object_id| {
                super::effects::gain_control::instruction_member(state, &boundary, *object_id)
            })
            .collect();
        super::layers::flush_layers(state);
        let mut seen_reverting = HashSet::new();
        for (object_id, member) in control_reverting.into_iter().zip(members) {
            if !seen_reverting.insert(object_id) {
                continue;
            }
            let (Some(member), Some(new_controller)) =
                (member, state.objects.get(&object_id).map(|o| o.controller))
            else {
                continue;
            };
            super::effects::gain_control::publish_controller_changed(
                state,
                events,
                member,
                new_controller,
            );
        }
    }
    // CR 514.2 + CR 613.1b + CR 603.2: the control changes the layer pass
    // derived and no instruction published — a "for as long as" control
    // duration that lapsed because the reversion returned its source (Rubinia
    // Soulsinger), or one derived earlier in the turn — are published with the
    // reversion, so CR 514.3a settles their abilities in this cleanup step.
    super::layers::publish_layer_control_changes(state, events);
    if events.len() > reversion_start {
        // CR 603.2 + CR 603.10d + CR 603.7: the reversion triggers its
        // abilities as it happens. The printed lose-side abilities come from the
        // watchers its boundary latched before the prune above. The printed
        // gain-side abilities come from the reverted board. The delayed "when you
        // lose control ... this turn" abilities still exist here, because the
        // CR 514.2 "this turn" prune below has not run yet. CR 514.3a + CR 603.3b:
        // they join the preceding discard observers after all cleanup actions.
        defer_cleanup_observers(state, events, reversion_start);
    }
    // CR 514.2 + CR 611.2a: Expire casting permissions that end with this turn.
    super::layers::prune_end_of_turn_casting_permissions(state);

    // CR 514.2: Remove end-of-turn game restrictions (e.g., "this turn" damage
    // prevention disabled) and a granted-turn window at the cleanup of the turn
    // it names. Read `current_extra_turn` before the withdraw closure: the
    // closure runs under a mutable borrow of `state`.
    let current_extra_turn = state.current_extra_turn;
    state.withdraw_restrictions(|r| {
        use crate::types::ability::{GameRestriction, RestrictionExpiry};
        match r {
            GameRestriction::DamagePreventionDisabled { expiry, .. }
            | GameRestriction::ProhibitActivity { expiry, .. }
            | GameRestriction::CantEnterBattlefieldFrom { expiry, .. } => {
                matches!(expiry, RestrictionExpiry::EndOfTurn)
                    || matches!(
                        expiry,
                        RestrictionExpiry::UntilEndOfGrantedTurn { turn }
                            if Some(*turn) == current_extra_turn
                    )
            }
        }
    });

    // CR 603.7b + CR 513.2: Remove "this turn" delayed triggers at cleanup.
    // WheneverEvent (multi-fire, one_shot=false) triggers persist until cleanup.
    // An event-anchored one-shot that didn't fire expires ONLY when it states a
    // "this turn" duration (CR 603.7b "stated duration, such as 'this turn'"),
    // whether it is a `WhenNextEvent` or a filter-based dies / leaves / enters
    // condition ("When that creature dies this turn, …") — that duration ends at
    // this cleanup (CR 514.2) and must not carry over. A `Persistent` one (CR
    // 603.7b, no stated duration — The Pandorica's "when ~ becomes untapped or
    // leaves the battlefield", Ugin's "when that token leaves the battlefield",
    // Animate Dead's "when this Aura leaves the battlefield") has NO "this turn"
    // limit and must survive. The duration is read through
    // `DelayedTriggerCondition::one_shot_lifetime`.
    // Per CR 513.2 an unfired `AtNextPhase{End}` delayed trigger is likewise NOT
    // a "this turn" trigger: the end step "doesn't back up", so it legitimately
    // persists to the next turn's end step — it must survive this retain.
    let mut survivors = Vec::new();
    let mut expired = Vec::new();
    for trigger in std::mem::take(&mut state.delayed_triggers) {
        use crate::types::ability::{
            DelayedTriggerCondition as Cond, DelayedTriggerLifetime as Life, WheneverEventExpiry,
        };
        // CR 514.2: a default (`EndOfTurn`) `WheneverEvent` and a lingering
        // one-shot end at this cleanup — caught below by the `one_shot == false`
        // leg (a `WheneverEvent` has `one_shot == false`) and the stated-lifetime
        // `matches!` respectively.
        let retain = trigger.one_shot
            // CR 603.7b + CR 603.12: both a stated-"this turn" one-shot and any
            // reflexive that (defensively) escaped its creation-batch discard are
            // bounded to the creating turn — prune at cleanup.
            && !matches!(
                trigger.condition.one_shot_lifetime(),
                Some(Life::ThisTurn | Life::Reflexive)
            )
            // CR 603.7b + CR 514.2: Next-turn triggers survive cleanup until
            // their controller reaches the stated boundary.
            || match &trigger.condition {
                Cond::WheneverEvent {
                    expiry: WheneverEventExpiry::UntilControllersNextTurn { after, ends },
                    ..
                } => {
                    *ends == NextTurnExpiryBoundary::Start
                        || !matches!(after, TurnGate::After(floor) if state.turn_number > *floor)
                        || !delayed_trigger_controller_turn(
                            state,
                            trigger.controller,
                            state.active_player,
                        )
                }
                _ => false,
            };
        if retain {
            survivors.push(trigger);
        } else {
            expired.push(trigger);
        }
    }
    state.delayed_triggers = survivors;
    for trigger in expired {
        super::lifecycle::record_delayed_terminal(
            trigger.provenance.firing(),
            super::lifecycle::DelayedTerminalDisposition::CleanupExpired,
        );
    }

    // CR 514.2: Remove cleanup damage, preserving any permanent protected by a
    // "Damage isn't removed during cleanup steps" static (shared with the
    // deferred discard path so the protection holds regardless of discard).
    clear_cleanup_damage(state, events);

    clear_saddled_designations(state);
}

fn settle_cleanup(state: &mut GameState, events: &mut Vec<GameEvent>) -> Option<WaitingFor> {
    // CR 514.2 + CR 514.3a: callers finish damage removal and expiry before this check.
    let priority = active_player_priority(state);
    super::public_state::sync_waiting_for(state, &priority);
    // CR 514.3a + CR 603.3b: every trigger waiting at cleanup's first check
    // belongs to this boundary, including inline-collected discard observers.
    super::triggers::stamp_deferred_triggers_from(
        state,
        0,
        super::triggers::DeferredTriggerBatchOrigin::PriorityBoundary,
    );
    let start = events.len();
    let (departure_queued, performed) = super::sba::perform_cleanup_sbas(state, events);
    if matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
        return Some(state.waiting_for.clone());
    }
    let first_queued = state
        .deferred_triggers
        .len()
        .saturating_sub(departure_queued);
    defer_cleanup_observers(state, events, start);
    if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
        // CR 704.3 + CR 603.3b: retain this boundary's batch until the SBA answer.
        let origin = super::engine_priority::parked_batch_origin(&state.waiting_for);
        super::triggers::stamp_deferred_triggers_from(state, first_queued, origin);
        super::triggers::stamp_priority_boundary_batch(state, origin);
        let wf = state.waiting_for.clone();
        super::triggers::publish_step_entry_settlement_prompt(state, &wf);
        return Some(wf);
    }
    let waiting = !state.deferred_triggers.is_empty();
    if let Some(prompt) = super::triggers::drain_on_action_buffer(
        state,
        events,
        super::triggers::drain_deferred_trigger_queue,
    ) {
        super::triggers::publish_step_entry_settlement_prompt(state, &prompt);
        return Some(prompt);
    }
    (performed || waiting || !state.stack.is_empty()).then(|| active_player_priority(state))
}

/// Removes, from every object's live `replacement_definitions` and from its
/// `base_replacement_definitions`, each definition `expires_at_eot` accepts.
/// Called by `execute_cleanup` with its end-of-turn expiry predicate. Objects
/// holding no such definition on either surface are not written, and a base
/// list with nothing to remove is not reallocated, so both stay shared with
/// clones of the state.
fn expire_end_of_turn_replacement_definitions(
    state: &mut GameState,
    expires_at_eot: impl Fn(&ReplacementDefinition) -> bool,
) {
    state.objects.update_where(
        |_, obj| {
            obj.replacement_definitions.iter_all().any(&expires_at_eot)
                || obj.base_replacement_definitions.iter().any(&expires_at_eot)
        },
        |_, obj| {
            obj.replacement_definitions.retain(|r| !expires_at_eot(r));
            // CR 514.2: Clean up turn-bound replacement definitions from the base
            // definitions during the cleanup step so they do not persist. Turn-bound
            // riders (the die-exile rider) are base-installed by
            // `effects/add_target_replacement.rs`, so the base surface needs the same
            // `expiry`-keyed prune; printed statics carry `expiry: None` and survive.
            if obj.base_replacement_definitions.iter().any(&expires_at_eot) {
                std::sync::Arc::make_mut(&mut obj.base_replacement_definitions)
                    .retain(|r| !expires_at_eot(r));
            }
        },
    );
}

/// CR 702.171b + CR 514.2: both the designation and this turn's rider
/// history expire at cleanup, even if only one was present.
fn clear_saddled_designations(state: &mut GameState) {
    state.objects.update_where(
        |_, obj| obj.is_saddled || !obj.saddled_by.is_empty(),
        |_, obj| {
            obj.is_saddled = false;
            obj.saddled_by.clear();
        },
    );
}

#[derive(Clone, Copy)]
enum HandSizeSetter<'a> {
    Unlimited,
    SetTo(u32),
    EqualTo(&'a crate::types::ability::QuantityExpr),
}

#[derive(Clone, Copy)]
enum HandSizeEffect<'a> {
    Setter(HandSizeSetter<'a>),
    Adjustment(i32),
}

// CR 402.2: classify each hand-size definition once, before composition.
fn hand_size_effect(mode: &StaticMode) -> Option<HandSizeEffect<'_>> {
    match mode {
        StaticMode::NoMaximumHandSize => Some(HandSizeEffect::Setter(HandSizeSetter::Unlimited)),
        StaticMode::MaximumHandSize { modification } => Some(match modification {
            HandSizeModification::SetTo(n) => HandSizeEffect::Setter(HandSizeSetter::SetTo(*n)),
            HandSizeModification::EqualTo(expr) => {
                HandSizeEffect::Setter(HandSizeSetter::EqualTo(expr))
            }
            HandSizeModification::AdjustedBy(n) => HandSizeEffect::Adjustment(*n),
        }),
        StaticMode::Continuous
        | StaticMode::DamagePreventionDisabled { combat_scope: _ }
        | StaticMode::DamageNotRemovedDuringCleanup
        | StaticMode::LethalDamageDeterminedByPower
        | StaticMode::DamageAsThoughSourceHad { .. }
        | StaticMode::CantAttack
        | StaticMode::CantBlock
        | StaticMode::CantAttackOrBlock
        | StaticMode::AttackOnlyNeighbor
        | StaticMode::CantBecomeSuspected
        | StaticMode::CantBeAttacked
        | StaticMode::MaxAttackersEachCombat { .. }
        | StaticMode::MaxBlockersEachCombat { .. }
        | StaticMode::CantBeTargeted { .. }
        | StaticMode::CantBeCast { .. }
        | StaticMode::CantBeActivated { .. }
        | StaticMode::CantSearchLibrary { .. }
        | StaticMode::RestrictLibrarySearchToTop { .. }
        | StaticMode::ControlPlayersDuringOwnLibrarySearch { .. }
        | StaticMode::CantCauseSacrificeOrExile { .. }
        | StaticMode::CantCauseForcedAction { .. }
        | StaticMode::CastWithFlash
        | StaticMode::GrantsExtraVote
        | StaticMode::GrantsExtraVillainousChoice
        | StaticMode::CastWithKeyword { .. }
        | StaticMode::CastWithAlternativeCost { .. }
        | StaticMode::AlternativeKeywordCost { .. }
        | StaticMode::ModifyCost { .. }
        | StaticMode::ImposeAdditionalCost { .. }
        | StaticMode::ReduceAbilityCost { .. }
        | StaticMode::ReduceActionCost { .. }
        | StaticMode::ModifyActivationLimit { .. }
        | StaticMode::ActivateAsInstant { .. }
        | StaticMode::CantPayCost { .. }
        | StaticMode::CantSacrifice { .. }
        | StaticMode::CantGainLife
        | StaticMode::CantLoseLife
        | StaticMode::PlayerProtection(_)
        | StaticMode::MustAttack
        | StaticMode::MustAttackDefender { .. }
        | StaticMode::MustBlock
        | StaticMode::MustBlockAttacker { .. }
        | StaticMode::CantDraw { .. }
        | StaticMode::DrawFromBottom { .. }
        | StaticMode::DoubleTriggers { .. }
        | StaticMode::IgnoreHexproof
        | StaticMode::ExtraBlockers { .. }
        | StaticMode::RevealTopOfLibrary { .. }
        | StaticMode::RevealHand { .. }
        | StaticMode::GraveyardCastPermission { .. }
        | StaticMode::TopOfLibraryCastPermission { .. }
        | StaticMode::TopOfLibraryHasPlot
        | StaticMode::TopOfLibraryPlotPermission
        | StaticMode::CastFromHandFree { .. }
        | StaticMode::ExileCastPermission { .. }
        | StaticMode::LinkedCollectionCounterPlayPermission
        | StaticMode::CountersPersistAcrossZones { .. }
        | StaticMode::CantBeCountered
        | StaticMode::CantBeCopied
        | StaticMode::CantEnterBattlefieldFrom
        | StaticMode::CantCastFrom { .. }
        | StaticMode::CantCastDuring { .. }
        | StaticMode::CantActivateDuring { .. }
        | StaticMode::PerTurnCastLimit { .. }
        | StaticMode::PerTurnDrawLimit { .. }
        | StaticMode::SuppressTriggers { .. }
        | StaticMode::CantBeBlocked
        | StaticMode::CantBeBlockedExceptBy { .. }
        | StaticMode::CantBeBlockedBy { .. }
        | StaticMode::CantBeBlockedByMoreThan { .. }
        | StaticMode::CantBeBlockedUnlessAllBlock
        | StaticMode::AttachmentRestriction { .. }
        | StaticMode::Protection
        | StaticMode::Indestructible
        | StaticMode::CantBeDestroyed
        | StaticMode::CantBeRegenerated
        | StaticMode::CantSetSchemeInMotion
        | StaticMode::FlashBack
        | StaticMode::Shroud
        | StaticMode::Hexproof
        | StaticMode::Vigilance
        | StaticMode::Menace
        | StaticMode::Reach
        | StaticMode::Flying
        | StaticMode::Trample
        | StaticMode::Deathtouch
        | StaticMode::Lifelink
        | StaticMode::CantTap
        | StaticMode::CantUntap
        | StaticMode::MustBeBlocked { .. }
        | StaticMode::MustBeBlockedByAll { .. }
        | StaticMode::Goaded
        | StaticMode::MustAttackAwayFromSource
        | StaticMode::CombatAlone { .. }
        | StaticMode::CantCrew
        | StaticMode::CantPhaseIn
        | StaticMode::CrewContribution { .. }
        | StaticMode::MayLookAtTopOfLibrary { .. }
        | StaticMode::MayLookAtFaceDown
        | StaticMode::CantBeTurnedFaceUp
        | StaticMode::MayChooseNotToUntap
        | StaticMode::AdditionalLandDrop { .. }
        | StaticMode::EmblemStatic
        | StaticMode::BlockRestriction { .. }
        | StaticMode::MayPlayAdditionalLand
        | StaticMode::CantHaveKeyword { .. }
        | StaticMode::CantWinTheGame
        | StaticMode::CantLoseTheGame
        | StaticMode::RuleModExemption { .. }
        | StaticMode::SpeedCanIncreaseBeyondFour
        | StaticMode::DefilerCostReduction { .. }
        | StaticMode::SkipStep { .. }
        | StaticMode::SpendManaAsAnyColor { .. }
        | StaticMode::PayLifeAsColoredMana { .. }
        | StaticMode::StepEndUnspentMana { .. }
        | StaticMode::UnspentManaLossCausesLifeLoss
        | StaticMode::WinFirstCoinFlipSetEachTurn
        | StaticMode::CanAttackWithDefender
        | StaticMode::IgnoreLandwalkForBlocking { .. }
        | StaticMode::CanActivateAbilitiesAsThoughHaste
        | StaticMode::CanBlockShadow
        | StaticMode::CanBlockWhileTapped
        | StaticMode::AssignNoCombatDamage
        | StaticMode::UntapsDuringEachOtherPlayersUntapStep
        | StaticMode::DrawsDuringEachOtherPlayersDrawStep
        | StaticMode::MaxUntapPerType { .. }
        | StaticMode::EntersWithAdditionalCounters { .. }
        | StaticMode::CountersCantBeRemoved { .. }
        | StaticMode::CountsAsNamed { .. }
        | StaticMode::Other(_) => None,
    }
}

/// One functioning hand-size definition that applies to a player, with its
/// composition key (timestamp, source id, written index). CR 613.11 orders by
/// timestamp; the source id and written index are engine tie-breaks.
type HandSizeDefinition<'a> = (
    (u64, u64, usize),
    &'a crate::game::game_object::GameObject,
    HandSizeEffect<'a>,
);

/// CR 402.2 + CR 613.7a: every functioning hand-size static that applies to
/// `player`, keyed for composition. The single walk shared by
/// `maximum_hand_size` and the legacy-save validator.
fn hand_size_definitions(
    state: &GameState,
    player: PlayerId,
) -> smallvec::SmallVec<[HandSizeDefinition<'_>; 4]> {
    let context = super::static_abilities::StaticCheckContext {
        player_id: Some(player),
        ..Default::default()
    };
    state
        .battlefield
        .iter()
        .chain(state.command_zone.iter())
        .filter_map(|id| state.objects.get(id))
        .flat_map(|obj| {
            let context = &context;
            super::functioning_abilities::active_static_definitions_indexed(state, obj, None)
                .filter_map(move |(index, def)| {
                    let effect = hand_size_effect(&def.mode)?;
                    super::static_abilities::static_ability_match_applies(
                        state, &def.mode, context, obj, def,
                    )
                    .then(|| {
                        (
                            (obj.static_definition_timestamp(index), obj.id.0, index),
                            obj,
                            effect,
                        )
                    })
                })
        })
        .collect()
}

/// CR 613.11: an old emblem's zero timestamp cannot order competing hand-size
/// effects. A hand-size emblem with timestamp 0 beside any other permanent
/// carrying a hand-size effect, where at least one of the pair sets a specific
/// maximum, is refused whatever else is in play. The competitor is counted
/// even when it does not function now: phased out (CR 702.26d, it phases back
/// in with its old timestamp), under another player's control, or behind a
/// condition that is false. An emblem alone, or beside only "no maximum" and
/// adjustment effects, is order-independent and restores. No wire version or
/// field can recover chronology the old writer omitted.
pub(crate) fn validate_legacy_hand_size_order(
    state: &GameState,
) -> Result<(), crate::types::game_state::PersistedRestoreError> {
    fn effects(
        obj: &crate::game::game_object::GameObject,
    ) -> smallvec::SmallVec<[HandSizeEffect<'_>; 2]> {
        obj.static_definitions
            .iter_all()
            .filter_map(|def| hand_size_effect(&def.mode))
            .collect()
    }
    fn sets_specific_maximum(effects: &[HandSizeEffect<'_>]) -> bool {
        effects.iter().any(|effect| {
            matches!(
                effect,
                HandSizeEffect::Setter(HandSizeSetter::SetTo(_) | HandSizeSetter::EqualTo(_))
            )
        })
    }
    let holders: smallvec::SmallVec<[_; 4]> = state
        .battlefield
        .iter()
        .chain(state.command_zone.iter())
        .filter_map(|id| state.objects.get(id))
        .map(|obj| (obj, effects(obj)))
        .filter(|(_, effects)| !effects.is_empty())
        .collect();
    let conflicting = holders.iter().find(|(emblem, emblem_effects)| {
        emblem.is_emblem
            && emblem.timestamp == 0
            && holders.iter().any(|(other, other_effects)| {
                other.id != emblem.id
                    && (sets_specific_maximum(emblem_effects)
                        || sets_specific_maximum(other_effects))
            })
    });
    match conflicting {
        Some((emblem, _)) => Err(
            crate::types::game_state::PersistedRestoreError::AmbiguousLegacyHandSizeOrder {
                emblem: emblem.id,
            },
        ),
        None => Ok(()),
    }
}

/// CR 120.1 + CR 120.2b + CR 500.1 + CR 603.4 + CR 514.2 + CR 113.6m: refuse a
/// save whose prior-turn damage ledger was never persisted when the restored
/// game can read last-turn damage. Unavailable history is never invented as a
/// quiet turn; a recorded quiet turn (`[]`) never reaches this refusal.
pub(crate) fn validate_legacy_damage_history(
    state: &GameState,
    legacy_unrecorded_damage_history: bool,
) -> Result<(), PersistedRestoreError> {
    if !legacy_unrecorded_damage_history {
        return Ok(());
    }
    if crate::game::restore_history_scan::state_has_last_turn_damage_history_reader(state) {
        Err(PersistedRestoreError::LegacyLastTurnDamageHistoryNotRestorable)
    } else {
        Ok(())
    }
}

/// CR 613.7m + CR 603.6a: whether two permanents entered the battlefield in one simultaneous
/// move. The authority is the `entry_group` each permanent records when its logical zone-change
/// group completes (`triggers::stamp_entry_groups`); it lives on the permanent, so the answer
/// holds at a later turn's cleanup too. Two separate resolutions of one source record different
/// groups, and a lone entry records none.
fn entered_together(
    first: &crate::game::game_object::GameObject,
    second: &crate::game::game_object::GameObject,
) -> bool {
    first.id != second.id && first.entry_group.is_some() && first.entry_group == second.entry_group
}

/// CR 402.2 + CR 613.7a + CR 613.11: compose rule-changing statics by source
/// timestamp. Ties fall back to the engine's source id and written order.
pub(crate) fn maximum_hand_size(state: &GameState, player: PlayerId) -> Option<usize> {
    let definitions = hand_size_definitions(state, player);
    #[expect(clippy::disallowed_methods, reason = "timestamp order")]
    let setter = definitions
        .iter()
        .filter_map(|(key, obj, effect)| match effect {
            HandSizeEffect::Setter(setter) => Some((*key, *obj, *setter)),
            HandSizeEffect::Adjustment(_) => None,
        })
        .max_by_key(|(key, _, _)| *key);
    // CR 613.7m: simultaneous entrants are timestamped in APNAP order, each player ordering
    // their own. The engine does neither yet, so a setter that entered together with a "no
    // maximum" setter has no reliable order against it. Keep the pre-timestamp result, where
    // "no maximum" wins, instead of a forced discard from the engine's own move order. For two
    // players' permanents this can keep a hand that APNAP order would reduce.
    if let Some((_, winner, HandSizeSetter::SetTo(_) | HandSizeSetter::EqualTo(_))) = setter {
        if definitions.iter().any(|(_, other, effect)| {
            matches!(effect, HandSizeEffect::Setter(HandSizeSetter::Unlimited))
                && entered_together(winner, other)
        }) {
            return None;
        }
    }
    let mut value = match setter {
        Some((_, _, HandSizeSetter::Unlimited)) => return None,
        Some((_, _, HandSizeSetter::SetTo(n))) => i64::from(n),
        Some((_, obj, HandSizeSetter::EqualTo(expr))) => i64::from(
            super::quantity::resolve_quantity(state, expr, obj.controller, obj.id),
        ),
        None => 7,
    };
    for (key, _, effect) in definitions {
        if setter.is_none_or(|(setter_key, _, _)| key > setter_key) {
            match effect {
                HandSizeEffect::Adjustment(n) => value += i64::from(n),
                HandSizeEffect::Setter(_) => {}
            }
        }
    }
    Some(usize::try_from(value.max(0)).unwrap_or(usize::MAX))
}

/// CR 805.6: accept every choice before moving any selected occurrence.
pub fn finish_cleanup_discard(
    state: &mut GameState,
    player: PlayerId,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> bool {
    let mut batch = state
        .pending_cleanup_discards
        .take()
        .map(|batch| *batch)
        .unwrap_or_default();
    if let Some((expected, _)) = batch.choices.pop_front() {
        debug_assert_eq!(expected, player);
    }
    batch.selected.extend(chosen.iter().map(|&id| {
        (
            player,
            super::effects::discard::pin_paused_occurrence(state, id),
        )
    }));
    if !batch.choices.is_empty() {
        state.set_waiting_for(next_cleanup_prompt(state, &batch.choices));
        state.pending_cleanup_discards = Some(Box::new(batch));
        return true;
    }
    deliver_cleanup_discards(state, batch, events.len(), events)
}

/// CR 603.2 + CR 514.3a: observe before expiry, place only after cleanup SBAs.
fn defer_cleanup_observers(state: &mut GameState, events: &[GameEvent], start: usize) {
    if start < events.len() {
        let first = state.deferred_triggers.len();
        super::triggers::collect_unclaimed_triggers_into_deferred(state, events, start, None);
        super::triggers::stamp_deferred_triggers_from(
            state,
            first,
            super::triggers::DeferredTriggerBatchOrigin::PriorityBoundary,
        );
        super::triggers::claim_events_for_ordinary_collection(state, events, start);
    }
}

pub(super) fn deliver_cleanup_discards(
    state: &mut GameState,
    batch: PendingCleanupDiscards,
    start: usize,
    events: &mut Vec<GameEvent>,
) -> bool {
    if deliver_cleanup_discards_before_sba(state, batch, start, events) {
        return true;
    }
    if let Some(waiting) = settle_cleanup(state, events) {
        super::public_state::sync_waiting_for(state, &waiting);
        return true;
    }
    false
}

/// CR 514.1 + CR 514.2 + CR 704.3: finish cleanup's actions without recursively
/// running SBAs or placing triggers when a departure's caller already owns that pass.
pub(super) fn deliver_cleanup_discards_before_sba(
    state: &mut GameState,
    batch: PendingCleanupDiscards,
    start: usize,
    events: &mut Vec<GameEvent>,
) -> bool {
    use super::zone_pipeline::{
        move_objects_simultaneously_then, BatchMoveResult, ZoneMoveRequest,
    };
    let first_queued = state.deferred_triggers.len();
    // CR 805.6 + CR 404.3: retain each owner's chosen graveyard order.
    let requests: Vec<_> = batch
        .selected
        .into_iter()
        .filter(|(seat, card)| super::players::is_alive(state, *seat) && card.is_current(state))
        .map(|(_, card)| ZoneMoveRequest::discard(card.object_id, None))
        .collect();
    if !requests.is_empty() {
        state.set_waiting_for(active_player_priority(state));
        if matches!(
            move_objects_simultaneously_then(state, requests, None, events),
            BatchMoveResult::NeedsChoice
        ) {
            // All picks and the retired legacy authority have transferred to the stage.
            state.pending_cleanup_discards = Some(Box::default());
            return true;
        }
    }
    defer_cleanup_observers(state, events, start);
    super::triggers::stamp_deferred_triggers_from(
        state,
        first_queued,
        super::triggers::DeferredTriggerBatchOrigin::PriorityBoundary,
    );
    finish_cleanup_actions(state, events);
    let priority = active_player_priority(state);
    super::public_state::sync_waiting_for(state, &priority);
    false
}

/// CR 103.8: Whether the player who goes first skips their first draw step.
/// - CR 103.8a: In a two-player game, the player who plays first skips it.
/// - CR 103.8b: In Two-Headed Giant, the team who plays first skips it.
/// - CR 103.8c: In all other multiplayer games (Free-for-All, 3+ player
///   Commander, etc.) no player skips the draw step of their first turn.
///
/// The two-player check uses `state.players.len() == 2` rather than the
/// game format, because a two-player Commander game is still a two-player
/// game per CR 903.2 (Commander supports both two-player and multiplayer
/// setups) — the skip rule applies to it.
///
/// The team case intentionally checks the 2HG family rather than the broader
/// `team_based` axis: CR 103.8b names Two-Headed Giant specifically, while
/// CR 805 shared-team-turns can be used by other multiplayer variants.
/// 2HG Commander is a Two-Headed Giant game (two teams of two per CR 810.1),
/// so its starting team skips too.
pub fn first_player_skips_first_draw(state: &GameState) -> bool {
    state.format_config.format.is_two_headed_giant_family() || state.players.len() == 2
}

/// CR 103.8 + CR 614.1b + CR 614.10: Whether the active player should skip
/// the draw step right now. Combines the first-turn rule above with any
/// "skip your draw step" static / one-shot replacements.
pub fn should_skip_draw(state: &GameState) -> bool {
    // Horde Magic: the Horde has no hand and never draws — every Horde turn
    // it reveals-and-casts from its library instead (skipping the draw also
    // keeps it clear of the deck-out draw-loss SBA). Kept in lockstep with
    // the executor's Draw gate below.
    step_skip(state, Phase::Draw).is_some() || super::horde::is_horde_turn(state)
}

/// CR 614.1b + CR 614.10: Check whether the active player should skip the given
/// step due to a static step-skip replacement that affects them.
fn should_skip_step_static(state: &GameState, step: Phase) -> bool {
    let active = state.active_player;
    let context = super::static_abilities::StaticCheckContext {
        player_id: Some(active),
        ..Default::default()
    };
    // CR 702.26b + CR 604.1: `active_static_definitions` owns the gating.
    state.battlefield.iter().any(|id| {
        state.objects.get(id).is_some_and(|obj| {
            super::functioning_abilities::active_static_definitions(state, obj).any(|sd| {
                if sd.mode != (StaticMode::SkipStep { step }) {
                    return false;
                }

                if let Some(ref affected) = sd.affected {
                    super::static_abilities::static_filter_matches(state, &context, affected, *id)
                } else {
                    obj.controller == active
                }
            })
        })
    })
}

/// CR 614.10a: Consume a one-shot "skip your next [step] step" only when that
/// step would otherwise occur. Static step skips are checked first by callers.
fn consume_next_step_skip(state: &mut GameState, step: Phase) -> bool {
    let idx = state.active_player.0 as usize;
    let Some(skips) = state.steps_to_skip.get_mut(idx) else {
        return false;
    };
    let Some(count) = skips.get_mut(&step) else {
        return false;
    };
    if *count == 0 {
        return false;
    }
    *count -= 1;
    if *count == 0 {
        skips.remove(&step);
    }
    true
}

/// CR 514.2: a "skips their next combat phase this turn" that found no further
/// combat phase ends with the turn.
fn end_turn_limited_combat_phase_skips(state: &mut GameState) {
    state
        .pending_combat_phase_skips
        .retain(|skip| skip.duration != Some(crate::types::ability::Duration::UntilEndOfTurn));
}

/// CR 500.11 + CR 614.10: why the untap, upkeep or draw step about to begin
/// is skipped instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepSkip {
    /// CR 103.8a + CR 103.8b: the starting player's first natural draw step.
    FirstDraw,
    /// CR 614.1b + CR 614.10: a static "skip your <step> step" (Necropotence, Stasis).
    Static,
    /// CR 614.10a: a one-shot "skip your next <step> step", used up by this skip.
    NextOccurrence,
}

/// CR 500.11 + CR 614.10: the skip, if any, that replaces the beginning of
/// `step` for the active player. Only the untap, upkeep and draw steps are
/// decided here. The begin-phase replacement pipeline (CR 614.1b) runs first;
/// CR 508.8 and CR 725.1d / CR 725.2d skip past a step without entering it.
/// Pure: a pending one-shot skip is reported, not used up.
fn step_skip(state: &GameState, step: Phase) -> Option<StepSkip> {
    step_skip_in_unit(state, step, in_added_unit(state))
}

fn step_skip_in_unit(state: &GameState, step: Phase, added: bool) -> Option<StepSkip> {
    let first_draw = match step {
        // CR 103.8: The starting player skips their first-turn draw step only
        // in a two-player game (CR 103.8a) or Two-Headed Giant (CR 103.8b) —
        // not in 3+ player multiplayer (CR 103.8c).
        // CR 103.8a: only the STARTING player's FIRST (natural) draw step is
        // skipped. `extra_phase_resume` is empty at the natural draw step,
        // including after an upkeep added after the upkeep
        // (`added_upkeep_step_after_upkeep_continues_to_draw`). An inserted
        // beginning phase's draw step has a unit record on it, so it is not
        // that first draw and must not be skipped (Temple of Atropos as the
        // turn-1 starting plane).
        // CR 614.10a + CR 614.1b: the static and one-shot "skip your draw step"
        // checks below are intentionally NOT exempted — those skip every draw.
        Phase::Draw => state.turn_number == 1 && first_player_skips_first_draw(state) && !added,
        Phase::Untap | Phase::Upkeep => false,
        Phase::PreCombatMain
        | Phase::BeginCombat
        | Phase::DeclareAttackers
        | Phase::DeclareBlockers
        | Phase::CombatDamage
        | Phase::EndCombat
        | Phase::PostCombatMain
        | Phase::End
        | Phase::Cleanup => return None,
    };
    if first_draw {
        return Some(StepSkip::FirstDraw);
    }
    if should_skip_step_static(state, step) {
        return Some(StepSkip::Static);
    }
    has_pending_next_step_skip(state, step).then_some(StepSkip::NextOccurrence)
}

/// CR 614.10a: whether the active player has a one-shot skip pending for `step`.
fn has_pending_next_step_skip(state: &GameState, step: Phase) -> bool {
    state
        .steps_to_skip
        .get(state.active_player.0 as usize)
        .and_then(|skips| skips.get(&step))
        .is_some_and(|&count| count > 0)
}

/// CR 614.10 + CR 614.10a: whether `step` is skipped as it would begin, using up
/// a one-shot skip when that is the reason.
fn should_skip_step_now(state: &mut GameState, step: Phase) -> bool {
    match step_skip(state, step) {
        None => false,
        Some(StepSkip::NextOccurrence) => consume_next_step_skip(state, step),
        Some(StepSkip::FirstDraw | StepSkip::Static) => true,
    }
}

/// CR 500.1 + CR 500.8 + CR 500.9 + CR 500.11: record that `step` begins, unless
/// it is skipped as it would begin. The only writer of `steps_started_this_turn`.
pub(super) fn record_step_begin(state: &mut GameState, step: Phase) {
    // CR 611.3a: a layer result that read the step in progress applies to the new step at once.
    if state.layers_read_current_step {
        state.layers_dirty.mark_full();
    }
    if step_skip(state, step).is_none() {
        state.steps_started_this_turn.record(step);
    }
    // A stop that held in the previous step is a new stop in this one, and the
    // engine takes a trigger seen in an earlier step as a new one.
    for record in state.pass_turn_shortcuts.values_mut() {
        record.consumed_step = None;
        record.passed_triggers.clear();
    }
}

/// CR 505.4 + CR 715.3c: As the precombat main phase begins, the active player puts a lore
/// counter on each Saga they control with one or more chapter abilities. A Saga whose chapter
/// abilities were removed (CR 305.7: Urza's Saga under Blood Moon; CR 613.1f: a Saga creature
/// under Humility) gets none. This is a turn-based action, not a triggered ability.
fn add_lore_counters_to_sagas(state: &mut GameState, events: &mut Vec<GameEvent>) -> bool {
    let active = state.active_player;
    let saga_ids: Vec<_> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            // CR 715.3c + CR 715.2d: "with one or more chapter abilities" — the same authority
            // CR 715.4's sacrifice reads, on the layer state settled by the phase's entry flush
            // (hold_step_beginning_triggers).
            state
                .objects
                .get(id)
                .is_some_and(|obj| obj.controller == active && obj.final_chapter_number().is_some())
        })
        .collect();

    // CR 614.1: Route through replacement pipeline so Vorinclex-class effects apply.
    // CR 614.16: the lore placement is a turn-based action — fail closed.
    for (index, saga_id) in saga_ids.iter().copied().enumerate() {
        if !super::effects::counters::add_counter_with_replacement(
            state,
            active,
            saga_id,
            CounterType::Lore,
            1,
            CounterCause::Other,
            events,
        ) {
            let remaining = saga_ids[index + 1..]
                .iter()
                .copied()
                .map(|object_id| PendingCounterAddition::Object {
                    actor: active,
                    object_id,
                    counter_type: CounterType::Lore,
                    count: 1,
                    cause: CounterCause::Other,
                    ability_tag: None,
                })
                .collect();
            super::effects::counters::stash_pending_counter_additions(
                state,
                remaining,
                PendingEffectResolved::with_post_actions_without_effect(
                    EffectKind::GenericEffect,
                    saga_id,
                    Vec::new(),
                ),
            );
            return false;
        }
    }
    true
}

/// CR 500.6 + CR 703.4: the end of this step's entry in `events` — the index just after the
/// `PhaseChanged` this entry emitted for `state.phase` — where the turn-based actions
/// performed as the step begins start. `events.len()` when this buffer holds no entry event
/// (an entry an earlier action finished).
fn step_entry_end(state: &GameState, events: &[GameEvent]) -> usize {
    events
        .iter()
        .rposition(
            |event| matches!(event, GameEvent::PhaseChanged { phase } if *phase == state.phase),
        )
        .map_or(events.len(), |index| index + 1)
}

/// CR 500.6: this step's entry events — the `PhaseChanged` this entry emitted for `state.phase`, or one
/// fabricated for it when `events` holds none (an entry an earlier action finished) — and the input of the
/// step's delayed-trigger scan (the whole buffer when the entry event is present, else the fabricated entry).
fn step_entry_events<'a>(
    state: &GameState,
    events: &'a [GameEvent],
) -> (Vec<GameEvent>, std::borrow::Cow<'a, [GameEvent]>) {
    let phase_events: Vec<GameEvent> = events
        .iter()
        .filter(|event| matches!(event, GameEvent::PhaseChanged { phase } if *phase == state.phase))
        .cloned()
        .collect();
    if phase_events.is_empty() {
        let fallback = vec![GameEvent::PhaseChanged { phase: state.phase }];
        (fallback.clone(), std::borrow::Cow::Owned(fallback))
    } else {
        (phase_events, std::borrow::Cow::Borrowed(events))
    }
}

/// CR 500.6 + CR 117.3a + CR 503.1a + CR 603.3b: this step's first trigger batch, before it is put on the stack:
/// the held step-entry partition — the abilities that triggered as the step began
/// ([`hold_step_beginning_triggers`]), during its turn-based actions and at its state-based check
/// ([`hold_turn_based_action_triggers`]), and, after a skipped upkeep (CR 502.4 + CR 614.10a), the untap step's.
/// Their controllers order them together in one APNAP batch, regardless of when they triggered. A live
/// resolution keeps the partition held for a later drain.
///
/// Returns the batch and the input of the step's delayed-trigger scan ([`step_entry_events`]). The single
/// authority for this step's entry batch: [`process_phase_triggers`] places it and [`park_step_entry_triggers`]
/// queues it behind a wait, so the two cannot disagree.
fn step_entry_trigger_batch(
    state: &mut GameState,
    events: &[GameEvent],
) -> (Vec<super::triggers::PendingTriggerContext>, Vec<GameEvent>) {
    let (_, delayed_events) = step_entry_events(state, events);
    let contexts = if super::triggers::should_drain_deferred_triggers_now(state) {
        super::triggers::take_turn_based_action_trigger_batch(state)
    } else {
        Vec::new()
    };
    (contexts, delayed_events.into_owned())
}

/// CR 500.6 + CR 603.2 + CR 603.4: the abilities that trigger "at the beginning of" this step trigger as it
/// begins — after the effects that last until it expire (CR 500.4) and before its turn-based actions (CR 703.3)
/// and its state-based check (CR 117.5) can remove a source or change an intervening "if" condition. They are
/// held for the step's first batch ([`step_entry_trigger_batch`]).
///
/// The designations static abilities grant "any time" are settled first, through their eager authorities:
/// CR 702.131b (Ascend: a player who controls ten permanents has the city's blessing — Twilight Prophet) and
/// CR 702.195a (Storied: a player who controls three artifacts, Sagas and/or legendary permanents has an
/// enduring story — Bifur, Melodic Rider); CR 702.195c: continuous effects are reapplied before trigger
/// conditions are checked (both helpers flush layers when they grant). Designations a state-based action grants
/// (CR 704.5aa speed, CR 704.5t dungeon completion) come after the beginning, at the step's check.
/// CR 613.1: the characteristics the triggers are matched against are current.
fn hold_step_beginning_triggers(state: &mut GameState, events: &mut Vec<GameEvent>) {
    super::sba::apply_city_blessing_if_triggered(state, events);
    super::sba::apply_enduring_story_if_triggered(state, events);
    if state.layers_dirty.is_dirty() {
        super::layers::flush_layers(state);
    }
    let (phase_events, _) = step_entry_events(state, events);
    let contexts = super::triggers::collect_triggers_for_batch(state, &phase_events);
    super::triggers::queue_parked_trigger_contexts(
        state,
        contexts,
        super::triggers::DeferredTriggerBatchOrigin::TurnBasedAction,
    );
}

/// CR 117.5 + CR 704.3: before this step's first batch is put on the stack, the game performs state-based
/// actions — the untap step's phasing (CR 502.4: no player received priority since) or a skipped upkeep can have
/// left one due. The abilities their events trigger wait with the step's batch (CR 603.3b). A state-based choice
/// (`ChooseLegend`, CR 704.5j) parks the batch behind it ([`park_step_entry_triggers`]); a game that ended
/// places nothing (CR 104.1). Returns the wait the step stops at, or `None` to place the batch.
/// A player who leaves the game at this check (CR 800.4a) does not have the step's held batch put on the stack in the
/// middle of the check: the in-pass form leaves the queue to [`process_phase_triggers`], so the departure's own triggers
/// join the same CR 603.3b batch (CR 800.4d drops the departed player's).
fn check_state_based_actions_before_step_batch(
    state: &mut GameState,
    events: &[GameEvent],
    events_out: &mut Vec<GameEvent>,
) -> Option<WaitingFor> {
    let waiting_before = state.waiting_for.clone();
    let sba_start = events_out.len();
    let departure_queued = super::sba::check_state_based_actions_in_pass(state, events_out);
    // CR 104.1: a game the check ended places nothing; ending it already retired the queue
    // (`elimination` → `retire_finished_game_triggers`, elimination.rs:502).
    if matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
        return Some(state.waiting_for.clone());
    }
    // CR 603.10a + CR 603.3b: a player's departure at this check queued its own triggers
    // (the last `departure_queued` contexts) and claimed its occurrences; they wait with the
    // step's batch like the rest of the check's.
    super::triggers::stamp_deferred_triggers_from(
        state,
        state
            .deferred_triggers
            .len()
            .saturating_sub(departure_queued),
        super::triggers::DeferredTriggerBatchOrigin::TurnBasedAction,
    );
    hold_turn_based_action_triggers(state, events_out, sba_start);
    if state.waiting_for != waiting_before
        && !matches!(state.waiting_for, WaitingFor::Priority { .. })
    {
        park_step_entry_triggers(state, events);
        return Some(state.waiting_for.clone());
    }
    None
}

/// CR 503.1 / CR 504.2 / CR 507.1 / CR 513.1: Process phase triggers for the current step.
/// Fabricates a PhaseChanged event for `state.phase` and runs trigger matching.
/// CR 117.3a + CR 503.1a + CR 603.3b: the held turn-based-action triggers join this boundary's own triggers in one batch.
///
/// CR 117.5 + CR 704.3: state-based actions are performed first ([`check_state_based_actions_before_step_batch`]).
///
/// Returns `(fired, ordering_prompt)`:
/// * `fired` is `true` if any triggers were placed on the stack, are pending
///   target selection, or are awaiting CR 603.3b ordering.
/// * `ordering_prompt` is `Some(...)` when the phase must pause before priority:
///   - `WaitingFor::OrderTriggers { .. }` when 2+ simultaneous triggers controlled
///     by the same player fired and that player must order them (CR 603.3b), or
///   - an active trigger prompt (`TriggerTargetSelection`, etc.) when
///     `pending_trigger` / `deferred_triggers` still hold unresolved work (CR
///     603.3). The caller MUST surface this prompt instead of granting priority.
///
/// CR 117.5 + CR 603.3: this function is a stack-placement point. Abilities
/// waiting in `deferred_triggers` are put on the stack here, not merely
/// reported, so a parked batch cannot survive a phase or step boundary.
/// Individual arms must NOT re-derive their own deferred-queue guards; the
/// `Phase::CombatDamage` guard in `auto_advance_once` (issue #1350) predates
/// this and is retained because it also covers `pending_trigger`.
///
/// The CLEANUP step does not reach this function. On the non-discard path,
/// CR 514.3a is handled by the deferred-trigger block in `execute_cleanup`. When
/// cleanup instead pauses for discard to maximum hand size, the resume runs
/// `finish_cleanup_discard` and then the post-action pipeline — it does not
/// re-enter `execute_cleanup` — so on that path CR 514.3a settles at the
/// pipeline's drain rather than in `execute_cleanup`.
fn process_phase_triggers(
    state: &mut GameState,
    events: &[GameEvent],
    events_out: &mut Vec<GameEvent>,
) -> (bool, Option<WaitingFor>) {
    if let Some(prompt) = check_state_based_actions_before_step_batch(state, events, events_out) {
        super::triggers::publish_step_entry_settlement_prompt(state, &prompt);
        return (false, Some(prompt));
    }
    let (normal_pending, delayed_events) = step_entry_trigger_batch(state, events);
    // CR 603.2c: the batch dispatches its windows on the action buffer (the one
    // `hold_turn_based_action_triggers` claims on), so their collected ranges are
    // claimed and the post-action ordinary scan does not collect them again.
    let outcome =
        super::triggers::drain_on_action_buffer(state, events_out, |state, events_out| {
            super::triggers::process_collected_triggers_with_delayed_phase_events(
                state,
                normal_pending,
                &delayed_events,
                events_out,
            )
        });
    // CR 117.3a + CR 117.5 + CR 603.3: reaching this point in a phase/step arm
    // IS the moment "a player would receive priority", so abilities already
    // waiting in `deferred_triggers` must be PUT ON THE STACK here, not merely
    // reported. This mirrors what `engine_priority::run_post_action_pipeline`
    // already does at the sibling (`WaitingFor::Priority`) boundary, using the
    // same authority and the same gate.
    //
    // This is load-bearing, not belt-and-braces: a direct call to
    // `engine::start_game_with_starting_player` (an explicit starter, replay
    // reconstruction, `engine::start_game_winner_plays_first`) and
    // `engine::start_game_skip_mulligan` drive `turns::auto_advance` and return
    // an `ActionResult` without going through the post-action pipeline, so on
    // those paths the pipeline's drain does not run and a parked batch would
    // survive the boundary if this drain were removed. (Stated structurally
    // rather than as "the only drain on those paths": that would be a universal
    // over drain sites, and no search performed here could bound them.)
    // Regression: `parked_queue_drains_at_first_upkeep_from_start_game`.
    //
    // `drain_deferred_trigger_queue`'s gate refuses only a resolution still
    // under way. A refusal CANNOT re-wedge the game — a
    // `None` prompt makes every calling arm fall through to
    // `WaitingFor::Priority`, which is answerable and re-drains through the
    // post-action pipeline.
    //
    // NOTE: unlike the post-action pipeline's deferred-drain branch, this drain
    // is not gated on `skip_deferred_trigger_drain` — and does not need to be.
    //
    // Do NOT defend that with a census of the flag's call sites. The opt-out can
    // be passed positionally (as it is by the trailing `true` in
    // `engine_resolution_choices::park_cast_during_resolution_cast_observers`),
    // and a positional literal carries no identifier, so no search for the
    // flag's name can enumerate the sites that set it.
    //
    // The gate is the protection instead. The flag exists to hold a drain back
    // while a parent resolution continuation is still open (CR 608.2e, issue
    // #1793). That condition is a property of state, and this drain already
    // tests it directly: `drain_deferred_trigger_queue` is gated by
    // `can_drain_deferred_triggers`, which refuses unless
    // `triggers::resolution_completion_can_settle` — the same predicate that
    // guards the pipeline's sibling branch, and the one that returns `false`
    // while `resolving_stack_entry` is live under a resolution-choice prompt.
    // So the opt-out's condition is enforced here from state rather than
    // inherited through a parameter, and a caller that sets the flag cannot
    // lose its effect by reaching this path.
    let prompt = match outcome.prompt {
        Some(prompt) => Some(prompt),
        None => super::triggers::drain_on_action_buffer(
            state,
            events_out,
            super::triggers::drain_deferred_trigger_queue,
        ),
    };
    // CR 500.6 + CR 117.3a + CR 117.5 + CR 603.3 + CR 603.3d: synchronize the
    // returned step-entry pause wait and record the living active priority seat
    // separately from the prompted trigger controller, so completing a
    // non-active player's step-entry prompt still hands priority to the active
    // player (or next living seat in turn order).
    if let Some(ref wf) = prompt {
        super::triggers::publish_step_entry_settlement_prompt(state, wf);
    }
    (outcome.fired, prompt)
}

/// CR 500.6 + CR 117.5 + CR 603.3 + CR 603.3b: this step's beginning processing returned
/// to a wait before [`process_phase_triggers`] put its first batch on the stack — a
/// state-based choice at the step's check before placement (CR 704.3), a CR 616.1 replacement choice on the draw (CR 504.1) or
/// on a Saga's lore counter (CR 715.3c) or on the roll to visit (CR 706.1), the contraption prompt, the Paradigm offer, or a
/// Horde reveal or post-combat activation. That batch has already triggered and no player
/// receives priority for the wait, so it is queued behind it, stamped the way the
/// post-action pipeline stamps its own parked batch (`engine_priority::parked_batch_origin`):
/// the answer's priority boundary puts it on the stack exactly once, with the answer's own
/// triggers, in one CR 603.3b batch. Phase-keyed delayed triggers (CR 603.7a) are parked
/// with it. This function places nothing.
///
/// CR 104.1: once the game is over, nothing is queued.
fn park_step_entry_triggers(state: &mut GameState, events: &[GameEvent]) {
    if matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
        return;
    }
    let origin = super::engine_priority::parked_batch_origin(&state.waiting_for);
    let (contexts, delayed_events) = step_entry_trigger_batch(state, events);
    super::triggers::queue_parked_trigger_contexts(state, contexts, origin);
    // CR 603.7a: `process_phase_triggers` scans `delayed_events` for phase-keyed delayed
    // triggers only (`PhaseChangedOnly`); the parked collector matches every event it is
    // given, so it is given exactly the entry events.
    let phase_changes: Vec<GameEvent> = delayed_events
        .into_iter()
        .filter(|event| matches!(event, GameEvent::PhaseChanged { .. }))
        .collect();
    super::triggers::collect_parked_delayed_triggers_into_deferred(state, &phase_changes, origin);
}

/// CR 117.3a + CR 800.4j: the priority a step grants where its active player would receive it. When the active
/// player left the game during the step's beginning — at its state-based check (CR 704.3) or its turn-based
/// action — the next player in turn order still in the game receives it (`engine::living_priority_seat`).
fn active_player_priority(state: &GameState) -> WaitingFor {
    WaitingFor::Priority {
        player: super::engine::living_priority_seat(state),
    }
}

/// One production turn-interpreter iteration. The outer [`auto_advance`] loop
/// is the only normal caller that may repeat these units; a future bounded
/// prospective transition can therefore share one committed unit without
/// acquiring the loop authority.
enum AutoAdvanceStep {
    Continue,
    Waiting(Box<WaitingFor>),
    Deferred,
}

impl AutoAdvanceStep {
    fn waiting(waiting_for: WaitingFor) -> Self {
        Self::Waiting(Box::new(waiting_for))
    }
}

pub fn auto_advance(state: &mut GameState, events: &mut Vec<GameEvent>) -> WaitingFor {
    auto_advance_reporting_deferral(state, events).0
}

/// [`auto_advance`], also reporting whether it stopped at a phase transition
/// deferred until a live resolution settles (the cleanup step, or a leave that
/// ends the turn; see [`phase_transition_requires_settlement`]). A deferred
/// stop returns the unchanged waiting state, so the owner pipeline must retry
/// the transition once it has settled the resolution.
pub(crate) fn auto_advance_reporting_deferral(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> (WaitingFor, bool) {
    loop {
        match auto_advance_once(state, events) {
            AutoAdvanceStep::Continue => {}
            AutoAdvanceStep::Waiting(waiting_for) => return (*waiting_for, false),
            AutoAdvanceStep::Deferred => return (state.waiting_for.clone(), true),
        }
    }
}

fn auto_advance_once(state: &mut GameState, events: &mut Vec<GameEvent>) -> AutoAdvanceStep {
    if matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
        return AutoAdvanceStep::waiting(state.waiting_for.clone());
    }
    // CR 703.4q + CR 616.1: A step-end empty-mana drain paused on a
    // player's CR 616.1 choice. Surface the prompt so the engine round-
    // trips through `GameAction::ChooseReplacement`; the drain resumes
    // via the `EmptyManaPool` arm of `handle_replacement_choice`.
    if state.pending_phase_transition_progress.is_some() {
        state.deferred_step_trigger_resume = Some(state.phase);
        return AutoAdvanceStep::waiting(state.waiting_for.clone());
    }

    // CR 800.4j: a turn whose active player has left continues to its completion.
    if !super::players::is_alive(state, state.active_player) {
        // CR 800.4j + CR 704.3 + CR 800.4d: the turn continues to its completion,
        // so a combat-damage batch parked on a CR 616.1 answer that died with the
        // active player still OWES its CR 603.3b triggers to every OTHER player.
        // No rule ends them: CR 800.4d drops only the departed seat's abilities,
        // and unlike CR 725.1a / CR 725.2a (which DO make pre-process triggers
        // cease to exist, and which `end_phase::clear_preexisting_unstacked_triggers`
        // already implements for the two end-the-turn/end-the-combat-phase doors)
        // nothing on this path erases them.
        //
        // Discharge through the batch's own authority. `resume_pending_combat_lifelink`
        // reaches `process_combat_damage_triggers`, whose `pending.retain(is_alive)`
        // is the ONLY implementation of CR 800.4d on this path — releasing into
        // `deferred_triggers` instead would put the departed seat's own triggers on
        // the stack, because nothing in `triggers.rs` filters on aliveness at all.
        // `elimination` has already pruned that seat's owed gains per-entry, so the
        // gains drained here belong to living controllers.
        //
        // Placed HERE and not in `enter_phase` (the shared funnel for every
        // abandonment door, which cannot tell this one from the CR 725.1a/725.2a
        // doors that must NOT discharge).
        if state.pending_combat_lifelink.is_some() {
            let event_start = events.len();
            if let Some(waiting_for) = super::combat_damage::resume_pending_combat_lifelink(
                state,
                event_start,
                None,
                events,
            ) {
                // `Priority` is the resume's "nothing further is owed" sentinel,
                // addressed to `living_priority_seat` (CR 800.4j), never to the seat
                // that just left. Fall through to the turn's step rather than
                // surfacing it.
                //
                // CR 800.4a: everything else is a real prompt, but this call site of
                // `resume_pending_combat_lifelink` is reached while the
                // active player is NOT in the game (`handle_replacement_choice`
                // remaps its own `Priority` with `living_priority_seat`;
                // `resolve_combat_damage`'s re-entry guard can also be reached after
                // a departure, from priority.rs's completeness gate; the
                // action-boundary convergence applies this same test to the wait it
                // surfaces), so a wait it produces can name a
                // seat that cannot answer. `elimination` already enforces exactly
                // this invariant once, at elimination time, with the same accessor
                // and the same aliveness test; re-apply it here because a NEW wait
                // can be installed here after that reconcile has
                // run. `acting_player()` is `None` for `GameOver`, which is terminal
                // and must still be surfaced — hence `is_some_and`, not a check that
                // an acting player exists and is alive.
                let unanswerable = waiting_for
                    .acting_player()
                    .is_some_and(|player| !super::players::is_alive(state, player));
                if !matches!(waiting_for, WaitingFor::Priority { .. }) && !unanswerable {
                    state.set_waiting_for(waiting_for.clone());
                    return AutoAdvanceStep::waiting(waiting_for);
                }
            }
        }
    }

    match state.phase {
        Phase::Untap => {
            // CR 614.1b + CR 614.10a: Skip the untap step if a static or
            // one-shot "skip your next untap step" replacement applies.
            if !should_skip_step_now(state, Phase::Untap) {
                // CR 502.1 + CR 502.2 + CR 502.3: a standing determination is answered by
                // the reducer, which resumes from the point the prompt records
                // (`UntapStepProgress`); re-entry must not phase the permanents again
                // (CR 702.26a). Mirrors the pending_phase_transition_progress guard above.
                if matches!(
                    state.waiting_for,
                    WaitingFor::UntapChoice { .. } | WaitingFor::ChooseUntapSubset { .. }
                ) {
                    return AutoAdvanceStep::waiting(state.waiting_for.clone());
                }
                // CR 502.3: begin performs the earlier actions, then raises a determination
                // or untaps and leaves. A deferred leave stops with the untap done.
                return match begin_untap_step(state, events) {
                    UntapCompletion::Determination(prompt) => AutoAdvanceStep::Waiting(prompt),
                    UntapCompletion::Advanced => AutoAdvanceStep::Continue,
                    UntapCompletion::LeaveDeferred => AutoAdvanceStep::Deferred,
                };
            }
            // CR 502.4 / CR 117.3a: No player receives priority during the untap step.
            match advance_phase_once(state, events) {
                AdvancePhaseOnce::Deferred => return AutoAdvanceStep::Deferred,
                AdvancePhaseOnce::Entry(_) => {}
            }
        }
        Phase::Upkeep => {
            if should_skip_step_now(state, Phase::Upkeep) {
                match advance_phase_once(state, events) {
                    AdvancePhaseOnce::Deferred => return AutoAdvanceStep::Deferred,
                    AdvancePhaseOnce::Entry(_) => {}
                }
                return AutoAdvanceStep::Continue;
            }
            // CR 500.4 + CR 503.1: "As a step or phase begins, if there are
            // effects that last until that step or phase, those effects
            // expire." Mirrors `prune_until_next_end_step_effects` one step
            // axis over, for `UntilNextStepOf { step: Upkeep }` durations
            // ("until your next upkeep").
            //
            // CR 614.10a: placed AFTER the skip check on purpose — an effect
            // scheduled for the "next" occurrence of a step waits for the
            // first occurrence that isn't skipped, so an Eon-Hub-skipped
            // upkeep must NOT expire the effect.
            //
            // CR 500.6: ahead of the upkeep's beginning triggers, which are held right below,
            // so an expiring grant is already gone (Cycle of Life).
            super::layers::prune_until_next_upkeep_effects(state, state.active_player);
            // CR 500.4 + CR 503.1: same deadline, casting-permission half —
            // Elkin Bottle / Grinning Totem lower "Until the beginning of
            // your next upkeep, you may play that card" to a durational
            // `CastingPermission::PlayFromExile`, not a transient continuous
            // effect. Mirrors the `prune_end_step_casting_permissions` +
            // `prune_until_next_end_step_effects` pairing at Phase::End.
            super::layers::prune_upkeep_step_casting_permissions(state, state.active_player);
            // CR 500.6 + CR 503.1a: the upkeep's beginning triggers trigger now, before its state-based check.
            hold_step_beginning_triggers(state, events);
            if let Some(prompt) =
                crate::game::contraptions::perform_contraption_upkeep_turn_based_action(
                    state, events,
                )
            {
                // CR 500.6: the upkeep's triggers wait the same way behind the crank prompt.
                park_step_entry_triggers(state, events);
                return AutoAdvanceStep::waiting(prompt);
            }
            // CR 503.1a: the upkeep's held triggers are placed here. State-based actions
            // are performed first, by `process_phase_triggers` (CR 117.5).
            // CR 603.3b: 2+ same-controller upkeep triggers (multiple suspended
            // cards, two Howling Mines) require an ordering choice that must be
            // surfaced before priority — see `process_phase_triggers`.
            let event_snapshot = events.clone();
            if let (_, Some(prompt)) = process_phase_triggers(state, &event_snapshot, events) {
                return AutoAdvanceStep::waiting(prompt);
            }
            // CR 503.2 + CR 117.1c: The active player ALWAYS receives priority
            // during the upkeep step, regardless of whether triggers fired.
            // Whether to auto-pass through this priority window (or honor the
            // user's `phase_stops` / full-control preferences) is decided by
            // `run_auto_pass_loop` and the frontend, not by skipping the step
            // here. Mirrors the pattern in PreCombatMain and DeclareBlockers.
            return AutoAdvanceStep::waiting(active_player_priority(state));
        }
        Phase::Draw => {
            // CR 103.8a + CR 614.10: decided by step_skip.
            // Horde Magic: the Horde has no hand and never draws — every
            // Horde turn it reveals-and-casts from its library instead.
            // Kept in lockstep with `should_skip_draw`.
            if should_skip_step_now(state, Phase::Draw) || super::horde::is_horde_turn(state) {
                match advance_phase_once(state, events) {
                    AdvancePhaseOnce::Deferred => return AutoAdvanceStep::Deferred,
                    AdvancePhaseOnce::Entry(_) => {}
                }
                return AutoAdvanceStep::Continue;
            }
            // CR 121.2d + CR 805.6a: a standing team draw-order determination is
            // answered by the reducer (`handle_choose_draw_step_player`), which
            // performs the queued draws; re-entry must not hold the step's
            // beginning triggers again. Mirrors the untap-step determination guard.
            if matches!(state.waiting_for, WaitingFor::ChooseDrawStepOrder { .. }) {
                return AutoAdvanceStep::waiting(state.waiting_for.clone());
            }
            // CR 504.1 + CR 703.4d: the draw is a turn-based action. CR 117.3a + CR 603.3b: its
            // triggers wait for this step's batch, with the draw step's own beginning triggers (CR 500.6), held first
            // and, after a skipped upkeep (CR 500.11), the untap step's held triggers (CR 502.4).
            // At a pause (a CR 616.1 replacement choice on the draw) the draw step's own
            // triggers and the held partition wait behind it together.
            // CR 500.6 + CR 504.2: the draw step's beginning triggers trigger before its draw (CR 504.1 + CR 703.3).
            hold_step_beginning_triggers(state, events);
            let draw_start = events.len();
            let paused = execute_draw(state, events);
            hold_turn_based_action_triggers(state, events, draw_start);
            if let Some(wf) = paused {
                park_step_entry_triggers(state, events);
                return AutoAdvanceStep::waiting(wf);
            }
            // CR 504.2: "At the beginning of [your] draw step" triggers fire here.
            // CR 603.3b: surface a same-controller ordering prompt before priority.
            let event_snapshot = events.clone();
            if let (_, Some(prompt)) = process_phase_triggers(state, &event_snapshot, events) {
                return AutoAdvanceStep::waiting(prompt);
            }
            // CR 504.2 + CR 117.1c: The active player ALWAYS receives priority
            // during the draw step (after the turn-based draw and any triggers).
            // See the Upkeep arm above for the rationale — same pattern.
            return AutoAdvanceStep::waiting(active_player_priority(state));
        }
        Phase::PreCombatMain | Phase::PostCombatMain => {
            // CR 703.3 + CR 703.4e: an entry that paused inside the scheme action resumes after it, with
            // its beginning triggers already held.
            let resume = state.step_entry_resume.take();
            if resume.is_none() {
                // CR 500.6: the main phase's beginning triggers trigger now.
                hold_step_beginning_triggers(state, events);
            }
            // CR 715.3c: As the precombat main phase begins, add a lore counter
            // to each Saga with chapter abilities the active player controls (turn-based action).
            if state.phase == Phase::PreCombatMain {
                match resume {
                    None => {
                        // CR 703.4e + CR 904.9: the archenemy's scheme action ran as this phase began
                        // (`finish_enter_phase` sets the scheme in motion right after the entry event).
                        // CR 117.3a + CR 603.3b: its "When you set this scheme in motion" triggers wait
                        // for this phase's batch.
                        let scheme_start = step_entry_end(state, events);
                        hold_turn_based_action_triggers(state, events, scheme_start);
                        // CR 904.9 + CR 701.32b + CR 703.4f: its "as you set this scheme in motion"
                        // choices (Bow to My Command) are part of the action, made before the lore
                        // counters. A prompt pauses the phase; the answer's boundary resumes it here.
                        let waiting_before = state.waiting_for.clone();
                        super::archenemy::resolve_pending_as_set_in_motion_choices(
                            state,
                            events,
                            scheme_start,
                        );
                        if state.waiting_for != waiting_before
                            && !matches!(state.waiting_for, WaitingFor::Priority { .. })
                        {
                            state.step_entry_resume = Some(StepEntryResume::AfterSchemeAction);
                            state.deferred_step_trigger_resume = Some(Phase::PreCombatMain);
                            return AutoAdvanceStep::waiting(state.waiting_for.clone());
                        }
                    }
                    Some(StepEntryResume::AfterSchemeAction) => {}
                }
                // CR 703.4f + CR 715.3c: the lore counters come next; their chapter triggers
                // (CR 715.2b) wait the same way. At a CR 616.1 pause the phase's own triggers
                // wait behind it with them (`park_step_entry_triggers`).
                let lore_start = events.len();
                let lore_done = add_lore_counters_to_sagas(state, events);
                hold_turn_based_action_triggers(state, events, lore_start);
                if !lore_done {
                    park_step_entry_triggers(state, events);
                    return AutoAdvanceStep::waiting(state.waiting_for.clone());
                }
                // CR 703.4g + CR 718.4: rolling to visit is the next turn-based action. Its triggers (each visited
                // Attraction's visit ability, CR 702.159a; die-roll observers) wait for this phase's batch, after
                // the state-based check (CR 117.5). At its CR 616.1 replacement choice (CR 706.1) the phase's
                // triggers wait behind it (`park_step_entry_triggers`).
                let roll_start = events.len();
                let roll_pause =
                    super::attractions::perform_roll_to_visit_turn_based_action(state, events);
                hold_turn_based_action_triggers(state, events, roll_start);
                if let Some(prompt) = roll_pause {
                    park_step_entry_triggers(state, events);
                    return AutoAdvanceStep::waiting(prompt);
                }
                // CR 702.xxx: Paradigm (Strixhaven) — turn-based action at
                // the start of the active player's first precombat main
                // phase: offer to cast a copy of each exiled paradigm
                // source the player controls. Modeled alongside the saga
                // lore-counter hook (CR 505.4 anchor for beginning-of-
                // precombat-main turn-based actions). Assign when WotC
                // publishes SOS CR update.
                let active = state.active_player;
                if super::effects::paradigm::enqueue_offer_if_any(state, active) {
                    // CR 500.6 + CR 117.5: the first main phase's triggers wait behind the offer.
                    park_step_entry_triggers(state, events);
                    return AutoAdvanceStep::waiting(state.waiting_for.clone());
                }
                // Horde Magic: reveal-and-resolve the FIRST card of the
                // Horde's wave here (a turn-based action at the start of the
                // Horde's precombat main, mirroring the Paradigm hook above).
                // `begin_wave` seeded the counter in `finish_enter_phase`;
                // this casts one card (setting `waiting_for` with the spell on
                // the stack). Subsequent cards are revealed by
                // `horde::maybe_reveal_next` from the priority-grant seam once
                // each Horde spell resolves.
                if let Some(wf) = super::horde::maybe_reveal_next(state, events) {
                    park_step_entry_triggers(state, events);
                    return AutoAdvanceStep::waiting(wf);
                }
            }
            // Horde Magic (advanced rule): kick off the Horde's post-combat
            // activation beat (queue seeded in `finish_enter_phase`). This
            // activates the FIRST eligible ability; subsequent ones are driven
            // by `horde::maybe_activate_next_ability` from the priority seam as
            // each resolves. No-op for basic decks / non-post-combat phases.
            if state.phase == Phase::PostCombatMain {
                if let Some(wf) = super::horde::maybe_activate_next_ability(state, events) {
                    park_step_entry_triggers(state, events);
                    return AutoAdvanceStep::waiting(wf);
                }
            }
            // CR 603.2b + CR 603.3: beginning-of-main-phase triggers are
            // put on the stack before the active player receives priority.
            // CR 603.3b: surface a same-controller ordering prompt first.
            let event_snapshot = events.clone();
            if let (_, Some(prompt)) = process_phase_triggers(state, &event_snapshot, events) {
                return AutoAdvanceStep::waiting(prompt);
            }
            // CR 505.6: The active player receives priority during a main phase.
            return AutoAdvanceStep::waiting(active_player_priority(state));
        }
        Phase::BeginCombat => {
            // CR 507.1 + CR 507.2: The beginning-of-combat step always occurs, then
            // the active player receives priority. Set combat state before
            // processing triggers so it is available to every resulting prompt
            // and to abilities that later resolve from that trigger batch.
            state.combat = Some(crate::game::combat::CombatState::default());
            // CR 500.6: the beginning-of-combat triggers trigger now.
            hold_step_beginning_triggers(state, events);
            let event_snapshot = events.clone();
            let (_, ordering_prompt) = process_phase_triggers(state, &event_snapshot, events);
            // CR 603.3b: preserve a same-controller ordering prompt before
            // priority; combat state already exists when the ordered
            // beginning-of-combat triggers later resolve.
            if let Some(prompt) = ordering_prompt {
                return AutoAdvanceStep::waiting(prompt);
            }
            // CR 507.2 + CR 117.3a: priority belongs semantically to the
            // active player. `finish_enter_phase` separately records the
            // authorized submitter for controlled-turn windows.
            return AutoAdvanceStep::waiting(active_player_priority(state));
        }
        Phase::DeclareAttackers => {
            // CR 508.1: Active player declares attackers as a turn-based action.
            // Built from the single engine constraints authority (per-attacker
            // legal map + aggregate compat + display badges).
            // CR 805.10b: a new combat's declaration starts unstaged — shares
            // never leak across combats. The clear runs ONLY on fresh step
            // entry: this arm re-runs while the prompt is live (the loop
            // re-enters every phase arm until it parks), and clearing there
            // would wipe staged shares mid-declaration. On re-entry the
            // prompt rebuilds for the next unstaged declarer from the ledger,
            // exactly like the DeclareBlockers arm below.
            if !matches!(
                state.waiting_for,
                crate::types::game_state::WaitingFor::DeclareAttackers { .. }
            ) {
                state.staged_attack_declarations.clear();
                state.cached_attack_target_support = None;
            }
            let declarer = super::combat::next_attacking_player_to_declare_attackers(state)
                .unwrap_or(state.active_player);
            return AutoAdvanceStep::waiting(
                super::combat::build_declare_attackers_waiting_for_cached(state, declarer),
            );
        }
        Phase::DeclareBlockers => {
            // CR 509.1: Defending player declares blockers as a turn-based action.
            super::combat::prune_attackers_not_in_play(state);
            let has_attackers = super::combat::has_attackers_in_play(state);
            if has_attackers {
                // CR 509.1: The declare blockers turn-based action always runs,
                // including when no legal blocks are available. The phase layer emits
                // the defender's interactive waiting state; `run_auto_pass_loop`
                // auto-submits only declarations with no remaining blocking choice.
                // CR 509.2 gives the active player priority after the declaration.
                let defending = combat::next_defending_player_to_declare_blockers(state)
                    .unwrap_or_else(|| super::players::next_player(state, state.active_player));
                return AutoAdvanceStep::waiting(
                    super::combat::build_declare_blockers_waiting_for(state, defending),
                );
            }
            // CR 508.8 + CR 509.2 + CR 603.3: a creature attacked this combat, so the
            // step happens even with every attacker gone; nobody declares blockers,
            // any held step-entry triggers go on the stack first, and the active player
            // receives priority.
            let event_snapshot = events.clone();
            if let (_, Some(prompt)) = process_phase_triggers(state, &event_snapshot, events) {
                return AutoAdvanceStep::waiting(prompt);
            }
            return AutoAdvanceStep::waiting(active_player_priority(state));
        }
        Phase::CombatDamage => {
            // CR 510.1a + CR 613.4c: Combat damage equals a creature's power as determined
            // by the layer system (layer 7c applies P/T counters). Flush here so
            // combat_damage_amount reads evaluated power, not stale base power. commit_attackers
            // (combat.rs) marks layers dirty; the post-action pipeline flush runs after
            // resolve_combat_damage returns — too late without this pre-flush.
            super::layers::flush_layers(state);
            // CR 510.1 / CR 510.2: Combat damage assigned and dealt as a turn-based action.
            // resolve_combat_damage may pause for interactive assignment (2+ blockers)
            // or for a CR 616.1 replacement-ordering choice (parked batch).
            if let Some(waiting) = combat_damage::resolve_combat_damage(state, events) {
                state.set_waiting_for(waiting.clone());
                return AutoAdvanceStep::waiting(waiting);
            }
            // CR 603.3b + issue #1350: deferred triggers collapsed during
            // elimination must drain before advancing past combat damage.
            if !state.deferred_triggers.is_empty() || state.pending_trigger.is_some() {
                return AutoAdvanceStep::waiting(active_player_priority(state));
            }
            // If triggers were placed on the stack (DamageReceived, dies, etc.),
            // grant priority so they can resolve before advancing.
            if !state.stack.is_empty() {
                return AutoAdvanceStep::waiting(active_player_priority(state));
            }
            // CR 117.3a: After the combat-damage turn-based action and its
            // triggered abilities are handled, the active player receives
            // priority before the step ends. This also gives phase stops a
            // Priority window in which to interrupt auto-pass.
            return AutoAdvanceStep::waiting(active_player_priority(state));
        }
        Phase::EndCombat => {
            // CR 500.6 + CR 511.1: "At end of combat" triggers trigger now.
            hold_step_beginning_triggers(state, events);
            let event_snapshot = events.clone();
            // CR 603.3b + CR 704.3: surface an ordering prompt or a state-based choice before priority.
            if let (_, Some(prompt)) = process_phase_triggers(state, &event_snapshot, events) {
                return AutoAdvanceStep::waiting(prompt);
            }
            // CR 511.1: The active player receives priority as the End Combat step
            // begins, even when no ability triggered. Keeping the phase active until
            // all players pass lets phase stops interrupt auto-pass here.
            return AutoAdvanceStep::waiting(active_player_priority(state));
        }
        Phase::End => {
            // CR 513.1 + CR 611.2a/b: Expire `PlayFromExile { duration:
            // UntilNextStepOf { step: End, player: Controller } }` grants for the active
            // player BEFORE end-step triggers fire. CR 513.2 prevents
            // the end step from "backing up" — a new same-turn grant
            // from an end-step trigger (e.g., Rocco, Street Chef) is
            // created AFTER this prune runs, so it correctly survives.
            super::layers::prune_end_step_casting_permissions(state, state.active_player);
            // CR 513.1 + CR 611.2a: Mirror the casting-permission prune
            // for transient continuous effects with the same duration —
            // any future parser arm emitting `UntilNextStepOf { step: End }` onto a
            // pump / control-change effect expires here rather than
            // outliving its scheduled step.
            super::layers::prune_until_next_end_step_effects(state, state.active_player);
            // CR 500.6: the end step's beginning triggers trigger now.
            hold_step_beginning_triggers(state, events);
            // CR 513.1: End step — active player receives priority.
            // CR 513.1a: "At the beginning of [your] end step" triggers fire here.
            // CR 603.3b: surface a same-controller ordering prompt before priority.
            let event_snapshot = events.clone();
            if let (_, Some(prompt)) = process_phase_triggers(state, &event_snapshot, events) {
                return AutoAdvanceStep::waiting(prompt);
            }
            return AutoAdvanceStep::waiting(active_player_priority(state));
        }
        Phase::Cleanup => {
            // CR 514: Cleanup step — discard to hand size (CR 514.1), remove damage and expire effects (CR 514.2).
            if phase_transition_requires_settlement(state) {
                return AutoAdvanceStep::Deferred;
            }
            if let Some(waiting) = execute_cleanup(state, events) {
                return AutoAdvanceStep::waiting(waiting);
            }
            match advance_phase_once(state, events) {
                AdvancePhaseOnce::Deferred => return AutoAdvanceStep::Deferred,
                AdvancePhaseOnce::Entry(_) => {}
            }
            // advance_phase_once handles start_next_turn when wrapping Cleanup -> Untap
            // Continue loop to process next turn's phases
        }
    }
    AutoAdvanceStep::Continue
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::ability_utils::build_resolved_from_def;
    use crate::game::engine::apply;
    use crate::game::scenario::{GameRunner, GameScenario, P0, P1};
    use crate::game::triggers::trigger_source_context_for_latch;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, CardPlayMode, CastingPermission, ChooseOneOfKind,
        ContinuousModification, DelayedTriggerCondition, DelayedTriggerLifetime, Duration, Effect,
        PlayFromExileProvenance, PlayerScope, ProhibitedActivity, QuantityExpr, ResolvedAbility,
        RestrictionPlayerScope, TriggerDefinition,
    };
    use crate::types::actions::GameAction;
    use crate::types::card_type::{CardType, CoreType, Supertype};
    use crate::types::game_state::{
        CastOccurrence, DelayedTrigger, PendingContinuation, PendingResolutionCompletion,
        PhaseTransitionDrainState, PhaseTransitionProgress, SpellCastRecord, StackEntry,
        StackEntryKind, StackResolutionPolicy, StepTally,
    };
    use crate::types::identifiers::{CardId, ExtraPhaseId, ObjectId};
    use crate::types::phase::{PhaseStop, PhaseStopScope, TurnSegment};
    use crate::types::player::PlayerId;
    use crate::types::replacements::ReplacementEvent;
    use crate::types::statics::CastFrequency;
    use crate::types::triggers::{AttackTargetFilter, TriggerMode};
    use crate::types::zones::{EtbTapState, Zone};
    use crate::types::AbilityContinuationFrame;
    use std::sync::Arc;

    fn setup() -> GameState {
        let mut state = GameState::new_two_player(42);
        state.turn_number = 1;
        state
    }

    /// Cross a committed cleanup→Untap turn boundary through the production
    /// transition (`start_next_turn` + `enter_phase`/`finish_enter_phase`),
    /// which drains the outgoing turn's mana before retiring turn-start
    /// deadlines. Tests that stage the turn's phase as cleanup use this instead
    /// of calling `start_next_turn` alone, which performs only the turn reset
    /// and never completes the new turn's first phase entry.
    fn cross_turn_boundary(state: &mut GameState, events: &mut Vec<GameEvent>) {
        state.phase = Phase::Cleanup;
        assert!(
            matches!(
                advance_phase_once(state, events),
                AdvancePhaseOnce::Entry(_)
            ),
            "the cleanup→Untap boundary must enter the next turn's Untap phase"
        );
    }

    #[test]
    fn first_draw_skip_covers_the_2hg_family_but_not_other_team_play() {
        use crate::types::format::FormatConfig;

        // CR 103.8b: both 2HG variants' starting teams skip.
        let two_hg = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        assert!(first_player_skips_first_draw(&two_hg));
        let two_hg_commander = GameState::new(FormatConfig::two_headed_giant_commander(), 4, 42);
        assert!(first_player_skips_first_draw(&two_hg_commander));
        // CR 103.8c: all other multiplayer games — including shared-turns
        // Archenemy — do not skip.
        let commander = GameState::new(FormatConfig::commander(), 4, 42);
        assert!(!first_player_skips_first_draw(&commander));
        let archenemy = GameState::new(FormatConfig::archenemy(), 4, 42);
        assert!(!first_player_skips_first_draw(&archenemy));
        // CR 904.13 is not a Two-Headed Giant game (CR 810.1), so the
        // CR 103.8b skip does not reach Archenemy Commander either.
        let archenemy_commander = GameState::new(FormatConfig::archenemy_commander(), 4, 42);
        assert!(!first_player_skips_first_draw(&archenemy_commander));
    }

    fn stun_removal_commands(state: &GameState, object_id: ObjectId) -> usize {
        state.resolved_rules_journal.entries().iter().filter(|entry| matches!(
            &entry.command,
            Some(crate::types::resolved_commands::ResolvedRulesCommand::ObjectCounter(command))
                if command.object.object_id == object_id
                    && command.counter_type == CounterType::Stun
                    && matches!(command.edit, crate::types::resolved_commands::ResolvedObjectCounterEdit::Remove { count: 1 })
        )).count()
    }

    fn install_stun_duration(state: &mut GameState, object_id: ObjectId) -> u64 {
        use crate::types::ability::{
            ContinuousModification, Duration, StaticCondition, TargetFilter,
        };
        use crate::types::counter::CounterMatch;
        let controller = state.objects[&object_id].controller;
        state
            .add_transient_continuous_effect(
                object_id,
                controller,
                Duration::ForAsLongAs {
                    condition: StaticCondition::RecipientHasCounters {
                        counters: CounterMatch::OfType(CounterType::Stun),
                        minimum: 1,
                        maximum: None,
                    },
                },
                TargetFilter::SpecificObject { id: object_id },
                vec![ContinuousModification::AddPower { value: 1 }],
                None,
            )
            .expect("the fixture's duration begins")
    }

    #[test]
    fn start_next_turn_rejects_nonempty_stack_or_pending_resolution_before_reset() {
        const MESSAGE: &str = "start_next_turn requires an empty stack, no pending resolution carrier, and a settled Priority window";
        let occurrence = CastOccurrence {
            caster: PlayerId(0),
            turn_journal_index: 0,
        };
        let stamped_ability = || {
            let mut ability =
                ResolvedAbility::new(Effect::Investigate, Vec::new(), ObjectId(6865), PlayerId(0));
            ability.set_cast_occurrence_recursive(Some(occurrence));
            ability
        };
        let seeded = || {
            let mut state = setup();
            state.waiting_for = WaitingFor::Priority {
                player: PlayerId(0),
            };
            state.spells_cast_this_turn = 1;
            state
                .spells_cast_this_turn_by_player
                .insert(PlayerId(0), vec![SpellCastRecord::default()].into());
            state
        };
        let spell_entry = || StackEntry {
            id: ObjectId(6865),
            source_id: ObjectId(6865),
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(6865),
                ability: Some(Box::new(stamped_ability())),
                casting_variant: crate::types::game_state::CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        };
        let assert_rejected_without_mutation = |mut state: GameState| {
            let before = serde_json::to_vec(&state).expect("serialize hostile state");
            let mut events = vec![GameEvent::TurnStarted {
                player_id: PlayerId(1),
                turn_number: 99,
            }];
            let events_before = events.clone();
            let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                start_next_turn(&mut state, &mut events);
            }))
            .expect_err("hostile carrier must reject the turn reset");
            let message = panic
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| panic.downcast_ref::<String>().map(String::as_str));
            assert!(
                message.is_some_and(|message| message.starts_with(MESSAGE)),
                "unexpected panic payload: {message:?}"
            );
            assert_eq!(
                serde_json::to_vec(&state).expect("serialize rejected state"),
                before
            );
            assert_eq!(events, events_before);
        };

        let mut live_stack = seeded();
        let mut object = crate::game::game_object::GameObject::new(
            ObjectId(6865),
            CardId(6865),
            PlayerId(0),
            "Pending Spell".to_string(),
            Zone::Stack,
        );
        object.cast_occurrence = Some(occurrence);
        live_stack.objects.insert(object.id, object);
        live_stack.stack.push_back(spell_entry());
        assert_rejected_without_mutation(live_stack);

        let mut continuation = seeded();
        let pending = PendingContinuation::new(Box::new(stamped_ability()), &continuation);
        continuation
            .resolution_stack
            .push_ability_continuation(AbilityContinuationFrame {
                pending,
                choose_zone_trigger_context: None,
            });
        assert_rejected_without_mutation(continuation);

        let mut popped = seeded();
        popped.resolving_stack_entry = Some(spell_entry());
        assert_rejected_without_mutation(popped);

        let mut prompt = seeded();
        prompt.waiting_for = WaitingFor::ResolveAllReady { epoch: 1 };
        assert_rejected_without_mutation(prompt);

        let mut settled = seeded();
        let old_turn = settled.turn_number;
        let mut events = Vec::new();
        start_next_turn(&mut settled, &mut events);
        assert_eq!(settled.turn_number, old_turn + 1);
        assert_eq!(settled.spells_cast_this_turn, 0);
        assert!(settled.spells_cast_this_turn_by_player.is_empty());
    }

    /// R14 B7: direct phase assignment is an authority boundary. Freeze the
    /// current production-only census so any additional bypass is reviewed
    /// alongside migration to the one-hop transition seam.
    #[test]
    fn production_phase_assignment_census_is_frozen() {
        let source = include_str!("turns.rs");
        let production_end = source
            .find("\n#[cfg(test)]\nmod tests {")
            .expect("turns production source precedes its tests");
        let production = &source[..production_end];

        assert_eq!(
            production
                .lines()
                .filter(|line| line.trim_start().starts_with("state.phase ="))
                .count(),
            3,
            "a new direct phase assignment needs a B7 transition-authority row"
        );

        let combat_source = include_str!("engine_combat.rs");
        let combat_production_end = combat_source
            .find("\n#[cfg(test)]\nmod tests {")
            .expect("combat production source precedes its tests");
        assert_eq!(
            combat_source[..combat_production_end]
                .lines()
                .filter(|line| line.trim_start().starts_with("state.phase ="))
                .count(),
            0,
            "empty-attacker continuations must use the canonical turns authority"
        );
    }

    #[test]
    fn production_phase_handoffs_use_advance_phase_once() {
        for (name, source, test_marker) in [
            (
                "turns",
                include_str!("turns.rs"),
                "\n#[cfg(test)]\nmod tests {",
            ),
            (
                "priority",
                include_str!("priority.rs"),
                "\n#[cfg(test)]\nmod tests {",
            ),
            (
                "engine_resolution_choices",
                include_str!("engine_resolution_choices.rs"),
                "\n#[cfg(test)]\nmod tests {",
            ),
        ] {
            let production_end = source
                .find(test_marker)
                .expect("production source precedes its tests");
            assert!(
                !source[..production_end].contains("advance_phase(state, events)"),
                "{name} must use advance_phase_once before auto_advance so a deferred transition is reported"
            );
        }
    }

    #[test]
    fn empty_attacker_completion_clears_the_combat_restriction() {
        let mut state = setup();
        state.phase = Phase::DeclareAttackers;
        // CR 500.11: this combat began; a skipped one, as though it didn't exist,
        // has no end of combat to tear down.
        state.combat = Some(crate::game::combat::CombatState::default());
        state.current_combat_attacker_restriction = Some(TargetFilter::Any);
        state.current_combat_attacker_restriction_source = Some(ObjectId(99));
        let mut events = Vec::new();

        let waiting = advance_after_empty_attackers(&mut state, &mut events);

        assert_eq!(state.phase, Phase::EndCombat);
        assert!(matches!(waiting, WaitingFor::Priority { .. }));
        assert!(state.current_combat_attacker_restriction.is_some());

        apply(&mut state, PlayerId(0), GameAction::PassPriority).unwrap();
        apply(&mut state, PlayerId(1), GameAction::PassPriority).unwrap();

        assert!(state.current_combat_attacker_restriction.is_none());
        assert!(state.current_combat_attacker_restriction_source.is_none());
    }

    #[test]
    fn one_auto_advance_unit_matches_the_production_loop_at_an_untap_boundary() {
        let mut production = setup();
        production.phase = Phase::Untap;
        production.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let mut one_unit = production.clone();
        let mut production_events = Vec::new();
        let expected_waiting = auto_advance(&mut production, &mut production_events);

        let mut one_unit_events = Vec::new();
        match auto_advance_once(&mut one_unit, &mut one_unit_events) {
            AutoAdvanceStep::Continue => {}
            AutoAdvanceStep::Waiting(_) => {
                panic!("untap must advance before surfacing its Priority window")
            }
            AutoAdvanceStep::Deferred => {
                panic!("an uncontended untap boundary must not defer")
            }
        }
        let actual_waiting = match auto_advance_once(&mut one_unit, &mut one_unit_events) {
            AutoAdvanceStep::Continue => panic!("upkeep must surface a Priority window"),
            AutoAdvanceStep::Waiting(waiting_for) => *waiting_for,
            AutoAdvanceStep::Deferred => panic!("an uncontended upkeep boundary must not defer"),
        };

        assert_eq!(actual_waiting, expected_waiting);
        assert_eq!(one_unit, production);
        assert_eq!(one_unit_events, production_events);
    }

    #[test]
    fn untap_completion_commits_only_one_phase_hop_before_auto_advance_repeats() {
        let mut state = setup();
        state.phase = Phase::Untap;
        state.turn_number = 2;
        state.steps_to_skip[PlayerId(0).0 as usize].insert(Phase::Upkeep, 1);

        assert!(matches!(
            begin_untap_step(&mut state, &mut Vec::new()),
            UntapCompletion::Advanced
        ));
        assert_eq!(
            state.phase,
            Phase::Upkeep,
            "untap completion commits its successor but does not consume an upkeep skip"
        );

        // CR 704.5b + CR 704.3: the draw step's check before its batch would end a game whose active player
        // drew from an empty library; this row is about the phase hop, so the library holds a card.
        create_object(
            &mut state,
            CardId(90),
            PlayerId(0),
            "Draw card".to_string(),
            Zone::Library,
        );
        let waiting = auto_advance(&mut state, &mut Vec::new());
        assert_eq!(state.phase, Phase::Draw);
        assert!(matches!(waiting, WaitingFor::Priority { .. }));
    }

    #[test]
    fn declare_blockers_prompts_actual_defending_player_in_multiplayer() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 4, 42);
        state.active_player = PlayerId(0);
        state.phase = Phase::DeclareBlockers;
        let attacker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Creature);
        state.combat = Some(combat::CombatState {
            attackers: vec![combat::AttackerInfo::new(
                attacker,
                combat::AttackTarget::Player(PlayerId(2)),
                PlayerId(2),
            )],
            ..Default::default()
        });

        let waiting = auto_advance(&mut state, &mut Vec::new());

        assert!(matches!(
            waiting,
            WaitingFor::DeclareBlockers {
                player: PlayerId(2),
                ..
            }
        ));
    }

    #[test]
    fn multiplayer_defending_players_declare_blockers_separately_in_turn_order() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 4, 42);
        state.active_player = PlayerId(0);
        state.phase = Phase::DeclareBlockers;

        let attacker_to_p2 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Attacker to P2".to_string(),
            Zone::Battlefield,
        );
        let attacker_to_p3 = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Attacker to P3".to_string(),
            Zone::Battlefield,
        );
        let blocker_p2 = create_object(
            &mut state,
            CardId(3),
            PlayerId(2),
            "P2 Blocker".to_string(),
            Zone::Battlefield,
        );
        let blocker_p3 = create_object(
            &mut state,
            CardId(4),
            PlayerId(3),
            "P3 Blocker".to_string(),
            Zone::Battlefield,
        );
        for id in [attacker_to_p2, attacker_to_p3, blocker_p2, blocker_p3] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(crate::types::card_type::CoreType::Creature);
        }

        state.combat = Some(combat::CombatState {
            attackers: vec![
                combat::AttackerInfo::new(
                    attacker_to_p2,
                    combat::AttackTarget::Player(PlayerId(2)),
                    PlayerId(2),
                ),
                combat::AttackerInfo::new(
                    attacker_to_p3,
                    combat::AttackTarget::Player(PlayerId(3)),
                    PlayerId(3),
                ),
            ],
            ..Default::default()
        });

        let waiting = auto_advance(&mut state, &mut Vec::new());
        assert!(matches!(
            waiting,
            WaitingFor::DeclareBlockers {
                player: PlayerId(2),
                ..
            }
        ));
        if let WaitingFor::DeclareBlockers {
            valid_blocker_ids,
            valid_block_targets,
            ..
        } = &waiting
        {
            assert_eq!(valid_blocker_ids, &vec![blocker_p2]);
            assert_eq!(
                valid_block_targets.get(&blocker_p2),
                Some(&vec![attacker_to_p2])
            );
        }
        state.waiting_for = waiting;

        let result = crate::game::engine::apply(
            &mut state,
            PlayerId(2),
            crate::types::actions::GameAction::DeclareBlockers {
                assignments: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(
            state
                .combat
                .as_ref()
                .unwrap()
                .pending_blocker_declaration_events
                .len(),
            1
        );
        assert!(matches!(
            result.waiting_for,
            WaitingFor::DeclareBlockers {
                player: PlayerId(3),
                ..
            }
        ));
        if let WaitingFor::DeclareBlockers {
            valid_blocker_ids,
            valid_block_targets,
            ..
        } = &result.waiting_for
        {
            assert_eq!(valid_blocker_ids, &vec![blocker_p3]);
            assert_eq!(
                valid_block_targets.get(&blocker_p3),
                Some(&vec![attacker_to_p3])
            );
        }

        let result = crate::game::engine::apply(
            &mut state,
            PlayerId(3),
            crate::types::actions::GameAction::DeclareBlockers {
                assignments: Vec::new(),
            },
        )
        .unwrap();
        assert!(state
            .combat
            .as_ref()
            .unwrap()
            .pending_blocker_declaration_events
            .is_empty());
        assert!(matches!(
            result.waiting_for,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        ));
    }

    /// CR 509.1 + CR 802.4: Each defending player makes a separate blocker
    /// declaration in turn order. P1's turn-boundary preference may be stored,
    /// but it cannot choose P1's optional blocks or leak into P2's declaration.
    #[test]
    fn multiplayer_blocker_auto_pass_retains_owner_prompt_and_does_not_leak() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        state.active_player = PlayerId(0);
        state.phase = Phase::DeclareBlockers;

        let attacker_to_p1 = create_object(
            &mut state,
            CardId(5),
            PlayerId(0),
            "Attacker to P1".to_string(),
            Zone::Battlefield,
        );
        let attacker_to_p2 = create_object(
            &mut state,
            CardId(6),
            PlayerId(0),
            "Attacker to P2".to_string(),
            Zone::Battlefield,
        );
        let blocker_p1 = create_object(
            &mut state,
            CardId(7),
            PlayerId(1),
            "P1 Blocker".to_string(),
            Zone::Battlefield,
        );
        let blocker_p2 = create_object(
            &mut state,
            CardId(8),
            PlayerId(2),
            "P2 Blocker".to_string(),
            Zone::Battlefield,
        );
        for id in [attacker_to_p1, attacker_to_p2, blocker_p1, blocker_p2] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(crate::types::card_type::CoreType::Creature);
        }
        state.combat = Some(combat::CombatState {
            attackers: vec![
                combat::AttackerInfo::new(
                    attacker_to_p1,
                    combat::AttackTarget::Player(PlayerId(1)),
                    PlayerId(1),
                ),
                combat::AttackerInfo::new(
                    attacker_to_p2,
                    combat::AttackTarget::Player(PlayerId(2)),
                    PlayerId(2),
                ),
            ],
            ..Default::default()
        });

        let waiting = auto_advance(&mut state, &mut Vec::new());
        assert!(matches!(
            waiting,
            WaitingFor::DeclareBlockers {
                player: PlayerId(1),
                ..
            }
        ));
        state.waiting_for = waiting;

        let armed = apply(
            &mut state,
            PlayerId(1),
            GameAction::SetAutoPass {
                mode: crate::types::game_state::AutoPassRequest::UntilTurnBoundary {
                    until: TurnBoundary::EndOfCurrentTurn,
                    first_pass: Default::default(),
                },
            },
        )
        .expect("P1 can store a turn-boundary preference while declaring blockers");
        assert!(matches!(
            armed.waiting_for,
            WaitingFor::DeclareBlockers {
                player: PlayerId(1),
                ..
            }
        ));
        assert!(armed
            .events
            .iter()
            .all(|event| !matches!(event, GameEvent::BlockersDeclared { .. })));

        let result = apply(
            &mut state,
            PlayerId(1),
            GameAction::DeclareBlockers {
                assignments: Vec::new(),
            },
        )
        .expect("P1 may manually decline its optional block");

        assert!(matches!(
            result.waiting_for,
            WaitingFor::DeclareBlockers {
                player: PlayerId(2),
                ..
            }
        ));
        assert!(
            !state.auto_pass.contains_key(&PlayerId(1)),
            "P1's manual declaration cancels only P1's standing preference"
        );
        assert_eq!(
            state.combat.as_ref().unwrap().blockers_declared_by,
            vec![PlayerId(1)],
            "P2 has not yet declared blockers"
        );
    }

    #[test]
    fn next_phase_advances_in_order() {
        assert_eq!(next_phase(Phase::Untap), Phase::Upkeep);
        assert_eq!(next_phase(Phase::Upkeep), Phase::Draw);
        assert_eq!(next_phase(Phase::Draw), Phase::PreCombatMain);
        assert_eq!(next_phase(Phase::PreCombatMain), Phase::BeginCombat);
        assert_eq!(next_phase(Phase::PostCombatMain), Phase::End);
        assert_eq!(next_phase(Phase::End), Phase::Cleanup);
    }

    #[test]
    fn next_phase_wraps_cleanup_to_untap() {
        assert_eq!(next_phase(Phase::Cleanup), Phase::Untap);
    }

    #[test]
    fn advance_phase_changes_phase_and_emits_event() {
        let mut state = setup();
        state.phase = Phase::Untap;
        let mut events = Vec::new();

        advance_phase(&mut state, &mut events);

        assert_eq!(state.phase, Phase::Upkeep);
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::PhaseChanged {
                phase: Phase::Upkeep
            }
        )));
    }

    #[test]
    fn pass_step_follows_skips_and_insertions_without_consuming_them() {
        let mut state = setup();
        state.phase = Phase::DeclareAttackers;
        state.combat = Some(combat::CombatState::default());
        assert_eq!(
            projected_pass_step(&state),
            PassDestination::Step(Phase::EndCombat)
        );
        advance_phase(&mut state, &mut Vec::new());
        assert_eq!(state.phase, Phase::EndCombat);
        state.extra_phases.push(scheduled(
            Phase::EndCombat,
            TurnSegment::Phase(PhaseGroup::Combat),
        ));
        assert_eq!(
            projected_pass_step(&state),
            PassDestination::Step(Phase::BeginCombat)
        );
        advance_phase(&mut state, &mut Vec::new());
        assert_eq!(state.phase, Phase::BeginCombat);
    }

    #[test]
    fn projected_pass_skips_a_replaced_combat_phase() {
        let mut state = setup();
        state.phase = Phase::PreCombatMain;
        state.combat_phase_skip_next_turn[state.active_player.0 as usize].active = true;
        let destination = projected_pass_step(&state);
        assert_eq!(destination, PassDestination::Step(Phase::PostCombatMain));
        advance_phase(&mut state, &mut Vec::new());
        assert_eq!(PassDestination::Step(state.phase), destination);
    }

    #[test]
    fn natural_cleanup_does_not_hide_a_phase_added_before_the_turn_boundary() {
        let mut state = setup();
        state.phase = Phase::End;
        state.extra_phases.push(scheduled(
            Phase::Cleanup,
            TurnSegment::Phase(PhaseGroup::Beginning),
        ));
        assert_eq!(
            projected_pass_step(&state),
            PassDestination::Step(Phase::Untap)
        );
    }

    #[test]
    fn projected_pass_distinguishes_a_skipped_draw_and_a_repeated_step() {
        let mut state = setup();
        state.phase = Phase::Upkeep;
        assert_eq!(
            projected_pass_step(&state),
            PassDestination::Step(Phase::PreCombatMain)
        );
        state.turn_number = 2;
        assert_eq!(
            projected_pass_step(&state),
            PassDestination::Step(Phase::Draw)
        );
        state.phase = Phase::CombatDamage;
        state.combat = Some(combat::CombatState::default());
        assert_eq!(
            projected_pass_step(&state),
            PassDestination::Step(Phase::CombatDamage)
        );
        state.combat.as_mut().unwrap().regular_damage_done = true;
        assert_eq!(
            projected_pass_step(&state),
            PassDestination::Step(Phase::EndCombat)
        );
        state.phase = Phase::Cleanup;
        assert_eq!(
            projected_pass_step(&state),
            PassDestination::Step(Phase::Cleanup)
        );
    }

    #[test]
    fn turn_boundary_label_does_not_assume_the_next_seat_changes() {
        let mut state = setup();
        state.phase = Phase::End;
        let active = state.active_player;
        enqueue_extra_turn(&mut state, active, active, &mut Vec::new());
        assert_eq!(projected_pass_step(&state), PassDestination::NextTurn);
        state
            .extra_phases
            .push(scheduled(Phase::End, TurnSegment::Step(Phase::Upkeep)));
        assert_eq!(
            projected_pass_step(&state),
            PassDestination::Step(Phase::Upkeep)
        );
    }

    /// CR 511.3 + CR 511.2: the end-of-combat teardown happens as the step is
    /// left, in the committed pass, and the projection reads a copy so it never
    /// performs it on the live state. The asserted values that differ between a
    /// pass that tears down and one that does not: `combat` is `None` after the
    /// committed pass, and still `Some` after the projection.
    #[test]
    fn end_combat_teardown_happens_on_the_committed_pass_not_the_projection() {
        let mut state = setup();
        state.turn_number = 2;
        state.phase = Phase::EndCombat;
        let mut finished = combat::CombatState::default();
        finished.removed_attackers_this_combat.insert(ObjectId(7));
        state.combat = Some(finished);
        state.extra_phases.push(scheduled(
            Phase::EndCombat,
            TurnSegment::Phase(PhaseGroup::Combat),
        ));

        let destination = projected_pass_step(&state);
        assert_eq!(destination, PassDestination::Step(Phase::BeginCombat));
        assert!(
            state.combat.is_some() && state.extra_phases.len() == 1,
            "the projection reads a copy and consumes nothing"
        );

        advance_phase(&mut state, &mut Vec::new());
        assert_eq!(state.phase, Phase::BeginCombat);
        assert!(
            state
                .combat
                .as_ref()
                .is_none_or(|c| c.removed_attackers_this_combat.is_empty()),
            "the finished combat's record is gone once the step is left"
        );
    }

    #[test]
    fn advance_phase_tallies_each_begin_combat_entered() {
        let mut state = setup();
        state.phase = Phase::PreCombatMain;
        let mut events = Vec::new();

        advance_phase(&mut state, &mut events);
        assert_eq!(state.phase, Phase::BeginCombat);
        assert_eq!(state.steps_started_this_turn.count(Phase::BeginCombat), 1);

        state
            .extra_phases
            .push(crate::types::game_state::ExtraPhase {
                anchor: Phase::EndCombat,
                segment: TurnSegment::Phase(PhaseGroup::Combat),
                attacker_restriction: None,
                attacker_restriction_source: None,
                id: ExtraPhaseId::default(),
            });
        state.phase = Phase::EndCombat;
        advance_phase(&mut state, &mut events);
        assert_eq!(state.phase, Phase::BeginCombat);
        assert_eq!(state.steps_started_this_turn.count(Phase::BeginCombat), 2);
    }

    /// Verbatim Oracle text (Scryfall).
    const NECROPOTENCE: &str = "Skip your draw step.\nWhenever you discard a card, exile that \
card from your graveyard.\nPay 1 life: Exile the top card of your library face down. Put that \
card into your hand at the beginning of your next end step.";

    fn phases_entered(events: &[GameEvent]) -> impl Iterator<Item = Phase> + '_ {
        events.iter().filter_map(|event| match event {
            GameEvent::PhaseChanged { phase } => Some(*phase),
            _ => None,
        })
    }

    fn tally_of(steps: &[Phase]) -> StepTally {
        let mut tally = StepTally::default();
        for &step in steps {
            tally.record(step);
        }
        tally
    }

    /// P0's turn 2 at its upkeep priority with a 2/2 and a library card, and an
    /// added upkeep (CR 500.9) and an added combat (CR 500.8) scheduled. The
    /// harness places the upkeep directly, so the tally is cleared as the window
    /// baseline.
    fn tally_turn_runner() -> (GameRunner, ObjectId) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::Upkeep);
        let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        // CR 704.5b: without a library card P0 would lose at its draw step.
        scenario.add_card_to_library_top(P0, "Island");
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.steps_started_this_turn.clear();
        state
            .extra_phases
            .push(scheduled(Phase::Upkeep, TurnSegment::Step(Phase::Upkeep)));
        state.extra_phases.push(scheduled(
            Phase::EndCombat,
            TurnSegment::Phase(PhaseGroup::Combat),
        ));
        (runner, bear)
    }

    /// Passes priority, declaring `attacker` at P1 in the first combat only, until
    /// `stop` holds. Returns every step the actions reported entering.
    fn drive_tally_turn(
        runner: &mut GameRunner,
        attacker: ObjectId,
        stop: impl Fn(&GameState) -> bool,
    ) -> Vec<Phase> {
        let mut entered = Vec::new();
        let mut attacked = false;
        for _ in 0..64 {
            let state = runner.state();
            if stop(state) {
                return entered;
            }
            let action = match &state.waiting_for {
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                WaitingFor::DeclareAttackers { .. } => {
                    let attacks = if attacked {
                        vec![]
                    } else {
                        attacked = true;
                        vec![(attacker, combat::AttackTarget::Player(P1))]
                    };
                    GameAction::DeclareAttackers {
                        attacks,
                        bands: vec![],
                    }
                }
                WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                    assignments: vec![],
                },
                other => panic!("unexpected prompt in the tally drive: {other:?}"),
            };
            let result = runner.act(action).expect("tally drive action");
            entered.extend(phases_entered(&result.events));
        }
        panic!("the tally drive did not reach its stop point");
    }

    fn at_end_priority(state: &GameState) -> bool {
        state.phase == Phase::End && matches!(state.waiting_for, WaitingFor::Priority { .. })
    }

    /// CR 500.1 + CR 500.8 + CR 500.9 + CR 508.8: every step begun in a driven
    /// turn is counted once, added ones included. The added combat has no legal
    /// attacker (the 2/2 is tapped), so CR 508.8 skips its declare blockers and
    /// combat damage steps while its end of combat step still begins (the
    /// `mark_empty_attackers_end_combat` record).
    #[test]
    fn step_tally_counts_every_step_begun_in_a_driven_turn() {
        let (mut runner, bear) = tally_turn_runner();
        let hand_before = runner.state().players[0].hand.len();
        let entered = drive_tally_turn(&mut runner, bear, at_end_priority);
        let state = runner.state();

        assert_eq!(
            state.steps_started_this_turn,
            tally_of(&[
                Phase::Upkeep,
                Phase::Draw,
                Phase::PreCombatMain,
                Phase::BeginCombat,
                Phase::DeclareAttackers,
                Phase::DeclareBlockers,
                Phase::CombatDamage,
                Phase::EndCombat,
                Phase::BeginCombat,
                Phase::DeclareAttackers,
                Phase::EndCombat,
                Phase::PostCombatMain,
                Phase::End,
            ])
        );
        // With no arm-side skip, no first-strike combat and no repeated cleanup in
        // this drive, every begun step reported exactly one `PhaseChanged`.
        for step in PHASE_ORDER {
            assert_eq!(
                state.steps_started_this_turn.count(step) as usize,
                entered.iter().filter(|&&p| p == step).count(),
                "{step:?}"
            );
        }

        // Reach guards: the attacked combat ran, the added combat went straight
        // from declare attackers to end of combat, and the draw happened.
        assert_eq!(state.players[1].life, 18);
        assert!(entered
            .windows(2)
            .any(|w| w == [Phase::DeclareAttackers, Phase::EndCombat]));
        assert!(state.extra_phases.is_empty());
        assert_eq!(state.players[0].hand.len(), hand_before + 1);
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    /// CR 500.1: the tally is per turn. It is cleared as the next turn starts, and
    /// that turn's untap step is the first step it counts.
    #[test]
    fn step_tally_resets_at_turn_start_and_counts_the_new_untap() {
        let (mut runner, bear) = tally_turn_runner();
        let turn = runner.state().turn_number;
        drive_tally_turn(&mut runner, bear, |state| {
            state.active_player == P1
                && state.phase == Phase::Upkeep
                && matches!(state.waiting_for, WaitingFor::Priority { .. })
        });
        let state = runner.state();

        assert_eq!(state.turn_number, turn + 1);
        assert_eq!(
            state.steps_started_this_turn,
            tally_of(&[Phase::Untap, Phase::Upkeep])
        );
        assert_eq!(state.steps_started_this_turn.count(Phase::BeginCombat), 0);
    }

    /// CR 103.8 + CR 500.1: game setup places turn 1 in its untap step directly,
    /// and that step is counted. Both game-start entries are driven. In (a), the
    /// starting player's first draw step is entered but skipped (CR 103.8a), so it
    /// is not counted.
    #[test]
    fn step_tally_counts_the_first_turn_untap() {
        // (a) `start_game_skip_mulligan`, with a library card for the skipped draw.
        let mut a = GameState::new_two_player(42);
        let card = create_object(
            &mut a,
            CardId(1),
            PlayerId(0),
            "Card".to_string(),
            Zone::Library,
        );
        crate::game::engine::start_game_skip_mulligan(&mut a);
        assert_eq!(a.turn_number, 1);
        assert_eq!(a.phase, Phase::Upkeep);
        assert!(matches!(a.waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(a.steps_started_this_turn.count(Phase::Untap), 1);
        assert_eq!(a.steps_started_this_turn.count(Phase::Upkeep), 1);

        let hand_before = a.players[0].hand.len();
        let mut entered = Vec::new();
        for _ in 0..4 {
            if a.phase == Phase::PreCombatMain {
                break;
            }
            let result = crate::game::engine::apply_as_current(&mut a, GameAction::PassPriority)
                .expect("pass priority toward the first main phase");
            entered.extend(phases_entered(&result.events));
        }
        assert_eq!(a.phase, Phase::PreCombatMain);
        assert!(matches!(a.waiting_for, WaitingFor::Priority { .. }));
        // Reach guards: the draw step was entered (`PhaseChanged`), and the step
        // entry records (the main phase counted).
        assert!(entered.contains(&Phase::Draw));
        assert_eq!(a.steps_started_this_turn.count(Phase::PreCombatMain), 1);
        // CR 103.8a: the skipped draw is not counted, and no card was drawn.
        assert_eq!(a.steps_started_this_turn.count(Phase::Draw), 0);
        assert_eq!(a.players[0].hand.len(), hand_before);
        assert!(a.players[0].library.contains(&card));

        // (b) `start_game_with_starting_player` with empty libraries, so it takes
        // the no-mulligan branch straight into the turn.
        let mut b = GameState::new_two_player(42);
        crate::game::engine::start_game_with_starting_player(&mut b, PlayerId(1));
        assert_eq!(b.turn_number, 1);
        assert_eq!(b.phase, Phase::Upkeep);
        assert_eq!(b.active_player, PlayerId(1));
        assert_eq!(b.steps_started_this_turn.count(Phase::Untap), 1);
        assert_eq!(b.steps_started_this_turn.count(Phase::Upkeep), 1);
    }

    /// P0's turn 2 at its upkeep priority with a library card, optionally under
    /// Necropotence. The tally is cleared as the window baseline.
    fn draw_step_runner(necropotence: bool) -> (GameRunner, ObjectId) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::Upkeep);
        let island = scenario.add_card_to_library_top(P0, "Island");
        if necropotence {
            scenario.add_enchantment_from_oracle(P0, "Necropotence", NECROPOTENCE);
        }
        let mut runner = scenario.build();
        runner.state_mut().steps_started_this_turn.clear();
        (runner, island)
    }

    /// Passes priority until the precombat main phase (at most four passes).
    /// Returns every step the passes reported entering.
    fn pass_to_precombat_main(runner: &mut GameRunner) -> Vec<Phase> {
        let mut entered = Vec::new();
        for _ in 0..4 {
            if runner.state().phase == Phase::PreCombatMain {
                break;
            }
            let result = runner
                .act(GameAction::PassPriority)
                .expect("pass priority toward the main phase");
            entered.extend(phases_entered(&result.events));
        }
        assert_eq!(runner.state().phase, Phase::PreCombatMain);
        assert_eq!(
            runner
                .state()
                .steps_started_this_turn
                .count(Phase::PreCombatMain),
            1
        );
        assert!(entered.contains(&Phase::Draw), "the draw step was entered");
        entered
    }

    /// CR 614.1b + CR 614.10: a step skipped by a static "skip your draw step"
    /// never begins, so it is not counted.
    #[test]
    fn step_tally_does_not_count_a_statically_skipped_draw() {
        let (mut runner, island) = draw_step_runner(true);
        let hand_before = runner.state().players[0].hand.len();
        pass_to_precombat_main(&mut runner);
        let state = runner.state();

        assert_eq!(state.steps_started_this_turn.count(Phase::Draw), 0);
        assert_eq!(state.players[0].hand.len(), hand_before);
        assert!(state.players[0].library.contains(&island));
    }

    /// The paired control for the static skip: the same drive without
    /// Necropotence draws, and the draw step is counted.
    #[test]
    fn step_tally_counts_a_performed_draw() {
        let (mut runner, island) = draw_step_runner(false);
        let hand_before = runner.state().players[0].hand.len();
        pass_to_precombat_main(&mut runner);
        let state = runner.state();

        assert_eq!(state.steps_started_this_turn.count(Phase::Draw), 1);
        assert_eq!(state.players[0].hand.len(), hand_before + 1);
        assert!(state.players[0].hand.contains(&island));
    }

    /// CR 614.10a: the tally's gate only peeks at a one-shot "skip your next draw
    /// step"; the draw arm still uses it up, exactly once, and skips the step,
    /// which is not counted.
    #[test]
    fn step_tally_gate_leaves_a_one_shot_skip_for_the_step_to_use() {
        let (mut runner, island) = draw_step_runner(false);
        runner.state_mut().steps_to_skip[P0.0 as usize].insert(Phase::Draw, 1);
        let hand_before = runner.state().players[0].hand.len();
        pass_to_precombat_main(&mut runner);
        let state = runner.state();

        assert_eq!(state.steps_started_this_turn.count(Phase::Draw), 0);
        assert_eq!(state.players[0].hand.len(), hand_before);
        assert!(state.players[0].library.contains(&island));
        assert!(!state.steps_to_skip[P0.0 as usize].contains_key(&Phase::Draw));
    }

    /// CR 500.11 + CR 614.10: the classifier judges exactly untap, upkeep and draw.
    /// A pending one-shot for any other step leaves that step to be counted, as
    /// the engine still runs it.
    #[test]
    fn step_skip_judges_only_untap_upkeep_and_draw() {
        let mut state = setup();
        state.turn_number = 3;
        state.active_player = PlayerId(0);
        for step in PHASE_ORDER {
            assert_eq!(step_skip(&state, step), None, "{step:?}");
        }
        for step in PHASE_ORDER {
            state.steps_to_skip[0].insert(step, 1);
        }
        for step in PHASE_ORDER {
            let expected = matches!(step, Phase::Untap | Phase::Upkeep | Phase::Draw)
                .then_some(StepSkip::NextOccurrence);
            assert_eq!(step_skip(&state, step), expected, "{step:?}");
        }
    }

    /// CR 514.3a: each repeated cleanup step is counted. The until-end-of-turn
    /// control effect ends in cleanup (CR 514.2), a "when you lose control of that
    /// permanent this turn, draw a card" delayed trigger fires, and once it
    /// resolves "another cleanup step begins". P0 holds seven cards, so the draw
    /// makes the repeat stop at its CR 514.1 discard while still in cleanup.
    #[test]
    fn step_tally_counts_a_repeated_cleanup_step() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_library_top(P0, &["Card A"]);
        scenario.with_cards_in_hand(
            P0,
            &[
                "Hand 1", "Hand 2", "Hand 3", "Hand 4", "Hand 5", "Hand 6", "Hand 7",
            ],
        );
        let source = scenario.add_creature(P0, "Stolen Uniform", 0, 0).id();
        let sword = scenario.add_creature(P1, "Sword", 2, 2).id();
        let mut runner = scenario.build();

        // The Sword becomes a noncreature artifact: no 0-toughness SBA and no
        // declare-attackers prompt.
        {
            let obj = runner.state_mut().objects.get_mut(&sword).unwrap();
            obj.card_types = CardType::default();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.base_card_types = obj.card_types.clone();
            obj.set_power(None);
            obj.set_toughness(None);
        }
        // The source is a resolved spell in P0's graveyard.
        {
            let state = runner.state_mut();
            state.objects.get_mut(&source).unwrap().zone = Zone::Graveyard;
            state.battlefield.retain(|&id| id != source);
            state.players[0].graveyard.push_back(source);
        }
        // P0 gains control of the Sword until end of turn.
        runner.state_mut().add_transient_continuous_effect(
            source,
            P0,
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificObject { id: sword },
            vec![ContinuousModification::ChangeController],
            None,
        );
        crate::game::layers::flush_layers(runner.state_mut());
        assert_eq!(runner.state().objects[&sword].controller, P0);
        // "When you lose control of the Sword this turn, draw a card."
        let draw = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let mut ability = build_resolved_from_def(&draw, source, P0);
        ability.set_trigger_source_recursive(trigger_source_context_for_latch(
            runner.state(),
            &runner.state().objects[&source],
        ));
        let mut trigger = TriggerDefinition::new(TriggerMode::ChangesController {
            side: crate::types::triggers::ControlChangeSide::Loses,
        });
        trigger.valid_card = Some(TargetFilter::SpecificObject { id: sword });
        trigger.execute = None;
        runner
            .state_mut()
            .delayed_triggers
            .push(DelayedTrigger::new(
                DelayedTriggerCondition::WhenNextEvent {
                    trigger: Box::new(trigger),
                    or_trigger: None,
                    lifetime: DelayedTriggerLifetime::ThisTurn,
                },
                Box::new(ability),
                P0,
                source,
                true,
            ));

        runner.advance_to_phase(Phase::End);
        assert_eq!(runner.state().phase, Phase::End);
        assert_eq!(
            runner.state().steps_started_this_turn.count(Phase::Cleanup),
            0
        );
        let turn = runner.state().turn_number;

        let mut first_cleanup_seen = false;
        for _ in 0..10 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority through cleanup");
            let state = runner.state();
            if !first_cleanup_seen
                && state.phase == Phase::Cleanup
                && matches!(state.waiting_for, WaitingFor::Priority { .. })
            {
                first_cleanup_seen = true;
                // The control reverted and the CR 514.3a trigger is on the stack;
                // the priority came from it, not from a discard (hand 7).
                assert_eq!(state.steps_started_this_turn.count(Phase::Cleanup), 1);
                assert_eq!(state.stack.len(), 1);
                assert_eq!(state.objects[&sword].controller, P1);
                assert_eq!(state.players[0].hand.len(), 7);
            }
        }

        let state = runner.state();
        assert!(
            first_cleanup_seen,
            "the first cleanup step granted priority"
        );
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::DiscardToHandSize {
                    player: P0,
                    count: 1,
                    ..
                }
            ),
            "the repeated cleanup step's CR 514.1 discard: {:?}",
            state.waiting_for
        );
        assert_eq!(state.phase, Phase::Cleanup);
        assert_eq!(state.turn_number, turn);
        assert_eq!(state.active_player, P0);
        assert_eq!(state.players[0].hand.len(), 8);
        assert_eq!(state.steps_started_this_turn.count(Phase::Cleanup), 2);
    }

    /// CR 514.3a + CR 603.2 + CR 603.10d: a cleanup reached by the deferred-
    /// transition retry (no post-action pipeline scans its events) still puts
    /// the reversion's printed trigger on the stack, in the cleanup step.
    /// REVERT-PROBE: without the collect in `execute_cleanup` the trigger is
    /// never stacked and the turn wraps.
    #[test]
    fn deferred_cleanup_retry_stacks_the_reversion_trigger() {
        use crate::game::scenario::GameScenario;
        use crate::game::zones::move_to_zone;
        use crate::types::game_state::{CastingVariant, OwedSpellFinalPart};

        const KHARN: &str = "Berzerker \u{2014} Kh\u{e2}rn the Betrayer attacks or blocks each \
            combat if able.\nSigil of Corruption \u{2014} When you lose control of Kh\u{e2}rn the \
            Betrayer, draw two cards.\nThe Betrayer \u{2014} If damage would be dealt to \
            Kh\u{e2}rn the Betrayer, prevent that damage and an opponent of your choice gains \
            control of it.";

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::End);
        scenario.with_library_top(P0, &["Card A", "Card B"]);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Reach Through Mists", true, "Draw a card.")
            .id();
        let kharn = scenario
            .add_creature_from_oracle(P1, "Kh\u{e2}rn the Betrayer", 5, 1, KHARN)
            .as_legendary()
            .id();
        let mut runner = scenario.build();
        let state = runner.state_mut();
        move_to_zone(state, spell, Zone::Stack, &mut Vec::new());
        state.phase = Phase::Cleanup;
        state.active_player = P0;
        state.priority_player = P0;
        state.resolving_stack_entry = Some(StackEntry {
            id: spell,
            source_id: spell,
            controller: P0,
            kind: StackEntryKind::Spell {
                card_id: CardId(spell.0),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        state.resolving_spell_final_part = Some(OwedSpellFinalPart { spell });
        state.waiting_for = WaitingFor::Priority { player: P0 };
        // P0 controls Khârn through an until-end-of-turn effect that ends in
        // this cleanup (CR 514.2).
        state.add_transient_continuous_effect(
            kharn,
            P0,
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificObject { id: kharn },
            vec![ContinuousModification::ChangeController],
            None,
        );
        crate::game::layers::flush_layers(state);
        assert_eq!(state.objects[&kharn].controller, P0);
        // The steal itself was published (and its own trigger handled) by the
        // instruction this direct install stands in for; only the reversion
        // is under test.
        state.layer_control_changes.clear();
        let starting_turn = state.turn_number;

        let mut events = Vec::new();
        let waiting_for = crate::game::engine::settle_deferred_phase_transition(state, &mut events);

        // Reach guard: the final part ran.
        assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
        assert!(state.resolving_stack_entry.is_none());
        assert!(state.resolving_spell_final_part.is_none());
        assert_eq!(
            state.objects[&kharn].controller, P1,
            "REACH: control reverted at cleanup"
        );
        assert_eq!(waiting_for, WaitingFor::Priority { player: P0 });
        assert_eq!(state.phase, Phase::Cleanup);
        assert_eq!(state.turn_number, starting_turn, "the turn does not end");
        let stacked: Vec<_> = state
            .stack
            .iter()
            .filter(|entry| {
                matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                    && entry.source_id == kharn
            })
            .collect();
        assert_eq!(stacked.len(), 1, "the reversion's trigger is on the stack");
        assert_eq!(
            stacked[0].controller, P0,
            "CR 603.10d: the player who lost control controls it"
        );
        assert!(state.deferred_triggers.is_empty());
    }

    #[test]
    fn advance_phase_clears_mana_pools() {
        use crate::types::identifiers::ObjectId;
        use crate::types::mana::{ManaType, ManaUnit};

        let mut state = setup();
        state.phase = Phase::PreCombatMain;
        state.players[0].mana_pool.add(ManaUnit {
            color: ManaType::Green,
            source_id: ObjectId(1),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: Vec::new(),
            grants: vec![],
            expiry: None,
        });

        let mut events = Vec::new();
        advance_phase(&mut state, &mut events);

        assert_eq!(state.players[0].mana_pool.total(), 0);
    }

    #[test]
    fn advance_phase_retains_only_static_matching_controller_mana() {
        use crate::types::ability::{StaticDefinition, TargetFilter};
        use crate::types::mana::{ManaColor, ManaType, ManaUnit};
        use crate::types::statics::StaticMode;

        let mut state = setup();
        state.phase = Phase::PreCombatMain;
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Electro, Assaulting Battery".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::StepEndUnspentMana {
                    filter: Some(ManaColor::Red),
                    action: crate::types::mana::StepEndManaAction::Retain,
                })
                .affected(TargetFilter::Controller),
            );

        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Red,
            ObjectId(10),
            false,
            Vec::new(),
        ));
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Blue,
            ObjectId(11),
            false,
            Vec::new(),
        ));
        state.players[1].mana_pool.add(ManaUnit::new(
            ManaType::Red,
            ObjectId(12),
            false,
            Vec::new(),
        ));

        advance_phase(&mut state, &mut Vec::new());

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 0);
        assert_eq!(state.players[1].mana_pool.count_color(ManaType::Red), 0);
    }

    #[test]
    fn retained_mana_empties_after_static_source_stops_applying() {
        use crate::types::ability::{StaticDefinition, TargetFilter};
        use crate::types::mana::{ManaColor, ManaType, ManaUnit};
        use crate::types::statics::StaticMode;

        let mut state = setup();
        state.phase = Phase::PreCombatMain;
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Electro, Assaulting Battery".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::StepEndUnspentMana {
                    filter: Some(ManaColor::Red),
                    action: crate::types::mana::StepEndManaAction::Retain,
                })
                .affected(TargetFilter::Controller),
            );
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Red,
            ObjectId(10),
            false,
            Vec::new(),
        ));

        advance_phase(&mut state, &mut Vec::new());
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);

        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, source, Zone::Graveyard, &mut events);
        advance_phase(&mut state, &mut Vec::new());

        assert_eq!(state.players[0].mana_pool.total(), 0);
    }

    #[test]
    fn static_all_mana_retention_survives_cleanup_step() {
        use crate::types::ability::{StaticDefinition, TargetFilter};
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::statics::StaticMode;

        let mut state = setup();
        state.phase = Phase::End;
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Upwelling".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::StepEndUnspentMana {
                    filter: None,
                    action: crate::types::mana::StepEndManaAction::Retain,
                })
                .affected(TargetFilter::Controller),
            );
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Red,
            ObjectId(10),
            false,
            Vec::new(),
        ));
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(11),
            false,
            Vec::new(),
        ));

        advance_phase(&mut state, &mut Vec::new());

        assert_eq!(state.phase, Phase::Cleanup);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Colorless),
            1
        );
    }

    #[test]
    fn advance_phase_transforms_unspent_mana_to_target_type() {
        // CR 614.1a + CR 703.4q: Horizon Stone — would-be-lost mana becomes
        // colorless instead. RUNTIME test that drives `advance_phase` so the
        // transform is observed at the live mana-pool step.
        use crate::types::ability::{StaticDefinition, TargetFilter};
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::statics::StaticMode;

        let mut state = setup();
        state.phase = Phase::PreCombatMain;
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Horizon Stone".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::StepEndUnspentMana {
                    filter: None,
                    action: crate::types::mana::StepEndManaAction::Transform(ManaType::Colorless),
                })
                .affected(TargetFilter::Controller),
            );

        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Red,
            ObjectId(10),
            false,
            Vec::new(),
        ));
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Blue,
            ObjectId(11),
            false,
            Vec::new(),
        ));
        // Opponent has no transform — their mana drains normally.
        state.players[1].mana_pool.add(ManaUnit::new(
            ManaType::Red,
            ObjectId(12),
            false,
            Vec::new(),
        ));

        advance_phase(&mut state, &mut Vec::new());

        assert_eq!(state.players[0].mana_pool.total(), 2);
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Colorless),
            2
        );
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 0);
        assert_eq!(state.players[1].mana_pool.total(), 0);
    }

    #[test]
    fn advance_phase_keeps_end_of_turn_mana_until_cleanup() {
        // CR 500.5 + CR 703.4q (H2 invariant, Klauth, Unrivaled Ancient):
        // "Until end of turn, you don't lose this mana as steps and phases
        // end." A unit carrying `ManaExpiry::EndOfTurn` must survive every
        // non-cleanup phase/step transition and only drain when the turn
        // actually ends. A plain `None`-expiry unit drains on the very first
        // transition. RUNTIME test driving `advance_phase` through the live
        // empty-pool pipeline — guards the payload builder that previously
        // emitted a `Drop` decision for retained expiry-bound units.
        use crate::types::mana::{ManaExpiry, ManaType, ManaUnit};

        let mut state = setup();
        state.phase = Phase::PreCombatMain;

        let mut klauth_mana = ManaUnit::new(ManaType::Red, ObjectId(10), false, Vec::new());
        klauth_mana.expiry = Some(ManaExpiry::EndOfTurn);
        state.players[0].mana_pool.add(klauth_mana);
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Blue,
            ObjectId(11),
            false,
            Vec::new(),
        ));

        // First transition (PreCombatMain → next step, not cleanup): the
        // plain Blue mana drains; the EndOfTurn Red mana is retained.
        advance_phase(&mut state, &mut Vec::new());
        assert_ne!(state.phase, Phase::Cleanup);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 0);

        // Drive forward until cleanup; the EndOfTurn mana survives every
        // phase boundary, including End → Cleanup.
        while state.phase != Phase::Cleanup {
            assert_eq!(
                state.players[0].mana_pool.count_color(ManaType::Red),
                1,
                "EndOfTurn mana must persist through {:?}",
                state.phase
            );
            advance_phase(&mut state, &mut Vec::new());
        }
        assert_eq!(state.phase, Phase::Cleanup);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);

        // CR 514.2: the cleanup action expires the retention marker. The
        // ordinary cleanup-exit boundary then empties the now-unretained mana.
        execute_cleanup(&mut state, &mut Vec::new());
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);
        assert_eq!(state.players[0].mana_pool.unit_at(0).unwrap().expiry, None);
        advance_phase(&mut state, &mut Vec::new());
        assert_eq!(state.phase, Phase::Untap);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 0);
    }

    /// T-B (CR 500.5): the infinite-mana keep gate is the partner of
    /// `mana_payment::refill_infinite_mana`. CR 500.5 normally empties a player's
    /// pool as a step/phase ends; the ONLY exemption is the developer
    /// `DebugAction::SetInfiniteMana` toggle, recorded in `GameState::debug_infinite_mana`.
    /// A player in that set has their non-expiry units dispositioned `Keep` instead of
    /// `Drop`, so the pool survives the transition. A player NOT in the set — even one
    /// holding a loop-backed `Mana` axis — drains normally. RUNTIME test driving the
    /// live `advance_phase` empty-pool pipeline (the production end-of-step seam).
    ///
    /// MULTI-AUTHORITY (hostile) fixture: P0 is BOTH in `debug_infinite_mana` AND carries
    /// the recorded `Mana` axes — the debug marker dominates, so the pool is kept. This
    /// is exactly the case the pre-fix "has a Mana axis" gate could not distinguish from a
    /// real loop.
    ///
    /// REVERT-PROBE: drop the `debug_infinite_mana.insert(p0)` (so `keep_for_infinite_mana`
    /// is false) → P0's Blue mana drains → the retention assertion (P0 == 1) FLIPS.
    #[test]
    fn advance_phase_keeps_mana_for_unbounded_mana_player() {
        use crate::game::mana_payment::infinite_mana_axes;
        use crate::types::mana::{ManaType, ManaUnit};

        let mut state = setup();
        state.phase = Phase::PreCombatMain;

        let p0 = state.players[0].id;
        // P0 is debug-toggled (SetInfiniteMana marks `debug_infinite_mana`) AND holds the
        // recorded Mana axes — the multi-authority case: the debug marker dominates.
        state.debug_infinite_mana.insert(p0);
        state.mark_unbounded_loop(p0, &infinite_mana_axes(p0), &infinite_mana_axes(p0));
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Blue,
            ObjectId(11),
            false,
            Vec::new(),
        ));
        // P1 is NOT flagged — their mana drains normally (the control).
        state.players[1].mana_pool.add(ManaUnit::new(
            ManaType::Red,
            ObjectId(12),
            false,
            Vec::new(),
        ));

        advance_phase(&mut state, &mut Vec::new());

        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Blue),
            1,
            "a Mana-unbounded player's pool must survive the CR 500.5 end-of-step empty"
        );
        assert_eq!(
            state.players[1].mana_pool.total(),
            0,
            "an unflagged player's mana must drain normally at end of step"
        );
    }

    #[test]
    fn advance_phase_keeps_end_of_combat_mana_until_combat_ends() {
        // CR 500.5 + CR 703.4q + CR 702.189a: Firebending mana says "Until
        // end of combat, you don't lose this mana as steps and phases end."
        // It must survive combat step transitions through the live empty-pool
        // pipeline, then drain when the game leaves combat.
        use crate::types::mana::{ManaExpiry, ManaType, ManaUnit};

        let mut state = setup();
        state.phase = Phase::BeginCombat;

        let mut firebending_mana = ManaUnit::new(ManaType::Red, ObjectId(10), false, Vec::new());
        firebending_mana.expiry = Some(ManaExpiry::EndOfCombat);
        state.players[0].mana_pool.add(firebending_mana);
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Blue,
            ObjectId(11),
            false,
            Vec::new(),
        ));

        while state.phase != Phase::PostCombatMain {
            assert_eq!(
                state.players[0].mana_pool.count_color(ManaType::Red),
                1,
                "EndOfCombat mana must persist through {:?}",
                state.phase
            );
            advance_phase(&mut state, &mut Vec::new());
            assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 0);
        }

        assert_eq!(state.phase, Phase::PostCombatMain);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 0);
    }

    #[test]
    fn transient_retention_drives_player_retained_mana_query() {
        // CR 611.2b + CR 703.4q: The Last Agni Kai shape — a spell installs a
        // turn-scoped retention rule via `add_transient_continuous_effect` with
        // `affected: SpecificPlayer { controller }` and modifications carrying
        // `AddStaticMode { StepEndUnspentMana { action: Retain } }`. The runtime query must see it.
        // RUNTIME test: drives `advance_phase` through the live pipeline.
        use crate::types::ability::{ContinuousModification, Duration, TargetFilter};
        use crate::types::mana::{ManaColor, ManaType, ManaUnit};
        use crate::types::statics::StaticMode;

        let mut state = setup();
        state.phase = Phase::PreCombatMain;
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "The Last Agni Kai".to_string(),
            Zone::Graveyard,
        );

        state.add_transient_continuous_effect(
            source,
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: PlayerId(0) },
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::StepEndUnspentMana {
                    filter: Some(ManaColor::Red),
                    action: crate::types::mana::StepEndManaAction::Retain,
                },
            }],
            None,
        );

        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Red,
            ObjectId(10),
            false,
            Vec::new(),
        ));
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Blue,
            ObjectId(11),
            false,
            Vec::new(),
        ));

        advance_phase(&mut state, &mut Vec::new());

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 0);
    }

    #[test]
    fn static_player_scope_retention_covers_every_player() {
        // CR 703.4q: Upwelling — "Players don't lose unspent mana as steps and
        // phases end." With `affected: TargetFilter::Player`, retention must
        // cover both controller and opponent. Drives `advance_phase` through
        // the pipeline (RUNTIME test, not shape).
        use crate::types::ability::{StaticDefinition, TargetFilter};
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::statics::StaticMode;

        let mut state = setup();
        state.phase = Phase::PreCombatMain;
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Upwelling".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::StepEndUnspentMana {
                    filter: None,
                    action: crate::types::mana::StepEndManaAction::Retain,
                })
                .affected(TargetFilter::Player),
            );

        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Red,
            ObjectId(10),
            false,
            Vec::new(),
        ));
        state.players[1].mana_pool.add(ManaUnit::new(
            ManaType::Blue,
            ObjectId(11),
            false,
            Vec::new(),
        ));

        advance_phase(&mut state, &mut Vec::new());

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);
        assert_eq!(state.players[1].mana_pool.count_color(ManaType::Blue), 1);
    }

    // -----------------------------------------------------------------
    // CR 616.1 step-end mana RUNTIME tests (commit 2 cutover).
    //
    // Test list (from /tmp/cr616/plan-v2.md "Tests" section):
    //   #1  single_retention_no_pause                — covered by
    //       `advance_phase_retains_only_static_matching_controller_mana`
    //       above; RUNTIME path identical under the new pipeline.
    //   #2  single_transform_no_pause                — covered by
    //       `advance_phase_transforms_unspent_mana_to_target_type`.
    //   #3  two_player_apnap_independent_no_pause   — covered by
    //       `static_player_scope_retention_covers_every_player`.
    //   #8  transient_continuous_handler_via_last_agni_kai_pattern — covered
    //       by `transient_retention_drives_player_retained_mana_query`.
    //
    // The five tests below cover the genuinely new behavior in commit 2:
    // CR 616.1 player-choice ordering when ≥2 handlers apply to the same
    // emptying event (#4), APNAP serialization across players (#5, #9),
    // the no-handler-default path (#10), and the Drop-disposition matcher
    // gate (#11).
    //
    // Expiry-bound interaction tests (#6, #7) live in `types/mana.rs` for
    // marker timing and in the Yurlok integration suite for actual-loss and
    // still-active-handler composition through the production pipeline.
    // -----------------------------------------------------------------

    /// CR 616.1 (#4): When two `Retain` handlers on a single player both
    /// match a unit, the affected player chooses ordering via
    /// `GameAction::ChooseReplacement`. Either choice resolves to the same
    /// observable pool state (both keep the unit), so the test asserts the
    /// pause + resume mechanics rather than ordering side-effects: a
    /// `ReplacementChoice` waiting_for surfaces, and after a choice both
    /// handlers apply (CR 614.5 one-opportunity-per-event tracking via
    /// `ProposedEvent::applied`).
    #[test]
    fn step_end_mana_two_retention_handlers_pause_for_player_choice() {
        use crate::game::engine::apply_as_current;
        use crate::types::ability::{StaticDefinition, TargetFilter};
        use crate::types::actions::GameAction;
        use crate::types::game_state::WaitingFor;
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::statics::StaticMode;

        use crate::types::mana::ManaColor;

        let mut state = setup();
        state.phase = Phase::PreCombatMain;
        // Two filtered `Retain` handlers on player 0's battlefield: one
        // accepts Green only, the other Blue only. Pool seeded with one
        // Green + one Blue Drop unit. The initial scan finds both
        // handlers applicable (each sees ≥1 Drop unit overall). After
        // the chosen handler runs and flips its colored unit to Keep,
        // the other handler's matcher still returns true (the opposite-
        // color unit is still Drop) and auto-applies. This setup is the
        // only way to distinguish "1 handler fired" from "2 handlers
        // fired" using observable end state: count(Green)==1 alone
        // would be consistent with either outcome under a single-unit
        // setup; here count(Green)==1 AND count(Blue)==1 prove both ran.
        let handler_specs = [(1u64, ManaColor::Green), (2u64, ManaColor::Blue)];
        for (n, color) in handler_specs {
            let source = create_object(
                &mut state,
                CardId(n),
                PlayerId(0),
                format!("Retention Source {n}"),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&source)
                .unwrap()
                .static_definitions
                .push(
                    StaticDefinition::new(StaticMode::StepEndUnspentMana {
                        filter: Some(color),
                        action: crate::types::mana::StepEndManaAction::Retain,
                    })
                    .affected(TargetFilter::Controller),
                );
        }
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Green,
            ObjectId(99),
            false,
            Vec::new(),
        ));
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Blue,
            ObjectId(98),
            false,
            Vec::new(),
        ));

        let mut events = Vec::new();
        let AdvancePhaseOnce::Entry(entry) = advance_phase_once(&mut state, &mut events) else {
            panic!("the replacement choice must commit a paused phase entry");
        };
        let PhaseEntryOutcome::Paused {
            successor,
            waiting_for,
            progress,
        } = *entry
        else {
            panic!("the replacement choice must commit a paused phase entry");
        };
        assert_eq!(successor, Phase::BeginCombat);
        assert_eq!(*waiting_for, state.waiting_for);
        assert_eq!(
            state.pending_phase_transition_progress.as_ref(),
            Some(progress.as_ref())
        );

        // CR 616.1: pipeline paused on a multi-handler choice for player 0.
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::ReplacementChoice {
                    player: PlayerId(0),
                    candidate_count: 2,
                    ..
                }
            ),
            "expected multi-handler ReplacementChoice, got {:?}",
            state.waiting_for
        );
        assert!(state.pending_phase_transition_progress.is_some());

        // Player 0 chooses the first (Green) handler; the second (Blue)
        // handler then applies on the rebuilt event. Both flip their
        // respective unit to Keep, so both colors survive.
        state.priority_player = PlayerId(0);
        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("choose first handler");

        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Green),
            1,
            "Green should have been retained by the first handler"
        );
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Blue),
            1,
            "Blue should have been retained by the second handler — \
             count(Blue)==0 here means only the chosen handler fired \
             and CR 616.1f continuation was skipped"
        );
        assert!(state.pending_phase_transition_progress.is_none());
    }

    /// CR 616.1 (#5 + #9): With handlers on both players, APNAP order
    /// determines whose choice comes first. The active player's CR 616.1
    /// prompt surfaces before the non-active player's drain runs; the
    /// non-active player's drain runs only after the active player resumes.
    #[test]
    fn step_end_mana_multi_player_choice_serializes_in_apnap_order() {
        use crate::game::engine::apply_as_current;
        use crate::types::ability::{StaticDefinition, TargetFilter};
        use crate::types::actions::GameAction;
        use crate::types::game_state::WaitingFor;
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::statics::StaticMode;

        let mut state = setup();
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);

        // Each player has two Retain handlers (multi-handler conflict on
        // both pools) and a unit in their own pool.
        for player_idx in [0u8, 1] {
            for n in 1u64..=2 {
                let source = create_object(
                    &mut state,
                    CardId((u64::from(player_idx) + 1) * 10 + n),
                    PlayerId(player_idx),
                    format!("Retention {player_idx}/{n}"),
                    Zone::Battlefield,
                );
                state
                    .objects
                    .get_mut(&source)
                    .unwrap()
                    .static_definitions
                    .push(
                        StaticDefinition::new(StaticMode::StepEndUnspentMana {
                            filter: None,
                            action: crate::types::mana::StepEndManaAction::Retain,
                        })
                        .affected(TargetFilter::Controller),
                    );
            }
            state.players[player_idx as usize]
                .mana_pool
                .add(ManaUnit::new(
                    ManaType::Green,
                    ObjectId(900 + u64::from(player_idx)),
                    false,
                    Vec::new(),
                ));
        }

        let mut events = Vec::new();
        advance_phase(&mut state, &mut events);

        // CR 616.1: APNAP order — active player (PlayerId(0)) chooses first.
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::ReplacementChoice {
                    player: PlayerId(0),
                    ..
                }
            ),
            "active player must be prompted first under APNAP; got {:?}",
            state.waiting_for
        );

        // Player 0 resolves; queue advances to player 1 who also needs to
        // choose. The drain in `handle_replacement_choice` propagates the
        // next prompt without returning to Priority in between.
        state.priority_player = PlayerId(0);
        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("player 0 chooses");

        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::ReplacementChoice {
                    player: PlayerId(1),
                    ..
                }
            ),
            "after active player resolves, next APNAP player chooses; got {:?}",
            state.waiting_for
        );

        // Player 1 resolves; both pools survive.
        state.priority_player = PlayerId(1);
        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("player 1 chooses");

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 1);
        assert_eq!(state.players[1].mana_pool.count_color(ManaType::Green), 1);
        assert!(state.pending_phase_transition_progress.is_none());
    }

    /// CR 616.1g (#10): A player with no applicable handlers drains through
    /// the pipeline without pausing — their pool empties as normal. With a
    /// second player who DOES have handlers, the no-handler player's drain
    /// completes silently and the handler-owning player is then processed.
    #[test]
    fn step_end_mana_player_with_no_handlers_drains_default() {
        use crate::types::ability::{StaticDefinition, TargetFilter};
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::statics::StaticMode;

        let mut state = setup();
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);

        // Only player 1 has a retention handler. Player 0 has no handlers.
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Retention".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::StepEndUnspentMana {
                    filter: None,
                    action: crate::types::mana::StepEndManaAction::Retain,
                })
                .affected(TargetFilter::Controller),
            );
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Red,
            ObjectId(10),
            false,
            Vec::new(),
        ));
        state.players[1].mana_pool.add(ManaUnit::new(
            ManaType::Blue,
            ObjectId(11),
            false,
            Vec::new(),
        ));

        advance_phase(&mut state, &mut Vec::new());

        // Player 0 has no handlers — pool empties.
        assert_eq!(state.players[0].mana_pool.total(), 0);
        // Player 1's handler matched (single handler, no choice needed).
        assert_eq!(state.players[1].mana_pool.count_color(ManaType::Blue), 1);
        // Queue completed without pausing.
        assert!(state.pending_phase_transition_progress.is_none());
    }

    /// CR 614.5 secondary correctness (#11): The matcher gate is "Drop
    /// disposition AND filter color match" — not "filter color match alone".
    /// After a `Transform(Red)` handler recolors a Blue unit to Red, a
    /// `Retain(filter=Red)` handler must NOT match the recolored unit
    /// (disposition is now `Recolor(Red)`, not `Drop`).
    ///
    /// Scenario: pool has a single Blue unit. Two handlers on the same
    /// player — Transform(Blue→Red) and Retain(filter=Red). The Transform
    /// matches first (filter=None / matches Blue). After Transform, the
    /// unit's disposition is `Recolor(Red)`, not `Drop`. Retain(filter=Red)'s
    /// matcher inspects the rebuilt event and finds no `Drop` units it can
    /// claim, so it is NOT a candidate on the second iteration. Result: one
    /// Red unit survives in the pool.
    #[test]
    fn step_end_mana_recolor_then_retain_filter_does_not_match_new_color() {
        use crate::types::ability::{StaticDefinition, TargetFilter};
        use crate::types::mana::{ManaColor, ManaType, ManaUnit};
        use crate::types::statics::StaticMode;

        let mut state = setup();
        state.phase = Phase::PreCombatMain;

        // Transform handler: unfiltered → recolor every Drop unit to Red.
        let xform = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Recolorer".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&xform)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::StepEndUnspentMana {
                    filter: None,
                    action: crate::types::mana::StepEndManaAction::Transform(ManaType::Red),
                })
                .affected(TargetFilter::Controller),
            );
        // Retention handler: only on Red units.
        let retain = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Red Keeper".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&retain)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::StepEndUnspentMana {
                    filter: Some(ManaColor::Red),
                    action: crate::types::mana::StepEndManaAction::Retain,
                })
                .affected(TargetFilter::Controller),
            );
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Blue,
            ObjectId(10),
            false,
            Vec::new(),
        ));

        let mut events = Vec::new();
        advance_phase(&mut state, &mut events);

        // CR 614.5 secondary: after Transform recolors the Blue unit to Red,
        // its disposition is `Recolor(Red)`, NOT `Drop`. The Retain handler
        // requires a `Drop` unit; the matcher rejects, so Retain is not a
        // candidate and the pipeline never pauses. Pool ends with one Red.
        //
        // But: if `Retain` HAD matched on filter-alone, this would have
        // been a multi-handler conflict that paused for choice. The
        // absence of a pause is the load-bearing signal here.
        assert!(state.pending_phase_transition_progress.is_none());
        assert_eq!(state.players[0].mana_pool.total(), 1);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);
    }

    /// CR 616.1 (#4 ordering — secondary): When the same affected player is
    /// offered Retain vs Transform on a single unit, choosing one observably
    /// distinguishes from the other. Asserts that `chosen_index` 0 vs 1
    /// produces different pool outcomes (Keep vs Recolor).
    #[test]
    fn step_end_mana_choice_index_distinguishes_retain_from_transform() {
        use crate::game::engine::apply_as_current;
        use crate::types::ability::{StaticDefinition, TargetFilter};
        use crate::types::actions::GameAction;
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::statics::StaticMode;

        fn run(choose: usize) -> ManaType {
            let mut state = setup();
            state.phase = Phase::PreCombatMain;
            // Retain (unfiltered) and Transform(Blue) both apply to every
            // Drop unit — two-handler choice.
            let retain = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Retainer".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&retain)
                .unwrap()
                .static_definitions
                .push(
                    StaticDefinition::new(StaticMode::StepEndUnspentMana {
                        filter: None,
                        action: crate::types::mana::StepEndManaAction::Retain,
                    })
                    .affected(TargetFilter::Controller),
                );
            let xform = create_object(
                &mut state,
                CardId(2),
                PlayerId(0),
                "Recolorer".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&xform)
                .unwrap()
                .static_definitions
                .push(
                    StaticDefinition::new(StaticMode::StepEndUnspentMana {
                        filter: None,
                        action: crate::types::mana::StepEndManaAction::Transform(ManaType::Blue),
                    })
                    .affected(TargetFilter::Controller),
                );
            state.players[0].mana_pool.add(ManaUnit::new(
                ManaType::Red,
                ObjectId(10),
                false,
                Vec::new(),
            ));

            let mut events = Vec::new();
            advance_phase(&mut state, &mut events);
            state.priority_player = PlayerId(0);
            apply_as_current(&mut state, GameAction::ChooseReplacement { index: choose })
                .expect("choose");

            // After both handlers have applied (or the chosen-first one then
            // the other), the unit's final color is the survivor.
            state.players[0]
                .mana_pool
                .unit_at(0)
                .map(|u| u.color)
                .expect("unit survived")
        }

        // Order of handler enumeration in the scan determines `candidates`
        // ordering. Both ordering outcomes leave one unit in the pool
        // (Retain keeps; Transform after Retain has no Drop unit to recolor,
        // OR Transform recolors then Retain keeps the recolored unit). We
        // assert the choice index is observable: one choice yields the
        // original Red (Retain wins on first iteration; Transform's matcher
        // then rejects since disposition is `Keep`), the other yields Blue
        // (Transform wins on first iteration; Retain's matcher then rejects
        // since disposition is `Recolor(Blue)`).
        let outcome_0 = run(0);
        let outcome_1 = run(1);
        assert_ne!(
            outcome_0, outcome_1,
            "choice index must produce observably different outcomes (Retain vs Transform)"
        );
        assert!(matches!(outcome_0, ManaType::Red | ManaType::Blue));
        assert!(matches!(outcome_1, ManaType::Red | ManaType::Blue));
    }

    #[test]
    fn advance_phase_resets_priority_to_active_player() {
        let mut state = setup();
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(1); // Was opponent's priority

        let mut events = Vec::new();
        advance_phase(&mut state, &mut events);

        assert_eq!(state.priority_player, PlayerId(0));
        assert_eq!(state.priority_pass_count, 0);
    }

    /// CR 500.8: An extra phase whose `anchor` does NOT match the current
    /// phase must NOT be consumed early. This is the regression test for the
    /// Aurelia bug — pushing `BeginCombat` (anchor = `EndCombat`) during
    /// `DeclareAttackers` must not redirect the natural
    /// `DeclareAttackers → DeclareBlockers` advance into the extra combat.
    #[test]
    fn extra_phase_does_not_consume_when_anchor_mismatches_current_phase() {
        use crate::types::game_state::ExtraPhase;

        let mut state = setup();
        state.phase = Phase::DeclareAttackers;
        state.extra_phases.push(ExtraPhase {
            anchor: Phase::EndCombat,
            segment: TurnSegment::Phase(PhaseGroup::Combat),
            attacker_restriction: None,
            attacker_restriction_source: None,
            id: ExtraPhaseId::default(),
        });

        let mut events = Vec::new();
        advance_phase(&mut state, &mut events);

        // Natural successor of DeclareAttackers is DeclareBlockers — the
        // extra-phase entry must remain queued for its real anchor.
        assert_eq!(state.phase, Phase::DeclareBlockers);
        assert_eq!(state.extra_phases.len(), 1);
        assert_eq!(state.extra_phases[0].anchor, Phase::EndCombat);
        assert_eq!(
            state.extra_phases[0].segment,
            TurnSegment::Phase(PhaseGroup::Combat)
        );
    }

    /// CR 500.8: The extra phase IS consumed exactly when transitioning out
    /// of its anchor phase. With anchor = `EndCombat`, advancing from
    /// `EndCombat` jumps to the extra `BeginCombat` (not the natural
    /// `PostCombatMain`).
    #[test]
    fn extra_phase_consumes_when_anchor_matches_current_phase() {
        use crate::types::game_state::ExtraPhase;

        let mut state = setup();
        state.phase = Phase::EndCombat;
        state.extra_phases.push(ExtraPhase {
            anchor: Phase::EndCombat,
            segment: TurnSegment::Phase(PhaseGroup::Combat),
            attacker_restriction: None,
            attacker_restriction_source: None,
            id: ExtraPhaseId::default(),
        });

        let mut events = Vec::new();
        advance_phase(&mut state, &mut events);

        assert_eq!(state.phase, Phase::BeginCombat);
        assert!(state.extra_phases.is_empty());
    }

    /// CR 500.8 regression — Aurelia, the Warleader. Trigger fires during
    /// `DeclareAttackers`, resolver pushes `ExtraPhase { anchor: EndCombat,
    /// segment: Phase(Combat) }`. The remaining steps of the FIRST combat
    /// (DeclareBlockers, CombatDamage, EndCombat) MUST run before the
    /// extra combat begins. This pins the exact phase sequence the bug
    /// silently broke.
    #[test]
    fn cr_500_8_aurelia_extra_combat_does_not_skip_first_combat_steps() {
        use crate::types::game_state::ExtraPhase;

        let mut state = setup();
        state.phase = Phase::DeclareAttackers;
        // Simulate Aurelia's trigger resolving mid-combat.
        state.extra_phases.push(ExtraPhase {
            anchor: Phase::EndCombat,
            segment: TurnSegment::Phase(PhaseGroup::Combat),
            attacker_restriction: None,
            attacker_restriction_source: None,
            id: ExtraPhaseId::default(),
        });

        // Walk the phase machine forward and record each phase entered.
        let mut events = Vec::new();
        let mut sequence = vec![state.phase];
        for _ in 0..12 {
            advance_phase(&mut state, &mut events);
            sequence.push(state.phase);
            if matches!(state.phase, Phase::PostCombatMain) {
                break;
            }
        }

        // CR 506.1 + CR 500.8: First combat's steps (DeclareBlockers,
        // CombatDamage, EndCombat) must execute, then the extra
        // BeginCombat starts a new combat. The extra combat's full cycle
        // runs to its EndCombat, then the natural PostCombatMain.
        assert_eq!(
            sequence,
            vec![
                Phase::DeclareAttackers,
                Phase::DeclareBlockers,
                Phase::CombatDamage,
                Phase::EndCombat,
                // Extra combat begins (CR 500.8: directly after the combat phase)
                Phase::BeginCombat,
                Phase::DeclareAttackers,
                Phase::DeclareBlockers,
                Phase::CombatDamage,
                Phase::EndCombat,
                // No more extra phases — natural successor.
                Phase::PostCombatMain,
            ]
        );
        assert!(state.extra_phases.is_empty());
    }

    /// CR 500.8: an added combat phase followed by an added main phase, both
    /// anchored at EndCombat; LIFO ordering (`rposition` from the end)
    /// consumes BeginCombat (most recent push) on the FIRST EndCombat
    /// transition, then PostCombatMain on the SECOND EndCombat transition
    /// (after the extra combat finishes). CR 500.1 + CR 500.8: when the added
    /// main phase ends, the turn continues as though the natural end of combat
    /// step had just ended, so the natural postcombat main phase follows.
    #[test]
    fn cr_500_8_with_main_phase_lifo_anchor_ordering() {
        use crate::types::game_state::ExtraPhase;

        let mut state = setup();
        state.phase = Phase::DeclareAttackers;
        // Mirror `additional_phase::resolve` push order with PostCombatMain as a follow-up.
        state.extra_phases.push(ExtraPhase {
            anchor: Phase::EndCombat,
            segment: TurnSegment::Phase(PhaseGroup::PostcombatMain),
            attacker_restriction: None,
            attacker_restriction_source: None,
            id: ExtraPhaseId::default(),
        });
        state.extra_phases.push(ExtraPhase {
            anchor: Phase::EndCombat,
            segment: TurnSegment::Phase(PhaseGroup::Combat),
            attacker_restriction: None,
            attacker_restriction_source: None,
            id: ExtraPhaseId::default(),
        });

        let mut events = Vec::new();
        let mut sequence = vec![state.phase];
        for _ in 0..14 {
            advance_phase(&mut state, &mut events);
            sequence.push(state.phase);
            if matches!(state.phase, Phase::End) {
                break;
            }
        }

        assert_eq!(
            sequence,
            vec![
                Phase::DeclareAttackers,
                Phase::DeclareBlockers,
                Phase::CombatDamage,
                Phase::EndCombat,
                // First EndCombat consumes the most recent push: BeginCombat.
                Phase::BeginCombat,
                Phase::DeclareAttackers,
                Phase::DeclareBlockers,
                Phase::CombatDamage,
                Phase::EndCombat,
                // Second EndCombat consumes the remaining push: PostCombatMain.
                Phase::PostCombatMain,
                // The added main phase's unit ends: the natural postcombat main.
                Phase::PostCombatMain,
                // Natural successor — no entries left.
                Phase::End,
            ]
        );
        assert!(state.extra_phases.is_empty());
    }

    /// CR 500.8: Multiple extra combats stacked with the same anchor are
    /// consumed in LIFO order — each EndCombat transition pops one. This
    /// covers Aggravated Assault re-activation / multiple Aurelias.
    #[test]
    fn cr_500_8_multiple_extra_combats_consume_one_per_anchor_pass() {
        use crate::types::game_state::ExtraPhase;

        let mut state = setup();
        state.phase = Phase::EndCombat;
        for _ in 0..3 {
            state.extra_phases.push(ExtraPhase {
                anchor: Phase::EndCombat,
                segment: TurnSegment::Phase(PhaseGroup::Combat),
                attacker_restriction: None,
                attacker_restriction_source: None,
                id: ExtraPhaseId::default(),
            });
        }

        let mut events = Vec::new();

        // First pass: EndCombat → BeginCombat (one extra consumed).
        advance_phase(&mut state, &mut events);
        assert_eq!(state.phase, Phase::BeginCombat);
        assert_eq!(state.extra_phases.len(), 2);

        // Walk the extra combat to its own EndCombat.
        for _ in 0..4 {
            advance_phase(&mut state, &mut events);
        }
        assert_eq!(state.phase, Phase::EndCombat);

        // Second pass: another extra combat consumes.
        advance_phase(&mut state, &mut events);
        assert_eq!(state.phase, Phase::BeginCombat);
        assert_eq!(state.extra_phases.len(), 1);
    }

    /// Negative test — extra-turn / extra-step mechanics that did NOT use
    /// `extra_phases` are unaffected by the typing change. `extra_turns` is
    /// a separate LIFO stack consumed by `start_next_turn`.
    #[test]
    fn extra_turns_field_is_independent_of_extra_phases() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        enqueue_extra_turn(&mut state, PlayerId(0), PlayerId(0), &mut Vec::new());
        // No extra_phases pushed — make sure normal phase advance is unaffected.
        state.phase = Phase::Cleanup;

        let mut events = Vec::new();
        advance_phase(&mut state, &mut events);

        // Wrap from Cleanup to Untap consumes the extra turn entry — same
        // player remains active.
        assert_eq!(state.phase, Phase::Untap);
        assert_eq!(state.active_player, PlayerId(0));
        assert!(state.extra_turns.is_empty());
        // extra_phases is unchanged (still empty).
        assert!(state.extra_phases.is_empty());
    }

    /// CR 502.2 + CR 500.11: the day/night record names the turn that ended, even when the
    /// next player's turn is skipped and the boundary restarts with them as `active_player`.
    #[test]
    fn start_next_turn_records_the_completed_active_players_spells_before_a_skipped_turn() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.turns_to_skip[1] = 1;
        state.spells_cast_this_turn_by_player.insert(
            PlayerId(0),
            std::iter::once(SpellCastRecord::default()).collect(),
        );
        state.spells_cast_this_turn_by_player.insert(
            PlayerId(1),
            (0..2).map(|_| SpellCastRecord::default()).collect(),
        );

        start_next_turn(&mut state, &mut Vec::new());

        assert_eq!(
            state.active_player,
            PlayerId(0),
            "reach guard: P1's turn was skipped"
        );
        assert_eq!(
            state.turns_to_skip[1], 0,
            "reach guard: the skip was consumed"
        );
        assert!(state.spells_cast_this_turn_by_player.is_empty());
        assert_eq!(
            state.most_spells_cast_by_one_previous_active_player,
            Some(1)
        );
    }

    #[test]
    fn start_next_turn_increments_turn_and_swaps_player() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.turn_number = 1;

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);

        assert_eq!(state.turn_number, 2);
        assert_eq!(state.active_player, PlayerId(1));
        assert_eq!(state.priority_player, PlayerId(1));
    }

    /// CR 121.1 + CR 603.4: turn start snapshots each player's draws into
    /// `cards_drawn_last_turn` before zeroing this-turn (Mine Is the Only
    /// Truth's "if you drew a card last turn"). Mirrors the life-lost
    /// snapshot in the same loop.
    ///
    /// DISCRIMINATION: drop the snapshot line and the previous turn's draws
    /// are lost at the boundary, so the upkeep condition can never fire.
    #[test]
    fn start_next_turn_snapshots_draws_into_last_turn() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.turn_number = 1;
        state.players[0].cards_drawn_this_turn = 3;
        state.players[1].cards_drawn_this_turn = 0;

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);

        assert_eq!(
            state.players[0].cards_drawn_last_turn, 3,
            "previous turn's draws must survive as last-turn snapshot"
        );
        assert_eq!(
            state.players[0].cards_drawn_this_turn, 0,
            "this-turn counter must reset"
        );
        assert_eq!(
            state.players[1].cards_drawn_last_turn, 0,
            "a player who drew nothing snapshots zero"
        );
    }

    /// CR 603.4: ending a turn restarts that player's "since your last turn
    /// ended" window empty while other players' windows keep accumulating
    /// (I Bask in Your Silent Awe).
    ///
    /// DISCRIMINATION: drop the reset and a stale window survives the
    /// boundary, so the upkeep condition wrongly stays silent.
    #[test]
    fn start_next_turn_resets_only_completed_player_since_window() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.turn_number = 1;
        state.players[0].opponent_spells_cast_since_own_last_turn = 2;
        state.players[1].opponent_spells_cast_since_own_last_turn = 5;

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);

        assert_eq!(
            state.players[0].opponent_spells_cast_since_own_last_turn, 0,
            "completed player's window must restart empty"
        );
        assert_eq!(
            state.players[1].opponent_spells_cast_since_own_last_turn, 5,
            "other player's window must keep accumulating"
        );
    }

    /// T-U7c. CR 500.8 + CR 603.7b: a "that combat" trigger whose combat never
    /// began (here discarded, as CR 725.1d discards it when the turn ends early)
    /// is removed at the next turn start, and a sibling `AtNextPhase` trigger is
    /// kept.
    ///
    /// DISCRIMINATION: drop the purge in `start_next_turn` and the bound trigger
    /// survives into the next turn.
    #[test]
    fn start_next_turn_purges_triggers_bound_to_an_added_phase() {
        let mut state = setup();
        let draw = || {
            Box::new(ResolvedAbility::new(
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            ))
        };
        for condition in [
            DelayedTriggerCondition::AtBeginningOfAddedPhase {
                phase: Phase::BeginCombat,
                entry: Some(ExtraPhaseId(1)),
            },
            DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
        ] {
            state.delayed_triggers.push(DelayedTrigger::new(
                condition,
                draw(),
                PlayerId(0),
                ObjectId(100),
                true,
            ));
        }
        assert_eq!(
            state.delayed_triggers.len(),
            2,
            "reach: both triggers exist before the turn wraps"
        );

        start_next_turn(&mut state, &mut Vec::new());

        assert_eq!(
            state
                .delayed_triggers
                .iter()
                .map(|trigger| &trigger.condition)
                .collect::<Vec<_>>(),
            [&DelayedTriggerCondition::AtNextPhase { phase: Phase::End }],
            "the bound trigger is removed and the next-end-step trigger is kept"
        );
    }

    /// CR 500.7 + CR 603.7a: a trigger bound to the granted turn that just ended
    /// without reaching its step is removed when the turn ends; a trigger bound
    /// to another queued turn, and an unrelated trigger, are kept.
    ///
    /// DISCRIMINATION: drop the retirement of `current_extra_turn` in
    /// `start_next_turn` and the ended turn's trigger survives.
    #[test]
    fn start_next_turn_retires_triggers_bound_to_the_granted_turn_that_ended() {
        let mut state = setup();
        let draw = || {
            Box::new(ResolvedAbility::new(
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            ))
        };
        for condition in [
            DelayedTriggerCondition::AtBeginningOfGrantedTurn {
                phase: Phase::End,
                turn: Some(ExtraTurnId(1)),
            },
            DelayedTriggerCondition::AtBeginningOfGrantedTurn {
                phase: Phase::End,
                turn: Some(ExtraTurnId(2)),
            },
            DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
        ] {
            state.delayed_triggers.push(DelayedTrigger::new(
                condition,
                draw(),
                PlayerId(0),
                ObjectId(100),
                true,
            ));
        }
        state.current_extra_turn = Some(ExtraTurnId(1));

        start_next_turn(&mut state, &mut Vec::new());

        assert_eq!(
            state
                .delayed_triggers
                .iter()
                .map(|trigger| &trigger.condition)
                .collect::<Vec<_>>(),
            [
                &DelayedTriggerCondition::AtBeginningOfGrantedTurn {
                    phase: Phase::End,
                    turn: Some(ExtraTurnId(2)),
                },
                &DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
            ],
        );
        assert_eq!(state.current_extra_turn, None, "a natural turn follows");
    }

    #[test]
    fn start_next_turn_resets_per_turn_counters() {
        let mut state = setup();
        state.lands_played_this_turn = 1;
        state.players[0].has_drawn_this_turn = true;
        state.players[0].lands_played_this_turn = 1;
        let object_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Counter Test".to_string(),
            Zone::Battlefield,
        );
        crate::game::effects::counters::apply_counter_addition(
            &mut state,
            PlayerId(0),
            object_id,
            crate::types::counter::CounterType::Plus1Plus1,
            1,
            &mut Vec::new(),
        );
        assert_eq!(state.counter_added_this_turn.len(), 1);

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);

        assert_eq!(state.lands_played_this_turn, 0);
        assert!(!state.players[0].has_drawn_this_turn);
        assert_eq!(state.players[0].lands_played_this_turn, 0);
        assert!(state.counter_added_this_turn.is_empty());
    }

    /// U4 — CR 603.10: the battlefield-entry observation table is keyed by the
    /// `zone_changes_this_turn` index space, so the turn reset clears it with the ledger.
    #[test]
    fn start_next_turn_clears_battlefield_entry_observations() {
        let mut state = setup();
        let object_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Observed".to_string(),
            Zone::Battlefield,
        );
        let observation = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&object_id],
        );
        state.battlefield_entry_observations.insert(0, observation);
        assert!(
            !state.battlefield_entry_observations.is_empty(),
            "precondition"
        );

        start_next_turn(&mut state, &mut Vec::new());

        assert!(state.battlefield_entry_observations.is_empty());
    }

    /// CR 601.2a + CR 113.6b: Turn cleanup must clear BOTH the per-source
    /// `ExileCastPermission` once-per-turn slots AND the rolling "cards exiled
    /// with this source this turn" pool (Maralen, Fae Ascendant). Driven
    /// through `start_next_turn` rather than a manual `.clear()`, so a
    /// regression dropping either reset line in `start_next_turn` fails here
    /// instead of staying green.
    #[test]
    fn start_next_turn_resets_exile_cast_permission_tracking() {
        let mut state = setup();
        let source = ObjectId(42);
        state.exile_cast_permissions_used.insert(source);
        state
            .cards_exiled_with_source_this_turn
            .insert(source, vec![ObjectId(7)]);

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);

        assert!(
            state.exile_cast_permissions_used.is_empty(),
            "OncePerTurn exile-cast slots must reset at turn start"
        );
        assert!(
            state.cards_exiled_with_source_this_turn.is_empty(),
            "per-turn exiled-with-source pool must reset at turn start"
        );
    }

    /// CR 603.2h: "has not yet taken the indicated action that turn" — the
    /// indicated-action facts reset at turn start. Driven through
    /// `start_next_turn` so dropping the reset line fails here.
    #[test]
    fn start_next_turn_resets_trigger_indicated_actions() {
        let mut state = setup();
        let key = crate::types::ability::TriggerDefinitionRef {
            source: crate::types::identifiers::ObjectIncarnationRef::of(ObjectId(42), 0),
            occurrence: crate::types::ability::TriggerDefinitionOccurrenceRef::Printed {
                base_set: crate::types::ability::TriggerBaseSetInstanceRef::INITIAL,
                printed_index: 0,
            },
        };
        state
            .trigger_indicated_actions_this_turn
            .insert((key, PlayerId(0)));
        assert!(
            !state.trigger_indicated_actions_this_turn.is_empty(),
            "precondition"
        );

        start_next_turn(&mut state, &mut Vec::new());

        assert!(
            state.trigger_indicated_actions_this_turn.is_empty(),
            "CR 603.2h indicated actions must reset at turn start"
        );
    }

    #[test]
    fn start_next_turn_emits_turn_started_event() {
        let mut state = setup();
        let mut events = Vec::new();

        start_next_turn(&mut state, &mut events);

        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::TurnStarted { turn_number: 2, .. })));
    }

    /// V4: CR 102.1 + CR 500.1. `EndOfCurrentTurn` (the legacy behavior) clears
    /// at the very next turn start regardless of whose turn begins. Driven
    /// through the real `start_next_turn` clear seam; the reach-guard asserts the
    /// flag is live immediately before the boundary so the negative is not
    /// vacuous.
    #[test]
    fn end_of_current_turn_boundary_cleared_at_next_turn_start() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.auto_pass.insert(
            PlayerId(0),
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
            },
        );
        // Reach-guard: the session is live before the boundary.
        assert!(state.auto_pass.contains_key(&PlayerId(0)));

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events); // P1's turn begins.

        assert!(
            !state.auto_pass.contains_key(&PlayerId(0)),
            "EndOfCurrentTurn must clear at the next turn start"
        );
    }

    /// V5: CR 102.1. `MyNextTurnStart` persists through an intervening opponent
    /// turn (3-player). The sibling `EndOfCurrentTurn` on the identical fixture
    /// is gone after the same opponent turn start — proving the boundary axis
    /// actually gates the retain rather than both behaving alike.
    #[test]
    fn my_next_turn_start_survives_opponent_turn() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        state.turn_number = 1;
        state.active_player = PlayerId(0);
        state.auto_pass.insert(
            PlayerId(0),
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::MyNextTurnStart,
            },
        );

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events); // P1's turn begins.
        assert_eq!(state.active_player, PlayerId(1));

        assert_eq!(
            state.auto_pass.get(&PlayerId(0)),
            Some(&AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::MyNextTurnStart
            }),
            "MyNextTurnStart must survive an opponent's turn start"
        );

        // Sibling: EndOfCurrentTurn on the identical fixture is gone.
        let mut sibling = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        sibling.turn_number = 1;
        sibling.active_player = PlayerId(0);
        sibling.auto_pass.insert(
            PlayerId(0),
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
            },
        );
        start_next_turn(&mut sibling, &mut Vec::new());
        assert!(
            !sibling.auto_pass.contains_key(&PlayerId(0)),
            "EndOfCurrentTurn must NOT survive the opponent's turn start"
        );
    }

    /// V6: CR 102.1. `MyNextTurnStart` clears only when the session owner's own
    /// next turn begins. Survives P1's and P2's turn starts (reach-guards),
    /// clears exactly when P0 becomes active again.
    #[test]
    fn my_next_turn_start_clears_on_owner_turn() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        state.turn_number = 1;
        state.active_player = PlayerId(0);
        state.auto_pass.insert(
            PlayerId(0),
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::MyNextTurnStart,
            },
        );

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events); // → P1
        assert_eq!(state.active_player, PlayerId(1));
        assert!(
            state.auto_pass.contains_key(&PlayerId(0)),
            "survives P1's turn start"
        );

        start_next_turn(&mut state, &mut events); // → P2
        assert_eq!(state.active_player, PlayerId(2));
        assert!(
            state.auto_pass.contains_key(&PlayerId(0)),
            "survives P2's turn start"
        );

        start_next_turn(&mut state, &mut events); // → P0 (owner's next turn)
        assert_eq!(state.active_player, PlayerId(0));
        assert!(
            !state.auto_pass.contains_key(&PlayerId(0)),
            "MyNextTurnStart must clear when the owner's next turn begins"
        );
    }

    /// Mixed-map coexistence: the retain evaluates each entry independently — a
    /// turn-agnostic `UntilStackEmpty` for another player is untouched while an
    /// `EndOfCurrentTurn` session clears at the same boundary.
    #[test]
    fn start_next_turn_retains_until_stack_empty_across_boundary() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        state.turn_number = 1;
        state.active_player = PlayerId(0);
        state.auto_pass.insert(
            PlayerId(0),
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
            },
        );
        state.auto_pass.insert(
            PlayerId(1),
            AutoPassMode::UntilStackEmpty {
                initial_stack_len: 2,
                policy: StackResolutionPolicy::Committed,
            },
        );

        start_next_turn(&mut state, &mut Vec::new());

        assert!(!state.auto_pass.contains_key(&PlayerId(0)));
        assert_eq!(
            state.auto_pass.get(&PlayerId(1)),
            Some(&AutoPassMode::UntilStackEmpty {
                initial_stack_len: 2,
                policy: StackResolutionPolicy::Committed,
            }),
            "UntilStackEmpty is turn-agnostic and must survive the boundary"
        );
    }

    #[test]
    fn execute_untap_untaps_active_player_permanents() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id).unwrap().tapped = true;

        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        assert!(!state.objects[&id].tapped);
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::PermanentUntapped { object_id } if *object_id == id)));
    }

    #[test]
    fn execute_untap_applies_edge_of_malacol_untap_replacement() {
        use crate::types::card_type::CoreType;
        use crate::types::counter::CounterType;

        let mut state = setup();
        state.active_player = PlayerId(0);
        // CR 502.3 + CR 502.4: the turn-based untap happens during the untap
        // step; `ReplacementCondition::DuringUntapStep` gates on this phase.
        state.phase = Phase::Untap;

        // A tapped creature the active player controls.
        let creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&creature).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.tapped = true;
        }

        // Edge of Malacol's untap-step replacement.
        let source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Edge of Malacol".to_string(),
            Zone::Battlefield,
        );
        {
            let def = crate::parser::oracle_replacement::parse_replacement_line(
                "If a creature you control would untap during your untap step, put two +1/+1 counters on it instead.",
                "Edge of Malacol",
            )
            .expect("untap-step replacement should parse");
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.base_card_types = obj.card_types.clone();
            obj.replacement_definitions.push(def.clone());
            Arc::make_mut(&mut obj.base_replacement_definitions).push(def);
        }

        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        // The untap is replaced: the creature stays tapped, emits no untap event,
        // and gains two +1/+1 counters instead — exercising the DuringUntapStep
        // gate and the untap-step raise end to end (a broken phase check or raise
        // would untap the creature and skip the counters).
        assert!(
            state.objects[&creature].tapped,
            "untap must be replaced; the creature stays tapped"
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::PermanentUntapped { object_id } if *object_id == creature
            )),
            "no untap event is emitted when the untap is replaced"
        );
        assert_eq!(
            state.objects[&creature]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            2,
            "two +1/+1 counters are added instead of untapping"
        );
    }

    /// CR 502.3 + CR 701.26b: Blossombind — "Enchanted creature can't become
    /// untapped …" is an unconditional `ProposedEvent::Untap` PREVENTION
    /// (CR 701.26b, the broad prohibition — NOT a `CantUntap` static, which is the
    /// untap-step-only class). This drives the production untap step (`execute_untap`)
    /// and asserts the host stays tapped; the EFFECT-driven untap path is covered
    /// separately in `tap_untap.rs`. The replacement is parsed from the real
    /// Oracle text via the cross-layer split and installed on the attached Aura.
    /// Reverting the untap-prevention replacement (or its split routing) makes the
    /// untap-step `replace_event` return `Execute`, the creature untaps, and this
    /// assertion fails — so the test discriminates the change.
    #[test]
    fn execute_untap_honors_blossombind_cant_become_untapped() {
        use crate::game::effects::attach::attach_to;
        use crate::types::card_type::CoreType;
        use crate::types::replacements::ReplacementEvent;

        let mut state = setup();
        state.active_player = PlayerId(0);

        let host = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bound Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&host).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.tapped = true;
        }

        let aura = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Blossombind".to_string(),
            Zone::Battlefield,
        );
        {
            // Parse the real compound line; pull the Untap-prevention replacement
            // out of the cross-layer split and install it on the Aura. (The
            // AddCounter-prevention conjunct is irrelevant to untap; the full split
            // is exercised by the parser-layer test.)
            let parsed = crate::parser::parse_oracle_text(
                "Enchant creature\nEnchanted creature can't become untapped and can't have counters put on it.",
                "Blossombind",
                &[],
                &["Enchantment".to_string()],
                &["Aura".to_string()],
            );
            assert!(
                parsed
                    .replacements
                    .iter()
                    .any(|def| def.event == ReplacementEvent::Untap),
                "Blossombind's untap prohibition must parse to an Untap-prevention replacement"
            );
            let obj = state.objects.get_mut(&aura).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.card_types.subtypes.push("Aura".to_string());
            obj.base_card_types = obj.card_types.clone();
            obj.replacement_definitions = parsed.replacements.into();
        }
        attach_to(&mut state, aura, host);

        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        assert!(
            state.objects[&host].tapped,
            "Blossombind's enchanted creature must stay tapped at the untap step"
        );
        assert!(
            !events.iter().any(|event| {
                matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == host)
            }),
            "skipped untap must not emit PermanentUntapped"
        );
    }

    /// CR 502.3 + CR 701.26b: Frozen in Ice (issue #5801) — "Enchanted
    /// creature loses all abilities and can't become untapped." must drive
    /// the production untap step exactly like Blossombind's bare untap
    /// prohibition: the loses-all-abilities clause is a same-turn drawback,
    /// not an exception to the untap lock, since the aura's own text (not a
    /// granted ability) is what installs the replacement. Parses the real
    /// compound line, pulls the Untap-prevention replacement out of the
    /// cross-layer split, and installs it on the attached Aura — mirroring
    /// `execute_untap_honors_blossombind_cant_become_untapped`. Reverting
    /// `try_split_and_cant_become_untapped` (or its dispatch wiring) makes the
    /// untap-step `replace_event` return `Execute`, the creature untaps, and
    /// this assertion fails.
    #[test]
    fn execute_untap_honors_frozen_in_ice_cant_become_untapped() {
        use crate::game::effects::attach::attach_to;
        use crate::types::card_type::CoreType;
        use crate::types::replacements::ReplacementEvent;

        let mut state = setup();
        state.active_player = PlayerId(0);

        let host = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Locked Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&host).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.tapped = true;
        }

        let aura = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Frozen in Ice".to_string(),
            Zone::Battlefield,
        );
        {
            let parsed = crate::parser::parse_oracle_text(
                "Enchant creature\nWhen this Aura enters, tap enchanted creature.\nEnchanted creature loses all abilities and can't become untapped.",
                "Frozen in Ice",
                &[],
                &["Enchantment".to_string()],
                &["Aura".to_string()],
            );
            assert!(
                parsed
                    .replacements
                    .iter()
                    .any(|def| def.event == ReplacementEvent::Untap),
                "Frozen in Ice's untap prohibition must parse to an Untap-prevention replacement"
            );
            let obj = state.objects.get_mut(&aura).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.card_types.subtypes.push("Aura".to_string());
            obj.base_card_types = obj.card_types.clone();
            obj.replacement_definitions = parsed.replacements.into();
        }
        attach_to(&mut state, aura, host);

        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        assert!(
            state.objects[&host].tapped,
            "Frozen in Ice's enchanted creature must stay tapped at the untap step"
        );
        assert!(
            !events.iter().any(|event| {
                matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == host)
            }),
            "skipped untap must not emit PermanentUntapped"
        );
    }

    #[test]
    fn execute_untap_honors_attached_subject_cant_untap_from_parser() {
        use crate::game::effects::attach::attach_to;
        use crate::types::card_type::CoreType;

        let mut state = setup();
        state.active_player = PlayerId(0);

        let host = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Locked Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&host).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.tapped = true;
        }

        let aura = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Flood the Engine".to_string(),
            Zone::Battlefield,
        );
        {
            let defs = crate::parser::oracle_static::parse_static_line_multi(
                "Enchanted permanent loses all abilities and doesn't untap during its controller's untap step.",
            );
            let obj = state.objects.get_mut(&aura).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.card_types.subtypes.push("Aura".to_string());
            obj.base_card_types = obj.card_types.clone();
            for def in defs.iter().cloned() {
                obj.static_definitions.push(def);
            }
            Arc::make_mut(&mut obj.base_static_definitions).extend(defs);
        }
        attach_to(&mut state, aura, host);

        let mut events = Vec::new();
        // CR 604.1: a functioning CantUntap static IS present, so the hoisted
        // existence gate is true and the per-permanent `check_static_ability`
        // scan MUST still run — proving the gate does not suppress real scans on
        // the gate=true path.
        crate::game::perf_counters::reset();
        execute_untap(&mut state, &mut events);
        let scans = crate::game::perf_counters::snapshot().static_full_scans;

        assert!(
            state.objects[&host].tapped,
            "attached CantUntap static must keep the enchanted permanent tapped"
        );
        assert!(
            !events.iter().any(|event| {
                matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == host)
            }),
            "skipped untap must not emit PermanentUntapped"
        );
        assert!(
            scans > 0,
            "gate=true path must still run the real per-permanent CantUntap scan"
        );
    }

    fn install_may_choose_not_to_untap_static(state: &mut GameState, source_id: ObjectId) {
        use crate::types::ability::StaticDefinition;
        let def = StaticDefinition::new(StaticMode::MayChooseNotToUntap);
        let obj = state.objects.get_mut(&source_id).unwrap();
        obj.static_definitions.push(def.clone());
        Arc::make_mut(&mut obj.base_static_definitions).push(def);
    }

    /// CR 502.3: Install a Smoke-class "can't untap more than one creature"
    /// max-untap cap on `source_id`.
    fn install_max_untap_one_creature_static(state: &mut GameState, source_id: ObjectId) {
        use crate::types::ability::{StaticDefinition, TargetFilter, TypedFilter};
        let def = StaticDefinition::new(StaticMode::MaxUntapPerType {
            filter: TargetFilter::Typed(TypedFilter::creature()),
            max: 1,
        });
        let obj = state.objects.get_mut(&source_id).unwrap();
        obj.static_definitions.push(def.clone());
        Arc::make_mut(&mut obj.base_static_definitions).push(def);
    }

    /// CR 502.3 + CR 611.3a: Install a real-parsed Winter-Orb-shaped conditional
    /// max-untap cap on `source_id`, with the given tapped state. Sourced from the
    /// real parser output on Winter Orb's verbatim Oracle text so the test drives
    /// the actual dispatch fix (not a hand-built `StaticDefinition`).
    fn install_conditional_max_untap_static(
        state: &mut GameState,
        source_id: ObjectId,
        tapped: bool,
    ) {
        use crate::types::card_type::CoreType;
        let defs = crate::parser::oracle_static::parse_static_line_multi(
            "As long as this artifact is untapped, players can't untap more than one land during their untap steps.",
        );
        let obj = state.objects.get_mut(&source_id).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.base_card_types = obj.card_types.clone();
        obj.tapped = tapped;
        for def in &defs {
            obj.static_definitions.push(def.clone());
        }
        Arc::make_mut(&mut obj.base_static_definitions).extend(defs);
    }

    fn create_tapped_creature(state: &mut GameState, card_id: u64, name: &str) -> ObjectId {
        use crate::types::card_type::CoreType;
        let id = create_object(
            state,
            CardId(card_id),
            PlayerId(0),
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.tapped = true;
        id
    }

    /// CR 502.3 + CR 604.1: GAP-1 guard. The every-turn untap of K tapped
    /// active-player permanents on a restriction-free board must NOT perform any
    /// whole-battlefield `check_static_ability` scan — the hoisted CantUntap
    /// existence gate is false, so the per-permanent scan is skipped. Reverting
    /// the gate restores O(K) scans, failing the `== 0` assertion. Drives the
    /// production `execute_untap`, not the prompt helper.
    #[test]
    fn execute_untap_no_static_scan_on_vanilla_board() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        let ids: Vec<ObjectId> = (0..8)
            .map(|i| create_tapped_creature(&mut state, 100 + i, &format!("Bear {i}")))
            .collect();

        // Flush makes the `StaticModePresence` index PRECISE (CantUntap absent). In
        // production the index is always flushed before the untap step; the pre-flush
        // `all_present` default would conservatively fall through to the O(N) scan.
        crate::game::layers::evaluate_layers(&mut state);
        crate::game::perf_counters::reset();
        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);
        let scans = crate::game::perf_counters::snapshot().static_full_scans;

        for id in &ids {
            assert!(!state.objects[id].tapped, "vanilla permanent must untap");
        }
        assert_eq!(
            scans, 0,
            "no static-ability whole-board scan on a vanilla untap"
        );
    }

    /// CR 502.3 + CR 604.1: with a `MaxUntapPerType` cap present but no
    /// functioning CantUntap static, `max_untap_subset_prompt` reaches
    /// `untap_excluded_ids`, whose per-permanent CantUntap scan is gated off by
    /// the hoisted existence flag — so building the over-cap group costs zero
    /// whole-board scans even though it does NOT bail early.
    #[test]
    fn max_untap_subset_prompt_no_cant_untap_scan_with_cap() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        let smoke = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Smoke".to_string(),
            Zone::Battlefield,
        );
        install_max_untap_one_creature_static(&mut state, smoke);
        create_tapped_creature(&mut state, 2, "Bear A");
        create_tapped_creature(&mut state, 3, "Bear B");

        // Flush makes the `StaticModePresence` index PRECISE (CantUntap absent, only the
        // MaxUntapPerType cap present). Production reaches this path with a flushed index;
        // the pre-flush `all_present` default would conservatively fall through.
        crate::game::layers::evaluate_layers(&mut state);
        crate::game::perf_counters::reset();
        let prompt = max_untap_subset_prompt(&state, PlayerId(0), &HashSet::new());
        let scans = crate::game::perf_counters::snapshot().static_full_scans;

        assert!(
            prompt.is_some(),
            "two tapped creatures exceed the cap of one"
        );
        assert_eq!(
            scans, 0,
            "no CantUntap whole-board scan when no such static exists"
        );
    }

    /// CR 502.3: with no `MaxUntapPerType` cap in play, `max_untap_subset_prompt`
    /// bails before the `untap_excluded_ids` CantUntap scan — proving the
    /// early-return short-circuit. Reverting the bail makes the scan run over the
    /// tapped board, raising `static_full_scans` above zero.
    #[test]
    fn max_untap_subset_prompt_bails_without_cap_no_scan() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        for i in 0..8 {
            create_tapped_creature(&mut state, 200 + i, &format!("Bear {i}"));
        }

        crate::game::perf_counters::reset();
        let prompt = max_untap_subset_prompt(&state, PlayerId(0), &HashSet::new());
        let scans = crate::game::perf_counters::snapshot().static_full_scans;

        assert!(prompt.is_none(), "no cap means nothing to prompt");
        assert_eq!(scans, 0, "bail short-circuits before any whole-board scan");
    }

    /// CR 502.3 + CR 611.3a: Winter Orb's cap is gated on the artifact's OWN
    /// tapped state. Drives the fix through the real `active_static_definitions`
    /// condition gate (not just `parse_static_line`) — while Winter Orb is
    /// TAPPED the cap must be inactive (both lands untap); while UNTAPPED the cap
    /// of one land must force the bounded subset-selection prompt over two tapped
    /// lands. Discriminating: before this fix Winter Orb parsed to a no-op
    /// Continuous, so `max_untap_restrictions` would never contain this cap at all,
    /// regardless of tapped state.
    #[test]
    fn winter_orb_max_untap_cap_gated_by_own_tapped_state() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let winter_orb = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Winter Orb".to_string(),
            Zone::Battlefield,
        );
        install_conditional_max_untap_static(&mut state, winter_orb, true);

        let land_a = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Land A".to_string(),
            Zone::Battlefield,
        );
        let land_b = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Land B".to_string(),
            Zone::Battlefield,
        );
        for land in [land_a, land_b] {
            let obj = state.objects.get_mut(&land).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Land);
            obj.base_card_types = obj.card_types.clone();
            obj.tapped = true;
        }

        crate::game::layers::evaluate_layers(&mut state);
        assert!(
            max_untap_restrictions(&state).is_empty(),
            "cap must be inactive while Winter Orb is tapped"
        );
        assert!(
            max_untap_subset_prompt(&state, PlayerId(0), &HashSet::new()).is_none(),
            "no cap => no subset prompt while tapped"
        );

        state.objects.get_mut(&winter_orb).unwrap().tapped = false;
        crate::game::layers::evaluate_layers(&mut state);
        let restrictions = max_untap_restrictions(&state);
        assert_eq!(
            restrictions.len(),
            1,
            "cap must be active while Winter Orb is untapped"
        );
        assert_eq!(
            restrictions[0].1, 1,
            "Winter Orb caps untapping at one land"
        );

        let (mut group, max) = max_untap_subset_prompt(&state, PlayerId(0), &HashSet::new())
            .expect("two tapped lands exceed the cap of one while Winter Orb is untapped");
        assert_eq!(max, 1);
        group.sort_by_key(|id| id.0);
        let mut expected = vec![land_a, land_b];
        expected.sort_by_key(|id| id.0);
        assert_eq!(
            group, expected,
            "both tapped lands are offered for the bounded selection"
        );
    }

    /// CR 502.3 + CR 611.3a: Multi-authority proof — the tapped-state gate binds
    /// to EACH Winter Orb's own source_id, not a shared flag. One tapped, one
    /// untapped: only the untapped one's cap contributes to `max_untap_restrictions`.
    #[test]
    fn two_winter_orbs_gate_independently_on_own_tapped_state() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let tapped_orb = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Winter Orb A".to_string(),
            Zone::Battlefield,
        );
        install_conditional_max_untap_static(&mut state, tapped_orb, true);
        let untapped_orb = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Winter Orb B".to_string(),
            Zone::Battlefield,
        );
        install_conditional_max_untap_static(&mut state, untapped_orb, false);

        crate::game::layers::evaluate_layers(&mut state);
        let restrictions = max_untap_restrictions(&state);
        assert_eq!(
            restrictions.len(),
            1,
            "only the untapped Winter Orb's cap must be active, got {restrictions:?}"
        );
    }

    /// CR 502.3: With a Smoke-class cap of one creature and two tapped
    /// creatures, the untap step does NOT silently clamp — it raises the
    /// `ChooseUntapSubset` prompt so the active player determines which one
    /// untaps. This is the architectural fix: the cap is a required bounded
    /// selection, not deterministic excess-skipping.
    #[test]
    fn max_untap_cap_raises_subset_prompt_over_cap() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let smoke = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Smoke".to_string(),
            Zone::Battlefield,
        );
        install_max_untap_one_creature_static(&mut state, smoke);

        let creature_a = create_tapped_creature(&mut state, 2, "Bear A");
        let creature_b = create_tapped_creature(&mut state, 3, "Bear B");

        let prompt = begin_untap_step(&mut state, &mut Vec::new());
        let UntapCompletion::Determination(prompt) = prompt else {
            panic!("expected ChooseUntapSubset prompt, got {prompt:?}");
        };
        match *prompt {
            WaitingFor::ChooseUntapSubset {
                player, group, max, ..
            } => {
                assert_eq!(player, PlayerId(0));
                assert_eq!(max, 1);
                let mut g = group;
                g.sort_by_key(|id| id.0);
                let mut expected = vec![creature_a, creature_b];
                expected.sort_by_key(|id| id.0);
                assert_eq!(g, expected, "both over-cap creatures are offered");
            }
            other => panic!("expected ChooseUntapSubset prompt, got {other:?}"),
        }
        // Nothing untapped yet — the player must choose first (no auto-clamp).
        assert!(state.objects[&creature_a].tapped);
        assert!(state.objects[&creature_b].tapped);
    }

    /// CR 502.3: The active player's explicit subset selection is honored — the
    /// chosen creature untaps, the unchosen one stays tapped, with no reliance
    /// on iteration order. Exercises the full bridge: declines + subset choice.
    #[test]
    fn max_untap_subset_selection_untaps_chosen_only() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let smoke = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Smoke".to_string(),
            Zone::Battlefield,
        );
        install_max_untap_one_creature_static(&mut state, smoke);

        let creature_a = create_tapped_creature(&mut state, 2, "Bear A");
        let creature_b = create_tapped_creature(&mut state, 3, "Bear B");

        // Player chooses to untap creature_b (the non-first member).
        let mut chosen = HashSet::new();
        chosen.insert(creature_b);
        // Simulate the engine handler's complement fold: everything in the group
        // not chosen stays tapped.
        let mut skipped = HashSet::new();
        for id in [creature_a, creature_b] {
            if !chosen.contains(&id) {
                skipped.insert(id);
            }
        }
        let resumed = resume_untap_step(&mut state, &mut Vec::new(), skipped);
        assert!(
            matches!(resumed, UntapCompletion::Advanced),
            "after the subset is resolved, untap executes and no further prompt is raised"
        );

        assert!(
            !state.objects[&creature_b].tapped,
            "the chosen creature untaps"
        );
        assert!(
            state.objects[&creature_a].tapped,
            "the unchosen creature stays tapped — explicit selection, not order"
        );
    }

    /// CR 502.3 SAFETY NET: A direct caller that reaches
    /// `execute_untap_with_choices` without resolving the subset prompt still
    /// has the cap enforced (deterministic clamp), so the engine never
    /// over-untaps past the CR 502.3 limit.
    #[test]
    fn max_untap_cap_clamp_safety_net_holds() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let smoke = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Smoke".to_string(),
            Zone::Battlefield,
        );
        install_max_untap_one_creature_static(&mut state, smoke);

        let creature_a = create_tapped_creature(&mut state, 2, "Bear A");
        let creature_b = create_tapped_creature(&mut state, 3, "Bear B");

        execute_untap(&mut state, &mut Vec::new());

        let untapped = [creature_a, creature_b]
            .iter()
            .filter(|id| !state.objects[id].tapped)
            .count();
        assert_eq!(
            untapped, 1,
            "the clamp keeps the cap enforced even on the direct untap path"
        );
    }

    /// CR 502.3: The player determines which permanents untap. A decline of the
    /// first creature must leave the SECOND creature untapped (the cap honors
    /// the player's choice rather than a fixed order).
    #[test]
    fn max_untap_cap_honors_player_decline_choice() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let smoke = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Smoke".to_string(),
            Zone::Battlefield,
        );
        install_max_untap_one_creature_static(&mut state, smoke);

        let creature_a = create_tapped_creature(&mut state, 2, "Bear A");
        let creature_b = create_tapped_creature(&mut state, 3, "Bear B");

        // Player declines creature_a, so creature_b is the one that untaps.
        let mut choices = HashSet::new();
        choices.insert(creature_a);
        execute_untap_with_choices(&mut state, &mut Vec::new(), &choices);

        assert!(
            state.objects[&creature_a].tapped,
            "declined creature stays tapped"
        );
        assert!(
            !state.objects[&creature_b].tapped,
            "the non-declined creature untaps under the cap"
        );
    }

    /// CR 502.3: The cap is type-scoped — a tapped artifact untaps freely while
    /// the creature cap applies only to creatures. Proves the filter is honored.
    #[test]
    fn max_untap_cap_does_not_restrict_other_types() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let smoke = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Smoke".to_string(),
            Zone::Battlefield,
        );
        install_max_untap_one_creature_static(&mut state, smoke);

        let creature_a = create_tapped_creature(&mut state, 2, "Bear A");
        let creature_b = create_tapped_creature(&mut state, 3, "Bear B");

        let artifact = {
            use crate::types::card_type::CoreType;
            let id = create_object(
                &mut state,
                CardId(4),
                PlayerId(0),
                "Mox".to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.tapped = true;
            id
        };

        execute_untap(&mut state, &mut Vec::new());

        assert!(
            !state.objects[&artifact].tapped,
            "artifact untaps freely under a creature-only cap"
        );
        let untapped_creatures = [creature_a, creature_b]
            .iter()
            .filter(|id| !state.objects[id].tapped)
            .count();
        assert_eq!(untapped_creatures, 1, "creature cap still applies");
    }

    /// CR 502.3: When a group is over the cap, `max_untap_subset_prompt` offers
    /// every eligible member so the active player determines which untap. The
    /// per-permanent optional-decline prompt (`untap_choice_candidates`) is a
    /// SEPARATE concern and must NOT include the cap group (no
    /// `MayChooseNotToUntap` static is present here).
    #[test]
    fn max_untap_subset_prompt_offers_over_cap_group() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let smoke = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Smoke".to_string(),
            Zone::Battlefield,
        );
        install_max_untap_one_creature_static(&mut state, smoke);

        let creature_a = create_tapped_creature(&mut state, 2, "Bear A");
        let creature_b = create_tapped_creature(&mut state, 3, "Bear B");

        // The decline prompt is empty — these creatures have no
        // MayChooseNotToUntap static; the cap is a distinct selection.
        assert!(
            untap_choice_candidates(&state, PlayerId(0)).is_empty(),
            "cap group must not leak into the optional-decline prompt"
        );

        let (mut group, max) =
            max_untap_subset_prompt(&state, PlayerId(0), &HashSet::new()).expect("over-cap prompt");
        assert_eq!(max, 1);
        group.sort_by_key(|id| id.0);
        let mut expected = vec![creature_a, creature_b];
        expected.sort_by_key(|id| id.0);
        assert_eq!(group, expected);
    }

    /// CR 502.3: A group at or under the cap produces no max-untap prompt.
    #[test]
    fn max_untap_subset_prompt_empty_when_under_cap() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let smoke = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Smoke".to_string(),
            Zone::Battlefield,
        );
        install_max_untap_one_creature_static(&mut state, smoke);

        create_tapped_creature(&mut state, 2, "Bear A");

        assert!(max_untap_subset_prompt(&state, PlayerId(0), &HashSet::new()).is_none());
        assert!(untap_choice_candidates(&state, PlayerId(0)).is_empty());
    }

    /// CR 502.3: Declines reduce the eligible group before the cap check. If the
    /// player has already declined enough that the remaining eligible group is
    /// at or under the cap, no subset prompt is raised.
    #[test]
    fn max_untap_subset_prompt_respects_declines() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let smoke = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Smoke".to_string(),
            Zone::Battlefield,
        );
        install_max_untap_one_creature_static(&mut state, smoke);

        let creature_a = create_tapped_creature(&mut state, 2, "Bear A");
        let _creature_b = create_tapped_creature(&mut state, 3, "Bear B");

        // Declining one of the two leaves a single eligible creature — at the
        // cap, so no required selection remains.
        let mut declined = HashSet::new();
        declined.insert(creature_a);
        assert!(max_untap_subset_prompt(&state, PlayerId(0), &declined).is_none());
    }

    /// CR 502.3: a max-untap cap ("can't untap more than one creature") bounds
    /// the untap count from ABOVE only — choosing ZERO is legal. When the active
    /// player resolves the `ChooseUntapSubset` prompt with an empty selection,
    /// every member of the over-cap group folds into the skipped set, the whole
    /// group stays tapped, and the untap step advances cleanly with no residual
    /// prompt. This is the engine-side guarantee behind the frontend allowing an
    /// empty `SelectCards { cards: [] }` confirmation.
    #[test]
    fn max_untap_empty_subset_leaves_whole_group_tapped() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let smoke = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Smoke".to_string(),
            Zone::Battlefield,
        );
        install_max_untap_one_creature_static(&mut state, smoke);

        let creature_a = create_tapped_creature(&mut state, 2, "Bear A");
        let creature_b = create_tapped_creature(&mut state, 3, "Bear B");

        // Empty selection: the engine's SelectCards handler folds the entire
        // prompted group into the skipped set (chosen.len() == 0 <= max). Mirror
        // that fold here — nothing was chosen, so both group members stay tapped.
        let mut skipped = HashSet::new();
        skipped.insert(creature_a);
        skipped.insert(creature_b);
        let resumed = resume_untap_step(&mut state, &mut Vec::new(), skipped);
        assert!(
            matches!(resumed, UntapCompletion::Advanced),
            "an empty untap subset resolves the step — no further prompt is raised"
        );

        assert!(
            state.objects[&creature_a].tapped,
            "choosing zero leaves the first group member tapped"
        );
        assert!(
            state.objects[&creature_b].tapped,
            "choosing zero leaves the second group member tapped"
        );
    }

    /// CR 502.3 + CR 611.1: a filter-scoped transient `CantUntap` (a spell/effect
    /// that installs "creatures don't untap …" by typed/filter target rather than
    /// a single `SpecificObject`) removes every affected permanent from the
    /// max-untap cap group AND the cap math. Here a creature-wide transient
    /// CantUntap makes BOTH tapped creatures ineligible, so the eligible group
    /// drops to zero — under the cap — and no `ChooseUntapSubset` prompt is
    /// raised. Proves the cap prompt no longer offers a permanent that cannot
    /// legally untap. Builds for the class (any filter-scoped transient
    /// CantUntap), not a single card.
    #[test]
    fn max_untap_prompt_excludes_filter_scoped_transient_cant_untap() {
        use crate::types::ability::{ContinuousModification, Duration, TargetFilter, TypedFilter};

        let mut state = setup();
        state.active_player = PlayerId(0);

        let smoke = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Smoke".to_string(),
            Zone::Battlefield,
        );
        install_max_untap_one_creature_static(&mut state, smoke);

        let creature_a = create_tapped_creature(&mut state, 2, "Bear A");
        let creature_b = create_tapped_creature(&mut state, 3, "Bear B");

        // Without the transient effect, the over-cap group offers both creatures.
        let (group, _max) = max_untap_subset_prompt(&state, PlayerId(0), &HashSet::new())
            .expect("two over a cap of one must prompt before the transient effect");
        assert_eq!(group.len(), 2);

        // Install a filter-scoped transient CantUntap on ALL creatures (a typed
        // filter target, not SpecificObject). Source is the smoke permanent.
        let source = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Frost Lattice".to_string(),
            Zone::Battlefield,
        );
        state.add_transient_continuous_effect(
            source,
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::Typed(TypedFilter::creature()),
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::CantUntap,
            }],
            None,
        );

        // Both creatures are now ineligible to untap, so the eligible group is
        // empty — at/under the cap — and no subset prompt is raised.
        assert!(
            max_untap_subset_prompt(&state, PlayerId(0), &HashSet::new()).is_none(),
            "filter-scoped transient CantUntap removes affected permanents from the cap group"
        );
        assert!(
            untap_excluded_ids(&state, PlayerId(0))
                .is_superset(&[creature_a, creature_b].into_iter().collect()),
            "both creatures are excluded by the filter-scoped transient CantUntap"
        );

        // And the real untap step keeps both tapped (cap prompt and untap agree).
        execute_untap(&mut state, &mut Vec::new());
        assert!(state.objects[&creature_a].tapped);
        assert!(state.objects[&creature_b].tapped);
    }

    #[test]
    fn untap_choice_candidates_include_tapped_permanents_with_may_not_untap() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let shackles = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Vedalken Shackles".to_string(),
            Zone::Battlefield,
        );
        install_may_choose_not_to_untap_static(&mut state, shackles);
        state.objects.get_mut(&shackles).unwrap().tapped = true;

        let untapped_static = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Untapped Shackles".to_string(),
            Zone::Battlefield,
        );
        install_may_choose_not_to_untap_static(&mut state, untapped_static);

        let normal_tapped = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&normal_tapped).unwrap().tapped = true;

        assert_eq!(untap_choice_candidates(&state, PlayerId(0)), vec![shackles]);
    }

    /// CR 502.1 + CR 502.3 + CR 702.26a: a standing determination is a
    /// continuation, so re-entering it cannot perform phasing again.
    #[test]
    fn untap_determination_reentry_does_not_repeat_turn_based_actions() {
        let mut state = setup();
        state.phase = Phase::Untap;
        let whisperer = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Hedge Whisperer".to_string(),
            Zone::Battlefield,
        );
        install_may_choose_not_to_untap_static(&mut state, whisperer);
        state.objects.get_mut(&whisperer).unwrap().tapped = true;
        let phaser = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Phasing observer".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&phaser).unwrap();
            obj.keywords.push(crate::types::keywords::Keyword::Phasing);
            obj.base_keywords
                .push(crate::types::keywords::Keyword::Phasing);
        }
        let mut events = Vec::new();
        let first = auto_advance(&mut state, &mut events);
        assert!(
            matches!(&first, WaitingFor::UntapChoice { candidates, .. } if candidates == &vec![whisperer])
        );
        assert_eq!(state.phase, Phase::Untap);
        state.waiting_for = first.clone();
        let second = auto_advance(&mut state, &mut events);
        assert_eq!(first, second);
        assert!(state.objects[&phaser].is_phased_out());
        assert_eq!(events.iter().filter(|e| matches!(e, GameEvent::PermanentPhasedOut { object_id, .. } if *object_id == phaser)).count(), 1);
        assert!(!events.iter().any(
            |e| matches!(e, GameEvent::PermanentPhasedIn { object_id } if *object_id == phaser)
        ));

        // A priority state is not a standing determination: beginning again runs the actions.
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let third = auto_advance(&mut state, &mut events);
        assert_eq!(third, first);
        assert!(state.objects[&phaser].is_phased_in());
        assert_eq!(events.iter().filter(|e| matches!(e, GameEvent::PermanentPhasedIn { object_id } if *object_id == phaser)).count(), 1);
    }

    /// CR 502.4 + CR 614.10a + CR 500.11: the first priority boundary consumes the held batch
    /// even when upkeep was skipped. A beginning-of-draw-step observer makes the shared-batch
    /// requirement visible instead of accepting a later separate drain. Unit harness: the
    /// synthetic observer isolates two batch origins on one source. The printed board (Eon Hub
    /// skipping the upkeep, Ghostly Pilferer's untap trigger, Sheoldred, the Apocalypse's draw
    /// trigger) is `skipped_upkeep_untap_and_draw_triggers_share_one_order_prompt`.
    #[test]
    fn untap_held_batch_joins_draw_triggers_when_upkeep_is_skipped() {
        let mut state = setup();
        state.phase = Phase::Untap;
        state.turn_number = 2;
        state.steps_to_skip[0].insert(Phase::Upkeep, 1);
        create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Draw card".to_string(),
            Zone::Library,
        );
        let observer = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Untap and draw observer".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&observer).unwrap();
            obj.tapped = true;
            let gain = AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                    player: TargetFilter::Controller,
                },
            );
            obj.push_printed_trigger(
                TriggerDefinition::new(TriggerMode::Untaps)
                    .valid_card(TargetFilter::SelfRef)
                    .execute(gain.clone()),
            );
            obj.push_printed_trigger(
                TriggerDefinition::new(TriggerMode::Phase)
                    .phase(Phase::Draw)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::GainLife {
                            amount: QuantityExpr::Fixed { value: 2 },
                            player: TargetFilter::Controller,
                        },
                    )),
            );
        }
        let mut events = Vec::new();
        let waiting = auto_advance(&mut state, &mut events);
        assert_eq!(state.phase, Phase::Draw);
        assert!(!state.steps_to_skip[0].contains_key(&Phase::Upkeep));
        assert!(!state.objects[&observer].tapped);
        assert!(
            matches!(&waiting, WaitingFor::OrderTriggers { triggers, .. } if triggers.len() == 2)
        );
        state.waiting_for = waiting;
        apply(
            &mut state,
            PlayerId(0),
            GameAction::OrderTriggers { order: vec![0, 1] },
        )
        .expect("order at draw boundary");
        assert_eq!(state.phase, Phase::Draw);
        assert_eq!(
            state
                .stack
                .iter()
                .filter(|entry| entry.source_id == observer)
                .count(),
            2
        );
        assert!(state.deferred_triggers.is_empty());
    }

    /// CR 500.6 + CR 117.5 + CR 603.3: the Horde's post-combat activation beat returns
    /// before the postcombat main phase's beginning triggers are placed; they are queued
    /// behind it with the boundary's origin, not dropped. R1h uses charter decision 2.6's
    /// explicit allowance for a Horde post-combat unit row. The Arcane Encyclopedia probe
    /// failed because its mana cost was unpayable; it does not establish that public-action
    /// boards cannot reach this beat. Printed analogue of the observer: Belbe, Corrupted Observer ("At the beginning
    /// of each postcombat main phase, …"). Horde Magic is not a CR variant; the Horde wave
    /// reveal is `horde_reveal_keeps_the_first_main_trigger`.
    #[test]
    fn horde_post_combat_activation_parks_the_postcombat_main_triggers() {
        use crate::types::ability::AbilityCost;
        use crate::types::format::{ChallengeDeck, FormatConfig, HordePostCombatActivation};
        let mut ruleset = ChallengeDeck::CybermanHorde.default_ruleset();
        ruleset.post_combat_activation = HordePostCombatActivation::OncePerPermanent;
        let mut state = GameState::new(FormatConfig::horde(ruleset), 2, 42);
        let horde = crate::game::horde::horde_seat(&state).expect("horde seat");
        state.phase = Phase::PostCombatMain;
        state.active_player = horde;
        let bot_card = CardId(state.next_object_id);
        let bot = create_object(
            &mut state,
            bot_card,
            horde,
            "Ability Bot".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&bot).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.summoning_sick = false;
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(AbilityKind::Activated, Effect::Proliferate)
                    .cost(AbilityCost::Tap),
            );
        }
        let observer_card = CardId(state.next_object_id);
        let observer = create_object(
            &mut state,
            observer_card,
            horde,
            "Postcombat observer".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&observer)
            .unwrap()
            .push_printed_trigger(
                TriggerDefinition::new(TriggerMode::Phase)
                    .phase(Phase::PostCombatMain)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::GainLife {
                            amount: QuantityExpr::Fixed { value: 1 },
                            player: TargetFilter::Controller,
                        },
                    )),
            );
        let mut events = Vec::new();
        crate::game::horde::begin_post_combat_activation(&mut state, &mut events);
        let waiting = auto_advance(&mut state, &mut events);
        assert!(!matches!(waiting, WaitingFor::GameOver { .. }));
        assert!(
            state.objects[&bot].tapped,
            "reach: the beat activated the bot"
        );
        // The observer has no activated ability; it is still queued for the beat.
        assert_eq!(state.horde_postcombat_activation_queue, vec![observer]);
        assert_eq!(
            state.stack.len(),
            1,
            "the activated ability alone is on the stack"
        );
        assert_eq!(state.deferred_triggers.len(), 1);
        let parked = &state.deferred_triggers[0];
        assert_eq!(parked.pending.source_id, observer);
        assert_eq!(
            parked.batch_origin,
            crate::game::triggers::DeferredTriggerBatchOrigin::PriorityBoundary
        );
    }

    /// CR 104.1 + CR 704.3: when the upkeep's state-based check ends the game, the step's
    /// beginning triggers are not queued behind the `GameOver` wait. Unit harness: a
    /// public-action game also retires queued triggers at the action boundary
    /// (`elimination::retire_finished_game_resolution`), so only the turn interpreter's own
    /// state shows that the park queued nothing.
    #[test]
    fn upkeep_game_over_parks_no_step_triggers() {
        let mut state = setup();
        state.phase = Phase::Untap;
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        state.players[1].life = 0;
        create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Draw card".to_string(),
            Zone::Library,
        );
        let observer = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Upkeep observer".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&observer)
            .unwrap()
            .push_printed_trigger(
                TriggerDefinition::new(TriggerMode::Phase)
                    .phase(Phase::Upkeep)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::GainLife {
                            amount: QuantityExpr::Fixed { value: 1 },
                            player: TargetFilter::Controller,
                        },
                    )),
            );
        let mut events = Vec::new();
        let waiting = auto_advance(&mut state, &mut events);
        assert!(matches!(waiting, WaitingFor::GameOver { .. }));
        assert_eq!(
            state.phase,
            Phase::Upkeep,
            "reach: the game ended at the upkeep"
        );
        assert!(state.stack.is_empty());
        assert!(state.deferred_triggers.is_empty());
    }

    #[test]
    fn execute_untap_with_choices_leaves_chosen_permanent_tapped() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let shackles = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Vedalken Shackles".to_string(),
            Zone::Battlefield,
        );
        install_may_choose_not_to_untap_static(&mut state, shackles);
        state.objects.get_mut(&shackles).unwrap().tapped = true;

        let normal_tapped = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&normal_tapped).unwrap().tapped = true;

        let mut choices = HashSet::new();
        choices.insert(shackles);
        execute_untap_with_choices(&mut state, &mut Vec::new(), &choices);

        assert!(state.objects[&shackles].tapped);
        assert!(!state.objects[&normal_tapped].tapped);
    }

    #[test]
    fn auto_advance_prompts_for_untap_choice_before_untapping() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.phase = Phase::Untap;

        let shackles = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Vedalken Shackles".to_string(),
            Zone::Battlefield,
        );
        install_may_choose_not_to_untap_static(&mut state, shackles);
        state.objects.get_mut(&shackles).unwrap().tapped = true;

        let waiting = auto_advance(&mut state, &mut Vec::new());

        assert!(matches!(
            waiting,
            WaitingFor::UntapChoice {
                player: PlayerId(0),
                candidates,
                ..
            } if candidates == vec![shackles]
        ));
        assert!(state.objects[&shackles].tapped);
    }

    /// CR 502.3 + CR 113.6: Seedborn Muse class — its controller untaps
    /// permanents during each OTHER player's untap step.
    fn install_seedborn_static(state: &mut GameState, source_id: ObjectId) {
        use crate::types::ability::{ControllerRef, StaticDefinition, TargetFilter, TypedFilter};
        let def = StaticDefinition::new(StaticMode::UntapsDuringEachOtherPlayersUntapStep)
            .affected(TargetFilter::Typed(
                TypedFilter::permanent().controller(ControllerRef::You),
            ));
        let obj = state.objects.get_mut(&source_id).unwrap();
        obj.static_definitions.push(def.clone());
        Arc::make_mut(&mut obj.base_static_definitions).push(def);
    }

    /// Mark the object as a creature so `TypeFilter::Permanent` matches.
    fn mark_as_creature(state: &mut GameState, id: ObjectId) {
        use crate::types::card_type::CoreType;
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
    }

    #[test]
    fn seedborn_untaps_controllers_permanents_on_opponents_untap_step() {
        let mut state = setup();
        state.active_player = PlayerId(1); // Opponent's untap step.

        let seedborn = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Seedborn Muse".to_string(),
            Zone::Battlefield,
        );
        install_seedborn_static(&mut state, seedborn);

        let mine_a = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        let mine_b = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        mark_as_creature(&mut state, seedborn);
        mark_as_creature(&mut state, mine_a);
        mark_as_creature(&mut state, mine_b);
        state.objects.get_mut(&mine_a).unwrap().tapped = true;
        state.objects.get_mut(&mine_b).unwrap().tapped = true;
        state.objects.get_mut(&seedborn).unwrap().tapped = true;

        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        // Seedborn's controller's permanents untapped during opponent's step.
        assert!(!state.objects[&mine_a].tapped);
        assert!(!state.objects[&mine_b].tapped);
        assert!(!state.objects[&seedborn].tapped);
    }

    /// CR 502.3 + CR 611.3a + CR 604.1: Quest for Renewal — the untap-during-
    /// each-other-player's-untap-step static is gated by a live counter-threshold
    /// condition ("as long as there are four or more quest counters on this
    /// enchantment"). The runtime already honors `def.condition` via
    /// `active_static_definitions`/`evaluate_condition`; this proves the parsed
    /// `HasCounters` condition drives the Seedborn untap pass. PAIRED, non-
    /// vacuous: 2 counters keeps creatures tapped (negative), 4 counters untaps
    /// them (positive reach guard).
    #[test]
    fn quest_for_renewal_counter_gated_seedborn_untap() {
        use crate::types::ability::{
            ControllerRef, StaticCondition, StaticDefinition, TargetFilter, TypedFilter,
        };
        use crate::types::counter::{CounterMatch, CounterType};

        let mut state = setup();
        state.active_player = PlayerId(1); // Opponent's untap step.

        let quest = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Quest for Renewal".to_string(),
            Zone::Battlefield,
        );
        // Install the Seedborn untap static gated on the quest-counter threshold,
        // exactly as the parser lowers Quest for Renewal's static line.
        let def = StaticDefinition::new(StaticMode::UntapsDuringEachOtherPlayersUntapStep)
            .affected(TargetFilter::Typed(
                TypedFilter::permanent().controller(ControllerRef::You),
            ))
            .condition(StaticCondition::HasCounters {
                counters: CounterMatch::OfType(CounterType::Generic("quest".to_string())),
                minimum: 4,
                maximum: None,
            });
        {
            let obj = state.objects.get_mut(&quest).unwrap();
            obj.static_definitions.push(def.clone());
            Arc::make_mut(&mut obj.base_static_definitions).push(def);
        }

        let mine = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        mark_as_creature(&mut state, mine);
        state.objects.get_mut(&mine).unwrap().tapped = true;

        // Negative: only 2 quest counters — condition fails, creature stays tapped.
        state
            .objects
            .get_mut(&quest)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Generic("quest".to_string()), 2);
        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);
        assert!(
            state.objects[&mine].tapped,
            "below threshold (2 < 4): the untap static must not fire"
        );

        // Positive reach guard: 4 quest counters — condition holds, creature untaps.
        state
            .objects
            .get_mut(&quest)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Generic("quest".to_string()), 4);
        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);
        assert!(
            !state.objects[&mine].tapped,
            "at threshold (4 >= 4): the untap static must untap the controller's creature"
        );
    }

    #[test]
    fn seedborn_does_not_fire_on_controllers_own_untap_step() {
        let mut state = setup();
        state.active_player = PlayerId(0); // Seedborn's controller is active.

        let seedborn = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Seedborn Muse".to_string(),
            Zone::Battlefield,
        );
        install_seedborn_static(&mut state, seedborn);

        // A tapped opponent permanent must NOT untap — Seedborn only affects
        // its own controller's permanents, and this pass only runs when the
        // active player is NOT Seedborn's controller (it isn't this test).
        let opp_perm = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&opp_perm).unwrap().tapped = true;

        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        assert!(state.objects[&opp_perm].tapped);
    }

    #[test]
    fn seedborn_phased_out_does_not_fire() {
        let mut state = setup();
        state.active_player = PlayerId(1);

        let seedborn = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Seedborn Muse".to_string(),
            Zone::Battlefield,
        );
        install_seedborn_static(&mut state, seedborn);
        // CR 702.26c: Phased-out permanents don't function.
        use crate::game::game_object::{PhaseOutCause, PhaseStatus};
        state.objects.get_mut(&seedborn).unwrap().phase_status = PhaseStatus::PhasedOut {
            cause: PhaseOutCause::Directly,
        };

        let mine = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&mine).unwrap().tapped = true;

        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        // Seedborn is phased out, so the second-pass should NOT fire.
        assert!(state.objects[&mine].tapped);
    }

    #[test]
    fn execute_untap_does_not_untap_opponents_permanents() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id).unwrap().tapped = true;

        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        assert!(state.objects[&id].tapped);
    }

    #[test]
    fn execute_draw_moves_top_of_library_to_hand() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card".to_string(),
            Zone::Library,
        );

        let mut events = Vec::new();
        execute_draw(&mut state, &mut events);

        assert!(state.players[0].hand.contains(&id));
        assert!(!state.players[0].library.contains(&id));
        assert!(state.players[0].has_drawn_this_turn);
    }

    /// CR 805.4b: "Each player on a team draws a card during that team's
    /// draw step." A single `execute_draw` call must seed the queue with
    /// both active-team members and drain it to completion in the common
    /// (no-pause) case.
    #[test]
    fn execute_draw_two_headed_giant_both_teammates_draw() {
        let mut state = GameState::new(crate::types::FormatConfig::two_headed_giant(), 4, 0);
        state.active_player = PlayerId(0);
        let card0 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card0".to_string(),
            Zone::Library,
        );
        let card1 = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Card1".to_string(),
            Zone::Library,
        );

        let mut events = Vec::new();
        let result = execute_draw(&mut state, &mut events);

        assert!(
            matches!(
                result,
                Some(WaitingFor::ChooseDrawStepOrder {
                    player: PlayerId(0),
                    ref candidates,
                    ..
                }) if candidates == &[PlayerId(0), PlayerId(1)]
            ),
            "CR 121.2d + CR 805.6a: 2HG active team must choose its draw order; got {result:?}"
        );
        let settled =
            handle_choose_draw_step_player(&mut state, PlayerId(0), &mut events).expect("order");
        assert!(matches!(settled, WaitingFor::Priority { .. }));
        assert!(state.players[0].hand.contains(&card0));
        assert!(state.players[1].hand.contains(&card1));
        assert!(state.players[0].has_drawn_this_turn);
        assert!(state.players[1].has_drawn_this_turn);
        assert!(
            state.pending_team_draw_step.is_empty() && state.pending_draw_step_teams.is_empty(),
            "the draw-step queues must be fully drained, not left with stale entries"
        );
    }

    #[test]
    fn execute_draw_archenemy_hero_team_draws_all_living_heroes() {
        let mut state = GameState::new(crate::types::FormatConfig::archenemy(), 4, 0);
        state.active_player = PlayerId(1);
        let archenemy_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Scheme Boss Draw".to_string(),
            Zone::Library,
        );
        let hero_cards: Vec<ObjectId> = (1u8..=3)
            .map(|seat| {
                create_object(
                    &mut state,
                    CardId(10 + u64::from(seat)),
                    PlayerId(seat),
                    format!("Hero {seat} Draw"),
                    Zone::Library,
                )
            })
            .collect();

        let mut events = Vec::new();
        let result = execute_draw(&mut state, &mut events);

        assert!(
            matches!(
                result,
                Some(WaitingFor::ChooseDrawStepOrder {
                    player: PlayerId(1),
                    ref candidates,
                    ..
                }) if candidates == &[PlayerId(1), PlayerId(2), PlayerId(3)]
            ),
            "CR 121.2d + CR 805.6a: 3-hero team must choose its draw order; got {result:?}"
        );
        let second =
            handle_choose_draw_step_player(&mut state, PlayerId(3), &mut events).expect("1st pick");
        state.waiting_for = second.clone();
        assert!(
            matches!(
                second,
                WaitingFor::ChooseDrawStepOrder {
                    player: PlayerId(1),
                    ref candidates,
                    ref ordered,
                } if candidates == &[PlayerId(1), PlayerId(2)] && ordered == &[PlayerId(3)]
            ),
            "second choice must offer remaining 2 heroes; got {second:?}"
        );
        let settled =
            handle_choose_draw_step_player(&mut state, PlayerId(1), &mut events).expect("2nd pick");
        assert!(matches!(settled, WaitingFor::Priority { .. }));
        assert!(state.players[0].library.contains(&archenemy_card));
        for (offset, card) in hero_cards.iter().enumerate() {
            assert!(state.players[offset + 1].hand.contains(card));
        }
        let draw_order: Vec<PlayerId> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::CardDrawn { player_id, .. } => Some(*player_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            draw_order,
            vec![PlayerId(3), PlayerId(1), PlayerId(2)],
            "CR 121.2d: 3-hero team draws in its exact chosen order"
        );
    }

    #[test]
    fn execute_draw_archenemy_turn_draws_only_archenemy() {
        let mut state = GameState::new(crate::types::FormatConfig::archenemy(), 4, 0);
        state.active_player = PlayerId(0);
        let archenemy_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Archenemy Draw".to_string(),
            Zone::Library,
        );
        let hero_card = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Hero Draw".to_string(),
            Zone::Library,
        );

        let mut events = Vec::new();
        let result = execute_draw(&mut state, &mut events);

        assert!(result.is_none(), "no replacement pause expected here");
        assert!(state.players[0].hand.contains(&archenemy_card));
        assert!(state.players[1].library.contains(&hero_card));
    }

    /// CR 805.4b + CR 616.1: regression for the resumption gap flagged in
    /// review — if the active player's draw-step draw paused on a
    /// competing-replacement choice and was then resumed (popping the active
    /// player off the queue's front), the teammate left in the queue must
    /// still be drawn for by a later `drain_pending_team_draw_step` call
    /// (the exact call `handle_replacement_choice`'s resume epilogue makes),
    /// not silently dropped.
    #[test]
    fn drain_pending_team_draw_step_resumes_remaining_queued_teammate() {
        let mut state = GameState::new(crate::types::FormatConfig::two_headed_giant(), 4, 0);
        state.active_player = PlayerId(0);
        let card0 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card0".to_string(),
            Zone::Library,
        );
        let card1 = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Card1".to_string(),
            Zone::Library,
        );

        // Simulate "P0's draw already completed and was popped off the
        // front; P1 is still owed their draw" — the exact state the queue
        // is in immediately after a resumed P0 draw, before P1 has drawn.
        state.pending_team_draw_step = vec![PlayerId(1)];

        let mut events = Vec::new();
        let result = drain_pending_team_draw_step(&mut state, &mut events);

        assert!(result.is_none());
        assert!(
            state.players[0].hand.is_empty() && state.players[0].library.contains(&card0),
            "P0 already drew in this scenario — this call must not draw for them again"
        );
        assert!(
            state.players[1].hand.contains(&card1),
            "P1's queued draw must still happen on resume"
        );
        assert!(state.pending_team_draw_step.is_empty());
    }

    #[test]
    fn should_skip_draw_on_turn_1() {
        let mut state = setup();
        state.turn_number = 1;
        assert!(should_skip_draw(&state));

        state.turn_number = 2;
        assert!(!should_skip_draw(&state));
    }

    /// CR 103.8c: In multiplayer games other than Two-Headed Giant, the
    /// starting player does NOT skip their first draw step. Issue #954 —
    /// engine previously hardcoded the 2-player rule and silently dropped the
    /// first-turn draw in 3+ player Commander.
    #[test]
    fn multiplayer_starting_player_does_not_skip_first_draw() {
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::commander(), 4, 42);
        state.turn_number = 1;
        assert!(
            !should_skip_draw(&state),
            "CR 103.8c: 4-player Commander game must not skip the starting \
             player's first draw step",
        );

        // Sanity: a 3-player free-for-all is also multiplayer.
        let mut state3 = GameState::new(FormatConfig::standard(), 3, 42);
        state3.turn_number = 1;
        assert!(
            !should_skip_draw(&state3),
            "CR 103.8c: 3-player game must not skip the starting player's \
             first draw step",
        );
    }

    /// CR 103.8b: In Two-Headed Giant the team who plays first DOES skip
    /// their first draw step, even though the game has 4 players.
    #[test]
    fn two_headed_giant_first_team_skips_first_draw() {
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.turn_number = 1;
        assert!(
            should_skip_draw(&state),
            "CR 103.8b: Two-Headed Giant first team must skip the first \
             draw step",
        );
    }

    /// CR 103.8a: A two-player Commander game is still a two-player game per
    /// CR 903.2; the first player skips their first draw step.
    #[test]
    fn two_player_commander_still_skips_first_draw() {
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::commander(), 2, 42);
        state.turn_number = 1;
        assert!(
            should_skip_draw(&state),
            "CR 103.8a + CR 903.2: 2-player Commander still skips the first \
             player's first draw step",
        );
    }

    /// End-to-end: drive the engine through End-step priority passes and verify
    /// that with > 7 cards in hand, the resulting WaitingFor is DiscardToHandSize.
    /// Mirrors the user-visible flow (no direct execute_cleanup call).
    #[test]
    fn end_step_pass_priority_surfaces_discard_to_hand_size() {
        use crate::game::engine::apply;
        use crate::game::zones::create_object;
        use crate::types::actions::GameAction;
        use crate::types::identifiers::CardId;

        let mut state = setup();
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.phase = Phase::End;
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        for i in 0..9 {
            create_object(
                &mut state,
                CardId(i),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Hand,
            );
        }
        assert_eq!(state.players[0].hand.len(), 9);

        // P0 passes end-step priority.
        let r1 = apply(&mut state, PlayerId(0), GameAction::PassPriority)
            .expect("p0 pass priority on End");
        // Expect priority to move to P1 (still End step).
        assert!(
            matches!(r1.waiting_for, WaitingFor::Priority { player } if player == PlayerId(1)),
            "after P0 pass, expected priority to P1, got {:?}",
            r1.waiting_for
        );

        // P1 passes — this should advance End → Cleanup and trigger discard prompt.
        let r2 = apply(&mut state, PlayerId(1), GameAction::PassPriority)
            .expect("p1 pass priority on End");

        match &r2.waiting_for {
            WaitingFor::DiscardToHandSize {
                player,
                count,
                cards,
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 2);
                assert_eq!(cards.len(), 9);
            }
            other => panic!(
                "expected DiscardToHandSize after End-step double-pass with 9 cards, got {:?}",
                other
            ),
        }
        // Hand untouched until selection made.
        assert_eq!(state.players[0].hand.len(), 9);
    }

    #[test]
    fn execute_cleanup_returns_discard_choice_when_over_seven() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        // Give player 9 cards in hand
        let mut hand_ids = Vec::new();
        for i in 0..9 {
            let id = create_object(
                &mut state,
                CardId(i),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Hand,
            );
            hand_ids.push(id);
        }

        let mut events = Vec::new();
        let result = execute_cleanup(&mut state, &mut events);

        match result {
            Some(WaitingFor::DiscardToHandSize {
                player,
                count,
                cards,
            }) => {
                assert_eq!(player, PlayerId(0));
                assert_eq!(count, 2);
                assert_eq!(cards.len(), 9);
            }
            other => panic!("Expected DiscardToHandSize, got {:?}", other),
        }

        // Hand unchanged until player makes a choice
        assert_eq!(state.players[0].hand.len(), 9);
    }

    #[test]
    fn execute_cleanup_returns_none_when_at_or_below_seven() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        // Give player exactly 7 cards
        for i in 0..7 {
            create_object(
                &mut state,
                CardId(i),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Hand,
            );
        }

        let mut events = Vec::new();
        let result = execute_cleanup(&mut state, &mut events);
        assert!(result.is_none());
    }

    #[test]
    fn finish_cleanup_discard_moves_selected_cards() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        let mut hand_ids = Vec::new();
        for i in 0..9 {
            let id = create_object(
                &mut state,
                CardId(i),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Hand,
            );
            hand_ids.push(id);
        }

        // Player chooses to discard the last 2 cards
        let to_discard = vec![hand_ids[7], hand_ids[8]];
        let mut events = Vec::new();
        finish_cleanup_discard(&mut state, PlayerId(0), &to_discard, &mut events);

        assert_eq!(state.players[0].hand.len(), 7);
        assert_eq!(state.players[0].graveyard.len(), 2);
        assert!(state.players[0].graveyard.contains(&hand_ids[7]));
        assert!(state.players[0].graveyard.contains(&hand_ids[8]));
        // The first 7 cards should still be in hand
        for &id in &hand_ids[..7] {
            assert!(state.players[0].hand.contains(&id));
        }
    }

    /// Its creature is a vanilla body, Grizzly Bears' shape (no rules text); cleanup acts on
    /// every creature alike (CR 514.2).
    #[test]
    fn execute_cleanup_clears_damage() {
        let mut state = setup();
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id).unwrap().set_damage_marked(3);
        let journaled = state.resolved_rules_journal.entries().len();

        let mut events = Vec::new();
        execute_cleanup(&mut state, &mut events);

        assert_eq!(state.objects[&id].damage_marked(Reader::Outside), 0);
        let heals: Vec<_> = state
            .resolved_rules_journal
            .entries()
            .iter()
            .skip(journaled)
            .filter_map(|entry| match &entry.command {
                Some(crate::types::resolved_commands::ResolvedRulesCommand::ObjectEdit(
                    command,
                )) if command.object.object_id == id => Some(command.edit.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            heals,
            [
                crate::types::resolved_commands::ResolvedObjectEdit::MarkedDamage {
                    expected_old: 3,
                    new: 0,
                }
            ]
        );
    }

    /// CR 508.6 defines when a player has attacked another player. Cleanup
    /// snapshots this turn's attacks into `attacked_defenders_last_turn` for the
    /// ending (active) player. The record is directional, so "attacked you during
    /// their last turn" can query it. A no-attack turn overwrites only that
    /// player's entry to empty; other players'
    /// records persist (the skipped-player retention property).
    #[test]
    fn execute_cleanup_snapshots_attacked_defenders_last_turn() {
        // P1's turn: P1 declared attackers against P0.
        let mut state = setup();
        state.active_player = PlayerId(1);
        state
            .attacked_defenders_this_turn
            .insert(PlayerId(1), [PlayerId(0)].into_iter().collect());
        let mut events = Vec::new();
        execute_cleanup(&mut state, &mut events);

        assert!(
            state.player_attacked_player_last_turn(PlayerId(1), PlayerId(0)),
            "P1 attacked P0 during P1's (now-completed) turn"
        );
        // The record is one-directional: P0 did not attack P1.
        assert!(
            !state.player_attacked_player_last_turn(PlayerId(0), PlayerId(1)),
            "helper is directional (attacker, defender) — the swap must be false"
        );

        // P0 then takes a real turn and attacks no one: P0's entry is overwritten
        // to empty, while P1's genuine last-turn record is untouched.
        state.active_player = PlayerId(0);
        state.attacked_defenders_this_turn.clear();
        let mut events = Vec::new();
        execute_cleanup(&mut state, &mut events);
        assert!(
            !state.player_attacked_player_last_turn(PlayerId(0), PlayerId(1)),
            "P0's no-attack turn leaves no last-turn record"
        );
        assert!(
            state.player_attacked_player_last_turn(PlayerId(1), PlayerId(0)),
            "P1's last-turn record persists across another player's turn"
        );

        // A later real P1 turn with no attack overwrites P1's record to empty.
        state.active_player = PlayerId(1);
        state.attacked_defenders_this_turn.clear();
        let mut events = Vec::new();
        execute_cleanup(&mut state, &mut events);
        assert!(
            !state.player_attacked_player_last_turn(PlayerId(1), PlayerId(0)),
            "P1's subsequent no-attack turn clears its record to empty"
        );
    }

    #[test]
    fn start_next_turn_expires_departed_players_last_turn_attack_record() {
        use crate::game::elimination::eliminate_player;
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
        state.active_player = PlayerId(0);
        state
            .attacked_defenders_last_turn
            .insert(PlayerId(1), [PlayerId(0)].into_iter().collect());
        eliminate_player(
            &mut state,
            PlayerId(1),
            crate::types::events::LossReason::Conceded,
            &mut Vec::new(),
        );

        assert!(
            state.player_attacked_player_last_turn(PlayerId(1), PlayerId(0)),
            "the departed player's record persists before their skipped turn boundary"
        );

        start_next_turn(&mut state, &mut Vec::new());

        assert_eq!(state.active_player, PlayerId(2));
        assert!(
            !state.player_attacked_player_last_turn(PlayerId(1), PlayerId(0)),
            "the departed player's record expires when their skipped turn boundary is crossed"
        );
    }

    /// CR 800.4m: when turn order passes a departed player, a
    /// `UntilNextTurnOf { SpecificPlayer { id } }` deadline naming them ends even
    /// though another player controls it; a controller-keyed deadline of a
    /// living controller survives.
    #[test]
    fn start_next_turn_retires_departed_target_scoped_turn_duration() {
        use crate::game::elimination::eliminate_player;
        use crate::types::events::LossReason;
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
        state.turn_number = 1;
        state.active_player = PlayerId(0);
        eliminate_player(
            &mut state,
            PlayerId(1),
            LossReason::Conceded,
            &mut Vec::new(),
        );
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Deadline Source".to_string(),
            Zone::Battlefield,
        );
        for duration in [
            Duration::UntilNextTurnOf {
                player: PlayerScope::SpecificPlayer { id: PlayerId(1) },
            },
            Duration::UntilNextTurnOf {
                player: PlayerScope::Controller,
            },
        ] {
            assert!(
                state
                    .add_transient_continuous_effect(
                        source,
                        PlayerId(0),
                        duration,
                        TargetFilter::SpecificObject { id: source },
                        vec![ContinuousModification::AddPower { value: 1 }],
                        None,
                    )
                    .is_some(),
                "reach guard: P0's deadline TCE installed"
            );
        }
        assert_eq!(
            state.transient_continuous_effects.len(),
            2,
            "reach guard: both deadlines installed before the turn transition"
        );

        start_next_turn(&mut state, &mut Vec::new());
        assert_eq!(
            state.active_player,
            PlayerId(2),
            "reach guard: turn order passed departed P1 to P2"
        );
        assert_eq!(
            state.transient_continuous_effects.len(),
            1,
            "CR 800.4m: departed P1's named deadline retires when their turn would have begun"
        );
        assert_eq!(
            state.transient_continuous_effects[0].duration,
            Duration::UntilNextTurnOf {
                player: PlayerScope::Controller
            },
            "P0's own controller-keyed deadline survives"
        );
    }

    #[test]
    fn execute_cleanup_preserves_damage_under_damage_not_removed_static() {
        use crate::types::card_type::CoreType;

        let mut state = setup();

        // Ancient-Adamantoise-style permanent: its own damage isn't removed at
        // cleanup. CR 514.2 — the static suppresses the turn-based removal.
        let protected = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Ancient Adamantoise".to_string(),
            Zone::Battlefield,
        );
        {
            let defs = crate::parser::oracle_static::parse_static_line_multi(
                "Damage isn't removed from this creature during cleanup steps.",
            );
            assert!(
                defs.iter()
                    .any(|d| d.mode == StaticMode::DamageNotRemovedDuringCleanup),
                "static must parse to DamageNotRemovedDuringCleanup, got {:?}",
                defs.iter().map(|d| &d.mode).collect::<Vec<_>>()
            );
            let obj = state.objects.get_mut(&protected).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.set_damage_marked(4);
            for def in defs.iter().cloned() {
                obj.static_definitions.push(def);
            }
            Arc::make_mut(&mut obj.base_static_definitions).extend(defs);
        }

        // A normal creature: its damage IS removed at cleanup (control).
        let normal = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&normal).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.set_damage_marked(3);
        }

        let mut events = Vec::new();
        execute_cleanup(&mut state, &mut events);

        assert_eq!(
            state.objects[&protected].damage_marked(Reader::Outside),
            4,
            "damage must persist under DamageNotRemovedDuringCleanup"
        );
        assert_eq!(
            state.objects[&normal].damage_marked(Reader::Outside),
            0,
            "a normal creature's damage is still removed at cleanup"
        );
    }

    #[test]
    fn finish_cleanup_discard_preserves_damage_under_damage_not_removed_static() {
        use crate::types::card_type::CoreType;

        let mut state = setup();
        state.active_player = PlayerId(0);

        // 9 cards in hand so cleanup must DEFER to a discard-to-hand-size choice,
        // routing the damage clearing through `finish_cleanup_discard`.
        let mut hand_ids = Vec::new();
        for i in 0..9 {
            let id = create_object(
                &mut state,
                CardId(100 + i),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Hand,
            );
            hand_ids.push(id);
        }

        // Ancient-Adamantoise-style protected permanent with marked damage.
        let protected = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Ancient Adamantoise".to_string(),
            Zone::Battlefield,
        );
        {
            let defs = crate::parser::oracle_static::parse_static_line_multi(
                "Damage isn't removed from this creature during cleanup steps.",
            );
            let obj = state.objects.get_mut(&protected).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.set_damage_marked(4);
            for def in defs.iter().cloned() {
                obj.static_definitions.push(def);
            }
            Arc::make_mut(&mut obj.base_static_definitions).extend(defs);
        }

        // Normal creature with marked damage (control).
        let normal = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&normal).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.set_damage_marked(3);
        }

        // Cleanup defers: over hand size, the damage clearing is postponed to the
        // discard finish, so both creatures still carry their damage here.
        let mut events = Vec::new();
        let waiting = execute_cleanup(&mut state, &mut events);
        assert!(
            matches!(waiting, Some(WaitingFor::DiscardToHandSize { .. })),
            "expected a discard-to-hand-size choice, got {:?}",
            waiting
        );
        assert_eq!(
            state.objects[&protected].damage_marked(Reader::Outside),
            4,
            "damage clearing is deferred until the discard finishes"
        );
        assert_eq!(
            state.objects[&normal].damage_marked(Reader::Outside),
            3,
            "damage clearing is deferred until the discard finishes"
        );

        // Finish the discard: the deferred cleanup damage clearing runs through
        // the shared helper, so the protected creature KEEPS its damage while the
        // normal creature's is removed.
        finish_cleanup_discard(
            &mut state,
            PlayerId(0),
            &[hand_ids[7], hand_ids[8]],
            &mut events,
        );

        assert_eq!(
            state.objects[&protected].damage_marked(Reader::Outside),
            4,
            "CR 514.2: protected damage must persist even through the discard path"
        );
        assert_eq!(
            state.objects[&normal].damage_marked(Reader::Outside),
            0,
            "a normal creature's damage is removed when the discard finishes"
        );
    }

    #[test]
    fn execute_cleanup_preserves_phased_out_creature_damage_under_static() {
        use crate::game::game_object::{PhaseOutCause, PhaseStatus};
        use crate::types::card_type::CoreType;

        let mut state = setup();
        state.active_player = PlayerId(0);

        // Patient Zero: "Damage isn't removed from creatures your opponents
        // control during cleanup steps." — the static source (controlled by P0).
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Patient Zero".to_string(),
            Zone::Battlefield,
        );
        {
            let defs = crate::parser::oracle_static::parse_static_line_multi(
                "Damage isn't removed from creatures your opponents control during cleanup steps.",
            );
            assert!(defs
                .iter()
                .any(|d| d.mode == StaticMode::DamageNotRemovedDuringCleanup));
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            for def in defs.iter().cloned() {
                obj.static_definitions.push(def);
            }
            Arc::make_mut(&mut obj.base_static_definitions).extend(defs);
        }

        // A phased-out opponent creature with marked damage. CR 514.2 + CR
        // 702.26b: damage removal at cleanup is a turn-based action over the
        // whole battlefield (including phased-out permanents), so the static must
        // preserve this creature's damage even while it is phased out.
        let phased = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&phased).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.set_damage_marked(3);
            obj.phase_status = PhaseStatus::PhasedOut {
                cause: PhaseOutCause::Directly,
            };
        }

        let mut events = Vec::new();
        execute_cleanup(&mut state, &mut events);

        assert_eq!(
            state.objects[&phased].damage_marked(Reader::Outside),
            3,
            "a phased-out opponent creature's damage must persist under the static"
        );
    }

    /// CR 117.1c + CR 503.2: After Untap (no priority), the engine must hand
    /// the active player priority during Upkeep — even when no triggers fired.
    /// Previously `auto_advance` skipped past empty Upkeep/Draw windows, which
    /// silently broke phase-stop and full-control honoring (the FE never got a
    /// priority prompt to override). The skip happens at a higher layer now:
    /// the FE auto-pass loop and `run_auto_pass_loop` decide whether to drain
    /// the priority window based on `phase_stops` and `auto_pass_recommended`.
    #[test]
    fn auto_advance_pauses_at_upkeep_priority() {
        let mut state = setup();
        state.phase = Phase::Untap;
        state.turn_number = 2; // Not first turn, so the Draw step is not skipped.

        // Add a card to library so draw works (when Draw priority is eventually drained).
        create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card".to_string(),
            Zone::Library,
        );

        let mut events = Vec::new();
        let waiting = auto_advance(&mut state, &mut events);

        // CR 117.1c: priority returned to active player during Upkeep.
        assert_eq!(state.phase, Phase::Upkeep);
        assert!(matches!(
            waiting,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        ));
    }

    #[test]
    fn auto_advance_returns_upkeep_sba_waiting_state() {
        let mut state = setup();
        state.phase = Phase::Untap;
        state.turn_number = 2;
        state.active_player = PlayerId(0);

        for card_id in [1, 2] {
            let legend = create_object(
                &mut state,
                CardId(card_id),
                PlayerId(0),
                "Mirror Legend".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&legend)
                .unwrap()
                .card_types
                .supertypes
                .push(Supertype::Legendary);
        }

        let mut events = Vec::new();
        let waiting = auto_advance(&mut state, &mut events);

        assert_eq!(state.phase, Phase::Upkeep);
        assert!(matches!(
            waiting,
            WaitingFor::ChooseLegend {
                player: PlayerId(0),
                ..
            }
        ));
    }

    /// Regression for #1375: Twilight Prophet's upkeep trigger requires the city's blessing.
    /// The city blessing is granted by SBAs (CR 702.131b), so SBAs must run before
    /// beginning-of-upkeep triggers are collected. This test verifies that when a player
    /// controls 10 permanents with an Ascend permanent, the city blessing is granted
    /// before upkeep triggers are evaluated.
    #[test]
    fn city_blessing_granted_before_upkeep_triggers() {
        let mut state = setup();
        state.phase = Phase::Untap;
        state.turn_number = 2;
        state.active_player = PlayerId(0);

        // Player controls 10 permanents including one with Ascend
        let ascend_permanent = create_object(
            &mut state,
            CardId(0),
            PlayerId(0),
            "Ascend Permanent".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&ascend_permanent)
            .unwrap()
            .keywords
            .push(crate::types::keywords::Keyword::Ascend);

        for i in 1..10 {
            create_object(
                &mut state,
                CardId(i),
                PlayerId(0),
                format!("Permanent {}", i),
                Zone::Battlefield,
            );
        }

        // Add Twilight Prophet with an upkeep trigger that checks for city blessing
        let prophet = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Twilight Prophet".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&prophet)
            .unwrap()
            .trigger_definitions
            .push(
                crate::types::ability::TriggerDefinition::new(
                    crate::types::triggers::TriggerMode::Phase,
                )
                .condition(crate::types::ability::TriggerCondition::HasCityBlessing)
                .description("Test trigger".to_string()),
            );

        // Untap step: no priority, just advance to Upkeep
        let mut events = Vec::new();
        auto_advance(&mut state, &mut events);

        // Should be in Upkeep now
        assert_eq!(state.phase, Phase::Upkeep);

        // City blessing should be granted by SBAs before upkeep triggers
        assert!(state.city_blessing.contains(&PlayerId(0)));
    }

    /// Regression for #1305: Thalisse's end step trigger counts tokens created this turn.
    /// This test verifies that tokens created during the turn are correctly counted
    /// when the end step trigger fires.
    #[test]
    fn thalisse_token_counting_at_end_step() {
        let mut state = setup();
        state.phase = Phase::Untap;
        state.turn_number = 2;
        state.active_player = PlayerId(0);

        // Add Thalisse with an end step trigger that counts tokens created this turn
        let thalisse = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Thalisse, Reverent Medium".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&thalisse)
            .unwrap()
            .trigger_definitions
            .push(
                crate::types::ability::TriggerDefinition::new(
                    crate::types::triggers::TriggerMode::Phase,
                )
                .phase(Phase::End)
                .condition(
                    crate::types::ability::TriggerCondition::QuantityComparison {
                        lhs: crate::types::ability::QuantityExpr::Ref {
                            qty: crate::types::ability::QuantityRef::TokensCreatedThisTurn {
                                player: crate::types::ability::PlayerScope::Controller,
                                filter: crate::types::ability::TargetFilter::Any,
                            },
                        },
                        comparator: crate::types::ability::Comparator::GE,
                        rhs: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                    },
                )
                .description("Test trigger".to_string()),
            );

        // Create 3 tokens during the turn
        for i in 0..3 {
            let token = create_object(
                &mut state,
                CardId(i),
                PlayerId(0),
                format!("Token {}", i),
                Zone::Battlefield,
            );
            state.objects.get_mut(&token).unwrap().is_token = true;
            crate::game::restrictions::record_token_created(&mut state, token);
        }

        // Advance to end step
        state.phase = Phase::PostCombatMain;
        advance_phase(&mut state, &mut Vec::new()); // PostCombatMain → End
        let mut events = Vec::new();
        auto_advance(&mut state, &mut events);

        // Should be in End phase now
        assert_eq!(state.phase, Phase::End);

        // Verify tokens created this turn is 3
        assert_eq!(state.created_tokens_this_turn.len(), 3);
    }

    /// Regression for #1307: Moseo's trigger checks life gained this turn.
    /// This test verifies that life gained during the turn is correctly tracked
    /// and the trigger condition evaluates correctly.
    #[test]
    fn moseo_life_gained_trigger_condition() {
        let mut state = setup();
        state.phase = Phase::Untap;
        state.turn_number = 2;
        state.active_player = PlayerId(0);

        // Add Moseo with a trigger that checks life gained this turn
        let moseo = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Moseo, Vein's New Dean".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&moseo)
            .unwrap()
            .trigger_definitions
            .push(
                crate::types::ability::TriggerDefinition::new(
                    crate::types::triggers::TriggerMode::LifeGained,
                )
                .condition(
                    crate::types::ability::TriggerCondition::QuantityComparison {
                        lhs: crate::types::ability::QuantityExpr::Ref {
                            qty: crate::types::ability::QuantityRef::LifeGained {
                                basis: crate::types::ability::LifeGainBasis::ThisTurn(
                                    crate::types::ability::PlayerScope::Controller,
                                ),
                            },
                        },
                        comparator: crate::types::ability::Comparator::GE,
                        rhs: crate::types::ability::QuantityExpr::Fixed { value: 3 },
                    },
                )
                .description("Test trigger".to_string()),
            );

        // Simulate gaining 5 life this turn
        state.players[0].life_gained_this_turn = 5;

        // Check that the condition evaluates correctly
        let condition = crate::types::ability::TriggerCondition::QuantityComparison {
            lhs: crate::types::ability::QuantityExpr::Ref {
                qty: crate::types::ability::QuantityRef::LifeGained {
                    basis: crate::types::ability::LifeGainBasis::ThisTurn(
                        crate::types::ability::PlayerScope::Controller,
                    ),
                },
            },
            comparator: crate::types::ability::Comparator::GE,
            rhs: crate::types::ability::QuantityExpr::Fixed { value: 3 },
        };
        assert!(
            crate::game::triggers::check_trigger_condition(
                &state,
                &condition,
                PlayerId(0),
                Some(moseo),
                None
            ),
            "Condition should be true when 5 life gained (>= 3)"
        );
    }

    /// Regression for #1356: Tinybones end step trigger checks opponent discards.
    /// This test verifies that cards discarded by opponents are correctly tracked
    /// and the trigger condition evaluates correctly.
    #[test]
    fn tinybones_opponent_discard_trigger_condition() {
        let mut state = setup();
        state.phase = Phase::Untap;
        state.turn_number = 2;
        state.active_player = PlayerId(0);

        // Add Tinybones with an end step trigger that checks opponent discards
        let tinybones = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Tinybones, Trinket Thief".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&tinybones)
            .unwrap()
            .trigger_definitions
            .push(
                crate::types::ability::TriggerDefinition::new(
                    crate::types::triggers::TriggerMode::Phase,
                )
                .phase(Phase::End)
                .condition(
                    crate::types::ability::TriggerCondition::QuantityComparison {
                        lhs: crate::types::ability::QuantityExpr::Ref {
                            qty: crate::types::ability::QuantityRef::CardsDiscardedThisTurn {
                                player: crate::types::ability::PlayerScope::Opponent {
                                    aggregate: crate::types::ability::AggregateFunction::Sum,
                                },
                            },
                        },
                        comparator: crate::types::ability::Comparator::GE,
                        rhs: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                    },
                )
                .description("Test trigger".to_string()),
            );

        // Simulate opponent discarding 2 cards this turn
        state
            .cards_discarded_this_turn_by_player
            .insert(PlayerId(1), 2);

        // Check that the condition evaluates correctly
        let condition = crate::types::ability::TriggerCondition::QuantityComparison {
            lhs: crate::types::ability::QuantityExpr::Ref {
                qty: crate::types::ability::QuantityRef::CardsDiscardedThisTurn {
                    player: crate::types::ability::PlayerScope::Opponent {
                        aggregate: crate::types::ability::AggregateFunction::Sum,
                    },
                },
            },
            comparator: crate::types::ability::Comparator::GE,
            rhs: crate::types::ability::QuantityExpr::Fixed { value: 1 },
        };
        assert!(
            crate::game::triggers::check_trigger_condition(
                &state,
                &condition,
                PlayerId(0),
                Some(tinybones),
                None
            ),
            "Condition should be true when opponent discarded 2 cards (>= 1)"
        );
    }

    #[test]
    fn auto_advance_processes_precombat_main_triggers_before_priority() {
        let mut state = setup();
        // Start mid-turn at the boundary entering PreCombatMain. `auto_advance`
        // is now CR-117-strict (priority at every step), so testing the
        // PreCombatMain-specific trigger path requires entering directly.
        state.phase = Phase::Draw;
        state.turn_number = 2;
        advance_phase(&mut state, &mut Vec::new()); // Draw → PreCombatMain

        create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Draw Step Card".to_string(),
            Zone::Library,
        );
        let source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Precombat Trigger".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .trigger_definitions
            .push(
                crate::types::ability::TriggerDefinition::new(
                    crate::types::triggers::TriggerMode::Phase,
                )
                .phase(Phase::PreCombatMain)
                .execute(crate::types::ability::AbilityDefinition::new(
                    crate::types::ability::AbilityKind::Spell,
                    crate::types::ability::Effect::Draw {
                        count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                        target: crate::types::ability::TargetFilter::Controller,
                    },
                )),
            );

        let waiting = auto_advance(&mut state, &mut Vec::new());

        assert_eq!(state.phase, Phase::PreCombatMain);
        assert!(matches!(
            waiting,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        ));
        assert_eq!(state.stack.len(), 1);
        assert!(matches!(
            state.stack[0].kind,
            crate::types::game_state::StackEntryKind::TriggeredAbility { .. }
        ));
    }

    #[test]
    fn auto_advance_skips_draw_on_first_turn() {
        let mut state = setup();
        state.phase = Phase::Untap;
        state.turn_number = 1;

        // Add a card to library (should NOT be drawn)
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card".to_string(),
            Zone::Library,
        );

        let mut events = Vec::new();
        auto_advance(&mut state, &mut events);

        // Card should still be in library
        assert!(state.players[0].library.contains(&id));
        assert!(!state.players[0].hand.contains(&id));
    }

    /// CR 103.8c + issue #954: In a 4-player Commander game, the starting
    /// player must draw on their first turn — `auto_advance` should not skip
    /// the draw step. Mirrors `auto_advance_skips_draw_on_first_turn` (the
    /// 2-player case) and pins the call-site gate at the `Phase::Draw` arm
    /// of the auto_advance loop, complementing the predicate-level tests.
    ///
    /// Starts directly at `Phase::Draw` (rather than `Phase::Untap`) so the
    /// `Phase::Draw` arm executes before auto_advance returns at the next
    /// priority window — the 2-player mirror test passes vacuously because
    /// auto_advance pauses at the Upkeep priority window before the Draw
    /// arm is reached, but here we need to confirm the Draw arm actually
    /// performs the turn-based draw.
    #[test]
    fn auto_advance_does_not_skip_draw_on_first_turn_in_multiplayer() {
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::commander(), 4, 42);
        state.phase = Phase::Draw;
        state.turn_number = 1;
        state.active_player = PlayerId(0);

        // Add a card to library (should be drawn — multiplayer does not skip).
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card".to_string(),
            Zone::Library,
        );

        let mut events = Vec::new();
        auto_advance(&mut state, &mut events);

        assert!(
            state.players[0].hand.contains(&id),
            "CR 103.8c: 4-player Commander must perform the first-turn draw",
        );
        assert!(!state.players[0].library.contains(&id));
    }

    /// CR 500.1–500.4 / CR 501.1 / CR 505.1 / CR 506.1 / CR 512.1: exhaustive
    /// phase → last-step-of-containing-phase mapping.
    #[test]
    fn last_step_of_phase_maps_each_phase_to_its_phases_final_step() {
        assert_eq!(last_step_of_phase(Phase::Untap), Phase::Draw);
        assert_eq!(last_step_of_phase(Phase::Upkeep), Phase::Draw);
        assert_eq!(last_step_of_phase(Phase::Draw), Phase::Draw);
        assert_eq!(
            last_step_of_phase(Phase::PreCombatMain),
            Phase::PreCombatMain
        );
        assert_eq!(last_step_of_phase(Phase::BeginCombat), Phase::EndCombat);
        assert_eq!(
            last_step_of_phase(Phase::DeclareAttackers),
            Phase::EndCombat
        );
        assert_eq!(last_step_of_phase(Phase::DeclareBlockers), Phase::EndCombat);
        assert_eq!(last_step_of_phase(Phase::CombatDamage), Phase::EndCombat);
        assert_eq!(last_step_of_phase(Phase::EndCombat), Phase::EndCombat);
        assert_eq!(
            last_step_of_phase(Phase::PostCombatMain),
            Phase::PostCombatMain
        );
        assert_eq!(last_step_of_phase(Phase::End), Phase::Cleanup);
        assert_eq!(last_step_of_phase(Phase::Cleanup), Phase::Cleanup);
    }

    /// CR 500.8 + CR 505.1a + CR 505.1b: the first combat, precombat main and
    /// postcombat main phase of the turn has ended once a later one has begun,
    /// or once one has begun and the turn is outside that group. Beginning and
    /// ending phases fail closed (CR 500.9 + CR 500.10). Every tally is written
    /// through `StepTally::record`.
    #[test]
    fn first_phase_of_turn_has_ended_reads_the_step_tally() {
        let at = |phase: Phase, begun: &[Phase]| {
            let mut state = GameState {
                phase,
                ..GameState::default()
            };
            for &step in begun {
                state.steps_started_this_turn.record(step);
            }
            state
        };
        let rows: [(PhaseGroup, Phase, &[Phase], bool); 16] = [
            // Combat: before, during and after the first combat phase.
            (PhaseGroup::Combat, Phase::PreCombatMain, &[], false),
            (
                PhaseGroup::Combat,
                Phase::DeclareAttackers,
                &[Phase::BeginCombat],
                false,
            ),
            (
                PhaseGroup::Combat,
                Phase::EndCombat,
                &[Phase::BeginCombat],
                false,
            ),
            (
                PhaseGroup::Combat,
                Phase::PostCombatMain,
                &[Phase::BeginCombat],
                true,
            ),
            (
                PhaseGroup::Combat,
                Phase::BeginCombat,
                &[Phase::BeginCombat, Phase::BeginCombat],
                true,
            ),
            // CR 508.8: a combat with no attackers still began.
            (
                PhaseGroup::Combat,
                Phase::Upkeep,
                &[Phase::BeginCombat, Phase::EndCombat],
                true,
            ),
            // Postcombat main: the second main phase of the turn.
            (PhaseGroup::PostcombatMain, Phase::PreCombatMain, &[], false),
            (
                PhaseGroup::PostcombatMain,
                Phase::PostCombatMain,
                &[Phase::PostCombatMain],
                false,
            ),
            (
                PhaseGroup::PostcombatMain,
                Phase::PostCombatMain,
                &[Phase::PostCombatMain, Phase::PostCombatMain],
                true,
            ),
            (
                PhaseGroup::PostcombatMain,
                Phase::BeginCombat,
                &[Phase::PostCombatMain],
                true,
            ),
            // Precombat main.
            (PhaseGroup::PrecombatMain, Phase::Upkeep, &[], false),
            (
                PhaseGroup::PrecombatMain,
                Phase::PreCombatMain,
                &[Phase::PreCombatMain],
                false,
            ),
            (
                PhaseGroup::PrecombatMain,
                Phase::BeginCombat,
                &[Phase::PreCombatMain],
                true,
            ),
            // Fail closed, even with nothing begun.
            (PhaseGroup::Beginning, Phase::Upkeep, &[], true),
            (PhaseGroup::Ending, Phase::PreCombatMain, &[], true),
            (PhaseGroup::Ending, Phase::End, &[Phase::End], true),
        ];
        for (group, phase, begun, ended) in rows {
            assert_eq!(
                first_phase_of_turn_has_ended(&at(phase, begun), group),
                ended,
                "{group:?} in {phase:?} after {begun:?}"
            );
        }
    }

    /// CR 103.8a: the turn-1 draw skip applies only to the starting player's
    /// FIRST (natural) draw step. An inserted beginning phase's draw step
    /// (`extra_phase_resume` non-empty) must still perform the turn-based draw,
    /// even on turn 1 in a 2-player game (Temple of Atropos as the starting plane).
    #[test]
    fn inserted_beginning_phase_draw_not_skipped_on_first_turn() {
        let mut state = setup(); // 2-player, turn_number = 1
        state.phase = Phase::Draw;
        state.active_player = PlayerId(0);
        // Simulate being inside an inserted beginning phase.
        state.extra_phase_resume = vec![InsertedPhaseResume {
            anchor: Phase::PostCombatMain,
            segment: TurnSegment::Phase(PhaseGroup::Beginning),
            entry: ExtraPhaseId::default(),
        }];

        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card".to_string(),
            Zone::Library,
        );

        let mut events = Vec::new();
        auto_advance(&mut state, &mut events);

        assert!(
            state.players[0].hand.contains(&id),
            "CR 103.8a: an inserted beginning phase's draw must not be skipped",
        );
        assert!(!state.players[0].library.contains(&id));
    }

    fn scheduled(anchor: Phase, segment: TurnSegment) -> ExtraPhase {
        ExtraPhase {
            anchor,
            segment,
            attacker_restriction: None,
            attacker_restriction_source: None,
            id: ExtraPhaseId::default(),
        }
    }

    /// Advances `hops` times, recording each step entered.
    fn advance_recording(state: &mut GameState, hops: usize) -> Vec<Phase> {
        let mut events = Vec::new();
        (0..hops)
            .map(|_| {
                advance_phase(state, &mut events);
                state.phase
            })
            .collect()
    }

    /// CR 500.10 + CR 500.8: an added upkeep step "after this phase" (combat)
    /// creates a beginning phase holding only that upkeep. When it ends, the turn
    /// continues as though end of combat had just ended: the second queued
    /// upkeep unit runs, then the postcombat main phase (Obeka's rulings).
    #[test]
    fn added_upkeep_units_after_end_combat_continue_to_postcombat_main() {
        let mut state = GameState {
            active_player: PlayerId(0),
            phase: Phase::EndCombat,
            ..Default::default()
        };
        state.extra_phases = vec![
            scheduled(Phase::EndCombat, TurnSegment::CreatedPhase(Phase::Upkeep)),
            scheduled(Phase::EndCombat, TurnSegment::CreatedPhase(Phase::Upkeep)),
        ];

        let mut sequence = advance_recording(&mut state, 1);
        assert_eq!(
            state.extra_phase_resume,
            vec![InsertedPhaseResume {
                anchor: Phase::EndCombat,
                segment: TurnSegment::CreatedPhase(Phase::Upkeep),
                entry: ExtraPhaseId::default(),
            }],
            "entering the added upkeep records its unit"
        );
        sequence.extend(advance_recording(&mut state, 2));

        assert_eq!(
            sequence,
            vec![Phase::Upkeep, Phase::Upkeep, Phase::PostCombatMain],
            "CR 500.10: both added upkeeps run, then the turn resumes after combat"
        );
        assert!(state.extra_phases.is_empty());
        assert!(state.extra_phase_resume.is_empty());
    }

    /// CR 500.9: an upkeep step added after the upkeep step (Paradox Haze) runs,
    /// then the draw step follows. No unit record survives into the draw step,
    /// which keeps the CR 103.8a first-turn draw gate correct.
    #[test]
    fn added_upkeep_step_after_upkeep_continues_to_draw() {
        let mut state = GameState {
            active_player: PlayerId(0),
            phase: Phase::Upkeep,
            ..Default::default()
        };
        state.extra_phases = vec![scheduled(Phase::Upkeep, TurnSegment::Step(Phase::Upkeep))];

        let sequence = advance_recording(&mut state, 2);

        assert_eq!(sequence, vec![Phase::Upkeep, Phase::Draw]);
        assert!(
            state.extra_phase_resume.is_empty(),
            "no unit record at the natural draw step"
        );
        assert!(state.extra_phases.is_empty());
    }

    /// CR 500.8 + CR 500.10 + CR 501.1: a whole beginning phase and an upkeep
    /// unit queued after the same step run newest first, each continuing as
    /// though the anchor had just ended, then the anchor's successor follows.
    #[test]
    fn mixed_units_after_one_anchor_run_newest_first() {
        let mut state = GameState {
            active_player: PlayerId(0),
            phase: Phase::EndCombat,
            ..Default::default()
        };
        state.extra_phases = vec![
            scheduled(Phase::EndCombat, TurnSegment::Phase(PhaseGroup::Beginning)),
            scheduled(Phase::EndCombat, TurnSegment::CreatedPhase(Phase::Upkeep)),
        ];

        let sequence = advance_recording(&mut state, 5);

        assert_eq!(
            sequence,
            vec![
                Phase::Upkeep,
                Phase::Untap,
                Phase::Upkeep,
                Phase::Draw,
                Phase::PostCombatMain,
            ]
        );
        assert!(state.extra_phases.is_empty());
        assert!(state.extra_phase_resume.is_empty());
    }

    /// CR 500.10 + CR 500.11 + CR 502.3: a phase created to hold only an untap
    /// step (Untap, Upkeep, Draw's first mode) untaps the active player's
    /// permanents. Its upkeep and draw steps are skipped, so the turn continues
    /// as though the phase it was added after had just ended.
    #[test]
    fn created_untap_step_untaps_then_continues_after_its_anchor() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.phase = Phase::PreCombatMain;
        let land = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&land).unwrap().tapped = true;
        state.extra_phases = vec![scheduled(
            Phase::PreCombatMain,
            TurnSegment::CreatedPhase(Phase::Untap),
        )];

        let mut events = Vec::new();
        advance_phase(&mut state, &mut events);
        assert_eq!(state.phase, Phase::Untap, "the created phase begins");
        assert_eq!(
            state.extra_phase_resume,
            vec![InsertedPhaseResume {
                anchor: Phase::PreCombatMain,
                segment: TurnSegment::CreatedPhase(Phase::Untap),
                entry: ExtraPhaseId::default(),
            }],
            "reach guard: the created phase is the unit in progress"
        );

        assert!(matches!(
            begin_untap_step(&mut state, &mut events),
            UntapCompletion::Advanced
        ));
        assert!(
            !state.objects[&land].tapped,
            "CR 502.3: the untap step untaps"
        );
        assert_eq!(
            state.phase,
            Phase::BeginCombat,
            "CR 500.10: no upkeep or draw step follows; the turn continues after the \
             precombat main phase"
        );
        assert!(state.extra_phase_resume.is_empty());
        assert_eq!(state.turn_number, 1, "the turn does not end");
    }

    /// CR 500.10 + CR 504.1 + CR 103.8a: a phase created to hold only a draw
    /// step (Untap, Upkeep, Draw's third mode) draws, even on the starting
    /// player's first turn of a two-player game: the draw step that player skips
    /// is the turn's natural one.
    #[test]
    fn created_draw_step_draws_on_the_first_turn() {
        let mut state = setup(); // 2-player, turn_number = 1
        state.active_player = PlayerId(0);
        state.phase = Phase::PreCombatMain;
        state.extra_phases = vec![scheduled(
            Phase::PreCombatMain,
            TurnSegment::CreatedPhase(Phase::Draw),
        )];
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card".to_string(),
            Zone::Library,
        );

        let mut events = Vec::new();
        advance_phase(&mut state, &mut events);
        assert_eq!(state.phase, Phase::Draw, "the created phase begins");
        auto_advance(&mut state, &mut events);
        assert!(
            state.players[0].hand.contains(&card),
            "CR 504.1: the created draw step draws"
        );

        // Sibling: the natural draw step of the same first turn is skipped.
        let mut natural = setup();
        natural.active_player = PlayerId(0);
        natural.phase = Phase::Draw;
        let kept = create_object(
            &mut natural,
            CardId(1),
            PlayerId(0),
            "Card".to_string(),
            Zone::Library,
        );
        auto_advance(&mut natural, &mut Vec::new());
        assert_eq!(
            natural.phase,
            Phase::PreCombatMain,
            "reach: the turn moved past its draw step"
        );
        assert!(
            natural.players[0].library.contains(&kept),
            "CR 103.8a: the natural first draw step is skipped"
        );
    }

    /// CR 702.42b + CR 500.8 + CR 500.10: an entwined Untap, Upkeep, Draw
    /// creates a phase for each mode in the order written (untap, upkeep,
    /// draw), each after the same phase. The most recently created occurs
    /// first, so the draw step runs, then the upkeep step, then the untap step,
    /// and the turn then continues after that phase.
    #[test]
    fn created_single_step_phases_after_one_phase_run_newest_first() {
        let mut state = GameState {
            active_player: PlayerId(0),
            phase: Phase::PreCombatMain,
            ..Default::default()
        };
        state.extra_phases = [Phase::Untap, Phase::Upkeep, Phase::Draw]
            .map(|step| scheduled(Phase::PreCombatMain, TurnSegment::CreatedPhase(step)))
            .to_vec();

        let sequence = advance_recording(&mut state, 4);

        assert_eq!(
            sequence,
            vec![Phase::Draw, Phase::Upkeep, Phase::Untap, Phase::BeginCombat,]
        );
        assert!(state.extra_phases.is_empty());
        assert!(state.extra_phase_resume.is_empty());
    }

    /// CR 500.8: when an added beginning phase ends, an older insert of any kind
    /// queued after the same anchor runs next rather than being orphaned.
    #[test]
    fn insert_queued_after_a_finished_units_anchor_runs_next() {
        let mut state = GameState {
            active_player: PlayerId(0),
            phase: Phase::PostCombatMain,
            ..Default::default()
        };
        state.extra_phases = vec![
            scheduled(
                Phase::PostCombatMain,
                TurnSegment::Phase(PhaseGroup::Combat),
            ),
            scheduled(
                Phase::PostCombatMain,
                TurnSegment::Phase(PhaseGroup::Beginning),
            ),
        ];

        let sequence = advance_recording(&mut state, 4);

        assert_eq!(
            sequence,
            vec![Phase::Untap, Phase::Upkeep, Phase::Draw, Phase::BeginCombat]
        );
        assert!(state.extra_phases.is_empty());
        // CR 500.8 + CR 506.1: the added combat is an inserted unit in progress.
        assert_eq!(
            state.extra_phase_resume,
            vec![InsertedPhaseResume {
                anchor: Phase::PostCombatMain,
                segment: TurnSegment::Phase(PhaseGroup::Combat),
                entry: ExtraPhaseId::default(),
            }]
        );

        let sequence = advance_recording(&mut state, 5);
        assert_eq!(
            sequence,
            vec![
                Phase::DeclareAttackers,
                Phase::DeclareBlockers,
                Phase::CombatDamage,
                Phase::EndCombat,
                Phase::End,
            ]
        );
        assert!(state.extra_phase_resume.is_empty());
    }

    /// CR 500.9 + CR 500.10: an upkeep step added inside an added beginning phase
    /// unwinds only its own unit when it ends; the outer unit's draw step still
    /// runs before the turn resumes after the outer anchor.
    #[test]
    fn nested_upkeep_unit_inside_beginning_phase_unwinds_lifo() {
        let outer = InsertedPhaseResume {
            anchor: Phase::PostCombatMain,
            segment: TurnSegment::Phase(PhaseGroup::Beginning),
            entry: ExtraPhaseId::default(),
        };
        let mut state = GameState {
            active_player: PlayerId(0),
            phase: Phase::Upkeep,
            ..Default::default()
        };
        state.extra_phase_resume = vec![outer];
        state.extra_phases = vec![scheduled(Phase::Upkeep, TurnSegment::Step(Phase::Upkeep))];

        let mut sequence = advance_recording(&mut state, 2);
        assert_eq!(
            state.extra_phase_resume,
            vec![outer],
            "only the inner unit unwinds at the added upkeep"
        );
        sequence.extend(advance_recording(&mut state, 1));

        assert_eq!(sequence, vec![Phase::Upkeep, Phase::Draw, Phase::End]);
        assert!(state.extra_phases.is_empty());
        assert!(state.extra_phase_resume.is_empty());
    }

    /// CR 500.9 + CR 500.10: an upkeep step added after the final upkeep of an
    /// added upkeep unit runs before that unit ends (the step insert is taken
    /// before the unit record). When the inner unit ends, the outer unit's final
    /// step has also just ended, so both records unwind in one hop and the turn
    /// resumes after the outer anchor.
    #[test]
    fn step_added_during_a_units_final_step_runs_before_the_unit_ends() {
        let mut state = GameState {
            active_player: PlayerId(0),
            phase: Phase::Upkeep,
            ..Default::default()
        };
        state.extra_phase_resume = vec![InsertedPhaseResume {
            anchor: Phase::EndCombat,
            segment: TurnSegment::CreatedPhase(Phase::Upkeep),
            entry: ExtraPhaseId::default(),
        }];
        state.extra_phases = vec![scheduled(Phase::Upkeep, TurnSegment::Step(Phase::Upkeep))];

        let sequence = advance_recording(&mut state, 2);

        assert_eq!(sequence, vec![Phase::Upkeep, Phase::PostCombatMain]);
        assert!(state.extra_phases.is_empty());
        assert!(state.extra_phase_resume.is_empty());
    }

    /// The whole-combat step sequence of one combat phase with attackers (CR 506.1).
    const COMBAT: [Phase; 5] = [
        Phase::BeginCombat,
        Phase::DeclareAttackers,
        Phase::DeclareBlockers,
        Phase::CombatDamage,
        Phase::EndCombat,
    ];

    /// CR 500.8 + CR 506.1: a combat added after the precombat main phase runs
    /// directly after it; when that combat ends, the turn continues as though the
    /// precombat main phase had just ended, so the natural combat follows (Moraug
    /// ruling: "the additional combat phase will happen before your regular
    /// combat phase").
    #[test]
    fn added_combat_after_precombat_main_runs_before_the_natural_combat() {
        let mut state = GameState {
            active_player: PlayerId(0),
            phase: Phase::PreCombatMain,
            ..Default::default()
        };
        state.extra_phases = vec![scheduled(
            Phase::PreCombatMain,
            TurnSegment::Phase(PhaseGroup::Combat),
        )];

        let mut sequence = advance_recording(&mut state, 1);
        assert_eq!(
            state.extra_phase_resume,
            vec![InsertedPhaseResume {
                anchor: Phase::PreCombatMain,
                segment: TurnSegment::Phase(PhaseGroup::Combat),
                entry: ExtraPhaseId::default(),
            }],
            "entering the added combat records its unit"
        );
        sequence.extend(advance_recording(&mut state, 10));

        let expected: Vec<Phase> = COMBAT
            .iter()
            .chain(COMBAT.iter())
            .copied()
            .chain([Phase::PostCombatMain])
            .collect();
        assert_eq!(sequence, expected);
        assert_eq!(state.steps_started_this_turn.count(Phase::BeginCombat), 2);
        assert!(state.extra_phases.is_empty());
        assert!(state.extra_phase_resume.is_empty());
    }

    /// CR 500.8 + CR 505.1a: an additional combat followed by an additional main
    /// phase after the postcombat main phase runs once, then the end step (Full
    /// Throttle / Relentless Assault rulings: no further main phase).
    #[test]
    fn added_combat_and_main_after_postcombat_main_run_once_then_the_end_step() {
        let mut state = GameState {
            active_player: PlayerId(0),
            phase: Phase::PostCombatMain,
            ..Default::default()
        };
        state.extra_phases = vec![
            scheduled(
                Phase::PostCombatMain,
                TurnSegment::Phase(PhaseGroup::PostcombatMain),
            ),
            scheduled(
                Phase::PostCombatMain,
                TurnSegment::Phase(PhaseGroup::Combat),
            ),
        ];

        let sequence = advance_recording(&mut state, 7);

        let expected: Vec<Phase> = COMBAT
            .iter()
            .copied()
            .chain([Phase::PostCombatMain, Phase::End])
            .collect();
        assert_eq!(sequence, expected);
        assert_eq!(
            state.steps_started_this_turn.count(Phase::PostCombatMain),
            1
        );
        assert!(state.extra_phases.is_empty());
        assert!(state.extra_phase_resume.is_empty());
    }

    /// CR 500.8 + CR 505.1a: Relentless Assault resolving in the precombat main
    /// phase adds a combat and a main phase directly after it; the natural combat
    /// and the natural postcombat main phase still follow.
    #[test]
    fn added_combat_and_main_after_precombat_main_keep_the_natural_combat() {
        let mut state = GameState {
            active_player: PlayerId(0),
            phase: Phase::PreCombatMain,
            ..Default::default()
        };
        state.extra_phases = vec![
            scheduled(
                Phase::PreCombatMain,
                TurnSegment::Phase(PhaseGroup::PostcombatMain),
            ),
            scheduled(Phase::PreCombatMain, TurnSegment::Phase(PhaseGroup::Combat)),
        ];

        let sequence = advance_recording(&mut state, 13);

        let expected: Vec<Phase> = COMBAT
            .iter()
            .copied()
            .chain([Phase::PostCombatMain])
            .chain(COMBAT)
            .chain([Phase::PostCombatMain, Phase::End])
            .collect();
        assert_eq!(sequence, expected);
        assert_eq!(state.steps_started_this_turn.count(Phase::BeginCombat), 2);
        assert!(state.extra_phases.is_empty());
        assert!(state.extra_phase_resume.is_empty());
    }

    /// CR 500.8 + CR 511.3: a combat added after end of combat (Aurelia) runs
    /// next, and when it ends the turn continues to the postcombat main phase.
    #[test]
    fn added_combat_after_end_of_combat_continues_to_postcombat_main() {
        let mut state = GameState {
            active_player: PlayerId(0),
            phase: Phase::EndCombat,
            ..Default::default()
        };
        state.extra_phases = vec![scheduled(
            Phase::EndCombat,
            TurnSegment::Phase(PhaseGroup::Combat),
        )];

        let sequence = advance_recording(&mut state, 6);

        let expected: Vec<Phase> = COMBAT
            .iter()
            .copied()
            .chain([Phase::PostCombatMain])
            .collect();
        assert_eq!(sequence, expected);
        assert!(state.extra_phases.is_empty());
        assert!(state.extra_phase_resume.is_empty());
    }

    /// CR 500.1 + CR 500.8 + CR 512.1: a beginning phase added after the cleanup
    /// step is part of this turn. Leaving the cleanup step enters it without
    /// starting the next turn; the next turn starts when it ends.
    #[test]
    fn beginning_phase_added_after_cleanup_stays_in_the_turn() {
        let mut state = setup();
        state.phase = Phase::Cleanup;
        state.active_player = PlayerId(0);
        let turn = state.turn_number;
        state.extra_phases = vec![scheduled(
            Phase::Cleanup,
            TurnSegment::Phase(PhaseGroup::Beginning),
        )];

        let sequence = advance_recording(&mut state, 3);
        assert_eq!(sequence, vec![Phase::Untap, Phase::Upkeep, Phase::Draw]);
        assert_eq!(state.turn_number, turn, "the added phase is in this turn");
        assert_eq!(state.active_player, PlayerId(0));

        let sequence = advance_recording(&mut state, 1);
        assert_eq!(sequence, vec![Phase::Untap]);
        assert_eq!(state.turn_number, turn + 1, "the next turn starts after it");
        assert_eq!(state.active_player, PlayerId(1));
        assert!(state.extra_phases.is_empty());
        assert!(state.extra_phase_resume.is_empty());
    }

    /// CR 500.1 + CR 500.8 + CR 512.1: when a unit added after the cleanup step
    /// ends, the turn ends. It is not followed by a replay of this turn from the
    /// postcombat main phase.
    #[test]
    fn unit_added_after_cleanup_ends_the_turn_when_it_ends() {
        let mut state = setup();
        state.phase = Phase::Cleanup;
        state.active_player = PlayerId(0);
        let turn = state.turn_number;
        state.extra_phases = vec![scheduled(
            Phase::Cleanup,
            TurnSegment::Phase(PhaseGroup::Combat),
        )];

        let sequence = advance_recording(&mut state, 5);
        assert_eq!(sequence, COMBAT.to_vec());
        assert_eq!(state.turn_number, turn);

        let sequence = advance_recording(&mut state, 1);
        assert_eq!(sequence, vec![Phase::Untap]);
        assert_eq!(state.turn_number, turn + 1);
        assert_eq!(state.active_player, PlayerId(1));
        assert!(state.extra_phase_resume.is_empty());
    }

    /// CR 500.1 + CR 500.8 + CR 512.1: leaving the final step of a unit added
    /// after the cleanup step ends the turn, so it is a turn boundary. While a
    /// popped resolution carrier is live, that transition defers without
    /// touching the turn, as leaving the cleanup step does; a leave that does not
    /// end the turn still proceeds.
    #[test]
    fn turn_ending_leave_of_a_unit_added_after_cleanup_defers_while_a_carrier_is_live() {
        let mut state = setup();
        state.phase = Phase::Cleanup;
        state.active_player = PlayerId(0);
        let turn = state.turn_number;
        state.extra_phases = vec![scheduled(
            Phase::Cleanup,
            TurnSegment::Phase(PhaseGroup::Combat),
        )];
        let sequence = advance_recording(&mut state, 4);
        assert_eq!(sequence, COMBAT[..4].to_vec());
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(500),
            source_id: ObjectId(500),
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: ObjectId(500),
                ability: Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    vec![],
                    ObjectId(500),
                    PlayerId(0),
                )),
            },
        });
        assert!(phase_transition_requires_settlement(&state));

        // Reach guard: combat damage -> end of combat stays in the turn, so the
        // live carrier does not hold it back.
        let mut events = Vec::new();
        assert!(matches!(
            advance_phase_once(&mut state, &mut events),
            AdvancePhaseOnce::Entry(_)
        ));
        assert_eq!(state.phase, Phase::EndCombat);

        let mut events = Vec::new();
        assert!(matches!(
            advance_phase_once(&mut state, &mut events),
            AdvancePhaseOnce::Deferred
        ));
        assert_eq!(state.phase, Phase::EndCombat);
        assert_eq!(state.turn_number, turn);
        assert_eq!(state.active_player, PlayerId(0));
        assert_eq!(state.extra_phase_resume.len(), 1, "the unit is still open");
        assert!(events.is_empty());
    }

    /// CR 500.8 + CR 500.9 + CR 500.10: an untap step begins a turn exactly
    /// when no added unit is open. A turn's own untap step has none, including
    /// the first one after a turn whose cleanup step was followed by an added
    /// unit; every added untap step has one.
    #[test]
    fn an_untap_step_begins_a_turn_exactly_when_no_added_unit_is_open() {
        let untap_at = |state: &mut GameState| {
            advance_phase_once(state, &mut Vec::new());
            assert_eq!(
                state.phase,
                Phase::Untap,
                "reach guard: an untap step began"
            );
        };
        let at = |phase: Phase| {
            let mut state = setup();
            state.turn_number = 2;
            state.phase = phase;
            state
        };

        let mut natural = at(Phase::Cleanup);
        untap_at(&mut natural);
        assert!(!in_added_unit(&natural), "a turn's own untap step");

        for segment in [
            TurnSegment::CreatedPhase(Phase::Untap),
            TurnSegment::Phase(PhaseGroup::Beginning),
        ] {
            let mut state = at(Phase::Cleanup);
            state.extra_phases = vec![scheduled(Phase::Cleanup, segment)];
            untap_at(&mut state);
            assert!(
                in_added_unit(&state),
                "{segment:?} added after the cleanup step"
            );
            while state.turn_number == 2 {
                advance_phase_once(&mut state, &mut Vec::new());
            }
            assert_eq!(
                state.phase,
                Phase::Untap,
                "reach guard: the next turn began"
            );
            assert!(!in_added_unit(&state), "the turn after {segment:?}");
        }

        for (anchor, segment) in [
            (
                Phase::PreCombatMain,
                TurnSegment::CreatedPhase(Phase::Untap),
            ),
            (
                Phase::PostCombatMain,
                TurnSegment::Phase(PhaseGroup::Beginning),
            ),
            (Phase::Untap, TurnSegment::Step(Phase::Untap)),
        ] {
            let mut state = at(anchor);
            state.extra_phases = vec![scheduled(anchor, segment)];
            untap_at(&mut state);
            assert!(in_added_unit(&state), "{segment:?} added after {anchor:?}");
        }
    }

    /// What P0's next turn beginning ends or arms, read off `state`.
    #[derive(Debug, PartialEq)]
    struct NextTurnDurations {
        until_next_turn_effects: usize,
        end_of_next_turn_effect: Duration,
        goaded: bool,
        detained: bool,
        delayed_triggers: usize,
        replacements: usize,
        damage_replacements: usize,
        next_turn_restrictions: usize,
        end_of_next_turn_restriction: RestrictionExpiry,
        phased_out: bool,
        permissions: Vec<Option<Duration>>,
    }

    fn impulse_permission(duration: Duration, granted_to: PlayerId) -> CastingPermission {
        CastingPermission::PlayFromExile {
            graveyard_replacement: None,
            provenance: PlayFromExileProvenance::Impulse,
            mode: CardPlayMode::Play,
            duration,
            granted_to,
            frequency: CastFrequency::Unlimited,
            source_id: None,
            invalidation: None,
            source_name: None,
            exiled_by_ability_controller: None,
            mana_spend_permission: None,
            card_filter: None,
            single_use_group: None,
            single_use: false,
            cast_cost_modifier: None,
            alt_ability_cost: None,
            without_paying_mana_cost: false,
            land_enter_tapped: EtbTapState::Unspecified,
            play_window: None,
        }
    }

    fn exile_with_next_turn_permission(state: &mut GameState, grantee: PlayerId) -> ObjectId {
        let exiled = create_object(state, CardId(2), grantee, "Exiled".to_string(), Zone::Exile);
        let duration = Duration::UntilEndOfNextTurnOf {
            player: PlayerScope::Controller,
        };
        state
            .objects
            .get_mut(&exiled)
            .unwrap()
            .casting_permissions
            .push(impulse_permission(duration, grantee));
        exiled
    }

    #[test]
    fn delayed_trigger_next_turn_expiry_respects_its_boundary() {
        let mut state = setup();
        let controller = state.active_player;
        assert_delayed_trigger_next_turn_boundaries(&mut state, controller);
    }

    #[test]
    fn delayed_trigger_next_turn_expiry_uses_the_controllers_shared_turn() {
        let mut state = GameState::new(crate::types::FormatConfig::two_headed_giant(), 4, 42);
        // CR 805.4a: P1 is on P0's active team and shares its turn.
        assert_eq!(state.active_player, PlayerId(0));
        assert_delayed_trigger_next_turn_boundaries(&mut state, PlayerId(1));
    }

    fn assert_delayed_trigger_next_turn_boundaries(state: &mut GameState, controller: PlayerId) {
        let source = create_object(
            state,
            CardId(1),
            controller,
            "Source".to_owned(),
            Zone::Battlefield,
        );
        for ends in [NextTurnExpiryBoundary::Start, NextTurnExpiryBoundary::End] {
            state.delayed_triggers.push(DelayedTrigger::new(
                DelayedTriggerCondition::WheneverEvent {
                    trigger: Box::new(TriggerDefinition::new(TriggerMode::SpellCast)),
                    expiry: WheneverEventExpiry::UntilControllersNextTurn {
                        after: TurnGate::After(state.turn_number),
                        ends,
                    },
                },
                Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    vec![],
                    source,
                    controller,
                )),
                controller,
                source,
                false,
            ));
        }
        let mut events = Vec::new();
        state.phase = Phase::Cleanup;
        execute_cleanup(state, &mut events);
        assert_eq!(state.delayed_triggers.len(), 2);

        // CR 611.2a + CR 603.7b: the first committed turn start is the
        // opposing turn; the controller's deadline has not arrived yet, so both
        // boundaries remain.
        let first_turn = state.turn_number + 1;
        cross_turn_boundary(state, &mut events);
        assert_ne!(
            state.active_player, controller,
            "reach guard: the first committed turn is the opponent's, not the controller's"
        );
        assert_eq!(state.turn_number, first_turn, "the first turn committed");
        assert_eq!(
            state.delayed_triggers.len(),
            2,
            "the controller's turn has not begun yet"
        );

        // The second committed transition starts the controller's (shared) turn:
        // the `Start` boundary expires while `End` waits for cleanup (CR 514.2).
        let second_turn = state.turn_number + 1;
        cross_turn_boundary(state, &mut events);
        assert!(
            delayed_trigger_controller_turn(state, controller, state.active_player),
            "reach guard: the controller's next (possibly shared) turn began"
        );
        assert_eq!(state.turn_number, second_turn, "the second turn committed");
        assert_eq!(state.delayed_triggers.len(), 1);
        assert!(matches!(
            state.delayed_triggers[0].condition,
            DelayedTriggerCondition::WheneverEvent {
                expiry: WheneverEventExpiry::UntilControllersNextTurn {
                    ends: NextTurnExpiryBoundary::End,
                    ..
                },
                ..
            }
        ));
        state.phase = Phase::Cleanup;
        execute_cleanup(state, &mut events);
        assert!(state.delayed_triggers.is_empty());
    }

    /// P0's untap step on turn 3, with one of each duration whose deadline is
    /// P0's next turn in place, plus a play permission that lasts until the
    /// next untap step. Returns the state and the objects to read.
    fn next_turn_durations_board() -> (GameState, ObjectId, ObjectId) {
        let mut state = setup();
        state.turn_number = 3;
        state.active_player = PlayerId(0);
        state.phase = Phase::Untap;
        let foe = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Foe".to_string(),
            Zone::Battlefield,
        );
        let exiled = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Exiled".to_string(),
            Zone::Exile,
        );
        for duration in [
            Duration::UntilNextTurnOf {
                player: PlayerScope::Controller,
            },
            Duration::UntilEndOfNextTurnOf {
                player: PlayerScope::Controller,
            },
        ] {
            state.add_transient_continuous_effect(
                foe,
                PlayerId(0),
                duration,
                TargetFilter::SpecificObject { id: foe },
                vec![ContinuousModification::AddPower { value: 1 }],
                None,
            );
        }
        let obj = state.objects.get_mut(&foe).unwrap();
        obj.goaded_by.insert(PlayerId(0));
        obj.detained_by.insert(PlayerId(0));
        // CR 603.7b: installed on P0's previous turn.
        state.delayed_triggers.push(DelayedTrigger::new(
            DelayedTriggerCondition::WheneverEvent {
                trigger: Box::new(TriggerDefinition::new(TriggerMode::DamageDone)),
                expiry: WheneverEventExpiry::UntilControllersNextTurn {
                    after: TurnGate::After(1),
                    ends: NextTurnExpiryBoundary::Start,
                },
            },
            Box::new(ResolvedAbility::new(Effect::NoOp, vec![], foe, PlayerId(0))),
            PlayerId(0),
            foe,
            false,
        ));
        let mut shield = ReplacementDefinition::new(ReplacementEvent::DamageDone);
        shield.expiry = Some(RestrictionExpiry::UntilPlayerNextTurn {
            player: PlayerId(0),
        });
        state
            .objects
            .get_mut(&foe)
            .unwrap()
            .replacement_definitions
            .push(shield.clone());
        state.pending_damage_replacements.push(shield);
        for expiry in [
            RestrictionExpiry::UntilPlayerNextTurn {
                player: PlayerId(0),
            },
            RestrictionExpiry::UntilEndOfNextTurnOf {
                player: PlayerId(0),
            },
        ] {
            state.restrictions.push(GameRestriction::ProhibitActivity {
                source: foe,
                affected_players: RestrictionPlayerScope::OpponentsOfSourceController,
                expiry,
                activity: ProhibitedActivity::CastOnlyFromZones {
                    allowed_zones: vec![Zone::Hand],
                },
            });
        }
        crate::game::phasing::phase_out_player(&mut state, PlayerId(0), &mut Vec::new());
        for duration in [
            Duration::UntilNextTurnOf {
                player: PlayerScope::Controller,
            },
            Duration::UntilEndOfNextTurnOf {
                player: PlayerScope::Controller,
            },
            Duration::UntilNextStepOf {
                step: Phase::Untap,
                player: PlayerScope::AnyTurn,
            },
        ] {
            state
                .objects
                .get_mut(&exiled)
                .unwrap()
                .casting_permissions
                .push(impulse_permission(duration, PlayerId(0)));
        }
        (state, foe, exiled)
    }

    fn next_turn_durations(
        state: &GameState,
        foe: ObjectId,
        exiled: ObjectId,
    ) -> NextTurnDurations {
        let restriction_expiries: Vec<RestrictionExpiry> = state
            .restrictions
            .iter()
            .filter_map(|restriction| match restriction {
                GameRestriction::ProhibitActivity { expiry, .. } => Some(expiry.clone()),
                GameRestriction::DamagePreventionDisabled { .. }
                | GameRestriction::CantEnterBattlefieldFrom { .. } => None,
            })
            .collect();
        let until_next_turn = |expiry: &Option<RestrictionExpiry>| {
            matches!(expiry, Some(RestrictionExpiry::UntilPlayerNextTurn { .. }))
        };
        NextTurnDurations {
            until_next_turn_effects: state
                .transient_continuous_effects
                .iter()
                .filter(|effect| matches!(effect.duration, Duration::UntilNextTurnOf { .. }))
                .count(),
            end_of_next_turn_effect: state
                .transient_continuous_effects
                .iter()
                .map(|effect| effect.duration.clone())
                .find(|duration| !matches!(duration, Duration::UntilNextTurnOf { .. }))
                .expect("the end-of-next-turn effect is never removed at an untap step"),
            goaded: state.objects[&foe].goaded_by.contains(&PlayerId(0)),
            detained: state.objects[&foe].detained_by.contains(&PlayerId(0)),
            delayed_triggers: state.delayed_triggers.len(),
            replacements: state.objects[&foe]
                .replacement_definitions
                .as_slice()
                .iter()
                .filter(|r| until_next_turn(&r.expiry))
                .count(),
            damage_replacements: state
                .pending_damage_replacements
                .iter()
                .filter(|r| until_next_turn(&r.expiry))
                .count(),
            next_turn_restrictions: restriction_expiries
                .iter()
                .filter(|expiry| matches!(expiry, RestrictionExpiry::UntilPlayerNextTurn { .. }))
                .count(),
            end_of_next_turn_restriction: restriction_expiries
                .into_iter()
                .find(|expiry| !matches!(expiry, RestrictionExpiry::UntilPlayerNextTurn { .. }))
                .expect("the end-of-next-turn restriction is never removed at an untap step"),
            phased_out: state.players[0].is_phased_out(),
            permissions: state.objects[&exiled]
                .casting_permissions
                .iter()
                .map(|permission| permission.lifetime().duration.cloned())
                .collect(),
        }
    }

    /// CR 611.2a + CR 500.10: an untap step an effect added begins no turn, so
    /// nothing whose deadline is P0's next turn ends in it — the "until your
    /// next turn" effect, goad (CR 701.15a), detain (CR 701.35a), the delayed
    /// trigger (CR 603.7b), the replacement and damage replacement, the
    /// restriction, the player's phase-in, and the "until your next turn"
    /// permission; the "until the end of your next turn" effect, restriction
    /// and permission stay unarmed. CR 500.4: the permission that lasts until
    /// the next untap step still ends there.
    ///
    /// The added-untap arm keeps no turn-start retirement or arming — only the
    /// untap-step permission prune. The natural arm crosses the committed turn
    /// boundary (`cross_turn_boundary`): `begin_next_turn` arms the restriction
    /// and the permission, and `finish_enter_phase` retires the TCE, goad/detain
    /// and delayed trigger and arms the end-of-next-turn effect after the
    /// outgoing cleanup's mana drain; the opening untap then
    /// expires the untap-seam deadlines (replacements, shields,
    /// `UntilPlayerNextTurn` restrictions and stale permissions) while leaving
    /// the armed `EndOfTurn` marker and armed permission.
    #[test]
    fn an_added_untap_step_ends_and_arms_no_next_turn_duration() {
        let (mut added, foe, exiled) = next_turn_durations_board();
        added.extra_phase_resume = vec![InsertedPhaseResume {
            anchor: Phase::PreCombatMain,
            segment: TurnSegment::CreatedPhase(Phase::Untap),
            entry: ExtraPhaseId::default(),
        }];
        execute_untap(&mut added, &mut Vec::new());
        assert_eq!(
            next_turn_durations(&added, foe, exiled),
            NextTurnDurations {
                until_next_turn_effects: 1,
                end_of_next_turn_effect: Duration::UntilEndOfNextTurnOf {
                    player: PlayerScope::Controller,
                },
                goaded: true,
                detained: true,
                delayed_triggers: 1,
                replacements: 1,
                damage_replacements: 1,
                next_turn_restrictions: 1,
                end_of_next_turn_restriction: RestrictionExpiry::UntilEndOfNextTurnOf {
                    player: PlayerId(0),
                },
                phased_out: true,
                permissions: vec![
                    Some(Duration::UntilNextTurnOf {
                        player: PlayerScope::Controller,
                    }),
                    Some(Duration::UntilEndOfNextTurnOf {
                        player: PlayerScope::Controller,
                    }),
                ],
            }
        );

        let (mut natural, foe, exiled) = next_turn_durations_board();
        // The board is set on P0's turn; hand the turn to P1 so crossing the
        // cleanup→Untap boundary commits P0's next real turn (CR 500.7).
        natural.active_player = PlayerId(1);
        cross_turn_boundary(&mut natural, &mut Vec::new());
        assert_eq!(
            natural.active_player,
            PlayerId(0),
            "reach guard: P0's next real turn began"
        );
        execute_untap(&mut natural, &mut Vec::new());
        assert_eq!(
            next_turn_durations(&natural, foe, exiled),
            NextTurnDurations {
                until_next_turn_effects: 0,
                end_of_next_turn_effect: Duration::UntilEndOfTurn,
                goaded: false,
                detained: false,
                delayed_triggers: 0,
                replacements: 0,
                damage_replacements: 0,
                next_turn_restrictions: 0,
                end_of_next_turn_restriction: RestrictionExpiry::EndOfTurn,
                phased_out: false,
                permissions: vec![Some(Duration::UntilEndOfTurn)],
            }
        );

        let (mut turn_start, _, exiled) = next_turn_durations_board();
        turn_start.active_player = PlayerId(1);
        start_next_turn(&mut turn_start, &mut Vec::new());
        assert_eq!(
            turn_start.active_player,
            PlayerId(0),
            "reach guard: P0's next real turn began"
        );
        let armed = turn_start
            .restrictions
            .iter()
            .filter_map(|restriction| match restriction {
                GameRestriction::ProhibitActivity { expiry, .. }
                    if !matches!(expiry, RestrictionExpiry::UntilPlayerNextTurn { .. }) =>
                {
                    Some(expiry.clone())
                }
                _ => None,
            })
            .next()
            .expect("the end-of-next-turn restriction is still present");
        assert_eq!(
            armed,
            RestrictionExpiry::EndOfTurn,
            "begin_next_turn arms the end-of-next-turn prohibition"
        );
        assert_eq!(
            turn_start.objects[&exiled].casting_permissions[1]
                .lifetime()
                .duration,
            Some(&Duration::UntilEndOfTurn),
            "begin_next_turn also arms the casting permission before untap"
        );
        execute_untap(&mut turn_start, &mut Vec::new());
        assert_eq!(turn_start.objects[&exiled].casting_permissions.len(), 1);
        assert!(execute_cleanup(&mut turn_start, &mut Vec::new()).is_none());
        assert!(turn_start.objects[&exiled].casting_permissions.is_empty());
    }

    fn prohibit_attack(player: PlayerId, expiry: RestrictionExpiry) -> GameRestriction {
        GameRestriction::ProhibitActivity {
            source: ObjectId(0),
            affected_players: RestrictionPlayerScope::SpecificPlayer(player),
            expiry,
            activity: ProhibitedActivity::Attack {
                defended: AttackTargetFilter::Player,
                protected_player: None,
                protected_scope: None,
            },
        }
    }

    fn prohibit_cast(player: PlayerId, expiry: RestrictionExpiry) -> GameRestriction {
        GameRestriction::ProhibitActivity {
            source: ObjectId(0),
            affected_players: RestrictionPlayerScope::SpecificPlayer(player),
            expiry,
            activity: ProhibitedActivity::CastSpells { spell_filter: None },
        }
    }

    fn specific_player_expiries(state: &GameState, player: PlayerId) -> Vec<RestrictionExpiry> {
        state
            .restrictions
            .iter()
            .filter_map(|restriction| match restriction {
                GameRestriction::ProhibitActivity {
                    affected_players: RestrictionPlayerScope::SpecificPlayer(affected),
                    expiry,
                    ..
                } if *affected == player => Some(expiry.clone()),
                _ => None,
            })
            .collect()
    }

    /// CR 514.2 + CR 805.4a: the arming pass matches the restricted SEAT through
    /// the shared-turn recipient, so a non-representative teammate's ban arms on
    /// the team's turn while an opponent's ban stays dormant. Individual-turn
    /// sides have no teammates, so only the active seat itself arms.
    #[test]
    fn arm_next_turn_restrictions_arms_the_active_side_only() {
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        // P0/P1 are team A (representative P0); P2/P3 are team B.
        state.active_player = PlayerId(0);
        state.restrictions.push(prohibit_attack(
            PlayerId(1),
            RestrictionExpiry::UntilEndOfNextTurnOf {
                player: PlayerId(1),
            },
        ));
        state.restrictions.push(prohibit_cast(
            PlayerId(1),
            RestrictionExpiry::UntilEndOfNextTurnOf {
                player: PlayerId(1),
            },
        ));
        state.restrictions.push(prohibit_attack(
            PlayerId(2),
            RestrictionExpiry::UntilEndOfNextTurnOf {
                player: PlayerId(2),
            },
        ));
        state
            .restrictions
            .push(GameRestriction::DamagePreventionDisabled {
                source: ObjectId(0),
                expiry: RestrictionExpiry::EndOfTurn,
                scope: None,
            });
        state.restrictions.push(prohibit_cast(
            PlayerId(1),
            RestrictionExpiry::UntilPlayerNextTurn {
                player: PlayerId(0),
            },
        ));

        arm_next_turn_restrictions(&mut state, PlayerId(0));

        assert_eq!(
            specific_player_expiries(&state, PlayerId(1)),
            vec![
                RestrictionExpiry::EndOfTurn,
                RestrictionExpiry::EndOfTurn,
                RestrictionExpiry::UntilPlayerNextTurn {
                    player: PlayerId(0),
                },
            ],
            "P1's next-turn prohibitions arm on the team's turn; the \
             UntilPlayerNextTurn marker belongs to another seam"
        );
        assert_eq!(
            specific_player_expiries(&state, PlayerId(2)),
            vec![RestrictionExpiry::UntilEndOfNextTurnOf {
                player: PlayerId(2),
            }],
            "the opponent's ban does not arm on team A's turn"
        );
        assert_eq!(
            state
                .restrictions
                .iter()
                .filter(|restriction| matches!(
                    restriction,
                    GameRestriction::DamagePreventionDisabled { .. }
                ))
                .count(),
            1,
            "the arming pass leaves non-prohibition restrictions in place"
        );

        arm_next_turn_restrictions(&mut state, PlayerId(0));
        assert_eq!(
            specific_player_expiries(&state, PlayerId(1)),
            vec![
                RestrictionExpiry::EndOfTurn,
                RestrictionExpiry::EndOfTurn,
                RestrictionExpiry::UntilPlayerNextTurn {
                    player: PlayerId(0),
                },
            ],
            "a second arming pass is a no-op (idempotence)"
        );

        let mut single = GameState::new_two_player(42);
        single.active_player = PlayerId(0);
        single.restrictions.push(prohibit_attack(
            PlayerId(1),
            RestrictionExpiry::UntilEndOfNextTurnOf {
                player: PlayerId(1),
            },
        ));
        single.restrictions.push(prohibit_attack(
            PlayerId(0),
            RestrictionExpiry::UntilEndOfNextTurnOf {
                player: PlayerId(0),
            },
        ));
        arm_next_turn_restrictions(&mut single, PlayerId(0));
        assert_eq!(
            specific_player_expiries(&single, PlayerId(1)),
            vec![RestrictionExpiry::UntilEndOfNextTurnOf {
                player: PlayerId(1),
            }],
            "an individual-turn side has no teammates: P1's ban waits for P1's turn"
        );
        assert_eq!(
            specific_player_expiries(&single, PlayerId(0)),
            vec![RestrictionExpiry::EndOfTurn],
            "the active seat's own ban arms"
        );
    }

    /// CR 500.11 + CR 614.10a: a fully skipped turn does not arm; the next real
    /// turn does. The call site sits after both turn-skip gates in
    /// `begin_next_turn`, so nothing scheduled for the skipped occurrence happens.
    #[test]
    fn skipped_turn_does_not_arm_but_the_next_real_turn_does() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.phase = Phase::PreCombatMain;
        state.turns_to_skip[1] = 1;
        state.restrictions.push(prohibit_attack(
            PlayerId(1),
            RestrictionExpiry::UntilEndOfNextTurnOf {
                player: PlayerId(1),
            },
        ));
        let exiled = exile_with_next_turn_permission(&mut state, PlayerId(1));
        let unarmed = Duration::UntilEndOfNextTurnOf {
            player: PlayerScope::Controller,
        };
        assert_eq!(
            state.objects[&exiled].casting_permissions[0]
                .lifetime()
                .duration,
            Some(&unarmed)
        );
        // CR 611.2a: a controller-keyed deadline for P1 and a P0-controlled
        // snapshot naming P1 — both end only when P1's real turn begins.
        let deadline_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Deadline Source".to_string(),
            Zone::Battlefield,
        );
        for (controller, duration) in [
            (
                PlayerId(1),
                Duration::UntilNextTurnOf {
                    player: PlayerScope::Controller,
                },
            ),
            (
                PlayerId(0),
                Duration::UntilNextTurnOf {
                    player: PlayerScope::SpecificPlayer { id: PlayerId(1) },
                },
            ),
        ] {
            assert!(
                state
                    .add_transient_continuous_effect(
                        deadline_source,
                        controller,
                        duration,
                        TargetFilter::SpecificObject {
                            id: deadline_source
                        },
                        vec![ContinuousModification::AddPower { value: 1 }],
                        None,
                    )
                    .is_some(),
                "reach guard: P1's turn-start deadline TCE installed"
            );
        }
        assert_eq!(
            state.transient_continuous_effects.len(),
            2,
            "reach guard: both turn-start deadlines installed"
        );

        cross_turn_boundary(&mut state, &mut Vec::new());
        assert_eq!(
            state.active_player,
            PlayerId(0),
            "reach guard: P1's skipped turn hands the turn back to P0"
        );
        assert_eq!(
            state.transient_continuous_effects.len(),
            2,
            "CR 500.11 + CR 614.10a: a skipped turn must not retire P1's turn-start deadlines"
        );
        assert_eq!(
            specific_player_expiries(&state, PlayerId(1)),
            vec![RestrictionExpiry::UntilEndOfNextTurnOf {
                player: PlayerId(1),
            }],
            "a skipped turn must not arm the prohibition"
        );
        assert_eq!(
            state.objects[&exiled].casting_permissions[0]
                .lifetime()
                .duration,
            Some(&unarmed),
            "a skipped turn must leave the casting permission unarmed"
        );

        cross_turn_boundary(&mut state, &mut Vec::new());
        assert_eq!(
            state.active_player,
            PlayerId(1),
            "reach guard: P1's next real turn began"
        );
        assert!(
            state.transient_continuous_effects.is_empty(),
            "CR 611.2a: P1's real turn's natural Untap entry retires both turn-start deadlines"
        );
        assert_eq!(
            specific_player_expiries(&state, PlayerId(1)),
            vec![RestrictionExpiry::EndOfTurn],
            "the real turn start arms the prohibition"
        );
        assert_eq!(
            state.objects[&exiled].casting_permissions[0]
                .lifetime()
                .duration,
            Some(&Duration::UntilEndOfTurn),
            "the real turn start arms the casting permission"
        );
    }

    /// CR 611.2a: `finish_enter_phase` retires target-scoped `UntilNextTurnOf`
    /// transient effects at the named player's natural Untap entry — not at the
    /// caster's or a third player's turn — in a 3-player game.
    #[test]
    fn turn_start_retires_target_scoped_turn_duration_on_targets_turn() {
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
        state.turn_number = 1;
        state.active_player = PlayerId(0);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Deadline Source".to_string(),
            Zone::Battlefield,
        );
        let p1_snapshot = Duration::UntilNextTurnOf {
            player: PlayerScope::SpecificPlayer { id: PlayerId(1) },
        };
        let controller_deadline = Duration::UntilNextTurnOf {
            player: PlayerScope::Controller,
        };
        let p2_snapshot = Duration::UntilNextTurnOf {
            player: PlayerScope::SpecificPlayer { id: PlayerId(2) },
        };
        for duration in [
            p1_snapshot.clone(),
            controller_deadline.clone(),
            p2_snapshot.clone(),
        ] {
            assert!(
                state
                    .add_transient_continuous_effect(
                        source,
                        PlayerId(0),
                        duration,
                        TargetFilter::SpecificObject { id: source },
                        vec![ContinuousModification::AddPower { value: 1 }],
                        None,
                    )
                    .is_some(),
                "reach guard: deadline TCE installed"
            );
        }
        assert_eq!(
            state.transient_continuous_effects.len(),
            3,
            "reach guard: all three deadlines installed"
        );
        let remaining = |state: &GameState| {
            state
                .transient_continuous_effects
                .iter()
                .map(|e| e.duration.clone())
                .collect::<Vec<_>>()
        };

        cross_turn_boundary(&mut state, &mut Vec::new());
        assert_eq!(
            (state.active_player, state.turn_number),
            (PlayerId(1), 2),
            "reach guard: P1's turn began"
        );
        assert_eq!(
            remaining(&state),
            vec![controller_deadline.clone(), p2_snapshot.clone()],
            "P1's turn start retires the P1 snapshot; P0's controller deadline and P2's snapshot survive"
        );

        cross_turn_boundary(&mut state, &mut Vec::new());
        assert_eq!(
            (state.active_player, state.turn_number),
            (PlayerId(2), 3),
            "reach guard: P2's turn began"
        );
        assert_eq!(
            remaining(&state),
            vec![controller_deadline.clone()],
            "P2's turn start retires the P2 snapshot; P0's controller deadline survives"
        );

        cross_turn_boundary(&mut state, &mut Vec::new());
        assert_eq!(
            (state.active_player, state.turn_number),
            (PlayerId(0), 4),
            "reach guard: P0's turn began"
        );
        assert!(
            remaining(&state).is_empty(),
            "P0's turn start retires the controller-keyed deadline"
        );
    }

    /// CR 611.2a + CR 702.26m + CR 502.1 + CR 603.7b: a skipped untap step still
    /// commits turn-start retirement at natural Untap entry (after the outgoing
    /// cleanup's mana drain) — the target-scoped `UntilNextTurnOf` TCE,
    /// goad/detain by the active player, and the active player's `ends: Start`
    /// delayed trigger all end — while phasing (permanent and player) and
    /// untapping stay gated on an actual untap step. The identical fixture
    /// without the skip phases in and untaps.
    #[test]
    fn skipped_untap_still_retires_turn_start_durations_without_phasing_in() {
        use crate::game::game_object::PhaseOutCause;

        fn stage(skip_untap: bool) -> (GameState, ObjectId, ObjectId) {
            let mut state = setup();
            state.turn_number = 1;
            state.active_player = PlayerId(0);
            state.phase = Phase::Cleanup;
            let phased = create_object(
                &mut state,
                CardId(1),
                PlayerId(1),
                "Phased".to_string(),
                Zone::Battlefield,
            );
            crate::game::phasing::phase_out_object(
                &mut state,
                phased,
                PhaseOutCause::Directly,
                &mut Vec::new(),
            );
            let tapped = create_object(
                &mut state,
                CardId(2),
                PlayerId(1),
                "Tapped".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&tapped).unwrap();
                obj.tapped = true;
                obj.goaded_by.insert(PlayerId(1));
                obj.detained_by.insert(PlayerId(1));
            }
            assert!(
                state
                    .add_transient_continuous_effect(
                        tapped,
                        PlayerId(0),
                        Duration::UntilNextTurnOf {
                            player: PlayerScope::SpecificPlayer { id: PlayerId(1) },
                        },
                        TargetFilter::SpecificObject { id: tapped },
                        vec![ContinuousModification::AddPower { value: 1 }],
                        None,
                    )
                    .is_some(),
                "reach guard: target-scoped turn-start TCE installed"
            );
            for controller in [PlayerId(1), PlayerId(0)] {
                state.delayed_triggers.push(DelayedTrigger::new(
                    DelayedTriggerCondition::WheneverEvent {
                        trigger: Box::new(TriggerDefinition::new(TriggerMode::DamageDone)),
                        expiry: WheneverEventExpiry::UntilControllersNextTurn {
                            after: TurnGate::After(1),
                            ends: NextTurnExpiryBoundary::Start,
                        },
                    },
                    Box::new(ResolvedAbility::new(
                        Effect::NoOp,
                        vec![],
                        tapped,
                        controller,
                    )),
                    controller,
                    tapped,
                    false,
                ));
            }
            crate::game::phasing::phase_out_player(&mut state, PlayerId(1), &mut Vec::new());
            if skip_untap {
                state.steps_to_skip[PlayerId(1).0 as usize].insert(Phase::Untap, 1);
            }
            (state, phased, tapped)
        }

        let (mut skipped, phased, tapped) = stage(true);
        assert!(
            skipped.objects[&phased].is_phased_out()
                && skipped.players[1].is_phased_out()
                && skipped.objects[&tapped].tapped,
            "reach guard: phased-out permanent/player, tapped permanent, and skip fixture installed"
        );
        assert_eq!(skipped.transient_continuous_effects.len(), 1);
        assert_eq!(skipped.delayed_triggers.len(), 2);

        let mut events = Vec::new();
        assert!(matches!(
            advance_phase_once(&mut skipped, &mut events),
            AdvancePhaseOnce::Entry(_)
        ));
        assert_eq!(
            (skipped.active_player, skipped.turn_number, skipped.phase),
            (PlayerId(1), 2, Phase::Untap),
            "reach guard: P1's turn committed and entered the untap step"
        );
        assert!(
            skipped.transient_continuous_effects.is_empty(),
            "CR 611.2a: natural Untap entry retires the target-scoped TCE even before a skipped untap"
        );
        assert!(
            skipped.objects[&tapped].goaded_by.is_empty()
                && skipped.objects[&tapped].detained_by.is_empty(),
            "CR 701.15a + CR 701.35a: P1's goad/detain expire at P1's turn start"
        );
        assert_eq!(
            skipped.delayed_triggers.len(),
            1,
            "CR 603.7b: P1's ends: Start trigger expires; P0's survives"
        );
        assert_eq!(
            skipped.delayed_triggers[0].controller,
            PlayerId(0),
            "the surviving delayed trigger is the P0-controlled one"
        );
        assert!(
            skipped.objects[&phased].is_phased_out() && skipped.players[1].is_phased_out(),
            "CR 702.26m: phasing does not run at turn start before the untap step"
        );

        let mut events = Vec::new();
        let waiting = auto_advance(&mut skipped, &mut events);
        assert_eq!(
            skipped.phase,
            Phase::Upkeep,
            "reach guard: the skipped untap step was passed into Upkeep (waiting {waiting:?})"
        );
        assert!(
            !skipped.steps_to_skip[PlayerId(1).0 as usize].contains_key(&Phase::Untap),
            "the one-shot untap skip was consumed"
        );
        assert!(
            skipped.objects[&phased].is_phased_out() && skipped.players[1].is_phased_out(),
            "CR 702.26m: the phased-out permanent and player remain out after the skipped untap"
        );
        assert!(
            skipped.objects[&tapped].tapped,
            "the tapped permanent stays tapped when the untap step is skipped"
        );

        // Positive sibling: the identical fixture without the skip phases in
        // and untaps through the real untap step.
        let (mut natural, phased, tapped) = stage(false);
        let mut events = Vec::new();
        assert!(matches!(
            advance_phase_once(&mut natural, &mut events),
            AdvancePhaseOnce::Entry(_)
        ));
        assert_eq!(
            (natural.active_player, natural.turn_number, natural.phase),
            (PlayerId(1), 2, Phase::Untap),
            "reach guard: P1's turn committed at Untap"
        );
        assert!(
            natural.transient_continuous_effects.is_empty(),
            "turn start retires the target-scoped TCE on the natural path too"
        );
        let mut events = Vec::new();
        let waiting = auto_advance(&mut natural, &mut events);
        assert_eq!(
            natural.phase,
            Phase::Upkeep,
            "reach guard: the natural untap step advanced into Upkeep (waiting {waiting:?})"
        );
        assert!(
            natural.objects[&phased].is_phased_in() && natural.players[1].is_phased_in(),
            "CR 502.1 + CR 702.26a: the phased-out permanent and player phase in during the natural untap step"
        );
        assert!(
            !natural.objects[&tapped].tapped,
            "the tapped permanent untaps during the natural untap step"
        );
        assert!(
            natural.transient_continuous_effects.is_empty(),
            "the TCE remains retired after the natural untap step"
        );
    }

    /// P0's untap step of a phase created after the cleanup step, so leaving it
    /// ends the turn (CR 500.1 + CR 500.8), with a popped resolution carrier
    /// live and a tapped permanent holding five stun counters (CR 122.1d: each
    /// untap removes one instead of untapping it).
    fn deferring_untap_board() -> (GameState, ObjectId) {
        let mut state = setup();
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        state.phase = Phase::Untap;
        state.extra_phase_resume = vec![InsertedPhaseResume {
            anchor: Phase::Cleanup,
            segment: TurnSegment::CreatedPhase(Phase::Untap),
            entry: ExtraPhaseId::default(),
        }];
        let stunned = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Stunned".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&stunned).unwrap();
        obj.tapped = true;
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Stun, 5);
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(500),
            source_id: ObjectId(500),
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: ObjectId(500),
                ability: Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    vec![],
                    ObjectId(500),
                    PlayerId(0),
                )),
            },
        });
        assert!(
            phase_transition_requires_settlement(&state),
            "reach guard: the carrier holds the turn boundary"
        );
        (state, stunned)
    }

    fn stun_counters(state: &GameState, id: ObjectId) -> u32 {
        state.objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Stun)
            .copied()
            .unwrap_or(0)
    }

    /// CR 502.3 + CR 500.5: completing an untap step whose leave defers reports
    /// the deferral. The untap ran once, the step is still in progress, and the
    /// settled retry leaves it without untapping again.
    #[test]
    fn an_untap_completion_whose_leave_defers_reports_the_deferral() {
        let (mut state, stunned) = deferring_untap_board();

        let completion = begin_untap_step(&mut state, &mut Vec::new());

        assert!(
            matches!(completion, UntapCompletion::LeaveDeferred),
            "got {completion:?}"
        );
        assert_eq!(stun_counters(&state, stunned), 4, "the untap ran once");
        assert_eq!((state.phase, state.turn_number), (Phase::Untap, 2));

        state.resolving_stack_entry = None;
        assert!(matches!(
            advance_phase_once(&mut state, &mut Vec::new()),
            AdvancePhaseOnce::Entry(_)
        ));
        assert_eq!((state.turn_number, state.active_player), (3, PlayerId(1)));
        assert_eq!(
            stun_counters(&state, stunned),
            4,
            "the retry leaves the step"
        );
    }

    /// CR 502.3 + CR 500.5: the turn interpreter stops at a deferred untap
    /// leave and reports it, rather than repeating the untap step's actions.
    /// One interpreter iteration is asserted directly, so a regression fails
    /// here instead of looping in `auto_advance_reporting_deferral`.
    #[test]
    fn the_interpreter_stops_at_a_deferred_untap_leave() {
        let (mut state, stunned) = deferring_untap_board();

        let step = auto_advance_once(&mut state, &mut Vec::new());

        assert!(matches!(step, AutoAdvanceStep::Deferred));
        assert_eq!(stun_counters(&state, stunned), 4, "the untap ran once");
        assert_eq!((state.phase, state.turn_number), (Phase::Untap, 2));
    }

    /// A tapped P0 permanent under a "may choose not to untap" static, so P0's
    /// untap step raises the untap choice for it (CR 502.3).
    fn optional_untap_permanent(state: &mut GameState) -> ObjectId {
        let optional = create_object(
            state,
            CardId(2),
            PlayerId(0),
            "Optional".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&optional).unwrap().tapped = true;
        install_may_choose_not_to_untap_static(state, optional);
        optional
    }

    /// Raises P0's untap-choice prompt for `optional_untap_permanent` on
    /// `state`, and answers it: `untap` says whether that permanent untaps.
    /// The answer completes the untap step.
    fn answer_untap_choice(state: &mut GameState, untap: bool) {
        let optional = optional_untap_permanent(state);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::UntapChoice {
            player: PlayerId(0),
            candidates: vec![optional],
            chosen_not_to_untap: Vec::new(),
            progress: UntapStepProgress::AfterTurnBasedActions,
        };
        apply(
            state,
            PlayerId(0),
            GameAction::ChooseUntap {
                object_id: optional,
                untap,
            },
        )
        .expect("the untap choice is accepted");
    }

    /// CR 502.3 + CR 608.2c + CR 502.4: an untap-choice answer whose leave
    /// defers settles the finished carrier and retries the leave, so the turn
    /// ends with no priority window in the untap step and without a second
    /// untap.
    #[test]
    fn an_untap_choice_answer_whose_leave_defers_settles_and_leaves_the_step() {
        let (mut state, stunned) = deferring_untap_board();

        answer_untap_choice(&mut state, false);

        assert_eq!(
            (state.turn_number, state.active_player, state.phase),
            (3, PlayerId(1), Phase::Upkeep)
        );
        assert!(state.resolving_stack_entry.is_none(), "the carrier settled");
        assert_eq!(stun_counters(&state, stunned), 4, "the untap ran once");
    }

    /// CR 502.3 + CR 608.2g + CR 502.4: an untap-choice answer whose carrier's
    /// resolution holds a completed Ripple marker retires the marker with its
    /// carrier and retries the leave, so the turn ends with no priority window
    /// in the untap step and without a second untap.
    #[test]
    fn an_untap_choice_answer_retires_a_completed_resolution_marker_and_leaves_the_step() {
        let (mut state, stunned) = deferring_untap_board();
        state.pending_resolution_completion = Some(PendingResolutionCompletion {
            player: PlayerId(0),
            source_id: ObjectId(500),
            final_cast: None,
        });

        answer_untap_choice(&mut state, false);

        assert_eq!(
            (state.turn_number, state.active_player, state.phase),
            (3, PlayerId(1), Phase::Upkeep)
        );
        assert!(
            state.pending_resolution_completion.is_none(),
            "the marker retired"
        );
        assert!(state.resolving_stack_entry.is_none(), "the carrier settled");
        assert_eq!(stun_counters(&state, stunned), 4, "the untap ran once");
    }

    /// CR 502.3: an untap-choice answer whose leave defers while the carrier
    /// cannot settle does not raise the choice again. Here the carrier's
    /// resolution still has a parked continuation to run, so the retry is not
    /// attempted and the answer leaves a provisional priority window (the
    /// deferred cleanup-discard precedent), with the carrier still live. The
    /// enclosing action's post-action pipeline runs at that window, and the
    /// step is left, without untapping again, when the players next pass
    /// priority.
    #[test]
    fn an_untap_choice_answer_whose_carrier_stays_live_keeps_a_provisional_window() {
        let (mut state, stunned) = deferring_untap_board();
        let continuation = PendingContinuation::new(
            Box::new(ResolvedAbility::new(
                Effect::NoOp,
                vec![],
                ObjectId(500),
                PlayerId(0),
            )),
            &state,
        );
        state.park_ability_continuation(continuation);

        answer_untap_choice(&mut state, false);

        assert_eq!(
            state.waiting_for,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        );
        assert_eq!((state.phase, state.turn_number), (Phase::Untap, 2));
        assert_eq!(stun_counters(&state, stunned), 4, "the untap ran once");
        assert!(
            state.resolving_stack_entry.is_some() && state.active_ability_continuation().is_some(),
            "the window is kept only while the carrier is live"
        );

        for seat in [PlayerId(0), PlayerId(1)] {
            apply(&mut state, seat, GameAction::PassPriority).expect("pass priority");
        }
        assert_eq!((state.turn_number, state.active_player), (3, PlayerId(1)));
        assert_eq!(
            stun_counters(&state, stunned),
            4,
            "the step is left without a second untap"
        );
    }

    /// CR 502.3 + CR 500.9: an untap-choice answer whose leave commits into
    /// another added untap step, whose own leave ends the turn and defers,
    /// settles that deferral too. Each untap step untaps once, and the answered
    /// prompt is not offered again.
    #[test]
    fn an_untap_choice_answer_settles_a_later_untap_steps_deferred_leave() {
        let (mut state, stunned) = deferring_untap_board();
        state.extra_phases = vec![scheduled(Phase::Untap, TurnSegment::Step(Phase::Untap))];

        answer_untap_choice(&mut state, true);

        assert_eq!(
            stun_counters(&state, stunned),
            3,
            "reach guard: both untap steps untapped"
        );
        assert_eq!(
            (state.turn_number, state.active_player, state.phase),
            (3, PlayerId(1), Phase::Upkeep)
        );
        assert!(state.resolving_stack_entry.is_none(), "the carrier settled");
    }

    /// CR 502.3 + CR 514.1 + CR 514.2: an untap-choice answer in an untap step
    /// added after the end step leaves it into the cleanup step, whose
    /// transition defers while the carrier is live. The answer settles the
    /// carrier and resumes the cleanup step, so its actions are performed
    /// before the turn ends.
    #[test]
    fn an_untap_choice_answer_resumes_a_cleanup_step_its_run_deferred() {
        let (mut state, stunned) = deferring_untap_board();
        state.extra_phase_resume = vec![InsertedPhaseResume {
            anchor: Phase::End,
            segment: TurnSegment::Step(Phase::Untap),
            entry: ExtraPhaseId::default(),
        }];
        let damaged = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Damaged".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&damaged)
            .unwrap()
            .set_damage_marked(2);

        answer_untap_choice(&mut state, false);

        assert_eq!(stun_counters(&state, stunned), 4, "the untap ran once");
        assert_eq!(
            (state.turn_number, state.active_player, state.phase),
            (3, PlayerId(1), Phase::Upkeep)
        );
        assert_eq!(
            state.objects[&damaged].damage_marked(Reader::Outside),
            0,
            "the cleanup step removed the damage"
        );
    }

    /// Moves a `deferring_untap_board` to P0's cleanup step of turn 2, with a
    /// phase created for an untap step scheduled after it, so that step's
    /// leave ends the turn (CR 500.1 + CR 500.8).
    fn schedule_created_untap_step_after_cleanup(state: &mut GameState) {
        state.phase = Phase::Cleanup;
        state.extra_phase_resume.clear();
        state.extra_phases = vec![scheduled(
            Phase::Cleanup,
            TurnSegment::CreatedPhase(Phase::Untap),
        )];
    }

    /// Enters the created untap step, whose entry pauses on the step-end
    /// drain's prompt, then runs the turn interpreter once, as the action
    /// pipeline does. That run records the turn-based actions and triggers the
    /// completed entry will still owe (CR 117.3a).
    fn pause_created_untap_step_entry_owing_its_resume(state: &mut GameState) {
        advance_phase_once(state, &mut Vec::new());
        let prompt = auto_advance(state, &mut Vec::new());
        assert_eq!(prompt, state.waiting_for);
        assert_eq!(state.phase, Phase::Untap);
        assert!(
            state.pending_phase_transition_progress.is_some(),
            "reach guard: the step-end drain pauses entry into the untap step"
        );
        assert_eq!(
            state.deferred_step_trigger_resume,
            Some(Phase::Untap),
            "reach guard: the paused entry owes its resume"
        );
    }

    /// CR 616.1: two `Retain` handlers for P0, each matching one of P0's two
    /// unspent units, so the step-end drain pauses on P0's ordering choice.
    fn add_two_step_end_retention_handlers_for_p0(state: &mut GameState) {
        for (card, color) in [
            (61, crate::types::mana::ManaColor::Green),
            (62, crate::types::mana::ManaColor::Blue),
        ] {
            let source = create_object(
                state,
                CardId(card),
                PlayerId(0),
                format!("Retention Source {card}"),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&source)
                .unwrap()
                .static_definitions
                .push(
                    crate::types::ability::StaticDefinition::new(StaticMode::StepEndUnspentMana {
                        filter: Some(color),
                        action: crate::types::mana::StepEndManaAction::Retain,
                    })
                    .affected(TargetFilter::Controller),
                );
        }
        for (unit, mana) in [
            (699, crate::types::mana::ManaType::Green),
            (698, crate::types::mana::ManaType::Blue),
        ] {
            state.players[0]
                .mana_pool
                .add(crate::types::mana::ManaUnit::new(
                    mana,
                    ObjectId(unit),
                    false,
                    Vec::new(),
                ));
        }
    }

    /// Mana burn (Old School 93/94): P1's unspent mana burns as the ending
    /// phase ends, and a P0 replacement doubles that loss and then runs a
    /// branch prompt as its substitute, so the step-end drain waits on that
    /// substitute (CR 614.6).
    fn add_mana_burn_with_a_paused_substitute(state: &mut GameState) {
        let gain = |value| {
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value },
                    player: TargetFilter::Controller,
                },
            )
        };
        let mut substitute = ReplacementDefinition::new(ReplacementEvent::LoseLife)
            .quantity_modification(crate::types::ability::QuantityModification::DOUBLE)
            .description("Double, then choose a gain".to_string())
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChooseOneOf {
                    chooser: crate::types::ability::PlayerFilter::Controller,
                    branches: vec![gain(1), gain(2)],
                    kind: ChooseOneOfKind::Ordinary,
                },
            ));
        substitute.valid_player = Some(crate::types::ability::ReplacementPlayerScope::Opponent);
        let host = create_object(
            state,
            CardId(63),
            PlayerId(0),
            "Burn Replacements".to_string(),
            Zone::Battlefield,
        );
        let host = state.objects.get_mut(&host).unwrap();
        host.replacement_definitions.push(substitute.clone());
        Arc::make_mut(&mut host.base_replacement_definitions).push(substitute);
        state.format_config = crate::types::format::FormatConfig::for_custom_rules(
            &crate::types::custom_format::old_school_93_94().rules,
        );
        for unit in [690, 691] {
            state.players[1]
                .mana_pool
                .add(crate::types::mana::ManaUnit::new(
                    crate::types::mana::ManaType::Red,
                    ObjectId(unit),
                    false,
                    Vec::new(),
                ));
        }
    }

    /// CR 502.3 + CR 608.2c + CR 616.1: the step-end mana choice that completes
    /// entry into an untap step added after the cleanup step, whose leave ends
    /// the turn and defers while the carrier is live, settles the carrier and
    /// retries the leave. The untap runs once, and no priority window is left
    /// in the untap step: the next turn's own untap step is entered, where the
    /// same choice pauses its entry again.
    #[test]
    fn a_step_end_mana_choice_answer_settles_an_untap_steps_deferred_leave() {
        let (mut state, stunned) = deferring_untap_board();
        schedule_created_untap_step_after_cleanup(&mut state);
        add_two_step_end_retention_handlers_for_p0(&mut state);
        pause_created_untap_step_entry_owing_its_resume(&mut state);
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::ReplacementChoice {
                    player: PlayerId(0),
                    ..
                }
            ),
            "reach guard: P0's step-end mana choice pauses the entry"
        );
        assert!(
            state.resolving_stack_entry.is_some(),
            "reach guard: the carrier is live"
        );

        apply(
            &mut state,
            PlayerId(0),
            GameAction::ChooseReplacement { index: 0 },
        )
        .expect("the ordering choice is accepted");

        assert_eq!(stun_counters(&state, stunned), 4, "the untap ran once");
        assert_eq!(
            (state.turn_number, state.active_player, state.phase),
            (3, PlayerId(1), Phase::Untap)
        );
        assert!(state.resolving_stack_entry.is_none(), "the carrier settled");
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::ReplacementChoice {
                    player: PlayerId(0),
                    ..
                }
            ),
            "the next turn's untap step pauses on the same choice"
        );
    }

    /// CR 502.3 + CR 608.2c + CR 614.6: the answer to a mana-burn substitute's
    /// prompt that completes entry into an untap step added after the cleanup
    /// step, whose leave ends the turn and defers while the carrier is live,
    /// settles the carrier and retries the leave. The substitute runs once, the
    /// untap runs once, and no priority window is left in the untap step.
    #[test]
    fn a_mana_burn_substitute_answer_settles_an_untap_steps_deferred_leave() {
        let (mut state, stunned) = deferring_untap_board();
        schedule_created_untap_step_after_cleanup(&mut state);
        add_mana_burn_with_a_paused_substitute(&mut state);
        let life = state.players[0].life;
        pause_created_untap_step_entry_owing_its_resume(&mut state);
        assert!(
            matches!(state.waiting_for, WaitingFor::ChooseOneOfBranch { .. }),
            "reach guard: the burn's substitute pauses the entry"
        );
        assert!(
            state.resolving_stack_entry.is_some(),
            "reach guard: the carrier is live"
        );

        apply(
            &mut state,
            PlayerId(0),
            GameAction::ChooseBranch { index: 1 },
        )
        .expect("the branch is accepted");

        assert_eq!(state.players[0].life, life + 2, "the substitute ran once");
        assert_eq!(stun_counters(&state, stunned), 4, "the untap ran once");
        assert_eq!(
            (state.turn_number, state.active_player, state.phase),
            (3, PlayerId(1), Phase::Upkeep)
        );
        assert!(state.resolving_stack_entry.is_none(), "the carrier settled");
    }

    /// Reach guard: leaving the step in progress ends the turn (CR 500.1 +
    /// CR 500.8), and nothing live holds the turn boundary, so the leave
    /// commits and the next turn begins.
    fn assert_the_leave_commits_and_ends_the_turn(state: &GameState) {
        assert!(
            ScheduledSuccessor::plan(state, state.phase).ends_turn(),
            "reach guard: leaving the {:?} step ends the turn",
            state.phase
        );
        assert!(
            !phase_transition_requires_settlement(state),
            "reach guard: nothing live holds the turn boundary"
        );
    }

    /// Raises the untap step's prompt through the turn interpreter's untap
    /// arm and installs it, as the action pipeline does.
    fn raise_untap_step_prompt(state: &mut GameState) {
        let prompt = auto_advance(state, &mut Vec::new());
        crate::game::public_state::sync_waiting_for(state, &prompt);
    }

    /// CR 502.3 + CR 500.1 + CR 500.8: an untap-choice answer in an untap step
    /// added after the cleanup step, whose leave ends the turn with nothing
    /// live, commits the leave, and the next turn begins from a settled
    /// Priority window rather than with the answered prompt standing. The
    /// untap runs once.
    #[test]
    fn an_untap_choice_answer_whose_leave_ends_the_turn_begins_the_next_turn() {
        let (mut state, stunned) = deferring_untap_board();
        state.resolving_stack_entry = None;
        let optional = optional_untap_permanent(&mut state);
        raise_untap_step_prompt(&mut state);
        assert!(
            matches!(state.waiting_for, WaitingFor::UntapChoice { .. }),
            "reach guard: the untap choice is the waiting state, got {:?}",
            state.waiting_for
        );
        assert_the_leave_commits_and_ends_the_turn(&state);

        apply(
            &mut state,
            PlayerId(0),
            GameAction::ChooseUntap {
                object_id: optional,
                untap: false,
            },
        )
        .expect("the untap choice is accepted");

        assert_eq!(stun_counters(&state, stunned), 4, "the untap ran once");
        assert_eq!(
            (state.turn_number, state.active_player, state.phase),
            (3, PlayerId(1), Phase::Upkeep)
        );
    }

    /// CR 502.3 + CR 500.1 + CR 500.8: an untap-subset answer in an untap step
    /// added after the cleanup step, whose leave ends the turn with nothing
    /// live, commits the leave, and the next turn begins from a settled
    /// Priority window rather than with the answered prompt standing. The
    /// chosen creature untaps, the other stays tapped, and the untap runs
    /// once.
    #[test]
    fn an_untap_subset_answer_whose_leave_ends_the_turn_begins_the_next_turn() {
        let (mut state, stunned) = deferring_untap_board();
        state.resolving_stack_entry = None;
        let smoke = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Smoke".to_string(),
            Zone::Battlefield,
        );
        install_max_untap_one_creature_static(&mut state, smoke);
        let bear_a = create_tapped_creature(&mut state, 3, "Bear A");
        let bear_b = create_tapped_creature(&mut state, 4, "Bear B");
        raise_untap_step_prompt(&mut state);
        assert!(
            matches!(state.waiting_for, WaitingFor::ChooseUntapSubset { .. }),
            "reach guard: the untap subset choice is the waiting state, got {:?}",
            state.waiting_for
        );
        assert_the_leave_commits_and_ends_the_turn(&state);

        apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards {
                cards: vec![bear_b],
            },
        )
        .expect("the untap subset is accepted");

        assert!(!state.objects[&bear_b].tapped, "the chosen creature untaps");
        assert!(state.objects[&bear_a].tapped, "the other stays tapped");
        assert_eq!(stun_counters(&state, stunned), 4, "the untap ran once");
        assert_eq!(
            (state.turn_number, state.active_player, state.phase),
            (3, PlayerId(1), Phase::Upkeep)
        );
    }

    /// CR 500.10 + CR 500.11: an end step added after a main phase creates an
    /// ending phase holding only that end step (its cleanup step is skipped); the
    /// turn then continues as though the main phase had just ended, so the natural
    /// ending phase follows. Sibling (CR 500.9, Y'shtola Rhul): an end step added
    /// after the end step is followed by the one cleanup step.
    #[test]
    fn ending_phase_created_after_a_main_phase_continues_to_the_natural_end_step() {
        let mut state = GameState {
            active_player: PlayerId(0),
            phase: Phase::PostCombatMain,
            ..Default::default()
        };
        state.extra_phases = vec![scheduled(
            Phase::PostCombatMain,
            TurnSegment::CreatedPhase(Phase::End),
        )];

        let sequence = advance_recording(&mut state, 3);

        assert_eq!(sequence, vec![Phase::End, Phase::End, Phase::Cleanup]);
        assert!(state.extra_phases.is_empty());
        assert!(state.extra_phase_resume.is_empty());

        let mut state = GameState {
            active_player: PlayerId(0),
            phase: Phase::End,
            ..Default::default()
        };
        state.extra_phases = vec![scheduled(Phase::End, TurnSegment::Step(Phase::End))];

        let sequence = advance_recording(&mut state, 2);

        assert_eq!(sequence, vec![Phase::End, Phase::Cleanup]);
        assert!(state.extra_phase_resume.is_empty());
    }

    /// CR 500.8 + CR 500.10: a combat added during an added combat ("after this
    /// phase", Aurelia) runs directly after it, before the outer unit continues;
    /// the outer unit then continues as though the precombat main phase had just
    /// ended, so the natural combat follows.
    #[test]
    fn combat_added_during_an_added_combat_runs_before_the_unit_continues() {
        let mut state = GameState {
            active_player: PlayerId(0),
            phase: Phase::PreCombatMain,
            ..Default::default()
        };
        state.extra_phases = vec![scheduled(
            Phase::PreCombatMain,
            TurnSegment::Phase(PhaseGroup::Combat),
        )];

        let mut sequence = advance_recording(&mut state, 2);
        // Aurelia's trigger resolves in the added combat's declare attackers step.
        state.extra_phases.push(scheduled(
            Phase::EndCombat,
            TurnSegment::Phase(PhaseGroup::Combat),
        ));
        sequence.extend(advance_recording(&mut state, 14));

        let expected: Vec<Phase> = COMBAT
            .iter()
            .chain(COMBAT.iter())
            .chain(COMBAT.iter())
            .copied()
            .chain([Phase::PostCombatMain])
            .collect();
        assert_eq!(sequence, expected);
        assert_eq!(state.steps_started_this_turn.count(Phase::BeginCombat), 3);
        assert!(state.extra_phases.is_empty());
        assert!(state.extra_phase_resume.is_empty());
    }

    /// CR 500.8 + CR 505.1a (Temple of Atropos rulings): Temple's beginning phase
    /// is scheduled in the natural postcombat main phase, then Relentless Assault
    /// resolves there. Its combat and main phase run first; Temple triggers again
    /// in that added main phase (a postcombat main phase), and that newer
    /// beginning phase runs directly after it, then the older one, then the end step.
    #[test]
    fn beginning_phase_added_after_an_added_main_phase_runs_before_older_inserts() {
        let mut state = GameState {
            active_player: PlayerId(0),
            phase: Phase::PostCombatMain,
            ..Default::default()
        };
        state.extra_phases = vec![
            scheduled(
                Phase::PostCombatMain,
                TurnSegment::Phase(PhaseGroup::Beginning),
            ),
            scheduled(
                Phase::PostCombatMain,
                TurnSegment::Phase(PhaseGroup::PostcombatMain),
            ),
            scheduled(
                Phase::PostCombatMain,
                TurnSegment::Phase(PhaseGroup::Combat),
            ),
        ];

        let mut sequence = advance_recording(&mut state, 6);
        // The second Temple trigger resolves in the added main phase.
        state.extra_phases.push(scheduled(
            Phase::PostCombatMain,
            TurnSegment::Phase(PhaseGroup::Beginning),
        ));
        sequence.extend(advance_recording(&mut state, 7));

        let beginning = [Phase::Untap, Phase::Upkeep, Phase::Draw];
        let expected: Vec<Phase> = COMBAT
            .iter()
            .copied()
            .chain([Phase::PostCombatMain])
            .chain(beginning)
            .chain(beginning)
            .chain([Phase::End])
            .collect();
        assert_eq!(sequence, expected);
        assert!(state.extra_phases.is_empty());
        assert!(state.extra_phase_resume.is_empty());
    }

    #[test]
    fn skip_draw_step_static_prevents_draw() {
        use crate::types::statics::StaticMode;

        let mut state = setup();
        state.phase = Phase::Untap;
        state.turn_number = 2; // Not first turn

        // Add a card to library
        let card_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card".to_string(),
            Zone::Library,
        );

        // Add a permanent with SkipStep { step: Draw }
        let enchant_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Necropotence".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&enchant_id)
            .unwrap()
            .static_definitions
            .push(crate::types::ability::StaticDefinition::new(
                StaticMode::SkipStep { step: Phase::Draw },
            ));

        let mut events = Vec::new();
        auto_advance(&mut state, &mut events);

        // Card should still be in library — draw was skipped
        assert!(
            state.players[0].library.contains(&card_id),
            "draw step should be skipped when SkipStep(Draw) static is active"
        );
        assert!(!state.players[0].hand.contains(&card_id));
    }

    #[test]
    fn all_player_static_step_skip_affects_noncontroller_active_player() {
        use crate::types::ability::TargetFilter;
        use crate::types::statics::StaticMode;

        let mut state = setup();
        state.active_player = PlayerId(1);

        let hub_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Eon Hub".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&hub_id)
            .unwrap()
            .static_definitions
            .push(
                crate::types::ability::StaticDefinition::new(StaticMode::SkipStep {
                    step: Phase::Upkeep,
                })
                .affected(TargetFilter::Player),
            );

        assert!(should_skip_step_static(&state, Phase::Upkeep));
    }

    #[test]
    fn controller_static_step_skip_does_not_affect_opponent() {
        use crate::types::ability::TargetFilter;
        use crate::types::statics::StaticMode;

        let mut state = setup();
        state.active_player = PlayerId(1);

        let enchant_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Necropotence".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&enchant_id)
            .unwrap()
            .static_definitions
            .push(
                crate::types::ability::StaticDefinition::new(StaticMode::SkipStep {
                    step: Phase::Draw,
                })
                .affected(TargetFilter::Controller),
            );

        assert!(!should_skip_step_static(&state, Phase::Draw));
    }

    #[test]
    fn one_shot_step_skip_consumes_matching_step() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.steps_to_skip[0].insert(Phase::Untap, 1);

        assert!(consume_next_step_skip(&mut state, Phase::Untap));
        assert!(!state.steps_to_skip[0].contains_key(&Phase::Untap));
    }

    #[test]
    fn static_step_skip_does_not_consume_next_step_skip() {
        use crate::types::statics::StaticMode;

        let mut state = setup();
        let enchant_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Static Skip".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&enchant_id)
            .unwrap()
            .static_definitions
            .push(crate::types::ability::StaticDefinition::new(
                StaticMode::SkipStep { step: Phase::Untap },
            ));
        state.steps_to_skip[0].insert(Phase::Untap, 1);

        assert!(should_skip_step_now(&mut state, Phase::Untap));
        assert_eq!(state.steps_to_skip[0].get(&Phase::Untap), Some(&1));
    }

    #[test]
    fn empty_combat_reaches_post_combat_main_after_priority_and_declaration() {
        let mut state = setup();
        state.phase = Phase::BeginCombat;
        state.phase_stops.insert(
            PlayerId(0),
            vec![PhaseStop {
                phase: Phase::DeclareAttackers,
                scope: PhaseStopScope::OwnTurn,
            }],
        );

        let mut events = Vec::new();
        let waiting = auto_advance(&mut state, &mut events);

        assert_eq!(state.phase, Phase::BeginCombat);
        assert!(matches!(waiting, WaitingFor::Priority { .. }));

        state.waiting_for = waiting;
        for _ in 0..4 {
            if matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. }) {
                break;
            }
            let actor = state.priority_player;
            apply(&mut state, actor, GameAction::PassPriority).unwrap();
        }
        assert!(matches!(
            state.waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ));
        apply(
            &mut state,
            PlayerId(0),
            GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
        )
        .unwrap();

        // CR 511.1: the empty-attacker path still enters EndCombat, whose
        // priority window must be passed before PostCombatMain.
        apply(&mut state, PlayerId(0), GameAction::PassPriority).unwrap();
        apply(&mut state, PlayerId(1), GameAction::PassPriority).unwrap();
        assert_eq!(state.phase, Phase::PostCombatMain);
    }

    #[test]
    fn auto_advance_stops_at_end_step() {
        let mut state = setup();
        state.phase = Phase::End;

        let mut events = Vec::new();
        let waiting = auto_advance(&mut state, &mut events);

        assert_eq!(state.phase, Phase::End);
        assert!(matches!(waiting, WaitingFor::Priority { .. }));
    }

    #[test]
    fn advance_phase_from_cleanup_starts_next_turn() {
        let mut state = setup();
        state.phase = Phase::Cleanup;
        state.active_player = PlayerId(0);
        state.turn_number = 1;

        let mut events = Vec::new();
        advance_phase(&mut state, &mut events);

        assert_eq!(state.turn_number, 2);
        assert_eq!(state.active_player, PlayerId(1));
        assert_eq!(state.phase, Phase::Untap);
    }

    #[test]
    fn start_next_turn_resets_spells_cast_this_turn() {
        let mut state = setup();
        state.spells_cast_this_turn = 3;

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);

        assert_eq!(state.spells_cast_this_turn, 0);
    }

    /// Regression: combat damage that reduces a player to 0-or-less life must end the game even
    /// when auto_advance drives the CombatDamage phase automatically (i.e. without a separate
    /// PassPriority action) and triggers were already processed inline before combat resolved.
    ///
    /// Previously `auto_advance` ignored the GameOver set by SBA and kept looping through
    /// EndCombat → PostCombatMain, returning WaitingFor::Priority which overwrote the GameOver.
    #[test]
    fn auto_advance_game_over_from_combat_damage_stops_loop() {
        use crate::game::combat::{AttackerInfo, CombatState};
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        state.phase = Phase::CombatDamage;

        // Create an unblocked attacker with lethal power (20, enough to kill from full life)
        let attacker_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Big Creature".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&attacker_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(20));
            obj.set_toughness(Some(20));
            obj.entered_battlefield_turn = Some(1);
        }

        state.combat = Some(CombatState {
            attackers: vec![AttackerInfo::attacking_player(attacker_id, PlayerId(1))],
            ..Default::default()
        });

        let mut events = Vec::new();
        let wf = auto_advance(&mut state, &mut events);

        assert!(
            matches!(
                wf,
                WaitingFor::GameOver {
                    winner: Some(PlayerId(0))
                }
            ),
            "auto_advance should propagate GameOver when combat damage kills opponent, got {:?}",
            wf
        );
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::GameOver {
                    winner: Some(PlayerId(0))
                }
            ),
            "state.waiting_for should be GameOver, got {:?}",
            state.waiting_for
        );
    }

    #[test]
    fn auto_advance_combat_damage_flushes_layers_before_reading_power() {
        use crate::game::combat::{AttackTarget, AttackerInfo, CombatState};
        use crate::types::card_type::CoreType;
        use crate::types::counter::CounterType;

        let mut state = GameState::new_two_player(42);
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        state.phase = Phase::CombatDamage;

        let attacker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Counter Beast".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&attacker).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(1));
            obj.set_toughness(Some(3));
            obj.set_copiable_base_power(Some(1));
            obj.set_copiable_base_toughness(Some(3));
            obj.base_characteristics_initialized = true;
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Plus1Plus1, 8);
            obj.entered_battlefield_turn = Some(1);
        }

        let planeswalker = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Professor Onyx".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&planeswalker).unwrap();
            obj.card_types.core_types.push(CoreType::Planeswalker);
            // CR 306.5b: loyalty field and counter map mirror each other.
            obj.set_loyalty(Some(10));
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Loyalty, 10);
        }

        state.layers_dirty.mark_full();
        assert_eq!(
            state.objects.get(&attacker).unwrap().power(Reader::Outside),
            Some(1),
            "precondition: attacker power is stale before the CombatDamage phase arm runs"
        );

        assert_eq!(
            state.objects[&attacker].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            8
        );
        let pin = crate::game::combat::bind_attack_target(
            &state,
            AttackTarget::Planeswalker(planeswalker),
        )
        .expect("staged planeswalker is a live combat destination");
        state.combat = Some(CombatState {
            attackers: vec![AttackerInfo::new(
                attacker,
                AttackTarget::Planeswalker(planeswalker),
                PlayerId(1),
            )],
            attacked_permanents: [(attacker, pin)].into_iter().collect(),
            ..Default::default()
        });
        assert_eq!(
            state.combat.as_ref().unwrap().attacked_permanents[&attacker],
            pin
        );
        assert_eq!(
            state.combat.as_ref().unwrap().attackers[0].resolve_damage_target(&state, false),
            Some(crate::game::combat::DamageTarget::Object(planeswalker))
        );

        let mut events = Vec::new();
        let _ = auto_advance(&mut state, &mut events);

        // CR 510.1a + CR 120.3c + CR 613.4c: combat damage uses evaluated power,
        // including +1/+1 counters from layer 7c. Without the CombatDamage pre-flush
        // in auto_advance, this remains at 9 because stale base power dealt only 1.
        assert_eq!(
            state.objects[&planeswalker].loyalty(Reader::Outside),
            Some(1)
        );
        assert_eq!(state.objects[&attacker].power(Reader::Outside), Some(9));
        assert_eq!(state.players[1].life, 20);
        assert!(events.iter().any(|event| matches!(event,
            GameEvent::DamageDealt { source_id, target: crate::types::ability::TargetRef::Object(id), amount: 9, .. }
                if *source_id == attacker && *id == planeswalker)));
        assert!(!events.iter().any(|event| matches!(event,
            GameEvent::DamageDealt { source_id, target: crate::types::ability::TargetRef::Player(_), .. }
                if *source_id == attacker)));
    }

    /// CR 800.4j: a turn whose active player has left continues to its completion.
    #[test]
    fn auto_advance_continues_a_departed_active_players_turn() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        state.turn_number = 2;
        state.active_player = PlayerId(1);
        state.phase = Phase::PreCombatMain;
        state.players[1].is_eliminated = true;
        state.eliminated_players.push(PlayerId(1));

        let wf = auto_advance(&mut state, &mut Vec::new());

        assert_eq!((state.turn_number, state.active_player), (2, PlayerId(1)));
        assert!(!matches!(wf, WaitingFor::GameOver { .. }));
    }

    #[test]
    fn stun_counter_prevents_untap_and_removes_counter() {
        // CR 122.1d: A stun counter prevents a permanent from untapping;
        // instead, one stun counter is removed.
        use crate::types::zones::Zone;

        let mut state = setup();
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Test Creature".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&obj_id).unwrap();
        obj.tapped = true;
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Stun, 2);

        let duration_id = install_stun_duration(&mut state, obj_id);

        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        assert_eq!(
            stun_removal_commands(&state, obj_id),
            1,
            "the main untap route records its accepted stun removal"
        );
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .any(|effect| effect.id == duration_id),
            "one remaining stun counter keeps the started duration true"
        );

        let obj = &state.objects[&obj_id];
        assert!(
            obj.tapped,
            "creature should remain tapped after stun counter removal"
        );
        assert_eq!(
            obj.counters(Reader::Outside)
                .get(&CounterType::Stun)
                .copied()
                .unwrap_or(0),
            1,
            "one stun counter should be removed"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::CounterRemoved { object_id, counter_type: CounterType::Stun, count: 1, .. }
                    if *object_id == obj_id
            )),
            "CounterRemoved event should be emitted"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::PermanentUntapped { .. })),
            "PermanentUntapped should not be emitted when stun counter is present"
        );
    }

    #[test]
    fn stun_counter_removed_at_zero_cleans_up_entry() {
        // When the last stun counter is removed, the entry should be gone from the map.
        use crate::types::zones::Zone;

        let mut state = setup();
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Test Creature".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&obj_id).unwrap();
        obj.tapped = true;
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Stun, 1);

        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        let obj = &state.objects[&obj_id];
        assert!(
            !obj.counters(Reader::Outside)
                .contains_key(&CounterType::Stun),
            "stun entry should be removed at zero"
        );
        assert!(
            obj.tapped,
            "creature still tapped after final stun counter removed"
        );
    }

    #[test]
    fn no_stun_counter_untaps_normally() {
        use crate::types::zones::Zone;

        let mut state = setup();
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Test Creature".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&obj_id).unwrap().tapped = true;

        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        assert!(
            !state.objects[&obj_id].tapped,
            "creature should untap normally"
        );
        assert!(
            events.iter().any(
                |e| matches!(e, GameEvent::PermanentUntapped { object_id } if *object_id == obj_id)
            ),
            "PermanentUntapped event should be emitted"
        );
    }

    #[test]
    fn restriction_cleanup_end_of_turn() {
        use crate::types::ability::{GameRestriction, RestrictionExpiry};
        use crate::types::identifiers::ObjectId;

        let mut state = GameState::new_two_player(42);
        state.phase = Phase::End;

        // Add an EndOfTurn restriction
        state
            .restrictions
            .push(GameRestriction::DamagePreventionDisabled {
                source: ObjectId(1),
                expiry: RestrictionExpiry::EndOfTurn,
                scope: None,
            });
        // Add an EndOfCombat restriction (should survive cleanup)
        state
            .restrictions
            .push(GameRestriction::DamagePreventionDisabled {
                source: ObjectId(2),
                expiry: RestrictionExpiry::EndOfCombat,
                scope: None,
            });

        assert_eq!(state.restrictions.len(), 2);

        let mut events = Vec::new();
        execute_cleanup(&mut state, &mut events);

        // EndOfTurn restriction should be removed, EndOfCombat should remain
        assert_eq!(state.restrictions.len(), 1);
        assert!(matches!(
            &state.restrictions[0],
            GameRestriction::DamagePreventionDisabled {
                expiry: RestrictionExpiry::EndOfCombat,
                ..
            }
        ));
    }

    #[test]
    fn execute_untap_prunes_until_player_next_turn_restrictions() {
        use crate::types::ability::{
            GameRestriction, ProhibitedActivity, RestrictionExpiry, RestrictionPlayerScope,
        };
        use crate::types::identifiers::{CardId, ObjectId};

        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(1);
        let source = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Avatar's Wrath".to_string(),
            Zone::Exile,
        );
        state.restrictions.push(GameRestriction::ProhibitActivity {
            source,
            affected_players: RestrictionPlayerScope::OpponentsOfSourceController,
            expiry: RestrictionExpiry::UntilPlayerNextTurn {
                player: PlayerId(1),
            },
            activity: ProhibitedActivity::CastOnlyFromZones {
                allowed_zones: vec![Zone::Hand],
            },
        });
        state
            .restrictions
            .push(GameRestriction::DamagePreventionDisabled {
                source: ObjectId(2),
                expiry: RestrictionExpiry::EndOfCombat,
                scope: None,
            });

        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        assert_eq!(state.restrictions.len(), 1);
        assert!(matches!(
            state.restrictions[0],
            GameRestriction::DamagePreventionDisabled {
                expiry: RestrictionExpiry::EndOfCombat,
                ..
            }
        ));
    }

    #[test]
    fn cleanup_expires_regeneration_shields() {
        use crate::types::ability::{ReplacementDefinition, TargetFilter};
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );

        // Add two regen shields: one consumed, one active
        let consumed = ReplacementDefinition::new(ReplacementEvent::Destroy)
            .valid_card(TargetFilter::SelfRef)
            .description("Used".to_string())
            .regeneration_shield();
        let active = ReplacementDefinition::new(ReplacementEvent::Destroy)
            .valid_card(TargetFilter::SelfRef)
            .description("Fresh".to_string())
            .regeneration_shield();
        // Also add a non-regen replacement that should survive
        let normal = ReplacementDefinition::new(ReplacementEvent::Moved)
            .description("Normal repl".to_string());

        // CR 701.19a: a regeneration shield from a RESOLVING spell or ability is
        // "the next time [permanent] would be destroyed this turn", so the builder
        // stamps its own CR 514.2 window. `execute_cleanup` reads `expiry` alone —
        // delete the stamp in `ReplacementDefinition::regeneration_shield` and both
        // shields below become immortal. CR 701.19b's static-ability regeneration
        // creates no shield at all and is not what this test covers.
        assert_eq!(consumed.expiry, Some(RestrictionExpiry::EndOfTurn));
        assert_eq!(active.expiry, Some(RestrictionExpiry::EndOfTurn));
        assert_eq!(
            normal.expiry, None,
            "the surviving non-shield rider must carry no turn window"
        );

        {
            let obj = state.objects.get_mut(&id).unwrap();
            let mut c = consumed;
            c.is_consumed = true;
            obj.replacement_definitions.push(c);
            obj.replacement_definitions.push(active);
            obj.replacement_definitions.push(normal);
        }

        let mut events = Vec::new();
        execute_cleanup(&mut state, &mut events);

        let obj = state.objects.get(&id).unwrap();
        // Both regen shields removed (consumed and active), normal survives
        assert_eq!(
            obj.replacement_definitions.len(),
            1,
            "Only non-regen replacement should survive cleanup"
        );
        assert!(
            !obj.replacement_definitions[0].shield_kind.is_shield(),
            "Surviving replacement should not be a shield"
        );
    }

    /// CR 500.1 + CR 511.3: the combat phase is a phase OF a turn, so an
    /// `EndOfCombat` window can never outlive its turn. `complete_end_combat_teardown`
    /// prunes `EndOfCombat` from the live and pending surfaces only — never from
    /// `base_replacement_definitions` — so the cleanup step is the sole base-side
    /// catcher and must keep this arm.
    ///
    /// Negative sibling in the same test: a CR 604.2 printed-static-shaped
    /// definition (`expiry: None`) on the same object must SURVIVE, proving the arm
    /// is expiry-keyed and not a blanket over `shield_kind`.
    ///
    /// The BASE surface is the one the doc comment's justification is about, so it
    /// is staged and asserted here too — an earlier revision installed and asserted
    /// only on `replacement_definitions`, which left the test green when the
    /// `base_replacement_definitions` retain was deleted outright.
    #[test]
    fn cleanup_expires_end_of_combat_prevention_shield() {
        use crate::types::ability::{PreventionAmount, ReplacementDefinition, TargetFilter};
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PostCombatMain;
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );

        let combat_bound = ReplacementDefinition::new(ReplacementEvent::DamageDone)
            .valid_card(TargetFilter::SelfRef)
            .prevention_shield(PreventionAmount::All)
            .expiry(RestrictionExpiry::EndOfCombat);
        let durable = ReplacementDefinition::new(ReplacementEvent::DamageDone)
            .valid_card(TargetFilter::SelfRef)
            .prevention_shield(PreventionAmount::All);
        assert_eq!(
            durable.expiry, None,
            "CR 604.2: a printed static shield carries no expiry"
        );

        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.replacement_definitions.push(combat_bound.clone());
            obj.replacement_definitions.push(durable.clone());
            let base = std::sync::Arc::make_mut(&mut obj.base_replacement_definitions);
            base.push(combat_bound);
            base.push(durable);
            // Reach-guard: both definitions really are installed on BOTH surfaces
            // before cleanup.
            assert_eq!(obj.replacement_definitions.len(), 2);
            assert_eq!(obj.base_replacement_definitions.len(), 2);
        }

        let mut events = Vec::new();
        execute_cleanup(&mut state, &mut events);

        let obj = state.objects.get(&id).unwrap();
        assert_eq!(
            obj.replacement_definitions.len(),
            1,
            "the EndOfCombat shield must be pruned and the durable one kept"
        );
        assert_eq!(
            obj.replacement_definitions[0].expiry, None,
            "CR 604.2: the surviving definition is the printed-static-shaped one"
        );
        // CR 500.1 + CR 511.3: `complete_end_combat_teardown` never touches the
        // base surface, so this arm is the sole base-side catcher. Deleting the
        // base-side retain must turn this red.
        assert_eq!(
            obj.base_replacement_definitions.len(),
            1,
            "the EndOfCombat shield must be pruned from base_replacement_definitions too"
        );
        assert_eq!(
            obj.base_replacement_definitions[0].expiry, None,
            "CR 604.2: the surviving BASE definition is the printed-static-shaped one"
        );
    }

    /// CR 402.2: A player with NoMaximumHandSize skips the discard-to-7 check.
    #[test]
    fn execute_cleanup_skips_discard_with_no_max_hand_size() {
        use crate::types::ability::{ControllerRef, StaticDefinition, TargetFilter, TypedFilter};
        use crate::types::statics::StaticMode;

        let mut state = setup();
        state.active_player = PlayerId(0);

        // Give player 10 cards in hand
        for i in 0..10 {
            create_object(
                &mut state,
                CardId(i),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Hand,
            );
        }

        // Place a permanent with NoMaximumHandSize for Player 0
        let tower = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Reliquary Tower".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&tower)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::NoMaximumHandSize).affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            );

        let mut events = Vec::new();
        let result = execute_cleanup(&mut state, &mut events);

        // No discard required — player keeps all 10 cards
        assert!(
            result.is_none(),
            "Expected no discard with NoMaximumHandSize, got {:?}",
            result
        );
        assert_eq!(state.players[0].hand.len(), 10);
    }

    /// CR 402.2 + CR 514.1: MaximumHandSize(SetTo(2)) forces discard to 2 instead of 7.
    #[test]
    fn execute_cleanup_max_hand_size_set_to_two() {
        use crate::types::ability::{ControllerRef, StaticDefinition, TargetFilter, TypedFilter};
        use crate::types::statics::{HandSizeModification, StaticMode};

        let mut state = setup();
        state.active_player = PlayerId(0);

        // Give player 5 cards in hand (above 2, but below 7)
        for i in 0..5 {
            create_object(
                &mut state,
                CardId(i),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Hand,
            );
        }

        // Place a permanent that sets max hand size to 2
        let perm = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Null Brooch".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&perm)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::MaximumHandSize {
                    modification: HandSizeModification::SetTo(2),
                })
                .affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            );

        let mut events = Vec::new();
        let result = execute_cleanup(&mut state, &mut events);

        // Player has 5 cards, max is 2 → must discard 3
        match result {
            Some(WaitingFor::DiscardToHandSize { count, .. }) => {
                assert_eq!(count, 3, "Expected discard of 3 cards (5 - 2)");
            }
            other => panic!("Expected DiscardToHandSize, got {:?}", other),
        }
    }

    /// CR 402.2: MaximumHandSize(AdjustedBy(-3)) reduces the max from 7 to 4.
    #[test]
    fn execute_cleanup_max_hand_size_reduced_by_three() {
        use crate::types::ability::{ControllerRef, StaticDefinition, TargetFilter, TypedFilter};
        use crate::types::statics::{HandSizeModification, StaticMode};

        let mut state = setup();
        state.active_player = PlayerId(0);

        // Give player 6 cards in hand (above 4, but below 7)
        for i in 0..6 {
            create_object(
                &mut state,
                CardId(i),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Hand,
            );
        }

        // Place a permanent that reduces max hand size by 3
        let perm = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Reducing Permanent".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&perm)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::MaximumHandSize {
                    modification: HandSizeModification::AdjustedBy(-3),
                })
                .affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            );

        let mut events = Vec::new();
        let result = execute_cleanup(&mut state, &mut events);

        // Player has 6 cards, max is 7-3=4 → must discard 2
        match result {
            Some(WaitingFor::DiscardToHandSize { count, .. }) => {
                assert_eq!(count, 2, "Expected discard of 2 cards (6 - 4)");
            }
            other => panic!("Expected DiscardToHandSize, got {:?}", other),
        }
    }

    /// CR 514.1: Only the *active* player discards during the cleanup step.
    /// A non-active player with more than seven cards keeps them until their
    /// own turn's cleanup.
    #[test]
    fn execute_cleanup_ignores_non_active_player_hand_size() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        // Give the NON-active player (P1) 9 cards in hand — well over the
        // default maximum of 7.
        for i in 0..9 {
            create_object(
                &mut state,
                CardId(i),
                PlayerId(1),
                format!("Card {}", i),
                Zone::Hand,
            );
        }
        // Active player (P0) has 0 cards — no discard needed for them.
        assert_eq!(state.players[0].hand.len(), 0);
        assert_eq!(state.players[1].hand.len(), 9);

        let mut events = Vec::new();
        let result = execute_cleanup(&mut state, &mut events);

        // CR 514.1: Only the active player's hand size is checked.
        // P1 is not the active player, so cleanup must complete without a
        // discard prompt.
        assert!(
            result.is_none(),
            "Non-active player should not be prompted to discard, got {:?}",
            result
        );
        // P1's hand is untouched.
        assert_eq!(state.players[1].hand.len(), 9);
    }

    /// CR 514.1: When both players exceed maximum hand size, only the active
    /// player is prompted to discard during that turn's cleanup step.
    #[test]
    fn execute_cleanup_only_prompts_active_player_when_both_exceed_max() {
        let mut state = setup();
        state.active_player = PlayerId(0);

        // Both players have 9 cards in hand.
        for i in 0..9 {
            create_object(
                &mut state,
                CardId(i),
                PlayerId(0),
                format!("P0 Card {}", i),
                Zone::Hand,
            );
        }
        for i in 10..19 {
            create_object(
                &mut state,
                CardId(i),
                PlayerId(1),
                format!("P1 Card {}", i),
                Zone::Hand,
            );
        }
        assert_eq!(state.players[0].hand.len(), 9);
        assert_eq!(state.players[1].hand.len(), 9);

        let mut events = Vec::new();
        let result = execute_cleanup(&mut state, &mut events);

        // Only the active player (P0) should be prompted.
        match result {
            Some(WaitingFor::DiscardToHandSize {
                player,
                count,
                cards,
            }) => {
                assert_eq!(player, PlayerId(0), "Only active player should discard");
                assert_eq!(count, 2);
                assert_eq!(cards.len(), 9);
            }
            other => panic!(
                "Expected DiscardToHandSize for active player, got {:?}",
                other
            ),
        }
        // P1's hand is completely untouched.
        assert_eq!(state.players[1].hand.len(), 9);
    }

    #[test]
    fn enqueue_extra_turn_publishes_the_stored_standard_record() {
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 2, 42);
        let mut events = Vec::new();

        enqueue_extra_turn(&mut state, PlayerId(1), PlayerId(0), &mut events);

        assert_eq!(
            state.extra_turns,
            vec![ExtraTurn {
                player: PlayerId(1),
                anchor: PlayerId(0),
                id: ExtraTurnId(1),
            }]
        );
        assert_eq!(
            events,
            vec![GameEvent::ExtraTurnCreated {
                player_id: PlayerId(1),
                anchor: PlayerId(0),
            }]
        );
    }

    #[test]
    fn enqueue_extra_turn_publishes_the_normalized_shared_turn_record() {
        let mut state = GameState::new(
            crate::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        let mut events = Vec::new();

        enqueue_extra_turn(&mut state, PlayerId(1), PlayerId(3), &mut events);

        assert_eq!(state.extra_turns.len(), 1);
        assert_eq!(events.len(), 1);
        let ExtraTurn { player, anchor, .. } = &state.extra_turns[0];
        let GameEvent::ExtraTurnCreated {
            player_id,
            anchor: event_anchor,
        } = &events[0]
        else {
            panic!("expected ExtraTurnCreated, got {:?}", events[0]);
        };
        assert_eq!((*player, *anchor), (PlayerId(0), PlayerId(2)));
        assert_eq!((*player_id, *event_anchor), (*player, *anchor));
    }

    #[test]
    fn extra_turn_takes_precedence_over_seat_order() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.turn_number = 1;
        // CR 500.7: Push extra turn for player 0 (in-sequence: anchor = player)
        enqueue_extra_turn(&mut state, PlayerId(0), PlayerId(0), &mut Vec::new());

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);

        // Extra turn player becomes active, not next in seat order
        assert_eq!(state.active_player, PlayerId(0));
        assert!(state.extra_turns.is_empty());
    }

    #[test]
    fn extra_turns_lifo_ordering() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.turn_number = 1;
        // CR 500.7: Push two extra turns — player 0 first, then player 1
        enqueue_extra_turn(&mut state, PlayerId(0), PlayerId(0), &mut Vec::new());
        enqueue_extra_turn(&mut state, PlayerId(1), PlayerId(0), &mut Vec::new());

        let mut events = Vec::new();

        // First start_next_turn: most recently created (player 1) taken first
        start_next_turn(&mut state, &mut events);
        assert_eq!(state.active_player, PlayerId(1));
        assert_eq!(state.extra_turns.len(), 1);

        // Second start_next_turn: player 0's extra turn
        start_next_turn(&mut state, &mut events);
        assert_eq!(state.active_player, PlayerId(0));
        assert!(state.extra_turns.is_empty());
    }

    /// CR 500.7: extras granted during C's turn resume with D, not with B.
    #[test]
    fn extra_turns_lifo_then_resume_specified_turn() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 4, 42);
        state.active_player = PlayerId(2); // C
                                           // During C: grant A then B (LIFO → B first)
        enqueue_extra_turn(&mut state, PlayerId(0), PlayerId(2), &mut Vec::new());
        enqueue_extra_turn(&mut state, PlayerId(1), PlayerId(2), &mut Vec::new());

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);
        assert_eq!(state.active_player, PlayerId(1), "LIFO: B's extra first");
        start_next_turn(&mut state, &mut events);
        assert_eq!(state.active_player, PlayerId(0), "then A's extra");
        start_next_turn(&mut state, &mut events);
        assert_eq!(
            state.active_player,
            PlayerId(3),
            "resume after specified turn C → D, not after A → B"
        );
        assert!(state.extra_turn_sequence_anchor.is_none());
    }

    /// CR 500.7: an extra granted during A's extra turn must retain the outer C
    /// anchor when the queue drains.
    #[test]
    fn extra_turn_nested_extra_preserves_outer_anchor() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 4, 42);
        state.active_player = PlayerId(2); // C
        enqueue_extra_turn(&mut state, PlayerId(0), PlayerId(2), &mut Vec::new());

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);
        assert_eq!(state.active_player, PlayerId(0), "C ends → A's extra");
        assert_eq!(
            state.extra_turn_sequence_anchor,
            Some(PlayerId(2)),
            "first pop must latch specified turn C"
        );

        enqueue_extra_turn(&mut state, PlayerId(1), PlayerId(0), &mut Vec::new());

        start_next_turn(&mut state, &mut events);
        assert_eq!(
            state.active_player,
            PlayerId(1),
            "during A: grant B → B's extra"
        );
        assert_eq!(
            state.extra_turn_sequence_anchor,
            Some(PlayerId(2)),
            "nested extra must not overwrite outer anchor"
        );

        start_next_turn(&mut state, &mut events);
        assert_eq!(
            state.active_player,
            PlayerId(3),
            "after nested extras drain, resume after original specified turn C → D"
        );
        assert!(state.extra_turn_sequence_anchor.is_none());
    }

    #[test]
    fn normal_turn_advance_when_no_extra_turns() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.turn_number = 1;
        // No extra turns queued

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);

        // Normal seat order advance
        assert_eq!(state.active_player, PlayerId(1));
    }

    #[test]
    fn two_headed_giant_natural_turn_advances_to_opposing_team() {
        let mut state = GameState::new(
            crate::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        state.active_player = PlayerId(0);
        state.turn_number = 1;

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);

        assert_eq!(state.active_player, PlayerId(2));
    }

    #[test]
    fn two_headed_giant_rotated_order_advances_to_next_team_representative() {
        let mut state = GameState::new(
            crate::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        crate::game::engine::start_game_with_starting_player(&mut state, PlayerId(1));

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);

        assert_eq!(
            state.seat_order,
            vec![PlayerId(1), PlayerId(2), PlayerId(3), PlayerId(0)]
        );
        assert_eq!(state.active_player, PlayerId(2));

        start_next_turn(&mut state, &mut events);

        assert_eq!(state.active_player, PlayerId(0));
    }

    #[test]
    fn free_for_all_natural_turn_still_advances_seat_by_seat() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 4, 42);
        state.active_player = PlayerId(0);
        state.turn_number = 1;

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);

        assert_eq!(state.active_player, PlayerId(1));
    }

    #[test]
    fn controlled_turn_uses_controller_then_grants_extra_turn_afterward() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.turn_number = 1;
        state
            .scheduled_turn_controls
            .push(crate::types::game_state::ScheduledTurnControl {
                target_player: PlayerId(1),
                controller: PlayerId(0),
                timestamp: 0,
                grant_extra_turn_after: true,
                window: crate::types::ability::ControlWindow::NextTurn,
            });

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);

        assert_eq!(state.active_player, PlayerId(1));
        assert_eq!(state.turn_decision_controller, Some(PlayerId(0)));
        assert_eq!(state.turn_decision_control_timestamp, Some(0));
        assert_eq!(state.priority_player, PlayerId(0));
        assert_eq!(state.scheduled_turn_controls.len(), 1);

        events.clear();
        start_next_turn(&mut state, &mut events);

        assert_eq!(state.active_player, PlayerId(1));
        assert_eq!(state.turn_decision_controller, None);
        assert_eq!(state.turn_decision_control_timestamp, None);
        assert_eq!(state.priority_player, PlayerId(1));
        assert!(state.scheduled_turn_controls.is_empty());
        assert!(state.extra_turns.is_empty());
        assert_eq!(state.extra_turn_sequence_anchor, Some(PlayerId(1)));

        let creations = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::ExtraTurnCreated { player_id, anchor } => Some((*player_id, *anchor)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(creations, vec![(PlayerId(1), PlayerId(1))]);
        let creation_index = events
            .iter()
            .position(|event| matches!(event, GameEvent::ExtraTurnCreated { .. }))
            .expect("controlled-turn release must publish its follow-up extra turn");
        let turn_started_index = events
            .iter()
            .position(|event| matches!(event, GameEvent::TurnStarted { .. }))
            .expect("the immediately selected extra turn must start");
        assert!(creation_index < turn_started_index);
    }

    #[test]
    fn controlled_turn_without_grant_publishes_no_extra_turn() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.turn_number = 1;
        state
            .scheduled_turn_controls
            .push(crate::types::game_state::ScheduledTurnControl {
                target_player: PlayerId(1),
                controller: PlayerId(0),
                timestamp: 0,
                grant_extra_turn_after: false,
                window: crate::types::ability::ControlWindow::NextTurn,
            });

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);
        assert_eq!(state.active_player, PlayerId(1));
        assert_eq!(state.turn_decision_controller, Some(PlayerId(0)));

        events.clear();
        start_next_turn(&mut state, &mut events);

        assert_eq!(state.active_player, PlayerId(0));
        assert!(state.scheduled_turn_controls.is_empty());
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::ExtraTurnCreated { .. })));
    }

    #[test]
    fn projected_turn_order_tracks_normal_and_reversed_multiplayer_order() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 4, 42);
        state.active_player = PlayerId(0);

        assert_eq!(
            projected_turn_order(&state, 4),
            vec![PlayerId(0), PlayerId(1), PlayerId(2), PlayerId(3)]
        );

        state.turn_direction = crate::types::phase::TurnDirection::Reversed;

        assert_eq!(
            projected_turn_order(&state, 4),
            vec![PlayerId(0), PlayerId(3), PlayerId(2), PlayerId(1)]
        );
    }

    #[test]
    fn projected_turn_order_skips_turn_counter_without_mutating_original() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 4, 42);
        state.active_player = PlayerId(0);
        state.turns_to_skip[1] = 1;

        let projected = projected_turn_order(&state, 3);

        assert_eq!(
            projected,
            vec![PlayerId(0), PlayerId(2), PlayerId(3)],
            "P1's skipped turn must not emit a display slot"
        );
        assert_eq!(
            state.turns_to_skip[1], 1,
            "projection must not consume the source state's skip counter"
        );
    }

    #[test]
    fn projected_turn_order_begin_turn_replacement_skips_extra_turn_cursor() {
        use crate::types::ability::ReplacementCondition;
        use crate::types::identifiers::ObjectId;

        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 4, 42);
        state.active_player = PlayerId(0);
        // Extra for P2 granted during P0's turn — anchor is the specified turn.
        enqueue_extra_turn(&mut state, PlayerId(2), PlayerId(0), &mut Vec::new());
        install_begin_turn_skip_permanent(
            &mut state,
            ObjectId(100),
            PlayerId(1),
            Some(ReplacementCondition::OnlyExtraTurn),
        );

        let projected = projected_turn_order(&state, 2);

        assert_eq!(
            projected,
            vec![PlayerId(0), PlayerId(1)],
            "skipped OOS extra for P2 resumes after specified turn P0 → P1, not after P2 → P3"
        );
        assert_eq!(
            state.extra_turns,
            vec![ExtraTurn {
                player: PlayerId(2),
                anchor: PlayerId(0),
                id: ExtraTurnId(1),
            }],
            "projection must not pop the source state's queued extra turn"
        );
        assert!(
            state.pending_replacement.is_none(),
            "read-only projection must not park a replacement choice"
        );
    }

    /// CR 500.4 + CR 611.2a: borrowed control of an opponent-scoped skip ends at
    /// the end step still ahead, but not at one that has already begun. The
    /// effect is installed directly. No printed card known to us lends control
    /// for this duration; Niko, Light of Hope prints it for a copy effect:
    /// "Shards you control become copies of it until the next end step."
    #[test]
    fn projected_turn_order_expires_until_next_end_step_control_before_the_end_step() {
        use crate::types::ability::{
            ContinuousModification, Duration, PlayerScope, ReplacementCondition, TargetFilter,
        };

        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 4, 42);
        state.active_player = PlayerId(0);
        enqueue_extra_turn(&mut state, PlayerId(0), PlayerId(0), &mut Vec::new());
        let skip = ObjectId(100);
        install_begin_turn_skip_permanent(
            &mut state,
            skip,
            PlayerId(0),
            Some(ReplacementCondition::OnlyExtraTurn),
        );
        scope_skip_to_opponents(&mut state, skip);
        state.add_transient_continuous_effect(
            skip,
            PlayerId(2),
            Duration::UntilNextStepOf {
                step: Phase::End,
                player: PlayerScope::AnyTurn,
            },
            TargetFilter::SpecificObject { id: skip },
            vec![ContinuousModification::ChangeController],
            None,
        );
        crate::game::layers::flush_layers(&mut state);
        assert_eq!(state.objects[&skip].controller, PlayerId(2), "reach guard");

        state.phase = Phase::PreCombatMain;
        assert_eq!(
            projected_turn_order(&state, 2),
            vec![PlayerId(0), PlayerId(0)]
        );

        state.phase = Phase::End;
        assert_eq!(
            projected_turn_order(&state, 2),
            vec![PlayerId(0), PlayerId(1)]
        );
    }

    #[test]
    fn projected_turn_order_controlled_turn_completion_enqueues_extra_turn() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 4, 42);
        state.active_player = PlayerId(1);
        state.turn_decision_controller = Some(PlayerId(2));
        state
            .scheduled_turn_controls
            .push(crate::types::game_state::ScheduledTurnControl {
                target_player: PlayerId(1),
                controller: PlayerId(2),
                timestamp: 0,
                grant_extra_turn_after: true,
                window: ControlWindow::NextTurn,
            });

        let before = serde_json::to_value(&state).unwrap();
        let projected = projected_turn_order(&state, 2);
        let after = serde_json::to_value(&state).unwrap();

        assert_eq!(
            projected,
            vec![PlayerId(1), PlayerId(1)],
            "the controller's promised extra turn for P1 appears before natural order resumes"
        );
        assert!(state.extra_turns.is_empty());
        assert_eq!(state.scheduled_turn_controls.len(), 1);
        assert_eq!(state.turn_decision_controller, Some(PlayerId(2)));
        assert_eq!(after, before, "projection must not mutate its source state");
    }

    #[test]
    fn projected_turn_order_activates_scheduled_control_then_releases_it() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 4, 42);
        state.active_player = PlayerId(0);
        state
            .scheduled_turn_controls
            .push(crate::types::game_state::ScheduledTurnControl {
                target_player: PlayerId(1),
                controller: PlayerId(2),
                timestamp: 0,
                grant_extra_turn_after: true,
                window: ControlWindow::NextTurn,
            });

        let before = serde_json::to_value(&state).unwrap();
        let projected = projected_turn_order(&state, 3);
        let after = serde_json::to_value(&state).unwrap();

        assert_eq!(
            projected,
            vec![PlayerId(0), PlayerId(1), PlayerId(1)],
            "scheduled control must bind to P1's natural turn, then grant P1 the follow-up extra turn"
        );
        assert!(state.extra_turns.is_empty());
        assert_eq!(state.scheduled_turn_controls.len(), 1);
        assert_eq!(state.turn_decision_controller, None);
        assert_eq!(after, before, "projection must not mutate its source state");
    }

    #[test]
    fn shared_team_control_retires_non_anchor_completed_turn() {
        let mut state = GameState::new(
            crate::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        state.seat_order = vec![PlayerId(1), PlayerId(2), PlayerId(3), PlayerId(0)];
        state.active_player = PlayerId(1);
        state.priority_player = PlayerId(2);
        state.turn_decision_controller = Some(PlayerId(2));
        state.turn_number = 1;
        state
            .scheduled_turn_controls
            .push(crate::types::game_state::ScheduledTurnControl {
                target_player: PlayerId(0),
                controller: PlayerId(2),
                timestamp: 0,
                grant_extra_turn_after: false,
                window: crate::types::ability::ControlWindow::NextTurn,
            });

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);

        assert_eq!(state.active_player, PlayerId(2));
        assert_eq!(state.turn_decision_controller, None);
        assert!(state.scheduled_turn_controls.is_empty());

        start_next_turn(&mut state, &mut events);

        assert_eq!(state.active_player, PlayerId(0));
        assert_eq!(state.turn_decision_controller, None);
        assert_eq!(state.priority_player, PlayerId(0));
    }

    #[test]
    fn newest_scheduled_control_for_target_takes_precedence() {
        let mut state = setup();
        state.active_player = PlayerId(0);
        state.turn_number = 1;
        state
            .scheduled_turn_controls
            .push(crate::types::game_state::ScheduledTurnControl {
                target_player: PlayerId(1),
                controller: PlayerId(0),
                timestamp: 1,
                grant_extra_turn_after: false,
                window: crate::types::ability::ControlWindow::NextTurn,
            });
        state
            .scheduled_turn_controls
            .push(crate::types::game_state::ScheduledTurnControl {
                target_player: PlayerId(1),
                controller: PlayerId(1),
                timestamp: 2,
                grant_extra_turn_after: false,
                window: crate::types::ability::ControlWindow::NextTurn,
            });

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);

        assert_eq!(state.active_player, PlayerId(1));
        assert_eq!(state.turn_decision_controller, Some(PlayerId(1)));
        assert_eq!(state.turn_decision_control_timestamp, Some(2));

        start_next_turn(&mut state, &mut events);

        assert_eq!(state.active_player, PlayerId(0));
        assert_eq!(state.turn_decision_controller, None);
        assert_eq!(state.turn_decision_control_timestamp, None);
        assert!(state.scheduled_turn_controls.is_empty());
    }

    // --- CR 724.2 phase-scoped (NextCombatPhase) player control ---

    fn schedule_combat_phase_control(
        state: &mut GameState,
        target: PlayerId,
        controller: PlayerId,
    ) {
        state
            .scheduled_turn_controls
            .push(crate::types::game_state::ScheduledTurnControl {
                target_player: target,
                controller,
                timestamp: 0,
                grant_extra_turn_after: false,
                window: ControlWindow::NextCombatPhase,
            });
    }

    /// CR 500.5 + CR 101.4: the ending phase's empty-pool events belong to the
    /// OUTGOING turn, so their APNAP order starts at the outgoing active
    /// player — even though `start_next_turn` has already rotated the turn by
    /// the time phase entry builds the queue.
    ///
    /// Three players, so "starts at the outgoing active player" and "starts at
    /// the incoming one" are distinguishable orders rather than a 2-seat swap.
    /// Mana burn makes the order observable: each player's emptied pool emits
    /// its own `ManaBurn`, in the order the drain processed them.
    #[test]
    fn cleanup_to_untap_empties_pools_in_the_outgoing_turn_apnap_order() {
        use crate::types::mana::{ManaType, ManaUnit};

        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        state.turn_number = 1;
        // Mana burn is a custom-format axis; `for_custom_rules` applies no gate
        // of its own, which is what lets a test reach it.
        let mut rules = crate::types::custom_format::old_school_93_94().rules;
        rules.legality.legal_sets = None;
        state.format_config = crate::types::format::FormatConfig::for_custom_rules(&rules);

        // Every player holds unspent mana, so every player burns and each one
        // contributes an event whose position reveals the order.
        for player in &mut state.players {
            player
                .mana_pool
                .add(ManaUnit::new(ManaType::Red, ObjectId(9_100), false, vec![]));
        }

        // The outgoing turn belongs to seat 1, so APNAP is 1, 2, 0. If the
        // anchor were taken after `start_next_turn`, it would be 2, 0, 1.
        state.active_player = PlayerId(1);
        state.phase = Phase::Cleanup;

        let mut events = Vec::new();
        advance_phase_once(&mut state, &mut events);

        let burn_order: Vec<PlayerId> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::ManaBurn { player_id, .. } => Some(*player_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            burn_order,
            vec![PlayerId(1), PlayerId(2), PlayerId(0)],
            "CR 101.4: the ending phase's APNAP order starts at the OUTGOING \
             active player, not the incoming one"
        );
        // Paired control: the turn really did roll over, so this is the
        // Cleanup -> Untap boundary and not an intra-turn step that never
        // exercised the anchor.
        assert_eq!(state.active_player, PlayerId(2));
    }

    /// A mana burn that defers through the CR 616.1 replacement pipeline still
    /// reports WHY life was lost.
    ///
    /// The deferred loss completes in `apply_life_loss_after_replacement` and
    /// never returns to `discharge_owed_life_losses`, so without the parked
    /// provenance the `ManaBurn` event is simply never emitted and the player
    /// sees life vanish with no stated cause.
    #[test]
    fn a_deferred_empty_pool_loss_still_names_its_cause_on_resume() {
        let mut state = GameState::new_two_player(42);
        state.pending_phase_transition_progress =
            Some(crate::types::game_state::PhaseTransitionProgress {
                remaining_players: VecDeque::new(),
                next_phase: Phase::Untap,
                previous_phase: Some(Phase::Cleanup),
                owed_life_loss: VecDeque::new(),
                in_flight_life_loss: Some(PendingEmptyPoolLifeLoss {
                    player_id: PlayerId(0),
                    amount: 2,
                    cause: EmptyPoolLifeLossCause::ManaBurn,
                }),
                entering_cleanup: false,
                drain_state: crate::types::game_state::PhaseTransitionDrainState::Ready,
                scheduled_begin: None,
            });

        // A replacement effect may have changed what was actually lost, so the
        // event must carry the pipeline's number (1), not the parked one (2).
        let mut events = Vec::new();
        note_empty_pool_life_loss_resolved(&mut state, PlayerId(0), 1, &mut events);
        assert_eq!(
            events
                .iter()
                .filter_map(|e| match e {
                    GameEvent::ManaBurn { player_id, amount } => Some((*player_id, *amount)),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            vec![(PlayerId(0), 1)],
            "the resumed loss must emit ManaBurn with the ACTUAL amount"
        );

        // Consumed: a later unrelated life loss must not inherit the cause.
        let mut again = Vec::new();
        note_empty_pool_life_loss_resolved(&mut state, PlayerId(0), 1, &mut again);
        assert!(
            again.is_empty(),
            "the parked provenance is consumed once, not reusable"
        );
    }

    // CR 724.2 + CR 506.1 + CR 511.3 (test 7.1 — the discriminating core): control
    // under a NextCombatPhase entry is active EXACTLY within the target's combat
    // phase. Owner decides upkeep/draw/precombat-main and postcombat-main/end;
    // controller pilots the five combat steps. Revert-to-red: removing the
    // `finish_enter_phase` ACTIVATE branch → combat steps stay owner-controlled;
    // removing the RELEASE branch → PostCombatMain stays controller-controlled.
    #[test]
    fn next_combat_phase_control_active_only_during_combat() {
        let mut state = setup();
        let owner = PlayerId(1);
        let controller = PlayerId(0);
        state.active_player = owner;
        state.phase = Phase::Untap;
        schedule_combat_phase_control(&mut state, owner, controller);
        let mut events = Vec::new();

        for phase in [Phase::Upkeep, Phase::Draw, Phase::PreCombatMain] {
            enter_phase(&mut state, phase, &mut events, None);
            assert_eq!(
                turn_control::turn_decision_maker(&state),
                owner,
                "{phase:?}: owner decides before combat"
            );
        }
        for phase in [
            Phase::BeginCombat,
            Phase::DeclareAttackers,
            Phase::DeclareBlockers,
            Phase::CombatDamage,
            Phase::EndCombat,
        ] {
            enter_phase(&mut state, phase, &mut events, None);
            assert_eq!(
                turn_control::turn_decision_maker(&state),
                controller,
                "{phase:?}: controller pilots combat"
            );
        }
        for phase in [Phase::PostCombatMain, Phase::End] {
            enter_phase(&mut state, phase, &mut events, None);
            assert_eq!(
                turn_control::turn_decision_maker(&state),
                owner,
                "{phase:?}: released — owner decides after combat"
            );
        }
        assert_eq!(state.turn_decision_control_timestamp, None);
        assert!(
            state.scheduled_turn_controls.is_empty(),
            "entry consumed by the phase-boundary release"
        );
    }

    fn assert_full_turn_and_combat_controls_compose(
        full_turn_timestamp: u64,
        combat_timestamp: u64,
        expected_combat_controller: PlayerId,
    ) {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        state.turn_number = 1;
        let target = PlayerId(1);
        let full_turn_controller = PlayerId(0);
        let combat_controller = PlayerId(2);
        state.active_player = PlayerId(0);
        state
            .scheduled_turn_controls
            .push(crate::types::game_state::ScheduledTurnControl {
                target_player: target,
                controller: full_turn_controller,
                timestamp: full_turn_timestamp,
                grant_extra_turn_after: false,
                window: ControlWindow::NextTurn,
            });
        state
            .scheduled_turn_controls
            .push(crate::types::game_state::ScheduledTurnControl {
                target_player: target,
                controller: combat_controller,
                timestamp: combat_timestamp,
                grant_extra_turn_after: false,
                window: ControlWindow::NextCombatPhase,
            });
        let mut events = Vec::new();

        start_next_turn(&mut state, &mut events);
        assert_eq!(state.active_player, target);
        assert_eq!(
            turn_control::turn_decision_maker(&state),
            full_turn_controller,
            "the full-turn control applies before combat"
        );

        enter_phase(&mut state, Phase::BeginCombat, &mut events, None);
        assert_eq!(
            turn_control::turn_decision_maker(&state),
            expected_combat_controller,
            "the newest currently applicable effect controls combat"
        );

        enter_phase(&mut state, Phase::PostCombatMain, &mut events, None);
        assert_eq!(
            turn_control::turn_decision_maker(&state),
            full_turn_controller,
            "the full-turn control resumes when combat-only control ends"
        );
        assert_eq!(state.scheduled_turn_controls.len(), 1);
        assert_eq!(
            state.scheduled_turn_controls[0].window,
            ControlWindow::NextTurn
        );
    }

    // CR 724.1a + CR 724.2: independently applicable full-turn and combat-only
    // effects coexist. During combat the newest applicable effect wins; after
    // combat, the still-applicable full-turn effect resumes.
    #[test]
    fn newer_combat_control_temporarily_overrides_full_turn_control() {
        assert_full_turn_and_combat_controls_compose(10, 20, PlayerId(2));
    }

    // CR 724.1a + CR 724.2: timestamp precedence applies only among effects
    // currently applicable, so an older combat-only effect never displaces a
    // newer full-turn effect even while both windows overlap.
    #[test]
    fn newer_full_turn_control_remains_authoritative_during_combat() {
        assert_full_turn_and_combat_controls_compose(20, 10, PlayerId(0));
    }

    // CR 724.1a: once the newest effect takes control of the matching combat
    // phase, older effects it overwrote do not survive to control later phases.
    #[test]
    fn newest_combat_control_discards_older_same_window_effects() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        state.active_player = PlayerId(1);
        for (controller, timestamp) in [(PlayerId(0), 10), (PlayerId(2), 20)] {
            state
                .scheduled_turn_controls
                .push(crate::types::game_state::ScheduledTurnControl {
                    target_player: PlayerId(1),
                    controller,
                    timestamp,
                    grant_extra_turn_after: false,
                    window: ControlWindow::NextCombatPhase,
                });
        }
        let mut events = Vec::new();

        enter_phase(&mut state, Phase::BeginCombat, &mut events, None);
        assert_eq!(turn_control::turn_decision_maker(&state), PlayerId(2));
        assert_eq!(state.scheduled_turn_controls.len(), 1);

        enter_phase(&mut state, Phase::PostCombatMain, &mut events, None);
        assert!(state.scheduled_turn_controls.is_empty());
        assert_eq!(turn_control::turn_decision_maker(&state), PlayerId(1));
    }

    // CR 506.8d (by analogy) + CR 500.8 (test 7.2 — first-only latch): with two
    // combat phases in one turn, control binds to the FIRST only. Revert-to-red:
    // removing the `next == Phase::BeginCombat` arm of the release condition leaves
    // the controller piloting combat phase 2.
    #[test]
    fn first_combat_phase_only_latch() {
        let mut state = setup();
        let owner = PlayerId(1);
        let controller = PlayerId(0);
        state.active_player = owner;
        state.phase = Phase::PreCombatMain;
        schedule_combat_phase_control(&mut state, owner, controller);
        let mut events = Vec::new();

        enter_phase(&mut state, Phase::BeginCombat, &mut events, None);
        assert_eq!(
            turn_control::turn_decision_maker(&state),
            controller,
            "combat phase 1: controller pilots"
        );
        enter_phase(&mut state, Phase::EndCombat, &mut events, None);
        assert_eq!(turn_control::turn_decision_maker(&state), controller);

        // CR 500.8: a second (extra) combat phase begins.
        enter_phase(&mut state, Phase::BeginCombat, &mut events, None);
        assert_eq!(
            turn_control::turn_decision_maker(&state),
            owner,
            "combat phase 2: control released, not rebound (first-only)"
        );
        assert!(
            state.scheduled_turn_controls.is_empty(),
            "entry released at the second BeginCombat"
        );
    }

    // CR 724.1b + Scryfall ruling 2025-10-02 (test 7.3 — carry): a skipped combat
    // phase does NOT lapse the control; it carries to the combat phase the target
    // actually takes. A wholly-skipped combat never enters
    // `finish_enter_phase(BeginCombat)`, so activation never fires and the entry
    // persists across the turn boundary. Revert-to-red: removing the ACTIVATE
    // branch → the final BeginCombat leaves control with the owner (no activation),
    // so the carry-activation assertion fails.
    #[test]
    fn next_combat_phase_control_carries_across_skipped_combat() {
        let mut state = setup();
        let owner = PlayerId(1);
        let controller = PlayerId(0);
        state.active_player = owner;
        state.phase = Phase::Untap;
        schedule_combat_phase_control(&mut state, owner, controller);
        let mut events = Vec::new();

        // Owner's turn with combat SKIPPED — never enter BeginCombat.
        for phase in [
            Phase::Upkeep,
            Phase::Draw,
            Phase::PreCombatMain,
            Phase::PostCombatMain,
            Phase::End,
            Phase::Cleanup,
        ] {
            enter_phase(&mut state, phase, &mut events, None);
        }
        assert_eq!(
            state.turn_decision_controller, None,
            "no activation on a combat-less turn"
        );

        // Turn boundary: the NextCombatPhase entry must SURVIVE (carry).
        start_next_turn(&mut state, &mut events); // -> P0's turn
        assert_eq!(
            state.scheduled_turn_controls.len(),
            1,
            "carry: entry survives the combat-less turn boundary"
        );
        assert_eq!(state.turn_decision_controller, None);
        start_next_turn(&mut state, &mut events); // -> owner (P1) again
        assert_eq!(state.active_player, owner);

        // Owner now actually takes a combat phase → control activates.
        enter_phase(&mut state, Phase::BeginCombat, &mut events, None);
        assert_eq!(
            turn_control::turn_decision_maker(&state),
            controller,
            "carried control activates at the combat phase actually taken"
        );
    }

    // CR 724.5 + CR 506.2 (test 7.5 — 3+ players): only the controlled active
    // player's seat reroutes to the controller; every other seat decides for
    // itself. Revert-to-red: removing the ACTIVATE branch → O's seat routes to
    // itself (no controller bound), failing the first assertion.
    #[test]
    fn next_combat_phase_control_multiplayer_seat_scoping() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 4, 42);
        let controller = PlayerId(0);
        let owner = PlayerId(1);
        let bystander = PlayerId(2);
        state.active_player = owner;
        state.phase = Phase::PreCombatMain;
        schedule_combat_phase_control(&mut state, owner, controller);
        let mut events = Vec::new();

        enter_phase(&mut state, Phase::BeginCombat, &mut events, None);
        assert_eq!(turn_control::turn_decision_maker(&state), controller);
        assert_eq!(
            state.priority_player, controller,
            "the controlled active player's authorized submitter holds priority"
        );
        let waiting_for = auto_advance(&mut state, &mut events);
        assert!(matches!(
            waiting_for,
            WaitingFor::Priority { player } if player == owner
        ));
        assert_eq!(
            turn_control::authorized_submitter_for_player(&state, owner),
            controller,
            "controlled active player's seat routes to the controller"
        );
        assert_eq!(
            turn_control::authorized_submitter_for_player(&state, bystander),
            bystander,
            "a third player still decides for themselves"
        );
        assert_eq!(
            turn_control::authorized_submitter_for_player(&state, controller),
            controller,
            "the controller's own seat is unchanged"
        );
    }

    // --- BeginTurn / BeginPhase replacement pipeline (CR 614.1b, CR 614.10) ---

    fn install_begin_turn_skip_permanent(
        state: &mut GameState,
        obj_id: crate::types::identifiers::ObjectId,
        controller: PlayerId,
        condition: Option<crate::types::ability::ReplacementCondition>,
    ) {
        use crate::game::game_object::GameObject;
        use crate::types::ability::ReplacementDefinition;
        use crate::types::identifiers::CardId;
        use crate::types::replacements::ReplacementEvent;

        let mut obj = GameObject::new(
            obj_id,
            CardId(42),
            controller,
            "Stranglehold".to_string(),
            Zone::Battlefield,
        );
        let mut def = ReplacementDefinition::new(ReplacementEvent::BeginTurn);
        if let Some(cond) = condition {
            def = def.condition(cond);
        }
        obj.replacement_definitions = vec![def].into();
        state.objects.insert(obj_id, obj);
        state.battlefield.push_back(obj_id);
    }

    /// The printed "an opponent" scope (Stranglehold) on the permanent above.
    fn scope_skip_to_opponents(state: &mut GameState, obj_id: ObjectId) {
        use crate::types::ability::ReplacementPlayerScope;

        let obj = state.objects.get_mut(&obj_id).unwrap();
        let mut def = obj
            .replacement_definitions
            .iter_all()
            .next()
            .cloned()
            .expect("the skip permanent carries its definition");
        def.valid_player = Some(ReplacementPlayerScope::Opponent);
        obj.replacement_definitions = vec![def].into();
    }

    #[test]
    fn opponent_scoped_extra_turn_skip_spares_the_controllers_team() {
        // CR 102.3 + CR 805.8: in Two-Headed Giant, Stranglehold controlled by
        // P1 skips the other team's extra turns, not its own team's.
        use crate::types::ability::ReplacementCondition;
        use crate::types::format::FormatConfig;

        for (taker, skipped) in [(PlayerId(0), false), (PlayerId(2), true)] {
            let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
            state.turn_number = 1;
            state.active_player = taker;
            install_begin_turn_skip_permanent(
                &mut state,
                ObjectId(100),
                PlayerId(1),
                Some(ReplacementCondition::OnlyExtraTurn),
            );
            scope_skip_to_opponents(&mut state, ObjectId(100));
            assert!(!super::super::players::is_opponent(
                &state,
                PlayerId(1),
                PlayerId(0)
            ));
            assert!(super::super::players::is_opponent(
                &state,
                PlayerId(1),
                PlayerId(2)
            ));
            let mut events = Vec::new();
            enqueue_extra_turn(&mut state, taker, taker, &mut events);

            start_next_turn(&mut state, &mut events);

            assert_eq!(
                events.iter().any(|e| matches!(
                    e,
                    GameEvent::ReplacementApplied { event_type, .. } if event_type == "BeginTurn"
                )),
                skipped,
                "taker {taker:?}"
            );
            assert_eq!(state.current_extra_turn.is_none(), skipped);
            assert!(
                [PlayerId(0), PlayerId(1)].contains(&state.active_player),
                "P0's team takes its own extra turn, or follows P2's skipped one"
            );
        }
    }

    #[test]
    fn opponent_scoped_extra_turn_skip_follows_the_controller_not_the_owner() {
        // CR 109.5: "an opponent" is relative to Stranglehold's controller (P1),
        // not its owner (P0).
        use crate::types::ability::ReplacementCondition;

        for (taker, expected) in [
            (PlayerId(0), [PlayerId(0), PlayerId(1), PlayerId(2)]),
            (PlayerId(1), [PlayerId(1), PlayerId(1), PlayerId(2)]),
        ] {
            let mut state =
                GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
            state.active_player = taker;
            install_begin_turn_skip_permanent(
                &mut state,
                ObjectId(100),
                PlayerId(0),
                Some(ReplacementCondition::OnlyExtraTurn),
            );
            scope_skip_to_opponents(&mut state, ObjectId(100));
            let obj = state.objects.get_mut(&ObjectId(100)).unwrap();
            obj.controller = PlayerId(1);
            obj.base_controller = Some(PlayerId(1));
            assert_eq!((obj.owner, obj.controller), (PlayerId(0), PlayerId(1)));
            enqueue_extra_turn(&mut state, taker, taker, &mut Vec::new());

            assert_eq!(projected_turn_order(&state, 3), expected, "taker {taker:?}");
        }
    }

    #[test]
    fn stranglehold_skips_extra_turn_not_normal_turn() {
        // CR 500.7 + CR 614.10: Stranglehold-class permanent with
        // `OnlyExtraTurn` must skip extra turns but leave natural turns alone.
        use crate::types::ability::ReplacementCondition;
        use crate::types::identifiers::ObjectId;

        let mut state = setup();
        state.active_player = PlayerId(0);
        state.turn_number = 1;
        let starting_p0_turns_taken = state.players[0].turns_taken;
        let exiled = exile_with_next_turn_permission(&mut state, PlayerId(0));
        let unarmed = Duration::UntilEndOfNextTurnOf {
            player: PlayerScope::Controller,
        };
        assert_eq!(
            state.objects[&exiled].casting_permissions[0]
                .lifetime()
                .duration,
            Some(&unarmed)
        );

        install_begin_turn_skip_permanent(
            &mut state,
            ObjectId(100),
            PlayerId(1),
            Some(ReplacementCondition::OnlyExtraTurn),
        );
        // CR 611.2a: P0-keyed turn-start deadlines — both must survive the
        // skipped extra turn (no turn begins) and retire at P0's natural turn.
        let deadline_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Deadline Source".to_string(),
            Zone::Battlefield,
        );
        for duration in [
            Duration::UntilNextTurnOf {
                player: PlayerScope::Controller,
            },
            Duration::UntilNextTurnOf {
                player: PlayerScope::SpecificPlayer { id: PlayerId(0) },
            },
        ] {
            assert!(
                state
                    .add_transient_continuous_effect(
                        deadline_source,
                        PlayerId(0),
                        duration,
                        TargetFilter::SpecificObject {
                            id: deadline_source
                        },
                        vec![ContinuousModification::AddPower { value: 1 }],
                        None,
                    )
                    .is_some(),
                "reach guard: P0's turn-start deadline TCE installed"
            );
        }
        assert_eq!(
            state.transient_continuous_effects.len(),
            2,
            "reach guard: both P0 turn-start deadlines installed"
        );

        // Push an extra turn for player 0 (in-sequence). With no further extras,
        // the next natural turn after the skip should go to player 1.
        enqueue_extra_turn(&mut state, PlayerId(0), PlayerId(0), &mut Vec::new());

        let mut events = Vec::new();
        cross_turn_boundary(&mut state, &mut events);

        // The extra turn was popped and skipped; recursion fell through to
        // a natural turn for the next seat.
        assert!(state.extra_turns.is_empty(), "extra turn must be consumed");
        assert_eq!(
            state.active_player,
            PlayerId(1),
            "after skipping P0's extra turn, P1 should take their natural turn"
        );
        assert_eq!(
            state.transient_continuous_effects.len(),
            2,
            "CR 500.11 + CR 614.10a: the skipped extra turn must not retire P0's turn-start deadlines"
        );
        // P0's turns_taken must NOT have incremented for the skipped turn
        // (the skip happens before the increment in start_next_turn).
        assert_eq!(
            state.players[0].turns_taken, starting_p0_turns_taken,
            "skipped turn must not count toward P0's turns_taken"
        );
        // A ReplacementApplied event must have been emitted for the skip.
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::ReplacementApplied { event_type, .. } if event_type == "BeginTurn"
            )),
            "ReplacementApplied BeginTurn event should be emitted on skip"
        );
        assert_eq!(
            state.objects[&exiled].casting_permissions[0]
                .lifetime()
                .duration,
            Some(&unarmed),
            "the skipped extra turn must leave the casting permission unarmed"
        );

        cross_turn_boundary(&mut state, &mut Vec::new());
        assert_eq!(state.active_player, PlayerId(0));
        assert_eq!(state.players[0].turns_taken, starting_p0_turns_taken + 1);
        assert!(
            state.transient_continuous_effects.is_empty(),
            "CR 611.2a: P0's natural turn's Untap entry retires both P0 turn-start deadlines"
        );
        assert_eq!(
            state.objects[&exiled].casting_permissions[0]
                .lifetime()
                .duration,
            Some(&Duration::UntilEndOfTurn),
            "the normal turn must arm the same casting permission"
        );
    }

    #[test]
    fn stranglehold_does_not_skip_natural_turn() {
        // CR 500.7: Natural turn (no extra_turns push) must NOT be skipped
        // even when a Stranglehold-class replacement is on the battlefield.
        use crate::types::ability::ReplacementCondition;
        use crate::types::identifiers::ObjectId;

        let mut state = setup();
        state.active_player = PlayerId(0);
        state.turn_number = 1;

        install_begin_turn_skip_permanent(
            &mut state,
            ObjectId(100),
            PlayerId(1),
            Some(ReplacementCondition::OnlyExtraTurn),
        );

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);

        // Natural advance to P1 — not skipped.
        assert_eq!(state.active_player, PlayerId(1));
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::ReplacementApplied { event_type, .. } if event_type == "BeginTurn"
            )),
            "no skip should fire for a natural turn"
        );
    }

    #[test]
    fn phase_pipeline_prevented_skips_that_phase() {
        // CR 614.1b + CR 500.11: An unconditional BeginPhase replacement causes
        // advance_phase to loop and land on the phase AFTER the skipped one.
        // We tightly scope the skip to a single phase by mutating the
        // replacement definition's matcher indirectly: we install the skip,
        // advance past the first phase, then remove the skip so the test
        // terminates deterministically.
        use crate::game::game_object::GameObject;
        use crate::types::ability::ReplacementDefinition;
        use crate::types::identifiers::{CardId, ObjectId};

        let mut state = setup();
        state.active_player = PlayerId(0);
        state.phase = Phase::Untap;

        let mut obj = GameObject::new(
            ObjectId(200),
            CardId(99),
            PlayerId(1),
            "SkipPhase".to_string(),
            Zone::Battlefield,
        );
        obj.replacement_definitions = vec![ReplacementDefinition::new(
            crate::types::replacements::ReplacementEvent::BeginPhase,
        )]
        .into();
        state.objects.insert(ObjectId(200), obj);
        state.battlefield.push_back(ObjectId(200));

        let mut events = Vec::new();

        // This will skip every phase until Cleanup→Untap starts the next turn,
        // which is the guaranteed termination point (no BeginPhase pipeline is
        // run on the Cleanup→Untap crossover; it goes through start_next_turn).
        advance_phase(&mut state, &mut events);

        // At least one BeginPhase ReplacementApplied must have fired.
        let begin_phase_applied_count = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    GameEvent::ReplacementApplied { event_type, .. } if event_type == "BeginPhase"
                )
            })
            .count();
        assert!(
            begin_phase_applied_count >= 1,
            "at least one BeginPhase skip must have fired, got {}",
            begin_phase_applied_count
        );
    }

    /// CR 616.1 + CR 500.8: a declined replacement of a combat's beginning lets it
    /// begin after the answer, with what its schedule entry carried. Nothing of the
    /// step happens before then. No printed card makes a phase's beginning optional
    /// (the nearest is False Peace, which is mandatory: "Target player skips all
    /// combat phases of their next turn."); `ReplacementMode::Optional` on a
    /// BeginPhase definition is the shape the engine can express that reaches this
    /// arm, so the object here is synthetic.
    #[test]
    fn phase_begin_choice_keeps_the_scheduled_entry_until_the_step_begins() {
        use crate::game::game_object::GameObject;
        use crate::types::ability::ReplacementMode;
        use crate::types::replacements::ReplacementEvent;

        let mut state = setup();
        state.active_player = PlayerId(0);
        state.phase = Phase::EndCombat;
        state.extra_phases.push(ExtraPhase {
            anchor: Phase::EndCombat,
            segment: TurnSegment::Phase(PhaseGroup::Combat),
            attacker_restriction: Some(TargetFilter::Any),
            attacker_restriction_source: Some(ObjectId(99)),
            id: Default::default(),
        });
        let mut obj = GameObject::new(
            ObjectId(200),
            CardId(99),
            PlayerId(1),
            "MaySkipPhase".to_string(),
            Zone::Battlefield,
        );
        obj.replacement_definitions =
            vec![ReplacementDefinition::new(ReplacementEvent::BeginPhase)
                .mode(ReplacementMode::Optional { decline: None })]
            .into();
        state.objects.insert(ObjectId(200), obj);
        state.battlefield.push_back(ObjectId(200));

        let mut events = Vec::new();
        assert!(matches!(
            advance_phase_once(&mut state, &mut events),
            AdvancePhaseOnce::Entry(entry)
                if matches!(*entry, PhaseEntryOutcome::AwaitingBeginChoice)
        ));
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert_eq!(state.phase, Phase::EndCombat);
        assert!(state.current_combat_attacker_restriction.is_none());

        let result = replacement::continue_replacement(&mut state, 1, &mut events);
        assert!(matches!(result, ReplacementResult::Execute(_)));
        resume_phase_begin_choice(&mut state, result, &mut events);

        assert_eq!(state.phase, Phase::BeginCombat);
        assert!(state.pending_phase_transition_progress.is_none());
        assert_eq!(
            state.current_combat_attacker_restriction,
            Some(TargetFilter::Any)
        );
        assert_eq!(
            state.current_combat_attacker_restriction_source,
            Some(ObjectId(99))
        );
    }

    #[test]
    fn phase_begin_abandonment_retires_only_its_unanswered_transition() {
        let mut state = setup();
        state.phase = Phase::EndCombat;
        state.pending_phase_transition_progress = Some(PhaseTransitionProgress {
            remaining_players: std::collections::VecDeque::new(),
            next_phase: Phase::BeginCombat,
            previous_phase: Some(Phase::EndCombat),
            owed_life_loss: std::collections::VecDeque::new(),
            in_flight_life_loss: None,
            entering_cleanup: false,
            drain_state: PhaseTransitionDrainState::AwaitingBeginChoice,
            scheduled_begin: None,
        });

        abandon_phase_begin_choice(&mut state, Phase::Upkeep);
        assert!(state.pending_phase_transition_progress.is_some());
        state
            .pending_phase_transition_progress
            .as_mut()
            .unwrap()
            .drain_state = PhaseTransitionDrainState::Ready;
        abandon_phase_begin_choice(&mut state, Phase::BeginCombat);
        assert!(state.pending_phase_transition_progress.is_some());
        state
            .pending_phase_transition_progress
            .as_mut()
            .unwrap()
            .drain_state = PhaseTransitionDrainState::AwaitingBeginChoice;
        abandon_phase_begin_choice(&mut state, Phase::BeginCombat);
        assert!(state.pending_phase_transition_progress.is_none());
        assert_eq!(
            state.phase,
            Phase::EndCombat,
            "cancellation must not begin the step"
        );
    }

    #[test]
    fn phase_pipeline_skip_is_one_transition_hop() {
        use crate::game::game_object::GameObject;
        use crate::types::ability::ReplacementDefinition;
        use crate::types::identifiers::{CardId, ObjectId};

        let mut state = setup();
        state.active_player = PlayerId(0);
        state.phase = Phase::Untap;

        let mut obj = GameObject::new(
            ObjectId(200),
            CardId(99),
            PlayerId(1),
            "SkipPhase".to_string(),
            Zone::Battlefield,
        );
        obj.replacement_definitions = vec![ReplacementDefinition::new(
            crate::types::replacements::ReplacementEvent::BeginPhase,
        )]
        .into();
        state.objects.insert(ObjectId(200), obj);
        state.battlefield.push_back(ObjectId(200));

        let mut events = Vec::new();
        assert!(matches!(
            advance_phase_hop(&mut state, &mut events),
            PhaseHop::Skipped
        ));
        assert_eq!(state.phase, Phase::Upkeep);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, GameEvent::PhaseChanged { .. })),
            "a skipped hop must not enter its prevented phase"
        );

        state.objects.remove(&ObjectId(200));
        state.battlefield.clear();
        assert!(matches!(
            advance_phase_hop(&mut state, &mut events),
            PhaseHop::Entry(entry)
                if matches!(*entry, PhaseEntryOutcome::Entered { successor: Phase::Draw })
        ));
    }

    /// CR 122.1d + CR 101.2: Fear of Sleep Paralysis — stun counters can't be
    /// removed from permanents your opponents control. When the opponent's
    /// creature would untap and has a stun counter, the counter stays and the
    /// creature remains tapped.
    #[test]
    fn execute_untap_honors_counters_cant_be_removed_static() {
        use crate::types::ability::{ControllerRef, StaticDefinition, TargetFilter, TypedFilter};
        use crate::types::counter::CounterType;
        use crate::types::statics::StaticMode;
        use crate::types::zones::Zone;

        let mut state = setup();
        // Player 1 is the active player (their untap step).
        state.active_player = PlayerId(1);

        // Player 0 controls Fear of Sleep Paralysis (the source of the static).
        let source = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Fear of Sleep Paralysis".to_string(),
            Zone::Battlefield,
        );
        {
            let def = StaticDefinition::new(StaticMode::CountersCantBeRemoved {
                counter_type: CounterType::Stun,
            })
            .affected(TargetFilter::Typed(
                TypedFilter::permanent().controller(ControllerRef::Opponent),
            ));
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Enchantment);
            obj.static_definitions.push(def);
        }

        // Player 1 controls a creature with a stun counter, tapped.
        let stunned = create_object(
            &mut state,
            CardId(11),
            PlayerId(1),
            "Stunned Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&stunned).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Creature);
            obj.tapped = true;
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Stun, 1);
        }

        let duration_id = install_stun_duration(&mut state, stunned);
        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        assert_eq!(
            stun_removal_commands(&state, stunned),
            0,
            "a blocked main-untap removal records no command"
        );
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .any(|effect| effect.id == duration_id),
            "blocked main untap cannot retire the duration"
        );

        // The creature must stay tapped — the stun counter blocks the untap.
        assert!(
            state.objects[&stunned].tapped,
            "creature with blocked stun counter must stay tapped"
        );
        // The stun counter must NOT have been removed.
        assert_eq!(
            state.objects[&stunned]
                .counters(Reader::Outside)
                .get(&CounterType::Stun),
            Some(&1),
            "stun counter must remain when removal is blocked"
        );
        // No CounterRemoved event should have been emitted.
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::CounterRemoved { object_id, .. } if *object_id == stunned
            )),
            "no CounterRemoved event when removal is blocked"
        );
    }

    /// Inverse test: without Fear of Sleep Paralysis, a stunned creature's stun
    /// counter IS removed at the untap step (CR 122.1d baseline).
    #[test]
    fn execute_untap_removes_stun_counter_without_prohibition() {
        use crate::types::counter::CounterType;
        use crate::types::zones::Zone;

        let mut state = setup();
        state.active_player = PlayerId(1);

        let stunned = create_object(
            &mut state,
            CardId(11),
            PlayerId(1),
            "Stunned Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&stunned).unwrap();
            obj.tapped = true;
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Stun, 1);
        }

        let duration_id = install_stun_duration(&mut state, stunned);
        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        assert_eq!(
            stun_removal_commands(&state, stunned),
            1,
            "the unblocked main untap records one command"
        );
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .all(|effect| effect.id != duration_id),
            "accepted main untap retires the last-stun duration"
        );

        // The creature stays tapped (stun counter was removed instead of untapping).
        assert!(
            state.objects[&stunned].tapped,
            "creature stays tapped when stun counter is removed (CR 122.1d)"
        );
        // The stun counter must have been removed.
        assert!(
            !state.objects[&stunned]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Stun),
            "stun counter must be removed at untap step (CR 122.1d baseline)"
        );
        // A CounterRemoved event must have been emitted.
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::CounterRemoved { object_id, counter_type, .. }
                    if *object_id == stunned && *counter_type == CounterType::Stun
            )),
            "CounterRemoved event must fire for baseline stun removal"
        );
    }

    /// CR 122.1d + CR 101.2: The Seedborn Muse untap path honors
    /// `CountersCantBeRemoved` — a stunned opponent permanent protected by the
    /// prohibition keeps its stun counter even during the Seedborn pass.
    #[test]
    fn execute_seedborn_statics_honors_counters_cant_be_removed() {
        use crate::types::ability::{ControllerRef, StaticDefinition, TargetFilter, TypedFilter};
        use crate::types::counter::CounterType;
        use crate::types::statics::StaticMode;
        use crate::types::zones::Zone;

        let mut state = setup();
        // Player 0 is the active player (their untap step).
        state.active_player = PlayerId(0);

        // Player 1 controls Seedborn Muse — untaps their stuff during P0's step.
        let seedborn = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Seedborn Muse".to_string(),
            Zone::Battlefield,
        );
        install_seedborn_static(&mut state, seedborn);
        mark_as_creature(&mut state, seedborn);

        // Player 1 also controls a stunned creature.
        let stunned = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Stunned Bear".to_string(),
            Zone::Battlefield,
        );
        mark_as_creature(&mut state, stunned);
        state.objects.get_mut(&stunned).unwrap().tapped = true;
        state
            .objects
            .get_mut(&stunned)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Stun, 1);

        // Player 0 controls the prohibition (Fear of Sleep Paralysis).
        // Its filter is "permanents your opponents control" — Player 1's
        // permanents are opponents of Player 0.
        let prohib = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Fear of Sleep Paralysis".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&prohib)
            .unwrap()
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Enchantment);
        let def = StaticDefinition::new(StaticMode::CountersCantBeRemoved {
            counter_type: CounterType::Stun,
        })
        .affected(TargetFilter::Typed(
            TypedFilter::permanent().controller(ControllerRef::Opponent),
        ));
        state
            .objects
            .get_mut(&prohib)
            .unwrap()
            .static_definitions
            .push(def);

        let duration_id = install_stun_duration(&mut state, stunned);
        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        assert_eq!(
            stun_removal_commands(&state, stunned),
            0,
            "a blocked Seedborn removal records no command"
        );
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .any(|effect| effect.id == duration_id),
            "blocked Seedborn untap cannot retire the duration"
        );

        // The stun counter must remain — the Seedborn pass is blocked.
        assert_eq!(
            state.objects[&stunned]
                .counters(Reader::Outside)
                .get(&CounterType::Stun)
                .copied(),
            Some(1),
            "Seedborn pass must not remove stun counter when blocked by CountersCantBeRemoved"
        );
        // The creature must remain tapped (stun counter prevents untap).
        assert!(
            state.objects[&stunned].tapped,
            "stunned creature must stay tapped during Seedborn pass when counter removal is blocked"
        );
    }

    /// Inverse: without the prohibition, the Seedborn Muse pass removes the
    /// stun counter normally per CR 122.1d.
    #[test]
    fn execute_seedborn_statics_removes_stun_counter_without_prohibition() {
        use crate::types::counter::CounterType;
        use crate::types::zones::Zone;

        let mut state = setup();
        // Player 0 is the active player (their untap step).
        state.active_player = PlayerId(0);

        // Player 1 controls Seedborn Muse.
        let seedborn = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Seedborn Muse".to_string(),
            Zone::Battlefield,
        );
        install_seedborn_static(&mut state, seedborn);
        mark_as_creature(&mut state, seedborn);

        // Player 1 also controls a stunned creature.
        let stunned = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Stunned Bear".to_string(),
            Zone::Battlefield,
        );
        mark_as_creature(&mut state, stunned);
        state.objects.get_mut(&stunned).unwrap().tapped = true;
        state
            .objects
            .get_mut(&stunned)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Stun, 1);

        let duration_id = install_stun_duration(&mut state, stunned);
        let mut events = Vec::new();
        execute_untap(&mut state, &mut events);

        assert_eq!(
            stun_removal_commands(&state, stunned),
            1,
            "the Seedborn route records one accepted removal"
        );
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .all(|effect| effect.id != duration_id),
            "accepted Seedborn untap retires the last-stun duration"
        );

        // Without prohibition, the stun counter is removed per CR 122.1d.
        assert!(
            !state.objects[&stunned]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Stun),
            "stun counter must be removed during Seedborn pass (CR 122.1d baseline)"
        );
        // A CounterRemoved event must have been emitted.
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::CounterRemoved { object_id, counter_type, .. }
                    if *object_id == stunned && *counter_type == CounterType::Stun
            )),
            "CounterRemoved event must fire for Seedborn baseline stun removal"
        );
    }
}

#[cfg(test)]
#[path = "turns_declare_attackers_wedge_tests.rs"]
mod declare_attackers_wedge_tests;

/// Per-site tests for the guarded object sweeps in this file
/// (`expire_live_replacement_definitions` for both of its call-site
/// predicates, `reset_loyalty_activation_counts`,
/// `clear_summoning_sickness_controlled_by`,
/// `expire_end_of_turn_replacement_definitions`,
/// `clear_saddled_designations`): a sharing witness, a targeted test and a
/// reference-equality test against the BASE-shaped unguarded loop for each,
/// plus the call-site pins for the helpers extracted from larger functions.
#[cfg(test)]
mod object_sweep_sharing_tests {
    use super::*;
    use crate::types::ability::{
        ContinuousModification, Effect, PlayerScope, ResolvedAbility, TriggerDefinition,
    };
    use crate::types::game_state::DelayedTrigger;
    use crate::types::object_map::sweep_test_support::{
        assert_sweep_keeps_store_shared, assert_sweep_matches_reference, object_mut,
        run_sweep_targeting, state_with_objects,
    };
    use crate::types::replacements::ReplacementEvent;
    use crate::types::triggers::TriggerMode;
    use crate::types::zones::Zone;
    use std::sync::Arc;

    const P0: PlayerId = PlayerId(0);
    const P1: PlayerId = PlayerId(1);

    /// Four battlefield permanents, two per player.
    fn battlefield_fixture() -> (GameState, Vec<ObjectId>) {
        state_with_objects(&[
            (P0, Zone::Battlefield),
            (P1, Zone::Battlefield),
            (P0, Zone::Battlefield),
            (P1, Zone::Battlefield),
        ])
    }

    /// A replacement definition with the given expiry.
    fn expiring(expiry: RestrictionExpiry) -> ReplacementDefinition {
        ReplacementDefinition::new(ReplacementEvent::Moved).expiry(expiry)
    }

    /// A replacement definition with no expiry (a printed static's shape).
    fn permanent_definition() -> ReplacementDefinition {
        ReplacementDefinition::new(ReplacementEvent::Moved)
    }

    /// Pushes `def` onto the live replacement definitions of `id`.
    fn push_live(state: &mut GameState, id: ObjectId, def: ReplacementDefinition) {
        object_mut(state, id).replacement_definitions.push(def);
    }

    /// Pushes `def` onto the base replacement definitions of `id`.
    fn push_base(state: &mut GameState, id: ObjectId, def: ReplacementDefinition) {
        Arc::make_mut(&mut object_mut(state, id).base_replacement_definitions).push(def);
    }

    // ---- S6: expire_live_replacement_definitions, end-of-combat predicate ----

    /// The S6 call-site predicate from `complete_end_combat_teardown`.
    fn end_of_combat_expires(r: &ReplacementDefinition) -> bool {
        matches!(r.expiry, Some(RestrictionExpiry::EndOfCombat))
    }

    /// BASE-shaped unguarded end-of-combat sweep.
    fn reference_expire_end_of_combat(state: &mut GameState) {
        for obj in state.objects.iter_mut().map(|(_, v)| v) {
            obj.replacement_definitions
                .retain(|r| !matches!(r.expiry, Some(RestrictionExpiry::EndOfCombat)));
        }
    }

    /// Sharing witness: definitions exist, but none expires at end of combat
    /// on the live surface (one does on the base surface, which this helper
    /// never reads).
    #[test]
    fn end_of_combat_expiry_without_live_expiring_definitions_keeps_store_shared() {
        let (mut state, ids) = battlefield_fixture();
        push_live(&mut state, ids[0], expiring(RestrictionExpiry::EndOfTurn));
        push_base(&mut state, ids[1], expiring(RestrictionExpiry::EndOfCombat));
        assert_sweep_keeps_store_shared(state, |state| {
            expire_live_replacement_definitions(state, end_of_combat_expires)
        });
    }

    /// Targeted test: only the holder of the expiring definition is copied.
    #[test]
    fn end_of_combat_expiry_copies_only_the_holder() {
        let (mut state, ids) = battlefield_fixture();
        push_live(&mut state, ids[2], expiring(RestrictionExpiry::EndOfCombat));
        let (before, after) = run_sweep_targeting(state, ids[2], |state| {
            expire_live_replacement_definitions(state, end_of_combat_expires)
        });
        assert_eq!(before.objects[&ids[2]].replacement_definitions.len(), 1);
        assert!(after.objects[&ids[2]].replacement_definitions.is_empty());
    }

    /// Reference equality; the base-held expiring definition shows the base
    /// surface is left alone by both.
    #[test]
    fn end_of_combat_expiry_matches_unguarded_sweep() {
        let (mut state, ids) = battlefield_fixture();
        push_live(&mut state, ids[0], expiring(RestrictionExpiry::EndOfCombat));
        push_live(&mut state, ids[1], expiring(RestrictionExpiry::EndOfCombat));
        push_live(&mut state, ids[1], expiring(RestrictionExpiry::EndOfTurn));
        push_live(&mut state, ids[2], expiring(RestrictionExpiry::EndOfTurn));
        push_base(&mut state, ids[3], expiring(RestrictionExpiry::EndOfCombat));
        assert_sweep_matches_reference(
            &state,
            &[ids[0], ids[1]],
            |state| expire_live_replacement_definitions(state, end_of_combat_expires),
            reference_expire_end_of_combat,
        );
    }

    // ---- S7: expire_live_replacement_definitions, next-turn predicate ----

    /// The S7 call-site predicate from `expire_next_turn_durations`.
    fn next_turn_expires(active: PlayerId) -> impl Fn(&ReplacementDefinition) -> bool {
        move |r| {
            matches!(r.expiry, Some(RestrictionExpiry::UntilPlayerNextTurn { player })
            if player == active)
        }
    }

    /// BASE-shaped unguarded "until that player's next turn" sweep.
    fn reference_expire_next_turn(state: &mut GameState, active: PlayerId) {
        for obj in state.objects.iter_mut().map(|(_, v)| v) {
            obj.replacement_definitions.retain(|r| {
                !matches!(r.expiry, Some(RestrictionExpiry::UntilPlayerNextTurn { player })
                if player == active)
            });
        }
    }

    /// "Until `player`'s next turn".
    fn until_next_turn_of(player: PlayerId) -> ReplacementDefinition {
        expiring(RestrictionExpiry::UntilPlayerNextTurn { player })
    }

    /// Sharing witness: the only live next-turn definition is keyed to the
    /// other player; a base-held one for the active player is never read.
    #[test]
    fn next_turn_expiry_without_live_expiring_definitions_keeps_store_shared() {
        let (mut state, ids) = battlefield_fixture();
        push_live(&mut state, ids[0], until_next_turn_of(P1));
        push_base(&mut state, ids[1], until_next_turn_of(P0));
        assert_sweep_keeps_store_shared(state, |state| {
            expire_live_replacement_definitions(state, next_turn_expires(P0))
        });
    }

    /// Targeted test: only the holder of the expiring definition is copied.
    #[test]
    fn next_turn_expiry_copies_only_the_holder() {
        let (mut state, ids) = battlefield_fixture();
        push_live(&mut state, ids[3], until_next_turn_of(P0));
        let (before, after) = run_sweep_targeting(state, ids[3], |state| {
            expire_live_replacement_definitions(state, next_turn_expires(P0))
        });
        assert_eq!(before.objects[&ids[3]].replacement_definitions.len(), 1);
        assert!(after.objects[&ids[3]].replacement_definitions.is_empty());
    }

    /// Reference equality; the base-held expiring definition shows the base
    /// surface is left alone by both.
    #[test]
    fn next_turn_expiry_matches_unguarded_sweep() {
        let (mut state, ids) = battlefield_fixture();
        push_live(&mut state, ids[0], until_next_turn_of(P0));
        push_live(&mut state, ids[1], until_next_turn_of(P0));
        push_live(&mut state, ids[1], until_next_turn_of(P1));
        push_live(&mut state, ids[2], until_next_turn_of(P1));
        push_base(&mut state, ids[3], until_next_turn_of(P0));
        assert_sweep_matches_reference(
            &state,
            &[ids[0], ids[1]],
            |state| expire_live_replacement_definitions(state, next_turn_expires(P0)),
            |state| reference_expire_next_turn(state, P0),
        );
    }

    // ---- S8: reset_loyalty_activation_counts ----

    /// BASE-shaped unguarded loyalty-count reset. CR 514.2 + CR 606.3: the
    /// count and the per-permanent extra-activation grant both end with the turn.
    fn reference_reset_loyalty_activation_counts(state: &mut GameState) {
        for obj in state.objects.iter_mut().map(|(_, v)| v) {
            obj.loyalty_activations_this_turn = 0;
            obj.extra_loyalty_activations_this_turn = 0;
        }
    }

    /// Sharing witness: every loyalty activation count is already zero.
    #[test]
    fn loyalty_reset_with_zero_counts_keeps_store_shared() {
        let (state, ids) = battlefield_fixture();
        assert!(ids
            .iter()
            .all(|id| state.objects[id].loyalty_activations_this_turn == 0));
        assert_sweep_keeps_store_shared(state, reset_loyalty_activation_counts);
    }

    /// Targeted test: only the planeswalker that activated is copied.
    #[test]
    fn loyalty_reset_copies_only_the_activated_permanent() {
        let (mut state, ids) = battlefield_fixture();
        object_mut(&mut state, ids[1]).loyalty_activations_this_turn = 1;
        object_mut(&mut state, ids[1]).extra_loyalty_activations_this_turn = 2;
        let (before, after) = run_sweep_targeting(state, ids[1], reset_loyalty_activation_counts);
        assert_eq!(before.objects[&ids[1]].loyalty_activations_this_turn, 1);
        assert_eq!(
            before.objects[&ids[1]].extra_loyalty_activations_this_turn,
            2
        );
        assert_eq!(after.objects[&ids[1]].loyalty_activations_this_turn, 0);
        assert_eq!(
            after.objects[&ids[1]].extra_loyalty_activations_this_turn,
            0
        );
    }

    /// A permanent that holds only a per-permanent grant (its own count is 0)
    /// is still swept, and copied alone: the sweep predicate must read the grant
    /// field too, or the grant would outlive the turn.
    #[test]
    fn loyalty_reset_sweeps_a_grant_held_without_a_count() {
        let (mut state, ids) = battlefield_fixture();
        object_mut(&mut state, ids[2]).extra_loyalty_activations_this_turn = 2;
        assert_eq!(state.objects[&ids[2]].loyalty_activations_this_turn, 0);
        let (before, after) = run_sweep_targeting(state, ids[2], reset_loyalty_activation_counts);
        assert_eq!(
            before.objects[&ids[2]].extra_loyalty_activations_this_turn,
            2
        );
        assert_eq!(
            after.objects[&ids[2]].extra_loyalty_activations_this_turn,
            0
        );
    }

    /// Reference equality, with permanents of both controllers reset.
    #[test]
    fn loyalty_reset_matches_unguarded_sweep() {
        let (mut state, ids) = battlefield_fixture();
        object_mut(&mut state, ids[0]).loyalty_activations_this_turn = 1;
        object_mut(&mut state, ids[0]).extra_loyalty_activations_this_turn = 2;
        object_mut(&mut state, ids[1]).loyalty_activations_this_turn = 2;
        assert_sweep_matches_reference(
            &state,
            &[ids[0], ids[1]],
            reset_loyalty_activation_counts,
            reference_reset_loyalty_activation_counts,
        );
    }

    // ---- S9: clear_summoning_sickness_controlled_by ----

    /// BASE-shaped unguarded summoning-sickness clear.
    fn reference_clear_summoning_sickness(state: &mut GameState, active: PlayerId) {
        for obj in state.objects.iter_mut().map(|(_, v)| v) {
            if obj.controller == active && obj.summoning_sick {
                obj.summoning_sick = false;
            }
        }
    }

    /// Sets the summoning sickness of every object in `ids` to `sick`.
    fn set_sick(state: &mut GameState, ids: &[ObjectId], sick: bool) {
        for id in ids {
            object_mut(state, *id).summoning_sick = sick;
        }
    }

    /// Sharing witness: only the other player's permanents are sick.
    #[test]
    fn summoning_sickness_clear_without_sick_permanents_keeps_store_shared() {
        let (mut state, ids) = battlefield_fixture();
        set_sick(&mut state, &ids, false);
        set_sick(&mut state, &[ids[1], ids[3]], true);
        assert_sweep_keeps_store_shared(state, |state| {
            clear_summoning_sickness_controlled_by(state)
        });
    }

    /// Targeted test: only the active player's sick permanent is copied.
    #[test]
    fn summoning_sickness_clear_copies_only_the_sick_permanent() {
        let (mut state, ids) = battlefield_fixture();
        set_sick(&mut state, &ids, false);
        set_sick(&mut state, &[ids[2]], true);
        let (before, after) = run_sweep_targeting(state, ids[2], |state| {
            clear_summoning_sickness_controlled_by(state)
        });
        assert!(before.objects[&ids[2]].summoning_sick);
        assert!(!after.objects[&ids[2]].summoning_sick);
    }

    /// Reference equality, with the other player's sick permanents kept.
    #[test]
    fn summoning_sickness_clear_matches_unguarded_sweep() {
        let (mut state, ids) = battlefield_fixture();
        set_sick(&mut state, &ids, true);
        assert_sweep_matches_reference(
            &state,
            &[ids[0], ids[2]],
            clear_summoning_sickness_controlled_by,
            |state| reference_clear_summoning_sickness(state, P0),
        );
    }

    /// CR 302.6 + CR 805.4a: on a shared team turn the clear covers the whole
    /// active team. A representative-only sweep leaves the other teammate's
    /// flag set (the 2HG ally-sickness report).
    #[test]
    fn summoning_sickness_clear_covers_the_active_team_on_shared_turns() {
        use crate::game::zones::create_object;
        use crate::types::format::FormatConfig;
        use crate::types::identifiers::CardId;

        const FOE: PlayerId = PlayerId(2);
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 7);
        state.active_player = P0;
        let ally = create_object(
            &mut state,
            CardId(1),
            P1,
            "Ally Bear".to_string(),
            Zone::Battlefield,
        );
        let foe = create_object(
            &mut state,
            CardId(2),
            FOE,
            "Foe Bear".to_string(),
            Zone::Battlefield,
        );
        set_sick(&mut state, &[ally, foe], true);

        clear_summoning_sickness_controlled_by(&mut state);

        assert!(
            !state.objects[&ally].summoning_sick,
            "the teammate's creature clears on the team's turn"
        );
        assert!(
            state.objects[&foe].summoning_sick,
            "the opposing team's creature keeps its sickness"
        );
    }

    // ---- S10: clear_saddled_designations ----

    /// CR 514.2: unguarded reference for clearing both turn-limited values.
    fn reference_clear_saddled_designations(state: &mut GameState) {
        for obj in state.objects.iter_mut().map(|(_, v)| v) {
            obj.is_saddled = false;
            obj.saddled_by.clear();
        }
    }

    /// Saddles `mount` with `rider`.
    fn saddle(state: &mut GameState, mount: ObjectId, rider: ObjectId) {
        let obj = object_mut(state, mount);
        obj.is_saddled = true;
        obj.saddled_by
            .push(crate::types::identifiers::ObjectIncarnationRef::of(
                rider, 0,
            ));
    }

    /// Sharing witness: nothing is saddled.
    #[test]
    fn saddle_clear_without_saddled_permanents_keeps_store_shared() {
        let (state, _) = battlefield_fixture();
        assert_sweep_keeps_store_shared(state, clear_saddled_designations);
    }

    /// Targeted test: only the saddled permanent is copied.
    #[test]
    fn saddle_clear_copies_only_the_saddled_permanent() {
        let (mut state, ids) = battlefield_fixture();
        saddle(&mut state, ids[0], ids[2]);
        let (before, after) = run_sweep_targeting(state, ids[0], clear_saddled_designations);
        assert!(before.objects[&ids[0]].is_saddled);
        assert!(!after.objects[&ids[0]].is_saddled);
        assert!(after.objects[&ids[0]].saddled_by.is_empty());
    }

    /// Reference equality.
    #[test]
    fn saddle_clear_matches_unguarded_sweep() {
        let (mut state, ids) = battlefield_fixture();
        saddle(&mut state, ids[0], ids[2]);
        object_mut(&mut state, ids[1]).saddled_by.push(
            crate::types::identifiers::ObjectIncarnationRef::of(ids[3], 0),
        );
        assert_sweep_matches_reference(
            &state,
            &[ids[0], ids[1]],
            clear_saddled_designations,
            reference_clear_saddled_designations,
        );
    }

    // ---- S11: expire_end_of_turn_replacement_definitions ----

    /// The S11 call-site predicate from `execute_cleanup`.
    fn end_of_turn_expires(r: &ReplacementDefinition) -> bool {
        matches!(
            r.expiry,
            Some(RestrictionExpiry::EndOfTurn | RestrictionExpiry::EndOfCombat)
        )
    }

    /// BASE-shaped unguarded end-of-turn sweep, including the unconditional
    /// base-list `make_mut`.
    fn reference_expire_end_of_turn(state: &mut GameState) {
        for obj in state.objects.iter_mut().map(|(_, v)| v) {
            obj.replacement_definitions
                .retain(|r| !end_of_turn_expires(r));
            std::sync::Arc::make_mut(&mut obj.base_replacement_definitions)
                .retain(|r| !end_of_turn_expires(r));
        }
    }

    /// Sharing witness: both surfaces hold definitions, none expiring.
    #[test]
    fn end_of_turn_expiry_without_expiring_definitions_keeps_store_shared() {
        let (mut state, ids) = battlefield_fixture();
        push_live(&mut state, ids[0], permanent_definition());
        push_base(&mut state, ids[1], permanent_definition());
        push_live(&mut state, ids[2], until_next_turn_of(P0));
        assert_sweep_keeps_store_shared(state, |state| {
            expire_end_of_turn_replacement_definitions(state, end_of_turn_expires)
        });
    }

    /// Targeted test: only the holder of the expiring definition is copied.
    #[test]
    fn end_of_turn_expiry_copies_only_the_holder() {
        let (mut state, ids) = battlefield_fixture();
        push_base(&mut state, ids[1], expiring(RestrictionExpiry::EndOfTurn));
        let (before, after) = run_sweep_targeting(state, ids[1], |state| {
            expire_end_of_turn_replacement_definitions(state, end_of_turn_expires)
        });
        assert_eq!(
            before.objects[&ids[1]].base_replacement_definitions.len(),
            1
        );
        assert!(after.objects[&ids[1]]
            .base_replacement_definitions
            .is_empty());
    }

    /// Reference equality, with one object per disjunct of the guard
    /// (expiring definition only on the live surface; only on the base
    /// surface) and an object holding only non-expiring definitions.
    #[test]
    fn end_of_turn_expiry_matches_unguarded_sweep() {
        let (mut state, ids) = battlefield_fixture();
        push_live(&mut state, ids[0], expiring(RestrictionExpiry::EndOfTurn));
        push_base(&mut state, ids[0], permanent_definition());
        push_base(&mut state, ids[1], expiring(RestrictionExpiry::EndOfCombat));
        push_live(&mut state, ids[1], permanent_definition());
        push_live(&mut state, ids[2], permanent_definition());
        push_base(&mut state, ids[2], permanent_definition());
        assert_sweep_matches_reference(
            &state,
            &[ids[0], ids[1]],
            |state| expire_end_of_turn_replacement_definitions(state, end_of_turn_expires),
            reference_expire_end_of_turn,
        );
    }

    /// The inner guard: an object swept for its live definitions keeps its
    /// base list shared when nothing in that list expires.
    #[test]
    fn end_of_turn_expiry_leaves_an_unaffected_base_list_shared() {
        let (mut state, ids) = battlefield_fixture();
        push_live(&mut state, ids[0], expiring(RestrictionExpiry::EndOfTurn));
        push_base(&mut state, ids[0], permanent_definition());
        let before = state.clone();
        expire_end_of_turn_replacement_definitions(&mut state, end_of_turn_expires);
        assert_eq!(before.objects[&ids[0]].replacement_definitions.len(), 1);
        assert!(state.objects[&ids[0]].replacement_definitions.is_empty());
        assert!(Arc::ptr_eq(
            &state.objects[&ids[0]].base_replacement_definitions,
            &before.objects[&ids[0]].base_replacement_definitions
        ));
    }

    // ---- Call-site pins ----

    /// Call-site pin (S6): ending combat still expires live end-of-combat
    /// replacement definitions.
    #[test]
    fn end_combat_teardown_expires_end_of_combat_replacements() {
        let (mut state, ids) = battlefield_fixture();
        push_live(&mut state, ids[0], expiring(RestrictionExpiry::EndOfCombat));
        complete_end_combat_teardown(&mut state);
        assert!(state.objects[&ids[0]].replacement_definitions.is_empty());
    }

    /// CR 508.4 + CR 509.4 + CR 506.4 + CR 511.3 + CR 611.3a: a combat that recorded
    /// membership (entered attacking, a placed blocker, or a removed attacker)
    /// invalidates layers when it ends.
    ///
    /// Paired with `end_combat_teardown_keeps_layers_clean_for_untouched_combat` below: the
    /// SAME teardown on the SAME fixture, differing only in whether combat recorded anything,
    /// so a teardown that simply stopped invalidating layers (positive red) is distinguished
    /// from one that started invalidating unconditionally (negative red).
    #[test]
    fn end_combat_teardown_invalidates_layers_for_recorded_combat() {
        type Shape = fn(&mut GameState, ObjectId, ObjectId);
        let shapes: [(&str, Shape); 3] = [
            ("entered attacking", |_, _, _| {}),
            (
                "placed blocking, attacker removed",
                |state, attacker, blocker| {
                    // CR 506.3a + CR 506.4: only creatures can be attacking or enter
                    // blocking, and the sweep fixture's objects carry no printed types.
                    // Give both the attacker and the blocker one (base and live, so
                    // layer reseeding keeps them) — this arm is about the RECORDED
                    // block, and it must really record one.
                    let fixture_types = crate::types::card_type::CardType {
                        supertypes: Vec::new(),
                        core_types: vec![crate::types::card_type::CoreType::Creature],
                        subtypes: Vec::new(),
                    };
                    for id in [attacker, blocker] {
                        let object = state.objects.get_mut(&id).expect("fixture object");
                        object.base_card_types = fixture_types.clone();
                        object.card_types = fixture_types.clone();
                    }
                    // `place_blocking` journals the entering block, so it takes the event
                    // buffer; a discarded buffer keeps this arm about combat bookkeeping.
                    assert!(combat::place_blocking(
                        state,
                        blocker,
                        attacker,
                        &mut Vec::new()
                    ));
                    assert!(combat::prune_object_from_combat(state, attacker));
                },
            ),
            ("attacker removed", |state, attacker, _| {
                assert!(combat::prune_object_from_combat(state, attacker));
            }),
        ];
        for (name, shape) in shapes {
            let (mut state, ids) = battlefield_fixture();
            state.combat = Some(combat::CombatState::default());
            combat::enter_attacking_at_target(
                &mut state,
                ids[0],
                P1,
                combat::AttackTarget::Player(P1),
            );
            shape(&mut state, ids[0], ids[1]);
            state.layers_dirty = crate::types::game_state::LayersDirty::Clean;
            complete_end_combat_teardown(&mut state);
            assert!(state.combat.is_none(), "{name}");
            assert_eq!(
                state.layers_dirty,
                crate::types::game_state::LayersDirty::Full,
                "{name}"
            );
        }
    }

    /// CR 611.3a: ending the untouched combat BeginCombat installs leaves the layer cache clean.
    #[test]
    fn end_combat_teardown_keeps_layers_clean_for_untouched_combat() {
        let (mut state, _) = battlefield_fixture();
        state.combat = Some(combat::CombatState::default());
        state.layers_dirty = crate::types::game_state::LayersDirty::Clean;
        complete_end_combat_teardown(&mut state);
        assert!(state.combat.is_none());
        assert_eq!(
            state.layers_dirty,
            crate::types::game_state::LayersDirty::Clean
        );
    }

    /// Call-site pin (S7): the untap-seam expiry authority still expires live
    /// "until that player's next turn" replacement definitions, while the
    /// turn-start retirement of `UntilNextTurnOf` transient effects, goad/detain
    /// and the `ends: Start` delayed trigger has moved to `finish_enter_phase`
    /// at natural Untap entry after the cleanup mana drain (CR 611.2a +
    /// CR 500.11) and must not run here.
    #[test]
    fn next_turn_duration_expiry_expires_until_next_turn_replacements() {
        let (mut state, ids) = battlefield_fixture();
        state.turn_number = 2;
        push_live(&mut state, ids[0], until_next_turn_of(P0));
        // CR 611.2a: a deadline keyed to P0's next turn, which only a natural
        // Untap entry's completion retires — not this untap-seam expiry.
        assert!(
            state
                .add_transient_continuous_effect(
                    ids[0],
                    P0,
                    Duration::UntilNextTurnOf {
                        player: PlayerScope::Controller,
                    },
                    TargetFilter::SpecificObject { id: ids[0] },
                    vec![ContinuousModification::AddPower { value: 1 }],
                    None,
                )
                .is_some(),
            "reach guard: the turn-start deadline TCE installed"
        );
        {
            let obj = object_mut(&mut state, ids[0]);
            obj.goaded_by.insert(P0);
            obj.detained_by.insert(P0);
        }
        // CR 603.7b: a controller's `ends: Start` delayed trigger with its
        // creation floor on turn 1; turn 2 is past the floor, so it would expire
        // if this untap-seam function still owned turn-start retirement.
        state.delayed_triggers.push(DelayedTrigger::new(
            DelayedTriggerCondition::WheneverEvent {
                trigger: Box::new(TriggerDefinition::new(TriggerMode::DamageDone)),
                expiry: WheneverEventExpiry::UntilControllersNextTurn {
                    after: TurnGate::After(1),
                    ends: NextTurnExpiryBoundary::Start,
                },
            },
            Box::new(ResolvedAbility::new(Effect::NoOp, vec![], ids[0], P0)),
            P0,
            ids[0],
            false,
        ));

        expire_next_turn_durations(&mut state, P0);
        assert!(
            state.objects[&ids[0]].replacement_definitions.is_empty(),
            "the untap-seam replacement expiry still runs"
        );
        assert_eq!(
            state.transient_continuous_effects.len(),
            1,
            "the untap-seam expiry must not retire UntilNextTurnOf TCEs"
        );
        assert!(
            state.objects[&ids[0]].goaded_by.contains(&P0)
                && state.objects[&ids[0]].detained_by.contains(&P0),
            "the untap-seam expiry must not clear goad/detain"
        );
        assert_eq!(
            state.delayed_triggers.len(),
            1,
            "the untap-seam expiry must not expire the ends: Start delayed trigger"
        );
    }

    /// Call-site pins (S8, S9): starting a turn still resets loyalty
    /// activation counts and clears the new active player's summoning
    /// sickness.
    #[test]
    fn start_next_turn_resets_loyalty_counts_and_summoning_sickness() {
        let (mut state, ids) = battlefield_fixture();
        state.active_player = P0;
        state.turn_number = 1;
        object_mut(&mut state, ids[0]).loyalty_activations_this_turn = 1;
        object_mut(&mut state, ids[0]).extra_loyalty_activations_this_turn = 2;
        set_sick(&mut state, &[ids[1]], true);
        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);
        assert_eq!(state.active_player, P1);
        assert_eq!(state.objects[&ids[0]].loyalty_activations_this_turn, 0);
        assert_eq!(
            state.objects[&ids[0]].extra_loyalty_activations_this_turn,
            0
        );
        assert!(!state.objects[&ids[1]].summoning_sick);
    }

    /// Call-site pins (S10, S11): the cleanup step still clears saddled
    /// designations and expires end-of-turn replacement definitions on both
    /// surfaces.
    #[test]
    fn execute_cleanup_clears_saddles_and_end_of_turn_replacements() {
        let (mut state, ids) = battlefield_fixture();
        state.active_player = P0;
        state.turn_number = 1;
        saddle(&mut state, ids[0], ids[2]);
        // CR 514.2 + CR 702.26d: rider history also expires without a designation.
        object_mut(&mut state, ids[2]).saddled_by.push(
            crate::types::identifiers::ObjectIncarnationRef::of(ids[0], 0),
        );
        push_live(&mut state, ids[1], expiring(RestrictionExpiry::EndOfTurn));
        push_base(&mut state, ids[1], expiring(RestrictionExpiry::EndOfTurn));
        let mut events = Vec::new();
        let _ = execute_cleanup(&mut state, &mut events);
        assert!(!state.objects[&ids[0]].is_saddled);
        assert!(state.objects[&ids[2]].saddled_by.is_empty());
        assert!(state.objects[&ids[1]].replacement_definitions.is_empty());
        assert!(state.objects[&ids[1]]
            .base_replacement_definitions
            .is_empty());
    }

    /// CR 120.1 + CR 500.1 + CR 614.10: Starting the next turn rotates
    /// `damage_dealt_this_turn` into `damage_dealt_last_turn`, skips do not
    /// overwrite the latched ledger, and a subsequent quiet turn clears it.
    #[test]
    fn start_next_turn_rotates_damage_dealt_to_last_turn_and_respects_skips() {
        let (mut state, ids) = battlefield_fixture();
        state.active_player = P0;
        state.turn_number = 1;
        state
            .damage_dealt_this_turn
            .push_back(crate::types::game_state::DamageRecord {
                source_id: ids[0],
                source_controller: P0,
                target: crate::types::ability::TargetRef::Player(P1),
                target_controller: P1,
                target_incarnation: None,
                source_incarnation: None,
                amount: 2,
                is_combat: false,
                source_name: "Shock".to_string(),
                source_core_types: vec![crate::types::card_type::CoreType::Instant],
                source_subtypes: vec![],
                source_supertypes: vec![],
                source_keywords: vec![],
                source_power: crate::game::object_reads::SnapshotPt::from(None),
                source_toughness: crate::game::object_reads::SnapshotPt::from(None),
                source_colors: vec![],
                source_mana_value: 1,
                source_controller_snapshot: P0,
                source_owner: P0,
                source_zone: crate::types::zones::Zone::Stack,
                excess: 0,
            });
        // Skip P1's upcoming turn (CR 614.10) — the skipped turn must NOT
        // overwrite `damage_dealt_last_turn` with an empty vector.
        state.turns_to_skip[1] = 1;

        let mut events = Vec::new();
        start_next_turn(&mut state, &mut events);
        assert_eq!(state.active_player, P0, "P1's turn was skipped");
        assert!(
            state.damage_dealt_this_turn.is_empty(),
            "new turn starts with empty damage_dealt_this_turn"
        );
        assert_eq!(
            state.damage_dealt_last_turn.len(),
            1,
            "skipped turn must not overwrite Turn 1's damage record"
        );
        assert_eq!(state.damage_dealt_last_turn[0].amount, 2);

        // Next turn (quiet Turn 2 -> Turn 3) overwrites `damage_dealt_last_turn` with empty.
        start_next_turn(&mut state, &mut events);
        assert_eq!(state.active_player, P1);
        assert!(
            state.damage_dealt_last_turn.is_empty(),
            "quiet turn overwrites damage_dealt_last_turn with empty ledger"
        );
    }
}
