use std::cmp::Reverse;
use std::collections::HashSet;

use crate::types::*;

/// Apply the pool-side transition for a pick that adds
/// `picked_cards` to `pool` and returns each activated `AdditionalPick`
/// draft-effect card in `effect_card_instance_ids` from `pool` (in request
/// order). Validates every effect ID before mutating `pool` so failures leave
/// `pool` untouched.
pub(crate) fn apply_pool_pick_transition(
    pool: &mut Vec<DraftCardInstance>,
    picked_cards: Vec<DraftCardInstance>,
    effect_card_instance_ids: &[String],
) -> Result<Vec<DraftCardInstance>, DraftError> {
    let mut seen = HashSet::with_capacity(effect_card_instance_ids.len());
    for effect_id in effect_card_instance_ids {
        if !seen.insert(effect_id.as_str()) {
            return Err(DraftError::DraftEffectCardNotInPool {
                card_instance_id: effect_id.clone(),
            });
        }
        let is_valid = pool.iter().any(|card| {
            card.instance_id == *effect_id
                && card.draft_effect == Some(engine::types::card::DraftEffect::AdditionalPick)
        });
        if !is_valid {
            return Err(DraftError::DraftEffectCardNotInPool {
                card_instance_id: effect_id.clone(),
            });
        }
    }
    let mut returned = Vec::with_capacity(effect_card_instance_ids.len());
    for effect_id in effect_card_instance_ids {
        let index = pool
            .iter()
            .position(|card| card.instance_id == *effect_id)
            .expect("validated effect card must remain in pool");
        returned.push(pool.remove(index));
    }
    pool.extend(picked_cards);
    Ok(returned)
}

/// Apply a pick action: remove this seat's drafted cards from its current pack
/// and add them to its pool. After all seats have picked, trigger pack passing.
///
/// One action carries the seat's whole pick step, however many cards that is.
pub fn apply_pick(
    session: &mut DraftSession,
    seat: u8,
    card_instance_ids: Vec<String>,
) -> Result<Vec<DraftDelta>, DraftError> {
    session.validate_legacy_admission()?;
    apply_pick_inner(session, seat, card_instance_ids)
}

/// CR 905.1a + CR 905.2: Draft two cards from the current booster in exchange
/// for returning the face-up effect card to that booster.
pub fn apply_pick_with_draft_effect(
    session: &mut DraftSession,
    seat: u8,
    effect_card_instance_id: String,
    card_instance_ids: Vec<String>,
) -> Result<Vec<DraftDelta>, DraftError> {
    session.validate_legacy_admission()?;
    if card_instance_ids.len() != 2 {
        return Err(DraftError::InvalidDraftEffectSelection {
            expected_cards: 2,
            actual_cards: card_instance_ids.len(),
        });
    }

    apply_pick_with_effect_inner(session, seat, effect_card_instance_id, card_instance_ids)
}

/// CR 903.13b: how many cards one pick step takes from this seat's pack.
///
/// `DraftProcedure::cards_per_pick` is 1 for the four CR 905.1a kinds and 2 for
/// `CommanderDraft`, and 1 for `Winston`, which takes no pick step at all --
/// its turns are whole-pile decisions and never reach this function. Clamped to
/// what the pack still holds: CR 903.13b's
/// procedure "continues until all cards in that draft round have been drafted",
/// so an odd pack's final step takes the one card that remains. The clamp makes
/// that correct by construction rather than by special case.
///
/// **Single authority.** `apply_pick_inner` enforces this count and
/// `view::filter_for_player` publishes it as
/// `DraftPlayerView::required_pick_count`, so no display layer re-derives it.
///
/// This is a **pure clamp with no status term, and must not acquire one.**
/// Returns 0 when the seat has no pending pack — the refusal for a pick made
/// outside `DraftStatus::Drafting` is `apply_pick_inner`'s alone (its guard at
/// the top of that function), and a status term here would mint a second
/// authority for it.
pub fn required_pick_count(session: &DraftSession, seat: u8) -> usize {
    let pack_len = session.head_pack(seat).map_or(0, |pack| pack.0.len());
    usize::from(session.kind.procedure().cards_per_pick).min(pack_len)
}

fn apply_pick_inner(
    session: &mut DraftSession,
    seat: u8,
    card_instance_ids: Vec<String>,
) -> Result<Vec<DraftDelta>, DraftError> {
    if session.status != DraftStatus::Drafting {
        return Err(DraftError::InvalidTransition {
            from: session.status,
            action: "Pick".to_string(),
        });
    }

    let pod_size = session.seats.len() as u8;
    if seat >= pod_size {
        return Err(DraftError::SeatOutOfRange { seat, pod_size });
    }

    // Lazily reshape both bitmaps on first access — handles in-flight saves
    // written by pre-fix code that lacked these fields. `ensure_len` uses
    // Vec::resize semantics so any post-fix entries are preserved.
    session.seats_picked_this_round.ensure_len(pod_size, false);
    session.connected_seats.ensure_len(pod_size, true);

    // Reject duplicate picks from the same seat in one round. This is the
    // engine-side gate for Bug #1 (auto-pick by one seat forcing pack-pass).
    if session.seats_picked_this_round.get(seat) {
        return Err(DraftError::SeatAlreadyPickedThisRound { seat });
    }

    let pack_len = session.current_pack[seat as usize]
        .as_ref()
        .map_or(0, |pack| pack.0.len());
    if pack_len == 0 {
        return Err(DraftError::NoPendingPack { seat });
    }

    let expected = required_pick_count(session, seat);
    if card_instance_ids.len() != expected {
        return Err(DraftError::WrongPickCardCount {
            seat,
            expected,
            actual: card_instance_ids.len(),
        });
    }

    // Resolve every id to a pack index BEFORE removing anything. Mirrors
    // `apply_pick_with_effect_inner`'s `missing_card` pre-check: a pick that
    // fails validation must leave the session untouched, and a per-id remove
    // loop would push the first card to the pool before erroring on the second.
    let pack = session.current_pack[seat as usize]
        .as_ref()
        .expect("pack length was measured above");
    let mut indices: Vec<usize> = Vec::with_capacity(card_instance_ids.len());
    for card_instance_id in &card_instance_ids {
        let index = pack
            .0
            .iter()
            .position(|card| card.instance_id == *card_instance_id)
            .ok_or_else(|| DraftError::CardNotInPack {
                card_instance_id: card_instance_id.clone(),
            })?;
        // Two equal ids resolve to the same index, so presence and distinctness
        // fall out of one pass.
        if indices.contains(&index) {
            return Err(DraftError::DuplicatePickCardId {
                seat,
                card_instance_id: card_instance_id.clone(),
            });
        }
        indices.push(index);
    }

    let pack_instance_ids: Vec<String> =
        pack.0.iter().map(|card| card.instance_id.clone()).collect();
    let pack_number = session.current_pack_number;
    let pick_number = session.pick_number;

    let picked = {
        let pack = session.current_pack[seat as usize]
            .as_mut()
            .expect("pack was present during pick validation");
        // Remove by descending index so an earlier removal cannot shift a later
        // one, then restore the caller's id order.
        let mut removal_order: Vec<(usize, usize)> = indices.into_iter().enumerate().collect();
        removal_order.sort_unstable_by_key(|(_, index)| Reverse(*index));
        let mut picked: Vec<(usize, DraftCardInstance)> = removal_order
            .into_iter()
            .map(|(slot, index)| (slot, pack.0.remove(index)))
            .collect();
        picked.sort_unstable_by_key(|&(slot, _)| slot);
        picked.into_iter().map(|(_, card)| card).collect::<Vec<_>>()
    };

    session.pools[seat as usize].extend(picked);
    record_pick_log_entry(
        session,
        seat,
        pack_number,
        pick_number,
        pack_instance_ids,
        card_instance_ids.clone(),
    );

    finish_pick(session, seat, card_instance_ids)
}

fn apply_pick_with_effect_inner(
    session: &mut DraftSession,
    seat: u8,
    effect_card_instance_id: String,
    card_instance_ids: Vec<String>,
) -> Result<Vec<DraftDelta>, DraftError> {
    if session.status != DraftStatus::Drafting {
        return Err(DraftError::InvalidTransition {
            from: session.status,
            action: "PickWithDraftEffect".to_string(),
        });
    }

    let pod_size = session.seats.len() as u8;
    if seat >= pod_size {
        return Err(DraftError::SeatOutOfRange { seat, pod_size });
    }
    session.seats_picked_this_round.ensure_len(pod_size, false);
    session.connected_seats.ensure_len(pod_size, true);
    if session.seats_picked_this_round.get(seat) {
        return Err(DraftError::SeatAlreadyPickedThisRound { seat });
    }
    if card_instance_ids[0] == card_instance_ids[1] {
        return Err(DraftError::InvalidDraftEffectSelection {
            expected_cards: 2,
            actual_cards: 1,
        });
    }

    let has_effect = session.pools[seat as usize].iter().any(|card| {
        card.instance_id == effect_card_instance_id
            && matches!(
                card.draft_effect,
                Some(engine::types::card::DraftEffect::AdditionalPick)
            )
    });
    if !has_effect {
        return Err(DraftError::DraftEffectCardNotInPool {
            card_instance_id: effect_card_instance_id,
        });
    }

    let pack = session.current_pack[seat as usize]
        .as_ref()
        .ok_or(DraftError::NoPendingPack { seat })?;
    let missing_card = card_instance_ids
        .iter()
        .find(|card_id| !pack.0.iter().any(|card| card.instance_id == **card_id));
    if let Some(missing_card) = missing_card {
        return Err(DraftError::CardNotInPack {
            card_instance_id: missing_card.clone(),
        });
    }

    let pack_instance_ids: Vec<String> =
        pack.0.iter().map(|card| card.instance_id.clone()).collect();
    let pack_number = session.current_pack_number;
    let pick_number = session.pick_number;

    let picked_cards = {
        let pack = session.current_pack[seat as usize]
            .as_mut()
            .expect("pack was present during draft-effect validation");
        card_instance_ids
            .iter()
            .map(|card_id| {
                let index = pack
                    .0
                    .iter()
                    .position(|card| card.instance_id == *card_id)
                    .expect("validated draft-effect card must remain in the pack");
                pack.0.remove(index)
            })
            .collect::<Vec<_>>()
    };

    let returned = apply_pool_pick_transition(
        &mut session.pools[seat as usize],
        picked_cards,
        std::slice::from_ref(&effect_card_instance_id),
    )?;
    session.current_pack[seat as usize]
        .as_mut()
        .expect("pack was present while selecting the extra cards")
        .0
        .extend(returned);
    record_pick_log_entry(
        session,
        seat,
        pack_number,
        pick_number,
        pack_instance_ids,
        card_instance_ids.clone(),
    );

    finish_pick(session, seat, card_instance_ids)
}

fn record_removed_pick_log_card(session: &mut DraftSession, card: DraftCardInstance) {
    if session.removed_pick_log_cards.len() < MAX_DRAFT_LOG_CARDS
        && !session
            .removed_pick_log_cards
            .iter()
            .any(|existing| existing.instance_id == card.instance_id)
    {
        session.removed_pick_log_cards.push(card);
    }
}

fn record_pick_log_entry(
    session: &mut DraftSession,
    seat: u8,
    pack_number: u8,
    pick_number: u8,
    pack_instance_ids: Vec<String>,
    picked_instance_ids: Vec<String>,
) {
    let pod_size = session.seats.len();
    let seat_idx = usize::from(seat);
    if seat_idx >= pod_size {
        return;
    }
    if session.pick_log.len() < pod_size {
        session.pick_log.resize_with(pod_size, Vec::new);
    }
    let seat_log = &mut session.pick_log[seat_idx];
    seat_log.push(DraftPickLogEntry {
        pack_number,
        pick_number,
        pack_instance_ids,
        picked_instance_ids,
    });
    if seat_log.len() > DRAFT_PICK_LOG_CAPACITY_PER_SEAT {
        let excess = seat_log.len() - DRAFT_PICK_LOG_CAPACITY_PER_SEAT;
        seat_log.drain(..excess);
    }
}

fn finish_pick(
    session: &mut DraftSession,
    seat: u8,
    card_instance_ids: Vec<String>,
) -> Result<Vec<DraftDelta>, DraftError> {
    if session.config.flow == DraftFlow::FifoAsync {
        let mut deltas: Vec<_> = card_instance_ids
            .into_iter()
            .map(|card_instance_id| DraftDelta::CardPicked {
                seat,
                card_instance_id,
            })
            .collect();
        deltas.extend(crate::session::finish_fifo_round(
            session,
            session.fifo_ref()?.last_now_ms,
        )?);
        return Ok(deltas);
    }
    let pod_size = session.seats.len() as u8;
    session
        .current_pack_origins
        .resize(usize::from(pod_size), None);
    session.seats_picked_this_round.set(seat, true);

    let mut deltas: Vec<DraftDelta> = card_instance_ids
        .into_iter()
        .map(|card_instance_id| DraftDelta::CardPicked {
            seat,
            card_instance_id,
        })
        .collect();

    // Round complete when every seat that still owes a pick has picked.
    // A seat owes a pick iff its current_pack is Some and non-empty. Seats
    // with no remaining pack (e.g. last card of a pack just taken) are
    // excluded from the "must pick" set so the round can still advance.
    // Disconnected human seats are NOT excluded here — the host adapter's
    // `autoPickAllPending` picks on their behalf on timer expiry.
    let round_complete = (0..pod_size).all(|i| {
        let owes_pick = session.current_pack[i as usize]
            .as_ref()
            .is_some_and(|p| !p.0.is_empty());
        !owes_pick || session.seats_picked_this_round.get(i)
    });

    if round_complete {
        session.seats_picked_this_round.clear();

        // Check if current packs are empty (pack round complete)
        let packs_empty = session
            .current_pack
            .iter()
            .all(|p| p.as_ref().is_none_or(|pack| pack.0.is_empty()));

        if packs_empty {
            session.current_pack_number += 1;

            if session.current_pack_number >= session.config.pack_count {
                // All packs exhausted -- transition to Deckbuilding
                session.status = DraftStatus::Deckbuilding;
                deltas.push(DraftDelta::TransitionedTo {
                    status: DraftStatus::Deckbuilding,
                });
            } else {
                // Start new pack round
                session.pass_direction = PassDirection::for_pack(session.current_pack_number);
                session.pick_number = 0;
                session
                    .current_pack_origins
                    .resize(usize::from(pod_size), None);
                session.current_pack_origins.fill(None);

                for s in 0..pod_size as usize {
                    if !session.packs_by_seat[s].is_empty() {
                        session.current_pack[s] = Some(session.packs_by_seat[s].remove(0));
                        session.current_pack_origins[s] = Some(s as u8);
                    }
                }

                deltas.push(DraftDelta::PackExhausted {
                    new_pack_number: session.current_pack_number,
                });
            }
        } else {
            // Pass packs around
            session.pick_number += 1;
            deltas.push(DraftDelta::PackPassed);

            let mut new_packs: Vec<Option<DraftPack>> = vec![None; pod_size as usize];
            let mut new_origins: Vec<Option<u8>> = vec![None; pod_size as usize];
            for i in 0..pod_size {
                let dest = session.pass_direction.next_seat(i, pod_size);
                new_packs[dest as usize] = session.current_pack[i as usize].take();
                new_origins[dest as usize] = session
                    .current_pack_origins
                    .get_mut(i as usize)
                    .and_then(Option::take);
            }
            session.current_pack = new_packs;
            session.current_pack_origins = new_origins;
        }
    }

    Ok(deltas)
}

/// The refusal for one physical card named twice in one selection.
const DUPLICATE_PHYSICAL_ID: &str = "duplicate or overlapping physical id";

/// Exact requirements over the physical head for a selection that uses the
/// draft-effect cards `effects`. Eligibility is checked against each selected
/// pool instance, not against a global scan for any draft effect.
pub fn selection_requirements(
    session: &DraftSession,
    seat: u8,
    effects: &[String],
) -> Result<DraftSelectionRequirements, DraftError> {
    let head = session
        .head_pack(seat)
        .ok_or(DraftError::NoPendingPack { seat })?;
    for (index, id) in effects.iter().enumerate() {
        // Each draft-effect card is one physical card, so it can be listed once.
        if effects[..index].contains(id) {
            return Err(DraftError::InvalidSelection {
                role: DraftSelectionRole::Effect,
                reason: DUPLICATE_PHYSICAL_ID.into(),
            });
        }
        // CR 905.2 + CR 905.2c: each selected face-up draft card is an
        // AdditionalPick card in this seat's own pool, whatever the head holds.
        if !session.pools.get(usize::from(seat)).is_some_and(|pool| {
            pool.iter().any(|card| {
                card.instance_id == *id
                    && card.draft_effect == Some(engine::types::card::DraftEffect::AdditionalPick)
            })
        }) {
            return Err(DraftError::DraftEffectCardNotInPool {
                card_instance_id: id.clone(),
            });
        }
    }
    let picks = match effects {
        [] => required_pick_count(session, seat),
        [_, ..] => {
            // The step drafts the kind's pick step plus one additional card
            // for each draft-effect card, so the head must hold that many
            // before the cards return to the pack.
            let required = session
                .kind
                .procedure()
                .draft_effect_step_size(effects.len());
            if head.0.len() < required {
                return Err(DraftError::InvalidDraftEffectSelection {
                    expected_cards: required,
                    actual_cards: head.0.len(),
                });
            }
            required
        }
    };
    Ok(DraftSelectionRequirements {
        picks,
        burns: usize::from(session.config.selection_policy.burns_per_pick)
            .min(head.0.len() - picks),
    })
}

/// Deterministic, ordinary (never effect-spending) fallback for a current head.
pub fn legal_auto_selection(session: &DraftSession, seat: u8) -> Option<DraftAction> {
    if session.config.flow != DraftFlow::FifoAsync || session.status != DraftStatus::Drafting {
        return None;
    }
    let prompt_id = session
        .fifo
        .as_ref()?
        .seats
        .get(usize::from(seat))?
        .prompt
        .as_ref()?
        .id
        .clone();
    let requirements = selection_requirements(session, seat, &[]).ok()?;
    let pack = session.head_pack(seat)?;
    if requirements.picks == 0 {
        return None;
    }
    Some(DraftAction::Select {
        seat,
        prompt_id,
        picked_card_instance_ids: pack
            .0
            .iter()
            .take(requirements.picks)
            .map(|card| card.instance_id.clone())
            .collect(),
        burned_card_instance_ids: pack
            .0
            .iter()
            .skip(requirements.picks)
            .take(requirements.burns)
            .map(|card| card.instance_id.clone())
            .collect(),
        effect_card_instance_ids: Vec::new(),
    })
}

pub(crate) enum SelectionTiming {
    Human,
    Expiry {
        pack_id: DraftPackId,
        deadline_ms: u64,
    },
}

/// Whether `seat`'s prompt admits an ordinary selection when core observes
/// `observed_now_ms`: its clock is absent, or running with its deadline still
/// ahead. A selection at or past the deadline is refused as expired, which
/// core's expiry takes instead, and one on a frozen clock as stale. The one
/// rule `select_fifo` and every reader that asks whether a prompt is open now
/// share.
pub fn prompt_admits_selection(
    session: &DraftSession,
    seat: u8,
    observed_now_ms: u64,
) -> Result<(), DraftError> {
    let prompt = session
        .fifo_ref()?
        .seats
        .get(usize::from(seat))
        .and_then(|seat_state| seat_state.prompt.as_ref())
        .ok_or(DraftError::StalePrompt)?;
    match prompt.clock.as_ref().map(|clock| clock.state) {
        None => Ok(()),
        Some(DraftClockState::Running { deadline_ms }) if observed_now_ms < deadline_ms => Ok(()),
        Some(DraftClockState::Running { .. }) => Err(DraftError::ExpiredPrompt),
        Some(DraftClockState::Frozen { .. }) => Err(DraftError::StalePrompt),
    }
}

/// [`legal_auto_selection`] for a head whose prompt admits a selection when
/// core observes `observed_now_ms` ([`prompt_admits_selection`]), and `None`
/// for one it does not. Expiry takes [`legal_auto_selection`] directly: it acts
/// on a head past its deadline, which this refuses.
pub fn legal_auto_selection_at(
    session: &DraftSession,
    seat: u8,
    observed_now_ms: u64,
) -> Option<DraftAction> {
    prompt_admits_selection(session, seat, observed_now_ms).ok()?;
    legal_auto_selection(session, seat)
}

/// Runs only inside apply_at's staged transaction. Expiry carries its captured
/// deadline/head authority through the same validation and card-movement path.
#[allow(clippy::too_many_arguments)]
pub(crate) fn select_fifo(
    session: &mut DraftSession,
    seat: u8,
    prompt_id: DraftPromptId,
    picked: Vec<String>,
    burned: Vec<String>,
    effects: Vec<String>,
    timing: SelectionTiming,
) -> Result<Vec<DraftDelta>, DraftError> {
    if session.status != DraftStatus::Drafting {
        return Err(DraftError::InvalidTransition {
            from: session.status,
            action: "Select".into(),
        });
    }
    if usize::from(seat) >= session.seats.len() {
        return Err(DraftError::SeatOutOfRange {
            seat,
            pod_size: session.config.pod_size,
        });
    }
    let fifo = session.fifo_ref()?;
    let state = &fifo.seats[usize::from(seat)];
    let head = session
        .head_metadata(seat)
        .ok_or(DraftError::NoPendingPack { seat })?;
    let prompt = state.prompt.as_ref().ok_or(DraftError::StalePrompt)?;
    if prompt.id != prompt_id
        || prompt.pack_id != head.pack_id
        || prompt_id.seat != seat
        || prompt_id.session_id != fifo.session_id
    {
        return Err(DraftError::StalePrompt);
    }
    match timing {
        SelectionTiming::Human => prompt_admits_selection(session, seat, fifo.last_now_ms)?,
        SelectionTiming::Expiry {
            pack_id,
            deadline_ms,
        } => {
            let deadline = match prompt.clock.as_ref().map(|clock| clock.state) {
                Some(DraftClockState::Running { deadline_ms }) => Some(deadline_ms),
                Some(DraftClockState::Frozen { .. }) => return Err(DraftError::StalePrompt),
                None => None,
            };
            if pack_id != head.pack_id
                || deadline != Some(deadline_ms)
                || fifo.last_now_ms < deadline_ms
            {
                return Err(DraftError::StalePrompt);
            }
        }
    }
    let requirements = selection_requirements(session, seat, &effects)?;
    let mut selected = std::collections::HashSet::new();
    for (role, ids, expected) in [
        (DraftSelectionRole::Pick, &picked, requirements.picks),
        (DraftSelectionRole::Burn, &burned, requirements.burns),
    ] {
        if ids.len() != expected {
            return Err(DraftError::InvalidSelectionCount {
                role,
                expected,
                actual: ids.len(),
            });
        }
        for id in ids {
            if !selected.insert(id.as_str()) {
                return Err(DraftError::InvalidSelection {
                    role,
                    reason: DUPLICATE_PHYSICAL_ID.into(),
                });
            }
            if effects.contains(id) || !head.pack.0.iter().any(|card| &card.instance_id == id) {
                return Err(DraftError::CardNotInPack {
                    card_instance_id: id.clone(),
                });
            }
        }
    }
    let pack_id = head.pack_id;
    let pack_number = session
        .fifo_ref()?
        .packs
        .get(&pack_id)
        .map_or(session.current_pack_number, |provenance| provenance.round);
    let pick_number =
        u8::try_from(session.fifo_ref()?.seats[usize::from(seat)].round_completed_steps)
            .unwrap_or(u8::MAX);
    let pack_instance_ids: Vec<String> = head
        .pack
        .0
        .iter()
        .map(|card| card.instance_id.clone())
        .collect();
    let mut head = session.fifo_mut()?.seats[usize::from(seat)]
        .queue
        .pop_front()
        .expect("validated head");
    let mut selected_cards = Vec::with_capacity(picked.len());
    for id in &picked {
        let index = head
            .pack
            .0
            .iter()
            .position(|card| &card.instance_id == id)
            .expect("validated pick");
        selected_cards.push(head.pack.0.remove(index));
    }
    for id in &burned {
        let index = head
            .pack
            .0
            .iter()
            .position(|card| &card.instance_id == id)
            .expect("validated burn");
        let burned_card = head.pack.0.remove(index);
        record_removed_pick_log_card(session, burned_card);
        session.fifo_mut()?.removed.push(RemovedDraftCard {
            card_instance_id: id.clone(),
            pack_id,
            reason: DraftRemovalReason::Burn,
        });
    }
    for id in picked.iter().chain(&burned) {
        session.fifo_mut()?.returned_effects.remove(id);
    }
    // After the picks and burns leave the head, each draft-effect card leaves
    // the pool and joins the end of the remainder, in the action's order.
    let returned = apply_pool_pick_transition(
        &mut session.pools[usize::from(seat)],
        selected_cards,
        &effects,
    )?;
    for card in returned {
        let id = card.instance_id.clone();
        head.pack.0.push(card);
        session.fifo_mut()?.returned_effects.insert(id, pack_id);
    }
    record_pick_log_entry(
        session,
        seat,
        pack_number,
        pick_number,
        pack_instance_ids,
        picked.clone(),
    );
    let selecting = &mut session.fifo_mut()?.seats[usize::from(seat)];
    selecting.completed_steps = crate::clock::increment(selecting.completed_steps)?;
    selecting.round_completed_steps = crate::clock::increment(selecting.round_completed_steps)?;
    selecting.prompt = None;
    let discarded =
        if head.pack.0.len() <= usize::from(session.config.selection_policy.discard_threshold) {
            let mut ids = Vec::new();
            for card in head.pack.0.drain(..) {
                let card_id = card.instance_id.clone();
                let fifo = session.fifo_mut()?;
                fifo.returned_effects.remove(&card_id);
                fifo.removed.push(RemovedDraftCard {
                    card_instance_id: card_id.clone(),
                    pack_id,
                    reason: DraftRemovalReason::Threshold,
                });
                record_removed_pick_log_card(session, card);
                ids.push(card_id);
            }
            ids
        } else {
            Vec::new()
        };
    // CR 905.1a / CR 903.13b: the remaining cards pass to the next seat in this round's direction.
    let pack_passed = if head.pack.0.is_empty() {
        None
    } else {
        let recipient = session
            .pass_direction
            .next_seat(seat, session.config.pod_size);
        session.fifo_mut()?.seats[usize::from(recipient)]
            .queue
            .push_back(head);
        Some(DraftDelta::PackPassed)
    };
    let accepted = DraftDelta::SelectionAccepted {
        prompt_id,
        seat,
        picked_card_instance_ids: picked.clone(),
        burned_card_instance_ids: burned,
        returned_card_instance_ids: effects,
        discarded_card_instance_ids: discarded,
    };
    let mut deltas = finish_pick(session, seat, picked)?;
    deltas.extend(pack_passed);
    deltas.push(accepted);
    Ok(deltas)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack_source::FixturePackSource;
    use crate::session;

    use engine::types::player::PlayerId;

    fn test_session(pod_size: u8) -> (DraftSession, FixturePackSource) {
        let config = DraftConfig {
            flow: crate::types::DraftFlow::LegacyBarrier,
            selection_policy: crate::types::DraftSelectionPolicy::default(),
            clock_policy: crate::types::DraftClockPolicy::default(),
            source: DraftSource::single_set("TST".to_string()),
            set_code: "TST".to_string(),
            kind: DraftKind::Premier,
            pod_size,
            cards_per_pack: 14,
            pack_count: 3,
            min_deck_size: 40,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 42,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::default(),
        };
        let seats: Vec<DraftSeat> = (0..pod_size)
            .map(|i| DraftSeat::Human {
                player_id: PlayerId(i),
                display_name: format!("Player {i}"),
            })
            .collect();
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 14,
        };
        let s = DraftSession::new(config, seats, "TEST-001".to_string());
        (s, source)
    }

    fn start_draft(session: &mut DraftSession, source: &FixturePackSource) {
        session::apply(session, DraftAction::StartDraft, Some(source)).unwrap();
    }

    /// Pick this seat's whole pick step from the front of its current pack.
    ///
    /// Reads `cards_per_pick` so the helper stays kind-agnostic: one card for
    /// the four CR 905.1a kinds, two for CommanderDraft (CR 903.13b), and one
    /// for `Winston`, which takes no pick step at all. Clamped
    /// to whatever the pack still holds.
    fn pick_first(session: &mut DraftSession, seat: u8) -> Vec<DraftDelta> {
        let card_instance_ids: Vec<String> = {
            let pack = &session.current_pack[seat as usize].as_ref().unwrap().0;
            let count = usize::from(session.kind.procedure().cards_per_pick).min(pack.len());
            pack[..count]
                .iter()
                .map(|card| card.instance_id.clone())
                .collect()
        };
        session::apply(
            session,
            DraftAction::Pick {
                seat,
                card_instance_ids,
            },
            None,
        )
        .unwrap()
    }

    /// Have all seats pick their first card (one full round).
    fn pick_round(session: &mut DraftSession, pod_size: u8) -> Vec<DraftDelta> {
        let mut all_deltas = Vec::new();
        for seat in 0..pod_size {
            all_deltas.extend(pick_first(session, seat));
        }
        all_deltas
    }

    fn assert_pack_conservation(session: &DraftSession, expected_total: usize) {
        let mut total = 0;
        for pack in session.current_pack.iter().flatten() {
            total += pack.0.len();
        }
        for seat_packs in &session.packs_by_seat {
            for pack in seat_packs {
                total += pack.0.len();
            }
        }
        for pool in &session.pools {
            total += pool.len();
        }
        assert_eq!(total, expected_total, "pack conservation violated");
    }

    #[test]
    fn pick_removes_card_from_pack_and_adds_to_pool() {
        let (mut session, source) = test_session(8);
        start_draft(&mut session, &source);

        let card_id = session.current_pack[0].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        let deltas = session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![card_id.clone()],
            },
            None,
        )
        .unwrap();

        assert_eq!(session.current_pack[0].as_ref().unwrap().0.len(), 13);
        assert_eq!(session.pools[0].len(), 1);
        assert_eq!(session.pools[0][0].instance_id, card_id);
        assert!(deltas.contains(&DraftDelta::CardPicked {
            seat: 0,
            card_instance_id: card_id,
        }));
    }

    #[test]
    fn pick_invalid_card_returns_error() {
        let (mut session, source) = test_session(8);
        start_draft(&mut session, &source);

        let result = session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec!["nonexistent".to_string()],
            },
            None,
        );
        assert!(matches!(result, Err(DraftError::CardNotInPack { .. })));
    }

    #[test]
    fn draft_effect_pick_returns_effect_card_to_pack() {
        let (mut session, source) = test_session(2);
        start_draft(&mut session, &source);

        let effect_card = DraftCardInstance {
            instance_id: "cogwork-1".to_string(),
            name: "Cogwork Librarian".to_string(),
            set_code: "CNS".to_string(),
            collector_number: "58".to_string(),
            printing: None,
            rarity: "common".to_string(),
            colors: Vec::new(),
            cmc: 4,
            type_line: "Artifact Creature — Construct".to_string(),
            land_kind: None,
            draft_effect: Some(engine::types::card::DraftEffect::AdditionalPick),
        };
        session.pools[0].push(effect_card.clone());
        let first_card_id = session.current_pack[0].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        let second_card_id = session.current_pack[0].as_ref().unwrap().0[1]
            .instance_id
            .clone();
        let pack_len = session.current_pack[0].as_ref().unwrap().0.len();

        let deltas = session::apply(
            &mut session,
            DraftAction::PickWithDraftEffect {
                seat: 0,
                effect_card_instance_id: effect_card.instance_id.clone(),
                card_instance_ids: vec![first_card_id.clone(), second_card_id.clone()],
            },
            None,
        )
        .unwrap();

        let pack = session.current_pack[0].as_ref().unwrap();
        assert_eq!(pack.0.len(), pack_len - 1);
        assert!(pack
            .0
            .iter()
            .any(|card| card.instance_id == effect_card.instance_id));
        assert!(!session.pools[0]
            .iter()
            .any(|card| card.instance_id == effect_card.instance_id));
        assert!(session.pools[0]
            .iter()
            .any(|card| card.instance_id == first_card_id));
        assert!(session.pools[0]
            .iter()
            .any(|card| card.instance_id == second_card_id));
        assert!(deltas.contains(&DraftDelta::CardPicked {
            seat: 0,
            card_instance_id: first_card_id,
        }));
        assert!(deltas.contains(&DraftDelta::CardPicked {
            seat: 0,
            card_instance_id: second_card_id,
        }));
        assert!(!deltas.contains(&DraftDelta::PackPassed));
    }

    #[test]
    fn pick_no_pending_pack_returns_error() {
        let (mut session, source) = test_session(8);
        start_draft(&mut session, &source);

        // Manually clear the pack
        session.current_pack[0] = None;
        let result = session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec!["any".to_string()],
            },
            None,
        );
        assert!(matches!(result, Err(DraftError::NoPendingPack { seat: 0 })));
    }

    #[test]
    fn pick_on_non_drafting_returns_error() {
        let (mut session, _) = test_session(8);
        // Session is still in Lobby
        let result = session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec!["any".to_string()],
            },
            None,
        );
        assert!(matches!(
            result,
            Err(DraftError::InvalidTransition {
                from: DraftStatus::Lobby,
                ..
            })
        ));
    }

    #[test]
    fn packs_pass_left_for_pack_0() {
        let (mut session, source) = test_session(8);
        start_draft(&mut session, &source);

        // Record seat 0's pack card IDs before picks
        let seat0_pack_ids: Vec<String> = session.current_pack[0]
            .as_ref()
            .unwrap()
            .0
            .iter()
            .map(|c| c.instance_id.clone())
            .collect();

        // All 8 seats pick their first card
        let deltas = pick_round(&mut session, 8);
        assert!(deltas.contains(&DraftDelta::PackPassed));

        // Pack 0 passes LEFT: seat 0's remaining 13 cards should now be at seat 1
        let seat1_pack = session.current_pack[1].as_ref().unwrap();
        assert_eq!(seat1_pack.0.len(), 13);
        // The remaining cards from seat 0's original pack (minus the first) should be at seat 1
        for card in &seat1_pack.0 {
            assert!(seat0_pack_ids.contains(&card.instance_id));
        }
    }

    #[test]
    fn packs_pass_right_for_pack_1() {
        let (mut session, source) = test_session(8);
        start_draft(&mut session, &source);

        // Complete all 14 rounds of pack 0
        for _ in 0..14 {
            pick_round(&mut session, 8);
        }

        assert_eq!(session.current_pack_number, 1);
        assert_eq!(session.pass_direction, PassDirection::Right);

        // Record seat 0's pack 1 card IDs
        let seat0_pack_ids: Vec<String> = session.current_pack[0]
            .as_ref()
            .unwrap()
            .0
            .iter()
            .map(|c| c.instance_id.clone())
            .collect();

        // One round of picks
        pick_round(&mut session, 8);

        // Pack 1 passes RIGHT: seat 0's remaining goes to seat 7
        let seat7_pack = session.current_pack[7].as_ref().unwrap();
        assert_eq!(seat7_pack.0.len(), 13);
        for card in &seat7_pack.0 {
            assert!(seat0_pack_ids.contains(&card.instance_id));
        }
    }

    #[test]
    fn packs_pass_left_for_pack_2() {
        let (mut session, source) = test_session(8);
        start_draft(&mut session, &source);

        // Complete pack 0 (14 rounds) + pack 1 (14 rounds) = 28 rounds
        for _ in 0..28 {
            pick_round(&mut session, 8);
        }

        assert_eq!(session.current_pack_number, 2);
        assert_eq!(session.pass_direction, PassDirection::Left);
    }

    #[test]
    fn full_draft_transitions_to_deckbuilding() {
        let (mut session, source) = test_session(8);
        start_draft(&mut session, &source);

        let total_cards = 8 * 3 * 14; // 336 total
        assert_pack_conservation(&session, total_cards);

        // 3 packs * 14 picks per pack = 42 rounds
        for round in 0..42 {
            pick_round(&mut session, 8);
            assert_pack_conservation(&session, total_cards);

            if round < 41 {
                // Not done yet
                assert_ne!(
                    session.status,
                    DraftStatus::Deckbuilding,
                    "unexpected deckbuilding at round {round}"
                );
            }
        }

        assert_eq!(session.status, DraftStatus::Deckbuilding);

        // Each seat's pool should have 42 cards
        for (i, pool) in session.pools.iter().enumerate() {
            assert_eq!(pool.len(), 42, "seat {i} pool should have 42 cards");
        }

        // No cards remaining in packs
        for pack_opt in &session.current_pack {
            assert!(
                pack_opt.is_none() || pack_opt.as_ref().unwrap().0.is_empty(),
                "current packs should be empty"
            );
        }
        for seat_packs in &session.packs_by_seat {
            assert!(seat_packs.is_empty(), "packs_by_seat should be empty");
        }
    }

    #[test]
    fn pack_conservation_after_every_pick() {
        let (mut session, source) = test_session(4);
        start_draft(&mut session, &source);

        let total_cards = 4 * 3 * 14; // 168

        // Do every single pick individually, checking conservation after each
        let mut picks_done = 0;
        while session.status == DraftStatus::Drafting {
            for seat in 0..4u8 {
                if session.current_pack[seat as usize].is_some()
                    && !session.current_pack[seat as usize]
                        .as_ref()
                        .unwrap()
                        .0
                        .is_empty()
                {
                    pick_first(&mut session, seat);
                    picks_done += 1;
                    assert_pack_conservation(&session, total_cards);
                }
            }
        }

        assert_eq!(picks_done, 4 * 3 * 14); // 168 picks total
        assert_eq!(session.status, DraftStatus::Deckbuilding);
    }

    // ── Regression coverage for the per-seat round-tracking fix ───────────

    /// The engine must reject a second pick from a seat that has already
    /// picked this round (Bug #1's per-seat gate).
    #[test]
    fn pick_twice_from_same_seat_returns_error() {
        let (mut session, source) = test_session(2);
        start_draft(&mut session, &source);

        let card_id = session.current_pack[0].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![card_id],
            },
            None,
        )
        .unwrap();

        let next_card_id = session.current_pack[0].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        let result = session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![next_card_id],
            },
            None,
        );

        assert!(matches!(
            result,
            Err(DraftError::SeatAlreadyPickedThisRound { seat: 0 })
        ));
    }

    /// Direct regression for the reported user bug: a single seat clicking
    /// auto-pick repeatedly used to drive `picks_this_round` >= pod_size and
    /// force pack-passing despite the other seat never picking. After the
    /// fix, the second host pick errors and seat 1's pack is untouched.
    #[test]
    fn single_seat_cannot_force_pack_pass() {
        let (mut session, source) = test_session(2);
        start_draft(&mut session, &source);

        let seat1_pack_len_before = session.current_pack[1].as_ref().unwrap().0.len();

        // Seat 0 picks once — fine.
        let card_id = session.current_pack[0].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![card_id],
            },
            None,
        )
        .unwrap();

        // Seat 0 picks again — engine rejects, pack unchanged.
        let attempt2 = session.current_pack[0].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        let result = session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![attempt2],
            },
            None,
        );
        assert!(matches!(
            result,
            Err(DraftError::SeatAlreadyPickedThisRound { seat: 0 })
        ));

        // Seat 1's pack is untouched, no pack pass occurred, pack number unchanged.
        assert_eq!(
            session.current_pack[1].as_ref().unwrap().0.len(),
            seat1_pack_len_before
        );
        assert_eq!(session.current_pack_number, 0);
        assert!(session.seats_picked_this_round.get(0));
        assert!(!session.seats_picked_this_round.get(1));
    }

    /// Round completes only after every seat with a non-empty current_pack
    /// has picked. With pod_size=4 and only 3 seats having picked, the round
    /// does not advance.
    #[test]
    fn round_completes_only_when_all_seats_with_packs_pick() {
        let (mut session, source) = test_session(4);
        start_draft(&mut session, &source);

        for seat in 0..3u8 {
            pick_first(&mut session, seat);
        }
        // Not yet complete — seat 3 still owes a pick.
        assert!(session.seats_picked_this_round.get(0));
        assert!(!session.seats_picked_this_round.get(3));
        assert_eq!(session.pick_number, 0);

        pick_first(&mut session, 3);
        // Round advanced — all flags cleared, pick_number bumped.
        for i in 0..4u8 {
            assert!(!session.seats_picked_this_round.get(i));
        }
        assert_eq!(session.pick_number, 1);
    }

    /// A bot seat that picks must satisfy the round-complete predicate just
    /// like a human. Bots don't get special-cased.
    #[test]
    fn bot_seat_satisfies_round_complete_predicate() {
        let (mut session, source) = test_session(2);
        session.seats[1] = DraftSeat::Bot {
            name: "TestBot".to_string(),
        };
        start_draft(&mut session, &source);

        pick_first(&mut session, 0);
        assert_eq!(session.pick_number, 0); // round not done — bot hasn't picked

        pick_first(&mut session, 1);
        assert_eq!(session.pick_number, 1); // round advanced
    }

    /// In-flight host saves written by pre-fix code carried a `picks_this_round`
    /// counter but no `seats_picked_this_round` bitmap. On upgrade the lazy
    /// `ensure_len(false)` initialises the bitmap as "nobody has picked yet" —
    /// the old counter's identity is unrecoverable, so we conservatively let
    /// every seat pick. Worst case is one duplicate card per affected seat;
    /// the round-complete predicate self-heals on the next round.
    #[test]
    fn mid_round_resume_treats_all_seats_as_not_yet_picked() {
        // Build an old-shape session JSON: has `picks_this_round` but no new fields.
        let (template, source) = test_session(2);
        let mut session = template.clone();
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();
        // Reset to simulate the deserialized-from-old-shape state.
        session.seats_picked_this_round = SeatFlags::default(); // empty Vec<bool>
        session.connected_seats = SeatFlags::default();

        let card_id = session.current_pack[1].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        let result = session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 1,
                card_instance_ids: vec![card_id],
            },
            None,
        );

        assert!(result.is_ok());
        assert!(session.seats_picked_this_round.get(1));
        assert!(!session.seats_picked_this_round.get(0));
    }

    /// A CommanderDraft pod at the kind's own defaults, with a caller-chosen
    /// pack size so the odd-leftover case is expressible.
    fn commander_session(cards_per_pack: u8) -> (DraftSession, FixturePackSource) {
        let procedure = DraftKind::CommanderDraft.procedure();
        let pod_size = procedure.pod_size;
        let config = DraftConfig {
            flow: crate::types::DraftFlow::LegacyBarrier,
            selection_policy: crate::types::DraftSelectionPolicy::default(),
            clock_policy: crate::types::DraftClockPolicy::default(),
            source: DraftSource::single_set("TST"),
            set_code: "TST".to_string(),
            kind: DraftKind::CommanderDraft,
            pod_size,
            cards_per_pack,
            pack_count: procedure.packs_per_player,
            min_deck_size: procedure.min_deck_size,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 42,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::default(),
        };
        let seats: Vec<DraftSeat> = (0..pod_size)
            .map(|i| DraftSeat::Human {
                player_id: PlayerId(i),
                display_name: format!("Player {i}"),
            })
            .collect();
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack,
        };
        let session = DraftSession::new(config, seats, "TEST-CMD".to_string());
        (session, source)
    }

    /// Submit a pick of the first `n` cards in this seat's pack, without
    /// consulting `cards_per_pick` — these tests are about what the reducer
    /// does with a count, so the count must be the test's to choose.
    fn pick_n(
        session: &mut DraftSession,
        seat: u8,
        n: usize,
    ) -> Result<Vec<DraftDelta>, DraftError> {
        let card_instance_ids: Vec<String> =
            session.current_pack[seat as usize].as_ref().unwrap().0[..n]
                .iter()
                .map(|card| card.instance_id.clone())
                .collect();
        session::apply(
            session,
            DraftAction::Pick {
                seat,
                card_instance_ids,
            },
            None,
        )
    }

    /// CR 903.13b: one Commander Draft pick step takes two cards, and the round
    /// advances exactly once for it.
    #[test]
    fn two_card_pick_advances_round_once() {
        let (mut session, source) = commander_session(14);
        start_draft(&mut session, &source);

        let before = session.current_pack[0].as_ref().unwrap().0.len();
        let deltas = pick_n(&mut session, 0, 2).unwrap();
        let after = session.current_pack[0].as_ref().unwrap().0.len();

        // Positive reach-guard: the pick really happened, so the negative
        // assertions below cannot pass by way of an early error return.
        assert_eq!(before - after, 2, "one step removes two cards");
        assert_eq!(session.pools[0].len(), 2);
        assert_eq!(
            deltas
                .iter()
                .filter(|delta| matches!(delta, DraftDelta::CardPicked { .. }))
                .count(),
            2,
            "one delta per card"
        );

        // Multi-authority: seats 1-3 still owe picks, so the pack must not pass.
        assert!(
            !deltas
                .iter()
                .any(|delta| matches!(delta, DraftDelta::PackPassed)),
            "the pack cannot pass while three seats still owe a pick"
        );

        // The seat is done for the round only after the whole pair, not after
        // the first card.
        assert!(matches!(
            pick_n(&mut session, 0, 2),
            Err(DraftError::SeatAlreadyPickedThisRound { seat: 0 })
        ));
    }

    /// The count is read from the procedure, not hardcoded to two: the same
    /// code path must reject a two-card pick from a Premier seat.
    ///
    /// This is the assertion that distinguishes "reads `cards_per_pick`" from
    /// "Commander Draft takes two cards".
    #[test]
    fn premier_seat_cannot_pick_two_cards() {
        let (mut session, source) = test_session(4);
        start_draft(&mut session, &source);

        let result = pick_n(&mut session, 0, 2);

        assert!(
            matches!(
                result,
                Err(DraftError::WrongPickCardCount {
                    seat: 0,
                    expected: 1,
                    actual: 2
                })
            ),
            "got {result:?}"
        );
        // Nothing moved.
        assert_eq!(session.current_pack[0].as_ref().unwrap().0.len(), 14);
        assert!(session.pools[0].is_empty());
    }

    /// CR 903.13b with an odd pack: the final step of the pack takes the one
    /// card that remains, because the count is
    /// `min(cards_per_pick, remaining_pack_len)`.
    #[test]
    fn odd_pack_final_pick_takes_single_card() {
        // 13 = 6 pairs + 1 leftover.
        let (mut session, source) = commander_session(13);
        start_draft(&mut session, &source);

        // Six two-card steps for every seat, leaving one card in each pack.
        for _ in 0..6 {
            for seat in 0..4 {
                pick_n(&mut session, seat, 2).unwrap();
            }
        }
        assert_eq!(
            session.current_pack[0].as_ref().unwrap().0.len(),
            1,
            "reach-guard: the odd leftover is what the next pick faces"
        );

        // Asking for two now is wrong — the pack holds one. Built explicitly
        // rather than through `pick_n`, which cannot slice two ids out of a
        // one-card pack; the second id is deliberately absent from the pack,
        // which also pins that the count guard runs BEFORE presence resolution.
        let leftover_id = session.current_pack[0].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        let overreach = session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![leftover_id, "nonexistent".to_string()],
            },
            None,
        );
        assert!(
            matches!(
                overreach,
                Err(DraftError::WrongPickCardCount {
                    seat: 0,
                    expected: 1,
                    actual: 2
                })
            ),
            "got {overreach:?}"
        );

        // Taking the single leftover succeeds.
        let deltas = pick_n(&mut session, 0, 1).unwrap();
        assert_eq!(
            deltas
                .iter()
                .filter(|delta| matches!(delta, DraftDelta::CardPicked { .. }))
                .count(),
            1
        );
        assert_eq!(session.pools[0].len(), 13);
    }

    /// U13a: the count `filter_for_player` publishes is the count
    /// `apply_pick_inner` enforces — for every kind, for CR 903.13b's odd-pack
    /// leftover, and for an emptied pack.
    ///
    /// The odd-leftover row is the discriminator: a constant `2`, or any
    /// kind-keyed lookup, publishes 2 where the pack holds 1. The clamp row
    /// reds an unclamped `cards_per_pick`, and the paused row reds a helper
    /// that grows a status term.
    #[test]
    fn view_publishes_the_count_the_reducer_enforces() {
        /// One card more than the published count is refused, one fewer is
        /// refused (where that is still a count), and exactly the published
        /// count succeeds and moves exactly that many cards.
        fn assert_published_count_is_enforced(session: &mut DraftSession, seat: u8) {
            let n = crate::view::filter_for_player(session, seat).required_pick_count;
            // Reach-guard: the published count is a real step. A published 0
            // would satisfy every refusal assertion below vacuously.
            assert!(n > 0, "expected a live pick step, got {n}");

            // Too many is refused. Built explicitly rather than through
            // `pick_n`, which cannot slice `n + 1` ids out of a pack holding
            // `n`; the extra id is deliberately absent from the pack, which
            // also pins that the count guard runs BEFORE presence resolution.
            let mut card_instance_ids: Vec<String> = session.current_pack[seat as usize]
                .as_ref()
                .unwrap()
                .0
                .iter()
                .take(n)
                .map(|card| card.instance_id.clone())
                .collect();
            card_instance_ids.push("nonexistent".to_string());
            let overreach = session::apply(
                session,
                DraftAction::Pick {
                    seat,
                    card_instance_ids,
                },
                None,
            );
            assert!(
                matches!(
                    overreach,
                    Err(DraftError::WrongPickCardCount {
                        seat: refused_seat,
                        expected,
                        actual,
                    }) if refused_seat == seat && expected == n && actual == n + 1
                ),
                "got {overreach:?}"
            );

            // Too few is refused, where "one fewer" is still a count.
            if n > 1 {
                let shortfall = pick_n(session, seat, n - 1);
                assert!(
                    matches!(shortfall, Err(DraftError::WrongPickCardCount { .. })),
                    "got {shortfall:?}"
                );
            }

            // Exactly `n` succeeds and moves exactly `n` cards.
            let before = session.pools[seat as usize].len();
            pick_n(session, seat, n).unwrap();
            assert_eq!(session.pools[seat as usize].len() - before, n);
        }

        // 1. CommanderDraft, full pack: two.
        let (mut session, source) = commander_session(14);
        start_draft(&mut session, &source);
        assert_eq!(
            crate::view::filter_for_player(&session, 0).required_pick_count,
            2
        );
        assert_published_count_is_enforced(&mut session, 0);

        // 2. CommanderDraft, odd leftover: one. THE DISCRIMINATOR — the kind
        // still says two, the pack says one, and CR 903.13b's "until all cards
        // in that draft round have been drafted" makes one correct.
        let (mut session, source) = commander_session(13); // 6 pairs + 1 leftover
        start_draft(&mut session, &source);
        for _ in 0..6 {
            for seat in 0..4 {
                pick_n(&mut session, seat, 2).unwrap();
            }
        }
        assert_eq!(
            crate::view::filter_for_player(&session, 0).required_pick_count,
            1
        );
        assert_eq!(
            crate::view::filter_for_player(&session, 0).pick_selection_mode,
            crate::types::PickSelectionMode::Ordered,
            "Commander Draft retains ordered selection on its one-card final step"
        );
        assert_published_count_is_enforced(&mut session, 0);

        // 3. Premier (CR 905.1a): one.
        let (mut premier, premier_source) = test_session(4);
        start_draft(&mut premier, &premier_source);
        assert_eq!(
            crate::view::filter_for_player(&premier, 0).required_pick_count,
            1
        );
        assert_published_count_is_enforced(&mut premier, 0);

        // 4. The clamp row: a `Drafting` seat whose pack is emptied publishes
        // 0, which reds a helper that returns `cards_per_pick` unclamped.
        // Seat 0 has just taken its leftover (scenario 2 above) while seats
        // 1-3 still hold theirs, so the round has NOT completed and the
        // session is still `Drafting` — the zero is the clamp firing on an
        // emptied pack, not a dead session.
        assert_eq!(session.status, DraftStatus::Drafting);
        assert_eq!(
            crate::view::filter_for_player(&session, 0).required_pick_count,
            0
        );
        // Paired positive, same session, same status.
        assert!(crate::view::filter_for_player(&session, 1).required_pick_count > 0);

        // 5. The no-status-gate pin. The count's authority is the clamp; the
        // status refusal's authority is `apply_pick_inner`'s guard. This row
        // is the only shape that distinguishes a pure `min` from a
        // status-aware helper, and it exists to keep those two authorities
        // from merging.
        let (mut paused, paused_source) = commander_session(14);
        start_draft(&mut paused, &paused_source);
        assert_eq!(
            crate::view::filter_for_player(&paused, 0).required_pick_count,
            2,
            "reach-guard"
        );
        paused.status = DraftStatus::Paused;
        assert_eq!(
            crate::view::filter_for_player(&paused, 0).required_pick_count,
            2,
            "the helper is a pure clamp: the status refusal belongs to apply_pick_inner"
        );
    }

    /// A pick whose count is wrong must leave the session exactly as it was —
    /// the validation-before-mutation discipline
    /// `apply_pick_with_effect_inner` already follows.
    #[test]
    fn wrong_pick_count_is_rejected_before_any_mutation() {
        let (mut session, source) = commander_session(14);
        start_draft(&mut session, &source);

        // Pre-state.
        assert_eq!(session.current_pack[0].as_ref().unwrap().0.len(), 14);
        assert!(session.pools[0].is_empty());

        assert!(matches!(
            pick_n(&mut session, 0, 1),
            Err(DraftError::WrongPickCardCount {
                seat: 0,
                expected: 2,
                actual: 1
            })
        ));
        assert!(matches!(
            pick_n(&mut session, 0, 3),
            Err(DraftError::WrongPickCardCount {
                seat: 0,
                expected: 2,
                actual: 3
            })
        ));

        assert_eq!(session.current_pack[0].as_ref().unwrap().0.len(), 14);
        assert!(session.pools[0].is_empty());
        assert!(!session.seats_picked_this_round.get(0));

        // Positive reach-guard: a valid pick from the same seat still works, so
        // the untouched state above is not the state of a dead session.
        pick_n(&mut session, 0, 2).unwrap();
        assert_eq!(session.pools[0].len(), 2);
    }

    /// The same discipline for a repeated id: `["a", "a"]` passes the count
    /// check, so a per-id removal loop would push "a" to the pool and only then
    /// fail. Nothing may move.
    #[test]
    fn duplicate_pick_ids_are_rejected_before_any_mutation() {
        let (mut session, source) = commander_session(14);
        start_draft(&mut session, &source);

        let first_id = session.current_pack[0].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        let second_id = session.current_pack[0].as_ref().unwrap().0[1]
            .instance_id
            .clone();

        let duplicate = session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![first_id.clone(), first_id.clone()],
            },
            None,
        );
        assert!(
            matches!(
                duplicate,
                Err(DraftError::DuplicatePickCardId { seat: 0, .. })
            ),
            "got {duplicate:?}"
        );
        assert_eq!(session.current_pack[0].as_ref().unwrap().0.len(), 14);
        assert!(session.pools[0].is_empty());

        // A real id paired with a missing one passes count and distinctness and
        // fails presence — the first id must still be in the pack afterwards.
        let missing = session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![first_id.clone(), "nonexistent".to_string()],
            },
            None,
        );
        assert!(
            matches!(missing, Err(DraftError::CardNotInPack { .. })),
            "got {missing:?}"
        );
        assert_eq!(session.current_pack[0].as_ref().unwrap().0.len(), 14);
        assert!(session.pools[0].is_empty());

        // Positive reach-guard: the same two ids succeed when distinct.
        session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![first_id, second_id],
            },
            None,
        )
        .unwrap();
        assert_eq!(session.pools[0].len(), 2);
    }

    #[test]
    fn pick_log_records_pack_before_pick_and_picked_ids_across_packs() {
        let (mut session, _source) = test_session(4);
        session.config.pack_count = 2;
        session.config.cards_per_pack = 3;
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 3,
        };
        start_draft(&mut session, &source);

        let mut expected_packs: Vec<Vec<DraftPickLogEntry>> = vec![Vec::new(); 4];
        while session.status == DraftStatus::Drafting {
            let pack_number = session.current_pack_number;
            let pick_number = session.pick_number;
            for seat in 0..4u8 {
                let pack_instance_ids: Vec<String> = session.current_pack[usize::from(seat)]
                    .as_ref()
                    .unwrap()
                    .0
                    .iter()
                    .map(|c| c.instance_id.clone())
                    .collect();
                let chosen = pack_instance_ids[0].clone();
                expected_packs[usize::from(seat)].push(DraftPickLogEntry {
                    pack_number,
                    pick_number,
                    pack_instance_ids,
                    picked_instance_ids: vec![chosen.clone()],
                });
                session::apply(
                    &mut session,
                    DraftAction::Pick {
                        seat,
                        card_instance_ids: vec![chosen],
                    },
                    None,
                )
                .unwrap();
            }
        }

        assert_eq!(session.status, DraftStatus::Deckbuilding);
        assert_eq!(session.pick_log.len(), 4);
        for (seat, expected_seat_entries) in expected_packs.iter().enumerate() {
            let actual = &session.pick_log[seat];
            assert_eq!(
                actual.len(),
                6,
                "2 packs x 3 cards = 6 picks for seat {seat}"
            );
            assert_eq!(actual, expected_seat_entries);
            for entry in actual {
                assert!(entry
                    .pack_instance_ids
                    .contains(&entry.picked_instance_ids[0]));
            }
        }
    }

    #[test]
    fn pick_log_records_commander_two_card_picks_and_odd_final_step() {
        let (base, _) = test_session(4);
        let mut config = base.config;
        config.kind = DraftKind::CommanderDraft;
        config.pod_size = 4;
        config.pack_count = 1;
        config.cards_per_pack = 3;
        config.tournament_format = TournamentFormat::Swiss;
        let mut session = DraftSession::new(config, base.seats, "CMDLOG".to_string());
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 3,
        };
        start_draft(&mut session, &source);

        // Step 0: pick 2 from a 3-card pack
        for seat in 0..4u8 {
            let ids: Vec<String> = session.current_pack[usize::from(seat)]
                .as_ref()
                .unwrap()
                .0
                .iter()
                .take(2)
                .map(|c| c.instance_id.clone())
                .collect();
            session::apply(
                &mut session,
                DraftAction::Pick {
                    seat,
                    card_instance_ids: ids,
                },
                None,
            )
            .unwrap();
        }
        // Step 1: odd remainder takes 1 card from a 1-card pack
        for seat in 0..4u8 {
            let id = session.current_pack[usize::from(seat)].as_ref().unwrap().0[0]
                .instance_id
                .clone();
            session::apply(
                &mut session,
                DraftAction::Pick {
                    seat,
                    card_instance_ids: vec![id],
                },
                None,
            )
            .unwrap();
        }

        assert_eq!(session.pick_log[0].len(), 2);
        assert_eq!(session.pick_log[0][0].pack_instance_ids.len(), 3);
        assert_eq!(session.pick_log[0][0].picked_instance_ids.len(), 2);
        assert_eq!(session.pick_log[0][0].pick_number, 0);
        assert_eq!(session.pick_log[0][1].pack_instance_ids.len(), 1);
        assert_eq!(session.pick_log[0][1].picked_instance_ids.len(), 1);
        assert_eq!(session.pick_log[0][1].pick_number, 1);
    }

    #[test]
    fn pick_log_skips_failed_picks_and_enforces_per_seat_capacity() {
        let (mut session, source) = test_session(2);
        start_draft(&mut session, &source);

        let bad = session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec!["not-in-pack".to_string()],
            },
            None,
        );
        assert!(bad.is_err());
        assert!(session.pick_log.is_empty());

        for i in 0..(DRAFT_PICK_LOG_CAPACITY_PER_SEAT + 12) {
            record_pick_log_entry(
                &mut session,
                0,
                0,
                (i % 250) as u8,
                vec![format!("card-{i}")],
                vec![format!("card-{i}")],
            );
        }
        assert_eq!(session.pick_log[0].len(), DRAFT_PICK_LOG_CAPACITY_PER_SEAT);
        assert_eq!(
            session.pick_log[0][0].picked_instance_ids,
            vec!["card-12".to_string()]
        );
        assert_eq!(
            session.pick_log[0].last().unwrap().picked_instance_ids,
            vec![format!("card-{}", DRAFT_PICK_LOG_CAPACITY_PER_SEAT + 11)]
        );
    }

    #[test]
    fn fifo_selection_records_pick_log_and_retains_burned_and_threshold_cards() {
        let (base, _) = test_session(2);
        let mut config = base.config;
        config.flow = DraftFlow::FifoAsync;
        config.pod_size = 2;
        config.pack_count = 1;
        // 5 cards -> pick 1 + burn 1 leaves 3 (passed) -> pick 1 + burn 1 leaves 1
        // (<= discard_threshold 1), which MUST be discarded specifically by threshold.
        config.cards_per_pack = 5;
        config.selection_policy = DraftSelectionPolicy {
            burns_per_pick: 1,
            discard_threshold: 1,
        };
        let seats = base.seats;
        let mut session = DraftSession::new_fifo(
            config,
            seats,
            "FIFOLOG".to_string(),
            DraftSessionId("fifo-log".to_string()),
        )
        .unwrap();
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 5,
        };
        session::apply_at(&mut session, DraftAction::StartDraft, Some(&source), 1_000).unwrap();

        // Seat 0 picks 1 and burns 1 from its 5-card pack; remaining 3 pass to seat 1.
        let seat0_prompt = session.fifo.as_ref().unwrap().seats[0]
            .prompt
            .as_ref()
            .unwrap()
            .id
            .clone();
        let seat0_pack_cards = session.head_pack(0).unwrap().0.clone();
        let seat0_pack_ids: Vec<String> = seat0_pack_cards
            .iter()
            .map(|c| c.instance_id.clone())
            .collect();
        session::apply_at(
            &mut session,
            DraftAction::Select {
                seat: 0,
                prompt_id: seat0_prompt,
                picked_card_instance_ids: vec![seat0_pack_ids[0].clone()],
                burned_card_instance_ids: vec![seat0_pack_ids[1].clone()],
                effect_card_instance_ids: Vec::new(),
            },
            None,
            1_100,
        )
        .unwrap();

        // Finish remaining steps via DraftAction::Select and capture every
        // threshold-discarded card ID reported by SelectionAccepted.
        let mut threshold_discarded_ids: Vec<String> = Vec::new();
        let mut now_ms = 1_200u64;
        while session.status == DraftStatus::Drafting {
            let mut progressed = false;
            for seat in 0..2u8 {
                if let Some(action) = legal_auto_selection(&session, seat) {
                    let deltas = session::apply_at(&mut session, action, None, now_ms).unwrap();
                    for delta in deltas {
                        if let DraftDelta::SelectionAccepted {
                            discarded_card_instance_ids,
                            ..
                        } = delta
                        {
                            threshold_discarded_ids.extend(discarded_card_instance_ids);
                        }
                    }
                    now_ms += 100;
                    progressed = true;
                }
            }
            assert!(progressed, "FIFO draft must make progress");
        }

        assert_eq!(session.status, DraftStatus::Deckbuilding);
        assert_eq!(
            threshold_discarded_ids.len(),
            2,
            "each 5-card pack must discard exactly 1 card by threshold after 2 pick+burn steps"
        );
        assert_eq!(session.pick_log[0][0].pack_number, 0);
        assert_eq!(session.pick_log[0][0].pick_number, 0);
        assert_eq!(session.pick_log[0][0].pack_instance_ids, seat0_pack_ids);
        assert_eq!(
            session.pick_log[0][0].picked_instance_ids,
            vec![seat0_pack_ids[0].clone()]
        );

        // Verify the exact threshold-discarded card from seat 0's opened pack
        // (seat0_pack_cards[4], after seat 0 took [0]/burned [1] and seat 1
        // took [2]/burned [3]) was removed with DraftRemovalReason::Threshold
        // AND recorded in `removed_pick_log_cards` AND projected into `DraftLogView.cards`.
        let expected_threshold_card = &seat0_pack_cards[4];
        assert!(
            threshold_discarded_ids.contains(&expected_threshold_card.instance_id),
            "remaining card {} must be discarded by threshold",
            expected_threshold_card.instance_id
        );
        assert!(
            session
                .fifo
                .as_ref()
                .unwrap()
                .removed
                .iter()
                .any(|removed| {
                    removed.card_instance_id == expected_threshold_card.instance_id
                        && removed.reason == DraftRemovalReason::Threshold
                }),
            "threshold removal must be recorded in fifo.removed with DraftRemovalReason::Threshold"
        );
        let retained_threshold_card = session
            .removed_pick_log_cards
            .iter()
            .find(|card| card.instance_id == expected_threshold_card.instance_id)
            .expect("threshold-discarded card must be retained in removed_pick_log_cards");
        assert_eq!(retained_threshold_card.name, expected_threshold_card.name);
        assert_eq!(
            retained_threshold_card.set_code,
            expected_threshold_card.set_code
        );
        assert_eq!(
            retained_threshold_card.collector_number,
            expected_threshold_card.collector_number
        );

        // The card burned by seat 0's first selection (seat0_pack_cards[1]) must
        // be present in removed_pick_log_cards.
        // Removing only the burn ledger write must fail this assertion while the
        // threshold assertion above still distinguishes the discard path.
        let burned_card = &seat0_pack_cards[1];
        assert!(
            session
                .removed_pick_log_cards
                .iter()
                .any(|card| card.instance_id == burned_card.instance_id),
            "burned card {} must be retained in removed_pick_log_cards",
            burned_card.instance_id
        );

        session.status = DraftStatus::Complete;
        let view = crate::view::filter_for_player(&session, 0);
        let log = view
            .draft_log
            .expect("complete FIFO draft exposes draft_log");
        assert_eq!(log.seats.len(), 2);
        let projected_threshold_card = log
            .cards
            .get(&expected_threshold_card.instance_id)
            .expect("threshold-discarded card must project into DraftLogView.cards");
        assert_eq!(projected_threshold_card.name, expected_threshold_card.name);
        assert_eq!(
            projected_threshold_card.set_code,
            expected_threshold_card.set_code
        );
        assert_eq!(
            projected_threshold_card.collector_number,
            expected_threshold_card.collector_number
        );
        for seat_log in &log.seats {
            for pack_group in &seat_log.packs {
                for pick in &pack_group.picks {
                    for id in pick
                        .pack_cards
                        .iter()
                        .map(|c| &c.instance_id)
                        .chain(&pick.picked_instance_ids)
                    {
                        assert!(
                            log.cards.contains_key(id),
                            "card {id} (including burned/threshold cards) must resolve in DraftLogView.cards"
                        );
                    }
                }
            }
        }
    }

    const COGWORK_LIBRARIAN_ID: &str = "cns-58-cogwork-librarian";

    /// Deals the printed Cogwork Librarian (CNS #58, CR 905.2 / CR 905.2c)
    /// into seat 0's pack 0 so tests draft it legally before spending it.
    struct LibrarianPackSource {
        cards_per_pack: u8,
    }

    impl crate::pack_source::PackSource for LibrarianPackSource {
        fn generate_pack(
            &self,
            rng: &mut dyn rand::RngCore,
            seat: u8,
            pack_number: u8,
        ) -> DraftPack {
            let mut pack = FixturePackSource {
                set_code: "TST".to_string(),
                cards_per_pack: self.cards_per_pack,
            }
            .generate_pack(rng, seat, pack_number);
            if seat == 0 && pack_number == 0 {
                pack.0[0] = DraftCardInstance {
                    instance_id: COGWORK_LIBRARIAN_ID.to_string(),
                    name: "Cogwork Librarian".to_string(),
                    set_code: "CNS".to_string(),
                    collector_number: "58".to_string(),
                    printing: None,
                    rarity: "common".to_string(),
                    colors: Vec::new(),
                    cmc: 4,
                    type_line: "Artifact Creature — Construct".to_string(),
                    land_kind: None,
                    draft_effect: Some(engine::types::card::DraftEffect::AdditionalPick),
                };
            }
            pack
        }
    }

    /// CR 905.2 / CR 905.2c: Cogwork Librarian ("Draft this card face up. As you
    /// draft a card, you may draft an additional card from that booster pack. If
    /// you do, put this card into that booster pack.") drafted on pick 0 and
    /// spent on pick 1 via the legacy `DraftAction::PickWithDraftEffect` path.
    #[test]
    fn pick_with_draft_effect_after_drafting_librarian_logs_second_pick_and_both_ids() {
        let (base, _) = test_session(2);
        let mut config = base.config;
        config.pod_size = 2;
        config.pack_count = 1;
        config.cards_per_pack = 4;
        let mut session = DraftSession::new(config, base.seats, "LIBLEG".to_string());
        let source = LibrarianPackSource { cards_per_pack: 4 };
        session::apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        // Pick 0: seat 0 legally drafts Cogwork Librarian; seat 1 drafts its first card.
        let seat0_pack0_ids: Vec<String> = session.current_pack[0]
            .as_ref()
            .unwrap()
            .0
            .iter()
            .map(|c| c.instance_id.clone())
            .collect();
        assert_eq!(seat0_pack0_ids[0], COGWORK_LIBRARIAN_ID);
        let seat1_first_pick = session.current_pack[1].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![COGWORK_LIBRARIAN_ID.to_string()],
            },
            None,
        )
        .unwrap();
        session::apply(
            &mut session,
            DraftAction::Pick {
                seat: 1,
                card_instance_ids: vec![seat1_first_pick],
            },
            None,
        )
        .unwrap();
        assert_eq!(session.pick_number, 1);

        // Pick 1: seat 0 receives seat 1's 3-card pack and spends Cogwork Librarian
        // to take 2 cards and put Cogwork Librarian into that booster pack.
        let second_pack_ids: Vec<String> = session.current_pack[0]
            .as_ref()
            .unwrap()
            .0
            .iter()
            .map(|c| c.instance_id.clone())
            .collect();
        assert_eq!(second_pack_ids.len(), 3);
        let chosen = vec![second_pack_ids[0].clone(), second_pack_ids[1].clone()];

        session::apply(
            &mut session,
            DraftAction::PickWithDraftEffect {
                seat: 0,
                effect_card_instance_id: COGWORK_LIBRARIAN_ID.to_string(),
                card_instance_ids: chosen.clone(),
            },
            None,
        )
        .unwrap();

        assert_eq!(session.pick_log[0].len(), 2);
        assert_eq!(session.pick_log[0][0].pack_number, 0);
        assert_eq!(session.pick_log[0][0].pick_number, 0);
        assert_eq!(session.pick_log[0][0].pack_instance_ids, seat0_pack0_ids);
        assert_eq!(
            session.pick_log[0][0].picked_instance_ids,
            vec![COGWORK_LIBRARIAN_ID.to_string()]
        );
        assert_eq!(session.pick_log[0][1].pack_number, 0);
        assert_eq!(session.pick_log[0][1].pick_number, 1);
        assert_eq!(session.pick_log[0][1].pack_instance_ids, second_pack_ids);
        assert_eq!(session.pick_log[0][1].picked_instance_ids, chosen);
        assert!(
            !session.pools[0]
                .iter()
                .any(|c| c.instance_id == COGWORK_LIBRARIAN_ID),
            "Cogwork Librarian must leave seat 0's pool when spent"
        );
        assert!(
            session.current_pack[0]
                .as_ref()
                .unwrap()
                .0
                .iter()
                .any(|c| c.instance_id == COGWORK_LIBRARIAN_ID),
            "Cogwork Librarian must be placed into the booster pack"
        );
    }

    /// CR 905.2 / CR 905.2c: Cogwork Librarian drafted on step 0 and spent on
    /// step 1 via the composed FIFO `DraftAction::Select` path.
    #[test]
    fn fifo_composed_effect_selection_after_drafting_librarian_logs_second_pick_and_both_ids() {
        let (base, _) = test_session(2);
        let mut config = base.config;
        config.flow = DraftFlow::FifoAsync;
        config.pod_size = 2;
        config.pack_count = 1;
        config.cards_per_pack = 4;
        config.selection_policy = DraftSelectionPolicy {
            burns_per_pick: 0,
            discard_threshold: 0,
        };
        let mut session = DraftSession::new_fifo(
            config,
            base.seats,
            "LIBFIFO".to_string(),
            DraftSessionId("lib-fifo".to_string()),
        )
        .unwrap();
        let source = LibrarianPackSource { cards_per_pack: 4 };
        session::apply_at(&mut session, DraftAction::StartDraft, Some(&source), 1_000).unwrap();

        // Step 0: seat 0 legally drafts Cogwork Librarian; seat 1 drafts 1 card
        // from its pack so its remaining 3-card pack queues at seat 0's head.
        let seat0_prompt0 = session.fifo.as_ref().unwrap().seats[0]
            .prompt
            .as_ref()
            .unwrap()
            .id
            .clone();
        let seat0_pack0_ids: Vec<String> = session
            .head_pack(0)
            .unwrap()
            .0
            .iter()
            .map(|c| c.instance_id.clone())
            .collect();
        assert_eq!(seat0_pack0_ids[0], COGWORK_LIBRARIAN_ID);
        session::apply_at(
            &mut session,
            DraftAction::Select {
                seat: 0,
                prompt_id: seat0_prompt0,
                picked_card_instance_ids: vec![COGWORK_LIBRARIAN_ID.to_string()],
                burned_card_instance_ids: Vec::new(),
                effect_card_instance_ids: Vec::new(),
            },
            None,
            1_100,
        )
        .unwrap();

        let seat1_prompt0 = session.fifo.as_ref().unwrap().seats[1]
            .prompt
            .as_ref()
            .unwrap()
            .id
            .clone();
        let seat1_pick0 = session.head_pack(1).unwrap().0[0].instance_id.clone();
        session::apply_at(
            &mut session,
            DraftAction::Select {
                seat: 1,
                prompt_id: seat1_prompt0,
                picked_card_instance_ids: vec![seat1_pick0],
                burned_card_instance_ids: Vec::new(),
                effect_card_instance_ids: Vec::new(),
            },
            None,
            1_200,
        )
        .unwrap();

        // Step 1: seat 0 spends Cogwork Librarian on the passed 3-card pack.
        let seat0_prompt1 = session.fifo.as_ref().unwrap().seats[0]
            .prompt
            .as_ref()
            .unwrap()
            .id
            .clone();
        let second_pack_ids: Vec<String> = session
            .head_pack(0)
            .unwrap()
            .0
            .iter()
            .map(|c| c.instance_id.clone())
            .collect();
        assert_eq!(second_pack_ids.len(), 3);
        let chosen = vec![second_pack_ids[0].clone(), second_pack_ids[1].clone()];

        session::apply_at(
            &mut session,
            DraftAction::Select {
                seat: 0,
                prompt_id: seat0_prompt1,
                picked_card_instance_ids: chosen.clone(),
                burned_card_instance_ids: Vec::new(),
                effect_card_instance_ids: vec![COGWORK_LIBRARIAN_ID.to_string()],
            },
            None,
            1_300,
        )
        .unwrap();

        assert_eq!(session.pick_log[0].len(), 2);
        assert_eq!(session.pick_log[0][0].pack_number, 0);
        assert_eq!(session.pick_log[0][0].pick_number, 0);
        assert_eq!(session.pick_log[0][0].pack_instance_ids, seat0_pack0_ids);
        assert_eq!(
            session.pick_log[0][0].picked_instance_ids,
            vec![COGWORK_LIBRARIAN_ID.to_string()]
        );
        assert_eq!(session.pick_log[0][1].pack_number, 0);
        assert_eq!(session.pick_log[0][1].pick_number, 1);
        assert_eq!(session.pick_log[0][1].pack_instance_ids, second_pack_ids);
        assert_eq!(session.pick_log[0][1].picked_instance_ids, chosen);

        // Projected view marks both selected cards as picked and the 3rd as unpicked.
        let view = crate::view::filter_for_player(&session, 0);
        let log = view.draft_log.expect("FIFO seat 0 has projected draft_log");
        let second_pick_view = &log.seats[0].packs[0].picks[1];
        assert_eq!(second_pick_view.pick_number, 1);
        assert_eq!(second_pick_view.picked_instance_ids, chosen);
        assert_eq!(
            second_pick_view.pack_cards,
            vec![
                crate::view::DraftLogPackCardView {
                    instance_id: second_pack_ids[0].clone(),
                    picked: true,
                },
                crate::view::DraftLogPackCardView {
                    instance_id: second_pack_ids[1].clone(),
                    picked: true,
                },
                crate::view::DraftLogPackCardView {
                    instance_id: second_pack_ids[2].clone(),
                    picked: false,
                },
            ]
        );
    }
}
