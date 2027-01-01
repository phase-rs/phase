//! The local Undo's window: which applied actions a player may step back.
//!
//! Local Undo is a product feature that restores one checkpoint at a time.
//! A mana ability, announcement choice, or same-player resolution answer
//! can remain undoable while the window is open. Turn, priority, decision,
//! stack, information, randomness, and player-leave boundaries belong to that
//! product policy, including disclosures from private looks.
//! CR 734.1 governs the separate procedure for reversing an illegal action
//! or an action that cannot be completed legally.
//!
//! The engine keeps that boundary as a monotone counter,
//! [`GameState::undo_window`]. Every applied action that crosses a boundary
//! closes the window ([`close_window_if_crossed`]); a pre-action checkpoint is
//! eligible for Undo only while its window is still the installed game's
//! (`LocalCheckpointBoundary::undo_window`). A run of reversible actions keeps
//! one window, so consecutive Undos step back through it one checkpoint at a
//! time, and stop at the action that closed the window before it.

use super::visibility::IdentityProjection;
use crate::types::actions::GameAction;
use crate::types::game_state::{GameState, LocalCheckpointBoundary, PendingCastOwner};
use crate::types::identifiers::ObjectId;
use crate::types::resolved_commands::{ResolvedInformationEdit, ResolvedRulesCommand};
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
    /// CR 601.2i + CR 602.2b + CR 603.3d + CR 608.1: an object was committed to
    /// the stack, or left it. A spell still being announced (CR 601.2a) is not
    /// committed: backing out of it removes it again (CR 734.1). Nor is a
    /// triggered ability whose modes, targets or division are still being
    /// chosen (CR 603.3d): its placement completes with the last choice.
    StackCommitted,
    /// CR 400.2 + CR 701.20e: a card left a hidden zone (other than for the
    /// stack), a card in one was revealed, a library was shuffled, or a player
    /// looked at cards privately (`GameState::record_private_look`).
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
    // CR 117.3d + CR 117.4: every pass is witnessed, so a pass that completes a
    // round is seen even when the round's settlement hands the same player
    // priority again in the same step with no pass recorded.
    if before.priority_passes_recorded != after.priority_passes_recorded {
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
    if after
        .resolved_rules_journal
        .entries_since(journal_start)
        .iter()
        .filter_map(|entry| entry.command.as_ref())
        .any(|command| is_reversal_barrier(after, command, HiddenZoneScope::HiddenZones))
        || visibility_disclosed(before, after)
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

/// CR 601.2a: the spell currently being proposed on the stack (not yet cast).
/// Shared between [`committed_stack`] and [`visibility_disclosed`] so backing
/// out of a spell proposal remains reversible until the cast completes.
fn announced_spell_id(state: &GameState) -> Option<ObjectId> {
    PendingCastOwner::ALL
        .into_iter()
        .filter_map(|owner| state.pending_cast_at(owner))
        .find(|pending| pending.activation_ability_index.is_none())
        .map(|pending| pending.object_id)
}

/// CR 400.2 + CR 406.3 + CR 708.5: True when any seated player can identify an
/// existing object in `after` whose identity was hidden from that player in
/// `before` (`Hidden` or `FaceDownRedacted`), excluding an uncommitted
/// announced spell on the stack (CR 601.2a).
///
/// This state-level invariant closes Undo across the entire class of prompts,
/// static look permissions, control changes, and face-up transitions that
/// unhide an object in `visibility::identity_projection_for_viewer`, while the
/// journal scan catches transient in-action disclosures (CR 708.9 departure to
/// hand, zero-match library searches, and pure peeks).
fn visibility_disclosed(before: &GameState, after: &GameState) -> bool {
    let announced = announced_spell_id(after);
    after.players.iter().any(|player| {
        let before_proj = super::visibility::identity_projection_for_viewer(before, player.id);
        let after_proj = super::visibility::identity_projection_for_viewer(after, player.id);
        before_proj.iter().any(|(&object_id, &before_vis)| {
            matches!(
                before_vis,
                IdentityProjection::Hidden | IdentityProjection::FaceDownRedacted
            ) && Some(object_id) != announced
                && after.objects.contains_key(&object_id)
                && !matches!(
                    after_proj.get(&object_id),
                    Some(IdentityProjection::Hidden | IdentityProjection::FaceDownRedacted)
                )
        })
    })
}

/// CR 601.2a + CR 601.2i + CR 603.3d: the stack's committed objects, bottom to
/// top. A spell whose casting is still being proposed is on the stack
/// (CR 601.2a) but is not yet cast, and backing out of the proposal takes it off
/// again (CR 734.1); an activated ability is put on the stack only once its
/// activation completes. A triggered ability is pushed before its modes,
/// targets and division are chosen (`GameState::pending_trigger_entry`), and is
/// committed when its placement completes and the engine releases that cursor.
fn committed_stack(state: &GameState) -> impl Iterator<Item = ObjectId> + '_ {
    let announced = announced_spell_id(state);
    let under_construction = state.pending_trigger_entry;
    state
        .stack
        .iter()
        .map(|entry| entry.id)
        .filter(move |id| Some(*id) != announced && Some(*id) != under_construction)
}

/// The hidden zones a reversal barrier guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HiddenZoneScope {
    /// CR 734.1: the library alone — the actions an illegal play's reversal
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
/// scope covers the library exceptions in CR 734.1. Local Undo's wider scope
/// also guards hand disclosures as product policy. `state` is the state
/// after the command.
pub(crate) fn is_reversal_barrier(
    state: &GameState,
    command: &ResolvedRulesCommand,
    scope: HiddenZoneScope,
) -> bool {
    match command {
        ResolvedRulesCommand::LibraryShuffle(_) | ResolvedRulesCommand::LibraryArrangement(_) => {
            true
        }
        ResolvedRulesCommand::ZoneChange(change) => {
            change.to == Zone::Library || (scope.covers(change.from) && change.to != Zone::Stack)
        }
        ResolvedRulesCommand::Information(info) => {
            info.edit == ResolvedInformationEdit::Reveal
                && info.occurrences.iter().any(|occurrence| {
                    state
                        .objects
                        .get(&occurrence.object_id)
                        .is_some_and(|object| scope.covers(object.zone))
                })
        }
        // CR 701.20e: looking follows the rules for revealing, shown to one
        // player. Every private look closes local Undo (a prompt answered after
        // it was made with what it showed); CR 734.1 bars a cast reversal only
        // while a looked-at card is still in a library.
        ResolvedRulesCommand::PrivateLook(look) => match scope {
            HiddenZoneScope::HiddenZones => true,
            HiddenZoneScope::Library => look.card_ids.iter().any(|object_id| {
                state
                    .objects
                    .get(object_id)
                    .is_some_and(|object| object.zone == Zone::Library)
            }),
        },
        // CR 708.9 + CR 702.37e + CR 702.168d + CR 701.40b + CR 701.58b + CR 702.106c:
        // a face-down object revealed on turn-up or departure closes local Undo
        // without creating a persistent reveal marker. It is NOT a library
        // barrier: CR 734.1's cast-reversal exception covers only library acts
        // (and a move into a library is caught when it is journaled as a resolved
        // `ZoneChange` command).
        ResolvedRulesCommand::FaceDownDisclosure(_) => {
            matches!(scope, HiddenZoneScope::HiddenZones)
        }
        ResolvedRulesCommand::ManaInsert(_)
        | ResolvedRulesCommand::ManaSpend(_)
        | ResolvedRulesCommand::PlayerEdit(_)
        | ResolvedRulesCommand::ObjectEdit(_)
        | ResolvedRulesCommand::ObjectCounter(_)
        | ResolvedRulesCommand::ObjectTransform(_)
        | ResolvedRulesCommand::Attachment(_)
        | ResolvedRulesCommand::DelayedTriggerInstall(_)
        | ResolvedRulesCommand::ContinuousEffect(_)
        | ResolvedRulesCommand::CombatMembership(_)
        | ResolvedRulesCommand::ControllerOverride(_)
        | ResolvedRulesCommand::ObjectProvenance(_)
        | ResolvedRulesCommand::ObjectCease(_)
        | ResolvedRulesCommand::PlayerLeave(_)
        | ResolvedRulesCommand::TokenCreation(_)
        | ResolvedRulesCommand::CopyCreation(_)
        | ResolvedRulesCommand::LedgerEdit(_)
        | ResolvedRulesCommand::RandomDraw(_)
        | ResolvedRulesCommand::FrameTransition(_)
        | ResolvedRulesCommand::PromptTransition(_)
        | ResolvedRulesCommand::TriggerCollection(_)
        | ResolvedRulesCommand::StackPush(_)
        | ResolvedRulesCommand::StackEntryFinalize(_)
        | ResolvedRulesCommand::UncommittedTriggerRemoval(_)
        | ResolvedRulesCommand::StackRemoval(_)
        | ResolvedRulesCommand::StackEntryEdit(_)
        | ResolvedRulesCommand::ZoneRecord(_)
        | ResolvedRulesCommand::ManaPoolEdit(_) => false,
    }
}

/// Whether the checkpoint taken before `action` is an Undo step. A player's own
/// standing preference (`GameAction::is_actor_scoped_preference`: a stop, a
/// yield, an auto-choice, arranging their hand) changes no game the player
/// would step back through, so it is not a step, and Undo neither stops at it
/// nor takes it back.
pub fn is_undo_step(action: &GameAction) -> bool {
    !action.is_actor_scoped_preference()
}

/// Keep, in the restored `checkpoint`, every standing preference of the
/// installed game. A preference action (`GameAction::is_actor_scoped_preference`)
/// is not an Undo step, so Undo neither stops at what one wrote nor takes it
/// back; the checkpoint decides everything else.
///
/// - Hand arrangement: see [`keep_hand_arrangements`].
/// - Priority yields and the Un-actions opt-in: only preference actions write
///   them, so the live value is the player's latest decision.
/// - Stored "don't ask again" choices (optional triggers, replacement order)
///   and saved trigger orders: a preference action can only forget one, while
///   answering a prompt (an Undo step) records it. A checkpoint record the live
///   game has forgotten stays forgotten; one the stepped-back answer made is
///   not kept.
/// - Auto-pass requests and Pass turn records: `GameAction::CancelAutoPass`
///   withdraws them; setting one passes priority, which closes the window. A
///   withdrawn request stays withdrawn, and a record both states hold keeps its
///   live form (the window a cancel kept, a stop edit's fresh eligibility).
///
/// Priority-passing modes are carried by `GameState::carry_priority_preferences_from`
/// at the same restore; phase stops are re-sent by the client after it.
pub fn keep_standing_preferences(checkpoint: &mut GameState, installed: &GameState) {
    keep_hand_arrangements(checkpoint, installed);
    checkpoint
        .priority_yields
        .clone_from(&installed.priority_yields);
    checkpoint
        .un_actions
        .enabled_players
        .clone_from(&installed.un_actions.enabled_players);
    checkpoint.may_trigger_auto_choices.retain(|record| {
        installed
            .may_trigger_auto_choices
            .iter()
            .any(|live| live.selector == record.selector)
    });
    checkpoint.replacement_auto_choices.retain(|record| {
        installed
            .replacement_auto_choices
            .iter()
            .any(|live| live.id == record.id)
    });
    checkpoint.decision_templates.retain(|template| {
        !template.key.is_persistent()
            || installed
                .decision_templates
                .iter()
                .any(|live| live.owner == template.owner && live.key == template.key)
    });
    checkpoint
        .auto_pass
        .retain(|seat, _| installed.auto_pass.contains_key(seat));
    checkpoint.pass_turn_shortcuts = checkpoint
        .pass_turn_shortcuts
        .keys()
        .filter_map(|seat| Some((*seat, installed.pass_turn_shortcuts.get(seat)?.clone())))
        .collect();
}

/// Keep, in the restored `checkpoint`, the order the installed game's hands
/// are arranged in (`GameAction::ReorderHand` is not an Undo step). Only the
/// order is taken: the checkpoint decides which cards are in each hand, so a
/// card a stepped-back action took from a hand returns to it, in its
/// checkpoint place, and the cards both states hold keep their live order.
fn keep_hand_arrangements(checkpoint: &mut GameState, installed: &GameState) {
    for restored in checkpoint.players.iter_mut() {
        let Some(live) = installed
            .players
            .iter()
            .find(|player| player.id == restored.id)
        else {
            continue;
        };
        let mut arranged = live
            .hand
            .iter()
            .filter(|card| restored.hand.contains(card))
            .copied();
        restored.hand = restored
            .hand
            .iter()
            .map(|&card| {
                if live.hand.contains(&card) {
                    arranged
                        .next()
                        .expect("the live order holds every card the two hands share")
                } else {
                    card
                }
            })
            .collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::game_object::GameObject;
    use crate::types::format::FormatConfig;
    use crate::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef};
    use crate::types::resolved_commands::{
        ResolvedFaceDownDisclosureCommand, ResolvedInformationAudience, ResolvedInformationCommand,
        ResolvedInformationLifetime, ResolvedPrivateLookCommand, ResolvedRulesJournal,
    };

    /// A hand arrangement made after the stepped-back action survives the
    /// restore, and only the order is taken from the live hand: a card the
    /// stepped-back action took from the hand (a cast being announced moved it
    /// to the stack) is back in its checkpoint place.
    #[test]
    fn a_restore_keeps_the_live_hand_order_and_the_checkpoints_cards() {
        let mut checkpoint = GameState::new_two_player(7);
        let mut installed = checkpoint.clone();
        checkpoint.players[0].hand = [1, 2, 3, 4].map(ObjectId).into_iter().collect();
        // Live: card 2 was cast (left the hand), then the rest were rearranged.
        installed.players[0].hand = [4, 1, 3].map(ObjectId).into_iter().collect();
        checkpoint.players[1].hand = [7, 8].map(ObjectId).into_iter().collect();
        installed.players[1].hand = [8, 7, 9].map(ObjectId).into_iter().collect();

        keep_hand_arrangements(&mut checkpoint, &installed);

        assert_eq!(
            checkpoint.players[0]
                .hand
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            [4, 2, 1, 3].map(ObjectId),
            "card 2 returns to its own place; the others keep the live order"
        );
        assert_eq!(
            checkpoint.players[1]
                .hand
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            [8, 7].map(ObjectId),
            "a card only the live hand holds is not added"
        );
    }

    /// The engine's preference classification decides the Undo steps: a mana
    /// tap or a pass is one, a hand arrangement or a stop is not.
    #[test]
    fn undo_steps_are_every_action_but_a_standing_preference() {
        assert!(is_undo_step(&GameAction::PassPriority));
        assert!(is_undo_step(&GameAction::UntapLandForMana {
            object_id: ObjectId(3)
        }));
        assert!(!is_undo_step(&GameAction::ReorderHand {
            order: vec![ObjectId(1)]
        }));
        assert!(!is_undo_step(&GameAction::CancelAutoPass));
        assert!(!is_undo_step(&GameAction::SetPriorityYield {
            op: crate::types::actions::PriorityYieldOp::ClearAll
        }));
    }

    /// Undo policy: what a preference action wrote after the checkpoint survives
    /// the restore. A yield cleared and the Un-actions opt-in changed stay as
    /// the live game has them; an optional-trigger auto-choice and an auto-pass
    /// request the live game forgot stay forgotten, while one the checkpoint
    /// lacks is not added (an answer the step back takes away records it).
    #[test]
    fn a_restore_keeps_the_live_standing_preferences() {
        use crate::types::game_state::{
            AutoMayChoice, AutoPassMode, MayTriggerAutoChoiceRecord, MayTriggerAutoChoiceSelector,
            MayTriggerOrigin, PriorityYield, StackResolutionPolicy, YieldTarget,
        };
        let p0 = crate::types::player::PlayerId(0);
        let p1 = crate::types::player::PlayerId(1);
        let auto_choice = |source| MayTriggerAutoChoiceRecord {
            selector: MayTriggerAutoChoiceSelector::ExactInstance {
                player: p0,
                source_id: ObjectId(source),
                origin: MayTriggerOrigin::Printed { trigger_index: 0 },
            },
            choice: AutoMayChoice::Accept,
        };
        let until_empty = AutoPassMode::UntilStackEmpty {
            initial_stack_len: 1,
            policy: StackResolutionPolicy::Committed,
        };
        let mut checkpoint = GameState::new_two_player(7);
        checkpoint.priority_yields.push(PriorityYield {
            player: p0,
            target: YieldTarget::AllCopies {
                card_id: CardId(5),
                trigger_description: None,
            },
        });
        checkpoint.un_actions.set_enabled(p0, true);
        checkpoint.may_trigger_auto_choices.push(auto_choice(1));
        checkpoint.auto_pass.insert(p0, until_empty);
        checkpoint.auto_pass.insert(p1, until_empty);
        let mut installed = checkpoint.clone();
        installed.clear_priority_yields(p0);
        installed.un_actions.set_enabled(p0, false);
        installed.clear_may_trigger_auto_choices(p0);
        installed.may_trigger_auto_choices.push(auto_choice(2));
        installed.auto_pass.remove(&p0);

        keep_standing_preferences(&mut checkpoint, &installed);

        assert!(
            checkpoint.priority_yields.is_empty(),
            "the yield stays cleared"
        );
        assert!(!checkpoint.un_actions.is_enabled(p0));
        assert!(
            checkpoint.may_trigger_auto_choices.is_empty(),
            "the forgotten auto-choice stays forgotten and the later one is not added"
        );
        assert_eq!(
            checkpoint.auto_pass.keys().copied().collect::<Vec<_>>(),
            [p1],
            "only the withdrawn request stays withdrawn"
        );
    }

    /// CR 701.20e + CR 734.1: every private look closes local Undo; it bars a
    /// cast reversal only while a looked-at card is still in a library.
    #[test]
    fn a_private_look_bars_undo_always_and_cast_reversal_only_in_a_library() {
        let mut state = GameState::new_two_player(7);
        let mut journal = ResolvedRulesJournal::default();
        let cause = journal.begin_proposal().unwrap();
        for (id, zone) in [(ObjectId(9), Zone::Hand), (ObjectId(10), Zone::Library)] {
            let object =
                GameObject::new(id, CardId(1), state.players[0].id, "Mountain".into(), zone);
            state.objects.insert(id, object);
        }
        let look = |card| {
            ResolvedRulesCommand::PrivateLook(ResolvedPrivateLookCommand {
                player: state.players[0].id,
                card_ids: vec![card],
                cause,
            })
        };
        let taken = look(ObjectId(9));
        let on_top = look(ObjectId(10));
        assert!(is_reversal_barrier(
            &state,
            &taken,
            HiddenZoneScope::HiddenZones
        ));
        assert!(!is_reversal_barrier(
            &state,
            &taken,
            HiddenZoneScope::Library
        ));
        assert!(is_reversal_barrier(
            &state,
            &on_top,
            HiddenZoneScope::HiddenZones
        ));
        assert!(is_reversal_barrier(
            &state,
            &on_top,
            HiddenZoneScope::Library
        ));
    }

    /// CR 708.9 + CR 734.1: a face-down permanent revealed as it leaves for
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
        let departure =
            ResolvedRulesCommand::FaceDownDisclosure(ResolvedFaceDownDisclosureCommand {
                object_id: ObjectId(9),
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

    /// CR 400.2 + CR 406.3 + CR 708.5: Any state transition that unhides an
    /// existing object in `visibility::identity_projection_for_viewer` closes
    /// local Undo as `HiddenInformation` even without a journal entry:
    /// (1) gaining control of an opponent's face-down permanent,
    /// (2) opening a hidden-zone selection prompt over a library, and
    /// (3) moving an unlooked-at face-down exiled card face up into hand.
    #[test]
    fn visibility_disclosed_closes_undo_for_every_hidden_to_visible_class_without_journal() {
        use crate::game::game_object::BackFaceData;
        use crate::types::game_state::WaitingFor;

        let base = GameState::new(FormatConfig::standard(), 2, 7);
        let p0 = base.players[0].id;
        let p1 = base.players[1].id;

        // (1) P0 gains control of P1's face-down permanent (FaceDownRedacted -> FaceDownRevealed).
        let mut before_ctrl = base.clone();
        before_ctrl.waiting_for = WaitingFor::Priority { player: p0 };
        let perm_id = ObjectId(41);
        let mut perm = GameObject::new(perm_id, CardId(1), p1, "Morph".into(), Zone::Battlefield);
        perm.face_down = true;
        perm.back_face = Some(BackFaceData {
            name: "Willbender".into(),
            power: Some(1),
            toughness: Some(2),
            ..BackFaceData::default()
        });
        before_ctrl.objects.insert(perm_id, perm);
        before_ctrl.battlefield.push_back(perm_id);
        let mut after_ctrl = before_ctrl.clone();
        after_ctrl.objects.get_mut(&perm_id).unwrap().controller = p0;
        let j = after_ctrl.resolved_rules_journal.entries().len();
        assert_eq!(
            crossed_boundary(&before_ctrl, &after_ctrl, j),
            Some(UndoBoundary::HiddenInformation),
            "gaining control of an opponent's face-down permanent discloses its identity"
        );

        // (2) Opening ChooseFromZoneChoice over a hidden library card unhides it for P0.
        let mut before_lib = base.clone();
        before_lib.waiting_for = WaitingFor::Priority { player: p0 };
        let lib_card = ObjectId(42);
        let obj = GameObject::new(lib_card, CardId(2), p0, "Forest".into(), Zone::Library);
        before_lib.objects.insert(lib_card, obj);
        before_lib.players[0].library.push_back(lib_card);
        let mut after_lib = before_lib.clone();
        after_lib.waiting_for = WaitingFor::ChooseFromZoneChoice {
            prior_choices: Default::default(),
            player: p0,
            cards: vec![lib_card],
            count: 1,
            up_to: false,
            constraint: None,
            source_id: ObjectId(99),
            reciprocal_role: None,
        };
        let j = after_lib.resolved_rules_journal.entries().len();
        assert_eq!(
            crossed_boundary(&before_lib, &after_lib, j),
            Some(UndoBoundary::HiddenInformation),
            "opening a library ChooseFromZoneChoice discloses hidden library cards"
        );

        // (3) Unlooked-at face-down exiled card returned face up to owner's hand.
        let mut before_exile = base.clone();
        before_exile.waiting_for = WaitingFor::Priority { player: p0 };
        let exiled_id = ObjectId(43);
        let mut exiled = GameObject::new(exiled_id, CardId(3), p0, "Mountain".into(), Zone::Exile);
        exiled.face_down = true;
        before_exile.objects.insert(exiled_id, exiled);
        before_exile.exile.push_back(exiled_id);
        let mut after_exile = before_exile.clone();
        after_exile.exile.retain(|&id| id != exiled_id);
        after_exile.players[0].hand.push_back(exiled_id);
        let returned = after_exile.objects.get_mut(&exiled_id).unwrap();
        returned.zone = Zone::Hand;
        returned.face_down = false;
        let j = after_exile.resolved_rules_journal.entries().len();
        assert_eq!(
            crossed_boundary(&before_exile, &after_exile, j),
            Some(UndoBoundary::HiddenInformation),
            "moving an unlooked-at face-down exiled card to owner's hand discloses it to owner"
        );
    }

    /// CR 601.2a: Moving a spell from hand to the stack as an uncommitted
    /// cast proposal (`announced_spell_id`) does not trigger
    /// `visibility_disclosed`, so backing out of the proposal stays undoable.
    #[test]
    fn visibility_disclosed_exempts_announced_spell_on_stack() {
        use crate::types::ability::{Effect, QuantityExpr, ResolvedAbility, TargetFilter};
        use crate::types::game_state::{
            CastingVariant, PendingCast, StackEntry, StackEntryKind, WaitingFor,
        };
        use crate::types::mana::ManaCost;

        let mut before = GameState::new(FormatConfig::standard(), 2, 7);
        let p0 = before.players[0].id;
        before.waiting_for = WaitingFor::Priority { player: p0 };
        let spell_id = ObjectId(50);
        let spell = GameObject::new(spell_id, CardId(10), p0, "Shock".into(), Zone::Hand);
        before.objects.insert(spell_id, spell);
        before.players[0].hand.push_back(spell_id);

        let mut after = before.clone();
        after.players[0].hand.retain(|&id| id != spell_id);
        after.objects.get_mut(&spell_id).unwrap().zone = Zone::Stack;
        let ability = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            spell_id,
            p0,
        );
        after.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: p0,
            kind: StackEntryKind::Spell {
                card_id: CardId(10),
                ability: Some(Box::new(ability.clone())),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        let pending = PendingCast::new(spell_id, CardId(10), ability, ManaCost::zero());
        after.waiting_for = WaitingFor::ManaPayment {
            player: p0,
            convoke_mode: None,
        };
        after.pending_cast = Some(Box::new(pending));

        let j = after.resolved_rules_journal.entries().len();
        assert_eq!(
            crossed_boundary(&before, &after, j),
            None,
            "an uncommitted announced spell on the stack stays reversible"
        );
    }
}
