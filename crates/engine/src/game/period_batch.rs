//! Application of a measured repetition. Each recorded command is re-recorded through its
//! family's journal recorder and applied through its owner's applier; derived characteristics are
//! settled where the performed path settled them. Analysis measures the repetition; this module
//! is the one writer that performs it on a state.

use crate::analysis::repetition_delta::{
    recompute_derived, CertifiedDelta, JournalLengths, Marks, RepetitionSlice,
};
use crate::types::game_state::{GameState, SettleWitness};
use crate::types::mana::ManaUnit;
use crate::types::resolved_commands::{
    ResolvedAttachmentReplayInvariantError, ResolvedCombatMembershipReplayInvariantError,
    ResolvedCommandJournalEntry, ResolvedCommandOrdinal, ResolvedContinuousEffectEdit,
    ResolvedContinuousEffectEditReplayInvariantError,
    ResolvedControllerOverrideReplayInvariantError, ResolvedDelayedTriggerReplayInvariantError,
    ResolvedEntryProvenanceReplayInvariantError, ResolvedFrameTransitionReplayInvariantError,
    ResolvedInformationReplayInvariantError, ResolvedLedgerEditReplayInvariantError,
    ResolvedLibraryShuffleReplayInvariantError, ResolvedManaReplayInvariantError,
    ResolvedObjectCeaseReplayInvariantError, ResolvedObjectCounterReplayInvariantError,
    ResolvedObjectStatusReplayInvariantError, ResolvedObjectTransformReplayInvariantError,
    ResolvedPlayerEditReplayInvariantError, ResolvedPlayerLeaveReplayInvariantError,
    ResolvedRulesCommand, ResolvedRulesJournal, ResolvedRulesJournalError,
    ResolvedStackEntryEditReplayInvariantError, ResolvedStackEntryFinalizeReplayInvariantError,
    ResolvedStackPushReplayInvariantError, ResolvedStackRemovalReplayInvariantError,
    ResolvedTokenCreationReplayInvariantError, ResolvedTriggerCollectionReplayInvariantError,
    ResolvedUncommittedTriggerRemovalReplayInvariantError, ResolvedZoneChangeReplayInvariantError,
    RulesExecutionNodeKind,
};

use super::layers;

/// One recorded command its owner's applier refused, by command kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandRefusal {
    ManaInsert(ResolvedManaReplayInvariantError),
    ManaSpend(ResolvedManaReplayInvariantError),
    PlayerEdit(ResolvedPlayerEditReplayInvariantError),
    ObjectStatus(ResolvedObjectStatusReplayInvariantError),
    ObjectCounter(ResolvedObjectCounterReplayInvariantError),
    ObjectTransform(ResolvedObjectTransformReplayInvariantError),
    Attachment(ResolvedAttachmentReplayInvariantError),
    DelayedTriggerInstall(ResolvedDelayedTriggerReplayInvariantError),
    ContinuousEffect(ResolvedContinuousEffectEditReplayInvariantError),
    CombatMembership(ResolvedCombatMembershipReplayInvariantError),
    ControllerOverride(ResolvedControllerOverrideReplayInvariantError),
    EntryProvenance(ResolvedEntryProvenanceReplayInvariantError),
    ObjectCease(ResolvedObjectCeaseReplayInvariantError),
    PlayerLeave(ResolvedPlayerLeaveReplayInvariantError),
    TokenCreation(ResolvedTokenCreationReplayInvariantError),
    Information(ResolvedInformationReplayInvariantError),
    LedgerEdit(ResolvedLedgerEditReplayInvariantError),
    LibraryShuffle(ResolvedLibraryShuffleReplayInvariantError),
    ZoneChange(ResolvedZoneChangeReplayInvariantError),
    FrameTransition(ResolvedFrameTransitionReplayInvariantError),
    TriggerCollection(ResolvedTriggerCollectionReplayInvariantError),
    StackPush(ResolvedStackPushReplayInvariantError),
    StackEntryFinalize(ResolvedStackEntryFinalizeReplayInvariantError),
    UncommittedTriggerRemoval(ResolvedUncommittedTriggerRemovalReplayInvariantError),
    StackRemoval(ResolvedStackRemovalReplayInvariantError),
    StackEntryEdit(ResolvedStackEntryEditReplayInvariantError),
}

/// Why a slice did not apply. After any refusal the state is partly written and is discarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchRefusal {
    /// The state is not the frame the certified delta applies from.
    StaleFrame,
    /// The journal appends the application made differ from the slice it applied.
    Rerecorded,
    /// The owner's library no longer holds a card at a position the repetition moves a card from.
    LibraryPosition,
    /// An advanced operand or mark leaves its type's range, or the advanced slice no longer has
    /// the measured operand shape.
    Unrepresentable,
    /// A produced-mana record no `ManaInsert` in the slice owns: its pool write is unjournaled.
    UnownedProducedRecord,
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
        C::ObjectStatus(command) => {
            object_state::apply_resolved_object_edit(state, command).map_err(R::ObjectStatus)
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
        C::EntryProvenance(command) => {
            zones::apply_resolved_entry_provenance(state, command).map_err(R::EntryProvenance)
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
        C::ZoneChange(command) => {
            zones::apply_resolved_zone_change(state, command).map_err(R::ZoneChange)
        }
        C::FrameTransition(command) => state
            .apply_resolved_frame_transition(command.as_ref())
            .map_err(R::FrameTransition),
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
    }
}

/// Records `command` through its family's recorder, as its performed writer did.
fn rerecord(
    journal: &mut ResolvedRulesJournal,
    command: &ResolvedRulesCommand,
) -> Result<(), ResolvedRulesJournalError> {
    use ResolvedRulesCommand as C;
    match command {
        C::ManaInsert(command) => journal.record_mana_insert(command.clone()).map(drop),
        C::ManaSpend(command) => {
            let units: Vec<ManaUnit> = command
                .units
                .iter()
                .map(|spent| spent.unit.clone())
                .collect();
            journal
                .record_mana_spend(command.payer, command.recipient.clone(), &units)
                .map(drop)
        }
        C::PlayerEdit(command) => journal.record_player_edit(command.clone()).map(drop),
        C::ObjectStatus(command) => journal.record_object_status(command.clone()).map(drop),
        C::ObjectCounter(command) => journal.record_object_counter(command.clone()).map(drop),
        C::ObjectTransform(command) => journal.record_object_transform(command.clone()).map(drop),
        C::Attachment(command) => journal.record_attachment(command.clone()).map(drop),
        C::DelayedTriggerInstall(command) => journal
            .record_delayed_trigger_install(command.as_ref().clone())
            .map(drop),
        C::ContinuousEffect(edit) => match edit.as_ref() {
            ResolvedContinuousEffectEdit::Install(command) => journal
                .record_continuous_effect_install(command.clone())
                .map(drop),
            ResolvedContinuousEffectEdit::Retire(command) => journal
                .record_continuous_effect_retirement(command.clone())
                .map(drop),
        },
        C::CombatMembership(command) => journal.record_combat_membership(command.clone()).map(drop),
        C::ControllerOverride(command) => journal
            .record_controller_override(command.clone())
            .map(drop),
        C::EntryProvenance(command) => journal.record_entry_provenance(command.clone()).map(drop),
        C::ObjectCease(command) => journal.record_object_cease(command.clone()).map(drop),
        C::PlayerLeave(command) => journal.record_player_leave(command.clone()).map(drop),
        C::TokenCreation(command) => journal
            .record_token_creation(command.as_ref().clone())
            .map(drop),
        C::Information(command) => journal.record_information(command.clone()).map(drop),
        C::LedgerEdit(command) => journal.record_ledger_edit(command.clone()).map(drop),
        C::LibraryShuffle(command) => journal.record_library_shuffle(command.clone()).map(drop),
        C::ZoneChange(command) => journal
            .record_zone_change(command.as_ref().clone())
            .map(drop),
        C::FrameTransition(command) => journal
            .record_frame_transition(command.as_ref().clone())
            .map(drop),
        C::TriggerCollection(command) => {
            journal.record_trigger_collection(command.clone()).map(drop)
        }
        C::StackPush(command) => journal
            .record_stack_push(command.as_ref().clone())
            .map(drop),
        C::StackEntryFinalize(command) => journal
            .record_stack_entry_finalize(command.as_ref().clone())
            .map(drop),
        C::UncommittedTriggerRemoval(command) => journal
            .record_uncommitted_trigger_removal(command.as_ref().clone())
            .map(drop),
        C::StackRemoval(command) => journal
            .record_stack_removal(command.as_ref().clone())
            .map(drop),
        C::StackEntryEdit(command) => journal
            .record_stack_entry_edit(command.as_ref().clone())
            .map(drop),
    }
}

/// Reopens the node a command-less entry opened, with the slice node's recorded metadata.
fn reopen(
    journal: &mut ResolvedRulesJournal,
    slice: &RepetitionSlice,
    entry: &ResolvedCommandJournalEntry,
) -> Result<(), BatchRefusal> {
    let node = slice
        .nodes
        .iter()
        .find(|node| node.identity == entry.node)
        .ok_or(BatchRefusal::Rerecorded)?;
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

/// CR 613.1: a full settle at each recorded settle point the application has reached.
fn settle_through(
    state: &mut GameState,
    settles: &mut std::iter::Peekable<impl Iterator<Item = ResolvedCommandOrdinal>>,
    reached: Option<ResolvedCommandOrdinal>,
) {
    while settles
        .next_if(|point| reached.is_none_or(|reached| *point <= reached))
        .is_some()
    {
        layers::mark_layers_full(state);
        layers::flush_layers(state);
    }
}

/// Performs `slice` on `state`: each entry re-recorded and applied in order, layers settled at
/// its settle points. The appends must equal the slice.
pub fn apply_slice(state: &mut GameState, slice: &RepetitionSlice) -> Result<(), BatchRefusal> {
    apply_slice_observing(state, slice, |_| {})
}

/// [`apply_slice`], handing `observe` the state after each applied entry.
pub(crate) fn apply_slice_observing(
    state: &mut GameState,
    slice: &RepetitionSlice,
    mut observe: impl FnMut(&GameState),
) -> Result<(), BatchRefusal> {
    // CR 117.5: an applied slice changes the board the last witnessed settle vouched for.
    state.settle_witness = SettleWitness::default();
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
    for entry in &slice.entries {
        settle_through(state, &mut settles, Some(entry.ordinal));
        match &entry.command {
            Some(command) => {
                rerecord(&mut state.resolved_rules_journal, command)
                    .map_err(BatchRefusal::Journal)?;
                apply_command(state, command).map_err(|refusal| BatchRefusal::Command {
                    ordinal: entry.ordinal,
                    refusal,
                })?;
            }
            None => reopen(&mut state.resolved_rules_journal, slice, entry)?,
        }
        observe(state);
    }
    settle_through(state, &mut settles, None);
    if RepetitionSlice::appended(&state.resolved_rules_journal, start) == *slice {
        Ok(())
    } else {
        Err(BatchRefusal::Rerecorded)
    }
}

/// CR 732.2a: reaches the end of the `k` repetitions after those `delta` was certified over by
/// applying their advanced journal slices, from the frame its last measured repetition ended at.
pub fn apply(state: &mut GameState, delta: &CertifiedDelta, k: u32) -> Result<(), BatchRefusal> {
    if !delta.starts_at(state) {
        return Err(BatchRefusal::StaleFrame);
    }
    let mut advancing = delta.advancing();
    for _ in 0..k {
        let marks = Marks::of(state);
        let slice = advancing.advance(state)?;
        apply_slice(state, &slice)?;
        marks
            .restore_advanced(advancing.strides(), state)
            .ok_or(BatchRefusal::Unrepresentable)?;
    }
    recompute_derived(state);
    Ok(())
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
}
