use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::game::engine::EngineError;
use crate::game::game_object::{GameObject, ObjectIncarnationRefExt};
use crate::types::ability::{Effect, EventOutcomes, ResolvedAbility, TargetFilter, TargetRef};
use crate::types::events::{GameEvent, LossReason};
use crate::types::game_state::{
    AbandonedCast, AbandonedCastDebt, ActiveSearchDecisionAuthority, CastingVariant, CostResume,
    DepartedOwnedObjectsRules, EventLosses, GameEnd, GameEndCause, GameState, LeavingGameDeparture,
    PayCostKind, PayableResource, PendingCast, PendingCastOwner, PendingCostMoveResume,
    PendingDiscardForCostResume, PendingSacrificeCostCompletion, SpellAlternativeCostElection,
    StackEntryKind, WaitingFor, ZoneDeparture,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::match_config::MatchPhase;
use crate::types::player::PlayerId;
use crate::types::proposed_event::{CounterCause, CounterPlacement, ProposedEvent};
use crate::types::resolution::{OptionalEffectFrame, ZoneChangeOwnerMut};
use crate::types::resolved_commands::{
    ResolvedPlayerLeaveCommand, ResolvedPlayerLeaveReplayInvariantError, RulesExecutionNodeRef,
};
use crate::types::zones::Zone;

use super::ability_utils::{self, DepartureTargetAnswers, RebuiltDepartureTargetSelection};
use super::players;

/// CR 800.4a + CR 608.2c: whether a retired transaction's continuation runs
/// after the leave sweep. A staged payment resumes its failure tail only for
/// a surviving ability controller; a retired block split always runs its void
/// path so the survivors re-declare from the swept base.
fn abandoned_payment_continuation_runs(
    state: &GameState,
    transaction: &crate::types::game_state::ResolutionPaymentTransaction,
) -> bool {
    match &transaction.root {
        crate::types::game_state::PaymentTransactionRoot::Resolution(root) => {
            players::is_alive(state, root.controller)
        }
        crate::types::game_state::PaymentTransactionRoot::BlockSplit(_) => true,
    }
}

#[derive(PartialEq, Eq)]
enum FanoutPromptOwner {
    Cast(ObjectId, Option<usize>),
    Trigger(ObjectId),
}

/// Labels are display metadata; target recovery and completion belong to the
/// checked cast/trigger rebuilds.
struct FanoutModeLabels {
    owner: FanoutPromptOwner,
    seats: Vec<PlayerId>,
    labels: Vec<Option<String>>,
}

struct FanoutPrompt<'a> {
    owner: FanoutPromptOwner,
    ability: &'a ResolvedAbility,
    slots: &'a [crate::types::game_state::TargetSelectionSlot],
    labels: &'a [Option<String>],
}

fn fanout_prompt(state: &GameState) -> Option<FanoutPrompt<'_>> {
    Some(match &state.waiting_for {
        WaitingFor::TargetSelection {
            pending_cast,
            target_slots,
            mode_labels,
            ..
        } => FanoutPrompt {
            owner: FanoutPromptOwner::Cast(
                pending_cast.object_id,
                pending_cast.activation_ability_index,
            ),
            ability: &pending_cast.ability,
            slots: target_slots,
            labels: mode_labels,
        },
        WaitingFor::TriggerTargetSelection {
            target_slots,
            mode_labels,
            ..
        } => FanoutPrompt {
            owner: FanoutPromptOwner::Trigger(state.pending_trigger_entry?),
            ability: &state.pending_trigger.as_ref()?.ability,
            slots: target_slots,
            labels: mode_labels,
        },
        _ => return None,
    })
}

fn fanout_mode_labels(state: &GameState) -> Option<FanoutModeLabels> {
    let FanoutPrompt {
        owner,
        ability,
        slots,
        labels,
    } = fanout_prompt(state)?;
    if labels.is_empty() || labels.len() != slots.len() {
        return None;
    }
    Some(FanoutModeLabels {
        owner,
        seats: ability_utils::optional_fanout_prompt_seats(state, ability, slots)?,
        labels: labels.to_vec(),
    })
}

fn restore_rebuilt_fanout_mode_labels(state: &mut GameState, old: FanoutModeLabels) {
    let Some(FanoutPrompt {
        owner,
        ability,
        slots,
        labels: current_labels,
    }) = fanout_prompt(state)
    else {
        return;
    };
    if owner != old.owner {
        return;
    }
    let Some(seats) = ability_utils::optional_fanout_prompt_seats(state, ability, slots) else {
        return;
    };
    if seats == old.seats && current_labels.len() == slots.len() {
        return;
    }
    let mut labels = Vec::with_capacity(slots.len());
    for seat in &seats {
        if let Some(index) = old.seats.iter().position(|old_seat| old_seat == seat) {
            labels.extend_from_slice(&old.labels[index * 2..index * 2 + 2]);
        } else {
            let label = old.labels.first().cloned().flatten();
            labels.push(label.clone());
            labels.push(label);
        }
    }
    let old_tail = &old.labels[old.seats.len() * 2..];
    labels.extend(
        (0..slots.len() - labels.len()).map(|offset| old_tail.get(offset).cloned().flatten()),
    );
    state.edit_waiting_for(|waiting_for| match waiting_for {
        WaitingFor::TargetSelection { mode_labels, .. }
        | WaitingFor::TriggerTargetSelection { mode_labels, .. } => *mode_labels = labels,
        _ => unreachable!("the continued target prompt was matched above"),
    });
}

/// CR 800.4a: A spell that has been announced but not yet cast can be parked in
/// several replacement-aware cost continuations. Once its controller leaves,
/// none may resume into finalization after the announcement stack entry has
/// been removed. Asked after the leavers' owned objects have left the game, so
/// a spell whose card is no longer an object left with its owner, whoever was
/// casting it.
fn is_abandoned_spell(
    state: &GameState,
    departing_player: PlayerId,
    spell_ids: &[crate::types::identifiers::ObjectId],
    pending: &PendingCast,
) -> bool {
    pending.activation_ability_index.is_none()
        && (spell_ids.contains(&pending.object_id)
            || state
                .objects
                .get(&pending.object_id)
                .is_none_or(|object| object.controller == departing_player))
}

/// CR 601.2h + CR 616.1: whether the parked replacement choice is about an
/// event that pays the cost of the cast `pending`, held by `owner`: the counters
/// it puts on a chosen permanent (a Blight, or Lethal Sting's), or the move of an
/// object chosen for it. A choice inside a replacement's own effect is not: what
/// it belongs to was already paid.
fn replacement_choice_holds_payment(
    state: &GameState,
    owner: PendingCastOwner,
    pending: &PendingCast,
) -> bool {
    let Some(event) = state
        .pending_replacement
        .as_ref()
        .map(|replacement| replacement.delivery_boundary_event())
    else {
        return false;
    };
    let moves_one_of = |chosen: &[ObjectId]| {
        matches!(
            event,
            ProposedEvent::Sacrifice { object_id, .. }
            | ProposedEvent::Discard { object_id, .. }
            | ProposedEvent::ZoneChange { object_id, .. } if chosen.contains(object_id)
        )
    };
    match owner {
        // CR 122.1 + CR 701.68a: the payer puts the counters on the one permanent
        // chosen, of whatever kind the cost names.
        PendingCastOwner::External => matches!(
            (pending.blight_in_flight, event),
            (
                Some(recipient),
                ProposedEvent::AddCounter {
                    placement: CounterPlacement::Object {
                        actor,
                        object_id,
                        counter_type: _,
                        cause: CounterCause::Other,
                        ability_tag: _,
                    },
                    ..
                },
            ) if *actor == pending.ability.controller && *object_id == recipient.object_id
        ),
        PendingCastOwner::CostMove => match state.pending_cost_move_resume.as_ref() {
            Some(
                PendingCostMoveResume::Cast { chosen, .. }
                | PendingCostMoveResume::SacrificeForCost { chosen, .. }
                | PendingCostMoveResume::CollectEvidencePayment { chosen, .. },
            ) => moves_one_of(chosen),
            Some(PendingCostMoveResume::CounterCostRemovalPayment { removal, .. }) => matches!(
                event,
                ProposedEvent::RemoveCounter { object_id, .. }
                    if *object_id == removal.in_flight.removal.object_id
            ),
            Some(PendingCostMoveResume::ActivationMillPayment { player, .. }) => matches!(
                event,
                ProposedEvent::Mill { player_id, .. } if player_id == player
            ),
            Some(
                PendingCostMoveResume::WardSacrificePayment { .. }
                | PendingCostMoveResume::ReplacementMayCost { .. }
                | PendingCostMoveResume::ReplacementMayCostInnerChoice { .. }
                | PendingCostMoveResume::Foretell { .. }
                | PendingCostMoveResume::UnlessBouncePayment { .. }
                | PendingCostMoveResume::ManaAbilityPayment { .. }
                | PendingCostMoveResume::LoyaltyActivation { .. }
                | PendingCostMoveResume::CounterAdditionUnlessPayment { .. }
                | PendingCostMoveResume::ChosenDiscardUnlessPayment(..)
                | PendingCostMoveResume::RandomDiscardUnlessPayment(..)
                | PendingCostMoveResume::PlayerScopeUnlessSettlement(..)
                | PendingCostMoveResume::TurnFaceUpCostMove { .. },
            )
            | None => false,
        },
        PendingCastOwner::DiscardForCost => match state.pending_discard_for_cost.as_deref() {
            Some(PendingDiscardForCostResume::Chosen { chosen, .. }) => moves_one_of(chosen),
            Some(PendingDiscardForCostResume::Random { paused_pick, .. }) => {
                moves_one_of(&[paused_pick.occurrence.object_id])
            }
            None => false,
        },
        // The life payment is made before this owner parks, and a prompt that
        // embeds the cast is no replacement choice.
        PendingCastOwner::DeferredLifeCost | PendingCastOwner::Prompt => false,
    }
}

/// CR 800.4a: an announced spell or activated ability whose controller leaves
/// is abandoned wherever its [`PendingCast`] is parked (every
/// [`PendingCastOwner`]); none may resume into finalization after the
/// announcement stack entry has been removed. CR 603.2: the events it already
/// produced still occurred, so its staged triggers are published before the
/// departure's own trigger settlement (CR 800.4d retires the departed
/// controllers' contexts).
///
/// The caster may still be in the game: the spell's card left with its owner.
/// Whichever step of the announcement was open then ends, and the caster is
/// back at priority. CR 800.4a passes priority on only from a player who left,
/// and nobody else was given it meanwhile (CR 117.3c). `announcer` is that seat,
/// read before the departure; `None` for a spell cast while another resolves
/// (CR 608.2g), which the caller settles. Returns whether a caster who stays
/// was put back at priority.
fn abandon_pending_casts(
    state: &mut GameState,
    departing_player: PlayerId,
    spell_ids: &[crate::types::identifiers::ObjectId],
    announcer: Option<PlayerId>,
) -> bool {
    let mut caster_returned = false;
    // The mode chooser latched by the abandoned announcement. Several owners
    // can name the one announcement, so the history is written once, after the
    // loop.
    let mut dilemma_chooser = None;
    for owner in state.live_pending_cast_owners() {
        let Some(pending) = state.pending_cast_at(owner) else {
            continue;
        };
        let abandoned = is_abandoned_spell(state, departing_player, spell_ids, pending)
            || (pending.activation_ability_index.is_some()
                && pending.ability.controller == departing_player);
        if !abandoned {
            continue;
        }
        let object_id = pending.object_id;
        let caster_stays = players::is_alive(state, pending.ability.controller);
        if !caster_stays {
            dilemma_chooser = dilemma_chooser.or(pending.ability.context.mode_chooser);
        }
        // CR 800.4a + CR 601.2h: a payment of this cast's cost that is still
        // waiting on a replacement choice goes with the cast. What it would use
        // may survive a caster who left, and both may survive the owner of the
        // spell's card.
        let cancels_payment = replacement_choice_holds_payment(state, owner, pending);
        caster_returned |=
            caster_stays && (cancels_payment || state.prompt_is_announcement_step(owner));
        if cancels_payment {
            state.pending_replacement = None;
            state.pending_single_discard = None;
            state.replacement_may_cost_paused = false;
            super::engine_payment_choices::set_active_priority(state);
        }
        super::announcement_triggers::publish_abandoned_announcement(state, owner);
        state.retire_pending_cast_owner(owner, departing_player);
        if state
            .spell_cast_reversal
            .as_ref()
            .is_some_and(|root| root.object_id == object_id)
        {
            state.spell_cast_reversal = None;
        }
    }
    // CR 104.3a + CR 800.4a + CR 603.2: the departure is not an undone action
    // (CR 734.1), so the surviving chooser still faced a dilemma by choosing
    // modes for the abandoned announcement (CR 700.2e); placement never records it.
    // A caster who stays can't complete their cast, and that one is undone.
    if let Some(chooser) = dilemma_chooser {
        super::ability_utils::record_face_dilemma_history(state, chooser);
    }
    // CR 800.4a: nor can a card that left be announced any more.
    caster_returned |= state
        .waiting_for
        .unannounced_play()
        .is_some_and(|(player, card)| {
            players::is_alive(state, player) && !state.objects.contains_key(&card)
        });
    if caster_returned {
        let player = announcer.unwrap_or_else(|| super::engine::living_priority_seat(state));
        state.set_waiting_for(WaitingFor::Priority { player });
    }
    caster_returned
}

/// CR 800.4a: `cast` was under way before the departure. If its card left with its owner and its
/// caster plays on, what the cast owes is parked until every question that outlived it is
/// answered (`engine::settle_abandoned_cast_if_due`). A caster who is back at priority already
/// (`caster_returned`) is owed nothing more, unless the card was offered (CR 608.2g).
///
/// A caster who left is owed nothing, also when their card left first.
fn park_abandoned_cast(state: &mut GameState, cast: AbandonedCast, caster_returned: bool) {
    let owed = match cast.owed {
        AbandonedCastDebt::Priority => !caster_returned,
        AbandonedCastDebt::Offer(_) => true,
    };
    if owed && !state.objects.contains_key(&cast.card) {
        state.abandoned_cast = Some(Box::new(cast));
    }
}

/// Preserve the completed prefix of a replacement-paused resolution sacrifice
/// before abandoning its unresolved current move. The deferred event ledger and
/// departure records are settled exactly once; the returned frame still owns
/// the optional branch's resolution context.
/// CR 800.4f + CR 118.3: a departed payer cannot finish a resolving optional
/// sacrifice payment. Park the canonical decline until after CR 800.4a has
/// removed every leaving player and reverted their control effects, so the
/// living controller's remaining instructions observe the final topology.
/// Controller departure is instead owned by
/// `abandon_source_bound_resolution_prompt` below.
fn stage_resolution_optional_sacrifice_decline_for_departing_payer(
    state: &mut GameState,
    leaving_set: &HashSet<PlayerId>,
    object_departure: ObjectDeparture,
    events: &mut [GameEvent],
) -> Option<OptionalEffectFrame> {
    let selecting_payer = match &state.waiting_for {
        WaitingFor::PayCost {
            player,
            kind: PayCostKind::Sacrifice,
            resume: CostResume::Resolution,
            ..
        } => Some(*player),
        _ => None,
    };
    let selecting_controller = selecting_payer
        .and_then(|_| state.active_optional_effect_frame())
        .map(|frame| frame.ability.controller);
    let parked = match state.pending_cost_move_resume.as_ref() {
        Some(PendingCostMoveResume::SacrificeForCost {
            player,
            pending: None,
            completion: PendingSacrificeCostCompletion::ResolutionOptionalPayment { frame, .. },
            ..
        }) => Some((*player, frame.ability.controller)),
        _ => None,
    };
    let payer = selecting_payer.or_else(|| parked.map(|(payer, _)| payer));
    let controller = selecting_controller.or_else(|| parked.map(|(_, controller)| controller));
    let payer = payer?;
    if !leaving_set.contains(&payer)
        || controller.is_some_and(|controller| leaving_set.contains(&controller))
    {
        return None;
    }

    let frame = if selecting_payer.is_some() {
        state
            .take_active_optional_effect_frame()
            .expect("elimination cannot stage a buried optional payment frame")
            .expect("elimination cannot stage a missing optional payment frame")
    } else if matches!(object_departure, ObjectDeparture::StayWhereTheGameEnded) {
        // CR 104.1 + CR 800.4: a duel ends immediately; do not settle a parked
        // sacrifice cursor here — `retire_finished_game_resolution` retires it.
        return None;
    } else {
        super::casting_costs::take_and_settle_parked_resolution_optional_sacrifice(state, events)
            .expect("parked optional sacrifice payment must own its resume cursor")
    };
    state.set_waiting_for(WaitingFor::Priority {
        player: players::next_player(state, payer),
    });
    Some(frame)
}

/// CR 800.4f + CR 118.12 + CR 608.2d: a player who has left the game cannot pay
/// an optional cost or choose to pay it, so an open optional ("may") prompt is
/// answered as a decline and the "If that player doesn't" rider runs. The answer
/// goes through the ordinary decision handler, so the surviving controller's
/// continuation resolves exactly as it does for a live decline and the parked
/// optional-effect frame is consumed.
///
/// CR 800.4a: if the instruction's controller has left, this helper defers to
/// departure handling; settling it here would resolve the instruction for a
/// player no longer in the game. The paused-spell retirement owns that case.
fn settle_departed_optional_effect_choice_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) {
    let player = match &state.waiting_for {
        WaitingFor::OptionalEffectChoice { player, .. } => *player,
        _ => return,
    };
    if players::is_alive(state, player) {
        return;
    }
    let Some(controller) = state
        .active_optional_effect_frame()
        .filter(|frame| frame.parked_poll.is_none())
        .map(|frame| frame.ability.controller)
    else {
        return;
    };
    if !players::is_alive(state, controller) {
        return;
    }
    if let Err(error) =
        super::engine_payment_choices::handle_optional_effect_choice(state, false, events)
    {
        tracing::error!(%error, "optional effect was not declined after its chooser left");
        debug_assert!(
            false,
            "optional effect was not declined after its chooser left: {error}"
        );
    }
}

/// Eliminate a player from the game per CR 800.4.
///
/// - Marks the player as eliminated
/// - Removes their spells from the stack
/// - Exiles all objects they own (all zones)
/// - Emits `PlayerLost` (with the reason) and `PlayerEliminated`
/// - For team-based formats (2HG): also eliminates all teammates
/// - Checks if the game is over (1 or fewer living players/teams remain)
pub fn eliminate_player(
    state: &mut GameState,
    player: PlayerId,
    reason: LossReason,
    events: &mut Vec<GameEvent>,
) {
    eliminate_players_simultaneously(state, &[player], reason, events);
}

/// CR 104.3e + CR 104.4a + CR 614.6: players lose the game to an effect ("you lose the game").
/// Inside a two-phase damage batch's simultaneous event (its damage and substitution actions:
/// Nefarious Lich's "If you can't, you lose the game") the loss is recorded and settles with the
/// event's other outcomes (`settle_event_outcomes`); anywhere else the players are eliminated at
/// once.
pub(crate) fn lose_by_effect(
    state: &mut GameState,
    losers: &[PlayerId],
    events: &mut Vec<GameEvent>,
) {
    match event_outcomes(state) {
        Some(outcomes) => {
            for loser in losers {
                if !outcomes.losers.contains(loser) {
                    outcomes.losers.push(*loser);
                }
            }
        }
        None => {
            eliminate_players_simultaneously(state, losers, LossReason::EffectStatedLoss, events)
        }
    }
}

/// CR 104.2b + CR 104.3e: a player wins the game by an effect, so the opponents still in the game
/// lose. Inside a batch's simultaneous event (a lifelink gain drawn into Laboratory Maniac's win)
/// the win is recorded and settles with the event's other outcomes, where CR 104.3f can still
/// make the winner lose.
pub(crate) fn win_by_effect(state: &mut GameState, winner: PlayerId, events: &mut Vec<GameEvent>) {
    match event_outcomes(state) {
        Some(outcomes) => {
            if !outcomes.winners.contains(&winner) {
                outcomes.winners.push(winner);
            }
        }
        None => {
            let opponents = living_opponents(state, winner);
            eliminate_players_simultaneously(state, &opponents, LossReason::OpponentWon, events);
        }
    }
}

/// Public wording for recorded loss reasons, in their deterministic enum order.
/// This reports the game's decision, not a deduction from final life or counters.
pub fn public_loss_reasons(reasons: &BTreeSet<LossReason>) -> String {
    let mut result = String::new();
    for reason in reasons {
        if !result.is_empty() {
            result.push_str("; ");
        }
        result.push_str(match reason {
            LossReason::LifeTotal => "life total at 0 or less",
            LossReason::DrewFromEmptyLibrary => "attempted to draw from an empty library",
            LossReason::Poison => "poison limit reached",
            LossReason::CommanderDamage => "commander combat-damage limit reached",
            LossReason::Conceded => "concession",
            LossReason::EffectStatedLoss => "an effect says they lose",
            LossReason::OpponentWon => "an opponent won by an effect",
        });
    }
    result
}

/// CR 104.3e + CR 104.2b + CR 104.3f + CR 104.4a + CR 810.8a: a simultaneous event's
/// effect-stated outcomes settle together. A player who would both win and lose loses; each
/// remaining winner's opponents lose; then every loser is eliminated at once, so players who all
/// lose draw. Each effect loser, and each shared-life teammate added for one, loses with
/// `EffectStatedLoss`. For each winner who is not an effect loser, insert `OpponentWon` for every
/// living opponent, including opponents already carrying `EffectStatedLoss`; union both reasons
/// in the same set.
pub(crate) fn settle_event_outcomes(
    state: &mut GameState,
    outcomes: EventOutcomes,
    events: &mut Vec<GameEvent>,
) {
    let EventOutcomes {
        mut losers,
        winners,
    } = outcomes;
    // CR 810.8a: "If either player on a team loses the game, the team loses the game": a
    // shared-life teammate of a loser loses too, before any win is weighed against the losses.
    let effect_losers = losers.clone();
    for &loser in &effect_losers {
        if super::topology::has_shared_life(state, loser) {
            for teammate in players::teammates(state, loser) {
                if players::is_alive(state, teammate) && !losers.contains(&teammate) {
                    losers.push(teammate);
                }
            }
        }
    }
    // CR 104.3e: each effect loser loses because an effect states it. A teammate added for one
    // has no reason of their own: `eliminate_players` gives them the loser's.
    let mut losses: BTreeMap<PlayerId, BTreeSet<LossReason>> = losers
        .iter()
        .map(|&player| {
            let stated = effect_losers.contains(&player);
            (
                player,
                stated
                    .then_some(LossReason::EffectStatedLoss)
                    .into_iter()
                    .collect(),
            )
        })
        .collect();
    // CR 104.3f: a winner who also lost to an effect in the event loses instead of winning.
    // CR 104.2b: every other winner's living opponents lose, an effect loser among them for both
    // reasons.
    for winner in winners.iter().filter(|winner| !losers.contains(winner)) {
        for opponent in living_opponents(state, *winner) {
            losses
                .entry(opponent)
                .or_default()
                .insert(LossReason::OpponentWon);
        }
    }
    if !losses.is_empty() {
        eliminate_with_reasons(state, &losses, events);
    }
}

fn living_opponents(state: &GameState, player: PlayerId) -> Vec<PlayerId> {
    players::opponents(state, player)
        .into_iter()
        .filter(|&opponent| players::is_alive(state, opponent))
        .collect()
}

/// CR 104.4a + CR 614.6: the outcomes of the damage batch event under way, if an effect-stated
/// win or loss now belongs to one. The running batch says so (`GameState::damage_event_losses`);
/// with none running (an answer while a batch is parked), the nearest parked batch's
/// continuation owns the answer.
fn event_outcomes(state: &mut GameState) -> Option<&mut EventOutcomes> {
    match state.damage_event_losses.as_mut() {
        Some(EventLosses::Recording(outcomes)) => Some(outcomes),
        Some(EventLosses::Immediate) => None,
        None => state
            .resolution_stack
            .ability_continuations_from_top_mut()
            .find(|pending| matches!(pending.chain.effect, Effect::ResumeDamageBatch { .. }))
            .and_then(|pending| {
                pending
                    .chain
                    .context
                    .parked_damage_batch
                    .as_mut()
                    .and_then(|parked| parked.outcomes.as_mut())
            }),
    }
}

/// CR 704.3 + CR 104.4a: Eliminate a set of players who lost in the SAME
/// state-based-action event.
///
/// All eliminations (and, for team formats, their teammate eliminations) are
/// applied BEFORE the single `check_game_over`, so the game-over check observes
/// the true post-event living set. When every remaining player is in the set
/// the result is a draw (`GameOver { winner: None }`) per CR 104.4a, rather than
/// crowning whichever player happened to be processed first. With a single loser
/// this is exactly the previous per-player behavior.
pub fn eliminate_players_simultaneously(
    state: &mut GameState,
    players_to_eliminate: &[PlayerId],
    reason: LossReason,
    events: &mut Vec<GameEvent>,
) {
    let losses = players_to_eliminate
        .iter()
        .map(|&player| (player, BTreeSet::from([reason])))
        .collect();
    eliminate_with_reasons(state, &losses, events);
}

/// CR 104.4a + CR 800.4a: eliminate players who lose in one event, each with its own reasons,
/// and collect what their departure triggers. The one tail behind
/// [`eliminate_players_simultaneously`] and an effect-stated event's settlement
/// (`settle_event_outcomes`).
fn eliminate_with_reasons(
    state: &mut GameState,
    losses: &BTreeMap<PlayerId, BTreeSet<LossReason>>,
    events: &mut Vec<GameEvent>,
) {
    // CR 104.3e / CR 704.5a callers lose players outside a paused zone-change
    // pause (none is live while an effect or an ordinary SBA pass runs), so no
    // resume is owed here; the CR 704.5a safety net uses
    // `sba::check_state_based_actions_reporting_departure` instead.
    let outcome = eliminate_players(state, losses, DepartureTriggers::ScannedByCaller, events);
    // CR 603.2: an effect's loss is no state-based-action batch, so nothing
    // stamps the departure after it: collect it now.
    if let Some(looked_back) = outcome.looked_back {
        let departure_end = looked_back.departure_end();
        let _queued = looked_back.collect(state, events, departure_end);
    }
}

/// CR 104.3a + CR 800.4a: A player concedes and leaves the game.
///
/// A concession is an action of its own, not part of a resolution or a
/// state-based action check, so no post-action pipeline scans the events it
/// produces. The departure collects the abilities they trigger itself (CR 603.2):
/// a leaves-the-battlefield observer sees the conceding player's permanents leave
/// the game (CR 603.6c).
pub(crate) fn concede(
    state: &mut GameState,
    player: PlayerId,
    events: &mut Vec<GameEvent>,
) -> DepartureOutcome {
    reverse_paid_cast_of_leaving_card(state, player, events);
    eliminate_players(
        state,
        &BTreeMap::from([(player, BTreeSet::from([LossReason::Conceded]))]),
        DepartureTriggers::CollectedByDeparture,
        events,
    )
}

/// CR 800.4a + CR 734.1: what another player already paid to cast a card that `player` is about to
/// take out of the game is given back first
/// (`engine_casting::reverse_cast_of_departing_card`). Only a concession can come during a cast:
/// state-based actions aren't checked until a player would receive priority (CR 704.3).
fn reverse_paid_cast_of_leaving_card(
    state: &mut GameState,
    player: PlayerId,
    events: &mut Vec<GameEvent>,
) {
    if state.departed_owned_objects_rules != DepartedOwnedObjectsRules::LeaveTheGame
        || ObjectDeparture::for_game(state) != ObjectDeparture::LeaveTheGame
        || state.spell_cast_reversal.is_none()
    {
        return;
    }
    let leaving: HashSet<PlayerId> = living_loss_departure_seats(state, player).collect();
    let reversed = attempt_or_restore(state, events, |state, events| {
        super::engine_casting::reverse_cast_of_departing_card(state, &leaving, events)
    });
    if let Err(error) = reversed {
        // CR 104.3a: the concession stands. The departure abandons the cast without giving back
        // what was paid.
        tracing::error!(%error, "a cast was not reversed before its card left the game");
        debug_assert!(
            false,
            "a cast was not reversed before its card left the game: {error}"
        );
    }
}

/// Runs `attempt` in an action frame of its own and undoes everything it did if it fails.
fn attempt_or_restore<T>(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    attempt: impl FnOnce(&mut GameState, &mut Vec<GameEvent>) -> Result<T, EngineError>,
) -> Result<T, EngineError> {
    let events_from = events.len();
    let snapshot = state.clone();
    let lifecycle = super::lifecycle::enter_action_frame();
    let outcome = attempt(state, events);
    match &outcome {
        Ok(_) => lifecycle.commit_into_parent(),
        Err(_) => {
            lifecycle.discard();
            *state = snapshot;
            events.truncate(events_from);
        }
    }
    outcome
}

/// CR 117.2e + CR 608.2c: what a departure leaves owed to the action that
/// caused it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum DepartureResume {
    /// No interrupted resolution needs the caller's convergence boundary.
    Settled,
    /// CR 117.2e + CR 608.2c + CR 117.5: a resolution under way when the departure
    /// began has not been settled as an action, and no player has priority while it
    /// is unsettled. The caller resumes any remaining tail and settles the action
    /// before any player receives priority
    /// (`engine::settle_owed_boundary_after_departure`): the final part, then
    /// state-based actions, then the triggers the departure left queued. This is owed
    /// even when reconciliation already finished the tail and retired its owner.
    /// Reported when the departure settled or ended an interrupted resolution's
    /// pending work, when it canceled the current replacement-choice pause of a
    /// parked zone-change owner, or when it completed and delivered a
    /// choose-all-then-act unless poll (CR 101.4 + CR 800.4f). The poll completes
    /// either because its last chooser left, or because another player's departure
    /// staled the chooser's open prompt (the pick pool emptied, or the branch set
    /// changed) and the remaining choices were walked without a prompt (CR 608.2d).
    ResolutionTail,
    /// CR 117.5 + CR 704.3 + CR 603.3b: the departure completed (or reversed)
    /// a cast/activation announcement, or took the announced spell out of the
    /// game (CR 800.4a), so the wait is a `Priority` whose
    /// boundary is unperformed: the state-based actions, then the triggered
    /// abilities. `events_from` is the first event no collector has claimed: the
    /// departure collected everything before it once (CR 603.10a, CR 603.2c).
    /// Produced only by a concession (`DepartureTriggers::CollectedByDeparture`).
    AnnouncementTail { events_from: usize },
}

impl DepartureResume {
    /// CR 117.5 + CR 704.3 + CR 603.3b: where the caller's post-action pipeline
    /// scan must start, or `None` when no boundary is owed. The announcement
    /// completion carries its own absolute start; a resolution tail starts at
    /// the caller's settlement point.
    pub(crate) fn owed_scan_start(self, resolution_tail_from: usize) -> Option<usize> {
        match self {
            Self::Settled => None,
            Self::ResolutionTail => Some(resolution_tail_from),
            Self::AnnouncementTail { events_from } => Some(events_from),
        }
    }

    /// CR 603.3b + CR 117.5: combine the boundaries two reconcilers classified
    /// in one departure. Precedence is by what is owed, not by arrival order:
    /// an announcement completion owns the earliest scan start (the
    /// completion's own unclaimed events), a resolution tail the settlement
    /// point, and `Settled` nothing. Two announcement tails keep the earlier
    /// start. Scanning from the earlier start is safe because the pipeline skips
    /// occurrences a collector already claimed (CR 603.2c).
    pub(crate) fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Settled, other) => other,
            (this, Self::Settled) => this,
            (
                Self::AnnouncementTail { events_from },
                Self::AnnouncementTail {
                    events_from: other_from,
                },
            ) => Self::AnnouncementTail {
                events_from: events_from.min(other_from),
            },
            (this @ Self::AnnouncementTail { .. }, _) => this,
            (_, other @ Self::AnnouncementTail { .. }) => other,
            (Self::ResolutionTail, Self::ResolutionTail) => Self::ResolutionTail,
        }
    }
}

/// CR 603.2 + CR 603.6c: who collects the triggered abilities a departure's own
/// events trigger. Every route collects them exactly once, through the same
/// look-back authority (CR 603.10a): the departure latches the observers as
/// they were immediately before it, and the collection matches its look-back
/// events against them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DepartureTriggers {
    /// The caller collects once its own batch is complete: a loss by
    /// state-based action (CR 704.5a), after the whole state-based-action event
    /// is stamped as one simultaneous event (CR 704.3), or by an effect
    /// (CR 104.3e). The departure hands back the latched observers
    /// ([`DepartureOutcome::looked_back`]) and the caller's later scans find the
    /// departure's events claimed.
    ScannedByCaller,
    /// [`Self::ScannedByCaller`] inside a post-action pass in progress, which
    /// places the waiting queue at its own settle (CR 117.5).
    PlacedByPass,
    /// The departure queues its own triggers (a concession, CR 104.3a);
    /// a resumed family's ordinary pipeline must not scan that prefix again.
    CollectedByDeparture,
}

/// CR 800.1 + CR 800.4a: what a player's leaving the game does to the game's
/// objects. Chosen once per departure batch by [`ObjectDeparture::for_game`];
/// every step that moves, removes, reveals or re-controls an object because a
/// player left consults it, so a game applies one policy to all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ObjectDeparture {
    /// CR 800.4a, in a multiplayer game (CR 800.1), which can continue after a
    /// player leaves (CR 800.4): the leaver's face-down conspiracies are
    /// revealed (CR 702.106e), the objects they own leave the game (with the
    /// planar handoff of CR 901.10 and the end of the Archenemy subsystem),
    /// effects giving them control of objects end, stack objects they control
    /// that are not cards cease to exist, and what they still control is exiled.
    LeaveTheGame,
    /// CR 800.1 + CR 104.2a / CR 104.3a / CR 104.4a: in a game that began with
    /// two players, a player's leaving ends the game, and "a game ends
    /// immediately" (CR 104.1). CR 800.4a is a multiplayer rule, so none of its
    /// steps run: every object of every zone stays where it was, under the
    /// control it had, when the game ended. The face-down conspiracies are
    /// revealed once, by the end-of-game reveal (CR 702.106e).
    StayWhereTheGameEnded,
}

impl ObjectDeparture {
    fn for_game(state: &GameState) -> Self {
        // CR 800.1: "A multiplayer game is a game that begins with more than two
        // players." `state.players` keeps every seat the game began with,
        // departed ones included, so a game that began with three players keeps
        // the CR 800.4a departure when it is down to two.
        if state.players.len() > 2 {
            Self::LeaveTheGame
        } else {
            Self::StayWhereTheGameEnded
        }
    }
}

/// CR 800.1 + CR 104.1: true when a game that began with two players has ended
/// through player elimination, so CR 800.4a departure cleanup does not run and
/// every object (including a resolving spell or ability) stays where it stood
/// when the duel ended.
pub(crate) fn preserves_terminal_duel_board(state: &GameState) -> bool {
    state.game_end.is_some() && !state.eliminated_players.is_empty() && state.players.len() <= 2
}

/// CR 104.1 + CR 405.2 + CR 608.2g + CR 107.3a + CR 800.4:
/// A resolving stack entry that can still be projected back onto the terminal
/// duel stack once its execution carrier retires.
pub(crate) fn resolving_entry_is_restorable_to_stack(
    state: &GameState,
    entry: &crate::types::game_state::StackEntry,
) -> bool {
    match entry.kind {
        crate::types::game_state::StackEntryKind::Spell { .. } => state
            .objects
            .get(&entry.id)
            .is_some_and(|obj| obj.zone == Zone::Stack),
        crate::types::game_state::StackEntryKind::ActivatedAbility { .. }
        | crate::types::game_state::StackEntryKind::TriggeredAbility { .. }
        | crate::types::game_state::StackEntryKind::KeywordAction { .. } => true,
        crate::types::game_state::StackEntryKind::CombatDamage { .. } => false,
    }
}

/// What a departure leaves owed to its caller: the surviving resolution's tail
/// (CR 117.2e), and, on a route where the caller collects, the look-back
/// collection of the departure's own triggers.
#[must_use]
pub(crate) struct DepartureOutcome {
    pub(crate) resume: DepartureResume,
    pub(crate) looked_back: Option<LookedBackDeparture>,
    /// CR 601.2h: a spell and its caster, if the departure left one of its costs unpayable.
    pub(crate) unpayable_cast: Option<(PlayerId, Box<PendingCast>)>,
}

/// CR 603.10a + CR 603.2c: a departure's look-back collection, held by a caller
/// that collects once its batch is complete.
pub(crate) struct LookedBackDeparture {
    observers: super::triggers::ImmediatelyBeforeObservers,
    first_event: usize,
    departure_end: usize,
}

impl LookedBackDeparture {
    /// Where the departure's own events end in the action buffer.
    pub(crate) fn departure_end(&self) -> usize {
        self.departure_end
    }

    /// CR 603.10a + CR 603.3a: queue the triggers the departure's events
    /// trigger, matching its look-back events against the observers latched
    /// before it, and claim the occurrences (CR 603.2c) so no later scan of the
    /// buffer collects the departure again under its live controllers. The
    /// triggers wait in `deferred_triggers` for the caller's normal settlement
    /// (CR 603.3b). CR 104.1: nothing triggers once the game is over, and
    /// CR 800.4d: a trigger whose controller left is retired. Returns how many
    /// contexts it queued, which are the last that many of `deferred_triggers`.
    ///
    /// `batch_end` ends the simultaneous event the departure belongs to: for a
    /// state-based-action loss, the end of that check's iteration, whose other
    /// departures from the battlefield happened with it (CR 704.3) and are
    /// collected and claimed in this same pass; for an effect's loss, the
    /// departure's own end ([`Self::departure_end`]).
    pub(crate) fn collect(
        self,
        state: &mut GameState,
        events: &[GameEvent],
        batch_end: usize,
    ) -> usize {
        let batch_end = batch_end.clamp(self.departure_end, events.len());
        if matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
            return 0;
        }
        // CR 800.4d: what was already waiting for a player who left is retired first,
        // so the contexts queued below are exactly the tail.
        prune_deferred_triggers_for_eliminated_players(state);
        let queued_before = state.deferred_triggers.len();
        super::triggers::collect_departure_triggers_into_deferred(
            state,
            &events[..batch_end],
            self.first_event,
            Some((self.observers, self.departure_end, batch_end)),
        );
        state.deferred_triggers.len() - queued_before
    }
}

/// CR 810.8a: a living loss root departs first, followed by its living
/// shared-life teammates. A seat already out of the game adds no departure.
pub(crate) fn living_loss_departure_seats(
    state: &GameState,
    root: PlayerId,
) -> impl Iterator<Item = PlayerId> + '_ {
    players::is_alive(state, root)
        .then_some(root)
        .into_iter()
        .flat_map(move |root| {
            let teammates = super::topology::has_shared_life(state, root)
                .then(|| players::teammates(state, root))
                .into_iter()
                .flatten()
                .filter(move |&seat| players::is_alive(state, seat));
            std::iter::once(root).chain(teammates)
        })
}

pub(crate) fn eliminate_players(
    state: &mut GameState,
    losses: &BTreeMap<PlayerId, BTreeSet<LossReason>>,
    departure_triggers: DepartureTriggers,
    events: &mut Vec<GameEvent>,
) -> DepartureOutcome {
    let mut resume = DepartureResume::Settled;
    let mut unpayable_cast = None;
    let first_event = events.len();
    let first_record = state.zone_changes_this_turn.len();
    // CR 117.2e + CR 117.5: reconciliation may finish and retire an interrupted
    // owner, but cannot discharge the caller's final-part/SBA/trigger boundary.
    // Latch that authority before payment retirement or replacement settlement.
    let interrupted_resolution = state.resolving_stack_entry.is_some()
        || state.resolution_stack.active_zone_change_owner_is_parked();
    // CR 800.4a + CR 117.2e: retain the original zone-owner pause even if its
    // replacement or staged reconciler consumes the owner below.
    let live_zone_change_pause = state
        .pending_replacement
        .is_some()
        .then(|| state.resolution_stack.active_zone_change_owner_pause())
        .flatten();
    // CR 734: the CR 800.4a stack step is batch-scoped over the whole
    // `leaving_set` (below), so each player's own leave node is collected here
    // — in elimination order, never via the `HashSet` — for
    // `remove_stack_objects_controlled_by_leaving_players` to re-install around
    // that player's own sweep.
    let mut leave_nodes: Vec<(PlayerId, RulesExecutionNodeRef)> = Vec::new();
    // CR 117.3c + CR 608.2g: who has priority again if this departure ends the
    // play under way, and what a cast that ends owes. Read while the spell's
    // card, whose permission tells a cast from priority from one a resolving
    // effect offered, is still in the game.
    let announcer = super::casting::interrupted_play_recipient(state);
    let cast_under_way = super::casting::cast_under_way(state);
    let mut abandoned_announcement = DepartureResume::Settled;
    // Departure order: each listed living player in seat order, then the
    // teammates it folds in.
    let mut leaving: Vec<(PlayerId, BTreeSet<LossReason>)> = Vec::new();
    let mut record = |player: PlayerId, reasons: &BTreeSet<LossReason>| match leaving
        .iter_mut()
        .find(|(seat, _)| *seat == player)
    {
        Some((_, recorded)) => recorded.extend(reasons),
        None => leaving.push((player, reasons.clone())),
    };

    for (&player, reasons) in losses {
        for seat in living_loss_departure_seats(state, player) {
            record(seat, reasons);
        }
    }
    let leaving_set: HashSet<PlayerId> = leaving.iter().map(|&(player, _)| player).collect();
    // CR 800.4a: leaving reveals nothing and makes nobody forget a card, so who knows the
    // leavers' hidden cards is read before the departure changes anything, once for everybody
    // who leaves together.
    let audiences = if !leaving_set.is_empty()
        && ObjectDeparture::for_game(state) == ObjectDeparture::LeaveTheGame
    {
        // The resolution that caused the losses shares this buffer, so a reveal that killed its
        // owner is in it.
        let just_revealed: HashSet<ObjectId> = super::engine::publicly_revealed(state, events, 0)
            .into_iter()
            .flatten()
            .collect();
        super::visibility::departing_card_audiences(state, &leaving_set, &just_revealed)
    } else {
        HashMap::new()
    };
    let (cast_answers, trigger_answers, copy_answers) = if leaving_set.is_empty() {
        (None, None, None)
    } else {
        (
            capture_cast_target_answers(state),
            super::engine::capture_pending_trigger_target_answers(state),
            super::effects::copy_choice::capture_copy_target_answers(state),
        )
    };
    // CR 608.2d: which offered objects are what the open choice asks for, before any effect ends.
    let asked_for = super::engine_resolution_choices::offered_as_asked_for(state);
    let fanout_labels = (!leaving_set.is_empty())
        .then(|| fanout_mode_labels(state))
        .flatten();
    super::game_record::record_departure(state, &leaving, losses);
    // CR 104.3: every leaving player loses the game. Emitted inside
    // `events[first_event..]`, which a concession's own trigger collection
    // scans (CR 603.2).
    events.extend(
        leaving
            .iter()
            .map(|(player_id, reasons)| GameEvent::PlayerLost {
                player_id: *player_id,
                reasons: reasons.clone(),
            }),
    );

    // CR 800.4a: a staged resolution-payment descriptor is a continuation
    // owned by its payer/root owner. Retire it before the leave sweep when that
    // owner departs; an unrelated player's concession must leave the payment
    // live for its surviving owner. `GameAction::Concede` reaches this normal
    // elimination path rather than the payment transcript authority.
    let abandoned_payment = if let Some(owner) = state
        .payment_transaction
        .as_ref()
        .map(|transaction| transaction.owner)
    {
        if leaving_set.contains(&owner) {
            super::payment_transaction::abandon_for_owner_departure(state, owner)
        } else {
            None
        }
    } else {
        None
    };

    // CR 800.4a: a parked unless payment leaves with the players leaving: with
    // the controller of the ability it settles, or with the payer of the legs
    // or instructions still owed.
    super::engine_payment_choices::retire_parked_unless_payment_of_departing_players(
        state,
        &leaving_set,
    );
    // CR 800.4a + CR 400.7: so does an accepted entry payment parked behind a
    // leg's replacement choice, with the player who accepted it or the owner
    // of the entering object.
    super::engine_payment_choices::retire_parked_entry_payment_of_departing_players(
        state,
        &leaving_set,
    );
    // CR 800.4a + CR 605.3b: so does a mana ability that already added its mana and waits
    // in a later instruction. The prompt it was used from comes back first, so the code
    // below treats the departure as one at that prompt.
    super::mana_abilities::retire_departed_produced_activation(state, &leaving_set);

    // CR 800.4a: elimination can remove frozen stack entries and a session's
    // canonical representative. Restore the pre-overlay preferences before
    // `do_eliminate` removes the departing player's own state, so teardown
    // cannot later resurrect an eliminated seat's auto-pass preference.
    if !leaving_set.is_empty() {
        // CR 117.4 + CR 800.4a: an unmaterialized Resolve All run captures an
        // exact auto-pass baseline. Restore it while every departing seat's
        // preference is still present; the established elimination cleanup then
        // removes only the entries that belong to players leaving the game.
        super::turn_control::invalidate_resolve_all_consent_for_topology_change(state);
        super::engine::take_and_restore_stack_resolution_session(state);
    }
    let object_departure = ObjectDeparture::for_game(state);
    // CR 121.6b: whether a leaver is asked inside a substitute in work that goes on,
    // read while the leavers' objects are still on the stack.
    let left_inside_surviving_work = state
        .waiting_for
        .acting_player()
        .is_some_and(|chooser| leaving_set.contains(&chooser))
        && super::replacement::departed_choice_sits_in_surviving_work(state, &leaving_set);
    let interrupted_replacement =
        super::engine_replacement::capture_replacement_before_departure(state, &leaving_set);
    let staged_optional_sacrifice_decline =
        stage_resolution_optional_sacrifice_decline_for_departing_payer(
            state,
            &leaving_set,
            object_departure,
            events,
        );

    // CR 800.4a + CR 608.2n: the instant or sorcery whose resolution is under
    // way — its final part still owed, or run and parked on a question of its
    // own — and who controls it as the departures begin, captured before the
    // sweeps below move it off the stack.
    let paused_spell = super::stack::resolving_instant_or_sorcery_on_stack(state).map(|entry| {
        (
            entry.id,
            super::stack::stack_object_controller(state, entry),
        )
    });

    let interrupted_ordinary_search = state
        .pending_scoped_library_search
        .is_none()
        .then(|| {
            state
                .active_search_decision_controls
                .iter()
                .find(|(_, decision)| {
                    leaving_set.contains(&decision.searched_zone_owner)
                })
                .map(|(&searcher, _)| {
                    let split = match &state.waiting_for {
                        WaitingFor::SearchChoice { player, split, .. } if *player == searcher => {
                            split.clone()
                        }
                        _ => state.pending_search_found_batch.as_ref().and_then(|batch| {
                            if batch.searcher != searcher {
                                return None;
                            }
                            match &batch.continuation {
                                crate::types::game_state::PendingSearchFoundContinuation::Standard {
                                    split,
                                } => split.clone(),
                                crate::types::game_state::PendingSearchFoundContinuation::Scoped => {
                                    None
                                }
                            }
                        }),
                    };
                    (searcher, split)
                })
        })
        .flatten();

    // CR 800.4a + CR 726.4 (Matt R7-F3): the designation holder AT DEPARTURE,
    // captured before any `do_eliminate` runs succession. The control-effect
    // prune below judges a designation-anchored transient by the recipient it
    // was actually giving control to — reading the live designation after
    // succession would see the successor and wrongly keep an effect that was
    // giving the leaver control.
    let pre_elimination_monarch = state.monarch;
    // CR 603.10a + CR 603.3a: the observers of the departure as they were
    // immediately before it. The leaving players' objects leave the game in the
    // same event that ends their control effects (CR 800.4a); a look-back
    // ability reads its source as it was immediately before that event, so an
    // observer a leaving player stole triggers under that player and is retired
    // with them (CR 800.4d) rather than handed to its owner.
    // CR 603.10a + CR 603.3a: a merged permanent's component child still holds
    // departures its announcing owner has not collected. They happened before
    // these players leave, so their abilities trigger now, under the observers
    // and controllers the game has before the departure.
    if !leaving_set.is_empty() {
        super::triggers::collect_delegated_departures_before_a_player_leaves(state);
    }
    let mut looked_back_observers = (!leaving_set.is_empty())
        .then(|| super::triggers::ImmediatelyBeforeObservers::latch(state));

    if object_departure == ObjectDeparture::LeaveTheGame
        && state.departed_owned_objects_rules == DepartedOwnedObjectsRules::LeaveTheGame
        && !leaving_set.is_empty()
    {
        // CR 800.4a: the leavers' cards go, but not what other players copy from them.
        super::effects::cast_copy_of_card::copy_cards_of_leaving_players(state, &leaving_set);
    }

    for &(player, _) in &leaving {
        leave_nodes.push((
            player,
            do_eliminate(
                state,
                player,
                &leaving_set,
                object_departure,
                &audiences,
                events,
            ),
        ));
    }

    if leaving.is_empty() {
        return DepartureOutcome {
            resume,
            looked_back: None,
            unpayable_cast: None,
        };
    }
    mark_left_game_departures_simultaneous(state, events, first_event, first_record);
    let departure_end = events.len();

    match object_departure {
        ObjectDeparture::LeaveTheGame => {
            // CR 800.4a: after ALL owned objects have left, end control effects the leaving
            // players control and exile anything still under a leaver's control.
            // Runs ONCE over the full `leaving_set` — the retain+sweep scope is
            // what makes a co-leaver's steal of a survivor's object revert
            // instead of being over-exiled.
            end_control_effects_for_leaving_players(
                state,
                &leaving_set,
                pre_elimination_monarch,
                events,
            );

            // CR 800.4a, third and fourth steps, in the rule's own order: "Then,
            // if that player controlled any objects on the stack not represented
            // by cards, those objects cease to exist. Then, if there are any
            // objects still controlled by that player, those objects are exiled."
            // Both run AFTER the first two steps — the owned-object exiles inside
            // `do_eliminate` and the control-effect end directly above — which is
            // why this cannot live in `do_eliminate`.
            let caster_returned = remove_stack_objects_controlled_by_leaving_players(
                state,
                &leave_nodes,
                announcer,
                events,
            );
            if let Some(cast) = cast_under_way {
                park_abandoned_cast(state, cast, caster_returned);
            }
            if caster_returned && announcer.is_some() {
                // CR 117.5 + CR 704.3: a player receives priority again, so state-based
                // actions and waiting triggers are owed first.
                abandoned_announcement = DepartureResume::AnnouncementTail {
                    events_from: events.len(),
                };
            }
            if state
                .abandoned_cast
                .as_ref()
                .is_some_and(|cast| !players::is_alive(state, cast.caster))
            {
                state.abandoned_cast = None;
            }
            retire_suppressors_of_controlled_sources_that_left(state, &leaving_set);
        }
        // CR 800.1 + CR 104.1: the departure ended a two-player game. No control
        // effect ends and nothing leaves the stack or the battlefield.
        ObjectDeparture::StayWhereTheGameEnded => {}
    }
    // CR 800.4a: the departure's own object sweep ends here; the settlements
    // below can resume instructions that move objects of their own.
    let sweep_end = events.len();

    // CR 800.4a + CR 101.4: A player that leaves during an APNAP unless poll
    // neither answers nor remains an eligible future chooser. Preserve the
    // aggregate for the surviving seats, advancing past a departed current
    // prompt instead of leaving a serialized choice owned by a non-player.
    // CR 608.2m: the source's controller leaving does not end the poll — the
    // instruction has started to resolve and continues fully; the surviving
    // payers still answer and their recorded sacrifices are made, and the
    // tokens owed to a departed controller are not created (CR 800.4b).
    // CR 104.1 + CR 800.4: in a duel, the departure ends the game immediately,
    // so neither unless poll settles effects before `check_game_over`.
    let (token_unless_poll, scoped_unless_poll) = match object_departure {
        ObjectDeparture::LeaveTheGame => {
            let token_unless_poll = match state.pending_player_scope_unless_payment.take() {
                Some(mut pending) => {
                    pending
                        .remaining_players
                        .retain(|player| !leaving_set.contains(player));
                    if !leaving_set.contains(&pending.current_player) {
                        state.pending_player_scope_unless_payment = Some(pending);
                        super::engine_resolution_choices::DepartureSettlement::NotSettled
                    } else {
                        // The departed prompt contributes no new decline, but earlier
                        // surviving decliners still owe the source controller one
                        // aggregate token batch. The poll's own authority asks the next
                        // seat or settles, so `waiting_for` cannot retain this
                        // eliminated player's stale prompt.
                        match crate::game::engine_payment_choices::continue_token_unless_payment_after_departure(
                            state, pending, events,
                        ) {
                            Ok(settlement) => settlement,
                            Err(error) => {
                                tracing::error!(%error, "token unless payment was not settled after a departure");
                                debug_assert!(
                                    false,
                                    "token unless payment was not settled after a departure: {error}"
                                );
                                super::engine_resolution_choices::DepartureSettlement::NotSettled
                            }
                        }
                    }
                }
                None => super::engine_resolution_choices::DepartureSettlement::NotSettled,
            };

            // CR 800.4a + CR 101.4 + CR 608.2m: reconcile an open player-scope unless
            // poll before the generic dead-actor repoint below: a departed seat makes
            // no further choice and pays nothing, the surviving seats' answers stand,
            // and the next surviving seat is asked (or the poll settles). A departed
            // controller's instruction has started to resolve and goes on resolving.
            let scoped_unless_poll = match crate::game::scoped_unless_poll::reconcile_departures(
                state,
                &leaving_set,
                events,
            ) {
                Ok(settlement) => settlement,
                Err(error) => {
                    tracing::error!(%error, "player-scope unless poll was not reconciled after a departure");
                    debug_assert!(
                        false,
                        "player-scope unless poll was not reconciled after a departure: {error}"
                    );
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                }
            };
            (token_unless_poll, scoped_unless_poll)
        }
        ObjectDeparture::StayWhereTheGameEnded => (
            super::engine_resolution_choices::DepartureSettlement::NotSettled,
            super::engine_resolution_choices::DepartureSettlement::NotSettled,
        ),
    };

    // CR 704.3 + CR 104.4a: a SINGLE game-over check after all simultaneous
    // eliminations — so a finish where every remaining player lost at once
    // resolves to a draw (`winner: None`) rather than a spurious winner.
    check_game_over(state, events);

    // CR 800.4f + CR 118.12 + CR 608.2d: a departed optional-effect chooser's
    // open "may" prompt is settled as a decline before the departure's own
    // trigger collection below, so the surviving controller's rider (Risk
    // Factor: "If that player doesn't, you draw three cards") runs and any
    // trigger it causes is collected with the departure's events. Without it,
    // the generic dead-actor repoint inside the block below would give priority
    // with the optional-effect frame still parked.
    // CR 104.1: nothing is settled once the game has ended.
    if !matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
        // CR 800.4f + CR 605.3a + CR 605.4a: an offer whose payer left while a
        // mana ability they activated at it was unfinished (its own question,
        // a triggered mana ability it raised, a cost paused at a replacement
        // choice) returns to that payer first, so it is settled here (or by
        // the departed-seat settlement below) like any offer a departed payer
        // left open.
        super::engine_payment_choices::return_departed_payer_to_optional_offer(state);
        settle_departed_optional_effect_choice_after_departure(state, events);
    }

    // CR 704.3 + CR 104.4a: read the game-over result of the departure — and of
    // the settled decline above, whose rider can itself end the game.
    let game_over_winner = match &state.waiting_for {
        WaitingFor::GameOver { winner } => Some(*winner),
        _ => None,
    };

    // CR 603.2 + CR 603.3b: queue what the departure triggered with whatever else
    // waits to be put on the stack; the pruning below drops any whose controller
    // left (CR 800.4d) and the drain puts the rest on the stack together. CR 104.1:
    // once the game is over, nothing triggered goes on the stack.
    if departure_triggers == DepartureTriggers::CollectedByDeparture && game_over_winner.is_none() {
        // CR 800.4a + CR 603.2: the control changes this departure's layer
        // passes derived (a "for as long as" control duration that ended with
        // its departed source) are part of what it collects.
        super::layers::publish_layer_control_changes(state, events);
        super::triggers::collect_unclaimed_triggers_into_deferred(
            state,
            events,
            first_event,
            looked_back_observers
                .take()
                .map(|observers| (observers, departure_end, departure_end)),
        );
    }

    // CR 603.3b + CR 800.4a: Always resolve in-flight trigger-ordering work
    // when players leave — including lethal combat damage that ends the game
    // (issue #1350). Previously this ran only when the game continued, leaving
    // `pending_trigger_order` / `deferred_triggers` orphaned on `GameOver`.
    prune_pending_trigger_order(state);
    prune_deferred_triggers_for_eliminated_players(state);

    if let Some(winner) = game_over_winner {
        super::engine_replacement::retire_replacement_at_game_over(state, interrupted_replacement);
        if staged_optional_sacrifice_decline.is_some()
            || state.active_mutate_merge_frame().is_some()
            || super::effects::deal_damage::is_damage_decision(&state.waiting_for)
        {
            // CR 104.1: route terminal carrier retirement through the shared
            // finished-game boundary so any duel spell still on the stack is
            // restored with its position and paid facts before the carrier ends.
            retire_finished_game_resolution(state);
        }
        retire_finished_game_triggers(state);
        // CR 104.1: the game is over; no owner arrangement is owed to a finished game.
        state.pending_mass_library_order_choice = None;
        // CR 104.1: the game is over; no player-scope sacrifice is owed to a finished game.
        state.pending_player_scope_sacrifice_choice = None;
        // CR 104.1: nor is a player-scope return owed to a finished game.
        state.pending_player_scope_choice = None;
        // CR 104.1: nor is a choose-all-then-act unless poll.
        state.pending_simultaneous_unless = None;
        // CR 104.1: nor is a player-scope unless poll.
        state.pending_player_scope_unless_payment = None;
        state.pending_player_scope_unless_punishment = None;
        if let Some(phase) = state
            .pending_phase_transition_progress
            .as_ref()
            .map(|progress| progress.next_phase)
        {
            super::turns::abandon_phase_begin_choice(state, phase);
        }
        // CR 104.1: nor are draw-step queues owed to a finished game.
        state.pending_team_draw_step.clear();
        state.pending_draw_step_teams.clear();
        state.set_waiting_for(WaitingFor::GameOver { winner });
    } else {
        // CR 800.4a + CR 701.21a: the replacement settlement below can resume a
        // sacrifice batch parked on a CR 616.1 choice, so the batch is pruned to
        // the players and members still in the game before it can be consulted.
        super::effects::prune_paused_player_scope_sacrifice(state);
        // CR 800.4a + CR 616.1: preserve the current proposal through the whole
        // departure transaction, then refresh candidates and authority before
        // any drain or generic dead-actor priority fallback can advance it.
        let replacement_settlement =
            match super::engine_replacement::settle_replacement_after_departure(
                state,
                interrupted_replacement,
                events,
            ) {
                Ok(settlement) => settlement,
                Err(EngineError::SpellCastReversed { player, pending }) => {
                    unpayable_cast = Some((player, pending));
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                }
                Err(error) => {
                    tracing::error!(%error, "parked replacement was not reconciled after a departure");
                    debug_assert!(
                        false,
                        "parked replacement was not reconciled after a departure: {error}"
                    );
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                }
            };
        // CR 121.6b + CR 117.2e: finish the draw a departed chooser left in flight; the
        // resolution it belongs to is then owed its remaining instructions.
        if left_inside_surviving_work
            && matches!(
                replacement_settlement,
                super::engine_resolution_choices::DepartureSettlement::NotSettled
            )
        {
            match super::engine_replacement::finish_work_a_departed_choice_left(
                state,
                &leaving_set,
                events,
            ) {
                Ok(super::engine_resolution_choices::DepartureSettlement::Settled) => {
                    resume = DepartureResume::ResolutionTail;
                }
                Ok(super::engine_resolution_choices::DepartureSettlement::NotSettled) => {}
                Err(error) => {
                    tracing::error!(%error, "a surviving player's work was not finished after a departure");
                    debug_assert!(
                        false,
                        "a surviving player's work was not finished after a departure: {error}"
                    );
                }
            }
        }
        // CR 800.4a + CR 608.2m + CR 800.4g/800.4h: once every departure,
        // control-effect end and stack removal above has settled, reconcile an
        // active per-player zone choice against the final set of living
        // players. The resolution keeps going: order candidates and the pending
        // pool are recomputed, and a choice whose maker left goes to the player
        // the rules name. Runs before the generic dead-actor repoint below,
        // which would otherwise hand priority on while leaving the frame
        // parked. Acts only when that frame owns `waiting_for`; a refusal is
        // reported and leaves the frame parked rather than guessing.
        if let Err(refusal) =
            super::effects::choose_from_zone::reconcile_per_player_choice_after_departure(
                state, events,
            )
        {
            tracing::error!(%refusal, "per-player zone choice was not reconciled after a departure");
        }

        reconcile_table_quality_choice(state);

        // CR 800.4a + CR 101.4 + CR 401.4: an open owner library arrangement is
        // reconciled with the players and objects still in the game — a departed
        // owner's cards left with them, and a member exiled with its departed
        // controller is gone — so the next owner chooses, or the arrangement
        // completes, moving what is collected or nothing, and its resolution
        // continues (CR 608.2c). When the arranger an instruction named has left
        // with cards still to arrange, the object's controller, or the next
        // player in turn order after them, elects another player to arrange them
        // (CR 800.4g + CR 800.4h). Runs after every departure sweep and before the
        // generic dead-actor repoint, which would otherwise strand the
        // resolution behind unrelated priority (CR 117.2e).
        let owner_arrangement =
            match super::engine_resolution_choices::settle_owner_library_arrangement_after_departure(
                state,
                events,
                departure_triggers,
            ) {
                Ok(settlement) => settlement,
                Err(error) => {
                    tracing::error!(%error, "owner library arrangement was not reconciled after a departure");
                    debug_assert!(
                        false,
                        "owner library arrangement was not reconciled after a departure: {error}"
                    );
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                }
            };

        // CR 800.4a + CR 400.7: an open look-at prompt (`DigChoice`) drops the
        // looked-at cards that left their library with a departed owner, and an
        // emptied prompt is answered so its resolution continues (CR 609.3 +
        // CR 608.2c). Runs before the generic dead-actor repoint.
        if let Err(error) = super::engine_resolution_choices::settle_dig_choice_after_departure(
            state,
            events,
            departure_triggers,
        ) {
            tracing::error!(%error, "look-at prompt was not reconciled after a departure");
            debug_assert!(
                false,
                "look-at prompt was not reconciled after a departure: {error}"
            );
        }

        // CR 800.4a + CR 101.4 + CR 608.2m (+ CR 616.1): an open player-scope
        // sacrifice ("each player sacrifices…") is reconciled with the players and
        // objects still in the game — a departed player chooses and sacrifices
        // nothing, a collected member that left is not sacrificed, and the current
        // chooser chooses among what they control now — so the walk goes on, the
        // collected batch is sacrificed, or a batch whose CR 616.1 chooser left
        // resumes. Runs after every departure sweep, before
        // `drain_or_clear_deferred_triggers_after_elimination` (which places the
        // triggers it queued, CR 603.3) and before the generic dead-actor repoint.
        let player_scope_sacrifice =
            match super::engine_resolution_choices::settle_player_scope_sacrifice_after_departure(
                state,
                events,
                departure_triggers,
            ) {
                Ok(settlement) => settlement,
                Err(error) => {
                    tracing::error!(%error, "player-scope sacrifice was not reconciled after a departure");
                    debug_assert!(
                        false,
                        "player-scope sacrifice was not reconciled after a departure: {error}"
                    );
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                }
            };

        // CR 800.4a + CR 101.4 + CR 608.2m: an open player-scope return ("each
        // player returns a permanent they control…") or discard ("each opponent
        // discards a card") is reconciled the same way: a departed player chooses
        // and moves nothing, a collected pick that left its zone is not moved,
        // and the walk goes on or the collected batch is delivered.
        let had_cleanup_collection = state
            .pending_cleanup_discards
            .as_ref()
            .is_some_and(|batch| !batch.choices.is_empty());
        let player_scope_choice =
            match super::engine_resolution_choices::settle_player_scope_choice_after_departure(
                state,
                events,
                departure_triggers,
            ) {
                Ok(settlement) => settlement,
                Err(error) => {
                    tracing::error!(%error, "player-scope return was not reconciled after a departure");
                    debug_assert!(
                        false,
                        "player-scope return was not reconciled after a departure: {error}"
                    );
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                }
            };
        // CR 704.3 + CR 514.3a: completing cleanup inside a caller-owned
        // departure does not authorize an elimination-local trigger drain.
        let caller_owns_completed_cleanup = had_cleanup_collection
            && state.pending_cleanup_discards.is_none()
            && departure_triggers != DepartureTriggers::CollectedByDeparture;

        // CR 800.4a + CR 800.4f + CR 101.4: an open choose-all-then-act unless poll is
        // reconciled with the players still in the game. A delivered poll leaves its
        // resolution's tail to this departure's caller (`DepartureResume::ResolutionTail`).
        let simultaneous_unless =
            match super::engine_resolution_choices::settle_simultaneous_unless_after_departure(
                state, events,
            ) {
                Ok(resume) => resume,
                Err(error) => {
                    tracing::error!(%error, "simultaneous unless poll was not reconciled after a departure");
                    debug_assert!(
                        false,
                        "simultaneous unless poll was not reconciled after a departure: {error}"
                    );
                    DepartureResume::Settled
                }
            };

        // CR 800.4a + CR 608.2d + CR 608.2m: an open resolution-time object choice
        // ("choose a creature you control") stored its candidates when it was
        // raised. The departure removed the leaving player's objects and ended
        // their control effects, so the choice is re-offered against the objects
        // eligible now, put to the controller a reverted spell has now
        // (CR 109.5), or settled (one or no candidate left, or the chooser
        // left) and the resolution's remaining instructions run. Runs before
        // `drain_or_clear_deferred_triggers_after_elimination`, which places the
        // triggers those instructions queued (CR 603.3), and before the generic
        // dead-actor repoint, which would otherwise give priority while the
        // resolution is unfinished (CR 117.2e).
        let resolution_object_choice =
            match super::engine_resolution_choices::settle_resolution_object_choice_after_departure(
                state, events,
            ) {
                Ok(settlement) => settlement,
                Err(error) => {
                    tracing::error!(%error, "resolution object choice was not reconciled after a departure");
                    debug_assert!(
                        false,
                        "resolution object choice was not reconciled after a departure: {error}"
                    );
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                }
            };

        let entry_attack_choice =
            match super::engine_resolution_choices::settle_entry_attack_choice_after_departure(
                state, events,
            ) {
                Ok(settlement) => settlement,
                Err(error) => {
                    tracing::error!(%error, "entry attack choice was not reconciled after a departure");
                    debug_assert!(
                        false,
                        "entry attack choice was not reconciled after a departure: {error}"
                    );
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                }
            };
        let entry_blocking_choice =
            match super::engine_resolution_choices::settle_entry_blocking_choice_after_departure(
                state, events,
            ) {
                Ok(settlement) => settlement,
                Err(error) => {
                    tracing::error!(%error, "entry blocking choice was not reconciled after a departure");
                    debug_assert!(
                        false,
                        "entry blocking choice was not reconciled after a departure: {error}"
                    );
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                }
            };

        // CR 800.4a + CR 608.2d + CR 609.3: an open resolution-time player choice
        // ("choose a different opponent") stored its options when it was raised.
        // The departed player is no longer one that can be chosen: the prompt is
        // re-offered without them, or, when none remains, the impossible choice
        // does nothing and the resolution's remaining instructions run. Placed
        // with the object-choice reconciliation above, for the same reasons.
        let resolution_player_choice =
            match super::engine_resolution_choices::settle_player_choice_after_departure(
                state, events,
            ) {
                Ok(settlement) => settlement,
                Err(error) => {
                    tracing::error!(%error, "resolution player choice was not reconciled after a departure");
                    debug_assert!(
                        false,
                        "resolution player choice was not reconciled after a departure: {error}"
                    );
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                }
            };

        // CR 800.4a + CR 701.38a + CR 800.4g: an open vote carries its whole
        // unresolved tally, ballot ledger and voter queue on its prompt. A
        // departed voter casts no ballot; a departed controller's spell goes on
        // under its controller now, and choices left without a "you" go to a
        // substitute; permanents that left can no longer be voted for. Placed
        // before the zone-choice settlement below, which prunes the candidates of
        // a ballot this reseats, and before the generic dead-actor repoint, which
        // would otherwise discard that state.
        let vote_choice = match super::engine_resolution_choices::settle_vote_choice_after_departure(
            state,
            events,
            departure_triggers,
        ) {
            Ok(settlement) => settlement,
            Err(error) => {
                tracing::error!(%error, "vote was not reconciled after a departure");
                debug_assert!(false, "vote was not reconciled after a departure: {error}");
                super::engine_resolution_choices::DepartureSettlement::NotSettled
            }
        };

        // CR 800.4a: The departed holders' libraries no longer take part.
        if let WaitingFor::LibraryTopArrangement { chooser, mut sets } = state.waiting_for.clone() {
            sets.retain(|set| !leaving_set.contains(&set.holder));
            if sets.is_empty() {
                state.set_waiting_for(WaitingFor::Priority { player: chooser });
                resume = DepartureResume::ResolutionTail;
            } else {
                state.set_waiting_for(WaitingFor::LibraryTopArrangement { chooser, sets });
            }
        }

        // CR 800.4a + CR 101.4 + CR 608.2m: a player bound to a "may" offer or an
        // up-to zone choice (a seat of an "each player …" instruction or a single bound
        // player) who left while that choice was open makes no
        // choice; the walk goes on for the players still in the game. Runs after every
        // departure sweep and before the generic dead-actor repoint, which would
        // otherwise give priority while the resolution is unfinished (CR 117.2e).
        let departed_seat_zone_choice =
            match super::engine_resolution_choices::settle_departed_seat_zone_choice_after_departure(
                state,
                events,
                departure_triggers,
            ) {
                Ok(settlement) => settlement,
                Err(error) => {
                    tracing::error!(%error, "departed seat's zone choice was not reconciled after a departure");
                    debug_assert!(
                        false,
                        "departed seat's zone choice was not reconciled after a departure: {error}"
                    );
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                }
            };
        let departed_seat_optional_offer =
            match super::engine_resolution_choices::settle_departed_seat_optional_offer_after_departure(
                state,
                events,
                departure_triggers,
            ) {
                Ok(settlement) => settlement,
                Err(error) => {
                    tracing::error!(%error, "departed seat's optional offer was not reconciled after a departure");
                    debug_assert!(
                        false,
                        "departed seat's optional offer was not reconciled after a departure: {error}"
                    );
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                }
            };
        // CR 800.4a + CR 400.7 + CR 608.2d + CR 609.3: an open zone choice whose
        // chooser is still in the game (Expropriate's money ballot whose voter
        // left) loses the candidates this departure moved out of their zone. It
        // is re-offered with the rest, or, with none left, answered with nothing
        // chosen so the resolution goes on (the next ballot). Placed with the
        // departed-seat settlements above, for the same reasons.
        let zone_choice_candidates =
            match super::engine_resolution_choices::settle_zone_choice_candidates_after_departure(
                state,
                events,
                first_event..sweep_end,
                departure_triggers,
            ) {
                Ok(settlement) => settlement,
                Err(error) => {
                    tracing::error!(%error, "zone choice was not reconciled after a departure");
                    debug_assert!(
                        false,
                        "zone choice was not reconciled after a departure: {error}"
                    );
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                }
            };

        // CR 800.4a + CR 608.2d: an open choice among listed objects (what to copy, a card in a
        // revealed hand) is offered again on the board as it is now, and is skipped if nothing is left.
        let departed =
            super::engine_resolution_choices::moved_by_departure(&events[first_event..sweep_end]);
        let departed_candidates =
            if state.departed_owned_objects_rules == DepartedOwnedObjectsRules::LeaveTheGame {
                match super::engine_resolution_choices::settle_departed_candidates_after_departure(
                    state,
                    &departed,
                    asked_for.as_ref(),
                    events,
                    departure_triggers,
                ) {
                    Ok(settlement) => settlement,
                    Err(error) => {
                        tracing::error!(%error, "a choice was not reconciled after a departure");
                        debug_assert!(
                            false,
                            "a choice was not reconciled after a departure: {error}"
                        );
                        super::engine_resolution_choices::DepartureSettlement::NotSettled
                    }
                }
            } else {
                super::engine_resolution_choices::DepartureSettlement::NotSettled
            };
        // CR 117.2e + CR 117.5: state-based actions and the abilities that triggered on what went on
        // are owed before any player has priority, also if no resolution was under way (a land
        // that enters as a copy).
        if departed_candidates == super::engine_resolution_choices::DepartureSettlement::Settled
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            resume = DepartureResume::ResolutionTail;
        }

        // CR 118.3 + CR 800.4a: an open choice of what to sacrifice or return for an unless
        // cost is offered again too, or the cost is unpaid if what is left can't pay it.
        let unless_selection =
            if state.departed_owned_objects_rules == DepartedOwnedObjectsRules::LeaveTheGame {
                match super::engine_payment_choices::settle_unless_selection_after_departure(
                    state, &departed, events,
                ) {
                    Ok(settlement) => settlement,
                    Err(error) => {
                        tracing::error!(
                            %error,
                            "unless selection was not reconciled after a departure"
                        );
                        debug_assert!(
                            false,
                            "unless selection was not reconciled after a departure: {error}"
                        );
                        super::engine_resolution_choices::DepartureSettlement::NotSettled
                    }
                }
            } else {
                super::engine_resolution_choices::DepartureSettlement::NotSettled
            };

        // CR 117.2e + CR 608.2c + CR 117.5: a delivered choose-all-then-act poll leaves
        // its resolution's tail owed; the caller resumes it and settles the action.
        if simultaneous_unless == DepartureResume::ResolutionTail {
            resume = DepartureResume::ResolutionTail;
        }

        if let Some(frame) = staged_optional_sacrifice_decline {
            state.push_optional_effect_frame(frame);
            if let Err(error) =
                super::engine_payment_choices::handle_optional_effect_choice(state, false, events)
            {
                tracing::error!(%error, "staged optional sacrifice decline failed after a departure");
                debug_assert!(
                    false,
                    "staged optional sacrifice decline failed after a departure: {error}"
                );
            }
        }

        // CR 800.4j: a phase transition held on a departed player's choice is resumed for
        // the players still in the game before the triggers below are put on the stack.
        super::turns::resume_abandoned_phase_transition(state, events);

        // CR 800.4a: If the active `WaitingFor` was waiting on any
        // newly-eliminated player, advance to `Priority` for the next living
        // player so the game does not deadlock waiting on a player who has left.
        // CR 103.5: For simultaneous mulligan states, prune eliminated players
        // from the pending list. If the list becomes empty, advance the flow
        // by emitting MulliganStarted-equivalent transition state.
        prune_mulligan_pending(state, events);

        if let Some((searcher, split)) = interrupted_ordinary_search {
            if state
                .pending_search_found_batch
                .as_ref()
                .is_some_and(|batch| batch.searcher == searcher)
            {
                state.pending_search_found_batch = None;
                if state.pending_replacement.as_ref().is_some_and(|pending| {
                    matches!(
                        pending.proposed,
                        crate::types::proposed_event::ProposedEvent::SearchFound {
                            searcher: pending_searcher,
                            ..
                        } if pending_searcher == searcher
                    )
                }) {
                    state.pending_replacement = None;
                    state.replacement_may_cost_paused = false;
                }
                if state
                    .active_batch_delivery()
                    .and_then(|pending| pending.completion.as_ref())
                    .is_some_and(|completion| {
                        matches!(
                            completion,
                            crate::types::game_state::BatchCompletion::SearchFoundZoneDelivery {
                                ..
                            }
                        )
                    })
                {
                    state
                        .take_active_batch_delivery()
                        .expect("eliminated search batch must own the active frame");
                }
            }
            if let Err(error) =
                super::engine_resolution_choices::settle_search_after_zone_owner_elimination(
                    state, searcher, split, events,
                )
            {
                debug_assert!(false, "ordinary search elimination resume failed: {error}");
            }
        }

        // CR 800.4a + CR 101.4: if the departing player owned the current
        // scoped-search acceptance/selection prompt, continue the already
        // pruned APNAP cursor instead of replacing it with unrelated priority.
        if let Err(error) =
            super::effects::scoped_library_search::resume_after_elimination(state, events)
        {
            debug_assert!(false, "scoped search elimination resume failed: {error}");
        }
        super::effects::finish_player_scope_reveal_if_complete(state, events);

        let cleared_spell_copy_prompt =
            super::effects::copy_choice::reconcile_staged_spell_copy_batch_after_departure(
                state,
                &leaving_set,
            );

        // CR 800.4a + CR 115.7d + CR 800.4g: replay a live or staged copy's
        // choices before the generic dead-actor repoint. Only a fresh cast
        // proved to have no legal announcement can be abandoned.
        use super::effects::copy_choice::{
            reconcile_copy_target_walk_after_departure, CopyDepartureStep,
        };
        let copy_recovery_unproved =
            match reconcile_copy_target_walk_after_departure(state, copy_answers.as_ref()) {
                Ok(Some(CopyDepartureStep::Advance(walk, step))) => {
                    if let Err(error) =
                        super::engine::apply_copy_walk_step(state, &walk, step, events)
                    {
                        tracing::error!(%error, "a proved copy announcement failed to advance");
                        true
                    } else {
                        false
                    }
                }
                Ok(Some(CopyDepartureStep::Abandon(walk))) => {
                    if let Err(error) = super::engine::abandon_copy_walk(state, &walk, events) {
                        tracing::error!(%error, "an unannounceable copy was not abandoned");
                    }
                    false
                }
                Ok(None) => false,
                Err(error) => {
                    tracing::error!(%error, "copy announcement recovery could not be proved");
                    true
                }
            };

        // CR 104.3a + CR 800.4a + CR 115.7d: an open choice of new targets for a
        // spell or ability is offered again from the board the departure left,
        // before the generic dead-actor repoint. When no legal target is left to
        // offer the instruction ends there, and the resolution still owes its
        // remaining instructions and its final part (CR 608.2c + CR 608.2n).
        let retarget_choice =
            super::effects::change_targets::reconcile_retarget_prompt_after_departure(
                state,
                events,
                paused_spell.map(|(_, controller)| controller),
            );

        // CR 800.4f + CR 805.6 + CR 118.12: an in-progress collective
        // tap-creatures payment is reconciled with the surviving heroes
        // (pruned session, next contributor, or explicit settlement) before
        // the generic dead-actor repoint below, which would otherwise
        // discard the session and strand the resolving chain.
        if let Err(error) = super::costs::reconcile_team_tap_payment_after_departure(state, events)
        {
            debug_assert!(false, "team tap payment elimination resume failed: {error}");
        }

        // CR 800.4a: a staged batch's surviving members, groups and
        // prompt are reconciled after every departure sweep and before the
        // generic dead-actor repoint, which would otherwise strand a
        // batch-owned arrangement prompt or drop a surviving delivery. The
        // reconciliation reports whether the departure itself settled the
        // instruction, so the resolving-spell retirement below can tell a
        // settled instruction from an abandoned unanswered one.
        let staged_event_start = events.len();
        let staged_batch_settlement =
            match super::zone_pipeline::reconcile_staged_batch_after_departure(state, events) {
                Ok(settlement) => settlement,
                Err(error) => {
                    tracing::error!(%error, "staged batch delivery was not reconciled after a departure");
                    debug_assert!(
                        false,
                        "staged batch delivery was not reconciled after a departure: {error}"
                    );
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                }
            };
        if departure_triggers == DepartureTriggers::CollectedByDeparture
            && matches!(
                staged_batch_settlement,
                super::engine_resolution_choices::DepartureSettlement::Settled
            )
        {
            // CR 603.2c + CR 603.7b: final staged settlement already claimed
            // ordinary population events; its unclaimed tail and delayed
            // observers still belong to this exact, appended segment.
            super::triggers::collect_unclaimed_triggers_into_deferred(
                state,
                events,
                staged_event_start,
                None,
            );
        }

        // CR 800.4a: move the carried priority recipient before a rebuilt
        // trigger announcement can complete and consume it.
        if let Some(recipient) = state.pending_trigger_construction_priority_recipient {
            if !players::is_alive(state, recipient) {
                state.pending_trigger_construction_priority_recipient =
                    Some(players::next_player_in_turn_order(state, recipient));
            }
        }

        // CR 603.3d + CR 800.4a: rebuild a trigger's unfinished target
        // declaration after every departure reconciler and before repointing
        // the dead actor. If it cannot be completed, drop the trigger here.
        // For a modal trigger, the drain still places observers queued at mode
        // choice (CR 603.3b + CR 603.3c).
        let carried_recipient = drop_unanswerable_pending_trigger_target_prompt_after_departure(
            state,
            events,
            trigger_answers.as_ref(),
        );
        // CR 601.2c + CR 800.4a: a cast still announcing targets has the same
        // problem when the departure changed its legal set (a permanent
        // reverted to its owner's control, or one left the game). Rebuild the
        // prompt here — still before the dead-actor repoint below, which would
        // otherwise discard it.
        let announcement_resume = if departure_triggers == DepartureTriggers::CollectedByDeparture
            && matches!(
                state.waiting_for,
                WaitingFor::ChooseAnnouncingOpponent { .. }
            ) {
            reconcile_cast_announcing_election_after_departure(state, events)
        } else {
            rebuild_cast_target_selection_prompt_after_departure(
                state,
                events,
                cast_answers.as_ref(),
            )
        };
        if let Some(labels) = fanout_labels {
            restore_rebuilt_fanout_mode_labels(state, labels);
        }

        let pile_event_start = events.len();
        let private_pile_settlement =
            super::effects::separate_piles::private_library::reconcile_departure(state, events);
        if departure_triggers == DepartureTriggers::CollectedByDeparture
            && private_pile_settlement
                == super::engine_resolution_choices::DepartureSettlement::Settled
        {
            super::triggers::collect_unclaimed_triggers_into_deferred(
                state,
                events,
                pile_event_start,
                None,
            );
        }

        super::merge::reconcile_mutate_choice(state, events);
        // CR 800.4a + CR 118.3: the departure may have removed the permanent a turn-up
        // announcement names, the control effect that let its chooser turn it up, or the
        // mana it needs. The prompt is derived again from the surviving board; when the
        // turn-up is no longer possible, nothing was paid and the chooser is back at
        // priority.
        let mut retired_turn_up = DepartureResume::Settled;
        if let WaitingFor::PayAmountChoice {
            player,
            resource:
                PayableResource::Mana {
                    turn_face_up: Some(source),
                    ..
                },
            ..
        } = &state.waiting_for
        {
            let player = *player;
            let rederived = source
                .is_current(state)
                .then(|| super::morph::begin_turn_face_up(state, player, source.object_id).ok())
                .flatten();
            if let Some(prompt) = rederived {
                state.set_waiting_for(prompt);
            } else {
                state.set_waiting_for(WaitingFor::Priority { player });
                // CR 117.5 + CR 704.3: a player receives priority again, so state-based
                // actions and waiting triggers are owed first.
                retired_turn_up = DepartureResume::AnnouncementTail {
                    events_from: events.len(),
                };
            }
        }

        // CR 800.4a + CR 800.4d + CR 800.4g: reconcile an open outside-game
        // search or subset-choice prompt (`Stage 1`, `Stage 1.5` opponent
        // election, or `Stage 2` revealed-subset pick) before the generic
        // dead-actor repoint below: drop the prompt if the pool owner left,
        // prune departed Stage 1.5 candidates (collapsing to Stage 2 on 1), or
        // re-offer Stage 2 to a surviving opponent per CR 800.4g.
        let outside_game_subset =
            super::engine_resolution_choices::settle_outside_game_subset_after_departure(
                state, events,
            );

        // CR 608.2g: the caller settles the offer the abandoned cast owes, unless a question
        // outlived the cast.
        if state.abandoned_cast.is_some()
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            resume = DepartureResume::ResolutionTail;
        }

        // CR 805.10b + CR 800.4a: staged shares die with their owners, and
        // surviving shares must still be valid on the post-departure board (a
        // stolen creature leaves with its departed owner per CR 800.4a, and
        // targets can depart too). Reconcile on EVERY departure while the
        // attack declaration is open — not only when the prompt holder leaves —
        // so later merged validation can never wedge on stale ids.
        if matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. }) {
            // CR 613.1: flush layers first so ended control-changing effects
            // are reflected before judging surviving shares, and drop any
            // cached attacker-target support from the pre-departure board.
            state.cached_attack_target_support = None;
            super::layers::flush_layers(state);
            let departed: Vec<PlayerId> = state
                .staged_attack_declarations
                .keys()
                .copied()
                .filter(|player| !players::is_alive(state, *player))
                .collect();
            for player in &departed {
                state.staged_attack_declarations.remove(player);
            }
            let living_team: Vec<PlayerId> = super::combat::active_attacking_team(state)
                .into_iter()
                .filter(|player| players::is_alive(state, *player))
                .collect();
            let holder = state.waiting_for.acting_player();
            if let Err(reason) = super::combat::validate_surviving_staged_shares(state) {
                reopen_staged_attack_declaration(state, &living_team, reason);
            } else if !living_team.is_empty()
                && super::combat::next_attacking_player_to_declare_attackers(state).is_none()
            {
                // Nobody still owes a share: complete the attack instead of
                // re-prompting a seat that may not submit.
                match super::engine_combat::commit_staged_attack_declaration(state, events) {
                    Ok(waiting) => state.set_waiting_for(waiting),
                    Err(error) => {
                        // Unsalvageable as merged (a requirement died with the
                        // departed): reopen so the survivors rebuild, exactly
                        // as a failed multi-share completion does, with the
                        // failure reason attached so the recovery is explained.
                        let reason = match error {
                            EngineError::InvalidAction(message) => message,
                            other => format!("{other:?}"),
                        };
                        reopen_staged_attack_declaration(state, &living_team, reason);
                    }
                }
            } else {
                // The declaration is team-owned on a shared-team turn: the
                // holder's living teammates jointly declare, so the holder's
                // departure re-parks on the next teammate — even before the
                // first share stages, and even down to one unstaged
                // survivor. A holder with no living teammate owned the
                // prompt alone, so the legacy dead-holder handling below
                // advances past it instead of inventing a fresh
                // declaration — a combat prompt can never be left parked
                // outside combat.
                let holder_has_living_teammate = holder.is_some_and(|waiting_pid| {
                    players::teammates(state, waiting_pid)
                        .into_iter()
                        .any(|mate| players::is_alive(state, mate))
                });
                if (!state.staged_attack_declarations.is_empty()
                    || !departed.is_empty()
                    || holder_has_living_teammate)
                    && (!departed.is_empty()
                        || holder.is_some_and(|waiting_pid| !players::is_alive(state, waiting_pid)))
                {
                    // A share left, the holder died, or the team still owes
                    // the declaration: re-park on the next unstaged declarer
                    // with fresh valid ids (departed creatures excluded). A
                    // live prompt nothing disturbed is untouched.
                    if let Some(next) =
                        super::combat::next_attacking_player_to_declare_attackers(state)
                    {
                        state.set_waiting_for(super::combat::build_declare_attackers_waiting_for(
                            state, next,
                        ));
                    }
                }
            }
        }

        if let Some(waiting_pid) = state.waiting_for.acting_player() {
            let preserve_copy = copy_recovery_unproved
                && matches!(state.waiting_for, WaitingFor::CopyRetarget { .. });
            if !preserve_copy && !players::is_alive(state, waiting_pid) {
                let next = players::next_player(state, waiting_pid);
                let owed = match state.waiting_for {
                    // CR 805.10b: staged shares are reconciled on every
                    // departure above (not only a dead holder), which also
                    // completes the attack when nobody still owes a share —
                    // so by the time a dead holder reaches this match there
                    // is nothing left to prune or complete here.
                    // CR 509.1 + CR 805.10d + CR 509.2a: the remaining defending players still
                    // declare blockers, and once none remains the declaration completes.
                    WaitingFor::DeclareBlockers { .. } => {
                        super::engine_combat::next_blocker_or_finish_declaration(state, events)
                            .map(Some)
                            .unwrap_or_else(|error| {
                                debug_assert!(
                                    false,
                                    "blocker declaration completion failed after a departure: {error}"
                                );
                                None
                            })
                    }
                    // CR 510.2 + CR 805.10f: the remaining assignments are announced before
                    // combat damage is dealt, with no priority in between.
                    WaitingFor::AssignCombatDamage { .. }
                    | WaitingFor::AssignBlockerDamage { .. } => {
                        super::combat_damage::resolve_combat_damage(state, events)
                    }
                    _ => None,
                };
                state.set_waiting_for(owed.unwrap_or(WaitingFor::Priority { player: next }));
            }
        }

        // CR 800.4a + CR 118.3 + CR 608.2d: losing objects or changing control
        // can change which costs the surviving payer can pay. An open optional
        // choice still allows declining even if no payment remains.
        if let WaitingFor::ResolutionOptionalPaymentChoice {
            player, source_id, ..
        } = state.waiting_for
        {
            if let Some(costs) = state.live_optional_payment_options(player, source_id) {
                state.set_waiting_for(WaitingFor::ResolutionOptionalPaymentChoice {
                    player,
                    source_id,
                    costs,
                });
            }
        }

        // CR 104.3a + CR 121.2c + CR 121.2d + CR 805.6a: if a departing player
        // abandoned an interactive draw-step substitute (such as Abundance's
        // land/nonland or bottom-order prompt after accepting its replacement),
        // there is no pending replacement record to settle. Retire their
        // abandoned front draw and continue the draw-step queue so remaining
        // players/teams still draw before draw-step priority is granted to the
        // active player (CR 504.2 + CR 117.3a + CR 800.4j).
        if state.phase == crate::types::phase::Phase::Draw
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
            && !state.pending_team_draw_step.is_empty()
            && state.resolution_stack.is_empty()
            && state.pending_replacement.is_none()
        {
            state.set_waiting_for(WaitingFor::Priority {
                player: super::engine::living_priority_seat(state),
            });
            let draw_event_start = events.len();
            if let Some(wf) = super::turns::continue_draw_step_queue(state, events) {
                state.set_waiting_for(wf);
            } else if departure_triggers == DepartureTriggers::CollectedByDeparture {
                super::triggers::collect_unclaimed_triggers_into_deferred(
                    state,
                    events,
                    draw_event_start,
                    None,
                );
            }
        }

        // CR 800.4a: a surviving player's keep choice belongs to the ability that flips.
        // Once that ability's controller has left, there is nothing to answer.
        if super::effects::flip_coin::keep_choice_is_orphaned(state, &leaving_set) {
            state.set_waiting_for(WaitingFor::Priority {
                player: super::engine::living_priority_seat(state),
            });
        }

        // CR 800.4a: a coin-flip run parked beneath a prompt this departure ended
        // goes with its controller, and so do the instructions after it. A run whose
        // flipper left ends too, and a surviving controller's next instruction is owed.
        if matches!(state.waiting_for, WaitingFor::Priority { .. })
            && super::effects::flip_coin::abandon_runs_of_departed(state, &leaving_set)
        {
            resume = DepartureResume::ResolutionTail;
        }

        // CR 800.4a + CR 608.2m + CR 608.2n: a paused spell the departure sweeps
        // took off the stack while its controller left. When nothing of its
        // resolution is still live because the departed player's unanswered
        // question was its last instruction, its carrier is retired here as
        // `Eliminated`, and the spell is never reported resolved. An owner
        // arrangement, a player-scope sacrifice, or a staged population the
        // departure itself settled is not that case: the departure
        // answered the question and the settlement ran the remaining instructions,
        // so the carrier, which still owes its final part, is left to the action
        // boundary's final-part convergence, which reports the spell resolved once
        // and then checks state-based actions before any player acts (CR 608.2m +
        // CR 608.2n + CR 704.3). When a surviving player still has one of its
        // instructions to answer, the carrier stays; once those instructions are
        // done, the departed-spell path reports it resolved exactly once. (A spell
        // that reverted to a surviving owner stays on the stack, and its final part
        // puts it into that owner's graveyard.) A parked terminal move has not
        // reported yet; retiring its departed controller cancels that debt.
        if let Some((spell, controller)) = paused_spell {
            if leaving_set.contains(&controller)
                && matches!(
                    owner_arrangement,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    player_scope_sacrifice,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    staged_batch_settlement,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    replacement_settlement,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    player_scope_choice,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    resolution_object_choice,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    entry_attack_choice,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    entry_blocking_choice,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    resolution_player_choice,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    vote_choice,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    private_pile_settlement,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    departed_seat_zone_choice,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    departed_seat_optional_offer,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    zone_choice_candidates,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    departed_candidates,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    scoped_unless_poll,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    token_unless_poll,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    retarget_choice,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                && matches!(
                    outside_game_subset,
                    super::engine_resolution_choices::DepartureSettlement::NotSettled
                )
                // CR 608.2m: a surviving player still owes a poll an answer.
                && state.pending_player_scope_unless_punishment.is_none()
                && state.pending_player_scope_unless_payment.is_none()
                && state
                    .resolving_stack_entry
                    .as_ref()
                    .is_some_and(|entry| entry.id == spell)
                && state
                    .objects
                    .get(&spell)
                    .is_none_or(|object| object.zone != Zone::Stack)
                && super::engine::resolution_instructions_are_done(state)
            {
                super::stack::finish_resolving_stack_entry(
                    state,
                    super::lifecycle::DelayedTerminalDisposition::Eliminated,
                );
                state.resolution_source_relatch = None;
            }
        }

        // CR 800.4a + CR 608.2c: a payer who leaves cannot finish the staged
        // payment, but a surviving ability controller still owns the printed
        // continuation. The transaction descriptor was retired before the
        // leave sweep; resume only its failure tail after all topology cleanup
        // so unconditional siblings see the final living-player set.
        // A retired block split always runs its void path instead: the
        // survivors re-declare from the swept base however the opener left.
        if let Some(transaction) = abandoned_payment.as_ref() {
            if abandoned_payment_continuation_runs(state, transaction) {
                if let Err(error) = super::payment_transaction::resolve_abandoned_continuation(
                    state,
                    transaction,
                    events,
                ) {
                    debug_assert!(false, "abandoned payment continuation failed: {error}");
                }
            }
        }

        // CR 117.2e + CR 608.2c + CR 608.2n + CR 117.5: final classification
        // follows every reconciler, dead-actor repair and abandoned payment.
        // Instruction settlement can have removed the original owner already;
        // it does not pay the caller's convergence debt. A settled phase menu
        // alone is not a resolution, and a surviving prompt keeps its authority.
        let settled_interrupted_resolution = interrupted_resolution
            && ([
                replacement_settlement,
                owner_arrangement,
                player_scope_sacrifice,
                player_scope_choice,
                resolution_object_choice,
                entry_attack_choice,
                entry_blocking_choice,
                resolution_player_choice,
                vote_choice,
                private_pile_settlement,
                departed_seat_zone_choice,
                departed_seat_optional_offer,
                zone_choice_candidates,
                unless_selection,
                staged_batch_settlement,
                scoped_unless_poll,
                token_unless_poll,
                retarget_choice,
                outside_game_subset,
            ]
            .contains(&super::engine_resolution_choices::DepartureSettlement::Settled)
                || super::engine::resolution_instructions_are_done(state)
                || (state.resolving_stack_entry.is_none() && state.resolution_stack.is_empty())
                || abandoned_payment.as_ref().is_some_and(|transaction| {
                    abandoned_payment_continuation_runs(state, transaction)
                }));
        // A canceled member can instead leave its original owner parked with an
        // unpaused tail. A member still paused after its menu cleared stays held.
        let unpaused_zone_tail = live_zone_change_pause.is_some()
            && state.resolution_stack.active_zone_change_owner_is_parked()
            && state
                .resolution_stack
                .active_zone_change_owner_pause()
                .is_none();
        if state.pending_replacement.is_none()
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
            && (settled_interrupted_resolution || unpaused_zone_tail || cleared_spell_copy_prompt)
        {
            resume = DepartureResume::ResolutionTail;
        }
        // CR 117.5 + CR 704.3 + CR 603.3b: only a concession collects the
        // departure's own triggers, so only it can have completed an
        // announcement whose new `Priority` still owes the SBA-and-triggered-
        // abilities boundary. A caller-collected departure hands its events back
        // instead (see `DepartureTriggers`).
        if departure_triggers == DepartureTriggers::CollectedByDeparture {
            resume = resume.merge(announcement_resume);
            if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                resume = resume.merge(retired_turn_up).merge(abandoned_announcement);
            }
        }

        // CR 603.3b + CR 117.5: dispatch a non-convergence-owned queue once,
        // after late reconciliation; a resumed resolution's caller first owes
        // its final part and state-based actions, then places the whole queue.
        if resume == DepartureResume::Settled && !caller_owns_completed_cleanup {
            drain_or_clear_deferred_triggers_after_elimination(state, departure_triggers, events);
            // CR 603.3b + CR 117.3c + CR 117.5: a construction prompt this drain
            // surfaced is the same settled batch continuing — its deferred
            // siblings triggered with the dropped one. The batch's owed priority
            // recipient (the non-active caster of CR 117.3c, or the active player
            // of CR 117.3b) must outlive the drop's cursor clear, so the answer's
            // construction finisher hands priority to it rather than to the
            // trigger's controller; dropping one trigger does not end the batch's
            // priority obligation. Install only on a census prompt: when the tail
            // places without one, the drop already settled the `Priority` above
            // and a live carrier would leak into the next unrelated action (see
            // `finish_trigger_construction_action`).
            if let Some(player) = carried_recipient {
                if super::triggers::is_trigger_construction_prompt(&state.waiting_for) {
                    super::triggers::preserve_trigger_construction_priority_recipient(
                        state, player,
                    );
                }
            }
            // CR 117.3c + CR 117.5 + CR 704.3: this is the last settle a
            // concession owns, so the seat the departure left behind is handed
            // back here (a live pause keeps it for its answer).
            if departure_triggers == DepartureTriggers::CollectedByDeparture {
                super::triggers::finish_departed_settlement_seat(state);
            }
        }
    }
    // CR 800.4a: the departure's events belong to the departure, not to a
    // surviving player's paused announcement.
    super::announcement_triggers::disown_events_through(state, events.len());

    // CR 616.1 + CR 800.4a: the elimination transaction is complete. A
    // component-delivery handoff stays the announcing owner's resume obligation
    // even when that owner retired the delegated member; only a handoff whose
    // owner frame is gone is cleared.
    state
        .resolution_stack
        .retire_orphaned_component_delivery_parent();
    refresh_combat_prompt_after_departure(state);
    // CR 603.10a: the observers latched before the departure go to the caller
    // that collects (`ScannedByCaller`, `PlacedByPass`); `CollectedByDeparture`
    // consumed them above. A finished game triggers nothing (CR 104.1).
    let looked_back = looked_back_observers
        .take()
        .filter(|_| game_over_winner.is_none())
        .map(|observers| LookedBackDeparture {
            observers,
            first_event,
            departure_end,
        });
    DepartureOutcome {
        resume,
        looked_back,
        unpayable_cast,
    }
}

/// CR 800.4a + CR 805.10b: clear every staged share after a departure left
/// them invalid or uncommittable, and re-park the declaration on the first
/// living declarer with the failure reason attached when survivors remain.
fn reopen_staged_attack_declaration(
    state: &mut GameState,
    living_team: &[PlayerId],
    reason: String,
) {
    state.staged_attack_declarations.clear();
    if living_team.is_empty() {
        return;
    }
    let next = super::combat::next_attacking_player_to_declare_attackers(state)
        .expect("a living member remains after clearing");
    let mut waiting = super::combat::build_declare_attackers_waiting_for(state, next);
    if let WaitingFor::DeclareAttackers {
        reopened_reason: slot,
        ..
    } = &mut waiting
    {
        *slot = Some(reason);
    }
    state.set_waiting_for(waiting);
}

/// CR 800.4a + CR 613.1: a departure ends effects an open combat declaration was
/// computed from, so the prompt is rebuilt from the board it left behind.
pub(super) fn refresh_combat_prompt_after_departure(state: &mut GameState) {
    if matches!(
        state.waiting_for,
        WaitingFor::DeclareAttackers { .. } | WaitingFor::DeclareBlockers { .. }
    ) {
        // The final exile sweep or a subsequent state-based action can dirty
        // layers after control reverted. Rebuild even if the actor survived.
        super::layers::flush_layers(state);
        super::combat::refresh_combat_declaration_waiting_for(state);
    }
}

/// CR 103.5 + CR 800.4a: Prune eliminated players from the in-flight
/// mulligan pending list and held declarations. If pruning empties the pending
/// list, the mulligan flow advances (closing the declare round or finishing) —
/// bottoming is now resolved per-entry at the declare point, so there is no
/// separate batch bottoms phase left to advance to.
///
/// This is also the pregame-reconciliation seam for the prompts that precede
/// mulligans: a departed companion chooser (CR 103.2b) is resumed at the walk
/// cursor by `advance_companion_reveal`, and a departed agenda chooser (CR
/// 103.2e) resumes at the agenda step. A departed CR 103.1 chooser passes the
/// choice on (CR 800.4h), and a departed seat leaves the candidates.
fn prune_mulligan_pending(state: &mut GameState, events: &mut Vec<GameEvent>) {
    let alive: HashSet<PlayerId> = state
        .prepaid_mulligan_bottoms
        .keys()
        .copied()
        .filter(|pid| players::is_alive(state, *pid))
        .collect();
    state
        .prepaid_mulligan_bottoms
        .retain(|pid, _| alive.contains(pid));

    match state.waiting_for.clone() {
        WaitingFor::MulliganDecision {
            pending,
            free_first_mulligan,
            declared,
        } => {
            // CR 800.4a: A pruned player whose entry was mid-`BottomCards
            // { then: UseSerumPowder { object_id } }` needs no special
            // cleanup of `object_id` — that reference lives only inside this
            // `MulliganDecisionEntry`. By the time this function runs,
            // `eliminate_players_simultaneously` has already exiled every
            // object the leaving player owned, including the Serum Powder
            // itself. A plain is_alive-filtered removal of the whole entry
            // is sufficient. A held declaration is dropped the same way, and
            // the round still closes for the players who remain.
            let alive: Vec<_> = pending
                .into_iter()
                .filter(|e| players::is_alive(state, e.player))
                .collect();
            let declared: Vec<_> = declared
                .into_iter()
                .filter(|d| players::is_alive(state, d.player))
                .collect();
            let next = super::mulligan::advance_after_decision(
                state,
                alive,
                declared,
                free_first_mulligan,
                events,
            );
            state.set_waiting_for(next);
        }
        // CR 702.139a + CR 800.4a: a player who leaves answers no companion
        // reveal. Resume the seat-order walk (CR 103.2b) from that chooser's
        // cursor: later living seats still get their offers, and the agenda
        // step (CR 103.2e) still follows. Restarting the walk with
        // `check_all_companion_reveals` would re-offer a companion a living
        // player already declined.
        WaitingFor::CompanionReveal { player, .. } if !players::is_alive(state, player) => {
            let next = super::companion::advance_companion_reveal(state, player, events);
            state.set_waiting_for(next);
        }
        // CR 800.4a: a player who leaves answers no agenda prompt; the pregame
        // procedure carries on for the players who remain.
        WaitingFor::SecretAgendaChoice { player, .. } if !players::is_alive(state, player) => {
            // CR 103.2b precedes the CR 103.2e agenda step, so a departure here
            // resumes at the agenda step; the companion walk is already done.
            let next = super::conspiracy::agenda_choices_or_mulligan(state, events);
            state.set_waiting_for(next);
        }
        // CR 800.4a + CR 103.1a: a departed seat is no longer a candidate to take
        // the first turn. The candidates are re-derived from the living side
        // representatives, so a shared-turn side whose representative left is
        // still offered through a living member.
        // CR 800.4h: a departed chooser's choice passes to the next player in turn order.
        WaitingFor::ChooseStartingPlayer { player, .. } => {
            let player = if players::is_alive(state, player) {
                player
            } else {
                players::next_player_in_turn_order(state, player)
            };
            state.set_waiting_for(WaitingFor::ChooseStartingPlayer {
                player,
                candidates: super::topology::turn_representatives(state),
            });
        }
        // CR 121.2d + CR 800.4a + CR 805.2: drop departed seats from a pending
        // team draw-step order prompt; re-derive the deciding representative
        // from the living team (`normalize_shared_turn_recipient`) so the team's
        // primary player retains authority. If fewer than two candidates remain,
        // finalize the team's order and continue draining the draw step.
        WaitingFor::ChooseDrawStepOrder {
            player: _,
            candidates,
            ordered,
        } => {
            let alive_candidates: Vec<PlayerId> = candidates
                .into_iter()
                .filter(|&p| players::is_alive(state, p))
                .collect();
            let alive_ordered: Vec<PlayerId> = ordered
                .into_iter()
                .filter(|&p| players::is_alive(state, p))
                .collect();
            if alive_candidates.len() >= 2 {
                let next_player =
                    super::topology::normalize_shared_turn_recipient(state, alive_candidates[0]);
                state.set_waiting_for(WaitingFor::ChooseDrawStepOrder {
                    player: next_player,
                    candidates: alive_candidates,
                    ordered: alive_ordered,
                });
            } else {
                let mut final_order = alive_ordered;
                final_order.extend(alive_candidates);
                let group = if !state.pending_draw_step_teams.is_empty() {
                    state.pending_draw_step_teams.remove(0)
                } else {
                    final_order.clone()
                };
                state.pending_team_draw_step =
                    super::turns::expand_ordered_draw_group(&final_order, &group);
                state.set_waiting_for(WaitingFor::Priority {
                    player: super::engine::living_priority_seat(state),
                });
                if let Some(wf) = super::turns::advance_draw_step_groups(state, events) {
                    state.set_waiting_for(wf);
                }
            }
        }
        WaitingFor::OpeningHandBottomCards { pending, reason } => {
            let alive: Vec<_> = pending
                .into_iter()
                .filter(|e| players::is_alive(state, e.player))
                .collect();
            if alive.is_empty() {
                state.set_waiting_for(super::mulligan::enter_normal_mulligan_public(state));
            } else {
                state.set_waiting_for(WaitingFor::OpeningHandBottomCards {
                    pending: alive,
                    reason,
                });
            }
        }
        _ => {}
    }
}

/// CR 603.3b + CR 800.4a: Resolve an in-flight trigger-ordering pass when one
/// or more players have left the game. Triggers controlled by eliminated
/// players are dropped (CR 800.4a — abilities they would control are removed
/// from the queue / not placed). Groups for eliminated controllers are
/// auto-resolved with the identity order (an eliminated player makes no
/// choices). If the prompted group is the one being resolved, the
/// `WaitingFor::OrderTriggers` prompt is updated to point at the next-most-AP
/// unordered group; if every group becomes ordered, the pending ordering
/// pass is collapsed and the concatenated queue is stashed in
/// `state.deferred_triggers` so the next drain-site picks it up.
fn prune_pending_trigger_order(state: &mut GameState) {
    let living_players: Vec<PlayerId> = state
        .players
        .iter()
        .filter(|player| !player.is_eliminated)
        .map(|player| player.id)
        .collect();
    let Some(order) = state.pending_trigger_order.as_mut() else {
        return;
    };

    let mut terminal_firings = Vec::new();

    // Drop triggers controlled by eliminated players and auto-resolve
    // eliminated controllers' groups with identity order.
    for group in order.groups.iter_mut() {
        if !living_players.contains(&group.controller) {
            // Identity order = current order; just mark as resolved.
            group.ordered = true;
        }
        // CR 800.4a: even within an alive controller's group, drop any
        // triggers whose own controller is now eliminated (delayed-trigger
        // re-attribution corner case — pre-elimination snapshot may have
        // triggers whose `pending.controller` belongs to a now-dead player).
        let triggers = std::mem::take(&mut group.triggers);
        for context in triggers {
            if living_players.contains(&context.pending.controller) {
                group.triggers.push(context);
            } else {
                terminal_firings.push(context.firing());
            }
        }
        if group.triggers.len() <= 1 {
            group.ordered = true;
        }
    }
    // Drop groups whose controller is gone AND whose triggers were all dropped.
    order.groups.retain(|g| !g.triggers.is_empty());

    // If every group is now ordered, collapse the pending pass and stash
    // the concatenated queue into deferred_triggers so the next drain-site
    // (engine_stack, engine_resolution_choices) flushes it onto the stack.
    if order.groups.iter().all(|g| g.ordered) {
        let order = state.pending_trigger_order.take().expect("present above");
        let triggers: Vec<_> = order.groups.into_iter().flat_map(|g| g.triggers).collect();
        super::triggers::defer_pending(state, triggers);
        // The waiting_for caller below (`acting_player()` is_alive check) will
        // re-point to a living player's Priority since OrderTriggers no longer
        // matches.
    } else {
        // Some groups still need a choice — refresh the OrderTriggers prompt so
        // it points at the next-most-AP unordered group (possibly the same one
        // if its controller is alive).
        if let Some(wf) = super::triggers::build_next_order_triggers_prompt_public(state) {
            state.set_waiting_for(wf);
        }
    }

    for firing in terminal_firings {
        crate::game::lifecycle::record_delayed_terminal(
            firing,
            crate::game::lifecycle::DelayedTerminalDisposition::Eliminated,
        );
    }
}

/// CR 800.4a: Remove deferred triggers controlled by eliminated players.
fn prune_deferred_triggers_for_eliminated_players(state: &mut GameState) {
    let departed: Vec<bool> = state
        .deferred_triggers
        .iter()
        .map(|context| !super::players::is_alive(state, context.pending.controller))
        .collect();
    let withdrawn = super::triggers::withdraw_deferred(state, |index, _| departed[index]);
    let live = super::triggers::retire_departed_controller_contexts(state, withdrawn);
    assert!(
        live.is_empty(),
        "every withdrawn context's controller has left"
    );
}

/// CR 603.3d + CR 115.6 + CR 800.4a: rebuild the live trigger's target walk
/// after a departure. An optional declaration may add no targets, but the
/// whole chain must still admit a legal assignment. Drop the in-construction
/// entry only if the walk cannot be rebuilt or completed.
///
/// A modal trigger already faced its dilemma when choosing modes (CR 603.3c).
/// Its observers matched then (CR 603.2). The finisher records history on
/// placement; the drop path records it instead if the trigger cannot be
/// placed. Releasing construction also lets the departure drain place the
/// queued observers before priority (CR 603.3b).
///
/// Returns the seat the interrupted batch still owes priority, if it carried
/// one: the live recipient, or the next living player in turn order when the
/// recipient itself departed. For a departed non-active recipient, apply the
/// CR 800.4a next-seat handoff to the deferred CR 117.3c grant; CR 800.4j
/// governs a departed active player. `None` when no recipient was scheduled,
/// or when the prompt was merely rebuilt/completed rather than dropped. On
/// drop, clear the carrier and hand the seat back so the caller
/// can re-install it if the same queue's deferred tail opens another prompt.
/// A rebuilt or completed prompt keeps the rebuild/finisher's own routing.
fn drop_unanswerable_pending_trigger_target_prompt_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    answers: Option<&super::engine::PendingTriggerDepartureAnswers>,
) -> Option<PlayerId> {
    let WaitingFor::TriggerTargetSelection { .. } = &state.waiting_for else {
        return None;
    };
    state.pending_trigger_entry?;
    if super::engine::rebuild_pending_trigger_target_selection_prompt(state, events, answers) {
        return None;
    }
    // CR 603.3c + CR 700.2b: removal during target selection does not undo the
    // mode choice or the dilemma already faced.
    let chooser = state
        .pending_trigger
        .as_ref()
        .and_then(|trigger| trigger.ability.context.mode_chooser);
    if let Some(chooser) = chooser {
        super::ability_utils::record_face_dilemma_history(state, chooser);
    }
    super::engine::drop_mid_construction_pending_trigger(state);
    // CR 117.3b + CR 117.3c + CR 117.5: the construction batch has ceased with
    // the dropped entry, but the priority it interrupted is still owed to the
    // player the batch was scheduled to return it to — the active player after a
    // resolution's completion (117.3b), or the non-active player a settled
    // convergence carried (117.3c) — not to the trigger's controller who was
    // answering the target prompt. A recipient who has left is re-pointed by the
    // same turn-order authority the live-recipient repair above uses.
    let recipient = state.pending_trigger_construction_priority_recipient;
    // CR 117.3b + CR 117.3c + CR 117.5: the carrier names whichever grant the
    // settled batch owed — a completed resolution's active-player priority
    // (117.3b) or a non-active caster's own priority (117.3c). The clear is
    // unconditional and happens with the cursors (mirrors the dangling-cursor
    // teardown in `remove_stack_objects_controlled_by_leaving_players`), because
    // a batch that ends here must not leave a durable recipient behind an
    // ordinary `Priority`. The seat is handed back to the caller as this
    // function's return value, so the settled-batch drain can re-install it if
    // the same queue's deferred tail opens another construction prompt.
    state.pending_trigger_construction_priority_recipient = None;
    let next_player = match recipient {
        Some(recipient) if players::is_alive(state, recipient) => recipient,
        Some(recipient) => players::next_player_in_turn_order(state, recipient),
        // CR 117.3b + CR 117.5 + CR 800.4j: with no recipient scheduled the
        // batch settles at an ordinary seam, where the priority the pass hands
        // on is the active player's — or, once the active player has left the
        // game, the next player in turn order still in it. `living_priority_seat`
        // is that single authority; do not hand-roll the alive check here.
        //
        // CR 117.3c: a non-active CASTER's own grant is not recoverable from
        // this state. No durable field records that the batch followed a cast
        // at a priority window, and the pending trigger's `SpellCast` event
        // proves only that the trigger fired on a cast: a spell cast during a
        // resolution (cascade/discover) carries the same event but settles per
        // CR 117.3b. Installing the carried recipient at the ordinary cast seam
        // (`engine_priority`), not inference here, is the fix for that case.
        None => super::engine::living_priority_seat(state),
    };
    state.set_waiting_for(WaitingFor::Priority {
        player: next_player,
    });
    // CR 117.3b + CR 117.3c + CR 117.5: hand the owed seat back. A drop with no
    // carried recipient returns `None`; the ordinary settlement above stands.
    recipient.map(|_| next_player)
}

/// CR 601.2c: only the controller's unpaid spell proposal may reopen elections.
/// CR 734.1 + CR 800.4a: reverse only an unpaid proposal; departure retires
/// the leaving player's stack objects instead.
pub(super) fn owns_unpaid_cast_proposal(
    state: &GameState,
    player: PlayerId,
    pending: &PendingCast,
) -> bool {
    player == pending.ability.controller
        && players::is_alive(state, player)
        && pending.activation_ability_index.is_none()
        && pending.alternative_cost_election != SpellAlternativeCostElection::Legacy
        && state.spell_cast_reversal.as_ref().is_some_and(|reversal| {
            reversal.object_id == pending.object_id
                && reversal.player == player
                && !reversal.cost_mutations
                && !reversal.library_undo_forbidden
        })
        && state.stack.iter().any(|entry| {
            entry.id == pending.object_id
                && entry.source_id == pending.object_id
                && entry.controller == player
                && matches!(entry.kind, StackEntryKind::Spell { ability: None, .. })
        })
}

struct PendingCastDepartureAnswers {
    object_id: ObjectId,
    activation_ability_index: Option<usize>,
    answers: DepartureTargetAnswers,
}

fn capture_cast_target_answers(state: &GameState) -> Option<PendingCastDepartureAnswers> {
    let WaitingFor::TargetSelection {
        pending_cast,
        target_slots,
        selection,
        ..
    } = &state.waiting_for
    else {
        return None;
    };
    Some(PendingCastDepartureAnswers {
        object_id: pending_cast.object_id,
        activation_ability_index: pending_cast.activation_ability_index,
        answers: ability_utils::capture_departure_target_answers(
            state,
            &pending_cast.ability,
            pending_cast.distribute.as_ref(),
            &pending_cast.target_constraints,
            target_slots,
            selection,
        )?,
    })
}

/// CR 800.4g: Reconcile an open election against the board left by a
/// concession. Replace only announcers for choices still owed.
fn reconcile_cast_announcing_election_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> DepartureResume {
    let WaitingFor::ChooseAnnouncingOpponent {
        player,
        pending_cast,
        resume_target_prefix,
        ..
    } = &state.waiting_for
    else {
        return DepartureResume::Settled;
    };
    let player = *player;
    if !owns_unpaid_cast_proposal(state, player, pending_cast) {
        return DepartureResume::Settled;
    }
    let resolution_owned = super::casting::announcement_resolution_live(state, &state.waiting_for);
    if resolution_owned
        && !pending_cast.casting_permission_index.is_some_and(|index| {
            matches!(
                super::casting::resolution_cast_cleanup(
                    state,
                    player,
                    pending_cast.object_id,
                    pending_cast.card_id,
                    index,
                ),
                Ok(Some(_))
            )
        })
    {
        return DepartureResume::Settled;
    }

    let finish_tail = |state: &mut GameState, events: &[GameEvent], events_from, resume| {
        // CR 608.2g + CR 117.3b: the resolution owner owes no caster priority.
        // A Priority tail goes to shared settlement with its event offset; a
        // further prompt retains its wait and defers any unclaimed observers.
        if resolution_owned
            && !matches!(state.waiting_for, WaitingFor::Priority { .. })
            && events_from < events.len()
        {
            super::triggers::collect_unclaimed_triggers_into_deferred(
                state,
                events,
                events_from,
                None,
            );
        }
        resume
    };

    let can_complete = match ability_utils::announcing_target_assignment_exists(
        state,
        &pending_cast.ability,
        pending_cast.distribute.as_ref(),
        &pending_cast.target_constraints,
    ) {
        Ok(can_complete) => can_complete,
        Err(error) => {
            tracing::debug!(%error, "cast announcing election could not be checked after a departure");
            return DepartureResume::Settled;
        }
    };
    if can_complete {
        let candidates = players::choosable_opponents(state, player);
        match candidates.as_slice() {
            [] => return DepartureResume::Settled,
            &[only] => {
                let mut pending = pending_cast.as_ref().clone();
                // Resolve the open vote first. Recovery replays its receipt
                // before deciding what any other group still owes.
                if !super::casting_costs::assign_next_announcing_opponent(
                    &mut pending.ability,
                    only,
                ) {
                    return DepartureResume::Settled;
                }
                let receipt = resume_target_prefix
                    .clone()
                    .unwrap_or_else(ability_utils::KeyedAnnouncingTargetReceipt::empty_recovery);
                let keyed = receipt.answered_count() != 0;
                let events_from = events.len();
                match try_departure_announcement_tail(state, events, |state, events| {
                    super::casting_costs::continue_deferred_target_selection(
                        state,
                        player,
                        pending,
                        Some(receipt),
                        events,
                    )
                }) {
                    Ok(resume) => return finish_tail(state, events, events_from, resume),
                    Err(error) => {
                        tracing::debug!(%error, "cast announcing election could not resume after a departure");
                        if keyed {
                            // Feasibility was checked independently. Unproved
                            // replay is not a reason to discard this proposal.
                            state.edit_waiting_for(|waiting_for| {
                                if let WaitingFor::ChooseAnnouncingOpponent {
                                    candidates: offered,
                                    ..
                                } = waiting_for
                                {
                                    *offered = candidates;
                                }
                            });
                            return DepartureResume::Settled;
                        }
                    }
                }
            }
            _ => {
                state.edit_waiting_for(|waiting_for| {
                    let WaitingFor::ChooseAnnouncingOpponent {
                        candidates: ballot_candidates,
                        resume_target_prefix,
                        ..
                    } = waiting_for
                    else {
                        unreachable!("the announcing election was only inspected");
                    };
                    *ballot_candidates = candidates;
                    resume_target_prefix.get_or_insert_with(
                        ability_utils::KeyedAnnouncingTargetReceipt::empty_recovery,
                    );
                });
                return DepartureResume::Settled;
            }
        }
    }

    // CR 601.2e + CR 734.1: reverse a proposal with no legal assignment.
    // A failed singleton tail also uses the existing completion-failure fallback;
    // the transaction restored the election before handing back the error.
    let pending_cast = state
        .waiting_for
        .pending_cast_ref()
        .expect("the announcing election still owns the proposal")
        .clone();
    if !resolution_owned {
        return cancel_after_failed_rebuild(state, &pending_cast, events);
    }

    let events_from = events.len();
    match try_departure_announcement_tail(state, events, |state, events| {
        super::engine_casting::cancel_pending_cast(state, player, &pending_cast, events)
    }) {
        Ok(resume) => finish_tail(state, events, events_from, resume),
        Err(error) => {
            tracing::error!(%error, "resolution-owned cast election could not be canceled after a departure");
            debug_assert!(
                false,
                "resolution-owned cast election could not be canceled after a departure: {error}"
            );
            DepartureResume::Settled
        }
    }
}

/// CR 800.4g: when there is no rebuilt walk to publish, keep the existing
/// prompt but replace a departed nominee if there is only one eligible
/// opponent. Without a checked walk, any recorded answer prevents restamping.
fn keep_prompt_with_reelected_ability(
    state: &mut GameState,
    mut ability: ResolvedAbility,
) -> DepartureResume {
    let WaitingFor::TargetSelection { selection, .. } = &state.waiting_for else {
        return DepartureResume::Settled;
    };
    if ability_utils::target_selection_has_answers(selection) {
        return DepartureResume::Settled;
    }
    let Some(replacement) =
        super::effects::copy_choice::unambiguous_announcer_replacement(state, ability.controller)
    else {
        return DepartureResume::Settled;
    };
    ability_utils::walk_announced_nodes_mut(&mut ability, &mut |link| {
        if matches!(link.target_chooser, Some(TargetFilter::Opponent))
            && link
                .context
                .announcing_opponent
                .is_some_and(|announcer| !players::is_alive(state, announcer))
        {
            link.context.announcing_opponent = Some(replacement);
        }
    });
    state.edit_waiting_for(|waiting_for| {
        if let WaitingFor::TargetSelection { pending_cast, .. } = waiting_for {
            *pending_cast.ability = ability;
        }
    });
    DepartureResume::Settled
}

/// CR 601.2c + CR 800.4a: Rebuild a live spell/ability target prompt after a
/// departure changed which targets are legal. A departing player's control
/// effects end and the objects it owns leave the game, so a cast still
/// announcing targets can gain a target (a permanent reverts to its owner's
/// control) or lose one. Replay already-decided answers by declaration when
/// their provenance can be proved; otherwise keep the live prompt. Route the
/// next announcement to the rebuilt cursor's chooser (CR 601.2c + CR 115.1).
/// Per-slot labels stay put when the slot shape is unchanged. CR 800.4g:
/// prove which groups still owe choices before restamping a sole nominee or
/// opening a ballot. Park validated answers through any required election.
///
/// Preconditions: `waiting_for` is `TargetSelection` and the pending cast's
/// controller is alive — `abandon_pending_casts` already removed a departing
/// caster's announcement. A rebuild that needs an announced X keeps the existing
/// prompt (CR 107.3a). A rebuild whose required declaration has no legal target
/// left cannot exist (CR 601.2c): the announcement is reversed the same way a
/// `CancelCast` is (CR 734.1). A rebuilt walk with no slot left to answer — every
/// declaration was optional and lost every target — completes through
/// `complete_cast_target_selection` rather than publishing a dead prompt.
fn rebuild_cast_target_selection_prompt_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    answers: Option<&PendingCastDepartureAnswers>,
) -> DepartureResume {
    // Check capture identity before any effect re-election, which can change
    // the chooser but not the declaration address.
    let (mut pending_cast, prompt_mode_labels, answers) = {
        let WaitingFor::TargetSelection {
            pending_cast,
            mode_labels,
            target_slots,
            selection,
            ..
        } = &state.waiting_for
        else {
            return DepartureResume::Settled;
        };
        if !players::is_alive(state, pending_cast.ability.controller) {
            return DepartureResume::Settled;
        }
        let answers = answers
            .filter(|capture| {
                capture.object_id == pending_cast.object_id
                    && capture.activation_ability_index == pending_cast.activation_ability_index
                    && capture.answers.matches_prompt(
                        &pending_cast.ability,
                        pending_cast.distribute.as_ref(),
                        &pending_cast.target_constraints,
                        target_slots,
                        selection,
                    )
            })
            .map(|capture| &capture.answers);
        (pending_cast.clone(), mode_labels.clone(), answers)
    };
    // CR 115.1b + CR 115.1e + CR 601.2c: a spell's elected keyword form
    // declares its own target, even when there is no effect target to replay.
    // An activated ability doesn't inherit its source form's declaration.
    let keyword_slot = if pending_cast.activation_ability_index.is_none() {
        super::casting::keyword_spell_target_slot(
            state,
            pending_cast.object_id,
            pending_cast.ability.controller,
        )
    } else {
        None
    };
    let rebuilt = if let Some(slot) = keyword_slot {
        if slot.legal_targets.is_empty() {
            return cancel_after_failed_rebuild(state, &pending_cast, events);
        }
        // The only answer would already have completed the original walk.
        // Reopen the declaration even if exactly one legal target survives.
        let slots = vec![slot];
        ability_utils::begin_target_selection(&slots, &[]).map(|selection| {
            Some(RebuiltDepartureTargetSelection::Walk {
                slots,
                selection,
                checked_specs: None,
            })
        })
    } else {
        let WaitingFor::TargetSelection { selection, .. } = &state.waiting_for else {
            return DepartureResume::Settled;
        };
        ability_utils::rebuild_target_selection_progress(
            state,
            &pending_cast.ability,
            pending_cast.distribute.as_ref(),
            &pending_cast.target_constraints,
            selection,
            answers,
        )
    };
    let optional_root_fanout = pending_cast.ability.targeting_is_optional()
        && ability_utils::per_player_target_fanout_population(&pending_cast.ability).is_some();
    if optional_root_fanout && matches!(&rebuilt, Ok(Some(_))) {
        if let Err(error) = super::casting_costs::validate_pending_activation_cost_prerequisites(
            state,
            &pending_cast,
        ) {
            tracing::debug!(%error, "fanout activation prerequisites changed after departure");
            return cancel_after_failed_rebuild(state, &pending_cast, events);
        }
    }
    let (mut target_slots, mut selection, checked_specs) = match rebuilt {
        Ok(Some(RebuiltDepartureTargetSelection::Walk {
            slots,
            selection,
            checked_specs,
        })) => (slots, selection, checked_specs),
        Ok(Some(RebuiltDepartureTargetSelection::Empty)) => {
            return complete_rebuilt_cast_target_selection(state, &pending_cast, &[], events);
        }
        Ok(None) => return keep_prompt_with_reelected_ability(state, *pending_cast.ability),
        Err(EngineError::ActionNotAllowed(_))
            if optional_root_fanout
                && matches!(
                    ability_utils::announcing_target_assignment_exists(
                        state,
                        &pending_cast.ability,
                        pending_cast.distribute.as_ref(),
                        &pending_cast.target_constraints,
                    ),
                    Ok(false)
                ) =>
        {
            return cancel_after_failed_rebuild(state, &pending_cast, events);
        }
        Err(error) => {
            match ability_utils::build_target_slots_for_announcement(state, &pending_cast.ability) {
                // CR 107.3a + CR 601.2b: X is announced before targets, so the
                // prompt survives until the controller chooses it.
                Ok(super::ability_utils::TargetSlotBuildOutcome::RequiresChosenX) => {
                    tracing::debug!(
                        %error,
                        "cast target prompt awaits a chosen X after a departure"
                    );
                }
                // CR 115.6 + CR 601.2c: a rebuilt set that still holds a slot (an
                // optional declaration beside a required one) has no legal
                // assignment to install, so the slots stay pre-departure.
                Ok(super::ability_utils::TargetSlotBuildOutcome::Slots(_)) => {
                    tracing::debug!(
                        %error,
                        "cast target prompt could not be rebuilt after a departure"
                    );
                }
                // CR 601.2c + CR 601.2e + CR 734.1: a required declaration lost
                // every legal target, so no rebuilt set exists and the illegal
                // cast returns to the moment before it was proposed. Reverse it as
                // a cancel would.
                Err(build_error) => {
                    tracing::debug!(
                        %error,
                        %build_error,
                        "a required target declaration lost every legal target after a departure"
                    );
                    return cancel_after_failed_rebuild(state, &pending_cast, events);
                }
            }
            return keep_prompt_with_reelected_ability(state, *pending_cast.ability);
        }
    };
    // CR 115.6 + CR 603.3d: `build_target_selection_progress_*` auto-skips
    // optional slots that lost every legal target. A walk already past its last
    // slot has nothing to offer — `ChooseTarget` would answer "No target slot is
    // currently active" — so complete it instead of installing a dead prompt.
    let controller = pending_cast.ability.controller;
    let owed_candidates =
        ability_utils::has_departed_target_announcer(state, &target_slots, &selection)
            .then(|| players::choosable_opponents(state, controller))
            .filter(|candidates| {
                if pending_cast.activation_ability_index.is_some() {
                    // An activation can restamp a sole nominee, but has no ballot.
                    candidates.len() == 1
                } else {
                    owns_unpaid_cast_proposal(state, controller, &pending_cast)
                }
            });
    if let Some(candidates) = owed_candidates {
        let replacement = match candidates.as_slice() {
            [only] => Some(*only),
            [] => return DepartureResume::Settled,
            _ => None,
        };
        match ability_utils::reelect_departed_announcers(
            state,
            &mut pending_cast.ability,
            pending_cast.distribute.as_ref(),
            &target_slots,
            checked_specs.as_deref(),
            &selection,
            replacement,
        ) {
            Ok(true) => {}
            Ok(false) => return DepartureResume::Settled,
            Err(error) => {
                tracing::debug!(%error, "could not prove an owed target announcement");
                return DepartureResume::Settled;
            }
        }
        let receipt = checked_specs.map_or_else(
            ability_utils::KeyedAnnouncingTargetReceipt::empty_recovery,
            |specs| {
                ability_utils::park_announcing_receipt(
                    specs,
                    selection.selected_slots,
                    selection.repair,
                )
            },
        );
        if replacement.is_none() {
            let Some(choice) =
                super::casting_costs::next_announcing_opponent_choice(&pending_cast.ability)
            else {
                return DepartureResume::Settled;
            };
            pending_cast.deferred_target_selection = true;
            state.set_waiting_for(WaitingFor::ChooseAnnouncingOpponent {
                player: controller,
                candidates,
                choice_index: choice.index,
                choice_count: choice.count,
                target_type: choice.target_type,
                pending_cast,
                resume_target_prefix: Some(receipt),
            });
            return DepartureResume::Settled;
        }

        // CR 800.4g: re-derive offers/actors under the sole replacement before
        // publishing the prompt or completing its announcement.
        let restamped = if receipt.answered_count() == 0 {
            ability_utils::rebuild_target_selection_progress(
                state,
                &pending_cast.ability,
                pending_cast.distribute.as_ref(),
                &pending_cast.target_constraints,
                &Default::default(),
                None,
            )
        } else {
            ability_utils::replay_announcing_receipt(
                state,
                &pending_cast.ability,
                pending_cast.distribute.as_ref(),
                &pending_cast.target_constraints,
                &receipt,
            )
        };
        match restamped {
            Ok(Some(RebuiltDepartureTargetSelection::Walk {
                slots,
                selection: progress,
                ..
            })) => {
                target_slots = slots;
                selection = progress;
            }
            Ok(Some(RebuiltDepartureTargetSelection::Empty)) => {
                return complete_rebuilt_cast_target_selection(state, &pending_cast, &[], events);
            }
            Ok(None) => return DepartureResume::Settled,
            Err(error) => {
                tracing::debug!(%error, "could not rebuild the restamped target announcement");
                return DepartureResume::Settled;
            }
        }
    }
    if selection.current_slot >= target_slots.len() {
        return complete_rebuilt_cast_target_selection(
            state,
            &pending_cast,
            &selection.selected_slots,
            events,
        );
    }
    // CR 601.2c + CR 115.1: the rebuilt cursor, not the pre-departure prompt's
    // actor, owns the next announcement.
    let player = super::ability_utils::prompt_actor_for_selection(
        &target_slots,
        selection.current_slot,
        controller,
    );
    // CR 700.2 / CR 601.2b: mode labels are display-only and parallel to the
    // slots; keep the old labels only when the rebuilt slot shape matches.
    let mode_labels = if prompt_mode_labels.len() == target_slots.len() {
        prompt_mode_labels
    } else {
        Vec::new()
    };
    state.set_waiting_for(WaitingFor::TargetSelection {
        player,
        pending_cast,
        target_slots,
        mode_labels,
        selection,
    });
    DepartureResume::Settled
}

/// CR 601.2c + CR 602.2b + CR 115.6: settle a rebuilt target walk that is
/// already complete.
///
/// A departure reconciler cannot propagate an error: the concession that drove
/// it must stand (CR 104.3a), so an `Err` here cannot roll back the whole action
/// the way the action boundary rolls back a rejected `ChooseTarget`. The rebuilt
/// walk has nothing left to answer, so an `Err` cancels the announcement
/// instead — an engine-fallback rollback, not a rules-mandated cancellation:
/// undo everything the partial settlement touched, then return the
/// spell/ability to before it was proposed, with the outcome `CancelCast` has
/// at this prompt.
fn complete_rebuilt_cast_target_selection(
    state: &mut GameState,
    pending_cast: &PendingCast,
    selected_slots: &[Option<TargetRef>],
    events: &mut Vec<GameEvent>,
) -> DepartureResume {
    try_departure_announcement_tail(state, events, |state, events| {
        super::casting_targets::complete_cast_target_selection(
            state,
            pending_cast.clone(),
            selected_slots,
            events,
        )
    })
    .unwrap_or_else(|error| {
        tracing::debug!(
            %error,
            "rebuilt cast target prompt could not complete after a departure"
        );
        cancel_after_failed_rebuild(state, pending_cast, events)
    })
}

/// CR 104.3a: a failing announcement tail can be undone without undoing the
/// concession. Snapshot only when actually running the fallible continuation.
fn try_departure_announcement_tail(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    complete: impl FnOnce(&mut GameState, &mut Vec<GameEvent>) -> Result<WaitingFor, EngineError>,
) -> Result<DepartureResume, EngineError> {
    // CR 117.5 + CR 704.3 + CR 603.3b: the completion's own events are the
    // unclaimed suffix an announcement tail hands to the settlement pipeline.
    let events_from = events.len();
    attempt_or_restore(state, events, |state, events| {
        let waiting_for = complete(state, events)?;
        state.set_waiting_for(waiting_for);
        Ok(())
    })?;
    // CR 117.5 + CR 704.3 + CR 603.3b: the completion left the caster a plain
    // `Priority`, so the caller still owes the boundary this action's ordinary
    // route performs. CR 104.1 + CR 601.2g: a finished game owes none, and an
    // interactive payment or distribution prompt keeps its own later pass.
    if state.game_end.is_none() && matches!(state.waiting_for, WaitingFor::Priority { .. }) {
        Ok(DepartureResume::AnnouncementTail { events_from })
    } else {
        Ok(DepartureResume::Settled)
    }
}

/// CR 104.3a + CR 601.2h + CR 734.1: reverses the cast that a concession left unpayable
/// ([`DepartureOutcome::unpayable_cast`]). `before` is the game before the concession, which
/// isn't undone: the inverse of the cast is rebased on it first.
pub(super) fn reverse_unpayable_cast(
    state: &mut GameState,
    before: &GameState,
    leaver: PlayerId,
    caster: PlayerId,
    pending_cast: &PendingCast,
    events: &mut Vec<GameEvent>,
) -> DepartureResume {
    try_departure_announcement_tail(state, events, |state, events| {
        super::engine_casting::preserve_independent_cast_action(
            state,
            before,
            leaver,
            leaver,
            crate::types::actions::GameAction::Concede { player_id: leaver },
        )?;
        super::engine_casting::prefer_whole_cast_inverse(state);
        super::engine_casting::reverse_pending_cast(state, caster, pending_cast, events)
    })
    .unwrap_or_else(|error| {
        // The payment stays paused, with its choice still open.
        tracing::debug!(%error, "an unpayable cast could not be reversed after a concession");
        DepartureResume::Settled
    })
}

/// CR 601.2c + CR 601.2e + CR 734.1: reverse an announcement whose required
/// target declaration has no legal target left on the surviving board. CR 601.2c
/// cannot be satisfied, and CR 601.2e returns an illegal proposal to the moment
/// before it was made; a departure reconciler cannot propagate the error without
/// undoing the concession (CR 104.3a), so the cast is reversed with the same
/// authority a `CancelCast` uses at this prompt: the announcement's placeholder
/// stack entry is removed, its payments are restored, and the controller
/// receives priority, or the madness or miracle offer the cast came from.
fn cancel_after_failed_rebuild(
    state: &mut GameState,
    pending_cast: &PendingCast,
    events: &mut Vec<GameEvent>,
) -> DepartureResume {
    // CR 117.5 + CR 704.3 + CR 603.3b: the reversal's own events are the
    // unclaimed suffix an announcement tail hands to the settlement pipeline.
    let events_from = events.len();
    let player = pending_cast.ability.controller;
    let waiting_for =
        match super::engine_casting::cancel_pending_cast(state, player, pending_cast, events) {
            Ok(waiting_for) => waiting_for,
            Err(cancel_error) => {
                tracing::debug!(
                    %cancel_error,
                    "canceling the incomplete cast after a departure failed"
                );
                WaitingFor::Priority { player }
            }
        };
    state.set_waiting_for(waiting_for);
    if state.game_end.is_none() && matches!(state.waiting_for, WaitingFor::Priority { .. }) {
        DepartureResume::AnnouncementTail { events_from }
    } else {
        DepartureResume::Settled
    }
}

/// CR 603.3b: If prune collapsed an ordering pass into `deferred_triggers`
/// while `waiting_for` is Priority, dispatch now so phase auto-advance does
/// not skip them (issue #1350).
pub(crate) fn drain_or_clear_deferred_triggers_after_elimination(
    state: &mut GameState,
    departure_triggers: DepartureTriggers,
    events: &mut Vec<GameEvent>,
) {
    // CR 117.5 + CR 603.3b: a post-action pass in progress places its queue whole at its
    // settle to priority.
    if departure_triggers == DepartureTriggers::PlacedByPass
        || state.deferred_triggers.is_empty()
        || state.pending_trigger.is_some()
        || state.pending_trigger_order.is_some()
    {
        return;
    }
    if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
        // CR 603.3 + CR 117.5: abilities that triggered are put on the stack
        // before the next player receives priority. With no resolution in
        // progress, a spell still on the stack is a passive announced object
        // (another player's spell below an abandoned announcement), so the
        // post-announcement settlement authority applies; a live resolution
        // keeps the resolution-safe drain (issue #1793).
        let resolution_live =
            state.resolving_stack_entry.is_some() || !state.resolution_stack.is_empty();
        // CR 603.2c: every route hands down the reducer action's own buffer, and
        // an effect's loss (CR 104.3e) is scanned by the post-action pipeline
        // afterwards, so the drain's window ranges are claimed.
        let settled = if resolution_live {
            super::triggers::drain_on_action_buffer(
                state,
                events,
                super::triggers::drain_deferred_trigger_queue,
            )
        } else {
            super::triggers::drain_on_action_buffer(
                state,
                events,
                super::triggers::drain_deferred_triggers_after_stack_object_announcement,
            )
        };
        if let Some(wf) = settled {
            state.set_waiting_for(wf);
        }
    }
}

/// CR 800.4a: whether a hidden card stays hidden when it leaves the game with its owner. Asked
/// before the move, which ends its face-down status in exile.
fn stays_hidden_when_leaving_game(object: &GameObject) -> bool {
    match object.zone {
        // CR 400.2: the hidden zones.
        Zone::Hand | Zone::Library => true,
        // CR 406.3: a card exiled face down can't be examined. CR 702.143f: a foretold card is
        // revealed to all players when its owner leaves the game.
        Zone::Exile => object.face_down && !object.foretold,
        // CR 708.9: face-down permanents and spells are revealed. CR 702.106e: so are face-down
        // conspiracies, which lie in the command zone.
        Zone::Battlefield | Zone::Stack | Zone::Graveyard | Zone::Command => false,
    }
}

/// CR 800.4a: every object `player` owns leaves the game, regardless of zone.
///
/// Each object's departure runs through the shared zone-move delivery, which records and
/// journals the event the abilities that see it read (CR 603.6c, CR 603.10a). That move names
/// exile, but outside the game is not a zone (CR 400.11), so the object is then removed from
/// the game's zones and from `state.objects` by [`remove_departed_objects_from_game`].
/// Its event records and last-known information still describe it. It is absent from queries
/// over the game's zones (CR 400.11). The leaver's `departed_objects` keep its last record, which
/// is read only while a spell or ability of it is being resolved
/// ([`super::stack::read_departed_objects_while_resolving`]).
///
/// `audiences` names the seats that knew each hidden card before the departure
/// ([`super::visibility::departing_card_audiences`]). A hidden card whose departure does not
/// reveal it ([`stays_hidden_when_leaving_game`]) is marked, and those seats keep knowing it.
fn remove_owned_objects_on_player_left_game(
    state: &mut GameState,
    player: PlayerId,
    audiences: &HashMap<ObjectId, Vec<PlayerId>>,
    events: &mut Vec<GameEvent>,
) {
    // CR 702.26k: phased-out permanents owned by a leaving player also leave the
    // game; zone_object_ids(Battlefield) filters is_phased_in (targeting.rs:2009),
    // so the battlefield leg iterates state.battlefield UNFILTERED.
    let non_battlefield_zones = [
        Zone::Graveyard,
        Zone::Hand,
        Zone::Library,
        Zone::Exile,
        Zone::Command,
        Zone::Stack,
    ];
    // CR 608.2n: an instant or sorcery paused mid-resolution is still an
    // object on the stack until its deferred final part moves it — and so is
    // one whose final part already ran and parked a question of its own (a
    // CR 616.1 ordering of its own move) — but the engine popped it from
    // `state.stack` as it began resolving, so `zone_object_ids(Zone::Stack)`
    // does not list it. Exiling it here leaves its controller's remaining
    // instructions to finish (CR 608.2m) with nothing left to put into a
    // graveyard.
    let resolving_spell =
        super::stack::resolving_instant_or_sorcery_on_stack(state).map(|entry| entry.id);
    // CR 800.4a + CR 702.140c: a permanent spell waiting for its merge side is
    // physically on the stack, but its entry, too, has already been popped.
    let merging_spell = state
        .active_mutate_merge_frame()
        .and_then(|pending| pending.spell_pin)
        .filter(|pin| pin.is_current(state) && state.objects[&pin.object_id].zone == Zone::Stack)
        .map(|pin| pin.object_id);
    // CR 731.3: a merged permanent's absorbed components still held by the
    // active component batch (whether or not a frame announced the move) are on
    // no zone list until delivered: still "on the battlefield" as a component,
    // but not a battlefield permanent.
    let held_components: Vec<_> = state
        .resolution_stack
        .active_batch_held_objects()
        .into_iter()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|obj| obj.zone == Zone::Battlefield)
                && !state.battlefield.contains(id)
        })
        .collect();
    // CR 800.4a + CR 701.6a: cancellation removes the stack entry before
    // the physical spell moves. The batch owns that original object while
    // its destination is undecided; it still leaves with its owner.
    let countered_spells = state
        .resolution_stack
        .iter()
        .filter_map(|frame| {
            let crate::types::resolution::ResolutionFrame::BatchDelivery(batch) = frame else {
                return None;
            };
            let crate::types::game_state::BatchCompletion::CounterDelivery { victims, .. } =
                batch.completion.as_ref()?
            else {
                return None;
            };
            Some(victims)
        })
        .flatten()
        .filter_map(|victim| {
            let pin = victim.spell.identity();
            state
                .objects
                .get(&pin.object_id)
                .filter(|object| {
                    object.zone == Zone::Stack && ObjectIncarnationRef::from_object(object) == pin
                })
                .map(|object| object.id)
        });
    let mut departing: Vec<_> = state
        .battlefield
        .iter()
        .copied()
        .chain(
            non_battlefield_zones
                .into_iter()
                .flat_map(|zone| super::targeting::zone_object_ids(state, zone)),
        )
        .chain(resolving_spell)
        .chain(merging_spell)
        .chain(countered_spells)
        .chain(held_components.iter().copied())
        .filter(|id| state.objects.get(id).is_some_and(|obj| obj.owner == player))
        .collect();
    departing.sort_by_key(|id| id.0);
    departing.dedup();
    // CR 731.3: the still-merged permanent's exit routes its absorbed
    // cards. Retire their pending moves, but don't deliver them a second time
    // or count them as independent battlefield departures.
    let absorbed: Vec<_> = held_components
        .into_iter()
        .filter_map(|id| {
            let card = state.objects.get(&id)?;
            (card.owner == player && card.split_from_merge_survivor.is_none())
                .then(|| ObjectIncarnationRef::from_object(card))
        })
        .collect();

    for id in departing {
        if absorbed.iter().any(|component| component.object_id == id) {
            continue;
        }
        let hidden_departure = audiences.get(&id).and_then(|seats| {
            let object = state.objects.get(&id)?;
            stays_hidden_when_leaving_game(object)
                .then(|| (ObjectIncarnationRef::from_object(object), seats))
        });
        move_owned_object_leaving_game(state, id, player, events);
        if let Some((before, seats)) = hidden_departure {
            // An unmarked departure is a public one, so the mark is written whatever the move
            // did. Facts name the occurrence, so they are written after it, and before the card
            // is removed below. Its owner is a seat that knows it, like the others.
            let mark = state
                .objects
                .get(&id)
                .map_or(before, ObjectIncarnationRef::from_object);
            state
                .product_knowledge_state
                .departed_hidden_cards
                .push(mark);
            if state.departed_owned_objects_rules == DepartedOwnedObjectsRules::LeaveTheGame {
                state.remember_card_identities(seats.iter().copied().chain([player]), &[id]);
            } else {
                state.remember_card_identities(seats.iter().copied(), &[id]);
            }
        }
    }
    for component in absorbed {
        abandon_pending_zone_change_member_for_player_left(state, component, player);
        if state
            .objects
            .get(&component.object_id)
            .is_some_and(|card| ObjectIncarnationRef::from_object(card) == component)
        {
            super::merge::put_component_into_zone(
                state,
                component.object_id,
                Zone::Exile,
                None,
                events,
            );
        }
    }
    if state.departed_owned_objects_rules == DepartedOwnedObjectsRules::LeaveTheGame {
        remove_departed_objects_from_game(state, player);
    }
}

/// CR 800.4a + CR 400.11: the last step of [`remove_owned_objects_on_player_left_game`]. Its
/// moves have recorded how each object `player` owns left, so none of them is in any of the
/// game's zones any longer. The object map is the population read here, because it also holds
/// the cards no zone sweep lists: the cards a merged permanent split into (CR 731.3), and
/// those of an Attraction (CR 718.2) or Contraption deck.
///
/// The planar and scheme decks are not touched. The planar deck has already passed to the next
/// planar controller, who is considered its owner (CR 108.3a, CR 800.4p); without one, and when
/// an archenemy leaves, the game is over.
fn remove_departed_objects_from_game(state: &mut GameState, player: PlayerId) {
    let mut departed: Vec<_> = state
        .objects
        .values()
        .filter(|object| object.owner == player)
        .filter(|object| {
            !state.planar_deck.contains(&object.id) && !state.scheme_deck.contains(&object.id)
        })
        .map(|object| (object.id, object.zone))
        .collect();
    // The journal records each removal, so their order must not depend on the map's.
    departed.sort_by_key(|(id, _)| id.0);
    for (id, zone) in departed {
        // CR 601.2a: an announced spell is on the stack, though its object keeps its old zone
        // until the cast is paid for. Its entry leaves with the card, whoever was casting it.
        // allow-raw-zone: the move out of the game was already delivered and recorded; no replacement effect applies to a player leaving (CR 800.4a).
        super::zones::remove_from_zone(state, id, Zone::Stack, player);
        super::zones::cease_object(state, id, zone, player);
    }
    super::stack::read_departed_objects_while_resolving(state);
}

/// CR 708.4: whether the object is a spell that was cast face down. Its stack entry says so from
/// the announcement on (CR 601.2a), when the object still has its old zone. The object's own flag
/// does not: a card exiled face down keeps it while it is cast face up (CR 406.3a).
fn is_spell_cast_face_down(state: &GameState, id: ObjectId) -> bool {
    state
        .stack
        .iter()
        .chain(&state.resolving_stack_entry)
        .any(|entry| {
            entry.id == id
                && matches!(
                    entry.kind,
                    StackEntryKind::Spell {
                        casting_variant: CastingVariant::FaceDown,
                        ..
                    }
                )
        })
}

/// CR 708.9: if a player leaves the game, every face-down permanent, face-down component of a
/// merged permanent and face-down spell they own is revealed to all players. Once those left,
/// nothing in the game shows what they were, so this event tells the table. A foretold card
/// (CR 702.143f) and a card from a public zone are named by the record of their departure, and
/// face-down conspiracies are revealed by [`super::conspiracy::reveal_face_down_conspiracies`].
fn reveal_face_down_objects_leaving_game(
    state: &GameState,
    player: PlayerId,
    events: &mut Vec<GameEvent>,
) {
    let mut revealed: Vec<(ObjectId, String)> = state
        .objects
        .values()
        .filter(|object| {
            object.owner == player
                && match object.zone {
                    Zone::Battlefield => object.face_down || object.is_face_down_component(),
                    _ => is_spell_cast_face_down(state, object.id),
                }
        })
        .map(|object| {
            // A card that lies face down keeps its printed face aside, and zone exit restores
            // it. Beneath a face-up card, `name` is that of the whole merged permanent
            // (CR 731.2a), so the fallback is the name of the card itself.
            let name = object
                .back_face
                .as_ref()
                .map_or(&object.base_name, |printed| &printed.name);
            (object.id, name.clone())
        })
        .collect();
    if revealed.is_empty() {
        return;
    }
    revealed.sort_by_key(|(id, _)| id.0);
    let (card_ids, card_names): (Vec<ObjectId>, Vec<String>) = revealed.into_iter().unzip();
    events.push(GameEvent::CardsRevealed {
        player,
        occurrences: state.disclosed_occurrences(&card_ids),
        card_ids,
        card_names,
    });
}

/// CR 800.4a: an object `owner` owns leaves the game with them. The move's record
/// carries the departure from the moment it is built (and journaled); see
/// `GameState::leaving_game_departure`.
fn move_owned_object_leaving_game(
    state: &mut GameState,
    object_id: crate::types::identifiers::ObjectId,
    owner: PlayerId,
    events: &mut Vec<GameEvent>,
) {
    // CR 508.4 + CR 603.6c + CR 800.4a: a token awaiting its attack
    // destination has yet to enter. Discard its provisional battlefield object
    // when its owner leaves, without publishing an entry or departure.
    if matches!(
        state.waiting_for,
        WaitingFor::EntryAttackTargetChoice {
            object_id: entrant,
            purpose: crate::types::game_state::AttackTargetChoicePurpose::EnterAttacking,
            ..
        }
        | WaitingFor::EntryBlockingAttackerChoice {
            object_id: entrant,
            ..
        } if entrant == object_id
    ) && super::triggers::battlefield_entrant_unrecorded(state, object_id)
        && state.objects[&object_id].is_token
    {
        super::zones::cease_object(state, object_id, Zone::Battlefield, owner);
        super::layers::mark_layers_full(state);
        return;
    }
    // CR 603.6c + CR 702.26k: a phased-in permanent leaving the game with its
    // owner triggers leaves-the-battlefield abilities; a phased-out one doesn't
    // cause zone-change abilities to trigger.
    let departure = if state
        .objects
        .get(&object_id)
        .is_some_and(|obj| obj.is_phased_out_permanent())
    {
        ZoneDeparture::LeftGamePhasedOut
    } else {
        ZoneDeparture::LeftGame
    };
    state.leaving_game_departure = Some(LeavingGameDeparture {
        object_id,
        departure,
    });
    move_object_for_player_left_game(state, object_id, owner, events);
    state.leaving_game_departure = None;
}

/// CR 800.4a + CR 603.10a: everything the leaving players own leaves the game at
/// once, so a leaves-the-battlefield observer among those permanents (one a
/// surviving player controlled) sees the others leave with it. Stamps the
/// phased-in permanents that left the game in `events[first_event..]` and in the
/// per-turn records from `first_record` as one simultaneous departure.
fn mark_left_game_departures_simultaneous(
    state: &mut GameState,
    events: &mut [GameEvent],
    first_event: usize,
    first_record: usize,
) {
    let left_battlefield: Vec<_> = events[first_event..]
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Battlefield),
                record,
                ..
            } if record.departure == ZoneDeparture::LeftGame => Some(*object_id),
            _ => None,
        })
        .collect();
    super::zones::mark_simultaneous_departures(&mut events[first_event..], &left_battlefield);
    let records: Vec<usize> = (first_record..state.zone_changes_this_turn.len()).collect();
    super::zones::mark_simultaneous_departure_records(state, &records, &left_battlefield);
}

/// CR 800.4a: End every control effect that gives a LEAVING player control of an
/// object, then exile anything still controlled by a leaver. Runs ONCE after all
/// per-player owned departures, over the full `leaving_set`, so a co-leaver's steal of
/// a survivor's object reverts symmetrically rather than being over-exiled by the
/// per-player pass.
fn end_control_effects_for_leaving_players(
    state: &mut GameState,
    leaving_set: &HashSet<PlayerId>,
    pre_elimination_monarch: Option<PlayerId>,
    events: &mut Vec<GameEvent>,
) {
    use crate::types::ability::{ContinuousModification, Designation};
    use crate::types::identifiers::ObjectId;

    // CR 800.4a: any effect giving a LEAVING player control of an object ends,
    // over the FULL leaving_set (symmetric with the sweep below), so a
    // co-leaver's steal of a survivor's object reverts rather than being
    // over-exiled.
    state.retire_and_journal_continuous_effects(|_, e| {
        // Plain steal: the recipient IS the installer, so a leaver-controlled
        // ChangeController TCE ends with its controller.
        let plain_steal_gives_leaver_control = leaving_set.contains(&e.controller)
            && e.modifications
                .iter()
                .any(|m| matches!(m, ContinuousModification::ChangeController));
        // CR 800.4a + CR 611.2a + CR 726.5 (Matt R7-F3): a
        // designation-anchored TCE gives control to the LIVE holder (the layer
        // arm reads the designation, never `e.controller`), so departure
        // treatment keys on the holder AT DEPARTURE (captured before
        // succession), not the installer. A surviving holder — or a vacant
        // throne, which gives nobody control — keeps the transient for its
        // stated duration; a leaving holder ends it. Whole-TCE prune, matching
        // the plain-steal half: one effect, one lifetime. Exhaustive over
        // `Designation`: a future leaf breaks the build here by design.
        let designation_gives_leaver_control = e.modifications.iter().any(|m| match m {
            ContinuousModification::ChangeControllerToDesignation { designation } => {
                let holder = match designation {
                    Designation::Monarch => pre_elimination_monarch,
                };
                holder.is_some_and(|h| leaving_set.contains(&h))
            }
            _ => false,
        });
        plain_steal_gives_leaver_control || designation_gives_leaver_control
    });

    // CR 611.2c + CR 614.1a: a resolved token-controller redirect ("each token
    // that would be created under an opponent's control this turn is created
    // under your control instead" — Crafty Cutpurse) gives nobody control of an
    // existing object; it modifies future creation events, so it is not ended
    // here and lasts its turn. A token it would create under a player who has
    // left the game is not created (CR 800.4b), which the token materialization
    // authority enforces (`effects::token::token_creator_has_left_game`).

    // CR 613.1b: recompute layers so control reverts to base_controller/owner for
    // every object whose control TCE was pruned. evaluate_layers is pure (no events).
    super::layers::mark_layers_full(state);
    super::layers::evaluate_layers(state);

    // CR 800.4a: "if there are any objects still controlled by that player, those
    // objects are exiled" — e.g. an object whose base_controller reverted to a
    // leaver ("enters under [leaver]'s control", zones.rs:1172) with no surviving
    // control effect. Sweep only PHASED-IN battlefield objects: evaluate_layers
    // above skips phased-OUT permanents (CR 702.26b — layers.rs:1602/1613-1615
    // only reset controller for phased-in ids), so a survivor-OWNED permanent
    // phased-out while stolen by a leaver still reads obj.controller == leaver
    // after the re-derive. Such a permanent must stay frozen (CR 702.26b) and
    // revert to its owner when it phases back in — it must NOT be exiled here. A
    // leaver-OWNED phased-out permanent already left the game in step 1 (the CR
    // 702.26k unfiltered owned leg), so restricting to phased-in objects
    // loses no required exile. (step-1 objects are already gone, so no
    // already-exiled id reaches move_object.)
    let mut to_exile: Vec<ObjectId> = state
        .battlefield_phased_in_ids()
        .into_iter()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|obj| leaving_set.contains(&obj.controller))
        })
        .collect();
    to_exile.sort_by_key(|id| id.0);
    to_exile.dedup();
    for id in to_exile {
        let leaving_controller = state
            .objects
            .get(&id)
            .expect("battlefield sweep retains the selected object")
            .controller;
        move_object_for_player_left_game(state, id, leaving_controller, events);
    }
}

/// CR 800.4a: A shared pending batch owns the original announced move, while
/// the player-leaves-game procedure owns this separate exile. Remove only the
/// undelivered exact member before that exile, and mark the original logical
/// member terminal without manufacturing an original `ZoneChanged` occurrence.
fn move_object_for_player_left_game(
    state: &mut GameState,
    object_id: crate::types::identifiers::ObjectId,
    leaving_player: PlayerId,
    events: &mut Vec<GameEvent>,
) {
    let identity = state
        .objects
        .get(&object_id)
        .map(ObjectIncarnationRef::from_object);
    if let Some(identity) = identity {
        abandon_pending_zone_change_member_for_player_left(state, identity, leaving_player);
    }
    let req = crate::game::zone_pipeline::ZoneMoveRequest::player_left_game(object_id, Zone::Exile);
    crate::game::zone_pipeline::move_object(state, req, events);
}

/// CR 800.4a: Both paused zone-change carriers own prospective members. A
/// player-left-game exile atomically retires an undelivered exact member from
/// its logical owner, current pause, and tail. Completed original deliveries
/// remain event-time facts, while a shared batch retains and resumes survivors.
fn abandon_pending_zone_change_member_for_player_left(
    state: &mut GameState,
    identity: ObjectIncarnationRef,
    leaving_player: PlayerId,
) {
    let mut abandoned_parent_group = None;
    let mut canceled_pauses = Vec::new();
    // CR 731.3: under a merged permanent's component child this visits the
    // child and the batch or ChangeZone owner that announced the departure.
    // CR 800.4a + CR 616.1: the exact live child boundary is canceled before
    // the member is abandoned; a staged owner then prunes the abandoned slot.
    state
        .resolution_stack
        .visit_active_zone_change_owners_mut(|owner| match owner {
            ZoneChangeOwnerMut::Batch(pending) => {
                // CR 800.4a: a deferred remainder is not among the kept
                // requests. Retire the departing card from both tails.
                if let Some(crate::types::game_state::BatchCompletion::RevealRestPile {
                    rest_cards,
                    clear_markers,
                    ..
                }) = &mut pending.completion
                {
                    rest_cards.retain(|id| *id != identity.object_id);
                    clear_markers.retain(|id| *id != identity.object_id);
                }
                pending.remaining.retain(|id| *id != identity.object_id);
                pending
                    .requests
                    .retain(|request| request.object_id != identity.object_id);
                pending
                    .logical_zone_change_group
                    .record_abandoned_by_player_left(identity)
                    .expect("pending zone-change owner holds a coherent logical group");
                if pending.paused_current.as_ref().is_some_and(|paused| {
                    paused.member == identity && paused.terminal_completion.is_none()
                }) {
                    canceled_pauses.push(
                        pending
                            .paused_current
                            .take()
                            .expect("checked paused delivery is present")
                            .expected_event,
                    );
                }
                if pending.component_delivery_parent.as_ref().is_some_and(|link| {
                    abandoned_parent_group == Some(link.parent_group_id)
                        && link.member == identity
                }) {
                    pending.retire_component_arrangement_seed();
                } else {
                    pending.prune_inherited_entries(&[identity]);
                }
                if matches!(
                    pending.logical_zone_change_group.member_outcome(identity),
                    Some(crate::types::game_state::LogicalZoneChangeTerminalOutcome::AbandonedByPlayerLeft)
                ) {
                    abandoned_parent_group = Some(pending.logical_zone_change_group.logical_group_id);
                }
                crate::game::zone_pipeline::prune_staged_member_for_player_left(pending, identity);
            }
            ZoneChangeOwnerMut::ChangeZone(pending) => {
                pending
                    .remaining
                    .retain(|member| member.object_id != identity.object_id);
                pending
                    .logical_zone_change_group
                    .record_abandoned_by_player_left(identity)
                    .expect("pending zone-change owner holds a coherent logical group");
                if pending.paused_current.as_ref().is_some_and(|paused| {
                    paused.member == identity && paused.terminal_completion.is_none()
                }) {
                    canceled_pauses.push(
                        pending
                            .paused_current
                            .take()
                            .expect("checked paused delivery is present")
                            .expected_event,
                    );
                }
            }
        });

    for expected_event in canceled_pauses {
        if state
            .pending_replacement
            .as_ref()
            .is_some_and(|pending| pending.parks_delivery(&expected_event))
        {
            state.pending_replacement = None;
            state.replacement_may_cost_paused = false;
            super::replacement::abandon_post_replacement_continuation(state);
        }
        if state.pending_replacement.is_some() {
            // A canceled original obligation does not cancel a surviving
            // component's independent replacement prompt.
            continue;
        }
        // The canceled pause was the sole current resolution operation. Its
        // surviving carrier tail is owed: the departure reports it as
        // `DepartureResume`, and the concession or player-loss safety net that
        // caused it finishes it before priority. No unrelated continuation is
        // cleared here.
        state.set_waiting_for(WaitingFor::Priority {
            player: players::next_player(state, leaving_player),
        });
    }
}

/// CR 800.4a (third and fourth steps): remove every stack object a leaving
/// player still controls, once the first two steps have settled.
///
/// ORDER IS THE WHOLE POINT. CR 800.4a is written as four sequential steps and
/// the engine now maps 1:1 onto them:
///   1. objects OWNED by a leaver leave the game  →
///      `remove_owned_objects_on_player_left_game`, inside `do_eliminate`.
///   2. effects giving a leaver control of anything END  →
///      `end_control_effects_for_leaving_players`, immediately above this call.
///   3. objects on the stack NOT represented by cards, controlled by a leaver,
///      cease to exist  →  the ability entries this loop removes.
///   4. anything STILL controlled by a leaver is exiled  →  the card-backed
///      entries this loop removes and then routes to Exile.
///
/// Because steps 1 and 2 have already run, `stack::stack_object_controller` IS
/// the rule's "still controlled by that player" answer, and it is correct in
/// BOTH directions — which `entry.controller` was not:
///   * the leaver is the THIEF: their control effect ended in step 2, the
///     object reverted to its by-default controller, the predicate is false,
///     and the spell stays on the stack (CR 800.4a says revert, not remove).
///   * the leaver is the CASTER of a card a SURVIVOR owns, and another survivor
///     stole it: the surviving thief's control effect did NOT end, so the
///     predicate is false and the spell keeps resolving for the thief. Keying
///     on `entry.controller` removed it — MEASURED.
///
/// For an ability entry (no `state.objects` row) `stack_object_controller`
/// degrades to `entry.controller` (CR 113.8), so one predicate serves both
/// steps.
///
/// CR 734: each removal is journaled under the departing player's OWN leave
/// node, re-installed here around that player's sweep, so relocating the sweep
/// out of `do_eliminate` does not re-attribute the removals to whatever rules
/// work happens to be live. Iterated in elimination order over `leave_nodes`
/// (never over the `HashSet`) so the journal is replay-deterministic.
///
/// `announcer` and the result are those of [`abandon_pending_casts`].
fn remove_stack_objects_controlled_by_leaving_players(
    state: &mut GameState,
    leave_nodes: &[(PlayerId, RulesExecutionNodeRef)],
    announcer: Option<PlayerId>,
    events: &mut Vec<GameEvent>,
) -> bool {
    let mut caster_returned = false;
    for (player, leave_node) in leave_nodes.iter().copied() {
        let enclosing_node = state.active_rules_execution_node.replace(leave_node);

        // Removed by position through the shared stack-removal authority rather
        // than by `retain`: a `retain` would drop several entries in one
        // unjournalable mutation, while removing by position records each entry
        // with the index it occupied at the moment IT was removed, so a replay
        // reproduces both the count and the surviving entries' relative order.
        let mut abandoned_spell_ids = Vec::new();
        while let Some(idx) = state
            .stack
            .iter()
            .position(|entry| super::stack::stack_object_controller(state, entry) == player)
        {
            let removed = super::stack::remove_nonresolving_stack_entry_at(
                state,
                idx,
                super::lifecycle::DelayedTerminalDisposition::Eliminated,
            )
            .expect("position yielded a live stack index");
            if matches!(
                removed.entry.kind,
                crate::types::game_state::StackEntryKind::Spell { .. }
            ) {
                abandoned_spell_ids.push(removed.entry.id);
            }
        }
        caster_returned |= abandon_pending_casts(state, player, &abandoned_spell_ids, announcer);

        // CR 800.4a fourth step: a CARD-represented stack object is EXILED, not
        // merely un-stacked. A leaver-OWNED spell already left in step 1 (which
        // removed its entry through `remove_from_zone`'s Stack arm), so what
        // reaches here is the survivor-owned card the leaver was still
        // controlling. Routed through the same player-left-game authority step 1
        // uses, so the pending-zone-change retirement and the exempt
        // `PlayerLeftGame` cause are identical on both legs.
        for id in abandoned_spell_ids {
            if state
                .objects
                .get(&id)
                .is_some_and(|obj| obj.zone == Zone::Stack)
            {
                move_object_for_player_left_game(state, id, player, events);
            }
        }

        // CR 800.4a fourth step + CR 608.2n: the instant or sorcery paused
        // mid-resolution is a card-represented object on the stack too (popped
        // from `state.stack`, so the sweep above cannot reach it). If the
        // leaver still controls it, it is exiled.
        if let Some(resolving_spell) = super::stack::resolving_instant_or_sorcery_on_stack(state)
            .filter(|entry| super::stack::stack_object_controller(state, entry) == player)
            .map(|entry| entry.id)
        {
            move_object_for_player_left_game(state, resolving_spell, player, events);
        }

        state.active_rules_execution_node = enclosing_node;
    }

    // CR 800.4a: A paused triggered ability on the stack is "an object on the
    // stack not represented by a card" and ceases to exist when its controller
    // leaves the game. The sweep in `remove_stack_objects_controlled_by_leaving_players`
    // drops that entry, but a trigger paused mid-target-selection (e.g.
    // Lathiel's end-step trigger awaiting `WaitingFor::DistributeAmong`) also
    // leaves a live cursor in `state.pending_trigger` / `pending_trigger_entry`
    // pointing at that now-gone entry. Left dangling, the next surviving
    // player's action drives `begin_pending_trigger_target_selection` (which
    // gates on `pending_trigger`) back into target selection for a dead entry
    // id, panicking in `mutate_pending_trigger_entry`. Clear the cursor only
    // when the entry it tracks is no longer on the stack, mirroring the early
    // `abandon_pending_casts` teardown above.
    if state
        .pending_trigger_entry
        .is_some_and(|entry_id| !state.stack.iter().any(|entry| entry.id == entry_id))
    {
        if let Some(firing) = state.pending_trigger_firing.take() {
            crate::game::lifecycle::record_delayed_terminal(
                firing,
                crate::game::lifecycle::DelayedTerminalDisposition::Eliminated,
            );
        }
        crate::game::triggers::release_pending_trigger_construction(state);
        // CR 117.3c: The batch this recipient was scheduled for has ceased with
        // its tracked entry. Clear it with the cursors — unconditionally, not
        // only when the departing player happens to be the recipient — so the
        // next construction cannot consume a stale carrier and mis-route its
        // terminal priority.
        state.pending_trigger_construction_priority_recipient = None;
    }
    caster_returned
}

/// Perform the actual elimination of a single player (CR 800.4).
///
/// Returns the CR 734 leave node opened for this player's departure, so the
/// batch-scoped CR 800.4a stack step
/// (`remove_stack_objects_controlled_by_leaving_players`) can re-install it
/// around that same player's later, relocated sweep.
fn do_eliminate(
    state: &mut GameState,
    player: PlayerId,
    leaving_set: &HashSet<PlayerId>,
    object_departure: ObjectDeparture,
    audiences: &HashMap<ObjectId, Vec<PlayerId>>,
    events: &mut Vec<GameEvent>,
) -> RulesExecutionNodeRef {
    // CR 901.10 (which defers to CR 800.4a): the planar controller's handoff
    // rides the leaver's objects leaving the game, so it happens only when they
    // do.
    let planar_handoff = match object_departure {
        ObjectDeparture::LeaveTheGame => {
            crate::game::planechase::prepare_player_left_game_handoff(state, player, leaving_set)
        }
        ObjectDeparture::StayWhereTheGameEnded => None,
    };
    // CR 603.10 + CR 800.4a: the post-event authority their objects hold, read
    // while the player is still in the game (a departed owner's sources no
    // longer function), for the logical owners their departure interrupts.
    let owned_after = super::triggers::departing_owner_after_authority(state, player);

    // CR 734 + CR 800.4: open the leave's own execution node BEFORE the sweep, so
    // every command it settles below — the owned-object exiles, the control
    // reversions — is attributed to the departure rather than to whatever rules
    // work happened to be live when the state-based action fired. The node stays
    // active for the remainder of this function.
    let leave_node = state.begin_player_leave_journal_node();
    let enclosing_node = state.active_rules_execution_node.replace(leave_node);
    let command = ResolvedPlayerLeaveCommand {
        player,
        cause: leave_node,
    };
    apply_resolved_player_leave(state, &command)
        .expect("a living player must satisfy their own departure precondition");
    state
        .resolved_rules_journal
        .record_player_leave(command)
        .expect("resolved player leave must have a live journal cause");

    // CR 800.4a + CR 616.1: Capture the parked replacement chooser before
    // cast-abandonment teardown can replace its prompt with priority.
    let leaving_is_latched_chooser = state.waiting_for.acting_player() == Some(player);

    // CR 800.4b + CR 117.2e: a surviving owner's parked entry cannot enter
    // under this departed controller. Capture and terminalize its exact
    // delivery before any teardown can consume the replacement record or
    // replace its latched prompt. The begun family stays for its ordinary
    // resume/convergence boundary after every departure has settled.
    super::zone_pipeline::terminalize_paused_entry_for_departed_controller(state, player);

    abandon_source_bound_resolution_prompt(state, player, leaving_set, object_departure, events);
    retire_pending_zone_change_contexts_owned_by(state, player, &owned_after);
    abandon_change_zone_family_for_controller(state, player, leaving_set, object_departure, events);

    crate::game::planechase::preserve_phenomenon_stack_abilities_for_handoff(state, planar_handoff);

    // CR 800.4a + CR 800.4b: A control-another-player effect (CR 724, e.g.
    // Mindslaver / Secret of Bloodbending) ends when EITHER party leaves the
    // game — the leaving player's control effects end (CR 800.4a) and a player
    // can't be controlled by someone who has left (CR 800.4b). Drop every
    // scheduled control where the leaving player is the controller or the target,
    // routing each removal through the single release authority. Covers both
    // windows and closes a latent gap that also affected Mindslaver's full-turn
    // control.
    let leaving = super::topology::normalize_shared_turn_recipient(state, player);
    while let Some(idx) = state
        .scheduled_turn_controls
        .iter()
        .position(|scheduled| scheduled.controller == player || scheduled.target_player == leaving)
    {
        super::turn_control::release_control_at(state, idx);
    }
    // CR 800.4b: If the controlled active player just left, `turn_decision_controller`
    // still points at the (living) controller of a now-departed player — stale;
    // clear it so the departed seat isn't piloted by anyone.
    if state.turn_decision_controller.is_some()
        && super::topology::normalize_shared_turn_recipient(state, state.active_player) == leaving
    {
        state.active_full_turn_control = None;
        state.active_combat_phase_control = None;
        super::turn_control::recompute_active_player_control(state);
    }

    // CR 800.4a + CR 800.4b: a departing searcher/zone owner invalidates its
    // live session, while a departing latched controller ends only that
    // controller's decision/knowledge role and falls back to the searcher.
    state.active_library_searches.retain(|searcher, search| {
        if *searcher == player || search.searched_zone_owner() == player {
            return false;
        }
        search.remove_from_audience(player);
        true
    });
    state
        .active_search_decision_controls
        .retain(|searcher, decision| {
            if *searcher == player {
                return false;
            }
            if matches!(
                decision.authority,
                ActiveSearchDecisionAuthority::LatchedController { controller }
                    if controller == player
            ) {
                decision.authority = ActiveSearchDecisionAuthority::SearcherFallback;
            }
            true
        });
    if matches!(object_departure, ObjectDeparture::LeaveTheGame) {
        if let Err(error) =
            super::effects::settle_player_scope_reveal_after_departure(state, player, events)
        {
            debug_assert!(
                false,
                "player-scope reveal elimination resume failed: {error}"
            );
        }
    }
    if let Some(pending) = state.pending_scoped_library_search.as_mut() {
        match &mut pending.phase {
            crate::types::game_state::ScopedLibrarySearchPhase::CollectAcceptance {
                remaining_players,
                accepted_players,
                acceptance_authorities,
                current_player,
            } => {
                remaining_players.retain(|participant| *participant != player);
                accepted_players.retain(|participant| *participant != player);
                acceptance_authorities.retain_mut(|(searcher, authority)| {
                    if *searcher == player {
                        return false;
                    }
                    if matches!(
                        *authority,
                        ActiveSearchDecisionAuthority::LatchedController { controller }
                            if controller == player
                    ) {
                        *authority = ActiveSearchDecisionAuthority::SearcherFallback;
                    }
                    true
                });
                if *current_player == Some(player) {
                    *current_player = None;
                }
            }
            crate::types::game_state::ScopedLibrarySearchPhase::CollectSelections {
                prepared_choices,
                next_selection_index,
                current_player,
                selections,
                frozen_dispositions,
                pending_reveals,
            } => {
                let removed_before_cursor = prepared_choices
                    .iter()
                    .take(*next_selection_index)
                    .filter(|choice| choice.player == player)
                    .count();
                prepared_choices.retain(|choice| choice.player != player);
                *next_selection_index = next_selection_index
                    .saturating_sub(removed_before_cursor)
                    .min(prepared_choices.len());
                selections.retain(|(searcher, _)| *searcher != player);
                frozen_dispositions.retain(|frozen| frozen.searcher != player);
                pending_reveals.retain(|(searcher, _)| *searcher != player);
                if *current_player == Some(player) {
                    *current_player = None;
                }
            }
            crate::types::game_state::ScopedLibrarySearchPhase::Delivering {
                search_keys,
                placement,
            } => {
                search_keys.retain(|searcher| *searcher != player);
                if let Some(placement) = placement {
                    // CR 800.4a: Drop the departed searcher's placement. A
                    // remaining searcher can still place a live card they found
                    // in the shared pile.
                    placement
                        .survivors
                        .retain(|(searcher, _)| *searcher != player);
                }
            }
        }
    }
    if let Some(pending) = state.pending_player_scope_reveal.as_mut() {
        pending.players.retain(|participant| *participant != player);
        pending
            .selections
            .retain(|(participant, _)| *participant != player);
    }
    // CR 800.4a: "all objects … owned by that player leave the game", so a
    // departed seat has no hand left to discard and iterating it can only be a
    // no-op. Drop it from the discard fan-out's not-yet-prompted roster — the
    // same treatment the scoped-library-search roster above already gets.
    //
    // `matching_players` is deliberately NOT pruned, and the reason is PARITY
    // rather than a rule: the un-paused driver computes its reduction domain
    // once at clause entry and never re-derives it, so a paused clause that
    // pruned would answer differently from an identical unpaused one — which is
    // precisely the divergence this repair exists to remove. CR 800.4i is what
    // makes the retained seat well-defined: "the effect uses the last known
    // information about that player before they left the game." The seat's
    // truthful contribution is zero, and dropping it would silently change a
    // `Min` answer.
    //
    // (Deliberately NOT cited: CR 608.2f, which an earlier revision leaned on.
    // Read in full it is about simultaneity and APNAP ORDER — it latches no
    // domain, and both its examples are about ordering. Same class of stretch as
    // the CR 608.2b citation removed from `discard.rs`.)
    //
    // PINNED BY `effects/mod.rs`'s
    // `eliminating_a_seat_prunes_the_paused_roster_but_not_its_reduction_domain`,
    // which lives there to reuse the fan-out fixture. It asserts BOTH halves,
    // so pruning the second list too is a red test rather than a silent change.
    if let Some(fan_out) = state
        .pending_discard_batch
        .as_mut()
        .and_then(|batch| batch.fan_out.as_mut())
    {
        fan_out.remaining_players.retain(|seat| *seat != player);
    }
    if let Some(crate::types::game_state::PendingBatchDeliveries {
        completion:
            Some(crate::types::game_state::BatchCompletion::LibrarySearchDeliverySettled {
                resume:
                    crate::types::game_state::LibrarySearchDeliveryResume::Scoped {
                        search_keys,
                        grants,
                        ..
                    },
            }),
        ..
    }) = state.active_batch_delivery_mut()
    {
        search_keys.retain(|searcher| *searcher != player);
        grants.retain(|(_, grant)| grant.grantee != player && grant.controller != player);
    }

    // CR 800.4a: Tear down choices and continuations owned by the leaving player.
    // CR 616.1: SearchFound owns an outer per-card batch, and a replacement-
    // selected zone move may own a nested batch completion. The
    // inner pause can be either replacement ordering or another zone-delivery
    // choice, so this teardown is keyed to the batch plus its latched chooser,
    // independently of `pending_replacement`.
    if state.pending_search_found_batch.is_some() && leaving_is_latched_chooser {
        state.pending_search_found_batch = None;
        if state
            .active_batch_delivery()
            .and_then(|pending| pending.completion.as_ref())
            .is_some_and(|completion| {
                matches!(
                    completion,
                    crate::types::game_state::BatchCompletion::SearchFoundZoneDelivery { .. }
                )
            })
        {
            state
                .take_active_batch_delivery()
                .expect("eliminated search batch must own the active frame");
        }
    }
    // CR 800.4b + CR 800.4d + CR 608.2f: prune the parked token-creation
    // event's departed batches for every leaving player — not only the
    // latched chooser, so no later prompt is ever raised for a departed
    // owner. On `Survives` the pruned record stands for the
    // departure-boundary repair (and for `settle_replacement_after_departure`,
    // which cedes token-creation parks to that repair); on `NoSurvivor` the
    // whole prompt is abandoned with its companions, the paused clause, and
    // an empty created referent. Any other parked event is untouched by the
    // prune: the settle dispatcher below owns its reconsult-or-abandon
    // decision, so nothing is abandoned here.
    if let Some(pending) = state.pending_replacement.as_mut() {
        if matches!(
            super::replacement::prune_departed_token_batches(pending, leaving_set),
            super::replacement::TokenPruneOutcome::NoSurvivor
        ) {
            super::replacement::abandon_survivorless_token_park(state, leaving_set);
        }
    }

    // A leaving player gains no life: they are no longer a player in the game, so
    // there is no one for the owed CR 702.15b gain to be applied to. NO CR 800.4
    // SUBPART STATES THIS DIRECTLY — a sweep of 800.4 and 800.4a-800.4p returns no
    // mention of life at all, so this sentence carries no citation on purpose. The
    // nearest analogues are CR 800.4d (a triggered ability that would be controlled
    // by a player who has left the game isn't put on the stack), CR 800.4e (combat
    // damage that would be assigned to a player who has left the game isn't
    // assigned), and CR 614.9 (damage redirected to or from a player who has left
    // the game does nothing). 800.4d is the closest in SHAPE — an owed effect for a
    // departed seat simply does not happen — but it is about triggered abilities,
    // and the other two are about damage; NONE may be cited as authority for life
    // gain. A re-sweep of 800.4 and 800.4a-800.4p confirms the enumerated subparts
    // cover objects, control, creation, combat damage, costs, choices, information,
    // and turns, and none of them life.
    //
    // Drop only THAT seat's owed lifelink gains — the rest of the batch belongs to
    // other controllers and must still land, and the batch itself must still
    // complete so its CR 603.3b triggers fire. Per-entry, mirroring
    // `abandon_pending_casts`, never a blanket null.
    //
    // CR 800.4j: when the seat that left was the active player and no player of its side
    // remains, the turn continues to its completion without an active player, so the batch
    // DOES complete — `auto_advance_once` discharges it through
    // `resume_pending_combat_lifelink`. (An earlier revision of this comment claimed the batch
    // "can no longer complete at all" and that `turns::enter_phase` owned that case; both
    // halves are false now that the discharge exists.)
    //
    // The seat's owed gains live in four places: the tail queue, the gains
    // already staged (on the record, or on the Phase C remnant while a later
    // leg's prompt is open), and the remnant's not-yet-staged per-source sums
    // with their legs' markers. Left behind, a staged gain would settle for a
    // departed seat (a life change and `LifeChanged` event for it).
    if let Some(record) = state.pending_combat_lifelink.as_mut() {
        record.remaining.retain(|gain| gain.controller != player);
        record.staged_gains.retain(|gain| gain.controller != player);
        // CR 616.1: a batch parked earlier, in its replacement pass, has not
        // computed its gains yet — Phase C derives them from each entry's
        // lifelink controller. Drop that seat's the same way, per entry; its
        // damage itself still applies.
        if let Some(parked) = record.replacement.as_mut() {
            for entry in &mut parked.entries {
                if entry.lifelink_controller == Some(player) {
                    entry.lifelink_controller = None;
                }
            }
        }
        if let Some(remnant) = record.phase_c_remnant.as_mut() {
            remnant
                .staged_gains
                .retain(|gain| gain.controller != player);
            remnant
                .lifelink_by_source
                .retain(|(_, controller, _)| *controller != player);
            for leg in remnant.remaining.iter_mut() {
                if leg.lifelink_controller == Some(player) {
                    leg.lifelink_controller = None;
                }
            }
        }
    }

    // CR 800.4a: A coupled ETB spell-resolution context can outlive its
    // `pending_replacement` (nested `ContinueZoneDeliveryTail` early-return,
    // engine_replacement.rs), so it is torn down under its OWN controller-keyed
    // guard — cleared only for the LEAVING player's own resolution (mirroring the
    // cast-abandonment controller key above) so a living player's paused resolution
    // survives an opponent's departure.
    //
    // KEYED ON `cast_controller`, NOT `controller`. `PendingSpellResolution.
    // controller` became the LIVE controller when a spell's controller became a
    // derived value (CR 608.2c re-stamp in `stack::resolve_top`), so for a spell
    // stolen mid-resolution — Perplexing Chimera pausing on an as-enters choice —
    // it names the thief, not the caster. This frame is torn down for the
    // player whose CAST it is, because that is the frame's owner — a question
    // that does not change when a mid-resolution steal changes who controls the
    // eventual permanent. The relocated CR 800.4a stack sweep
    // (`remove_stack_objects_controlled_by_leaving_players`) answers a
    // different question (who controls the object NOW) at a different time
    // (after control effects end), so the two are deliberately no longer
    // mirrors of each other.
    //
    // Honest note: a Gonti-class spell (owner != caster) paused mid-resolution
    // and then stolen by a survivor still has this frame torn down on the
    // CASTER's departure, even though the survivor now controls the eventual
    // permanent. This is an UNTOUCHED PRE-EXISTING behavior, not a gap this
    // change introduces — closing it would require answering the same
    // live-vs-owner disposition question for `resolving_stack_entry` that U1/U2
    // answer for the stack and zone-exit seams, which sits outside this
    // change's scope.
    // `cast_controller` is `Some` at every production construction; the
    // `unwrap_or` preserves the prior reading for hand-built fixtures.
    if state
        .active_spell_resolution()
        .is_some_and(|psr| psr.cast_controller.unwrap_or(psr.controller) == player)
    {
        let _ = state.take_active_spell_resolution();
    }

    match object_departure {
        ObjectDeparture::LeaveTheGame => {
            // CR 702.106e: first reveal the leaving player's face-down
            // conspiracies to all players, while they are still in the command
            // zone.
            super::conspiracy::reveal_face_down_conspiracies(state, player, events);
            if state.departed_owned_objects_rules == DepartedOwnedObjectsRules::LeaveTheGame {
                reveal_face_down_objects_leaving_game(state, player, events);
            }
            // CR 800.4a: All objects the player owns leave the game.
            // Route each through the zone pipeline under the `PlayerLeftGame`
            // exempt cause — "This is not a state-based action", and no
            // replacement effect applies to a player leaving the game, so the
            // consult is skipped while the unconditional primitive guards still
            // run (PLAN §3).
            remove_owned_objects_on_player_left_game(state, player, audiences, events);
            crate::game::planechase::finish_player_left_game_handoff(state, planar_handoff, events);
        }
        // CR 800.1 + CR 104.1: the departure ends a two-player game, so the
        // leaver's objects stay in every zone they were in. Their face-down
        // conspiracies stay in the command zone, and the end-of-game reveal
        // (CR 702.106e, `end_game`) reveals them once with everyone else's.
        ObjectDeparture::StayWhereTheGameEnded => {}
    }

    state.auto_pass.remove(&player);
    state.pass_turn_shortcuts.remove(&player);
    state.priority_passing_interrupted.remove(&player);
    // CR 805.4a + CR 805.9: the active team's turn keeps an active player while one of its
    // players remains.
    if state.active_player == player {
        let member = super::topology::normalize_shared_turn_recipient(state, player);
        if players::is_alive(state, member) {
            state.active_player = member;
        }
    }
    // CR 800.4a + CR 117.4: a player who has left is not among the players who pass in
    // succession, so only the departed seat's own pass record is dropped.
    // CR 805.5b: a team passes only when no player on it wishes to act; pass records are per
    // seat, so a surviving teammate keeps exactly the record it made, and one player's pass is
    // never moved to a teammate (or to the team's representative), which has decided nothing.
    state.priority_passes.remove(&player);
    state.planar_die_actions_this_turn.remove(&player);

    // CR 726.4: If the monarch leaves the game, the active player becomes the monarch.
    // If the active player is also leaving, the next living player in turn order gets it.
    if state.monarch == Some(player) {
        let any_alive = state
            .players
            .iter()
            .any(|p| !p.is_eliminated && p.id != player);

        if !any_alive {
            state.monarch = None;
        } else {
            // Prefer active player; fall back to next living in turn order.
            let new_monarch =
                if players::is_alive(state, state.active_player) && state.active_player != player {
                    state.active_player
                } else {
                    players::next_player_in_turn_order(state, player)
                };
            state.monarch = Some(new_monarch);
            events.push(GameEvent::MonarchChanged {
                player_id: new_monarch,
            });
        }
        // CR 611.3a + CR 726.4 + CR 726.5: succession (or vacancy, when nobody
        // is left) can flip live monarch-reading statics — escalate iff any
        // such static is live. Covers both the `None` and the succession
        // branches above; the outer `if` already gates on the leaver having
        // been the monarch.
        super::layers::mark_layers_full_if_dimension_read_live(
            state,
            super::layers::LayerInvalidationDimension::Monarch,
        );
    }

    // CR 727.4: If the player who has the initiative leaves the game,
    // the active player takes the initiative. If the active player is
    // also leaving, the next living player in turn order gets it.
    if state.initiative == Some(player) {
        let any_alive = state
            .players
            .iter()
            .any(|p| !p.is_eliminated && p.id != player);

        if !any_alive {
            state.initiative = None;
        } else {
            let new_holder =
                if players::is_alive(state, state.active_player) && state.active_player != player {
                    state.active_player
                } else {
                    players::next_player_in_turn_order(state, player)
                };
            state.initiative = Some(new_holder);
            events.push(GameEvent::InitiativeTaken {
                player_id: new_holder,
            });
            // CR 727.2: "Whenever a player takes the initiative, that player ventures
            // into Undercity." Push as a pending trigger so it goes on the stack.
            let source_id = crate::game::dungeon::dungeon_sentinel_id(new_holder);
            let venture_ability = crate::types::ability::ResolvedAbility::new(
                crate::types::ability::Effect::VentureInto {
                    dungeon: crate::game::dungeon::DungeonId::Undercity,
                },
                vec![],
                source_id,
                new_holder,
            );
            crate::game::triggers::push_pending_trigger_to_stack(
                state,
                crate::game::triggers::PendingTrigger {
                    source_id,
                    controller: new_holder,
                    condition: None,
                    ability: Box::new(venture_ability),
                    timestamp: 0,
                    target_constraints: Vec::new(),
                    distribute: None,
                    trigger_event: Some(GameEvent::InitiativeTaken {
                        player_id: new_holder,
                    }),
                    modal: None,
                    mode_abilities: vec![],
                    description: Some("Take the initiative — venture into Undercity".to_string()),
                    may_trigger_origin: None,
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
                events,
            );
        }
    }

    // CR 800.4a: If the archenemy leaves the game, the Archenemy subsystem ends.
    // The archenemy is unique (CR 904.2a), so there is no reassignment — unlike the
    // planar controller. Scheme cards are owned by the archenemy and are locked to
    // the command zone (CR 314.2), so they are dropped as bookkeeping here rather
    // than routed through the normal owner-leaves zone pipeline. CR 800.1: it is
    // part of the multiplayer departure, so a game that ends with two players
    // keeps its schemes where they were.
    if object_departure == ObjectDeparture::LeaveTheGame && state.archenemy == Some(player) {
        state.archenemy = None;
        state.scheme_deck.clear();
        let scheme_ids: Vec<crate::types::identifiers::ObjectId> = state
            .command_zone
            .iter()
            .copied()
            .filter(|&id| crate::game::archenemy::is_scheme_object(state, id))
            .collect();
        // allow-raw-zone: archenemy teardown removes command-zone-only schemes as their owner leaves (CR 800.4a + CR 904.4).
        state.command_zone.retain(|id| !scheme_ids.contains(id));
    }

    events.push(GameEvent::PlayerEliminated { player_id: player });

    // The leave node covers this sweep only. Restoring the enclosing scope keeps
    // a later, unrelated command from being attributed to the departure.
    state.active_rules_execution_node = enclosing_node;
    leave_node
}

/// CR 800.4 + CR 104.3a: Installs one already-resolved player departure verbatim.
///
/// Deliberately re-runs none of the CR 104 loss conditions that produced the
/// departure: whether this player lost was settled when the command was
/// recorded.
pub fn apply_resolved_player_leave(
    state: &mut GameState,
    command: &ResolvedPlayerLeaveCommand,
) -> Result<(), ResolvedPlayerLeaveReplayInvariantError> {
    let player = state
        .players
        .iter_mut()
        .find(|p| p.id == command.player)
        .ok_or(ResolvedPlayerLeaveReplayInvariantError::UnknownPlayer(
            command.player,
        ))?;
    if player.is_eliminated {
        return Err(ResolvedPlayerLeaveReplayInvariantError::AlreadyEliminated(
            command.player,
        ));
    }
    player.is_eliminated = true;
    if !state.eliminated_players.contains(&command.player) {
        state.eliminated_players.push(command.player);
    }
    Ok(())
}

/// CR 800.4a: A paused carrier retains trigger-source contexts from the
/// original simultaneous action. Retire contexts owned by a player who has
/// left before any remaining member resumes; otherwise a pre-pause latch could
/// fire from an object that no longer exists in the game.
fn retire_pending_zone_change_contexts_owned_by(
    state: &mut GameState,
    player: PlayerId,
    owned_after: &crate::types::game_state::DepartingOwnerAfterAuthority,
) {
    let held_by_child = occurrences_held_by_component_child(state);
    state
        .resolution_stack
        .visit_active_zone_change_owners_mut(|owner| match owner {
            ZoneChangeOwnerMut::Batch(pending) => pending
                .logical_zone_change_group
                .retire_contexts_owned_by(player, &held_by_child, owned_after),
            ZoneChangeOwnerMut::ChangeZone(pending) => pending
                .logical_zone_change_group
                .retire_contexts_owned_by(player, &held_by_child, owned_after),
        });
}

/// CR 731.3: a linked component child holds occurrences its announcing owner
/// has completed but not yet been handed.
fn occurrences_held_by_component_child(
    state: &GameState,
) -> Vec<crate::types::game_state::CollectedZoneChange> {
    state
        .active_batch_delivery()
        .filter(|child| child.component_delivery_parent.is_some())
        .map(|child| {
            child
                .logical_zone_change_group
                .all_origin_occurrences
                .iter()
                .filter_map(|occurrence| {
                    crate::types::game_state::CollectedZoneChange::of(&occurrence.event)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// CR 800.4a: once the sweep has exiled what a leaving player still controlled,
/// a paused owner's suppressor latch of such a source (one the leaver controlled
/// but did not own) is limited to the occurrences already completed. A source
/// whose control reverted survives and is left alone.
fn retire_suppressors_of_controlled_sources_that_left(
    state: &mut GameState,
    leaving_set: &HashSet<PlayerId>,
) {
    let held_by_child = occurrences_held_by_component_child(state);
    let objects = &state.objects;
    let source_left = |context: &crate::types::game_state::TriggerSourceContext| {
        objects
            .get(&context.identity.reference.object_id)
            .is_none_or(|object| {
                ObjectIncarnationRef::from_object(object) != context.identity.reference
                    || object.zone != Zone::Battlefield
            })
    };
    for &player in leaving_set {
        state
            .resolution_stack
            .visit_active_zone_change_owners_mut(|owner| match owner {
                ZoneChangeOwnerMut::Batch(pending) => pending
                    .logical_zone_change_group
                    .retire_suppressors_of_sources_that_left(player, &held_by_child, &source_left),
                ZoneChangeOwnerMut::ChangeZone(pending) => pending
                    .logical_zone_change_group
                    .retire_suppressors_of_sources_that_left(player, &held_by_child, &source_left),
            });
    }
}

/// CR 800.4g: keep the pending seat's choice and let the spell controller
/// designate another player to answer it, another opponent if possible.
/// Later seats keep their own prompts.
pub(crate) fn reconcile_table_quality_choice(state: &mut GameState) {
    use crate::types::ability::ChoiceType;
    use crate::types::game_state::SubstitutedQualityChoice;

    if matches!(
        state.waiting_for,
        WaitingFor::NamedChoice {
            choice_type: ChoiceType::Player { .. },
            source: None,
            persist_player: None,
            ..
        }
    ) {
        if let Some(prompt) = state.active_ability_continuation().and_then(|pending| {
            super::effects::choose::table_quality_team_order_prompt(
                state,
                &pending.chain.context.table_quality_choice_team,
            )
        }) {
            super::public_state::sync_waiting_for(state, &prompt);
            return;
        }
    }

    let Some(entry) = state.resolving_stack_entry.as_ref() else {
        return;
    };
    let WaitingFor::NamedChoice {
        player,
        choice_type,
        options,
        source,
        persist_player: Some(seat),
        decision_subject_id,
        prior_quality_choices,
        substituted_quality,
        ..
    } = &state.waiting_for
    else {
        return;
    };
    let original = match (choice_type, substituted_quality) {
        (_, Some(original)) => original.clone(),
        (ChoiceType::Color { .. } | ChoiceType::CreatureType { .. }, None)
            if !players::is_alive(state, *player) =>
        {
            SubstitutedQualityChoice {
                choice_type: choice_type.clone(),
                options: options.clone(),
            }
        }
        _ => return,
    };
    let election = players::substitute_chooser_election_with_preference(
        state,
        entry,
        players::SubstituteChooserPreference::PreserveOpponentRelation { original: *seat },
    );
    let options = election
        .candidates
        .into_iter()
        .map(|pid| pid.0.to_string())
        .collect();
    let prompt = WaitingFor::NamedChoice {
        player: election.elector,
        choice_type: ChoiceType::player(),
        options,
        source: source.clone(),
        persist_player: Some(*seat),
        free_entry: None,
        decision_subject_id: *decision_subject_id,
        purpose: None,
        prior_quality_choices: prior_quality_choices.clone(),
        substituted_quality: Some(original),
    };
    super::public_state::sync_waiting_for(state, &prompt);
}

/// CR 800.4a: A response prompt owned by a player who left cannot retain a
/// resolution context for a later same-ID object. The prompt, its deferred
/// continuation, and the resolution-scoped re-latch form one atomic family.
fn abandon_source_bound_resolution_prompt(
    state: &mut GameState,
    player: PlayerId,
    leaving_set: &HashSet<PlayerId>,
    object_departure: ObjectDeparture,
    events: &mut Vec<GameEvent>,
) {
    // CR 104.1 + CR 800.4: in a duel, the departure ends the game immediately.
    // Do not run CR 800.4a source-bound carrier cleanup or move the resolving
    // spell off the stack; `retire_finished_game_resolution` retires the prompt
    // and carrier together at the finished-game boundary.
    if matches!(object_departure, ObjectDeparture::StayWhereTheGameEnded) {
        return;
    }
    let selecting_resolution_sacrifice = matches!(
        &state.waiting_for,
        WaitingFor::PayCost {
            kind: PayCostKind::Sacrifice,
            resume: CostResume::Resolution,
            ..
        }
    ) && state
        .active_optional_effect_frame()
        .is_some_and(|frame| frame.ability.controller == player);
    let parked_resolution_sacrifice = matches!(
        state.pending_cost_move_resume.as_ref(),
        Some(PendingCostMoveResume::SacrificeForCost {
            pending: None,
            completion: PendingSacrificeCostCompletion::ResolutionOptionalPayment { frame, .. },
            ..
        }) if frame.ability.controller == player
    );
    let abandon = selecting_resolution_sacrifice
        || parked_resolution_sacrifice
        || match &state.waiting_for {
            // CR 514.1 + CR 805.6 + CR 800.4a: a discard team-order prompt
            // belongs to its collection or staged batch, not to an ability of
            // the departing chooser. Those owners prune and reoffer surviving
            // choices after the departure sweep; terminal retirement owns a
            // finished game's frames.
            WaitingFor::NamedChoice {
                choice_type: crate::types::ability::ChoiceType::Player { .. },
                source: None,
                ..
            } if state
                .pending_cleanup_discards
                .as_ref()
                .is_some_and(|batch| !batch.choices.is_empty())
                || super::zone_pipeline::staged_discard_replacement_order_pending(state) =>
            {
                false
            }
            // CR 614.12a: a pre-entry as-enters choice answers the parked
            // battlefield entry, not a resolution prompt; it is torn down with
            // `pending_replacement`, like the CR 616.1 replacement prompts.
            WaitingFor::NamedChoice {
                source: Some(source),
                ..
            } if source.binding
                == crate::types::game_state::NamedChoiceSourceBinding::PendingEntry =>
            {
                false
            }
            // CR 800.4f: keep the recipient prompt so the post-sweep payment
            // handler can restore and decline the departed payer's offer.
            WaitingFor::NamedChoice { .. }
                if super::engine_payment_choices::optional_offer_owns_live_mana_prompt(state) =>
            {
                false
            }
            // CR 608.2m + CR 800.4a: the table choice and its consumer
            // survive even if the resolving spell leaves the stack. CR 800.4g:
            // reconcile the outstanding answer after the sweep settles control.
            WaitingFor::NamedChoice {
                persist_player: Some(_),
                choice_type:
                    crate::types::ability::ChoiceType::Color { .. }
                    | crate::types::ability::ChoiceType::CreatureType { .. },
                ..
            }
            | WaitingFor::NamedChoice {
                substituted_quality: Some(_),
                ..
            } if state.resolving_stack_entry.is_some() => false,
            // CR 805.6: preserve the queued team decisions so reconciliation can
            // reissue the order prompt after the representative leaves.
            WaitingFor::NamedChoice {
                choice_type: crate::types::ability::ChoiceType::Player { .. },
                source: None,
                persist_player: None,
                ..
            } if super::effects::choose::awaits_table_quality_team_order(state) => false,
            WaitingFor::NamedChoice {
                free_entry: None,
                player: chooser,
                source,
                persist_player,
                ..
            } => {
                *chooser == player
                    || *persist_player == Some(player)
                    || source
                        .as_ref()
                        .is_some_and(|source| source.prompt.controller == player)
            }
            WaitingFor::LibraryTopArrangement { chooser, .. }
            | WaitingFor::RevealUntilBottomOrder {
                player: chooser, ..
            } => *chooser == player,
            WaitingFor::OpponentGuess {
                player: guesser,
                source,
                owner,
                ..
            } => {
                *guesser == player
                    || source.prompt.controller == player
                    || owner
                        .as_ref()
                        .is_some_and(|owner| owner.context.lki.controller == player)
            }
            _ => false,
        };
    if !abandon {
        return;
    }

    // CR 800.4a + CR 121.6b + CR 117.2e: the leaver's prompt can be a choice inside a
    // substitute in a surviving player's work (Abundance's land-or-nonland, after
    // Notion Thief made that player's draw the leaver's). Only the
    // leaver's part of that substitute is abandoned: their draw instructions, the
    // continuations they control and the one their choice deferred. The survivor's
    // own draw sequence and the resolution it belongs to are not the leaver's to
    // abandon. They stay, and resume once every departure has settled
    // (`engine_replacement::finish_work_a_departed_choice_left`), or for a parked
    // unless payment at the concession's action boundary
    // (`engine::reconcile_parked_unless_payment_after_departure`).
    if super::replacement::departed_choice_sits_in_surviving_work(state, leaving_set)
        && !selecting_resolution_sacrifice
        && !parked_resolution_sacrifice
    {
        super::replacement::abandon_departed_substitute_continuation(state, leaving_set);
        state.set_waiting_for(WaitingFor::Priority {
            player: players::next_player(state, player),
        });
        return;
    }

    // CR 800.4a: the family is abandoned in dependency order. A draw still in
    // flight above the abandoned choice (an interactive substitute asked it:
    // the leaver's own Abundance, on a draw of a payment that left with them)
    // is torn down before the continuation beneath it, which the carrier's
    // abandonment expects on top.
    if state.active_multi_draw_frame().is_some()
        || state.resolution_stack.interrupted_draw().is_some()
    {
        super::replacement::abandon_post_replacement_continuation(state);
    }

    if selecting_resolution_sacrifice {
        let _ = state
            .take_active_optional_effect_frame()
            .expect("elimination cannot consume a buried optional payment frame");
    }
    if parked_resolution_sacrifice {
        let _ = super::casting_costs::take_and_settle_parked_resolution_optional_sacrifice(
            state, events,
        )
        .expect("parked optional sacrifice payment must own its resume cursor");
    }

    finish_abandoned_source_bound_resolution_carrier(state, leaving_set, object_departure, events);
    state.set_waiting_for(WaitingFor::Priority {
        player: players::next_player(state, player),
    });
}

/// CR 608.2n + CR 800.4a: abandon the resolution family a departing player's
/// prompt owned. An instant or sorcery whose final part is still owed (CR
/// 608.2c: its instructions paused) is an object on the stack that this family
/// does not own: leaving the stack is the spell's own last step, not one of the
/// abandoned instructions, so dropping the carrier must not strand it in the
/// stack zone.
///
/// * When its owner is among the players leaving, it leaves the game with them
///   (CR 800.4a), through the player-left-game move, and the carrier is
///   dropped with it; it is never reported resolved.
/// * Otherwise the abandonment keeps its carrier and the marker it owes the
///   final part under, with everything else of the family dropped. The final-part
///   authority then puts the spell into its owner's graveyard (CR 608.2n) and
///   retires the carrier, exactly once, at the next priority boundary, unless
///   the departure sweep takes it first: a leaving controller is settled there,
///   after the leaver's control effects have ended, so a stolen spell reverts
///   to its owner and finishes, and one the leaver still controls is exiled.
fn finish_abandoned_source_bound_resolution_carrier(
    state: &mut GameState,
    leaving_set: &HashSet<PlayerId>,
    object_departure: ObjectDeparture,
    events: &mut Vec<GameEvent>,
) {
    if matches!(object_departure, ObjectDeparture::StayWhereTheGameEnded) {
        return;
    }
    if let Some(spell) = crate::game::stack::spell_awaiting_final_part(state).cloned() {
        // Only the owner is decided here. A leaving controller is not: this
        // runs before the leaver's control effects end, so a spell stolen
        // with a control effect still reads the thief as its controller, yet
        // CR 800.4a ends that control first and the spell reverts to its
        // surviving owner. The departure sweep that follows owns the
        // "controller leaves" case: it exiles what the leaver still controls
        // once those effects have ended, and retires the carrier.
        let owner = state
            .objects
            .get(&spell.id)
            .map(|object| object.owner)
            .filter(|owner| leaving_set.contains(owner));
        if let Some(leaver) = owner {
            // CR 800.4a: the spell leaves the game with its owner; it is not exiled.
            move_owned_object_leaving_game(state, spell.id, leaver, events);
        }
    }
    crate::game::stack::abandon_active_resolution_carrier(
        state,
        crate::game::lifecycle::DelayedTerminalDisposition::Eliminated,
    );
}

/// CR 800.4a: A paused ChangeZone iteration is a single resolving family's
/// owner. Dropping only its prompt would let an unrelated later resume consume
/// the captured source context, so abandonment removes the owner and its tail
/// together. `PendingBatchDeliveries` is intentionally not included: it is a
/// shared per-object batch and retains the existing prune/resume rules.
fn abandon_change_zone_family_for_controller(
    state: &mut GameState,
    player: PlayerId,
    leaving_set: &HashSet<PlayerId>,
    object_departure: ObjectDeparture,
    events: &mut Vec<GameEvent>,
) {
    if matches!(object_departure, ObjectDeparture::StayWhereTheGameEnded) {
        return;
    }
    let Some(pending) = state
        .active_change_zone_frame()
        .and_then(|frame| frame.pending.as_ref())
    else {
        return;
    };
    if pending.controller != player {
        return;
    }

    let _ = state
        .take_active_change_zone_frame()
        .expect("elimination cannot consume a buried ChangeZone frame");
    // CR 800.4a + CR 121.6b: the leaver's move can be part of a substitute for one of a
    // surviving player's draws, as in `abandon_source_bound_resolution_prompt`: only that
    // substitute goes, and the survivor's other draws resume.
    if state.resolution_stack.interrupted_draw().is_some()
        && super::replacement::departed_choice_sits_in_surviving_work(state, leaving_set)
    {
        super::replacement::abandon_departed_substitute_continuation(state, leaving_set);
        state.set_waiting_for(WaitingFor::Priority {
            player: players::next_player(state, player),
        });
        return;
    }
    finish_abandoned_source_bound_resolution_carrier(state, leaving_set, object_departure, events);
    state.set_waiting_for(WaitingFor::Priority {
        player: players::next_player(state, player),
    });
}

/// CR 104.2a: A player wins if all opponents have left. CR 104.2c: a team wins if all other teams
/// have left. CR 104.3g: A team loses if all members have lost.
///
/// Check if the game should end. Game ends when 1 or fewer living players/teams remain.
fn check_game_over(state: &mut GameState, events: &mut Vec<GameEvent>) {
    if state.match_phase != MatchPhase::InGame
        || matches!(state.waiting_for, WaitingFor::GameOver { .. })
    {
        return;
    }

    // CR 104.1: the game already ended earlier in this action, and a later step overwrote
    // `waiting_for`. The recorded result stands; its `GameEvent::GameOver` was already
    // emitted by `end_game`.
    if let Some(GameEnd { winner, .. }) = state.game_end {
        // CR 104.1: nor are draw-step queues owed to a finished game.
        state.pending_team_draw_step.clear();
        state.pending_draw_step_teams.clear();
        state.set_waiting_for(WaitingFor::GameOver { winner });
        return;
    }

    let living: Vec<PlayerId> = state
        .players
        .iter()
        .filter(|p| !p.is_eliminated)
        .map(|p| p.id)
        .collect();

    if let Some(archenemy) = super::topology::archenemy(state) {
        // CR 104.2a win check. Horde Magic (casual variant): the Horde seat has
        // no life total and can never be eliminated by the ordinary
        // life/poison SBAs, so "archenemy alive" is replaced by the Horde-loss
        // condition — the Horde is defeated when its library is empty AND it
        // controls no creature. All other formats keep the generic living-set
        // check.
        let archenemy_alive =
            if state.format_config.format == crate::types::format::GameFormat::Horde {
                !super::horde::horde_is_defeated(state)
            } else {
                living.contains(&archenemy)
            };
        // CR 104.2a heroes = the living non-Horde seats. For a two-Horde-force
        // Horde game (LOTR Two Towers) BOTH Horde seats must be excluded, not just
        // the one archenemy — a second Horde seat has no life total and is never
        // eliminated, so counting it as a living hero would keep the survivors from
        // ever winning. Single-Horde and Archenemy reduce to `pid != archenemy`.
        let living_heroes: Vec<PlayerId> = living
            .iter()
            .copied()
            .filter(|&pid| {
                if state.format_config.format == crate::types::format::GameFormat::Horde {
                    !super::horde::is_horde_seat(state, pid)
                } else {
                    pid != archenemy
                }
            })
            .collect();
        let winner = if archenemy_alive && living_heroes.is_empty() {
            Some(archenemy)
        } else if !archenemy_alive && !living_heroes.is_empty() {
            // CR 104.2c + CR 904.2b: the heroes' team wins; the record names its first living
            // hero and `game_winners` names every hero (Horde survivors by analogy).
            living_heroes.first().copied()
        } else if !archenemy_alive && living_heroes.is_empty() {
            None
        } else {
            return;
        };
        end_game(
            state,
            GameEnd {
                winner,
                cause: GameEndCause::Rules,
            },
            events,
        );
    } else if super::topology::has_two_headed_giant_shared_resources(state) {
        // Horde note: a Horde game never reaches this `else if` — the
        // `if let Some(archenemy)` branch above evaluates FIRST and always
        // matches (Horde maps to `OneVsMany`, so `topology::archenemy`
        // returns the Horde seat). This branch therefore stays the pure
        // Two-Headed Giant team-win path; Horde win/loss is fully handled on
        // the archenemy path above.
        let mut living_teams = std::collections::BTreeSet::new();
        for &pid in &living {
            living_teams.insert(super::topology::team_dedup_key(state, pid));
        }

        if living_teams.len() <= 1 {
            // CR 104.2c + CR 810.8a: the remaining team wins (none remaining is a draw,
            // CR 104.4d). The record names its first living member; `game_winners`
            // names the whole team.
            let winner = living.first().copied();
            end_game(
                state,
                GameEnd {
                    winner,
                    cause: GameEndCause::Rules,
                },
                events,
            );
        }
    } else {
        // Non-team: game over when 0 or 1 living players
        if living.len() <= 1 {
            let winner = living.first().copied();
            end_game(
                state,
                GameEnd {
                    winner,
                    cause: GameEndCause::Rules,
                },
                events,
            );
        }
    }
}

/// CR 104.1: end the game, with `winner: None` for a draw (CR 104.4); `winner` is the deciding
/// winner — in a game between teams one member of the winning team, whose whole team
/// [`game_winners`] reports. The single writer of
/// the terminal result: it records it on [`GameState::game_end`], emits the one
/// `GameEvent::GameOver`, parks the game on `WaitingFor::GameOver`, and ends every CR 724
/// player-control effect. The record is what lets [`ensure_game_over_if_terminal`] restore
/// that wait when a later step of the same action overwrites it; a result that
/// `is_eliminated` cannot re-derive (the CR 104.4b mandatory-loop draw) would otherwise be
/// lost.
pub(super) fn end_game(state: &mut GameState, end: GameEnd, events: &mut Vec<GameEvent>) {
    let winner = end.winner;
    state.game_end = Some(end);
    super::game_record::record_result(state, winner);
    // CR 702.106e: at the end of the game, every face-down conspiracy card is
    // revealed to all players.
    super::conspiracy::reveal_face_down_conspiracies_at_game_end(state, events);
    events.push(GameEvent::GameOver { winner });
    state.set_waiting_for(WaitingFor::GameOver { winner });
    state.pending_cleanup_discards = None;

    // CR 104.1: this is the game-layer instant at which the game ends, so player
    // control ends here too. CR 800.4a's leave-game teardown covers only the
    // entries the departing player is a party to (`do_eliminate` matches on
    // `controller` or `target_player`), so an entry between two surviving seats
    // outlives it — and a game that ends with nobody eliminated at all, the
    // CR 104.4b mandatory-loop draw, never reaches that teardown in the first
    // place and would otherwise hand the between-games prompts to the controller.
    super::turn_control::end_all_player_control(state);
}

/// CR 104.1 + CR 104.2c + CR 810.8a: the players who won the ended game. The
/// terminal record names one deciding winner (see `end_game`); in a game between
/// teams every player on that winner's team wins with them, including members who
/// left earlier. Empty while the game is in progress, on a draw (CR 104.4a /
/// CR 104.4d), and once a match transition has moved the state off the terminal
/// wait. Reads `waiting_for`, the record every delivery boundary carries;
/// `game_end` is consumed within the apply that wrote it.
pub fn game_winners(state: &GameState) -> Vec<PlayerId> {
    let WaitingFor::GameOver {
        winner: Some(winner),
    } = state.waiting_for
    else {
        return Vec::new();
    };
    super::topology::winning_side(state, winner)
}

/// Re-establish the CR 104 terminal-state invariant if an outer action path
/// overwrote the `WaitingFor::GameOver` produced by elimination or by [`end_game`]
/// (restored from [`GameState::game_end`] without a second `GameEvent::GameOver`).
pub(super) fn ensure_game_over_if_terminal(state: &mut GameState, events: &mut Vec<GameEvent>) {
    check_game_over(state, events);
}

/// CR 104.1 + CR 117.2e: while a resolution's carrier is installed no player has priority, so
/// everything parked outside the resolution stack at that moment was, by rule, started by that
/// resolution: its own instructions and payments (CR 608.2c), a spell it instructed a player to
/// cast (CR 608.2g) with that cast's cost roots, payment prompt and reversal record, mana abilities
/// activated while paying (CR 605.3a) and the triggered mana abilities they raised (CR 605.4a), the
/// CR 616.1 replacement choices any of those moves raised, and the sessions it opened (a library
/// search, CR 701.23a; a private look, CR 701.20e; a reveal, CR 701.20a). None of it is resumed in
/// a finished game, so it is dropped with the resolution. Nothing is settled, published or
/// reversed: the completed part of a paused cost already happened, the abilities it triggered would
/// only be put on the stack the next time a player would receive priority (CR 603.3), which a
/// finished game never reaches, and nothing moves (an instructed spell's announcement stays on the
/// stack with its card where it was, as every other spell of a finished game stays where it is).
/// Where the engine keeps a provisional priority window under a live carrier (a departure from
/// CR 502.4 / CR 514.3, or a Resolve All session), a root a player opened from that window is
/// dropped too: CR 104.1 owes it nothing either.
///
/// Without a carrier there is no resolution to own the parked work: a carrier-less frame
/// (a triggered mana ability, CR 605.4a; a beginning-of-game action, CR 103.6) belongs to the
/// process around it, so nothing is dropped here.
fn retire_parked_resolution_work(state: &mut GameState) {
    if state.resolving_stack_entry.is_none() {
        return;
    }
    state.pending_cast = None;
    state.pending_cost_move_resume = None;
    state.pending_deferred_life_cost_resume = None;
    state.pending_discard_for_cost = None;
    state.pending_triggered_mana_resume = None;
    state.spell_cast_reversal = None;
    state.pending_replacement = None;
    state.replacement_may_cost_paused = false;
    super::replacement::abandon_post_replacement_continuation(state);
    state.pending_liminal_entry_resume = None;
    // CR 104.1 + CR 614.12a: abandon the uncommitted projections and their
    // remaining batches; already-entered objects stay in their actual zones.
    state.liminal_entries.clear();
    state.payment_transaction = None;
    state.payment_transaction_replay = false;
    state.payment_transaction_just_handled = false;
    state.pending_player_scope_unless_payment = None;
    state.pending_player_scope_unless_punishment = None;
    state.pending_player_scope_sacrifice_choice = None;
    state.pending_player_scope_choice = None;
    state.pending_simultaneous_unless = None;
    state.pending_mass_library_order_choice = None;
    state.pending_discard_batch = None;
    state.pending_single_discard = None;
    state.pending_damage_post_loss = None;
    state.pending_damage_post_counter = None;
    state.pending_exile_from_top_until = None;
    state.pending_scoped_library_search = None;
    state.pending_player_scope_reveal = None;
    state.pending_library_search_delivery = None;
    state.pending_search_found_batch = None;
    state.pending_die_roll_instruction = None;
    state.pending_resolution_completion = None;
    state.entering_aura_authority = None;
    // The sessions the resolution opened end with it: a library search and the
    // control of its decision (CR 701.23a), a private look (CR 701.20e), and a
    // reveal (CR 701.20a). Static reveals are re-derived on the next derive pass.
    state.active_library_searches = Default::default();
    state.active_search_decision_controls = Default::default();
    state.private_look_ids.clear();
    state.private_look_player = None;
    state.revealed_cards.clear();
}

/// CR 104.1 + CR 603.3: a finished game never gives priority to publish queued
/// triggers. Retire their existing firing identities through the same authority
/// whether the game ended through elimination or during a resolution.
fn retire_finished_game_triggers(state: &mut GameState) {
    // Terminal: drop trigger scaffolding the client would otherwise show as
    // a stuck stack / ordering prompt.
    let mut terminal_firings = state
        .pending_trigger_order
        .take()
        .into_iter()
        .flat_map(|order| order.groups)
        .flat_map(|group| group.triggers)
        .map(|context| context.firing())
        .collect::<Vec<_>>();
    terminal_firings.extend(
        crate::game::triggers::withdraw_deferred(state, |_, _| true)
            .into_iter()
            .map(|context| context.firing()),
    );
    terminal_firings.extend(state.pending_trigger_firing.take());
    crate::game::triggers::release_pending_trigger_construction(state);
    // CR 117.3c: The construction priority recipient is scheduling state for
    // a batch that no longer exists. Leaving it installed would durably
    // serialize a departed player into a terminal `GameOver` snapshot — the
    // terminal snapshot. No re-point is needed: there is no later construction
    // to route.
    state.pending_trigger_construction_priority_recipient = None;
    for firing in terminal_firings {
        crate::game::lifecycle::record_delayed_terminal(
            firing,
            crate::game::lifecycle::DelayedTerminalDisposition::Eliminated,
        );
    }
}

/// CR 104.1: a game ends immediately, so a resolution still under way when it ended —
/// paused on a player's choice (a "you may", a cipher offer, a keep choice ...) — owes
/// nothing more: every frame it parked and its carrier are retired, the carrier with the
/// `Eliminated` disposition the game-over arm of `eliminate_players` gives the rest of a
/// finished game's scaffolding (CR 104.1: the CR 608.2n final part a spell still owes is not
/// performed either). Work the resolution parked outside the stack
/// (`retire_parked_resolution_work`) goes first, then its frames, then its carrier.
///
/// Ordinary game ends enter at the action boundary (`engine::settle_finished_game`), after
/// every resolver has unwound, with `game_end` as their authority. CR 117.2e: a resolver
/// still owns its choices and frames while it runs. `end_game` is not the place: a resolution
/// reaches it mid-chain (CR 104.2b effects, the CR 104.4b draw inside a repeat), and the same
/// chain can park a further prompt after it. A best-of-three match may already have replaced
/// `GameOver` with its sideboarding prompt; the wait is not the terminal authority.
///
/// An admitted trusted match forfeit enters at `match_flow::apply_trusted_match_forfeit`'s
/// own synchronous terminal boundary, outside any active resolver. Its authority is
/// `MatchPhase::Completed` together with `match_forfeit_result`: application-policy match
/// completion, not a CR game loss, so it needs no manufactured `game_end`. Neither a wait
/// nor a completed match phase alone authorizes this additional retirement path.
pub(super) fn retire_finished_game_resolution(state: &mut GameState) {
    if state.game_end.is_none()
        && !(state.match_phase == MatchPhase::Completed && state.match_forfeit_result.is_some())
    {
        return;
    }
    retire_game_resolution(state);
}

/// The retirement itself, for a terminal boundary that is its own authority:
/// [`retire_finished_game_resolution`] after its check, and
/// `match_flow::apply_trusted_match_settlement`, whose admitted settlement ends
/// the match outside any active resolver even when it names no winner (and so
/// records no `match_forfeit_result`).
pub(super) fn retire_game_resolution(state: &mut GameState) {
    // CR 104.1: a private pile prompt has no remaining authority when the game ends.
    state.private_library_piles = None;
    // CR 104.1: cleanup is turn-based work, not necessarily a resolving spell.
    // Retire its collection/settlement authority even without a resolution frame.
    // The admitted match-forfeit policy abandons that same work without delivery.
    if state.pending_cleanup_discards.take().is_some() {
        state.pending_replacement = None;
        state.replacement_may_cost_paused = false;
    }
    // A resolving spell may already have completed its final part. Its queued
    // triggers still belong to the ended game even after that carrier is gone.
    retire_finished_game_triggers(state);
    // CR 104.1: no later priority window can present queued miracle reveals,
    // remaining paradigm offers, or Gotcha offers, even without a live carrier.
    state.pending_miracle_offers.clear();
    state.pending_paradigm_remaining_offers = None;
    state.un_actions.pending_offers.clear();
    state.un_actions.gotcha_offers.clear();
    state.abandoned_cast = None;
    let resolution_live =
        state.resolving_stack_entry.is_some() || !state.resolution_stack.is_empty();
    if !resolution_live {
        return;
    }
    let resolving_entry = state.resolving_stack_entry.clone();
    let resolving_firing = state.resolving_trigger_firing;
    let resolving_metadata = state.resolving_stack_metadata.clone();
    // The parked work goes with its carrier: a parked frame can name a return-result
    // occurrence that the carrier's retirement clears, so neither may outlive the other.
    retire_parked_resolution_work(state);
    // Frames first, so the carrier abandonment below finds no continuation left to clear
    // instead of a direct-choice frame it cannot address.
    state.resolution_stack.abandon_all_frames();
    crate::game::stack::abandon_active_resolution_carrier(
        state,
        crate::game::lifecycle::DelayedTerminalDisposition::Eliminated,
    );
    // CR 104.1: the abandonment keeps an owed spell's carrier; a finished game retires it too.
    crate::game::stack::finish_resolving_stack_entry(
        state,
        crate::game::lifecycle::DelayedTerminalDisposition::Eliminated,
    );
    // CR 104.1 + CR 109.1 + CR 405.2 + CR 608.2g + CR 608.2n + CR 107.3a + CR 800.4:
    // Restore the resolving entry (spell or ability) to its pre-resolution
    // position on `state.stack` (below any spells cast during its resolution)
    // together with its `StackPaidSnapshot` (for spells) and trigger event batch
    // (for batched triggers) so the terminal board view matches the stack at the
    // moment the duel ended.
    if let Some(entry) = resolving_entry {
        if resolving_entry_is_restorable_to_stack(state, &entry)
            && preserves_terminal_duel_board(state)
            && !state.stack.iter().any(|e| e.id == entry.id)
        {
            let entry_id = entry.id;
            let is_triggered = matches!(
                entry.kind,
                crate::types::game_state::StackEntryKind::TriggeredAbility { .. }
            );
            let insert_index = resolving_metadata
                .as_ref()
                .map_or(state.stack.len(), |meta| {
                    meta.stack_index.min(state.stack.len())
                });
            state.stack.insert(insert_index, entry);
            if is_triggered {
                // `finish_resolving_stack_entry` above already settled any
                // `ReceiptEligible` delayed-trigger receipt via
                // `record_delayed_terminal(..., Eliminated)`. Record the
                // corresponding non-receipt firing carrier on the display-only
                // terminal stack row so `PersistedGameState` round-trips
                // without re-arming a retired receipt or requiring a cleared
                // prior-turn journal root.
                let terminal_firing = match resolving_firing {
                    Some(crate::types::identifiers::TriggerFiring::ReceiptEligible(_))
                    | Some(crate::types::identifiers::TriggerFiring::LegacyDelayed) => {
                        crate::types::identifiers::TriggerFiring::LegacyDelayed
                    }
                    _ => crate::types::identifiers::TriggerFiring::Ordinary,
                };
                state
                    .stack_trigger_firings
                    .insert(entry_id, terminal_firing);
            }
            if let Some(meta) = resolving_metadata {
                if let Some(paid_facts) = meta.paid_facts {
                    state.stack_paid_facts.insert(entry_id, paid_facts);
                }
                if let Some(trigger_event_batch) = meta.trigger_event_batch {
                    state
                        .stack_trigger_event_batches
                        .insert(entry_id, trigger_event_batch);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        ControlWindow, Effect, EffectKind, PostReplacementContinuation, QuantityExpr,
        ReplacementDefinition, ReplacementMode, ResolvedAbility, TargetRef,
    };
    use crate::types::actions::GameAction;
    use crate::types::counter::CounterType;
    use crate::types::format::FormatConfig;
    use crate::types::game_state::{
        ActivePlayerControl, CastingVariant, ExtraTurn, NamedChoiceSource,
        NamedChoiceSourceBinding, OpponentGuessOwner, OpponentGuessSource, PendingCast,
        PendingComponentDeliveryParent, PendingConniveReentry, PendingContinuation,
        PendingReplacement, PendingSpellResolution, PendingZoneChangeDelivery, PromptSourceBinding,
        ResolutionSourceRelatch, ScheduledTurnControl, StackEntry, StackEntryKind,
    };
    use crate::types::identifiers::ExtraTurnId;
    use crate::types::identifiers::{
        CardId, DelayedTriggerInstanceId, DelayedTriggerOrigin, DelayedTriggerToken, ObjectId,
        TriggerFiring,
    };
    use crate::types::mana::ManaCost;
    use crate::types::match_config::MatchType;
    use crate::types::proposed_event::{
        CounterCause, CounterPlacement, DrawEventStage, ProposedEvent,
    };
    use crate::types::replacements::ReplacementEvent;

    /// CR 800.4a + CR 400.11: `id` left the game: it is no object of it and in none of its zones.
    fn assert_left_the_game(state: &GameState, id: ObjectId) {
        assert!(
            !state.objects.contains_key(&id),
            "{id:?} is still an object of the game"
        );
        for zone in [
            Zone::Battlefield,
            Zone::Graveyard,
            Zone::Hand,
            Zone::Library,
            Zone::Exile,
            Zone::Command,
            Zone::Stack,
        ] {
            assert!(
                !super::super::targeting::zone_object_ids(state, zone).contains(&id),
                "{id:?} is still in {zone:?}"
            );
        }
        // `zone_object_ids` leaves out a phased-out permanent.
        assert!(!state.battlefield.contains(&id));
    }

    fn setup_two_player() -> GameState {
        let mut state = GameState::new_two_player(42);
        state.turn_number = 1;
        state
    }

    fn setup_three_player() -> GameState {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
        state.turn_number = 1;
        state
    }

    fn setup_2hg() -> GameState {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.turn_number = 1;
        state
    }

    fn setup_archenemy() -> GameState {
        let mut state = GameState::new(FormatConfig::archenemy(), 4, 42);
        state.turn_number = 1;
        state
    }

    fn source_context(
        state: &GameState,
        object_id: ObjectId,
    ) -> crate::types::game_state::TriggerSourceContext {
        crate::game::triggers::trigger_source_context_for_latch(
            state,
            state.objects.get(&object_id).expect("test source exists"),
        )
    }

    fn pending_source_bound_continuation(
        state: &GameState,
        source_id: ObjectId,
        controller: PlayerId,
    ) -> PendingContinuation {
        PendingContinuation::new(
            Box::new(ResolvedAbility::new(
                Effect::NoOp,
                Vec::new(),
                source_id,
                controller,
            )),
            state,
        )
    }

    fn install_receipt_eligible_resolution_sacrifice(
        state: &mut GameState,
        source_id: ObjectId,
        controller: PlayerId,
        payer: PlayerId,
        origin: DelayedTriggerOrigin,
    ) {
        let ability = ResolvedAbility::new(Effect::NoOp, Vec::new(), source_id, controller);
        crate::game::stack::begin_resolving_stack_entry(
            state,
            StackEntry {
                id: ObjectId(90_000),
                source_id,
                controller,
                kind: StackEntryKind::TriggeredAbility {
                    source_id,
                    ability: Box::new(ability.clone()),
                    condition: None,
                    trigger_event: None,
                    description: Some("receipt-eligible optional sacrifice".to_string()),
                    source_name: "Receipt source".to_string(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            },
            Some(TriggerFiring::ReceiptEligible(origin)),
        )
        .expect("the fixture begins with no carrier installed");
        let continuation = PendingContinuation::new(
            Box::new(ResolvedAbility::new(
                Effect::NoOp,
                Vec::new(),
                source_id,
                controller,
            )),
            state,
        );
        state.park_ability_continuation(continuation);
        state.push_optional_effect_frame(OptionalEffectFrame {
            completed_look: Default::default(),
            parked_poll: None,
            ability: Box::new(ability),
            trigger_event: None,
            trigger_events: Vec::new(),
            trigger_match_count: None,
            damage_total: None,
            return_result_occurrence: None,
            replacement_action: None,
            prompt_owner: crate::types::OptionalEffectPromptOwner::Frame,
        });
        state.waiting_for = WaitingFor::PayCost {
            player: payer,
            kind: PayCostKind::Sacrifice,
            choices: Vec::new(),
            count: 1,
            min_count: 0,
            resume: CostResume::Resolution,
        };
    }

    fn pending_search_found_batch(
        searcher: PlayerId,
        object_id: ObjectId,
    ) -> crate::types::game_state::PendingSearchFoundBatch {
        crate::types::game_state::PendingSearchFoundBatch {
            searcher,
            library_owner: Some(searcher),
            remaining: vec![crate::types::identifiers::ObjectIncarnationRef::of(
                object_id, 0,
            )],
            survivors: Vec::new(),
            current: None,
            continuation: crate::types::game_state::PendingSearchFoundContinuation::Standard {
                split: None,
            },
            visibility: crate::types::game_state::SearchFoundVisibility::Private,
        }
    }

    fn pending_search_found_zone_delivery(
        object_id: ObjectId,
    ) -> crate::types::game_state::PendingBatchDeliveries {
        let mut logical_zone_change_group = crate::types::game_state::LogicalZoneChangeGroup::new(
            crate::types::identifiers::LogicalZoneChangeGroupId(1),
            Vec::new(),
            Vec::new(),
        );
        logical_zone_change_group
            .latch_immediately_before(Vec::new(), Vec::new())
            .expect("test batch owner has explicit pre-delivery authority");
        crate::types::game_state::PendingBatchDeliveries {
            component_delivery_parent: None,
            library_reorder: None,
            logical_zone_change_group,
            paused_current: None,
            remaining: Vec::new(),
            destination: Zone::Exile,
            source_id: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: Some(
                crate::types::game_state::BatchCompletion::SearchFoundZoneDelivery {
                    object_id,
                    grant: None,
                },
            ),
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: Vec::new(),
            zone_change_record_start: 0,
            deferred_events: Vec::new(),
            staged: None,
            pre_entry_battlefield: None,
        }
    }

    fn pending_replacement_for(expected_event: ProposedEvent) -> PendingReplacement {
        PendingReplacement {
            damage_batch_id: Default::default(),
            damage_delivery_owner: None,
            settled_damage_guards: Default::default(),
            proposed: expected_event,
            token_substitute: None,
            sacrifice_provenance: None,
            destroy_provenance: None,
            candidates: Vec::new(),
            search_found_candidates: Vec::new(),
            ordering_peers: Vec::new(),
            depth: 0,
            is_optional: false,
            choice_player: None,
            exile_controller: None,
            exile_duration: None,
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            excess_recipient: None,
            lifelink_bonus: 0,
            source_incarnation: None,
            may_cost_paid: false,
            may_cost_remaining: None,
            delivery_boundary: None,
            unrepresentable_life_change: Default::default(),
        }
    }

    fn paused_zone_change_delivery(
        state: &GameState,
        object_id: ObjectId,
        source_id: ObjectId,
    ) -> PendingZoneChangeDelivery {
        let object = state
            .objects
            .get(&object_id)
            .expect("test paused member exists");
        PendingZoneChangeDelivery::new(
            ObjectIncarnationRef::from_object(object),
            ProposedEvent::zone_change(object_id, object.zone, Zone::Graveyard, Some(source_id)),
        )
    }

    fn pending_batch_request(
        object_id: ObjectId,
    ) -> crate::types::game_state::PendingBatchZoneMoveRequest {
        crate::types::game_state::PendingBatchZoneMoveRequest {
            with_entry_effect: None,
            host_restriction: None,
            object_id,
            destination: Zone::Graveyard,
            library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
            cause: crate::types::game_state::PendingBatchZoneChangeCause::StateBasedAction,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            enter_transformed: false,
            controller_override: None,
            enter_with_counters: Vec::new(),
            face_down_profile: None,
            chain_referent: crate::types::zones::ChainReferentIntent::Silent,
            attach_to: None,
            performed_by: None,
            ownership_actor: crate::types::proposed_event::EntryOwnershipActor::NoPlayer,
            library_placement: None,
            exile_duration: None,
            exile_controller: None,
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            replacement_applied: HashSet::new(),
            face_down_in_exile: crate::types::ability::ExileConcealment::Public,
        }
    }

    fn pending_change_zone_iteration(
        group: crate::types::game_state::LogicalZoneChangeGroup,
        paused_current: Option<PendingZoneChangeDelivery>,
        remaining: Vec<ObjectId>,
        source_id: ObjectId,
        controller: PlayerId,
    ) -> crate::types::game_state::PendingChangeZoneIteration {
        crate::types::game_state::PendingChangeZoneIteration {
            library_reorder: None,
            pending_return_result_producer: None,
            logical_zone_change_group: group,
            paused_current,
            remaining: remaining
                .into_iter()
                .map(
                    |object_id| crate::types::game_state::ChangeZoneMemberEntry {
                        object_id,
                        enter_with_counters: Vec::new(),
                        enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                        enters_attacking: false,
                    },
                )
                .collect(),
            source_id,
            controller,
            performed_by: controller,
            origin: Some(Zone::Battlefield),
            destination: Zone::Graveyard,
            enter_transformed: false,
            enters_under_player: None,
            duration: None,
            track_exiled_by_source: false,
            face_down_in_exile: crate::types::ability::ExileConcealment::Public,
            moved_count: None,
            face_down_profile: None,
            with_entry_effect: None,
            host_restriction: None,
            library_placement: None,
            library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
            enter_attached_to: None,
            effect_kind: EffectKind::ChangeZone,
        }
    }

    /// CR 800.4a: An owner leaving while a heterogeneous batch is parked must
    /// remove only that undelivered exact member. The shared owner retains the
    /// surviving tail, but the original group records no synthetic move for the
    /// abandoned member.
    #[test]
    fn leaving_owner_prunes_only_its_undelivered_pending_batch_member() {
        let mut state = setup_three_player();
        let leaving = create_object(
            &mut state,
            CardId(710),
            PlayerId(1),
            "Leaving batch member".to_string(),
            Zone::Battlefield,
        );
        let surviving = create_object(
            &mut state,
            CardId(711),
            PlayerId(0),
            "Surviving batch member".to_string(),
            Zone::Battlefield,
        );
        let mut group = state.allocate_logical_zone_change_group(
            &crate::types::game_state::ZoneChangeAnnouncement::all(
                &[leaving, surviving],
                Zone::Graveyard,
            ),
        );
        group
            .latch_immediately_before(Vec::new(), Vec::new())
            .expect("parked batch has its pre-delivery authority");
        group.immediately_before_suppress_triggers.push(
            crate::types::game_state::LatchedSuppressTrigger {
                source_context: source_context(&state, leaving),
                source_filter: crate::types::ability::TargetFilter::Any,
                trigger_source_filter: None,
                events: vec![crate::types::statics::SuppressedTriggerEvent::Dies],
                completed_occurrences_only: None,
            },
        );
        state.push_batch_delivery(crate::types::game_state::PendingBatchDeliveries {
            component_delivery_parent: None,
            library_reorder: None,
            logical_zone_change_group: group,
            paused_current: None,
            remaining: vec![leaving, surviving],
            destination: Zone::Graveyard,
            source_id: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: vec![
                crate::types::game_state::PendingBatchZoneMoveRequest {
                    object_id: leaving,
                    destination: Zone::Graveyard,
                    cause: crate::types::game_state::PendingBatchZoneChangeCause::StateBasedAction,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    enter_transformed: false,
                    controller_override: None,
                    enter_with_counters: Vec::new(),
                    face_down_profile: None,
                    chain_referent: crate::types::zones::ChainReferentIntent::Silent,
                    attach_to: None,
                    performed_by: None,
                    ownership_actor: crate::types::proposed_event::EntryOwnershipActor::NoPlayer,
                    with_entry_effect: None,
                    host_restriction: None,
                    library_placement: None,
                    library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
                    exile_duration: None,
                    exile_controller: None,
                    exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
                    replacement_applied: HashSet::new(),
                    face_down_in_exile: crate::types::ability::ExileConcealment::Public,
                },
                crate::types::game_state::PendingBatchZoneMoveRequest {
                    object_id: surviving,
                    destination: Zone::Graveyard,
                    cause: crate::types::game_state::PendingBatchZoneChangeCause::StateBasedAction,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    enter_transformed: false,
                    controller_override: None,
                    enter_with_counters: Vec::new(),
                    face_down_profile: None,
                    chain_referent: crate::types::zones::ChainReferentIntent::Silent,
                    attach_to: None,
                    performed_by: None,
                    ownership_actor: crate::types::proposed_event::EntryOwnershipActor::NoPlayer,
                    with_entry_effect: None,
                    host_restriction: None,
                    library_placement: None,
                    library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
                    exile_duration: None,
                    exile_controller: None,
                    exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
                    replacement_applied: HashSet::new(),
                    face_down_in_exile: crate::types::ability::ExileConcealment::Public,
                },
            ],
            attempted: vec![leaving, surviving],
            zone_change_record_start: 0,
            deferred_events: Vec::new(),
            staged: None,
            pre_entry_battlefield: None,
        });

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        let batch = state
            .active_batch_delivery()
            .expect("the surviving member keeps the shared batch parked");
        assert_eq!(batch.remaining, vec![surviving]);
        assert_eq!(
            batch
                .requests
                .iter()
                .map(|request| request.object_id)
                .collect::<Vec<_>>(),
            vec![surviving]
        );
        assert_eq!(batch.attempted, vec![leaving, surviving]);
        assert!(matches!(
            batch.logical_zone_change_group.terminal_outcomes.as_slice(),
            [
                crate::types::game_state::LogicalZoneChangeTerminalOutcome::AbandonedByPlayerLeft,
                crate::types::game_state::LogicalZoneChangeTerminalOutcome::Pending,
            ]
        ));
        assert!(
            batch
                .logical_zone_change_group
                .immediately_before_suppress_triggers
                .is_empty(),
            "a leaving owner's latched suppression source cannot survive the pause"
        );

        crate::game::zone_pipeline::drain_pending_batch_deliveries(&mut state, &mut events);
        assert!(state.active_batch_delivery().is_none());
        assert_left_the_game(&state, leaving);
        assert_eq!(state.objects[&surviving].zone, Zone::Graveyard);
        assert_eq!(
            events
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        GameEvent::ZoneChanged {
                            object_id,
                            to: Zone::Exile,
                            ..
                        } if *object_id == leaving
                    )
                })
                .count(),
            1,
            "the departure is the leaving member's only move"
        );
        assert!(!events.iter().any(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged {
                    object_id,
                    to: Zone::Graveyard,
                    ..
                } if *object_id == leaving
            )
        }));
    }

    /// CR 800.4a + CR 616.1: A leaving owner can be the paused batch member
    /// while a living player owns the replacement prompt and a survivor remains
    /// in the batch tail. The departure cancels only that exact unfinished
    /// delivery; the tail must drain without trying to complete it a second time.
    #[test]
    fn leaving_owner_cancels_paused_batch_member_and_drains_surviving_tail() {
        let mut state = setup_three_player();
        let leaving = create_object(
            &mut state,
            CardId(712),
            PlayerId(1),
            "Paused leaving batch member".to_string(),
            Zone::Battlefield,
        );
        let surviving = create_object(
            &mut state,
            CardId(713),
            PlayerId(0),
            "Surviving batch tail".to_string(),
            Zone::Battlefield,
        );
        let mut group = state.allocate_logical_zone_change_group(
            &crate::types::game_state::ZoneChangeAnnouncement::all(
                &[leaving, surviving],
                Zone::Graveyard,
            ),
        );
        group
            .latch_immediately_before(Vec::new(), Vec::new())
            .expect("parked batch has its pre-delivery authority");
        let paused = paused_zone_change_delivery(&state, leaving, ObjectId(900));
        state.pending_replacement = Some(pending_replacement_for(paused.expected_event.clone()));
        state.waiting_for = WaitingFor::ReplacementChoice {
            player: PlayerId(0),
            candidate_count: 1,
            candidates: Vec::new(),
            kind: Default::default(),
            last_applied_decides: false,
            remember_identity: None,
        };
        state.push_batch_delivery(crate::types::game_state::PendingBatchDeliveries {
            component_delivery_parent: None,
            staged: None,
            library_reorder: None,
            logical_zone_change_group: group,
            paused_current: Some(paused),
            remaining: vec![surviving],
            destination: Zone::Graveyard,
            source_id: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: vec![leaving, surviving],
            zone_change_record_start: 0,
            deferred_events: Vec::new(),
            pre_entry_battlefield: None,
        });

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        let batch = state
            .active_batch_delivery()
            .expect("surviving tail retains its shared batch owner");
        assert!(batch.paused_current.is_none());
        assert_eq!(batch.remaining, vec![surviving]);
        assert!(state.pending_replacement.is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));

        crate::game::zone_pipeline::drain_pending_batch_deliveries(&mut state, &mut events);
        assert!(state.active_batch_delivery().is_none());
        assert_left_the_game(&state, leaving);
        assert_eq!(state.objects[&surviving].zone, Zone::Graveyard);
    }

    /// CR 603.2c + CR 731.3: while a merged permanent's component child is
    /// active, the announcing owner beneath it still holds the occurrences it
    /// collected for its own settlement. The retained-occurrence authority that
    /// the post-action scan and a concession's trigger pass share reaches that
    /// owner through the child's link, and only through it.
    #[test]
    fn retained_occurrences_include_the_announcing_owner_beneath_a_component_child() {
        let mut state = setup_three_player();
        let original = create_object(
            &mut state,
            CardId(719),
            PlayerId(1),
            "Merged original member".to_string(),
            Zone::Battlefield,
        );
        let departed = create_object(
            &mut state,
            CardId(720),
            PlayerId(0),
            "Owner's earlier member".to_string(),
            Zone::Battlefield,
        );
        let mut delivery = Vec::new();
        crate::game::zones::move_to_zone(&mut state, departed, Zone::Graveyard, &mut delivery);
        let collected = delivery
            .iter()
            .find(|event| matches!(event, GameEvent::ZoneChanged { .. }))
            .cloned()
            .expect("the earlier member's departure is recorded");
        let mut owner_group = state.allocate_logical_zone_change_group(
            &crate::types::game_state::ZoneChangeAnnouncement::all(&[original], Zone::Graveyard),
        );
        owner_group
            .latch_immediately_before(Vec::new(), Vec::new())
            .expect("owner group latches");
        owner_group
            .append_delivery_events(std::slice::from_ref(&collected))
            .expect("owner retains its collected occurrence");
        let owner_group_id = owner_group.logical_group_id;
        let mut child_group = state.allocate_logical_zone_change_group(
            &crate::types::game_state::ZoneChangeAnnouncement::all(&[original], Zone::Graveyard),
        );
        child_group
            .latch_immediately_before(Vec::new(), Vec::new())
            .expect("child group latches");
        let paused = paused_zone_change_delivery(&state, original, ObjectId(901));
        state.push_batch_delivery(crate::types::game_state::PendingBatchDeliveries {
            staged: None,
            library_reorder: None,
            component_delivery_parent: None,
            logical_zone_change_group: owner_group,
            paused_current: Some(paused.clone()),
            remaining: Vec::new(),
            destination: Zone::Graveyard,
            source_id: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: vec![original],
            zone_change_record_start: 0,
            deferred_events: Vec::new(),
            pre_entry_battlefield: None,
        });
        state.push_batch_delivery(crate::types::game_state::PendingBatchDeliveries {
            staged: None,
            library_reorder: None,
            component_delivery_parent: Some(PendingComponentDeliveryParent {
                inherited_arrangements: Vec::new(),
                parent_group_id: owner_group_id,
                member: paused.member,
                expected_event: paused.expected_event.clone(),
            }),
            logical_zone_change_group: child_group,
            paused_current: None,
            remaining: Vec::new(),
            destination: Zone::Graveyard,
            source_id: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: vec![original],
            zone_change_record_start: 0,
            deferred_events: Vec::new(),
            pre_entry_battlefield: None,
        });

        assert!(
            crate::game::engine_priority::retained_logical_zone_events(&state).contains(&collected),
            "the linked child exposes its announcing owner's retained occurrence"
        );
        state
            .active_batch_delivery_mut()
            .expect("child is active")
            .component_delivery_parent = None;
        assert!(
            !crate::game::engine_priority::retained_logical_zone_events(&state)
                .contains(&collected),
            "an unlinked batch never reaches a frame beneath it"
        );
    }

    /// CR 800.4a + CR 616.1: an eliminated original member cancels only its
    /// exact paused obligation in a linked component pair. Both logical groups
    /// retire that identity, and the relation is retained for the whole sweep so
    /// a second leaver-owned parent-tail member still retires from the original
    /// owner's remaining/requests. The relation then stays as the owner's resume
    /// obligation: one drain settles the child and resumes the surviving tail.
    #[test]
    fn leaving_original_member_retires_linked_component_pair_obligation() {
        let mut state = setup_three_player();
        let leaving = create_object(
            &mut state,
            CardId(716),
            PlayerId(1),
            "Leaving original member".to_string(),
            Zone::Battlefield,
        );
        // A second leaver-owned parent-tail member. The first visit cancels the
        // original pause; the relation must survive so this later member still
        // retires from the original owner's remaining/requests.
        let leaving_tail = create_object(
            &mut state,
            CardId(717),
            PlayerId(1),
            "Second leaving original tail".to_string(),
            Zone::Battlefield,
        );
        let surviving = create_object(
            &mut state,
            CardId(718),
            PlayerId(0),
            "Surviving original tail".to_string(),
            Zone::Battlefield,
        );
        let mut parent_group = state.allocate_logical_zone_change_group(
            &crate::types::game_state::ZoneChangeAnnouncement::all(
                &[leaving, leaving_tail, surviving],
                Zone::Graveyard,
            ),
        );
        parent_group
            .latch_immediately_before(Vec::new(), Vec::new())
            .expect("parent group latches");
        let parent_group_id = parent_group.logical_group_id;
        let mut child_group = state.allocate_logical_zone_change_group(
            &crate::types::game_state::ZoneChangeAnnouncement::all(&[leaving], Zone::Graveyard),
        );
        child_group
            .latch_immediately_before(Vec::new(), Vec::new())
            .expect("child group latches");
        let paused = paused_zone_change_delivery(&state, leaving, ObjectId(901));
        state.pending_replacement = Some(pending_replacement_for(paused.expected_event.clone()));
        state.waiting_for = WaitingFor::ReplacementChoice {
            player: PlayerId(0),
            candidate_count: 1,
            candidates: Vec::new(),
            kind: Default::default(),
            last_applied_decides: false,
            remember_identity: None,
        };
        state.push_batch_delivery(crate::types::game_state::PendingBatchDeliveries {
            staged: None,
            library_reorder: None,
            component_delivery_parent: None,
            logical_zone_change_group: parent_group,
            paused_current: Some(paused.clone()),
            remaining: vec![leaving_tail, surviving],
            destination: Zone::Graveyard,
            source_id: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: vec![
                pending_batch_request(leaving_tail),
                pending_batch_request(surviving),
            ],
            attempted: vec![leaving, leaving_tail, surviving],
            zone_change_record_start: 0,
            deferred_events: Vec::new(),
            pre_entry_battlefield: None,
        });
        state.push_batch_delivery(crate::types::game_state::PendingBatchDeliveries {
            staged: None,
            library_reorder: None,
            component_delivery_parent: Some(PendingComponentDeliveryParent {
                inherited_arrangements: Vec::new(),
                parent_group_id,
                member: paused.member,
                expected_event: paused.expected_event.clone(),
            }),
            logical_zone_change_group: child_group,
            paused_current: None,
            remaining: Vec::new(),
            destination: Zone::Graveyard,
            source_id: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: vec![leaving],
            zone_change_record_start: 0,
            deferred_events: Vec::new(),
            pre_entry_battlefield: None,
        });
        state
            .resolution_stack
            .batch_delivery_owner_mut(parent_group_id)
            .expect("the linked pair validates before elimination");

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        let child = state
            .active_batch_delivery()
            .expect("the child remains the active owner");
        assert_eq!(
            child
                .component_delivery_parent
                .as_ref()
                .map(|link| link.parent_group_id),
            Some(parent_group_id),
            "the owner's resume obligation survives the retired member"
        );
        assert!(child.remaining.is_empty());
        assert_eq!(
            child.logical_zone_change_group.terminal_outcomes,
            vec![crate::types::game_state::LogicalZoneChangeTerminalOutcome::AbandonedByPlayerLeft]
        );
        assert!(state.pending_replacement.is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));

        let wire = serde_json::to_value(&state).expect("linked pair serializes");
        let frames = wire["resolution_stack"]["frames"]
            .as_array()
            .expect("frames serialize");
        assert_eq!(frames.len(), 2);
        assert_eq!(
            frames[0]["data"]["paused_current"],
            serde_json::Value::Null,
            "the original obligation is discharged rather than left paused"
        );
        assert_eq!(
            frames[0]["data"]["remaining"],
            serde_json::to_value(vec![surviving]).expect("surviving id serializes")
        );
        let requests = frames[0]["data"]["requests"]
            .as_array()
            .expect("the original tail retains its requests");
        assert_eq!(
            requests.len(),
            1,
            "both leaver-owned tail requests retire from the original owner"
        );
        assert_eq!(
            requests[0]["object_id"],
            serde_json::to_value(surviving).expect("surviving id serializes")
        );
        let abandoned = serde_json::to_value(
            crate::types::game_state::LogicalZoneChangeTerminalOutcome::AbandonedByPlayerLeft,
        )
        .expect("abandoned outcome serializes");
        let pending = serde_json::to_value(
            crate::types::game_state::LogicalZoneChangeTerminalOutcome::Pending,
        )
        .expect("pending outcome serializes");
        assert_eq!(
            frames[0]["data"]["logical_zone_change_group"]["terminal_outcomes"],
            serde_json::json!([abandoned.clone(), abandoned.clone(), pending]),
            "the original group retires both leaving members and keeps its surviving tail"
        );
        assert_eq!(
            frames[1]["data"]["logical_zone_change_group"]["terminal_outcomes"],
            serde_json::json!([abandoned]),
            "the child group retires the same leaving member"
        );

        let restored: GameState =
            serde_json::from_value(wire).expect("the retained obligation restores");
        assert!(restored
            .active_batch_delivery()
            .is_some_and(|child| child.component_delivery_parent.is_some()));

        crate::game::zone_pipeline::drain_pending_batch_deliveries(&mut state, &mut events);
        assert!(
            state.resolution_stack.is_empty(),
            "the settled child resumes its owner's surviving tail in the same drain"
        );
        assert_left_the_game(&state, leaving);
        assert_left_the_game(&state, leaving_tail);
        assert_eq!(state.objects[&surviving].zone, Zone::Graveyard);
    }

    /// CR 800.4a + CR 616.1: A living controller's paused ChangeZone family
    /// retains its surviving tail, but must discard an eliminated owner's exact
    /// paused member and coupled replacement before it resumes.
    #[test]
    fn leaving_owner_cancels_paused_change_zone_member_and_drains_surviving_tail() {
        let mut state = setup_three_player();
        let leaving = create_object(
            &mut state,
            CardId(714),
            PlayerId(1),
            "Paused leaving change-zone member".to_string(),
            Zone::Battlefield,
        );
        let surviving = create_object(
            &mut state,
            CardId(715),
            PlayerId(0),
            "Surviving change-zone tail".to_string(),
            Zone::Battlefield,
        );
        let mut group = state.allocate_logical_zone_change_group(
            &crate::types::game_state::ZoneChangeAnnouncement::all(
                &[leaving, surviving],
                Zone::Graveyard,
            ),
        );
        group
            .latch_immediately_before(Vec::new(), Vec::new())
            .expect("parked iteration has its pre-delivery authority");
        let paused = paused_zone_change_delivery(&state, leaving, ObjectId(901));
        state.pending_replacement = Some(pending_replacement_for(paused.expected_event.clone()));
        state.waiting_for = WaitingFor::ReplacementChoice {
            player: PlayerId(0),
            candidate_count: 1,
            candidates: Vec::new(),
            kind: Default::default(),
            last_applied_decides: false,
            remember_identity: None,
        };
        state.push_change_zone_iteration(pending_change_zone_iteration(
            group,
            Some(paused),
            vec![surviving],
            ObjectId(901),
            PlayerId(0),
        ));

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert!(state.pending_replacement.is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));

        assert!(state.active_change_zone_frame().is_none());
        assert_left_the_game(&state, leaving);
        assert_eq!(state.objects[&surviving].zone, Zone::Graveyard);
    }
    #[test]
    fn leaving_named_choice_chooser_abandons_the_whole_source_bound_family() {
        let mut state = setup_three_player();
        let source = create_object(
            &mut state,
            CardId(700),
            PlayerId(0),
            "Persisted choice source".to_string(),
            Zone::Battlefield,
        );
        let context = source_context(&state, source);
        state.waiting_for = WaitingFor::NamedChoice {
            substituted_quality: None,
            purpose: None,
            prior_quality_choices: vec![],
            decision_subject_id: None,
            free_entry: None,
            player: PlayerId(1),
            choice_type: crate::types::ability::ChoiceType::Labeled {
                options: vec!["chosen".to_string()],
            },
            options: vec!["chosen".to_string()],
            source: Some(NamedChoiceSource::from_trigger_source(
                context,
                NamedChoiceSourceBinding::ExactObjectAndResolution,
            )),
            persist_player: None,
        };
        state.park_ability_continuation(pending_source_bound_continuation(
            &state,
            source,
            PlayerId(0),
        ));
        state.resolution_source_relatch = Some(ResolutionSourceRelatch {
            object_id: source,
            original_stamp: state.objects[&source].incarnation,
            current_incarnation: state.objects[&source].incarnation,
        });

        eliminate_player(
            &mut state,
            PlayerId(1),
            LossReason::Conceded,
            &mut Vec::new(),
        );

        assert!(state.active_ability_continuation().is_none());
        assert!(state.resolving_stack_entry.is_none());
        assert!(state.resolution_source_relatch.is_none());
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority {
                player: PlayerId(2)
            }
        ));
    }

    #[test]
    fn controller_exit_terminalizes_receipt_eligible_resolution_as_eliminated() {
        let mut state = setup_three_player();
        let source = create_object(
            &mut state,
            CardId(702),
            PlayerId(0),
            "Receipt source".to_string(),
            Zone::Battlefield,
        );
        let origin = DelayedTriggerOrigin {
            token: DelayedTriggerToken(702),
            instance: DelayedTriggerInstanceId(702),
            source_id: source,
            offer_id: None,
        };
        install_receipt_eligible_resolution_sacrifice(
            &mut state,
            source,
            PlayerId(0),
            PlayerId(1),
            origin,
        );

        let lifecycle = crate::game::lifecycle::enter_action_frame();
        eliminate_player(
            &mut state,
            PlayerId(0),
            LossReason::Conceded,
            &mut Vec::new(),
        );
        let facts = lifecycle
            .take_outer_facts()
            .expect("outer elimination owns lifecycle facts");

        assert_eq!(
            facts.receipt_terminal_disposition(origin),
            Some(crate::game::lifecycle::DelayedTerminalDisposition::Eliminated)
        );
        assert!(state.resolving_stack_entry.is_none());
        assert!(state.resolving_trigger_firing.is_none());
    }

    #[test]
    fn terminal_payer_exit_terminalizes_staged_receipt_as_eliminated() {
        let mut state = setup_two_player();
        let source = create_object(
            &mut state,
            CardId(703),
            PlayerId(0),
            "Receipt source".to_string(),
            Zone::Battlefield,
        );
        let origin = DelayedTriggerOrigin {
            token: DelayedTriggerToken(703),
            instance: DelayedTriggerInstanceId(703),
            source_id: source,
            offer_id: None,
        };
        install_receipt_eligible_resolution_sacrifice(
            &mut state,
            source,
            PlayerId(0),
            PlayerId(1),
            origin,
        );

        let lifecycle = crate::game::lifecycle::enter_action_frame();
        eliminate_player(
            &mut state,
            PlayerId(1),
            LossReason::Conceded,
            &mut Vec::new(),
        );
        let facts = lifecycle
            .take_outer_facts()
            .expect("outer elimination owns lifecycle facts");

        assert_eq!(
            facts.receipt_terminal_disposition(origin),
            Some(crate::game::lifecycle::DelayedTerminalDisposition::Eliminated)
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));
        assert!(state.resolving_stack_entry.is_none());
        assert!(state.resolving_trigger_firing.is_none());
    }

    #[test]
    fn leaving_persisted_named_choice_player_abandons_the_whole_family() {
        let mut state = setup_three_player();
        state.waiting_for = WaitingFor::NamedChoice {
            substituted_quality: None,
            purpose: None,
            prior_quality_choices: vec![],
            decision_subject_id: None,
            free_entry: None,
            player: PlayerId(0),
            choice_type: crate::types::ability::ChoiceType::Labeled {
                options: vec!["chosen".to_string()],
            },
            options: vec!["chosen".to_string()],
            source: None,
            persist_player: Some(PlayerId(1)),
        };
        state.park_ability_continuation(pending_source_bound_continuation(
            &state,
            ObjectId(700),
            PlayerId(0),
        ));

        eliminate_player(
            &mut state,
            PlayerId(1),
            LossReason::Conceded,
            &mut Vec::new(),
        );

        assert!(state.active_ability_continuation().is_none());
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority {
                player: PlayerId(2)
            }
        ));
    }

    #[test]
    fn leaving_opponent_guess_source_owner_abandons_private_authority() {
        let mut state = setup_three_player();
        let source = create_object(
            &mut state,
            CardId(701),
            PlayerId(0),
            "Opponent guess source".to_string(),
            Zone::Battlefield,
        );
        let context = source_context(&state, source);
        state.waiting_for = WaitingFor::OpponentGuess {
            player: PlayerId(1),
            options: vec!["Yes".to_string(), "No".to_string()],
            choice_type: crate::types::ability::ChoiceType::Labeled {
                options: vec!["Yes".to_string(), "No".to_string()],
            },
            source: OpponentGuessSource {
                prompt: PromptSourceBinding::from_trigger_source(&context),
            },
            owner: Some(Box::new(OpponentGuessOwner {
                context,
                committed_choice: None,
            })),
            proposition_truth: Some(true),
        };
        state.park_ability_continuation(pending_source_bound_continuation(
            &state,
            source,
            PlayerId(0),
        ));

        eliminate_player(
            &mut state,
            PlayerId(0),
            LossReason::Conceded,
            &mut Vec::new(),
        );

        assert!(state.active_ability_continuation().is_none());
        assert!(state.resolving_stack_entry.is_none());
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority {
                player: PlayerId(1)
            }
        ));
    }

    #[test]
    fn searched_zone_owner_elimination_settles_ordinary_search_as_empty() {
        use crate::types::ability::{
            ControllerRef, QuantityExpr, SearchSelectionConstraint, TargetFilter, TypedFilter,
        };

        let mut state = setup_three_player();
        let candidate = create_object(
            &mut state,
            CardId(90),
            PlayerId(1),
            "Departing library card".to_string(),
            Zone::Library,
        );
        let shuffle = ResolvedAbility::new(
            Effect::Shuffle {
                target: TargetFilter::Controller,
            },
            Vec::new(),
            ObjectId(900),
            PlayerId(0),
        );
        let search = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: Some(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::Opponent),
                )),
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![Zone::Library],
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(900),
            PlayerId(0),
        );
        let mut events = Vec::new();
        crate::game::effects::search_library::resolve(&mut state, &search, &mut events)
            .expect("start opponent-library search");
        state.park_ability_continuation(crate::types::game_state::PendingContinuation::new(
            Box::new(shuffle),
            &state,
        ));
        assert!(matches!(
            state.waiting_for,
            WaitingFor::SearchChoice {
                player: PlayerId(0),
                ..
            }
        ));
        events.clear();

        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert!(state.active_library_searches.get(&PlayerId(0)).is_none());
        assert!(state.active_search_decision_controls.is_empty());
        assert!(state.active_ability_continuation().is_none());
        assert!(state.pending_search_found_batch.is_none());
        assert!(state.pending_replacement.is_none());
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: crate::types::ability::EffectKind::Shuffle,
                ..
            }
        )));
        assert_ne!(
            state.objects.get(&candidate).map(|object| object.zone),
            Some(Zone::Hand)
        );
    }

    #[test]
    fn searched_zone_owner_elimination_reconciles_prompt_without_hidden_provenance() {
        use crate::types::ability::{
            ControllerRef, QuantityExpr, SearchSelectionConstraint, TargetFilter, TypedFilter,
        };

        for source_zones in [vec![Zone::Graveyard], vec![Zone::Hand, Zone::Graveyard]] {
            let exercise_prompt_independent_reconciliation = source_zones.len() > 1;
            let mut state = GameState::new(FormatConfig::free_for_all(), 4, 42);
            state.turn_number = 1;
            state.turn_decision_controller = Some(PlayerId(2));
            create_object(
                &mut state,
                CardId(91),
                PlayerId(1),
                "Departing grave candidate".to_string(),
                Zone::Graveyard,
            );
            let search = ResolvedAbility::new(
                Effect::SearchLibrary {
                    filter: TargetFilter::Any,
                    count: QuantityExpr::Fixed { value: 1 },
                    reveal: false,
                    target_player: Some(TargetFilter::Typed(
                        TypedFilter::default().controller(ControllerRef::Opponent),
                    )),
                    selection_constraint: SearchSelectionConstraint::None,
                    split: None,
                    zone_selection: Default::default(),
                    source_zones,
                },
                vec![TargetRef::Player(PlayerId(1))],
                ObjectId(901),
                PlayerId(0),
            );
            let mut events = Vec::new();
            crate::game::effects::search_library::resolve(&mut state, &search, &mut events)
                .expect("start cross-owner nonlibrary search");
            assert!(state.active_library_searches.is_empty());
            assert_eq!(
                state
                    .active_search_decision_controls
                    .get(&PlayerId(0))
                    .unwrap()
                    .searched_zone_owner,
                PlayerId(1)
            );
            assert!(matches!(
                state
                    .active_search_decision_controls
                    .get(&PlayerId(0))
                    .unwrap()
                    .authority,
                ActiveSearchDecisionAuthority::LatchedController {
                    controller: PlayerId(2)
                }
            ));
            eliminate_player(&mut state, PlayerId(2), LossReason::Conceded, &mut events);
            assert!(matches!(
                state
                    .active_search_decision_controls
                    .get(&PlayerId(0))
                    .unwrap()
                    .authority,
                ActiveSearchDecisionAuthority::SearcherFallback
            ));
            if exercise_prompt_independent_reconciliation {
                state.waiting_for = WaitingFor::Priority {
                    player: PlayerId(0),
                };
            }

            eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

            assert!(state.active_library_searches.get(&PlayerId(0)).is_none());
            assert!(state.active_search_decision_controls.is_empty());
            assert!(state.pending_search_found_batch.is_none());
            assert!(!matches!(
                state.waiting_for,
                WaitingFor::SearchChoice { .. }
            ));
        }
    }

    #[test]
    fn scoped_searcher_elimination_prunes_paused_delivery_resume_keys() {
        let mut state = setup_three_player();
        let ability = ResolvedAbility::new(
            Effect::Shuffle {
                target: crate::types::ability::TargetFilter::Controller,
            },
            Vec::new(),
            ObjectId(902),
            PlayerId(0),
        );
        state.pending_scoped_library_search =
            Some(crate::types::game_state::PendingScopedLibrarySearch {
                completion: Default::default(),
                ability: Box::new(ability),
                phase: crate::types::game_state::ScopedLibrarySearchPhase::Delivering {
                    placement: None,
                    search_keys: vec![PlayerId(0), PlayerId(1), PlayerId(2)],
                },
                after_scope: None,
            });
        let mut batch = pending_search_found_zone_delivery(ObjectId(77));
        batch.completion = Some(
            crate::types::game_state::BatchCompletion::LibrarySearchDeliverySettled {
                resume: crate::types::game_state::LibrarySearchDeliveryResume::Scoped {
                    player: PlayerId(0),
                    source_id: ObjectId(902),
                    search_keys: vec![PlayerId(0), PlayerId(1), PlayerId(2)],
                    grants: Vec::new(),
                    after_scope: None,
                },
            },
        );
        state.push_batch_delivery(batch);

        eliminate_player(
            &mut state,
            PlayerId(1),
            LossReason::Conceded,
            &mut Vec::new(),
        );

        let phase_keys = match &state.pending_scoped_library_search.as_ref().unwrap().phase {
            crate::types::game_state::ScopedLibrarySearchPhase::Delivering {
                search_keys, ..
            } => search_keys,
            _ => panic!("delivery phase must remain parked"),
        };
        assert_eq!(phase_keys, &vec![PlayerId(0), PlayerId(2)]);
        let resume_keys = match state
            .active_batch_delivery()
            .and_then(|batch| batch.completion.as_ref())
            .unwrap()
        {
            crate::types::game_state::BatchCompletion::LibrarySearchDeliverySettled {
                resume:
                    crate::types::game_state::LibrarySearchDeliveryResume::Scoped {
                        search_keys, ..
                    },
            } => search_keys,
            _ => panic!("scoped completion must remain parked"),
        };
        assert_eq!(resume_keys, &vec![PlayerId(0), PlayerId(2)]);
    }

    #[test]
    fn scoped_shuffle_placement_prunes_departed_survivor_before_resume() {
        use crate::game::game_object::ObjectIncarnationRefExt;
        use crate::types::ability::LibraryPosition;
        use crate::types::events::PlayerActionKind;
        use crate::types::game_state::{
            BatchCompletion, LibrarySearchDeliveryResume, PendingScopedLibrarySearch,
            ScopedLibrarySearchCompletion, ScopedLibrarySearchPhase, ScopedShufflePlacement,
        };
        use crate::types::identifiers::{CardId, ObjectIncarnationRef};

        let mut state = setup_three_player();
        let search_keys = vec![PlayerId(1), PlayerId(2)];
        let survivors: Vec<_> = search_keys
            .iter()
            .map(|&searcher| {
                crate::game::zones::create_object(
                    &mut state,
                    CardId(1),
                    searcher,
                    "Other card".into(),
                    Zone::Library,
                );
                let found = crate::game::zones::create_object(
                    &mut state,
                    CardId(2),
                    searcher,
                    "Found card".into(),
                    Zone::Library,
                );
                (
                    searcher,
                    ObjectIncarnationRef::from_object(&state.objects[&found]),
                )
            })
            .collect();
        let source_id = ObjectId(902);
        state.pending_scoped_library_search = Some(PendingScopedLibrarySearch {
            ability: Box::new(ResolvedAbility::new(
                Effect::Shuffle {
                    target: crate::types::ability::TargetFilter::Controller,
                },
                Vec::new(),
                source_id,
                PlayerId(0),
            )),
            completion: ScopedLibrarySearchCompletion::ShuffleThenPlace {
                position: LibraryPosition::Top,
            },
            phase: ScopedLibrarySearchPhase::Delivering {
                search_keys: search_keys.clone(),
                placement: Some(ScopedShufflePlacement {
                    position: LibraryPosition::Top,
                    survivors: survivors.clone(),
                }),
            },
            after_scope: None,
        });
        let mut batch = pending_search_found_zone_delivery(ObjectId(77));
        batch.completion = Some(BatchCompletion::LibrarySearchDeliverySettled {
            resume: LibrarySearchDeliveryResume::Scoped {
                player: PlayerId(0),
                source_id,
                search_keys,
                grants: Vec::new(),
                after_scope: None,
            },
        });
        state.push_batch_delivery(batch);

        eliminate_player(
            &mut state,
            PlayerId(2),
            LossReason::Conceded,
            &mut Vec::new(),
        );

        let ScopedLibrarySearchPhase::Delivering {
            search_keys,
            placement: Some(placement),
        } = &state.pending_scoped_library_search.as_ref().unwrap().phase
        else {
            panic!("scoped placement must remain parked");
        };
        assert_eq!(search_keys, &[PlayerId(1)]);
        assert_eq!(placement.survivors, survivors[..1]);
        let completion = state
            .take_active_batch_delivery()
            .unwrap()
            .unwrap()
            .completion
            .unwrap();
        assert!(matches!(
            &completion,
            BatchCompletion::LibrarySearchDeliverySettled {
                resume: LibrarySearchDeliveryResume::Scoped { search_keys, .. }
            } if search_keys == &[PlayerId(1)]
        ));

        let mut events = Vec::new();
        assert!(matches!(
            crate::game::engine_resolution_choices::run_batch_completion(
                &mut state,
                completion,
                &mut events
            ),
            crate::game::zone_pipeline::BatchMoveResult::Done
        ));
        let shuffles: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::PlayerPerformedAction {
                    player_id,
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                } => Some(*player_id),
                _ => None,
            })
            .collect();
        assert_eq!(shuffles, vec![PlayerId(1)]);
        assert_eq!(
            state.library_of(PlayerId(1)).front(),
            Some(&survivors[0].1.object_id)
        );
        assert!(state.pending_scoped_library_search.is_none());
    }

    // --- 2-player elimination (immediate GameOver) ---

    #[test]
    fn two_player_elimination_ends_game() {
        let mut state = setup_two_player();
        let mut events = Vec::new();

        eliminate_player(&mut state, PlayerId(0), LossReason::Conceded, &mut events);

        assert!(state.players[0].is_eliminated);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            }
        ));
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::PlayerEliminated {
                player_id: PlayerId(0)
            }
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::GameOver {
                winner: Some(PlayerId(1))
            }
        )));
    }

    /// CR 104.1 + CR 104.4b: a result recorded by `end_game` survives a later
    /// overwrite of `waiting_for` in the same action. No player is eliminated,
    /// so `is_eliminated` cannot re-derive this draw; only the record can.
    #[test]
    fn ensure_game_over_restores_a_recorded_draw_without_a_second_event() {
        let mut state = setup_two_player();
        let mut events = Vec::new();

        end_game(
            &mut state,
            GameEnd {
                winner: None,
                cause: GameEndCause::Rules,
            },
            &mut events,
        );
        // Stand-in for a writer that remains after the CR 104.1 pipeline guard
        // (e.g. a CR 616.1 replacement-order prompt raised in `resolve_top`).
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(1),
        };
        ensure_game_over_if_terminal(&mut state, &mut events);

        assert!(
            matches!(state.waiting_for, WaitingFor::GameOver { winner: None }),
            "the recorded draw must be restored, got {:?}",
            state.waiting_for
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::GameOver { .. }))
                .count(),
            1,
            "restoring the result must not announce the game's end a second time"
        );
    }

    /// The restore sits behind `check_game_over`'s `InGame` guard. Once the
    /// match has moved past the game (a best-of-three sideboard prompt), the
    /// recorded result must not overwrite that prompt.
    #[test]
    fn a_recorded_result_leaves_the_between_games_prompt_alone() {
        let mut state = setup_two_player();
        state.match_config.match_type = MatchType::Bo3;
        let mut events = Vec::new();

        end_game(
            &mut state,
            GameEnd {
                winner: None,
                cause: GameEndCause::Rules,
            },
            &mut events,
        );
        crate::game::match_flow::handle_game_over_transition(&mut state);
        assert_eq!(
            state.match_phase,
            MatchPhase::BetweenGames,
            "reach guard: the draw moved the match between games"
        );
        let sideboard_prompt = state.waiting_for.clone();

        ensure_game_over_if_terminal(&mut state, &mut events);

        assert_eq!(state.waiting_for, sideboard_prompt);
    }

    fn control_entry(
        target_player: PlayerId,
        controller: PlayerId,
        timestamp: u64,
        window: ControlWindow,
    ) -> ScheduledTurnControl {
        ScheduledTurnControl {
            target_player,
            controller,
            timestamp,
            grant_extra_turn_after: false,
            window,
        }
    }

    /// A game carrying a CR 724 player-control effect: `latch` is the derived
    /// decision controller with its timestamp (a `None` timestamp is the
    /// legacy-save shape `active_control_identity` reads as zero), `afc` / `acc`
    /// are the two typed window identities, `entries` the schedule backing them.
    fn state_under_player_control(
        latch: Option<(PlayerId, Option<u64>)>,
        afc: Option<ActivePlayerControl>,
        acc: Option<ActivePlayerControl>,
        entries: Vec<ScheduledTurnControl>,
    ) -> GameState {
        let mut state = setup_three_player();
        state.turn_decision_controller = latch.map(|(controller, _)| controller);
        state.turn_decision_control_timestamp = latch.and_then(|(_, timestamp)| timestamp);
        state.active_full_turn_control = afc;
        state.active_combat_phase_control = acc;
        state.scheduled_turn_controls = entries;
        state
    }

    /// CR 104.1 + CR 724.1: a game that has ended takes no further turn and no
    /// further combat phase, so no player-control effect survives it in any of
    /// the four places one is recorded. `clause` names the clause of `end_game`'s
    /// teardown the calling fixture discriminates.
    fn assert_no_control_survives(state: &GameState, clause: &str) {
        assert!(
            state.game_end.is_some(),
            "reach guard: the fixture reached end_game (clause: {clause})"
        );
        assert_eq!(
            state.turn_decision_controller, None,
            "a decision controller outlived the game (clause: {clause})"
        );
        assert_eq!(
            state.turn_decision_control_timestamp, None,
            "a control timestamp outlived the game (clause: {clause})"
        );
        assert_eq!(
            state.active_full_turn_control, None,
            "a full-turn control window outlived the game (clause: {clause})"
        );
        assert_eq!(
            state.active_combat_phase_control, None,
            "a combat-phase control window outlived the game (clause: {clause})"
        );
        assert!(
            state.scheduled_turn_controls.is_empty(),
            "a scheduled control outlived the game (clause: {clause})"
        );
    }

    #[test]
    fn end_game_clears_an_active_full_turn_control() {
        let mut state = state_under_player_control(
            Some((PlayerId(1), Some(1))),
            Some(ActivePlayerControl {
                controller: PlayerId(1),
                timestamp: 1,
            }),
            None,
            vec![control_entry(
                PlayerId(0),
                PlayerId(1),
                1,
                ControlWindow::NextTurn,
            )],
        );
        let mut events = Vec::new();

        end_game(
            &mut state,
            GameEnd {
                winner: None,
                cause: GameEndCause::Rules,
            },
            &mut events,
        );

        assert_no_control_survives(&state, "the `while` release loop");
    }

    #[test]
    fn end_game_clears_a_latch_whose_identity_matches_no_entry() {
        let mut state = state_under_player_control(
            Some((PlayerId(1), Some(3))),
            None,
            None,
            vec![control_entry(
                PlayerId(0),
                PlayerId(2),
                9,
                ControlWindow::NextTurn,
            )],
        );
        let mut events = Vec::new();

        end_game(
            &mut state,
            GameEnd {
                winner: None,
                cause: GameEndCause::Rules,
            },
            &mut events,
        );

        assert_no_control_survives(&state, "`recompute_active_player_control`");
    }

    /// A direct fixture, not a production board: it pins `end_game`'s "no window
    /// identity survives" postcondition against `release_control_at`'s narrower
    /// per-entry contract, which clears a window only for the exact entry that
    /// created it.
    #[test]
    fn end_game_clears_an_orphaned_full_turn_window() {
        let mut state = state_under_player_control(
            Some((PlayerId(1), Some(1))),
            Some(ActivePlayerControl {
                controller: PlayerId(1),
                timestamp: 1,
            }),
            None,
            vec![control_entry(
                PlayerId(0),
                PlayerId(2),
                9,
                ControlWindow::NextTurn,
            )],
        );
        let mut events = Vec::new();

        end_game(
            &mut state,
            GameEnd {
                winner: None,
                cause: GameEndCause::Rules,
            },
            &mut events,
        );

        assert_no_control_survives(&state, "`active_full_turn_control = None`");
    }

    /// A direct fixture, not a production board — the CR 724.2 mirror of
    /// `end_game_clears_an_orphaned_full_turn_window`.
    #[test]
    fn end_game_clears_an_orphaned_combat_window() {
        let mut state = state_under_player_control(
            Some((PlayerId(2), Some(5))),
            None,
            Some(ActivePlayerControl {
                controller: PlayerId(2),
                timestamp: 5,
            }),
            vec![control_entry(
                PlayerId(0),
                PlayerId(1),
                9,
                ControlWindow::NextTurn,
            )],
        );
        let mut events = Vec::new();

        end_game(
            &mut state,
            GameEnd {
                winner: None,
                cause: GameEndCause::Rules,
            },
            &mut events,
        );

        assert_no_control_survives(&state, "`active_combat_phase_control = None`");
    }

    /// CR 724.1a: two windows with different controllers, so the recompute must
    /// land on no controller rather than on the higher-timestamp survivor.
    #[test]
    fn end_game_clears_both_control_windows() {
        let mut state = state_under_player_control(
            Some((PlayerId(2), Some(5))),
            Some(ActivePlayerControl {
                controller: PlayerId(1),
                timestamp: 1,
            }),
            Some(ActivePlayerControl {
                controller: PlayerId(2),
                timestamp: 5,
            }),
            vec![
                control_entry(PlayerId(0), PlayerId(1), 1, ControlWindow::NextTurn),
                control_entry(PlayerId(0), PlayerId(2), 5, ControlWindow::NextCombatPhase),
            ],
        );
        let mut events = Vec::new();

        end_game(
            &mut state,
            GameEnd {
                winner: None,
                cause: GameEndCause::Rules,
            },
            &mut events,
        );

        assert_no_control_survives(&state, "the `while` release loop, both windows");
    }

    /// CR 724.1a: a save predating window-identity serialization restores as a
    /// latch with no timestamp, which `active_control_identity` reads as zero.
    #[test]
    fn end_game_clears_a_legacy_latch_with_no_serialized_timestamp() {
        let mut state = state_under_player_control(
            Some((PlayerId(1), None)),
            None,
            None,
            vec![control_entry(
                PlayerId(0),
                PlayerId(1),
                0,
                ControlWindow::NextTurn,
            )],
        );
        let mut events = Vec::new();

        end_game(
            &mut state,
            GameEnd {
                winner: None,
                cause: GameEndCause::Rules,
            },
            &mut events,
        );

        assert_no_control_survives(&state, "the `while` release loop, legacy latch identity");
    }

    /// CR 104.1 over CR 500.7: the game is already over, so a released control
    /// that would have granted an extra turn (Emrakul, the Promised End) grants
    /// none. The seeded turn makes the assertion two-sided — it fails whether the
    /// teardown queues a grant or drops the queue.
    #[test]
    fn end_game_does_not_queue_an_extra_turn() {
        let mut state = state_under_player_control(
            Some((PlayerId(2), Some(5))),
            Some(ActivePlayerControl {
                controller: PlayerId(1),
                timestamp: 1,
            }),
            Some(ActivePlayerControl {
                controller: PlayerId(2),
                timestamp: 5,
            }),
            vec![
                ScheduledTurnControl {
                    grant_extra_turn_after: true,
                    ..control_entry(PlayerId(0), PlayerId(1), 1, ControlWindow::NextTurn)
                },
                ScheduledTurnControl {
                    grant_extra_turn_after: true,
                    ..control_entry(PlayerId(0), PlayerId(2), 5, ControlWindow::NextCombatPhase)
                },
            ],
        );
        state.extra_turns = vec![ExtraTurn {
            player: PlayerId(2),
            anchor: PlayerId(2),
            id: ExtraTurnId(1),
        }];
        let queued_before = state.extra_turns.clone();
        let mut events = Vec::new();

        end_game(
            &mut state,
            GameEnd {
                winner: None,
                cause: GameEndCause::Rules,
            },
            &mut events,
        );

        assert_eq!(
            state.extra_turns, queued_before,
            "the teardown discards `release_control_at`'s CR 500.7 grant and leaves the queue alone"
        );
        assert_no_control_survives(&state, "the `while` release loop, extra-turn grants set");
    }

    // --- 3-player elimination (game continues) ---

    #[test]
    fn three_player_elimination_game_continues() {
        let mut state = setup_three_player();
        let mut events = Vec::new();

        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert!(state.players[1].is_eliminated);
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::PlayerEliminated {
                player_id: PlayerId(1)
            }
        )));
        // Game should NOT be over — 2 players still alive
        assert!(!matches!(state.waiting_for, WaitingFor::GameOver { .. }));
    }

    #[test]
    fn three_player_two_eliminations_ends_game() {
        let mut state = setup_three_player();
        let mut events = Vec::new();

        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);
        eliminate_player(&mut state, PlayerId(2), LossReason::Conceded, &mut events);

        // Now only P0 remains — game over
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));
    }

    // --- Simultaneous loss / draw (CR 104.4a + CR 704.3) ---

    #[test]
    fn simultaneous_two_player_loss_is_a_draw() {
        // CR 104.4a + CR 704.3: when all remaining players lose in a single SBA
        // event, the game is a DRAW (winner: None) — NOT a win for whichever
        // player happened to be processed first.
        let mut state = setup_two_player();
        let mut events = Vec::new();

        eliminate_players_simultaneously(
            &mut state,
            &[PlayerId(0), PlayerId(1)],
            LossReason::Conceded,
            &mut events,
        );

        assert!(
            matches!(state.waiting_for, WaitingFor::GameOver { winner: None }),
            "simultaneous loss of all players must be a draw, got {:?}",
            state.waiting_for
        );
    }

    #[test]
    fn simultaneous_single_loss_has_sole_winner() {
        // Only one player loses → the other wins (single-loser behavior preserved).
        let mut state = setup_two_player();
        let mut events = Vec::new();

        eliminate_players_simultaneously(
            &mut state,
            &[PlayerId(1)],
            LossReason::Conceded,
            &mut events,
        );

        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::GameOver {
                    winner: Some(PlayerId(0))
                }
            ),
            "a single loser leaves the other player as sole winner, got {:?}",
            state.waiting_for
        );
    }

    #[test]
    fn three_player_two_simultaneous_losses_leave_sole_winner() {
        // Two of three players die together; the lone survivor wins (not a draw).
        let mut state = setup_three_player();
        let mut events = Vec::new();

        eliminate_players_simultaneously(
            &mut state,
            &[PlayerId(1), PlayerId(2)],
            LossReason::Conceded,
            &mut events,
        );

        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::GameOver {
                    winner: Some(PlayerId(0))
                }
            ),
            "two simultaneous losses with one survivor → that survivor wins, got {:?}",
            state.waiting_for
        );
    }

    #[test]
    fn three_player_all_simultaneous_losses_is_a_draw() {
        let mut state = setup_three_player();
        let mut events = Vec::new();

        eliminate_players_simultaneously(
            &mut state,
            &[PlayerId(0), PlayerId(1), PlayerId(2)],
            LossReason::Conceded,
            &mut events,
        );

        assert!(
            matches!(state.waiting_for, WaitingFor::GameOver { winner: None }),
            "all players losing simultaneously is a draw, got {:?}",
            state.waiting_for
        );
    }

    // --- Elimination cleanup ---

    #[test]
    fn elimination_removes_spells_from_stack() {
        let mut state = setup_three_player();
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Lightning Bolt".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert!(state.stack.is_empty());
    }

    #[test]
    fn elimination_removes_owned_permanents_from_the_game() {
        let mut state = setup_three_player();
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert_left_the_game(&state, id);
    }

    /// CR 800.1 + CR 104.2a + CR 104.1 (issue #11477): in a game that began with
    /// two players, a player's departure ends the game, and CR 800.4a (a
    /// multiplayer rule) does not run, so the loser's permanents stay on the
    /// battlefield the game ended with.
    #[test]
    fn two_player_elimination_preserves_loser_battlefield_permanents() {
        let mut state = setup_two_player();
        let p0_bear = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "P0 Bear".to_string(),
            Zone::Battlefield,
        );
        let p1_bear = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "P1 Bear".to_string(),
            Zone::Battlefield,
        );

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::LifeTotal, &mut events);

        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));
        assert!(
            state.battlefield.contains(&p1_bear),
            "loser's permanents must remain on battlefield in a two-player game"
        );
        assert!(
            !state.exile.contains(&p1_bear),
            "loser's permanents must not be swept into exile when a two-player game ends"
        );
        assert!(state.battlefield.contains(&p0_bear));
    }

    /// CR 800.1 + CR 104.4a + CR 104.1 (issue #11477): when both players of a
    /// two-player game lose simultaneously, the game is a draw and both players'
    /// permanents stay on the battlefield the game ended with.
    #[test]
    fn two_player_simultaneous_loss_preserves_battlefield_permanents() {
        let mut state = setup_two_player();
        let p0_bear = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "P0 Bear".to_string(),
            Zone::Battlefield,
        );
        let p1_bear = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "P1 Bear".to_string(),
            Zone::Battlefield,
        );

        let mut events = Vec::new();
        eliminate_players_simultaneously(
            &mut state,
            &[PlayerId(0), PlayerId(1)],
            LossReason::LifeTotal,
            &mut events,
        );

        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver { winner: None }
        ));
        assert!(
            state.battlefield.contains(&p0_bear) && state.battlefield.contains(&p1_bear),
            "both players' permanents must remain on battlefield after a simultaneous draw"
        );
        assert!(!state.exile.contains(&p0_bear) && !state.exile.contains(&p1_bear));
    }

    /// CR 800.1 + CR 104.3a + CR 104.1 (issue #11477): a concession in a
    /// two-player game ends it, and the conceding player's permanents stay on
    /// the battlefield.
    #[test]
    fn two_player_concession_preserves_battlefield_permanents() {
        let mut state = setup_two_player();
        let p1_bear = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "P1 Bear".to_string(),
            Zone::Battlefield,
        );

        concede(&mut state, PlayerId(1));

        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));
        assert!(state.battlefield.contains(&p1_bear));
        assert!(!state.exile.contains(&p1_bear));
    }

    /// CR 800.1 + CR 104.1 (issue #11477): a departure that ends a two-player
    /// game runs none of CR 800.4a's steps, in any zone. The leaver's cards stay
    /// in their hand, library, graveyard, exile and command zone; their spell
    /// stays on the stack; and the effect giving them control of the winner's
    /// creature (Act of Treason: "Gain control of target creature until end of
    /// turn.") does not end, so that creature stays under the leaver's control.
    ///
    /// REVERT-FAILING: running any CR 800.4a step in a duel moves one of these
    /// objects or reverts the stolen creature to its owner.
    #[test]
    fn two_player_departure_runs_no_cr800_4a_step_in_any_zone() {
        use crate::types::ability::{ContinuousModification, Duration, TargetFilter};

        let mut state = setup_two_player();
        let leaver = PlayerId(1);
        let winner = PlayerId(0);
        let owned: Vec<(ObjectId, Zone)> = [
            Zone::Battlefield,
            Zone::Hand,
            Zone::Library,
            Zone::Graveyard,
            Zone::Exile,
            Zone::Command,
        ]
        .into_iter()
        .enumerate()
        .map(|(index, zone)| {
            let id = create_object(
                &mut state,
                CardId(10 + index as u64),
                leaver,
                format!("Leaver {zone:?} Card"),
                zone,
            );
            (id, zone)
        })
        .collect();
        let spell = create_object(
            &mut state,
            CardId(20),
            leaver,
            "Leaver Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: spell,
            source_id: spell,
            controller: leaver,
            kind: StackEntryKind::Spell {
                card_id: CardId(20),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        let stolen = create_object(
            &mut state,
            CardId(30),
            winner,
            "Winner's Bear".to_string(),
            Zone::Battlefield,
        );
        state.add_transient_continuous_effect(
            stolen,
            leaver,
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificObject { id: stolen },
            vec![ContinuousModification::ChangeController],
            None,
        );
        super::super::layers::mark_layers_full(&mut state);
        super::super::layers::evaluate_layers(&mut state);
        assert_eq!(
            state.objects[&stolen].controller, leaver,
            "reach: the leaver controls the winner's creature"
        );
        let control_effects = state.transient_continuous_effects.len();

        concede(&mut state, leaver);

        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));
        for (id, zone) in owned {
            assert_eq!(
                state.objects[&id].zone, zone,
                "the leaver's {zone:?} card stays where the game ended"
            );
        }
        assert!(state.battlefield.contains(&stolen));
        assert!(state.stack.iter().any(|entry| entry.id == spell));
        assert_eq!(state.objects[&spell].zone, Zone::Stack);
        assert_eq!(
            state.transient_continuous_effects.len(),
            control_effects,
            "no control effect ends"
        );
        assert_eq!(
            state.objects[&stolen].controller, leaver,
            "the stolen creature stays under the control it had when the game ended"
        );
    }

    /// CR 800.1 + CR 800.4a: a game that began with three players is a
    /// multiplayer game to its end, so the departure that leaves one player
    /// standing still takes the leaver's objects out of the game.
    #[test]
    fn multiplayer_final_departure_still_runs_cr800_4a() {
        let mut state = setup_three_player();
        let bear = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "P1 Bear".to_string(),
            Zone::Battlefield,
        );
        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(2), LossReason::Conceded, &mut events);
        assert!(
            !matches!(state.waiting_for, WaitingFor::GameOver { .. }),
            "reach: two players remain after the first departure"
        );

        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));
        assert_left_the_game(&state, bear);
    }

    #[test]
    fn elimination_removes_owned_graveyard_and_library_cards_from_the_game() {
        let mut state = setup_three_player();
        let graveyard_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Graveyard Bear".to_string(),
            Zone::Graveyard,
        );
        let library_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Library Bear".to_string(),
            Zone::Library,
        );

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert!(
            !state.players[1].graveyard.contains(&graveyard_id),
            "eliminated player's graveyard cards must leave the game (CR 800.4a)"
        );
        assert!(
            !state.players[1].library.contains(&library_id),
            "eliminated player's library cards must leave the game (CR 800.4a)"
        );
        assert_left_the_game(&state, graveyard_id);
        assert_left_the_game(&state, library_id);
    }

    /// Build a mid-cast spell (on the stack, awaiting payment) controlled by
    /// `caster` and stash it in `state.pending_cast`, mirroring the engine state
    /// during `WaitingFor::ManaPayment` (e.g. a convoke spell awaiting taps).
    fn stash_pending_cast(state: &mut GameState, caster: PlayerId) -> ObjectId {
        let obj_id = create_object(
            state,
            CardId(99),
            caster,
            "Convoke Spell".to_string(),
            Zone::Stack,
        );
        if let Some(obj) = state.objects.get_mut(&obj_id) {
            obj.controller = caster;
        }
        let ability = ResolvedAbility::new(
            Effect::Unimplemented {
                name: "test".to_string(),
                description: None,
            },
            vec![],
            obj_id,
            caster,
        );
        state.pending_cast = Some(Box::new(PendingCast::new(
            obj_id,
            CardId(99),
            ability,
            ManaCost::NoCost,
        )));
        obj_id
    }

    // --- CR 800.4a: abandon the leaving player's in-progress cast ---

    #[test]
    fn elimination_abandons_leaving_players_pending_cast() {
        // Repro: conceding mid-convoke (WaitingFor::ManaPayment) must not strand
        // the in-progress cast in the (singleton) GameState, where it would
        // resurface as a stuck mana-payment window in a later game.
        let mut state = setup_three_player();
        stash_pending_cast(&mut state, PlayerId(1));
        assert!(state.pending_cast.is_some());

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert!(
            state.pending_cast.is_none(),
            "the leaving player's mid-cast must be abandoned"
        );
    }

    #[test]
    fn elimination_preserves_other_players_pending_cast() {
        // A living player's mid-cast must survive an opponent's departure —
        // pending_cast is keyed off the spell's controller, not cleared blindly.
        let mut state = setup_three_player();
        stash_pending_cast(&mut state, PlayerId(0));

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert!(
            state.pending_cast.is_some(),
            "an opponent leaving must not abandon the caster's in-progress spell"
        );
    }

    #[test]
    fn elimination_abandons_deferred_life_cast_and_preserves_living_replacement() {
        // CR 104.3a + CR 800.4a: a player may concede during a paused life-cost
        // continuation. The announcement leaves the stack at departure, so the
        // deferred cast must be retired rather than resumed into finalization.
        let mut state = setup_three_player();
        let discarded = create_object(
            &mut state,
            CardId(101),
            PlayerId(2),
            "Replacement-prompt discard".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&discarded)
            .expect("discarded card exists")
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::Discard)
                    .valid_card(crate::types::ability::TargetFilter::SelfRef)
                    .mode(ReplacementMode::Optional { decline: None }),
            );
        let mut setup_events = Vec::new();
        assert!(matches!(
            crate::game::replacement::replace_event(
                &mut state,
                ProposedEvent::Discard {
                    player_id: PlayerId(2),
                    object_id: discarded,
                    source_id: None,
                    source_controller: None,
                    caused_by_effect: false,
                    discard_frame: None,
                    applied: HashSet::new(),
                },
                &mut setup_events,
            ),
            crate::game::replacement::ReplacementResult::NeedsChoice(PlayerId(2))
        ));
        crate::game::replacement::park_waiting_for(&mut state, PlayerId(2));
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice {
                player: PlayerId(2),
                ..
            }
        ));

        let leaving_spell = stash_pending_cast(&mut state, PlayerId(1));
        let leaving_pending = state.pending_cast.take().expect("test cast exists");
        state.stack.push_back(StackEntry {
            id: leaving_spell,
            source_id: leaving_spell,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(99),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        state.pending_deferred_life_cost_resume =
            Some(crate::types::game_state::DeferredLifeCostResume::Cast {
                player: PlayerId(1),
                pending: Some(leaving_pending),
                remaining_life_payments: vec![],
                resume_at_resolution_depth: 0,
            });
        let result = super::super::engine::apply_as_current(
            &mut state,
            GameAction::Concede {
                player_id: PlayerId(1),
            },
        )
        .expect("a player may concede during a paused cast");

        assert!(
            state.pending_deferred_life_cost_resume.is_none(),
            "a departed caster's deferred life-payment continuation must not resume"
        );
        assert!(
            !state.stack.iter().any(|entry| entry.id == leaving_spell),
            "the departed caster's announced spell leaves the stack"
        );
        assert!(matches!(
            result.waiting_for,
            WaitingFor::ReplacementChoice {
                player: PlayerId(2),
                ..
            }
        ));
        let resolved = super::super::engine::apply_as_current(
            &mut state,
            GameAction::ChooseReplacement { index: 1 },
        )
        .expect("the living player's replacement choice must not resume the abandoned cast");
        assert!(
            !resolved
                .events
                .iter()
                .any(|event| matches!(event, GameEvent::SpellCast { object_id, .. } if *object_id == leaving_spell)),
            "answering the living player's replacement choice must not cast the departed player's spell"
        );
    }

    #[test]
    fn simultaneous_elimination_clears_object_referential_replacement_for_eliminated_chooser() {
        // CR 800.4a + CR 616.1: 4-player FFA so two simultaneous losses leave the
        // game running (exercises the reconcile rewrite that strands the choice).
        let mut state = GameState::new(FormatConfig::free_for_all(), 4, 42);
        state.turn_number = 1;

        // O: OWNED by X = P1, CONTROLLED by chooser C = P2. X.0 (1) < C.0 (2), so
        // do_eliminate(X) runs first and reverts O's effective controller to its
        // OWNER (P1) on exile (zones.rs revert_layered_characteristics_to_base) --
        // by the time do_eliminate(C) runs, `affected_player(O) == P1 != C`, so the
        // OLD live key would SKIP the clear. This is the revert-failing wedge.
        let o = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Contested".into(),
            Zone::Battlefield,
        );
        if let Some(obj) = state.objects.get_mut(&o) {
            obj.controller = PlayerId(2);
            obj.base_controller = Some(PlayerId(2));
        }

        // Parked OBJECT-REFERENTIAL replacement: affected_player reads O's controller.
        state.pending_replacement = Some(PendingReplacement {
            damage_batch_id: Default::default(),
            damage_delivery_owner: None,
            settled_damage_guards: Default::default(),
            proposed: ProposedEvent::AddCounter {
                placement: CounterPlacement::Object {
                    actor: PlayerId(2),
                    object_id: o,
                    counter_type: CounterType::Plus1Plus1,
                    cause: CounterCause::Other,
                    ability_tag: None,
                },
                count: 1,
                applied: HashSet::new(),
            },
            sacrifice_provenance: None,
            destroy_provenance: None,
            candidates: Vec::new(),
            search_found_candidates: Vec::new(),
            ordering_peers: Vec::new(),
            depth: 0,
            is_optional: false,
            choice_player: None,
            exile_controller: None,
            exile_duration: None,
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            excess_recipient: None,
            lifelink_bonus: 0,
            source_incarnation: None,
            may_cost_paid: false,
            may_cost_remaining: None,
            delivery_boundary: None,
            unrepresentable_life_change: Default::default(),
            token_substitute: None,
        });
        // Latched chooser identity — the fix's key. C = P2.
        state.waiting_for = WaitingFor::ReplacementChoice {
            player: PlayerId(2),
            candidate_count: 1,
            candidates: vec![],
            kind: Default::default(),
            last_applied_decides: false,
            remember_identity: None,
        };
        // Coupled continuation slots the resume drain would clear on a normal answer.
        state.replacement_may_cost_paused = true;
        state.install_ready_continuation(PostReplacementContinuation::Resolved(Box::new(
            ResolvedAbility::new(
                Effect::Unimplemented {
                    name: "psrc".into(),
                    description: None,
                },
                vec![],
                o,
                PlayerId(2),
            ),
        )));
        state
            .active_post_replacement_drains_mut()
            .and_then(crate::types::game_state::PostReplacementDrainStack::resident_mut)
            .expect("a drain must be resident")
            .source = Some(o);
        state
            .active_post_replacement_drains_mut()
            .and_then(crate::types::game_state::PostReplacementDrainStack::resident_mut)
            .expect("a drain must be resident")
            .event_source = Some(o);
        state
            .active_post_replacement_drains_mut()
            .and_then(crate::types::game_state::PostReplacementDrainStack::resident_mut)
            .expect("a drain must be resident")
            .event_target = Some(TargetRef::Object(o));
        // Make the real atomic paused-drain/draw pair.
        // The dispatch handle proves that the parent is Paused, rather than the
        // Ready-parent approximation that cannot exercise child-before-parent
        // abandonment.
        let (_, dispatch) = state
            .active_post_replacement_drains_mut()
            .and_then(crate::types::game_state::PostReplacementDrainStack::begin_dispatch)
            .expect("the resident continuation begins its exact dispatch");
        assert!(state
            .active_post_replacement_drains_mut()
            .expect("the dispatch parent remains resident")
            .pause_dispatch(dispatch));
        let leaving_frame = state.push_draw_sequence_with_origin(
            PlayerId(2),
            1,
            HashSet::new(),
            crate::types::game_state::DrawSequenceOrigin::Plain,
        );
        state
            .resolution_stack
            .validate(&state.waiting_for)
            .expect("the paused parent and active child form the shipped pair");
        let mut events = Vec::new();
        // Real path: X (P1) and C (P2) leave in the SAME simultaneous SBA event
        // (losers sorted by id -> [P1, P2] -> do_eliminate(P1) then do_eliminate(P2)).
        eliminate_players_simultaneously(
            &mut state,
            &[PlayerId(1), PlayerId(2)],
            LossReason::Conceded,
            &mut events,
        );

        assert!(state.players[1].is_eliminated && state.players[2].is_eliminated);
        // Gap 1 core (revert-failing vs the affected_player key): the parked choice
        // of the eliminated chooser is cleared even though a lower-id co-loser
        // already exiled the affected object.
        assert!(
            state.pending_replacement.is_none(),
            "eliminating the parked chooser must clear pending_replacement (latched acting_player key, not affected_player)"
        );
        // Every coupled continuation slot the resume drain owns is torn down.
        assert!(!state.replacement_may_cost_paused);
        assert!(!state.has_post_replacement_drain());
        assert!(state.post_replacement_source().is_none());
        assert!(state.post_replacement_event_source().is_none());
        assert!(state.post_replacement_event_target().is_none());
        assert!(
            state.active_draw_sequence().is_none(),
            "CR 121.2: the leaving chooser's paused draw instruction must be \
             cleared via abandon_post_replacement_continuation, not stranded"
        );
        assert!(
            state.resolution_stack.is_empty(),
            "the active child must be abandoned before its paused parent can retire"
        );
        let later_frame = state.push_draw_sequence_with_origin(
            PlayerId(0),
            1,
            HashSet::new(),
            crate::types::game_state::DrawSequenceOrigin::Plain,
        );
        assert!(
            later_frame > leaving_frame,
            "abandoning the paired child must not rewind the draw-frame allocator"
        );
    }

    #[test]
    fn elimination_clears_active_connive_reentry_for_leaving_chooser() {
        let mut state = setup_three_player();
        let conniver = create_object(
            &mut state,
            CardId(9),
            PlayerId(0),
            "Conniver".into(),
            Zone::Battlefield,
        );
        state.pending_replacement = Some(PendingReplacement {
            damage_batch_id: Default::default(),
            damage_delivery_owner: None,
            settled_damage_guards: Default::default(),
            proposed: ProposedEvent::Draw {
                player_id: PlayerId(0),
                count: 1,
                stage: DrawEventStage::Individual,
                applied: HashSet::new(),
            },
            sacrifice_provenance: None,
            destroy_provenance: None,
            candidates: Vec::new(),
            search_found_candidates: Vec::new(),
            ordering_peers: Vec::new(),
            depth: 0,
            is_optional: false,
            choice_player: None,
            exile_controller: None,
            exile_duration: None,
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            excess_recipient: None,
            lifelink_bonus: 0,
            source_incarnation: None,
            may_cost_paid: false,
            may_cost_remaining: None,
            delivery_boundary: None,
            unrepresentable_life_change: Default::default(),
            token_substitute: None,
        });
        state.waiting_for = WaitingFor::ReplacementChoice {
            player: PlayerId(0),
            candidate_count: 1,
            candidates: Vec::new(),
            kind: Default::default(),
            last_applied_decides: false,
            remember_identity: None,
        };
        state.push_connive_reentry(PendingConniveReentry {
            conniver: state
                .capture_connive_subject(conniver)
                .expect("fixture conniver exists"),
            count: 1,
            applied: HashSet::new(),
        });

        eliminate_player(
            &mut state,
            PlayerId(0),
            LossReason::Conceded,
            &mut Vec::new(),
        );

        assert!(state.active_connive_reentry().is_none());
    }

    #[test]
    fn elimination_clears_search_found_batch_with_nested_zone_completion() {
        let mut state = setup_three_player();
        let found = create_object(
            &mut state,
            CardId(8),
            PlayerId(0),
            "Found card".into(),
            Zone::Library,
        );
        state.pending_search_found_batch =
            Some(Box::new(pending_search_found_batch(PlayerId(0), found)));
        state.pending_replacement = Some(PendingReplacement {
            damage_batch_id: Default::default(),
            damage_delivery_owner: None,
            settled_damage_guards: Default::default(),
            proposed: ProposedEvent::SearchFound {
                searcher: PlayerId(0),
                library_owner: Some(PlayerId(0)),
                object_id: found,
                disposition: crate::types::proposed_event::SearchFoundDisposition::Original,
                applied: HashSet::new(),
            },
            sacrifice_provenance: None,
            destroy_provenance: None,
            candidates: Vec::new(),
            search_found_candidates: Vec::new(),
            ordering_peers: Vec::new(),
            depth: 0,
            is_optional: false,
            choice_player: None,
            exile_controller: None,
            exile_duration: None,
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            excess_recipient: None,
            lifelink_bonus: 0,
            source_incarnation: None,
            may_cost_paid: false,
            may_cost_remaining: None,
            delivery_boundary: None,
            unrepresentable_life_change: Default::default(),
            token_substitute: None,
        });
        state.waiting_for = WaitingFor::ReplacementChoice {
            player: PlayerId(0),
            candidate_count: 1,
            candidates: Vec::new(),
            kind: Default::default(),
            last_applied_decides: false,
            remember_identity: None,
        };
        state.push_batch_delivery(pending_search_found_zone_delivery(found));
        assert!(state.active_batch_delivery().is_some());

        eliminate_player(
            &mut state,
            PlayerId(0),
            LossReason::Conceded,
            &mut Vec::new(),
        );

        assert!(state.pending_replacement.is_none());
        assert!(state.pending_search_found_batch.is_none());
        assert!(state.active_batch_delivery().is_none());
    }

    #[test]
    fn opponent_leaving_preserves_living_choosers_search_found_replacement() {
        // CR 800.4a affects only the leaving player: a DIFFERENT player's departure
        // must NOT clear the living chooser's parked replacement (no over-clear).
        let mut state = setup_three_player();

        // Chooser C = P0 (survivor). Player-keyed parked Draw.
        state.pending_replacement = Some(PendingReplacement {
            damage_batch_id: Default::default(),
            damage_delivery_owner: None,
            settled_damage_guards: Default::default(),
            proposed: ProposedEvent::Draw {
                player_id: PlayerId(0),
                count: 1,
                stage: DrawEventStage::Individual,
                applied: HashSet::new(),
            },
            sacrifice_provenance: None,
            destroy_provenance: None,
            candidates: Vec::new(),
            search_found_candidates: Vec::new(),
            ordering_peers: Vec::new(),
            depth: 0,
            is_optional: false,
            choice_player: None,
            exile_controller: None,
            exile_duration: None,
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            excess_recipient: None,
            lifelink_bonus: 0,
            source_incarnation: None,
            may_cost_paid: false,
            may_cost_remaining: None,
            delivery_boundary: None,
            unrepresentable_life_change: Default::default(),
            token_substitute: None,
        });
        state.waiting_for = WaitingFor::ReplacementChoice {
            player: PlayerId(0),
            candidate_count: 1,
            candidates: vec![],
            kind: Default::default(),
            last_applied_decides: false,
            remember_identity: None,
        };
        let parked_found = ObjectId(77);
        state.pending_search_found_batch = Some(Box::new(pending_search_found_batch(
            PlayerId(0),
            parked_found,
        )));
        state.push_batch_delivery(pending_search_found_zone_delivery(parked_found));

        let mut events = Vec::new();
        eliminate_players_simultaneously(
            &mut state,
            &[PlayerId(1)],
            LossReason::Conceded,
            &mut events,
        );

        assert!(state.players[1].is_eliminated);
        assert!(!state.players[0].is_eliminated);
        assert!(
            state.pending_replacement.is_some(),
            "an opponent leaving must not clear the living chooser's parked replacement"
        );
        assert!(
            state.pending_search_found_batch.is_some(),
            "an opponent leaving must not clear the living chooser's outer found-card batch"
        );
        assert!(
            state.active_batch_delivery().is_some_and(|pending| {
                matches!(
                    pending.completion,
                    Some(
                        crate::types::game_state::BatchCompletion::SearchFoundZoneDelivery {
                            object_id,
                            grant: None,
                        }
                    ) if object_id == parked_found
                )
            }),
            "an opponent leaving must preserve the living chooser's nested found-card completion"
        );
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::ReplacementChoice {
                    player: PlayerId(0),
                    ..
                }
            ),
            "the living chooser's ReplacementChoice park must be preserved"
        );
    }

    #[test]
    fn opponent_leaving_preserves_living_choosers_draw_replacement() {
        let mut state = setup_three_player();
        state.pending_replacement = Some(PendingReplacement {
            damage_batch_id: Default::default(),
            damage_delivery_owner: None,
            settled_damage_guards: Default::default(),
            proposed: ProposedEvent::Draw {
                player_id: PlayerId(0),
                count: 1,
                stage: DrawEventStage::Individual,
                applied: HashSet::new(),
            },
            sacrifice_provenance: None,
            destroy_provenance: None,
            candidates: Vec::new(),
            search_found_candidates: Vec::new(),
            ordering_peers: Vec::new(),
            depth: 0,
            is_optional: false,
            choice_player: None,
            exile_controller: None,
            exile_duration: None,
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            excess_recipient: None,
            lifelink_bonus: 0,
            source_incarnation: None,
            may_cost_paid: false,
            may_cost_remaining: None,
            delivery_boundary: None,
            unrepresentable_life_change: Default::default(),
            token_substitute: None,
        });
        state.waiting_for = WaitingFor::ReplacementChoice {
            player: PlayerId(0),
            candidate_count: 1,
            candidates: Vec::new(),
            kind: Default::default(),
            last_applied_decides: false,
            remember_identity: None,
        };
        let source = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Paused draw replacement".into(),
            Zone::Battlefield,
        );
        state.install_ready_continuation(PostReplacementContinuation::Resolved(Box::new(
            ResolvedAbility::new(Effect::NoOp, Vec::new(), source, PlayerId(0)),
        )));
        let (_, dispatch) = state
            .active_post_replacement_drains_mut()
            .and_then(crate::types::game_state::PostReplacementDrainStack::begin_dispatch)
            .expect("the resident continuation begins its exact dispatch");
        assert!(state
            .active_post_replacement_drains_mut()
            .expect("the dispatch parent remains resident")
            .pause_dispatch(dispatch));
        let living_frame = state.push_draw_sequence_with_origin(
            PlayerId(0),
            2,
            HashSet::new(),
            crate::types::game_state::DrawSequenceOrigin::Plain,
        );
        state
            .draw_sequence_frame_mut(living_frame)
            .expect("the frame just pushed is active")
            .accumulated = 1;
        state
            .resolution_stack
            .validate(&state.waiting_for)
            .expect("the living chooser owns a valid paused parent/draw pair");
        let paired_stack_before = serde_json::to_value(&state.resolution_stack)
            .expect("the paired resolution stack serializes");

        eliminate_players_simultaneously(
            &mut state,
            &[PlayerId(1)],
            LossReason::Conceded,
            &mut Vec::new(),
        );

        assert!(state.pending_replacement.is_some());
        let survivor = state
            .active_draw_sequence()
            .expect("an opponent leaving must not clear the living chooser's paused instruction");
        assert_eq!(
            (survivor.player, survivor.remaining, survivor.accumulated),
            (PlayerId(0), 2, 1),
            "the living chooser's paused draw instruction must survive intact — owed units and \
             already-delivered count both preserved"
        );
        assert_eq!(
            serde_json::to_value(&state.resolution_stack)
                .expect("the surviving paired resolution stack serializes"),
            paired_stack_before,
            "an unrelated departure must preserve the paired parent, child, status, refs, and allocator byte-for-byte"
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice {
                player: PlayerId(0),
                ..
            }
        ));
    }

    #[test]
    fn elimination_clears_only_the_leaving_players_active_spell_resolution() {
        let mut state = setup_three_player();
        let spell = create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Paused permanent".into(),
            Zone::Stack,
        );
        state.push_spell_resolution(PendingSpellResolution {
            object_id: spell,
            controller: PlayerId(0),
            casting_variant: CastingVariant::Normal,
            cast_from_zone: None,
            cast_controller: None,
            cast_timing_permission: None,
            spell_targets: vec![],
            actual_mana_spent: 0,
            kickers_paid: vec![],
            additional_cost_payment_count: 0,
            additional_cost_payments: vec![],
            convoked_creatures: vec![],
        });

        eliminate_player(
            &mut state,
            PlayerId(1),
            LossReason::Conceded,
            &mut Vec::new(),
        );
        assert!(
            state.active_spell_resolution().is_some(),
            "an opponent leaving must not tear down the living player's active spell frame"
        );

        eliminate_player(
            &mut state,
            PlayerId(0),
            LossReason::Conceded,
            &mut Vec::new(),
        );
        assert!(
            state.active_spell_resolution().is_none(),
            "the leaving controller's active spell frame must be torn down"
        );
    }

    /// CR 800.4a (final review) — the active-spell-resolution teardown must key
    /// on the CASTER, not on the live controller.
    ///
    /// `PendingSpellResolution.controller` became the LIVE controller once a
    /// spell's controller became a derived value, so for a spell stolen
    /// mid-resolution (Perplexing Chimera pausing on an as-enters choice) it
    /// names the thief. The sibling row above cannot catch the difference: its
    /// fixture leaves `cast_controller: None`, so both readings coincide. This
    /// row sets them to DIFFERENT players, which is the only shape that
    /// discriminates.
    ///
    /// REVERT-FAILING: keying on `psr.controller` tears the frame down when the
    /// THIEF leaves (CR 800.4a says the control effect merely ends and the
    /// spell reverts to its caster and keeps resolving) and leaves it dangling
    /// when the CASTER leaves.
    #[test]
    fn elimination_keys_the_active_spell_frame_on_the_caster_not_the_thief() {
        let mut state = setup_three_player();
        let caster = PlayerId(0);
        let thief = PlayerId(1);
        let spell = create_object(
            &mut state,
            CardId(8),
            caster,
            "Stolen paused permanent".into(),
            Zone::Stack,
        );
        state.push_spell_resolution(PendingSpellResolution {
            object_id: spell,
            // Stolen: the live controller is the thief...
            controller: thief,
            casting_variant: CastingVariant::Normal,
            cast_from_zone: None,
            // ...but the caster is who the CR 800.4a teardown is keyed to.
            cast_controller: Some(caster),
            cast_timing_permission: None,
            spell_targets: vec![],
            actual_mana_spent: 0,
            kickers_paid: vec![],
            additional_cost_payment_count: 0,
            additional_cost_payments: vec![],
            convoked_creatures: vec![],
        });

        eliminate_player(&mut state, thief, LossReason::Conceded, &mut Vec::new());
        assert!(
            state.active_spell_resolution().is_some(),
            "the THIEF leaving must not tear down the frame — CR 800.4a ends the control \
             effect and the spell reverts to its caster and keeps resolving"
        );

        eliminate_player(&mut state, caster, LossReason::Conceded, &mut Vec::new());
        assert!(
            state.active_spell_resolution().is_none(),
            "the CASTER leaving must tear the frame down, or it dangles past the object"
        );
    }

    #[test]
    fn elimination_skips_already_eliminated_player() {
        let mut state = setup_three_player();
        let mut events = Vec::new();

        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);
        let event_count = events.len();

        // Try to eliminate again
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        // No new events should be emitted
        assert_eq!(events.len(), event_count);
    }

    // --- Simultaneous elimination ---

    #[test]
    fn simultaneous_elimination_multiple_players() {
        let mut state = setup_three_player();
        let mut events = Vec::new();

        // Eliminate P1 and P2 simultaneously
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);
        // After P1 eliminated, game still goes (P0 and P2 alive)
        // Now eliminate P2
        eliminate_player(&mut state, PlayerId(2), LossReason::Conceded, &mut events);

        assert!(state.players[1].is_eliminated);
        assert!(state.players[2].is_eliminated);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));
    }

    #[test]
    fn archenemy_hero_loss_eliminates_only_that_hero() {
        let mut state = setup_archenemy();
        let mut events = Vec::new();

        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert!(state.players[1].is_eliminated);
        assert!(!state.players[2].is_eliminated);
        assert!(!state.players[3].is_eliminated);
        assert!(!matches!(state.waiting_for, WaitingFor::GameOver { .. }));
    }

    #[test]
    fn archenemy_wins_after_all_heroes_are_eliminated() {
        let mut state = setup_archenemy();
        let mut events = Vec::new();

        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);
        eliminate_player(&mut state, PlayerId(2), LossReason::Conceded, &mut events);
        eliminate_player(&mut state, PlayerId(3), LossReason::Conceded, &mut events);

        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));
    }

    #[test]
    fn archenemy_loss_uses_persistent_topology_after_runtime_state_cleared() {
        let mut state = setup_archenemy();
        state.archenemy = None;
        let mut events = Vec::new();

        eliminate_player(&mut state, PlayerId(0), LossReason::Conceded, &mut events);

        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            }
        ));
    }

    // --- 2HG team elimination ---

    #[test]
    fn two_hg_eliminating_one_teammate_eliminates_both() {
        let mut state = setup_2hg();
        let mut events = Vec::new();

        // Eliminate P0 (team A)
        eliminate_player(&mut state, PlayerId(0), LossReason::Conceded, &mut events);

        // Both P0 and P1 (team A) should be eliminated
        assert!(state.players[0].is_eliminated);
        assert!(state.players[1].is_eliminated);

        // Team B wins
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver { winner: Some(_) }
        ));
    }

    #[test]
    fn two_hg_team_b_elimination() {
        let mut state = setup_2hg();
        let mut events = Vec::new();

        // Eliminate P2 (team B)
        eliminate_player(&mut state, PlayerId(2), LossReason::Conceded, &mut events);

        // Both P2 and P3 (team B) should be eliminated
        assert!(state.players[2].is_eliminated);
        assert!(state.players[3].is_eliminated);

        // Team A wins (P0 is first living player)
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));
    }

    fn player_losses_in(events: &[GameEvent]) -> Vec<(PlayerId, BTreeSet<LossReason>)> {
        events
            .iter()
            .filter_map(|event| match event {
                GameEvent::PlayerLost { player_id, reasons } => Some((*player_id, reasons.clone())),
                _ => None,
            })
            .collect()
    }

    /// CR 104.3 + CR 800.4: only a player still in the game leaves it, so only
    /// they are recorded as losing.
    #[test]
    fn departure_records_only_living_players() {
        let mut state = setup_three_player();
        eliminate_player(
            &mut state,
            PlayerId(1),
            LossReason::Conceded,
            &mut Vec::new(),
        );
        let mut events = Vec::new();

        let _ = eliminate_players(
            &mut state,
            &BTreeMap::from([
                (PlayerId(1), BTreeSet::from([LossReason::LifeTotal])),
                (PlayerId(2), BTreeSet::from([LossReason::Conceded])),
            ]),
            DepartureTriggers::ScannedByCaller,
            &mut events,
        );

        assert_eq!(
            player_losses_in(&events),
            [(PlayerId(2), BTreeSet::from([LossReason::Conceded]))]
        );
    }

    /// CR 810.8a: a Two-Headed Giant head leaves with its teammate, carrying the
    /// teammate's reasons; a head met by both carries the union.
    #[test]
    fn departure_fold_unions_teammate_reasons() {
        let mut state = setup_2hg();
        let mut events = Vec::new();

        let _ = eliminate_players(
            &mut state,
            &BTreeMap::from([
                (PlayerId(2), BTreeSet::from([LossReason::Poison])),
                (PlayerId(3), BTreeSet::from([LossReason::CommanderDamage])),
            ]),
            DepartureTriggers::ScannedByCaller,
            &mut events,
        );

        let both = BTreeSet::from([LossReason::Poison, LossReason::CommanderDamage]);
        assert_eq!(
            player_losses_in(&events),
            [(PlayerId(2), both.clone()), (PlayerId(3), both)]
        );
    }

    /// CR 104.3e + CR 104.2b + CR 104.3f + CR 104.4a: an event's effect-stated outcomes settle
    /// with every reason each loser has. A player an effect makes lose, whose opponent wins in
    /// the same event, loses for both reasons; a winner who also lost to an effect loses
    /// instead (CR 104.3f), and so gives no opponent an `OpponentWon` loss.
    #[test]
    fn settle_event_outcomes_unions_an_effect_loss_with_an_opponents_win() {
        let mut state = setup_two_player();
        let mut events = Vec::new();
        settle_event_outcomes(
            &mut state,
            EventOutcomes {
                losers: vec![PlayerId(1)],
                winners: vec![PlayerId(0)],
            },
            &mut events,
        );
        // Reach-guard: the loser left the game.
        assert!(state.players[1].is_eliminated);
        assert!(!state.players[0].is_eliminated);
        assert_eq!(
            player_losses_in(&events),
            [(
                PlayerId(1),
                BTreeSet::from([LossReason::EffectStatedLoss, LossReason::OpponentWon])
            )]
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(0))
            }
        ));

        // CR 104.3f: a winner who is also an effect loser loses, and nobody loses to that win.
        let mut state = setup_two_player();
        let mut events = Vec::new();
        settle_event_outcomes(
            &mut state,
            EventOutcomes {
                losers: vec![PlayerId(0)],
                winners: vec![PlayerId(0)],
            },
            &mut events,
        );
        assert!(state.players[0].is_eliminated);
        assert!(!state.players[1].is_eliminated);
        assert_eq!(
            player_losses_in(&events),
            [(PlayerId(0), BTreeSet::from([LossReason::EffectStatedLoss]))]
        );
    }

    #[test]
    fn eliminated_player_added_to_eliminated_list() {
        let mut state = setup_three_player();
        let mut events = Vec::new();

        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert!(state.eliminated_players.contains(&PlayerId(1)));
    }

    // --- Monarch transfer on elimination (CR 726.4) ---

    #[test]
    fn monarch_transfers_to_next_turn_order_player_when_active_leaving_and_reversed() {
        let mut state = setup_three_player();
        state.active_player = PlayerId(0);
        state.turn_direction = crate::types::phase::TurnDirection::Reversed;
        state.monarch = Some(PlayerId(0));
        let mut events = Vec::new();

        eliminate_player(&mut state, PlayerId(0), LossReason::Conceded, &mut events);

        // CR 726.4 + CR 103.1: active player is leaving, so reversed turn
        // order gives the monarch designation to P2, not physical-next P1.
        assert_eq!(state.monarch, Some(PlayerId(2)));
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::MonarchChanged {
                player_id: PlayerId(2)
            }
        )));
    }

    // --- Initiative transfer on elimination (CR 727.4) ---

    #[test]
    fn initiative_transfers_on_elimination() {
        let mut state = setup_three_player();
        state.active_player = PlayerId(0);
        state.initiative = Some(PlayerId(1));
        let mut events = Vec::new();

        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        // CR 727.4: Active player (P0) takes the initiative.
        assert_eq!(state.initiative, Some(PlayerId(0)));
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::InitiativeTaken {
                player_id: PlayerId(0)
            }
        )));
        // CR 727.2: Venture into Undercity should be on the stack.
        assert!(
            !state.stack.is_empty(),
            "venture trigger should be pushed to stack"
        );
    }

    #[test]
    fn initiative_transfers_to_next_when_active_leaving() {
        let mut state = setup_three_player();
        state.active_player = PlayerId(0);
        state.initiative = Some(PlayerId(0));
        let mut events = Vec::new();

        eliminate_player(&mut state, PlayerId(0), LossReason::Conceded, &mut events);

        // CR 727.4: Active player is leaving, so next living player in turn order gets it.
        // P1 is next after P0 in a 3-player game.
        assert_eq!(state.initiative, Some(PlayerId(1)));
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::InitiativeTaken {
                player_id: PlayerId(1)
            }
        )));
    }

    #[test]
    fn initiative_transfers_in_two_player_game() {
        let mut state = setup_two_player();
        state.active_player = PlayerId(0);
        state.initiative = Some(PlayerId(0));
        let mut events = Vec::new();

        eliminate_player(&mut state, PlayerId(0), LossReason::Conceded, &mut events);

        // CR 727.4: P1 is still alive, so they get initiative (game ends immediately after).
        assert_eq!(state.initiative, Some(PlayerId(1)));
        assert!(matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(PlayerId(1))
            }
        ));
    }

    #[test]
    fn initiative_transfers_to_next_turn_order_player_when_active_leaving_and_reversed() {
        let mut state = setup_three_player();
        state.active_player = PlayerId(0);
        state.turn_direction = crate::types::phase::TurnDirection::Reversed;
        state.initiative = Some(PlayerId(0));
        let mut events = Vec::new();

        eliminate_player(&mut state, PlayerId(0), LossReason::Conceded, &mut events);

        // CR 727.4 + CR 103.1: active player is leaving, so reversed turn
        // order gives the initiative to P2, not physical-next P1.
        assert_eq!(state.initiative, Some(PlayerId(2)));
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::InitiativeTaken {
                player_id: PlayerId(2)
            }
        )));
    }

    // --- CR 800.4a: control effects end when a player leaves the game ---

    use crate::types::ability::{ContinuousModification, Duration, TargetFilter};

    fn setup_four_player() -> GameState {
        let mut state = GameState::new(FormatConfig::free_for_all(), 4, 42);
        state.turn_number = 1;
        state
    }

    /// Create a battlefield object owned by `owner` and give `controller` control
    /// of it via a real ChangeController TCE (mirrors gain_control.rs). Evaluates
    /// layers so `obj.controller` reflects the effect. Returns the object id.
    fn create_controlled_object(
        state: &mut GameState,
        owner: PlayerId,
        controller: PlayerId,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(1),
            owner,
            "Stolen Bear".to_string(),
            Zone::Battlefield,
        );
        state.add_transient_continuous_effect(
            id,
            controller,
            Duration::Permanent,
            TargetFilter::SpecificObject { id },
            vec![ContinuousModification::ChangeController],
            None,
        );
        super::super::layers::mark_layers_full(state);
        super::super::layers::evaluate_layers(state);
        id
    }

    fn controller_of(state: &GameState, id: ObjectId) -> PlayerId {
        state.objects.get(&id).unwrap().controller
    }

    /// (a) Dynamic control reverts on a single leave: survivor P0 owns O, a TCE
    /// gives leaver P1 control. Eliminating P1 must prune the TCE and revert O to
    /// P0 — O stays on the battlefield, not exiled. Reverting the fix (never
    /// pruning the TCE) leaves O.controller == P1 stuck under an absent player and
    /// then step-4 exiles it, so `battlefield.contains(&o) && controller == P0`
    /// both flip.
    #[test]
    fn control_effect_reverts_when_controller_leaves() {
        let mut state = setup_three_player();
        let o = create_controlled_object(&mut state, PlayerId(0), PlayerId(1));
        assert_eq!(controller_of(&state, o), PlayerId(1));

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert!(
            state.battlefield.contains(&o),
            "survivor's object must remain on the battlefield after its thief leaves"
        );
        assert!(!state.exile.contains(&o));
        assert_eq!(
            controller_of(&state, o),
            PlayerId(0),
            "control reverts to the surviving owner (CR 800.4a + CR 613.1b)"
        );
    }

    /// (a2) Aura/Mind-Control-style control reverts with its source: P1 owns a
    /// control-granting permanent (Aura) that gives P1 control of survivor P0's
    /// creature C. Eliminating P1 takes the Aura out of the game (step 1, owner=P1) which removes
    /// its TCE source; the retain sweep drops the TCE and C reverts to P0.
    #[test]
    fn control_aura_reverts_when_owner_leaves() {
        let mut state = setup_three_player();
        // Survivor P0's creature.
        let c = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Survivor Creature".to_string(),
            Zone::Battlefield,
        );
        // P1's control Aura on the battlefield.
        let aura = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Control Magic".to_string(),
            Zone::Battlefield,
        );
        // Aura gives P1 control of C.
        state.add_transient_continuous_effect(
            aura,
            PlayerId(1),
            Duration::Permanent,
            TargetFilter::SpecificObject { id: c },
            vec![ContinuousModification::ChangeController],
            None,
        );
        super::super::layers::mark_layers_full(&mut state);
        super::super::layers::evaluate_layers(&mut state);
        assert_eq!(controller_of(&state, c), PlayerId(1));

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert_left_the_game(&state, aura);
        assert!(
            state.battlefield.contains(&c),
            "survivor's creature stays in play"
        );
        assert_eq!(controller_of(&state, c), PlayerId(0));
    }

    /// (b) Step 1 + hostile negative. O is owned by the LEAVER P1 but controlled by
    /// survivor P0 via a TCE → O leaves the game in step 1.
    /// Hostile: O2 owned by a LIVING third player P2, controlled by survivor P0 →
    /// eliminating P1 must NOT move O2 and must NOT disturb its controller.
    #[test]
    fn leaver_owned_but_survivor_controlled_leaves_the_game_living_owned_does_not() {
        let mut state = setup_three_player();
        // O: owned by leaver P1, controlled by survivor P0.
        let o = create_controlled_object(&mut state, PlayerId(1), PlayerId(0));
        assert_eq!(controller_of(&state, o), PlayerId(0));
        // O2: owned by living P2, controlled by survivor P0.
        let o2 = create_controlled_object(&mut state, PlayerId(2), PlayerId(0));
        assert_eq!(controller_of(&state, o2), PlayerId(0));

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert_left_the_game(&state, o);
        assert!(
            state.battlefield.contains(&o2),
            "object owned by a LIVING player must not leave the game"
        );
        assert_eq!(
            controller_of(&state, o2),
            PlayerId(0),
            "a living player's control effect is untouched by an unrelated departure"
        );
    }

    /// CR 800.4a + CR 718.2: the cards of a supplementary Attraction deck lie in the command
    /// zone but on no list a zone query reads. They leave with their owner too, and a surviving
    /// player's Attraction deck is untouched.
    #[test]
    fn a_leavers_attraction_deck_leaves_the_game() {
        let mut state = setup_three_player();
        let [leaving, staying] = [PlayerId(1), PlayerId(0)].map(|owner| {
            crate::game::deck_loading::create_attraction_deck_card(
                &mut state,
                &crate::types::card::CardFace {
                    name: "Bumper Cars".to_string(),
                    ..Default::default()
                },
                owner,
            )
        });
        assert!(state.players[1].attraction_deck.contains(&leaving));

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert_left_the_game(&state, leaving);
        assert!(state.players[1].attraction_deck.is_empty());
        assert!(state.objects.contains_key(&staying));
        assert!(state.players[0].attraction_deck.contains(&staying));
    }

    /// CR 108.3 + CR 608.2h + CR 800.4i: "its owner" still names the player who left, whichever
    /// zone the object left from, once the step's last known information is gone and across a
    /// save. A surviving player's object, and an object nothing is known about, are unaffected.
    #[test]
    fn a_departed_objects_owner_stays_known() {
        let mut state = setup_three_player();
        let owned = [
            Zone::Battlefield,
            Zone::Graveyard,
            Zone::Library,
            Zone::Exile,
        ]
        .map(|zone| {
            create_object(
                &mut state,
                CardId(1),
                PlayerId(1),
                "P1 Card".to_string(),
                zone,
            )
        });
        let survivors = create_object(
            &mut state,
            CardId(2),
            PlayerId(2),
            "P2 Card".to_string(),
            Zone::Battlefield,
        );
        eliminate_player(
            &mut state,
            PlayerId(1),
            LossReason::Conceded,
            &mut Vec::new(),
        );
        // A step change clears it (`turns::advance_phase`).
        state.lki_cache.clear();

        let restored: GameState =
            serde_json::from_value(serde_json::to_value(&state).expect("the state serializes"))
                .expect("the state deserializes");
        for state in [&state, &restored] {
            for id in owned {
                assert_left_the_game(state, id);
                assert_eq!(state.last_known_owner(id), Some(PlayerId(1)));
                assert_eq!(
                    crate::game::ability_utils::last_known_permanent_controller(state, id),
                    Some(PlayerId(1))
                );
            }
            assert_eq!(state.last_known_owner(survivors), Some(PlayerId(2)));
            assert_eq!(state.departed_object_owner(survivors), None);
            assert_eq!(state.last_known_owner(ObjectId(9_999)), None);
        }
    }

    /// (g) Step-4 controller-leg — the reachable CR-800.4a step-3 exile. A
    /// survivor-owned object whose `base_controller` is the leaver P1 (entered
    /// under P1's control, zones.rs:1172) with NO surviving control TCE. After the
    /// leaver leaves, layer re-derivation resets controller to base_controller ==
    /// P1, and the step-4 sweep exiles it. Reverting the sweep leaves O on the
    /// battlefield under an absent controller, so `exile.contains(&o)` flips.
    #[test]
    fn base_controller_reverts_to_leaver_then_step4_exiles() {
        let mut state = setup_three_player();
        let o = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Entered Under P1".to_string(),
            Zone::Battlefield,
        );
        // Enters under P1's control: sets base_controller = controller = P1.
        let mut events = Vec::new();
        crate::game::zones::apply_battlefield_entry_controller_override(
            &mut state,
            &mut events,
            o,
            PlayerId(1),
        );
        super::super::layers::mark_layers_full(&mut state);
        super::super::layers::evaluate_layers(&mut state);
        assert_eq!(controller_of(&state, o), PlayerId(1));

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert!(
            state.exile.contains(&o),
            "an object still controlled by the leaver (via base_controller) is exiled (CR 800.4a)"
        );
        assert!(!state.battlefield.contains(&o));
    }

    /// (c) CR 702.26k: a phased-OUT permanent owned by the leaver leaves the game.
    /// Pre-fix the battlefield leg used zone_object_ids which filters is_phased_in,
    /// so this object was skipped; the unfiltered iteration takes it out of the game.
    #[test]
    fn phased_out_owned_permanent_leaves_the_game() {
        use crate::game::game_object::{PhaseOutCause, PhaseStatus};
        let mut state = setup_three_player();
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Phased Bear".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id).unwrap().phase_status = PhaseStatus::PhasedOut {
            cause: PhaseOutCause::Directly,
        };
        assert!(!state.objects.get(&id).unwrap().is_phased_in());

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert_left_the_game(&state, id);
    }

    /// (d) An unrelated survivor's own creature and control effects are untouched
    /// when a different, uninvolved player leaves.
    #[test]
    fn uninvolved_survivor_creature_untouched() {
        let mut state = setup_three_player();
        // P0 owns a plain creature it controls itself.
        let own = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "P0 Bear".to_string(),
            Zone::Battlefield,
        );
        let tce_count_before = state.transient_continuous_effects.len();

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(2), LossReason::Conceded, &mut events);

        assert!(state.battlefield.contains(&own));
        assert_eq!(controller_of(&state, own), PlayerId(0));
        assert_eq!(
            state.transient_continuous_effects.len(),
            tce_count_before,
            "no control effect is pruned when an uninvolved player leaves"
        );
    }

    /// (e) 2HG idempotency: an entire team leaves; each teammate's owned object is
    /// exiled exactly once (no double move_object / panic) and the other team wins.
    #[test]
    fn two_headed_giant_team_leaves_idempotent() {
        let mut state = setup_2hg();
        // Team A = {P0, P1}; Team B = {P2, P3} (free-for-all pairing in 2HG setup).
        let o0 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A0 Bear".to_string(),
            Zone::Battlefield,
        );
        let o1 = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "A1 Bear".to_string(),
            Zone::Battlefield,
        );

        let mut events = Vec::new();
        eliminate_players_simultaneously(
            &mut state,
            &[PlayerId(0), PlayerId(1)],
            LossReason::Conceded,
            &mut events,
        );

        assert_left_the_game(&state, o0);
        assert_left_the_game(&state, o1);
        // Each departure is recorded exactly once.
        for id in [o0, o1] {
            let departures = state
                .zone_changes_this_turn
                .iter()
                .filter(|record| record.object_id == id && record.departure.left_game())
                .count();
            assert_eq!(departures, 1);
        }
        assert!(matches!(state.waiting_for, WaitingFor::GameOver { .. }));
    }

    /// (f) The hoist test (round-2 blocker). Co-leavers P1 < P2. Survivor P0 owns
    /// S, controlled by the HIGHER-id co-leaver P2 via a TCE. Eliminating [P1, P2]
    /// simultaneously must revert S to P0 and keep it on the battlefield. Under a
    /// per-player structure the retain/sweep would run inside each do_eliminate:
    /// when P1 is processed, P2's TCE is still live (S controlled by P2, a leaver)
    /// and the per-P1 sweep would over-exile S. Hoisting the retain+sweep to run
    /// ONCE over the full leaving_set is what lets S survive.
    #[test]
    fn hoisted_sweep_survivor_object_controlled_by_higher_id_coleaver_survives() {
        let mut state = setup_four_player();
        // Survivor P0 owns S; higher-id co-leaver P2 controls it.
        let s = create_controlled_object(&mut state, PlayerId(0), PlayerId(2));
        assert_eq!(controller_of(&state, s), PlayerId(2));

        let mut events = Vec::new();
        eliminate_players_simultaneously(
            &mut state,
            &[PlayerId(1), PlayerId(2)],
            LossReason::Conceded,
            &mut events,
        );

        assert!(
            state.battlefield.contains(&s),
            "survivor's object must survive when a co-leaver controlled it (hoist)"
        );
        assert!(!state.exile.contains(&s));
        assert_eq!(
            controller_of(&state, s),
            PlayerId(0),
            "control reverts to the surviving owner P0"
        );
    }

    /// (h) Step-4 phased-out survivor guard. Survivor P0 OWNS a permanent that a
    /// leaver P1 stole via a ChangeController TCE, and it is then phased OUT.
    /// evaluate_layers skips phased-out permanents (CR 702.26b), so after the TCE
    /// is pruned and layers re-derive, obj.controller is NOT reset and still reads
    /// P1. A raw-battlefield step-4 sweep (pre-fix) would then over-EXILE this
    /// survivor-owned permanent. Restricting the sweep to battlefield_phased_in_ids
    /// leaves it frozen on the battlefield (it will revert to P0 on phase-in).
    /// Revert the fix (raw state.battlefield sweep) and this object gets exiled,
    /// flipping `battlefield.contains(&o)` and `!exile.contains(&o)`.
    #[test]
    fn phased_out_survivor_owned_stolen_permanent_not_over_exiled() {
        use crate::game::game_object::{PhaseOutCause, PhaseStatus};
        let mut state = setup_three_player();
        // Survivor P0 OWNS the permanent; leaver P1 controls it via a TCE.
        let o = create_controlled_object(&mut state, PlayerId(0), PlayerId(1));
        assert_eq!(controller_of(&state, o), PlayerId(1));

        // Phase it OUT while stolen. Layers freeze it (CR 702.26b): the controller
        // field is not reset by evaluate_layers, so it stays == P1 (the leaver).
        state.objects.get_mut(&o).unwrap().phase_status = PhaseStatus::PhasedOut {
            cause: PhaseOutCause::Directly,
        };
        assert!(!state.objects.get(&o).unwrap().is_phased_in());
        assert_eq!(
            controller_of(&state, o),
            PlayerId(1),
            "phased-out permanent keeps its stale (leaver) controller — evaluate_layers skips it"
        );

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        // The survivor-owned, phased-out permanent must NOT be over-exiled by the
        // step-4 sweep: it stays frozen on the battlefield (CR 702.26b) and will
        // revert to its owner P0 when it phases back in.
        assert!(
            state.battlefield.contains(&o),
            "survivor-owned phased-out permanent must stay on the battlefield, not be over-exiled"
        );
        assert!(
            !state.exile.contains(&o),
            "survivor-owned phased-out permanent must not be exiled by the step-4 sweep"
        );
    }

    // CR 800.4a + CR 800.4b (test 7.4 — 4c controller leaves): a live control
    // (CR 724) ends when the controlling player leaves the game. Eliminating the
    // controller clears `turn_decision_controller` and drops their scheduled
    // control, while an UNRELATED control by a different controller survives (the
    // non-vacuous reach-guard). Revert-to-red: without the `do_eliminate` control
    // cleanup, `turn_decision_controller` stays `Some(controller)` and the entry
    // persists.
    #[test]
    fn controller_leaving_ends_scheduled_control() {
        let mut state = setup_three_player();
        let controller = PlayerId(0);
        let owner = PlayerId(1);
        let other_controller = PlayerId(1);
        let other_owner = PlayerId(2);
        state.active_player = owner;
        // C actively pilots O's turn (CR 724).
        state
            .scheduled_turn_controls
            .push(crate::types::game_state::ScheduledTurnControl {
                target_player: owner,
                controller,
                timestamp: 0,
                grant_extra_turn_after: false,
                window: crate::types::ability::ControlWindow::NextTurn,
            });
        state.turn_decision_controller = Some(controller);
        state.turn_decision_control_timestamp = Some(0);
        // An unrelated control by a different controller (reach-guard: proves the
        // cleanup is scoped to the leaving player, not a blanket wipe).
        state
            .scheduled_turn_controls
            .push(crate::types::game_state::ScheduledTurnControl {
                target_player: other_owner,
                controller: other_controller,
                timestamp: 0,
                grant_extra_turn_after: false,
                window: crate::types::ability::ControlWindow::NextTurn,
            });
        let mut events = Vec::new();

        eliminate_player(&mut state, controller, LossReason::Conceded, &mut events);

        assert_eq!(
            state.turn_decision_controller, None,
            "the departed controller's live control ends"
        );
        assert_eq!(state.turn_decision_control_timestamp, None);
        assert!(
            !state
                .scheduled_turn_controls
                .iter()
                .any(|s| s.controller == controller),
            "the departed controller's scheduled control is dropped"
        );
        assert!(
            state
                .scheduled_turn_controls
                .iter()
                .any(|s| s.controller == other_controller && s.target_player == other_owner),
            "an unrelated control by a living controller survives (non-vacuous)"
        );
    }

    /// Put a real in-construction triggered-ability entry on the stack for
    /// `controller`, park the construction cursors on it, and open a live
    /// `AbilityModeChoice` prompt for that same player. Returns the entry id.
    fn open_live_trigger_construction_prompt(
        state: &mut GameState,
        controller: PlayerId,
    ) -> ObjectId {
        let source = create_object(
            state,
            CardId(state.next_object_id),
            controller,
            "Construction prompt source".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        let trigger = crate::game::triggers::PendingTrigger::ordinary(
            source,
            controller,
            None,
            Box::new(ResolvedAbility::new(
                Effect::Draw {
                    count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                    target: crate::types::ability::TargetFilter::Controller,
                },
                Vec::new(),
                source,
                controller,
            )),
            state.turn_number,
        );
        let mut events = Vec::new();
        let entry = crate::game::triggers::push_pending_trigger_to_stack(
            state,
            trigger.clone(),
            &mut events,
        );
        state.pending_trigger = Some(Box::new(trigger));
        state.pending_trigger_entry = Some(entry);
        state.pending_trigger_firing = Some(crate::types::identifiers::TriggerFiring::Ordinary);
        state.waiting_for = WaitingFor::AbilityModeChoice {
            player: controller,
            modal: crate::types::ability::ModalChoice {
                min_choices: 1,
                max_choices: 1,
                mode_count: 2,
                ..Default::default()
            },
            source_id: source,
            mode_abilities: Vec::new(),
            is_activated: false,
            ability_index: None,
            ability_cost: None,
            activation_cost_snapshot: None,
            unavailable_modes: Vec::new(),
            activation_payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        };
        entry
    }

    fn concede(state: &mut GameState, player_id: PlayerId) {
        crate::game::engine::apply(
            state,
            player_id,
            crate::types::actions::GameAction::Concede { player_id },
        )
        .expect("concession is always legal");
    }

    /// CR 800.4a (plan Step 5, elimination site 1): `do_eliminate`'s
    /// tracked-entry-gone cleanup clears the construction priority recipient
    /// beside the three construction cursors it already clears — and it does so
    /// **with the cursors**, not only when the departing player happens to be
    /// the carried recipient. Both clones below exercise the same site.
    ///
    /// Revert discriminator: with only this site's clearing removed, the
    /// uncleared `Some(P1)` survives into the game-continues arm, where the
    /// re-point branch sees a no-longer-alive P1 and installs `Some(P2)` — so
    /// the `== None` assertion reads `Some(P2)` and fails.
    #[test]
    fn tracked_entry_cleanup_clears_the_construction_priority_recipient() {
        // Clone A: the leaver is both the prompt controller and the recipient.
        let mut state = setup_three_player();
        let entry = open_live_trigger_construction_prompt(&mut state, PlayerId(1));
        state.pending_trigger_construction_priority_recipient = Some(PlayerId(1));
        assert!(
            state.stack.iter().any(|e| e.id == entry),
            "positive reach guard: the tracked entry is really on the stack"
        );

        concede(&mut state, PlayerId(1));

        assert!(
            !state.stack.iter().any(|e| e.id == entry),
            "the leaver's trigger entry ceases to exist (CR 800.4a)"
        );
        assert_eq!(state.pending_trigger, None);
        assert_eq!(state.pending_trigger_entry, None);
        assert!(state.pending_trigger_event_batch.is_empty());
        assert_eq!(
            state.pending_trigger_construction_priority_recipient, None,
            "the recipient is cleared beside the three construction cursors"
        );
        let restored: GameState =
            serde_json::from_value(serde_json::to_value(&state).expect("serialize"))
                .expect("trusted round trip");
        assert_eq!(
            restored.pending_trigger_construction_priority_recipient, None,
            "the cleared recipient must survive trusted serde"
        );
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player } if player != PlayerId(1)),
            "CR 800.4a hands the wait to a surviving player, got {:?}",
            state.waiting_for
        );

        // Clone B (non-carrier): the eliminated prompt controller is NOT the
        // carried recipient, so the site must still clear with the cursors.
        let mut state = setup_three_player();
        let entry = open_live_trigger_construction_prompt(&mut state, PlayerId(2));
        state.pending_trigger_construction_priority_recipient = Some(PlayerId(1));
        assert!(
            state.stack.iter().any(|e| e.id == entry),
            "positive reach guard: the tracked entry is really on the stack"
        );
        assert!(
            players::is_alive(&state, PlayerId(1)),
            "positive reach guard: the carried recipient is a DIFFERENT, still-living \
             player, so any clearing observed below came from this site rather than \
             from the departed-recipient re-point"
        );

        concede(&mut state, PlayerId(2));

        assert!(!state.stack.iter().any(|e| e.id == entry));
        assert_eq!(state.pending_trigger_entry, None);
        assert_eq!(
            state.pending_trigger_construction_priority_recipient, None,
            "the site clears the recipient with the cursors, not only when the two coincide"
        );
    }

    /// CR 800.4a (plan Step 5, elimination site 2): the terminal `GameOver`
    /// cleanup clears the recipient beside the same three cursors, in a fixture
    /// where **no leaving player controls the tracked entry** — so this site is
    /// provably the only one that can clear it.
    ///
    /// Revert discriminator: with only this site's clearing removed, a player
    /// who has left the game stays installed in a serialized `GameOver` state.
    /// No other branch masks it — site 1 never fires here, and the
    /// game-continues re-point cannot run on the terminal path.
    #[test]
    fn terminal_game_over_cleanup_clears_the_construction_priority_recipient() {
        let mut state = setup_three_player();
        let entry = open_live_trigger_construction_prompt(&mut state, PlayerId(0));
        state.pending_trigger_construction_priority_recipient = Some(PlayerId(1));

        concede(&mut state, PlayerId(2));

        // Pre-terminal reach guard: P1 controls no stack entry, so the
        // tracked-entry-gone site is false and this row provably exercises the
        // terminal branch rather than site 1.
        assert_eq!(
            state.pending_trigger_construction_priority_recipient,
            Some(PlayerId(1)),
            "a still-living recipient is neither cleared nor re-pointed"
        );
        assert_eq!(state.pending_trigger_entry, Some(entry));
        assert!(
            state.stack.iter().any(|e| e.id == entry),
            "the tracked entry is still on the stack before the final concession"
        );

        concede(&mut state, PlayerId(1));

        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::GameOver {
                    winner: Some(PlayerId(0))
                }
            ),
            "the single game-over check crowns P0, got {:?}",
            state.waiting_for
        );
        assert_eq!(state.pending_trigger, None);
        assert_eq!(state.pending_trigger_entry, None);
        assert!(state.pending_trigger_event_batch.is_empty());
        assert_eq!(
            state.pending_trigger_construction_priority_recipient, None,
            "a departed player must not stay installed in a terminal snapshot"
        );
        let restored: GameState =
            serde_json::from_value(serde_json::to_value(&state).expect("serialize"))
                .expect("trusted round trip");
        assert_eq!(
            restored.pending_trigger_construction_priority_recipient,
            None
        );
    }

    /// CR 800.4a (plan Step 5, elimination site 3 — the new game-continues
    /// re-point): when the carried recipient alone leaves and neither cursor-
    /// clearing site fires, priority passes to the next player still in the
    /// game rather than stranding a departed recipient.
    ///
    /// Revert discriminator: without the re-point, `Some(P1)` stays installed
    /// with P1 out of the game, and the finisher would later return
    /// `WaitingFor::Priority { player: P1 }` for a departed player. Neither
    /// cursor-clearing row detects this; both still pass.
    #[test]
    fn game_continues_repoints_a_departed_construction_priority_recipient() {
        let mut state = setup_three_player();
        let entry = open_live_trigger_construction_prompt(&mut state, PlayerId(0));
        state.pending_trigger_construction_priority_recipient = Some(PlayerId(1));

        concede(&mut state, PlayerId(1));

        // Neither clearing site fired: the tracked entry is P0's and survives,
        // and the game continues so the terminal arm was never entered.
        assert!(
            state.stack.iter().any(|e| e.id == entry),
            "P0's tracked entry survives an opponent's departure"
        );
        assert_eq!(state.pending_trigger_entry, Some(entry));
        assert!(
            matches!(state.waiting_for, WaitingFor::AbilityModeChoice { player, .. } if player == PlayerId(0)),
            "the construction prompt is still live and unchanged for P0, got {:?}",
            state.waiting_for
        );
        assert_eq!(
            state.pending_trigger_construction_priority_recipient,
            Some(PlayerId(2)),
            "the departed recipient is re-pointed to the next living player, not stranded"
        );
        let restored: GameState =
            serde_json::from_value(serde_json::to_value(&state).expect("serialize"))
                .expect("trusted round trip");
        assert_eq!(
            restored.pending_trigger_construction_priority_recipient,
            Some(PlayerId(2)),
            "the re-pointed recipient must survive trusted serde"
        );
    }

    /// CR 800.4a + CR 101.4: the re-point follows the CURRENT turn-order
    /// direction, not fixed seating. Under `TurnDirection::Reversed` the next
    /// player in turn order after a departed P1 is P0, not seat-forward P2.
    ///
    /// Revert discriminator: `players::next_player` (seat-forward) re-points to
    /// P2 here; `players::next_player_in_turn_order` re-points to P0.
    #[test]
    fn game_continues_repoints_a_departed_recipient_in_reversed_turn_order() {
        let mut state = setup_three_player();
        state.turn_direction = crate::types::phase::TurnDirection::Reversed;
        let entry = open_live_trigger_construction_prompt(&mut state, PlayerId(0));
        state.pending_trigger_construction_priority_recipient = Some(PlayerId(1));

        concede(&mut state, PlayerId(1));

        assert!(
            state.stack.iter().any(|e| e.id == entry),
            "P0's tracked entry survives an opponent's departure"
        );
        assert_eq!(
            state.pending_trigger_construction_priority_recipient,
            Some(PlayerId(0)),
            "under reversed turn order the departed recipient re-points backward \
             through seating (the next player in TURN order), not seat-forward"
        );
    }

    /// For a departed non-active recipient, apply the CR 800.4a next-seat
    /// handoff to the deferred CR 117.3c grant; CR 800.4j governs a departed
    /// active player. The drop must hand back the next living seat so the
    /// settled batch caller re-installs a seat that can receive priority.
    /// P1 is the carried recipient and has left; the prompt's only legal target
    /// was P1's own creature and left with P1, so the drop really removes the
    /// half-built ability rather than rebuilding its prompt.
    ///
    /// Revert discriminator: return the departed recipient (or the trigger's
    /// controller) from the `Some(recipient)` arm and `carried` reads
    /// `Some(PlayerId(1))` instead of `Some(PlayerId(2))`.
    #[test]
    fn a_drop_whose_recipient_departed_returns_the_next_living_seat() {
        let mut state = setup_three_player();
        let source = create_object(
            &mut state,
            CardId(2),
            PlayerId(2),
            "Construction source".to_string(),
            Zone::Battlefield,
        );
        let departing = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Departing Bear".to_string(),
            Zone::Battlefield,
        );
        let departing_object = state
            .objects
            .get_mut(&departing)
            .expect("the target exists");
        departing_object
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Creature);
        departing_object
            .base_card_types
            .clone_from(&departing_object.card_types);
        let trigger = crate::game::triggers::PendingTrigger::ordinary(
            source,
            PlayerId(2),
            None,
            Box::new(ResolvedAbility::new(
                Effect::DealDamage {
                    amount: QuantityExpr::Fixed { value: 1 },
                    target: crate::types::ability::TargetFilter::Typed(
                        crate::types::ability::TypedFilter::creature(),
                    ),
                    damage_source: None,
                    excess: None,
                },
                Vec::new(),
                source,
                PlayerId(2),
            )),
            state.turn_number,
        );
        let mut events = Vec::new();
        let entry = crate::game::triggers::push_pending_trigger_to_stack(
            &mut state,
            trigger.clone(),
            &mut events,
        );
        state.pending_trigger = Some(Box::new(trigger));
        state.pending_trigger_entry = Some(entry);
        state.pending_trigger_firing = Some(TriggerFiring::Ordinary);
        state.waiting_for = WaitingFor::TriggerTargetSelection {
            player: PlayerId(2),
            trigger_controller: Some(PlayerId(2)),
            trigger_event: None,
            trigger_events: Vec::new(),
            target_slots: Vec::new(),
            mode_labels: Vec::new(),
            target_constraints: Vec::new(),
            selection: Default::default(),
            source_id: Some(source),
            description: None,
        };
        state.pending_trigger_construction_priority_recipient = Some(PlayerId(1));

        // The recipient departs with the only creature the prompt could target.
        state.players[PlayerId(1).0 as usize].is_eliminated = true;
        state.battlefield.retain(|id| *id != departing);
        state
            .objects
            .get_mut(&departing)
            .expect("the target exists")
            .zone = Zone::Exile;
        assert!(
            !players::is_alive(&state, PlayerId(1)),
            "REACH: the carried recipient has left the game"
        );
        assert_eq!(
            state.pending_trigger_entry,
            Some(entry),
            "REACH: the half-built trigger is still the top construction entry"
        );

        let carried = drop_unanswerable_pending_trigger_target_prompt_after_departure(
            &mut state,
            &mut events,
            None,
        );

        assert_eq!(
            carried,
            Some(PlayerId(2)),
            "For a departed non-active recipient, apply the CR 800.4a next-seat handoff to the deferred CR 117.3c grant; CR 800.4j governs a departed active player: the drop hands back the next living seat"
        );
        assert_eq!(state.pending_trigger, None);
        assert_eq!(state.pending_trigger_entry, None);
        assert_eq!(
            state.pending_trigger_construction_priority_recipient, None,
            "the carrier is still cleared unconditionally"
        );
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player } if player == PlayerId(2)),
            "CR 800.4a + CR 117.3c: priority goes to the next living player, got {:?}",
            state.waiting_for
        );
    }
}

#[cfg(test)]
mod r4b_staged_elimination_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{DigRestSplitScope, ExileConcealment, LibraryPosition};
    use crate::types::game_state::{
        BatchDeliveryStage, MassLibraryOrderBatch, MassLibraryOrderMember, PendingBatchDeliveries,
        PendingBatchZoneChangeCause, PendingBatchZoneMoveRequest, PendingComponentDeliveryParent,
        PendingZoneChangeDelivery, StagedArrangementStatus, StagedBatchDelivery, StagedBatchMember,
        StagedBatchMemberState, StagedLibraryArrangement, StagedMemberOperation, WaitingFor,
        ZoneDeliveryExileTracking,
    };
    use crate::types::identifiers::{
        CardId, LogicalZoneChangeGroupId, ObjectId, ObjectIncarnationRef,
    };
    use crate::types::proposed_event::ProposedEvent;
    use crate::types::zones::EtbTapState;
    use crate::types::zones::Zone;
    use std::collections::HashSet;

    fn member(state: &GameState, id: ObjectId, index: u32) -> StagedBatchMember {
        let object = &state.objects[&id];
        let mut approved_event = ProposedEvent::zone_change(id, object.zone, Zone::Library, None);
        if let ProposedEvent::ZoneChange {
            library_placement, ..
        } = &mut approved_event
        {
            *library_placement = Some(Box::new(LibraryPosition::Bottom));
        }
        StagedBatchMember {
            announcement_index: index,
            expected_origin: None,
            request: PendingBatchZoneMoveRequest {
                object_id: id,
                destination: Zone::Library,
                cause: PendingBatchZoneChangeCause::Effect { source: id },
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                enter_transformed: false,
                controller_override: None,
                enter_with_counters: Vec::new(),
                face_down_profile: None,
                chain_referent: Default::default(),
                attach_to: None,
                performed_by: None,
                ownership_actor: Default::default(),
                with_entry_effect: None,
                host_restriction: None,
                library_placement: Some(LibraryPosition::Bottom),
                library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
                exile_duration: None,
                exile_controller: None,
                exile_tracking: ZoneDeliveryExileTracking::None,
                replacement_applied: HashSet::new(),
                face_down_in_exile: ExileConcealment::Public,
            },
            identity: ObjectIncarnationRef::from_object(object),
            owner: object.owner,
            state: StagedBatchMemberState::Approved,
            approved_event: Some(approved_event),
            pending_outcome: None,
            terminal: None,
            operation: StagedMemberOperation::ZoneMove,
            approved_outer: None,
            approved_post_replacement: None,
            held_decision: None,
            blocked: false,
            merged_departure: None,
        }
    }

    /// CR 800.4a: abandoning an inherited foreign member prunes both the
    /// parent's submitted order and the child's live/copied order before save.
    #[test]
    fn a_departed_inherited_entry_keeps_child_copy_coherent() {
        let mut state = GameState::new_two_player(42);
        let host = create_object(
            &mut state,
            CardId(41),
            PlayerId(0),
            "Host".into(),
            Zone::Battlefield,
        );
        let ordinary = create_object(
            &mut state,
            CardId(42),
            PlayerId(0),
            "Ordinary".into(),
            Zone::Battlefield,
        );
        let mut members = vec![member(&state, host, 0), member(&state, ordinary, 1)];
        for member in &mut members {
            member.request.library_placement = Some(LibraryPosition::Bottom);
            let mut event = ProposedEvent::zone_change(
                member.identity.object_id,
                Zone::Battlefield,
                Zone::Library,
                None,
            );
            if let ProposedEvent::ZoneChange {
                library_placement, ..
            } = &mut event
            {
                *library_placement = Some(Box::new(LibraryPosition::Bottom));
            }
            member.approved_event = Some(event);
        }
        let arrangements = vec![StagedLibraryArrangement {
            position: crate::types::game_state::StagedArrangementPlacement::Library(
                LibraryPosition::Bottom,
            ),
            batch: MassLibraryOrderBatch {
                owner: PlayerId(0),
                arranger: None,
                members: members
                    .iter()
                    .map(|member| {
                        let mut entry =
                            MassLibraryOrderMember::card(member.identity, Zone::Battlefield);
                        if member.identity.object_id == host {
                            entry.departing_permanent = Some(member.identity);
                        }
                        entry
                    })
                    .collect(),
            },
            status: StagedArrangementStatus::Submitted,
        }];
        let parent_group = crate::game::triggers::allocate_logical_zone_change_group(
            &mut state,
            &crate::types::game_state::ZoneChangeAnnouncement::all(
                &[host, ordinary],
                Zone::Library,
            ),
        );
        let parent_group_id = parent_group.logical_group_id;
        let event = members[0].approved_event.clone().unwrap();
        let paused = PendingZoneChangeDelivery::new(members[0].identity, event.clone());
        let parent = PendingBatchDeliveries {
            component_delivery_parent: None,
            library_reorder: None,
            logical_zone_change_group: parent_group,
            paused_current: Some(paused.clone()),
            remaining: Vec::new(),
            destination: Zone::Library,
            source_id: None,
            enter_tapped: EtbTapState::Unspecified,
            exile_tracking: ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: vec![host, ordinary],
            zone_change_record_start: state.zone_changes_this_turn.len(),
            deferred_events: Vec::new(),
            staged: Some(StagedBatchDelivery {
                stage: BatchDeliveryStage::Delivering,
                cursor: 0,
                members,
                arrangements: arrangements.clone(),
                arrangement_cursor: 1,
                population_devour_snapshot: None,
                asking: None,
                replacement_destructions: Vec::new(),
                deferred_library_shuffles: Vec::new(),
                pre_choice_player_life: Vec::new(),
                destruction_member_index: None,
            }),
            pre_entry_battlefield: None,
        };
        let mut child = parent.clone();
        child.logical_zone_change_group = crate::game::triggers::allocate_logical_zone_change_group(
            &mut state,
            &crate::types::game_state::ZoneChangeAnnouncement::all(&[host], Zone::Library),
        );
        child.component_delivery_parent = Some(PendingComponentDeliveryParent {
            parent_group_id,
            member: paused.member,
            expected_event: event.clone(),
            inherited_arrangements: arrangements,
        });
        child.paused_current = None;
        child.attempted = vec![host];
        child.staged.as_mut().unwrap().members.truncate(1);
        state.push_batch_delivery(parent);
        state.push_batch_delivery(child);
        state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .unwrap();
        let identity = ObjectIncarnationRef::from_object(&state.objects[&ordinary]);
        abandon_pending_zone_change_member_for_player_left(&mut state, identity, PlayerId(0));
        let child = state.active_batch_delivery().unwrap();
        let link = child.component_delivery_parent.as_ref().unwrap();
        assert_eq!(
            child.staged.as_ref().unwrap().arrangements,
            link.inherited_arrangements
        );
        assert_eq!(
            link.inherited_arrangements[0]
                .batch
                .members
                .iter()
                .map(|member| member.identity.object_id)
                .collect::<Vec<_>>(),
            vec![host],
        );
        state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .unwrap();
    }

    #[test]
    fn a_departed_owner_prunes_staged_members_groups_and_prompt_then_settles() {
        let mut state = GameState::new_two_player(42);
        let a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Staged A".to_string(),
            Zone::Library,
        );
        let b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Staged B".to_string(),
            Zone::Library,
        );
        let group = crate::game::triggers::allocate_logical_zone_change_group(&mut state, &[]);
        let group_id: LogicalZoneChangeGroupId = group.logical_group_id;
        let members = vec![member(&state, a, 0), member(&state, b, 1)];
        let arrangements = vec![StagedLibraryArrangement {
            position: crate::types::game_state::StagedArrangementPlacement::Library(
                LibraryPosition::Bottom,
            ),
            batch: MassLibraryOrderBatch {
                owner: PlayerId(0),
                arranger: None,
                members: members
                    .iter()
                    .map(|member| MassLibraryOrderMember::card(member.identity, Zone::Library))
                    .collect(),
            },
            status: StagedArrangementStatus::Offered,
        }];
        let staged = StagedBatchDelivery {
            stage: BatchDeliveryStage::Arranging,
            cursor: 0,
            members,
            arrangements,
            arrangement_cursor: 0,
            population_devour_snapshot: None,
            asking: None,
            replacement_destructions: Vec::new(),
            deferred_library_shuffles: Vec::new(),
            pre_choice_player_life: Vec::new(),
            destruction_member_index: None,
        };
        state.push_batch_delivery(PendingBatchDeliveries {
            library_reorder: None,
            component_delivery_parent: None,
            logical_zone_change_group: group,
            paused_current: None,
            remaining: Vec::new(),
            destination: Zone::Library,
            source_id: None,
            enter_tapped: EtbTapState::Unspecified,
            exile_tracking: ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: vec![a, b],
            zone_change_record_start: state.zone_changes_this_turn.len(),
            deferred_events: Vec::new(),
            staged: Some(staged),
            pre_entry_battlefield: None,
        });
        state.waiting_for = WaitingFor::new_dig_rest_split_for_batch(
            PlayerId(0),
            PlayerId(0),
            vec![a, b],
            0,
            DigRestSplitScope::OrderOnly,
            None,
            group_id,
        );
        state
            .active_batch_delivery()
            .unwrap()
            .validate_staged()
            .expect("the arranging fixture starts with completed consultations");
        state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .expect("the starting arrangement prompt is valid at rest");

        for id in [a, b] {
            let identity = ObjectIncarnationRef::from_object(&state.objects[&id]);
            let mut owner = state
                .resolution_stack
                .take_active_batch_delivery()
                .unwrap()
                .unwrap();
            crate::game::zone_pipeline::prune_staged_member_for_player_left(&mut owner, identity);
            let staged = owner.staged.as_ref().unwrap();
            let pruned = staged
                .members
                .iter()
                .find(|member| member.identity == identity)
                .unwrap();
            assert_eq!(pruned.state, StagedBatchMemberState::Abandoned);
            assert_eq!(
                staged.arrangement_cursor,
                staged.arrangements.len(),
                "a culled group is no longer a live prompt"
            );
            assert!(
                staged.arrangements.iter().all(|arrangement| arrangement
                    .batch
                    .members
                    .iter()
                    .all(|member| member.identity != identity)),
                "the departed member is culled from every group"
            );
            state.resolution_stack.park_batch_owner(owner).unwrap();
        }

        assert!(state
            .active_batch_delivery()
            .unwrap()
            .staged
            .as_ref()
            .unwrap()
            .arrangements
            .is_empty());
        let mut events = Vec::new();
        crate::game::zone_pipeline::reconcile_staged_batch_after_departure(&mut state, &mut events)
            .expect("departure reconciliation succeeds");
        assert!(
            state.active_batch_delivery().is_none(),
            "the abandoned staged batch settles rather than stranding"
        );
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    #[test]
    fn a_public_concession_settles_a_staged_arrangement_prompt() {
        // Three seats: eliminating P1 leaves a live game, so the non-terminal
        // reconciliation seam (which owns the batch prompt arm) runs.
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        let a = create_object(
            &mut state,
            CardId(31),
            PlayerId(1),
            "Leaving staged A".to_string(),
            Zone::Battlefield,
        );
        let b = create_object(
            &mut state,
            CardId(32),
            PlayerId(1),
            "Leaving staged B".to_string(),
            Zone::Battlefield,
        );
        let group = crate::game::triggers::allocate_logical_zone_change_group(
            &mut state,
            &crate::types::game_state::ZoneChangeAnnouncement::all(&[a, b], Zone::Library),
        );
        let group_id = group.logical_group_id;
        let members = vec![member(&state, a, 0), member(&state, b, 1)];
        let arrangements = vec![StagedLibraryArrangement {
            position: crate::types::game_state::StagedArrangementPlacement::Library(
                LibraryPosition::Bottom,
            ),
            batch: MassLibraryOrderBatch {
                owner: PlayerId(1),
                arranger: None,
                members: members
                    .iter()
                    .map(|member| MassLibraryOrderMember::card(member.identity, Zone::Battlefield))
                    .collect(),
            },
            status: StagedArrangementStatus::Offered,
        }];
        state.push_batch_delivery(PendingBatchDeliveries {
            library_reorder: None,
            component_delivery_parent: None,
            logical_zone_change_group: group,
            paused_current: None,
            remaining: Vec::new(),
            destination: Zone::Library,
            source_id: None,
            enter_tapped: EtbTapState::Unspecified,
            exile_tracking: ZoneDeliveryExileTracking::None,
            library_placement: None,
            completion: None,
            replacement_applied: HashSet::new(),
            requests: Vec::new(),
            attempted: vec![a, b],
            zone_change_record_start: state.zone_changes_this_turn.len(),
            deferred_events: Vec::new(),
            staged: Some(StagedBatchDelivery {
                stage: BatchDeliveryStage::Arranging,
                cursor: 0,
                members,
                arrangements,
                arrangement_cursor: 0,
                population_devour_snapshot: None,
                asking: None,
                replacement_destructions: Vec::new(),
                deferred_library_shuffles: Vec::new(),
                pre_choice_player_life: Vec::new(),
                destruction_member_index: None,
            }),
            pre_entry_battlefield: None,
        });
        state.waiting_for = WaitingFor::new_dig_rest_split_for_batch(
            PlayerId(1),
            PlayerId(1),
            vec![a, b],
            0,
            DigRestSplitScope::OrderOnly,
            None,
            group_id,
        );
        state
            .active_batch_delivery()
            .unwrap()
            .validate_staged()
            .expect("the arranging fixture starts with completed consultations");
        state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .expect("the starting arrangement prompt is valid at rest");

        let mut events = Vec::new();
        eliminate_player(&mut state, PlayerId(1), LossReason::Conceded, &mut events);

        assert!(
            state.active_batch_delivery().is_none(),
            "the batch-owned prompt arm settles the abandoned staged batch"
        );
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(
            !state.objects.contains_key(&a) && !state.objects.contains_key(&b),
            "the departed owner's objects leave the game"
        );
    }
}
