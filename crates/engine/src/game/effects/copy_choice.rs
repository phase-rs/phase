//! CR 707.10c + CR 723.3c + CR 702.192a: the copy target walk
//! (`WaitingFor::CopyRetarget`).
//!
//! One walk shape serves two operations, selected by `CopyChoiceMode`:
//!
//! - **Retarget** (CR 707.10c): a copy that holds targets; its controller may
//!   choose new ones. Positions come from declared ability-chain targets or the
//!   keyword payload. Each pick is `None` (keep) or `Some(t)` (choose),
//!   and the offered picks at every step are exactly those with a legal
//!   completion under the reducer's own validator
//!   (`retarget_completion::RetargetSearch`). Finalization writes the validated
//!   target result to the corresponding stack payload.
//! - **Announce** (CR 723.3c / CR 702.192a): a freshly cast copy announces its
//!   targets (CR 601.2c). Nothing can be kept; the offered targets at every step
//!   come from the production casting walk
//!   (`build_target_selection_progress_for_ability`), and finalization is the
//!   production announcement assignment (`assign_selected_slots_in_chain`,
//!   which captures the announcement pins).
//!
//! The decided prefix is `picks`; `current_slot == picks.len()`. Permissions
//! (`CopyTargetSlot::can_keep`, `can_keep_rest`) and the current slot's
//! `legal_alternatives` are engine-derived at every open, advance and restore.

use crate::game::ability_utils::{
    assign_selected_slots_in_chain, build_target_selection_progress_for_ability,
    build_target_slots, capture_departure_target_answers, choose_target_for_ability,
    has_departed_target_announcer, park_announcing_receipt, rebuild_target_selection_progress,
    reelect_departed_announcers as reelect_checked_announcers, replay_announcing_receipt,
    target_selection_has_answers, DepartureTargetAnswers, KeyedAnnouncingTargetReceipt,
    RebuiltDepartureTargetSelection, TargetSelectionAdvance, TargetSlotSpec,
};
use crate::game::casting_costs::{
    assign_next_announcing_opponent, next_announcing_opponent_choice,
};
use crate::game::engine::EngineError;
use crate::game::players::{choosable_opponents, closest_chooser_left, is_alive};
use crate::game::retarget_completion::{RetargetCompletion, RetargetPick, RetargetSearch};
use crate::types::ability::{EffectKind, PlayerRelation, ResolvedAbility, TargetFilter};
use crate::types::game_state::{
    AnnouncerElection, CopyChoiceMode, CopyTargetSlot, GameState, PersistedRestoreError,
    StackEntryKind, TargetSelectionProgress, TargetSelectionSlot, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

/// The fixed fields of one walk, carried from prompt to prompt.
#[derive(Debug, Clone)]
pub(crate) struct CopyWalk {
    pub(crate) player: PlayerId,
    pub(crate) copy_id: ObjectId,
    pub(crate) effect_kind: EffectKind,
    pub(crate) effect_source_id: Option<ObjectId>,
    pub(crate) paradigm_remaining_offers: Option<Vec<ObjectId>>,
    pub(crate) mode: CopyChoiceMode,
    pub(crate) announcement_repair: Option<Box<KeyedAnnouncingTargetReceipt>>,
}

/// What a walk step produced.
#[derive(Debug, Clone)]
pub(crate) enum CopyWalkStep {
    /// The walk continues at this prompt.
    Prompt(Box<WaitingFor>),
    /// Every position is decided; finalize with these picks.
    Complete(Vec<RetargetPick>),
}

/// Only the latest staged entry can own the active retarget walk.
pub(crate) fn staged_copy(
    state: &GameState,
    copy_id: ObjectId,
) -> Option<&crate::types::game_state::StackEntry> {
    let copy = state.active_repeat_for()?.staged_copies.as_ref()?.last()?;
    (copy.entry.id == copy_id).then_some(&copy.entry)
}

/// The copy's spell ability. `Err` when the copy is no longer on the stack;
/// `Ok(None)` for a copy whose spell has no ability (a vanilla permanent spell,
/// CR 707.12): it announces nothing, a successful no-walk case.
fn copy_ability(
    state: &GameState,
    copy_id: ObjectId,
) -> Result<Option<&ResolvedAbility>, EngineError> {
    state
        .stack
        .iter()
        .find(|entry| entry.id == copy_id)
        .map(|entry| entry.ability())
        .ok_or_else(|| EngineError::InvalidAction("Copy is no longer on the stack".to_string()))
}

/// CR 601.2c: the production casting walk's view of a copy's announcement —
/// its slots and the progress replayed from the decided prefix (which also
/// auto-advances optional slots with no legal target, and announced binders).
struct Announcement {
    slots: Vec<TargetSelectionSlot>,
    progress: TargetSelectionProgress,
    checked_specs: Option<Vec<TargetSlotSpec>>,
}

fn invalid_walk(reason: &str) -> EngineError {
    EngineError::InvalidAction(reason.into())
}

fn uncommitted_copy_ability(
    state: &GameState,
    copy_id: ObjectId,
    controller: PlayerId,
) -> Option<&ResolvedAbility> {
    let entry = state.stack.iter().find(|entry| entry.id == copy_id)?;
    let object = state.objects.get(&copy_id)?;
    let StackEntryKind::Spell {
        ability: Some(ability),
        ..
    } = &entry.kind
    else {
        return None;
    };
    (entry.controller == controller
        && ability.controller == controller
        && ability.cast_occurrence.is_none()
        && object.controller == controller
        && object.zone == Zone::Stack
        && object.is_copy
        && object.cast_occurrence.is_none())
    .then_some(ability.as_ref())
}

fn checked_announcement(
    rebuilt: Option<RebuiltDepartureTargetSelection>,
) -> Result<Option<Announcement>, EngineError> {
    match rebuilt {
        Some(RebuiltDepartureTargetSelection::Empty) => Ok(None),
        Some(RebuiltDepartureTargetSelection::Walk {
            slots,
            selection,
            checked_specs,
        }) => Ok(Some(Announcement {
            slots,
            progress: selection,
            checked_specs,
        })),
        None => Err(invalid_walk(
            "Could not rebind the copy's target declarations",
        )),
    }
}

fn replay_copy_receipt(
    state: &GameState,
    ability: &ResolvedAbility,
    receipt: &KeyedAnnouncingTargetReceipt,
) -> Result<Option<Announcement>, EngineError> {
    checked_announcement(replay_announcing_receipt(
        state,
        ability,
        None,
        &ability.target_constraints,
        receipt,
    )?)
}

fn park_copy_answers(
    specs: Vec<TargetSlotSpec>,
    progress: &TargetSelectionProgress,
) -> Box<KeyedAnnouncingTargetReceipt> {
    park_announcing_receipt(
        specs,
        progress.selected_slots.clone(),
        progress.repair.clone(),
    )
}

/// `Ok(None)` when the copy has no target slots.
fn announcement(
    state: &GameState,
    ability: &ResolvedAbility,
    picks: Vec<RetargetPick>,
) -> Result<Option<Announcement>, EngineError> {
    let slots = build_target_slots(state, ability)?;
    if slots.is_empty() {
        return Ok(None);
    }
    let progress = build_target_selection_progress_for_ability(
        state,
        ability,
        &slots,
        &ability.target_constraints,
        picks.len(),
        picks,
    )?;
    Ok(Some(Announcement {
        slots,
        progress,
        checked_specs: None,
    }))
}

// A failure to replay saved answers is not enough to abandon a cast. Require
// the ordinary unforced walk to prove that there is no legal assignment.
fn no_copy_announcement(state: &GameState, ability: &ResolvedAbility, error: &EngineError) -> bool {
    matches!(error, EngineError::ActionNotAllowed(_))
        && matches!(
            announcement(state, ability, Vec::new()),
            Err(EngineError::ActionNotAllowed(_))
        )
}

/// CR 707.10c: the retarget search over the copy's addressed positions.
pub(crate) fn copy_retarget_search(
    state: &GameState,
    copy_id: ObjectId,
) -> Option<RetargetSearch<'_>> {
    let entry = staged_copy(state, copy_id)
        .or_else(|| state.stack.iter().find(|entry| entry.id == copy_id))?;
    RetargetSearch::for_entry(state, entry)
}

/// CR 801.5c (C4): when the copy's controller has no in-range opponent and
/// an "of an opponent's choice" group still lacks its announcer, stamp the
/// deterministic fallback on every unassigned group (no election prompt).
/// With no living opponent at all the copy keeps today's unstamped default.
/// Runs before the walk reads the ability, so the election check and the
/// slot build both see the stamped announcer.
fn stamp_unelected_fallback_announcer(
    state: &mut GameState,
    walk: &CopyWalk,
) -> Result<(), EngineError> {
    let stamped = {
        let ability = if walk.announcement_repair.is_some() {
            uncommitted_copy_ability(state, walk.copy_id, walk.player)
        } else {
            copy_ability(state, walk.copy_id)?
        };
        let Some(ability) = ability else {
            return Ok(());
        };
        if next_announcing_opponent_choice(ability).is_none()
            || !choosable_opponents(state, walk.player).is_empty()
            || crate::game::range::snapshot_for_source(state, walk.copy_id).is_none()
        {
            return Ok(());
        }
        let Some(fallback) = closest_chooser_left(state, walk.player, PlayerRelation::Opponent)
        else {
            return Ok(());
        };
        let mut stamped = ability.clone();
        // Every unassigned group independently resolves to the same seat.
        while assign_next_announcing_opponent(&mut stamped, fallback) {}
        stamped
    };
    install_copy_ability(state, walk.copy_id, stamped)
}

/// Build the prompt (or completion) for `walk` with decided prefix `picks`.
/// `Ok(None)` for a Retarget walk on a copy with no addressed position.
///
/// Takes `&mut` for the CR 801.5c (C4) fallback-announcer stamp (the only
/// mutation, and only on the 0-in-range-opponent board); every other path is
/// read-only as before.
pub(crate) fn walk_step(
    state: &mut GameState,
    walk: &CopyWalk,
    picks: Vec<RetargetPick>,
) -> Result<Option<CopyWalkStep>, EngineError> {
    match walk.mode {
        CopyChoiceMode::Retarget => {
            let Some(search) = copy_retarget_search(state, walk.copy_id) else {
                return Ok(None);
            };
            if picks.len() >= search.len() {
                return Ok(Some(CopyWalkStep::Complete(picks)));
            }
            let offered = search.offered(&picks);
            let position = picks.len();
            let target_slots = (0..search.len())
                .map(|i| CopyTargetSlot {
                    current: Some(search.current_targets()[i].clone()),
                    legal_alternatives: if i == position {
                        offered.alternatives.clone()
                    } else {
                        search.slot_pools()[i].clone()
                    },
                    address: Some(search.slots()[i].clone()),
                    can_keep: i == position && offered.can_keep,
                    can_decline: false,
                })
                .collect();
            let can_keep_rest = search.can_keep_rest(&picks);
            Ok(Some(CopyWalkStep::Prompt(Box::new(
                WaitingFor::CopyRetarget {
                    player: walk.player,
                    controller: None,
                    copy_id: walk.copy_id,
                    target_slots,
                    effect_kind: walk.effect_kind,
                    effect_source_id: walk.effect_source_id,
                    current_slot: position,
                    paradigm_remaining_offers: walk.paradigm_remaining_offers.clone(),
                    mode: Some(CopyChoiceMode::Retarget),
                    picks: Some(picks),
                    can_keep_rest,
                    announcer_election: None,
                    announcement_repair: None,
                },
            ))))
        }
        CopyChoiceMode::Announce => {
            // CR 801.5c (C4): with no in-range opponent and an unassigned
            // villainous group, the fallback announces with no election
            // prompt. Stamp it before the walk reads the ability so every
            // path below sees the stamped announcer.
            stamp_unelected_fallback_announcer(state, walk)?;
            let receipt = walk.announcement_repair.as_deref();
            let ability = if receipt.is_some() {
                Some(
                    uncommitted_copy_ability(state, walk.copy_id, walk.player).ok_or_else(
                        || invalid_walk("Target receipt does not name a live, uncommitted copy"),
                    )?,
                )
            } else {
                copy_ability(state, walk.copy_id)?
            };
            let Some(ability) = ability else {
                return Ok(Some(CopyWalkStep::Complete(picks)));
            };
            let step = if let Some(receipt) = receipt {
                let announcement = replay_copy_receipt(state, ability, receipt)?;
                announcing_step(state, walk, ability, announcement)
            } else {
                dense_announcing_step(state, walk, ability, picks)?
            };
            Ok(Some(step))
        }
    }
}

fn dense_announcing_step(
    state: &GameState,
    walk: &CopyWalk,
    ability: &ResolvedAbility,
    picks: Vec<RetargetPick>,
) -> Result<CopyWalkStep, EngineError> {
    // The opening ballot precedes the casting walk's automatic advances.
    if let Some(election) = announcer_election(state, walk, ability) {
        announcement(state, ability, picks.clone())?;
        return Ok(election_step(walk, election, picks, None));
    }
    Ok(match announcement(state, ability, picks)? {
        Some(announcement) => announcing_target_step(state, walk, ability, announcement),
        None => CopyWalkStep::Complete(Vec::new()),
    })
}

fn election_step(
    walk: &CopyWalk,
    election: AnnouncerElection,
    picks: Vec<RetargetPick>,
    announcement_repair: Option<Box<KeyedAnnouncingTargetReceipt>>,
) -> CopyWalkStep {
    CopyWalkStep::Prompt(Box::new(WaitingFor::CopyRetarget {
        player: walk.player,
        controller: None,
        copy_id: walk.copy_id,
        target_slots: Vec::new(),
        effect_kind: walk.effect_kind,
        effect_source_id: walk.effect_source_id,
        current_slot: picks.len(),
        paradigm_remaining_offers: walk.paradigm_remaining_offers.clone(),
        mode: Some(CopyChoiceMode::Announce),
        picks: Some(picks),
        can_keep_rest: false,
        announcer_election: Some(election),
        announcement_repair,
    }))
}

fn announcing_step(
    state: &GameState,
    walk: &CopyWalk,
    ability: &ResolvedAbility,
    announcement: Option<Announcement>,
) -> CopyWalkStep {
    let Some(announcement) = announcement else {
        return CopyWalkStep::Complete(Vec::new());
    };
    // CR 800.4g: a replacement ballot parks both the prefix and later answers.
    if let Some(election) = announcer_election(state, walk, ability) {
        let receipt = announcement
            .checked_specs
            .filter(|_| target_selection_has_answers(&announcement.progress))
            .map(|specs| park_copy_answers(specs, &announcement.progress));
        return election_step(
            walk,
            election,
            announcement.progress.selected_slots,
            receipt,
        );
    }
    announcing_target_step(state, walk, ability, announcement)
}

fn announcing_target_step(
    state: &GameState,
    walk: &CopyWalk,
    ability: &ResolvedAbility,
    Announcement {
        slots,
        progress,
        checked_specs,
    }: Announcement,
) -> CopyWalkStep {
    if progress.current_slot >= slots.len() {
        return CopyWalkStep::Complete(progress.selected_slots);
    }
    let position = progress.current_slot;
    // CR 115.6 + CR 601.2c: declining an optional slot is answerable
    // exactly when the casting walk's own advance accepts it.
    let can_decline = slots[position].optional
        && choose_target_for_ability(
            state,
            ability,
            &slots,
            &ability.target_constraints,
            &progress,
            None,
        )
        .is_ok();
    // CR 601.2c + CR 115.1: a slot "of an opponent's choice" is
    // announced by its chooser; CR 112.2: the copy stays its
    // controller's.
    let chooser = slots[position].chooser.unwrap_or(walk.player);
    let announcement_repair = checked_specs
        .filter(|_| progress.repair.is_some())
        .map(|specs| park_copy_answers(specs, &progress));
    let mut current_offer = progress.current_legal_targets;
    let target_slots = slots
        .into_iter()
        .enumerate()
        .map(|(i, slot)| CopyTargetSlot {
            current: progress.selected_slots.get(i).cloned().flatten(),
            legal_alternatives: if i == position {
                std::mem::take(&mut current_offer)
            } else {
                slot.legal_targets
            },
            address: None,
            can_keep: false,
            can_decline: i == position && can_decline,
        })
        .collect();
    CopyWalkStep::Prompt(Box::new(WaitingFor::CopyRetarget {
        player: chooser,
        controller: (chooser != walk.player).then_some(walk.player),
        copy_id: walk.copy_id,
        target_slots,
        effect_kind: walk.effect_kind,
        effect_source_id: walk.effect_source_id,
        current_slot: position,
        paradigm_remaining_offers: walk.paradigm_remaining_offers.clone(),
        mode: Some(CopyChoiceMode::Announce),
        picks: Some(progress.selected_slots),
        can_keep_rest: false,
        announcer_election: None,
        announcement_repair,
    }))
}

/// CR 601.2c + CR 115.1 (CR 707.12): the copy announcement's next
/// announcing-opponent election, through the casting authority
/// (`next_announcing_opponent_choice`, `choosable_opponents`): before any
/// target is announced, while an "of an opponent's choice" group has no
/// announcer and the controller has two or more choosable opponents. With one
/// opponent there is no decision.
fn announcer_election(
    state: &GameState,
    walk: &CopyWalk,
    ability: &ResolvedAbility,
) -> Option<AnnouncerElection> {
    let choice = next_announcing_opponent_choice(ability)?;
    let candidates = choosable_opponents(state, walk.player);
    if candidates.len() < 2 {
        return None;
    }
    Some(AnnouncerElection {
        candidates,
        choice_index: choice.index,
        choice_count: choice.count,
        target_type: choice.target_type,
    })
}

/// CR 601.2c + CR 115.1: answer the copy announcement's announcing-opponent
/// election: record `opponent` on the first unassigned opponent-choice group
/// of the copy on the stack (`assign_next_announcing_opponent`, the casting
/// authority). The walk then continues from its decided prefix (empty, unless
/// this replaces an announcer who left the game).
pub(crate) fn elect_announcing_opponent(
    state: &mut GameState,
    walk: &CopyWalk,
    opponent: PlayerId,
    picks: Vec<RetargetPick>,
) -> Result<CopyWalkStep, EngineError> {
    let receipt = walk.announcement_repair.as_deref();
    let original = if receipt.is_some() {
        uncommitted_copy_ability(state, walk.copy_id, walk.player)
    } else {
        copy_ability(state, walk.copy_id)?
    }
    .ok_or_else(|| invalid_walk("Copy is no longer announcing targets"))?;
    let election = announcer_election(state, walk, original)
        .ok_or_else(|| invalid_walk("No opponent-choice effect is awaiting an announcer"))?;
    if !election.candidates.contains(&opponent) {
        return Err(EngineError::InvalidAction(format!(
            "Player {opponent:?} is not an eligible announcing opponent"
        )));
    }
    let mut ability = original.clone();
    if !assign_next_announcing_opponent(&mut ability, opponent) {
        return Err(invalid_walk(
            "No opponent-choice effect is awaiting an announcer",
        ));
    }
    // Validate the prospective stamp and prompt before spending the vote.
    let step = if let Some(receipt) = receipt {
        let announcement = replay_copy_receipt(state, &ability, receipt)?;
        let announcement = refresh_checked_announcers(state, &mut ability, announcement)?;
        announcing_step(state, walk, &ability, announcement)
    } else {
        dense_announcing_step(state, walk, &ability, picks)?
    };
    install_copy_ability(state, walk.copy_id, ability)?;
    Ok(step)
}

/// CR 707.10c / CR 601.2c: the longest prefix of `picks` the walk still
/// accepts on the current board. Each pick is replayed through the walk's own
/// gate and advance in published form (the casting walk's auto-advances
/// included); the replay stops at the first pick the board refuses, so the
/// walk re-asks from there (an unfinished choice stays its chooser's). Shared
/// by restore and the departure reconciliation.
fn replay_decided_picks(
    state: &GameState,
    walk: &CopyWalk,
    picks: &[RetargetPick],
) -> Vec<RetargetPick> {
    let mut accepted: Vec<RetargetPick> = Vec::with_capacity(picks.len());
    loop {
        match published_picks(state, walk, accepted.clone()) {
            Ok(published) if picks.starts_with(&published) => accepted = published,
            _ => break,
        }
        let Some(pick) = picks.get(accepted.len()) else {
            break;
        };
        match advance_walk(state, walk, &accepted, pick) {
            Ok((next, None)) if next.len() > accepted.len() && picks.starts_with(&next) => {
                accepted = next;
            }
            _ => break,
        }
    }
    accepted
}

/// CR 800.4g: the controller's single choosable opponent, when a departed
/// announcing opponent's replacement is unambiguous. With two or more
/// choosable opponents the controller must choose the replacement, so no
/// single answer can be recorded from here.
/// CR 801.5c (C4): with no IN-RANGE opponent under an active snapshot, the
/// deterministic fallback announces instead — equally unambiguous, so the
/// re-elect paths stamp it directly. `None` only when no living opponent
/// exists at all.
pub(crate) fn unambiguous_announcer_replacement(
    state: &GameState,
    controller: PlayerId,
) -> Option<PlayerId> {
    match choosable_opponents(state, controller).as_slice() {
        [only] => Some(*only),
        [] if state.range_snapshot.is_some() => {
            closest_chooser_left(state, controller, PlayerRelation::Opponent)
        }
        _ => None,
    }
}

/// CR 800.4g: only a declaration without an answer still owes a choice.
pub(in crate::game) fn target_answer_is_owed(
    selection: &TargetSelectionProgress,
    position: usize,
) -> bool {
    position >= selection.current_slot
        && selection.repair.as_deref().is_none_or(|held| {
            held.binary_search_by_key(&position, |answer| answer.position)
                .is_err()
        })
}

/// CR 800.4g + CR 601.2c + CR 115.1: re-elect the announcer of every
/// "of an opponent's choice" target group that still owns an undecided slot and
/// whose recorded announcer has left the game (or was never recorded). The
/// controller of the object chooses another opponent; when exactly one
/// choosable opponent remains there is no decision, so that opponent is
/// recorded directly. With two or more the announcer is cleared so the copy
/// walk or an unfinished ordinary spell announcement can reopen the election.
///
/// Dense legacy recovery has only a prefix, not checked declaration addresses.
fn reelect_dense_announcers(
    state: &GameState,
    ability: &mut ResolvedAbility,
    decided_slots: usize,
) -> Result<bool, EngineError> {
    let baseline = build_target_slots(state, ability)?;
    // A group's slots are the ones whose announcer changes when only that
    // group's announcer is set to the controller (the CR 601.2c default).
    let mut candidates = Vec::new();
    super::super::ability_utils::walk_announced_nodes(ability, &mut |link, path| {
        let needs_announcer = matches!(link.target_chooser, Some(TargetFilter::Opponent))
            && link
                .context
                .announcing_opponent
                .is_none_or(|announcer| !is_alive(state, announcer));
        if needs_announcer {
            candidates.push(path.to_vec());
        }
    });
    let mut unanswered = Vec::new();
    for path in candidates {
        let mut probe = ability.clone();
        let controller = probe.controller;
        if let Some(probe_link) = super::super::ability_utils::node_at_mut(&mut probe, &path) {
            probe_link.context.announcing_opponent = Some(controller);
        }
        let probed = build_target_slots(state, &probe)?;
        let owns_undecided = probed.len() != baseline.len()
            || (decided_slots..baseline.len())
                .any(|slot| probed[slot].chooser != baseline[slot].chooser);
        if owns_undecided {
            unanswered.push(path);
        }
    }
    if unanswered.is_empty() {
        return Ok(false);
    }
    let replacement = unambiguous_announcer_replacement(state, ability.controller);
    for path in unanswered {
        if let Some(link) = super::super::ability_utils::node_at_mut(ability, &path) {
            link.context.announcing_opponent = replacement;
        }
    }
    Ok(true)
}

pub(in crate::game) struct CopyDepartureCapture {
    id: ObjectId,
    controller: PlayerId,
    announcement: Announcement,
    answers: DepartureTargetAnswers,
}

/// CR 800.4a: bind the declarations before the leave sweep changes the board.
pub(in crate::game) fn capture_copy_target_answers(
    state: &GameState,
) -> Option<CopyDepartureCapture> {
    let WaitingFor::CopyRetarget {
        player,
        controller,
        copy_id,
        mode: Some(CopyChoiceMode::Announce),
        picks: Some(picks),
        current_slot,
        announcer_election,
        announcement_repair,
        ..
    } = &state.waiting_for
    else {
        return None;
    };
    if picks.len() != *current_slot
        || (announcement_repair.is_none() && (picks.is_empty() || announcer_election.is_some()))
    {
        return None;
    }
    let controller = controller.unwrap_or(*player);
    let ability = uncommitted_copy_ability(state, *copy_id, controller)?;
    let announcement = match announcement_repair {
        Some(receipt) => replay_copy_receipt(state, ability, receipt).ok()??,
        None => announcement(state, ability, picks.clone()).ok()??,
    };
    if announcement.progress.selected_slots != *picks {
        return None;
    }
    let answers = capture_departure_target_answers(
        state,
        ability,
        None,
        &ability.target_constraints,
        &announcement.slots,
        &announcement.progress,
    )?;
    Some(CopyDepartureCapture {
        id: *copy_id,
        controller,
        announcement,
        answers,
    })
}

/// CR 800.4g: re-elect only for choices still owed, then re-derive the offer
/// against the new nomination without discarding the proved answers.
fn refresh_checked_announcers(
    state: &GameState,
    ability: &mut ResolvedAbility,
    announcement: Option<Announcement>,
) -> Result<Option<Announcement>, EngineError> {
    let Some(mut announcement) = announcement else {
        return Ok(None);
    };
    let replacement = unambiguous_announcer_replacement(state, ability.controller);
    if reelect_checked_announcers(
        state,
        ability,
        None,
        &announcement.slots,
        announcement.checked_specs.as_deref(),
        &announcement.progress,
        replacement,
    )? {
        let specs = announcement
            .checked_specs
            .ok_or_else(|| invalid_walk("Copy target declarations were not checked"))?;
        let receipt = park_announcing_receipt(
            specs,
            announcement.progress.selected_slots,
            announcement.progress.repair,
        );
        let Some(replayed) = replay_copy_receipt(state, ability, &receipt)? else {
            return Ok(None);
        };
        announcement = replayed;
    }
    if has_departed_target_announcer(state, &announcement.slots, &announcement.progress) {
        return Err(invalid_walk("Could not rebind an owed copy announcer"));
    }
    Ok(Some(announcement))
}

pub(in crate::game) enum CopyDepartureStep {
    Advance(CopyWalk, CopyWalkStep),
    Abandon(CopyWalk),
}

/// CR 800.4a + CR 115.7d + CR 115.7e: replay retarget choices on the live
/// or staged copy. CR 800.4g: for a fresh cast, prove the remaining
/// announcement before publishing it or abandoning the cast.
pub(in crate::game) fn reconcile_copy_target_walk_after_departure(
    state: &mut GameState,
    capture: Option<&CopyDepartureCapture>,
) -> Result<Option<CopyDepartureStep>, EngineError> {
    let Some((walk, picks)) = walk_of(&state.waiting_for) else {
        return Ok(None);
    };
    if !is_alive(state, walk.player) {
        return Ok(None);
    }
    if walk.mode == CopyChoiceMode::Retarget {
        let picks = replay_decided_picks(state, &walk, &picks);
        let step = walk_step(state, &walk, picks)?;
        return Ok(step.map(|step| CopyDepartureStep::Advance(walk, step)));
    }
    let capture =
        capture.filter(|capture| capture.id == walk.copy_id && capture.controller == walk.player);
    let keyed = walk.announcement_repair.is_some() || capture.is_some();
    let original = if keyed {
        Some(
            uncommitted_copy_ability(state, walk.copy_id, walk.player).ok_or_else(|| {
                invalid_walk("Target receipt does not name a live, uncommitted copy")
            })?,
        )
    } else {
        copy_ability(state, walk.copy_id)?
    };
    let Some(original) = original else {
        return Ok(None);
    };
    if capture.is_some_and(|capture| {
        capture.announcement.progress.selected_slots != picks
            || !capture.answers.matches_prompt(
                original,
                None,
                &original.target_constraints,
                &capture.announcement.slots,
                &capture.announcement.progress,
            )
    }) {
        return Err(invalid_walk("Copy announcement changed during departure"));
    }
    let mut ability = original.clone();
    let recovered_step = if keyed {
        let recovered = if let Some(receipt) = walk.announcement_repair.as_deref() {
            replay_copy_receipt(state, original, receipt)
        } else if let Some(capture) = capture {
            rebuild_target_selection_progress(
                state,
                original,
                None,
                &original.target_constraints,
                &capture.announcement.progress,
                Some(&capture.answers),
            )
            .and_then(checked_announcement)
        } else {
            return Err(invalid_walk("Copy announcement changed during departure"));
        };
        recovered
            .and_then(|recovered| refresh_checked_announcers(state, &mut ability, recovered))
            .map(|announcement| announcing_step(state, &walk, &ability, announcement))
    } else {
        let picks = replay_decided_picks(state, &walk, &picks);
        reelect_dense_announcers(state, &mut ability, picks.len())
            .and_then(|_| dense_announcing_step(state, &walk, &ability, picks))
    };
    let step = match recovered_step {
        Ok(step) => step,
        Err(error) if no_copy_announcement(state, &ability, &error) => {
            return Ok(Some(CopyDepartureStep::Abandon(walk)));
        }
        Err(error) => return Err(error),
    };
    install_copy_ability(state, walk.copy_id, ability)?;
    Ok(Some(CopyDepartureStep::Advance(walk, step)))
}

fn install_copy_ability(
    state: &mut GameState,
    copy_id: ObjectId,
    ability: ResolvedAbility,
) -> Result<(), EngineError> {
    crate::game::stack::edit_stack_entry(state, copy_id, |entry| {
        entry.ability_mut().map(|slot| *slot = ability)
    })
    .flatten()
    .ok_or_else(|| invalid_walk("Copy is no longer on the stack"))
}

/// CR 800.4d + CR 707.10: unpublished spell copies owned by a player who
/// left are never created. Return whether the batch prompt was cleared so the
/// normal resolution drain can resume the remaining instructions.
pub(crate) fn reconcile_staged_spell_copy_batch_after_departure(
    state: &mut GameState,
    leaving: &std::collections::HashSet<PlayerId>,
) -> bool {
    let chooser = match state.waiting_for {
        WaitingFor::CopyRetarget {
            player, copy_id, ..
        } if staged_copy(state, copy_id).is_some() => Some(player),
        WaitingFor::MemberOrderChoice {
            player,
            purpose: crate::types::game_state::MemberOrderPurpose::SpellCopies,
            ..
        } => Some(player),
        _ => None,
    };
    let Some(frame) = state.active_repeat_for_mut() else {
        return false;
    };
    let Some(copies) = frame.staged_copies.as_mut() else {
        return false;
    };
    copies.retain(|copy| !leaving.contains(&copy.entry.controller));
    let Some(player) = chooser else {
        return false;
    };
    let chooser_left = leaving.contains(&player);
    // CR 800.4a + CR 608.2c: if the departing copier had stolen the
    // resolving spell, its restored controller orders and creates the
    // remaining copies.
    let restored_controller = if chooser_left {
        super::rebind_parked_ability_to_live_controller(state, |state| {
            Some(state.active_repeat_for_mut()?.ability.as_mut())
        })
    } else {
        None
    };
    // CR 800.4a + CR 614.1 + CR 707.10: departures can change which
    // replacement effects apply to a surviving copier's unpublished copies.
    if !chooser_left || restored_controller.is_some() {
        super::refresh_spell_copy_counts(state, restored_controller.is_some());
    }
    if !chooser_left {
        let prompt_survives = match state.waiting_for {
            WaitingFor::CopyRetarget { copy_id, .. } => staged_copy(state, copy_id).is_some(),
            WaitingFor::MemberOrderChoice { .. } => super::reopen_spell_copy_order_choice(state),
            _ => unreachable!("the active spell-copy prompt was matched above"),
        };
        if prompt_survives {
            return false;
        }
    }
    let next = if chooser_left {
        crate::game::players::next_player(state, player)
    } else {
        player
    };
    state.set_waiting_for(WaitingFor::Priority { player: next });
    state.priority_player = next;
    true
}

type CopyWalkAdvance = (Vec<RetargetPick>, Option<Box<KeyedAnnouncingTargetReceipt>>);

/// CR 707.10c / CR 601.2c: THE gate and advance for `ChooseTarget` — the
/// walk's decided picks after answering `pick` at the current position, or
/// `Err` when `pick` is not an answerable choice there. Retarget asks the
/// completion search (a keep only where keeping completes, a choice only where
/// it has a legal completion). Announce is the production casting advance
/// (`choose_target_for_ability`): a legal target, or a decline of an optional
/// slot, which also declines the rest of an "up to N" instance (CR 115.6).
pub(crate) fn advance_walk(
    state: &GameState,
    walk: &CopyWalk,
    picks: &[RetargetPick],
    pick: &RetargetPick,
) -> Result<CopyWalkAdvance, EngineError> {
    match walk.mode {
        CopyChoiceMode::Retarget => {
            let admitted = copy_retarget_search(state, walk.copy_id)
                .is_some_and(|search| search.admits(picks, pick));
            if !admitted {
                return Err(EngineError::InvalidAction(format!(
                    "{pick:?} is not an answerable pick for copy slot {}",
                    picks.len()
                )));
            }
            let mut next = picks.to_vec();
            next.push(pick.clone());
            Ok((next, None))
        }
        CopyChoiceMode::Announce => {
            let receipt = walk.announcement_repair.as_deref();
            let ability = if receipt.is_some() {
                uncommitted_copy_ability(state, walk.copy_id, walk.player)
            } else {
                copy_ability(state, walk.copy_id)?
            }
            .ok_or_else(|| invalid_walk("Copy is no longer announcing targets"))?;
            let announcement = if let Some(receipt) = receipt {
                replay_copy_receipt(state, ability, receipt)?
            } else {
                announcement(state, ability, picks.to_vec())?
            };
            let Some(Announcement {
                slots,
                progress,
                checked_specs,
            }) = announcement
            else {
                return Err(EngineError::InvalidAction(
                    "Copy announces no targets".to_string(),
                ));
            };
            if receipt.is_some() && progress.selected_slots.as_slice() != picks {
                return Err(invalid_walk(
                    "Copy target receipt does not match the active prefix",
                ));
            }
            if progress.current_slot >= slots.len() {
                return Err(EngineError::InvalidAction(
                    "Copy announcement has no undecided slot".to_string(),
                ));
            }
            match choose_target_for_ability(
                state,
                ability,
                &slots,
                &ability.target_constraints,
                &progress,
                pick.clone(),
            )? {
                TargetSelectionAdvance::InProgress(next) => {
                    let receipt = checked_specs
                        .filter(|_| next.repair.is_some())
                        .map(|specs| park_copy_answers(specs, &next));
                    Ok((next.selected_slots, receipt))
                }
                TargetSelectionAdvance::Complete(selected) => Ok((selected, None)),
            }
        }
    }
}

/// The walk's decided picks as the walk itself would publish them: the
/// casting walk auto-advances announcement slots it decides alone; a retarget
/// prefix is already in published form.
fn published_picks(
    state: &GameState,
    walk: &CopyWalk,
    picks: Vec<RetargetPick>,
) -> Result<Vec<RetargetPick>, EngineError> {
    match walk.mode {
        CopyChoiceMode::Retarget => Ok(picks),
        CopyChoiceMode::Announce => {
            let Some(ability) = copy_ability(state, walk.copy_id)? else {
                return Ok(picks);
            };
            Ok(announcement(state, ability, picks.clone())?
                .map_or(picks, |announcement| announcement.progress.selected_slots))
        }
    }
}

/// CR 707.10c: whether keeping every remaining position completes — the
/// reducer gate for `KeepAllCopyTargets`. Never for an announcement.
pub(crate) fn keep_rest_is_admissible(
    state: &GameState,
    walk: &CopyWalk,
    picks: &[RetargetPick],
) -> bool {
    walk.mode == CopyChoiceMode::Retarget
        && copy_retarget_search(state, walk.copy_id)
            .is_some_and(|search| search.can_keep_rest(picks))
}

/// Validate the walk's final picks and capture the pins to write back.
/// `Ok(None)` for a fresh spell copy that announces no ability (CR 707.12).
pub(crate) fn finalized_copy_targets(
    state: &GameState,
    walk: &CopyWalk,
    mut picks: Vec<RetargetPick>,
) -> Result<Option<RetargetCompletion>, EngineError> {
    match walk.mode {
        CopyChoiceMode::Retarget => {
            let search = copy_retarget_search(state, walk.copy_id).ok_or_else(|| {
                EngineError::InvalidAction("Copy has no retargetable position".to_string())
            })?;
            picks.resize(search.len(), None);
            search.validate(&picks).map(Some)
        }
        CopyChoiceMode::Announce => {
            let Some(ability) = copy_ability(state, walk.copy_id)? else {
                return Ok(None);
            };
            let mut ability = ability.clone();
            assign_selected_slots_in_chain(state, &mut ability, &picks)?;
            Ok(Some(RetargetCompletion::Ability(Box::new(ability))))
        }
    }
}

/// A pre-mode (legacy) `CopyRetarget` save: infer the walk mode from the
/// slot shape and rebuild the decided prefix. A fully filled walk is a
/// Retarget (a copy holds every target); a filled prefix with an unchosen
/// suffix is an Announce (a fresh copy announcing). A decided Retarget
/// position is rebuilt as an election of its recorded target (`Some`); the
/// shared changed verdict reads a same-live election as unchanged. An explicit
/// `mode` is never overwritten. Any other shape is structurally malformed.
pub(crate) fn legacy_walk_shape(
    target_slots: &[CopyTargetSlot],
    current_slot: usize,
    mode: Option<CopyChoiceMode>,
) -> Result<(CopyChoiceMode, Vec<RetargetPick>), String> {
    if current_slot > target_slots.len() {
        return Err(format!(
            "copy target walk cursor {current_slot} exceeds its {} slots",
            target_slots.len()
        ));
    }
    let prefix_filled = target_slots[..current_slot]
        .iter()
        .all(|slot| slot.current.is_some());
    let suffix_unchosen = target_slots[current_slot..]
        .iter()
        .all(|slot| slot.current.is_none());
    let all_filled = target_slots.iter().all(|slot| slot.current.is_some());
    let inferred = if all_filled {
        CopyChoiceMode::Retarget
    } else if prefix_filled && suffix_unchosen {
        CopyChoiceMode::Announce
    } else {
        return Err("copy target walk has an inconsistent slot shape".to_string());
    };
    let mode = mode.unwrap_or(inferred);
    if !prefix_filled {
        return Err("copy target walk has an unchosen decided slot".to_string());
    }
    let picks = target_slots[..current_slot]
        .iter()
        .map(|slot| slot.current.clone())
        .collect();
    Ok((mode, picks))
}

/// The walk fields of a `CopyRetarget` prompt, with its mode and picks. A
/// legacy prompt without them is read through `legacy_walk_shape`. `None` for
/// any other prompt or a malformed legacy shape.
pub(crate) fn walk_of(waiting_for: &WaitingFor) -> Option<(CopyWalk, Vec<RetargetPick>)> {
    let WaitingFor::CopyRetarget {
        player,
        controller,
        copy_id,
        target_slots,
        effect_kind,
        effect_source_id,
        current_slot,
        paradigm_remaining_offers,
        mode,
        picks,
        announcement_repair,
        ..
    } = waiting_for
    else {
        return None;
    };
    let (mode, picks) = match (mode, picks) {
        (Some(CopyChoiceMode::Announce), Some(picks))
            if announcement_repair.is_some() && picks.len() == *current_slot =>
        {
            (CopyChoiceMode::Announce, picks.clone())
        }
        _ if announcement_repair.is_some() => return None,
        (Some(mode), Some(picks)) => (*mode, picks.clone()),
        _ => legacy_walk_shape(target_slots, *current_slot, *mode).ok()?,
    };
    Some((
        CopyWalk {
            player: controller.unwrap_or(*player),
            copy_id: *copy_id,
            effect_kind: *effect_kind,
            effect_source_id: *effect_source_id,
            paradigm_remaining_offers: paradigm_remaining_offers.clone(),
            mode,
            announcement_repair: announcement_repair.clone(),
        },
        picks,
    ))
}

/// CR 707.10c: open the "may choose new targets" walk for a live or staged
/// copy. Returns whether the copied payload exposed any retargetable positions.
pub(crate) fn open_copy_retarget_walk(
    state: &mut GameState,
    player: PlayerId,
    copy_id: ObjectId,
    effect_kind: EffectKind,
    effect_source_id: ObjectId,
) -> bool {
    let walk = CopyWalk {
        player,
        copy_id,
        effect_kind,
        effect_source_id: Some(effect_source_id),
        paradigm_remaining_offers: None,
        mode: CopyChoiceMode::Retarget,
        announcement_repair: None,
    };
    // W1: the seed (keep everything) must be a confirmed validator result.
    let seed_confirmed =
        copy_retarget_search(state, copy_id).is_some_and(|search| search.confirm_seed().is_ok());
    if !seed_confirmed {
        return false;
    }
    match walk_step(state, &walk, Vec::new()) {
        Ok(Some(CopyWalkStep::Prompt(prompt))) => {
            state.set_waiting_for(*prompt);
            true
        }
        _ => false,
    }
}

/// CR 707.10c / CR 601.2c: rebuild a restored `CopyRetarget` walk before the
/// state is published. A pre-mode save's mode and decided prefix are inferred
/// (`legacy_walk_shape`); an explicit mode is kept. The decided picks are
/// replayed through the reducer's own gate and advance (`advance_walk`) and the walk
/// is truncated at the first pick the current board refuses, so the player is
/// re-asked from there (CR 115.7d: an unfinished choice is still the
/// player's). The prompt — the current slot's offered targets, its keep
/// permission, `can_keep_rest`, and the reset suffix — is then re-derived.
/// A fresh announcement with no legal announcement at all is not resumable:
/// restore fails closed rather than publish an unanswerable prompt.
pub(crate) fn restore_copy_target_walk(state: &mut GameState) -> Result<(), PersistedRestoreError> {
    let WaitingFor::CopyRetarget {
        player,
        controller,
        copy_id,
        target_slots,
        effect_kind,
        effect_source_id,
        current_slot,
        paradigm_remaining_offers,
        mode,
        picks,
        announcer_election: persisted_election,
        announcement_repair,
        ..
    } = &state.waiting_for
    else {
        return Ok(());
    };
    let legacy_unelected_prefix = persisted_election.is_none();
    let malformed = |reason: String| PersistedRestoreError::InvalidCopyTargetWalk(reason);
    if announcement_repair.is_some() && (*mode != Some(CopyChoiceMode::Announce) || picks.is_none())
    {
        return Err(malformed(
            "copy target receipt requires an explicit Announce walk and picks".into(),
        ));
    }
    let (mode, picks) = match (mode, picks) {
        (Some(mode), Some(picks)) => (*mode, picks.clone()),
        (mode, None) => legacy_walk_shape(target_slots, *current_slot, *mode).map_err(malformed)?,
        (None, Some(_)) => {
            return Err(malformed(
                "copy target walk records picks without a mode".to_string(),
            ))
        }
    };
    if picks.len() != *current_slot {
        return Err(malformed(format!(
            "copy target walk cursor {current_slot} does not match its {} decided picks",
            picks.len()
        )));
    }
    let walk = CopyWalk {
        player: controller.unwrap_or(*player),
        copy_id: *copy_id,
        effect_kind: *effect_kind,
        effect_source_id: *effect_source_id,
        paradigm_remaining_offers: paradigm_remaining_offers.clone(),
        mode,
        announcement_repair: None,
    };
    if let Some(receipt) = announcement_repair {
        let ability = uncommitted_copy_ability(state, walk.copy_id, walk.player)
            .ok_or_else(|| malformed("target receipt does not name an uncommitted copy".into()))?;
        let announcement = match replay_copy_receipt(state, ability, receipt) {
            Err(error) if no_copy_announcement(state, ability, &error) => {
                return Err(PersistedRestoreError::NonResumableCopyAnnouncement {
                    copy_id: walk.copy_id,
                });
            }
            result => result
                .map_err(|error| malformed(format!("{error:?}")))?
                .ok_or_else(|| malformed("copy target receipt has no live declarations".into()))?,
        };
        if has_departed_target_announcer(state, &announcement.slots, &announcement.progress) {
            return Err(malformed(
                "copy target receipt has an owed departed announcer".into(),
            ));
        }
        let CopyWalkStep::Prompt(prompt) =
            announcing_step(state, &walk, ability, Some(announcement))
        else {
            return Err(malformed(
                "copy target receipt has no undecided position".into(),
            ));
        };
        match prompt.as_ref() {
            // Compare the complete keyed proof, not the saved display slots.
            WaitingFor::CopyRetarget {
                picks: Some(live_picks),
                announcer_election,
                announcement_repair: Some(live_receipt),
                ..
            } if *live_picks == picks
                && announcer_election.is_some() == persisted_election.is_some()
                && live_receipt == receipt =>
            {
                state.set_waiting_for(*prompt);
                return Ok(());
            }
            _ => {
                return Err(malformed(
                    "copy target receipt does not match the live prompt".into(),
                ));
            }
        }
    }
    if copy_ability(state, walk.copy_id).is_err()
        && !(mode == CopyChoiceMode::Retarget && staged_copy(state, walk.copy_id).is_some())
    {
        return Err(malformed(format!(
            "copy target walk names {:?}, which is neither a live nor an active staged copy",
            walk.copy_id
        )));
    }
    // CR 601.2c + CR 115.1: an announcement that already has targets but an
    // "of an opponent's choice" group with no elected announcer (a save from
    // before the copy walk ran the election) cannot be resumed: the
    // election would have to precede the saved picks, and it is never
    // inferred from seat order. A saved election prompt with a prefix is the
    // CR 800.4g replacement of a departed announcer, and resumes.
    if mode == CopyChoiceMode::Announce
        && !picks.is_empty()
        && legacy_unelected_prefix
        && copy_ability(state, walk.copy_id)
            .map_err(|error| malformed(format!("{error:?}")))?
            .and_then(|ability| announcer_election(state, &walk, ability))
            .is_some()
    {
        return Err(PersistedRestoreError::UnelectedCopyAnnouncer {
            copy_id: walk.copy_id,
        });
    }
    let accepted = replay_decided_picks(state, &walk, &picks);
    match walk_step(state, &walk, accepted.clone()) {
        Ok(Some(CopyWalkStep::Prompt(prompt))) => {
            state.set_waiting_for(*prompt);
            Ok(())
        }
        // CR 601.2c: no legal announcement exists for a fresh copy.
        Err(_) if mode == CopyChoiceMode::Announce && accepted.is_empty() => {
            Err(PersistedRestoreError::NonResumableCopyAnnouncement {
                copy_id: walk.copy_id,
            })
        }
        Ok(Some(CopyWalkStep::Complete(_))) => Err(malformed(
            "copy target walk has no undecided position".to_string(),
        )),
        Ok(None) => Err(malformed(
            "copy target walk's copy has no retargetable position".to_string(),
        )),
        Err(error) => Err(malformed(format!(
            "copy target walk cannot resume: {error:?}"
        ))),
    }
}
