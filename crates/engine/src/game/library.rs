//! Final authority for resolved in-place library order mutations.

use crate::types::events::{GameEvent, PlayerActionKind};
use crate::types::game_state::GameState;
use crate::types::game_state::RandomDraw;
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::resolved_commands::{
    validate_library_shuffle_receipt, ResolvedLibraryShuffleCommand,
    ResolvedLibraryShuffleReplayInvariantError,
};
use std::collections::HashSet;

/// Resolves, applies, and journals one library shuffle.
///
/// CR 701.24a: the ordinary path samples a clone of the current ChaCha20 stream
/// to determine the final order. The real stream and library are changed only
/// by [`apply_resolved_library_shuffle`].
pub fn resolve_and_apply_library_shuffle(
    state: &mut GameState,
    player: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<(), ResolvedLibraryShuffleReplayInvariantError> {
    resolve_and_apply_library_shuffle_excluding(state, player, &[], events)
}

/// CR 701.24a: ends `owner`'s hold and randomizes their library; the release is no shuffle
/// instruction, so its event is not published.
pub(crate) fn release_held_library(state: &mut GameState, owner: PlayerId) {
    if state
        .library_search_memory
        .as_deref_mut()
        .is_some_and(|memory| memory.held.remove(&owner))
    {
        resolve_and_apply_library_shuffle(state, owner, &mut Vec::new())
            .expect("a held library's owner must exist");
    }
}

/// Identifies the shuffle reserved by the delivering member's own move.
pub(super) fn capture_delivery_shuffle(
    state: &GameState,
    object: ObjectId,
    from: crate::types::zones::Zone,
    player: PlayerId,
) -> bool {
    let Some(Some(capture)) = state.staged_library_shuffle_captures.as_slice().last() else {
        return false;
    };
    let member = capture.source.member;
    capture.source.player == player
        && member.object_id == object
        && state.objects.get(&object).is_some_and(|card| {
            Some(card.incarnation)
                == member
                    .incarnation
                    .checked_add(u64::from(from != crate::types::zones::Zone::Library))
        })
}

/// Identifies a direct shuffle reserved by a staged member's replacement rider.
pub(super) fn capture_rider_shuffle(
    state: &GameState,
    ability: &crate::types::ability::ResolvedAbility,
    player: PlayerId,
) -> bool {
    use crate::types::ability::{Effect, TargetFilter};
    use crate::types::game_state::DrainStatus;
    use crate::types::resolution::ResolutionFrame;

    let Effect::Shuffle { target } = &ability.effect else {
        return false;
    };
    if ability.condition.is_some()
        || !matches!(
            target,
            TargetFilter::Controller | TargetFilter::Owner | TargetFilter::SpecificPlayer { .. }
        )
    {
        return false;
    }

    match state.staged_library_shuffle_captures.as_slice().last() {
        Some(Some(capture)) => {
            capture.source.player == player
                && (!matches!(target, TargetFilter::Owner)
                    || capture.source.member.object_id == ability.source_id)
                && capture.rider_applied == ability.replacement_applied
                && capture.rider_dispatch.is_some_and(|dispatch| {
                    state
                        .active_post_replacement_drains()
                        .and_then(|drains| drains.frame_id())
                        == Some(dispatch.frame())
                        && state.post_replacement_dispatch_is_resident_top(dispatch)
                })
        }
        Some(None) => false,
        None => {
            let Some(ResolutionFrame::PostReplacement(drains)) = state.resolution_stack.last()
            else {
                return false;
            };
            if !drains
                .resident()
                .is_some_and(|drain| drain.status == DrainStatus::Paused)
            {
                return false;
            }
            // The resumed continuation has taken its frame off the stack.
            // Its paused replacement drain is directly above the batch
            // member that delivered it.
            let Some(owner) = state
                .resolution_stack
                .active_batch_delivery_or_post_replacement_child()
            else {
                return false;
            };
            let Some(staged) = &owner.staged else {
                return false;
            };
            let Some(member) = staged.members.get(staged.cursor) else {
                return false;
            };
            member.owner == player
                && (!matches!(target, TargetFilter::Owner)
                    || member.identity.object_id == ability.source_id)
                && owner
                    .paused_current
                    .as_ref()
                    .is_some_and(|paused| paused.member == member.identity)
                && staged.library_shuffle_obligation(member).is_some()
                && member
                    .approved_post_replacement
                    .as_ref()
                    .is_some_and(|drains| {
                        drains
                            .drains()
                            .any(|drain| drain.applied == ability.replacement_applied)
                    })
        }
    }
}

/// CR 701.24b + CR 701.24g: Shuffle the unselected subsequence and leave
/// excluded cards at their current indices.
pub(crate) fn resolve_and_apply_library_shuffle_excluding(
    state: &mut GameState,
    player: PlayerId,
    excluded: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<(), ResolvedLibraryShuffleReplayInvariantError> {
    if !state.players.iter().any(|candidate| candidate.id == player) {
        return Err(ResolvedLibraryShuffleReplayInvariantError::UnknownPlayer(
            player,
        ));
    }
    let precondition_order: Vec<_> = state.library_of(player).iter().copied().collect();

    let excluded_ids: HashSet<_> = excluded.iter().copied().collect();
    let mut shuffled: im::Vector<_> = precondition_order
        .iter()
        .copied()
        .filter(|id| !excluded_ids.contains(id))
        .collect();
    if excluded_ids.len() != excluded.len()
        || precondition_order.len() - shuffled.len() != excluded.len()
    {
        return Err(ResolvedLibraryShuffleReplayInvariantError::InvalidLibraryOrderReceipt);
    }
    // CR 701.24a + CR 401.2: a view's search window holds its shuffle: every effect but the
    // permutation, which draws nothing and records nothing; it closes the window.
    if state
        .library_search_memory
        .as_deref()
        .is_some_and(|memory| memory.open == Some(player))
    {
        let shuffled: Vec<_> = shuffled.into_iter().collect();
        settle_library_shuffle(state, player, &shuffled, events);
        crate::game::visibility::close_search_window(state, player);
        return Ok(());
    }
    // CR 701.24a + CR 603.2: a library a live take holds is shuffled at the take's end, so each
    // of its shuffles keeps every effect but the permutation, its event included.
    if state
        .library_search_memory
        .as_deref()
        .is_some_and(|memory| memory.held.contains(&player))
    {
        let shuffled: Vec<_> = shuffled.into_iter().collect();
        settle_library_shuffle(state, player, &shuffled, events);
        return Ok(());
    }

    // Existing random consumers may have advanced the live stream before their
    // own P2 authority is factored. Synchronize the persisted high-water through
    // its one monotonic primitive before capturing this receipt's predecessor.
    state.capture_rng_word_pos();
    let pre_word_pos = state.rng.high_water();
    let mut receipt_rng = state.rng.clone();
    crate::util::im_ext::shuffle_vector(&mut shuffled, receipt_rng.draw(RandomDraw::Placement));
    let mut shuffled = shuffled.into_iter();
    let resulting_order = precondition_order
        .iter()
        .map(|id| {
            if excluded_ids.contains(id) {
                *id
            } else {
                shuffled
                    .next()
                    .expect("one shuffled card per included index")
            }
        })
        .collect();
    let command = ResolvedLibraryShuffleCommand {
        player,
        precondition_order,
        resulting_order,
        excluded: excluded.to_vec(),
        pre_word_pos,
        post_word_pos: receipt_rng.get_word_pos(),
        cause: state.current_or_begin_rules_execution_node(),
    };

    apply_resolved_library_shuffle(state, &command, events)?;
    state
        .resolved_rules_journal
        .record_library_shuffle(command)
        .expect("resolved library shuffle must have a live journal cause");
    Ok(())
}

/// Applies one exact library permutation and entropy receipt without sampling
/// ChaCha20, inspecting a new top card, or rerunning an effect.
pub fn apply_resolved_library_shuffle(
    state: &mut GameState,
    command: &ResolvedLibraryShuffleCommand,
    events: &mut Vec<GameEvent>,
) -> Result<(), ResolvedLibraryShuffleReplayInvariantError> {
    validate_library_shuffle_receipt(command)?;
    if !state
        .players
        .iter()
        .any(|candidate| candidate.id == command.player)
    {
        return Err(ResolvedLibraryShuffleReplayInvariantError::UnknownPlayer(
            command.player,
        ));
    }
    let current_order: Vec<_> = state.library_of(command.player).iter().copied().collect();
    if current_order != command.precondition_order {
        return Err(ResolvedLibraryShuffleReplayInvariantError::LibraryOrderPreconditionMismatch);
    }
    if state.rng.high_water() != command.pre_word_pos {
        return Err(
            ResolvedLibraryShuffleReplayInvariantError::RngWordPositionPreconditionMismatch {
                expected: command.pre_word_pos,
                found: state.rng.high_water(),
            },
        );
    }
    let current_word_pos = state.rng.get_word_pos();
    if current_word_pos != command.pre_word_pos {
        return Err(
            ResolvedLibraryShuffleReplayInvariantError::RngCursorPositionPreconditionMismatch {
                expected: command.pre_word_pos,
                found: current_word_pos,
            },
        );
    }

    // CR 701.24a: Install the already-randomized order once. The applier never
    // calls `shuffle_vector`, so retained-prefix replay cannot consume entropy
    // or choose a different permutation.
    // allow-raw-zone: permutation install, not a zone event (CR 701.24a).
    *state.library_of_mut(command.player) = im::Vector::from(command.resulting_order.clone());
    state
        .advance_rng_high_water(command.post_word_pos)
        .expect("validated library entropy receipt cannot rewind the RNG");
    let excluded: HashSet<_> = command.excluded.iter().copied().collect();
    let shuffled: Vec<_> = command
        .precondition_order
        .iter()
        .copied()
        .filter(|id| !excluded.contains(id))
        .collect();
    settle_library_shuffle(state, command.player, &shuffled, events);
    Ok(())
}

/// What a shuffle of `player`'s library does besides installing its order: `shuffled` are the
/// cards it reordered.
fn settle_library_shuffle(
    state: &mut GameState,
    player: PlayerId,
    shuffled: &[ObjectId],
    events: &mut Vec<GameEvent>,
) {
    state.advance_library_knowledge_epoch(player);
    // CR 701.20e + CR 701.24a: a look at a card ends when it is shuffled away, so nobody
    // sees where it went (Knowledge Exploitation's find, when it isn't cast).
    if !state.private_look_ids.is_empty() {
        state.private_look_ids.retain(|id| !shuffled.contains(id));
        if state.private_look_ids.is_empty() {
            state.private_look_player = None;
        }
    }
    let holder = state.zone_storage_seat(crate::types::zones::Zone::Library, player);
    state.arranged_libraries_this_resolution.remove(&holder);

    // CR 401.5 + CR 611.3a: the changed top card can alter a live static
    // ability. This mark is derived cache state, rebuilt from the installed
    // order rather than stored as an independent command operand.
    crate::game::layers::mark_layers_full_if_dimension_read_live(
        state,
        crate::game::layers::LayerInvalidationDimension::TopOfLibrary,
    );

    // CR 701.20d: If cards in a player's library are shuffled or otherwise
    // reordered, any revealed cards that are reordered stop being revealed
    // and become new objects.
    //
    // CR 701.24a + CR 701.24e: A shuffle randomizes knowledge even when the
    // sampled permutation matches the input order (identity shuffle). A zero-
    // or one-card library shuffle is still a shuffle. Retire reveals for any
    // non-empty library that was shuffled.
    crate::game::zones::retire_reordered_library_reveals(state, shuffled);
    // CR 701.24a + CR 701.24e: every library shuffle, including an identity
    // shuffle of a zero- or one-card library, publishes one action event.
    events.push(GameEvent::PlayerPerformedAction {
        player_id: player,
        action: PlayerActionKind::ShuffledLibrary,
        look_count: None,
        scry_bottom_count: None,
        scry_top_count: None,
    });
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::game::zones::create_object;
    use crate::types::identifiers::CardId;
    use crate::types::resolved_commands::{ResolvedPlayerEdit, ResolvedRulesCommand};
    use crate::types::zones::Zone;

    fn state_with_library(seed: u64) -> GameState {
        let mut state = GameState::new_two_player(seed);
        for card in 1..=5 {
            create_object(
                &mut state,
                CardId(card),
                PlayerId(0),
                format!("Card {card}"),
                Zone::Library,
            );
        }
        state
    }

    fn recorded_shuffle(state: &GameState) -> ResolvedLibraryShuffleCommand {
        state
            .resolved_rules_journal
            .entries()
            .iter()
            .find_map(|entry| match &entry.command {
                Some(ResolvedRulesCommand::LibraryShuffle(command)) => Some(command.clone()),
                _ => None,
            })
            .expect("ordinary shuffle must record one command")
    }

    #[test]
    fn exclusion_shuffle_preserves_index_and_replays_the_same_subsequence() {
        let before = (0..32)
            .map(state_with_library)
            .find(|state| {
                let mut full = state.library_of(PlayerId(0)).clone();
                let excluded = full[2];
                let mut rng = state.rng.clone();
                crate::util::im_ext::shuffle_vector(&mut full, rng.draw(RandomDraw::Placement));
                full[2] != excluded
            })
            .expect("a full shuffle moves the excluded card for at least one seed");
        let player = PlayerId(0);
        let excluded = before.library_of(player)[2];
        let mut expected = before.library_of(player).clone();
        expected.remove(2);
        let mut rng = before.rng.clone();
        crate::util::im_ext::shuffle_vector(&mut expected, rng.draw(RandomDraw::Placement));
        expected.insert(2, excluded);
        let mut live = before.clone();
        let mut live_events = Vec::new();
        resolve_and_apply_library_shuffle_excluding(
            &mut live,
            player,
            &[excluded],
            &mut live_events,
        )
        .unwrap();
        let receipt = recorded_shuffle(&live);
        assert_eq!(receipt.excluded, vec![excluded]);
        assert_eq!(receipt.resulting_order[2], excluded);
        assert_eq!(live.library_of(player), &expected);
        assert_eq!(receipt.pre_word_pos, before.rng.high_water());
        assert_eq!(receipt.post_word_pos, rng.get_word_pos());

        let mut replay = before;
        let mut replay_events = Vec::new();
        apply_resolved_library_shuffle(&mut replay, &receipt, &mut replay_events).unwrap();
        assert_eq!(replay.library_of(player), live.library_of(player));
        assert_eq!(replay.rng.high_water(), live.rng.high_water());
        assert_eq!(replay_events, live_events);
        assert_eq!(live_events.len(), 1);
    }

    #[test]
    fn exclusion_shuffle_retires_only_included_reveals() {
        let mut state = state_with_library(42);
        let player = PlayerId(0);
        let found = state.library_of(player)[0];
        let control = state.library_of(player)[1];
        let found_incarnation = state.objects[&found].incarnation;
        let control_incarnation = state.objects[&control].incarnation;
        state.revealed_cards.insert(found);
        state.revealed_cards.insert(control);
        assert!(state.revealed_cards.contains(&found) && state.revealed_cards.contains(&control));

        resolve_and_apply_library_shuffle_excluding(&mut state, player, &[found], &mut Vec::new())
            .unwrap();

        assert!(state.revealed_cards.contains(&found));
        assert_eq!(state.objects[&found].incarnation, found_incarnation);
        assert!(!state.revealed_cards.contains(&control));
        assert!(state.objects[&control].incarnation > control_incarnation);
    }

    #[test]
    fn ordinary_shuffle_keeps_the_legacy_receipt_bytes() {
        #[derive(serde::Serialize)]
        struct LegacyReceipt<'a> {
            player: PlayerId,
            precondition_order: &'a [ObjectId],
            resulting_order: &'a [ObjectId],
            pre_word_pos: u128,
            post_word_pos: u128,
            cause: crate::types::resolved_commands::RulesExecutionNodeRef,
        }
        let mut state = state_with_library(42);
        resolve_and_apply_library_shuffle(&mut state, PlayerId(0), &mut Vec::new()).unwrap();
        let receipt = recorded_shuffle(&state);
        let legacy = serde_json::to_vec(&LegacyReceipt {
            player: receipt.player,
            precondition_order: &receipt.precondition_order,
            resulting_order: &receipt.resulting_order,
            pre_word_pos: receipt.pre_word_pos,
            post_word_pos: receipt.post_word_pos,
            cause: receipt.cause,
        })
        .unwrap();
        assert_eq!(serde_json::to_vec(&receipt).unwrap(), legacy);
        assert_eq!(
            serde_json::from_slice::<ResolvedLibraryShuffleCommand>(&legacy).unwrap(),
            receipt
        );
    }

    #[test]
    fn shuffle_library_matches_seeded_pre_factor_permutation() {
        let mut state = state_with_library(0x733);
        let mut expected_order = state.players[0].library.clone();
        let mut expected_rng = state.rng.clone();
        crate::util::im_ext::shuffle_vector(
            &mut expected_order,
            expected_rng.draw(crate::types::game_state::RandomDraw::Placement),
        );
        let mut events = Vec::new();

        crate::game::effects::change_zone::shuffle_library(&mut state, PlayerId(0), &mut events);

        assert_eq!(state.players[0].library, expected_order);
        assert_eq!(state.rng.get_word_pos(), expected_rng.get_word_pos());
        assert_eq!(state.rng.high_water(), expected_rng.get_word_pos());
        assert_eq!(
            events,
            vec![GameEvent::PlayerPerformedAction {
                player_id: PlayerId(0),
                action: PlayerActionKind::ShuffledLibrary,
                look_count: None,
                scry_bottom_count: None,
                scry_top_count: None,
            }]
        );
    }

    #[test]
    fn replay_installs_recorded_order_without_sampling_rng_or_revealing_cards() {
        let pre_state = state_with_library(0x733);
        let mut ordinary = pre_state.clone();
        let mut ordinary_events = Vec::new();
        crate::game::effects::change_zone::shuffle_library(
            &mut ordinary,
            PlayerId(0),
            &mut ordinary_events,
        );
        let command = recorded_shuffle(&ordinary);

        let mut replay = pre_state;
        // A different stream seed proves the applier cannot recreate the order
        // by shuffling. Its stream position still satisfies the receipt.
        replay.rng = crate::types::game_state::GameRng::seed_from_u64(0x0BAD_5EED);
        replay.rng.set_word_pos(command.pre_word_pos);
        let mut replay_events = Vec::new();
        apply_resolved_library_shuffle(&mut replay, &command, &mut replay_events).unwrap();

        assert_eq!(replay.players[0].library, ordinary.players[0].library);
        assert_eq!(replay.rng.high_water(), ordinary.rng.high_water());
        assert_eq!(replay.rng.get_word_pos(), ordinary.rng.get_word_pos());
        assert_eq!(replay_events, ordinary_events);
        assert_eq!(replay.revealed_cards, ordinary.revealed_cards);
        assert_eq!(replay.public_revealed_cards, ordinary.public_revealed_cards);
    }

    #[test]
    fn identity_shuffle_records_a_valid_zero_card_entropy_receipt() {
        let mut state = GameState::new_two_player(0x733);
        let mut events = Vec::new();
        crate::game::effects::change_zone::shuffle_library(&mut state, PlayerId(0), &mut events);
        let command = recorded_shuffle(&state);

        assert!(command.precondition_order.is_empty());
        assert!(command.resulting_order.is_empty());
        assert_eq!(command.pre_word_pos, command.post_word_pos);
        assert_eq!(state.rng.high_water(), command.post_word_pos);
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn replay_rejects_wrong_predecessor_or_entropy_position_before_mutation() {
        let pre_state = state_with_library(0x733);
        let mut ordinary = pre_state.clone();
        crate::game::effects::change_zone::shuffle_library(
            &mut ordinary,
            PlayerId(0),
            &mut Vec::new(),
        );
        let command = recorded_shuffle(&ordinary);

        let mut wrong_order = pre_state.clone();
        wrong_order.players[0].library.swap(0, 1);
        let order_before = wrong_order.players[0].library.clone();
        assert!(matches!(
            apply_resolved_library_shuffle(&mut wrong_order, &command, &mut Vec::new()),
            Err(ResolvedLibraryShuffleReplayInvariantError::LibraryOrderPreconditionMismatch)
        ));
        assert_eq!(wrong_order.players[0].library, order_before);

        let mut wrong_entropy = pre_state;
        wrong_entropy
            .rng
            .set_word_pos(command.pre_word_pos.saturating_add(1));
        assert!(matches!(
            apply_resolved_library_shuffle(&mut wrong_entropy, &command, &mut Vec::new()),
            Err(
                ResolvedLibraryShuffleReplayInvariantError::RngWordPositionPreconditionMismatch { .. }
            )
        ));
        assert_eq!(
            wrong_entropy.players[0]
                .library
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            command.precondition_order
        );
    }

    /// CR 701.24a: the shuffle after `back` moves the stream back records from where it stands.
    fn shuffle_after_moving_back(back: fn(&mut GameState)) {
        let mut state = state_with_library(0x733);
        crate::game::effects::change_zone::shuffle_library(
            &mut state,
            PlayerId(0),
            &mut Vec::new(),
        );
        assert!(state.rng.high_water() > 0);
        back(&mut state);
        crate::game::effects::change_zone::shuffle_library(
            &mut state,
            PlayerId(0),
            &mut Vec::new(),
        );
        let last = state
            .resolved_rules_journal
            .entries()
            .iter()
            .rev()
            .find_map(|entry| match &entry.command {
                Some(ResolvedRulesCommand::LibraryShuffle(command)) => Some(command.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(last.pre_word_pos, 0);
        assert_eq!(state.rng.high_water(), last.post_word_pos);
    }

    #[test]
    fn a_shuffle_after_a_reseed_records_from_the_new_stream() {
        shuffle_after_moving_back(|state| {
            state.rng = crate::types::game_state::GameRng::seed_from_u64(0x0BAD_5EED)
        });
    }

    #[test]
    fn a_shuffle_after_a_rewind_records_from_the_rewound_position() {
        shuffle_after_moving_back(|state| state.rng.set_word_pos(0));
    }

    #[test]
    fn two_shuffles_compose_before_a_scalar_edit() {
        let mut state = state_with_library(0x733);
        let mut events = Vec::new();
        crate::game::effects::change_zone::shuffle_library(&mut state, PlayerId(0), &mut events);
        let after_first = state.rng.high_water();
        crate::game::effects::change_zone::shuffle_library(&mut state, PlayerId(0), &mut events);
        let after_second = state.rng.high_water();
        state
            .resolve_and_apply_player_edit(PlayerId(0), ResolvedPlayerEdit::Life { delta: -2 })
            .unwrap();

        assert!(after_second >= after_first);
        assert_eq!(state.players[0].life, 18);
        assert_eq!(
            state
                .resolved_rules_journal
                .entries()
                .iter()
                .filter(|entry| {
                    matches!(
                        entry.command.as_ref(),
                        Some(ResolvedRulesCommand::LibraryShuffle(_))
                    )
                })
                .count(),
            2
        );
    }
}
