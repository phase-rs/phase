//! Application of a measured repetition. Each recorded command is re-recorded through its
//! family's journal recorder and applied through its owner's applier; derived characteristics are
//! settled where the performed path settled them, or once at the end when the delta's [`Settles`]
//! says nothing applied reads them. Analysis measures the repetition; this module is the one
//! writer that performs it on a state.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::analysis::decision_template::PinnedDecision;
use crate::analysis::repetition_delta::{
    apply_to_breakpoint, certify, draws_between, opens_window, recompute_derived,
    repetition_states_equal, stated_breakpoint, survival_crossing, two_frame, Advancing, Applies,
    Batched, CertifiedDelta, Footprint, GroupAnswer, Groups, GrowthLeaf, JournalLengths, Marks,
    MeasuredRepetition, Predecessor, RepetitionSlice, FOLD_CHECK_REPETITIONS,
};
use crate::analysis::resource::{AnnouncedLead, PredictedDeparture};
use crate::game::engine::{repetition_budget, MAX_SHORTCUT_CYCLES};
use crate::game::extremum::{record_extremum_reads, without_extremum_reads};
use crate::game::period_confirm::Frame;
use crate::game::period_confirm::{
    departure_charge, library_ids, seats, Charge, Count, CycleEnd, Library, Repetition,
};
use crate::game::play_trace::PeriodReach;
use crate::game::stack::OccurrenceTally;
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, SettleWitness};
use crate::types::mana::ManaUnit;
use crate::types::resolved_commands::{
    ResolvedAttachmentReplayInvariantError, ResolvedCombatMembershipReplayInvariantError,
    ResolvedCommandJournalEntry, ResolvedCommandOrdinal,
    ResolvedContinuousEffectEditReplayInvariantError,
    ResolvedControllerOverrideReplayInvariantError, ResolvedCopyCreationReplayInvariantError,
    ResolvedDelayedTriggerReplayInvariantError, ResolvedFrameTransitionReplayInvariantError,
    ResolvedInformationReplayInvariantError, ResolvedLedgerEditReplayInvariantError,
    ResolvedLibraryArrangementReplayInvariantError, ResolvedLibraryShuffleReplayInvariantError,
    ResolvedManaReplayInvariantError, ResolvedObjectCeaseReplayInvariantError,
    ResolvedObjectCounterCommand, ResolvedObjectCounterReplayInvariantError,
    ResolvedObjectEditReplayInvariantError, ResolvedObjectProvenanceReplayInvariantError,
    ResolvedObjectTransformReplayInvariantError, ResolvedPlayerEdit,
    ResolvedPlayerEditReplayInvariantError, ResolvedPlayerLeaveReplayInvariantError,
    ResolvedPromptTransitionReplayInvariantError, ResolvedRandomDrawReplayInvariantError,
    ResolvedRulesCommand, ResolvedRulesJournal, ResolvedRulesJournalError,
    ResolvedStackEntryEditReplayInvariantError, ResolvedStackEntryFinalizeReplayInvariantError,
    ResolvedStackPushReplayInvariantError, ResolvedStackRemovalReplayInvariantError,
    ResolvedTokenCreationReplayInvariantError, ResolvedTriggerCollectionReplayInvariantError,
    ResolvedUncommittedTriggerRemovalReplayInvariantError, ResolvedZoneChangeReplayInvariantError,
    ResolvedZoneRecordReplayInvariantError, RulesExecutionNodeKind, RulesExecutionNodeRef,
    SettlementNode,
};

use super::layers;

/// One recorded command its owner's applier refused, by command kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandRefusal {
    ManaInsert(ResolvedManaReplayInvariantError),
    ManaSpend(ResolvedManaReplayInvariantError),
    PlayerEdit(ResolvedPlayerEditReplayInvariantError),
    ObjectEdit(ResolvedObjectEditReplayInvariantError),
    ObjectCounter(ResolvedObjectCounterReplayInvariantError),
    ObjectTransform(ResolvedObjectTransformReplayInvariantError),
    Attachment(ResolvedAttachmentReplayInvariantError),
    DelayedTriggerInstall(ResolvedDelayedTriggerReplayInvariantError),
    ContinuousEffect(ResolvedContinuousEffectEditReplayInvariantError),
    CombatMembership(ResolvedCombatMembershipReplayInvariantError),
    ControllerOverride(ResolvedControllerOverrideReplayInvariantError),
    ObjectProvenance(ResolvedObjectProvenanceReplayInvariantError),
    ObjectCease(ResolvedObjectCeaseReplayInvariantError),
    PlayerLeave(ResolvedPlayerLeaveReplayInvariantError),
    TokenCreation(ResolvedTokenCreationReplayInvariantError),
    Information(ResolvedInformationReplayInvariantError),
    LedgerEdit(ResolvedLedgerEditReplayInvariantError),
    LibraryShuffle(ResolvedLibraryShuffleReplayInvariantError),
    RandomDraw(ResolvedRandomDrawReplayInvariantError),
    ZoneChange(ResolvedZoneChangeReplayInvariantError),
    FrameTransition(ResolvedFrameTransitionReplayInvariantError),
    PromptTransition(ResolvedPromptTransitionReplayInvariantError),
    TriggerCollection(ResolvedTriggerCollectionReplayInvariantError),
    StackPush(ResolvedStackPushReplayInvariantError),
    StackEntryFinalize(ResolvedStackEntryFinalizeReplayInvariantError),
    UncommittedTriggerRemoval(ResolvedUncommittedTriggerRemovalReplayInvariantError),
    StackRemoval(ResolvedStackRemovalReplayInvariantError),
    StackEntryEdit(ResolvedStackEntryEditReplayInvariantError),
    ZoneRecord(ResolvedZoneRecordReplayInvariantError),
    ManaPoolEdit(ResolvedManaReplayInvariantError),
    CopyCreation(ResolvedCopyCreationReplayInvariantError),
    LibraryArrangement(ResolvedLibraryArrangementReplayInvariantError),
}

/// Why a slice did not apply. After any refusal the state is partly written and is discarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchRefusal {
    /// The state is not the frame the certified delta applies from.
    StaleFrame,
    /// The journal appends the application made differ from the slice it applied.
    Rerecorded,
    /// The frame no longer holds a resource at a position the repetition took one from (a card in
    /// its owner's library, a source in its payer's auto-tap order, a unit in its payer's pool),
    /// or holds one the repetition's choice cannot be re-resolved to.
    Position,
    /// An advanced operand or mark leaves its type's range, or the advanced slice no longer has
    /// the measured operand shape.
    Unrepresentable,
    /// A produced-mana record no `ManaInsert` in the slice owns: its pool write is unjournaled.
    UnownedProducedRecord,
    /// No certified group answers for the repetition: its draws key none.
    NoGroup,
    Journal(ResolvedRulesJournalError),
    Command {
        ordinal: ResolvedCommandOrdinal,
        refusal: CommandRefusal,
    },
}

/// Applies one recorded command through its owning authority's applier.
pub fn apply_command(
    state: &mut GameState,
    command: &ResolvedRulesCommand,
) -> Result<(), CommandRefusal> {
    use super::{combat, effects, elimination, ledger, library, object_state, stack};
    use super::{transform, triggers, zones};
    use CommandRefusal as R;
    use ResolvedRulesCommand as C;
    match command {
        C::ManaInsert(command) => state
            .apply_resolved_mana_insert(command)
            .map_err(R::ManaInsert),
        C::ManaSpend(command) => state
            .apply_resolved_mana_spend(command)
            .map_err(R::ManaSpend),
        C::PlayerEdit(command) => state
            .apply_resolved_player_edit(command)
            .map_err(R::PlayerEdit),
        C::ObjectEdit(command) => {
            object_state::apply_resolved_object_edit(state, command).map_err(R::ObjectEdit)
        }
        C::ObjectCounter(command) => {
            effects::counters::apply_resolved_counter_edit(state, command).map_err(R::ObjectCounter)
        }
        C::ObjectTransform(command) => {
            transform::apply_resolved_transform(state, command).map_err(R::ObjectTransform)
        }
        C::Attachment(command) => {
            effects::attach::apply_resolved_attachment(state, command).map_err(R::Attachment)
        }
        C::DelayedTriggerInstall(command) => {
            triggers::apply_resolved_delayed_trigger(state, command.as_ref())
                .map_err(R::DelayedTriggerInstall)
        }
        C::ContinuousEffect(command) => state
            .apply_resolved_continuous_effect_edit(command.as_ref())
            .map_err(R::ContinuousEffect),
        C::CombatMembership(command) => {
            combat::apply_resolved_combat_membership(state, command).map_err(R::CombatMembership)
        }
        C::ControllerOverride(command) => {
            zones::apply_resolved_controller_override(state, command).map_err(R::ControllerOverride)
        }
        C::ObjectProvenance(command) => {
            zones::apply_resolved_object_provenance(state, command).map_err(R::ObjectProvenance)
        }
        C::ObjectCease(command) => {
            zones::apply_resolved_object_cease(state, command).map_err(R::ObjectCease)
        }
        C::PlayerLeave(command) => {
            elimination::apply_resolved_player_leave(state, command).map_err(R::PlayerLeave)
        }
        C::TokenCreation(command) => {
            effects::token::apply_resolved_token_creation(state, command).map_err(R::TokenCreation)
        }
        C::Information(command) => state
            .apply_resolved_information(command)
            .map_err(R::Information),
        C::LedgerEdit(command) => {
            ledger::apply_resolved_ledger_edit(state, command).map_err(R::LedgerEdit)
        }
        // Appliers run below the event pipeline, so the shuffle's events reach no trigger.
        C::LibraryShuffle(command) => {
            library::apply_resolved_library_shuffle(state, command, &mut Vec::new())
                .map_err(R::LibraryShuffle)
        }
        C::RandomDraw(command) => state
            .apply_resolved_random_draw(command)
            .map_err(R::RandomDraw),
        C::ZoneChange(command) => {
            zones::apply_resolved_zone_change(state, command).map_err(R::ZoneChange)
        }
        C::FrameTransition(command) => state
            .apply_resolved_frame_transition(command.as_ref())
            .map_err(R::FrameTransition),
        C::PromptTransition(command) => {
            effects::apply_resolution_prompt_transition(state, &command.transition)
                .map_err(R::PromptTransition)
        }
        C::TriggerCollection(command) => {
            triggers::apply_resolved_trigger_collection(state, command)
                .map_err(R::TriggerCollection)
        }
        C::StackPush(command) => {
            stack::apply_resolved_stack_push(state, command.as_ref()).map_err(R::StackPush)
        }
        C::StackEntryFinalize(command) => {
            stack::apply_resolved_stack_entry_finalize(state, command.as_ref())
                .map_err(R::StackEntryFinalize)
        }
        C::UncommittedTriggerRemoval(command) => {
            stack::apply_resolved_uncommitted_trigger_removal(state, command.as_ref())
                .map_err(R::UncommittedTriggerRemoval)
        }
        C::StackRemoval(command) => {
            stack::apply_resolved_stack_removal(state, command.as_ref()).map_err(R::StackRemoval)
        }
        C::StackEntryEdit(command) => {
            stack::apply_resolved_stack_entry_edit(state, command.as_ref())
                .map_err(R::StackEntryEdit)
        }
        C::ZoneRecord(command) => {
            zones::apply_resolved_zone_record_edit(state, command.as_ref()).map_err(R::ZoneRecord)
        }
        C::ManaPoolEdit(command) => state
            .apply_resolved_mana_pool_edit(command)
            .map_err(R::ManaPoolEdit),
        C::CopyCreation(command) => {
            zones::apply_resolved_copy_creation(state, command.as_ref()).map_err(R::CopyCreation)
        }
        C::LibraryArrangement(command) => {
            zones::apply_resolved_library_arrangement(state, command).map_err(R::LibraryArrangement)
        }
    }
}

/// Records `entry`, whose command is `command`, as its performed writer did, and shares it with the
/// journal where the writer only appended it.
fn rerecord(
    journal: &mut ResolvedRulesJournal,
    entry: &Arc<ResolvedCommandJournalEntry>,
    command: &ResolvedRulesCommand,
) -> Result<(), BatchRefusal> {
    use ResolvedRulesCommand as C;
    let recorded = match command {
        // Opens its payment node, whose ordinal is the one it takes.
        C::ManaSpend(command) => {
            let units: Vec<ManaUnit> = command
                .units
                .iter()
                .map(|spent| spent.unit.clone())
                .collect();
            return journal
                .record_mana_spend(command.payer, command.recipient.clone(), &units)
                .map(drop)
                .map_err(BatchRefusal::Journal);
        }
        C::ManaInsert(command) => {
            journal.record_produced_mana(command.producer, command.unit.clone())
        }
        C::PlayerEdit(_)
        | C::ObjectEdit(_)
        | C::ObjectCounter(_)
        | C::ObjectTransform(_)
        | C::Attachment(_)
        | C::DelayedTriggerInstall(_)
        | C::ContinuousEffect(_)
        | C::CombatMembership(_)
        | C::ControllerOverride(_)
        | C::ObjectProvenance(_)
        | C::ObjectCease(_)
        | C::PlayerLeave(_)
        | C::TokenCreation(_)
        | C::Information(_)
        | C::LedgerEdit(_)
        | C::LibraryShuffle(_)
        | C::RandomDraw(_)
        | C::ZoneChange(_)
        | C::FrameTransition(_)
        | C::PromptTransition(_)
        | C::TriggerCollection(_)
        | C::StackPush(_)
        | C::StackEntryFinalize(_)
        | C::UncommittedTriggerRemoval(_)
        | C::StackRemoval(_)
        | C::StackEntryEdit(_)
        | C::ZoneRecord(_)
        | C::ManaPoolEdit(_)
        | C::CopyCreation(_)
        | C::LibraryArrangement(_) => Ok(()),
    };
    if entry.ordinal != journal.next_command_ordinal() {
        return Err(BatchRefusal::Rerecorded);
    }
    recorded
        .and_then(|()| journal.append_entry(Arc::clone(entry)))
        .map_err(BatchRefusal::Journal)
}

/// Reopens the node a command-less entry opened, with the slice node's recorded metadata.
fn reopen(
    journal: &mut ResolvedRulesJournal,
    nodes: &BTreeMap<RulesExecutionNodeRef, &SettlementNode>,
    entry: &ResolvedCommandJournalEntry,
) -> Result<(), BatchRefusal> {
    let node = *nodes.get(&entry.node).ok_or(BatchRefusal::Rerecorded)?;
    let reopened = match &node.kind {
        RulesExecutionNodeKind::Proposal => journal.begin_proposal(),
        RulesExecutionNodeKind::PlayerLeave => journal.begin_player_leave(),
        RulesExecutionNodeKind::ActivatedMana { source } => {
            journal.begin_activated_mana(*source, node.caused_by)
        }
        RulesExecutionNodeKind::TriggeredMana { source, trigger } => {
            journal.begin_triggered_mana(*source, trigger.clone(), node.caused_by)
        }
        // The `ManaSpend` that follows reopens its payment node through `record_mana_spend`.
        RulesExecutionNodeKind::Payment { .. } => return Ok(()),
    };
    reopened.map(drop).map_err(BatchRefusal::Journal)
}

/// Where an application settles derived characteristics (CR 613.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settles {
    /// A full settle at each recorded settle point, where the performed path settled.
    AtEachPoint,
    /// Each point is recorded and none is settled: nothing the application applies reads
    /// derived state such a settle would change. The caller settles once at the end.
    AtEnd,
}

/// CR 613.1: each recorded settle point the application has reached, settled or recorded.
fn settle_through(
    state: &mut GameState,
    settles: &mut std::iter::Peekable<impl Iterator<Item = ResolvedCommandOrdinal>>,
    reached: Option<ResolvedCommandOrdinal>,
    mode: Settles,
) {
    while settles
        .next_if(|point| reached.is_none_or(|reached| *point <= reached))
        .is_some()
    {
        #[cfg(feature = "test-support")]
        crate::game::perf_counters::record_period_batch(|c| match mode {
            Settles::AtEachPoint => c.settled += 1,
            Settles::AtEnd => c.recorded += 1,
        });
        match mode {
            Settles::AtEachPoint => {
                layers::mark_layers_full(state);
                layers::flush_layers(state);
            }
            Settles::AtEnd => state.resolved_rules_journal.record_settle(),
        }
    }
}

/// Performs `slice` on `state`: each entry applied and re-recorded in order, layers settled at
/// its settle points. The appends must equal the slice.
pub fn apply_slice(state: &mut GameState, slice: &RepetitionSlice) -> Result<(), BatchRefusal> {
    apply_slice_observing(state, slice, |_| {})
}

/// [`apply_slice`], handing `observe` the state after each applied entry.
pub(crate) fn apply_slice_observing(
    state: &mut GameState,
    slice: &RepetitionSlice,
    observe: impl FnMut(&GameState),
) -> Result<(), BatchRefusal> {
    apply_slice_settling(state, slice, Settles::AtEachPoint, observe)
}

/// [`apply_slice_observing`], settling as `mode` says.
pub(crate) fn apply_slice_settling(
    state: &mut GameState,
    slice: &RepetitionSlice,
    mode: Settles,
    mut observe: impl FnMut(&GameState),
) -> Result<(), BatchRefusal> {
    // CR 117.5: an applied slice changes the board the last witnessed settle vouched for.
    state.settle_witness = SettleWitness::default();
    spend(state, slice.entries.len());
    let owned = |pip| {
        slice.entries.iter().any(|entry| {
            matches!(&entry.command, Some(ResolvedRulesCommand::ManaInsert(insert))
                if insert.unit.pip_id == pip)
        })
    };
    if !slice
        .produced
        .iter()
        .all(|record| owned(record.unit.pip_id))
    {
        return Err(BatchRefusal::UnownedProducedRecord);
    }
    let start = JournalLengths::of(&state.resolved_rules_journal);
    let mut settles = slice.settles.iter().copied().peekable();
    let mut nodes = BTreeMap::new();
    for node in &slice.nodes {
        nodes.entry(node.identity).or_insert(node);
    }
    for entry in &slice.entries {
        settle_through(state, &mut settles, Some(entry.ordinal), mode);
        match &entry.command {
            // Applied before it is re-recorded, the order its performed writer followed, so an
            // applier that reads the journal does not see the entry it is applying.
            Some(command) => {
                #[cfg(feature = "test-support")]
                crate::game::perf_counters::record_period_batch(|c| c.slice_commands += 1);
                apply_command(state, command).map_err(|refusal| BatchRefusal::Command {
                    ordinal: entry.ordinal,
                    refusal,
                })?;
                rerecord(&mut state.resolved_rules_journal, entry, command)?;
            }
            None => reopen(&mut state.resolved_rules_journal, &nodes, entry)?,
        }
        observe(state);
    }
    settle_through(state, &mut settles, None, mode);
    if crate::analysis::repetition_delta::position_eq(
        &RepetitionSlice::appended(&state.resolved_rules_journal, start),
        slice,
    ) {
        Ok(())
    } else {
        Err(BatchRefusal::Rerecorded)
    }
}

/// CR 733.2a: reaches the end of the `k` repetitions after those `delta` was certified over by
/// applying their advanced journal slices, from the frame its last measured repetition ended at,
/// settling as the delta's [`CertifiedDelta::settles`] says.
pub fn apply(state: &mut GameState, delta: &CertifiedDelta, k: u32) -> Result<(), BatchRefusal> {
    apply_each(state, delta, k, |_, _| {})
}

/// The work one ask of a period may spend on its count: each command it applies and each reducer
/// step it performs costs the board's objects and [`BOARD_WORK`] once. An ask holds up the priority
/// it is made at, by about a second for this much.
pub(crate) const ASK_WORK: u64 = 10_000_000;

/// The repetitions of a performance that spent work ends nothing before, so an end or a loss among
/// them is found whatever it costs.
pub(crate) const CHECKED_AT_LEAST: u32 = 64;

/// The work a command or a step costs on an empty board, in objects.
const BOARD_WORK: usize = 500;

/// A reducer step's work, in applied commands.
const STEP_COMMANDS: usize = 20;

#[derive(Clone, Copy)]
struct Work {
    left: u64,
    /// [`CHECKED_AT_LEAST`], or none for an ask given no work.
    floor: u32,
    /// The repetitions the performance under way has been checked over.
    checked: u32,
    /// Whether an answer the ask rests on was left unfinished.
    unfinished: bool,
}

thread_local! {
    static WORK: std::cell::Cell<Option<Work>> = const { std::cell::Cell::new(None) };
}

/// While held, a performance on this thread that keeps its last start reaches the board its count
/// ends on, checked, for as long as the work lasts; past it the rest is counted unchecked.
pub(crate) struct CheckedWork(Option<Work>);

impl CheckedWork {
    pub(crate) fn enter(left: u64) -> Self {
        Self(WORK.replace(Some(Work {
            left,
            floor: if left == 0 { 0 } else { CHECKED_AT_LEAST },
            checked: 0,
            unfinished: false,
        })))
    }

    /// The work an ask is given: what is held already, else [`ASK_WORK`].
    pub(crate) fn ask() -> Self {
        Self::enter(WORK.get().map_or(ASK_WORK, |work| work.left))
    }
}

impl Drop for CheckedWork {
    fn drop(&mut self) {
        WORK.set(self.0);
    }
}

/// While held, an ask on this thread is given `work` in place of its own.
#[cfg(any(test, feature = "test-support"))]
pub fn hold_work_for_tests(work: u64) -> impl Drop {
    CheckedWork::enter(work)
}

fn with_work(change: impl FnOnce(&mut Work)) {
    WORK.set(WORK.get().map(|mut work| {
        change(&mut work);
        work
    }));
}

fn spend(state: &GameState, commands: usize) {
    let work = (commands * (state.objects.len() + BOARD_WORK)) as u64;
    with_work(|held| held.left = held.left.saturating_sub(work));
}

/// Spends one reducer step on `state`.
pub(crate) fn spend_step(state: &GameState) {
    spend(state, STEP_COMMANDS);
}

/// The performance under way has been checked over its first `repetitions`.
pub(crate) fn checked_to(repetitions: u32) {
    with_work(|work| work.checked = repetitions);
}

/// Whether the work held on this thread is gone and may end the performance under way.
pub(crate) fn work_spent() -> bool {
    let mut spent = false;
    with_work(|work| spent = work.left == 0 && work.checked >= work.floor);
    spent
}

/// `count`, which the ask under way leaves for the take to check.
pub(crate) fn leave_to_take(count: u32) -> u32 {
    with_work(|work| work.unfinished = true);
    count
}

/// Whether the ask under way left a count for the take to check.
pub(crate) fn left_to_take() -> bool {
    WORK.get().is_some_and(|work| work.unfinished)
}

/// What a certified delta's application is checked by, each given a board and the repetitions
/// applied before it.
pub(crate) struct Checks<'c> {
    /// The next repetition really played from there; `None` when it does not come round.
    pub(crate) play: &'c dyn Fn(&GameState, u32) -> Option<GameState>,
    /// Told each board the delta was found to hold at.
    pub(crate) agreed: &'c dyn Fn(&GameState, u32),
}

/// A certified delta's repetitions committed from its frame.
#[derive(Clone)]
struct Walk<'a> {
    state: GameState,
    advancing: Advancing<'a>,
    applied: u32,
}

impl Walk<'_> {
    /// Commits the repetitions up to `to`, folding those between the first and last of them when
    /// `applies` says so.
    fn to(
        &mut self,
        delta: &CertifiedDelta,
        to: u32,
        applies: Applies,
    ) -> Result<(), BatchRefusal> {
        let k = to - self.applied;
        if k == 0 {
            return Ok(());
        }
        let works = !work_spent();
        if applies == Applies::Folded && k > 2 {
            commit_folded(&mut self.state, &mut self.advancing, delta.settles(), k)?;
            self.applied = to;
            #[cfg(feature = "test-support")]
            crate::game::perf_counters::record_period_batch(|c| c.folded += u64::from(k - 2));
        } else {
            while self.applied < to && !(works && work_spent()) {
                let journal_start = self.state.resolved_rules_journal.entries().len();
                apply_one(
                    &mut self.state,
                    &mut self.advancing,
                    delta.settles(),
                    |_, _| {},
                )?;
                commit_applied(&mut self.state, journal_start);
                self.applied += 1;
            }
        }
        // CR 613.1: derived characteristics are settled once, after the last repetition.
        recompute_derived(&mut self.state);
        Ok(())
    }
}

/// CR 733.2a: commits up to `k` repetitions after the frame `delta` was certified over. The 1st,
/// 2nd, 4th, 8th, … and the `k`th are really played from where the ones before them lead, and the
/// walk ends before the first found that does not do what `delta` says. Between two played
/// repetitions that agree, a difference that starts and ends is not seen.
pub(crate) fn commit_checked(
    state: &mut GameState,
    delta: &CertifiedDelta,
    k: u32,
    checks: Checks<'_>,
) -> Result<Batched, BatchRefusal> {
    if !delta.starts_at(state) {
        return Err(BatchRefusal::StaleFrame);
    }
    let applies = delta.applies(state, k);
    let mut held = Walk {
        state: state.clone(),
        advancing: delta.advancing(),
        applied: 0,
    };
    // Playing one repetition of a self-multiplying loop costs what all before it did.
    if delta.leaf() == GrowthLeaf::SelfMultiplying || work_spent() {
        held.to(delta, k, applies)?;
        *state = held.state;
        return Ok(Batched::Applied(held.applied));
    }
    // The least distance found to differ.
    let mut differs = None;
    let batched = loop {
        let next = match differs {
            None if held.applied < k => (held.applied * 2).clamp(1, k),
            Some(above) if above - held.applied > 1 => held.applied + (above - held.applied) / 2,
            None => break Batched::Applied(k),
            Some(_) => break Batched::Differs(held.applied),
        };
        let mut walk = held.clone();
        walk.to(delta, next - 1, applies)?;
        // What the work did not reach is not known, so it ends no count.
        if work_spent() {
            break Batched::Applied(held.applied);
        }
        let played = (checks.play)(&walk.state, next - 1);
        walk.to(delta, next, applies)?;
        if work_spent() {
            break Batched::Applied(held.applied);
        }
        if played.is_none_or(|played| !repetition_states_equal(&played, &walk.state)) {
            differs = Some(next);
            continue;
        }
        held = walk;
        (checks.agreed)(&held.state, next);
    };
    *state = held.state;
    Ok(batched)
}

/// CR 733.1b: whether folding reproduces committing each repetition, over
/// [`FOLD_CHECK_REPETITIONS`] repetitions from `start`; run once per commit that may fold.
pub(crate) fn folds_like_commit(delta: &CertifiedDelta, start: &GameState) -> bool {
    let mut committed = start.clone();
    let mut folded = start.clone();
    apply_each(
        &mut committed,
        delta,
        FOLD_CHECK_REPETITIONS,
        commit_applied,
    )
    .is_ok()
        && commit_folded(
            &mut folded,
            &mut delta.advancing(),
            delta.settles(),
            FOLD_CHECK_REPETITIONS,
        )
        .is_ok()
        && {
            recompute_derived(&mut folded);
            repetition_states_equal(&committed, &folded)
        }
}

/// CR 733.1b: commits `k` repetitions, the first and last applied and committed and the `k - 2`
/// between folded.
fn commit_folded(
    state: &mut GameState,
    advancing: &mut Advancing<'_>,
    settles: Settles,
    k: u32,
) -> Result<(), BatchRefusal> {
    let skipped = k.checked_sub(2).ok_or(BatchRefusal::Unrepresentable)?;
    let start = JournalLengths::of(&state.resolved_rules_journal);
    let journal_start = state.resolved_rules_journal.entries().len();
    apply_one(state, advancing, settles, |_, _| {})?;
    commit_applied(state, journal_start);
    // What the retirement kept of the first repetition, which entry-level retention would
    // overstate by the openings of the proposal nodes it removes.
    let kept = RepetitionSlice::appended(&state.resolved_rules_journal, start);
    fold(state, advancing, kept, u64::from(skipped))?;
    let journal_start = state.resolved_rules_journal.entries().len();
    apply_one(state, advancing, settles, |_, _| {})?;
    commit_applied(state, journal_start);
    Ok(())
}

/// What a fold does with a folded repetition's command that the retirement does not keep.
enum FoldRole {
    /// Its amounts over the folded repetitions are applied at once.
    Summed,
    /// Left out; the fold check is what confirms that leaving it out changes nothing.
    Skipped,
}

fn fold_role(command: &ResolvedRulesCommand) -> FoldRole {
    use crate::types::resolved_commands::{ResolvedLedgerEdit as L, ResolvedPlayerEdit as P};
    use ResolvedRulesCommand as C;
    match command {
        C::PlayerEdit(command) => match command.edit {
            P::Life { .. } | P::Energy { .. } | P::Counter { .. } => FoldRole::Summed,
            P::Speed { .. } => FoldRole::Skipped,
        },
        C::ObjectCounter(_) => FoldRole::Summed,
        C::LedgerEdit(command) => match command.edit {
            L::TurnTally { .. } => FoldRole::Summed,
            L::CompletedCycle { .. }
            | L::SpellCast { .. }
            | L::AbilityActivated { .. }
            | L::CrimeCommitted { .. }
            | L::TriggerFired { .. }
            | L::OncePerTurnPermission { .. }
            | L::CardsDrawn { .. }
            | L::LoopDecisionTallied { .. }
            | L::PlayerActionRecorded { .. }
            | L::DamageDealt { .. }
            | L::CreatureFought { .. }
            | L::RingTierGained { .. }
            | L::RingTempted { .. }
            | L::CommanderZoneReturnDeclined { .. }
            | L::TrackedSet { .. }
            | L::CoinFlip { .. }
            | L::DecisionTemplateKey { .. } => FoldRole::Skipped,
        },
        C::ManaInsert(_)
        | C::ManaSpend(_)
        | C::ObjectEdit(_)
        | C::ObjectTransform(_)
        | C::Attachment(_)
        | C::DelayedTriggerInstall(_)
        | C::ContinuousEffect(_)
        | C::CombatMembership(_)
        | C::ControllerOverride(_)
        | C::ObjectProvenance(_)
        | C::ObjectCease(_)
        | C::PlayerLeave(_)
        | C::TokenCreation(_)
        | C::Information(_)
        | C::LibraryShuffle(_)
        | C::RandomDraw(_)
        | C::ZoneChange(_)
        | C::FrameTransition(_)
        | C::PromptTransition(_)
        | C::TriggerCollection(_)
        | C::StackPush(_)
        | C::StackEntryFinalize(_)
        | C::UncommittedTriggerRemoval(_)
        | C::StackRemoval(_)
        | C::StackEntryEdit(_)
        | C::ZoneRecord(_)
        | C::ManaPoolEdit(_)
        | C::CopyCreation(_)
        | C::LibraryArrangement(_) => FoldRole::Skipped,
    }
}

/// CR 733.1b: folds the `skipped` repetitions after the one `advancing` last applied, whose
/// retirement kept `kept`: each folded repetition's kept records re-appended, the summed amounts
/// applied once, and the cursors, marks and advance moved past them.
fn fold(
    state: &mut GameState,
    advancing: &mut Advancing<'_>,
    kept: RepetitionSlice,
    skipped: u64,
) -> Result<(), BatchRefusal> {
    const REFUSED: BatchRefusal = BatchRefusal::Unrepresentable;
    // CR 117.5: a folded repetition changes the board the last witnessed settle vouched for.
    state.settle_witness = SettleWitness::default();
    let strides = advancing.strides().ok_or(REFUSED)?.clone();
    let end = Marks::of(state);
    let kept_ordinals: BTreeSet<ResolvedCommandOrdinal> =
        kept.entries.iter().map(|entry| entry.ordinal).collect();
    let summed = RepetitionSlice {
        entries: advancing
            .template()
            .ok_or(REFUSED)?
            .entries
            .iter()
            .filter(|entry| {
                !kept_ordinals.contains(&entry.ordinal)
                    && entry
                        .command
                        .as_ref()
                        .is_some_and(|command| matches!(fold_role(command), FoldRole::Summed))
            })
            .cloned()
            .collect(),
        ..RepetitionSlice::default()
    };
    let carry = advancing.carry(kept)?;
    for steps in 1..=skipped {
        let records = carry.at(state, steps)?;
        reappend(state, &records)?;
    }
    let target = end.advanced(&strides, skipped).ok_or(REFUSED)?;
    let (command, node) = target.journal_cursors();
    state
        .resolved_rules_journal
        .advance_cursors(command, node)
        .map_err(BatchRefusal::Journal)?;
    let carry = advancing.carry(summed)?;
    let (first, last) = (carry.at(state, 1)?, carry.at(state, skipped)?);
    apply_summed(state, &first, &last, skipped)?;
    target.restore(state);
    advancing.skip(state, skipped)
}

/// One folded repetition's kept records, each at its own ordinal: commands applied and
/// re-recorded, node openings reopened, settle points recorded.
fn reappend(state: &mut GameState, records: &RepetitionSlice) -> Result<(), BatchRefusal> {
    let nodes: BTreeMap<RulesExecutionNodeRef, &SettlementNode> = records
        .nodes
        .iter()
        .map(|node| (node.identity, node))
        .collect();
    let mut settles = records.settles.iter().copied().peekable();
    let settle = |state: &mut GameState, point: ResolvedCommandOrdinal| {
        let node = state.resolved_rules_journal.next_settlement_node_ordinal();
        state
            .resolved_rules_journal
            .advance_cursors(point, node)
            .map_err(BatchRefusal::Journal)?;
        state.resolved_rules_journal.record_settle();
        Ok::<(), BatchRefusal>(())
    };
    for entry in &records.entries {
        while let Some(point) = settles.next_if(|point| *point <= entry.ordinal) {
            settle(state, point)?;
        }
        let node = match &entry.command {
            None => {
                nodes
                    .get(&entry.node)
                    .ok_or(BatchRefusal::Rerecorded)?
                    .ordinal
            }
            Some(_) => state.resolved_rules_journal.next_settlement_node_ordinal(),
        };
        state
            .resolved_rules_journal
            .advance_cursors(entry.ordinal, node)
            .map_err(BatchRefusal::Journal)?;
        match &entry.command {
            Some(command) => {
                apply_command(state, command).map_err(|refusal| BatchRefusal::Command {
                    ordinal: entry.ordinal,
                    refusal,
                })?;
                rerecord(&mut state.resolved_rules_journal, entry, command)?;
            }
            None => reopen(&mut state.resolved_rules_journal, &nodes, entry)?,
        }
        #[cfg(feature = "test-support")]
        crate::game::perf_counters::record_period_batch(|c| c.reappended += 1);
    }
    for point in settles {
        settle(state, point)?;
    }
    Ok(())
}

/// CR 119.3 + CR 122.6: applies the summed commands of `skipped` folded repetitions, from the
/// first's and last's records, increases before decreases, each with the live prior value; a
/// counter placement is delivered once per folded repetition, never as one placement of the sum.
fn apply_summed(
    state: &mut GameState,
    first: &RepetitionSlice,
    last: &RepetitionSlice,
    skipped: u64,
) -> Result<(), BatchRefusal> {
    use crate::types::resolved_commands::{
        ResolvedLedgerEdit as L, ResolvedObjectCounterEdit as O, ResolvedPlayerEdit as P,
        ResolvedPlayerEditCommand, ResolvedTallyChange,
    };
    use ResolvedRulesCommand as C;
    const REFUSED: BatchRefusal = BatchRefusal::Unrepresentable;
    // A constant or linear amount's total over the folded repetitions is an arithmetic series.
    let total = |a: i128, b: i128| -> Option<i128> {
        i128::from(skipped)
            .checked_mul(a.checked_add(b)?)
            .map(|doubled| doubled / 2)
    };
    let mut increases = Vec::new();
    let mut decreases = Vec::new();
    let mut placements = Vec::new();
    for (a, b) in first.entries.iter().zip(&last.entries) {
        let ordinal = a.ordinal;
        match (&a.command, &b.command) {
            (Some(C::PlayerEdit(x)), Some(C::PlayerEdit(y))) => {
                let (edit, sum) = summed_player_edit(&x.edit, &y.edit, total).ok_or(REFUSED)?;
                let command = Summed::Player(ResolvedPlayerEditCommand {
                    player: x.player,
                    edit,
                    cause: x.cause,
                });
                match sum.signum() {
                    1 => increases.push((ordinal, command)),
                    -1 => decreases.push((ordinal, command)),
                    _ => {}
                }
            }
            (Some(C::ObjectCounter(x)), Some(C::ObjectCounter(y))) => match &x.edit {
                O::Add { count: n, .. } => {
                    let O::Add { count: m, .. } = &y.edit else {
                        return Err(REFUSED);
                    };
                    if n != m || x.object != y.object {
                        return Err(REFUSED);
                    }
                    placements.push((ordinal, x.clone()));
                }
                O::Remove { count: n } => {
                    let O::Remove { count: m } = &y.edit else {
                        return Err(REFUSED);
                    };
                    let count = total((*n).into(), (*m).into())
                        .and_then(|sum| u32::try_from(sum).ok())
                        .ok_or(REFUSED)?;
                    let mut command = x.clone();
                    command.edit = O::Remove { count };
                    decreases.push((ordinal, Summed::Removal(command)));
                }
            },
            (Some(C::LedgerEdit(x)), Some(C::LedgerEdit(y))) => match (&x.edit, &y.edit) {
                (
                    L::TurnTally {
                        tally,
                        by: n,
                        change,
                        ..
                    },
                    L::TurnTally { by: m, .. },
                ) => {
                    let by = total((*n).into(), (*m).into())
                        .and_then(|sum| u32::try_from(sum).ok())
                        .ok_or(REFUSED)?;
                    let command = Summed::Tally {
                        tally: tally.clone(),
                        by,
                        change: *change,
                        cause: x.cause,
                    };
                    match change {
                        ResolvedTallyChange::Increase => increases.push((ordinal, command)),
                        ResolvedTallyChange::Decrease => decreases.push((ordinal, command)),
                    }
                }
                _ => return Err(REFUSED),
            },
            _ => return Err(REFUSED),
        }
    }
    let life = |summed: &Summed| match summed {
        Summed::Player(ResolvedPlayerEditCommand {
            player,
            edit: P::Life { delta },
            ..
        }) => Some((*player, i64::from(*delta))),
        Summed::Player(ResolvedPlayerEditCommand {
            edit: P::Energy { .. } | P::Counter { .. } | P::Speed { .. },
            ..
        })
        | Summed::Removal(_)
        | Summed::Tally { .. } => None,
    };
    // Life stops at `i32::MAX` and a fold applies gains before losses, so the gains alone must fit.
    let gains: Vec<_> = increases
        .iter()
        .filter_map(|(_, summed)| life(summed))
        .collect();
    let raised: i64 = gains.iter().map(|(_, delta)| delta).sum();
    for (player, _) in &gains {
        let fields = super::players::life_change_fields(state, *player);
        if super::players::life_fields_total(state, &fields) + raised > i64::from(i32::MAX) {
            return Err(REFUSED);
        }
    }
    let refused = |ordinal: ResolvedCommandOrdinal| {
        move |refusal: CommandRefusal| BatchRefusal::Command { ordinal, refusal }
    };
    let repeats = u32::try_from(skipped)
        .ok()
        .and_then(std::num::NonZeroU32::new)
        .ok_or(REFUSED)?;
    for (ordinal, mut command) in placements {
        #[cfg(feature = "test-support")]
        crate::game::perf_counters::record_period_batch(|c| c.slice_commands += 1);
        command.expected_old = live_counter(state, &command)?;
        super::effects::counters::apply_resolved_counter_edits(state, &command, repeats)
            .map_err(|refusal| refused(ordinal)(CommandRefusal::ObjectCounter(refusal)))?;
    }
    for (ordinal, summed) in increases.into_iter().chain(decreases) {
        #[cfg(feature = "test-support")]
        crate::game::perf_counters::record_period_batch(|c| c.slice_commands += 1);
        let command = summed.command(state)?;
        apply_command(state, &command).map_err(refused(ordinal))?;
    }
    Ok(())
}

/// A fold's summed increase or decrease, before its live prior value is read.
enum Summed {
    Player(crate::types::resolved_commands::ResolvedPlayerEditCommand),
    Removal(ResolvedObjectCounterCommand),
    Tally {
        tally: crate::types::resolved_commands::ResolvedTurnTally,
        by: u32,
        change: crate::types::resolved_commands::ResolvedTallyChange,
        cause: RulesExecutionNodeRef,
    },
}

impl Summed {
    /// The command, with the live prior value a removal or tally edit expects.
    fn command(self, state: &GameState) -> Result<ResolvedRulesCommand, BatchRefusal> {
        use crate::types::resolved_commands::{ResolvedLedgerEdit, ResolvedLedgerEditCommand};
        Ok(match self {
            Self::Player(command) => ResolvedRulesCommand::PlayerEdit(command),
            Self::Removal(mut command) => {
                command.expected_old = live_counter(state, &command)?;
                ResolvedRulesCommand::ObjectCounter(command)
            }
            Self::Tally {
                tally,
                by,
                change,
                cause,
            } => ResolvedRulesCommand::LedgerEdit(ResolvedLedgerEditCommand {
                edit: ResolvedLedgerEdit::TurnTally {
                    expected_old: super::ledger::turn_tally_count(state, &tally),
                    tally,
                    by,
                    change,
                },
                cause,
            }),
        })
    }
}

/// `first`'s player edit with its delta the `total` of `first`'s and `last`'s, and that delta;
/// `None` when the two are different edits or the total does not fit.
fn summed_player_edit(
    first: &ResolvedPlayerEdit,
    last: &ResolvedPlayerEdit,
    total: impl Fn(i128, i128) -> Option<i128>,
) -> Option<(ResolvedPlayerEdit, i32)> {
    use ResolvedPlayerEdit as P;
    let sum = |x: i32, y: i32| i32::try_from(total(x.into(), y.into())?).ok();
    match first {
        P::Life { delta: x } => {
            let P::Life { delta: y } = last else {
                return None;
            };
            let delta = sum(*x, *y)?;
            Some((P::Life { delta }, delta))
        }
        P::Energy { delta: x } => {
            let P::Energy { delta: y } = last else {
                return None;
            };
            let delta = sum(*x, *y)?;
            Some((P::Energy { delta }, delta))
        }
        P::Counter { kind, delta: x } => {
            let P::Counter {
                kind: other,
                delta: y,
            } = last
            else {
                return None;
            };
            if kind != other {
                return None;
            }
            let delta = sum(*x, *y)?;
            Some((P::Counter { kind: *kind, delta }, delta))
        }
        P::Speed { .. } => None,
    }
}

/// The live count of `command`'s counter type on its object.
fn live_counter(
    state: &GameState,
    command: &ResolvedObjectCounterCommand,
) -> Result<u32, BatchRefusal> {
    Ok(state
        .objects
        .get(&command.object.object_id)
        .ok_or(BatchRefusal::Unrepresentable)?
        .counters(crate::game::object_reads::Reader::Bookkeeping)
        .get(&command.counter_type)
        .copied()
        .unwrap_or(0))
}

fn apply_each(
    state: &mut GameState,
    delta: &CertifiedDelta,
    k: u32,
    mut applied: impl FnMut(&mut GameState, usize),
) -> Result<(), BatchRefusal> {
    if !delta.starts_at(state) {
        return Err(BatchRefusal::StaleFrame);
    }
    let mut advancing = delta.advancing();
    for _ in 0..k {
        let journal_start = state.resolved_rules_journal.entries().len();
        apply_one(state, &mut advancing, delta.settles(), |_, _| {})?;
        applied(state, journal_start);
    }
    recompute_derived(state);
    Ok(())
}

/// CR 733.1b: an applied repetition that recorded from journal position `journal_start` keeps only
/// the entries read after it, as a take keeps of each repetition it commits.
pub(crate) fn commit_applied(state: &mut GameState, journal_start: usize) {
    state.retire_repetition_journal(journal_start);
    #[cfg(feature = "test-support")]
    crate::game::perf_counters::record_batched_journal_length(
        state.resolved_rules_journal.entries().len(),
    );
}

/// Applies the next repetition `advancing` advances to, its marks restored; `observe` sees each
/// boundary of the application with the advance that made it.
pub(crate) fn apply_one(
    state: &mut GameState,
    advancing: &mut Advancing<'_>,
    settles: Settles,
    mut observe: impl FnMut(&GameState, &Advancing<'_>),
) -> Result<(), BatchRefusal> {
    let marks = Marks::of(state);
    let slice = advancing.advance(state)?;
    let advanced = &*advancing;
    apply_slice_settling(state, &slice, settles, |board| observe(board, advanced))?;
    marks
        .restore_advanced(
            advancing.strides().ok_or(BatchRefusal::Unrepresentable)?,
            state,
        )
        .ok_or(BatchRefusal::Unrepresentable)
}

/// CR 733.1b: how many times a performance measures a new window where a played repetition did not
/// do what the last one said, before it performs the rest.
const MAX_DIFFERENCES: u32 = 8;

/// How far a performance runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Until {
    /// `n` counted repetitions.
    Count(u32),
    /// CR 800.4a: `n` repetitions, and once a seat has left, on while the period the remaining
    /// seats ask comes round, up to `MAX_SHORTCUT_CYCLES` in all.
    PastDepartures(u32),
}

impl Until {
    /// The bound on the rest of a performance resumed before 0-based repetition `at`, `departed`
    /// being the departures counted before it; `None` when this bound stops short of `at`.
    pub(crate) fn resumed(self, at: u32, departed: &[PredictedDeparture]) -> Option<Self> {
        match (self, departed.first()) {
            (Self::Count(n), _) => (n > at).then(|| Self::Count(n - at)),
            (Self::PastDepartures(n), None) => {
                (n.min(MAX_SHORTCUT_CYCLES) > at).then(|| Self::PastDepartures(n - at))
            }
            // After a departure, the remaining run is bounded by the engine-wide repetition cap.
            (Self::PastDepartures(n), Some(first)) => {
                (n.min(MAX_SHORTCUT_CYCLES) >= first.repetition && MAX_SHORTCUT_CYCLES > at)
                    .then(|| Self::Count(MAX_SHORTCUT_CYCLES - at))
            }
        }
    }

    /// The repetitions this bound lets a performance that starts after `start` of them perform,
    /// `departed` being the departures it has counted; the cap counts every repetition.
    pub(crate) fn allows(self, start: u32, departed: &[PredictedDeparture]) -> u32 {
        let cap = MAX_SHORTCUT_CYCLES.saturating_sub(start);
        match (self, departed.first()) {
            (Self::Count(n), _) => n,
            (Self::PastDepartures(n), None) => n.min(cap),
            // After a departure, the remaining run is bounded by the engine-wide repetition cap.
            (Self::PastDepartures(_), Some(_)) => cap,
        }
    }
}

/// Whether a performance keeps where its last attempted repetition started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Starts {
    /// Nothing resumes from the performance, so no start is kept.
    Dropped,
    /// A later performance may resume where its last attempted repetition started.
    KeepLast,
}

#[cfg(feature = "test-support")]
thread_local! {
    static STARTS_KEPT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The repetition starts performances on this thread have kept.
#[cfg(feature = "test-support")]
pub fn repetition_starts_kept() -> u64 {
    STARTS_KEPT.with(std::cell::Cell::get)
}

/// Where a performance's last attempted repetition started: its state, 0-based index, trigger
/// orders applied (CR 603.3b), departures counted (CR 800.4a) and library charge (CR 401.2).
pub(crate) struct RepetitionStart {
    pub(crate) state: GameState,
    pub(crate) index: u32,
    pub(crate) orders: usize,
    pub(crate) departed: usize,
    pub(crate) charged: Option<i64>,
}

/// Where a performance stands, its repetitions numbered absolutely.
#[derive(Default)]
pub(crate) struct Survival {
    /// The repetition whose end the state is left at; the ones counted after it were not reached.
    pub(crate) stands_at: u32,
    /// Boards on the way there, each with the repetition it ends: those from
    /// [`CHECKED_AT_LEAST`] on, or else the last one.
    pub(crate) boards: Vec<(u32, GameState)>,
}

/// What a performance reached, counted as [`Count::note`] counts.
pub(crate) struct Performance {
    pub(crate) repetitions: u32,
    pub(crate) survival: Survival,
    /// Numbered by absolute repetition, the first after the performance's start being `start + 1`.
    pub(crate) departures: Vec<PredictedDeparture>,
    /// The charged seat's library after each repetition from the performance's start,
    /// while its count recorded every one.
    pub(crate) libraries: Vec<u32>,
    /// How the last repetition attempted ended; `CameRound` when the count was reached.
    pub(crate) last: CycleEnd,
    /// The last repetition attempted's events.
    pub(crate) last_events: Vec<GameEvent>,
    /// Under `Starts::KeepLast`, where the last repetition attempted started; `None` when none was
    /// performed or starts are dropped.
    pub(crate) started: Option<RepetitionStart>,
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static PERFORM_EVERY_REPETITION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While held, every performance on this thread performs each repetition.
#[cfg(any(test, feature = "test-support"))]
pub struct PerformEveryRepetition(bool);

#[cfg(any(test, feature = "test-support"))]
impl PerformEveryRepetition {
    pub fn enter() -> Self {
        Self(PERFORM_EVERY_REPETITION.with(|every| every.replace(true)))
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for PerformEveryRepetition {
    fn drop(&mut self) {
        PERFORM_EVERY_REPETITION.with(|every| every.set(self.0));
    }
}

#[cfg(any(test, feature = "test-support"))]
fn performs_every_repetition() -> bool {
    PERFORM_EVERY_REPETITION.with(std::cell::Cell::get)
}

#[cfg(not(any(test, feature = "test-support")))]
fn performs_every_repetition() -> bool {
    false
}

thread_local! {
    static TALLY: std::cell::RefCell<Option<(Settles, OccurrenceTally)>> =
        const { std::cell::RefCell::new(None) };
}

/// While held, the stack's resolver tallies a self-multiplying run of the repetition, its
/// members settling where the certified repetitions do.
struct TallyingOccurrences(Option<(Settles, OccurrenceTally)>);

impl TallyingOccurrences {
    fn enter(settles: Settles) -> Self {
        Self(TALLY.with(|tally| tally.replace(Some((settles, OccurrenceTally::Idle)))))
    }
}

impl Drop for TallyingOccurrences {
    fn drop(&mut self) {
        TALLY.with(|tally| *tally.borrow_mut() = self.0.take());
    }
}

/// Runs `f` with a fresh tally in the held guard's settle mode, restoring the held tally after.
pub(crate) fn with_tally_set_aside<R>(f: impl FnOnce() -> R) -> R {
    let fresh = TALLY.with(|tally| {
        (tally.borrow().as_ref()).map(|(settles, _)| (*settles, OccurrenceTally::Idle))
    });
    let _held = TallyingOccurrences(TALLY.with(|tally| tally.replace(fresh)));
    f()
}

/// The held guard's settle mode and run state, or `None` outside the guard.
pub(crate) fn with_tally<R>(read: impl FnOnce(&mut (Settles, OccurrenceTally)) -> R) -> Option<R> {
    TALLY.with(|tally| tally.borrow_mut().as_mut().map(read))
}

/// A frame a performance materialized, or a rest it counted without materializing, numbered by
/// absolute repetition.
pub(crate) enum Reached<'s> {
    /// The frame after performed repetition `place`.
    Performed { place: u32, state: &'s GameState },
    /// A stretch applied in closed form: `start`, the frame after repetition `from` with `orders`
    /// trigger orders applied, and `state`, the frame after repetition `to`.
    Applied {
        from: u32,
        start: Box<GameState>,
        orders: usize,
        to: u32,
        state: &'s GameState,
    },
    /// Repetitions `from + 1..=to`, counted without performing them.
    Counted { from: u32, to: u32 },
}

/// What a performance's consumer reads from the rest of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reads {
    /// Every frame it materializes.
    Frames,
    /// CR 733.1b: only how far the rest reaches.
    Count,
}

/// CR 733.1b: whether a performance may determine repetitions without performing them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Schedule {
    /// Each segment is measured, and a certified one applied in closed form.
    Measured,
    /// Every repetition is performed.
    EveryRepetition,
}

pub(crate) type Observer<'p> = &'p mut (dyn FnMut(Reached<'_>) -> Reads + 'p);

/// A performance in progress: its count, its last repetition, the charges of its last two
/// performed repetitions, the record it writes, and its consumer with what it last read.
struct Performing<'p, 'a> {
    repetition: &'p Repetition<'a>,
    count: Count,
    last: CycleEnd,
    last_events: Vec<GameEvent>,
    charges: [i64; 2],
    record: Option<&'p mut Vec<GameEvent>>,
    observe: Option<Observer<'p>>,
    reads: Reads,
    started: Option<RepetitionStart>,
    /// Whether the performance may apply repetitions in closed form at all.
    may_batch: bool,
    /// CR 401.2: whether the last performed repetition showed its holder a card hidden from them
    /// at its start; read only where the performance may batch.
    revealed: bool,
}

impl Performing<'_, '_> {
    /// Performs the next repetition; whether another may follow.
    fn one(&mut self, state: &mut GameState) -> bool {
        let index = self.count.repetitions();
        if let Some(record) = self.record.as_deref_mut() {
            record.append(&mut self.last_events);
        }
        self.last_events.clear();
        #[cfg(feature = "test-support")]
        let live = self.repetition.frame == Frame::Live;
        #[cfg(feature = "test-support")]
        if live {
            crate::game::perf_counters::take_cycle_begin(state);
        }
        let before = seats(state);
        let library = self.count.charge.map(|_| library_ids(state));
        match self.repetition.starts {
            Starts::Dropped => {}
            Starts::KeepLast => {
                #[cfg(feature = "test-support")]
                STARTS_KEPT.with(|kept| kept.set(kept.get() + 1));
                self.started = Some(RepetitionStart {
                    state: state.clone(),
                    index,
                    orders: self.repetition.orders_applied(),
                    departed: self.count.departures.len(),
                    charged: self.count.charge.map(|charge| charge.charged),
                });
            }
        }
        let hidden = self
            .may_batch
            .then(|| crate::game::visibility::hidden_from(state, self.repetition.holder()));
        self.last = self
            .repetition
            .perform_one(state, index, &mut self.last_events);
        if let Some(hidden) = hidden {
            self.revealed =
                !crate::game::visibility::shown(state, self.repetition.holder(), &hidden)
                    .is_empty();
        }
        if self.last.performed() {
            if let Some(record) = self.record.as_deref_mut() {
                record.push(GameEvent::ShortcutRepetition {
                    controller: self.repetition.holder(),
                    repetition: index + 1,
                    stop: None,
                });
            }
            #[cfg(feature = "test-support")]
            {
                crate::game::perf_counters::record_period_batch(|c| c.performed += 1);
                if live {
                    crate::game::perf_counters::take_cycle_end(state);
                }
            }
        }
        let charge = match (library, self.count.charge) {
            (Some(library), Some(charge)) if self.last.performed() => {
                departure_charge(&library, state, charge.seat)
            }
            _ => 0,
        };
        self.charges = [self.charges[1], charge];
        let more = self.count.note(before, state, &self.last, charge);
        if self.last.performed() {
            self.show(Reached::Performed {
                place: index + 1,
                state,
            });
        }
        more
    }

    /// Shows the consumer `reached`, noting what it reads from the rest.
    fn show(&mut self, reached: Reached<'_>) {
        if let Some(observe) = self.observe.as_deref_mut() {
            // CR 608.2h: only a repetition's own extremum reads refuse its window.
            self.reads = without_extremum_reads(|| observe(reached));
        }
    }

    /// CR 401.2: the measured segment's charge rate, from its last two performed repetitions.
    fn measure_rate(&mut self) {
        let [first, second] = self.charges;
        if let Some(charge) = self.count.charge.as_mut() {
            charge.rate = (second, second - first);
        }
    }

    /// [`Performing::one`], noting the repetition it performed in `last` as the next one's
    /// predecessor.
    fn one_after(&mut self, state: &mut GameState, last: &mut Option<Predecessor>) -> bool {
        let start = Footprint::of(state, self.count.repetitions());
        let more = self.one(state);
        *last = Predecessor::of(start, state);
        more
    }

    /// Counts the `rest` repetitions after `delta`'s frame without reaching them, and returns that
    /// frame's repetition.
    fn count_rest(&mut self, rest: u32, delta: &CertifiedDelta) -> u32 {
        let from = self.count.repetitions();
        self.count.advance(rest, Library::Law(delta));
        self.show(Reached::Counted {
            from,
            to: from + rest,
        });
        from
    }

    /// Counts `k` repetitions `delta` applied from `start`, the frame before them, which `orders`
    /// trigger orders had reached, to `state`.
    fn applied(
        &mut self,
        k: u32,
        delta: &CertifiedDelta,
        start: Option<GameState>,
        orders: usize,
        state: &GameState,
    ) {
        let from = self.count.repetitions();
        self.count.advance(k, Library::Law(delta));
        if let Some(start) = start {
            self.show(Reached::Applied {
                from,
                start: Box::new(start),
                orders,
                to: from + k,
                state,
            });
        }
        if let Some(charge) = self.count.charge.as_mut() {
            charge.apply(k);
        }
        #[cfg(feature = "test-support")]
        {
            crate::game::perf_counters::record_period_batch(|c| c.applied += u64::from(k));
            if self.repetition.frame == Frame::Live {
                crate::game::perf_counters::take_applied(k);
            }
        }
    }
}

/// CR 704.5a + CR 401.2: the repetitions after which `charge`'s seat, its life walked from the
/// segment's life rates as `repetition_budget` walks them less what is charged, keeps life above
/// 0, so a charged departure lands on a performed repetition.
fn charged_horizon(
    state: &GameState,
    charge: &Charge,
    first: &crate::analysis::resource::ResourceVector,
    growth: &crate::analysis::resource::ResourceVector,
) -> u32 {
    let Some(player) = state.players.iter().find(|player| player.id == charge.seat) else {
        return MAX_SHORTCUT_CYCLES;
    };
    let rate = |vector: &crate::analysis::resource::ResourceVector| {
        vector.life.get(&charge.seat).copied().unwrap_or(0)
    };
    let (mut life, mut gain) = (i64::from(player.life) - charge.charged, rate(first));
    (1..=MAX_SHORTCUT_CYCLES)
        .find(|&j| {
            life += gain - charge.at(j);
            gain += rate(growth);
            life <= 0
        })
        .map_or(MAX_SHORTCUT_CYCLES, |j| j - 1)
}

/// CR 733.1b + CR 733.2c: performs `until` repetitions of `repetition` from `state`, the frame
/// after `start` of them, reaching what performing each would reach. Each segment's first two
/// repetitions are performed and measured; a segment whose first measured window refuses with no
/// breakpoint slides once, and when the slid window also refuses, the repetitions are performed
/// until twice as many are done and then measured again. A certified segment is applied in closed
/// form up to its first breakpoint, the next pin boundary or the last repetition, each of which is
/// performed. With `record`, each performed repetition appends its marker and its events.
pub(crate) fn perform(
    state: &mut GameState,
    repetition: &Repetition<'_>,
    start: u32,
    until: Until,
    record: Option<&mut Vec<GameEvent>>,
) -> Performance {
    perform_observed(
        state,
        repetition,
        start,
        until,
        record,
        Schedule::Measured,
        None,
    )
}

/// CR 733.1b: [`perform`] on `schedule`, showing `observe` every frame the performance
/// materializes and no other; while `observe` reads only the count, a certified rest is counted as
/// a holder-view performance's nobody observes is.
pub(crate) fn perform_observed<'p>(
    state: &mut GameState,
    repetition: &'p Repetition<'_>,
    start: u32,
    until: Until,
    record: Option<&'p mut Vec<GameEvent>>,
    schedule: Schedule,
    observe: Option<Observer<'p>>,
) -> Performance {
    // CR 733.2a: a target pin is the only declared choice that reads the repetition index.
    let boundaries = match repetition.declared {
        Some(template)
            if template
                .decisions
                .iter()
                .any(|decision| matches!(decision, PinnedDecision::Targets { .. })) =>
        {
            AnnouncedLead::change_points([template])
        }
        Some(_) | None => Some(BTreeSet::new()),
    };
    let near_boundary = |next: u32| {
        boundaries
            .as_ref()
            .is_none_or(|set| set.contains(&(next + 1)) || set.contains(&(next + 2)))
    };
    let left = |count: &Count| {
        until
            .allows(start, &count.departures)
            .saturating_sub(count.repetitions() - start)
    };
    let mut run = Performing {
        repetition,
        count: Count::new(
            start,
            repetition.charge.map(|(seat, charged)| Charge {
                seat,
                charged,
                rate: (0, 0),
            }),
        ),
        last: CycleEnd::CameRound,
        last_events: Vec::new(),
        charges: [0, 0],
        record,
        observe,
        reads: Reads::Frames,
        started: None,
        // CR 500.7 + CR 500.8: a period that crosses into a later combat or turn is performed.
        may_batch: match (repetition.reach(), schedule) {
            (PeriodReach::InStep, Schedule::Measured) => true,
            (PeriodReach::Combat | PeriodReach::ExtraTurn, _) | (_, Schedule::EveryRepetition) => {
                false
            }
        },
        revealed: false,
    };
    let mut batching = run.may_batch;
    // CR 733.1b: where a loop two windows refused is measured again, because what refused them, such
    // as mana the loop does not make again, may be used up by then.
    let mut measures_again: Option<u32> = None;
    // Where the last window opened, when it certified nothing and the next one measures on.
    let mut refused_from = None;
    let mut differences = 0;
    // CR 733.1b: what a holder-view performance that keeps its last start and holds work counts, it
    // reaches and checks while the work lasts.
    let holder_view = repetition.frame == Frame::HolderView && run.observe.is_none();
    let judges = holder_view && repetition.starts == Starts::KeepLast && WORK.get().is_some();
    if judges {
        checked_to(start);
    }
    let mut stands_at = None;
    let boards = std::cell::RefCell::new(Vec::new());
    let hold = |board: &GameState, at: u32| {
        if judges {
            let boards = &mut *boards.borrow_mut();
            if matches!(boards.last(), Some((last, _)) if *last < CHECKED_AT_LEAST) {
                boards.pop();
            }
            boards.push((at, board.clone()));
            checked_to(at);
        }
    };
    // CR 733.2a: the random loop's measured repetitions, grouped by their draws, across segments.
    let mut groups = Groups::default();
    let mut last: Option<Predecessor> = None;
    'segments: loop {
        let to_go = left(&run.count);
        if to_go == 0 {
            break;
        }
        // CR 104.3: a loop performing every repetition of the full count is asked about at doubling
        // distances too, and what the work does not reach is counted while no player nears a loss.
        // One of extra turns plays on to its end.
        let at = run.count.repetitions();
        let window = refused_from.take();
        if judges
            && (!batching || window.is_some())
            && at >= CHECKED_AT_LEAST
            && at + to_go >= MAX_SHORTCUT_CYCLES
            && repetition.reach() != PeriodReach::ExtraTurn
            && run.started.as_ref().is_some_and(|last| {
                let moved = crate::analysis::resource::ResourceVector::period(&last.state, state);
                crate::game::engine::has_no_loss_axis(&moved)
            })
        {
            if window.unwrap_or(at - 1).ilog2() < at.ilog2() {
                hold(state, at);
            }
            checked_to(at);
            if work_spent() {
                stands_at = Some(at);
                run.count.pass(to_go);
                break;
            }
        }
        if measures_again.take_if(|again| at >= *again).is_some() {
            batching = true;
        }
        if !batching
            || to_go <= 2
            || near_boundary(run.count.repetitions())
            || performs_every_repetition()
        {
            let revealed_before = run.revealed;
            if !run.one_after(state, &mut last) {
                break;
            }
            // CR 733.1b + CR 401.2: once a repetition shows its holder nothing after one that
            // did, the repetitions are again determined without performing them.
            if !batching && run.may_batch && revealed_before && !run.revealed {
                (batching, measures_again) = (true, None);
            }
            continue;
        }
        let delta = match groups.resume(state, repetition.orders_applied(), last.as_ref()) {
            GroupAnswer::Certified(delta) => delta,
            // CR 733.1b: a group whose second member does not certify ends batching.
            GroupAnswer::Refused => {
                batching = false;
                continue;
            }
            GroupAnswer::Learning => {
                let mut s0 = state.clone();
                let (more, first_read) = record_extremum_reads(|| run.one_after(state, &mut last));
                if !more {
                    break;
                }
                let mut s1 = state.clone();
                let mut orders = repetition.orders_applied();
                let (more, second_read) = record_extremum_reads(|| run.one_after(state, &mut last));
                if !more {
                    break;
                }
                // CR 608.2h: an extremum a measured repetition evaluated was answered once there,
                // and advancing would hold that answer while its candidates move, so the window's
                // delta is kept with that read unstated.
                let mut reads = [first_read, second_read];
                let mut slid = false;
                loop {
                    // CR 603.3b: each repetition's new trigger source puts its simultaneous
                    // triggers on the stack in its controller's chosen order, so the run's order
                    // memory grows by one; any other growth is no part of a certified state.
                    let grown = repetition.orders_applied() - orders;
                    if grown > 1 || (grown == 1 && draws_between(&s0, state)) {
                        batching = false;
                        continue 'segments;
                    }
                    let mut learning = false;
                    let read = reads.contains(&true);
                    let draws = draws_between(&s0, state);
                    if !(read && draws) {
                        let answer = if draws {
                            groups.measure([&s0, &s1, state], orders, run.count.repetitions() - 2)
                        } else {
                            certify(
                                [&s0, &s1, state],
                                |frame| repetition.normalize(frame),
                                repetition.holder(),
                            )
                            .and_then(|delta| match read {
                                true => delta.past_an_extremum(),
                                false => Some(delta),
                            })
                            .map_or(GroupAnswer::Refused, GroupAnswer::Certified)
                        };
                        match answer {
                            // CR 733.2a: a multiplying law counts a period only over its offer's own
                            // pair, so one met here is applied only where the count left is within
                            // the object ceiling's count from the pair's first repetition.
                            GroupAnswer::Certified(delta)
                                if delta.object_law().is_none_or(|law| {
                                    let (first, growth) = delta.budget();
                                    left(&run.count)
                                        <= repetition_budget(state, first, growth, Some(law))
                                }) =>
                            {
                                break delta
                            }
                            GroupAnswer::Learning => learning = true,
                            GroupAnswer::Certified(_) | GroupAnswer::Refused => {}
                        }
                    }
                    if grown != 0 {
                        batching = false;
                        continue 'segments;
                    }
                    if let Some(MeasuredRepetition::First | MeasuredRepetition::Second) =
                        two_frame([&s0, &s1, state])
                            .or_else(|| survival_crossing([&s0, &s1, state]))
                    {
                        refused_from = Some(at);
                        continue 'segments;
                    }
                    // CR 733.1b: a refused window may open on a lead-in the loop did not mint, so
                    // the segment slides once to the window one repetition later, where one more
                    // repetition, a stretch and the performed last one still fit before the count
                    // and any boundary. Past that it is measured again only once the count has
                    // doubled, so a loop never certified has few windows measured. A window still
                    // learning its groups slides on, each slide feeding one more member.
                    if (slid && !learning)
                        || left(&run.count) < 3
                        || near_boundary(run.count.repetitions() - 1)
                    {
                        batching = false;
                        refused_from = Some(at);
                        // CR 401.2: a loop that shows its holder cards is measured again by the
                        // first repetition that shows none.
                        measures_again =
                            (!run.revealed).then(|| run.count.repetitions() * 2 - start);
                        continue 'segments;
                    }
                    slid = true;
                    s0 = std::mem::replace(&mut s1, state.clone());
                    orders = repetition.orders_applied();
                    let (more, read) = record_extremum_reads(|| run.one_after(state, &mut last));
                    if !more {
                        break 'segments;
                    }
                    reads = [reads[1], read];
                }
            }
        };
        run.measure_rate();
        let (first, growth) = delta.budget();
        let next = run.count.repetitions();
        let to_boundary = boundaries.as_ref().map_or(0, |set| {
            set.range(next..)
                .next()
                .map_or(u32::MAX, |boundary| boundary - next)
        });
        // CR 733.1b: a holder-view performance nobody observes reads only its count and its ending,
        // so the repetitions left, when no crossing, departure or boundary lies in them and they
        // fit the budget, are counted without performing them; so are they for a consumer reading
        // only the count.
        let rest = left(&run.count);
        let clear = (holder_view || run.reads == Reads::Count)
            && to_boundary >= rest
            && rest <= repetition_budget(state, first, growth, delta.object_law())
            && stated_breakpoint(&delta, state, rest).is_none();
        let counts_rest = if judges {
            work_spent() && clear
        } else {
            clear && !delta.reads_unstated()
        };
        if counts_rest {
            stands_at = Some(run.count_rest(rest, &delta));
            break;
        }
        let horizon = left(&run.count)
            .saturating_sub(1)
            .min(to_boundary)
            .min(repetition_budget(state, first, growth, None))
            .min(run.count.charge.map_or(MAX_SHORTCUT_CYCLES, |charge| {
                charged_horizon(state, &charge, first, growth)
            }));
        let start = run.observe.is_some().then(|| state.clone());
        let orders = repetition.orders_applied();
        let play = |board: &GameState, ahead: u32| repetition.played(board, next + ahead);
        let checks = Checks {
            play: &play,
            agreed: &|board, after| {
                let at = next + after;
                hold(board, at);
            },
        };
        let (k, tallies) = match apply_to_breakpoint(&delta, state, horizon, checks) {
            Batched::Applied(k) => (k, delta.leaf() == GrowthLeaf::SelfMultiplying),
            // CR 733.2a: a member that cannot be re-based for any reason but its key or a
            // crossing ends batching once the members before it apply.
            Batched::Ended(k) => {
                batching = false;
                (k, false)
            }
            Batched::Differs(k) => {
                differences += 1;
                batching = differences <= MAX_DIFFERENCES;
                (k, false)
            }
            Batched::Refused => {
                batching = false;
                continue;
            }
        };
        if k >= 1 {
            run.applied(k, &delta, start, orders, state);
        }
        // An occurrence the delta has no template for is measured where it lies.
        if opens_window(&delta, state) {
            continue;
        }
        let _tally = tallies.then(|| TallyingOccurrences::enter(delta.settles()));
        if !run.one_after(state, &mut last) {
            break;
        }
    }
    let Performing {
        count,
        last,
        last_events,
        record,
        started,
        ..
    } = run;
    if let (Some(record), true) = (record, last.performed()) {
        record.extend(last_events.iter().cloned());
    }
    let survival = Survival {
        stands_at: stands_at.unwrap_or(count.repetitions()),
        boards: boards.into_inner(),
    };
    let repetitions = count.repetitions() - start;
    let (departures, libraries) = count.into_record();
    Performance {
        repetitions,
        survival,
        departures,
        libraries,
        last,
        last_events,
        started,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::player::PlayerId;

    #[test]
    fn apply_slice_clears_the_settle_witness() {
        let mut state = GameState::new_two_player(7);
        state.settle_witness = SettleWitness::of(Some(PlayerId(0)));
        assert!(state.settle_witness.names(PlayerId(0)));
        let empty = RepetitionSlice::appended(
            &state.resolved_rules_journal,
            JournalLengths::of(&state.resolved_rules_journal),
        );
        assert_eq!(apply_slice(&mut state, &empty), Ok(()));
        assert!(!state.settle_witness.names(PlayerId(0)));
    }

    /// A take appends one slice per repetition, so a copy of each entry is paid at every one.
    #[test]
    fn an_applied_slice_shares_its_entries_with_the_journal() {
        let mut before = GameState::new_two_player(7);
        let card = crate::game::zones::create_object(
            &mut before,
            crate::types::identifiers::CardId(1),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            crate::types::zones::Zone::Hand,
        );
        let mut after = before.clone();
        crate::game::zones::move_to_zone(
            &mut after,
            card,
            crate::types::zones::Zone::Graveyard,
            &mut Vec::new(),
        );
        let slice = crate::analysis::repetition_delta::slice_between(&before, &after)
            .expect("the journal extends");
        let commands: Vec<_> = slice
            .entries
            .iter()
            .filter(|entry| entry.command.is_some())
            .collect();
        assert!(!commands.is_empty());

        assert_eq!(apply_slice(&mut before, &slice), Ok(()));
        for entry in commands {
            let journal = before.resolved_rules_journal.entries();
            assert!(journal.iter().any(|held| Arc::ptr_eq(held, entry)));
        }
    }

    #[test]
    fn a_resumed_bound_leaves_what_the_whole_bound_leaves() {
        let departed =
            [
                PredictedDeparture::new(3, std::collections::BTreeSet::from([PlayerId(1)]))
                    .expect("a departure"),
            ];
        let rows: [(Until, u32, &[PredictedDeparture], Option<Until>); 6] = [
            (Until::Count(10), 4, &[], Some(Until::Count(6))),
            (Until::Count(4), 4, &[], None),
            (
                Until::PastDepartures(10),
                4,
                &[],
                Some(Until::PastDepartures(6)),
            ),
            (Until::PastDepartures(4), 4, &[], None),
            (
                Until::PastDepartures(3),
                5,
                &departed,
                Some(Until::Count(MAX_SHORTCUT_CYCLES - 5)),
            ),
            (Until::PastDepartures(2), 5, &departed, None),
        ];
        for (until, at, departed, resumed) in rows {
            assert_eq!(until.resumed(at, departed), resumed, "{until:?} at {at}");
        }
    }

    #[test]
    fn a_resumed_bound_allows_what_the_whole_bound_allows_past_its_start() {
        let departure = |repetition| {
            PredictedDeparture::new(repetition, std::collections::BTreeSet::from([PlayerId(1)]))
                .expect("a departure")
        };
        let (before, after) = ([departure(3)], [departure(7)]);
        let rows: [(Until, u32, &[PredictedDeparture], &[PredictedDeparture]); 6] = [
            (Until::Count(10), 4, &[], &after),
            (Until::PastDepartures(10), 4, &[], &[]),
            (Until::PastDepartures(10), 4, &[], &after),
            (Until::PastDepartures(MAX_SHORTCUT_CYCLES + 5), 4, &[], &[]),
            (Until::PastDepartures(3), 5, &before, &[]),
            (Until::PastDepartures(3), 5, &before, &after),
        ];
        for (until, at, before, after) in rows {
            let resumed = until.resumed(at, before).expect("the bound reaches `at`");
            let counted: Vec<_> = before.iter().chain(after).cloned().collect();
            assert_eq!(
                at + resumed.allows(at, after),
                until.allows(0, &counted),
                "{until:?} at {at} with {} departed after",
                after.len()
            );
        }
    }
}
