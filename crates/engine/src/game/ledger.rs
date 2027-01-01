//! Final authority for composable per-event ledger facts.

use crate::analysis::decision_template::DecisionTemplate;
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::types::ability::{AbilityTag, TriggerDefinitionRef};
use crate::types::game_state::{
    AbilityActivationRecord, AbilityUsageKey, CastOccurrence, CyclingOccurrence, CyclingRecord,
    GameState, LoopDecisionTally, ResolutionCoinFlip, SpellCastRecord, StackEntryKind,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef, TrackedSetId};
use crate::types::player::PlayerId;
use crate::types::resolved_commands::{
    ledger_edit_is_invalid, ResolvedCoinFlipLedgerEdit, ResolvedLedgerEdit,
    ResolvedLedgerEditCommand, ResolvedLedgerEditReplayInvariantError, ResolvedLoopDecisionCounter,
    ResolvedOncePerTurnPermission, ResolvedTallyChange, ResolvedTriggerLedgerEdit,
    ResolvedTurnTally, TrackedSetRow,
};
use crate::types::zones::Zone;

/// Constructs, applies, and journals one exact semantic ledger edit.
///
/// The caller has already resolved the event's identity and any dynamic facts.
/// This boundary never re-runs casting, activation, trigger collection, or
/// permission selection.
pub fn resolve_and_apply_ledger_edit(
    state: &mut GameState,
    edit: ResolvedLedgerEdit,
) -> Result<(), ResolvedLedgerEditReplayInvariantError> {
    let command = ResolvedLedgerEditCommand {
        edit,
        cause: state.current_or_begin_rules_execution_node(),
    };
    apply_resolved_ledger_edit(state, &command)?;
    state
        .resolved_rules_journal
        .record_ledger_edit(command)
        .expect("resolved ledger edit must have a live journal cause");
    Ok(())
}

/// CR 601.2i: Append one finalized spell-cast fact without replacing another
/// player's history or an independent cast record.
pub fn record_spell_cast(
    state: &mut GameState,
    player: PlayerId,
    mut record: SpellCastRecord,
) -> Result<CastOccurrence, ResolvedLedgerEditReplayInvariantError> {
    record.from_zone_owner = state.sole_zone_owner(record.from_zone, record.from_zone_owner);
    let expected_turn_history_len = history_len(
        state
            .spells_cast_this_turn_by_player
            .get(&player)
            .map_or(0, |history| history.len()),
    )?;
    let expected_game_history_len = history_len(
        state
            .spells_cast_this_game_by_player
            .get(&player)
            .map_or(0, |history| history.len()),
    )?;
    resolve_and_apply_ledger_edit(
        state,
        ResolvedLedgerEdit::SpellCast {
            player,
            record,
            expected_turn_count: state.spells_cast_this_turn,
            expected_game_count: state
                .spells_cast_this_game
                .get(&player)
                .copied()
                .unwrap_or(0),
            expected_turn_history_len,
            expected_game_history_len,
        },
    )?;
    Ok(CastOccurrence {
        caster: player,
        turn_journal_index: expected_turn_history_len,
    })
}

/// CR 702.29c + CR 702.29f: Record the just-completed cycle for the announced activator.
pub(crate) fn record_completed_cycle(
    state: &mut GameState,
    activator: PlayerId,
    record: CyclingRecord,
    stack_entry: ObjectId,
) -> CyclingOccurrence {
    let journal_index = state
        .cycles_completed_this_game_by_player
        .get(&activator)
        .map_or(0, im::Vector::len);
    resolve_and_apply_ledger_edit(
        state,
        ResolvedLedgerEdit::CompletedCycle {
            player: activator,
            record,
            expected_history_len: journal_index,
            stack_entry,
        },
    )
    .expect("completed cycling has a known activator, a named card and a just-placed entry");
    CyclingOccurrence {
        activator,
        journal_index,
    }
}

/// CR 601.2i: True iff `occurrence` names `object_id`'s cast in this turn's
/// spell-cast journal. Coordinates left over from an earlier turn, or naming
/// another object, do not match.
pub(crate) fn cast_occurrence_is_current(
    state: &GameState,
    occurrence: CastOccurrence,
    object_id: ObjectId,
) -> bool {
    spell_cast_record_at(state, occurrence, object_id).is_some()
}

pub(crate) fn spell_cast_record_at(
    state: &GameState,
    occurrence: CastOccurrence,
    object_id: ObjectId,
) -> Option<&SpellCastRecord> {
    let index = usize::try_from(occurrence.turn_journal_index).ok()?;
    state
        .spells_cast_this_turn_by_player
        .get(&occurrence.caster)?
        .get(index)
        .filter(|record| record.spell_object_id == Some(object_id))
}

/// Validate every fallible spell-cast ledger precondition without mutation.
///
/// CR 601.2g provides the mana-ability window before payment, CR 601.2h pays
/// the total cost, and CR 601.2i makes the spell cast. Cast finalization calls
/// this before those payment/finalization steps or changing the announced
/// object's zone. Mana payment cannot mutate these cast-history axes, so a
/// later [`record_spell_cast`] cannot discover an overflow after the cast has
/// partially committed.
pub(crate) fn validate_spell_cast_recording(
    state: &GameState,
    player: PlayerId,
) -> Result<(), ResolvedLedgerEditReplayInvariantError> {
    if !state.players.iter().any(|candidate| candidate.id == player) {
        return Err(ResolvedLedgerEditReplayInvariantError::UnknownPlayer(
            player,
        ));
    }
    history_len(
        state
            .spells_cast_this_turn_by_player
            .get(&player)
            .map_or(0, |history| history.len()),
    )?;
    history_len(
        state
            .spells_cast_this_game_by_player
            .get(&player)
            .map_or(0, |history| history.len()),
    )?;
    state
        .spells_cast_this_game
        .get(&player)
        .copied()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or(ResolvedLedgerEditReplayInvariantError::CounterOverflow)?;
    Ok(())
}

/// CR 602.5b: Increment exactly one activated-ability occurrence's turn and
/// game counters, and (CR 602.2 + CR 601.2i) append its captured
/// [`AbilityActivationRecord`] to its activator's turn journal. The single
/// write path for the journal: only the stack-placement authority passes a
/// record; a mana ability's completion counts with `None` (mana abilities are
/// not journaled).
pub fn record_ability_activation(
    state: &mut GameState,
    key: AbilityUsageKey,
    record: Option<AbilityActivationRecord>,
) -> Result<(), ResolvedLedgerEditReplayInvariantError> {
    let expected_turn_history_len = match &record {
        Some(record) => Some(history_len(
            state
                .abilities_activated_this_turn_by_player
                .get(&record.activator)
                .map_or(0, |history| history.len()),
        )?),
        None => None,
    };
    resolve_and_apply_ledger_edit(
        state,
        ResolvedLedgerEdit::AbilityActivated {
            expected_turn_count: state
                .activated_abilities_this_turn
                .get(&key)
                .copied()
                .unwrap_or(0),
            expected_game_count: state
                .activated_abilities_this_game
                .get(&key)
                .copied()
                .unwrap_or(0),
            key,
            record: record.map(Box::new),
            expected_turn_history_len,
        },
    )
}

/// CR 700.13: Record that the player has committed a crime this turn after
/// the targeting action survives its complete announcement and is placed on
/// the stack. Individual `CrimeCommitted` events are still emitted for every
/// qualifying action; this durable record only backs the per-turn condition.
pub fn record_crime_committed(
    state: &mut GameState,
    player: PlayerId,
) -> Result<(), ResolvedLedgerEditReplayInvariantError> {
    let expected_turn_count = state
        .players
        .iter()
        .find(|candidate| candidate.id == player)
        .ok_or(ResolvedLedgerEditReplayInvariantError::UnknownPlayer(
            player,
        ))?
        .crimes_committed_this_turn;
    if expected_turn_count > 0 {
        return Ok(());
    }
    resolve_and_apply_ledger_edit(
        state,
        ResolvedLedgerEdit::CrimeCommitted {
            player,
            expected_turn_count,
        },
    )
}

/// CR 603.2c: Record a fully classified constrained-trigger fact.
pub fn record_trigger_fired(
    state: &mut GameState,
    trigger: TriggerDefinitionRef,
    edit: ResolvedTriggerLedgerEdit,
) -> Result<(), ResolvedLedgerEditReplayInvariantError> {
    resolve_and_apply_ledger_edit(state, ResolvedLedgerEdit::TriggerFired { trigger, edit })
}

/// CR 705.3: record that `flipper` began their first set of coin flips this
/// turn; returns whether it was their first, recording nothing otherwise.
pub(crate) fn record_coin_flip_set_begun(state: &mut GameState, flipper: PlayerId) -> bool {
    if state.players_who_flipped_coins_this_turn.contains(&flipper) {
        return false;
    }
    resolve_and_apply_ledger_edit(
        state,
        ResolvedLedgerEdit::CoinFlip {
            edit: ResolvedCoinFlipLedgerEdit::SetBegun { flipper },
        },
    )
    .expect("the flipper is read as absent from the live set");
    true
}

/// CR 705.2 + CR 608.2c: record the resolution's coin-flip result becoming
/// `resulting`; an unchanged result records nothing.
pub(crate) fn record_resolution_coin_flip(
    state: &mut GameState,
    resulting: Option<ResolutionCoinFlip>,
) {
    let expected_old = state.resolution_coin_flip;
    if expected_old == resulting {
        return;
    }
    resolve_and_apply_ledger_edit(
        state,
        ResolvedLedgerEdit::CoinFlip {
            edit: ResolvedCoinFlipLedgerEdit::Result {
                expected_old,
                resulting,
            },
        },
    )
    .expect("the expected result is read from the live state");
}

/// CR 603.3b: record one trigger-ordering template slot moving from `expected_old` to
/// `resulting`.
pub(crate) fn record_decision_template_edit(
    state: &mut GameState,
    expected_old: Option<DecisionTemplate>,
    resulting: Option<DecisionTemplate>,
) {
    resolve_and_apply_ledger_edit(
        state,
        ResolvedLedgerEdit::DecisionTemplateKey {
            expected_old,
            resulting,
        },
    )
    .expect("the expected template is read from the live state");
}

/// CR 601.2i: Consume one exact frequency-bounded permission slot.
pub fn consume_once_per_turn_permission(
    state: &mut GameState,
    source: ObjectId,
    permission: ResolvedOncePerTurnPermission,
) -> Result<(), ResolvedLedgerEditReplayInvariantError> {
    resolve_and_apply_ledger_edit(
        state,
        ResolvedLedgerEdit::OncePerTurnPermission { source, permission },
    )
}

/// CR 121.1 + CR 121.2 + CR 121.4: Capture and install one post-replacement
/// draw's exact bookkeeping. The zone-change hub has already installed
/// `drawn_object` before this ledger command is recorded; replay therefore
/// never selects a library card or re-runs replacement effects.
///
/// `drawn_object` is absent only when an attempted draw found an empty library.
/// The returned boolean tells the continuation-only miracle hook whether this
/// command established the player's first draw of the turn.
pub fn resolve_and_apply_cards_drawn(
    state: &mut GameState,
    player: PlayerId,
    drawn_object: Option<ObjectIncarnationRef>,
    attempted_empty_library: bool,
) -> Result<bool, ResolvedLedgerEditReplayInvariantError> {
    let player_state = state
        .players
        .iter()
        .find(|candidate| candidate.id == player)
        .ok_or(ResolvedLedgerEditReplayInvariantError::UnknownPlayer(
            player,
        ))?;
    let expected_drawn_cards_len = history_len(
        state
            .cards_drawn_this_turn
            .get(&player)
            .map_or(0, |drawn_cards| drawn_cards.len()),
    )?;
    let settled_card = drawn_object.is_some();
    let expected_first_card_drawn_this_turn =
        state.first_card_drawn_this_turn.get(&player).copied();
    let resulting_first_card_drawn_this_turn =
        expected_first_card_drawn_this_turn.or_else(|| drawn_object.map(|object| object.object_id));
    let established_first_draw = settled_card && expected_first_card_drawn_this_turn.is_none();
    let resulting_drawn_cards_len = if settled_card {
        expected_drawn_cards_len
            .checked_add(1)
            .ok_or(ResolvedLedgerEditReplayInvariantError::CounterOverflow)?
    } else {
        expected_drawn_cards_len
    };

    resolve_and_apply_ledger_edit(
        state,
        ResolvedLedgerEdit::CardsDrawn {
            player,
            drawn_object,
            attempted_empty_library,
            expected_has_drawn_this_turn: player_state.has_drawn_this_turn,
            resulting_has_drawn_this_turn: if settled_card {
                true
            } else {
                player_state.has_drawn_this_turn
            },
            expected_cards_drawn_this_turn: player_state.cards_drawn_this_turn,
            resulting_cards_drawn_this_turn: if settled_card {
                player_state.cards_drawn_this_turn.saturating_add(1)
            } else {
                player_state.cards_drawn_this_turn
            },
            expected_cards_drawn_this_step: player_state.cards_drawn_this_step,
            resulting_cards_drawn_this_step: if settled_card {
                player_state.cards_drawn_this_step.saturating_add(1)
            } else {
                player_state.cards_drawn_this_step
            },
            expected_drew_from_empty_library: player_state.drew_from_empty_library,
            resulting_drew_from_empty_library: player_state.drew_from_empty_library
                || attempted_empty_library,
            expected_drawn_cards_len,
            resulting_drawn_cards_len,
            expected_first_card_drawn_this_turn,
            resulting_first_card_drawn_this_turn,
        },
    )?;
    Ok(established_first_draw)
}

/// CR 104.4b: Record one answered loop decision on its tally axis.
pub fn record_loop_decision(
    state: &mut GameState,
    counter: ResolvedLoopDecisionCounter,
) -> Result<(), ResolvedLedgerEditReplayInvariantError> {
    let expected_old = loop_decision_count(&state.loop_decision_tally, counter);
    resolve_and_apply_ledger_edit(
        state,
        ResolvedLedgerEdit::LoopDecisionTallied {
            counter,
            expected_old,
        },
    )
}

/// Record one increment of the per-turn tally `tally` names.
pub fn record_turn_tally(
    state: &mut GameState,
    tally: ResolvedTurnTally,
) -> Result<(), ResolvedLedgerEditReplayInvariantError> {
    record_turn_tally_by(state, tally, 1)
}

/// Record an increase of `by` in the per-turn tally `tally` names; zero records nothing.
pub fn record_turn_tally_by(
    state: &mut GameState,
    tally: ResolvedTurnTally,
    by: u32,
) -> Result<(), ResolvedLedgerEditReplayInvariantError> {
    if by == 0 {
        return Ok(());
    }
    let expected_old = turn_tally_count(state, &tally);
    resolve_and_apply_ledger_edit(
        state,
        ResolvedLedgerEdit::TurnTally {
            tally,
            expected_old,
            by,
            change: ResolvedTallyChange::Increase,
        },
    )
}

/// Withdraw one occurrence from the per-turn tally `tally` names,
/// the inverse of [`record_turn_tally`] for an action the engine reverses (an
/// undone manual mana tap). The entry is removed when it reaches zero. A tally
/// with no occurrence to withdraw is refused as an invalid edit.
pub fn retract_turn_tally(
    state: &mut GameState,
    tally: ResolvedTurnTally,
) -> Result<(), ResolvedLedgerEditReplayInvariantError> {
    let expected_old = turn_tally_count(state, &tally);
    resolve_and_apply_ledger_edit(
        state,
        ResolvedLedgerEdit::TurnTally {
            tally,
            expected_old,
            by: 1,
            change: ResolvedTallyChange::Decrease,
        },
    )
}

/// Store `count` under `key`; a zero count has no entry, as before the first
/// occurrence.
fn store_turn_tally<K: Eq + std::hash::Hash>(
    map: &mut std::collections::HashMap<K, u32>,
    key: K,
    count: u32,
) {
    if count == 0 {
        map.remove(&key);
    } else {
        map.insert(key, count);
    }
}

pub(crate) fn loop_decision_count(
    tally: &LoopDecisionTally,
    counter: ResolvedLoopDecisionCounter,
) -> u64 {
    match counter {
        ResolvedLoopDecisionCounter::Optional => tally.optional,
        ResolvedLoopDecisionCounter::Decision => tally.decision,
        ResolvedLoopDecisionCounter::TriggerOrder => tally.trigger_order,
        ResolvedLoopDecisionCounter::AnnouncedTarget => tally.announced_target,
        ResolvedLoopDecisionCounter::ResolutionSet => tally.resolution_set,
        ResolvedLoopDecisionCounter::ReplacementOrder => tally.replacement_order,
    }
}

pub(crate) fn turn_tally_count(state: &GameState, tally: &ResolvedTurnTally) -> u32 {
    let count = match tally {
        ResolvedTurnTally::AbilityResolved { key } => state.ability_resolutions_this_turn.get(key),
        ResolvedTurnTally::ObjectTapped { object } => state.object_tap_count_this_turn.get(object),
        ResolvedTurnTally::CounterPlacement { object } => {
            state.object_counter_placement_count_this_turn.get(object)
        }
        ResolvedTurnTally::ManaSpentOnSpells { player } => {
            state.mana_spent_on_spells_this_turn.get(player)
        }
        ResolvedTurnTally::CardsDiscarded { player } => {
            state.cards_discarded_this_turn_by_player.get(player)
        }
        ResolvedTurnTally::PermanentLoyalty { object } => (state.objects.get(&object.object_id))
            .filter(|_| object.is_current(state))
            .map(|object| &object.loyalty_activations_this_turn),
        ResolvedTurnTally::PlayerLoyalty { player } => {
            state.loyalty_abilities_activated_this_turn.get(player)
        }
    };
    count.copied().unwrap_or(0)
}

/// Applies one exact ledger edit without an event dispatcher, replacement
/// pipeline, allocator, or dynamic permission lookup.
pub fn apply_resolved_ledger_edit(
    state: &mut GameState,
    command: &ResolvedLedgerEditCommand,
) -> Result<(), ResolvedLedgerEditReplayInvariantError> {
    match &command.edit {
        ResolvedLedgerEdit::CompletedCycle {
            player,
            record,
            expected_history_len,
            stack_entry,
        } => {
            if !state
                .players
                .iter()
                .any(|candidate| candidate.id == *player)
            {
                return Err(ResolvedLedgerEditReplayInvariantError::UnknownPlayer(
                    *player,
                ));
            }
            let actual = state
                .cycles_completed_this_game_by_player
                .get(player)
                .map_or(0, im::Vector::len);
            // CR 602.2a + CR 702.29a: The entry is a cycling activation, and the
            // player who activated it controls it on the stack.
            let is_activators_cycle = state.stack.iter().any(|entry| {
                entry.id == *stack_entry
                    && entry.controller == *player
                    && matches!(
                        &entry.kind,
                        StackEntryKind::ActivatedAbility { ability, .. }
                            if ability.context.ability_tag == Some(AbilityTag::Cycling)
                    )
            });
            if actual != *expected_history_len
                || ledger_edit_is_invalid(&command.edit)
                || !is_activators_cycle
            {
                return Err(
                    ResolvedLedgerEditReplayInvariantError::CompletedCyclePreconditionMismatch,
                );
            }
            state
                .cycles_completed_this_game_by_player
                .entry(*player)
                .or_default()
                .push_back(record.clone());
        }
        ResolvedLedgerEdit::SpellCast {
            player,
            record,
            expected_turn_count,
            expected_game_count,
            expected_turn_history_len,
            expected_game_history_len,
        } => {
            if !state
                .players
                .iter()
                .any(|candidate| candidate.id == *player)
            {
                return Err(ResolvedLedgerEditReplayInvariantError::UnknownPlayer(
                    *player,
                ));
            }
            let turn_history_len = history_len(
                state
                    .spells_cast_this_turn_by_player
                    .get(player)
                    .map_or(0, |history| history.len()),
            )?;
            let game_history_len = history_len(
                state
                    .spells_cast_this_game_by_player
                    .get(player)
                    .map_or(0, |history| history.len()),
            )?;
            if state.spells_cast_this_turn != *expected_turn_count
                || state
                    .spells_cast_this_game
                    .get(player)
                    .copied()
                    .unwrap_or(0)
                    != *expected_game_count
                || turn_history_len != *expected_turn_history_len
                || game_history_len != *expected_game_history_len
            {
                return Err(ResolvedLedgerEditReplayInvariantError::SpellCastPreconditionMismatch);
            }
            let next_turn_count = expected_turn_count
                .checked_add(1)
                .ok_or(ResolvedLedgerEditReplayInvariantError::CounterOverflow)?;
            let next_game_count = expected_game_count
                .checked_add(1)
                .ok_or(ResolvedLedgerEditReplayInvariantError::CounterOverflow)?;
            state.spells_cast_this_turn = next_turn_count;
            state.spells_cast_this_game.insert(*player, next_game_count);
            // CR 601.2i + CR 603.4: every finalized cast opens the
            // since-window of each player for whom the caster is an opponent
            // ("since your last turn ended" readers). The caster's own window
            // and teammates' windows are untouched. Team-aware via
            // `players::is_opponent`, mirroring the scope filters.
            let caster = *player;
            let windowed: Vec<PlayerId> = state
                .players
                .iter()
                .map(|candidate| candidate.id)
                .filter(|id| *id != caster && crate::game::players::is_opponent(state, *id, caster))
                .collect();
            for candidate in &mut state.players {
                if windowed.contains(&candidate.id) {
                    candidate.opponent_spells_cast_since_own_last_turn = candidate
                        .opponent_spells_cast_since_own_last_turn
                        .saturating_add(1);
                }
            }
            state
                .spells_cast_this_turn_by_player
                .entry(*player)
                .or_default()
                .push_back(record.clone());
            state
                .spells_cast_this_game_by_player
                .entry(*player)
                .or_default()
                .push_back(record.clone());
        }
        ResolvedLedgerEdit::AbilityActivated {
            key,
            expected_turn_count,
            expected_game_count,
            record,
            expected_turn_history_len,
        } => {
            // CR 602.2 + CR 601.2i: the record and its history length are a
            // pair; a legacy command carries neither and appends nothing.
            match (record, expected_turn_history_len) {
                (Some(record), Some(_)) if record.source != key.source => {
                    // CR 602.2: the record must describe the activation this
                    // command counts, not another source's.
                    return Err(
                        ResolvedLedgerEditReplayInvariantError::AbilityActivationPreconditionMismatch,
                    );
                }
                (Some(record), Some(expected_len)) => {
                    let actual = state
                        .abilities_activated_this_turn_by_player
                        .get(&record.activator)
                        .map_or(0, |history| history.len());
                    if history_len(actual)? != *expected_len {
                        return Err(
                            ResolvedLedgerEditReplayInvariantError::AbilityActivationPreconditionMismatch,
                        );
                    }
                }
                (None, None) => {}
                (Some(_), None) | (None, Some(_)) => {
                    return Err(
                        ResolvedLedgerEditReplayInvariantError::AbilityActivationPreconditionMismatch,
                    );
                }
            }
            if state
                .activated_abilities_this_turn
                .get(key)
                .copied()
                .unwrap_or(0)
                != *expected_turn_count
                || state
                    .activated_abilities_this_game
                    .get(key)
                    .copied()
                    .unwrap_or(0)
                    != *expected_game_count
            {
                return Err(
                    ResolvedLedgerEditReplayInvariantError::AbilityActivationPreconditionMismatch,
                );
            }
            let next_turn_count = expected_turn_count
                .checked_add(1)
                .ok_or(ResolvedLedgerEditReplayInvariantError::CounterOverflow)?;
            let next_game_count = expected_game_count
                .checked_add(1)
                .ok_or(ResolvedLedgerEditReplayInvariantError::CounterOverflow)?;
            state
                .activated_abilities_this_turn
                .insert(key.clone(), next_turn_count);
            state
                .activated_abilities_this_game
                .insert(key.clone(), next_game_count);
            if let Some(record) = record {
                state
                    .abilities_activated_this_turn_by_player
                    .entry(record.activator)
                    .or_default()
                    .push_back(record.as_ref().clone());
            }
        }
        ResolvedLedgerEdit::CrimeCommitted {
            player,
            expected_turn_count,
        } => {
            let player_state = state
                .players
                .iter_mut()
                .find(|candidate| candidate.id == *player)
                .ok_or(ResolvedLedgerEditReplayInvariantError::UnknownPlayer(
                    *player,
                ))?;
            if *expected_turn_count != 0
                || player_state.crimes_committed_this_turn != *expected_turn_count
            {
                return Err(
                    ResolvedLedgerEditReplayInvariantError::CrimeCommittedPreconditionMismatch,
                );
            }
            player_state.crimes_committed_this_turn = expected_turn_count
                .checked_add(1)
                .ok_or(ResolvedLedgerEditReplayInvariantError::CounterOverflow)?;
        }
        ResolvedLedgerEdit::CardsDrawn {
            player,
            drawn_object,
            expected_has_drawn_this_turn,
            resulting_has_drawn_this_turn,
            expected_cards_drawn_this_turn,
            resulting_cards_drawn_this_turn,
            expected_cards_drawn_this_step,
            resulting_cards_drawn_this_step,
            expected_drew_from_empty_library,
            resulting_drew_from_empty_library,
            expected_drawn_cards_len,
            expected_first_card_drawn_this_turn,
            resulting_first_card_drawn_this_turn,
            ..
        } => {
            if ledger_edit_is_invalid(&command.edit) {
                return Err(ResolvedLedgerEditReplayInvariantError::CardsDrawnPreconditionMismatch);
            }
            let Some(player_index) = state
                .players
                .iter()
                .position(|candidate| candidate.id == *player)
            else {
                return Err(ResolvedLedgerEditReplayInvariantError::UnknownPlayer(
                    *player,
                ));
            };
            let current_drawn_cards_len = history_len(
                state
                    .cards_drawn_this_turn
                    .get(player)
                    .map_or(0, |drawn_cards| drawn_cards.len()),
            )?;
            let current_first_card_drawn_this_turn =
                state.first_card_drawn_this_turn.get(player).copied();
            let player_state = &state.players[player_index];
            if player_state.has_drawn_this_turn != *expected_has_drawn_this_turn
                || player_state.cards_drawn_this_turn != *expected_cards_drawn_this_turn
                || player_state.cards_drawn_this_step != *expected_cards_drawn_this_step
                || player_state.drew_from_empty_library != *expected_drew_from_empty_library
                || current_drawn_cards_len != *expected_drawn_cards_len
                || current_first_card_drawn_this_turn != *expected_first_card_drawn_this_turn
            {
                return Err(ResolvedLedgerEditReplayInvariantError::CardsDrawnPreconditionMismatch);
            }
            if let Some(expected) = drawn_object {
                let found = state
                    .objects
                    .get(&expected.object_id)
                    .map(ObjectIncarnationRef::from_object);
                if found != Some(*expected) {
                    return Err(
                        ResolvedLedgerEditReplayInvariantError::DrawnObjectMismatch {
                            expected: *expected,
                            found,
                        },
                    );
                }
                if state.objects[&expected.object_id].zone == Zone::Library {
                    return Err(
                        ResolvedLedgerEditReplayInvariantError::DrawnObjectStillInLibrary(
                            *expected,
                        ),
                    );
                }
            }

            let player_state = &mut state.players[player_index];
            player_state.has_drawn_this_turn = *resulting_has_drawn_this_turn;
            player_state.cards_drawn_this_turn = *resulting_cards_drawn_this_turn;
            player_state.cards_drawn_this_step = *resulting_cards_drawn_this_step;
            player_state.drew_from_empty_library = *resulting_drew_from_empty_library;
            if let Some(object) = drawn_object {
                crate::game::effects::drawn_this_turn_choice::record_drawn_card(
                    state,
                    *player,
                    object.object_id,
                );
            }
            match resulting_first_card_drawn_this_turn {
                Some(object) => {
                    state.first_card_drawn_this_turn.insert(*player, *object);
                }
                None => {
                    state.first_card_drawn_this_turn.remove(player);
                }
            }
        }
        ResolvedLedgerEdit::TriggerFired { trigger, edit } => match edit {
            ResolvedTriggerLedgerEdit::OncePerTurn => {
                if !state.triggers_fired_this_turn.insert(trigger.clone()) {
                    return Err(ResolvedLedgerEditReplayInvariantError::TriggerAlreadyRecorded);
                }
            }
            ResolvedTriggerLedgerEdit::OncePerGame => {
                if !state.triggers_fired_this_game.insert(trigger.clone()) {
                    return Err(ResolvedLedgerEditReplayInvariantError::TriggerAlreadyRecorded);
                }
            }
            ResolvedTriggerLedgerEdit::OncePerOpponentPerTurn { opponent } => {
                if !state
                    .triggers_fired_this_turn_per_opponent
                    .insert((trigger.clone(), *opponent))
                {
                    return Err(ResolvedLedgerEditReplayInvariantError::TriggerAlreadyRecorded);
                }
            }
            ResolvedTriggerLedgerEdit::AddedMana { player } => {
                if !state
                    .triggered_abilities_added_mana_this_turn
                    .insert((trigger.clone(), *player))
                {
                    return Err(ResolvedLedgerEditReplayInvariantError::TriggerAlreadyRecorded);
                }
            }
            // CR 603.2h: the source's controller took this ability's indicated action.
            ResolvedTriggerLedgerEdit::IndicatedActionTaken { player } => {
                if !state
                    .trigger_indicated_actions_this_turn
                    .insert((trigger.clone(), *player))
                {
                    return Err(ResolvedLedgerEditReplayInvariantError::TriggerAlreadyRecorded);
                }
            }
            ResolvedTriggerLedgerEdit::MaxTimesPerTurn { expected_old } => {
                let found = state
                    .trigger_fire_counts_this_turn
                    .get(trigger)
                    .copied()
                    .unwrap_or(0);
                if found != *expected_old {
                    return Err(
                        ResolvedLedgerEditReplayInvariantError::TriggerCountPreconditionMismatch {
                            expected: *expected_old,
                            found,
                        },
                    );
                }
                let next = expected_old
                    .checked_add(1)
                    .ok_or(ResolvedLedgerEditReplayInvariantError::CounterOverflow)?;
                state
                    .trigger_fire_counts_this_turn
                    .insert(trigger.clone(), next);
            }
            ResolvedTriggerLedgerEdit::BatchedZoneChanges {
                turn_zone_change_keys,
            } => {
                if ledger_edit_is_invalid(&command.edit)
                    || turn_zone_change_keys.iter().any(|(turn, index)| {
                        state.batched_zone_change_trigger_fired.contains(&(
                            trigger.clone(),
                            *turn,
                            *index,
                        ))
                    })
                {
                    return Err(ResolvedLedgerEditReplayInvariantError::TriggerAlreadyRecorded);
                }
                for (turn, index) in turn_zone_change_keys {
                    state.batched_zone_change_trigger_fired.insert((
                        trigger.clone(),
                        *turn,
                        *index,
                    ));
                }
            }
        },
        ResolvedLedgerEdit::LoopDecisionTallied {
            counter,
            expected_old,
        } => {
            let found = loop_decision_count(&state.loop_decision_tally, *counter);
            if found != *expected_old {
                return Err(
                    ResolvedLedgerEditReplayInvariantError::LoopDecisionTallyMismatch {
                        counter: *counter,
                        expected: *expected_old,
                        found,
                    },
                );
            }
            let next = expected_old
                .checked_add(1)
                .ok_or(ResolvedLedgerEditReplayInvariantError::CounterOverflow)?;
            let axis = match counter {
                ResolvedLoopDecisionCounter::Optional => &mut state.loop_decision_tally.optional,
                ResolvedLoopDecisionCounter::Decision => &mut state.loop_decision_tally.decision,
                ResolvedLoopDecisionCounter::TriggerOrder => {
                    &mut state.loop_decision_tally.trigger_order
                }
                ResolvedLoopDecisionCounter::AnnouncedTarget => {
                    &mut state.loop_decision_tally.announced_target
                }
                ResolvedLoopDecisionCounter::ResolutionSet => {
                    &mut state.loop_decision_tally.resolution_set
                }
                ResolvedLoopDecisionCounter::ReplacementOrder => {
                    &mut state.loop_decision_tally.replacement_order
                }
            };
            *axis = next;
        }
        ResolvedLedgerEdit::TurnTally {
            tally,
            expected_old,
            by,
            change,
        } => {
            let found = turn_tally_count(state, tally);
            if found != *expected_old {
                return Err(ResolvedLedgerEditReplayInvariantError::TurnTallyMismatch {
                    tally: tally.clone(),
                    expected: *expected_old,
                    found,
                });
            }
            let next = match change {
                ResolvedTallyChange::Increase => expected_old
                    .checked_add(*by)
                    .ok_or(ResolvedLedgerEditReplayInvariantError::CounterOverflow)?,
                ResolvedTallyChange::Decrease => expected_old
                    .checked_sub(*by)
                    .ok_or(ResolvedLedgerEditReplayInvariantError::CounterUnderflow)?,
            };
            match tally {
                ResolvedTurnTally::AbilityResolved { key } => {
                    if next == 0 {
                        state.ability_resolutions_this_turn.remove(key);
                    } else {
                        state
                            .ability_resolutions_this_turn
                            .insert(key.clone(), next);
                    }
                }
                ResolvedTurnTally::ObjectTapped { object } => {
                    store_turn_tally(&mut state.object_tap_count_this_turn, *object, next);
                }
                ResolvedTurnTally::CounterPlacement { object } => {
                    store_turn_tally(
                        &mut state.object_counter_placement_count_this_turn,
                        *object,
                        next,
                    );
                }
                ResolvedTurnTally::ManaSpentOnSpells { player } => {
                    store_turn_tally(&mut state.mana_spent_on_spells_this_turn, *player, next);
                }
                ResolvedTurnTally::CardsDiscarded { player } => {
                    store_turn_tally(
                        &mut state.cards_discarded_this_turn_by_player,
                        *player,
                        next,
                    );
                }
                ResolvedTurnTally::PermanentLoyalty { object } => {
                    if !object.is_current(state) {
                        return Err(ResolvedLedgerEditReplayInvariantError::TurnTallyMismatch {
                            tally: tally.clone(),
                            expected: *expected_old,
                            found,
                        });
                    }
                    if let Some(object) = state.objects.get_mut(&object.object_id) {
                        object.loyalty_activations_this_turn = next;
                    }
                }
                ResolvedTurnTally::PlayerLoyalty { player } => {
                    store_turn_tally(
                        &mut state.loyalty_abilities_activated_this_turn,
                        *player,
                        next,
                    );
                }
            }
        }
        ResolvedLedgerEdit::PlayerActionRecorded {
            player,
            action,
            expected_len,
        } => {
            let found = history_len(state.player_actions_this_turn.len())?;
            if found != *expected_len {
                return Err(
                    ResolvedLedgerEditReplayInvariantError::AppendLengthMismatch {
                        expected: *expected_len,
                        found,
                    },
                );
            }
            state.player_actions_this_turn.push((*player, *action));
        }
        ResolvedLedgerEdit::DamageDealt {
            record,
            expected_len,
        } => {
            let found = history_len(state.damage_dealt_this_turn.len())?;
            if found != *expected_len {
                return Err(
                    ResolvedLedgerEditReplayInvariantError::AppendLengthMismatch {
                        expected: *expected_len,
                        found,
                    },
                );
            }
            // CR 120.8 + CR 608.2i: retain committed, nonzero player damage for lifetime look-backs.
            state.record_player_damage_history(record);
            super::game_record::count_damage(state, record);
            let source_id = record.source_id;
            let source_incarnation = record.source_incarnation;
            let is_combat = record.is_combat;
            state
                .damage_dealt_this_turn
                .push_back(record.as_ref().clone());
            // CR 120.3 + CR 120.6 + CR 702.11b + CR 613.1f: a battlefield source
            // that actually dealt damage keeps this sticky flag until it leaves
            // (`zones::retire_damage_history_on_zone_change`). A new insert marks
            // layers fully dirty, so "has hexproof if it hasn't dealt damage yet"
            // drops at the next flush.
            //
            // CR 120.2a / CR 120.2b: the same guard records the damage kind on the
            // source's `dealt_damage_kinds` latch; the dirty flag ORs both stores
            // (`|`, so both are always written). The latch is read before
            // `get_mut` so a repeat same-kind hit does not unshare the object.
            //
            // CR 400.7: both stores belong to the incarnation that dealt the
            // damage; a returned object is a new object that dealt nothing. A
            // record without an incarnation keeps the zone check alone.
            let (source_is_live_incarnation, kind_pending) =
                state.objects.get(&source_id).map_or((false, false), |obj| {
                    (
                        obj.zone == Zone::Battlefield
                            && source_incarnation
                                .is_none_or(|incarnation| obj.incarnation == incarnation),
                        obj.dealt_damage_kinds.would_record(is_combat),
                    )
                });
            if source_is_live_incarnation {
                let newly_any = state.objects_that_dealt_damage.insert(source_id);
                let newly_kind = kind_pending
                    && state
                        .objects
                        .get_mut(&source_id)
                        .is_some_and(|obj| obj.dealt_damage_kinds.record(is_combat));
                if newly_any | newly_kind {
                    state.layers_dirty.mark_full();
                }
            }
        }
        ResolvedLedgerEdit::RingTierGained { player } => {
            let level = state.ring_level.entry(*player).or_insert(0);
            *level = (*level + 1).min(crate::game::effects::ring::RING_LEVEL_CAP);
        }
        ResolvedLedgerEdit::RingTempted {
            player,
            bearer,
            expected_count,
        } => {
            let count = state.ring_tempt_count.entry(*player).or_default();
            if *count != *expected_count || ledger_edit_is_invalid(&command.edit) {
                return Err(
                    ResolvedLedgerEditReplayInvariantError::RingTemptationMismatch {
                        expected: *expected_count,
                        found: *count,
                    },
                );
            }
            *count += 1;
            if let Some(bearer) = bearer {
                state.ring_bearer.insert(*player, Some(*bearer));
                crate::game::layers::mark_layers_full(state);
            }
        }
        ResolvedLedgerEdit::CreatureFought { fighter } => {
            if !state.creatures_fought_this_turn.insert(*fighter) {
                return Err(
                    ResolvedLedgerEditReplayInvariantError::CreatureAlreadyFought(*fighter),
                );
            }
        }
        ResolvedLedgerEdit::CoinFlip {
            edit: ResolvedCoinFlipLedgerEdit::SetBegun { flipper },
        } => {
            if !state
                .players
                .iter()
                .any(|candidate| candidate.id == *flipper)
            {
                return Err(ResolvedLedgerEditReplayInvariantError::UnknownPlayer(
                    *flipper,
                ));
            }
            if !state.players_who_flipped_coins_this_turn.insert(*flipper) {
                return Err(
                    ResolvedLedgerEditReplayInvariantError::CoinFlipperAlreadyRecorded(*flipper),
                );
            }
        }
        ResolvedLedgerEdit::CoinFlip {
            edit:
                ResolvedCoinFlipLedgerEdit::Result {
                    expected_old,
                    resulting,
                },
        } => {
            if ledger_edit_is_invalid(&command.edit) || state.resolution_coin_flip != *expected_old
            {
                return Err(
                    ResolvedLedgerEditReplayInvariantError::ResolutionCoinFlipMismatch {
                        expected: *expected_old,
                        found: state.resolution_coin_flip,
                    },
                );
            }
            state.resolution_coin_flip = *resulting;
        }
        ResolvedLedgerEdit::CommanderZoneReturnDeclined { commander } => {
            // CR 903.9a: only that occurrence, still in a graveyard or exile and
            // not already declined, can be declined.
            let eligible = state.objects.get(&commander.object_id).is_some_and(|obj| {
                ObjectIncarnationRef::from_object(obj) == *commander
                    && matches!(obj.zone, Zone::Graveyard | Zone::Exile)
            });
            if !eligible
                || !state
                    .commander_declined_zone_return
                    .insert(commander.object_id)
            {
                return Err(
                    ResolvedLedgerEditReplayInvariantError::CommanderReturnNotDeclinable(
                        *commander,
                    ),
                );
            }
        }
        ResolvedLedgerEdit::DecisionTemplateKey {
            expected_old,
            resulting,
        } => {
            let Some(keyed) = expected_old.as_ref().or(resulting.as_ref()) else {
                return Err(
                    ResolvedLedgerEditReplayInvariantError::DecisionTemplatePreconditionMismatch,
                );
            };
            let slot = state
                .decision_templates
                .iter()
                .position(|held| held.owner == keyed.owner && held.key == keyed.key);
            if ledger_edit_is_invalid(&command.edit)
                || slot.map(|at| &state.decision_templates[at]) != expected_old.as_ref()
            {
                return Err(
                    ResolvedLedgerEditReplayInvariantError::DecisionTemplatePreconditionMismatch,
                );
            }
            // CR 603.3b: the slot keeps its place, so the first template a group matches is
            // unchanged.
            match (slot, resulting) {
                (Some(at), Some(template)) => state.decision_templates[at] = template.clone(),
                (None, Some(template)) => state.decision_templates.push(template.clone()),
                (Some(at), None) => {
                    state.decision_templates.remove(at);
                }
                (None, None) => {}
            }
        }
        ResolvedLedgerEdit::TrackedSet {
            set,
            expected_old,
            resulting,
        } => {
            if ledger_edit_is_invalid(&command.edit)
                || tracked_set_row(state, *set) != **expected_old
            {
                return Err(ResolvedLedgerEditReplayInvariantError::TrackedSetRowMismatch(*set));
            }
            let TrackedSetRow {
                members,
                causes,
                origins,
                participants,
            } = resulting.as_ref().clone();
            match members {
                Some(members) => {
                    state.tracked_object_sets.insert(*set, members);
                }
                None => {
                    state.tracked_object_sets.remove(set);
                }
            }
            match causes {
                Some(causes) => {
                    state
                        .tracked_set_member_causes
                        .insert(*set, causes.into_iter().collect());
                }
                None => {
                    state.tracked_set_member_causes.remove(set);
                }
            }
            match origins {
                Some(origins) => {
                    state
                        .tracked_set_member_origins
                        .insert(*set, origins.into_iter().collect());
                }
                None => {
                    state.tracked_set_member_origins.remove(set);
                }
            }
            match participants {
                Some(participants) => {
                    state.tracked_set_participants.insert(*set, participants);
                }
                None => {
                    state.tracked_set_participants.remove(set);
                }
            }
            // A rewrite naming a set implies the allocator has passed it.
            state.next_tracked_set_id = state.next_tracked_set_id.max(set.0.saturating_add(1));
        }
        ResolvedLedgerEdit::OncePerTurnPermission { source, permission } => {
            let inserted = match permission {
                ResolvedOncePerTurnPermission::GraveyardCast => {
                    state.graveyard_cast_permissions_used.insert(*source)
                }
                ResolvedOncePerTurnPermission::GraveyardCastPermanentType { permanent_type } => {
                    state
                        .graveyard_cast_permissions_used_per_type
                        .insert((*source, *permanent_type))
                }
                ResolvedOncePerTurnPermission::HandCastFree => {
                    state.hand_cast_free_permissions_used.insert(*source)
                }
                ResolvedOncePerTurnPermission::AlternativeCostGrant => {
                    state.alt_cost_grant_permissions_used.insert(*source)
                }
                ResolvedOncePerTurnPermission::ExilePlay => {
                    state.exile_play_permissions_used.insert(*source)
                }
                ResolvedOncePerTurnPermission::ExileCast => {
                    state.exile_cast_permissions_used.insert(*source)
                }
                ResolvedOncePerTurnPermission::TopOfLibraryCast => {
                    state.top_of_library_cast_permissions_used.insert(*source)
                }
            };
            if !inserted {
                return Err(
                    ResolvedLedgerEditReplayInvariantError::PermissionAlreadyConsumed(*permission),
                );
            }
        }
    }
    Ok(())
}

/// One tracked set's row as the four keyed maps hold it, causes and origins sorted by object id.
pub(crate) fn tracked_set_row(state: &GameState, set: TrackedSetId) -> TrackedSetRow {
    fn sorted<V: Copy>(map: &im::HashMap<ObjectId, V>) -> Vec<(ObjectId, V)> {
        let mut pairs: Vec<_> = map.iter().map(|(id, value)| (*id, *value)).collect();
        pairs.sort_unstable_by_key(|(id, _)| *id);
        pairs
    }
    TrackedSetRow {
        members: state.tracked_object_sets.get(&set).cloned(),
        causes: state.tracked_set_member_causes.get(&set).map(sorted),
        origins: state.tracked_set_member_origins.get(&set).map(sorted),
        participants: state.tracked_set_participants.get(&set).cloned(),
    }
}

/// CR 608.2c: the one live writer of a tracked set. Applies `edit` to a copy of `set`'s row and,
/// when the row changed, applies and journals the rewrite.
pub(crate) fn rewrite_tracked_set(
    state: &mut GameState,
    set: TrackedSetId,
    edit: impl FnOnce(&mut TrackedSetRow),
) {
    let expected_old = tracked_set_row(state, set);
    let mut resulting = expected_old.clone();
    edit(&mut resulting);
    if resulting == expected_old {
        return;
    }
    resolve_and_apply_ledger_edit(
        state,
        ResolvedLedgerEdit::TrackedSet {
            set,
            expected_old: Box::new(expected_old),
            resulting: Box::new(resulting),
        },
    )
    .expect("a rewrite built from the live row applies to it");
}

fn history_len(len: usize) -> Result<u32, ResolvedLedgerEditReplayInvariantError> {
    let len =
        u32::try_from(len).map_err(|_| ResolvedLedgerEditReplayInvariantError::CounterOverflow)?;
    (len != u32::MAX)
        .then_some(len)
        .ok_or(ResolvedLedgerEditReplayInvariantError::CounterOverflow)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::game_object::GameObject;
    use crate::types::ability::{TriggerDefinition, TriggerDefinitionOccurrenceRef, TriggerEntry};
    use crate::types::identifiers::ObjectId;
    use crate::types::player::PlayerId;
    use crate::types::resolved_commands::{ResolvedCommandOrdinal, RulesExecutionNodeRef};
    use crate::types::triggers::TriggerMode;
    use crate::types::zones::Zone;
    use crate::types::CardId;

    /// A retract withdraws one recorded tap and removes the entry at
    /// zero; it refuses a tally with nothing to withdraw and leaves it
    /// unchanged. Recording still increases the same key.
    #[test]
    fn retract_turn_tally_withdraws_one_and_refuses_an_empty_tally() {
        let mut state = GameState::new_two_player(7);
        let object = ObjectIncarnationRef::of(ObjectId(9), 4);
        let tally = ResolvedTurnTally::ObjectTapped { object };
        record_turn_tally(&mut state, tally.clone()).expect("first tap");
        record_turn_tally(&mut state, tally.clone()).expect("second tap");
        assert_eq!(state.object_tap_count_this_turn.get(&object), Some(&2));

        retract_turn_tally(&mut state, tally.clone()).expect("one tap is withdrawn");
        assert_eq!(state.object_tap_count_this_turn.get(&object), Some(&1));
        retract_turn_tally(&mut state, tally.clone()).expect("the last tap is withdrawn");
        assert!(
            !state.object_tap_count_this_turn.contains_key(&object),
            "a tally withdrawn to zero has no entry"
        );

        let before = state.object_tap_count_this_turn.clone();
        assert_eq!(
            retract_turn_tally(&mut state, tally.clone()),
            Err(ResolvedLedgerEditReplayInvariantError::CounterUnderflow)
        );
        assert_eq!(state.object_tap_count_this_turn, before);

        record_turn_tally(&mut state, tally).expect("a later tap");
        assert_eq!(state.object_tap_count_this_turn.get(&object), Some(&1));
    }

    #[test]
    fn record_spell_cast_returns_zero_based_per_caster_turn_occurrences() {
        let mut state = GameState::new_two_player(7);
        let object = GameObject::new(
            ObjectId(71),
            CardId(71),
            PlayerId(0),
            "Coordinate Test".to_string(),
            Zone::Stack,
        );
        let record = crate::game::restrictions::spell_cast_record_for(
            &object,
            Zone::Hand,
            crate::types::game_state::CastingVariant::Normal,
            false,
        );

        let first = record_spell_cast(&mut state, PlayerId(0), record.clone())
            .expect("first cast is recorded");
        let second = record_spell_cast(&mut state, PlayerId(0), record.clone())
            .expect("second cast is recorded");
        let other = record_spell_cast(&mut state, PlayerId(1), record)
            .expect("other player's first cast is recorded");

        assert_eq!(
            first,
            CastOccurrence {
                caster: PlayerId(0),
                turn_journal_index: 0
            }
        );
        assert_eq!(
            second,
            CastOccurrence {
                caster: PlayerId(0),
                turn_journal_index: 1
            }
        );
        assert_eq!(
            other,
            CastOccurrence {
                caster: PlayerId(1),
                turn_journal_index: 0
            }
        );
        assert_eq!(state.spells_cast_this_turn_by_player[&PlayerId(0)].len(), 2);
        assert_eq!(state.spells_cast_this_turn_by_player[&PlayerId(1)].len(), 1);

        let before_turn = state.spells_cast_this_turn;
        let before_game = state.spells_cast_this_game.clone();
        let before_turn_history = state.spells_cast_this_turn_by_player.clone();
        let before_game_history = state.spells_cast_this_game_by_player.clone();
        let before_journal = state.resolved_rules_journal.entries().len();
        assert_eq!(
            history_len(u32::MAX as usize),
            Err(ResolvedLedgerEditReplayInvariantError::CounterOverflow)
        );
        assert_eq!(state.spells_cast_this_turn, before_turn);
        assert_eq!(state.spells_cast_this_game, before_game);
        assert_eq!(state.spells_cast_this_turn_by_player, before_turn_history);
        assert_eq!(state.spells_cast_this_game_by_player, before_game_history);
        assert_eq!(state.resolved_rules_journal.entries().len(), before_journal);
    }

    #[test]
    fn spell_cast_tally_counts_past_255_and_refuses_overflow() {
        let mut state = GameState::new_two_player(7);
        let object = GameObject::new(
            ObjectId(71),
            CardId(71),
            PlayerId(0),
            "Tally Test".to_string(),
            Zone::Stack,
        );
        let record = crate::game::restrictions::spell_cast_record_for(
            &object,
            Zone::Hand,
            crate::types::game_state::CastingVariant::Normal,
            false,
        );

        state.spells_cast_this_turn = 255;
        record_spell_cast(&mut state, PlayerId(0), record.clone()).expect("the 256th cast");
        assert_eq!(state.spells_cast_this_turn, 256);

        state.spells_cast_this_turn = u32::MAX;
        let before_game = state.spells_cast_this_game.clone();
        let before_turn_history = state.spells_cast_this_turn_by_player.clone();
        let before_game_history = state.spells_cast_this_game_by_player.clone();
        let commands = |state: &GameState| {
            state
                .resolved_rules_journal
                .entries()
                .iter()
                .filter(|entry| entry.command.is_some())
                .count()
        };
        let before_commands = commands(&state);
        assert_eq!(
            record_spell_cast(&mut state, PlayerId(0), record),
            Err(ResolvedLedgerEditReplayInvariantError::CounterOverflow)
        );
        assert_eq!(state.spells_cast_this_turn, u32::MAX);
        assert_eq!(state.spells_cast_this_game, before_game);
        assert_eq!(state.spells_cast_this_turn_by_player, before_turn_history);
        assert_eq!(state.spells_cast_this_game_by_player, before_game_history);
        assert_eq!(commands(&state), before_commands);
    }

    /// CR 601.2i + CR 603.4: every finalized cast opens the since-window of
    /// each player for whom the caster is an opponent ("since your last turn
    /// ended" readers). The caster's own window is untouched by their own
    /// cast.
    #[test]
    fn record_spell_cast_opens_opponents_since_windows_only() {
        let mut state = GameState::new_two_player(7);
        let object = GameObject::new(
            ObjectId(71),
            CardId(71),
            PlayerId(1),
            "Window Test".to_string(),
            Zone::Stack,
        );
        let record = crate::game::restrictions::spell_cast_record_for(
            &object,
            Zone::Hand,
            crate::types::game_state::CastingVariant::Normal,
            false,
        );

        record_spell_cast(&mut state, PlayerId(1), record.clone())
            .expect("opponent cast is recorded");
        assert_eq!(
            state.players[0].opponent_spells_cast_since_own_last_turn, 1,
            "opponent's cast must open the controller's window"
        );
        assert_eq!(
            state.players[1].opponent_spells_cast_since_own_last_turn, 0,
            "caster's own window must be untouched by their own cast"
        );

        record_spell_cast(&mut state, PlayerId(0), record).expect("controller cast is recorded");
        assert_eq!(
            state.players[1].opponent_spells_cast_since_own_last_turn, 1,
            "controller's cast must open the opponent's window"
        );
        assert_eq!(
            state.players[0].opponent_spells_cast_since_own_last_turn, 1,
            "controller's window must be unchanged by their own cast"
        );
    }

    #[test]
    fn max_times_replay_resolves_recipient_key() {
        let object_id = ObjectId(1);
        let mut state = GameState::new_two_player(42);
        let mut object = GameObject::new(
            object_id,
            CardId(1),
            PlayerId(0),
            "Granted trigger".to_string(),
            Zone::Battlefield,
        );
        let entry = TriggerEntry::new(
            TriggerDefinitionOccurrenceRef::Printed {
                base_set: object.trigger_base_set_instance,
                printed_index: 0,
            },
            TriggerDefinition::new(TriggerMode::Attacks),
        );
        let trigger = object.trigger_definition_ref(&entry);
        object.trigger_definitions.push(entry);
        state.objects.insert(object_id, object);
        state
            .trigger_fire_counts_this_turn
            .insert(trigger.clone(), 2);

        let command = ResolvedLedgerEditCommand {
            edit: ResolvedLedgerEdit::TriggerFired {
                trigger: trigger.clone(),
                edit: ResolvedTriggerLedgerEdit::MaxTimesPerTurn { expected_old: 2 },
            },
            cause: RulesExecutionNodeRef::Proposal(ResolvedCommandOrdinal(0)),
        };

        apply_resolved_ledger_edit(&mut state, &command).expect("legacy replay resolves grant key");
        assert_eq!(
            state.trigger_fire_counts_this_turn.get(&trigger).copied(),
            Some(3)
        );
        assert_eq!(state.trigger_fire_counts_this_turn.len(), 1);
    }

    /// CR 603.2h: the indicated-action fact is one (definition, player) pair per turn; a
    /// second record of the same pair is a replay invariant violation, not a silent no-op.
    #[test]
    fn indicated_action_taken_records_once_per_definition_and_player() {
        let mut state = GameState::new_two_player(42);
        let mut object = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Indicated action source".to_string(),
            Zone::Battlefield,
        );
        let entry = TriggerEntry::new(
            TriggerDefinitionOccurrenceRef::Printed {
                base_set: object.trigger_base_set_instance,
                printed_index: 0,
            },
            TriggerDefinition::new(TriggerMode::ChangesZone),
        );
        let trigger = object.trigger_definition_ref(&entry);
        object.trigger_definitions.push(entry);
        state.objects.insert(ObjectId(1), object);
        let edit = ResolvedTriggerLedgerEdit::IndicatedActionTaken {
            player: PlayerId(0),
        };

        assert!(state.trigger_indicated_actions_this_turn.is_empty());
        record_trigger_fired(&mut state, trigger.clone(), edit.clone())
            .expect("first indicated action records");
        assert_eq!(
            *state.trigger_indicated_actions_this_turn,
            std::collections::HashSet::from([(trigger.clone(), PlayerId(0))])
        );
        assert!(
            state.triggers_fired_this_turn.is_empty(),
            "the indicated-action fact is not a firing"
        );
        assert_eq!(
            record_trigger_fired(&mut state, trigger, edit),
            Err(ResolvedLedgerEditReplayInvariantError::TriggerAlreadyRecorded)
        );
        assert_eq!(state.trigger_indicated_actions_this_turn.len(), 1);
    }

    fn activation_source(state: &mut GameState) -> ObjectId {
        let id = ObjectId(81);
        state.objects.insert(
            id,
            GameObject::new(
                id,
                CardId(81),
                PlayerId(0),
                "Journal Source".to_string(),
                Zone::Battlefield,
            ),
        );
        // CR 602.5c: the source holds a real printed ability so the tests
        // derive the same per-instance key the production record path uses.
        let ability = crate::types::ability::AbilityDefinition::new(
            crate::types::ability::AbilityKind::Activated,
            crate::types::ability::Effect::Draw {
                count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                target: crate::types::ability::TargetFilter::Controller,
            },
        );
        std::sync::Arc::make_mut(&mut state.objects.get_mut(&id).expect("just inserted").abilities)
            .push(ability);
        id
    }

    /// CR 602.5c: the production key for the source's printed ability at index
    /// 0 — the same derivation `record_ability_activation` uses.
    fn usage_key(state: &GameState, source: ObjectId) -> AbilityUsageKey {
        crate::game::restrictions::ability_usage_key(state, source, 0)
            .expect("the source holds its printed ability")
    }

    fn activation_command(
        key: AbilityUsageKey,
        expected_count: u32,
        record: Option<AbilityActivationRecord>,
        expected_turn_history_len: Option<u32>,
    ) -> ResolvedLedgerEditCommand {
        ResolvedLedgerEditCommand {
            edit: ResolvedLedgerEdit::AbilityActivated {
                key,
                expected_turn_count: expected_count,
                expected_game_count: expected_count,
                record: record.map(Box::new),
                expected_turn_history_len,
            },
            cause: RulesExecutionNodeRef::Proposal(ResolvedCommandOrdinal(0)),
        }
    }

    fn journal_record(state: &GameState, source: ObjectId) -> AbilityActivationRecord {
        crate::game::casting::capture_activation_record_from(
            state,
            PlayerId(0),
            source,
            None,
            &[crate::types::ability::TargetRef::Player(PlayerId(1))],
        )
        .expect("the source exists")
    }

    /// CR 602.2 + CR 601.2i: a replayed activation with its record appends
    /// exactly that record, and a stale history length is refused whole.
    #[test]
    fn activation_replay_appends_its_record_and_refuses_a_stale_history_length() {
        let mut state = GameState::new_two_player(7);
        let source = activation_source(&mut state);
        let key = usage_key(&state, source);
        let record = journal_record(&state, source);
        apply_resolved_ledger_edit(
            &mut state,
            &activation_command(key.clone(), 0, Some(record.clone()), Some(0)),
        )
        .expect("a paired record replays");
        assert_eq!(
            state.abilities_activated_this_turn_by_player[&PlayerId(0)]
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            vec![record.clone()]
        );
        assert_eq!(state.activated_abilities_this_turn[&key], 1);

        let before = state.clone();
        assert_eq!(
            apply_resolved_ledger_edit(
                &mut state,
                &activation_command(key, 1, Some(record), Some(0)),
            ),
            Err(ResolvedLedgerEditReplayInvariantError::AbilityActivationPreconditionMismatch)
        );
        assert!(state == before, "a refused replay changes nothing");
    }

    /// A legacy `AbilityActivated` (recorded before the journal existed)
    /// carries neither half and still advances the counters, but appends no
    /// journal row: nothing is invented for an activation whose facts were
    /// never captured.
    #[test]
    fn a_legacy_activation_replay_appends_no_journal_row() {
        let mut state = GameState::new_two_player(7);
        let source = activation_source(&mut state);
        let key = usage_key(&state, source);
        apply_resolved_ledger_edit(&mut state, &activation_command(key.clone(), 0, None, None))
            .expect("a legacy command replays");
        assert_eq!(state.activated_abilities_this_turn[&key], 1);
        assert_eq!(state.activated_abilities_this_game[&key], 1);
        assert!(
            state.abilities_activated_this_turn_by_player.is_empty(),
            "no journal row from a legacy command"
        );
    }

    /// r5c #4: only `(None, None)` and `(Some, Some)` are well-formed. Either
    /// half alone is refused at apply, before any counter moves.
    #[test]
    fn a_half_present_activation_record_pair_is_refused_at_apply() {
        let mut state = GameState::new_two_player(7);
        let source = activation_source(&mut state);
        let key = usage_key(&state, source);
        let record = journal_record(&state, source);
        for (label, command) in [
            (
                "record without length",
                activation_command(key.clone(), 0, Some(record.clone()), None),
            ),
            (
                "length without record",
                activation_command(key.clone(), 0, None, Some(0)),
            ),
        ] {
            let before = state.clone();
            assert_eq!(
                apply_resolved_ledger_edit(&mut state, &command),
                Err(ResolvedLedgerEditReplayInvariantError::AbilityActivationPreconditionMismatch),
                "{label}"
            );
            assert!(state == before, "{label}: nothing changes");
        }
    }

    /// CR 602.2: a record for a different source than the command counts is
    /// refused at apply, before any counter moves.
    #[test]
    fn an_activation_record_for_another_source_is_refused_at_apply() {
        let mut state = GameState::new_two_player(7);
        let source = activation_source(&mut state);
        let key = usage_key(&state, source);
        let mut record = journal_record(&state, source);
        apply_resolved_ledger_edit(
            &mut state,
            &activation_command(key.clone(), 0, Some(record.clone()), Some(0)),
        )
        .expect("reach guard: the matching record replays");
        record.source = ObjectId(source.0 + 1);
        let before = state.clone();
        assert_eq!(
            apply_resolved_ledger_edit(
                &mut state,
                &activation_command(key, 1, Some(record), Some(1)),
            ),
            Err(ResolvedLedgerEditReplayInvariantError::AbilityActivationPreconditionMismatch)
        );
        assert!(state == before, "nothing changes");
    }

    fn tracked_set_command(
        set: TrackedSetId,
        expected_old: TrackedSetRow,
        resulting: TrackedSetRow,
    ) -> ResolvedLedgerEditCommand {
        ResolvedLedgerEditCommand {
            edit: ResolvedLedgerEdit::TrackedSet {
                set,
                expected_old: Box::new(expected_old),
                resulting: Box::new(resulting),
            },
            cause: RulesExecutionNodeRef::Proposal(ResolvedCommandOrdinal(0)),
        }
    }

    fn tracked_set_rewrites(state: &GameState) -> Vec<(TrackedSetId, TrackedSetRow)> {
        state
            .resolved_rules_journal
            .entries()
            .iter()
            .filter_map(|entry| match &entry.command {
                Some(crate::types::resolved_commands::ResolvedRulesCommand::LedgerEdit(
                    ResolvedLedgerEditCommand {
                        edit: ResolvedLedgerEdit::TrackedSet { set, resulting, .. },
                        ..
                    },
                )) => Some((*set, resulting.as_ref().clone())),
                _ => None,
            })
            .collect()
    }

    /// CR 608.2c: a tracked-set rewrite applies only onto the row it expects, writes all four
    /// maps from its resulting row, and lifts the allocator past the set it names.
    #[test]
    fn a_tracked_set_rewrite_applies_only_onto_its_expected_row() {
        use crate::types::ability::ThisWayCause;
        use crate::types::game_state::TrackedMemberOrigin;
        let mut state = GameState::new_two_player(7);
        let set = TrackedSetId(5);
        let row = TrackedSetRow {
            members: Some(vec![ObjectId(3), ObjectId(4)]),
            causes: Some(vec![(ObjectId(3), ThisWayCause::Exiled)]),
            origins: Some(vec![(
                ObjectId(3),
                TrackedMemberOrigin {
                    departed_from: Some(Zone::Battlefield),
                    departure_incarnation: 1,
                },
            )]),
            participants: Some(vec![(PlayerId(1), ThisWayCause::Exiled)]),
        };
        let held = |state: &GameState| {
            [
                state.tracked_object_sets.contains_key(&set),
                state.tracked_set_member_causes.contains_key(&set),
                state.tracked_set_member_origins.contains_key(&set),
                state.tracked_set_participants.contains_key(&set),
            ]
        };

        let before = state.clone();
        assert_eq!(
            apply_resolved_ledger_edit(
                &mut state,
                &tracked_set_command(set, row.clone(), TrackedSetRow::default()),
            ),
            Err(ResolvedLedgerEditReplayInvariantError::TrackedSetRowMismatch(set))
        );
        assert!(state == before, "a mismatched rewrite changes nothing");

        assert_eq!(
            apply_resolved_ledger_edit(
                &mut state,
                &tracked_set_command(set, TrackedSetRow::default(), row.clone()),
            ),
            Ok(())
        );
        assert_eq!(held(&state), [true; 4]);
        assert_eq!(tracked_set_row(&state, set), row);
        assert_eq!(state.next_tracked_set_id, 6);

        assert_eq!(
            apply_resolved_ledger_edit(
                &mut state,
                &tracked_set_command(set, row, TrackedSetRow::default()),
            ),
            Ok(())
        );
        assert_eq!(held(&state), [false; 4]);
    }

    /// CR 608.2c + CR 400.7j: a cause-stamped publication is one journaled rewrite of its set's
    /// whole row, members, causes and origins together; extending the chain set records one more,
    /// and a publication that changes nothing records nothing.
    #[test]
    fn a_cause_stamped_publication_records_one_rewrite_of_its_row() {
        use crate::game::effects::{publish_tracked_set, publish_tracked_set_with_causes};
        use crate::types::ability::ThisWayCause;
        let mut state = GameState::new_two_player(7);
        let exile = |state: &mut GameState, card: u64| {
            let id = crate::game::zones::create_object(
                state,
                CardId(card),
                PlayerId(0),
                format!("Exiled {card}"),
                Zone::Battlefield,
            );
            crate::game::zones::move_to_zone(state, id, Zone::Exile, &mut Vec::new());
            id
        };
        let exiled = [exile(&mut state, 1), exile(&mut state, 2)];
        let stamped = |ids: &[ObjectId]| -> Vec<(ObjectId, Option<ThisWayCause>)> {
            ids.iter()
                .map(|id| (*id, Some(ThisWayCause::Exiled)))
                .collect()
        };

        publish_tracked_set_with_causes(&mut state, stamped(&exiled));
        let set = state
            .chain_tracked_set_id
            .expect("the publication establishes the chain set");
        let rewrites = tracked_set_rewrites(&state);
        assert_eq!(rewrites.len(), 1, "{rewrites:?}");
        let (recorded, row) = &rewrites[0];
        assert_eq!(*recorded, set);
        assert_eq!(row.members, Some(exiled.to_vec()));
        assert_eq!(
            row.causes,
            Some(
                exiled
                    .iter()
                    .map(|id| (*id, ThisWayCause::Exiled))
                    .collect()
            )
        );
        assert_eq!(
            row.origins.as_ref().map(|origins| origins
                .iter()
                .map(|(id, origin)| (*id, origin.departed_from.unwrap()))
                .collect::<Vec<_>>()),
            Some(exiled.iter().map(|id| (*id, Zone::Battlefield)).collect())
        );
        assert_eq!(
            *row,
            tracked_set_row(&state, set),
            "the journal holds the live row"
        );

        let third = exile(&mut state, 3);
        publish_tracked_set_with_causes(&mut state, stamped(&[third]));
        let rewrites = tracked_set_rewrites(&state);
        assert_eq!(rewrites.len(), 2);
        assert_eq!(
            rewrites[1].1.members,
            Some(vec![exiled[0], exiled[1], third])
        );

        publish_tracked_set(&mut state, vec![exiled[0]]);
        assert_eq!(
            tracked_set_rewrites(&state).len(),
            2,
            "an unchanged row records nothing"
        );
    }
}
