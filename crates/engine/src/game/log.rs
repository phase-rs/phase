use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use crate::game::combat::AttackTarget;
use crate::game::game_object::{DisplaySource, GameObject, ObjectIdentityBindingExt};
use crate::game::match_flow::game_on_board;
use crate::game::planechase::PlanarDieFace;
use crate::types::ability::{AbilityTag, EffectKind, KeywordAction, TargetRef};
use crate::types::card::TokenImageRef;
use crate::types::contest::{ContestKind, ContestOutcome, ContestResult};
use crate::types::events::{
    ConjuredCardAudience, ConjuredCardName, GameEvent, LifeTotalReading, PlayerActionKind,
    StackResolutionOutcome,
};
use crate::types::game_state::{
    FaceState, GameState, StackEntryKind, StackObjectClass, StackReportDebt, ZoneChangeRecord,
};
use crate::types::identifiers::{ObjectId, ObjectIdentityBinding};
use crate::types::log::{
    GameLogEntry, LogBoundary, LogCategory, LogImportance, LogPresentation, LogRowKind, LogSegment,
    LogTone, LogVisibility,
};
use crate::types::mana::{ManaColor, ManaType};
use crate::types::phase::Phase;
use crate::types::player::{PlayerCounterKind, PlayerId};
use crate::types::resolved_commands::{PlayerLeaveMove, ResolvedRulesJournal};
use crate::types::stickers::StickerKind;
use crate::types::triggers::ExploredCard;
use crate::types::zones::Zone;

/// Resolve a batch of events into structured log entries.
/// Events that could leak hidden information are tagged for an explicit diagnostic opt-in.
///
/// `after` supplies the state context, including the game number. Event readings
/// such as a reported life total come from the event. `before` seeds the turn,
/// phase and ability-source names where the caller keeps the starting state
/// (the contest hosts pass the stepped state for both).
pub fn resolve_log_entries(
    events: &[GameEvent],
    before: &GameState,
    after: &GameState,
) -> Vec<GameLogEntry> {
    resolve_log_entries_inner(events, before, after, None)
}

pub(super) fn resolve_action_log_entries(
    events: &[GameEvent],
    before: &GameState,
    after: &GameState,
) -> Vec<GameLogEntry> {
    resolve_log_entries_inner(events, before, after, Some(0..0))
}

fn resolve_log_entries_inner(
    events: &[GameEvent],
    before: &GameState,
    after: &GameState,
    mut declarations: Option<Range<usize>>,
) -> Vec<GameLogEntry> {
    let has_game_start = events.iter().any(|event| {
        matches!(
            event,
            GameEvent::GameStarted | GameEvent::StartingPlayerContest { .. }
        )
    });
    let mut cursor = if has_game_start {
        LogCursor::pregame()
    } else {
        LogCursor {
            turn: before.turn_number,
            phase: before.phase,
        }
    };

    let batch = BatchIndex::new(events, after);
    // The game the batch's entries belong to: the one whose position the
    // batch left. A batch never spans two games: the one that ends a game
    // leaves the match between games, where the next game waits on the
    // sideboarding and begins with an action of its own. So the state the
    // batch left names the right game at both ends, including a contest
    // settle, whose host passes that state as `before` too.
    let game_number = game_on_board(after);
    // The gap to a matched hit cannot contain another loss, so one pending pair suffices.
    let mut pending_loss = None;
    events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| {
            cursor.apply(event);
            if let GameEvent::LifeChanged {
                player_id,
                amount,
                new_total,
                ..
            } = event
            {
                if let Some(damage_index) =
                    matching_player_damage(events, index, *player_id, *amount)
                {
                    pending_loss = Some((damage_index, *player_id, *amount, *new_total));
                    return None;
                }
            }
            let inherited_loss = pending_loss.take_if(|(damage_index, ..)| *damage_index == index);
            (!should_exclude_event(event)
                && !is_redundant_log_event(events, index)
                && batch.redundant_losses.binary_search(&index).is_err()
                && !is_player_leave_move(events, index, &batch)
                && !is_concealed_move(events, index, &batch, after))
            .then(|| {
                let preserve_public_departure_name = matches!(
                    event,
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(from),
                        record,
                        ..
                    } if departed_face_up(*from, record)
                        && arrived_face_down(&batch, *object_id, index, after)
                );
                let damage_life_suffix =
                    inherited_loss.and_then(|(_, player_id, amount, new_total)| {
                        life_total_suffix(after, player_id, amount, new_total)
                    });
                let mut segments = format_segments_inner(
                    event,
                    before,
                    after,
                    &batch,
                    index,
                    preserve_public_departure_name,
                    damage_life_suffix,
                );
                name_ability_entries_by_source(&mut segments, before, after);
                // CR 406.3 + CR 701.24a: a later face-down departure of the same
                // object in this batch (a shuffled face-down pile manifested or
                // cloaked) clears the name, so the public row cannot tie the card
                // to the face-down permanent it became.
                name_at_event_time(&mut segments, event, &batch, index + 1);
                let token_image_ref = first_named_token_image(&segments, &batch, index + 1, after);
                match (declarations.as_mut(), event) {
                    (Some(range), GameEvent::BecomesTarget { .. }) => {
                        if range.start == range.end {
                            range.start = index;
                        }
                        range.end = index + 1;
                    }
                    (
                        Some(range),
                        GameEvent::SpellCast {
                            object_id,
                            controller,
                            cast_incarnation,
                            ..
                        },
                    ) if range.start != range.end => {
                        // Payment may follow the declaration, but never split its run.
                        let run = &events[std::mem::take(range)];
                        if let Some(spell) = after.objects.get(object_id).filter(|spell| {
                            spell.zone == Zone::Stack
                                && Some(spell.incarnation) == *cast_incarnation
                                && named_face(spell)
                        }) {
                            append_cast_targets(
                                &mut segments,
                                spell,
                                *controller,
                                run,
                                before,
                                after,
                                &batch,
                            );
                        }
                    }
                    _ => {}
                }
                (!segments.is_empty()).then(|| GameLogEntry {
                    seq: 0, // Assigned by frontend
                    game_number,
                    turn: cursor.turn,
                    phase: cursor.phase,
                    category: categorize(event),
                    segments,
                    presentation: presentation(event),
                    token_image_ref,
                })
            })?
        })
        .collect()
}

/// Find the source-aware row that can stand in for a derivative life loss.
/// Toxic's poison event and its replacement bookkeeping may sit between the
/// loss and hit; an `EffectResolved` or any other event ends the match.
fn matching_player_damage(
    events: &[GameEvent],
    loss_index: usize,
    player_id: PlayerId,
    amount: i32,
) -> Option<usize> {
    // CR 120.3a: the loss repeats its damage only when both amounts are exact and
    // equal. A `LifeChanged` amount at the `i32` clamp may stand for a larger loss.
    let magnitude = amount.unsigned_abs();
    if amount >= 0 || magnitude >= i32::MAX.unsigned_abs() {
        return None;
    }

    let mut poison_seen = false;
    for (index, event) in events.iter().enumerate().skip(loss_index + 1) {
        match event {
            GameEvent::ReplacementApplied { .. } => {}
            GameEvent::PlayerCounterChanged {
                player,
                counter_kind: PlayerCounterKind::Poison,
                delta,
            } if !poison_seen && *player == player_id && *delta > 0 => {
                poison_seen = true;
            }
            GameEvent::DamageDealt {
                target: TargetRef::Player(damaged_player),
                amount: damage,
                ..
            } if *damaged_player == player_id && *damage == magnitude => return Some(index),
            _ => break,
        }
    }
    None
}

/// Suppress rows already narrated by their source-aware hits or specific events.
fn is_redundant_log_event(events: &[GameEvent], index: usize) -> bool {
    match events.get(index) {
        Some(GameEvent::CombatDamageDealtToPlayer {
            player_id,
            source_amounts,
            ..
        }) => {
            let group_start = events[..index]
                .iter()
                .rposition(|event| {
                    matches!(
                        event,
                        GameEvent::CombatDamageDealtToPlayer {
                            player_id: previous_player,
                            ..
                        } if previous_player == player_id
                    )
                })
                .map_or(0, |previous_summary| previous_summary + 1);
            let mut source_rows = events[group_start..index]
                .iter()
                .filter_map(|event| match event {
                    GameEvent::DamageDealt {
                        source_id,
                        target: TargetRef::Player(damaged_player),
                        amount,
                        is_combat: true,
                        ..
                    } if damaged_player == player_id => Some((*source_id, *amount)),
                    _ => None,
                })
                .collect::<Vec<_>>();

            !source_amounts.is_empty()
                && source_amounts.iter().all(|summary_row| {
                    let Some(matched) = source_rows
                        .iter()
                        .position(|source_row| source_row == summary_row)
                    else {
                        return false;
                    };
                    source_rows.remove(matched);
                    true
                })
        }
        // The resolver emits the grant immediately before its completion.
        // A continuous-effect carrier emits only the completion.
        Some(GameEvent::EffectResolved {
            kind: EffectKind::CreateEmblem,
            ..
        }) => index > 0 && matches!(events[index - 1], GameEvent::EmblemCreated { .. }),
        // A tagged activation is narrated once, by its immediately following keyword event.
        Some(GameEvent::AbilityActivated {
            player_id,
            source_id,
            ..
        }) => matches!(
            events.get(index + 1),
            Some(GameEvent::KeywordAbilityActivated {
                player_id: keyword_player,
                source_id: keyword_source,
                ..
            }) if keyword_player == player_id && keyword_source == source_id
        ),
        _ => false,
    }
}

/// A batch `ZoneChanged` as (position, origin, record).
type BatchMove<'a> = (usize, Option<Zone>, &'a ZoneChangeRecord);

/// Batch look-ups gathered once, so no per-event check rescans the batch, the journal or the turn's
/// moves.
struct BatchIndex<'a> {
    /// Each object's moves, ascending by position.
    moves: HashMap<ObjectId, Vec<BatchMove<'a>>>,
    /// Each time an object was turned over, as (position, the state it was turned to), ascending
    /// by position.
    turnings: HashMap<ObjectId, Vec<(usize, FaceState)>>,
    turn_starts: Vec<usize>,
    eliminations: Vec<(usize, PlayerId)>,
    redundant_losses: Vec<usize>,
    journal: &'a ResolvedRulesJournal,
    turn_moves: &'a im::Vector<ZoneChangeRecord>,
    /// Each object's last move of the turn, gathered from `turn_moves` when a row first needs it.
    last_turn_moves: OnceCell<HashMap<ObjectId, &'a ZoneChangeRecord>>,
}

impl<'a> BatchIndex<'a> {
    fn new(events: &'a [GameEvent], state: &'a GameState) -> Self {
        let mut batch = Self {
            moves: HashMap::new(),
            turnings: HashMap::new(),
            turn_starts: Vec::new(),
            eliminations: Vec::new(),
            redundant_losses: Vec::new(),
            journal: &state.resolved_rules_journal,
            turn_moves: &state.zone_changes_this_turn,
            last_turn_moves: OnceCell::new(),
        };
        let mut losses = HashSet::new();
        let mut lost_sides = BTreeSet::new();
        for (position, event) in events.iter().enumerate() {
            match event {
                GameEvent::ZoneChanged {
                    object_id,
                    from,
                    record,
                    ..
                } => batch.moves.entry(*object_id).or_default().push((
                    position,
                    *from,
                    record.as_ref(),
                )),
                GameEvent::TurnedFaceUp { object_id, .. } => batch
                    .turnings
                    .entry(*object_id)
                    .or_default()
                    .push((position, FaceState::FaceUp)),
                GameEvent::TurnedFaceDown { object_id } => batch
                    .turnings
                    .entry(*object_id)
                    .or_default()
                    .push((position, FaceState::FaceDown)),
                GameEvent::TurnStarted { .. } => batch.turn_starts.push(position),
                GameEvent::PlayerLost { player_id, .. } => {
                    losses.insert(*player_id);
                    // CR 810.8a: players who share a life total lose as one side.
                    let side = super::topology::shared_life_dedup_key(state, *player_id);
                    if !lost_sides.insert(side) {
                        batch.redundant_losses.push(position);
                    }
                }
                GameEvent::PlayerEliminated { player_id } => {
                    batch.eliminations.push((position, *player_id));
                    if losses.remove(player_id) {
                        batch.redundant_losses.push(position);
                    }
                }
                _ => {}
            }
        }
        batch
    }

    fn next_move(&self, object_id: ObjectId, from_index: usize) -> Option<&BatchMove<'a>> {
        let moves = self.moves.get(&object_id)?;
        moves.get(moves.partition_point(|&(position, ..)| position < from_index))
    }

    /// Whether the object's next turning from `from_index` on turns it face up. Only a face-down
    /// object is turned face up, so it was face down until then.
    fn is_turned_face_up_next(&self, object_id: ObjectId, from_index: usize) -> bool {
        self.turnings.get(&object_id).is_some_and(|turnings| {
            let next = turnings.partition_point(|&(position, _)| position < from_index);
            matches!(turnings.get(next), Some((_, FaceState::FaceUp)))
        })
    }

    /// The record of the object's last move from the battlefield in this batch.
    fn last_battlefield_departure(&self, object_id: ObjectId) -> Option<&'a ZoneChangeRecord> {
        self.moves
            .get(&object_id)?
            .iter()
            .rev()
            .find_map(|&(_, from, record)| (from == Some(Zone::Battlefield)).then_some(record))
    }

    /// What `game_state::terminal_battlefield_departure_row` answers, without a scan per object:
    /// the object's last move of the turn, if that move left the battlefield.
    fn terminal_turn_departure(&self, object_id: ObjectId) -> Option<&'a ZoneChangeRecord> {
        self.last_turn_moves
            .get_or_init(|| {
                self.turn_moves
                    .iter()
                    .map(|record| (record.object_id, record))
                    .collect()
            })
            .get(&object_id)
            .copied()
            .filter(|record| record.from_zone == Some(Zone::Battlefield))
    }

    /// CR 614.6: the record of the object's creation in this batch, if a replacement put it into
    /// another public zone instead of the battlefield (Hallowed Moonlight).
    fn creation_off_battlefield(&self, object_id: ObjectId) -> Option<&'a ZoneChangeRecord> {
        self.moves
            .get(&object_id)?
            .iter()
            .find_map(|&(_, from, record)| {
                let to = record.to_zone;
                (from.is_none() && to != Zone::Battlefield && to.is_public()).then_some(record)
            })
    }
}

fn departed_face_down(record: &ZoneChangeRecord) -> bool {
    record.departed_face_down()
}

/// CR 400.2 + CR 406.3 + CR 708.9: whether the card's face was public as it left `from`.
fn departed_face_up(from: Zone, record: &ZoneChangeRecord) -> bool {
    from.is_public()
        && (from == Zone::Battlefield
            || (from == Zone::Stack && record.to_zone != Zone::Battlefield)
            || !departed_face_down(record))
}

/// Face-down status in exile is applied after the move is recorded.
fn arrived_face_down(
    batch: &BatchIndex,
    object_id: ObjectId,
    index: usize,
    after: &GameState,
) -> bool {
    match batch.next_move(object_id, index + 1) {
        Some((_, _, record)) => departed_face_down(record),
        None => after
            .objects
            .get(&object_id)
            .is_some_and(|obj| obj.face_down),
    }
}

/// CR 400.2 + CR 406.3: a move is narrated only if the card was face up in a public zone on one
/// side of it.
fn is_concealed_move(
    events: &[GameEvent],
    index: usize,
    batch: &BatchIndex,
    after: &GameState,
) -> bool {
    let Some(GameEvent::ZoneChanged {
        object_id,
        from: Some(from),
        to,
        record,
    }) = events.get(index)
    else {
        return false;
    };
    !departed_face_up(*from, record)
        && !(to.is_public() && !arrived_face_down(batch, *object_id, index, after))
}

/// CR 800.4a: whether this hidden-origin move is the leaving-player sweep; the journal holding
/// that cause is cleared at each turn start, so a move that a later `TurnStarted` follows is
/// judged from the batch.
fn is_player_leave_move(events: &[GameEvent], index: usize, batch: &BatchIndex) -> bool {
    let Some(GameEvent::ZoneChanged {
        object_id,
        from: Some(from),
        to,
        record,
    }) = events.get(index)
    else {
        return false;
    };
    if from.is_public() {
        return false;
    }
    let next_turn_start = batch.turn_starts.get(
        batch
            .turn_starts
            .partition_point(|&position| position <= index),
    );
    match next_turn_start {
        // Also hides the owner's own face-up exile earlier in that turn segment, since the
        // journal that told them apart is gone.
        Some(&turn_start) => {
            *to == Zone::Exile
                && batch.eliminations.iter().any(|&(position, player_id)| {
                    player_id == record.owner && (index..turn_start).contains(&position)
                })
        }
        None => batch.journal.records_player_leave_move(&PlayerLeaveMove {
            object_id: *object_id,
            from: *from,
            to: *to,
            turn_zone_change_index: record.turn_zone_change_index,
        }),
    }
}

/// CR 400.7: a card's name can change as it moves, so a card cited before a later move in the
/// batch takes that move's recorded name, if the move left a public zone face up (CR 400.2); a
/// card that left one face down had no name (CR 406.3a).
///
/// CR 608.2b + CR 716.3b: a row about a spell or ability that didn't resolve already has the name
/// that fits the failure (`stack_failure_subject`), so a later move of the card (Stomp, then
/// Bonecrusher Giant) must not rename it.
///
/// A row about a named card already has its source's name from before the action
/// (`public_card_seg`), so a later move must not rename it either.
fn name_at_event_time(
    segments: &mut [LogSegment],
    event: &GameEvent,
    batch: &BatchIndex,
    from_index: usize,
) {
    let already_named = matches!(
        event,
        GameEvent::StackResolved { .. } | GameEvent::CardNamed { .. }
    );
    for segment in segments {
        let LogSegment::CardName { name, object_id } = segment else {
            continue;
        };
        if let Some(&(_, Some(from), record)) = batch.next_move(*object_id, from_index) {
            if departed_face_up(from, record) {
                if !already_named {
                    record.name.clone_into(name);
                }
            } else if from.is_public() {
                name.clear();
            }
        }
    }
}

/// The picture the board shows for the token `segments` names first. A later card's picture
/// would sit beside the wrong name, so only the first card counts.
///
/// CR 708.2 + CR 707.2: a face-down permanent has no name of its own, so a face-up copy of one
/// gets none from it. The object may still hold the hidden token's picture, so a blank name gets
/// none.
///
/// A row can take the name its token has after the batch, when a later event has turned it face up
/// (CR 708.8). So a token that was still face down at `from_index`, the position after the row's
/// event, gets none either.
fn first_named_token_image(
    segments: &[LogSegment],
    batch: &BatchIndex,
    from_index: usize,
    after: &GameState,
) -> Option<TokenImageRef> {
    let (name, object_id) = segments.iter().find_map(|segment| match segment {
        LogSegment::CardName { name, object_id } => Some((name.as_str(), *object_id)),
        _ => None,
    })?;
    if name.is_empty() || batch.is_turned_face_up_next(object_id, from_index) {
        return None;
    }
    let live = after.objects.get(&object_id);
    // CR 708.2 + CR 612.8: an effect can name a face-down permanent, so its name alone
    // doesn't make it public.
    if live.is_some_and(|object| !object.is_token || object.face_down) {
        return None;
    }
    let batch_departure = batch.last_battlefield_departure(object_id);
    // The batch's own record comes before the turn's: a turn that starts later in the batch
    // clears the turn's records.
    let turn_departure = || batch.terminal_turn_departure(object_id);
    let record = match live {
        Some(object) if object.zone == Zone::Battlefield => return live_token_image(object, name),
        // CR 400.2: a token in a hidden zone (a hand, a Horde library) shows only the picture it
        // publicly left the battlefield with in this batch.
        Some(object) if !object.zone.is_public() => batch_departure,
        // CR 704.5d: a token that left the battlefield stays in `objects` until state-based
        // actions remove it, already turned face up and with its own name back. So its departure
        // record, if there is one, decides instead of the object.
        Some(object) => match batch_departure.or_else(turn_departure) {
            None => return live_token_image(object, name),
            record => record,
        },
        None => batch_departure
            .or_else(|| batch.creation_off_battlefield(object_id))
            .or_else(turn_departure),
    };
    recorded_token_image(record?, name)
}

/// The picture the board shows for a live face-up token, if `name` names it.
fn live_token_image(object: &GameObject, name: &str) -> Option<TokenImageRef> {
    let shown = object.display_source == DisplaySource::Token && object.name == name;
    shown.then(|| object.token_image_ref.clone()).flatten()
}

/// The picture of a token as it was when `record` was made: as it left the battlefield, or as it
/// was created in another zone. `name` must name it.
/// CR 708.2 + CR 612.8: one that left face down gets none, even if an effect had named it.
fn recorded_token_image(record: &ZoneChangeRecord, name: &str) -> Option<TokenImageRef> {
    let context = record.trigger_source_context()?;
    // The board draws the card, not a token picture, for a token with a printed identity.
    let shown = context.is_token
        && context.printed_ref.is_none()
        && !departed_face_down(record)
        && context.lki.name == name;
    shown.then(|| context.lki.token_image_ref.clone()).flatten()
}

#[derive(Debug, Clone, Copy)]
struct LogCursor {
    turn: u32,
    phase: Phase,
}

impl LogCursor {
    fn pregame() -> Self {
        Self {
            turn: 0,
            phase: Phase::Untap,
        }
    }

    fn apply(&mut self, event: &GameEvent) {
        match event {
            GameEvent::GameStarted | GameEvent::StartingPlayerContest { .. } => {
                *self = Self::pregame()
            }
            GameEvent::TurnStarted { turn_number, .. } => {
                self.turn = *turn_number;
                self.phase = Phase::Untap;
            }
            GameEvent::PhaseChanged { phase } => self.phase = *phase,
            _ => {}
        }
    }
}

fn presentation(event: &GameEvent) -> LogPresentation {
    LogPresentation {
        importance: importance(event),
        tone: tone(event),
        boundary: boundary(event),
        visibility: visibility(event),
        kind: row_kind(event),
    }
}

fn importance(event: &GameEvent) -> LogImportance {
    match event {
        GameEvent::CardPredicateGuessMade { .. }
        | GameEvent::DebugActionUsed { .. }
        | GameEvent::DebugPermissionGranted { .. }
        | GameEvent::DebugPermissionRevoked { .. } => LogImportance::Diagnostic,
        GameEvent::GameStarted
        | GameEvent::GameOver { .. }
        | GameEvent::PlayerLost { .. }
        | GameEvent::PlayerEliminated { .. }
        | GameEvent::TurnStarted { .. }
        | GameEvent::SpellCast { .. }
        | GameEvent::SpellCopied { .. }
        | GameEvent::LandPlayed { .. }
        | GameEvent::AttackersDeclared { .. }
        | GameEvent::BlockersDeclared { .. }
        | GameEvent::DamageDealt { .. }
        | GameEvent::CombatDamageDealtToPlayer { .. }
        | GameEvent::LifeChanged { .. }
        | GameEvent::ManaBurn { .. }
        | GameEvent::CreatureDestroyed { .. }
        | GameEvent::PermanentSacrificed { .. }
        | GameEvent::TokenCreated { .. }
        | GameEvent::CardCopyCreated { .. }
        | GameEvent::ObjectConjured { .. } => LogImportance::Essential,
        GameEvent::PhaseChanged { .. }
        | GameEvent::PhaseChangedFor { .. }
        | GameEvent::AbilityActivated { .. }
        | GameEvent::NinjutsuActivated { .. }
        | GameEvent::KeywordAbilityActivated { .. }
        | GameEvent::CounterAdded { .. }
        | GameEvent::CounterRemoved { .. }
        | GameEvent::ControllerChanged { .. }
        | GameEvent::Transformed { .. }
        | GameEvent::Melded { .. }
        | GameEvent::Flipped { .. }
        | GameEvent::TurnedFaceUp { .. }
        | GameEvent::TurnedFaceDown { .. }
        | GameEvent::Discarded { .. }
        | GameEvent::Cycled { .. }
        | GameEvent::CardsRevealed { .. }
        | GameEvent::ChosenNumbersRevealed { .. }
        | GameEvent::BecomesTarget { .. }
        | GameEvent::ReplacementApplied { .. }
        | GameEvent::ExtraTurnCreated { .. }
        | GameEvent::PermanentPhasedOut { .. }
        | GameEvent::PermanentPhasedIn { .. }
        | GameEvent::PlayerPhasedOut { .. }
        | GameEvent::PlayerPhasedIn { .. }
        | GameEvent::Regenerated { .. }
        | GameEvent::DayNightChanged { .. }
        | GameEvent::CrimeCommitted { .. }
        | GameEvent::CascadeMissed { .. }
        | GameEvent::EmblemCreated { .. }
        | GameEvent::MonarchChanged { .. }
        | GameEvent::CityBlessingGained { .. }
        | GameEvent::DieRolled { result: Some(_), .. }
        | GameEvent::PlanarDieRolled { .. }
        | GameEvent::InitiativeTaken { .. }
        | GameEvent::CardNamed { .. }
        | GameEvent::PlayerCounterChanged {
            counter_kind: PlayerCounterKind::Poison | PlayerCounterKind::Rad
                | PlayerCounterKind::Experience,
            ..
        }
        | GameEvent::SpeedChanged { .. }
        // CR 309.4c: Entering a room fires that room's ability. Most entries are
        // automatic (single-arrow rooms, and the topmost room on entering a
        // dungeon), so the timeline is the only place a player learns which room
        // they landed in and what it does.
        | GameEvent::RoomEntered { .. }
        | GameEvent::ArmyAmassed { .. }
        | GameEvent::ShortcutRepetition { .. } => LogImportance::Context,
        // A countered spell or prevented damage is the decisive outcome of an
        // otherwise-visible action, so Timeline must not make that outcome
        // disappear behind the Details view.
        GameEvent::DamagePrevented { .. } | GameEvent::SpellCountered { .. } => {
            LogImportance::Context
        }
        GameEvent::StackResolved { outcome, .. } if narrate_stack_failure(*outcome) => {
            LogImportance::Context
        }
        // The remaining variants are deliberately listed rather than covered by a
        // wildcard. Adding a GameEvent must require an explicit presentation policy.
        // CR 701.17a + CR 701.17c: never narrated, because the paired `ZoneChanged`
        // already names the milled card and this event exists for mill triggers.
        GameEvent::Milled { .. }
        | GameEvent::LibraryPileDisclosed(_)
        | GameEvent::HiddenSearchViewed { .. }
        | GameEvent::PriorityPassed { .. }
        | GameEvent::Mutated { .. }
        | GameEvent::Augmented { .. }
        | GameEvent::XValueChosen { .. }
        | GameEvent::ZoneChanged { .. }
        | GameEvent::ManaAdded { .. }
        | GameEvent::TappedForMana { .. }
        | GameEvent::ManaAbilityProduced { .. }
        | GameEvent::ManaPoolEmptied { .. }
        | GameEvent::ManaRecolored { .. }
        | GameEvent::PermanentTapped { .. }
        | GameEvent::CreatureExerted { .. }
        | GameEvent::CreatureEnlisted { .. }
        | GameEvent::Explored { .. }
        | GameEvent::Foretold { .. }
        | GameEvent::BecameForetold { .. }
        | GameEvent::MulliganStarted
        | GameEvent::CardsDrawn { .. }
        | GameEvent::CardDrawn { .. }
        | GameEvent::PermanentUntapped { .. }
        | GameEvent::BecomesPlotted { .. }
        | GameEvent::StackPushed { .. }
        | GameEvent::AbilityTriggered { .. }
        | GameEvent::StackResolved { .. }
        // A cast cancellation has no narrated log entry.
        | GameEvent::SpellCastCancelled { .. }
        // CR 715.2: bookkeeping the engine publishes so meta-triggers can
        // observe a chapter ability finishing; the chapter's own effects carry
        // the player-visible signal.
        | GameEvent::SagaChapterAbilityResolved { .. }
        | GameEvent::DamageCleared { .. }
        | GameEvent::ResolutionHalted { .. }
        | GameEvent::ObjectIntensified { .. }
        | GameEvent::Evolved { .. }
        | GameEvent::Attached { .. }
        | GameEvent::Unattached { .. }
        | GameEvent::ContinuousEffectEnded { .. }
        | GameEvent::AttackerBecameBlocked { .. }
        | GameEvent::AttackerBecameBlockedByFilteredBlocker { .. }
        | GameEvent::CombatTaxPaid { .. }
        | GameEvent::CombatTaxDeclined { .. }
        | GameEvent::VehicleCrewed { .. }
        | GameEvent::Stationed { .. }
        | GameEvent::Saddled { .. }
        | GameEvent::CreatureSuspected { .. }
        | GameEvent::CreatureNoLongerSuspected { .. }
        | GameEvent::Detained { .. }
        | GameEvent::BecamePrepared { .. }
        | GameEvent::BecameUnprepared { .. }
        | GameEvent::CaseSolved { .. }
        | GameEvent::ClassLevelGained { .. }
        | GameEvent::PowerToughnessChanged { .. }
        | GameEvent::EffectResolved { .. }
        | GameEvent::EnduringStoryGained { .. }
        | GameEvent::DieRolled { result: None, .. }
        | GameEvent::DieRollIgnored { .. }
        | GameEvent::StartingPlayerContest { .. }
        | GameEvent::CoinFlipped { .. }
        | GameEvent::UnTellPerformed { .. }
        | GameEvent::PhraseSaid { .. }
        | GameEvent::GotchaSaid { .. }
        | GameEvent::ObjectTouched { .. }
        | GameEvent::RingTemptsYou { .. }
        | GameEvent::CreatureExploited { .. }
        | GameEvent::RoomDoorUnlocked { .. }
        | GameEvent::DungeonCompleted { .. }
        | GameEvent::Planeswalked { .. }
        | GameEvent::ChaosEnsued { .. }
        | GameEvent::SchemeSetInMotion { .. }
        | GameEvent::SchemeAbandoned { .. }
        | GameEvent::AttractionOpened { .. }
        | GameEvent::ContraptionAssembled { .. }
        | GameEvent::StickerPlaced { .. }
        | GameEvent::AttractionsRolledToVisit { .. }
        | GameEvent::AttractionVisited { .. }
        | GameEvent::ContraptionCranked { .. }
        | GameEvent::Firebend { .. }
        | GameEvent::Airbend { .. }
        | GameEvent::Earthbend { .. }
        | GameEvent::Waterbend { .. }
        | GameEvent::CompanionRevealed { .. }
        | GameEvent::CompanionMovedToHand { .. }
        | GameEvent::EnergyChanged { .. }
        | GameEvent::PlayerCounterChanged { counter_kind: PlayerCounterKind::Ticket, .. }
        | GameEvent::ManaExpended { .. }
        | GameEvent::PlayerPerformedAction { .. }
        | GameEvent::FaceDilemmaPlaced { .. }
        | GameEvent::Specialized { .. }
        | GameEvent::Clash { .. }
        | GameEvent::PhysicalContestStarted { .. }
        | GameEvent::PhysicalContestResolved { .. }
        | GameEvent::VoteCast { .. }
        | GameEvent::VoteResolved { .. } => LogImportance::Detail,
    }
}

fn tone(event: &GameEvent) -> LogTone {
    match event {
        GameEvent::CardPredicateGuessMade { .. }
        | GameEvent::DebugActionUsed { .. }
        | GameEvent::DebugPermissionGranted { .. }
        | GameEvent::DebugPermissionRevoked { .. } => LogTone::Diagnostic,
        GameEvent::LifeChanged { amount, .. } if *amount > 0 => LogTone::Positive,
        GameEvent::TokenCreated { .. }
        | GameEvent::ObjectConjured { .. }
        | GameEvent::CardCopyCreated { .. }
        | GameEvent::CityBlessingGained { .. }
        | GameEvent::EnduringStoryGained { .. }
        | GameEvent::EmblemCreated { .. }
        | GameEvent::MonarchChanged { .. }
        | GameEvent::InitiativeTaken { .. } => LogTone::Positive,
        GameEvent::DamageDealt { .. }
        | GameEvent::DamagePrevented { .. }
        | GameEvent::CreatureDestroyed { .. }
        | GameEvent::PermanentSacrificed { .. }
        | GameEvent::SpellCountered { .. }
        | GameEvent::PlayerLost { .. }
        | GameEvent::PlayerEliminated { .. } => LogTone::Negative,
        GameEvent::LifeChanged { amount, .. } if *amount < 0 => LogTone::Negative,
        // Mana burn only ever costs life.
        GameEvent::ManaBurn { .. } => LogTone::Negative,
        GameEvent::SpellCast { .. }
        | GameEvent::SpellCopied { .. }
        | GameEvent::AbilityActivated { .. }
        | GameEvent::NinjutsuActivated { .. }
        | GameEvent::KeywordAbilityActivated { .. }
        | GameEvent::AttackersDeclared { .. }
        | GameEvent::BlockersDeclared { .. }
        | GameEvent::AttackerBecameBlocked { .. }
        | GameEvent::AttackerBecameBlockedByFilteredBlocker { .. }
        | GameEvent::CombatTaxPaid { .. }
        | GameEvent::CombatTaxDeclined { .. }
        | GameEvent::CreatureExerted { .. }
        | GameEvent::CreatureEnlisted { .. }
        | GameEvent::SpeedChanged { .. }
        | GameEvent::ArmyAmassed { .. }
        | GameEvent::Explored { .. }
        | GameEvent::DieRolled { .. }
        | GameEvent::DieRollIgnored { .. }
        | GameEvent::CoinFlipped { .. }
        | GameEvent::UnTellPerformed { .. }
        | GameEvent::PhraseSaid { .. }
        | GameEvent::GotchaSaid { .. }
        | GameEvent::ObjectTouched { .. }
        | GameEvent::RingTemptsYou { .. }
        | GameEvent::Firebend { .. }
        | GameEvent::Airbend { .. }
        | GameEvent::Earthbend { .. }
        | GameEvent::Waterbend { .. }
        | GameEvent::Clash { .. }
        | GameEvent::CardNamed { .. }
        | GameEvent::PhysicalContestStarted { .. }
        | GameEvent::PhysicalContestResolved { .. }
        | GameEvent::VoteCast { .. }
        | GameEvent::VoteResolved { .. } => LogTone::Informational,
        // CR 701.17a + CR 701.17c: never narrated, because the paired `ZoneChanged`
        // already names the milled card and this event exists for mill triggers.
        GameEvent::Milled { .. }
        | GameEvent::LifeChanged { .. }
        | GameEvent::GameStarted
        | GameEvent::LibraryPileDisclosed(_)
        | GameEvent::HiddenSearchViewed { .. }
        | GameEvent::CreatureExploited { .. }
        | GameEvent::TurnStarted { .. }
        | GameEvent::ExtraTurnCreated { .. }
        | GameEvent::PhaseChanged { .. }
        | GameEvent::PhaseChangedFor { .. }
        | GameEvent::PriorityPassed { .. }
        | GameEvent::Mutated { .. }
        | GameEvent::Augmented { .. }
        | GameEvent::XValueChosen { .. }
        | GameEvent::ZoneChanged { .. }
        | GameEvent::ManaAdded { .. }
        | GameEvent::TappedForMana { .. }
        | GameEvent::ManaAbilityProduced { .. }
        | GameEvent::ManaPoolEmptied { .. }
        | GameEvent::ManaRecolored { .. }
        | GameEvent::PermanentTapped { .. }
        | GameEvent::Foretold { .. }
        | GameEvent::BecameForetold { .. }
        | GameEvent::MulliganStarted
        | GameEvent::CardsDrawn { .. }
        | GameEvent::CardDrawn { .. }
        | GameEvent::PermanentUntapped { .. }
        | GameEvent::PermanentPhasedOut { .. }
        | GameEvent::PermanentPhasedIn { .. }
        | GameEvent::PlayerPhasedOut { .. }
        | GameEvent::PlayerPhasedIn { .. }
        | GameEvent::BecomesPlotted { .. }
        | GameEvent::LandPlayed { .. }
        | GameEvent::StackPushed { .. }
        | GameEvent::AbilityTriggered { .. }
        | GameEvent::StackResolved { .. }
        // CR 734.1: undoing a cast is neutral bookkeeping, not damage or loss.
        | GameEvent::SpellCastCancelled { .. }
        // CR 715.2: neither good nor bad news on its own — the drain or token
        // the observing trigger produces is what carries tone.
        | GameEvent::SagaChapterAbilityResolved { .. }
        | GameEvent::Discarded { .. }
        | GameEvent::Cycled { .. }
        | GameEvent::DamageCleared { .. }
        | GameEvent::GameOver { .. }
        | GameEvent::ResolutionHalted { .. }
        | GameEvent::ShortcutRepetition { .. }
        | GameEvent::CounterAdded { .. }
        | GameEvent::ObjectIntensified { .. }
        | GameEvent::Evolved { .. }
        | GameEvent::CounterRemoved { .. }
        | GameEvent::ControllerChanged { .. }
        | GameEvent::EffectResolved { .. }
        | GameEvent::Attached { .. }
        | GameEvent::Unattached { .. }
        | GameEvent::ContinuousEffectEnded { .. }
        | GameEvent::BecomesTarget { .. }
        | GameEvent::VehicleCrewed { .. }
        | GameEvent::Stationed { .. }
        | GameEvent::Saddled { .. }
        | GameEvent::ReplacementApplied { .. }
        | GameEvent::Transformed { .. }
        | GameEvent::Melded { .. }
        | GameEvent::Flipped { .. }
        | GameEvent::Specialized { .. }
        | GameEvent::DayNightChanged { .. }
        | GameEvent::TurnedFaceUp { .. }
        | GameEvent::TurnedFaceDown { .. }
        | GameEvent::CardsRevealed { .. }
        | GameEvent::ChosenNumbersRevealed { .. }
        | GameEvent::CombatDamageDealtToPlayer { .. }
        | GameEvent::CrimeCommitted { .. }
        | GameEvent::Regenerated { .. }
        | GameEvent::CreatureSuspected { .. }
        | GameEvent::CreatureNoLongerSuspected { .. }
        | GameEvent::Detained { .. }
        | GameEvent::BecamePrepared { .. }
        | GameEvent::BecameUnprepared { .. }
        | GameEvent::CaseSolved { .. }
        | GameEvent::ClassLevelGained { .. }
        | GameEvent::PowerToughnessChanged { .. }
        | GameEvent::CascadeMissed { .. }
        | GameEvent::StartingPlayerContest { .. }
        | GameEvent::RoomEntered { .. }
        | GameEvent::RoomDoorUnlocked { .. }
        | GameEvent::DungeonCompleted { .. }
        | GameEvent::Planeswalked { .. }
        | GameEvent::ChaosEnsued { .. }
        | GameEvent::PlanarDieRolled { .. }
        | GameEvent::SchemeSetInMotion { .. }
        | GameEvent::SchemeAbandoned { .. }
        | GameEvent::AttractionOpened { .. }
        | GameEvent::ContraptionAssembled { .. }
        | GameEvent::StickerPlaced { .. }
        | GameEvent::AttractionsRolledToVisit { .. }
        | GameEvent::AttractionVisited { .. }
        | GameEvent::ContraptionCranked { .. }
        | GameEvent::CompanionRevealed { .. }
        | GameEvent::CompanionMovedToHand { .. }
        | GameEvent::EnergyChanged { .. }
        | GameEvent::PlayerCounterChanged { .. }
        | GameEvent::ManaExpended { .. }
        | GameEvent::PlayerPerformedAction { .. }
        | GameEvent::FaceDilemmaPlaced { .. } => LogTone::Neutral,
    }
}

fn boundary(event: &GameEvent) -> LogBoundary {
    match event {
        GameEvent::TurnStarted { .. } => LogBoundary::Turn,
        GameEvent::PhaseChanged { .. } => LogBoundary::Phase,
        _ => LogBoundary::None,
    }
}

fn row_kind(event: &GameEvent) -> Option<LogRowKind> {
    match event {
        GameEvent::SpellCast { .. } => Some(LogRowKind::Cast),
        GameEvent::LandPlayed { .. } => Some(LogRowKind::LandPlay),
        GameEvent::AttackersDeclared {
            attacker_ids,
            attacks,
            ..
        } => {
            let (_, recipient) = attacks.first()?;
            (attacker_ids.len() == attacks.len()
                && attacker_ids
                    .iter()
                    .zip(attacks)
                    .all(|(id, (attacker, target))| id == attacker && target == recipient))
            .then_some(LogRowKind::Attack)
        }
        _ => None,
    }
}

fn visibility(event: &GameEvent) -> LogVisibility {
    match event {
        // Draws are intentionally retained for diagnostics, but normal logs
        // must not disclose an opponent or AI's private card flow.
        GameEvent::CardDrawn { .. } | GameEvent::CardsDrawn { .. } => {
            LogVisibility::HiddenInformation
        }
        _ => LogVisibility::Public,
    }
}

fn narrate_stack_failure(outcome: StackResolutionOutcome) -> bool {
    matches!(
        outcome,
        StackResolutionOutcome::AllTargetsIllegal | StackResolutionOutcome::InterveningIfFalse
    )
}

/// Returns true for events that should be excluded from log output.
/// Covers hidden-information leaks and low-signal stack bookkeeping.
fn should_exclude_event(event: &GameEvent) -> bool {
    match event {
        GameEvent::PowerToughnessChanged {
            kind: crate::types::events::PowerToughnessChangeKind::BoundaryPresentation,
            ..
        } => true,
        GameEvent::HiddenSearchViewed { .. } => true,
        // CR 701.17a + CR 701.17c: the paired `ZoneChanged` already names the milled
        // card; this event exists for mill triggers, so narrating it would duplicate
        // that line.
        GameEvent::Milled { .. } => true,
        GameEvent::ZoneChanged {
            from: Some(from),
            to,
            ..
        } => from == to,
        // CR 400.2: from outside the game. The paired `ObjectConjured` narrates a
        // conjure into a hidden zone without the object.
        GameEvent::ZoneChanged { to, .. } => !to.is_public(),
        // PlayerPerformedAction { Draw } is an internal ledger signal consumed by
        // "for each player who drew a card this way" counting and
        // the player-action trigger index), not a user-facing event. Unlike
        // CardDrawn, which remains available as a HiddenInformation diagnostic,
        // excluding it keeps the visible log from narrating internal ledger events.
        GameEvent::PlayerPerformedAction {
            action: crate::types::events::PlayerActionKind::Draw,
            ..
        } => true,
        // CR 601.2i / CR 602.2b + CR 734.1: the choice-time `FaceDilemma` ledger
        // event drives triggers but is not narrated; `FaceDilemmaPlaced` narrates
        // the dilemma once at stack placement, so a cancelled announcement logs
        // nothing.
        GameEvent::PlayerPerformedAction {
            action: crate::types::events::PlayerActionKind::FaceDilemma,
            ..
        } => true,
        // Only these failures explain a missing resolution. Success has its
        // own consequences, and countering is already narrated by SpellCountered.
        GameEvent::StackResolved { outcome, .. } => !narrate_stack_failure(*outcome),
        GameEvent::StackPushed { .. } | GameEvent::AbilityTriggered { .. } => true,
        // CR 734.1: a cancelled cast is not narrated; its undo has no log line.
        GameEvent::SpellCastCancelled { .. } => true,
        // ReplacementApplied is engine bookkeeping. The resulting life,
        // counter, zone, or damage event carries the player-facing outcome.
        GameEvent::ReplacementApplied { .. } => true,
        // CR 715.2: the chapter-resolution notification exists so meta-triggers
        // can observe it; the player already saw the chapter ability itself
        // resolve. Same low-signal bookkeeping class as StackResolved.
        GameEvent::SagaChapterAbilityResolved { .. } => true,
        // `handle_empty_attackers` emits this bookkeeping event so the combat
        // pipeline can advance uniformly, but no creature attacked. It must
        // not be narrated as an attack against the default defender.
        GameEvent::AttackersDeclared { attacker_ids, .. } if attacker_ids.is_empty() => true,
        _ => false,
    }
}

/// CR 113.7: a segment citing an activated or triggered ability's stack entry
/// cites that ability's source instead. Read from `before`, because a
/// countered ability has already left `after`'s stack.
fn name_ability_entries_by_source(
    segments: &mut [LogSegment],
    before: &GameState,
    after: &GameState,
) {
    for segment in segments {
        let LogSegment::CardName { object_id, .. } = segment else {
            continue;
        };
        if let Some(entry) = before.stack.iter().find(|entry| {
            entry.id == *object_id && matches!(entry.kind.class(), StackObjectClass::Ability(_))
        }) {
            *segment = card_seg(after, entry.source_id);
        }
    }
}

/// Resolve an object's display name from state, falling back to LKI cache.
fn resolve_object_name(state: &GameState, id: ObjectId) -> String {
    if let Some(obj) = state.objects.get(&id) {
        return obj.name.clone();
    }
    if let Some(lki) = state.lki_cache.get(&id) {
        return lki.name.clone();
    }
    format!("(unknown #{})", id.0)
}

/// Resolve a player's display name from `log_player_names` or default to "Player N".
fn resolve_player_name(state: &GameState, id: PlayerId) -> String {
    state
        .log_player_names
        .get(id.0 as usize)
        .filter(|n| !n.is_empty())
        .cloned()
        .unwrap_or_else(|| format!("Player {}", id.0 + 1))
}

fn named_card(id: ObjectId, name: &str) -> Option<LogSegment> {
    (!name.is_empty() && name != crate::game::visibility::HIDDEN_CARD_NAME).then(|| {
        LogSegment::CardName {
            name: name.to_owned(),
            object_id: id,
        }
    })
}

fn named_face(object: &GameObject) -> bool {
    !object.face_down
        && !object.is_face_down_component()
        && !object.name.trim().is_empty()
        && object.name != super::visibility::HIDDEN_CARD_NAME
}

/// CR 601.2c: cite only this spell's announcement, not a later choice of new targets.
/// Log policy: name a target only if it is the same object with the same public name at both
/// endpoints. See CR 400.7 for zone-change identity and CR 708.5 for face-down visibility.
fn append_cast_targets(
    segments: &mut Vec<LogSegment>,
    spell: &GameObject,
    controller: PlayerId,
    run: &[GameEvent],
    before: &GameState,
    after: &GameState,
    batch: &BatchIndex,
) {
    let Some(stamp) = super::casting::spell_targeter(after, spell.id) else {
        return;
    };
    let project = |event: &GameEvent| {
        let GameEvent::BecomesTarget {
            source_id,
            source_controller,
            targeter,
            target,
        } = event
        else {
            return None;
        };
        if (*source_id, *source_controller, *targeter) != (spell.id, controller, Some(stamp)) {
            return None;
        }
        match target {
            TargetRef::Player(id) => Some(player_seg(after, *id)),
            TargetRef::Object(id) => {
                let old = before.objects.get(id)?;
                let new = after.objects.get(id)?;
                // Exile can hold hidden-origin cards even without a departure mark.
                if !matches!(old.zone, Zone::Battlefield | Zone::Stack | Zone::Graveyard)
                    || ObjectIdentityBinding::from_object(old)
                        != ObjectIdentityBinding::from_object(new)
                    || batch.turnings.contains_key(id)
                    || !named_face(old)
                    || !named_face(new)
                    || old.name != new.name
                {
                    return None;
                }
                named_card(*id, &old.name)
            }
        }
    };
    // Build in the unpublished row; reject the whole suffix before emitting any of it.
    let prefix = segments.len();
    for (i, event) in run.iter().enumerate() {
        let Some(target) = project(event) else {
            segments.truncate(prefix);
            return;
        };
        segments.push(text(if i == 0 {
            " on "
        } else if i + 1 == run.len() {
            " and "
        } else {
            ", "
        }));
        segments.push(target);
    }
}

/// CR 400.2 + CR 708.5: a card's name, only if the whole table could see its face
/// both before and after the action. Otherwise the row stays generic, so it can't
/// tie a name to a card that is, or was, hidden.
fn public_card_seg(before: &GameState, after: &GameState, id: ObjectId) -> Option<LogSegment> {
    let face_up =
        |object: &super::game_object::GameObject| object.zone.is_public() && !object.face_down;
    let object = before.objects.get(&id).filter(|object| face_up(object))?;
    // An object that ceased to exist, such as a token, has no later face to protect.
    if after
        .objects
        .get(&id)
        .is_some_and(|object| !face_up(object))
    {
        return None;
    }
    named_card(id, &object.name)
}

/// Whether `old`, an object as it was before the action, still had that name at the event at
/// `index`, as far as the action shows. It ends at its first move, so that move's record must
/// have the same name. The card in its new zone doesn't count: there a copy has its printed name
/// again. One that never moved must have the same name after the action. CR 708.2a: one that left
/// face down had no name.
fn kept_its_name(
    old: &super::game_object::GameObject,
    after: &GameState,
    batch: &BatchIndex,
    index: usize,
) -> bool {
    let first = batch.next_move(old.id, 0);
    let next = batch.next_move(old.id, index + 1);
    first
        .into_iter()
        .chain(next)
        .all(|&(_, _, record)| !departed_face_down(record))
        && match first {
            Some(&(_, _, record)) => record.name == old.name,
            None => after
                .objects
                .get(&old.id)
                .is_none_or(|new| new.name == old.name),
        }
}

/// A row about a permanent. It is named only if it was the same permanent under the same name
/// before the action and until it next left the battlefield or, if it stayed, after the action.
/// CR 400.7: one that is back on the battlefield is a new object, so its row stays generic.
fn permanent_row(
    before: &GameState,
    after: &GameState,
    batch: &BatchIndex,
    index: usize,
    id: ObjectId,
    suffix: &str,
) -> Vec<LogSegment> {
    let now = after.objects.get(&id);
    let subject = before
        .objects
        .get(&id)
        .filter(|old| {
            let same_permanent = match batch.next_move(id, index + 1) {
                Some(&(_, from, record)) => {
                    from == Some(Zone::Battlefield)
                        && record.trigger_source_context().is_some_and(|context| {
                            context.identity.reference.incarnation == old.incarnation
                        })
                        && now.is_none_or(|new| new.zone != Zone::Battlefield)
                }
                None => now.is_some_and(|new| {
                    new.zone == Zone::Battlefield && new.incarnation == old.incarnation
                }),
            };
            old.zone == Zone::Battlefield
                && same_permanent
                && kept_its_name(old, after, batch, index)
        })
        .and_then(|_| public_card_seg(before, after, id))
        .unwrap_or_else(|| text("A permanent"));
    vec![subject, text(suffix)]
}

/// The spell, or the source of the ability, that left the stack without resolving.
/// `None` if it wasn't on the stack before the action, its face isn't public, or the
/// ability's source may have had another name when the ability failed.
fn stack_failure_subject(
    before: &GameState,
    after: &GameState,
    batch: &BatchIndex,
    index: usize,
    id: ObjectId,
) -> Option<(LogSegment, StackObjectClass)> {
    let entry = before
        .resolving_stack_entry
        .iter()
        .chain(before.stack.iter())
        .find(|entry| entry.id == id)?;
    let (source, incarnation) = match &entry.kind {
        StackEntryKind::Spell {
            casting_variant, ..
        } => {
            // CR 608.2h: a paused exit has already restored the front face, so
            // the face that was cast comes from last known information.
            if let Some(StackReportDebt::SpellDelivery { spell, .. }) =
                &before.resolving_stack_outcome
            {
                if spell.object_id == id && casting_variant.restores_front_face_after_stack_exit() {
                    public_card_seg(before, after, id)?;
                    let cast_face = before
                        .lki_by_incarnation
                        .get(&id)?
                        .get(&spell.incarnation)?;
                    return Some((named_card(id, &cast_face.name)?, entry.kind.class()));
                }
            }
            (id, None)
        }
        // CR 707.10b: a copied ability keeps the original's source.
        StackEntryKind::KeywordAction { action } => {
            let source = match action {
                KeywordAction::Equip { equipment, .. } => equipment,
                KeywordAction::Crew { source, .. }
                | KeywordAction::Saddle { source, .. }
                | KeywordAction::Station { source, .. } => source,
            };
            (source.object_id, Some(source.incarnation))
        }
        StackEntryKind::ActivatedAbility { ability, .. } => {
            (entry.source_id, Some(ability.announced_source_incarnation?))
        }
        StackEntryKind::TriggeredAbility { ability, .. } => (
            entry.source_id,
            Some(
                ability
                    .trigger_source
                    .as_ref()
                    .map(|context| context.identity.reference.incarnation)
                    .or(ability.source_incarnation)?,
            ),
        ),
        StackEntryKind::CombatDamage { .. } => return None,
    };
    // CR 400.7: a source that changed zones before the action is a new object.
    if incarnation.is_some_and(|pinned| {
        before.objects.get(&source).is_none_or(|object| {
            object.incarnation != pinned || !kept_its_name(object, after, batch, index)
        })
    }) {
        return None;
    }
    Some((public_card_seg(before, after, source)?, entry.kind.class()))
}

fn card_seg(state: &GameState, id: ObjectId) -> LogSegment {
    LogSegment::CardName {
        name: resolve_object_name(state, id),
        object_id: id,
    }
}

/// A card segment naming the object's printed card rather than its live
/// characteristics, for events where the two differ (a melded permanent).
fn printed_card_seg(state: &GameState, id: ObjectId) -> LogSegment {
    match state.objects.get(&id) {
        Some(obj) if !obj.base_name.is_empty() => LogSegment::CardName {
            name: obj.base_name.clone(),
            object_id: id,
        },
        _ => card_seg(state, id),
    }
}

fn player_seg(state: &GameState, id: PlayerId) -> LogSegment {
    LogSegment::PlayerName {
        name: resolve_player_name(state, id),
        player_id: id,
    }
}

fn attack_target_seg(state: &GameState, target: AttackTarget) -> LogSegment {
    match target {
        AttackTarget::Player(player_id) => player_seg(state, player_id),
        AttackTarget::Planeswalker(object_id) | AttackTarget::Battle(object_id) => {
            card_seg(state, object_id)
        }
    }
}

fn text(s: &str) -> LogSegment {
    LogSegment::Text(s.to_string())
}

fn num(n: i32) -> LogSegment {
    LogSegment::Number(n)
}

/// CR 107.1 + CR 107.1c + CR 122.1: no rule caps a count (game numbers are
/// integers; a player may have any number of counters on a permanent or
/// choose any number); the engine stores it as `u32`. A count that fits
/// `i32` stays a `Number` chip; a larger count is carried exactly as text
/// rather than saturated or wrapped, so the log never misreports the amount.
/// The same chip carries the other `u32` amounts the log prints: damage dealt,
/// damage prevented, a player's combat damage total, and the life lost to mana
/// burn (a count of emptied mana units).
fn exact_u32_segment(n: u32) -> LogSegment {
    match i32::try_from(n) {
        Ok(n) => num(n),
        Err(_) => LogSegment::Text(n.to_string()),
    }
}

struct LifeTotalSuffix {
    old: Option<i32>,
    new: i32,
}

fn life_total_suffix(
    state: &GameState,
    player: PlayerId,
    amount: i32,
    new_total: LifeTotalReading,
) -> Option<LifeTotalSuffix> {
    let new = new_total.total()?;
    // CR 810.9: a shared seat reports the pool. For an individual seat,
    // subtraction recovers the previous total only when neither value could be clamped.
    let old = if amount.unsigned_abs() < i32::MAX.unsigned_abs()
        && !matches!(new, i32::MIN | i32::MAX)
        && !super::topology::has_shared_life(state, player)
    {
        new.checked_sub(amount)
    } else {
        None
    };
    Some(LifeTotalSuffix { old, new })
}

fn with_life_total_suffix<const N: usize>(
    prefix: [LogSegment; N],
    suffix: Option<LifeTotalSuffix>,
) -> Vec<LogSegment> {
    let Some(LifeTotalSuffix { old, new }) = suffix else {
        return Vec::from(prefix);
    };
    let mut segments = Vec::with_capacity(N + if old.is_some() { 5 } else { 3 });
    segments.extend(prefix);
    segments.push(text(" ("));
    if let Some(old) = old {
        segments.extend([num(old), text(" → ")]);
    }
    segments.extend([num(new), text(")")]);
    segments
}

fn phase_label(phase: Phase) -> &'static str {
    match phase {
        Phase::Untap => "Untap step",
        Phase::Upkeep => "Upkeep",
        Phase::Draw => "Draw step",
        Phase::PreCombatMain => "First main phase",
        Phase::BeginCombat => "Beginning of combat",
        Phase::DeclareAttackers => "Declare attackers",
        Phase::DeclareBlockers => "Declare blockers",
        Phase::CombatDamage => "Combat damage",
        Phase::EndCombat => "End of combat",
        Phase::PostCombatMain => "Second main phase",
        Phase::End => "End step",
        Phase::Cleanup => "Cleanup step",
    }
}

fn player_action_label(action: PlayerActionKind) -> &'static str {
    match action {
        PlayerActionKind::AcceptedOptionalEffect => "accepts an optional effect",
        PlayerActionKind::SearchedLibrary => "searches their library",
        PlayerActionKind::Scry => "scries",
        PlayerActionKind::Surveil => "surveils",
        PlayerActionKind::CollectEvidence => "collects evidence",
        PlayerActionKind::ShuffledLibrary => "shuffles their library",
        PlayerActionKind::Proliferate => "proliferates",
        PlayerActionKind::Investigate => "investigates",
        PlayerActionKind::Forage => "forages",
        PlayerActionKind::Draw => "draws",
        PlayerActionKind::Discard => "discards",
        PlayerActionKind::FaceDilemma => "faces a dilemma",
    }
}

fn mana_type_symbol(mana_type: ManaType) -> &'static str {
    match mana_type {
        ManaType::White => "{W}",
        ManaType::Blue => "{U}",
        ManaType::Black => "{B}",
        ManaType::Red => "{R}",
        ManaType::Green => "{G}",
        ManaType::Colorless => "{C}",
    }
}

fn mana_color_name(color: ManaColor) -> &'static str {
    match color {
        ManaColor::White => "white",
        ManaColor::Blue => "blue",
        ManaColor::Black => "black",
        ManaColor::Red => "red",
        ManaColor::Green => "green",
    }
}

fn planar_die_face_label(face: PlanarDieFace) -> &'static str {
    match face {
        PlanarDieFace::Planeswalk => "planeswalk",
        PlanarDieFace::Chaos => "chaos",
        PlanarDieFace::Blank => "blank",
    }
}

fn sticker_kind_label(kind: StickerKind) -> &'static str {
    match kind {
        StickerKind::Name => "name",
        StickerKind::Ability => "ability",
        StickerKind::PowerToughness => "power/toughness",
        StickerKind::Art => "art",
    }
}

/// Exhaustive categorization of game events.
fn categorize(event: &GameEvent) -> LogCategory {
    match event {
        // CR 701.17a + CR 701.17c: never narrated, because the paired `ZoneChanged`
        // already names the milled card and this event exists for mill triggers.
        GameEvent::Milled { .. }
        | GameEvent::GameStarted
        | GameEvent::LibraryPileDisclosed(_)
        | GameEvent::HiddenSearchViewed { .. }
        | GameEvent::GameOver { .. }
        // CR 733.2: a halted runaway resolution is game-flow control, grouped
        // with GameOver under `Game` rather than object-state `State`.
        | GameEvent::ResolutionHalted { .. }
        | GameEvent::ShortcutRepetition { .. }
        | GameEvent::PlayerLost { .. }
        | GameEvent::PlayerEliminated { .. }
        // CR 103.1: grouped with the setup event MulliganStarted under `Game`
        // (not `Special` like in-game DieRolled) — it is game setup, not a
        // CR 706 die-roll log entry.
        | GameEvent::StartingPlayerContest { .. }
        | GameEvent::MulliganStarted => LogCategory::Game,

        GameEvent::TurnStarted { .. }
        | GameEvent::ExtraTurnCreated { .. }
        | GameEvent::PhaseChanged { .. }
        | GameEvent::PhaseChangedFor { .. }
        | GameEvent::PriorityPassed { .. } => LogCategory::Turn,

        GameEvent::SpellCast { .. }
        | GameEvent::SpellCopied { .. }
        | GameEvent::AbilityActivated { .. }
        | GameEvent::NinjutsuActivated { .. }
        | GameEvent::KeywordAbilityActivated { .. }
        | GameEvent::StackPushed { .. }
        | GameEvent::AbilityTriggered { .. }
        | GameEvent::StackResolved { .. }
        // CR 715.2: a chapter ability finishing resolution is a stack event.
        | GameEvent::SagaChapterAbilityResolved { .. }
        | GameEvent::SpellCastCancelled { .. }
        | GameEvent::SpellCountered { .. } => LogCategory::Stack,

        GameEvent::AttackersDeclared { .. }
        | GameEvent::BlockersDeclared { .. }
        | GameEvent::AttackerBecameBlocked { .. }
        | GameEvent::AttackerBecameBlockedByFilteredBlocker { .. }
        | GameEvent::CreatureExerted { .. }
        | GameEvent::CreatureEnlisted { .. }
        | GameEvent::CombatDamageDealtToPlayer { .. } => LogCategory::Combat,

        GameEvent::DamageDealt { is_combat, .. } => {
            if *is_combat {
                LogCategory::Combat
            } else {
                LogCategory::Life
            }
        }

        GameEvent::DamagePrevented { .. } => LogCategory::Life,

        GameEvent::ZoneChanged { .. }
        | GameEvent::LandPlayed { .. }
        | GameEvent::CardDrawn { .. }
        | GameEvent::CardsDrawn { .. }
        | GameEvent::Discarded { .. }
        | GameEvent::Cycled { .. }
        | GameEvent::CardsRevealed { .. }
        | GameEvent::ChosenNumbersRevealed { .. }
        | GameEvent::Foretold { .. }
        | GameEvent::BecameForetold { .. } => LogCategory::Zone,

        GameEvent::LifeChanged { .. } => LogCategory::Life,

        GameEvent::ManaAdded { .. }
        | GameEvent::TappedForMana { .. }
        | GameEvent::ManaAbilityProduced { .. }
        | GameEvent::ManaPoolEmptied { .. }
        | GameEvent::ManaRecolored { .. }
        // The mana-side explanation; the LifeChanged it causes is categorized Life.
        | GameEvent::ManaBurn { .. } => LogCategory::Mana,

        GameEvent::PermanentTapped { .. }
        | GameEvent::PermanentUntapped { .. }
        | GameEvent::PermanentPhasedOut { .. }
        | GameEvent::PermanentPhasedIn { .. }
        | GameEvent::PlayerPhasedOut { .. }
        | GameEvent::PlayerPhasedIn { .. }
        | GameEvent::DamageCleared { .. }
        | GameEvent::CounterAdded { .. }
        | GameEvent::ObjectIntensified { .. }
        | GameEvent::Evolved { .. }
        | GameEvent::CounterRemoved { .. }
        | GameEvent::ControllerChanged { .. }
        | GameEvent::Transformed { .. }
        | GameEvent::Melded { .. }
        // CR 710.4: flipping is an object-status change, grouped with transform
        // and face up/down.
        | GameEvent::Flipped { .. }
        | GameEvent::TurnedFaceUp { .. }
        | GameEvent::TurnedFaceDown { .. }
        | GameEvent::Regenerated { .. }
        | GameEvent::CreatureSuspected { .. }
        | GameEvent::CreatureNoLongerSuspected { .. }
        | GameEvent::Detained { .. }
        | GameEvent::BecamePrepared { .. }
        | GameEvent::BecameUnprepared { .. }
        | GameEvent::CaseSolved { .. }
        | GameEvent::ClassLevelGained { .. }
        | GameEvent::DayNightChanged { .. }
        | GameEvent::PowerToughnessChanged { .. }
        | GameEvent::VehicleCrewed { .. }
        | GameEvent::Stationed { .. }
        | GameEvent::Saddled { .. }
        // CR 702.140c + CR 731.2: a mutating creature spell merged with a permanent.
        | GameEvent::Mutated { .. }
        // Unstable Host/Augment: a card with augment combined with a Host creature.
        | GameEvent::Augmented { .. }
        | GameEvent::BecomesPlotted { .. } => LogCategory::State,

        GameEvent::SpeedChanged { .. }
        | GameEvent::ArmyAmassed { .. }
        | GameEvent::Explored { .. } => LogCategory::Special,

        GameEvent::TokenCreated { .. } | GameEvent::ObjectConjured { .. } => LogCategory::Token,
        GameEvent::CardCopyCreated { .. } => LogCategory::Token,

        GameEvent::EffectResolved { .. }
        | GameEvent::Attached { .. }
        | GameEvent::Unattached { .. }
        // CR 116.2c: a special action that ends a continuous effect is an
        // effect-level state change, grouped with the other effect events.
        | GameEvent::ContinuousEffectEnded { .. }
        | GameEvent::BecomesTarget { .. }
        | GameEvent::ReplacementApplied { .. }
        | GameEvent::CrimeCommitted { .. }
        | GameEvent::CascadeMissed { .. } => LogCategory::Trigger,

        GameEvent::CreatureDestroyed { .. } | GameEvent::PermanentSacrificed { .. } => {
            LogCategory::Destroy
        }

        GameEvent::CardPredicateGuessMade { .. }
        | GameEvent::DebugActionUsed { .. }
        | GameEvent::DebugPermissionGranted { .. }
        | GameEvent::DebugPermissionRevoked { .. } => LogCategory::Debug,

        GameEvent::EmblemCreated { .. }
        | GameEvent::MonarchChanged { .. }
        | GameEvent::CityBlessingGained { .. }
        | GameEvent::EnduringStoryGained { .. }
        | GameEvent::DieRolled { .. }
        | GameEvent::DieRollIgnored { .. }
        | GameEvent::CoinFlipped { .. }
        | GameEvent::UnTellPerformed { .. }
        | GameEvent::PhraseSaid { .. }
        | GameEvent::GotchaSaid { .. }
        | GameEvent::ObjectTouched { .. }
        | GameEvent::RingTemptsYou { .. }
        | GameEvent::CreatureExploited { .. }
        | GameEvent::Firebend { .. }
        | GameEvent::Airbend { .. }
        | GameEvent::Earthbend { .. }
        | GameEvent::Waterbend { .. }
        | GameEvent::CompanionRevealed { .. }
        | GameEvent::CompanionMovedToHand { .. }
        | GameEvent::EnergyChanged { .. }
        | GameEvent::PlayerCounterChanged { .. }
        | GameEvent::ManaExpended { .. }
        | GameEvent::PlayerPerformedAction { .. }
        | GameEvent::FaceDilemmaPlaced { .. }
        | GameEvent::RoomEntered { .. }
        | GameEvent::RoomDoorUnlocked { .. }
        | GameEvent::DungeonCompleted { .. }
        | GameEvent::Planeswalked { .. }
        | GameEvent::ChaosEnsued { .. }
        | GameEvent::PlanarDieRolled { .. }
        | GameEvent::SchemeSetInMotion { .. }
        | GameEvent::SchemeAbandoned { .. }
        | GameEvent::InitiativeTaken { .. }
        | GameEvent::AttractionOpened { .. }
        | GameEvent::ContraptionAssembled { .. }
        | GameEvent::StickerPlaced { .. }
        | GameEvent::AttractionsRolledToVisit { .. }
        | GameEvent::AttractionVisited { .. }
        | GameEvent::ContraptionCranked { .. }
        | GameEvent::Specialized { .. }
        | GameEvent::Clash { .. }
        | GameEvent::CardNamed { .. }
        | GameEvent::PhysicalContestStarted { .. }
        | GameEvent::PhysicalContestResolved { .. }
        | GameEvent::VoteCast { .. }
        | GameEvent::VoteResolved { .. }
        | GameEvent::XValueChosen { .. } => LogCategory::Special,
        GameEvent::CombatTaxPaid { .. } | GameEvent::CombatTaxDeclined { .. } => {
            LogCategory::Combat
        }
    }
}

/// Exhaustive segment formatting for all event variants.
#[cfg(test)]
fn format_segments(event: &GameEvent, state: &GameState) -> Vec<LogSegment> {
    format_segments_inner(
        event,
        state,
        state,
        &BatchIndex::new(&[], state),
        0,
        false,
        None,
    )
}

fn format_segments_inner(
    event: &GameEvent,
    before: &GameState,
    state: &GameState,
    batch: &BatchIndex,
    index: usize,
    use_public_departure_name: bool,
    damage_life_suffix: Option<LifeTotalSuffix>,
) -> Vec<LogSegment> {
    match event {
        GameEvent::GameStarted => vec![text("Game started")],
        GameEvent::LibraryPileDisclosed(disclosure) => {
            use crate::types::events::LibraryPileOperation;
            let count = disclosure.private_cards.len();
            let description = match disclosure.operation {
                LibraryPileOperation::Partition => format!(
                    " separated the cards into piles of {count} face down and {} face up",
                    disclosure.face_up_names.len(),
                ),
                LibraryPileOperation::BottomOrder | LibraryPileOperation::GraveyardOrder => {
                    format!(" ordered {count} cards")
                }
                LibraryPileOperation::BottomPlacement => {
                    format!(" put {count} cards on the bottom of their library")
                }
            };
            vec![player_seg(state, disclosure.player), text(&description)]
        }
        GameEvent::HiddenSearchViewed { .. } => vec![],
        // CR 500.7 + CR 805.8: report queue insertion, not the start of a turn.
        GameEvent::ExtraTurnCreated { player_id, anchor } => vec![
            player_seg(state, *player_id),
            text(
                if super::topology::side_takes_shared_turn(state, *player_id) {
                    "'s team gets an extra turn after "
                } else {
                    " gets an extra turn after "
                },
            ),
            player_seg(state, *anchor),
            text(if super::topology::side_takes_shared_turn(state, *anchor) {
                "'s team's turn"
            } else {
                "'s turn"
            }),
        ],
        // CR 701.17a + CR 701.17c: never narrated, because the paired `ZoneChanged`
        // already names the milled card and this event exists for mill triggers.
        GameEvent::Milled { .. } => vec![],

        GameEvent::TurnStarted {
            player_id,
            turn_number,
        } => vec![
            text("Turn "),
            num(*turn_number as i32),
            text(" — "),
            player_seg(state, *player_id),
        ],

        GameEvent::PhaseChanged { phase } | GameEvent::PhaseChangedFor { phase, .. } => {
            vec![text(phase_label(*phase))]
        }

        // CR 117.3d: `player_id` is the player who *receives* priority after
        // the previous holder passed, not the passer.
        GameEvent::PriorityPassed { player_id } => {
            vec![text("Priority passes to "), player_seg(state, *player_id)]
        }

        GameEvent::PlayerPerformedAction {
            player_id,
            action: crate::types::events::PlayerActionKind::Scry,
            look_count: Some(look_count),
            scry_bottom_count: Some(scry_bottom_count),
            ..
        } => vec![
            player_seg(state, *player_id),
            text(" scries "),
            num(*look_count as i32),
            text(": "),
            num(look_count.saturating_sub(*scry_bottom_count) as i32),
            text(" on top and "),
            num(*scry_bottom_count as i32),
            text(" on bottom"),
        ],
        GameEvent::PlayerPerformedAction {
            player_id, action, ..
        } => vec![
            player_seg(state, *player_id),
            text(" "),
            text(player_action_label(*action)),
        ],
        GameEvent::FaceDilemmaPlaced { player_id } => vec![
            player_seg(state, *player_id),
            text(" "),
            text(player_action_label(PlayerActionKind::FaceDilemma)),
        ],
        GameEvent::CardPredicateGuessMade {
            player_id,
            source_id,
            choice,
        } => {
            let mut segments = vec![
                player_seg(state, *player_id),
                text(" guesses "),
                text(choice),
            ];
            if let Some(source_id) = source_id {
                segments.push(text(" for "));
                segments.push(card_seg(state, *source_id));
            }
            segments
        }

        GameEvent::SpellCast {
            controller,
            object_id,
            ..
        } => vec![
            player_seg(state, *controller),
            text(" casts "),
            card_seg(state, *object_id),
        ],

        GameEvent::SpellCopied {
            controller,
            object_id,
            ..
        } => vec![
            player_seg(state, *controller),
            text(" copies "),
            card_seg(state, *object_id),
        ],

        // CR 605.3b: a mana activation is presented like the mana it produces
        // (`TappedForMana` / `ManaAbilityProduced` are not narrated either), so
        // the log does not gain a line per land tap.
        GameEvent::AbilityActivated {
            kind: crate::types::events::ActivatedAbilityKind::Mana,
            ..
        } => vec![],

        GameEvent::AbilityActivated {
            player_id,
            source_id,
            ..
        } => vec![
            player_seg(state, *player_id),
            text(" activates ability: "),
            card_seg(state, *source_id),
        ],

        GameEvent::NinjutsuActivated {
            player_id,
            source_id,
        } => vec![
            player_seg(state, *player_id),
            text(" activates ninjutsu: "),
            card_seg(state, *source_id),
        ],

        GameEvent::KeywordAbilityActivated {
            ability_tag,
            player_id,
            source_id,
            ..
        } => {
            let label = match ability_tag {
                AbilityTag::Boast => " activates boast: ",
                AbilityTag::Evolve => " activates evolve: ",
                AbilityTag::Exhaust => " activates exhaust: ",
                AbilityTag::Outlast => " activates outlast: ",
                // CR 702.29c: Cycling emits a dedicated `GameEvent::Cycled`, not a
                // `KeywordAbilityActivated` event, so this arm is unreachable.
                AbilityTag::Cycling => " activates cycling: ",
                // CR 702.165a: Backup is a triggered ability — it never emits a
                // `KeywordAbilityActivated` event, so this arm is unreachable.
                AbilityTag::Backup => " activates backup: ",
                // CR 602.5b: Power-up activation.
                AbilityTag::PowerUp => " activates power-up: ",
                // CR 702.6a: Equip activation.
                AbilityTag::Equip => " activates equip: ",
                AbilityTag::Augment => " activates augment: ",
                // CR 702.43a: Modular's tagged ability is triggered — it never emits a KeywordAbilityActivated event, so this arm is unreachable.
                AbilityTag::Modular => " activates modular: ",
            };
            vec![
                player_seg(state, *player_id),
                text(label),
                card_seg(state, *source_id),
            ]
        }

        GameEvent::BecomesPlotted {
            object_id,
            player_id,
        } => vec![
            card_seg(state, *object_id),
            text(" becomes plotted for "),
            player_seg(state, *player_id),
        ],

        GameEvent::CreatureExerted { object_id, .. } => {
            vec![card_seg(state, *object_id), text(" is exerted")]
        }

        GameEvent::CreatureEnlisted {
            attacker, tapped, ..
        } => vec![
            card_seg(state, *attacker),
            text(" enlists "),
            card_seg(state, *tapped),
        ],

        GameEvent::ArmyAmassed { object_id, .. } => {
            vec![card_seg(state, *object_id), text(" is amassed")]
        }

        // CR 701.44a + CR 701.44b: name the branch the revealed card took. A
        // snapshot dropped from a viewer's copy (CR 400.2) names no card.
        GameEvent::Explored { explorer, revealed } => explorer
            .as_deref()
            .map(|explorer| card_seg(state, explorer.identity.object_id))
            .into_iter()
            .chain(std::iter::once(text(match revealed {
                Some(ExploredCard::Land) => " explores a land card",
                Some(ExploredCard::Nonland) => " explores a nonland card",
                None => " explores",
            })))
            .collect(),

        GameEvent::StackPushed { object_id } => {
            vec![card_seg(state, *object_id), text(" added to stack")]
        }

        GameEvent::AbilityTriggered { source_id, .. } => {
            vec![card_seg(state, *source_id), text("'s ability triggered")]
        }

        GameEvent::StackResolved { object_id, outcome } => {
            use StackResolutionOutcome as Outcome;
            let failed = stack_failure_subject(before, state, batch, index, *object_id);
            match outcome {
                // CR 608.2b: every target was illegal, so it didn't resolve.
                Outcome::AllTargetsIllegal => {
                    let (subject, suffix) = match failed {
                        Some((source, StackObjectClass::Ability(_))) => (
                            source,
                            "'s ability doesn't resolve: all its targets are illegal",
                        ),
                        Some((spell, StackObjectClass::Spell)) => {
                            (spell, " doesn't resolve: all its targets are illegal")
                        }
                        Some((_, StackObjectClass::CombatDamage)) | None => (
                            text("A spell or ability"),
                            " doesn't resolve: all its targets are illegal",
                        ),
                    };
                    vec![subject, text(suffix)]
                }
                // CR 608.2a: recheck the intervening-if on resolution.
                Outcome::InterveningIfFalse => {
                    let (subject, suffix) = match failed {
                        Some((source, StackObjectClass::Ability(_))) => (
                            source,
                            "'s ability doesn't resolve: its trigger condition isn't true",
                        ),
                        Some((_, StackObjectClass::Spell | StackObjectClass::CombatDamage))
                        | None => (
                            text("A triggered ability"),
                            " doesn't resolve: its trigger condition isn't true",
                        ),
                    };
                    vec![subject, text(suffix)]
                }
                Outcome::Resolved | Outcome::NoLegalTarget | Outcome::Countered => vec![],
            }
        }

        // CR 715.2: filtered out by `should_exclude_event` above — the chapter
        // ability's own resolution line already told the player what happened.
        GameEvent::SagaChapterAbilityResolved { .. } => vec![],

        GameEvent::SpellCountered {
            object_id,
            countered_by,
            ..
        } => vec![
            card_seg(state, *countered_by),
            text(" counters "),
            card_seg(state, *object_id),
        ],

        // A cast cancellation has no narrated log entry.
        GameEvent::SpellCastCancelled { .. } => vec![],

        GameEvent::Attached {
            attachment_id,
            target,
        } => {
            let mut segments = vec![
                card_seg(state, *attachment_id),
                text(" becomes attached to "),
            ];
            match target {
                TargetRef::Object(object_id) => segments.push(card_seg(state, *object_id)),
                TargetRef::Player(player_id) => segments.push(player_seg(state, *player_id)),
            }
            segments
        }

        GameEvent::Unattached {
            attachment_id,
            old_target,
            ..
        } => {
            let mut segments = vec![
                card_seg(state, *attachment_id),
                text(" becomes unattached from "),
            ];
            match old_target {
                TargetRef::Object(object_id) => segments.push(card_seg(state, *object_id)),
                TargetRef::Player(player_id) => segments.push(player_seg(state, *player_id)),
            }
            segments
        }

        // CR 116.2c: a player-visible special action with no log line would be a
        // defect. The group key is engine bookkeeping and is deliberately not
        // rendered — the source permanent is the player-meaningful identity.
        GameEvent::ContinuousEffectEnded {
            group: _,
            source_id,
            player,
        } => vec![
            player_seg(state, *player),
            text(" pays to end "),
            card_seg(state, *source_id),
            text("'s effect"),
        ],

        // CR 111.1 + CR 603.6a: `from: None` indicates token creation (no prior
        // zone). Render without a source zone to avoid "moves from None to
        // Battlefield" — the `TokenCreated` event carries the created-token
        // name/controller for richer logging.
        GameEvent::ZoneChanged {
            object_id,
            from: Some(from),
            to,
            record,
        } => {
            // CR 400.2 + CR 406.3: if the card left a public zone face up, its
            // identity was public. However, if the card arrives face up (e.g. an
            // adventure spell exiled as a creature), the log should show the name
            // it has in the destination zone (the after-state name). If it arrives
            // face down (e.g. Yedora's graveyard return), the after-state name is
            // empty, so we must use the move's recorded name. As a defense against
            // snapshots taken after the face-down profile cleared the name, fall
            // back to the trigger-source LKI snapshot when the record name is empty.
            let name_seg = if use_public_departure_name {
                let name = if record.name.is_empty() {
                    record
                        .trigger_source_context()
                        .and_then(|ctx| (!ctx.lki.name.is_empty()).then_some(ctx.lki.name.clone()))
                        .unwrap_or_default()
                } else {
                    record.name.clone()
                };
                LogSegment::CardName {
                    name,
                    object_id: *object_id,
                }
            } else {
                card_seg(state, *object_id)
            };
            vec![
                name_seg,
                text(" moves from "),
                LogSegment::Zone(*from),
                text(" to "),
                LogSegment::Zone(*to),
            ]
        }
        GameEvent::ZoneChanged {
            object_id,
            from: None,
            to,
            ..
        } => vec![
            card_seg(state, *object_id),
            text(" enters "),
            LogSegment::Zone(*to),
        ],

        GameEvent::LandPlayed {
            object_id,
            player_id,
            ..
        } => vec![
            player_seg(state, *player_id),
            text(" plays "),
            card_seg(state, *object_id),
        ],

        GameEvent::CardDrawn { player_id, .. } => {
            vec![player_seg(state, *player_id), text(" draws a card")]
        }

        GameEvent::CardsDrawn {
            player_id, count, ..
        } => vec![
            player_seg(state, *player_id),
            text(" draws "),
            num(*count as i32),
            text(" cards"),
        ],

        GameEvent::Discarded {
            player_id,
            object_id,
            ..
        } => vec![
            player_seg(state, *player_id),
            text(" discards "),
            card_seg(state, *object_id),
        ],

        GameEvent::Cycled {
            player_id,
            object_id,
        } => vec![
            player_seg(state, *player_id),
            text(" cycles "),
            card_seg(state, *object_id),
        ],

        GameEvent::CardsRevealed {
            player, card_names, ..
        } => vec![
            player_seg(state, *player),
            text(" reveals: "),
            text(&card_names.join(", ")),
        ],

        // CR 101.4: one line for the whole simultaneous reveal — the numbers
        // become public together, so rendering them per-player would imply an
        // ordering the rules do not have.
        GameEvent::ChosenNumbersRevealed { numbers } => {
            let mut segments = vec![text("Chosen numbers revealed: ")];
            for (index, (player, value)) in numbers.iter().enumerate() {
                if index > 0 {
                    segments.push(text(", "));
                }
                segments.push(player_seg(state, *player));
                segments.push(text(" "));
                segments.push(exact_u32_segment(*value));
            }
            segments
        }

        GameEvent::LifeChanged {
            player_id,
            amount,
            new_total,
            ..
        } => with_life_total_suffix(
            [
                player_seg(state, *player_id),
                text(if *amount < 0 { " loses " } else { " gains " }),
                exact_u32_segment(amount.unsigned_abs()),
                text(" life"),
            ],
            life_total_suffix(state, *player_id, *amount, *new_total),
        ),

        // Names the rule, not just the loss: the `LifeChanged` event that
        // follows says a player lost life, and only this says why.
        GameEvent::ManaBurn { player_id, amount } => vec![
            player_seg(state, *player_id),
            text(" loses "),
            exact_u32_segment(*amount),
            text(" life to mana burn"),
        ],

        // CR 702.179b: speed belongs to a player, who has none until a rule or
        // effect sets it, so the line names it as that player's speed. The log
        // shows an absent speed as 0, the value CR 702.179f gives it for effects
        // that refer to speed.
        GameEvent::SpeedChanged {
            player,
            old_speed,
            new_speed,
        } => {
            let old_speed = i32::from(old_speed.unwrap_or(0));
            let new_speed = i32::from(new_speed.unwrap_or(0));
            vec![
                player_seg(state, *player),
                text("'s speed changes from "),
                num(old_speed),
                text(" to "),
                num(new_speed),
            ]
        }

        GameEvent::DamageDealt {
            source_id,
            target,
            amount,
            is_combat,
            ..
        } => {
            let combat_text = if *is_combat {
                " combat damage to "
            } else {
                " damage to "
            };
            let target_seg = match target {
                TargetRef::Player(pid) => player_seg(state, *pid),
                TargetRef::Object(oid) => card_seg(state, *oid),
            };
            with_life_total_suffix(
                [
                    card_seg(state, *source_id),
                    text(" deals "),
                    exact_u32_segment(*amount),
                    text(combat_text),
                    target_seg,
                ],
                damage_life_suffix,
            )
        }

        GameEvent::DamagePrevented {
            damage_batch_id: _,
            source_id,
            target,
            amount,
            hits: _,
            is_combat: _,
        } => {
            let target_seg = match target {
                TargetRef::Player(pid) => player_seg(state, *pid),
                TargetRef::Object(oid) => card_seg(state, *oid),
            };
            vec![
                exact_u32_segment(*amount),
                text(" damage to "),
                target_seg,
                text(" from "),
                card_seg(state, *source_id),
                text(" prevented"),
            ]
        }

        GameEvent::AttackersDeclared {
            attacker_ids,
            defending_player,
            attacks,
            ..
        } => {
            // The legacy fallback keeps pre-`attacks` snapshots legible. New
            // declarations preserve each attacker's actual target, which may be
            // a different player, planeswalker, or battle.
            let attack_targets: Vec<_> = if attacks.is_empty() {
                attacker_ids
                    .iter()
                    .copied()
                    .map(|attacker| (attacker, AttackTarget::Player(*defending_player)))
                    .collect()
            } else {
                attacks.clone()
            };
            let mut groups: Vec<(AttackTarget, Vec<ObjectId>)> = Vec::new();
            for (attacker, target) in attack_targets {
                if let Some((_, attackers)) =
                    groups.iter_mut().find(|(existing, _)| *existing == target)
                {
                    attackers.push(attacker);
                } else {
                    groups.push((target, vec![attacker]));
                }
            }

            let mut segs = Vec::new();
            for (group_index, (target, attackers)) in groups.iter().enumerate() {
                if group_index > 0 {
                    segs.push(text("; "));
                }
                for (attacker_index, attacker) in attackers.iter().enumerate() {
                    if attacker_index > 0 {
                        segs.push(text(if attacker_index + 1 == attackers.len() {
                            " and "
                        } else {
                            ", "
                        }));
                    }
                    segs.push(card_seg(state, *attacker));
                }
                segs.push(text(if attackers.len() == 1 {
                    " attacks "
                } else {
                    " attack "
                }));
                segs.push(attack_target_seg(state, *target));
            }
            segs
        }

        GameEvent::BlockersDeclared { assignments, .. } => {
            if assignments.is_empty() {
                return vec![text("No blockers declared")];
            }
            let mut segs = Vec::new();
            for (i, (blocker, attacker)) in assignments.iter().enumerate() {
                if i > 0 {
                    segs.push(text("; "));
                }
                segs.push(card_seg(state, *blocker));
                segs.push(text(" blocks "));
                segs.push(card_seg(state, *attacker));
            }
            segs
        }

        // CR 509.1h + CR 509.3c: an effect first made the attacker become blocked.
        GameEvent::AttackerBecameBlocked { attacker, .. } => {
            vec![card_seg(state, *attacker), text(" becomes blocked")]
        }

        // CR 509.3d: an attacker-side entering-blocker relationship or a
        // disambiguated per-blocker filtered firing carries this exact pair.
        GameEvent::AttackerBecameBlockedByFilteredBlocker { attacker, blocker } => {
            vec![
                card_seg(state, *blocker),
                text(" blocks "),
                card_seg(state, *attacker),
            ]
        }

        GameEvent::CombatDamageDealtToPlayer {
            player_id,
            source_amounts,
            total_damage,
            ..
        } => vec![
            player_seg(state, *player_id),
            text(" is dealt "),
            exact_u32_segment(*total_damage),
            text(" combat damage by "),
            num(source_amounts.len() as i32),
            text(if source_amounts.len() == 1 {
                " creature"
            } else {
                " creatures"
            }),
        ],

        GameEvent::ManaAdded {
            source_id,
            mana_type,
            ..
        } => vec![
            card_seg(state, *source_id),
            text(" adds "),
            LogSegment::Mana(mana_type_symbol(*mana_type).to_string()),
            text(" mana"),
        ],
        // CR 500.5 + CR 703.4q: A unit was emptied from a pool at step end.
        GameEvent::ManaPoolEmptied {
            player_id, color, ..
        } => vec![
            player_seg(state, *player_id),
            text(" loses "),
            LogSegment::Mana(mana_type_symbol(*color).to_string()),
            text(" mana"),
        ],
        // CR 614.1a + CR 703.4q: A Transform handler recolored a unit at step end.
        GameEvent::ManaRecolored {
            player_id,
            from,
            to,
        } => vec![
            player_seg(state, *player_id),
            text("'s "),
            LogSegment::Mana(mana_type_symbol(*from).to_string()),
            text(" mana becomes "),
            LogSegment::Mana(mana_type_symbol(*to).to_string()),
        ],

        GameEvent::PermanentTapped { object_id, .. } => {
            vec![card_seg(state, *object_id), text(" tapped")]
        }

        GameEvent::PermanentUntapped { object_id } => {
            vec![card_seg(state, *object_id), text(" untapped")]
        }

        // CR 702.26d: phasing is not a move.
        GameEvent::PermanentPhasedOut { object_id, .. } => {
            permanent_row(before, state, batch, index, *object_id, " phased out")
        }

        GameEvent::PermanentPhasedIn { object_id } => {
            permanent_row(before, state, batch, index, *object_id, " phased in")
        }

        GameEvent::PlayerPhasedOut { player_id } => {
            vec![player_seg(state, *player_id), text(" phased out")]
        }

        GameEvent::PlayerPhasedIn { player_id } => {
            vec![player_seg(state, *player_id), text(" phased in")]
        }

        GameEvent::DamageCleared { object_id } => {
            vec![text("Damage cleared from "), card_seg(state, *object_id)]
        }

        GameEvent::CounterAdded {
            object_id,
            counter_type,
            count,
            // CR 122.1: the log line names the counters and recipient; the placing
            // player is implied by the entry's stack/ability context, consistent
            // with every other counter-placement log line (actor deliberately
            // not surfaced).
            ..
        } => vec![
            exact_u32_segment(*count),
            text(" "),
            LogSegment::Keyword(counter_type.display_phrase().into_owned()),
            text(if *count == 1 {
                " counter on "
            } else {
                " counters on "
            }),
            card_seg(state, *object_id),
        ],

        GameEvent::ObjectIntensified { object_id, amount } => vec![
            card_seg(state, *object_id),
            text(" intensified by "),
            num(*amount as i32),
        ],

        GameEvent::Evolved { object_id } => {
            vec![card_seg(state, *object_id), text(" evolved")]
        }

        GameEvent::CounterRemoved {
            object_id,
            counter_type,
            count,
            ..
        } => vec![
            exact_u32_segment(*count),
            text(" "),
            LogSegment::Keyword(counter_type.display_phrase().into_owned()),
            text(if *count == 1 {
                " counter removed from "
            } else {
                " counters removed from "
            }),
            card_seg(state, *object_id),
        ],

        GameEvent::Transformed { object_id } => {
            vec![card_seg(state, *object_id), text(" transforms")]
        }

        // CR 701.42a: name both physical cards by their printed fronts — the
        // melded permanent's live name is already the combined back face's.
        GameEvent::Melded {
            object_id,
            partner_id,
            ..
        } => vec![
            printed_card_seg(state, *object_id),
            text(" and "),
            card_seg(state, *partner_id),
            text(" meld into "),
            card_seg(state, *object_id),
        ],

        // CR 710.4: the log names the permanent by its (now alternative,
        // CR 710.1b) characteristics, which `card_seg` reads live.
        GameEvent::Flipped { object_id } => {
            vec![card_seg(state, *object_id), text(" flips")]
        }

        GameEvent::Specialized { object_id, color } => {
            vec![
                card_seg(state, *object_id),
                text(" specializes into "),
                text(mana_color_name(*color)),
            ]
        }

        // CR 702.140c + CR 731.2: a mutating creature spell merged with a permanent.
        GameEvent::Mutated {
            merged_id,
            merging_id,
            ..
        } => vec![
            card_seg(state, *merging_id),
            text(" mutates onto "),
            card_seg(state, *merged_id),
        ],

        GameEvent::Augmented {
            merged_id,
            augmenting_id,
            ..
        } => vec![
            card_seg(state, *augmenting_id),
            text(" augments "),
            card_seg(state, *merged_id),
        ],

        GameEvent::TurnedFaceUp { object_id, .. } => {
            vec![card_seg(state, *object_id), text(" is turned face up")]
        }

        GameEvent::TurnedFaceDown { object_id } => {
            vec![card_seg(state, *object_id), text(" is turned face down")]
        }

        // CR 701.19a: this event marks the replacement of destruction, not
        // creation of the regeneration shield.
        GameEvent::Regenerated { object_id } => {
            permanent_row(before, state, batch, index, *object_id, " regenerates")
        }

        GameEvent::CreatureSuspected { object_id } => {
            vec![card_seg(state, *object_id), text(" becomes suspected")]
        }

        GameEvent::CreatureNoLongerSuspected { object_id } => {
            vec![card_seg(state, *object_id), text(" is no longer suspected")]
        }

        GameEvent::Detained { object_id } => {
            vec![card_seg(state, *object_id), text(" is detained")]
        }

        GameEvent::BecamePrepared { object_id } => {
            vec![card_seg(state, *object_id), text(" becomes prepared")]
        }

        GameEvent::BecameUnprepared { object_id } => {
            vec![card_seg(state, *object_id), text(" becomes unprepared")]
        }

        GameEvent::CaseSolved { object_id } => {
            vec![card_seg(state, *object_id), text(" is solved")]
        }

        GameEvent::ClassLevelGained { object_id, level } => vec![
            card_seg(state, *object_id),
            text(" gains level "),
            num(*level as i32),
        ],

        // CR 732.1: day and night are game designations.
        GameEvent::DayNightChanged { new_state, .. } => {
            vec![
                text("It becomes "),
                LogSegment::Text(new_state.to_ascii_lowercase()),
            ]
        }

        GameEvent::TokenCreated {
            object_id, name, ..
        } => vec![
            LogSegment::CardName {
                name: name.clone(),
                object_id: *object_id,
            },
            text(" token is created"),
        ],

        // CR 400.2: every player reads this log. A card conjured into a hidden zone
        // is never identified as an object, and named only if the instruction said
        // which card it is.
        GameEvent::ObjectConjured {
            object_id: _,
            name,
            audience:
                ConjuredCardAudience::HiddenZone {
                    owner,
                    zone,
                    name: disclosure,
                },
        } => vec![
            text("Conjured: "),
            text(match disclosure {
                ConjuredCardName::Announced => name,
                ConjuredCardName::Secret => "a card",
            }),
            text(" into "),
            player_seg(state, *owner),
            text("'s "),
            LogSegment::Zone(*zone),
        ],
        GameEvent::ObjectConjured {
            object_id: _,
            name: _,
            audience: ConjuredCardAudience::Unrecorded,
        } => vec![text("Conjured: a card")],
        GameEvent::ObjectConjured {
            object_id,
            name,
            audience: ConjuredCardAudience::Everyone,
        } => vec![
            text("Conjured: "),
            LogSegment::CardName {
                name: name.clone(),
                object_id: *object_id,
            },
        ],

        // CR 707.13: a copy created from a name, not a conjure — the log must not
        // call it one, or the player reads a permanent card where there is a copy
        // CR 704.5e is about to sweep.
        GameEvent::CardCopyCreated { object_id, name } => vec![
            text("Copy created: "),
            LogSegment::CardName {
                name: name.clone(),
                object_id: *object_id,
            },
        ],

        GameEvent::CreatureDestroyed { object_id, .. } => {
            vec![card_seg(state, *object_id), text(" is destroyed")]
        }

        GameEvent::PermanentSacrificed {
            object_id,
            player_id,
            ..
        } => vec![
            player_seg(state, *player_id),
            text(" sacrifices "),
            card_seg(state, *object_id),
        ],

        GameEvent::ControllerChanged {
            object_id,
            old_controller,
            new_controller,
            evidence: _,
        } => vec![
            card_seg(state, *object_id),
            text(" changed controller from "),
            player_seg(state, *old_controller),
            text(" to "),
            player_seg(state, *new_controller),
        ],

        GameEvent::EffectResolved {
            kind: EffectKind::BidLife,
            source_id,
            ..
        } => {
            vec![text("Bidding ends for "), card_seg(state, *source_id)]
        }
        GameEvent::EffectResolved { source_id, .. } => {
            vec![card_seg(state, *source_id), text("'s effect resolves")]
        }

        GameEvent::BecomesTarget {
            target, source_id, ..
        } => {
            let mut segments = Vec::new();
            match target {
                TargetRef::Object(object_id) => segments.push(card_seg(state, *object_id)),
                TargetRef::Player(player_id) => segments.push(player_seg(state, *player_id)),
            }
            segments.push(text(" is targeted by "));
            segments.push(card_seg(state, *source_id));
            segments
        }

        GameEvent::ReplacementApplied {
            source_id,
            event_type,
        } => vec![
            card_seg(state, *source_id),
            text(" replacement applied: "),
            text(event_type),
        ],

        GameEvent::CrimeCommitted { player_id } => {
            vec![player_seg(state, *player_id), text(" commits a crime")]
        }

        GameEvent::PlayerLost { player_id, reasons } => {
            // CR 810.8a: a team that shares a life total loses as one, so a row
            // must not blame one member for what the other did.
            let mut message =
                String::from(if super::topology::has_shared_life(state, *player_id) {
                    "'s team loses the game"
                } else {
                    " loses the game"
                });
            if !reasons.is_empty() {
                message.push_str(": ");
                message.push_str(&super::elimination::public_loss_reasons(reasons));
            }
            vec![player_seg(state, *player_id), LogSegment::Text(message)]
        }

        GameEvent::PlayerEliminated { player_id } => {
            vec![player_seg(state, *player_id), text(" is eliminated")]
        }

        GameEvent::MulliganStarted => vec![text("Mulligan phase begins")],

        // CR 103.1: concise one-line summary of the starting-player roll-off;
        // round-by-round detail lives in the structured event for the UI.
        GameEvent::StartingPlayerContest { winner, .. } => vec![
            player_seg(state, *winner),
            text(" wins the roll and chooses who takes the first turn"),
        ],

        GameEvent::GameOver { winner } => match winner {
            Some(pid) => vec![
                text("Game over — "),
                player_seg(state, *pid),
                text(" wins!"),
            ],
            None => vec![text("Game over — Draw")],
        },

        // CR 733.2: engine-authored game-flow message — raw text, not t()-wrapped
        // (the i18n boundary keeps engine/log pass-through strings raw).
        GameEvent::ResolutionHalted { .. } => {
            vec![text("Resolution halted — possible mandatory loop")]
        }

        // CR 733.2a: engine-authored raw text, like `ResolutionHalted` above.
        GameEvent::ShortcutRepetition {
            controller,
            repetition,
        } => vec![
            player_seg(state, *controller),
            text(" repeats the loop — repetition "),
            num(crate::game::arithmetic::u32_to_i32_saturating(*repetition)),
        ],

        GameEvent::EmblemCreated { player_id, .. } => {
            vec![player_seg(state, *player_id), text(" gets an emblem")]
        }
        GameEvent::MonarchChanged { player_id } => {
            vec![player_seg(state, *player_id), text(" is the monarch")]
        }

        GameEvent::CityBlessingGained { player_id } => {
            vec![
                player_seg(state, *player_id),
                text(" gets the city's blessing"),
            ]
        }

        GameEvent::EnduringStoryGained { player_id } => {
            vec![
                player_seg(state, *player_id),
                text(" gains an enduring story"),
            ]
        }

        GameEvent::DieRolled {
            player_id,
            sides,
            result,
            ..
        } => match result {
            // CR 706.2: use the recorded result after any modifiers.
            Some(r) => vec![
                player_seg(state, *player_id),
                text(" rolls a d"),
                num(i32::from(*sides)),
                text(": "),
                num(i32::from(*r)),
            ],
            // CR 901.9d / CR 706.7: the symbolic planar die has no numeric face.
            None => vec![player_seg(state, *player_id), text(" rolls the planar die")],
        },

        // CR 706.6: the ignored roll's natural value, for display only. The
        // ignored roll never happened rules-wise; this line narrates what the
        // lowest roll was so the replacement is visible.
        GameEvent::DieRollIgnored {
            player_id,
            sides,
            result,
        } => vec![
            player_seg(state, *player_id),
            text(" ignores the lowest d"),
            num(*sides as i32),
            text(" roll: "),
            num(*result as i32),
        ],

        GameEvent::CoinFlipped { player_id, won, .. } => vec![
            player_seg(state, *player_id),
            text(" flips a coin: "),
            text(if *won { "wins" } else { "loses" }),
        ],

        // Un-card actions (no CR entry): narrate the gestures and spoken phrases.
        GameEvent::UnTellPerformed { player, tell } => vec![
            player_seg(state, *player),
            text(&format!(" {}", tell.log_phrase())),
        ],

        GameEvent::PhraseSaid { player, phrase } => vec![
            player_seg(state, *player),
            text(&format!(" says \"{phrase}\"")),
        ],

        GameEvent::GotchaSaid { player, .. } => {
            vec![player_seg(state, *player), text(" says \"Gotcha!\"")]
        }

        GameEvent::ObjectTouched { player, object_id } => vec![
            player_seg(state, *player),
            text(" touches "),
            card_seg(state, *object_id),
        ],

        GameEvent::RingTemptsYou { player_id, .. } => {
            vec![text("The Ring tempts "), player_seg(state, *player_id)]
        }

        GameEvent::CreatureExploited {
            exploiter,
            sacrificed,
            ..
        } => vec![
            card_seg(state, *exploiter),
            text(" exploits "),
            card_seg(state, *sacrificed),
        ],

        GameEvent::Firebend {
            source_id,
            controller,
        } => vec![
            card_seg(state, *source_id),
            text(" firebends ("),
            player_seg(state, *controller),
            text(")"),
        ],

        GameEvent::Airbend {
            source_id,
            controller,
        } => vec![
            card_seg(state, *source_id),
            text(" airbends ("),
            player_seg(state, *controller),
            text(")"),
        ],

        GameEvent::Earthbend {
            source_id,
            controller,
        } => vec![
            card_seg(state, *source_id),
            text(" earthbends ("),
            player_seg(state, *controller),
            text(")"),
        ],

        GameEvent::Waterbend {
            source_id,
            controller,
        } => vec![
            card_seg(state, *source_id),
            text(" waterbends ("),
            player_seg(state, *controller),
            text(")"),
        ],

        GameEvent::CompanionRevealed {
            player, card_name, ..
        } => vec![
            player_seg(state, *player),
            text(" reveals "),
            text(card_name),
            text(" as their companion"),
        ],

        GameEvent::CompanionMovedToHand {
            player, card_name, ..
        } => vec![
            player_seg(state, *player),
            text(" puts their companion "),
            text(card_name),
            text(" into their hand"),
        ],

        // CR 107.14: paying energy removes counters; not every removal is a payment.
        GameEvent::EnergyChanged { player, delta } => vec![
            player_seg(state, *player),
            text(if *delta > 0 { " gets " } else { " loses " }),
            exact_u32_segment(delta.unsigned_abs()),
            text(" energy"),
        ],

        GameEvent::PlayerCounterChanged {
            player,
            counter_kind,
            delta,
        } => {
            let count = delta.unsigned_abs();
            vec![
                player_seg(state, *player),
                text(if *delta > 0 { " gets " } else { " loses " }),
                exact_u32_segment(count),
                LogSegment::Text(format!(
                    " {counter_kind} counter{}",
                    if count == 1 { "" } else { "s" }
                )),
            ]
        }

        GameEvent::ManaExpended {
            player_id,
            new_cumulative,
            ..
        } => vec![
            player_seg(state, *player_id),
            text(&format!(" expended (cumulative {})", new_cumulative)),
        ],

        GameEvent::PowerToughnessChanged {
            object_id,
            power,
            toughness,
            power_delta,
            toughness_delta,
            ..
        } => vec![
            card_seg(state, *object_id),
            text(&format!(
                " is now {}/{} ({:+}/{:+})",
                power, toughness, power_delta, toughness_delta
            )),
        ],

        GameEvent::VehicleCrewed {
            vehicle_id: None, ..
        }
        | GameEvent::Saddled { mount_id: None, .. } => vec![],
        GameEvent::VehicleCrewed {
            vehicle_id: Some(vehicle_id),
            creatures,
            ..
        } => {
            let mut segs = vec![card_seg(state, *vehicle_id), text(" crewed by ")];
            for (i, cid) in creatures.iter().enumerate() {
                if i > 0 {
                    segs.push(text(", "));
                }
                segs.push(card_seg(state, *cid));
            }
            segs
        }
        GameEvent::Stationed {
            spacecraft_id,
            creature_id,
            counters_added,
        } => vec![
            card_seg(state, *spacecraft_id),
            text(" stationed by "),
            card_seg(state, *creature_id),
            text(" (+"),
            exact_u32_segment(*counters_added),
            text(" charge)"),
        ],
        GameEvent::Saddled {
            mount_id: Some(mount_id),
            creatures,
            ..
        } => {
            let mut segs = vec![card_seg(state, *mount_id), text(" saddled by ")];
            for (i, cid) in creatures.iter().enumerate() {
                if i > 0 {
                    segs.push(text(", "));
                }
                segs.push(card_seg(state, *cid));
            }
            segs
        }
        // CR 309.4b-c: Name the room entered and what its room ability does.
        // Most room entries are automatic (single-arrow rooms, and the topmost
        // room on entering a dungeon), so the log is the only place a player
        // sees them.
        GameEvent::RoomEntered {
            player_id,
            dungeon,
            room_index,
            room_name,
        } => {
            let mut segs = vec![
                player_seg(state, *player_id),
                text(" entered "),
                text(room_name),
                text(" ("),
                text(&dungeon.to_string()),
                text(")"),
            ];
            let effect = crate::game::dungeon::room_text(*dungeon, *room_index);
            if !effect.is_empty() {
                segs.push(text(": "));
                segs.push(text(effect));
            }
            segs
        }
        GameEvent::RoomDoorUnlocked { .. } => vec![text("Room door unlocked")],
        GameEvent::DungeonCompleted { .. } => vec![text("Dungeon completed")],
        GameEvent::Planeswalked { .. } => vec![text("Planeswalked")],
        GameEvent::ChaosEnsued { .. } => vec![text("Chaos ensues")],
        GameEvent::PlanarDieRolled { player_id, face } => vec![
            player_seg(state, *player_id),
            text(" rolls the planar die: "),
            text(planar_die_face_label(*face)),
        ],
        GameEvent::SchemeSetInMotion { scheme_id, .. } => {
            vec![text("Set scheme in motion: "), card_seg(state, *scheme_id)]
        }
        GameEvent::SchemeAbandoned { scheme_id, .. } => {
            vec![text("Abandoned scheme: "), card_seg(state, *scheme_id)]
        }
        GameEvent::InitiativeTaken { player_id } => {
            vec![player_seg(state, *player_id), text(" takes the initiative")]
        }
        GameEvent::AttractionOpened { object_id, .. } => {
            vec![text("Opened Attraction "), card_seg(state, *object_id)]
        }
        GameEvent::ContraptionAssembled {
            object_id,
            sprocket,
            ..
        } => vec![
            text("Assembled Contraption "),
            card_seg(state, *object_id),
            text(" onto sprocket "),
            text(&sprocket.to_string()),
        ],
        GameEvent::StickerPlaced {
            object_id, kind, ..
        } => vec![
            text("Placed "),
            text(sticker_kind_label(*kind)),
            text(" sticker on "),
            card_seg(state, *object_id),
        ],
        GameEvent::AttractionsRolledToVisit { rolls, .. } => {
            // CR 701.52a: ONE turn-based action, so ONE log line — a count-
            // raising replacement (CR 706.6) that leaves several surviving dice
            // lists them together rather than reporting the action twice.
            vec![
                text("Rolled "),
                text(
                    &rolls
                        .iter()
                        .map(u8::to_string)
                        .collect::<Vec<_>>()
                        .join(", "),
                ),
                text(" to visit Attractions"),
            ]
        }
        GameEvent::AttractionVisited {
            attraction_id,
            roll,
            ..
        } => {
            vec![
                text("Visited Attraction "),
                card_seg(state, *attraction_id),
                text(" (rolled "),
                text(&roll.to_string()),
                text(")"),
            ]
        }
        GameEvent::ContraptionCranked {
            contraption_id,
            sprocket,
            ..
        } => vec![
            text("Cranked Contraption "),
            card_seg(state, *contraption_id),
            text(" on sprocket "),
            text(&sprocket.to_string()),
        ],
        GameEvent::Clash { .. } => vec![text("Clash")],
        // CR 608.2d: a card name chosen as the spell or ability resolves is public
        // information, so the log states the name itself.
        GameEvent::CardNamed {
            player_id,
            source_id,
            name,
        } => {
            let mut segments = vec![player_seg(state, *player_id), text(" names "), text(name)];
            if let Some(source) = source_id.and_then(|id| public_card_seg(before, state, id)) {
                segments.push(text(" for "));
                segments.push(source);
            }
            segments
        }
        GameEvent::PhysicalContestStarted { kind, participants } => vec![
            player_seg(state, participants[0]),
            text(" and "),
            player_seg(state, participants[1]),
            text(match kind {
                ContestKind::Staring => " begin a staring contest",
                ContestKind::BreathHolding => " begin a breath-holding contest",
            }),
        ],
        GameEvent::PhysicalContestResolved { result, .. } => match result {
            ContestResult::Outcome(ContestOutcome::Decided { winner, .. }) => {
                vec![player_seg(state, *winner), text(" wins the contest")]
            }
            ContestResult::Outcome(ContestOutcome::Tie) => {
                vec![text("The contest ends in a tie; nothing happens")]
            }
            ContestResult::Cancelled(_) => vec![text("The contest was cancelled; nothing happens")],
        },

        GameEvent::VoteCast { voter, choice, .. } => {
            vec![player_seg(state, *voter), text(" voted "), text(choice)]
        }
        GameEvent::VoteResolved { tallies, .. } => {
            let mut segs = vec![text("Vote resolved: ")];
            for (i, (label, count)) in tallies.iter().enumerate() {
                if i > 0 {
                    segs.push(text(", "));
                }
                segs.push(text(label));
                segs.push(text(": "));
                segs.push(text(&count.to_string()));
            }
            segs
        }
        GameEvent::XValueChosen { value, .. } => {
            vec![text("Chose X = "), text(&value.to_string())]
        }
        GameEvent::CombatTaxPaid {
            player,
            total_mana_value,
        } => vec![
            player_seg(state, *player),
            text(" paid combat tax ("),
            num(*total_mana_value as i32),
            text(" mana)"),
        ],
        GameEvent::CombatTaxDeclined { player, dropped } => vec![
            player_seg(state, *player),
            text(" declined combat tax ("),
            num(dropped.len() as i32),
            text(if dropped.len() == 1 {
                " creature dropped)"
            } else {
                " creatures dropped)"
            }),
        ],
        GameEvent::CascadeMissed {
            controller,
            exiled_count,
            ..
        } => vec![
            player_seg(state, *controller),
            text(" cascaded but found no eligible card ("),
            exact_u32_segment(*exiled_count),
            text(if *exiled_count == 1 {
                " card exiled)"
            } else {
                " cards exiled)"
            }),
        ],

        GameEvent::DebugActionUsed {
            player_id,
            description,
        } => vec![
            player_seg(state, *player_id),
            text(" used debug: "),
            text(description),
        ],
        GameEvent::DebugPermissionGranted { host, player_id } => vec![
            player_seg(state, *host),
            text(" granted debug actions to "),
            player_seg(state, *player_id),
        ],
        GameEvent::DebugPermissionRevoked { host, player_id } => vec![
            player_seg(state, *host),
            text(" revoked debug actions from "),
            player_seg(state, *player_id),
        ],
        GameEvent::Foretold { player_id, .. } => {
            vec![player_seg(state, *player_id), text(" foretold a card")]
        }
        // CR 702.143d: an effect made an exiled card foretold (no foretelling
        // player — the card itself became foretold).
        GameEvent::BecameForetold { .. } => vec![text("An exiled card becomes foretold")],
        // CR 106.12a: `TappedForMana` is the per-resolution trigger event for
        // `TapsForMana` matchers. The per-unit `ManaAdded` events already
        // produce the user-facing "adds X mana" log lines, so this event is
        // internal plumbing and emits no segments of its own.
        GameEvent::TappedForMana { .. } | GameEvent::ManaAbilityProduced { .. } => vec![],
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::game::engine::{
        apply, start_game, start_game_skip_mulligan, start_game_with_starting_player,
    };
    use crate::game::zones::create_object;
    use crate::types::actions::GameAction;
    use crate::types::game_state::terminal_battlefield_departure_row;
    use crate::types::game_state::StackEntryKind;
    use crate::types::game_state::WaitingFor;
    use crate::types::identifiers::CardId;
    use crate::types::match_config::{MatchConfig, MatchPhase, MatchType};
    use crate::types::resolved_commands::RulesExecutionNodeRef;

    /// CR 107.14 + CR 122.1: an energy decrease is narrated as a loss, since the same event
    /// records both a payment of {E} and Final Act's "Each opponent loses all counters"; an
    /// increase is still narrated as getting energy.
    #[test]
    fn energy_decrease_reads_as_a_loss_and_increase_as_a_gain() {
        let state = GameState::new_two_player(42);
        let words = |delta: i32| -> Vec<LogSegment> {
            format_segments(
                &GameEvent::EnergyChanged {
                    player: PlayerId(1),
                    delta,
                },
                &state,
            )
            .into_iter()
            .filter(|segment| !matches!(segment, LogSegment::PlayerName { .. }))
            .collect()
        };
        assert_eq!(
            words(-3),
            vec![
                LogSegment::Text(" loses ".to_string()),
                LogSegment::Number(3),
                LogSegment::Text(" energy".to_string()),
            ]
        );
        assert_eq!(
            words(2),
            vec![
                LogSegment::Text(" gets ".to_string()),
                LogSegment::Number(2),
                LogSegment::Text(" energy".to_string()),
            ]
        );
        assert_eq!(
            words(i32::MIN),
            vec![text(" loses "), text("2147483648"), text(" energy")],
        );
    }

    #[test]
    fn public_fact_loss_only_replaces_a_matching_later_elimination() {
        let state = GameState::new_two_player(42);
        let entries = resolve_log_entries(
            &[
                GameEvent::PlayerEliminated {
                    player_id: PlayerId(0),
                },
                GameEvent::PlayerLost {
                    player_id: PlayerId(0),
                    reasons: [
                        crate::types::events::LossReason::OpponentWon,
                        crate::types::events::LossReason::EffectStatedLoss,
                        crate::types::events::LossReason::Conceded,
                        crate::types::events::LossReason::CommanderDamage,
                        crate::types::events::LossReason::Poison,
                        crate::types::events::LossReason::DrewFromEmptyLibrary,
                        crate::types::events::LossReason::LifeTotal,
                    ]
                    .into(),
                },
                GameEvent::PlayerEliminated {
                    player_id: PlayerId(1),
                },
                GameEvent::PlayerEliminated {
                    player_id: PlayerId(0),
                },
            ],
            &state,
            &state,
        );
        assert_eq!(
            entries.into_iter().map(|entry| entry.segments).collect::<Vec<_>>(),
            [
                vec![player_seg(&state, PlayerId(0)), text(" is eliminated")],
                vec![player_seg(&state, PlayerId(0)), text(concat!(
                    " loses the game: life total at 0 or less; attempted to draw from an empty library; ",
                    "poison limit reached; commander combat-damage limit reached; concession; ",
                    "an effect says they lose; an opponent won by an effect"
                ))],
                vec![player_seg(&state, PlayerId(1)), text(" is eliminated")],
            ]
        );
    }

    /// CR 701.17a + CR 701.17c: the paired `ZoneChanged` names the milled card, so the
    /// trigger-facing mill event is dropped rather than narrated twice.
    #[test]
    fn milled_is_excluded_from_the_log() {
        let milled = GameEvent::Milled {
            player_id: PlayerId(0),
            object_id: ObjectId(7),
            to: crate::types::zones::Zone::Graveyard,
        };
        assert!(should_exclude_event(&milled));

        // Live control in the same invocation: a predicate stuck at `true`, or
        // one that never ran, cannot pass this leg.
        let cast = GameEvent::SpellCast {
            card_id: CardId(1),
            controller: PlayerId(0),
            object_id: ObjectId(7),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        };
        assert!(!should_exclude_event(&cast));
    }

    #[test]
    fn extra_turn_queue_row_does_not_advance_the_turn_boundary() {
        let state = GameState::new_two_player(42);
        let entries = resolve_log_entries(
            &[
                GameEvent::ExtraTurnCreated {
                    player_id: PlayerId(1),
                    anchor: PlayerId(0),
                },
                GameEvent::TurnStarted {
                    player_id: PlayerId(1),
                    turn_number: 2,
                },
            ],
            &state,
            &state,
        );
        let [queue, start] = entries.as_slice() else {
            panic!("expected separate queue and turn-start rows: {entries:?}");
        };
        assert_eq!(
            queue.segments,
            [
                player_seg(&state, PlayerId(1)),
                text(" gets an extra turn after "),
                player_seg(&state, PlayerId(0)),
                text("'s turn"),
            ]
        );
        assert_eq!(queue.category, LogCategory::Turn);
        assert_eq!(queue.presentation.importance, LogImportance::Context);
        assert_eq!(queue.presentation.tone, LogTone::Neutral);
        assert_eq!(queue.presentation.boundary, LogBoundary::None);
        assert_eq!(queue.turn, state.turn_number);
        assert_eq!(start.turn, 2);
        assert_eq!(start.presentation.boundary, LogBoundary::Turn);
    }

    #[test]
    fn empty_attack_declaration_is_excluded_from_the_log() {
        let no_attackers = GameEvent::AttackersDeclared {
            attacker_ids: vec![],
            defending_player: PlayerId(1),
            attacks: vec![],
            declaration_records: Vec::new(),
        };
        let attacker = GameEvent::AttackersDeclared {
            attacker_ids: vec![ObjectId(7)],
            defending_player: PlayerId(1),
            attacks: vec![],
            declaration_records: Vec::new(),
        };

        assert!(should_exclude_event(&no_attackers));
        assert!(!should_exclude_event(&attacker));
    }

    #[test]
    fn attack_log_uses_each_attackers_actual_target() {
        let mut state = GameState::new_two_player(42);
        let bear = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Balduvian Bears".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        let wolf = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Runeclaw Bear".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        let gideon = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Gideon Jura".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        let event = GameEvent::AttackersDeclared {
            attacker_ids: vec![bear, wolf],
            defending_player: PlayerId(1),
            attacks: vec![
                (bear, AttackTarget::Player(PlayerId(1))),
                (wolf, AttackTarget::Planeswalker(gideon)),
            ],
            declaration_records: Vec::new(),
        };

        assert_eq!(
            format_segments(&event, &state),
            vec![
                card_seg(&state, bear),
                text(" attacks "),
                player_seg(&state, PlayerId(1)),
                text("; "),
                card_seg(&state, wolf),
                text(" attacks "),
                card_seg(&state, gideon),
            ]
        );
    }

    #[test]
    fn countering_and_prevention_are_visible_in_timeline() {
        let countered = GameEvent::SpellCountered {
            object_id: ObjectId(7),
            countered_by: ObjectId(8),
            countered_by_controller: PlayerId(1),
        };
        let prevented = GameEvent::DamagePrevented {
            damage_batch_id: Default::default(),
            source_id: ObjectId(7),
            target: TargetRef::Player(PlayerId(1)),
            amount: 3,
            hits: Default::default(),
            is_combat: Default::default(),
        };

        assert_eq!(importance(&countered), LogImportance::Context);
        assert_eq!(importance(&prevented), LogImportance::Context);
    }

    #[test]
    fn combat_damage_summary_keeps_the_actual_total() {
        let state = GameState::new_two_player(42);
        let event = GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(ObjectId(7), 3), (ObjectId(8), 4)],
            total_damage: 7,
            source_incarnations: vec![],
        };

        assert_eq!(
            format_segments(&event, &state),
            vec![
                player_seg(&state, PlayerId(1)),
                text(" is dealt "),
                num(7),
                text(" combat damage by "),
                num(2),
                text(" creatures"),
            ]
        );
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn spell_cast_resolves_card_name() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::game_state::CastPaymentMode;

        let db = crate::database::card_db::CardDatabase::from_integration_fixture().unwrap();
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, &db);
        let swat = s.add_real_card(P0, "Deflecting Swat", Zone::Hand, &db);
        let bears = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, &db);
        for _ in 0..4 {
            s.add_basic_land(P0, ManaColor::Red);
        }
        let mut r = s.build();
        r.act(GameAction::CastSpell {
            object_id: bolt,
            card_id: r.state().objects[&bolt].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        let before = r.state().clone();
        assert!(matches!(&before.waiting_for,
            WaitingFor::TargetSelection { player: P0, target_slots, .. }
                if target_slots[0].legal_targets.contains(&TargetRef::Player(P1))));
        let answer = r
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .unwrap();
        let cast = |rows: Vec<GameLogEntry>| {
            let row = rows
                .into_iter()
                .find(|row| row.presentation.kind == Some(LogRowKind::Cast))
                .unwrap();
            assert_eq!(row.category, LogCategory::Stack);
            assert!(
                matches!(&row.segments[2], LogSegment::CardName { name, object_id }
                if name == "Lightning Bolt" && *object_id == bolt)
            );
            row.segments
        };
        let original = cast(answer.log_entries);
        assert_eq!(original[3..], [text(" on "), player_seg(&before, P1)]);
        r.cast(swat).target_object(bolt).commit();
        r.resolve_top();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));
        r.act(GameAction::DecideOptionalEffect { accept: true })
            .unwrap();
        assert!(matches!(&r.state().waiting_for,
            WaitingFor::RetargetChoice { player: P0, legal_new_targets, .. }
                if legal_new_targets.contains(&TargetRef::Player(P0))));
        r.act(GameAction::RetargetSpell {
            new_targets: vec![Some(TargetRef::Player(P0))],
        })
        .unwrap();

        // Supplemental re-projection against the changed endpoint, not a second publication.
        assert_eq!(
            cast(resolve_action_log_entries(
                &answer.events,
                &before,
                r.state()
            )),
            original
        );
        assert_eq!(
            cast(resolve_log_entries(&answer.events, &before, r.state())),
            original[..3]
        );
        r.resolve_top();
        assert_eq!((r.life(P0), r.life(P1)), (17, 20));
        assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });

        // Projection control: same cast and endpoints, only the recorded round trip differs.
        let mut after = before.clone();
        let mut events = apply(
            &mut after,
            P0,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bears)),
            },
        )
        .unwrap()
        .events;
        let project =
            |events: &[GameEvent]| cast(resolve_action_log_entries(events, &before, &after));
        assert_eq!(
            project(&events)[3..],
            [text(" on "), card_seg(&before, bears)]
        );
        events.push(GameEvent::TurnedFaceDown { object_id: bears });
        events.push(GameEvent::TurnedFaceUp {
            object_id: bears,
            incarnation: Some(before.objects[&bears].incarnation),
            zone: Some(Zone::Battlefield),
        });
        assert_eq!(project(&events), original[..3]);
    }

    /// CR 309.4b-c: Most room entries are automatic, so the log is where a
    /// player learns which room they landed in and what it does. It must also
    /// survive the default timeline filter (`LogImportance::Context`).
    #[test]
    fn room_entered_log_names_the_room_and_its_effect() {
        use crate::game::dungeon::DungeonId;

        let state = GameState::new_two_player(42);
        let entries = resolve_log_entries(
            &[GameEvent::RoomEntered {
                player_id: PlayerId(0),
                dungeon: DungeonId::LostMineOfPhandelver,
                room_index: 2,
                room_name: "Mine Tunnels".to_string(),
            }],
            &state,
            &state,
        );

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].presentation.importance, LogImportance::Context);
        assert_eq!(
            entries[0].segments,
            vec![
                LogSegment::PlayerName {
                    name: "Player 1".to_string(),
                    player_id: PlayerId(0),
                },
                LogSegment::Text(" entered ".to_string()),
                LogSegment::Text("Mine Tunnels".to_string()),
                LogSegment::Text(" (".to_string()),
                LogSegment::Text("Lost Mine of Phandelver".to_string()),
                LogSegment::Text(")".to_string()),
                LogSegment::Text(": ".to_string()),
                LogSegment::Text("Create a Treasure token.".to_string()),
            ]
        );
    }

    /// A player's speed change logs possessively ("Bob's speed changes from 2
    /// to 3"), with the player kept as a structured segment.
    #[test]
    fn speed_changed_log_line_is_possessive() {
        let mut state = GameState::new_two_player(42);
        state.log_player_names = vec!["Alice".to_string(), "Bob".to_string()];

        let entries = resolve_log_entries(
            &[GameEvent::SpeedChanged {
                player: PlayerId(1),
                old_speed: Some(2),
                new_speed: Some(3),
            }],
            &state,
            &state,
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].segments,
            vec![
                LogSegment::PlayerName {
                    name: "Bob".to_string(),
                    player_id: PlayerId(1),
                },
                LogSegment::Text("'s speed changes from ".to_string()),
                LogSegment::Number(2),
                LogSegment::Text(" to ".to_string()),
                LogSegment::Number(3),
            ]
        );

        // CR 704.5aa + CR 702.179b: a first-time gain starts from no speed, shown as 0.
        let entries = resolve_log_entries(
            &[GameEvent::SpeedChanged {
                player: PlayerId(0),
                old_speed: None,
                new_speed: Some(1),
            }],
            &state,
            &state,
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].segments,
            vec![
                LogSegment::PlayerName {
                    name: "Alice".to_string(),
                    player_id: PlayerId(0),
                },
                LogSegment::Text("'s speed changes from ".to_string()),
                LogSegment::Number(0),
                LogSegment::Text(" to ".to_string()),
                LogSegment::Number(1),
            ]
        );
    }

    #[test]
    fn completed_scry_has_a_public_count_only_log_entry() {
        let state = GameState::new_two_player(42);
        let entries = resolve_log_entries(
            &[GameEvent::PlayerPerformedAction {
                player_id: PlayerId(0),
                action: crate::types::events::PlayerActionKind::Scry,
                look_count: Some(3),
                scry_bottom_count: Some(2),
                scry_top_count: Some(1),
            }],
            &state,
            &state,
        );

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].presentation.visibility, LogVisibility::Public);
        assert_eq!(
            entries[0].segments,
            vec![
                LogSegment::PlayerName {
                    name: "Player 1".to_string(),
                    player_id: PlayerId(0),
                },
                LogSegment::Text(" scries ".to_string()),
                LogSegment::Number(3),
                LogSegment::Text(": ".to_string()),
                LogSegment::Number(1),
                LogSegment::Text(" on top and ".to_string()),
                LogSegment::Number(2),
                LogSegment::Text(" on bottom".to_string()),
            ]
        );
    }

    /// CR 601.2i / CR 602.2b + CR 734.1:
    /// a faced dilemma is public information narrated once, at stack placement,
    /// through `FaceDilemmaPlaced`. The choice-time `PlayerPerformedAction
    /// { FaceDilemma }` ledger event is not narrated (a cancelled announcement
    /// must leave no line); the scry entry beside it is the positive control that
    /// the rest of the player-action family still renders.
    #[test]
    fn a_faced_dilemma_is_narrated_once_at_placement() {
        use crate::types::events::PlayerActionKind;

        let state = GameState::new_two_player(42);
        let choice_time = GameEvent::PlayerPerformedAction {
            player_id: PlayerId(0),
            action: PlayerActionKind::FaceDilemma,
            look_count: None,
            scry_bottom_count: None,
            scry_top_count: None,
        };
        let scry = GameEvent::PlayerPerformedAction {
            player_id: PlayerId(0),
            action: PlayerActionKind::Scry,
            look_count: Some(1),
            scry_bottom_count: Some(0),
            scry_top_count: Some(1),
        };
        assert!(should_exclude_event(&choice_time));
        assert!(!should_exclude_event(&scry));

        let before_placement = resolve_log_entries(&[choice_time.clone(), scry], &state, &state);
        assert_eq!(
            before_placement.len(),
            1,
            "only the scry entry is narrated while the dilemma is unplaced"
        );

        let placed = GameEvent::FaceDilemmaPlaced {
            player_id: PlayerId(0),
        };
        assert!(!should_exclude_event(&placed));
        let entries = resolve_log_entries(&[choice_time, placed], &state, &state);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].presentation.visibility, LogVisibility::Public);
        assert_eq!(
            entries[0].segments,
            vec![
                LogSegment::PlayerName {
                    name: "Player 1".to_string(),
                    player_id: PlayerId(0),
                },
                LogSegment::Text(" ".to_string()),
                LogSegment::Text("faces a dilemma".to_string()),
            ]
        );
    }

    #[test]
    fn public_log_hides_hand_to_library_but_keeps_public_discard() {
        use crate::types::game_state::ZoneChangeRecord;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let mulligan = create_object(
            &mut state,
            CardId(98),
            PlayerId(1),
            "Secret Mulligan Card".to_string(),
            Zone::Library,
        );
        let discarded = create_object(
            &mut state,
            CardId(99),
            PlayerId(1),
            "Public Discard".to_string(),
            Zone::Graveyard,
        );
        let mut mulligan_record =
            ZoneChangeRecord::test_minimal(mulligan, Some(Zone::Hand), Zone::Library);
        mulligan_record.name = "Secret Mulligan Card".to_string();
        let mut discard_record =
            ZoneChangeRecord::test_minimal(discarded, Some(Zone::Hand), Zone::Graveyard);
        discard_record.name = "Public Discard".to_string();
        let events = vec![
            GameEvent::ZoneChanged {
                object_id: mulligan,
                from: Some(Zone::Hand),
                to: Zone::Library,
                record: Box::new(mulligan_record),
            },
            GameEvent::ZoneChanged {
                object_id: discarded,
                from: Some(Zone::Hand),
                to: Zone::Graveyard,
                record: Box::new(discard_record),
            },
        ];

        let entries = resolve_log_entries(&events, &state, &state);
        assert_eq!(entries.len(), 1);
        assert!(entries[0].segments.iter().any(
            |segment| matches!(segment, LogSegment::CardName { name, .. } if name == "Public Discard")
        ));
        assert!(entries.iter().all(|entry| entry.segments.iter().all(
            |segment| !matches!(segment, LogSegment::CardName { name, .. } if name == "Secret Mulligan Card")
        )));
    }

    #[test]
    fn public_log_hides_foretold_card_name_and_hand_to_exile_record() {
        use crate::types::game_state::ZoneChangeRecord;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let foretold = create_object(
            &mut state,
            CardId(704),
            PlayerId(1),
            "Secret Foretell".to_string(),
            Zone::Exile,
        );
        let obj = state.objects.get_mut(&foretold).unwrap();
        obj.foretold = true;
        obj.face_down = true;
        let mut record = ZoneChangeRecord::test_minimal(foretold, Some(Zone::Hand), Zone::Exile);
        record.name = "Secret Foretell".to_string();
        record.owner = PlayerId(1);
        record.arrival.owner = PlayerId(1);
        let entries = resolve_log_entries(
            &[
                GameEvent::ZoneChanged {
                    object_id: foretold,
                    from: Some(Zone::Hand),
                    to: Zone::Exile,
                    record: Box::new(record),
                },
                GameEvent::Foretold {
                    player_id: PlayerId(1),
                    object_id: foretold,
                },
            ],
            &state,
            &state,
        );

        assert_eq!(entries.len(), 1);
        assert!(matches!(
            entries[0].segments.as_slice(),
            [LogSegment::PlayerName { player_id, .. }, LogSegment::Text(text)]
                if *player_id == PlayerId(1) && text == " foretold a card"
        ));
    }

    #[test]
    fn draw_player_action_is_excluded_but_other_actions_are_logged() {
        use crate::types::events::PlayerActionKind;

        let state = GameState::new_two_player(42);
        // The Draw ledger signal must not reach the visible log —
        // this assertion flips (entries.len() == 1) if the exclusion is reverted.
        let draw_event = GameEvent::PlayerPerformedAction {
            player_id: PlayerId(0),
            action: PlayerActionKind::Draw,
            look_count: None,
            scry_bottom_count: None,
            scry_top_count: None,
        };
        let draw_entries = resolve_log_entries(&[draw_event], &state, &state);
        assert!(
            draw_entries.is_empty(),
            "PlayerPerformedAction {{ Draw }} is a ledger-only signal and must be excluded from the log"
        );

        // Reach-guard against an over-broad exclusion: a non-Draw player action
        // (Scry) must still produce a log entry. Fails if someone excludes all
        // PlayerPerformedAction variants instead of just Draw.
        let scry_event = GameEvent::PlayerPerformedAction {
            player_id: PlayerId(0),
            action: PlayerActionKind::Scry,
            look_count: Some(1),
            scry_bottom_count: Some(0),
            scry_top_count: Some(1),
        };
        let scry_entries = resolve_log_entries(&[scry_event], &state, &state);
        assert_eq!(
            scry_entries.len(),
            1,
            "Non-Draw player actions must remain visible in the log"
        );
    }

    #[test]
    fn damage_dealt_non_combat_is_life_category() {
        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(1),
            target: TargetRef::Player(PlayerId(0)),
            amount: 3,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert_eq!(categorize(&event), LogCategory::Life);
    }

    #[test]
    fn damage_dealt_combat_is_combat_category() {
        let event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(1),
            target: TargetRef::Player(PlayerId(0)),
            amount: 3,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        assert_eq!(categorize(&event), LogCategory::Combat);
    }

    /// A segment citing an ability's stack entry that was on the stack when the
    /// batch began names the ability's source.
    #[test]
    fn stack_ability_segments_name_the_ability_source() {
        use crate::types::ability::{Effect, ResolvedAbility};
        use crate::types::game_state::StackEntry;
        let mut after = GameState::new_two_player(42);
        let pinger = create_object(
            &mut after,
            CardId(1),
            PlayerId(0),
            "Pinger".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        let countered_by = create_object(
            &mut after,
            CardId(2),
            PlayerId(1),
            "Stifle".to_string(),
            crate::types::zones::Zone::Graveyard,
        );
        let entry = ObjectId(after.next_object_id);
        after.next_object_id += 1;
        let mut before = after.clone();
        before.stack.push_back(StackEntry {
            id: entry,
            source_id: pinger,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: pinger,
                ability: Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    vec![],
                    pinger,
                    PlayerId(0),
                )),
            },
        });
        let events = [
            GameEvent::BecomesTarget {
                target: TargetRef::Object(entry),
                source_id: countered_by,
                source_controller: PlayerId(1),
                targeter: None,
            },
            GameEvent::SpellCountered {
                object_id: entry,
                countered_by,
                countered_by_controller: PlayerId(1),
            },
        ];
        let entries = resolve_log_entries(&events, &before, &after);
        let cards: Vec<Vec<(&str, ObjectId)>> = entries
            .iter()
            .map(|entry| {
                entry
                    .segments
                    .iter()
                    .filter_map(|segment| match segment {
                        LogSegment::CardName { name, object_id } => {
                            Some((name.as_str(), *object_id))
                        }
                        _ => None,
                    })
                    .collect()
            })
            .collect();
        assert_eq!(
            cards,
            vec![
                vec![("Pinger", pinger), ("Stifle", countered_by)],
                vec![("Stifle", countered_by), ("Pinger", pinger)],
            ]
        );
    }

    /// Only an ability's entry is renamed to its source: an entry that is
    /// neither a spell nor an ability keeps the id the segment cites.
    #[test]
    fn combat_damage_entry_segment_is_not_renamed_to_a_source() {
        use crate::types::ability::{Effect, ResolvedAbility};
        use crate::types::game_state::{CombatDamageSubStep, StackEntry};
        let mut state = GameState::new_two_player(42);
        let pinger = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Pinger".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        let attacker = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Attacker".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        let ability_entry = ObjectId(state.next_object_id);
        let damage_entry = ObjectId(state.next_object_id + 1);
        state.next_object_id += 2;
        state.stack.push_back(StackEntry {
            id: ability_entry,
            source_id: pinger,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: pinger,
                ability: Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    vec![],
                    pinger,
                    PlayerId(0),
                )),
            },
        });
        state.stack.push_back(StackEntry {
            id: damage_entry,
            source_id: attacker,
            controller: PlayerId(0),
            kind: StackEntryKind::CombatDamage {
                sub_step: CombatDamageSubStep::Regular,
                assignments: vec![],
            },
        });
        let mut segments = [
            LogSegment::CardName {
                name: "ability entry".to_string(),
                object_id: ability_entry,
            },
            LogSegment::CardName {
                name: "damage entry".to_string(),
                object_id: damage_entry,
            },
        ];
        name_ability_entries_by_source(&mut segments, &state, &state);
        assert!(
            matches!(&segments[0], LogSegment::CardName { name, object_id }
                if name == "Pinger" && *object_id == pinger),
            "the ability entry names its source: {:?}",
            segments[0]
        );
        assert!(
            matches!(&segments[1], LogSegment::CardName { name, object_id }
                if name == "damage entry" && *object_id == damage_entry),
            "the combat-damage entry is left as cited: {:?}",
            segments[1]
        );
    }

    #[test]
    fn named_choice_guess_logs_as_debug_with_source() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Gollum, Scheming Guide".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        let event = GameEvent::CardPredicateGuessMade {
            player_id: PlayerId(1),
            source_id: Some(source_id),
            choice: "Nonland".to_string(),
        };
        let entries = resolve_log_entries(&[event], &state, &state);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].category, LogCategory::Debug);
        assert!(matches!(
            entries[0].segments.as_slice(),
            [
                LogSegment::PlayerName { player_id, .. },
                LogSegment::Text(guesses),
                LogSegment::Text(choice),
                LogSegment::Text(for_text),
                LogSegment::CardName { name, .. },
            ] if *player_id == PlayerId(1)
                && guesses == " guesses "
                && choice == "Nonland"
                && for_text == " for "
                && name == "Gollum, Scheming Guide"
        ));
    }

    #[test]
    fn player_name_defaults_to_player_n() {
        let state = GameState::new_two_player(42);
        let name = resolve_player_name(&state, PlayerId(0));
        assert_eq!(name, "Player 1");
    }

    #[test]
    fn player_name_uses_log_player_names() {
        let mut state = GameState::new_two_player(42);
        state.log_player_names = vec!["Alice".to_string(), "Bob".to_string()];
        assert_eq!(resolve_player_name(&state, PlayerId(0)), "Alice");
        assert_eq!(resolve_player_name(&state, PlayerId(1)), "Bob");
    }

    #[test]
    fn unknown_object_falls_back_gracefully() {
        let state = GameState::new_two_player(42);
        let name = resolve_object_name(&state, ObjectId(999));
        assert_eq!(name, "(unknown #999)");
    }

    #[test]
    fn lki_name_fallback_works() {
        let mut state = GameState::new_two_player(42);
        state.lki_cache.insert(
            ObjectId(42),
            crate::types::game_state::LKISnapshot {
                name: "Grizzly Bears".to_string(),
                token_image_ref: None,
                power: (Some(2)).into(),
                toughness: (Some(2)).into(),
                base_power: (Some(2)).into(),
                base_toughness: (Some(2)).into(),
                mana_value: 2,
                controller: PlayerId(0),
                owner: PlayerId(0),
                card_types: vec![],
                subtypes: vec![],
                supertypes: vec![],
                keywords: vec![],
                colors: vec![],
                chosen_attributes: Vec::new(),
                counters: (HashMap::new()).into(),
                tapped: false,
                is_suspected: false,
                was_prepared: false,
                ring_bearer_of: None,
                attachments: Vec::new(),
                produceable_mana_types: Vec::new(),
                intensity: 0,
            },
        );
        assert_eq!(resolve_object_name(&state, ObjectId(42)), "Grizzly Bears");
    }

    fn decoded_life_change(amount: i32, total: Option<serde_json::Value>) -> GameEvent {
        let mut data = serde_json::json!({ "player_id": 1, "amount": amount });
        if let Some(total) = total {
            data["new_total"] = total;
        }
        serde_json::from_value(serde_json::json!({ "type": "LifeChanged", "data": data })).unwrap()
    }

    fn life_log_snapshot() -> GameState {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        state.players[1].life = 17;
        state
    }

    fn resolved_test_rows(events: &[GameEvent], state: &GameState) -> Vec<Vec<LogSegment>> {
        resolve_log_entries(events, state, state)
            .into_iter()
            .map(|entry| entry.segments)
            .collect()
    }

    fn p1_damage(amount: u32) -> GameEvent {
        test_damage(TargetRef::Player(PlayerId(1)), amount)
    }

    fn test_damage(target: TargetRef, amount: u32) -> GameEvent {
        GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(7),
            target,
            amount,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        }
    }

    fn p1_poison() -> GameEvent {
        GameEvent::PlayerCounterChanged {
            player: PlayerId(1),
            counter_kind: PlayerCounterKind::Poison,
            delta: 1,
        }
    }

    fn p1_damage_prefix(state: &GameState, amount: i32) -> Vec<LogSegment> {
        vec![
            card_seg(state, ObjectId(7)),
            text(" deals "),
            num(amount),
            text(" damage to "),
            player_seg(state, PlayerId(1)),
        ]
    }

    fn life_arrow(old: i32, new: i32) -> [LogSegment; 5] {
        [text(" ("), num(old), text(" → "), num(new), text(")")]
    }

    #[test]
    fn life_gained_segments() {
        let state = life_log_snapshot();
        let gain = decoded_life_change(3, None);
        assert!(matches!(&gain, GameEvent::LifeChanged { new_total, .. } if new_total.0.is_none()));
        assert_eq!(
            resolved_test_rows(&[gain], &state),
            [vec![
                player_seg(&state, PlayerId(1)),
                text(" gains "),
                num(3),
                text(" life"),
            ]]
        );
    }

    #[test]
    fn life_lost_segments() {
        let state = life_log_snapshot();
        let loss = decoded_life_change(-3, None);
        assert!(matches!(&loss, GameEvent::LifeChanged { new_total, .. } if new_total.0.is_none()));
        assert_eq!(
            resolved_test_rows(std::slice::from_ref(&loss), &state),
            [vec![
                player_seg(&state, PlayerId(1)),
                text(" loses "),
                num(3),
                text(" life"),
            ]]
        );
        assert_eq!(
            resolved_test_rows(&[loss, p1_damage(3)], &state),
            [p1_damage_prefix(&state, 3)],
            "an unreported loss still folds into the damage row, which ends at the target"
        );
    }

    #[test]
    fn bare_and_projected_legacy_totals_both_log_the_reported_arrow() {
        let state = life_log_snapshot();
        let events = [
            decoded_life_change(-3, Some(serde_json::json!(31))),
            decoded_life_change(
                -3,
                Some(serde_json::json!({
                    "total": 31,
                    "projection": {
                        "tier": "High",
                        "bar": { "starting": 40, "filled": 31, "layer": 0, "layer_filled": 0, "surplus": 0 },
                    },
                })),
            ),
        ];
        let prefix = [
            player_seg(&state, PlayerId(1)),
            text(" loses "),
            num(3),
            text(" life"),
        ];
        let rows = resolved_test_rows(&events, &state);
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert_eq!(
                row.get(..prefix.len()),
                Some(prefix.as_slice()),
                "legacy loss prefix"
            );
        }
        let tails: Vec<_> = rows.iter().map(|row| &row[prefix.len()..]).collect();
        let expected = life_arrow(34, 31);
        assert_eq!(
            tails,
            [expected.as_slice(); 2],
            "bare and projected loss suffixes"
        );
    }

    #[test]
    fn legacy_loss_rows_keep_the_total_when_subtraction_overflows_or_magnitude_exceeds_i32() {
        let state = life_log_snapshot();
        for (amount, total, magnitude) in [
            (-3, i32::MAX - 1, num(3)),
            (i32::MIN, -2, text("2147483648")),
        ] {
            let event = decoded_life_change(amount, Some(serde_json::json!(total)));
            assert_eq!(
                resolved_test_rows(&[event], &state),
                [vec![
                    player_seg(&state, PlayerId(1)),
                    text(" loses "),
                    magnitude,
                    text(" life"),
                    text(" ("),
                    num(total),
                    text(")"),
                ]],
                "legacy loss {amount} reaching {total}"
            );
        }
    }

    #[test]
    fn source_aware_toxic_damage_replaces_its_life_loss_and_summary_lines() {
        let state = GameState::new_two_player(42);
        let entries = resolve_log_entries(
            &[
                GameEvent::LifeChanged {
                    position: Default::default(),
                    player_id: PlayerId(1),
                    amount: -5,
                    new_total: crate::types::events::LifeTotalReading::default(),
                    damage_source: Default::default(),
                },
                GameEvent::ReplacementApplied {
                    source_id: ObjectId(9),
                    event_type: "AddPlayerCounter".to_string(),
                },
                GameEvent::PlayerCounterChanged {
                    player: PlayerId(1),
                    counter_kind: crate::types::player::PlayerCounterKind::Poison,
                    delta: 1,
                },
                GameEvent::DamageDealt {
                    damage_batch_id: Default::default(),
                    source_id: ObjectId(7),
                    target: TargetRef::Player(PlayerId(1)),
                    amount: 5,
                    is_combat: true,
                    excess: 0,
                    source_incarnation: None,
                    target_incarnation: None,
                },
                GameEvent::CombatDamageDealtToPlayer {
                    player_id: PlayerId(1),
                    source_amounts: vec![(ObjectId(7), 5)],
                    total_damage: 5,
                    source_incarnations: vec![],
                },
            ],
            &state,
            &state,
        );

        assert_eq!(
            entries.len(),
            2,
            "keep the poison row and source-aware damage row"
        );
        assert!(entries
            .iter()
            .any(|entry| entry.category == LogCategory::Combat));
        assert!(entries
            .iter()
            .flat_map(|entry| &entry.segments)
            .any(|segment| matches!(segment, LogSegment::Text(text) if text == " deals ")));
        assert!(!entries
            .iter()
            .flat_map(|entry| &entry.segments)
            .any(|segment| matches!(segment, LogSegment::Text(text) if text == " loses ")));
    }

    #[test]
    fn an_earlier_identical_damage_row_does_not_hide_an_incomplete_later_summary() {
        let events = [
            GameEvent::DamageDealt {
                damage_batch_id: Default::default(),
                source_id: ObjectId(7),
                target: TargetRef::Player(PlayerId(1)),
                amount: 5,
                is_combat: true,
                excess: 0,
                source_incarnation: None,
                target_incarnation: None,
            },
            GameEvent::CombatDamageDealtToPlayer {
                player_id: PlayerId(1),
                source_amounts: vec![(ObjectId(7), 5)],
                total_damage: 5,
                source_incarnations: vec![],
            },
            GameEvent::CombatDamageDealtToPlayer {
                player_id: PlayerId(1),
                source_amounts: vec![(ObjectId(7), 5)],
                total_damage: 5,
                source_incarnations: vec![],
            },
        ];

        assert!(is_redundant_log_event(&events, 1));
        assert!(
            !is_redundant_log_event(&events, 2),
            "the first aggregate consumes its damage row; the later incomplete group remains visible"
        );
    }

    #[test]
    fn independent_life_loss_remains_visible() {
        let state = GameState::new_two_player(42);
        let entries = resolve_log_entries(
            &[GameEvent::LifeChanged {
                position: Default::default(),
                player_id: PlayerId(1),
                amount: -5,
                new_total: crate::types::events::LifeTotalReading::default(),
                damage_source: Default::default(),
            }],
            &state,
            &state,
        );

        assert_eq!(entries.len(), 1);
        assert!(entries[0]
            .segments
            .iter()
            .any(|segment| matches!(segment, LogSegment::Text(text) if text == " loses ")));
    }

    fn resolved_life_effect() -> GameEvent {
        GameEvent::EffectResolved {
            kind: EffectKind::LoseLife,
            source_id: ObjectId(8),
            subject: None,
        }
    }

    fn resolved_life_effect_row(state: &GameState) -> Vec<LogSegment> {
        vec![card_seg(state, ObjectId(8)), text("'s effect resolves")]
    }

    fn p1_loss_with_arrow(state: &GameState, amount: i32, old: i32, new: i32) -> Vec<LogSegment> {
        let mut row = vec![
            player_seg(state, PlayerId(1)),
            text(" loses "),
            num(amount),
            text(" life"),
        ];
        row.extend(life_arrow(old, new));
        row
    }

    #[test]
    fn equal_life_loss_from_an_earlier_effect_is_not_folded_into_damage() {
        let state = life_log_snapshot();
        let entries = resolved_test_rows(
            &[
                decoded_life_change(-5, Some(serde_json::json!(15))),
                resolved_life_effect(),
                decoded_life_change(-5, Some(serde_json::json!(10))),
                p1_damage(5),
            ],
            &state,
        );

        let mut damage = p1_damage_prefix(&state, 5);
        damage.extend(life_arrow(15, 10));
        assert_eq!(
            entries,
            [
                p1_loss_with_arrow(&state, 5, 20, 15),
                resolved_life_effect_row(&state),
                damage,
            ],
            "keep the first loss and attach only the second loss's reading"
        );
    }

    fn loss_poison_damage_rows(
        state: &GameState,
        boundary: Option<GameEvent>,
    ) -> Vec<Vec<LogSegment>> {
        let mut events = vec![decoded_life_change(-1, Some(serde_json::json!(19)))];
        events.extend(boundary);
        events.extend([p1_poison(), p1_damage(1)]);
        resolved_test_rows(&events, state)
    }

    fn p1_poison_row(state: &GameState) -> Vec<LogSegment> {
        vec![
            player_seg(state, PlayerId(1)),
            text(" gets "),
            num(1),
            text(" poison counter"),
        ]
    }

    #[test]
    fn effect_resolution_between_a_loss_and_poison_stops_damage_from_taking_the_reading() {
        let state = life_log_snapshot();
        let rows = loss_poison_damage_rows(&state, Some(resolved_life_effect()));
        assert_eq!(
            rows,
            [
                p1_loss_with_arrow(&state, 1, 20, 19),
                resolved_life_effect_row(&state),
                p1_poison_row(&state),
                p1_damage_prefix(&state, 1),
            ],
            "the independent loss keeps its reading and the damage has no suffix"
        );
    }

    #[test]
    fn without_an_effect_boundary_the_unnamed_loss_reading_crosses_the_poison_event() {
        let state = life_log_snapshot();
        let rows = loss_poison_damage_rows(&state, None);
        let mut damage = p1_damage_prefix(&state, 1);
        damage.extend(life_arrow(20, 19));
        assert_eq!(
            rows,
            [p1_poison_row(&state), damage],
            "the matched damage gets the suffix"
        );
    }

    #[test]
    fn rejected_life_damage_pairings_leave_independent_rows() {
        let state = life_log_snapshot();
        let p0 = PlayerId(0);
        let p1 = PlayerId(1);
        let poison = (p1, PlayerCounterKind::Poison, 1);
        let player_hit = || TargetRef::Player(p1);
        let cases = [
            ("gain", 1_i32, player_hit(), &[][..]),
            ("zero life change", 0, player_hit(), &[][..]),
            (
                "different damage recipient",
                -1,
                TargetRef::Player(p0),
                &[][..],
            ),
            (
                "object damage recipient",
                -1,
                TargetRef::Object(ObjectId(1)),
                &[][..],
            ),
            (
                "second poison gain",
                -1,
                player_hit(),
                &[poison, poison][..],
            ),
            (
                "wrong counter kind",
                -1,
                player_hit(),
                &[(p1, PlayerCounterKind::Experience, 1)][..],
            ),
            (
                "another seat's poison",
                -1,
                player_hit(),
                &[(p0, PlayerCounterKind::Poison, 1)][..],
            ),
            (
                "zero poison change",
                -1,
                player_hit(),
                &[(p1, PlayerCounterKind::Poison, 0)][..],
            ),
            (
                "poison removal",
                -1,
                player_hit(),
                &[(p1, PlayerCounterKind::Poison, -1)][..],
            ),
        ];
        for (case, amount, target, counters) in cases {
            let total = 20 + amount;
            let magnitude = amount.abs();
            let mut events = vec![decoded_life_change(amount, Some(serde_json::json!(total)))];
            let mut life_row = vec![
                player_seg(&state, p1),
                text(if amount < 0 { " loses " } else { " gains " }),
                num(magnitude),
                text(" life"),
            ];
            life_row.extend(life_arrow(20, total));
            let mut expected = vec![life_row];
            for &(player, counter_kind, delta) in counters {
                events.push(GameEvent::PlayerCounterChanged {
                    player,
                    counter_kind,
                    delta,
                });
                let count = delta.abs();
                let plural = if count == 1 { "" } else { "s" };
                expected.push(vec![
                    player_seg(&state, player),
                    text(if delta > 0 { " gets " } else { " loses " }),
                    num(count),
                    text(&format!(" {counter_kind} counter{plural}")),
                ]);
            }
            let recipient = match &target {
                TargetRef::Player(seat) => player_seg(&state, *seat),
                TargetRef::Object(id) => card_seg(&state, *id),
            };
            events.push(test_damage(target, magnitude as u32));
            expected.push(vec![
                card_seg(&state, ObjectId(7)),
                text(" deals "),
                num(magnitude),
                text(" damage to "),
                recipient,
            ]);
            assert_eq!(resolved_test_rows(&events, &state), expected, "{case}");
        }
    }

    #[test]
    fn identical_damage_hits_take_only_their_own_occurrence_of_a_loss_reading() {
        let state = life_log_snapshot();
        let rows = resolved_test_rows(
            &[
                decoded_life_change(-1, Some(serde_json::json!(19))),
                p1_damage(1),
                decoded_life_change(-1, Some(serde_json::json!(18))),
                p1_damage(1),
                p1_poison(),
                p1_damage(1),
            ],
            &state,
        );
        let damage = p1_damage_prefix(&state, 1);
        let with_arrow = |old, new| {
            let mut row = damage.clone();
            row.extend(life_arrow(old, new));
            row
        };
        assert_eq!(
            rows,
            [
                with_arrow(20, 19),
                with_arrow(19, 18),
                p1_poison_row(&state),
                damage,
            ],
            "only the two paired hits have suffixes, in occurrence order"
        );
    }

    #[test]
    fn priority_passed_names_the_receiving_player() {
        let state = GameState::new_two_player(42);
        let entries = resolve_log_entries(
            &[GameEvent::PriorityPassed {
                player_id: PlayerId(1),
            }],
            &state,
            &state,
        );
        let segments: Vec<&LogSegment> = entries.iter().flat_map(|e| &e.segments).collect();
        assert!(
            matches!(segments.first(), Some(LogSegment::Text(t)) if t == "Priority passes to ")
        );
        assert!(matches!(
            segments.get(1),
            Some(LogSegment::PlayerName { player_id, .. }) if *player_id == PlayerId(1)
        ));
        assert!(!segments
            .iter()
            .any(|s| matches!(s, LogSegment::Text(t) if t.contains("passes priority"))));
    }

    #[test]
    fn all_event_variants_produce_segments() {
        // Ensure no event variant panics during formatting
        let state = GameState::new_two_player(42);
        let events = vec![
            GameEvent::GameStarted,
            GameEvent::TurnStarted {
                player_id: PlayerId(0),
                turn_number: 1,
            },
            GameEvent::PhaseChanged {
                phase: crate::types::phase::Phase::Untap,
            },
            GameEvent::PriorityPassed {
                player_id: PlayerId(0),
            },
            GameEvent::MulliganStarted,
            GameEvent::GameOver {
                winner: Some(PlayerId(0)),
            },
            GameEvent::GameOver { winner: None },
            GameEvent::PlayerLost {
                player_id: PlayerId(0),
                reasons: std::collections::BTreeSet::from([
                    crate::types::events::LossReason::LifeTotal,
                ]),
            },
            GameEvent::PlayerEliminated {
                player_id: PlayerId(0),
            },
            GameEvent::MonarchChanged {
                player_id: PlayerId(0),
            },
            GameEvent::DieRolled {
                player_id: PlayerId(0),
                sides: 20,
                result: Some(17),
                pre_entry_source: None,
            },
            GameEvent::StartingPlayerContest {
                rounds: vec![crate::types::events::ContestRound {
                    rolls: vec![(PlayerId(0), 17), (PlayerId(1), 5)],
                }],
                winner: PlayerId(0),
            },
            GameEvent::CoinFlipped {
                player_id: PlayerId(0),
                won: true,
                reading: None,
            },
            GameEvent::RingTemptsYou {
                player_id: PlayerId(0),
                chosen_bearer: None,
            },
            GameEvent::CrimeCommitted {
                player_id: PlayerId(0),
            },
            GameEvent::DayNightChanged {
                new_state: "Day".to_string(),
                previous: None,
            },
            GameEvent::TokenCreated {
                object_id: ObjectId(1),
                name: "Zombie".to_string(),
                source_id: ObjectId(0),
            },
            GameEvent::PowerToughnessChanged {
                object_id: ObjectId(1),
                incarnation: Some(0),
                kind: crate::types::events::PowerToughnessChangeKind::LayerReevaluation,
                power: 4,
                toughness: 5,
                power_delta: 2,
                toughness_delta: 2,
            },
        ];
        let entries = resolve_log_entries(&events, &state, &state);
        assert_eq!(
            entries.len(),
            events.len() - 1,
            "the matched elimination repeats the loss"
        );
        for entry in &entries {
            assert!(
                !entry.segments.is_empty(),
                "Every event should produce at least one segment"
            );
        }
    }

    #[test]
    fn cursor_uses_pregame_context_then_turn_and_phase_boundaries() {
        let mut before = GameState::new_two_player(42);
        before.turn_number = 9;
        before.phase = Phase::End;
        let mut after = before.clone();
        after.turn_number = 1;
        after.phase = Phase::Upkeep;
        let entries = resolve_log_entries(
            &[
                GameEvent::StartingPlayerContest {
                    rounds: vec![],
                    winner: PlayerId(0),
                },
                GameEvent::GameStarted,
                GameEvent::TurnStarted {
                    player_id: PlayerId(0),
                    turn_number: 1,
                },
                GameEvent::PhaseChanged {
                    phase: Phase::Upkeep,
                },
                GameEvent::CardDrawn {
                    player_id: PlayerId(0),
                    object_id: ObjectId(77),
                    nth_in_turn: 1,
                    nth_in_step: 1,
                },
            ],
            &before,
            &after,
        );

        assert_eq!(entries[0].turn, 0);
        assert_eq!(entries[1].turn, 0);
        assert_eq!(entries[2].turn, 1);
        assert_eq!(entries[2].phase, Phase::Untap);
        assert_eq!(entries[3].phase, Phase::Upkeep);
        assert_eq!(entries[4].turn, 1);
        assert_eq!(
            entries[4].presentation.visibility,
            LogVisibility::HiddenInformation
        );
        assert!(
            matches!(entries[4].segments.as_slice(), [LogSegment::PlayerName { .. }, LogSegment::Text(text)] if text == " draws a card")
        );
    }

    #[test]
    fn factory_attaches_policy_metadata_and_omits_empty_entries() {
        let state = GameState::new_two_player(42);
        let entries = resolve_log_entries(
            &[
                GameEvent::LifeChanged {
                    position: Default::default(),
                    player_id: PlayerId(0),
                    amount: 3,
                    new_total: crate::types::events::LifeTotalReading::default(),
                    damage_source: Default::default(),
                },
                GameEvent::LifeChanged {
                    position: Default::default(),
                    player_id: PlayerId(1),
                    amount: -3,
                    new_total: crate::types::events::LifeTotalReading::default(),
                    damage_source: Default::default(),
                },
                GameEvent::TappedForMana {
                    source_id: ObjectId(1),
                    player_id: PlayerId(0),
                    produced: vec![],
                    tap_state: Default::default(),
                },
            ],
            &state,
            &state,
        );

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].presentation.importance, LogImportance::Essential);
        assert_eq!(entries[0].presentation.tone, LogTone::Positive);
        assert_eq!(entries[1].presentation.tone, LogTone::Negative);
    }

    #[test]
    fn presentation_policy_table_covers_importance_and_polarity() {
        let cases = [
            (
                GameEvent::GameStarted,
                LogImportance::Essential,
                LogTone::Neutral,
            ),
            (
                GameEvent::PhaseChanged {
                    phase: Phase::Upkeep,
                },
                LogImportance::Context,
                LogTone::Neutral,
            ),
            (
                GameEvent::LifeChanged {
                    position: Default::default(),
                    player_id: PlayerId(0),
                    amount: 1,
                    new_total: crate::types::events::LifeTotalReading::default(),
                    damage_source: Default::default(),
                },
                LogImportance::Essential,
                LogTone::Positive,
            ),
            (
                GameEvent::DamageDealt {
                    damage_batch_id: Default::default(),
                    source_id: ObjectId(1),
                    target: TargetRef::Player(PlayerId(1)),
                    amount: 2,
                    is_combat: false,
                    excess: 0,
                    source_incarnation: None,
                    target_incarnation: None,
                },
                LogImportance::Essential,
                LogTone::Negative,
            ),
            (
                GameEvent::DebugActionUsed {
                    player_id: PlayerId(0),
                    description: "set life".to_string(),
                },
                LogImportance::Diagnostic,
                LogTone::Diagnostic,
            ),
            (
                GameEvent::TappedForMana {
                    source_id: ObjectId(1),
                    player_id: PlayerId(0),
                    produced: vec![],
                    tap_state: Default::default(),
                },
                LogImportance::Detail,
                LogTone::Neutral,
            ),
        ];

        for (event, expected_importance, expected_tone) in cases {
            assert_eq!(importance(&event), expected_importance, "{event:?}");
            assert_eq!(tone(&event), expected_tone, "{event:?}");
        }
    }

    #[test]
    fn start_game_log_entries_reset_hostile_context_at_the_choice() {
        let mut state = GameState::new_two_player(42);
        state.turn_number = 99;
        state.phase = Phase::End;

        let result = start_game(&mut state);

        // CR 103.1: the start batch is the contest alone; it resets the log
        // cursor like a game-start batch despite the hostile turn-99 context.
        assert!(matches!(
            result.events.as_slice(),
            [GameEvent::StartingPlayerContest { .. }]
        ));
        assert_eq!(result.log_entries[0].turn, 0);
        assert_eq!(result.log_entries[0].phase, Phase::Untap);
        assert_eq!(
            result.log_entries[0].segments.last(),
            Some(&LogSegment::Text(
                " wins the roll and chooses who takes the first turn".to_string()
            ))
        );

        let WaitingFor::ChooseStartingPlayer {
            player: chooser, ..
        } = state.waiting_for
        else {
            panic!("the start rests at the CR 103.1 choice");
        };
        let answer = apply(
            &mut state,
            chooser,
            GameAction::ChooseStartingPlayer { player: chooser },
        )
        .expect("the chooser elects to play first");

        assert!(matches!(
            answer.events.as_slice(),
            [
                GameEvent::GameStarted,
                GameEvent::TurnStarted { turn_number: 1, .. },
                ..
            ]
        ));
        assert_eq!(answer.log_entries[0].turn, 0);
        assert_eq!(answer.log_entries[0].phase, Phase::Untap);
        assert_eq!(answer.log_entries[1].turn, 1);
        assert_eq!(answer.log_entries[1].phase, Phase::Untap);
    }

    /// CR 104.3a: a player can concede at any time, so a game of a
    /// best-of-three can end at its CR 103.1 starting-player choice, before
    /// any turn begins. The batch that ends it leaves the match already
    /// numbering the next game, and its entries are still the game's that
    /// ended. CR 100.6a: the game that decides the match keeps its own
    /// number, and so do its entries.
    #[test]
    fn a_game_conceded_at_its_starting_player_choice_logs_its_end_in_that_game() {
        let concede_at_the_choice = |game_number: u8, p1_wins: u8| {
            let mut state = GameState::new_two_player(42);
            state.set_match_config(MatchConfig {
                match_type: MatchType::Bo3,
                ..MatchConfig::default()
            });
            state.game_number = game_number;
            state.match_score.p1_wins = p1_wins;
            start_game(&mut state);
            assert!(
                matches!(state.waiting_for, WaitingFor::ChooseStartingPlayer { .. }),
                "the game rests at its starting-player choice: {:?}",
                state.waiting_for
            );
            let conceded = apply(
                &mut state,
                PlayerId(0),
                GameAction::Concede {
                    player_id: PlayerId(0),
                },
            )
            .expect("a player can concede at the starting-player choice");
            (state, conceded.log_entries)
        };
        let logs_a_game_over = |entries: &[GameLogEntry]| {
            entries.iter().any(|entry| {
                entry.segments.iter().any(|segment| {
                    matches!(segment, LogSegment::Text(text) if text.starts_with("Game over — "))
                })
            })
        };

        // Game one ends, and the match has already numbered game two.
        let (state, entries) = concede_at_the_choice(1, 0);
        assert_eq!(state.match_phase, MatchPhase::BetweenGames);
        assert_eq!(state.game_number, 2);
        assert!(!entries.is_empty());
        assert!(entries.iter().all(|entry| entry.turn == 0), "{entries:?}");
        assert!(logs_a_game_over(&entries), "{entries:?}");
        assert!(
            entries.iter().all(|entry| entry.game_number == 1),
            "game one's end is logged in game one: {entries:?}"
        );

        // P1 already won game one, so conceding game two decides the match.
        let (state, entries) = concede_at_the_choice(2, 1);
        assert_eq!(state.match_phase, MatchPhase::Completed);
        assert_eq!(state.game_number, 2);
        assert!(!entries.is_empty());
        assert!(logs_a_game_over(&entries), "{entries:?}");
        assert!(
            entries.iter().all(|entry| entry.game_number == 2),
            "the deciding game's end is logged in that game: {entries:?}"
        );
    }

    #[test]
    fn explicit_and_skip_mulligan_starts_reset_context_without_a_contest() {
        let mut explicit_state = GameState::new_two_player(42);
        explicit_state.turn_number = 99;
        explicit_state.phase = Phase::End;
        let explicit = start_game_with_starting_player(&mut explicit_state, PlayerId(1));

        let mut skip_state = GameState::new_two_player(42);
        skip_state.turn_number = 99;
        skip_state.phase = Phase::End;
        let skipped = start_game_skip_mulligan(&mut skip_state);

        for result in [&explicit, &skipped] {
            assert!(!result
                .events
                .iter()
                .any(|event| matches!(event, GameEvent::StartingPlayerContest { .. })));
            assert!(matches!(
                result.events.as_slice(),
                [
                    GameEvent::GameStarted,
                    GameEvent::TurnStarted { turn_number: 1, .. },
                    ..
                ]
            ));
            assert_eq!(result.log_entries[0].turn, 0);
            assert_eq!(result.log_entries[0].phase, Phase::Untap);
            assert_eq!(result.log_entries[1].turn, 1);
            assert_eq!(result.log_entries[1].phase, Phase::Untap);
        }
    }

    #[test]
    fn roundtrip_serialization() {
        let entry = GameLogEntry {
            seq: 0,
            game_number: 2,
            turn: 1,
            phase: crate::types::phase::Phase::PreCombatMain,
            category: LogCategory::Stack,
            segments: vec![
                LogSegment::Text("casts ".to_string()),
                LogSegment::CardName {
                    name: "Bolt".to_string(),
                    object_id: ObjectId(5),
                },
            ],
            presentation: Default::default(),
            token_image_ref: Some(goblin_picture()),
        };
        let value = serde_json::to_value(&entry).unwrap();
        assert_eq!(value["game_number"], 2);
        assert_eq!(
            value["token_image_ref"]["scryfall_id"],
            goblin_picture().scryfall_id
        );
        let json = serde_json::to_string(&entry).unwrap();
        let deserialized: GameLogEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(entry, deserialized);
    }

    #[test]
    fn legacy_log_json_defaults_presentation() {
        let json = r#"{"seq":1,"turn":1,"phase":"Untap","category":"Game","segments":[{"type":"Text","value":"Game started"}]}"#;
        let entry: GameLogEntry = serde_json::from_str(json).unwrap();
        assert_eq!(entry.presentation, LogPresentation::default());
        assert_eq!(entry.game_number, 1);
        assert_eq!(entry.token_image_ref, None);
        let serialized = serde_json::to_value(&entry).unwrap();
        assert!(
            serialized.get("token_image_ref").is_none(),
            "an entry without a token picture serializes as it did before the field"
        );
        assert!(
            serialized.get("game_number").is_none(),
            "a first-game entry serializes as it did before the field"
        );
        assert_eq!(serialized["presentation"]["importance"], "Detail");
    }

    fn zone_move(
        object_id: ObjectId,
        from: Zone,
        to: Zone,
        owner: PlayerId,
        turn_zone_change_index: usize,
    ) -> GameEvent {
        let mut record =
            crate::types::game_state::ZoneChangeRecord::test_minimal(object_id, Some(from), to);
        record.owner = owner;
        record.arrival.owner = owner;
        record.turn_zone_change_index = turn_zone_change_index;
        GameEvent::ZoneChanged {
            object_id,
            from: Some(from),
            to,
            record: Box::new(record),
        }
    }

    fn journal_zone_move(state: &mut GameState, event: &GameEvent, cause: RulesExecutionNodeRef) {
        let GameEvent::ZoneChanged {
            object_id,
            from: Some(from),
            to,
            record,
        } = event
        else {
            panic!("journal_zone_move takes a ZoneChanged with an origin");
        };
        state
            .resolved_rules_journal
            .record_zone_change(crate::types::resolved_commands::ResolvedZoneChangeCommand {
                object: crate::types::identifiers::ObjectIncarnationRef::of(*object_id, 0),
                resulting_incarnation: 1,
                from: *from,
                to: *to,
                destination_position: 0,
                owner: record.owner,
                rebound_from: None,
                entry_timestamp: None,
                retained_sticker_timestamps: None,
                turn_zone_change_index: record.turn_zone_change_index,
                zone_change_record: (**record).clone(),
                cause,
            })
            .unwrap();
    }

    fn is_first_a_leave_move(events: &[GameEvent], state: &GameState) -> bool {
        is_player_leave_move(events, 0, &BatchIndex::new(events, state))
    }

    /// CR 800.4a: only the exact move the leave node performed is the sweep.
    #[test]
    fn player_leave_journal_key_scopes_the_hidden_card_exclusion() {
        let mut state = GameState::new_two_player(42);
        let proposal = state.resolved_rules_journal.begin_proposal().unwrap();
        let leave = state.resolved_rules_journal.begin_player_leave().unwrap();
        let (kept, graveyard_card, unjournaled) = (ObjectId(7), ObjectId(8), ObjectId(9));
        let face_up_exile = zone_move(kept, Zone::Hand, Zone::Exile, PlayerId(1), 0);
        let sweep_exile = zone_move(kept, Zone::Hand, Zone::Exile, PlayerId(1), 2);
        let public_sweep = zone_move(graveyard_card, Zone::Graveyard, Zone::Exile, PlayerId(1), 1);
        let no_command = zone_move(unjournaled, Zone::Hand, Zone::Exile, PlayerId(1), 3);
        journal_zone_move(&mut state, &face_up_exile, proposal);
        journal_zone_move(&mut state, &sweep_exile, leave);
        journal_zone_move(&mut state, &public_sweep, leave);

        assert!(is_first_a_leave_move(&[sweep_exile], &state));
        assert!(!is_first_a_leave_move(&[face_up_exile], &state));
        assert!(!is_first_a_leave_move(&[public_sweep], &state));
        assert!(!is_first_a_leave_move(&[no_command], &state));
    }

    /// CR 800.4a: across a turn start the batch must show the owner's elimination before it.
    #[test]
    fn turn_crossing_player_leave_fallback_boundaries() {
        let state = GameState::new_two_player(42);
        let (leaver, other) = (PlayerId(1), PlayerId(0));
        let hand_exile = |owner| zone_move(ObjectId(7), Zone::Hand, Zone::Exile, owner, 0);
        let eliminated = GameEvent::PlayerEliminated { player_id: leaver };
        let turn_started = GameEvent::TurnStarted {
            player_id: other,
            turn_number: 3,
        };

        let crossed = [hand_exile(leaver), eliminated.clone(), turn_started.clone()];
        assert!(is_first_a_leave_move(&crossed, &state));

        let eliminated_after_turn_start =
            [hand_exile(leaver), turn_started.clone(), eliminated.clone()];
        let to_graveyard = [
            zone_move(ObjectId(7), Zone::Hand, Zone::Graveyard, leaver, 0),
            eliminated.clone(),
            turn_started.clone(),
        ];
        let other_owner = [hand_exile(other), eliminated.clone(), turn_started.clone()];
        let same_turn = [hand_exile(leaver), eliminated.clone()];
        let public_origin = [
            zone_move(ObjectId(8), Zone::Graveyard, Zone::Exile, other, 0),
            GameEvent::PlayerEliminated { player_id: other },
            turn_started,
        ];
        for batch in [
            &eliminated_after_turn_start[..],
            &to_graveyard,
            &other_owner,
            &same_turn,
            &public_origin,
        ] {
            assert!(!is_first_a_leave_move(batch, &state), "{batch:?}");
        }
    }

    #[test]
    fn same_zone_move_is_not_narrated() {
        let exile_to_exile = zone_move(ObjectId(7), Zone::Exile, Zone::Exile, PlayerId(1), 0);
        let graveyard_to_exile =
            zone_move(ObjectId(7), Zone::Graveyard, Zone::Exile, PlayerId(1), 0);
        assert!(should_exclude_event(&exile_to_exile));
        assert!(!should_exclude_event(&graveyard_to_exile));
    }

    #[test]
    fn public_fact_paused_adventure_fizzle_uses_the_stack_face() {
        use crate::types::game_state::{CastingVariant, StackEntry};
        use crate::types::identifiers::ObjectIncarnationRef;

        let mut before = GameState::new_two_player(42);
        let card_id = CardId(1);
        let id = create_object(
            &mut before,
            card_id,
            PlayerId(0),
            "Stomp".into(),
            Zone::Stack,
        );
        super::super::zones::capture_exit_lki(
            &mut before,
            id,
            Vec::new(),
            super::super::zones::ExitLkiScope::Latest,
            None,
        );
        let object = before.objects.get_mut(&id).unwrap();
        object.name = "Bonecrusher Giant".into();
        before.resolving_stack_outcome = Some(StackReportDebt::SpellDelivery {
            spell: ObjectIncarnationRef::of(id, object.incarnation),
            destination: Zone::Graveyard,
            outcome: StackResolutionOutcome::AllTargetsIllegal,
        });
        before.resolving_stack_entry = Some(StackEntry {
            id,
            source_id: id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id,
                ability: None,
                casting_variant: CastingVariant::Adventure,
                actual_mana_spent: 0,
            },
        });
        let entries = resolve_log_entries(
            &[GameEvent::StackResolved {
                object_id: id,
                outcome: StackResolutionOutcome::AllTargetsIllegal,
            }],
            &before,
            &before,
        );
        assert_eq!(
            entries[0].segments,
            [
                named_card(id, "Stomp").unwrap(),
                text(" doesn't resolve: all its targets are illegal"),
            ]
        );
    }

    #[test]
    fn public_fact_copied_equip_failure_names_the_equipment_not_the_copy_id() {
        use crate::types::game_state::StackEntry;

        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let blade = create_object(
            &mut state,
            CardId(1),
            player,
            "Bonesplitter".into(),
            Zone::Battlefield,
        );
        let bear = create_object(
            &mut state,
            CardId(2),
            player,
            "Grizzly Bears".into(),
            Zone::Battlefield,
        );
        let action = KeywordAction::equip(&state.objects[&blade], &state.objects[&bear]);
        let copy = ObjectId(99);
        state.stack.push_back(StackEntry {
            id: copy,
            source_id: copy,
            controller: player,
            kind: StackEntryKind::KeywordAction { action },
        });
        let entries = resolve_log_entries(
            &[GameEvent::StackResolved {
                object_id: copy,
                outcome: StackResolutionOutcome::AllTargetsIllegal,
            }],
            &state,
            &state,
        );
        assert_eq!(
            entries[0].segments,
            [
                card_seg(&state, blade),
                text("'s ability doesn't resolve: all its targets are illegal"),
            ]
        );
    }

    /// Dimir Doppelganger may have become a copy of Grizzly Bears before or after its ability
    /// failed, so the row names it only if nothing in the action shows another name.
    #[test]
    fn public_fact_failed_ability_names_its_source_only_under_one_name() {
        use crate::types::ability::{Effect, ResolvedAbility};
        use crate::types::game_state::{FaceState, StackEntry};

        const DOPPELGANGER: &str = "Dimir Doppelganger";
        const BEARS: &str = "Grizzly Bears";
        let player = PlayerId(0);
        let mut before = GameState::new_two_player(42);
        let source = create_object(
            &mut before,
            CardId(1),
            player,
            DOPPELGANGER.into(),
            Zone::Battlefield,
        );
        let entry = ObjectId(99);
        let mut ability = ResolvedAbility::new(Effect::NoOp, vec![], source, player);
        ability.announced_source_incarnation = Some(before.objects[&source].incarnation);
        before.stack.push_back(StackEntry {
            id: entry,
            source_id: source,
            controller: player,
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(ability),
            },
        });
        let failed = || GameEvent::StackResolved {
            object_id: entry,
            outcome: StackResolutionOutcome::AllTargetsIllegal,
        };
        let died = |name: &str, face| {
            let mut departure = zone_move(source, Zone::Battlefield, Zone::Graveyard, player, 0);
            let GameEvent::ZoneChanged { record, .. } = &mut departure else {
                unreachable!()
            };
            record.name = name.into();
            record.departed_face_down = Some(face);
            departure
        };
        let (up, down) = (FaceState::FaceUp, FaceState::FaceDown);
        // (events, where the source is after the action, its name there, whether it is named)
        let cases = [
            (vec![failed()], Zone::Battlefield, DOPPELGANGER, true),
            (vec![failed()], Zone::Battlefield, BEARS, false),
            (
                vec![failed(), died(DOPPELGANGER, up)],
                Zone::Graveyard,
                DOPPELGANGER,
                true,
            ),
            (
                vec![failed(), died(BEARS, up)],
                Zone::Graveyard,
                DOPPELGANGER,
                false,
            ),
            (
                vec![failed(), died(DOPPELGANGER, down)],
                Zone::Graveyard,
                DOPPELGANGER,
                false,
            ),
            (
                vec![died(DOPPELGANGER, up), failed()],
                Zone::Graveyard,
                DOPPELGANGER,
                true,
            ),
            (
                vec![died(BEARS, up), failed()],
                Zone::Graveyard,
                DOPPELGANGER,
                false,
            ),
            // A copy of Dimir Doppelganger: the card in the graveyard has another name.
            (
                vec![died(DOPPELGANGER, up), failed()],
                Zone::Graveyard,
                BEARS,
                true,
            ),
        ];
        for (events, zone, name, named) in cases {
            let mut after = before.clone();
            after.stack.clear();
            let object = after.objects.get_mut(&source).unwrap();
            object.zone = zone;
            object.name = name.into();
            let entries = resolve_log_entries(&events, &before, &after);
            let row = entries
                .iter()
                .find(|entry| entry.category == LogCategory::Stack)
                .expect("the failure has a row");
            let expected = if named {
                [
                    named_card(source, DOPPELGANGER).unwrap(),
                    text("'s ability doesn't resolve: all its targets are illegal"),
                ]
            } else {
                [
                    text("A spell or ability"),
                    text(" doesn't resolve: all its targets are illegal"),
                ]
            };
            assert_eq!(row.segments, expected, "{events:?}");
        }
    }

    #[test]
    fn public_fact_phasing_cannot_borrow_a_face_revealed_on_departure() {
        let mut before = GameState::new_two_player(42);
        let id = create_object(
            &mut before,
            CardId(1),
            PlayerId(0),
            "Grizzly Bears".into(),
            Zone::Battlefield,
        );
        before.objects.get_mut(&id).unwrap().face_down = true;
        let mut after = before.clone();
        after.objects.get_mut(&id).unwrap().face_down = false;
        after.objects.get_mut(&id).unwrap().zone = Zone::Graveyard;
        let mut departure = zone_move(id, Zone::Battlefield, Zone::Graveyard, PlayerId(0), 0);
        let GameEvent::ZoneChanged { record, .. } = &mut departure else {
            unreachable!()
        };
        record.name = "Grizzly Bears".into();
        record.departed_face_down = Some(crate::types::game_state::FaceState::FaceDown);
        let entries = resolve_log_entries(
            &[GameEvent::PermanentPhasedIn { object_id: id }, departure],
            &before,
            &after,
        );
        let [phasing, moved] = entries.as_slice() else {
            panic!("expected phasing and departure: {entries:?}");
        };
        assert_eq!(phasing.segments, [text("A permanent"), text(" phased in")]);
        assert_eq!(phasing.presentation.importance, LogImportance::Context);
        assert!(moved.segments.iter().any(|segment| matches!(
            segment, LogSegment::CardName { object_id, name } if *object_id == id && name == "Grizzly Bears"
        )));
    }

    #[test]
    fn event_time_name_reads_public_origin_records_only() {
        let state = GameState::new_two_player(42);
        let card = ObjectId(7);
        let named_move = |from, to, name: &str| {
            let GameEvent::ZoneChanged {
                object_id,
                from,
                to,
                mut record,
            } = zone_move(card, from, to, PlayerId(0), 0)
            else {
                unreachable!()
            };
            record.name = name.to_string();
            GameEvent::ZoneChanged {
                object_id,
                from,
                to,
                record,
            }
        };
        let rename_for = |event: GameEvent, later: &[GameEvent]| {
            let mut segments = vec![LogSegment::CardName {
                name: "After Name".to_string(),
                object_id: card,
            }];
            name_at_event_time(&mut segments, &event, &BatchIndex::new(later, &state), 0);
            match &segments[0] {
                LogSegment::CardName { name, .. } => name.clone(),
                other => panic!("{other:?}"),
            }
        };

        let tapped = || GameEvent::PermanentTapped {
            object_id: card,
            player: None,
            caused_by: None,
            incarnation: None,
            origin: None,
        };
        let rename = |later: &[GameEvent]| rename_for(tapped(), later);

        // The row of a failed spell (its own id) or ability (another id) is already named.
        let died = [named_move(Zone::Battlefield, Zone::Graveyard, "Later Name")];
        assert_eq!(rename(&died), "Later Name");
        for failed in [card, ObjectId(99)] {
            let event = GameEvent::StackResolved {
                object_id: failed,
                outcome: StackResolutionOutcome::AllTargetsIllegal,
            };
            assert_eq!(rename_for(event, &died), "After Name");
        }
        // So is the row of a chosen card name.
        let card_named = || GameEvent::CardNamed {
            player_id: PlayerId(0),
            source_id: Some(card),
            name: "Shock".to_string(),
        };
        assert_eq!(rename_for(card_named(), &died), "After Name");

        assert_eq!(
            rename(&[named_move(Zone::Stack, Zone::Exile, "Stack Name")]),
            "Stack Name"
        );
        assert_eq!(
            rename(&[
                named_move(Zone::Stack, Zone::Graveyard, "First Name"),
                named_move(Zone::Graveyard, Zone::Exile, "Second Name"),
            ]),
            "First Name"
        );
        assert_eq!(
            rename(&[
                named_move(Zone::Hand, Zone::Stack, "Hidden Name"),
                named_move(Zone::Stack, Zone::Exile, "Stack Name"),
            ]),
            "After Name"
        );
        let other_card = zone_move(ObjectId(8), Zone::Stack, Zone::Exile, PlayerId(0), 0);
        assert_eq!(rename(&[other_card]), "After Name");

        let mut scratch = GameState::new_two_player(42);
        let hidden = create_object(
            &mut scratch,
            CardId(1),
            PlayerId(0),
            "Hidden Name".to_string(),
            Zone::Exile,
        );
        scratch.objects.get_mut(&hidden).unwrap().face_down = true;
        let face_down_departure = GameEvent::ZoneChanged {
            object_id: card,
            from: Some(Zone::Exile),
            to: Zone::Hand,
            record: Box::new(scratch.objects[&hidden].snapshot_for_zone_change(
                card,
                Some(Zone::Exile),
                Zone::Hand,
            )),
        };
        let left_face_down = [face_down_departure];
        assert_eq!(rename(&left_face_down), "");
        assert_eq!(rename_for(card_named(), &left_face_down), "");
    }

    fn snapshot_move(state: &GameState, object_id: ObjectId, from: Zone, to: Zone) -> GameEvent {
        GameEvent::ZoneChanged {
            object_id,
            from: Some(from),
            to,
            record: Box::new(state.objects[&object_id].snapshot_for_zone_change(
                object_id,
                Some(from),
                to,
            )),
        }
    }

    fn set_face_down(state: &mut GameState, object_id: ObjectId, face_down: bool) {
        state.objects.get_mut(&object_id).unwrap().face_down = face_down;
    }

    fn has_move_line(entries: &[GameLogEntry], id: ObjectId, from: Zone, to: Zone) -> bool {
        entries.iter().any(|entry| {
            matches!(
                entry.segments.as_slice(),
                [
                    LogSegment::CardName { object_id, .. },
                    LogSegment::Text(_),
                    LogSegment::Zone(logged_from),
                    LogSegment::Text(_),
                    LogSegment::Zone(logged_to),
                ] if *object_id == id && *logged_from == from && *logged_to == to
            )
        })
    }

    fn naming_count(entries: &[GameLogEntry], id: ObjectId) -> usize {
        entries
            .iter()
            .filter(|entry| {
                entry.segments.iter().any(|segment| {
                    matches!(segment, LogSegment::CardName { object_id, .. } if *object_id == id)
                })
            })
            .count()
    }

    /// The name the `from -> to` move line gives `id`, if the batch logged that move.
    fn move_line_name(
        entries: &[GameLogEntry],
        id: ObjectId,
        from: Zone,
        to: Zone,
    ) -> Option<String> {
        entries.iter().find_map(|entry| match entry.segments.as_slice() {
            [LogSegment::CardName { object_id, name }, LogSegment::Text(_), LogSegment::Zone(logged_from), LogSegment::Text(_), LogSegment::Zone(logged_to)]
                if *object_id == id && *logged_from == from && *logged_to == to =>
            {
                Some(name.clone())
            }
            _ => None,
        })
    }

    /// CR 400.2 + CR 406.3 + CR 701.24a: a card that leaves a public zone into a face-down pile
    /// keeps its public row, but when the same batch takes it out of that pile face down (a
    /// shuffled pile manifested), the row carries no name, so that batch's rows do not tie the
    /// card to the face-down permanent it became. The control leaves a face-up exile, and its
    /// rows stay named.
    #[test]
    fn pile_entry_row_is_unnamed_when_the_card_leaves_the_pile_face_down() {
        let mut state = GameState::new_two_player(42);
        let pile = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Probe Pile".to_string(),
            Zone::Graveyard,
        );
        let open = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Probe Open".to_string(),
            Zone::Graveyard,
        );
        let into_pile = snapshot_move(&state, pile, Zone::Graveyard, Zone::Exile);
        let into_exile = snapshot_move(&state, open, Zone::Graveyard, Zone::Exile);
        // The pile card lies face down in exile; the control stays face up.
        set_face_down(&mut state, pile, true);
        let manifest = snapshot_move(&state, pile, Zone::Exile, Zone::Battlefield);
        let mut returned = snapshot_move(&state, open, Zone::Exile, Zone::Battlefield);
        if let GameEvent::ZoneChanged { record, .. } = &mut returned {
            // Delivery's restored departure face for a face-up exile.
            record.departed_face_down = Some(crate::types::game_state::FaceState::FaceUp);
        }
        for id in [pile, open] {
            set_face_down(&mut state, id, true);
            state.objects.get_mut(&id).unwrap().name.clear();
        }

        let entries =
            resolve_log_entries(&[into_pile, into_exile, manifest, returned], &state, &state);
        assert_eq!(
            move_line_name(&entries, pile, Zone::Graveyard, Zone::Exile).as_deref(),
            Some(""),
            "{entries:?}"
        );
        assert!(
            !has_move_line(&entries, pile, Zone::Exile, Zone::Battlefield),
            "{entries:?}"
        );
        for (from, to) in [
            (Zone::Graveyard, Zone::Exile),
            (Zone::Exile, Zone::Battlefield),
        ] {
            assert_eq!(
                move_line_name(&entries, open, from, to).as_deref(),
                Some("Probe Open"),
                "{entries:?}"
            );
        }
    }

    /// CR 406.3: a card exiled face down and moved on to a hidden zone in one batch never showed
    /// its face.
    #[test]
    fn face_down_round_trip_in_one_batch_is_unnamed() {
        let mut state = GameState::new_two_player(42);
        let hidden = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Probe Round Trip".to_string(),
            Zone::Library,
        );
        let milled = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Probe Milled".to_string(),
            Zone::Library,
        );
        let to_exile = snapshot_move(&state, hidden, Zone::Library, Zone::Exile);
        let mill = snapshot_move(&state, milled, Zone::Library, Zone::Graveyard);
        set_face_down(&mut state, hidden, true);
        let to_hand = snapshot_move(&state, hidden, Zone::Exile, Zone::Hand);
        set_face_down(&mut state, hidden, false);

        let entries = resolve_log_entries(&[to_exile, mill, to_hand], &state, &state);
        assert!(
            has_move_line(&entries, milled, Zone::Library, Zone::Graveyard),
            "{entries:?}"
        );
        assert_eq!(naming_count(&entries, hidden), 0, "{entries:?}");
    }

    /// CR 406.3 + CR 708.9: a face-down arrival is not narrated, but leaving the battlefield
    /// reveals the card.
    #[test]
    fn face_down_arrival_line_is_dropped_when_it_dies_in_the_batch() {
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Probe Manifest".to_string(),
            Zone::Library,
        );
        let arrive = snapshot_move(&state, card, Zone::Library, Zone::Battlefield);
        set_face_down(&mut state, card, true);
        state.objects.get_mut(&card).unwrap().name = String::new();
        let dies = snapshot_move(&state, card, Zone::Battlefield, Zone::Graveyard);
        set_face_down(&mut state, card, false);
        state.objects.get_mut(&card).unwrap().name = "Probe Manifest".to_string();

        let entries = resolve_log_entries(&[arrive, dies], &state, &state);
        assert!(
            has_move_line(&entries, card, Zone::Battlefield, Zone::Graveyard),
            "{entries:?}"
        );
        assert!(
            !has_move_line(&entries, card, Zone::Library, Zone::Battlefield),
            "{entries:?}"
        );
    }

    /// CR 708.9: a face-down spell is revealed only when it leaves the stack for a zone other
    /// than the battlefield.
    #[test]
    fn face_down_spell_resolving_to_the_battlefield_is_unnarrated() {
        let mut state = GameState::new_two_player(42);
        let resolved = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Probe Resolved Morph".to_string(),
            Zone::Stack,
        );
        let countered = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Probe Countered Morph".to_string(),
            Zone::Stack,
        );
        set_face_down(&mut state, resolved, true);
        set_face_down(&mut state, countered, true);
        let resolve = snapshot_move(&state, resolved, Zone::Stack, Zone::Battlefield);
        let counter = snapshot_move(&state, countered, Zone::Stack, Zone::Graveyard);
        set_face_down(&mut state, countered, false);

        let entries = resolve_log_entries(&[resolve, counter], &state, &state);
        assert!(
            has_move_line(&entries, countered, Zone::Stack, Zone::Graveyard),
            "{entries:?}"
        );
        assert!(
            !has_move_line(&entries, resolved, Zone::Stack, Zone::Battlefield),
            "{entries:?}"
        );
    }

    /// CR 708.9: a face-down permanent is revealed as it leaves the battlefield.
    #[test]
    fn face_down_permanent_bounce_stays_named() {
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Probe Morph".to_string(),
            Zone::Battlefield,
        );
        set_face_down(&mut state, card, true);
        let bounce = snapshot_move(&state, card, Zone::Battlefield, Zone::Hand);
        set_face_down(&mut state, card, false);

        let entries = resolve_log_entries(&[bounce], &state, &state);
        assert!(
            has_move_line(&entries, card, Zone::Battlefield, Zone::Hand),
            "{entries:?}"
        );
    }

    /// CR 400.2 + CR 406.3 + CR 708.3 + CR 708.9: the departure stamp captured
    /// before the face-down entry pre-flag decides naming in both directions —
    /// a face-up public departure whose polluted context reads face down stays
    /// named, and a genuine face-down departure whose context reads face up
    /// stays hidden.
    #[test]
    fn departure_stamp_beats_polluted_context_in_both_directions() {
        use crate::types::game_state::FaceState;

        let mut state = GameState::new_two_player(42);
        let returned = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Probe Returned".to_string(),
            Zone::Graveyard,
        );
        let manifested = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Probe Manifested".to_string(),
            Zone::Exile,
        );
        // Yedora shape: snapshot taken after the arrival pre-flag polluted the
        // context to face down; the stamp says the graveyard departure was face up.
        // In the after-state the returned permanent stays face down with its live
        // name cleared (matching `apply_face_down_entry_profile`), so only the
        // departure stamp can admit the row and only `record.name` can name it.
        set_face_down(&mut state, returned, true);
        let mut return_move = snapshot_move(&state, returned, Zone::Graveyard, Zone::Battlefield);
        if let GameEvent::ZoneChanged { record, .. } = &mut return_move {
            record.departed_face_down = Some(FaceState::FaceUp);
        }
        state.objects.get_mut(&returned).unwrap().name.clear();
        // Ghastly shape: context reads face up, but the stamp says the card
        // really left a face-down pile; the after-state is face down on arrival.
        let mut manifest_move = snapshot_move(&state, manifested, Zone::Exile, Zone::Battlefield);
        if let GameEvent::ZoneChanged { record, .. } = &mut manifest_move {
            record.departed_face_down = Some(FaceState::FaceDown);
        }
        set_face_down(&mut state, manifested, true);
        state.objects.get_mut(&manifested).unwrap().name.clear();

        let entries = resolve_log_entries(&[return_move, manifest_move], &state, &state);
        assert!(
            entries.iter().any(|entry| matches!(
                entry.segments.as_slice(),
                [
                    LogSegment::CardName { object_id, name },
                    LogSegment::Text(_),
                    LogSegment::Zone(Zone::Graveyard),
                    LogSegment::Text(_),
                    LogSegment::Zone(Zone::Battlefield),
                ] if *object_id == returned && name == "Probe Returned"
            )),
            "public-return stamp must admit the row and format the recorded name: {entries:?}"
        );
        assert_eq!(naming_count(&entries, returned), 1, "{entries:?}");
        assert!(
            !has_move_line(&entries, manifested, Zone::Exile, Zone::Battlefield),
            "{entries:?}"
        );
        assert_eq!(naming_count(&entries, manifested), 0, "{entries:?}");
    }

    #[test]
    fn context_free_exile_departure_stays_named() {
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Probe Legacy".to_string(),
            Zone::Hand,
        );
        let entries = resolve_log_entries(
            &[zone_move(card, Zone::Exile, Zone::Hand, PlayerId(0), 0)],
            &state,
            &state,
        );
        assert!(
            has_move_line(&entries, card, Zone::Exile, Zone::Hand),
            "{entries:?}"
        );
    }

    #[test]
    fn batch_resolution_scales_near_linearly() {
        let mut state = GameState::new_two_player(42);
        let proposal = state.resolved_rules_journal.begin_proposal().unwrap();
        let events: Vec<GameEvent> = (0..40_000u64)
            .flat_map(|i| {
                [
                    GameEvent::KeywordAbilityActivated {
                        ability_tag: AbilityTag::Equip,
                        player_id: PlayerId(0),
                        source_id: ObjectId(i),
                        is_mana_ability: false,
                    },
                    zone_move(
                        ObjectId(100_000 + i),
                        Zone::Library,
                        Zone::Graveyard,
                        PlayerId(0),
                        i as usize,
                    ),
                ]
            })
            .collect();
        for event in events.iter().skip(1).step_by(2) {
            journal_zone_move(&mut state, event, proposal);
        }

        let started = std::time::Instant::now();
        let entries = resolve_log_entries(&events, &state, &state);
        let elapsed = started.elapsed();

        assert_eq!(entries.len(), events.len());
        assert!(
            elapsed < std::time::Duration::from_secs(8),
            "80k-event batch took {elapsed:?}, limit 8s"
        );
    }

    #[test]
    fn untagged_or_unpaired_activation_keeps_its_line() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Probe Equipment".to_string(),
            Zone::Battlefield,
        );
        let other_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Probe Other".to_string(),
            Zone::Battlefield,
        );
        let generic = |source_id| GameEvent::AbilityActivated {
            player_id: PlayerId(0),
            source_id,
            kind: Default::default(),
            departed_source_lki: None,
            trigger_state: crate::types::events::ActivationTriggerState::Pending,
            stack_entry: None,
            activation_cost: crate::types::events::BoundActivationCost::Unknown,
            loyalty_counters_removed: None,
        };
        let keyword = |source_id| GameEvent::KeywordAbilityActivated {
            ability_tag: AbilityTag::Equip,
            player_id: PlayerId(0),
            source_id,
            is_mana_ability: false,
        };
        let lines = |events: &[GameEvent]| resolve_log_entries(events, &state, &state).len();

        assert_eq!(lines(&[generic(source), keyword(source)]), 1);
        assert_eq!(lines(&[generic(source), keyword(other_source)]), 2);
        assert_eq!(lines(&[keyword(source)]), 1);
        assert_eq!(lines(&[generic(source)]), 1);

        // CR 605.3b: a mana activation is not narrated (like `TappedForMana`),
        // while an ordinary activation of the same source is.
        let mana = GameEvent::AbilityActivated {
            player_id: PlayerId(0),
            source_id: source,
            kind: crate::types::events::ActivatedAbilityKind::Mana,
            departed_source_lki: None,
            trigger_state: crate::types::events::ActivationTriggerState::Pending,
            stack_entry: None,
            activation_cost: crate::types::events::BoundActivationCost::Unknown,
            loyalty_counters_removed: None,
        };
        assert_eq!(lines(&[mana]), 0);
    }

    fn goblin_picture() -> TokenImageRef {
        TokenImageRef {
            scryfall_id: "goblin-picture".to_string(),
            scryfall_oracle_id: None,
            face_name: None,
            preset_id: "goblin-preset".to_string(),
        }
    }

    fn goblin_token(state: &mut GameState) -> ObjectId {
        let id = create_object(
            state,
            CardId(1),
            PlayerId(0),
            "Goblin".to_string(),
            Zone::Battlefield,
        );
        let token = state.objects.get_mut(&id).unwrap();
        token.is_token = true;
        token.display_source = DisplaySource::Token;
        token.token_image_ref = Some(goblin_picture());
        id
    }

    fn card(object_id: ObjectId, name: &str) -> LogSegment {
        LogSegment::CardName {
            name: name.to_string(),
            object_id,
        }
    }

    /// The picture of a row with these segments, in a batch without moves.
    fn row_picture(state: &GameState, segments: &[LogSegment]) -> Option<TokenImageRef> {
        first_named_token_image(segments, &BatchIndex::new(&[], state), 0, state)
    }

    #[test]
    fn only_the_first_named_card_gives_a_row_its_picture() {
        let mut state = GameState::new_two_player(42);
        let token = goblin_token(&mut state);
        let bears = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        let goblin = || card(token, "Goblin");

        let bears_first = [card(bears, "Grizzly Bears"), text(" and "), goblin()];
        assert_eq!(row_picture(&state, &bears_first), None);
        let blank_first = [card(bears, ""), text(" and "), goblin()];
        assert_eq!(row_picture(&state, &blank_first), None);

        let goblin_first = [text("The "), goblin(), card(bears, "Grizzly Bears")];
        assert_eq!(row_picture(&state, &goblin_first), Some(goblin_picture()));
    }

    /// CR 708.2 + CR 707.2: Mirrorweave ("Each other creature becomes a copy of target nonlegendary
    /// creature until end of turn.") on a face-down token leaves another token face up and nameless,
    /// so the blank segment name equals the object's own name.
    #[test]
    fn a_nameless_face_up_token_gives_no_picture() {
        let mut state = GameState::new_two_player(42);
        let token = goblin_token(&mut state);
        state.objects.get_mut(&token).unwrap().name.clear();
        assert!(!state.objects[&token].face_down);
        assert_eq!(row_picture(&state, &[card(token, "")]), None);

        state.objects.get_mut(&token).unwrap().name = "Goblin".to_string();
        assert_eq!(
            row_picture(&state, &[card(token, "Goblin")]),
            Some(goblin_picture())
        );
    }

    #[test]
    fn a_live_token_gives_only_the_picture_the_board_shows() {
        let mut state = GameState::new_two_player(42);
        let token = goblin_token(&mut state);
        let row = [card(token, "Goblin")];
        assert_eq!(row_picture(&state, &row), Some(goblin_picture()));

        let mut without_reference = state.clone();
        without_reference
            .objects
            .get_mut(&token)
            .unwrap()
            .token_image_ref = None;
        assert_eq!(row_picture(&without_reference, &row), None);

        let mut shown_as_card = state.clone();
        shown_as_card
            .objects
            .get_mut(&token)
            .unwrap()
            .display_source = DisplaySource::Card;
        assert_eq!(row_picture(&shown_as_card, &row), None);

        assert_eq!(row_picture(&state, &[card(token, "Soldier")]), None);

        // CR 708.2 + CR 612.8: Witness Protection names a face-down permanent.
        let named_row = [card(token, "Legitimate Businessperson")];
        state.objects.get_mut(&token).unwrap().name = "Legitimate Businessperson".to_string();
        assert_eq!(row_picture(&state, &named_row), Some(goblin_picture()));
        set_face_down(&mut state, token, true);
        assert_eq!(row_picture(&state, &named_row), None);
    }

    /// CR 400.2: a Horde library is a hidden zone, but its tokens keep their names there.
    #[test]
    fn a_token_in_a_hidden_zone_gives_no_picture() {
        let mut state = GameState::new_two_player(42);
        let body = crate::types::proposed_event::TokenCharacteristics {
            display_name: "Goblin".to_string(),
            power: Some(1),
            toughness: Some(1),
            loyalty: None,
            core_types: vec![crate::types::card_type::CoreType::Creature],
            subtypes: vec!["Goblin".to_string()],
            supertypes: vec![],
            colors: vec![ManaColor::Red],
            keywords: vec![],
        };
        let token = crate::game::deck_loading::create_horde_library_token(
            &mut state,
            &body,
            Some(goblin_picture()),
            PlayerId(0),
        );
        let row = [card(token, "Goblin")];
        assert_eq!(state.objects[&token].zone, Zone::Library);
        assert_eq!(row_picture(&state, &row), None);

        // A milled Horde token stays in the graveyard and was never on the battlefield.
        state.objects.get_mut(&token).unwrap().zone = Zone::Graveyard;
        assert_eq!(row_picture(&state, &row), Some(goblin_picture()));

        state.objects.get_mut(&token).unwrap().zone = Zone::Battlefield;
        assert_eq!(row_picture(&state, &row), Some(goblin_picture()));
    }

    /// CR 400.2: a token in a hidden zone shows the picture it left the battlefield with in this
    /// batch, and nothing from a departure earlier in the turn.
    #[test]
    fn a_token_in_a_hidden_zone_shows_only_this_batchs_departure() {
        let mut state = GameState::new_two_player(42);
        let token = goblin_token(&mut state);
        let record = state.objects[&token].snapshot_for_zone_change(
            token,
            Some(Zone::Battlefield),
            Zone::Hand,
        );
        state.objects.get_mut(&token).unwrap().zone = Zone::Hand;
        state.zone_changes_this_turn.push_back(record.clone());
        assert!(terminal_battlefield_departure_row(&state, token).is_some());
        let row = [card(token, "Goblin")];
        assert_eq!(row_picture(&state, &row), None);

        let events = [GameEvent::ZoneChanged {
            object_id: token,
            from: Some(Zone::Battlefield),
            to: Zone::Hand,
            record: Box::new(record),
        }];
        let batch = BatchIndex::new(&events, &state);
        assert_eq!(
            first_named_token_image(&row, &batch, 1, &state),
            Some(goblin_picture())
        );
    }

    /// CR 708.9 + CR 704.5d: a token that left the battlefield in an earlier batch can still be in
    /// `objects`, turned face up. The turn's record of its departure still decides its picture.
    #[test]
    fn a_departed_token_still_in_a_public_zone_follows_the_turns_record() {
        for (face_down, expected) in [(false, Some(goblin_picture())), (true, None)] {
            let mut state = GameState::new_two_player(42);
            let token = goblin_token(&mut state);
            set_face_down(&mut state, token, face_down);
            let record = state.objects[&token].snapshot_for_zone_change(
                token,
                Some(Zone::Battlefield),
                Zone::Graveyard,
            );
            set_face_down(&mut state, token, false);
            state.objects.get_mut(&token).unwrap().zone = Zone::Graveyard;
            state.zone_changes_this_turn.push_back(record);
            assert_eq!(
                row_picture(&state, &[card(token, "Goblin")]),
                expected,
                "left face down: {face_down}"
            );
        }
    }

    #[test]
    fn terminal_turn_departure_answers_like_the_shared_lookup() {
        let [departed, moved_again, never_departed, departed_twice, unmoved] =
            [1, 2, 3, 4, 5].map(ObjectId);
        let mut state = GameState::new_two_player(42);
        for (object_id, from, to) in [
            (departed_twice, Zone::Battlefield, Zone::Hand),
            (moved_again, Zone::Battlefield, Zone::Graveyard),
            (departed, Zone::Battlefield, Zone::Graveyard),
            (departed_twice, Zone::Hand, Zone::Battlefield),
            (never_departed, Zone::Library, Zone::Graveyard),
            (moved_again, Zone::Graveyard, Zone::Exile),
            (departed_twice, Zone::Battlefield, Zone::Exile),
        ] {
            state
                .zone_changes_this_turn
                .push_back(ZoneChangeRecord::test_minimal(object_id, Some(from), to));
        }

        let batch = BatchIndex::new(&[], &state);
        for (object_id, expected_row) in [
            (departed, Some(2)),
            (moved_again, None),
            (never_departed, None),
            (departed_twice, Some(6)),
            (unmoved, None),
        ] {
            let expected = expected_row.map(|row| &state.zone_changes_this_turn[row]);
            let indexed = batch.terminal_turn_departure(object_id);
            let shared = terminal_battlefield_departure_row(&state, object_id);
            assert_eq!(indexed, expected, "{object_id:?}");
            assert_eq!(shared, expected, "{object_id:?}");
        }
    }

    #[test]
    fn pictures_of_tokens_gone_in_an_earlier_batch_scale_near_linearly() {
        let mut state = GameState::new_two_player(42);
        let token = goblin_token(&mut state);
        let departure = state.objects[&token].snapshot_for_zone_change(
            token,
            Some(Zone::Battlefield),
            Zone::Graveyard,
        );
        let gone = || (100_000..140_000u64).map(ObjectId);
        for object_id in gone() {
            let mut record = departure.clone();
            record.object_id = object_id;
            state.zone_changes_this_turn.push_back(record);
        }
        let events: Vec<GameEvent> = gone()
            .map(|object_id| GameEvent::TokenCreated {
                object_id,
                name: "Goblin".to_string(),
                source_id: token,
            })
            .collect();

        let started = std::time::Instant::now();
        let entries = resolve_log_entries(&events, &state, &state);
        let elapsed = started.elapsed();

        assert_eq!(entries.len(), events.len());
        let picture = Some(goblin_picture());
        assert!(entries.iter().all(|entry| entry.token_image_ref == picture));
        // A scan of the turn's moves for each row would visit more than a billion records.
        assert!(
            elapsed < std::time::Duration::from_secs(8),
            "40k rows took {elapsed:?}, limit 8s"
        );
    }

    /// CR 708.8: a row carries the final name, so only the batch's own turnings tell that its token
    /// was still face down. That holds for a token that lives and for one that then dies face up.
    #[test]
    fn a_row_before_a_token_is_turned_face_up_gives_no_picture() {
        let mut state = GameState::new_two_player(42);
        let token = goblin_token(&mut state);
        let row = [card(token, "Goblin")];
        let record = state.objects[&token].snapshot_for_zone_change(
            token,
            Some(Zone::Battlefield),
            Zone::Graveyard,
        );
        let events = [
            GameEvent::TurnedFaceDown { object_id: token },
            GameEvent::TurnedFaceUp {
                object_id: token,
                incarnation: None,
                zone: Some(Zone::Battlefield),
            },
            GameEvent::ZoneChanged {
                object_id: token,
                from: Some(Zone::Battlefield),
                to: Zone::Graveyard,
                record: Box::new(record),
            },
        ];
        let mut dead = state.clone();
        dead.objects.remove(&token);
        for (events, after) in [(&events[..2], &state), (&events[..], &dead)] {
            let batch = BatchIndex::new(events, after);
            let picture = |from_index| first_named_token_image(&row, &batch, from_index, after);
            assert_eq!(picture(0), Some(goblin_picture()));
            assert_eq!(picture(1), None);
            assert_eq!(picture(2), Some(goblin_picture()));
        }
    }

    /// CR 614.6 + CR 400.2: a token created in another zone than the battlefield is gone when its
    /// rows are built. Its creation shows its picture only if that zone is public.
    #[test]
    fn a_token_created_off_the_battlefield_shows_its_picture_only_in_a_public_zone() {
        let mut state = GameState::new_two_player(42);
        let token = goblin_token(&mut state);
        let object = state.objects.remove(&token).unwrap();
        let picture = |to| {
            let events = [GameEvent::ZoneChanged {
                object_id: token,
                from: None,
                to,
                record: Box::new(object.snapshot_for_zone_change(token, None, to)),
            }];
            let batch = BatchIndex::new(&events, &state);
            first_named_token_image(&[card(token, "Goblin")], &batch, 1, &state)
        };
        assert_eq!(picture(Zone::Exile), Some(goblin_picture()));
        assert_eq!(picture(Zone::Hand), None);
        assert_eq!(picture(Zone::Library), None);
        // One created on the battlefield can change before it is gone, so only the record of its
        // departure could speak for it.
        assert_eq!(picture(Zone::Battlefield), None);
    }

    #[test]
    fn a_departed_token_gives_only_the_picture_the_board_showed() {
        let mut state = GameState::new_two_player(42);
        let token = goblin_token(&mut state);
        let departed = |object: &crate::game::game_object::GameObject| {
            let record =
                object.snapshot_for_zone_change(token, Some(Zone::Battlefield), Zone::Graveyard);
            recorded_token_image(&record, "Goblin")
        };
        let goblin = state.objects[&token].clone();
        assert_eq!(departed(&goblin), Some(goblin_picture()));

        let mut nontoken = goblin.clone();
        nontoken.is_token = false;
        assert_eq!(departed(&nontoken), None);

        let mut copy_of_a_card = goblin.clone();
        copy_of_a_card.printed_ref = Some(crate::types::card::PrintedCardRef {
            oracle_id: "goblin-oracle".to_string(),
            face_name: "Goblin".to_string(),
        });
        assert_eq!(departed(&copy_of_a_card), None);

        let mut face_down = goblin.clone();
        face_down.face_down = true;
        assert_eq!(departed(&face_down), None);

        let mut renamed = goblin;
        renamed.name = "Soldier".to_string();
        assert_eq!(departed(&renamed), None);
    }
}

#[cfg(test)]
mod counter_count_log_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::counter::CounterType;
    use crate::types::identifiers::CardId;

    fn charge() -> CounterType {
        CounterType::Generic("charge".to_string())
    }

    fn relic(state: &mut GameState) -> ObjectId {
        create_object(
            state,
            CardId(1),
            PlayerId(0),
            "Astral Cornucopia".to_string(),
            Zone::Battlefield,
        )
    }

    /// CR 701.44a + CR 701.44b: the explore log line names the explorer and the
    /// branch the revealed card took; an explore that revealed nothing says so
    /// by naming no card.
    #[test]
    fn explored_event_names_the_revealed_branch() {
        let mut state = GameState::new_two_player(7);
        let explorer = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Merfolk Branchwalker".to_string(),
            Zone::Battlefield,
        );
        let snapshot = state.capture_event_object_snapshot(explorer).map(Box::new);
        for (revealed, tail) in [
            (Some(ExploredCard::Land), " explores a land card"),
            (Some(ExploredCard::Nonland), " explores a nonland card"),
            (None, " explores"),
        ] {
            assert_eq!(
                format_segments(
                    &GameEvent::Explored {
                        explorer: snapshot.clone(),
                        revealed,
                    },
                    &state
                ),
                vec![card_seg(&state, explorer), text(tail)]
            );
        }
    }

    /// CR 107.1 + CR 122.1: a count above `i32::MAX` logs its exact value as
    /// text, never saturated to `i32::MAX` nor wrapped negative; a count that
    /// fits `i32` stays a `Number`.
    #[test]
    fn counter_counts_past_i32_max_log_exactly() {
        let mut state = GameState::new_two_player(7);
        let id = relic(&mut state);
        let removed = |count: u32| GameEvent::CounterRemoved {
            object_id: id,
            counter_type: charge(),
            count,
            instruction_lead: None,
            zone: None,
            battlefield_incarnation: Default::default(),
        };
        let segments = format_segments(&removed(1 << 31), &state);
        assert_eq!(segments[0], LogSegment::Text("2147483648".into()));
        assert_eq!(segments[3], text(" counters removed from "));

        // Boundary: `i32::MAX` is still a `Number`; one more is exact text.
        assert_eq!(
            format_segments(&removed(i32::MAX as u32), &state)[0],
            LogSegment::Number(i32::MAX)
        );
        assert_eq!(
            format_segments(&removed(i32::MAX as u32 + 1), &state)[0],
            LogSegment::Text("2147483648".into())
        );

        let added = GameEvent::CounterAdded {
            object_id: id,
            counter_type: charge(),
            count: u32::MAX,
            actor: PlayerId(0),
            instruction_lead: None,
            zone: None,
            battlefield_incarnation: Default::default(),
        };
        let segments = format_segments(&added, &state);
        assert_eq!(segments[0], LogSegment::Text("4294967295".into()));
        assert_eq!(segments[3], text(" counters on "));

        let stationed = GameEvent::Stationed {
            spacecraft_id: id,
            creature_id: id,
            counters_added: 1 << 31,
        };
        let segments = format_segments(&stationed, &state);
        assert_eq!(segments[4], LogSegment::Text("2147483648".into()));
    }

    /// CR 107.1 + CR 120.1: no rule caps a damage amount; the engine stores
    /// damage, prevented damage, a player's combat damage total and mana burn's
    /// life loss as `u32`. An amount above `i32::MAX` logs its exact value as
    /// text, never wrapped negative; an amount that fits `i32` stays a `Number`.
    #[test]
    fn damage_and_life_amounts_past_i32_max_log_exactly() {
        let mut state = GameState::new_two_player(7);
        let source = relic(&mut state);
        let dealt = |target: TargetRef, amount: u32| GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target,
            amount,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        let prevented = |amount: u32| GameEvent::DamagePrevented {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Player(PlayerId(1)),
            amount,
            hits: Default::default(),
            is_combat: Default::default(),
        };
        let combat_total = |total_damage: u32| GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(source, total_damage)],
            total_damage,
            source_incarnations: vec![],
        };
        let burn = |amount: u32| GameEvent::ManaBurn {
            player_id: PlayerId(0),
            amount,
        };
        // Each row with the index of its amount segment, read from its
        // constructor in `format_segments`.
        let rows = |wide: u32| {
            [
                (dealt(TargetRef::Object(source), wide), 2),
                (dealt(TargetRef::Player(PlayerId(1)), wide), 2),
                (prevented(wide), 0),
                (combat_total(wide), 2),
                (burn(wide), 2),
            ]
        };

        for (event, at) in rows(3_000_000_000) {
            let segments = format_segments(&event, &state);
            assert_eq!(
                segments[at],
                LogSegment::Text("3000000000".into()),
                "{event:?}"
            );
            assert!(
                !segments
                    .iter()
                    .any(|segment| matches!(segment, LogSegment::Number(n) if *n < 0)),
                "no negative amount: {segments:?}"
            );
        }
        let segments = format_segments(&combat_total(4_000_000_000), &state);
        assert_eq!(segments[2], LogSegment::Text("4000000000".into()));
        assert_eq!(segments[3], text(" combat damage by "));
        let segments = format_segments(&burn(2_147_483_648), &state);
        assert_eq!(segments[2], LogSegment::Text("2147483648".into()));
        assert_eq!(segments[3], text(" life to mana burn"));

        // Boundary: `i32::MAX` is still a `Number` on every row.
        for (event, at) in rows(i32::MAX as u32) {
            assert_eq!(
                format_segments(&event, &state)[at],
                LogSegment::Number(i32::MAX),
                "{event:?}"
            );
        }
    }

    /// CR 107.1c: a revealed "any number" choice above `i32::MAX` logs its
    /// exact value; a small number in the same reveal stays a `Number`.
    #[test]
    fn chosen_numbers_past_i32_max_log_exactly() {
        let state = GameState::new_two_player(7);
        let revealed = GameEvent::ChosenNumbersRevealed {
            numbers: vec![(PlayerId(0), 3_000_000_000), (PlayerId(1), 7)],
        };
        let segments = format_segments(&revealed, &state);
        assert_eq!(segments[3], LogSegment::Text("3000000000".into()));
        assert_eq!(segments[7], LogSegment::Number(7));
    }

    #[test]
    fn small_counter_counts_log_unchanged() {
        let mut state = GameState::new_two_player(7);
        let id = relic(&mut state);
        let three = GameEvent::CounterRemoved {
            object_id: id,
            counter_type: charge(),
            count: 3,
            instruction_lead: None,
            zone: None,
            battlefield_incarnation: Default::default(),
        };
        let segments = format_segments(&three, &state);
        assert_eq!(segments[0], LogSegment::Number(3));
        assert_eq!(segments[3], text(" counters removed from "));
        let one = GameEvent::CounterRemoved {
            object_id: id,
            counter_type: charge(),
            count: 1,
            instruction_lead: None,
            zone: None,
            battlefield_incarnation: Default::default(),
        };
        assert_eq!(
            format_segments(&one, &state)[3],
            text(" counter removed from ")
        );
    }

    /// CR 120.3a: a life-loss row is redundant with its damage row only when both
    /// amounts are exact and equal. A `LifeChanged` amount at the `i32` clamp may
    /// stand for a larger loss, so its row survives beside equal damage; one below
    /// the clamp still folds into the damage row.
    #[test]
    fn a_loss_at_the_i32_clamp_keeps_its_row_beside_equal_damage() {
        let mut state = GameState::new_two_player(7);
        let source = relic(&mut state);
        let pair = |amount: i32| {
            [
                GameEvent::LifeChanged {
                    position: Default::default(),
                    player_id: PlayerId(1),
                    amount: -amount,
                    new_total: crate::types::events::LifeTotalReading::default(),
                    damage_source: Default::default(),
                },
                GameEvent::DamageDealt {
                    damage_batch_id: Default::default(),
                    source_id: source,
                    target: TargetRef::Player(PlayerId(1)),
                    amount: amount.unsigned_abs(),
                    is_combat: false,
                    excess: 0,
                    source_incarnation: None,
                    target_incarnation: None,
                },
            ]
        };
        let damage = |amount| {
            vec![
                card_seg(&state, source),
                text(" deals "),
                num(amount),
                text(" damage to "),
                player_seg(&state, PlayerId(1)),
            ]
        };
        let rows = |amount| {
            resolve_log_entries(&pair(amount), &state, &state)
                .into_iter()
                .map(|entry| entry.segments)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            rows(i32::MAX),
            [
                vec![
                    player_seg(&state, PlayerId(1)),
                    text(" loses "),
                    num(i32::MAX),
                    text(" life"),
                ],
                damage(i32::MAX),
            ],
            "a loss at the clamp keeps its row"
        );
        assert_eq!(
            rows(i32::MAX - 1),
            [damage(i32::MAX - 1)],
            "an exact loss one below the clamp still folds into its damage row"
        );
    }
}

#[cfg(test)]
mod pt_publication_log_tests {
    #[test]
    fn boundary_power_toughness_is_not_narrated_again_in_a_mixed_stream() {
        // Giant Growth: "Target creature gets +3/+3 until end of turn."
        // Grizzly Bears is textless; both reports describe its 2/2 -> 5/5 boundary.
        let state = crate::types::game_state::GameState::new_two_player(42);
        let events = ["LayerReevaluation", "BoundaryPresentation"].map(|kind| {
            serde_json::from_value::<crate::types::events::GameEvent>(serde_json::json!({
                "type":"PowerToughnessChanged","data":{
                    "object_id":7,"incarnation":0,"kind":kind,
                    "power":5,"toughness":5,"power_delta":3,"toughness_delta":3
                }
            }))
            .unwrap()
        });
        let entries = super::resolve_log_entries(&events, &state, &state);
        assert_eq!(
            entries.len(),
            1,
            "keep the layer narration, never duplicate it for presentation"
        );
        assert!(entries[0].segments.iter().any(|segment| matches!(
            segment, crate::types::log::LogSegment::Text(text) if text.contains("5/5")
        )));
    }
}
