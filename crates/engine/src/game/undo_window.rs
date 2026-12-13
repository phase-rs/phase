//! The local Undo's window: which applied actions a player may step back.
//!
//! Local Undo is a product feature that restores one checkpoint at a time.
//! A mana ability, announcement choice, or same-player resolution answer
//! can remain undoable while the window is open. Turn, priority, decision,
//! stack, information, randomness, and player-leave boundaries belong to that
//! product policy, including disclosures from private looks.
//! CR 733.1 governs the separate procedure for reversing an illegal action
//! or an action that cannot be completed legally.
//!
//! The engine keeps that boundary as a monotone counter,
//! [`GameState::undo_window`]. Every applied action that crosses a boundary
//! closes the window ([`close_window_if_crossed`]); a pre-action checkpoint is
//! eligible for Undo only while its window is still the installed game's
//! (`LocalCheckpointBoundary::undo_window`). A run of reversible actions keeps
//! one window, so consecutive Undos step back through it one checkpoint at a
//! time, and stop at the action that closed the window before it.

use crate::types::game_state::{
    GameState, LocalCheckpointBoundary, PendingCastOwner, StackEntryKind,
};
use crate::types::identifiers::ObjectId;
use crate::types::resolved_commands::{
    ResolvedInformationAudience, ResolvedInformationEdit, ResolvedInformationLifetime,
    ResolvedRulesCommand,
};
use crate::types::zones::Zone;

/// Why an applied action closed the Undo window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoBoundary {
    /// CR 500.1: a new turn, phase or step began.
    TurnStructure,
    /// CR 117.3d: a player passed priority.
    PriorityPassed,
    /// The decision moved to another player, or the game has no decision left
    /// to make (CR 104.1: it ended).
    DecisionHandedOff,
    /// CR 601.2i + CR 602.2b + CR 603.3 + CR 608.1: an object was committed to
    /// the stack, or left it. A spell still being announced (CR 601.2a) is not
    /// committed: backing out of it removes it again (CR 733.1).
    StackCommitted,
    /// The journal check guards qualifying moves or reveals in hidden zones
    /// (CR 400.2) and library shuffles. A prompt such as scry can disclose
    /// private card identities without a matching journal entry.
    HiddenInformation,
    /// CR 705.1 + CR 706.1 + CR 701.24a: a random outcome (a coin flip, a die
    /// roll, a shuffle or a random choice) was decided.
    RandomOutcome,
    /// CR 104.3a + CR 800.4a: a player left the game.
    PlayerLeft,
}

/// The boundary, if any, that an applied action crossed between `before` (the
/// state it was applied to) and `after` (the state it left). `journal_start` is
/// the length of `after.resolved_rules_journal` when the action began.
pub fn crossed_boundary(
    before: &GameState,
    after: &GameState,
    journal_start: usize,
) -> Option<UndoBoundary> {
    if before.turn_number != after.turn_number || before.phase != after.phase {
        return Some(UndoBoundary::TurnStructure);
    }
    // CR 117.4: A completed priority round (all players passed) is an irreversible
    // boundary, even if the round-clearing pass leaves identical endpoints
    // (empty priority_passes, same acting player). Track this via a monotonic
    // counter incremented on each round completion.
    if before.priority_rounds_completed != after.priority_rounds_completed {
        return Some(UndoBoundary::PriorityPassed);
    }
    if !after.priority_passes.is_subset(&before.priority_passes) {
        return Some(UndoBoundary::PriorityPassed);
    }
    if before
        .players
        .iter()
        .zip(&after.players)
        .any(|(was, is)| is.is_eliminated && !was.is_eliminated)
    {
        return Some(UndoBoundary::PlayerLeft);
    }
    if before.waiting_for.acting_players() != after.waiting_for.acting_players() {
        return Some(UndoBoundary::DecisionHandedOff);
    }
    if !committed_stack(before).eq(committed_stack(after)) {
        return Some(UndoBoundary::StackCommitted);
    }
    // CR 603.3d: A triggered ability pushed with provisional targets (empty)
    // and later finalized with chosen targets constitutes a stack commitment.
    // The entry ID stays the same, so `committed_stack` doesn't detect it.
    // Check for StackEntryFinalize journal entries that finalize a TriggeredAbility.
    if after
        .resolved_rules_journal
        .entries_since(journal_start)
        .iter()
        .filter_map(|entry| entry.command.as_ref())
        .any(|command| {
            matches!(
                command,
                ResolvedRulesCommand::StackEntryFinalize(cmd)
                    if matches!(cmd.resulting_kind.as_ref(), StackEntryKind::TriggeredAbility { .. })
            )
        })
    {
        return Some(UndoBoundary::StackCommitted);
    }
    if after
        .resolved_rules_journal
        .entries_since(journal_start)
        .iter()
        .filter_map(|entry| entry.command.as_ref())
        .any(|command| is_reversal_barrier(after, command, HiddenZoneScope::HiddenZones))
    {
        return Some(UndoBoundary::HiddenInformation);
    }
    // CR 701.20e: A private "look at" (scry, surveil, dig, search, arrange)
    // discloses library cards to one player and creates an Undo boundary.
    if after
        .resolved_rules_journal
        .entries_since(journal_start)
        .iter()
        .filter_map(|entry| entry.command.as_ref())
        .any(|command| matches!(command, ResolvedRulesCommand::PrivateLook(_)))
    {
        return Some(UndoBoundary::HiddenInformation);
    }
    if before.rng.get_word_pos() != after.rng.get_word_pos() {
        return Some(UndoBoundary::RandomOutcome);
    }
    None
}

/// Close the Undo window when the action that turned `before` into `state`
/// crossed an irreversible boundary. Runs once per applied action boundary.
pub(crate) fn close_window_if_crossed(
    state: &mut GameState,
    before: &GameState,
    journal_start: usize,
) {
    if crossed_boundary(before, state, journal_start).is_some() {
        state.undo_window = state.undo_window.wrapping_add(1);
    }
}

/// Why Undo refuses to put a checkpoint back over the installed game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoCheckpointRefusal {
    /// The checkpoint is not a playable state of the installed game.
    OutsideGame,
    /// An irreversible boundary lies between the checkpoint and the game.
    WindowClosed,
}

/// Which kind of local rewind the client is requesting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalRewind {
    Step,
    TurnStart,
}

/// Whether Undo may restore a checkpoint (`checkpoint`) over the installed
/// game (`installed`): it is a playable state of the same game, taken in the
/// game's live Undo window. The game having ended is `takeback::admit_rewind`'s
/// to refuse.
pub fn admit_undo_checkpoint(
    installed: &LocalCheckpointBoundary,
    checkpoint: &LocalCheckpointBoundary,
) -> Result<(), UndoCheckpointRefusal> {
    admit_same_game(installed, checkpoint)?;
    if checkpoint.undo_window != installed.undo_window {
        return Err(UndoCheckpointRefusal::WindowClosed);
    }
    Ok(())
}

/// Whether the debug panel may restore a turn-start checkpoint: a playable
/// state of the same game, across any number of closed Undo windows. This is
/// a deliberate developer rewind, not the product Undo step, so it is the
/// one admission that does not consult the window.
pub fn admit_turn_checkpoint(
    installed: &LocalCheckpointBoundary,
    checkpoint: &LocalCheckpointBoundary,
) -> Result<(), UndoCheckpointRefusal> {
    admit_same_game(installed, checkpoint)
}

fn admit_same_game(
    installed: &LocalCheckpointBoundary,
    checkpoint: &LocalCheckpointBoundary,
) -> Result<(), UndoCheckpointRefusal> {
    if !checkpoint.playable || checkpoint.game_number != installed.game_number {
        return Err(UndoCheckpointRefusal::OutsideGame);
    }
    Ok(())
}

/// CR 601.2a + CR 601.2i: the stack's committed objects, bottom to top. A spell
/// whose casting is still being proposed is on the stack (CR 601.2a) but is not
/// yet cast, and backing out of the proposal takes it off again (CR 733.1); an
/// activated ability is put on the stack only once its activation completes.
fn committed_stack(state: &GameState) -> impl Iterator<Item = ObjectId> + '_ {
    let announced = PendingCastOwner::ALL
        .into_iter()
        .filter_map(|owner| state.pending_cast_at(owner))
        .find(|pending| pending.activation_ability_index.is_none())
        .map(|pending| pending.object_id);
    state
        .stack
        .iter()
        .map(|entry| entry.id)
        .filter(move |id| Some(*id) != announced)
}

/// The hidden zones a reversal barrier guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HiddenZoneScope {
    /// CR 733.1: the library alone — the actions an illegal play's reversal
    /// may not undo.
    Library,
    /// CR 400.2: both hidden zones, library and hand. Undo also stops at a card
    /// leaving a hand for a zone other than the stack (a land played, a card
    /// discarded) or a card in a hand being revealed: it tells a player
    /// something a step back cannot take away. Casting a spell from a hand moves
    /// it to the stack (CR 601.2a), which backing out of the cast reverses.
    HiddenZones,
}

impl HiddenZoneScope {
    fn covers(self, zone: Zone) -> bool {
        match self {
            Self::Library => zone == Zone::Library,
            Self::HiddenZones => matches!(zone, Zone::Library | Zone::Hand),
        }
    }
}

/// A journal command that bars reversal in the selected scope. The library
/// scope covers the library exceptions in CR 733.1. Local Undo's wider scope
/// also guards hand disclosures as product policy. `state` is the state
/// after the command.
pub(crate) fn is_reversal_barrier(
    state: &GameState,
    command: &ResolvedRulesCommand,
    scope: HiddenZoneScope,
) -> bool {
    match command {
        ResolvedRulesCommand::LibraryShuffle(_) => true,
        ResolvedRulesCommand::ZoneChange(change) => {
            change.to == Zone::Library || (scope.covers(change.from) && change.to != Zone::Stack)
        }
        ResolvedRulesCommand::Information(info) => {
            info.edit == ResolvedInformationEdit::Reveal
                && (info.occurrences.iter().any(|occurrence| {
                    state
                        .objects
                        .get(&occurrence.object_id)
                        .is_some_and(|object| scope.covers(object.zone))
                })
                // CR 708.9: A face-down permanent leaving the battlefield is
                // revealed to all players as it moves, so by the time this
                // scan runs the object sits in its destination zone. A
                // journaled public Reveal is by construction a *new*
                // disclosure (`resolve_and_apply_information` journals only
                // inactive-to-active transitions), so for local Undo it is a
                // barrier regardless of destination. It is NOT a library
                // barrier: CR 733.1's cast-reversal exception covers only
                // cards from a library, and a battlefield/stack departure
                // must not block cancelling the cast it paid for.
                || (scope == HiddenZoneScope::HiddenZones
                    && info.audience == ResolvedInformationAudience::Public
                    && info.lifetime == ResolvedInformationLifetime::UntilZoneChange))
        }
        // CR 733.1: a private look at library cards during an announcement
        // bars cast reversal in the library scope; local Undo already
        // treats every private look as its own boundary.
        ResolvedRulesCommand::PrivateLook(look) => {
            scope == HiddenZoneScope::Library
                && look.card_ids.iter().any(|object_id| {
                    state
                        .objects
                        .get(object_id)
                        .is_some_and(|object| object.zone == Zone::Library)
                })
        }
        ResolvedRulesCommand::ManaInsert(_)
        | ResolvedRulesCommand::ManaSpend(_)
        | ResolvedRulesCommand::PlayerEdit(_)
        | ResolvedRulesCommand::ObjectStatus(_)
        | ResolvedRulesCommand::ObjectCounter(_)
        | ResolvedRulesCommand::ObjectTransform(_)
        | ResolvedRulesCommand::Attachment(_)
        | ResolvedRulesCommand::DelayedTriggerInstall(_)
        | ResolvedRulesCommand::ContinuousEffect(_)
        | ResolvedRulesCommand::CombatMembership(_)
        | ResolvedRulesCommand::ControllerOverride(_)
        | ResolvedRulesCommand::EntryProvenance(_)
        | ResolvedRulesCommand::ObjectCease(_)
        | ResolvedRulesCommand::PlayerLeave(_)
        | ResolvedRulesCommand::TokenCreation(_)
        | ResolvedRulesCommand::LedgerEdit(_)
        | ResolvedRulesCommand::FrameTransition(_)
        | ResolvedRulesCommand::TriggerCollection(_)
        | ResolvedRulesCommand::StackPush(_)
        | ResolvedRulesCommand::StackEntryFinalize(_)
        | ResolvedRulesCommand::UncommittedTriggerRemoval(_)
        | ResolvedRulesCommand::StackRemoval(_) => false,
    }
}

/// Whether an action counts as an Undo step (reversible action) rather than a
/// pure bookkeeping mutation such as rearranging one's hand.
pub fn is_undo_step(action: &crate::types::actions::GameAction) -> bool {
    !matches!(
        action,
        crate::types::actions::GameAction::ReorderHand { .. }
    )
}

/// Preserve the hand arrangement made after a stepped-back action when restoring
/// a checkpoint.
pub fn keep_hand_arrangements(checkpoint: &mut GameState, installed: &GameState) {
    for (cp, inst) in checkpoint.players.iter_mut().zip(&installed.players) {
        cp.hand = inst.hand.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::game_object::GameObject;
    use crate::types::format::FormatConfig;
    use crate::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef};
    use crate::types::resolved_commands::{ResolvedInformationCommand, ResolvedRulesJournal};

    /// CR 708.9 + CR 733.1: a face-down permanent revealed as it leaves for
    /// the graveyard closes local Undo (HiddenZones) but is not a library
    /// barrier for cast reversal. A public reveal whose object is still in
    /// the library bars both.
    #[test]
    fn face_down_departure_reveal_bars_local_undo_but_not_library_reversal() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 7);
        let mut journal = ResolvedRulesJournal::default();
        let cause = journal.begin_proposal().unwrap();
        for (id, zone) in [
            (ObjectId(9), Zone::Graveyard),
            (ObjectId(10), Zone::Library),
        ] {
            let object =
                GameObject::new(id, CardId(1), state.players[0].id, "Mountain".into(), zone);
            state.objects.insert(id, object);
        }
        let departure = ResolvedRulesCommand::Information(ResolvedInformationCommand {
            occurrences: vec![ObjectIncarnationRef::of(ObjectId(9), 0)],
            audience: ResolvedInformationAudience::Public,
            lifetime: ResolvedInformationLifetime::UntilZoneChange,
            edit: ResolvedInformationEdit::Reveal,
            cause,
        });
        assert!(is_reversal_barrier(
            &state,
            &departure,
            HiddenZoneScope::HiddenZones
        ));
        assert!(!is_reversal_barrier(
            &state,
            &departure,
            HiddenZoneScope::Library
        ));

        let library_reveal = ResolvedRulesCommand::Information(ResolvedInformationCommand {
            occurrences: vec![ObjectIncarnationRef::of(ObjectId(10), 0)],
            audience: ResolvedInformationAudience::Public,
            lifetime: ResolvedInformationLifetime::UntilZoneChange,
            edit: ResolvedInformationEdit::Reveal,
            cause,
        });
        assert!(is_reversal_barrier(
            &state,
            &library_reveal,
            HiddenZoneScope::Library
        ));
        assert!(is_reversal_barrier(
            &state,
            &library_reveal,
            HiddenZoneScope::HiddenZones
        ));
    }
}
