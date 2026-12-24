use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::object_reads::Reader;
use crate::game::replacement::{self, ReplacementResult};
use crate::types::ability::{
    AbilityCondition, AbilityCost, BlightCount, Effect, EffectKind, ResolvedAbility,
    SacrificeRequirement, SubAbilityLink, TargetFilter, TargetRef,
};
use crate::types::events::{GameEvent, PlayerActionKind};
use crate::types::game_state::{
    ActionResult, AutoMayChoice, CastPaymentMode, GameState, ManaAbilityResume,
    MayTriggerAutoChoiceScope, MayTriggerAutoChoiceSelector, PendingContinuation,
    PendingCostMoveResume, PendingPlayerScopeUnlessPayment, ResolutionOptionalPaymentOption,
    UnlessBlightPlacement, UnpaidCostRemainder, UnpaidCostSuffix, WaitingFor,
    WardSacrificePaymentResume,
};
use crate::types::identifiers::ObjectId;
use crate::types::keywords::Keyword;
use crate::types::mana::ManaCost;
use crate::types::mana::ManaSourceSelection;
use crate::types::player::PlayerId;
use crate::types::proposed_event::ProposedEvent;
use crate::types::resolution::{
    OptionalEffectFrame, OptionalEffectPromptOwner, ParkedOpponentMayPoll,
};
use crate::types::un_actions::{SayPhraseDisposition, SayPhraseObservation};
use crate::types::zones::Zone;
use crate::types::ResolutionOptionalPaymentChoice;

use super::costs::{self, PaymentOutcome};
use super::effects;
use super::engine::{
    handle_tap_land_for_mana, handle_untap_land_for_mana, living_priority_seat,
    resume_pending_continuation_if_priority, CostMoveDrainBoundary, EngineError,
};
use super::engine_priority;
use super::mana_abilities;
use super::zone_pipeline::{self, ZoneMoveRequest, ZoneMoveResult};

/// CR 605.4a: the sidecar-aware wrapper around the unmodified baseline handler.
///
/// The baseline body — including its `park_observer_triggers_if_paused` call,
/// which fails closed under the typed ownership guard — runs inside the resumed
/// occurrence's own node/marker/production-override scope. Readiness runs only
/// after that scope has restored, so combined collection and child discovery see
/// the ambient authority they would have seen synchronously. With no live
/// carrier both hooks are exact no-ops and this is baseline byte-for-byte.
pub(super) fn handle_optional_effect_choice(
    state: &mut GameState,
    accept: bool,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let events_before = events.len();
    let produced = super::triggers::with_accepted_triggered_mana_action_scope(state, |state| {
        handle_optional_effect_choice_inner(state, accept, events)
    })?;
    if let super::triggers::TriggeredManaReadiness::Resumed { wait, .. } =
        super::triggers::finish_accepted_triggered_mana_action(state, events, events_before)?
    {
        // This arm falls through to the reducer's ordinary epilogue, which owns
        // release for the resumed frame; no settled-Priority convergence here.
        let wait = *wait;
        state.set_waiting_for(wait.clone());
        return Ok(wait);
    }
    Ok(produced)
}

/// CR 118.12: consume a root optional disjunctive-payment choice. The client
/// supplies only the original branch index; the concrete cost remains
/// server-authored and is revalidated against live state before substitution.
pub(super) fn handle_resolution_optional_payment_choice(
    state: &mut GameState,
    advertised_player: PlayerId,
    advertised_source: ObjectId,
    advertised: Vec<ResolutionOptionalPaymentOption>,
    choice: ResolutionOptionalPaymentChoice,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let mut frame = state
        .active_optional_effect_frame()
        .cloned()
        .ok_or_else(|| EngineError::InvalidAction("optional payment frame is missing".into()))?;
    let (live_player, live) = effects::resolution_optional_payment_options(state, &frame.ability)
        .ok_or_else(|| {
        EngineError::InvalidAction("optional payment root is no longer valid".into())
    })?;
    if live_player != advertised_player || frame.ability.source_id != advertised_source {
        return Err(EngineError::InvalidAction(
            "optional payment authority is stale".into(),
        ));
    }
    let ResolutionOptionalPaymentChoice::Pay { index } = choice else {
        return handle_optional_effect_choice(state, false, events);
    };
    let advertised_cost = advertised
        .iter()
        .find(|option| option.index == index)
        .ok_or_else(|| EngineError::InvalidAction("payment branch was not advertised".into()))?;
    let live_cost = live
        .iter()
        .find(|option| option.index == index && option.cost == advertised_cost.cost)
        .ok_or_else(|| EngineError::InvalidAction("payment branch is no longer payable".into()))?;

    let granting_object = frame.ability.context.granting_object;
    let Effect::PayCost { cost, .. } = &mut frame.ability.effect else {
        return Err(EngineError::InvalidAction(
            "optional payment root is not PayCost".into(),
        ));
    };
    *cost = live_cost.cost.clone();
    state
        .replace_active_optional_effect_frame(frame)
        .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
    if let AbilityCost::Sacrifice(cost) = &live_cost.cost {
        let count = cost.requirement.fixed_count().ok_or_else(|| {
            EngineError::InvalidAction("resolution sacrifice cost is not fixed".into())
        })? as usize;
        let choices = super::casting::find_eligible_sacrifice_targets(
            state,
            live_player,
            advertised_source,
            granting_object,
            &cost.target,
        );
        state.set_waiting_for(WaitingFor::PayCost {
            player: live_player,
            kind: crate::types::game_state::PayCostKind::Sacrifice,
            choices,
            count,
            min_count: count,
            resume: crate::types::game_state::CostResume::Resolution,
        });
        return Ok(state.waiting_for.clone());
    }
    handle_optional_effect_choice(state, true, events)
}

/// The continuation that will consume the answer, borrowed for presentation
/// before any cursor advances or the live prompt is replaced by priority.
pub(super) enum OptionalPromptOwner<'a> {
    ScopedSearch(PlayerId, &'a ResolvedAbility),
    RepeatedPayment(&'a ResolvedAbility),
    Frame(&'a OptionalEffectFrame),
    ModalTrigger(&'a ResolvedAbility),
}

pub(super) fn optional_prompt_owner(state: &GameState) -> Option<OptionalPromptOwner<'_>> {
    if let Some((player, ability)) = effects::scoped_library_search::acceptance_offer(state) {
        return Some(OptionalPromptOwner::ScopedSearch(player, ability));
    }
    // CR 603.12a: only an outstanding iteration of the repeated payment
    // owns an answer before the once-after-loop reflexive trigger.
    if let Some(pending) = state
        .active_repeated_optional_payment_frame()
        .and_then(|frame| frame.pending.as_ref())
    {
        return Some(OptionalPromptOwner::RepeatedPayment(&pending.payment_unit));
    }
    if let Some(frame) = state.active_optional_effect_frame() {
        return Some(OptionalPromptOwner::Frame(frame));
    }
    // An unexpected top must fail the frame take, never fall through to
    // a trigger still under construction.
    if !state.resolution_stack.is_empty() {
        return None;
    }
    let trigger = state.pending_trigger.as_ref()?;
    (trigger.ability.optional && trigger.modal.is_some() && !trigger.mode_abilities.is_empty())
        .then_some(OptionalPromptOwner::ModalTrigger(&trigger.ability))
}

fn handle_optional_effect_choice_inner(
    state: &mut GameState,
    accept: bool,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let events_before = events.len();
    state.cost_payment_failed_flag = false;

    match optional_prompt_owner(state) {
        Some(OptionalPromptOwner::ScopedSearch(player, _)) => {
            // CR 101.4 + CR 701.23i: the search protocol owns the next APNAP
            // prompt or final delivery.
            effects::scoped_library_search::handle_optional_decision(state, player, accept, events)
                .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
        }
        Some(OptionalPromptOwner::RepeatedPayment(_)) => {
            set_active_priority(state);
            effects::resolve_repeated_optional_payment_choice(state, accept, events)
                .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
        }
        Some(OptionalPromptOwner::Frame(_)) => {
            set_active_priority(state);
            let frame = state
                .take_active_optional_effect_frame()
                .map_err(|error| EngineError::InvalidAction(error.to_string()))?
                .expect("selected the active optional-effect frame");
            let OptionalEffectFrame {
                completed_look: _,
                ability,
                trigger_event: pending_event,
                trigger_events: pending_events,
                trigger_match_count: pending_count,
                damage_total: pending_damage_total,
                return_result_occurrence,
                replacement_action,
                // A parked poll cursor owns no prompt, so it cannot be the frame
                // an answer consumes: `validate` refuses a state whose top
                // direct-choice frame does not match the live `WaitingFor`, and a
                // parked cursor's gate is `AfterChild`. Bound rather than elided
                // so a later field forces this re-audit.
                parked_poll: _,
                // CR 605.3a + CR 608.2d: a mana ability's ownership of the
                // prompt ends when its root restores the offer, so a live offer
                // being answered here is owned by the frame (the stack
                // validator refuses a `ManaAbility` owner at this prompt).
                prompt_owner: _,
            } = frame;
            let choice = if accept {
                AutoMayChoice::Accept
            } else {
                AutoMayChoice::Decline
            };
            // CR 608.2: an ability's resolution is a single process; a triggered
            // ability suspended for its optional ("may") decision retains its
            // triggering event context. Restore it for the resumed resolution so
            // `TriggeringPlayer` and other event-context refs resolve correctly.
            let previous_trigger_event = state.current_trigger_event.clone();
            state.current_trigger_event = pending_event;
            // CR 603.2c + CR 608.2: restore the PLURAL batched-trigger event list
            // too — an effect that folds the whole event batch (e.g.
            // `Effect::ReproduceEventCounters` reading every `CounterAdded`
            // occurrence) must see all occurrences, not just the singular event.
            let previous_trigger_events = std::mem::take(&mut state.current_trigger_events);
            state.current_trigger_events = pending_events;
            // CR 603.2c + CR 608.2: mirror restoration of the batched-trigger
            // subject count so a `QuantityRef::EventContextAmount` resolved during
            // the resumed sub-ability reads the same "that many" the pre-pause
            // resolution would have observed.
            let previous_trigger_match_count = state.current_trigger_match_count;
            state.current_trigger_match_count = pending_count;
            let previous_damage_total = std::mem::replace(
                &mut state.current_trigger_damage_total,
                pending_damage_total,
            );
            // CR 608.2c: this choice resumes the same resolving instruction,
            // including its named-result frame. A nested resolution may have
            // its own selector; restore that exact prior value afterwards.
            let previous_return_occurrence = std::mem::replace(
                &mut state.active_return_result_occurrence,
                return_result_occurrence,
            );
            // CR 614.6 + CR 615.5 + CR 608.2c: a "may" offered inside a replacement's own action
            // resolves inside that action, so its "that much" reads the action's amount. The
            // guard covers only this decision's resolution and drops before
            // `resume_pending_continuation_if_priority`, so the enclosing spell's tail and any
            // other work queued beneath this frame read their own amounts.
            let result = {
                let _action = crate::game::quantity::resume_replacement_action(replacement_action);
                effects::resolve_optional_effect_decision(state, *ability, choice, events, 1)
            };
            state.active_return_result_occurrence = previous_return_occurrence;
            state.current_trigger_event = previous_trigger_event;
            state.current_trigger_events = previous_trigger_events;
            state.current_trigger_match_count = previous_trigger_match_count;
            state.current_trigger_damage_total = previous_damage_total;
            result.map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
        }
        Some(OptionalPromptOwner::ModalTrigger(_)) => {
            set_active_priority(state);
            // CR 608.2c + CR 700.2b: Optional triggered modal ("you may choose N") —
            // the decline/accept gate runs before mode selection while the stack
            // entry is still mid-construction.
            let produced = if accept {
                super::engine::clear_pending_trigger_optional(state);
                if let Some(waiting) =
                    super::engine::begin_pending_trigger_target_selection(state, events)?
                {
                    waiting
                } else {
                    WaitingFor::Priority {
                        player: state.active_player,
                    }
                }
            } else {
                super::engine::drop_mid_construction_pending_trigger(state);
                WaitingFor::Priority {
                    player: state.active_player,
                }
            };
            // Round-20 seam 5: the optional-modal branch's assigned wait goes
            // through the construction finisher BEFORE
            // `resume_pending_continuation_if_priority` and
            // `park_observer_triggers_if_paused` run below, so those baseline
            // calls observe the final wait. With no carried recipient the
            // finisher returns `produced` byte-for-byte, preserving baseline's
            // `Priority { player: state.active_player }` fallback exactly — the
            // active player, not the trigger controller.
            let next = super::triggers::finish_trigger_construction_action(state, events, produced);
            state.set_waiting_for(next);
        }
        None => {
            set_active_priority(state);
            // An empty stack is a no-op. Preserve the stack's UnexpectedTop
            // error for any other unclaimed continuation.
            state
                .take_active_optional_effect_frame()
                .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
        }
    }

    resume_pending_continuation_if_priority(state, events)?;
    // CR 603.2 + CR 608.2e: player_scope optional iterations (e.g. Kwain's
    // "each player may draw") pause on the next player's OptionalEffectChoice
    // before this action settles — park draw observers now. When settled to
    // Priority, `run_post_action_pipeline` owns dispatch; `SpellCopied` is
    // excluded because `copy_spell` already deferred it (issue #2866).
    super::triggers::park_observer_triggers_if_paused(state, events, events_before);
    if state.resolving_begin_game_abilities
        && matches!(state.waiting_for, WaitingFor::Priority { .. })
    {
        return Ok(super::mulligan::resume_begin_game_abilities(state, events));
    }
    Ok(state.waiting_for.clone())
}

#[cfg(test)]
pub(super) fn handle_optional_effect_choice_and_remember(
    state: &mut GameState,
    waiting_for: WaitingFor,
    choice: AutoMayChoice,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    handle_optional_effect_choice_and_remember_with_scope(
        state,
        waiting_for,
        choice,
        MayTriggerAutoChoiceScope::ExactInstance,
        events,
    )
}

pub(super) fn handle_optional_effect_choice_and_remember_with_scope(
    state: &mut GameState,
    waiting_for: WaitingFor,
    choice: AutoMayChoice,
    scope: MayTriggerAutoChoiceScope,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let WaitingFor::OptionalEffectChoice {
        player,
        may_trigger_key: Some(key),
        same_card_may_trigger_choice_available,
        ..
    } = waiting_for
    else {
        return Err(EngineError::InvalidAction(
            "Optional effect cannot be remembered".to_string(),
        ));
    };
    let selector = match scope {
        MayTriggerAutoChoiceScope::ExactInstance => MayTriggerAutoChoiceSelector::exact(key),
        MayTriggerAutoChoiceScope::SameCard => {
            if !same_card_may_trigger_choice_available {
                return Err(EngineError::InvalidAction(
                    "Same-card optional effect cannot be remembered".to_string(),
                ));
            }
            state
                .same_card_may_trigger_auto_choice_selector(&key)
                .filter(|selector| selector.player() == player)
                .ok_or_else(|| {
                    EngineError::InvalidAction(
                        "Same-card optional effect identity is no longer valid".to_string(),
                    )
                })?
        }
    };
    state.set_may_trigger_auto_choice_selector(selector, choice);
    handle_optional_effect_choice(state, matches!(choice, AutoMayChoice::Accept), events)
}

/// CR 605.4a: the sidecar-aware wrapper around the unmodified baseline handler,
/// exactly as [`handle_optional_effect_choice`] above. The inner body keeps every
/// early return it already had — an intermediate `OpponentMayChoice` re-prompt is
/// a repeated pause of the same accepted occurrence, and readiness recognizes it
/// as one.
pub(super) fn handle_opponent_may_choice(
    state: &mut GameState,
    waiting_for: WaitingFor,
    accept: bool,
    events: &mut Vec<GameEvent>,
) -> Result<ActionResult, EngineError> {
    let events_before = events.len();
    // CR 117.3c + CR 605.4a + CR 608.2g: capture the announcement's priority
    // recipient before the inner body mutates any carrier. The readiness flag
    // only classifies the resumed root.
    let announcement_recipient = super::casting::priority_announcement_in_flight_recipient(state);
    // CR 603.3b + CR 608.2g: the terminal marker's `final_cast` names the Ripple
    // hit the paused external `pending_cast` is paying for. Capture both before
    // the inner body clears the cast carrier, so the arm below can prove the
    // resumed cast is the one the terminal batch is still awaiting.
    let final_cast = state
        .pending_resolution_completion
        .as_ref()
        .and_then(|completion| completion.final_cast);
    let resolution_cast = final_cast.filter(|id| {
        state
            .pending_cast
            .as_deref()
            .is_some_and(|pending| pending.object_id == *id)
    });
    let resolving_parent = state.resolving_stack_entry.as_ref().map(|entry| entry.id);
    let produced = super::triggers::with_accepted_triggered_mana_action_scope(state, |state| {
        handle_opponent_may_choice_inner(state, waiting_for, accept, events)
    })?;
    if let super::triggers::TriggeredManaReadiness::Resumed {
        wait,
        settled_direct_priority_root,
    } = super::triggers::finish_accepted_triggered_mana_action(state, events, events_before)?
    {
        // CR 117.5 + CR 605.4a: this reducer arm returns its `ActionResult`
        // directly, so the ordinary epilogue never runs. A resumed direct
        // `Priority` root with no live owner therefore has to converge here or
        // its own frame's settled batch would sit undrained until some later
        // action — that is exactly the gap the settled wrapper closes. Every
        // other owner keeps its queue and returns the frame's wait unchanged.
        let wait = *wait;
        // CR 117.3c: a wait produced for the player whose announcement was in
        // flight settles that announcement: SBAs, then its triggers, then that
        // player's priority. Any other root keeps its existing convergence.
        let announcement_owed = match &wait {
            WaitingFor::Priority { player } if announcement_recipient == Some(*player) => {
                Some(*player)
            }
            _ => None,
        };
        let wait = if let Some(owed) = announcement_owed {
            engine_priority::run_post_action_pipeline_after_announcement(
                state,
                events,
                events_before,
                &wait,
                false,
                false,
                owed,
            )?
        } else if settled_direct_priority_root {
            engine_priority::run_post_action_pipeline_from_settled_priority(
                state,
                events,
                events_before,
                &wait,
            )?
        } else if let (Some(cast), Some(completed_resolution)) = (resolution_cast, resolving_parent)
        {
            // CR 603.3b + CR 608.2g: a resolution-owned cast whose payment
            // resumed on the old path is still the terminal Ripple batch's
            // final cast. This arm replaces the base debug assertion for
            // resolution casts: the marker above is the recognized owner.
            if matches!(wait, WaitingFor::Priority { .. }) {
                engine_priority::run_post_action_pipeline_after_resumed_resolution_cast(
                    state,
                    events,
                    events_before,
                    &wait,
                    cast,
                    completed_resolution,
                )?
            } else {
                wait
            }
        } else {
            // An announcement was in flight at entry, yet the completion
            // produced a `Priority` naming someone else. That is the anchor
            // defect the settlement wrapper exists to catch; "no announcement
            // in flight" is the only expected way here.
            debug_assert!(
                announcement_recipient.is_none() || !matches!(&wait, WaitingFor::Priority { .. }),
                "an announcement in flight ({announcement_recipient:?}) produced a Priority naming another player: {wait:?}",
            );
            wait
        };
        state.set_waiting_for(wait.clone());
        return Ok(action_result(events, wait));
    }
    Ok(action_result(events, produced))
}

/// The unmodified baseline body, returning its wait rather than an
/// `ActionResult`: `action_result` takes the event vector, and the wrapper above
/// must still read this action's own emitted range afterwards. Every early
/// return is preserved exactly.
fn handle_opponent_may_choice_inner(
    state: &mut GameState,
    waiting_for: WaitingFor,
    accept: bool,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let events_before = events.len();
    let WaitingFor::OpponentMayChoice {
        player: promptee,
        remaining,
        decision_subject_id,
        source_id,
        source_display_name,
        description,
    } = waiting_for
    else {
        return Err(EngineError::InvalidAction(
            "Not waiting for opponent-may choice".to_string(),
        ));
    };

    state.cost_payment_failed_flag = false;

    if accept {
        if let Some(frame) = state.active_optional_effect_frame().cloned() {
            // CR 608.2d + CR 104.3a + CR 800.4a: a seat judged able when offered can
            // lose its options before it answers (another player left the game and
            // took their objects with them), so the accepting seat is judged again,
            // by the same authority. The next seat is offered, or every seat has
            // declined.
            if effects::offered_seat_cannot_accept(state, &frame.ability, promptee) {
                return advance_opponent_may_offer(
                    state,
                    &remaining,
                    OpponentMayPrompt {
                        decision_subject_id,
                        source_id,
                        source_display_name,
                        description,
                    },
                    events,
                    events_before,
                );
            }

            let mut ability = frame.ability.clone();
            // CR 608.2c: "their" in an accepted any-player instruction binds
            // to the player who accepted across the complete local chain.
            // `controller` remains the controller of the resolving ability.
            effects::bind_accepting_seat(&mut ability, promptee);
            effects::lower_accepted_optional_effect(&mut ability);
            ability.optional_for = None;

            if let Some(effects::SeatSelectionPool { legal, required }) =
                effects::opponent_may_selection_pool(state, &ability, promptee)
            {
                // The acceptance-time judgment above includes the empty-pool case.
                debug_assert!(
                    !legal.is_empty(),
                    "an accepted any-player selection has a legal pool"
                );
                state
                    .take_active_optional_effect_frame()
                    .map_err(|error| EngineError::InvalidAction(error.to_string()))?
                    .expect("cloned optional-effect frame remains active until target selection");
                ability.context.optional_effect_performed = true;
                crate::game::effects::edit_player_actions_this_way(state, |set| {
                    set.insert((promptee, PlayerActionKind::AcceptedOptionalEffect))
                });
                if let Some(mut sub) = ability.sub_ability.take() {
                    // CR 608.2c + CR 608.2d: the "If a player does, …"
                    // consequence runs because the player accepted. Carry the
                    // accepted ability's context (with
                    // `optional_effect_performed = true`) onto the stashed
                    // continuation so its `OptionalEffectPerformed` gate
                    // evaluates true when the continuation drains after the
                    // sacrifice/tap target is chosen — otherwise the
                    // consequence (e.g. "put this creature on top of its
                    // owner's library") is silently skipped.
                    // `handle_multi_target_selection` retracts the mark if
                    // the chosen instruction then does nothing.
                    sub.context = ability.context.clone();
                    sub.context.optional_effect_performed = true;
                    // CR 614.6 + CR 615.5 + CR 608.2c: the parked rest belongs to the
                    // replacement action the offer was made in, so it captures that action.
                    let pending = {
                        let _action = crate::game::quantity::resume_replacement_action(
                            frame.replacement_action,
                        );
                        PendingContinuation::new(sub, state)
                    };
                    state.park_ability_continuation(pending);
                }
                state.set_waiting_for(WaitingFor::MultiTargetSelection {
                    player: promptee,
                    legal_targets: legal,
                    min_targets: required,
                    max_targets: required,
                    pending_ability: ability,
                });
                return Ok(state.waiting_for.clone());
            }

            state
                .take_active_optional_effect_frame()
                .map_err(|error| EngineError::InvalidAction(error.to_string()))?
                .expect("cloned optional-effect frame remains active until final decision");
            ability.context.optional_effect_performed = true;
            crate::game::effects::edit_player_actions_this_way(state, |set| {
                set.insert((promptee, PlayerActionKind::AcceptedOptionalEffect))
            });
            if matches!(ability.effect, Effect::DealDamage { .. }) {
                ability.set_unpinned_targets(vec![TargetRef::Player(promptee)]);
            }
            set_active_priority(state);
            // CR 614.6 + CR 615.5 + CR 608.2c: the accepted action resolves inside the
            // replacement action the offer was made in. The guard covers only this resolution
            // and drops before the re-offer and `resume_pending_continuation_if_priority`.
            let resolved = {
                let _action =
                    crate::game::quantity::resume_replacement_action(frame.replacement_action);
                effects::resolve_ability_chain(state, &ability, events, 1)
            };
            resolved.map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;

            // CR 118.12 + CR 101.4: an acceptance answers one responder, not
            // the poll. Dash Hopes' ruling is explicit: "As soon as any
            // player performs the action, the spell is countered, but the
            // remaining players still get the option." Re-park the frame for
            // the next responder instead of letting the first acceptance end
            // the poll.
            //
            // The re-offered frame carries the ORIGINAL ability (this
            // promptee's bindings — scoped player, payer, rebound anaphor —
            // are theirs alone and must not leak to the next responder),
            // with `optional_effect_performed` set so a later all-decline
            // does not fire the "if no one does" rider for an action that
            // was performed.
            //
            // Only when a later responder still HAS the option (CR 608.2d)
            // — `acceptance_leaves_the_option_open` is the authority, and
            // the Sin Prodder case is why the re-offer is not unconditional.
            //
            // The accepted action may or may not have resolved to completion.
            // CR 101.4 owes the next responder an offer either way, so the
            // only question is whether this poll may own the prompt right
            // now: exactly one frame may (`MultipleDirectChoiceOwners`), and
            // an action that suspended on a prompt of its own — a CR 616.1
            // replacement-ordering choice, say — holds it.
            //
            // Settled priority: install the offer as the live prompt.
            // Otherwise: park the cursor beneath that live prompt, where it
            // owns nothing and arms once the frames above it are gone. Same
            // two roles a `Parked`/`Armed` Cipher offer and a past-cursor-0
            // `DieRoll` carry, and the reason `parked_poll` moves the gate to
            // `AfterChild`.
            if acceptance_leaves_the_option_open(&ability.effect) {
                let mut reoffered = frame.ability.clone();
                reoffered.context.optional_effect_performed = true;
                // CR 614.6 + CR 615.5 + CR 608.2c: the next responder's offer belongs to the
                // same resolution as this one, so it copies this frame's context, the
                // replacement action it was made in included, rather than capturing the
                // context now (this action's guard has already dropped).
                let mut offer = OptionalEffectFrame {
                    completed_look: Default::default(),
                    parked_poll: None,
                    ability: reoffered,
                    ..frame.clone()
                };
                // CR 608.2d: each seat is judged when its own offer is made, and
                // the two branches below make that offer at different times, so
                // they judge at different times.
                if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                    // Settled: this offer goes live NOW, so it is judged now —
                    // through the same authority as the fan-out and the decline
                    // path, so a re-offer can no more name a seat that has left
                    // the game or cannot take the option than they can.
                    if let Some((next, rest)) =
                        effects::next_offerable_seat(state, &frame.ability, &remaining)
                    {
                        state
                            .install_direct_choice_frame(
                                crate::types::resolution::ResolutionFrame::OptionalEffect(offer),
                                WaitingFor::OpponentMayChoice {
                                    player: next,
                                    decision_subject_id,
                                    source_id,
                                    source_display_name,
                                    description,
                                    remaining: rest,
                                },
                            )
                            .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
                    }
                } else if let Some((&next, rest)) = remaining.split_first() {
                    // Suspended: the offer is not made until the cursor arms,
                    // which is after the accepted action finishes. Judging the
                    // seats HERE would be judging them too early — the accepted
                    // action can still change who may accept, in both directions
                    // — so the cursor is parked unjudged and
                    // `arm_parked_opponent_may_poll` judges it at the moment the
                    // offer is actually made.
                    offer.parked_poll = Some(Box::new(ParkedOpponentMayPoll {
                        next,
                        remaining: rest.to_vec(),
                        decision_subject_id,
                        source_id,
                        source_display_name,
                        description,
                    }));
                    state
                        .park_opponent_may_poll_beneath_live_prompt(offer)
                        .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
                }
            }
        }
    } else {
        return advance_opponent_may_offer(
            state,
            &remaining,
            OpponentMayPrompt {
                decision_subject_id,
                source_id,
                source_display_name,
                description,
            },
            events,
            events_before,
        );
    }

    resume_pending_continuation_if_priority(state, events)?;
    super::triggers::collect_and_drain_observer_triggers_if_settled(state, events, events_before);
    Ok(state.waiting_for.clone())
}

/// The prompt fields carried from one opponent-may offer to the next. Grouped
/// so the re-offer forwards the captured source name instead of re-deriving it
/// from a source that may have changed since the trigger fired.
struct OpponentMayPrompt {
    decision_subject_id: Option<ObjectId>,
    source_id: ObjectId,
    source_display_name: crate::types::display_only::DisplayOnly<Option<String>>,
    description: Option<String>,
}

/// CR 608.2d + CR 101.4: the handler's single advance past the seat that just
/// declined or could not accept. The next seat in `remaining` that can be offered
/// is asked (`effects::next_offerable_seat`, which judges each seat at its own
/// turn); with none left, every seat has declined and the all-declined completion
/// runs.
fn advance_opponent_may_offer(
    state: &mut GameState,
    remaining: &[PlayerId],
    prompt: OpponentMayPrompt,
    events: &mut Vec<GameEvent>,
    events_before: usize,
) -> Result<WaitingFor, EngineError> {
    let next = match state.active_optional_effect_frame() {
        Some(frame) => effects::next_offerable_seat(state, &frame.ability, remaining),
        // No producer leaves an `OpponentMayChoice` without its frame; with no
        // ability to judge, the next queued seat is offered unjudged.
        None => remaining
            .split_first()
            .map(|(&next, rest)| (next, rest.to_vec())),
    };
    if let Some((next, rest)) = next {
        state.set_waiting_for(WaitingFor::OpponentMayChoice {
            player: next,
            decision_subject_id: prompt.decision_subject_id,
            source_id: prompt.source_id,
            source_display_name: prompt.source_display_name,
            description: prompt.description,
            remaining: rest,
        });
        return Ok(state.waiting_for.clone());
    }

    set_active_priority(state);
    if let Some(frame) = state
        .take_active_optional_effect_frame()
        .map_err(|error| EngineError::InvalidAction(error.to_string()))?
    {
        // CR 614.6 + CR 615.5 + CR 608.2c: the all-declined completion resolves inside the
        // replacement action the offer was made in. The guard drops at the end of this block,
        // before `resume_pending_continuation_if_priority`.
        let _action = crate::game::quantity::resume_replacement_action(frame.replacement_action);
        resolve_all_declined_opponent_may(state, &frame.ability, events)?;
    }
    resume_pending_continuation_if_priority(state, events)?;
    super::triggers::collect_and_drain_observer_triggers_if_settled(state, events, events_before);
    Ok(state.waiting_for.clone())
}

/// CR 101.4: Arms a parked any-player poll cursor — the offer for the responder
/// after an acceptance whose action suspended on a prompt of its own.
///
/// Called from `resume_resolution_frames`, i.e. only once the frames above the
/// cursor are gone and priority has settled, which is what puts the next offer
/// after the accepted action's own child prompt rather than racing it. Clearing
/// `parked_poll` moves the frame's gate back to `DirectChoice`, so the frame and
/// the prompt it is permitted to consume become consistent in the same step —
/// the invariant `install_direct_choice_frame` enforces when it installs a fresh
/// owner, held here by mutating a frame that is already the top one, exactly as
/// `cipher::arm_parked_encode_offer` does.
///
/// CR 102.1 + CR 800.4f + CR 608.2d: the parked seats are judged here, not at
/// park time, because the accepted action resolves in between and can remove a
/// responder from the game or take their option away. With no seat left to ask,
/// the poll closes instead of arming.
pub(crate) fn arm_parked_opponent_may_poll(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    let Some((poll, ability, replacement_action)) =
        state.active_optional_effect_frame().and_then(|frame| {
            frame.parked_poll.as_deref().cloned().map(|poll| {
                (
                    poll,
                    frame.ability.as_ref().clone(),
                    frame.replacement_action,
                )
            })
        })
    else {
        return Ok(());
    };

    // CR 102.1 + CR 800.4f + CR 608.2d: the cursor was parked before the
    // accepted action resolved, and that action can change who may still be
    // asked — a responder can leave the game while it resolves (CR 104.3a +
    // CR 800.4a, taking their objects with them), and "If an object requires a
    // player who has left the game to pay a cost or choose whether to pay a
    // cost, that cost is not paid." A seat can also simply stop being able to
    // take the option (CR 608.2d). So the parked seats are judged HERE, when
    // the offer is actually made, through the same authority the fan-out and
    // the decline path use (`effects::next_offerable_seat`) rather than
    // trusting the seat recorded at park time.
    //
    // `poll.next` is the seat that was next when the cursor parked, so it goes
    // back at the head of the queue to be judged like any other.
    let mut seats = Vec::with_capacity(poll.remaining.len() + 1);
    seats.push(poll.next);
    seats.extend_from_slice(&poll.remaining);

    let Some((next, rest)) = effects::next_offerable_seat(state, &ability, &seats) else {
        // CR 101.4 + CR 800.4f: no seat is left to ask, so the poll is over and
        // its frame closes. A parked poll exists only because an earlier
        // responder accepted, so the "if no one does" rider is already spent —
        // the completion below is a no-op for that reason, not by omission, and
        // it stays routed through the one authority so a future producer that
        // parks an unperformed poll still fires the rider.
        debug_assert!(
            ability.context.optional_effect_performed,
            "a parked poll is only created after a responder accepted"
        );
        state
            .take_active_optional_effect_frame()
            .map_err(|error| EngineError::InvalidAction(error.to_string()))?
            .expect("a parked poll's frame stays active until it is armed or closed");
        set_active_priority(state);
        // CR 614.6 + CR 615.5 + CR 608.2c: like every resolution of this frame's ability, the
        // completion resolves inside the replacement action the poll was offered in.
        let _action = crate::game::quantity::resume_replacement_action(replacement_action);
        return resolve_all_declined_opponent_may(state, &ability, events);
    };

    if let Some(frame) = state.active_optional_effect_frame_mut() {
        frame.parked_poll = None;
    }
    state.set_waiting_for(WaitingFor::OpponentMayChoice {
        player: next,
        decision_subject_id: poll.decision_subject_id,
        source_id: poll.source_id,
        source_display_name: poll.source_display_name,
        description: poll.description,
        remaining: rest,
    });
    Ok(())
}

/// CR 101.4 + CR 608.2d: whether an acceptance leaves the offer standing for the
/// responders after it, which is what decides if the poll outlives the first
/// acceptance.
///
/// CR 101.4 polls every eligible player and nothing in it stops the poll when one
/// player chooses, so continuation is never a per-card policy. What ends a later
/// responder's option is CR 608.2d — "The player can't choose an option that's
/// illegal or impossible." So the only question is whether the accepted action is
/// still available to the next responder:
///
/// - **Self-funded actions stay available.** Each responder pays or suffers out of
///   their own resources, so an earlier acceptance consumes nothing of theirs.
///   Dash Hopes and Temporal Extortion both carry the printed ruling "As soon as
///   any player performs the action, the spell is countered, but the remaining
///   players still get the option." Browbeat and Book Burning ("any player may
///   have ~ deal N damage to them") are the same shape; they have no rulings of
///   their own, so they are classified from the mechanism, not from a quotation.
/// - **One-shot actions on a single object do not.** Sin Prodder's "any opponent
///   may have YOU put that card into your graveyard" moves one specific card
///   once. After the first acceptance the option is impossible, which is exactly
///   why its printed ruling says "Once a player does so ... Sin Prodder's trigger
///   has no further action."
///
/// The distinction is already carried by the AST at the one site that needs it:
/// the accept branch binds the action's subject to the responder for precisely
/// the self-funded shapes (`PayCost`'s payer, `DealDamage`'s target) and leaves
/// every other effect aimed wherever the card aimed it. Reading that rather than
/// storing a policy field keeps one predicate covering the whole class.
///
/// Fail-closed: an effect shape not listed here stops the poll, which is the
/// behaviour every path had before the poll was made to continue at all. A new
/// self-funded shape must opt in here, and the Sin Prodder row is the control
/// that proves the predicate is actually consulted.
fn acceptance_leaves_the_option_open(effect: &Effect) -> bool {
    matches!(effect, Effect::PayCost { .. } | Effect::DealDamage { .. })
}

fn resolve_all_declined_opponent_may(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    // CR 118.12 + the Dash Hopes ruling ("As soon as any player performs the
    // action, the spell is countered, but the remaining players still get the
    // option"): because such a poll continues past the first acceptance, a LATER
    // decline reaches this path even though the action WAS performed, and the
    // "if no one does" rider must not fire then — Browbeat's one seat took the 5
    // damage, so nobody draws three cards.
    //
    // The performed bit CANNOT carry that fact on its own, and the qualifier is
    // the correction to round 3 rather than a narrowing for convenience: an
    // acceptance sets the bit RECURSIVELY down the chain
    // (`set_optional_effect_performed_recursive`), so a nested poll inherits it
    // from an ENCLOSING optional that was accepted and never spent anything of
    // its own. `effects::declined_by_every_seat_branch` resets the bit for this
    // exact reason ("not an acceptance inherited from an enclosing optional"),
    // so reading it here unqualified closed the rider of every nested poll under
    // an accepted outer optional.
    //
    // Why the qualifier is EXACT for a poll that ends at its first acceptance:
    // such a poll never re-offers, so no decline can reach this function after
    // one of its OWN seats accepted, and a set bit is therefore necessarily
    // inherited. Only a poll that continues past an acceptance can have spent
    // its own rider, so only those polls may read the bit as their own.
    //
    // Residual, disclosed rather than hidden: for a CONTINUING poll nested under
    // an accepted enclosing optional, the inherited bit is still
    // indistinguishable from its own acceptance. Closing that needs the fact
    // stored per-poll on `OptionalEffectFrame` instead of in the chain context.
    if acceptance_leaves_the_option_open(&ability.effect)
        && ability.context.optional_effect_performed
    {
        return Ok(());
    }
    if let Some(branch) = effects::declined_by_every_seat_branch(ability) {
        effects::resolve_ability_chain(state, &branch, events, 1)
            .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
    }
    Ok(())
}

/// CR 702.104a: Resolve the chosen opponent's pay/decline decision for a Tribute
/// creature. On accept, add N +1/+1 counters to the source and persist
/// `TributeOutcome::Paid`. On decline, persist `TributeOutcome::Declined`. Either
/// way, the companion "if tribute wasn't paid" trigger (CR 702.104b) can read the
/// recorded outcome.
pub(super) fn handle_tribute_choice(
    state: &mut GameState,
    waiting_for: WaitingFor,
    accept: bool,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let WaitingFor::TributeChoice {
        player,
        source_id,
        count,
        ..
    } = waiting_for
    else {
        return Err(EngineError::InvalidAction(
            "Not waiting for tribute choice".to_string(),
        ));
    };

    let events_before = events.len();
    if accept && !effects::tribute::apply_paid(state, player, source_id, count, events) {
        return Ok(state.waiting_for.clone());
    } else if !accept {
        effects::tribute::apply_declined(state, source_id);
    }

    // Return priority to the active player so the ETB triggered ability can see
    // the persisted TributeOutcome when its intervening-if condition is checked.
    set_active_priority(state);
    resume_pending_continuation_if_priority(state, events)?;
    // CR 603.2 + CR 603.6a + CR 702.104a: the tribute is decided as the creature
    // enters, so this answer puts it onto the battlefield (and may go on to a
    // co-entrant's prompt) without reaching `run_post_action_pipeline`. Its
    // battlefield entries go to the entry gate here; its other events are left
    // as before.
    super::triggers::collect_and_drain_entry_observer_triggers_if_settled(
        state,
        events,
        events_before,
    );
    Ok(state.waiting_for.clone())
}

/// CR 118.12a: Resolve the player's choice between sub-costs of a disjunctive
/// unless-cost. `UnlessCostBranch::Pay { index }` re-enters
/// `handle_unless_payment` with the chosen single cost as `pay: true`;
/// `UnlessCostBranch::Decline` declines all branches (effect happens),
/// mirroring `PayUnlessCost { pay: false }`.
pub(super) fn handle_unless_payment_choose_cost(
    state: &mut GameState,
    waiting_for: WaitingFor,
    choice: crate::types::actions::UnlessCostBranch,
    events: &mut Vec<GameEvent>,
) -> Result<ActionResult, EngineError> {
    use crate::types::actions::UnlessCostBranch;
    let WaitingFor::UnlessPaymentChooseCost {
        player,
        costs,
        pending_effect,
        trigger_event,
        effect_description,
        mut remaining_choices,
        mut chosen,
        affected_object,
    } = waiting_for
    else {
        return Err(EngineError::InvalidAction(
            "Not waiting for unless-payment cost branch".to_string(),
        ));
    };

    match choice {
        UnlessCostBranch::Pay { index } => {
            let picked = costs.get(index).cloned().ok_or_else(|| {
                EngineError::InvalidAction(format!(
                    "ChooseUnlessCostBranch index {index} out of range \
                     (have {} sub-costs)",
                    costs.len()
                ))
            })?;
            // CR 614.17b: "If an event can't happen, a player can't choose to pay a cost
            // that includes that event." The prohibition attaches to CHOOSING, so an
            // impossible branch is refused at the pick, before it is accumulated — not at
            // the collapse that follows the last pick. The difference is not cosmetic: for
            // a `Composite{[OneOf; N]}` cumulative-upkeep expansion (CR 702.24a) this arm
            // surfaces the NEXT prompt and returns `Ok`, so a refusal deferred to
            // `handle_unless_payment` would accept the prohibited pick, record it in
            // `chosen`, and leave the player unable to take the legal branch of a prompt
            // they have already answered. CR 702.24a: "either the entire set of costs is
            // paid, or none of them is paid. Partial payments aren't allowed."
            if crate::game::costs::resolution_cost_includes_impossible_event(
                state,
                player,
                &picked,
                pending_effect.as_ref(),
            ) {
                return Err(EngineError::InvalidAction(
                    "CR 614.17b: a player can't choose to pay a cost that includes an event that can't happen"
                        .to_string(),
                ));
            }
            if crate::game::un_actions::cost_requires_unavailable_speech(state, player, &picked) {
                return Err(EngineError::InvalidAction(
                    "Player has not opted in to Un-card spoken actions".to_string(),
                ));
            }
            // strict-failure: Un-card (no CR entry) + CR 702.24a: a TIMED spoken
            // branch is paid only through its own timed prompt, one host-stamped
            // saying at a time. It cannot ride inside a `Composite` collapse with
            // other picks (the whole set is paid at once, CR 702.24a), so it is
            // refused at the pick when this prompt is one of several or follows
            // an earlier pick, rather than accepted and then silently unpaid.
            if crate::game::un_actions::is_timed_saying(&picked)
                && (!chosen.is_empty() || !remaining_choices.is_empty())
            {
                return Err(EngineError::InvalidAction(
                    "A timed spoken payment cannot be combined with other unless-costs".to_string(),
                ));
            }
            // strict-failure: CR 118.12a disjunctive unless-costs with a counter branch are
            // refused at the pick, not removed from the offered `costs` list;
            // `legal_actions` already excludes the refused index.
            // CR 702.24a + CR 118.12: If more disjunctive prompts remain
            // (cumulative-upkeep `OneOf × N` expansion), accumulate this pick
            // and surface the next prompt without paying anything yet.
            // "Each choice is made separately for each age counter, then
            // either the entire set of costs is paid, or none of them is
            // paid."
            chosen.push(picked);
            if !remaining_choices.is_empty() {
                let next_costs = remaining_choices.remove(0);
                state.set_waiting_for(WaitingFor::UnlessPaymentChooseCost {
                    player,
                    costs: next_costs,
                    pending_effect,
                    trigger_event,
                    effect_description,
                    remaining_choices,
                    chosen,
                    affected_object,
                });
                return Ok(action_result(events, state.waiting_for.clone()));
            }
            // All choices made — collapse into a single cost and re-enter
            // the standard single-cost path with `pay: true`. The
            // pending_effect already has `unless_pay = None` (cleared by
            // `surface_unless_payment`).
            let final_cost = if chosen.len() == 1 {
                chosen.into_iter().next().unwrap()
            } else {
                AbilityCost::Composite { costs: chosen }
            };
            // Un-card (no CR entry): a TIMED spoken branch cannot be paid with
            // a boolean answer (`handle_unless_payment` treats that as unpaid),
            // so it surfaces its own timed prompt — the same one a top-level
            // quick phrase gets — and is paid by host-stamped sayings.
            let timed = crate::game::un_actions::is_timed_saying(&final_cost);
            if timed {
                crate::game::un_actions::arm_say_payment(state, &final_cost);
            }
            let next = WaitingFor::UnlessPayment {
                player,
                cost: final_cost,
                pending_effect,
                trigger_event,
                effect_description,
                // Disjunctive (`OneOf`) unless-costs are single-payer — the
                // "any player" poll never co-occurs with a sub-cost choice.
                remaining: Vec::new(),
                affected_object,
                repeat: None,
            };
            if timed {
                state.set_waiting_for(next);
                return Ok(action_result(events, state.waiting_for.clone()));
            }
            handle_unless_payment(state, next, true, events)
        }
        UnlessCostBranch::Decline => {
            // CR 118.12 + CR 702.24a: Declining any prompt in the sequence
            // declines the whole disjunctive unless-cost — falls through to
            // the effect happening, equivalent to `PayUnlessCost { pay:
            // false }` on the single-cost path. Re-enter
            // `handle_unless_payment` with `pay: false` and any
            // representative cost (the cost is unused on the decline path:
            // `handle_unless_payment` routes straight to
            // `resolve_ability_chain` on the `!pay || payment_failed`
            // branch, never reading `cost`). Use the first sub-cost as a
            // stand-in so the WaitingFor shape is valid even though the
            // cost itself is not consulted.
            let stand_in_cost = costs.into_iter().next().unwrap_or(AbilityCost::Mana {
                cost: ManaCost::zero(),
            });
            let next = WaitingFor::UnlessPayment {
                player,
                cost: stand_in_cost,
                pending_effect,
                trigger_event,
                effect_description,
                remaining: Vec::new(),
                affected_object,
                repeat: None,
            };
            handle_unless_payment(state, next, false, events)
        }
    }
}

fn pay_top_library_exile_cost(
    state: &mut GameState,
    player: PlayerId,
    count: u32,
    source_id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<bool, EngineError> {
    let library_len = state
        .players
        .iter()
        .find(|p| p.id == player)
        .map(|p| state.library_of(p.id).len())
        .ok_or_else(|| EngineError::InvalidAction("Player not found".to_string()))?;
    if library_len < count as usize {
        return Ok(false);
    }

    let top_cards = state
        .players
        .iter()
        .find(|p| p.id == player)
        .map(|p| {
            state
                .library_of(p.id)
                .iter()
                .copied()
                .take(count as usize)
                .collect::<Vec<_>>()
        })
        .ok_or_else(|| EngineError::InvalidAction("Player not found".to_string()))?;
    // Phase B (PLAN §6.2): stash the FULL post-replacement `ProposedEvent`s,
    // not degraded `(object_id, to)` pairs. The pairs discarded the event's
    // `applied: HashSet<ReplacementId>` (CR 616.1: the set of replacements
    // already applied this pass) plus every other field the delivery tail
    // reads; delivering through the raw mover then bypassed the tail entirely.
    // Each event already cleared the replacement consult above, so it is sealed
    // through the third mint path (`approve_post_replacement`) — a consult-
    // skipping approved delivery. Re-proposing through `move_object` would
    // double-apply the Moved definitions already applied here.
    let mut approved_changes = Vec::with_capacity(top_cards.len());

    for card_id in top_cards {
        let proposed =
            ProposedEvent::zone_change(card_id, Zone::Library, Zone::Exile, Some(source_id));
        match replacement::replace_event(state, proposed, events) {
            ReplacementResult::Execute(event @ ProposedEvent::ZoneChange { .. }) => {
                approved_changes.push(event);
            }
            ReplacementResult::Execute(_) | ReplacementResult::Prevented => {
                return Ok(false);
            }
            ReplacementResult::NeedsChoice(_) => {
                state.pending_replacement = None;
                return Ok(false);
            }
        }
    }

    for event in approved_changes {
        // Attribute the move to the cost source (the event's `cause`),
        // preserving the value the proposal carried (the proposal was built
        // with `Some(source_id)`).
        let source_id = match &event {
            ProposedEvent::ZoneChange { cause, .. } => *cause,
            _ => unreachable!("collected only ZoneChange events"),
        };
        let Ok(approved) =
            crate::game::zone_pipeline::ApprovedZoneChange::approve_post_replacement(event)
        else {
            unreachable!("collected only ZoneChange events");
        };
        match crate::game::zone_pipeline::deliver(
            state,
            approved,
            crate::game::zone_pipeline::DeliveryCtx {
                source_id,
                exile_links: crate::game::zone_pipeline::ExileLinkSpec::default(),
                drain: crate::types::game_state::PostReplacementDrainOwner::DeliveryTail,
            },
            events,
        ) {
            crate::game::zone_pipeline::ZoneDeliveryResult::Done => {}
            // The Library → Exile destination cannot surface a CR 614.1c
            // counter-replacement pause (no battlefield entry); the arm is
            // present for exhaustiveness. A redirect to the battlefield that
            // paused would have no continuation home in this synchronous cost
            // path, so fail the payment loudly — continuing would silently
            // drop the parked tail and corrupt the cost state in release
            // builds where a debug_assert is a no-op.
            crate::game::zone_pipeline::ZoneDeliveryResult::NeedsChoice(_) => {
                return Err(EngineError::InvalidAction(
                    "top-library exile cost delivery surfaced a replacement pause; \
                     no continuation exists in this cost path"
                        .to_string(),
                ));
            }
        }
    }

    Ok(true)
}

/// CR 101.4 + CR 118.12a + CR 111.2: Begin the one-poll-per-player form of a
/// scoped "create a token unless they sacrifice a creature" instruction. The
/// normal player-scope driver cannot own this grammar: it would create one
/// token per decline, whereas the printed instruction creates one batch after
/// every player has made their choice.
pub(crate) fn begin_player_scope_token_unless_sacrifice(
    state: &mut GameState,
    ability: &ResolvedAbility,
    players: Vec<PlayerId>,
) -> bool {
    let Some(modifier) = ability.unless_pay.as_ref() else {
        return false;
    };
    let Some(costs::SingleChoicePayment::SacrificeOne { .. }) =
        costs::single_choice_payment(&modifier.cost)
    else {
        return false;
    };
    // The scoped resolver owns the actual payer. Oracle lowering can preserve
    // an anaphoric "they" as `Player` before the outer player scope is applied.
    if !matches!(
        (&modifier.payer, &ability.effect),
        (
            TargetFilter::ScopedPlayer | TargetFilter::Player,
            Effect::Token {
                count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                ..
            }
        )
    ) {
        return false;
    }
    let Some((current_player, remaining_players)) = players.split_first() else {
        return false;
    };

    let mut pending_effect = ability.clone();
    pending_effect.player_scope = None;
    pending_effect.unless_pay = None;
    if let Effect::Token { owner, .. } = &mut pending_effect.effect {
        *owner = TargetFilter::OriginalController;
    }
    state.pending_player_scope_unless_payment = Some(Box::new(PendingPlayerScopeUnlessPayment {
        pending_effect: Box::new(pending_effect.into()),
        remaining_players: remaining_players.to_vec(),
        declining_players: Vec::new(),
        current_player: *current_player,
        cost: modifier.cost.clone(),
        payments: Vec::new(),
    }));
    set_player_scope_unless_payment_waiting_for(state);
    true
}

fn set_player_scope_unless_payment_waiting_for(state: &mut GameState) {
    let pending = state
        .pending_player_scope_unless_payment
        .as_ref()
        .expect("player-scope unless prompt requires aggregate state");
    state.set_waiting_for(WaitingFor::UnlessPayment {
        player: pending.current_player,
        cost: pending.cost.clone(),
        pending_effect: Box::new(pending.pending_effect.ability.clone().into()),
        trigger_event: None,
        effect_description: None,
        remaining: Vec::new(),
        affected_object: None,
        repeat: None,
    });
}

fn advance_player_scope_token_unless_payment(
    state: &mut GameState,
    player: PlayerId,
    paid: bool,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let Some(mut pending) = state.pending_player_scope_unless_payment.take() else {
        unreachable!("player-scope unless settlement requires aggregate state")
    };
    if !paid {
        pending.declining_players.push(player);
    }
    pending.remaining_players.retain(|player| {
        state
            .players
            .get(player.0 as usize)
            .is_some_and(|candidate| !candidate.is_eliminated)
    });
    if let Some((next, rest)) = pending.remaining_players.split_first() {
        pending.current_player = *next;
        pending.remaining_players = rest.to_vec();
        state.pending_player_scope_unless_payment = Some(pending);
        set_player_scope_unless_payment_waiting_for(state);
        return Ok(state.waiting_for.clone());
    }

    settle_player_scope_token_unless_payment(state, pending, events)
}

/// CR 101.4 + CR 118.12a: Close the aggregate only after every still-in-game
/// payer has answered or been removed. This is shared by ordinary payment
/// completion and player elimination, so neither path can strand a stale
/// per-player `UnlessPayment` after the token batch is owed.
fn settle_player_scope_token_unless_payment(
    state: &mut GameState,
    pending: Box<PendingPlayerScopeUnlessPayment>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let PendingPlayerScopeUnlessPayment {
        pending_effect,
        declining_players,
        payments,
        ..
    } = *pending;
    let (source_id, controller) = (pending_effect.source_id, pending_effect.controller);
    let mut pending_effect = pending_effect;
    let report = pending_effect.terminal_report.take();
    let tokens = (!declining_players.is_empty()).then(|| {
        let mut effect = Box::new(pending_effect.ability);
        if let Effect::Token { count, .. } = &mut effect.effect {
            *count = crate::types::ability::QuantityExpr::Fixed {
                value: declining_players.len() as i32,
            };
        }
        effect
    });
    let sacrifices = payments
        .into_iter()
        .map(|payment| (payment.player, payment.objects))
        .collect();
    // CR 101.4: once every seat has answered, the chosen creatures are
    // sacrificed and the tokens created together (Acererak the Archlich's
    // ruling), through the shared scoped-unless settlement. It clears the
    // per-payer prompt first, so no prior chooser stays serialized after the
    // tokens or a replacement resume.
    crate::game::scoped_unless_poll::settle_token_unless_sacrifice(
        state, source_id, controller, sacrifices, tokens, report, events,
    )
}

/// Whether `player`'s live sacrifice selection about `source_id` is the
/// aggregate token poll's payment.
fn token_unless_poll_owns_prompt(state: &GameState, player: PlayerId, source_id: ObjectId) -> bool {
    state
        .pending_player_scope_unless_payment
        .as_deref()
        .is_some_and(|pending| {
            pending.current_player == player && pending.pending_effect.source_id == source_id
        })
}

/// CR 101.4 + CR 118.12a: the paying seat's chosen creature is recorded, not
/// sacrificed; the next seat is asked, or the poll settles.
fn record_token_unless_sacrifice(
    state: &mut GameState,
    player: PlayerId,
    chosen: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let objects = crate::game::scoped_unless_poll::pin(state, chosen);
    if let Some(pending) = state.pending_player_scope_unless_payment.as_deref_mut() {
        pending
            .payments
            .push(crate::types::game_state::PlayerScopeUnlessSelection {
                player,
                action: crate::types::game_state::PlayerScopeUnlessAction::Sacrifice,
                objects,
            });
    }
    advance_player_scope_token_unless_payment(state, player, true, events)
}

/// CR 800.4a + CR 101.4: After eliminating the current final payer, settle
/// the same aggregate token batch the ordinary payment path would settle.
pub(crate) fn settle_eliminated_player_scope_token_unless_payment(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let pending = state
        .pending_player_scope_unless_payment
        .take()
        .expect("elimination settlement requires aggregate state");
    settle_player_scope_token_unless_payment(state, pending, events)
}

fn finish_player_scope_token_unless_payment(
    state: &mut GameState,
    player: PlayerId,
    paid: bool,
    events: &mut Vec<GameEvent>,
) -> Result<ActionResult, EngineError> {
    let waiting_for = advance_player_scope_token_unless_payment(state, player, paid, events)?;
    Ok(action_result(events, waiting_for))
}

fn handle_player_scope_token_unless_payment(
    state: &mut GameState,
    waiting_for: WaitingFor,
    pay: bool,
    events: &mut Vec<GameEvent>,
) -> Result<ActionResult, EngineError> {
    let WaitingFor::UnlessPayment {
        player,
        cost,
        trigger_event,
        ..
    } = waiting_for
    else {
        unreachable!("aggregate payment uses UnlessPayment")
    };
    if !pay {
        return finish_player_scope_token_unless_payment(state, player, false, events);
    }
    let Some(costs::SingleChoicePayment::SacrificeOne { target }) =
        costs::single_choice_payment(&cost)
    else {
        unreachable!("admitted by begin_player_scope_token_unless_sacrifice")
    };
    let pending_effect = state
        .pending_player_scope_unless_payment
        .as_ref()
        .expect("aggregate state remains live while payment is prompted")
        .pending_effect
        .ability
        .clone();
    let pending_effect = Box::new(crate::types::game_state::PendingUnlessEffect::from(
        pending_effect,
    ));
    let eligible =
        eligible_unless_sacrifice_permanents(state, player, pending_effect.source_id, target);
    if eligible.is_empty() {
        return finish_player_scope_token_unless_payment(state, player, false, events);
    }
    state.set_waiting_for(WaitingFor::WardSacrificeChoice {
        player,
        permanents: eligible,
        pending_effect,
        remaining: 1,
        min_total_power: None,
        trigger_event,
    });
    Ok(action_result(events, state.waiting_for.clone()))
}

pub(super) fn handle_unless_payment(
    state: &mut GameState,
    waiting_for: WaitingFor,
    pay: bool,
    events: &mut Vec<GameEvent>,
) -> Result<ActionResult, EngineError> {
    if let WaitingFor::UnlessPayment {
        player,
        cost,
        pending_effect,
        ..
    } = &waiting_for
    {
        if crate::game::scoped_unless_poll::owns_prompt(state, *player, pending_effect.source_id) {
            let wf = crate::game::scoped_unless_poll::answer(state, *player, cost, pay, events)?;
            return Ok(action_result(events, wf));
        }
    }
    if state
        .pending_player_scope_unless_payment
        .as_ref()
        .is_some_and(|pending| {
            matches!(
                &waiting_for,
                WaitingFor::UnlessPayment { player, pending_effect, .. }
                    if *player == pending.current_player
                        && pending_effect.source_id == pending.pending_effect.source_id
            )
        })
    {
        return handle_player_scope_token_unless_payment(state, waiting_for, pay, events);
    }
    // CR 702.24a: the continuation of a repeated draw payment already begun is
    // not a fresh choice: none of the checks on choosing to pay apply to it.
    if payment_continuation_prompt(state).is_some_and(|prompt| prompt == waiting_for) {
        return continue_repeated_draw_payment(state, pay, events);
    }
    let WaitingFor::UnlessPayment {
        player,
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        affected_object,
        repeat,
    } = waiting_for
    else {
        return Err(EngineError::InvalidAction(
            "Not waiting for unless payment".to_string(),
        ));
    };

    // CR 118.12a: Preserved for the "unless any player pays" poll re-emit —
    // `cost` itself is moved by the `match cost` below on the pay path.
    let poll_cost = cost.clone();

    // CR 614.17b + CR 614.17a: re-check on the LIVE board. A can't-effect must
    // exist when the event occurs, and this window admits mana abilities
    // (CR 117.1d / CR 118.2), so the board can change between the prompt and this
    // answer. Refusing the CHOICE — not the settle — is the rules-correct seam,
    // mirroring the CR 119.8 analogue (`life_costs::can_pay_life_cost` is the
    // choice-time half; `PayLifeCostResult::Prohibited` is the payment-time half).
    // Only the pay branch is refused; `PayUnlessCost { pay: false }` stays legal.
    // The authority's fresh entry re-asks the same question on the same cost;
    // for every arm below it is an idempotent backstop.
    // CR 121.2b + CR 702.24a: judge the whole repeated payment compactly; the
    // concrete legs are allocated only if the payer actually pays.
    let check_cost = match repeat {
        Some(count) if count > 0 => crate::game::effects::repeated_draw_check_cost(&cost, count),
        _ => cost.clone(),
    };
    if pay
        && costs::resolution_cost_includes_impossible_event(
            state,
            player,
            &check_cost,
            pending_effect.as_ref(),
        )
    {
        return Err(EngineError::InvalidAction(
            "CR 614.17b: a player can't choose to pay a cost that includes an event that can't happen"
                .to_string(),
        ));
    }
    // CR 101.4 + CR 118.12a: an answer to an open choose-all-then-act poll is
    // recorded, not paid; nothing happens until every seat has answered.
    if effects::simultaneous_unless::binds(state, player, pending_effect.source_id) {
        let event_start = events.len();
        let waiting_for = match effects::simultaneous_unless::answer_branch(state, pay, &cost)
            .map_err(|error| EngineError::InvalidAction(error.to_string()))?
        {
            effects::simultaneous_unless::WalkOutcome::Prompted => state.waiting_for.clone(),
            effects::simultaneous_unless::WalkOutcome::Complete => {
                settle_simultaneous_unless(state, events, SettlePipeline::RunFrom { event_start })?
            }
        };
        return Ok(action_result(events, waiting_for));
    }

    let mut payment_failed = !pay;
    let post_action_event_start = None;
    let payment_event_start = events.len();
    if pay {
        if fixed_unless_blight_count(&cost).is_some() {
            if let UnlessSelectionPrep::Prompt(mut prompt) = prepare_unless_selection_payment(
                state,
                player,
                &cost,
                &pending_effect,
                trigger_event.as_ref(),
            )? {
                if let WaitingFor::UnlessBlightChoice {
                    effect_description: description,
                    remaining: poll,
                    affected_object: affected,
                    ..
                } = prompt.as_mut()
                {
                    *description = effect_description.clone();
                    *poll = remaining.clone();
                    *affected = affected_object;
                }
                state.set_waiting_for(*prompt);
                return Ok(action_result(events, state.waiting_for.clone()));
            }
            return finish_unless_payment(
                state,
                true,
                true,
                cost,
                pending_effect,
                trigger_event,
                effect_description,
                remaining,
                affected_object,
                None,
                events,
            );
        }
        // CR 702.24a: a repeated draw cost is one printed instruction per age
        // counter, paid one instruction at a time through the counter-addition
        // payment owner, whatever the count.
        if let Some(owed) = repeat.and_then(std::num::NonZeroU32::new) {
            let payment = RepeatedDrawUnlessPayment {
                payer: player,
                cost,
                pending_effect,
                trigger_event,
                effect_description,
                remaining,
            };
            let waiting_for = pay_repeated_draw_unless_cost(
                state,
                payment,
                owed,
                Some(payment_event_start),
                events,
            )?;
            return Ok(action_result(events, waiting_for));
        }
        match cost {
            // CR 118.12: Pay the static mana component of the unless cost
            // through the single payment authority (cost-payment unification,
            // Phase 3). Resolution scope auto-taps via `pay_effect_mana_cost`
            // — the same final mana path the old `pay_unless_cost` shim used —
            // and maps an unpayable cost to the "unless" branch fall-through.
            AbilityCost::Mana { .. } => {
                match costs::pay_ability_cost_for_resolution(
                    state,
                    player,
                    &cost,
                    pending_effect.as_ref(),
                    events,
                )? {
                    PaymentOutcome::Paid => {}
                    PaymentOutcome::Failed { .. } => payment_failed = true,
                    // CR 118.12 + CR 605.3b + CR 616.1: An auto-tapped mana
                    // ability can pause on a replacement-aware zone cost.
                    // Its cursor owns the exact UnlessPayment continuation;
                    // preserve that choice instead of resolving the effect.
                    PaymentOutcome::Paused { .. } => {
                        return Ok(action_result(events, state.waiting_for.clone()));
                    }
                }
            }
            // Un-card (no CR entry) + CR 702.24a: a spoken cost is paid one
            // saying at a time. The engine owns how many sayings have actually
            // been reported: each `PayUnlessCost { pay: true }` reports exactly
            // ONE saying, and while sayings remain owed the prompt re-surfaces
            // carrying the still-unpaid count (the same one-item-per-round-trip
            // shape as the unless-discard loop above). Only the last saying
            // completes the payment, so no caller can satisfy a five-saying
            // upkeep with a single action.
            AbilityCost::SayPhrase {
                phrase,
                pace,
                repetitions,
            } => {
                // Un-card: SayPhrase requires the player to have opted in. If
                // they have not, the cost is unpaid and the "unless" branch
                // fires exactly as if they had declined (CR 118.12a).
                if !crate::game::un_actions::player_can_say_phrases(state, player) {
                    payment_failed = true;
                } else if pace.is_quick() {
                    // Un-card (no CR entry): a TIMED payment cannot be bought
                    // with a boolean answer. Without a host-stamped saying
                    // (`GameAction::SayPhrase`) the engine has no evidence the
                    // phrase was said inside the window it stores, so the cost
                    // is unpaid and the ordinary unless-branch happens
                    // (CR 118.12a). This is what stops a direct client from
                    // paying Toy Boat's upkeep after an arbitrarily long pause.
                    payment_failed = true;
                } else {
                    // One saying through the single payment authority.
                    let one_saying = AbilityCost::SayPhrase {
                        phrase: phrase.clone(),
                        pace,
                        repetitions: 1,
                    };
                    match costs::pay_ability_cost_for_resolution(
                        state,
                        player,
                        &one_saying,
                        pending_effect.as_ref(),
                        events,
                    )? {
                        PaymentOutcome::Paid => {
                            let owed = repetitions.max(1);
                            if owed > 1 {
                                state.set_waiting_for(WaitingFor::UnlessPayment {
                                    player,
                                    cost: AbilityCost::SayPhrase {
                                        phrase,
                                        pace,
                                        repetitions: owed - 1,
                                    },
                                    repeat: None,
                                    pending_effect: pending_effect.clone(),
                                    trigger_event: trigger_event.clone(),
                                    effect_description: effect_description.clone(),
                                    remaining: remaining.clone(),
                                    affected_object: None,
                                });
                                return Ok(action_result(events, state.waiting_for.clone()));
                            }
                        }
                        PaymentOutcome::Failed { .. } => payment_failed = true,
                        // A spoken cost moves no resources, so there is nothing
                        // to pause on; kept exhaustive so a future pause path
                        // cannot silently resolve the pending effect.
                        PaymentOutcome::Paused { .. } => {
                            return Ok(action_result(events, state.waiting_for.clone()));
                        }
                    }
                }
            }
            // CR 118.4 + CR 107.3c: A dynamic generic cost should have been
            // resolved into a fixed `Mana { cost }` upstream (in the
            // `unless_pay` interceptor in `effects::mod`). Reaching this arm
            // means the resolution was skipped — that's an engine invariant
            // bug, not a runtime condition.
            AbilityCost::ManaDynamic { .. } => {
                unreachable!("ManaDynamic should be resolved before payment");
            }
            // CR 118.12 + CR 118.3 + CR 119.4: Unless-pay life routes through
            // the single payment authority (cost-payment unification, Phase 3),
            // which routes it through `pay_life_as_cost`; an unpayable cost
            // (insufficient life, or a CantLoseLife lock) makes the "unless"
            // branch fall through to the effect still happening.
            // Deviation from the authority's stated Resolution precondition:
            // `pending_effect` is passed RAW — controller NOT swapped to the
            // payer (unlike the `effects/pay.rs` payer-adjusted clone) — and
            // the unless-payer goes in separately as `player`. This preserves
            // the pre-Phase-3 inline behavior: unless-cost dynamic quantities
            // can be controller-relative by card text, so a blanket controller
            // swap is not obviously correct here. The PAYER's life is still
            // what gets deducted (the authority pays `player`).
            AbilityCost::PayLife { .. } => {
                match costs::pay_ability_cost_for_resolution(
                    state,
                    player,
                    &cost,
                    pending_effect.as_ref(),
                    events,
                )? {
                    PaymentOutcome::Paid => {}
                    // CR 616.1: the authority's Resolution PayLife arm has no
                    // `Paused` return path today (`pay_life_as_cost` returns
                    // only Paid/InsufficientLife/Prohibited); lumped with
                    // `Failed` defensively. If a future authority change makes
                    // a pause reachable here, this arm must hold the unless-
                    // prompt instead of resolving the punishment effect over a
                    // live replacement choice.
                    PaymentOutcome::Failed { .. } | PaymentOutcome::Paused { .. } => {
                        payment_failed = true;
                    }
                }
            }
            // CR 118.12 + CR 118.12a + CR 107.14: "[Effect] unless [player]
            // pays [cost]" — paying {E} removes one energy counter per `{E}`
            // symbol. Routed through the single payment authority (cost-payment
            // unification, Phase 3), which resolves the dynamic `QuantityExpr`
            // (CR 107.3c) and performs the energy deduction. Insufficient
            // energy makes the "unless" branch fall through to the effect
            // happening. Same precondition deviation as the PayLife arm above:
            // `pending_effect` is passed RAW (no payer-adjusted clone); the
            // PAYER's energy is what gets deducted.
            AbilityCost::PayEnergy { .. } => {
                match costs::pay_ability_cost_for_resolution(
                    state,
                    player,
                    &cost,
                    pending_effect.as_ref(),
                    events,
                )? {
                    PaymentOutcome::Paid => {}
                    // CR 616.1: no `Paused` path exists for PayEnergy today;
                    // lumped with `Failed` defensively (see PayLife arm note).
                    PaymentOutcome::Failed { .. } | PaymentOutcome::Paused { .. } => {
                        payment_failed = true;
                    }
                }
            }
            // CR 702.21a + CR 122.1 + CR 104.3d: Unless-cost of giving
            // yourself N counters (Ward's player-counter form). No
            // affordability gate exists — route through the single payment
            // authority exactly like PayLife/PayEnergy above. Unlike those
            // two, a real `Paused` path exists here (a "can't get counters"
            // replacement effect, or a CR 616.1 replacement-ordering choice,
            // may need a live choice), so it is preserved rather than lumped
            // with `Failed`.
            AbilityCost::GetPlayerCounters { .. } => {
                match costs::pay_ability_cost_for_resolution(
                    state,
                    player,
                    &cost,
                    pending_effect.as_ref(),
                    events,
                )? {
                    PaymentOutcome::Paid => {}
                    PaymentOutcome::Failed { .. } => {
                        payment_failed = true;
                    }
                    // CR 702.21a + CR 122.1 + CR 616.1: the counter-placement
                    // replacement needs the player's choice. Stash the FULL
                    // unless-payment continuation here — nothing else records
                    // `pending_effect`/`trigger_event`/`effect_description`/
                    // `remaining` once `add_player_counter_with_replacement`
                    // overwrites `state.waiting_for` with the ReplacementChoice
                    // prompt below — so the choice's resolution can settle
                    // this exact Ward payment (via
                    // `resume_counter_addition_unless_payment`, which settles
                    // it through `finish_successful_unless_payment`) instead of
                    // leaving it orphaned at bare Priority.
                    PaymentOutcome::Paused { remaining_cost } => {
                        debug_assert!(
                            state.pending_cost_move_resume.is_none(),
                            "an unless payment parks over a live cost-move root"
                        );
                        state.pending_cost_move_resume =
                            Some(PendingCostMoveResume::CounterAdditionUnlessPayment {
                                cost: poll_cost.clone(),
                                pending_effect: pending_effect.clone(),
                                trigger_event: trigger_event.clone(),
                                effect_description: effect_description.clone(),
                                remaining: remaining.clone(),
                                blight: None,
                                unpaid_suffix: remaining_cost
                                    .map(|cost| UnpaidCostSuffix::legs(player, cost)),
                            });
                        return Ok(action_result(events, state.waiting_for.clone()));
                    }
                }
            }
            // CR 118.12a + CR 701.9 + CR 702.24a: Unless-discard. Resolve the
            // per-counter-scaled count, gate on eligible hand size, and seed the
            // `remaining` re-prompt loop (one card per round-trip). Defers to the
            // unified `WardDiscardChoice` waiting state (the name predates the
            // fold and now covers both ward and counter unless-discard cases).
            AbilityCost::Discard { .. } => {
                match prepare_unless_selection_payment(
                    state,
                    player,
                    &cost,
                    pending_effect.as_ref(),
                    trigger_event.as_ref(),
                )? {
                    UnlessSelectionPrep::Prompt(wf) => {
                        state.set_waiting_for(*wf);
                        return Ok(action_result(events, state.waiting_for.clone()));
                    }
                    UnlessSelectionPrep::ZeroDiscard => {}
                    UnlessSelectionPrep::Unpayable => payment_failed = true,
                    UnlessSelectionPrep::RandomDiscard {
                        count,
                        eligible: hand_cards,
                    } => {
                        // CR 701.9b: a RANDOM discard offers the payer no choice —
                        // the game picks. Pay it inline through the shared
                        // `discard_at_random` authority (same code the effect layer
                        // uses, same seeded `state.rng`) instead of surfacing
                        // `WardDiscardChoice`, which would let the payer select and
                        // silently turn Balduvian Horde's cost into a cheaper one.
                        //
                        // Structural precedent: the `Mill` arm below — the other
                        // unless-cost with no choice to offer pays inline and falls
                        // through to the paid path.
                        //
                        // CR 118.12 + CR 601.2h: `DiscardCause::Cost`, NOT `Effect`.
                        // This discard IS the payment, so an effect-caused
                        // replacement (Library of Leng) must not apply to it — the
                        // boundary `library_of_leng_does_not_apply_to_discard_cost`
                        // pins.
                        match crate::game::effects::discard::discard_at_random(
                            state,
                            crate::game::effects::discard::RandomDiscardRequest {
                                player,
                                source_id: pending_effect.source_id,
                                count: count as usize,
                                eligible: hand_cards,
                                cause: crate::game::effects::discard::DiscardCause::Cost,
                                discard_frame: None,
                            },
                            events,
                        ) {
                            crate::game::effects::discard::RandomDiscardOutcome::Completed { .. } => {}
                            // CR 616.1: a replacement effect parked a choice. Unlike
                            // the chosen-discard sibling there is no
                            // `WardDiscardChoice` re-prompt loop to own the
                            // remainder, and unlike the effect layer this caller
                            // still owes an unless-payment. Persist BOTH the batch
                            // cursor and the full payment payload so the drain can
                            // settle the guarded ability, instead of returning and
                            // leaving it neither paid nor unpaid at bare priority.
                            crate::game::effects::discard::RandomDiscardOutcome::NeedsReplacementChoice {
                                remaining_eligible,
                                remaining_count,
                                ..
                            } => {
                                state.pending_cost_move_resume =
                                    Some(PendingCostMoveResume::RandomDiscardUnlessPayment(Box::new(
                                        crate::types::game_state::RandomDiscardUnlessPaymentResume {
                                            source_id: pending_effect.source_id,
                                            pending_effect: pending_effect.clone(),
                                            trigger_event: trigger_event.clone(),
                                            payer: player,
                                            remaining_eligible,
                                            remaining_count: remaining_count as u32,
                                        },
                                    )));
                                return Ok(action_result(events, state.waiting_for.clone()));
                            }
                        }
                    }
                }
            }
            // CR 118.12 + CR 701.21: Unless-sacrifice — collect eligible
            // permanents and surface the choice via `WardSacrificeChoice`.
            AbilityCost::Sacrifice(_) => {
                match prepare_unless_selection_payment(
                    state,
                    player,
                    &cost,
                    pending_effect.as_ref(),
                    trigger_event.as_ref(),
                )? {
                    UnlessSelectionPrep::Prompt(wf) => {
                        state.set_waiting_for(*wf);
                        return Ok(action_result(events, state.waiting_for.clone()));
                    }
                    UnlessSelectionPrep::Unpayable => payment_failed = true,
                    UnlessSelectionPrep::ZeroDiscard
                    | UnlessSelectionPrep::RandomDiscard { .. } => {
                        unreachable!("sacrifice preparation never yields a discard outcome")
                    }
                }
            }
            // CR 702.24a + CR 701.13: Thought Lash-style cumulative upkeep
            // pays by exiling the top N cards of the payer's library. This is
            // deterministic, so it does not need an object-selection prompt.
            // Partial payments are not allowed; if the library has too few
            // cards, the unless cost is unpayable and the sacrifice happens.
            AbilityCost::Exile {
                count,
                zone: Some(Zone::Library),
                filter: None,
            } => {
                if !pay_top_library_exile_cost(
                    state,
                    player,
                    count,
                    pending_effect.source_id,
                    events,
                )? {
                    payment_failed = true;
                }
            }
            // CR 118.12: Return-to-hand unless cost. `from_zone` defaults to
            // battlefield (the standard shape); `Some(Zone::Graveyard)` is
            // used by Harvest Wurm and similar.
            AbilityCost::ReturnToHand {
                count,
                ref filter,
                ref from_zone,
            } => {
                let source = pending_effect.source_id;
                let ctx =
                    crate::game::filter::FilterContext::from_source_with_controller(source, player);
                // The zone population is scanned ACROSS ALL PLAYERS — the
                // parsed `filter` is the single authority for narrowing it
                // (e.g. "your graveyard" stamps `tf.controller = Some(You)`;
                // "an opponent's graveyard" stamps `FilterProp::Owned{Opponent}`;
                // a bare/possessive-less zone phrase, like an unrestricted
                // "a graveyard", carries no ownership restriction at all — see
                // `parse_zone_suffix` in `oracle_target.rs`). Pre-restricting
                // this scan to the payer's own zone (as a prior version did)
                // silently narrowed an unrestricted source zone to the payer's
                // own, even though the printed text named no such restriction.
                let zone_objects: Vec<ObjectId> = match from_zone {
                    Some(zone) => state
                        .objects
                        .iter()
                        .filter(|(_, obj)| obj.zone == *zone)
                        .map(|(id, _)| *id)
                        .collect(),
                    None => state.battlefield.iter().copied().collect(),
                };
                // CR 118.12: eligibility is governed ENTIRELY by the parsed
                // `filter` (which already encodes whatever ownership/control
                // restriction the printed text actually specifies — "you
                // control" via `tf.controller`, a possessive source zone via
                // `FilterProp::Owned`, or nothing at all for an unrestricted
                // noun like Drake Familiar's "an enchantment"). Do NOT impose
                // an additional blanket `obj.controller == player` restriction
                // here — that duplicated (and for zone-qualified costs,
                // silently replaced) the filter's own scoping and made an
                // unrestricted return-cost impossible to pay with an
                // opponent-controlled object, even though the Oracle text
                // named no such restriction.
                let filter_ref = filter.as_ref();
                // CR 607.2a: a pile filter's direct `ExiledBySource` membership reads the link store once for this scan.
                let pile = filter_ref.and_then(|f| {
                    crate::game::filter::scan_linked_pile(state, f, &ctx)
                });
                let ctx = ctx.scoped_to(&pile);
                let eligible: Vec<ObjectId> = zone_objects
                    .iter()
                    .filter(|id| {
                        state
                            .objects
                            .get(id)
                            .map(|obj| {
                                !obj.is_emblem
                                    && filter_ref.is_none_or(|f| {
                                        crate::game::filter::matches_target_filter(
                                            state, **id, f, &ctx,
                                        )
                                    })
                            })
                            .unwrap_or(false)
                    })
                    .copied()
                    .collect();
                if eligible.len() < count as usize {
                    payment_failed = true;
                } else {
                    state.set_waiting_for(WaitingFor::UnlessBounceChoice {
                        player,
                        permanents: eligible,
                        pending_effect: pending_effect.clone(),
                        remaining: count,
                    });
                    return Ok(action_result(events, state.waiting_for.clone()));
                }
            }
            // CR 118.12: AbilityCost variants below are not currently emitted
            // as unless-pay costs by the parser. If a card surfaces one, the
            // unless branch fails and the effect happens unconditionally.
            // Listed exhaustively (no wildcard) so future cost additions
            // force a deliberate decision here.
            // CR 118.12a: `OneOf` — surface a sub-cost choice. Once the
            // player picks an index, the resolver re-enters `handle_unless_payment`
            // with the chosen single cost via
            // `handle_unless_payment_choose_cost`. Reaching this arm means
            // the choice was not made yet — that is an engine invariant
            // bug, not a runtime condition. The choice transition happens
            // in `surface_unless_payment` (effects/mod.rs) before this
            // function is ever called with a `OneOf` cost.
            AbilityCost::OneOf { .. } => {
                unreachable!(
                    "OneOf unless-cost should have been resolved to a single \
                     AbilityCost by handle_unless_payment_choose_cost before \
                     reaching handle_unless_payment"
                );
            }
            // CR 702.24a: `PerCounter` is expanded against game state at the
            // unless-payment entry point in `effects/mod.rs` — the expanded
            // base (Mana / Composite / OneOf / PayLife / Sacrifice), not the
            // `PerCounter` wrapper, reaches this match. Listed here so the
            // exhaustive match documents the invariant.
            AbilityCost::PerCounter { .. } => {
                unreachable!(
                    "PerCounter unless-cost should have been expanded against \
                     game state at the unless-payment entry point before \
                     reaching handle_unless_payment"
                );
            }
            // CR 702.24a + CR 118.12: `Composite` of `Mana` sub-costs is the
            // shape produced when `handle_unless_payment_choose_cost`
            // accumulates per-counter disjunctive picks for an `OneOf × N`
            // cumulative-upkeep expansion (e.g., Jötun Owl Keeper at N age
            // counters chooses `{W}` or `{U}` for each, yielding `Composite[
            // Mana{...}, Mana{...}, ...]`). Sum the inner mana costs via
            // `ManaCost::plus` and pay as a single combined mana cost through
            // the same authority/failure mapping as the single-Mana unless
            // arm above.
            // "Then either the entire set of costs is paid, or none of them
            // is paid. Partial payments aren't allowed."
            //
            // Composites with non-mana legs are settled by the sibling arm
            // below, which stages the whole payment before spending anything.
            AbilityCost::Composite { costs }
                if costs.iter().all(|c| matches!(c, AbilityCost::Mana { .. })) =>
            {
                let combined = costs.iter().fold(ManaCost::zero(), |acc, c| match c {
                    AbilityCost::Mana { cost } => acc.plus(cost),
                    _ => unreachable!("guard ensures all Mana"),
                });
                let combined_cost = AbilityCost::Mana { cost: combined };
                // CR 118.12: Pay the accumulated unless cost as a single
                // combined mana cost, with unaffordable payment mapped to
                // declining the unless payment.
                match super::costs::pay_ability_cost_for_resolution(
                    state,
                    player,
                    &combined_cost,
                    pending_effect.as_ref(),
                    events,
                )? {
                    PaymentOutcome::Paid => {}
                    PaymentOutcome::Failed { .. } => payment_failed = true,
                    // CR 118.12 + CR 605.3b + CR 616.1: The paused mana
                    // source owns the original `UnlessPayment` root. Do not
                    // treat a live replacement choice as declining payment.
                    PaymentOutcome::Paused { .. } => {
                        return Ok(action_result(events, state.waiting_for.clone()));
                    }
                }
            }
            // CR 118.3: deterministic effect costs — source counters, fixed mana, a draw by the cost's context-ref player
            // (Psychic Vortex, Decoy Gambit) — and CR 702.24a `Composite`s of them (cumulative upkeep over an effect-cost
            // base) are paid by the single resolution payment authority without a prompt. A replacement choice on one
            // leg parks the payment with the unpaid later legs (CR 118.12), which the resume pays.
            AbilityCost::EffectCost { .. } | AbilityCost::Composite { .. }
                if cost.supports_deterministic_effect_cost_payment() =>
            {
                match costs::pay_ability_cost_for_resolution(
                    state,
                    player,
                    &cost,
                    pending_effect.as_ref(),
                    events,
                )? {
                    PaymentOutcome::Paid => {}
                    PaymentOutcome::Failed { .. } => payment_failed = true,
                    PaymentOutcome::Paused { remaining_cost } => {
                        debug_assert!(
                            state.pending_cost_move_resume.is_none(),
                            "an unless payment parks over a live cost-move root"
                        );
                        state.pending_cost_move_resume =
                            Some(PendingCostMoveResume::CounterAdditionUnlessPayment {
                                cost: poll_cost.clone(),
                                pending_effect: pending_effect.clone(),
                                trigger_event: trigger_event.clone(),
                                effect_description: effect_description.clone(),
                                remaining: remaining.clone(),
                                blight: None,
                                unpaid_suffix: remaining_cost
                                    .map(|cost| UnpaidCostSuffix::legs(player, cost)),
                            });
                        return Ok(action_result(events, state.waiting_for.clone()));
                    }
                }
            }
            // CR 118.12 + CR 118.3 + CR 702.21a: A compound unless-cost whose
            // legs are not all mana ("Ward—{2}, Pay 2 life.") is one cost, paid
            // in full or not at all. Only a mana-then-life shape is settled
            // here, and only after the same payment settles on a shadow of the
            // game: a leg this adapter cannot finish (discard, sacrifice,
            // energy), a second mana leg, a life leg placed before a mana leg,
            // or a non-mana pause leaves the whole cost unpaid rather than
            // spending part of it. A paused mana source is expected — the
            // shadow either completed or showed that the pause carries the
            // payment's own resume — so hand the live prompt back. A failed
            // payment falls through to the unless effect, exactly like the
            // single-cost arms.
            AbilityCost::Composite { costs } => {
                let composite = AbilityCost::Composite { costs };
                if !costs::can_pay_unless_composite(
                    state,
                    player,
                    pending_effect.as_ref(),
                    &composite,
                ) {
                    payment_failed = true;
                } else {
                    match super::costs::pay_ability_cost_for_resolution(
                        state,
                        player,
                        &composite,
                        pending_effect.as_ref(),
                        events,
                    )? {
                        PaymentOutcome::Paid => {}
                        PaymentOutcome::Failed { .. } => payment_failed = true,
                        // CR 605.3b + CR 616.1: a paused mana source owns the
                        // resume; keep the live prompt instead of resolving the
                        // unless effect over a live replacement choice.
                        PaymentOutcome::Paused { .. } => {
                            return Ok(action_result(events, state.waiting_for.clone()));
                        }
                    }
                }
            }
            // CR 701.17a + CR 118.12: "you mill N cards" as an unless-cost
            // payment (Deep Spawn). Mill is deterministic — the paying player
            // mills their own top N cards with no choice needed. Route
            // through the replacement pipeline so Rest-in-Peace class
            // redirects fire correctly. Partial mill (library has fewer than
            // N cards) is an unpayable cost per CR 118.3 — effect fires.
            // A CR 616.1 replacement ordering choice parks the batch in
            // state.waiting_for + the active BatchDelivery frame; callers
            // must early-return so they do not clobber the parked prompt
            // (mirrors apply_etb_counters early-return in handle_replacement_choice).
            AbilityCost::Mill { count } => {
                let player_library_len = state
                    .players
                    .iter()
                    .find(|p| p.id == player)
                    .map(|p| state.library_of(p.id).len())
                    .ok_or_else(|| {
                        EngineError::InvalidAction("Player not found".to_string())
                    })?;
                if player_library_len < count as usize {
                    payment_failed = true;
                } else {
                    let proposed = ProposedEvent::Mill {
                        player_id: player,
                        count,
                        destination: Zone::Graveyard,
                        applied: Default::default(),
                    };
                    match effects::mill::apply_mill_after_replacement(state, proposed, events)
                        .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?
                    {
                        true => {}
                        // CR 616.1: replacement ordering choice parked — the
                        // mill batch is in progress. Early-return to preserve
                        // state.waiting_for + the active BatchDelivery frame.
                        false => {
                            return Ok(action_result(events, state.waiting_for.clone()));
                        }
                    }
                }
            }
            // CR 122.6 + CR 118.12: "you remove N [type] counter(s) from it"
            // as an unless-cost payment (Junk Golem, Magmatic Sprinter).
            // `target: None` encodes a self-reference — remove counters from
            // the source object. `pay_ability_cost_for_resolution` has a
            // resolution-scope guard that refuses RemoveCounter
            // (`supported_at_resolution` → false), so we invoke the counter
            // removal primitives directly. Insufficient counters is an
            // unpayable cost per CR 118.3 → effect fires.
            AbilityCost::RemoveCounter {
                count,
                counter_type,
                target: None,
                ..
            } => {
                use crate::types::ability::REMOVE_COUNTER_COST_ALL;
                let source_id = pending_effect.source_id;
                // `REMOVE_COUNTER_COST_ALL` always succeeds (removes whatever
                // is present). For fixed counts, verify enough counters exist.
                let resolved_type = effects::counters::resolve_counter_match_for_removal(
                    state,
                    source_id,
                    &counter_type,
                );
                let can_pay = if count == REMOVE_COUNTER_COST_ALL {
                    true
                } else {
                    resolved_type
                        .as_ref()
                        .and_then(|ct| {
                            state
                                .objects
                                .get(&source_id)?
                                .counters(Reader::Ability)
                                .get(ct)
                                .copied()
                        })
                        .is_some_and(|present| present >= count)
                };
                if !can_pay {
                    payment_failed = true;
                } else if count == REMOVE_COUNTER_COST_ALL
                    && matches!(counter_type, crate::types::counter::CounterMatch::Any)
                {
                    // Remove all counters of all types from source.
                    let all_counters: Vec<_> = state
                        .objects
                        .get(&source_id)
                        .map(|obj| {
                            obj.counters(Reader::Ability)
                                .iter()
                                .map(|(ty, n)| (ty.clone(), *n))
                                .collect()
                        })
                        .unwrap_or_default();
                    for (ct, n) in all_counters {
                        effects::counters::remove_counter_with_replacement(
                            state, source_id, ct, n, events,
                        );
                    }
                } else if let Some(resolved) = resolved_type {
                    let actual = if count == REMOVE_COUNTER_COST_ALL {
                        state
                            .objects
                            .get(&source_id)
                            .and_then(|obj| obj.counters(Reader::Ability).get(&resolved))
                            .copied()
                            .unwrap_or(0)
                    } else {
                        count
                    };
                    effects::counters::remove_counter_with_replacement(
                        state, source_id, resolved, actual, events,
                    );
                } else {
                    // Counter type not present on source → unpayable.
                    payment_failed = true;
                }
            }
            AbilityCost::Tap
            | AbilityCost::Untap
            | AbilityCost::Unattach
            | AbilityCost::UnattachFrom { .. }
            | AbilityCost::Loyalty { .. }
            | AbilityCost::PaySpeed { .. }
            | AbilityCost::Exile { .. }
            | AbilityCost::ExileMaterials { .. }
            | AbilityCost::CollectEvidence { .. }
            // CR 118.12: `ExileWithAggregate` has no unless-payment dialog; an
            // unpayable unless cost falls through to the effect (rules-correct).
            | AbilityCost::ExileWithAggregate { .. }
            | AbilityCost::TapCreatures { .. }
            // CR 122.6 + CR 118.12: `RemoveCounter { target: Some(_) }`
            // (e.g., Chisei "a permanent you control") requires an
            // interactive object-choice dialog not yet wired for
            // unless-payment. Falls through to effect-fires as the
            // rules-correct fallback for unpayable costs (CR 118.12).
            | AbilityCost::RemoveCounter { target: Some(_), .. }
            | AbilityCost::Exert
            | AbilityCost::Blight { .. }
            | AbilityCost::Reveal { .. }
            | AbilityCost::Behold { .. }
            | AbilityCost::Waterbend { .. }
            | AbilityCost::NinjutsuFamily { .. } => {
                payment_failed = true;
            }
            // CR 118.12a + CR 608.2h: "unless [target's controller] has [~] deal
            // damage to them" — the payer takes damage from the ability source
            // instead of the primary effect. The amount is a fixed count (Blazing
            // Salvo, Lava Blister, Barbarian Bully) or is read from the source as
            // the damage is dealt (Combustion Man).
            AbilityCost::EffectCost { effect } => match effect.as_ref() {
                Effect::DealDamage { .. } => {
                    let mut damage_ability = pending_effect.as_ref().clone();
                    damage_ability.effect = *effect.clone();
                    damage_ability.set_unpinned_targets(vec![TargetRef::Player(player)]);
                    damage_ability.unless_pay = None;
                    damage_ability.sub_ability = None;
                    if let Err(e) =
                        effects::deal_damage::resolve(state, &damage_ability, events)
                    {
                        return Err(EngineError::InvalidAction(format!("{e:?}")));
                    }
                    if matches!(
                        state.waiting_for,
                        WaitingFor::ReplacementChoice { .. }
                    ) {
                        return Ok(action_result(events, state.waiting_for.clone()));
                    }
                }
                _ => payment_failed = true,
            },
            AbilityCost::Unimplemented { .. } => {
                payment_failed = true;
            }
            // CR 118.9: a borrowed keyword cost is never an "unless [player] pays"
            // cost — it is an alternative cost on a cast spell paid by the casting
            // pipeline. Reaching here means a misrouted cost; fail the payment.
            AbilityCost::KeywordCostOfCastSpell { .. } => {
                payment_failed = true;
            }
        }

        if !payment_failed {
            let waiting_for = finish_successful_unless_payment(
                state,
                pending_effect,
                &trigger_event,
                events,
                Some(payment_event_start),
            )?;
            return Ok(action_result(events, waiting_for));
        }
    }

    finish_unless_payment(
        state,
        pay,
        payment_failed,
        poll_cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        affected_object,
        post_action_event_start,
        events,
    )
}

/// Un-card (no CR entry) + CR 118.12a + CR 702.24a: accept ONE host-stamped
/// saying of a timed spoken unless-cost (Toy Boat's "Say \"Toy Boat\"
/// quickly").
///
/// This is the engine-owned half of the payment: the host reports what the human
/// did (a monotonic instant and sequence, exactly as `WaitingFor::PhysicalContest`
/// does), and this function — never the client — decides whether the saying fell
/// inside the window stored on [`crate::types::un_actions::SayPhrasePayment`]. A
/// saying after the deadline is a pause, so the cost is unpaid and the ordinary
/// unless-branch (the sacrifice) happens. The decision does not depend on
/// delivery latency: the gap is measured between the host's stamps.
pub(super) fn handle_say_phrase(
    state: &mut GameState,
    waiting_for: WaitingFor,
    payment_id: u64,
    observation: SayPhraseObservation,
    events: &mut Vec<GameEvent>,
) -> Result<ActionResult, EngineError> {
    let WaitingFor::UnlessPayment {
        player,
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        affected_object,
        repeat,
    } = waiting_for
    else {
        return Err(EngineError::InvalidAction(
            "Not waiting for unless payment".to_string(),
        ));
    };
    let AbilityCost::SayPhrase {
        phrase,
        pace,
        repetitions,
    } = cost.clone()
    else {
        return Err(EngineError::InvalidAction(
            "Not waiting for a spoken payment".to_string(),
        ));
    };
    // Only a TIMED payment needs host-stamped sayings; a phrase said at the
    // payer's own pace is still paid with the ordinary boolean answer.
    if !pace.is_quick() {
        return Err(EngineError::InvalidAction(
            "A spoken payment without a timed pace is paid through PayUnlessCost".to_string(),
        ));
    }
    // Un-card: only an opted-in player is offered a spoken payment at all, so a
    // saying from a player who has not opted in is not a payment. An authoritative
    // expiry report does not require opt-in: opting out while a payment is armed
    // lets the timer settle the payment unpaid rather than hanging the game.
    if matches!(
        observation.report,
        crate::types::un_actions::SayPhraseReport::Saying
    ) && !crate::game::un_actions::player_can_say_phrases(state, player)
    {
        return Err(EngineError::InvalidAction(
            "Player has not opted in to Un-card spoken actions".to_string(),
        ));
    }

    // Bind the observation to the engine-authored instance. A frame addressed to
    // an instance that is no longer live (a delayed delivery from an earlier
    // upkeep or discarded takeback branch) is ignored exactly as a stale contest
    // click is. The engine requires the concrete current ID: zero is never an alias.
    let is_bound = state
        .say_payment
        .as_ref()
        .is_some_and(|payment| payment.id == payment_id);
    if !is_bound {
        return Ok(action_result(events, state.waiting_for.clone()));
    }

    let payment = state.say_payment.as_mut().expect("spoken payment ensured");
    let disposition = payment.observe(observation, pace.max_gap_ms().map(u64::from));
    match disposition {
        SayPhraseDisposition::Stale => {
            // Duplicate or reordered delivery, or an expiry report that arrived
            // before the window closed: the payment does not move.
            return Ok(action_result(events, state.waiting_for.clone()));
        }
        SayPhraseDisposition::Lapsed => {
            // CR 118.12a: a pause leaves the cost unpaid, so the engine applies
            // the "unless" branch instead of accepting the late saying.
            return finish_unless_payment(
                state,
                true,
                true,
                AbilityCost::SayPhrase {
                    phrase,
                    pace,
                    repetitions,
                },
                pending_effect,
                trigger_event,
                effect_description,
                remaining,
                affected_object,
                None,
                events,
            );
        }
        SayPhraseDisposition::Accepted => {}
    }

    // One saying through the single payment authority — the only place that
    // announces `PhraseSaid` and records the tell.
    let one_saying = AbilityCost::SayPhrase {
        phrase: phrase.clone(),
        pace,
        repetitions: 1,
    };
    match costs::pay_ability_cost_for_resolution(
        state,
        player,
        &one_saying,
        pending_effect.as_ref(),
        events,
    )? {
        PaymentOutcome::Paid => {}
        // A spoken cost moves no resources, so a failure or pause leaves it
        // unpaid; the ordinary unless-branch follows.
        PaymentOutcome::Failed { .. } | PaymentOutcome::Paused { .. } => {
            return finish_unless_payment(
                state,
                true,
                true,
                AbilityCost::SayPhrase {
                    phrase,
                    pace,
                    repetitions,
                },
                pending_effect,
                trigger_event,
                effect_description,
                remaining,
                affected_object,
                None,
                events,
            );
        }
    }

    let still_owed = state
        .say_payment
        .as_ref()
        .map_or(1, |payment| payment.owed.saturating_sub(payment.said));
    if still_owed > 0 {
        // Ask for exactly the sayings still owed, carrying the same instance so
        // its identity, progress and deadline survive the round trip.
        state.set_waiting_for(WaitingFor::UnlessPayment {
            player,
            cost: AbilityCost::SayPhrase {
                phrase,
                pace,
                repetitions: still_owed,
            },
            pending_effect,
            trigger_event,
            effect_description,
            remaining,
            affected_object,
            repeat,
        });
        return Ok(action_result(events, state.waiting_for.clone()));
    }

    state.say_payment = None;
    let settled =
        finish_successful_unless_payment(state, pending_effect, &trigger_event, events, None)?;
    Ok(action_result(events, settled))
}

/// CR 118.12 + CR 118.12a: The DECLINED-or-FAILED epilogue for every
/// unless-cost shape — poll re-emit for "unless any player pays", resolve the
/// guarded ability's chain when the cost is unpaid/failed, and settle
/// priority/continuations. Its body is gated on `!pay || payment_failed`, and
/// its sole caller (`handle_unless_payment`) reaches it only under that same
/// condition: a payment that succeeds returns ahead of this call through
/// `finish_successful_unless_payment`. That paid epilogue is also where a cost
/// shape that pauses on a nested replacement choice mid-payment
/// (`AbilityCost::GetPlayerCounters`, via
/// `PendingCostMoveResume::CounterAdditionUnlessPayment`) settles once the
/// choice resolves.
#[allow(clippy::too_many_arguments)]
fn finish_unless_payment(
    state: &mut GameState,
    pay: bool,
    payment_failed: bool,
    poll_cost: AbilityCost,
    pending_effect: Box<crate::types::game_state::PendingUnlessEffect>,
    trigger_event: Option<GameEvent>,
    effect_description: Option<String>,
    remaining: Vec<PlayerId>,
    affected_object: Option<ObjectId>,
    mut post_action_event_start: Option<usize>,
    events: &mut Vec<GameEvent>,
) -> Result<ActionResult, EngineError> {
    // Un-card (no CR entry): this prompt is over, so its timed spoken-payment
    // instance must not outlive it (a later prompt starts from zero).
    state.say_payment = None;
    let boundary = state.resolution_stack.capture_child_boundary();
    if !pay || payment_failed {
        // CR 614.17b + CR 614.17a: the CR 118.12a poll re-emit re-asks eligibility on
        // the LIVE board, so a prohibition that appears mid-poll skips the payer it
        // reaches instead of offering that payer a choice the rules forbid.
        // CR 118.12a: "[Effect] unless any player pays ..." poll — when the
        // current player declines (or cannot pay) and more players remain,
        // prompt the next player in APNAP order rather than resolving the
        // effect. The first player to pay prevents the effect; only when every
        // polled player has declined does the effect resolve (once). Mirrors
        // the `OpponentMayChoice` decline-branch poll re-emit.
        if let Some((&next, rest)) = remaining
            .iter()
            .position(|p| {
                !costs::resolution_cost_includes_impossible_event(
                    state,
                    *p,
                    &poll_cost,
                    pending_effect.as_ref(),
                ) && !crate::game::un_actions::cost_requires_unavailable_speech(
                    state, *p, &poll_cost,
                )
            })
            .and_then(|head| remaining[head..].split_first())
        {
            state.set_waiting_for(WaitingFor::UnlessPayment {
                player: next,
                cost: poll_cost,
                pending_effect: pending_effect.clone(),
                trigger_event: trigger_event.clone(),
                effect_description: effect_description.clone(),
                remaining: rest.to_vec(),
                affected_object,
                repeat: None,
            });
            return Ok(action_result(events, state.waiting_for.clone()));
        }

        let ability = &pending_effect.ability;
        clear_echo_due_for_echo_payment(state, ability);
        if matches!(
            state.waiting_for,
            WaitingFor::UnlessPayment { .. } | WaitingFor::UnlessPaymentChooseCost { .. }
        ) {
            set_active_priority(state);
        }
        // Post-fold: `unless_pay` was already cleared on `pending_effect`
        // when the unless prompt was first surfaced (`effects::mod` strips
        // it before sending the pending effect into `WaitingFor`), so no
        // further stripping is needed here.
        post_action_event_start = Some(resolve_ability_chain_for_unless_payment(
            state,
            ability,
            events,
            &trigger_event,
            Some(AutoMayChoice::Decline),
        )?);
    }

    if let Some(report) = pending_effect.terminal_report {
        report.after_unless_instruction(state, boundary, events);
    }
    resume_pending_continuation_if_priority(state, events)?;
    if let Some(event_start) = post_action_event_start {
        let default_wf = state.waiting_for.clone();
        let wf = engine_priority::run_post_action_pipeline_from(
            state,
            events,
            event_start,
            &default_wf,
            false,
            false,
        )?;
        state.set_waiting_for(wf);
    }
    Ok(action_result(events, state.waiting_for.clone()))
}

/// CR 702.24a + CR 118.12: a repeated draw unless-cost being paid — the
/// printed instruction (`cost`) and the unless-payment it settles.
struct RepeatedDrawUnlessPayment {
    payer: PlayerId,
    cost: AbilityCost,
    pending_effect: Box<crate::types::game_state::PendingUnlessEffect>,
    trigger_event: Option<GameEvent>,
    effect_description: Option<String>,
    remaining: Vec<PlayerId>,
}

/// CR 702.24a + CR 118.12: pay `owed` copies of a repeated draw unless-cost
/// ("Cumulative upkeep—Draw a card") one printed instruction at a time. An
/// instruction that pauses on a draw replacement parks the payment as
/// [`PendingCostMoveResume::CounterAdditionUnlessPayment`] with the
/// instructions still owed, and its resume re-enters here; no player receives
/// priority in between (CR 117.2e).
///
/// CR 118.11 + CR 614.1: each instruction is performed through the draw
/// replacement authority, whatever replaces it, and the whole count is paid
/// (CR 702.24a: "for each age counter on it"); nothing is refused. The work of
/// one dispatch ends at:
/// - a fixed point: an instruction that emits nothing a trigger can key on
///   (`trigger_index::keys_from_event`) and leaves the game unchanged
///   (Possessed Portal's mandatory skip, an attempt from an empty library
///   already recorded, a draw a can't-draw effect clamps). The payment is
///   deterministic, so every further instruction is the same identity and the
///   rest of the count is paid at once. The journal keeps every instruction
///   performed, the identity one that shows the fixed point included, so
///   replaying it reproduces the state;
/// - a replacement that ends the game (Laboratory Maniac, CR 104.1);
/// - a pause on a replacement choice, which parks the exact owed cursor under
///   this owner ([`park_owed_instructions`]);
/// - the end of a work slice ([`WORK_SLICE_INSTRUCTIONS`] game-changing
///   instructions): a continuation boundary. The exact owed cursor is parked
///   under this owner as at a pause, and the payer is asked to continue
///   ([`payment_continuation_prompt`]).
///
/// No instruction is refused and none is left unperformed (CR 702.24a: partial
/// payments aren't allowed), and no player receives priority until the payment
/// ends (CR 117.2e): a replacement that changes the game on every draw (Notion
/// Thief, Hullbreacher's Treasure) is performed once per owed instruction,
/// one work slice per dispatch.
fn pay_repeated_draw_unless_cost(
    state: &mut GameState,
    payment: RepeatedDrawUnlessPayment,
    owed: std::num::NonZeroU32,
    payment_event_start: Option<usize>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let mut owed = owed.get();
    let mut performed_in_slice = 0u32;
    // The game before the current instruction, kept while the previous one
    // emitted nothing a trigger can key on: only such an instruction can be a
    // fixed point.
    let mut quiet_before = Some(state.clone());
    while owed > 0 {
        owed -= 1;
        let instruction_start = events.len();
        match costs::resume_ability_cost_for_resolution(
            state,
            payment.payer,
            &payment.cost,
            &payment.pending_effect,
            events,
        )? {
            PaymentOutcome::Paid => {}
            PaymentOutcome::Paused { remaining_cost } => {
                debug_assert!(
                    remaining_cost.is_none(),
                    "a printed draw instruction pauses as one event"
                );
                park_owed_instructions(state, payment, owed, payment_event_start, events);
                return Ok(state.waiting_for.clone());
            }
            // CR 118.12: the payer chose to pay, and a latched draw is clamped
            // as it happens (CR 118.11 + CR 614.17a), never refused.
            PaymentOutcome::Failed { reason } => {
                debug_assert!(false, "a latched draw instruction failed: {reason:?}");
                tracing::warn!(?reason, "a latched draw instruction failed; settling PAID");
            }
        }
        // CR 104.1: a replacement ended the game; nothing more is paid.
        if state.game_end.is_some() {
            return Ok(state.waiting_for.clone());
        }
        // CR 603.2: an event no trigger can key on (the replacement
        // bookkeeping a replaced draw emits) is invisible to the game.
        let quiet = events[instruction_start..]
            .iter()
            .all(|event| super::trigger_index::keys_from_event(event, state).is_empty());
        if quiet
            && quiet_before
                .as_ref()
                .is_some_and(|before| instruction_changed_nothing(before, state))
        {
            break;
        }
        // The work slice ends: a continuation boundary inside this owner. The
        // exact owed cursor is parked as at a pause, the slice's triggers are
        // collected, and the payer is asked only to continue; no player
        // receives priority (CR 117.2e).
        performed_in_slice += 1;
        if owed > 0 && performed_in_slice == WORK_SLICE_INSTRUCTIONS {
            park_owed_instructions(state, payment, owed, payment_event_start, events);
            let prompt = payment_continuation_prompt(state)
                .expect("the owed instructions were just parked under their owner");
            state.set_waiting_for(prompt.clone());
            return Ok(prompt);
        }
        quiet_before = quiet.then(|| state.clone());
    }
    finish_successful_unless_payment(
        state,
        payment.pending_effect,
        &payment.trigger_event,
        events,
        payment_event_start,
    )
}

/// Park the instructions still owed under the counted owner
/// ([`PendingCostMoveResume::CounterAdditionUnlessPayment`]), as a pause on a
/// replacement choice leaves them.
fn park_owed_instructions(
    state: &mut GameState,
    payment: RepeatedDrawUnlessPayment,
    owed: u32,
    payment_event_start: Option<usize>,
    events: &mut [GameEvent],
) {
    // CR 603.2c: the reducer returns this answer without a later scan, so the
    // draws paid before the pause are collected here.
    if let Some(start) = payment_event_start {
        super::triggers::collect_paused_exit_triggers(state, events, start);
    }
    let RepeatedDrawUnlessPayment {
        payer,
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
    } = payment;
    debug_assert!(
        state.pending_cost_move_resume.is_none(),
        "an unless payment parks over a live cost-move root"
    );
    state.pending_cost_move_resume = Some(PendingCostMoveResume::CounterAdditionUnlessPayment {
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        blight: None,
        unpaid_suffix: std::num::NonZeroU32::new(owed).map(|owed| {
            Box::new(UnpaidCostSuffix {
                payer,
                remainder: UnpaidCostRemainder::Repeated(owed),
            })
        }),
    });
}

/// CR 800.4a: retire a parked unless payment
/// ([`PendingCostMoveResume::CounterAdditionUnlessPayment`]) that leaves with
/// the players leaving the game, before the departure sweeps run.
///
/// - The payment settles the resolution of the ability it guards. When that
///   ability's controller leaves, the ability ceases to exist with everything
///   still to be done for it, and the payment is retired whether or not
///   anything is still owed: a pause on the last instruction parks no
///   remainder, and its owner must not outlive the resolution it belongs to.
/// - When the payer of legs or instructions still owed leaves, they leave
///   with that player: nothing more is performed for a player who is no
///   longer in the game. (Psychic Vortex's upkeep is paid by the ability's
///   controller, so both conditions name the same player there.)
///
/// A payment that stays (its controller and its payer are still in the game)
/// keeps its prompt when the chooser is still there, and otherwise resumes at
/// the concession's action boundary
/// (`engine::reconcile_parked_unless_payment_after_departure`), before any
/// player receives priority (CR 117.2e).
pub(crate) fn retire_parked_unless_payment_of_departing_players(
    state: &mut GameState,
    leaving: &std::collections::HashSet<PlayerId>,
) {
    if matches!(
        &state.waiting_for,
        WaitingFor::UnlessBlightChoice { player, pending_effect, .. }
            if leaving.contains(player) || leaving.contains(&pending_effect.controller)
    ) {
        set_active_priority(state);
    }
    if let Some(PendingCostMoveResume::CounterAdditionUnlessPayment {
        pending_effect,
        unpaid_suffix,
        blight,
        ..
    }) = &state.pending_cost_move_resume
    {
        let controller_leaves = leaving.contains(&pending_effect.controller);
        if let Some(placement) = blight {
            if controller_leaves || leaving.contains(&placement.payer) {
                // CR 800.4a + CR 701.68a: the retired payment cannot place
                // counters on a surviving creature it borrowed from another player.
                retire_unreconcilable_parked_unless_payment(state);
            }
        } else if controller_leaves
            || unpaid_suffix
                .as_ref()
                .is_some_and(|suffix| leaving.contains(&suffix.payer))
        {
            state.pending_cost_move_resume = None;
        }
    }
}

/// CR 800.4a + CR 400.7: an accepted entry `MayCost` parked behind a
/// replacement choice of one of its legs
/// ([`PendingCostMoveResume::ReplacementMayCostInnerChoice`], or
/// [`PendingCostMoveResume::ReplacementMayCost`] holding the outer
/// replacement) leaves with the entry it would finish. When the player who
/// accepted it or the owner of the entering object leaves the game, the object
/// leaves with them and its entry event is over; the retained outer
/// replacement must not be restored and answered on the board they left (Mox
/// Diamond entering after its owner conceded at the discarded land's
/// replacement order).
pub(crate) fn retire_parked_entry_payment_of_departing_players(
    state: &mut GameState,
    leaving: &std::collections::HashSet<PlayerId>,
) {
    let outer = match &state.pending_cost_move_resume {
        Some(PendingCostMoveResume::ReplacementMayCostInnerChoice { outer_replacement }) => {
            outer_replacement
        }
        Some(PendingCostMoveResume::ReplacementMayCost {
            outer_replacement: Some(outer_replacement),
            ..
        }) => outer_replacement,
        _ => return,
    };
    let payer = super::replacement::pending_replacement_chooser(state, outer);
    let owner = outer
        .proposed
        .affected_object_id()
        .and_then(|id| state.objects.get(&id))
        .map(|object| object.owner);
    if leaving.contains(&payer) || owner.is_some_and(|owner| leaving.contains(&owner)) {
        state.pending_cost_move_resume = None;
    }
}

/// CR 800.4a + CR 121.6b: whether the replacement choice parked under a
/// surviving draw unless payment is a draw by a player now leaving: a
/// substitute draw (Notion Thief) interrupted on the leaver's own choice.
/// The departure keeps that record instead of abandoning every active draw
/// sequence with it (`elimination::do_eliminate`); the concession's action
/// boundary settles it as a draw that can't happen, which lets the surviving
/// sequences above it continue.
pub(crate) fn departed_draw_settles_with_parked_payment(
    state: &GameState,
    leaving: &std::collections::HashSet<PlayerId>,
) -> bool {
    draw_payment_is_parked(state)
        && state.pending_replacement.as_ref().is_some_and(|pending| {
            matches!(
                pending.proposed,
                crate::types::proposed_event::ProposedEvent::Draw { player_id, .. }
                    if leaving.contains(&player_id)
            )
        })
}

/// CR 104.3a + CR 118.12: retire a parked unless payment that a published
/// departure leaves unreconciled, because the concession's follow-up failed
/// (`engine::reject_or_publish_departure`).
/// Its replacement choice, the draw in flight and the owner go together, and
/// the active player (or the next player still in the game, CR 800.4j) gets
/// the priority window: the payment is neither completed nor failed, as a
/// staged payment's failed recovery is retired
/// (`payment_transaction::abandon_failed_recovery`).
pub(crate) fn retire_unreconcilable_parked_unless_payment(state: &mut GameState) {
    state.pending_replacement = None;
    super::replacement::abandon_post_replacement_continuation(state);
    state.pending_cost_move_resume = None;
    set_active_priority(state);
}

/// CR 117.2e + CR 800.4a: whether a parked unless payment has lost the prompt
/// it waited on: no replacement choice is parked for it. Under a Priority
/// result that is a payment a departure interrupted (the choice left with its
/// chooser), still owed its resume before any player may act.
pub(crate) fn parked_unless_payment_lost_its_prompt(state: &GameState) -> bool {
    state.pending_replacement.is_none()
        && matches!(
            state.pending_cost_move_resume,
            Some(PendingCostMoveResume::CounterAdditionUnlessPayment { .. })
        )
}

/// The most game-changing instructions one dispatch of a repeated draw payment
/// performs: one work slice. An engine work limit, not a rule: it sits far
/// above a library's cards (the payments a game produces end inside one
/// slice, at a fixed point or a game end) and keeps a replacement that creates
/// an object for every draw of an enormous count (Hullbreacher's Treasure)
/// from growing the board without bound inside one dispatch. The slice counts
/// instructions, not objects: effects that multiply what one instruction
/// creates (token doublers under Hullbreacher) multiply the objects of a
/// slice by the same factor, still a fixed bound per dispatch.
pub(crate) const WORK_SLICE_INSTRUCTIONS: u32 = 1_024;

/// CR 702.24a + CR 117.2e: the continuation prompt of a repeated draw payment
/// whose work slice ended with instructions still owed. It is derived from the
/// parked owner ([`PendingCostMoveResume::CounterAdditionUnlessPayment`] with a
/// repeated remainder), which keeps the exact owed cursor: the payer's
/// unless-payment prompt for the instructions still owed. Its only answer is to
/// continue ([`continue_repeated_draw_payment`]); the choice to pay was made
/// when the payment began.
pub(crate) fn payment_continuation_prompt(state: &GameState) -> Option<WaitingFor> {
    let Some(PendingCostMoveResume::CounterAdditionUnlessPayment {
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        unpaid_suffix: Some(suffix),
        ..
    }) = &state.pending_cost_move_resume
    else {
        return None;
    };
    let UnpaidCostRemainder::Repeated(owed) = &suffix.remainder else {
        return None;
    };
    Some(WaitingFor::UnlessPayment {
        player: suffix.payer,
        repeat: Some(owed.get()),
        cost: cost.clone(),
        pending_effect: pending_effect.clone(),
        trigger_event: trigger_event.clone(),
        effect_description: effect_description.clone(),
        remaining: remaining.clone(),
        // The choice to pay is already made; this continuation only finishes it.
        affected_object: None,
    })
}

/// Whether the game waits on a repeated draw payment's continuation prompt.
pub(crate) fn awaits_payment_continuation(state: &GameState) -> bool {
    payment_continuation_prompt(state).is_some_and(|prompt| prompt == state.waiting_for)
}

/// CR 605.3a + CR 117.1d + CR 608.2g: whether the open unless-payment prompt
/// asks for no mana: its cost includes no mana payment
/// (`costs::cost_asks_for_mana`): a sacrifice (Bellowing Mauler), life
/// (Dwarven Forge-Chanter's Ward—Pay 2 life), draws (Psychic Vortex's upkeep),
/// a cost that adds mana (Braid of Fire's upkeep), at the offer and at the
/// continuation of a repeated payment alike. A mana ability is activated with
/// priority or when a rule or effect asks for a mana payment; the payer of
/// such a cost has neither while the ability resolves. The one mana-window
/// authority of an unless payment: the tap preflight, the tap and activation
/// handlers and the legal-action lists (`ai_support::mana_action_player`) read
/// it. Every unless cost that asks for mana keeps its window. Taking back an
/// earlier tap (`UntapLandForMana`) activates nothing and is admitted at every
/// unless payment, as before. The branch choice and pick prompts of an unless
/// payment (CR 118.12a: `UnlessPaymentChooseCost`, `WardSacrificeChoice`,
/// `WardDiscardChoice`, `UnlessBounceChoice`) have no mana arm in the reducer,
/// the tap preflight or the legal-action lists, so they open no window.
pub(crate) fn unless_prompt_asks_for_no_mana(state: &GameState) -> bool {
    matches!(
        &state.waiting_for,
        WaitingFor::UnlessPayment { cost, .. } if !costs::cost_asks_for_mana(cost)
    )
}

/// CR 605.3a: refuse a mana action at an unless payment that asks for no mana
/// ([`unless_prompt_asks_for_no_mana`]). At the continuation of a repeated
/// payment the refusal also protects the owed cursor: a mana ability that
/// paused on a replacement choice would take the slot the cursor is parked in
/// (`GameState::pending_cost_move_resume`), after which the prompt would read
/// as a fresh choice.
pub(crate) fn refuse_mana_where_none_is_asked(state: &GameState) -> Result<(), EngineError> {
    if unless_prompt_asks_for_no_mana(state) {
        return Err(EngineError::InvalidAction(
            "CR 605.3a: this payment asks for no mana".to_string(),
        ));
    }
    Ok(())
}

/// CR 702.24a: answer a repeated draw payment's continuation prompt. "Partial
/// payments aren't allowed": part of the payment is performed, so declining is
/// not an answer; paying performs the next work slice of the owed instructions.
fn continue_repeated_draw_payment(
    state: &mut GameState,
    pay: bool,
    events: &mut Vec<GameEvent>,
) -> Result<ActionResult, EngineError> {
    if !pay {
        return Err(EngineError::InvalidAction(
            "CR 702.24a: a repeated payment already begun is completed; partial payments \
             aren't allowed"
                .to_string(),
        ));
    }
    let Some(PendingCostMoveResume::CounterAdditionUnlessPayment {
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        unpaid_suffix: Some(suffix),
        ..
    }) = state.pending_cost_move_resume.take()
    else {
        unreachable!("a continuation prompt is derived from its parked owner");
    };
    let UnpaidCostRemainder::Repeated(owed) = suffix.remainder else {
        unreachable!("a continuation prompt is derived from a repeated remainder");
    };
    let payment_event_start = events.len();
    let waiting_for = pay_repeated_draw_unless_cost(
        state,
        RepeatedDrawUnlessPayment {
            payer: suffix.payer,
            cost,
            pending_effect,
            trigger_event,
            effect_description,
            remaining,
        },
        owed,
        Some(payment_event_start),
        events,
    )?;
    Ok(action_result(events, waiting_for))
}

/// CR 603.2c: whether the action ended at a prompt inside an unless payment of
/// draws — a parked counter-addition payment whose cost draws (small or
/// repeated), or the prompt of a draw cost itself. These are the draw paths
/// whose resumed events the paused-exit collector queues; other unless
/// payments are not.
pub(crate) fn paused_in_draw_payment(state: &GameState) -> bool {
    let prompted = matches!(
        &state.waiting_for,
        WaitingFor::UnlessPayment { cost, .. } if costs::cost_includes_draw(cost)
    );
    draw_payment_is_parked(state) || prompted
}

/// CR 117.2e + CR 121.4: an unless payment of draws parked between its legs on
/// a replacement choice. Its payer is still paying inside a resolution, so a
/// draw from an empty library loses only at the next priority, after the
/// payment's later prompts.
pub(crate) fn draw_payment_is_parked(state: &GameState) -> bool {
    matches!(
        &state.pending_cost_move_resume,
        Some(PendingCostMoveResume::CounterAdditionUnlessPayment { cost, .. })
            if costs::cost_includes_draw(cost)
    )
}

/// CR 118.11: whether an instruction left the game exactly as it found it:
/// the same position by the comparison loop detection confirms a loop with
/// (`same_position`: every object's content and the live floating shields
/// included), with volatile counters normalized and the instruction's own
/// journal entries set aside.
fn instruction_changed_nothing(before: &GameState, after: &GameState) -> bool {
    let mut after = after.clone();
    after.resolved_rules_journal = before.resolved_rules_journal.clone();
    crate::types::game_state::same_position(
        &before.normalize_for_loop(),
        &after.normalize_for_loop(),
    )
}

/// CR 118.12 + CR 616.1: Complete an already-paid unless cost without entering
/// the cost authority again. Deferred life-payment substitutions use this
/// after their replacement post-effects finish, because the mana and life
/// components were committed before the replacement choice opened.
pub(crate) fn finish_successful_unless_payment(
    state: &mut GameState,
    pending_effect: Box<crate::types::game_state::PendingUnlessEffect>,
    trigger_event: &Option<GameEvent>,
    events: &mut Vec<GameEvent>,
    payment_event_start: Option<usize>,
) -> Result<WaitingFor, EngineError> {
    // Un-card (no CR entry): a completed payment retires its timed spoken
    // instance; nothing may keep counting sayings for a closed prompt.
    state.say_payment = None;
    // CR 118.12: a completed successful payment owns this result even when
    // a previous instruction failed. Clear before every child/no-child route.
    let boundary = state.resolution_stack.capture_child_boundary();
    let mut pending_effect = pending_effect;
    let mut report = pending_effect.terminal_report.take();
    state.cost_payment_failed_flag = false;
    clear_echo_due_for_echo_payment(state, &pending_effect);
    // Consume this prompt before the child starts: an unchanged old prompt is
    // not a pause, while a new inner unless payment must retain its authority.
    if matches!(
        state.waiting_for,
        WaitingFor::UnlessPayment { .. } | WaitingFor::UnlessPaymentChooseCost { .. }
    ) {
        set_active_priority(state);
    }
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&pending_effect.effect),
        source_id: pending_effect.source_id,
        subject: None,
    });

    let mut post_action_event_start = None;
    // CR 603.2c: scan contract. Without a paid successor, the payment's own
    // events are scanned from `payment_event_start`. With one, the scan starts
    // at the successor's events: no printed unless cost both pays by drawing
    // and has an "if they do" rider (Psychic Vortex's draw cost guards a
    // sacrifice with no successor), so draw-owned payment events never sit
    // before a successor's range.
    // CR 118.12 + CR 118.12a: "[Effect] unless [player] pays [cost]. If they
    // do, [alternative]." A paid cost suppresses the primary effect and runs
    // an `IfAPlayerDoes` alternative outcome.
    // CR 608.2c: independent siblings also run; each condition evaluates the
    // paid context normally. A dependent continuation that does not read the
    // payment's outcome is a resolution step of the suppressed head, so it
    // stays off together with the steps below it, and the walk resumes at the
    // next independent instruction printed after them.
    let paid_successor = pending_effect.sub_ability.as_deref().and_then(|sub| {
        if sub.sub_link == SubAbilityLink::SequentialSibling
            || sub
                .condition
                .as_ref()
                .is_some_and(payment_outcome_condition)
        {
            Some(sub)
        } else {
            effects::next_independent_instruction(sub.sub_ability.as_deref())
        }
    });
    if let Some(sub) = paid_successor {
        let mut sub_resolved = sub.clone();
        if sub_resolved.targets.is_empty() {
            sub_resolved.mirror_targets_from(&pending_effect);
        }
        sub_resolved.context = pending_effect.context.clone();
        sub_resolved.context.optional_effect_performed = true;
        post_action_event_start = Some(resolve_ability_chain_for_unless_payment(
            state,
            &sub_resolved,
            events,
            trigger_event,
            None,
        )?);
        if sub.sub_link == SubAbilityLink::SequentialSibling
            && !matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            if let Some(report) = report.take() {
                report.after_unless_instruction(state, boundary, events);
            }
            let default_wf = state.waiting_for.clone();
            let next = engine_priority::run_post_action_pipeline_from(
                state,
                events,
                post_action_event_start.expect("paid child event range"),
                &default_wf,
                false,
                false,
            )?;
            state.set_waiting_for(next);
            return Ok(state.waiting_for.clone());
        }
    }

    if let Some(report) = report {
        report.after_unless_instruction(state, boundary, events);
    }
    resume_pending_continuation_if_priority(state, events)?;
    if let Some(event_start) = post_action_event_start {
        let default_wf = state.waiting_for.clone();
        let next = engine_priority::run_post_action_pipeline_from(
            state,
            events,
            event_start,
            &default_wf,
            false,
            false,
        )?;
        state.set_waiting_for(next);
    } else if let Some(payment_start) = payment_event_start {
        if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            let default_wf = state.waiting_for.clone();
            let next = engine_priority::run_post_action_pipeline_from(
                state,
                events,
                payment_start,
                &default_wf,
                false,
                false,
            )?;
            state.set_waiting_for(next);
        }
    }
    Ok(state.waiting_for.clone())
}

/// CR 118.12 + CR 605.3b + CR 616.1: Continue an unless payment after its
/// leading mana component was committed and a Phyrexian-style life replacement
/// finished. The exact suffix remains a payment, not a completed unless cost.
///
/// CR 118.12: a latched resume by rule. It re-enters `handle_unless_payment`
/// with the suffix after the paid mana prefix of the whole unless cost. That
/// function's entry re-check and the authority's fresh entry ask the same
/// CR 614.17b question, which can answer `true` only for a draw or counter leg.
/// No admitted unless cost puts a draw leg after a mana leaf
/// (`supports_deterministic_effect_cost_payment`), and no printed or
/// `expand_per_counter`-synthesized mana-led unless cost carries a counter leg,
/// so fresh and latched coincide on every shape that reaches here.
#[allow(clippy::too_many_arguments)]
pub(crate) fn continue_unless_payment_after_paid_mana_prefix(
    state: &mut GameState,
    player: PlayerId,
    cost: AbilityCost,
    pending_effect: Box<crate::types::game_state::PendingUnlessEffect>,
    trigger_event: Option<GameEvent>,
    effect_description: Option<String>,
    remaining: Vec<PlayerId>,
    affected_object: Option<ObjectId>,
    repeat: Option<u32>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let waiting_for = WaitingFor::UnlessPayment {
        player,
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        affected_object,
        repeat,
    };
    let result = handle_unless_payment(state, waiting_for, true, events)?;
    events.extend(result.events);
    Ok(result.waiting_for)
}

fn resolve_ability_chain_for_unless_payment(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
    trigger_event: &Option<GameEvent>,
    payment_choice: Option<AutoMayChoice>,
) -> Result<usize, EngineError> {
    let events_before = events.len();
    let previous_trigger_event = state.current_trigger_event.clone();
    state.current_trigger_event = trigger_event.clone();
    let result = match payment_choice {
        Some(AutoMayChoice::Decline) => {
            effects::resolve_unpaid_unless_ability_chain(state, ability, events, 0)
        }
        None | Some(AutoMayChoice::Accept) => {
            effects::resolve_ability_chain(state, ability, events, 0)
        }
    };
    state.current_trigger_event = previous_trigger_event;
    result.map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
    Ok(events_before)
}

/// Identify this payment's consumers; the normal evaluator still decides truth.
///
/// Exhaustive, with no wildcard: a new condition or outcome signal needs a
/// deliberate decision about whether it reads the payment's outcome.
pub(crate) fn payment_outcome_condition(condition: &AbilityCondition) -> bool {
    use crate::types::ability::EffectOutcomeSignal;

    match condition {
        // CR 118.12a + CR 608.2c: "If they do" reads whether the unless cost
        // was paid, through the optional-effect-performed signal.
        AbilityCondition::EffectOutcome { signal } => match signal {
            EffectOutcomeSignal::OptionalEffectPerformed => true,
            EffectOutcomeSignal::CurrentScopeSucceeded
            | EffectOutcomeSignal::Guessed { .. }
            | EffectOutcomeSignal::RevealUntilMatched
            // CR 608.2c: the repeat directive reads this pass's repeat
            // request, not whether a cost was paid.
            | EffectOutcomeSignal::RepeatDirectiveReached
            // CR 608.2c: a saved PutAtLibraryPosition arrival reads the
            // placement's own delivery result, not whether a cost was paid.
            | EffectOutcomeSignal::PutAtLibraryPositionArrived => false,
        },
        AbilityCondition::Not { condition } => payment_outcome_condition(condition),
        AbilityCondition::And { conditions } | AbilityCondition::Or { conditions } => {
            conditions.iter().any(payment_outcome_condition)
        }
        AbilityCondition::TriggerEventTargetDamagedBySourceThisTurn
        | AbilityCondition::TriggerEventTargetExploitedBySource
        | AbilityCondition::AdditionalCostPaid { .. }
        | AbilityCondition::AdditionalCostPaidInstead
        | AbilityCondition::AlternativeManaCostPaid
        | AbilityCondition::EventOutcomeWon
        | AbilityCondition::CoinFlipOutcome { .. }
        | AbilityCondition::WhenYouDo
        | AbilityCondition::WasCast { .. }
        | AbilityCondition::CastDuringPhase { .. }
        | AbilityCondition::CurrentPhaseIs { .. }
        | AbilityCondition::CastTimingPermission { .. }
        | AbilityCondition::ManaColorSpent { .. }
        | AbilityCondition::RevealedHasCardType { .. }
        | AbilityCondition::ObjectsShareQuality { .. }
        | AbilityCondition::TargetSharesNameWithOtherExiledThisWay { .. }
        | AbilityCondition::SourceEnteredThisTurn
        | AbilityCondition::CastVariantPaid { .. }
        | AbilityCondition::CastVariantPaidInstead { .. }
        | AbilityCondition::QuantityCheck { .. }
        | AbilityCondition::QuantityQuality { .. }
        | AbilityCondition::PreviousEffectAmount { .. }
        | AbilityCondition::HasMaxSpeed
        | AbilityCondition::IsMonarch
        | AbilityCondition::IsInitiative
        | AbilityCondition::HasCityBlessing
        | AbilityCondition::HasEnduringStory
        | AbilityCondition::ControlsCommander { .. }
        | AbilityCondition::DiscardedCardMatchesFilter { .. }
        | AbilityCondition::IsRingBearer
        | AbilityCondition::CompletedDungeon { .. }
        | AbilityCondition::TargetHasKeywordInstead { .. }
        | AbilityCondition::TargetMatchesFilter { .. }
        | AbilityCondition::HasObjectTarget
        | AbilityCondition::TriggeringSpellTargetsFilter { .. }
        | AbilityCondition::SourceMatchesFilter { .. }
        | AbilityCondition::PostReplacementDamageSourceMatchesFilter { .. }
        | AbilityCondition::ZoneChangeObjectMatchesFilter { .. }
        | AbilityCondition::ControllerControlsMatching { .. }
        | AbilityCondition::ControllerControlledMatchingAsCast { .. }
        | AbilityCondition::IsYourTurn
        | AbilityCondition::WasStartingPlayer { .. }
        | AbilityCondition::PlayerAttackedPlayer { .. }
        | AbilityCondition::SpellCastWithVariantThisTurn { .. }
        | AbilityCondition::FirstCombatPhaseOfTurn
        | AbilityCondition::FirstEndStepOfTurn
        | AbilityCondition::ZoneChangedThisWay { .. }
        | AbilityCondition::CostPaidObjectMatchesFilter { .. }
        | AbilityCondition::SourceIsTapped
        | AbilityCondition::SourceAttachedToCreature
        | AbilityCondition::ConditionInstead { .. }
        | AbilityCondition::DayNightIsNeither
        | AbilityCondition::DayNightIs { .. }
        | AbilityCondition::AbilityUseCountThisTurn { .. }
        | AbilityCondition::SourceLacksKeyword { .. }
        | AbilityCondition::ScopedPlayerMatches { .. }
        | AbilityCondition::ChosenLabelIs { .. } => false,
    }
}

fn clear_echo_due_for_echo_payment(
    state: &mut GameState,
    pending_effect: &crate::types::ability::ResolvedAbility,
) {
    let is_echo_sacrifice = matches!(
        &pending_effect.effect,
        Effect::Sacrifice {
            target: TargetFilter::SelfRef,
            ..
        }
    );
    if !is_echo_sacrifice {
        return;
    }

    if let Some(obj) = state.objects.get_mut(&pending_effect.source_id) {
        if obj.echo_due && obj.keywords.iter().any(|kw| matches!(kw, Keyword::Echo(_))) {
            obj.echo_due = false;
        }
    }
}

pub(super) fn handle_unless_payment_tap_land_for_mana(
    state: &mut GameState,
    waiting_for: WaitingFor,
    selection: &ManaSourceSelection,
    payment_mode: CastPaymentMode,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    refuse_mana_where_none_is_asked(state)?;
    let WaitingFor::UnlessPayment {
        player,
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        affected_object,
        repeat,
    } = waiting_for
    else {
        return Err(EngineError::InvalidAction(
            "Not waiting for unless payment".to_string(),
        ));
    };

    let events_before = events.len();
    let waiting_for = handle_tap_land_for_mana(
        state,
        player,
        selection,
        payment_mode,
        crate::types::game_state::ManaAbilityResume::UnlessPayment {
            outer_player: Some(player),
            cost: Box::new(cost.clone()),
            pending_effect: pending_effect.clone(),
            trigger_event: trigger_event.clone(),
            effect_description: effect_description.clone(),
            remaining: remaining.clone(),
            affected_object,
            repeat,
        },
        events,
    )?;
    // CR 605.4a: Triggered mana abilities coupled to a semantic land tap
    // resolve inline even while an unless payment owns the waiting state.
    super::triggers::resolve_tap_mana_triggers_inline(state, events, events_before);
    Ok(waiting_for)
}

pub(super) fn handle_unless_payment_untap_land_for_mana(
    state: &mut GameState,
    waiting_for: WaitingFor,
    object_id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let WaitingFor::UnlessPayment {
        player,
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        affected_object,
        repeat,
    } = waiting_for
    else {
        return Err(EngineError::InvalidAction(
            "Not waiting for unless payment".to_string(),
        ));
    };

    handle_untap_land_for_mana(state, player, object_id, events)?;
    Ok(WaitingFor::UnlessPayment {
        player,
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        affected_object,
        repeat,
    })
}

pub(super) fn handle_unless_payment_activate_ability(
    state: &mut GameState,
    waiting_for: WaitingFor,
    source_id: ObjectId,
    ability_index: usize,
    payment_mode: CastPaymentMode,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    refuse_mana_where_none_is_asked(state)?;
    let WaitingFor::UnlessPayment {
        player,
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        affected_object,
        repeat,
    } = waiting_for
    else {
        return Err(EngineError::InvalidAction(
            "Not waiting for unless payment".to_string(),
        ));
    };

    let object = state
        .objects
        .get(&source_id)
        .ok_or_else(|| EngineError::InvalidAction("Object not found".to_string()))?;
    if ability_index >= object.abilities.len()
        || !mana_abilities::is_mana_ability(&object.abilities[ability_index])
    {
        return Err(EngineError::ActionNotAllowed(
            "Only mana abilities can be activated during unless payment".to_string(),
        ));
    }

    let ability_def = object.abilities[ability_index].clone();
    // CR 605.3b + CR 118.12: propagate the activation's OWN returned wait. A
    // colour choice, a hybrid mana-sub-cost choice, or the completed-frame
    // seam's whitelisted pause is raised by return value, not by writing
    // `state.waiting_for`; reading the field back therefore silently dropped
    // those prompts and left the unless payment reprompted with the interactive
    // step never taken. Every pause that DOES write the field (a replacement
    // choice) returns the same value it wrote, so this is a strict improvement.
    // CR 605.3a + CR 118.12a: an unless cost asks for a mana payment; a mana
    // ability activated to pay it is its own activation whose mana cost the
    // player may direct.
    mana_abilities::activate_mana_ability_with_payment_mode(
        state,
        source_id,
        player,
        ability_index,
        &ability_def,
        events,
        crate::types::game_state::ManaAbilityResume::UnlessPayment {
            outer_player: Some(player),
            cost: Box::new(cost),
            pending_effect,
            trigger_event,
            effect_description,
            remaining,
            affected_object,
            repeat,
        },
        None,
        payment_mode,
    )
}

/// CR 605.3a + CR 608.2d: the single predicate for "this optional effect pays
/// mana". A `WaitingFor::OptionalEffectChoice` prompt whose parked
/// `OptionalEffectFrame` resolves a single `Effect::PayCost` that asks for mana
/// (Extort's "you may pay {W/B}. If you do, ...", Mentor of the Meek, the
/// Decree of Justice class) admits mana abilities at its offer; every other
/// "you may X" prompt ("you may draw a card") asks for no mana and refuses
/// them. Gates the action preflight (`mana_sources::preflight_tap_land_action`),
/// the grouped board legal-action map (`ai_support::mana_action_player`), and
/// the mana-ability dispatch arms below.
///
/// Scope note: only the single-cost `OptionalEffectFrame` shape is covered.
/// Two sibling prompt shapes of the same "may pay {cost}" class are
/// intentionally deferred — a `ResolutionOptionalPaymentChoice` root (an
/// optional `PayCost { OneOf { .. } }` whose branches include a mana cost) and
/// a `RepeatedOptionalPayment` frame (a repeated optional payment, CR 603.12a)
/// park different frames and are not gated here; both still auto-select mana
/// on accept. Extend this predicate and its three gated sites together when
/// either sibling gains a mana window.
pub(crate) fn optional_effect_pays_mana(state: &GameState) -> bool {
    matches!(&state.waiting_for, WaitingFor::OptionalEffectChoice { .. })
        && state.active_optional_effect_frame().is_some_and(|frame| {
            matches!(
                &frame.ability.effect,
                Effect::PayCost { cost, .. } if costs::cost_asks_for_mana(cost)
            )
        })
}

/// CR 605.3a: refuse a mana action at an optional-effect prompt whose "may"
/// does not pay mana ([`optional_effect_pays_mana`]).
fn refuse_mana_outside_optional_effect_payment(state: &GameState) -> Result<(), EngineError> {
    if matches!(&state.waiting_for, WaitingFor::OptionalEffectChoice { .. })
        && !optional_effect_pays_mana(state)
    {
        return Err(EngineError::InvalidAction(
            "CR 605.3a: this optional effect asks for no mana".to_string(),
        ));
    }
    Ok(())
}

/// CR 608.2d: the `ManaAbilityResume::OptionalEffectPayment` root a mana
/// ability activated at the live optional-effect offer parks, with the offer's
/// player. It carries the prompt's fields verbatim, so the completed ability
/// returns to the exact offer through `mana_abilities::resume_waiting_for`,
/// the single restoration authority. The resolution authority stays in the
/// parked `OptionalEffectFrame` on the resolution stack.
fn optional_effect_payment_resume(
    waiting_for: WaitingFor,
) -> Result<(PlayerId, crate::types::game_state::ManaAbilityResume), EngineError> {
    let WaitingFor::OptionalEffectChoice {
        player,
        decision_subject_id,
        source_id,
        source_display_name,
        description,
        may_trigger_key,
        same_card_may_trigger_choice_available,
    } = waiting_for
    else {
        return Err(EngineError::InvalidAction(
            "Not waiting for an optional effect choice".to_string(),
        ));
    };
    Ok((
        player,
        crate::types::game_state::ManaAbilityResume::OptionalEffectPayment {
            player,
            decision_subject_id,
            source_id,
            source_display_name,
            description,
            may_trigger_key,
            same_card_may_trigger_choice_available,
        },
    ))
}

/// CR 605.3a + CR 608.2d: a mana ability activated while an optional
/// "you may pay {cost}" decision is pending. The tap builds the payer's pool;
/// the prompt survives it and the payment is spent from that pool when the
/// player answers.
pub(super) fn handle_optional_effect_payment_tap_land_for_mana(
    state: &mut GameState,
    waiting_for: WaitingFor,
    selection: &ManaSourceSelection,
    payment_mode: CastPaymentMode,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    refuse_mana_outside_optional_effect_payment(state)?;
    let (player, resume) = optional_effect_payment_resume(waiting_for)?;

    let events_before = events.len();
    let waiting_for =
        handle_tap_land_for_mana(state, player, selection, payment_mode, resume, events)?;
    hand_offer_prompt_to_mana_ability_child(state, &waiting_for);
    // CR 605.4a: Triggered mana abilities coupled to a semantic land tap
    // resolve inline even while an optional-effect prompt owns the waiting
    // state.
    super::triggers::resolve_tap_mana_triggers_inline(state, events, events_before);
    Ok(waiting_for)
}

/// CR 605.3b: Reverse a manual land tap made during an optional-effect
/// payment window; the prompt survives the undo.
pub(super) fn handle_optional_effect_payment_untap_land_for_mana(
    state: &mut GameState,
    waiting_for: WaitingFor,
    object_id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    refuse_mana_outside_optional_effect_payment(state)?;
    let (player, resume) = optional_effect_payment_resume(waiting_for)?;

    handle_untap_land_for_mana(state, player, object_id, events)?;
    Ok(mana_abilities::resume_waiting_for(player, resume))
}

/// CR 605.3a + CR 608.2d: activate a mana ability while an optional
/// "you may pay {cost}" decision is pending. Only mana abilities are
/// accepted; the prompt survives the activation and the payment is spent
/// from the built pool when the player answers.
pub(super) fn handle_optional_effect_payment_activate_ability(
    state: &mut GameState,
    waiting_for: WaitingFor,
    mana_source_id: ObjectId,
    ability_index: usize,
    payment_mode: CastPaymentMode,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    refuse_mana_outside_optional_effect_payment(state)?;
    let (player, resume) = optional_effect_payment_resume(waiting_for)?;

    let object = state
        .objects
        .get(&mana_source_id)
        .ok_or_else(|| EngineError::InvalidAction("Object not found".to_string()))?;
    if ability_index >= object.abilities.len()
        || !mana_abilities::is_mana_ability(&object.abilities[ability_index])
    {
        return Err(EngineError::ActionNotAllowed(
            "Only mana abilities can be activated during an optional effect choice".to_string(),
        ));
    }

    let ability_def = object.abilities[ability_index].clone();
    let waiting_for = mana_abilities::activate_mana_ability_with_payment_mode(
        state,
        mana_source_id,
        player,
        ability_index,
        &ability_def,
        events,
        resume,
        None,
        payment_mode,
    )?;
    hand_offer_prompt_to_mana_ability_child(state, &waiting_for);
    Ok(waiting_for)
}

/// CR 605.3a + CR 608.2d: after a mana ability activated at an optional
/// "you may pay {cost}" offer returns, decide who owns the live prompt. An
/// ability that completed synchronously has already restored the offer, so the
/// frame keeps it. One that asks its own question (an any-color source's
/// `ChooseManaColor`, its own `ManaAbilityManaPayment` window, a paused cost
/// move) owns the prompt until its root completes or is cancelled; that root
/// hands the offer back to the frame
/// (`mana_abilities::restore_optional_effect_offer`). Set only after the
/// activation succeeded, so a refused activation leaves the frame untouched.
fn hand_offer_prompt_to_mana_ability_child(state: &mut GameState, waiting_for: &WaitingFor) {
    let owner = match waiting_for {
        WaitingFor::OptionalEffectChoice { .. } => OptionalEffectPromptOwner::Frame,
        _ => OptionalEffectPromptOwner::ManaAbility,
    };
    state.set_optional_effect_prompt_owner(owner, waiting_for);
}

/// CR 800.4f + CR 605.3a + CR 608.2g: a payer who leaves the game while a mana
/// ability they activated at a "you may pay {cost}" offer is asking its own
/// question (an any-color source's `ChooseManaColor`, its own
/// `ManaAbilityManaPayment` window, a cost selection) can neither finish that
/// activation nor answer the offer, and "that cost is not paid". Retire the
/// child activation and hand the live offer back to its frame
/// (`mana_abilities::restore_optional_effect_offer`, the same restoration a
/// completed or cancelled activation uses), so the departure reconcilers that
/// answer a departed chooser's open offer as a decline
/// (`elimination::settle_departed_optional_effect_choice_after_departure`,
/// `engine_resolution_choices::settle_departed_seat_optional_offer_after_departure`)
/// settle it exactly as they settle an offer the payer left at. Without it the
/// generic dead-actor repoint gives priority over the stranded frame and the
/// surviving controller's "if the player doesn't" rider never runs.
///
/// The activation is found wherever it is parked
/// ([`optional_offer_activation_root`]): the live prompt itself, a triggered
/// mana ability it raised (Kinnan, Bonder Prodigy's colour choice, CR 605.4a),
/// or one of its cost payments paused at a replacement choice (CR 616.1).
///
/// A no-op unless the active offer's prompt is owned by a mana ability whose
/// activation is rooted at this offer, and its payer has left. Runs after the
/// departure sweep and before those reconcilers.
pub(crate) fn return_departed_payer_to_optional_offer(state: &mut GameState) {
    let Some((carrier, root)) =
        optional_offer_activation_root(state).map(|(carrier, root)| (carrier, root.clone()))
    else {
        return;
    };
    let ManaAbilityResume::OptionalEffectPayment { player, .. } = root else {
        return;
    };
    if super::players::is_alive(state, player) {
        return;
    }
    // CR 800.4f: retire the departed payer's unfinished activation and return
    // the offer to its frame, so the departure handler answers it as a decline.
    // What happens to the mana source itself is the departure sweep's call
    // (CR 800.4a), since a source the payer controlled may have another owner.
    match carrier {
        OfferActivationCarrier::LivePrompt => {}
        OfferActivationCarrier::TriggeredMana => {
            super::triggers::retire_triggered_mana_carrier(state);
        }
        OfferActivationCarrier::TriggeredManaOverCostMove => {
            super::triggers::retire_triggered_mana_carrier(state);
            state.pending_cost_move_resume = None;
        }
        OfferActivationCarrier::CostMove => {
            state.pending_cost_move_resume = None;
            retire_paused_replacement_choice(state);
        }
        OfferActivationCarrier::DeferredLife => {
            state.pending_deferred_life_cost_resume = None;
            retire_paused_replacement_choice(state);
        }
    }
    let offer = mana_abilities::restore_optional_effect_offer(state, player, root);
    state.set_waiting_for(offer);
}

pub(super) fn optional_offer_owns_live_mana_prompt(state: &GameState) -> bool {
    matches!(
        optional_offer_activation_root(state),
        Some((
            OfferActivationCarrier::LivePrompt,
            ManaAbilityResume::OptionalEffectPayment { .. }
        ))
    )
}

/// CR 616.1: the replacement choice a retired activation's cost payment was
/// paused on has no event left to modify; a departure reconciler may already
/// have torn it down.
fn retire_paused_replacement_choice(state: &mut GameState) {
    if matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
        state.pending_replacement = None;
        state.replacement_may_cost_paused = false;
    }
}

/// Where the mana ability activated at the active optional offer is parked
/// while it is not finished ([`optional_offer_activation_root`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OfferActivationCarrier {
    /// CR 605.3a: the live prompt continues the activation itself — its colour
    /// choice, its own mana payment window, a cost selection.
    LivePrompt,
    /// CR 605.4a: the activation completed and a triggered mana ability it
    /// raised is paused on its own question
    /// (`GameState::pending_triggered_mana_resume`).
    TriggeredMana,
    /// CR 605.4a + CR 605.3b: as [`Self::TriggeredMana`], raised by a nested
    /// sub-cost whose enclosing activation is parked in
    /// `GameState::pending_cost_move_resume`.
    TriggeredManaOverCostMove,
    /// CR 605.3b + CR 616.1: one of the activation's cost moves (a sacrifice,
    /// a discard) is paused at a replacement choice.
    CostMove,
    /// CR 119.4 + CR 616.1: the activation's life payment is paused at a
    /// replacement choice (`GameState::pending_deferred_life_cost_resume`).
    DeferredLife,
}

/// CR 605.3a + CR 605.4a + CR 616.1: the outermost resume root of the
/// unfinished mana ability the live state continues, with the carrier that
/// holds it. Read in the order the carriers nest: a paused triggered mana
/// ability owns the live prompt over the frame that raised it, then the live
/// prompt's own activation, then a cost payment parked at a replacement choice.
/// For a mana ability activated at an optional "you may pay {cost}" offer, the
/// root is that offer's `ManaAbilityResume::OptionalEffectPayment`.
fn optional_offer_activation_root(
    state: &GameState,
) -> Option<(OfferActivationCarrier, &ManaAbilityResume)> {
    use crate::types::game_state::{
        DeferredLifeCostResume, ManaChoiceContext, ManaTriggerFixedPointResume,
    };
    let frame = state.active_optional_effect_frame()?;
    if frame.prompt_owner != OptionalEffectPromptOwner::ManaAbility {
        return None;
    }
    if let Some(carrier) = state.pending_triggered_mana_resume.as_deref() {
        return match &carrier.outer_resume {
            ManaTriggerFixedPointResume::Root { resume, .. } => Some((
                OfferActivationCarrier::TriggeredMana,
                outermost_mana_root(resume),
            )),
            ManaTriggerFixedPointResume::ColorChoice(choice) => match &choice.context {
                ManaChoiceContext::ManaAbility(pending) => Some((
                    OfferActivationCarrier::TriggeredMana,
                    outermost_suspended_root(pending),
                )),
                ManaChoiceContext::ResolvingEffect(_) => None,
            },
            ManaTriggerFixedPointResume::RecipientChoice(choice) => Some((
                OfferActivationCarrier::TriggeredMana,
                outermost_suspended_root(&choice.pending),
            )),
            ManaTriggerFixedPointResume::Parent => parked_cost_move_mana_root(state)
                .map(|root| (OfferActivationCarrier::TriggeredManaOverCostMove, root)),
        };
    }
    if let Some(pending) = state.waiting_for.continued_mana_ability() {
        return Some((
            OfferActivationCarrier::LivePrompt,
            outermost_suspended_root(pending),
        ));
    }
    if let Some(root) = parked_cost_move_mana_root(state) {
        return Some((OfferActivationCarrier::CostMove, root));
    }
    match state.pending_deferred_life_cost_resume.as_ref() {
        Some(DeferredLifeCostResume::ManaRoot { resume, .. }) => Some((
            OfferActivationCarrier::DeferredLife,
            outermost_mana_root(resume),
        )),
        _ => None,
    }
}

/// CR 605.3a: the root of a mana ability activated inside another mana
/// ability's own payment window is the outer activation's root.
fn outermost_mana_root(resume: &ManaAbilityResume) -> &ManaAbilityResume {
    match resume {
        ManaAbilityResume::ManaAbilityManaPayment {
            pending_mana_ability,
        } => outermost_suspended_root(pending_mana_ability),
        resume => resume,
    }
}

fn outermost_suspended_root(
    pending: &crate::types::game_state::PendingManaAbility,
) -> &ManaAbilityResume {
    &pending.suspended_chain().last().unwrap_or(pending).resume
}

/// CR 605.3b + CR 616.1: the root of a mana ability whose cost move is parked
/// — the outermost suspended parent's resume, which a pause promotes into
/// place (`mana_abilities::promote_cost_move_resume_chain`).
fn parked_cost_move_mana_root(state: &GameState) -> Option<&ManaAbilityResume> {
    let Some(PendingCostMoveResume::ManaAbilityPayment { pending, cursor }) =
        state.pending_cost_move_resume.as_ref()
    else {
        return None;
    };
    let (mut pending, mut cursor) = (pending.as_ref(), cursor);
    while let Some(parent) = cursor.parent.as_deref() {
        pending = parent.pending.as_ref();
        cursor = &parent.cursor;
    }
    Some(outermost_suspended_root(pending))
}

pub(super) fn handle_ward_discard_choice(
    state: &mut GameState,
    waiting_for: WaitingFor,
    chosen: Vec<ObjectId>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if let WaitingFor::WardDiscardChoice {
        player,
        pending_effect,
        ..
    } = &waiting_for
    {
        if effects::simultaneous_unless::binds(state, *player, pending_effect.source_id) {
            return answer_simultaneous_unless_pick(state, &waiting_for, &chosen, events);
        }
    }
    let WaitingFor::WardDiscardChoice {
        player,
        cards: legal_cards,
        pending_effect,
        remaining,
        filter,
        trigger_event,
    } = waiting_for
    else {
        return Err(EngineError::InvalidAction(
            "Not waiting for ward discard choice".to_string(),
        ));
    };

    if chosen.len() != 1 || !legal_cards.contains(&chosen[0]) {
        return Err(EngineError::InvalidAction(
            "Must select exactly one card to discard".to_string(),
        ));
    }

    if crate::game::scoped_unless_poll::owns_prompt(state, player, pending_effect.source_id) {
        return crate::game::scoped_unless_poll::record_discard_pick(
            state,
            player,
            chosen[0],
            remaining,
            filter,
            pending_effect,
            events,
        );
    }

    let object = state
        .objects
        .get(&chosen[0])
        .filter(|card| card.zone == Zone::Hand && card.owner == player)
        .ok_or_else(|| {
            EngineError::InvalidAction("Discard choice is no longer in the payer's hand".into())
        })?;
    let member = crate::types::identifiers::ObjectIncarnationRef::from_object(object);
    let trigger_event = trigger_event.or_else(|| {
        state
            .resolving_stack_entry
            .as_ref()
            .filter(|entry| entry.source_id == pending_effect.source_id)
            .and_then(|entry| match &entry.kind {
                crate::types::game_state::StackEntryKind::TriggeredAbility {
                    trigger_event,
                    ..
                } => trigger_event.clone(),
                _ => None,
            })
            .or_else(|| state.current_trigger_event.clone())
    });
    let payment = crate::types::game_state::ChosenDiscardUnlessPaymentResume {
        payer: player,
        member,
        remaining,
        filter,
        trigger_event,
        pending_effect,
    };
    if let effects::discard::DiscardOutcome::NeedsReplacementChoice(choice_player) =
        effects::discard::complete_discard_to_graveyard(
            state,
            member.object_id,
            player,
            Some(payment.pending_effect.source_id),
            None,
            std::collections::HashSet::new(),
            events,
        )
    {
        // CR 616.1: this member is already submitted. Only its replacement
        // handback may finish this installment of the chosen discard cost.
        state.pending_cost_move_resume = Some(PendingCostMoveResume::ChosenDiscardUnlessPayment(
            Box::new(payment),
        ));
        costs::pause_cost_payment_for_replacement_choice(state, choice_player);
        return Ok(state.waiting_for.clone());
    }
    finish_chosen_discard_payment(state, payment, events)
}

fn finish_chosen_discard_payment(
    state: &mut GameState,
    payment: crate::types::game_state::ChosenDiscardUnlessPaymentResume,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let crate::types::game_state::ChosenDiscardUnlessPaymentResume {
        payer,
        pending_effect,
        remaining,
        filter,
        trigger_event,
        ..
    } = payment;
    if remaining > 1 {
        // CR 118.3 + CR 702.24a: do not offer a choice which can no longer
        // pay the rest of this cost. Previously paid members stay spent.
        let cards = crate::game::casting::find_eligible_discard_targets(
            state,
            payer,
            pending_effect.source_id,
            pending_effect.context.granting_object,
            filter.as_ref(),
        );
        if cards.len() < (remaining - 1) as usize {
            return settle_unless_selection_unpaid(
                state,
                payer,
                pending_effect,
                trigger_event,
                events,
            );
        }
        state.set_waiting_for(WaitingFor::WardDiscardChoice {
            player: payer,
            cards,
            pending_effect,
            remaining: remaining - 1,
            filter,
            trigger_event,
        });
        return Ok(state.waiting_for.clone());
    }

    set_active_priority(state);
    finish_successful_unless_payment(state, pending_effect, &trigger_event, events, None)
}

/// CR 118.11 + CR 701.9a: a redirected card can pay the discard cost, but
/// only its own completed hand departure is a discard occurrence.
pub(super) fn resume_chosen_discard_unless_payment(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    boundary: CostMoveDrainBoundary,
) -> Result<WaitingFor, EngineError> {
    let Some(PendingCostMoveResume::ChosenDiscardUnlessPayment(payment)) =
        state.pending_cost_move_resume.take()
    else {
        return Err(EngineError::InvalidAction(
            "Missing chosen discard payment".into(),
        ));
    };
    if state.game_end.is_some() {
        return Ok(state.waiting_for.clone());
    }
    if !super::players::is_alive(state, payment.payer) {
        return settle_unless_selection_unpaid(
            state,
            payment.payer,
            payment.pending_effect,
            payment.trigger_event,
            events,
        );
    }
    match boundary {
        CostMoveDrainBoundary::ReplacementDelivered { action_event_start } => {
            let destination = events[action_event_start..]
                .iter()
                .find_map(|event| match event {
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Hand),
                        to,
                        record,
                    } if *object_id == payment.member.object_id
                        && record.departure == crate::types::game_state::ZoneDeparture::Moved
                        && record
                            .trigger_source_context
                            .as_ref()
                            .is_some_and(|ctx| ctx.identity.reference == payment.member) =>
                    {
                        Some(*to)
                    }
                    _ => None,
                });
            if let Some(destination) = destination {
                effects::discard::record_unframed_discard(
                    state,
                    payment.member.object_id,
                    payment.payer,
                    Some(payment.pending_effect.source_id),
                    Some(destination),
                    events,
                );
            }
        }
        CostMoveDrainBoundary::ReplacementPrevented { .. } => {}
        CostMoveDrainBoundary::ReplacementAbandoned { .. } => {
            return settle_unless_selection_unpaid(
                state,
                payment.payer,
                payment.pending_effect,
                payment.trigger_event,
                events,
            );
        }
        CostMoveDrainBoundary::PriorityBoundary => {
            return Err(EngineError::InvalidAction(
                "Chosen discard requires its replacement handback".into(),
            ));
        }
    };
    finish_chosen_discard_payment(state, *payment, events)
}

/// What paying a selection unless cost asks of its payer.
pub(crate) enum UnlessSelectionPrep {
    /// The payer chooses the objects through this prompt.
    Prompt(Box<WaitingFor>),
    /// The count resolved to zero, so the cost is paid with nothing to discard.
    ZeroDiscard,
    /// CR 701.9b: the game picks the cards; the payer makes no choice.
    RandomDiscard { count: u32, eligible: Vec<ObjectId> },
    /// CR 118.3: the payer can't pay the full cost.
    Unpayable,
}

pub(crate) fn fixed_unless_blight_count(cost: &AbilityCost) -> Option<u32> {
    match cost {
        AbilityCost::Blight {
            count: BlightCount::Fixed(count),
        } => Some(*count),
        AbilityCost::Blight {
            count: BlightCount::AnnouncedX { .. },
        }
        | AbilityCost::Composite { .. }
        | AbilityCost::Mana { .. }
        | AbilityCost::ManaDynamic { .. }
        | AbilityCost::Tap
        | AbilityCost::Untap
        | AbilityCost::Loyalty { .. }
        | AbilityCost::SayPhrase { .. }
        | AbilityCost::Sacrifice(_)
        | AbilityCost::PayLife { .. }
        | AbilityCost::Discard { .. }
        | AbilityCost::Exile { .. }
        | AbilityCost::ExileMaterials { .. }
        | AbilityCost::CollectEvidence { .. }
        | AbilityCost::ExileWithAggregate { .. }
        | AbilityCost::TapCreatures { .. }
        | AbilityCost::RemoveCounter { .. }
        | AbilityCost::PayEnergy { .. }
        | AbilityCost::PaySpeed { .. }
        | AbilityCost::ReturnToHand { .. }
        | AbilityCost::Unattach
        | AbilityCost::UnattachFrom { .. }
        | AbilityCost::Mill { .. }
        | AbilityCost::Exert
        | AbilityCost::Reveal { .. }
        | AbilityCost::Behold { .. }
        | AbilityCost::OneOf { .. }
        | AbilityCost::Waterbend { .. }
        | AbilityCost::NinjutsuFamily { .. }
        | AbilityCost::EffectCost { .. }
        | AbilityCost::PerCounter { .. }
        | AbilityCost::KeywordCostOfCastSpell { .. }
        | AbilityCost::GetPlayerCounters { .. }
        | AbilityCost::Unimplemented { .. } => None,
    }
}

pub(super) fn handle_unless_blight_choice(
    state: &mut GameState,
    prompt: WaitingFor,
    chosen: Option<&[ObjectId]>,
    events: &mut Vec<GameEvent>,
) -> Result<ActionResult, EngineError> {
    let WaitingFor::UnlessBlightChoice {
        player,
        counters,
        creatures,
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        affected_object,
    } = prompt
    else {
        unreachable!("Blight payment requires its choice prompt");
    };
    let frame = WaitingFor::UnlessPayment {
        player,
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        affected_object,
        repeat: None,
    };
    let Some(chosen) = chosen else {
        set_active_priority(state);
        return handle_unless_payment(state, frame, false, events);
    };
    let recipient =
        effects::blight::validate_blight_selection(state, player, counters, &creatures, chosen)?;
    let recipient_ref =
        crate::types::identifiers::ObjectIncarnationRef::from_object(&state.objects[&recipient]);
    let event_start = events.len();
    let outcome = effects::blight::place_blight_cost(state, player, recipient, counters, events);
    let WaitingFor::UnlessPayment {
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        ..
    } = frame
    else {
        unreachable!("Blight payment carries an unless frame");
    };
    use effects::counters::CounterAdditionOutcome;
    match outcome {
        CounterAdditionOutcome::Paused => {
            state.pending_cost_move_resume =
                Some(PendingCostMoveResume::CounterAdditionUnlessPayment {
                    cost,
                    pending_effect,
                    trigger_event,
                    effect_description,
                    remaining,
                    unpaid_suffix: None,
                    blight: Some(UnlessBlightPlacement {
                        payer: player,
                        recipient: recipient_ref,
                        affected_object,
                    }),
                });
            Ok(action_result(events, state.waiting_for.clone()))
        }
        CounterAdditionOutcome::Settled | CounterAdditionOutcome::Prevented => {
            // A settled placement pays this cost. This path treats a
            // prevented placement as unpaid and resumes the unless effect.
            finish_unless_blight(
                state,
                matches!(outcome, CounterAdditionOutcome::Settled),
                cost,
                pending_effect,
                trigger_event,
                effect_description,
                remaining,
                affected_object,
                Some(event_start),
                events,
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_unless_blight(
    state: &mut GameState,
    paid: bool,
    cost: AbilityCost,
    pending_effect: Box<crate::types::game_state::PendingUnlessEffect>,
    trigger_event: Option<GameEvent>,
    effect_description: Option<String>,
    remaining: Vec<PlayerId>,
    affected_object: Option<ObjectId>,
    event_start: Option<usize>,
    events: &mut Vec<GameEvent>,
) -> Result<ActionResult, EngineError> {
    set_active_priority(state);
    if !paid {
        return finish_unless_payment(
            state,
            true,
            true,
            cost,
            pending_effect,
            trigger_event,
            effect_description,
            remaining,
            affected_object,
            event_start,
            events,
        );
    }
    let waiting_for = finish_successful_unless_payment(
        state,
        pending_effect,
        &trigger_event,
        events,
        event_start,
    )?;
    Ok(action_result(events, waiting_for))
}

/// CR 118.12a + CR 701.9 + CR 701.21: Single typed preparation authority for
/// selection-based unless payments (discard and sacrifice, including fixed
/// counts and aggregate constraints). Used by both the immediate unless-payment
/// handler and the APNAP scoped-unless poll.
pub(crate) fn prepare_unless_selection_payment(
    state: &GameState,
    player: PlayerId,
    cost: &AbilityCost,
    pending_effect: &crate::types::game_state::PendingUnlessEffect,
    trigger_event: Option<&GameEvent>,
) -> Result<UnlessSelectionPrep, EngineError> {
    if let Some(counters) = fixed_unless_blight_count(cost) {
        let creatures = effects::blight::eligible_blight_creatures(state, player, counters);
        return Ok(if creatures.is_empty() {
            UnlessSelectionPrep::Unpayable
        } else {
            UnlessSelectionPrep::Prompt(Box::new(WaitingFor::UnlessBlightChoice {
                player,
                counters,
                creatures,
                cost: cost.clone(),
                pending_effect: Box::new(pending_effect.clone()),
                trigger_event: trigger_event.cloned(),
                effect_description: None,
                remaining: Vec::new(),
                affected_object: None,
            }))
        });
    }
    match cost {
        AbilityCost::Discard {
            count,
            filter,
            selection,
            self_scope: _,
        } => {
            // CR 614.17b + CR 609.3: a Tamiyo-class CantCauseForcedAction
            // static makes the protected payer's discard an event that can't
            // happen, so the unless-cost is unchoosable — refuse to surface
            // the WardDiscardChoice prompt.
            if crate::game::static_abilities::forced_action_muzzled(
                state,
                pending_effect.ability.controller,
                player,
                crate::types::ability::CostCategory::Discards,
            ) {
                return Ok(UnlessSelectionPrep::Unpayable);
            }
            let resolved =
                crate::game::quantity::resolve_quantity_with_targets(state, count, pending_effect);
            let count = u32::try_from(resolved.max(0)).unwrap_or(0);
            let hand_cards = crate::game::casting::find_eligible_discard_targets(
                state,
                player,
                pending_effect.source_id,
                pending_effect.context.granting_object,
                filter.as_ref(),
            );
            // CR 702.24a: partial payments aren't allowed — if the payer can't
            // produce the full count, the unless cost is unpayable.
            if (hand_cards.len() as u32) < count {
                Ok(UnlessSelectionPrep::Unpayable)
            } else if count == 0 {
                Ok(UnlessSelectionPrep::ZeroDiscard)
            } else if selection.is_random() {
                Ok(UnlessSelectionPrep::RandomDiscard {
                    count,
                    eligible: hand_cards,
                })
            } else {
                Ok(UnlessSelectionPrep::Prompt(Box::new(
                    WaitingFor::WardDiscardChoice {
                        player,
                        cards: hand_cards,
                        pending_effect: Box::new(pending_effect.clone()),
                        remaining: count,
                        filter: filter.clone(),
                        trigger_event: trigger_event.cloned(),
                    },
                )))
            }
        }
        AbilityCost::Sacrifice(sac_cost) => {
            // CR 614.17b + CR 609.3: a Tamiyo-class CantCauseForcedAction
            // static makes the protected payer's sacrifice an event that can't
            // happen, so the unless-cost is unchoosable — refuse to surface
            // the WardSacrificeChoice prompt.
            if crate::game::static_abilities::forced_action_muzzled(
                state,
                pending_effect.ability.controller,
                player,
                crate::types::ability::CostCategory::SacrificesPermanent,
            ) {
                return Ok(UnlessSelectionPrep::Unpayable);
            }
            match &sac_cost.requirement {
                SacrificeRequirement::ObjectCount {
                    bounds: crate::types::ability::CostObjectCount::Exactly { count },
                } => {
                    let eligible = eligible_unless_sacrifice_permanents(
                        state,
                        player,
                        pending_effect.source_id,
                        &sac_cost.target,
                    );
                    if eligible.len() < *count as usize {
                        Ok(UnlessSelectionPrep::Unpayable)
                    } else {
                        Ok(UnlessSelectionPrep::Prompt(Box::new(
                            WaitingFor::WardSacrificeChoice {
                                player,
                                permanents: eligible,
                                pending_effect: Box::new(pending_effect.clone()),
                                remaining: *count,
                                min_total_power: None,
                                trigger_event: trigger_event.cloned(),
                            },
                        )))
                    }
                }
                SacrificeRequirement::Aggregate {
                    stat,
                    comparator,
                    value,
                } => {
                    let eligible = eligible_unless_sacrifice_permanents(
                        state,
                        player,
                        pending_effect.source_id,
                        &sac_cost.target,
                    );
                    if !sacrifice_pool_meets_aggregate_constraint(
                        state,
                        &eligible,
                        *stat,
                        *comparator,
                        *value,
                    ) {
                        Ok(UnlessSelectionPrep::Unpayable)
                    } else {
                        Ok(UnlessSelectionPrep::Prompt(Box::new(
                            WaitingFor::WardSacrificeChoice {
                                player,
                                permanents: eligible,
                                pending_effect: Box::new(pending_effect.clone()),
                                remaining: 0,
                                min_total_power: matches!(
                                    (stat, comparator),
                                    (
                                        crate::types::ability::SacrificeAggregateStat::TotalPower,
                                        crate::types::ability::Comparator::GE
                                    )
                                )
                                .then_some(*value),
                                trigger_event: trigger_event.cloned(),
                            },
                        )))
                    }
                }
                // No unless-cost producer emits "sacrifice all"; fail closed.
                SacrificeRequirement::ObjectCount {
                    bounds: crate::types::ability::CostObjectCount::AtLeast { .. },
                }
                | SacrificeRequirement::Variable
                | SacrificeRequirement::All => Ok(UnlessSelectionPrep::Unpayable),
            }
        }
        // Not a choice of objects: each is paid by its own unless-payment arm.
        // Exhaustive so a new selection cost needs a deliberate decision here.
        AbilityCost::OneOf { .. }
        | AbilityCost::Mana { .. }
        | AbilityCost::ManaDynamic { .. }
        | AbilityCost::Tap
        | AbilityCost::Untap
        | AbilityCost::Loyalty { .. }
        | AbilityCost::SayPhrase { .. }
        | AbilityCost::PayLife { .. }
        | AbilityCost::Exile { .. }
        | AbilityCost::ExileMaterials { .. }
        | AbilityCost::CollectEvidence { .. }
        | AbilityCost::ExileWithAggregate { .. }
        | AbilityCost::TapCreatures { .. }
        | AbilityCost::RemoveCounter { .. }
        | AbilityCost::PayEnergy { .. }
        | AbilityCost::PaySpeed { .. }
        | AbilityCost::ReturnToHand { .. }
        | AbilityCost::Unattach
        | AbilityCost::UnattachFrom { .. }
        | AbilityCost::Mill { .. }
        | AbilityCost::Exert
        | AbilityCost::Blight { .. }
        | AbilityCost::Reveal { .. }
        | AbilityCost::Behold { .. }
        | AbilityCost::Composite { .. }
        | AbilityCost::Waterbend { .. }
        | AbilityCost::NinjutsuFamily { .. }
        | AbilityCost::EffectCost { .. }
        | AbilityCost::PerCounter { .. }
        | AbilityCost::KeywordCostOfCastSpell { .. }
        | AbilityCost::GetPlayerCounters { .. }
        | AbilityCost::Unimplemented { .. } => Err(EngineError::InvalidAction(format!(
            "unless cost {cost:?} is not a selection payment"
        ))),
    }
}

pub(crate) fn eligible_unless_sacrifice_permanents(
    state: &GameState,
    player: PlayerId,
    sac_source: ObjectId,
    filter: &TargetFilter,
) -> Vec<ObjectId> {
    let ctx = crate::game::filter::FilterContext::from_source_with_controller(sac_source, player);
    state
        .battlefield
        .iter()
        .filter(|id| {
            state
                .objects
                .get(id)
                .map(|obj| {
                    obj.controller == player
                        && !obj.is_emblem
                        && !crate::game::static_abilities::object_has_static_other(
                            state,
                            **id,
                            "CantBeSacrificed",
                        )
                        && crate::game::filter::matches_target_filter(state, **id, filter, &ctx)
                        // CR 118.3 + CR 701.21a: an object its payer is barred
                        // from sacrificing (Call for Aid's "you can't sacrifice
                        // those creatures", a printed bar) is not a legal
                        // payment candidate. Offering it lets an impossible
                        // full cost START: the Count/aggregate affordability
                        // gates below count it, the first sacrifice spends,
                        // and the payer strands at the Prohibited arm with the
                        // spent permanent unrecoverable. The actor-aware
                        // authority — not the actor-blind graft read — decides.
                        && !crate::game::static_abilities::object_cant_be_sacrificed_by(
                            state, player, **id,
                        )
                })
                .unwrap_or(false)
        })
        .copied()
        .collect()
}

fn sacrifice_pool_meets_aggregate_constraint(
    state: &GameState,
    eligible: &[ObjectId],
    stat: crate::types::ability::SacrificeAggregateStat,
    comparator: crate::types::ability::Comparator,
    value: i32,
) -> bool {
    // CR 701.21: The maximum power obtainable from any subset is the sum of all positive powers.
    let total_positive_power: i32 = match stat {
        crate::types::ability::SacrificeAggregateStat::TotalPower => {
            crate::game::arithmetic::sum_saturating_i32(
                eligible
                    .iter()
                    .filter_map(|id| state.objects.get(id))
                    .map(|obj| obj.power(Reader::Ability).unwrap_or(0))
                    .filter(|&p| p > 0),
            )
        }
    };
    comparator.evaluate(total_positive_power, value)
}

/// CR 702.21a + CR 701.21 + CR 616.1: Persist the exact unpaid ward payment
/// work while the current sacrifice waits for a replacement choice. Preserve a
/// delivery-tail prompt when it owns the action; otherwise expose the live
/// replacement ordering choice.
fn pause_ward_sacrifice_payment(
    state: &mut GameState,
    player: PlayerId,
    pending_effect: Box<crate::types::game_state::PendingUnlessEffect>,
    resume: WardSacrificePaymentResume,
    choice_player: PlayerId,
    trigger_event: Option<GameEvent>,
) -> WaitingFor {
    state.pending_cost_move_resume = Some(PendingCostMoveResume::WardSacrificePayment {
        player,
        pending_effect,
        resume,
        trigger_event,
    });
    if state.pending_replacement.is_some() {
        costs::pause_cost_payment_for_replacement_choice(state, choice_player);
    }
    state.waiting_for.clone()
}

/// CR 702.21a: Finish the ward payment only after every required sacrifice has
/// settled, then allow the normal resolution-continuation tail to advance once.
fn finish_ward_sacrifice_payment(
    state: &mut GameState,
    pending_effect: crate::types::game_state::PendingUnlessEffect,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&pending_effect.effect),
        source_id: pending_effect.source_id,
        subject: None,
    });

    set_active_priority(state);
    if let Some(report) = pending_effect
        .terminal_report
        .filter(|_| state.game_end.is_none())
    {
        report.publish(events);
    }
    resume_pending_continuation_if_priority(state, events)?;
    Ok(state.waiting_for.clone())
}

/// CR 118.3 + CR 118.12a: settle an unless selection the payer can no
/// longer complete as unpaid. The Ward cost fails and the pending effect
/// resolves through the same unpaid-unless settlement a `PayUnlessCost { pay:
/// false }` answer reaches (`finish_unless_payment`'s `!pay || payment_failed`
/// branch), minus the any-player re-poll: Ward names a single payer, and the
/// sacrifice prompt carries no poll cursor to re-emit. The trigger event the
/// Ward counter reads "that spell" from rides on the prompt (and across
/// pauses on the resume record), snapshot at offer like `UnlessPayment`'s.
///
/// Callers include selection guards when no choice can cover the remaining
/// cost, and a chosen discard whose payment was abandoned during replacement.
/// Returning
/// `Err` there restores the same unpayable choice with no way out — the payer
/// has no decline action on `WardSacrificeChoice` — so the shortfall settles
/// instead of stranding.
///
/// Partial spends stand: a sacrifice committed before the world changed (a
/// concession or bar landing mid-payment) cannot be rewound — paper Magic
/// cannot un-sacrifice either — so the Ward fails with the spent permanent
/// staying spent. The pre-spend guards keep the common case fully atomic
/// (nothing spent); CR 118.3's full-payment rule is enforced there, at the
/// decision to spend.
///
/// Retires the Ward payment continuation: the resume path consumed
/// `pending_cost_move_resume` on entry (re-pauses re-install it; this path
/// does not), and the answer path never installs one, so settling here
/// leaves nothing parked.
fn settle_unless_selection_unpaid(
    state: &mut GameState,
    player: PlayerId,
    pending_effect: Box<crate::types::game_state::PendingUnlessEffect>,
    trigger_event: Option<GameEvent>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    // Player-scope aggregate Ward shares this prompt (`finish_ward_sacrifice_
    // payment` routes paid completions back to it); an unpaid shortfall
    // advances the same aggregate as a decline. Currently unreachable — the
    // aggregate gate admits exactly one sacrifice, which cannot shortfall —
    // carried for symmetry with the paid path.
    if state
        .pending_player_scope_unless_payment
        .as_ref()
        .is_some_and(|pending| pending.pending_effect.source_id == pending_effect.source_id)
    {
        return advance_player_scope_token_unless_payment(state, player, false, events);
    }
    let boundary = state.resolution_stack.capture_child_boundary();
    let ability = &pending_effect.ability;
    clear_echo_due_for_echo_payment(state, ability);
    set_active_priority(state);
    // CR 608.2k: the Ward counter reads "that spell" from the
    // trigger event the prompt carried (the resolving trigger has left the
    // stack by answer time, and the ambient event is gone once the payer
    // elects to pay). Fall back to ambient for prompts constructed without
    // one — matching a direct decline's `None` exactly when neither holds it.
    let trigger_event = trigger_event.or_else(|| state.current_trigger_event.clone());
    let event_start = Some(resolve_ability_chain_for_unless_payment(
        state,
        ability,
        events,
        &trigger_event,
        Some(AutoMayChoice::Decline),
    )?);
    if let Some(report) = pending_effect.terminal_report {
        report.after_unless_instruction(state, boundary, events);
    }
    resume_pending_continuation_if_priority(state, events)?;
    if let Some(event_start) = event_start {
        let default_wf = state.waiting_for.clone();
        let next = engine_priority::run_post_action_pipeline_from(
            state,
            events,
            event_start,
            &default_wf,
            false,
            false,
        )?;
        state.set_waiting_for(next);
    }
    Ok(state.waiting_for.clone())
}

/// CR 702.21a + CR 701.21 + CR 614.1 + CR 616.1: Resume only the ward
/// sacrifice work that followed the sacrifice completed by the replacement
/// action. This is reached exclusively through the typed cost-move dispatcher.
pub(super) fn resume_ward_sacrifice_payment(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let Some(PendingCostMoveResume::WardSacrificePayment {
        player,
        pending_effect,
        resume,
        trigger_event,
    }) = state.pending_cost_move_resume.take()
    else {
        unreachable!("ward sacrifice payment resume requires its typed continuation")
    };

    match resume {
        WardSacrificePaymentResume::MultiSacrifice { remaining } => {
            // CR 118.3 + CR 701.21a: the replacement pause is a live-board
            // window — a bar granted while parked, or a listed permanent
            // leaving the battlefield (concession, removal), fails the resume
            // BEFORE the first resumed sacrifice spends. The replay list is
            // fixed (no selection to retry), so the Ward settles unpaid
            // rather than stranding.
            if remaining.iter().any(|id| {
                !state
                    .objects
                    .get(id)
                    .is_some_and(|obj| obj.zone == Zone::Battlefield)
                    || crate::game::static_abilities::object_cant_be_sacrificed_by(
                        state, player, *id,
                    )
            }) {
                return settle_unless_selection_unpaid(
                    state,
                    player,
                    pending_effect,
                    trigger_event,
                    events,
                );
            }
            for (index, id) in remaining.iter().enumerate() {
                match crate::game::sacrifice::sacrifice_permanent(state, *id, player, events)? {
                    crate::game::sacrifice::SacrificeOutcome::Complete => {}
                    // CR 601.2h: a mid-replay bar fails the Ward cost instead
                    // of recording an unsacrificed permanent as paid. The
                    // replay list is fixed (no selection to retry), so the
                    // Ward settles unpaid; earlier replayed spends stand.
                    crate::game::sacrifice::SacrificeOutcome::Prohibited => {
                        return settle_unless_selection_unpaid(
                            state,
                            player,
                            pending_effect,
                            trigger_event,
                            events,
                        );
                    }
                    crate::game::sacrifice::SacrificeOutcome::NeedsReplacementChoice(
                        choice_player,
                    ) => {
                        return Ok(pause_ward_sacrifice_payment(
                            state,
                            player,
                            pending_effect,
                            WardSacrificePaymentResume::MultiSacrifice {
                                remaining: remaining[index + 1..].to_vec(),
                            },
                            choice_player,
                            trigger_event,
                        ));
                    }
                }
            }
            finish_ward_sacrifice_payment(state, *pending_effect, events)
        }
        WardSacrificePaymentResume::Sequential {
            permanents,
            sacrificed,
            remaining,
        } => {
            if remaining > 1 {
                // CR 118.3: same bar-aware re-derivation as the live
                // re-prompt — the pause window can grant bars too.
                let eligible: Vec<ObjectId> = permanents
                    .into_iter()
                    .filter(|&id| {
                        id != sacrificed
                            // CR 701.21a: only battlefield permanents can be
                            // sacrificed — the offer leg scans `battlefield`,
                            // while this snapshot predates leaves, so re-check
                            // the zone (a row that left for the graveyard
                            // still keys `objects`).
                            && state
                                .objects
                                .get(&id)
                                .is_some_and(|obj| obj.zone == Zone::Battlefield)
                            && !crate::game::static_abilities::object_cant_be_sacrificed_by(
                                state, player, id,
                            )
                    })
                    .collect();
                // CR 118.3 + CR 601.2h: the pause window can also shrink the
                // pool BELOW the still-owed count (leaves, bars) — installing
                // the prompt then strands the payer at an unsatisfiable
                // choice. Take the decline path (fail the Ward cost) instead.
                if eligible.len() < (remaining - 1) as usize {
                    return settle_unless_selection_unpaid(
                        state,
                        player,
                        pending_effect,
                        trigger_event,
                        events,
                    );
                }
                state.set_waiting_for(WaitingFor::WardSacrificeChoice {
                    player,
                    permanents: eligible,
                    pending_effect,
                    remaining: remaining - 1,
                    min_total_power: None,
                    trigger_event,
                });
                Ok(state.waiting_for.clone())
            } else {
                finish_ward_sacrifice_payment(state, *pending_effect, events)
            }
        }
    }
}

/// CR 118.12a + CR 702.21a + CR 702.24a: Resume a counter-addition unless-payment
/// after its `AddCounter` replacement choice — a single optional candidate or a
/// CR 616.1 ordering — that paused it mid-cost settled. Two cost
/// authorities park here, and a reader who thinks this is Ward-only will mis-scope
/// the next change: `AbilityCost::GetPlayerCounters` (Ward's player-counter
/// payment, CR 702.21a) and the source-counter / fixed-mana `AbilityCost::
/// EffectCost` used by cumulative upkeep (CR 702.24a). Both are CR 118.12a
/// "[do something] unless [a player does something else]" grammar.
///
/// CR 118.12: BOTH replacement outcomes settle the payment PAID. The "if they
/// do / don't" clause "checks whether the player chose to pay an optional cost or
/// started to pay a mandatory cost, **regardless of what events actually
/// occurred**", and that choice was latched at `PayUnlessCost { pay: true }`
/// before the replacement pipeline was ever consulted — indeed the parked record
/// this function consumes is constructed ONLY on the `pay = true` path, so its
/// mere existence IS the record of the choice. CR 118.11 corroborates: "the
/// actions performed when paying a cost may be modified by effects … the cost has
/// still been paid." CR 118.12 is stated first deliberately: it is the leg that
/// closes the "but nothing was actually performed" objection which CR 118.11
/// alone leaves open.
///
/// CR 614.17c is why the prevented arm here is always a genuine CR 614.1
/// replacement and never a can't-effect: an event that can't happen "can only be
/// replaced by a self-replacement effect (see rule 614.15). Other replacement
/// and/or prevention effects can't modify or replace it." `replacement::
/// pipeline_loop` implements that literally — a MANDATORY prohibition
/// (`mandatory_prevention_applies`, which ends `&& !replacement_mode_is_optional`)
/// short-circuits to `Prevented` at the top of every loop iteration, ahead of any
/// CR 616.1 prompt, so it never parks and never reaches this root. Scope it
/// honestly: that short-circuit is gated on `is_counter_placement_event`, i.e. it
/// covers the COUNTER sub-shape only (`AddCounter` and `MoveCounter{Add}`). The
/// two legs therefore agree rather than conflict — `costs.rs` sees only
/// can't-effects (CR 614.17b ⇒ unpaid) and this root sees only replacements
/// (CR 118.12 ⇒ paid).
///
/// The mana sub-shape of `EffectCost` needs its own, structural reason and is NOT
/// covered by CR 614.17c: `Effect::Mana { produced: Fixed }` cannot park at all,
/// because `costs.rs`'s arm calls
/// `mana_payment::produce_mana_with_attributes_from_source_quality`, which returns
/// mana units rather than a `PaymentOutcome` and swallows `NeedsChoice` in its
/// `_ =>` fallback.
///
/// A draw leg parks only for a genuine CR 614.1 replacement on one of its draws: Dredge, an optional skip
/// (CR 614.1b), or a CR 616.1 ordering. A can't-draw or per-turn draw limit is a static clamp that
/// `draw::allowed_draw_count` applies to each draw and that the authority's fresh entry refuses at choice time
/// through `costs::resolution_cost_includes_impossible_event` (every drawer's total across the cost's legs), so
/// it never parks here.
///
/// CR 702.24a: each age counter's instruction is a `Composite` leg. A pause leaves the later legs unpaid; they
/// travel in `unpaid_suffix` with their payer, and this root pays them through the authority's latched entry
/// (`costs::resume_ability_cost_for_resolution`), parking again, with the checkpoint payload carried forward
/// unchanged, if a later leg pauses in turn. The paused leg's own remaining draws belong to its active draw
/// frame (CR 614.11a), never to the suffix. It calls the authority directly rather than re-entering
/// `handle_unless_payment`, whose live CR 614.17b re-check would re-gate a choice CR 118.12 has already latched.
///
/// CR 614.11a: by the time this root runs, the paused instruction has completed.
/// `engine_replacement` drives the active draw frame to completion before it
/// drains this root at both the delivered and the prevented boundary, so the
/// suffix is never issued on top of an unfinished instruction.
///
/// The exhaustive `match` on `CostMoveDrainBoundary` is kept as an ELIGIBILITY
/// ASSERTION, not a verdict producer: every boundary resumes the payment the
/// same way. `drain_pending_cost_move_resume` admits this root at
/// `PriorityBoundary` too, once an interactive draw substitute's subtree has
/// retired (CR 614.11a). The match turns any future widening of the boundary
/// enum into a compile error at the one site whose rules reasoning would have
/// to be re-derived.
///
/// Interpreting the boundary here rather than at the dispatcher is deliberate: the
/// sibling `resume_random_discard_unless_payment` maps the very same boundaries
/// differently (it ignores them, per CR 118.12), and copying one root's mapping
/// into the other is exactly what shipped the Balduvian Horde bug. Each root owns
/// its own mapping.
///
/// This settles through `finish_successful_unless_payment`, NOT
/// `finish_unless_payment`. The latter is the DECLINE tail: its work is gated on
/// `!pay || payment_failed`, so a paid resume routed through it kept only the
/// `set_active_priority` guard and `resume_pending_continuation_if_priority` while
/// skipping `EffectResolved`, the `IfAPlayerDoes` alternative-outcome sub and the
/// `SequentialSibling` chain — and, because this root discarded the `ActionResult`
/// it returned while `action_result` had already `std::mem::take`n the buffer, it
/// silently discarded the whole reducer step's events as well.
pub(super) fn resume_counter_addition_unless_payment(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    boundary: CostMoveDrainBoundary,
) -> Result<WaitingFor, EngineError> {
    let Some(PendingCostMoveResume::CounterAdditionUnlessPayment {
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        unpaid_suffix,
        blight,
    }) = state.pending_cost_move_resume.take()
    else {
        unreachable!("counter-addition unless-payment resume requires its typed continuation")
    };
    if let Some(blight) = blight {
        // CR 800.4a + CR 118.11 + CR 701.68a: an abandoned placement
        // performs no payment. A delivered replacement can modify the count.
        let result = finish_unless_blight(
            state,
            matches!(boundary, CostMoveDrainBoundary::ReplacementDelivered { .. }),
            cost,
            pending_effect,
            trigger_event,
            effect_description,
            remaining,
            blight.affected_object,
            None,
            events,
        )?;
        *events = result.events;
        return Ok(result.waiting_for);
    }
    // CR 118.12: whichever way the replacement settled, the payer already chose
    // to pay. The boundary is no longer a verdict — it is an ELIGIBILITY
    // ASSERTION. See the header for why a can't-effect never arrives here, and
    // why a future widening of the boundary enum or of the eligibility table must
    // fail to compile at this site rather than silently pick a verdict.
    match boundary {
        CostMoveDrainBoundary::ReplacementDelivered { .. }
        | CostMoveDrainBoundary::ReplacementAbandoned { .. }
        | CostMoveDrainBoundary::ReplacementPrevented { .. }
        | CostMoveDrainBoundary::PriorityBoundary => {}
    }
    if let Some(suffix) = unpaid_suffix {
        let UnpaidCostSuffix { payer, remainder } = *suffix;
        let suffix_cost = match remainder {
            UnpaidCostRemainder::Legs(suffix_cost) => suffix_cost,
            UnpaidCostRemainder::Repeated(owed) => {
                return pay_repeated_draw_unless_cost(
                    state,
                    RepeatedDrawUnlessPayment {
                        payer,
                        cost,
                        pending_effect,
                        trigger_event,
                        effect_description,
                        remaining,
                    },
                    owed,
                    None,
                    events,
                );
            }
        };
        match costs::resume_ability_cost_for_resolution(
            state,
            payer,
            &suffix_cost,
            &pending_effect,
            events,
        )? {
            PaymentOutcome::Paid => {}
            // CR 616.1 + CR 702.24a: a later leg paused on its own
            // replacement choice. Park again with the legs still unpaid.
            PaymentOutcome::Paused { remaining_cost } => {
                state.pending_cost_move_resume =
                    Some(PendingCostMoveResume::CounterAdditionUnlessPayment {
                        cost,
                        pending_effect,
                        trigger_event,
                        effect_description,
                        remaining,
                        blight: None,
                        unpaid_suffix: remaining_cost
                            .map(|cost| UnpaidCostSuffix::legs(payer, cost)),
                    });
                return Ok(state.waiting_for.clone());
            }
            // The latched entry never applies the CR 614.17b choice gate, and
            // every admitted deterministic leg completes on a latched resume: a
            // draw is clamped as it happens (CR 118.11 + CR 614.17a), fixed mana
            // deposits what the pipeline allows, and a prevented counter
            // placement completes as paid (CR 118.11 + CR 118.12). So no admitted
            // leg returns `Failed` here; one that does is a new leg shape that
            // forgot the latched policy, hence the assertion. The choice
            // CR 118.12 latched still stands: settle PAID, loudly.
            PaymentOutcome::Failed { reason } => {
                debug_assert!(
                    false,
                    "a resumed unless-cost suffix failed at resolution: {reason:?}"
                );
                tracing::warn!(
                    ?reason,
                    "resumed unless-cost suffix failed; settling PAID per CR 118.12"
                );
            }
        }
    }
    finish_successful_unless_payment(state, pending_effect, &trigger_event, events, None)
}

/// CR 701.9b + CR 118.12 + CR 616.1: Resume a RANDOM unless-discard after the
/// replacement choice that paused it settled.
///
/// The replacement's outcome deliberately does NOT decide whether the cost was
/// paid, which is why this takes no boundary argument. CR 118.12: the "if they
/// do / don't" clause "checks whether the player chose to pay an optional cost
/// … **regardless of what events actually occurred**." The player already
/// elected to pay (`PayUnlessCost { pay: true }`) and the up-front eligible-hand
/// check already established the CR 118.3 resources, so the payment is
/// authorized before the replacement is ever consulted. A redirect (Library of
/// Leng) and a prevention alike leave that choice intact.
///
/// The earlier `Delivered → Paid` / `Prevented → Failed` mapping was the mapping
/// `resume_counter_addition_unless_payment` then had, rather than one derived
/// from CR 118.12;
/// under it, an applicable replacement preventing the first move would sacrifice
/// Balduvian Horde out from under a player who had paid.
///
/// The Moved replacement path parks only for a replacement choice; once that
/// choice resolves to delivery, this continuation settles the paid epilogue.
pub(super) fn resume_random_discard_unless_payment(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let Some(PendingCostMoveResume::RandomDiscardUnlessPayment(parked)) =
        state.pending_cost_move_resume.take()
    else {
        unreachable!("random-discard unless-payment resume requires its typed continuation")
    };
    let crate::types::game_state::RandomDiscardUnlessPaymentResume {
        pending_effect,
        trigger_event,
        payer,
        source_id,
        remaining_eligible,
        remaining_count,
    } = *parked;

    if remaining_count > 0 {
        // Finish the batch. A SECOND replacement choice mid-remainder re-parks
        // the same continuation with the narrowed cursor, so an N-card random
        // discard can pause once per card without losing the payment.
        match crate::game::effects::discard::discard_at_random(
            state,
            crate::game::effects::discard::RandomDiscardRequest {
                player: payer,
                source_id,
                count: remaining_count as usize,
                eligible: remaining_eligible,
                cause: crate::game::effects::discard::DiscardCause::Cost,
                discard_frame: None,
            },
            events,
        ) {
            crate::game::effects::discard::RandomDiscardOutcome::Completed { .. } => {}
            crate::game::effects::discard::RandomDiscardOutcome::NeedsReplacementChoice {
                remaining_eligible,
                remaining_count,
                ..
            } => {
                state.pending_cost_move_resume =
                    Some(PendingCostMoveResume::RandomDiscardUnlessPayment(Box::new(
                        crate::types::game_state::RandomDiscardUnlessPaymentResume {
                            pending_effect,
                            trigger_event,
                            payer,
                            source_id,
                            remaining_eligible,
                            remaining_count: remaining_count as u32,
                        },
                    )));
                return Ok(state.waiting_for.clone());
            }
        }
    }

    // CR 118.12 + CR 118.12a: settle through the PAID epilogue — the same call
    // the uninterrupted path makes at the `!payment_failed` early return above.
    // `finish_unless_payment` is the DECLINE tail: its body is gated on
    // `!pay || payment_failed`, so routing a successful resume through it
    // silently skips `EffectResolved`, the `IfAPlayerDoes` alternative-outcome
    // sub, and the `SequentialSibling` chain. Balduvian Horde has none of
    // those, which is exactly why that mistake was invisible in its tests.
    finish_successful_unless_payment(state, pending_effect, &trigger_event, events, None)
}

pub(super) fn handle_ward_sacrifice_choice(
    state: &mut GameState,
    waiting_for: WaitingFor,
    chosen: Vec<ObjectId>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if let WaitingFor::WardSacrificeChoice {
        player,
        pending_effect,
        ..
    } = &waiting_for
    {
        if effects::simultaneous_unless::binds(state, *player, pending_effect.source_id) {
            return answer_simultaneous_unless_pick(state, &waiting_for, &chosen, events);
        }
    }
    let WaitingFor::WardSacrificeChoice {
        player,
        permanents,
        pending_effect,
        remaining,
        min_total_power,
        trigger_event,
    } = waiting_for
    else {
        return Err(EngineError::InvalidAction(
            "Not waiting for ward sacrifice choice".to_string(),
        ));
    };

    if let Some(threshold) = min_total_power {
        // CR 118.12a: Validate that the chosen permanents are unique and meet the aggregate constraint.
        if chosen.is_empty() || chosen.iter().any(|id| !permanents.contains(id)) {
            return Err(EngineError::InvalidAction(
                "Must select one or more eligible permanents to sacrifice".to_string(),
            ));
        }
        if chosen.len()
            != chosen
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
        {
            return Err(EngineError::InvalidAction(
                "Duplicate selections are not allowed".to_string(),
            ));
        }
        // CR 118.3 + CR 701.21a: the prompt's `permanents` snapshot predates
        // this action. Revalidate against the LIVE pool: nothing below may
        // spend a departed or barred permanent, and a submission no live set
        // can still satisfy settles the Ward unpaid (no successful answer
        // exists) instead of stranding the payer.
        let live_pool: Vec<ObjectId> = permanents
            .iter()
            .copied()
            .filter(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|obj| obj.zone == Zone::Battlefield)
                    && !crate::game::static_abilities::object_cant_be_sacrificed_by(
                        state, player, *id,
                    )
            })
            .collect();
        // `min_total_power` is `Some` only for TotalPower/GE (see the offer),
        // so the threshold below is a total-power floor.
        let no_live_set_meets_threshold = !sacrifice_pool_meets_aggregate_constraint(
            state,
            &live_pool,
            crate::types::ability::SacrificeAggregateStat::TotalPower,
            crate::types::ability::Comparator::GE,
            threshold,
        );
        if crate::game::sacrifice::selected_total_power(state, &chosen) < threshold {
            if no_live_set_meets_threshold {
                return settle_unless_selection_unpaid(
                    state,
                    player,
                    pending_effect,
                    trigger_event,
                    events,
                );
            }
            return Err(EngineError::InvalidAction(format!(
                "Selected permanents' total power must be at least {threshold}"
            )));
        }
        // CR 118.3: revalidate the LIVE selection on submission — a bar
        // granted (or a permanent lost) in the window must reject the
        // submission BEFORE anything is spent. Settle unpaid only when no
        // live set can still meet the threshold; otherwise the payer retries
        // with a live set. (Membership in the offered snapshot was checked
        // above, so anything missing from the live pool is dead or barred.)
        if chosen.iter().any(|id| !live_pool.contains(id)) {
            if no_live_set_meets_threshold {
                return settle_unless_selection_unpaid(
                    state,
                    player,
                    pending_effect,
                    trigger_event,
                    events,
                );
            }
            return Err(EngineError::InvalidAction(
                "A selected permanent can't be sacrificed by this player".to_string(),
            ));
        }
        if crate::game::scoped_unless_poll::owns_prompt(state, player, pending_effect.source_id) {
            return crate::game::scoped_unless_poll::record_sacrifice_set(state, &chosen, events);
        }
        for (index, id) in chosen.iter().enumerate() {
            match crate::game::sacrifice::sacrifice_permanent(state, *id, player, events)? {
                crate::game::sacrifice::SacrificeOutcome::Complete => {}
                // CR 601.2h: a mid-batch bar fails the Ward cost instead of
                // recording an unsacrificed permanent as paid. Settle unpaid
                // when no live set can still meet the threshold (earlier
                // batch spends stand); otherwise the payer retries with a
                // different set.
                crate::game::sacrifice::SacrificeOutcome::Prohibited => {
                    let live_pool: Vec<ObjectId> = permanents
                        .iter()
                        .copied()
                        .filter(|id| {
                            state
                                .objects
                                .get(id)
                                .is_some_and(|obj| obj.zone == Zone::Battlefield)
                                && !crate::game::static_abilities::object_cant_be_sacrificed_by(
                                    state, player, *id,
                                )
                        })
                        .collect();
                    if !sacrifice_pool_meets_aggregate_constraint(
                        state,
                        &live_pool,
                        crate::types::ability::SacrificeAggregateStat::TotalPower,
                        crate::types::ability::Comparator::GE,
                        threshold,
                    ) {
                        return settle_unless_selection_unpaid(
                            state,
                            player,
                            pending_effect,
                            trigger_event,
                            events,
                        );
                    }
                    return Err(EngineError::ActionNotAllowed(
                        "Cannot sacrifice this permanent as a cost".to_string(),
                    ));
                }
                crate::game::sacrifice::SacrificeOutcome::NeedsReplacementChoice(choice_player) => {
                    return Ok(pause_ward_sacrifice_payment(
                        state,
                        player,
                        pending_effect,
                        WardSacrificePaymentResume::MultiSacrifice {
                            remaining: chosen[index + 1..].to_vec(),
                        },
                        choice_player,
                        trigger_event,
                    ));
                }
            }
        }
    } else {
        if chosen.len() != 1 || !permanents.contains(&chosen[0]) {
            return Err(EngineError::InvalidAction(
                "Must select exactly one permanent to sacrifice".to_string(),
            ));
        }
        // CR 118.3 + CR 701.21a: same live-board submission revalidation as
        // the aggregate branch — a departed or barred selection rejects
        // before the sacrifice, never strands after it. Settle unpaid only
        // when the live pool can no longer cover the remaining count;
        // otherwise the payer retries with a live permanent.
        let selection_dead_or_barred = !state
            .objects
            .get(&chosen[0])
            .is_some_and(|obj| obj.zone == Zone::Battlefield)
            || crate::game::static_abilities::object_cant_be_sacrificed_by(
                state, player, chosen[0],
            );
        if selection_dead_or_barred {
            let live_count = permanents
                .iter()
                .filter(|&id| {
                    state
                        .objects
                        .get(id)
                        .is_some_and(|obj| obj.zone == Zone::Battlefield)
                        && !crate::game::static_abilities::object_cant_be_sacrificed_by(
                            state, player, *id,
                        )
                })
                .count();
            if live_count < remaining as usize {
                return settle_unless_selection_unpaid(
                    state,
                    player,
                    pending_effect,
                    trigger_event,
                    events,
                );
            }
            return Err(EngineError::InvalidAction(
                "The selected permanent can't be sacrificed by this player".to_string(),
            ));
        }
        // CR 118.3 + CR 601.2h + CR 702.21a (Ward atomicity): pre-validate
        // the FULL remaining set before committing ANY sacrifice. A
        // 2-remaining Ward whose second permanent is already barred (or gone)
        // settles unpaid here with nothing spent. `payment_transaction`
        // spans only Composite PayCost, so no replay restores a Ward
        // sacrifice committed mid-round-trip — the only atomic seam is to
        // refuse the first spend. Bars granted DURING the spend (replacement
        // pause) settle unpaid at the resume below; nothing committed
        // mid-round-trip is restorable.
        if remaining > 1 {
            let payable_others = permanents
                .iter()
                .filter(|&id| {
                    *id != chosen[0]
                        // CR 701.21a: only battlefield permanents can be
                        // sacrificed (see the resume re-derivation above).
                        && state
                            .objects
                            .get(id)
                            .is_some_and(|obj| obj.zone == Zone::Battlefield)
                        && !crate::game::static_abilities::object_cant_be_sacrificed_by(
                            state, player, *id,
                        )
                })
                .count();
            if payable_others < (remaining - 1) as usize {
                return settle_unless_selection_unpaid(
                    state,
                    player,
                    pending_effect,
                    trigger_event,
                    events,
                );
            }
        }

        if crate::game::scoped_unless_poll::owns_prompt(state, player, pending_effect.source_id) {
            return crate::game::scoped_unless_poll::record_sacrifice_pick(
                state,
                player,
                chosen[0],
                permanents,
                remaining,
                pending_effect,
                events,
            );
        }
        // The aggregate token poll admits exactly one sacrifice per seat.
        if token_unless_poll_owns_prompt(state, player, pending_effect.source_id) {
            return record_token_unless_sacrifice(state, player, chosen[0], events);
        }

        // CR 603.10a + CR 118.8: NOTE — sequential Ward multi-sacrifice is a separate
        // co-departed gap. Each Ward sacrifice is taken in its own action's `events`
        // (one permanent per round-trip, re-prompting for `remaining - 1`), so the
        // permanents paying one Ward cost are never stamped as a simultaneous departure
        // group; the `handle_sacrifice_for_cost` co-departed stamp does not apply here.
        // A co-departing observer therefore under-observes. Closing this would batch all
        // Ward sacrifices into one action (like `handle_sacrifice_for_cost`) — out of scope.
        match crate::game::sacrifice::sacrifice_permanent(state, chosen[0], player, events)? {
            crate::game::sacrifice::SacrificeOutcome::Complete => {}
            // CR 601.2h: a mid-payment bar fails the Ward cost instead
            // of recording an unsacrificed permanent as paid.
            crate::game::sacrifice::SacrificeOutcome::Prohibited => {
                return Err(EngineError::ActionNotAllowed(
                    "Cannot sacrifice this permanent as a cost".to_string(),
                ));
            }
            crate::game::sacrifice::SacrificeOutcome::NeedsReplacementChoice(choice_player) => {
                return Ok(pause_ward_sacrifice_payment(
                    state,
                    player,
                    pending_effect,
                    WardSacrificePaymentResume::Sequential {
                        permanents,
                        sacrificed: chosen[0],
                        remaining,
                    },
                    choice_player,
                    trigger_event,
                ));
            }
        }

        // If more sacrifices remain, re-prompt with updated eligible permanents
        if remaining > 1 {
            // CR 118.3: re-derive through the same bar-aware authority as
            // the offer — a bar granted mid-payment must not be re-offered.
            let eligible: Vec<ObjectId> = permanents
                .into_iter()
                .filter(|&id| {
                    id != chosen[0]
                        // CR 701.21a: only battlefield permanents can be
                        // sacrificed (see the resume re-derivation above).
                        && state
                            .objects
                            .get(&id)
                            .is_some_and(|obj| obj.zone == Zone::Battlefield)
                        && !crate::game::static_abilities::object_cant_be_sacrificed_by(
                            state, player, id,
                        )
                })
                .collect();
            // CR 118.3 + CR 601.2h: the spend (or a replacement post-effect
            // it ran) can shrink the pool BELOW the still-owed count —
            // installing the prompt then strands the payer at an
            // unsatisfiable choice. Take the decline path (fail the Ward
            // cost) instead; the just-spent sacrifice stands.
            if eligible.len() < (remaining - 1) as usize {
                return settle_unless_selection_unpaid(
                    state,
                    player,
                    pending_effect,
                    trigger_event,
                    events,
                );
            }
            state.set_waiting_for(WaitingFor::WardSacrificeChoice {
                player,
                permanents: eligible,
                pending_effect,
                remaining: remaining - 1,
                min_total_power: None,
                trigger_event,
            });
            return Ok(state.waiting_for.clone());
        }
    }

    finish_ward_sacrifice_payment(state, *pending_effect, events)
}

/// CR 118.12: Handle player's selection of a permanent to return to hand as unless cost.
pub(super) fn handle_unless_bounce_choice(
    state: &mut GameState,
    waiting_for: WaitingFor,
    chosen: Vec<ObjectId>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let WaitingFor::UnlessBounceChoice {
        player,
        permanents,
        pending_effect,
        remaining,
    } = waiting_for
    else {
        return Err(EngineError::InvalidAction(
            "Not waiting for unless bounce choice".to_string(),
        ));
    };

    if chosen.len() != 1 || !permanents.contains(&chosen[0]) {
        return Err(EngineError::InvalidAction(
            "Must select exactly one permanent to return to hand".to_string(),
        ));
    }

    let moved = chosen[0];
    match zone_pipeline::move_object(
        state,
        ZoneMoveRequest::cost(moved, Zone::Hand, pending_effect.source_id),
        events,
    ) {
        ZoneMoveResult::Done => finish_unless_bounce_payment(
            state,
            player,
            moved,
            permanents,
            pending_effect,
            remaining,
            events,
        ),
        ZoneMoveResult::NeedsChoice(_) => {
            state.pending_cost_move_resume = Some(PendingCostMoveResume::UnlessBouncePayment {
                player,
                moved,
                permanents,
                pending_effect,
                remaining,
            });
            Ok(state.waiting_for.clone())
        }
        ZoneMoveResult::NeedsAuraAttachmentChoice => {
            unreachable!("an unless return-to-hand cost cannot require an Aura attachment")
        }
    }
}

/// CR 118.11 + CR 118.12 + CR 616.1: Complete the paid unless-return tail
/// after the replacement-aware cost move was delivered or fully substituted.
fn finish_unless_bounce_payment(
    state: &mut GameState,
    player: PlayerId,
    moved: ObjectId,
    permanents: Vec<ObjectId>,
    pending_effect: Box<crate::types::game_state::PendingUnlessEffect>,
    remaining: u32,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if remaining > 1 {
        let eligible: Vec<ObjectId> = permanents
            .into_iter()
            .filter(|&id| id != moved && state.objects.contains_key(&id))
            .collect();
        state.set_waiting_for(WaitingFor::UnlessBounceChoice {
            player,
            permanents: eligible,
            pending_effect,
            remaining: remaining - 1,
        });
        return Ok(state.waiting_for.clone());
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&pending_effect.effect),
        source_id: pending_effect.source_id,
        subject: None,
    });

    set_active_priority(state);
    if let Some(report) = pending_effect
        .terminal_report
        .filter(|_| state.game_end.is_none())
    {
        report.publish(events);
    }
    resume_pending_continuation_if_priority(state, events)?;
    Ok(state.waiting_for.clone())
}

/// CR 118.11 + CR 118.12 + CR 616.1: Resume the typed unless-return cost
/// root after its selected permanent's replacement event settles.
pub(super) fn resume_unless_bounce_cost_move(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let Some(PendingCostMoveResume::UnlessBouncePayment {
        player,
        moved,
        permanents,
        pending_effect,
        remaining,
    }) = state.pending_cost_move_resume.take()
    else {
        unreachable!("unless bounce cost-move resume requires its typed continuation")
    };

    finish_unless_bounce_payment(
        state,
        player,
        moved,
        permanents,
        pending_effect,
        remaining,
        events,
    )
}

/// CR 117.3b + CR 800.4j: consume an answered prompt (an unless payment, an
/// optional effect, a tribute choice) by handing the resolution back to the
/// active player's priority. Once the active player has
/// left the game, the next player in turn order still in the game receives it
/// instead, and `priority_player` names the same seat.
pub(crate) fn set_active_priority(state: &mut GameState) {
    let player = living_priority_seat(state);
    state.set_waiting_for(WaitingFor::Priority { player });
    state.priority_player = player;
}

/// CR 101.4: a pick answering an open choose-all-then-act poll. The last
/// answer settles the poll; the reducer epilogue runs this action's post-action
/// pipeline when the settle leaves a priority wait (the ward-choice arms return
/// their wait to it).
fn answer_simultaneous_unless_pick(
    state: &mut GameState,
    prompt: &WaitingFor,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let event_start = events.len();
    match effects::simultaneous_unless::answer_pick(state, prompt, chosen)
        .map_err(|error| EngineError::InvalidAction(error.to_string()))?
    {
        effects::simultaneous_unless::WalkOutcome::Prompted => Ok(state.waiting_for.clone()),
        effects::simultaneous_unless::WalkOutcome::Complete => settle_simultaneous_unless(
            state,
            events,
            SettlePipeline::ReducerEpilogue { event_start },
        ),
    }
}

/// Who runs the post-action pipeline after a poll's last answer is settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettlePipeline {
    /// The answering handler returns its result directly, so the settle runs
    /// the pipeline over the action's events from `event_start`.
    RunFrom { event_start: usize },
    /// The answering handler returns its wait to the reducer, whose epilogue
    /// runs the pipeline under a priority wait. Any other wait the settle leaves
    /// gets no pipeline there, so the settle runs it over the action's events
    /// from `event_start`, as `RunFrom` does.
    ReducerEpilogue { event_start: usize },
}

/// CR 101.4 + CR 608.2f: the last answer of a choose-all-then-act poll is in;
/// every chosen action happens together and the resolution continues.
/// CR 117.3b + CR 800.4j: priority is provisionally the active player's (or the
/// next living seat's), the seat the completed resolution's own grant names.
/// Exactly one post-action pipeline runs for the answer (CR 603.3 triggers,
/// CR 704.3 state-based actions). A delivery paused on a CR 616.1 replacement
/// choice leaves that choice as the wait; its resume runs the rest.
fn settle_simultaneous_unless(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    pipeline: SettlePipeline,
) -> Result<WaitingFor, EngineError> {
    // Taking the carrier releases the poll's hold on its resolution, so no
    // priority wait ever coexists with a live carrier (CR 117.2e).
    let carrier = state.pending_simultaneous_unless.take().ok_or_else(|| {
        EngineError::InvalidAction("CR 101.4: no unless poll to settle".to_string())
    })?;
    set_active_priority(state);
    match effects::simultaneous_unless::deliver(state, *carrier, events, 0)
        .map_err(|error| EngineError::InvalidAction(format!("{error:?}")))?
    {
        effects::simultaneous_unless::DeliveryOutcome::Paused => {
            return Ok(state.waiting_for.clone());
        }
        effects::simultaneous_unless::DeliveryOutcome::Delivered { .. } => {}
    }
    resume_pending_continuation_if_priority(state, events)?;
    let pipeline_start = match pipeline {
        SettlePipeline::RunFrom { event_start } => Some(event_start),
        // CR 603.2 + CR 603.3 + CR 616.1: a delivery whose later work left a
        // non-priority wait leaves the reducer epilogue no pipeline to run.
        // A delivery paused on a step's or the batch's CR 616.1
        // choice holds its completed events
        // (`SimultaneousUnlessDelivery.held_events` / the batch's
        // `deferred_events`), so no pipeline collects them before the delivery
        // completes (CR 603.10). This pipeline collects the triggers of the
        // events that remain in the buffer. The collected triggers wait in the
        // deferred queue until a player would receive priority.
        SettlePipeline::ReducerEpilogue { event_start } => {
            (!matches!(state.waiting_for, WaitingFor::Priority { .. })).then_some(event_start)
        }
    };
    if let Some(event_start) = pipeline_start {
        let default_wf = state.waiting_for.clone();
        let wf = engine_priority::run_post_action_pipeline_from(
            state,
            events,
            event_start,
            &default_wf,
            false,
            false,
        )?;
        state.set_waiting_for(wf);
    }
    Ok(state.waiting_for.clone())
}

fn action_result(events: &mut Vec<GameEvent>, waiting_for: WaitingFor) -> ActionResult {
    ActionResult::applied(std::mem::take(events), waiting_for)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::game::game_object::GameObject;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityCondition, AbilityDefinition, AbilityKind, CardSelectionMode, ControllerRef,
        CostCategory, ManaContribution, ManaProduction, QuantityExpr, ResolvedAbility,
        SacrificeCost, StaticDefinition, SubAbilityLink, TriggerDefinition, TypedFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::card_type::CoreType;
    use crate::types::game_state::{
        AutoMayChoice, MayTriggerAutoChoiceKey, MayTriggerOrigin, PendingUnlessEffect,
    };
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::PlayerId;
    use crate::types::statics::{ProhibitionScope, StaticMode};
    use crate::types::TriggerMode;

    /// Build a two-player game where P0 controls a Tamiyo stand-in carrying
    /// `CantCauseForcedAction { cause: Opponents, actions: [Discards, SacrificesPermanent] }`
    /// on the battlefield, and `static_mode_presence` is `all_present` (the
    /// `GameState::new_two_player` default), so `forced_action_muzzled` scans
    /// the battlefield and finds the protecting static.
    fn muzzled_tamiyo_state() -> GameState {
        let mut state = GameState::new_two_player(42);
        let mut tamiyo = GameObject::new(
            ObjectId(500),
            CardId(1),
            PlayerId(0),
            "Tamiyo stand-in".to_string(),
            Zone::Battlefield,
        );
        tamiyo
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantCauseForcedAction {
                cause: ProhibitionScope::Opponents,
                actions: vec![CostCategory::Discards, CostCategory::SacrificesPermanent],
            }));
        state.objects.insert(ObjectId(500), tamiyo);
        state.battlefield.push_back(ObjectId(500));
        state
    }

    fn payment_root(value: i32) -> ResolvedAbility {
        ResolvedAbility::new(gain_life(value), vec![], ObjectId(100), PlayerId(0))
    }

    fn payment_condition(positive: bool) -> AbilityCondition {
        if positive {
            AbilityCondition::effect_performed()
        } else {
            AbilityCondition::Not {
                condition: Box::new(AbilityCondition::effect_performed()),
            }
        }
    }

    /// Mechanism control: the public payment action, rather than a call to the
    /// epilogue, must publish the payment result to the ordinary chain evaluator.
    fn payment_state(
        root: ResolvedAbility,
        cost: AbilityCost,
        remaining: Vec<PlayerId>,
    ) -> GameState {
        let mut state = GameState::new_two_player(9943);
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost,
            pending_effect: Box::new(root.into()),
            trigger_event: None,
            effect_description: None,
            remaining,
            affected_object: None,
            repeat: None,
        };
        state
    }

    fn zero_payment() -> AbilityCost {
        AbilityCost::Mana {
            cost: ManaCost::zero(),
        }
    }

    fn payment_action(state: &mut GameState, pay: bool) -> ActionResult {
        crate::game::engine::apply_as_current(state, GameAction::PayUnlessCost { pay })
            .expect("public payment action")
    }

    #[test]
    fn payment_outcome_class_round_trips() {
        let positive = AbilityCondition::effect_performed();
        let negative = payment_condition(false);
        let conditions = [
            (positive.clone(), true),
            (negative.clone(), false),
            (
                AbilityCondition::And {
                    conditions: vec![positive.clone(), positive.clone()],
                },
                true,
            ),
            (
                AbilityCondition::Or {
                    conditions: vec![negative.clone(), positive.clone()],
                },
                true,
            ),
            (
                AbilityCondition::Not {
                    condition: Box::new(AbilityCondition::And {
                        conditions: vec![positive.clone(), positive],
                    }),
                },
                false,
            ),
        ];
        for (condition, expected_paid_truth) in conditions {
            for pay in [false, true] {
                for link in [
                    SubAbilityLink::ContinuationStep,
                    SubAbilityLink::SequentialSibling,
                ] {
                    let mut root = payment_root(5);
                    let mut child = payment_root(3);
                    child.condition = Some(condition.clone());
                    child.sub_link = link;
                    let mut tail = payment_root(7);
                    tail.sub_link = SubAbilityLink::SequentialSibling;
                    child.sub_ability = Some(Box::new(tail));
                    root.sub_ability = Some(Box::new(child));
                    let mut state = payment_state(root, zero_payment(), vec![]);
                    let result = payment_action(&mut state, pay);
                    // OR(Not(P),P) is true for either outcome; other rows flip.
                    let truth = matches!(condition, AbilityCondition::Or { .. })
                        || pay == expected_paid_truth;
                    assert_eq!(
                        state.players[0].life,
                        20 + if pay { 0 } else { 5 } + if truth { 3 } else { 0 } + 7,
                        "pay={pay}, condition={condition:?}, link={link:?}"
                    );
                    assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
                }
            }
        }
        for pay in [false, true] {
            let mut root = payment_root(5);
            let mut child = payment_root(3);
            child.condition = Some(payment_condition(false));
            child.else_ability = Some(Box::new(payment_root(11)));
            root.sub_ability = Some(Box::new(child));
            let mut state = payment_state(root, zero_payment(), vec![]);
            payment_action(&mut state, pay);
            assert_eq!(
                state.players[0].life,
                if pay { 31 } else { 28 },
                "normal evaluator selects else once"
            );
            for link in [
                SubAbilityLink::ContinuationStep,
                SubAbilityLink::SequentialSibling,
            ] {
                let mut root = payment_root(5);
                let mut child = payment_root(3);
                child.sub_link = link;
                root.sub_ability = Some(Box::new(child));
                let mut state = payment_state(root, zero_payment(), vec![]);
                payment_action(&mut state, pay);
                assert_eq!(
                    state.players[0].life,
                    if pay {
                        if link == SubAbilityLink::SequentialSibling {
                            23
                        } else {
                            20
                        }
                    } else {
                        28
                    }
                );
            }
            let mut state = payment_state(payment_root(5), zero_payment(), vec![]);
            state.cost_payment_failed_flag = pay;
            payment_action(&mut state, pay);
            assert_eq!(state.players[0].life, if pay { 20 } else { 25 });
            if pay {
                assert!(
                    !state.cost_payment_failed_flag,
                    "no-child success clears stale failure"
                );
            }
        }
    }

    #[test]
    fn payment_outcome_poll_and_independent_decision_lifetime() {
        for last_pays in [false, true] {
            let mut root = payment_root(5);
            let mut unpaid = payment_root(3);
            unpaid.condition = Some(payment_condition(false));
            unpaid.sub_link = SubAbilityLink::SequentialSibling;
            let mut independent = payment_root(7);
            independent.sub_link = SubAbilityLink::SequentialSibling;
            unpaid.sub_ability = Some(Box::new(independent));
            root.sub_ability = Some(Box::new(unpaid));
            let mut state = payment_state(root, zero_payment(), vec![PlayerId(1)]);
            payment_action(&mut state, false);
            assert_eq!(
                state.players[0].life, 20,
                "first decline only advances poll"
            );
            assert!(
                matches!(&state.waiting_for, WaitingFor::UnlessPayment { player: PlayerId(1), remaining, .. } if remaining.is_empty())
            );
            payment_action(&mut state, last_pays);
            assert_eq!(state.players[0].life, if last_pays { 27 } else { 35 });
            assert_eq!(state.players[1].life, 20);
        }
        for attempted_payment in [false, true] {
            let mut root = payment_root(5);
            let mut second = payment_root(100);
            second.sub_link = SubAbilityLink::SequentialSibling;
            second.unless_pay = Some(crate::types::ability::UnlessPayModifier {
                cost: zero_payment(),
                payer: TargetFilter::Controller,
            });
            let mut paid = payment_root(3);
            paid.condition = Some(AbilityCondition::effect_performed());
            let mut tail = payment_root(7);
            tail.sub_link = SubAbilityLink::SequentialSibling;
            paid.sub_ability = Some(Box::new(tail));
            second.sub_ability = Some(Box::new(paid));
            root.sub_ability = Some(Box::new(second));
            let mut state = payment_state(
                root,
                AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                },
                vec![],
            );
            assert_eq!(
                state.players[0].mana_pool.total(),
                0,
                "attempted payment really lacks resources"
            );
            assert!(
                state.battlefield.is_empty(),
                "no auto-tap source can make the payment possible"
            );
            payment_action(&mut state, attempted_payment);
            assert_eq!(state.players[0].life, 25);
            assert_eq!(
                state.players[0].mana_pool.total(),
                0,
                "failed cost has no partial mana mutation"
            );
            assert!(
                matches!(state.waiting_for, WaitingFor::UnlessPayment { cost: AbilityCost::Mana { ref cost }, .. } if *cost == ManaCost::zero())
            );
            payment_action(&mut state, true);
            assert_eq!(
                state.players[0].life, 35,
                "second payment and independent tail execute once"
            );
            assert!(!state.cost_payment_failed_flag);
        }
    }

    #[test]
    fn payment_outcome_does_not_promote_other_outcome_signals() {
        for link in [
            SubAbilityLink::ContinuationStep,
            SubAbilityLink::SequentialSibling,
        ] {
            let mut root = payment_root(100);
            let mut child = payment_root(3);
            child.sub_link = link;
            child.condition = Some(AbilityCondition::EffectOutcome {
                signal: crate::types::ability::EffectOutcomeSignal::CurrentScopeSucceeded,
            });
            root.sub_ability = Some(Box::new(child));
            let mut state = payment_state(root, zero_payment(), vec![]);
            state.cost_payment_failed_flag = true;
            payment_action(&mut state, true);
            assert_eq!(
                state.players[0].life,
                if link == SubAbilityLink::SequentialSibling {
                    23
                } else {
                    20
                }
            );
            assert!(!state.cost_payment_failed_flag);
        }
    }

    #[test]
    fn payment_outcome_choose_cost_publishes_paid_context() {
        let mut root = payment_root(100);
        let mut child = payment_root(3);
        child.condition = Some(AbilityCondition::And {
            conditions: vec![
                AbilityCondition::effect_performed(),
                AbilityCondition::effect_performed(),
            ],
        });
        root.sub_ability = Some(Box::new(child));
        let mut state = payment_state(root.clone(), zero_payment(), vec![]);
        state.waiting_for = WaitingFor::UnlessPaymentChooseCost {
            player: PlayerId(0),
            costs: vec![zero_payment()],
            pending_effect: Box::new(root.into()),
            trigger_event: None,
            effect_description: None,
            remaining_choices: vec![],
            chosen: vec![],
            affected_object: None,
        };
        crate::game::engine::apply_as_current(
            &mut state,
            GameAction::ChooseUnlessCostBranch {
                choice: crate::types::actions::UnlessCostBranch::Pay { index: 0 },
            },
        )
        .expect("choose legal zero branch");
        assert_eq!(state.players[0].life, 23);
    }

    #[test]
    fn payment_outcome_incoming_gate_and_singleton_rebindings() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::ability::TargetChoiceTiming;
        use crate::types::counter::CounterType;
        for binding in 0..4 {
            for gate in [
                AbilityCondition::effect_performed(),
                AbilityCondition::And {
                    conditions: vec![
                        AbilityCondition::effect_performed(),
                        AbilityCondition::effect_performed(),
                    ],
                },
                AbilityCondition::Or {
                    conditions: vec![
                        AbilityCondition::effect_performed(),
                        AbilityCondition::effect_performed(),
                    ],
                },
            ] {
                for pay in [false, true] {
                    let mut scenario = GameScenario::new();
                    let subject = scenario.add_creature(P1, "Singleton recipient", 2, 2).id();
                    let mut state = scenario.build().state().clone();
                    if binding == 3 {
                        state
                            .objects
                            .get_mut(&subject)
                            .unwrap()
                            .counters_mut(Reader::Outside)
                            .insert(CounterType::Plus1Plus1, 1);
                    }
                    let filter = if binding == 1 {
                        TargetFilter::Typed(
                            TypedFilter::creature()
                                .controller(ControllerRef::ChosenPlayer { index: 0 }),
                        )
                    } else {
                        TargetFilter::Typed(TypedFilter::creature())
                    };
                    let mut root = ResolvedAbility::new(
                        Effect::PutCounter {
                            counter_type: CounterType::Plus1Plus1,
                            count: QuantityExpr::Fixed { value: 1 },
                            target: filter,
                        },
                        if binding == 0 {
                            vec![TargetRef::Object(subject)]
                        } else {
                            vec![]
                        },
                        subject,
                        P0,
                    );
                    if binding == 1 {
                        root.chosen_players = vec![P1];
                    }
                    if binding >= 2 {
                        root.target_choice_timing = TargetChoiceTiming::Resolution;
                    }
                    if binding == 3 {
                        root.effect = Effect::ChooseCounterKind {
                            target: TargetFilter::Typed(TypedFilter::creature()),
                            domain: crate::types::ability::CounterKindDomain::OnTarget,
                            chooser: crate::types::ability::CounterKindChooser::Controller,
                        };
                    }
                    root.condition = Some(gate.clone());
                    root.context.optional_effect_performed = true;
                    let mut unpaid = payment_root(3);
                    unpaid.condition = Some(payment_condition(false));
                    unpaid.sub_link = SubAbilityLink::SequentialSibling;
                    root.sub_ability = Some(Box::new(unpaid));
                    state.waiting_for = WaitingFor::UnlessPayment {
                        player: P0,
                        cost: zero_payment(),
                        pending_effect: Box::new(root.into()),
                        trigger_event: None,
                        effect_description: None,
                        remaining: vec![],
                        affected_object: None,
                        repeat: None,
                    };
                    let result = payment_action(&mut state, pay);
                    assert_eq!(
                        state.objects[&subject]
                            .counters(Reader::Outside)
                            .get(&CounterType::Plus1Plus1)
                            .copied()
                            .unwrap_or(0),
                        if binding == 3 { 1 } else { u32::from(!pay) },
                        "incoming gate must admit unpaid root, binding={binding}, gate={gate:?}"
                    );
                    assert_eq!(state.players[0].life, if pay { 20 } else { 23 }, "outgoing result is this payment, not the incoming true or delivered counter");
                    assert_eq!(result.events.iter().filter(|event| matches!(event, GameEvent::CounterAdded { object_id, .. } if *object_id == subject)).count(), usize::from(!pay && binding != 3));
                    if binding == 3 {
                        assert_eq!(
                            state.chosen_counter_kind_this_resolution,
                            if pay {
                                None
                            } else {
                                Some(CounterType::Plus1Plus1)
                            }
                        );
                    }
                    assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
                }
            }
        }
    }

    #[test]
    fn payment_outcome_override_expires_before_fresh_repeat_iteration() {
        let mut root = payment_root(5);
        root.repeat_until = Some(crate::types::ability::RepeatContinuation::ControllerChoice);
        root.context.optional_effect_performed = true;
        root.condition = Some(AbilityCondition::effect_performed());
        let mut unpaid = payment_root(3);
        unpaid.sub_link = SubAbilityLink::SequentialSibling;
        unpaid.condition = Some(payment_condition(false));
        root.sub_ability = Some(Box::new(unpaid));
        let mut state = payment_state(root, zero_payment(), vec![]);
        payment_action(&mut state, false);
        assert_eq!(
            state.players[0].life, 28,
            "first admitted execution carries Decline"
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::RepeatDecision { .. }
        ));
        crate::game::engine::apply_as_current(
            &mut state,
            GameAction::DecideOptionalEffect { accept: true },
        )
        .expect("fresh repeat is its own instruction");
        assert_eq!(
            state.players[0].life, 33,
            "fresh execution has its own performed result, not stale Decline"
        );
        crate::game::engine::apply_as_current(
            &mut state,
            GameAction::DecideOptionalEffect { accept: false },
        )
        .expect("stop repeating");
        assert_eq!(state.players[0].life, 33);
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    #[test]
    fn payment_outcome_counted_repeat_and_while_iterations_are_fresh() {
        use crate::game::scenario::{GameScenario, P0};
        let mut scenario = GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let mut definition = AbilityDefinition::new(AbilityKind::Spell, gain_life(5));
        definition.repeat_for = Some(QuantityExpr::Fixed { value: 2 });
        definition.unless_pay = Some(crate::types::ability::UnlessPayModifier {
            cost: zero_payment(),
            payer: TargetFilter::Controller,
        });
        let mut rider = AbilityDefinition::new(AbilityKind::Database, gain_life(3));
        rider.condition = Some(payment_condition(false));
        rider.sub_link = SubAbilityLink::SequentialSibling;
        definition.sub_ability = Some(Box::new(rider));
        let spell = scenario
            .add_spell_to_hand(P0, "Counted payment mechanism", true)
            .with_mana_cost(ManaCost::zero())
            .with_ability_definition(definition)
            .id();
        let mut runner = scenario.build();
        let first = runner.cast(spell).resolve();
        assert!(matches!(
            first.final_waiting_for(),
            WaitingFor::UnlessPayment { .. }
        ));
        runner
            .act(GameAction::PayUnlessCost { pay: false })
            .expect("first iteration unpaid");
        assert_eq!(runner.life(P0), 28);
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::UnlessPayment { .. }),
            "next counted iteration retains its actual question"
        );
        runner
            .act(GameAction::PayUnlessCost { pay: true })
            .expect("fresh second iteration paid");
        assert_eq!(
            runner.life(P0),
            28,
            "old Decline must not reach the second payment"
        );
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));

        let mut root = payment_root(5);
        root.context.optional_effect_performed = true;
        root.repeat_until = Some(crate::types::ability::RepeatContinuation::WhileCondition {
            condition: Box::new(AbilityCondition::effect_performed()),
            max_iterations: Some(1),
        });
        let mut unpaid = payment_root(3);
        unpaid.condition = Some(payment_condition(false));
        unpaid.sub_link = SubAbilityLink::SequentialSibling;
        root.sub_ability = Some(Box::new(unpaid));
        let mut state = payment_state(root, zero_payment(), vec![]);
        payment_action(&mut state, false);
        assert_eq!(
            state.players[0].life, 33,
            "only the first synchronous iteration carries the known Decline"
        );
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    fn resumed_payment_root(source: ObjectId) -> ResolvedAbility {
        let mut root = payment_root(100);
        root.source_id = source;
        let mut paid = payment_root(3);
        paid.condition = Some(AbilityCondition::And {
            conditions: vec![
                AbilityCondition::effect_performed(),
                AbilityCondition::effect_performed(),
            ],
        });
        paid.sub_link = SubAbilityLink::SequentialSibling;
        let mut unpaid = payment_root(7);
        unpaid.condition = Some(payment_condition(false));
        unpaid.sub_link = SubAbilityLink::SequentialSibling;
        let mut independent = payment_root(11);
        independent.sub_link = SubAbilityLink::SequentialSibling;
        unpaid.sub_ability = Some(Box::new(independent));
        paid.sub_ability = Some(Box::new(unpaid));
        root.sub_ability = Some(Box::new(paid));
        root
    }

    fn redirect_to(destination: Zone) -> Effect {
        Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: None,
            destination,
            target: TargetFilter::SelfRef,
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            enters_modified_if: None,
            face_down_profile: None,
        }
    }

    #[test]
    fn payment_outcome_resume_negative_guards_have_positive_opposites() {
        for pay in [false, true] {
            let mut state =
                payment_state(resumed_payment_root(ObjectId(100)), zero_payment(), vec![]);
            payment_action(&mut state, pay);
            assert_eq!(state.players[0].life, if pay { 34 } else { 138 },
                "the exact resume fixture's suppressed head and unpaid rider both have positive unpaid counterparts");
        }
    }

    #[test]
    fn payment_outcome_until_stop_body_preserves_incoming_gate() {
        use crate::game::scenario::{GameScenario, P0};
        for pay in [false, true] {
            let mut scenario = GameScenario::new();
            let card = scenario.add_card_to_library_top(P0, "Stop-loop card");
            let mut root = ResolvedAbility::new(
                redirect_to(Zone::Hand),
                vec![TargetRef::Object(card)],
                card,
                P0,
            );
            root.condition = Some(AbilityCondition::effect_performed());
            root.context.optional_effect_performed = true;
            root.repeat_until = Some(
                crate::types::ability::RepeatContinuation::UntilStopConditions {
                    stop_on_put_to_hand: true,
                    stop_on_duplicate_exiled_names: false,
                },
            );
            let mut unpaid = payment_root(3);
            unpaid.condition = Some(payment_condition(false));
            unpaid.sub_link = SubAbilityLink::SequentialSibling;
            root.sub_ability = Some(Box::new(unpaid));
            let mut state = scenario.build().state().clone();
            state.waiting_for = WaitingFor::UnlessPayment {
                player: P0,
                cost: zero_payment(),
                pending_effect: Box::new(root.into()),
                trigger_event: None,
                effect_description: None,
                remaining: vec![],
                affected_object: None,
                repeat: None,
            };
            payment_action(&mut state, pay);
            assert_eq!(
                state.objects[&card].zone,
                if pay { Zone::Library } else { Zone::Hand }
            );
            assert_eq!(state.players[0].life, if pay { 20 } else { 23 });
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        }
    }

    #[test]
    fn successful_resume_counter_addition_carries_same_chosen_outcome() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::ability::{
            QuantityModification, ReplacementDefinition, ReplacementMode, ReplacementPlayerScope,
        };
        use crate::types::player::PlayerCounterKind;
        use crate::types::replacements::ReplacementEvent;
        for prevent in [false, true] {
            let mut scenario = GameScenario::new();
            let mut replacement = ReplacementDefinition::new(ReplacementEvent::AddCounter);
            replacement.mode = ReplacementMode::Optional { decline: None };
            replacement.valid_player = Some(ReplacementPlayerScope::AnyPlayer);
            replacement.quantity_modification = Some(QuantityModification::Prevent);
            let source = scenario
                .add_creature(P0, "Counter-payment witness", 1, 1)
                .with_replacement_definition(replacement)
                .id();
            let mut state = scenario.build().state().clone();
            state.waiting_for = WaitingFor::UnlessPayment {
                player: P0,
                cost: AbilityCost::GetPlayerCounters {
                    counter_kind: PlayerCounterKind::Poison,
                    count: 1,
                },
                pending_effect: Box::new(resumed_payment_root(source).into()),
                trigger_event: None,
                effect_description: None,
                remaining: vec![],
                affected_object: None,
                repeat: None,
            };
            payment_action(&mut state, true);
            let index = match &state.waiting_for {
                WaitingFor::ReplacementChoice { candidates, .. } => candidates
                    .iter()
                    .position(|candidate| {
                        candidate.description == if prevent { "Accept" } else { "Decline" }
                    })
                    .expect("replacement answer"),
                other => panic!("counter payment must really pause: {other:?}"),
            };
            assert!(matches!(
                state.pending_cost_move_resume,
                Some(PendingCostMoveResume::CounterAdditionUnlessPayment { .. })
            ));
            assert_eq!(
                state.players[0].life, 20,
                "no rider runs before cost settlement"
            );
            crate::game::engine::apply_as_current(
                &mut state,
                GameAction::ChooseReplacement { index },
            )
            .expect("settle counter payment replacement");
            assert_eq!(
                state.players[0].poison_counters,
                if prevent { 0 } else { 1 }
            );
            assert_eq!(
                state.players[0].life, 34,
                "paid compound child +3 and independent +11, no unpaid +7/head +100"
            );
            assert!(state.pending_cost_move_resume.is_none());
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        }
    }

    #[test]
    fn successful_resume_random_discard_remainder_carries_same_chosen_outcome() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::ability::{DiscardSelfScope, ReplacementDefinition, ReplacementMode};
        use crate::types::replacements::ReplacementEvent;
        for redirect in [false, true] {
            let mut scenario = GameScenario::new();
            let replacement = ReplacementDefinition::new(ReplacementEvent::Moved)
                .destination_zone(Zone::Graveyard)
                .mode(ReplacementMode::Optional { decline: None })
                .execute(AbilityDefinition::new(
                    AbilityKind::Spell,
                    redirect_to(Zone::Exile),
                ));
            scenario
                .add_creature(P1, "Discard redirect witness", 1, 1)
                .with_replacement_definition(replacement);
            let source = scenario.add_creature(P0, "Payment source", 2, 2).id();
            let hand = (0..3)
                .map(|i| scenario.add_card_to_hand(P0, &format!("Discard candidate {i}")))
                .collect::<Vec<_>>();
            let mut state = scenario.build().state().clone();
            state.waiting_for = WaitingFor::UnlessPayment {
                player: P0,
                cost: AbilityCost::Discard {
                    count: QuantityExpr::Fixed { value: 2 },
                    filter: None,
                    selection: CardSelectionMode::Random,
                    self_scope: DiscardSelfScope::FromHand,
                },
                pending_effect: Box::new(resumed_payment_root(source).into()),
                trigger_event: None,
                effect_description: None,
                remaining: vec![],
                affected_object: None,
                repeat: None,
            };
            let mut events = payment_action(&mut state, true).events;
            let mut pauses = 0;
            while let WaitingFor::ReplacementChoice { candidates, .. } = &state.waiting_for {
                assert!(matches!(
                    state.pending_cost_move_resume,
                    Some(PendingCostMoveResume::RandomDiscardUnlessPayment(_))
                ));
                assert_eq!(
                    state.players[0].life, 20,
                    "riders wait for the entire batch"
                );
                let index = candidates
                    .iter()
                    .position(|candidate| {
                        candidate.description == if redirect { "Accept" } else { "Decline" }
                    })
                    .expect("redirect choice");
                pauses += 1;
                assert!(pauses <= 2, "each owed random discard pauses once");
                events.extend(
                    crate::game::engine::apply_as_current(
                        &mut state,
                        GameAction::ChooseReplacement { index },
                    )
                    .expect("settle next random cost move")
                    .events,
                );
            }
            assert_eq!(pauses, 2, "nonempty remainder really resumed");
            assert_eq!(
                hand.iter()
                    .filter(|id| state.objects[id].zone
                        == if redirect {
                            Zone::Exile
                        } else {
                            Zone::Graveyard
                        })
                    .count(),
                2
            );
            assert_eq!(
                hand.iter()
                    .filter(|id| state.objects[id].zone == Zone::Hand)
                    .count(),
                1
            );
            assert_eq!(state.players[0].life, 34);
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(event, GameEvent::LifeChanged { amount: 3, .. }))
                    .count(),
                1
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(event, GameEvent::LifeChanged { amount: 11, .. }))
                    .count(),
                1
            );
            assert!(state.pending_cost_move_resume.is_none());
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        }
    }

    #[test]
    fn successful_resume_deferred_mana_life_carries_same_chosen_outcome() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::ability::{
            ChooseOneOfKind, PlayerFilter, QuantityModification, ReplacementDefinition,
        };
        use crate::types::mana::{ManaColor, ManaCostShard};
        use crate::types::replacements::ReplacementEvent;
        let mut scenario = GameScenario::new();
        let replacement = ReplacementDefinition::new(ReplacementEvent::LoseLife)
            .quantity_modification(QuantityModification::Plus { value: 0 })
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChooseOneOf {
                    chooser: PlayerFilter::Controller,
                    branches: vec![AbilityDefinition::new(AbilityKind::Spell, gain_life(1))],
                    kind: ChooseOneOfKind::Ordinary,
                },
            ));
        let source = scenario
            .add_creature(P0, "Life replacement witness", 1, 1)
            .with_replacement_definition(replacement)
            .id();
        let land = scenario.add_basic_land(P0, ManaColor::White);
        let mut state = scenario.build().state().clone();
        state.players[0].energy = 2;
        state.waiting_for = WaitingFor::UnlessPayment {
            player: P0,
            cost: AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::PhyrexianBlack],
                    generic: 1,
                },
            },
            pending_effect: Box::new(resumed_payment_root(source).into()),
            trigger_event: None,
            effect_description: None,
            remaining: vec![],
            affected_object: None,
            repeat: None,
        };
        let mut events = payment_action(&mut state, true).events;
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::ChooseOneOfBranch { player: P0, .. }
            ),
            "life replacement post-effect owns a real choice: waiting={:?}, events={events:?}",
            state.waiting_for,
        );
        assert!(state.pending_deferred_life_cost_resume.is_some());
        assert_eq!(
            state.players[0].life, 18,
            "Phyrexian life already paid, no rider yet"
        );
        assert!(state.objects[&land].tapped);
        assert_eq!(state.players[0].mana_pool.total(), 0);
        assert_eq!(state.players[0].energy, 2);
        for amount in [100, 1, 3, 7, 11] {
            assert!(!events.iter().any(|event| matches!(
                event,
                GameEvent::LifeChanged { player_id: P0, amount: actual, .. } if *actual == amount
            )), "no root, replacement branch or rider before the choice: {amount}");
        }
        events.extend(
            crate::game::engine::apply_as_current(
                &mut state,
                GameAction::ChooseBranch { index: 0 },
            )
            .expect("finish replacement, then the paid unless outcome")
            .events,
        );
        // CR 118.12: The chosen payment outcome owns the conditional riders.
        assert_eq!(
            state.players[0].life, 33,
            "-2 life, replacement +1, paid child +3, independent tail +11 exactly once"
        );
        assert_eq!(state.players[0].energy, 2);
        for amount in [-2, 1, 3, 11] {
            assert_eq!(
                events.iter().filter(|event| matches!(
                    event,
                    GameEvent::LifeChanged { player_id: P0, amount: actual, .. } if *actual == amount
                )).count(),
                1,
                "payment, replacement and riders occur exactly once: {amount}"
            );
        }
        for amount in [100, 7] {
            assert!(!events.iter().any(|event| matches!(
                event,
                GameEvent::LifeChanged { player_id: P0, amount: actual, .. } if *actual == amount
            )), "paid unless suppresses the root and unpaid rider: {amount}");
        }
        assert!(state.pending_deferred_life_cost_resume.is_none());
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
    }

    #[test]
    fn mixed_unless_payment_is_rejected_without_spending_resources() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::ability::{
            ChooseOneOfKind, PlayerFilter, QuantityModification, ReplacementDefinition,
        };
        use crate::types::mana::{ManaColor, ManaCostShard};
        use crate::types::replacements::ReplacementEvent;

        // Synthetic unsupported-adapter boundary, not printed-card semantics.
        // The supported Mana sister above positively reaches this replacement.
        for pay in [true, false] {
            let mut scenario = GameScenario::new();
            let replacement = ReplacementDefinition::new(ReplacementEvent::LoseLife)
                .quantity_modification(QuantityModification::Plus { value: 0 })
                .execute(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::ChooseOneOf {
                        chooser: PlayerFilter::Controller,
                        branches: vec![AbilityDefinition::new(AbilityKind::Spell, gain_life(1))],
                        kind: ChooseOneOfKind::Ordinary,
                    },
                ));
            let source = scenario
                .add_creature(P0, "Life replacement witness", 1, 1)
                .with_replacement_definition(replacement)
                .id();
            let land = scenario.add_basic_land(P0, ManaColor::White);
            let mut state = scenario.build().state().clone();
            state.players[0].energy = 2;
            let cost = AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Mana {
                        cost: ManaCost::Cost {
                            shards: vec![ManaCostShard::PhyrexianBlack],
                            generic: 1,
                        },
                    },
                    AbilityCost::PayEnergy {
                        amount: QuantityExpr::Fixed { value: 1 },
                    },
                ],
            };
            state.waiting_for = WaitingFor::UnlessPayment {
                player: P0,
                cost: cost.clone(),
                pending_effect: Box::new(resumed_payment_root(source).into()),
                trigger_event: None,
                effect_description: None,
                remaining: vec![],
                affected_object: None,
                repeat: None,
            };
            assert!(matches!(
                &state.waiting_for,
                WaitingFor::UnlessPayment { player: P0, cost: actual, pending_effect, .. }
                    if actual == &cost && pending_effect.source_id == source
            ));
            assert_eq!(state.players[0].life, 20);
            assert!(!state.objects[&land].tapped);
            assert_eq!(state.players[0].mana_pool.total(), 0);
            assert_eq!(state.players[0].energy, 2);
            let events = payment_action(&mut state, pay).events;
            assert_eq!(state.players[0].life, 138, "unpaid root +100/+7/+11");
            assert!(!state.objects[&land].tapped);
            assert_eq!(state.players[0].mana_pool.total(), 0);
            assert_eq!(state.players[0].energy, 2);
            for amount in [100, 7, 11] {
                assert_eq!(events.iter().filter(|event| matches!(
                    event,
                    GameEvent::LifeChanged { player_id: P0, amount: actual, .. } if *actual == amount
                )).count(), 1, "unpaid route executes once: {amount}");
            }
            for amount in [-2, 1, 3] {
                assert!(!events.iter().any(|event| matches!(
                    event,
                    GameEvent::LifeChanged { player_id: P0, amount: actual, .. } if *actual == amount
                )), "unsupported entry spends no life or paid/replacement gain: {amount}");
            }
            assert!(!events
                .iter()
                .any(|event| matches!(event, GameEvent::EnergyChanged { .. })));
            assert!(state.pending_deferred_life_cost_resume.is_none());
            assert!(state.payment_transaction.is_none());
            assert!(matches!(
                state.waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
        }
    }

    #[test]
    fn supported_pay_cost_deferred_mana_suffix_preserves_outcome_and_staging() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::ability::{
            ChooseOneOfKind, PlayerFilter, QuantityModification, ReplacementDefinition,
        };
        use crate::types::mana::{ManaColor, ManaCostShard};
        use crate::types::replacements::ReplacementEvent;

        // Synthetic supported PayCost authority, reached by normal activation.
        for energy in [2, 0] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
            let replacement = ReplacementDefinition::new(ReplacementEvent::LoseLife)
                .quantity_modification(QuantityModification::Plus { value: 0 })
                .execute(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::ChooseOneOf {
                        chooser: PlayerFilter::Controller,
                        branches: vec![AbilityDefinition::new(AbilityKind::Spell, gain_life(1))],
                        kind: ChooseOneOfKind::Ordinary,
                    },
                ));
            let mut paid = AbilityDefinition::new(AbilityKind::Spell, gain_life(3)).condition(
                AbilityCondition::And {
                    conditions: vec![
                        AbilityCondition::effect_performed(),
                        AbilityCondition::effect_performed(),
                    ],
                },
            );
            paid.sub_link = SubAbilityLink::SequentialSibling;
            let mut unpaid = AbilityDefinition::new(AbilityKind::Spell, gain_life(7))
                .condition(payment_condition(false));
            unpaid.sub_link = SubAbilityLink::SequentialSibling;
            let mut independent = AbilityDefinition::new(AbilityKind::Spell, gain_life(11));
            independent.sub_link = SubAbilityLink::SequentialSibling;
            let ability = AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::PayCost {
                    cost: AbilityCost::Composite {
                        costs: vec![
                            AbilityCost::Mana {
                                cost: ManaCost::Cost {
                                    shards: vec![ManaCostShard::PhyrexianBlack],
                                    generic: 1,
                                },
                            },
                            AbilityCost::PayEnergy {
                                amount: QuantityExpr::Fixed { value: 1 },
                            },
                        ],
                    },
                    scale: None,
                    payer: TargetFilter::Controller,
                },
            )
            .sub_ability(paid.sub_ability(unpaid.sub_ability(independent)));
            let source = scenario
                .add_creature(P0, "Life replacement witness", 1, 1)
                .with_replacement_definition(replacement)
                .with_ability_definition(ability)
                .id();
            let land = scenario.add_basic_land(P0, ManaColor::White);
            let mut runner = scenario.build();
            runner.state_mut().players[0].energy = energy;
            let outcome = runner.activate(source, 0).resolve();
            assert!(matches!(
                outcome.final_waiting_for(),
                WaitingFor::ChooseOneOfBranch { player: P0, .. }
            ));
            let state = outcome.state();
            // CR 118.3: The full composite cost commits atomically; the live
            // transaction retains the untouched canonical base during choice.
            assert!(state.payment_transaction.is_some());
            assert_eq!(state.players[0].life, 20);
            assert!(!state.objects[&land].tapped);
            assert_eq!(state.players[0].mana_pool.total(), 0);
            assert_eq!(state.players[0].energy, energy);
            assert!(state.pending_deferred_life_cost_resume.is_none());
            assert!(!outcome.events().iter().any(|event| matches!(
                event,
                GameEvent::LifeChanged { player_id: P0, .. } | GameEvent::EnergyChanged { .. }
            )));
            let projected = crate::game::payment_transaction::project(state);
            assert!(projected.pending_deferred_life_cost_resume.is_some());
            assert_eq!(projected.players[0].life, 18);
            assert!(projected.objects[&land].tapped);
            assert_eq!(projected.players[0].mana_pool.total(), 0);
            assert_eq!(
                projected.players[0].energy, energy,
                "suffix waits for replacement"
            );
            let mut events = outcome.events().to_vec();
            events.extend(
                runner
                    .act(GameAction::ChooseBranch { index: 0 })
                    .expect("settle replacement, then pay or abort the energy suffix")
                    .events,
            );
            let state = runner.state();
            // CR 118.12: The committed payment result selects paid/unpaid
            // riders, and the independent instruction follows either result.
            assert_eq!(state.players[0].life, if energy == 2 { 33 } else { 38 });
            assert_eq!(state.objects[&land].tapped, energy == 2);
            assert_eq!(state.players[0].mana_pool.total(), 0);
            assert_eq!(state.players[0].energy, if energy == 2 { 1 } else { 0 });
            for amount in [-2, 1, 3] {
                assert_eq!(events.iter().filter(|event| matches!(
                    event,
                    GameEvent::LifeChanged { player_id: P0, amount: actual, .. } if *actual == amount
                )).count(), if energy == 2 { 1 } else { 0 },
                "only the fully paid transaction publishes its payment/replacement/paid rider: {amount}");
            }
            for (amount, count) in [(100, 0), (7, if energy == 2 { 0 } else { 1 }), (11, 1)] {
                assert_eq!(events.iter().filter(|event| matches!(
                    event,
                    GameEvent::LifeChanged { player_id: P0, amount: actual, .. } if *actual == amount
                )).count(), count, "exact ordinary rider result: {amount}");
            }
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(event, GameEvent::EnergyChanged { .. }))
                    .count(),
                if energy == 2 { 1 } else { 0 }
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(
                        event,
                        GameEvent::EnergyChanged {
                            player: P0,
                            delta: -1
                        }
                    ))
                    .count(),
                if energy == 2 { 1 } else { 0 }
            );
            assert!(state.payment_transaction.is_none());
            assert!(state.pending_deferred_life_cost_resume.is_none());
            assert!(matches!(
                state.waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
        }
    }

    fn completion_choice(value: i32) -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChooseOneOf {
                chooser: crate::types::ability::PlayerFilter::Controller,
                branches: vec![AbilityDefinition::new(AbilityKind::Spell, gain_life(value))],
                kind: crate::types::ability::ChooseOneOfKind::Ordinary,
            },
        )
    }

    // Synthetic class fixture; every owner is installed by ordinary activation.
    fn completion_payment_scenario(
        inner_choice: bool,
        outer_choice: bool,
        paid_riders: bool,
    ) -> (crate::game::scenario::GameScenario, ObjectId, ObjectId) {
        use crate::game::scenario::GameScenario;
        use crate::types::ability::{QuantityModification, ReplacementDefinition};
        use crate::types::mana::{ManaColor, ManaCostShard};
        use crate::types::replacements::ReplacementEvent;
        let p2 = PlayerId(2);
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let mut replacement_gain = AbilityDefinition::new(AbilityKind::Spell, gain_life(1));
        if inner_choice {
            replacement_gain = replacement_gain.sub_ability(completion_choice(2));
        }
        let replacement = ReplacementDefinition::new(ReplacementEvent::LoseLife)
            .quantity_modification(QuantityModification::Plus { value: 0 })
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChooseOneOf {
                    chooser: crate::types::ability::PlayerFilter::Controller,
                    branches: vec![replacement_gain],
                    kind: crate::types::ability::ChooseOneOfKind::Ordinary,
                },
            ));
        let mut tail = AbilityDefinition::new(AbilityKind::Spell, gain_life(11));
        tail.sub_link = SubAbilityLink::SequentialSibling;
        if outer_choice {
            let mut outer = completion_choice(5).sub_ability(tail);
            outer.sub_link = SubAbilityLink::SequentialSibling;
            tail = outer;
        }
        if paid_riders {
            let mut unpaid = AbilityDefinition::new(AbilityKind::Spell, gain_life(7))
                .condition(payment_condition(false))
                .sub_ability(tail);
            unpaid.sub_link = SubAbilityLink::SequentialSibling;
            let mut paid = AbilityDefinition::new(AbilityKind::Spell, gain_life(3))
                .condition(AbilityCondition::And {
                    conditions: vec![
                        AbilityCondition::effect_performed(),
                        AbilityCondition::effect_performed(),
                    ],
                })
                .sub_ability(unpaid);
            paid.sub_link = SubAbilityLink::SequentialSibling;
            tail = paid;
        }
        let root = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::PayCost {
                cost: AbilityCost::Composite {
                    costs: vec![
                        AbilityCost::Mana {
                            cost: ManaCost::Cost {
                                shards: vec![ManaCostShard::PhyrexianBlack],
                                generic: 1,
                            },
                        },
                        AbilityCost::PayEnergy {
                            amount: QuantityExpr::Fixed { value: 1 },
                        },
                    ],
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
        )
        .sub_ability(tail);
        let source = scenario
            .add_creature(p2, "Staged completion", 1, 1)
            .with_replacement_definition(replacement)
            .with_ability_definition(root)
            .id();
        let land = scenario.add_basic_land(p2, ManaColor::White);
        (scenario, source, land)
    }

    fn pass_to_completion_payer(runner: &mut crate::game::scenario::GameRunner) {
        use crate::game::scenario::{P0, P1};
        for player in [P0, P1] {
            assert_eq!(runner.state().waiting_for, WaitingFor::Priority { player });
            runner.act(GameAction::PassPriority).unwrap();
        }
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority {
                player: PlayerId(2)
            }
        );
    }

    fn begin_completion_payment(
        runner: &mut crate::game::scenario::GameRunner,
        source: ObjectId,
    ) -> Vec<GameEvent> {
        use crate::game::scenario::{P0, P1};
        let p2 = PlayerId(2);
        pass_to_completion_payer(runner);
        let mut events = runner
            .act(GameAction::ActivateAbility {
                source_id: source,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            })
            .unwrap()
            .events;
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: p2 }
        );
        for player in [p2, P0, P1] {
            assert_eq!(runner.state().waiting_for, WaitingFor::Priority { player });
            events.extend(runner.act(GameAction::PassPriority).unwrap().events);
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::ChooseOneOfBranch { player, .. } if player == p2)
        );
        assert!(runner.state().resolving_stack_entry.is_some());
        assert!(runner.state().payment_transaction.is_some());
        events
    }

    fn assert_completion_entitlement(state: &GameState) {
        use crate::game::scenario::{P0, P1};
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
        assert_eq!(state.priority_player, P0);
        assert!(state.priority_passes.is_empty());
        assert_eq!(state.phase, crate::types::phase::Phase::PreCombatMain);
        assert!(state.resolving_stack_entry.is_none());
        let mut accepted = state.clone();
        assert!(crate::game::engine::apply(&mut accepted, P0, GameAction::PassPriority).is_ok());
        for wrong in [P1, PlayerId(2)] {
            let mut rejected = state.clone();
            assert!(
                crate::game::engine::apply(&mut rejected, wrong, GameAction::PassPriority).is_err()
            );
            assert_eq!(rejected.players[2].life, state.players[2].life);
            assert_eq!(rejected.phase, state.phase);
            assert_eq!(rejected.turn_number, state.turn_number);
        }
    }

    #[test]
    fn completed_transaction_returns_to_active_player_across_three_seats() {
        let p2 = PlayerId(2);
        for energy in [2, 0] {
            let (scenario, source, land) = completion_payment_scenario(false, false, true);
            let mut runner = scenario.build();
            runner.state_mut().players[2].energy = energy;
            let turn = runner.state().turn_number;
            let mut events = begin_completion_payment(&mut runner, source);
            assert_eq!(runner.state().players[2].life, 20);
            assert!(!runner.state().objects[&land].tapped);
            let projected = crate::game::payment_transaction::project(runner.state());
            assert_eq!(projected.players[2].life, 18);
            assert!(projected.objects[&land].tapped);
            assert!(projected.pending_deferred_life_cost_resume.is_some());
            events.extend(
                runner
                    .act(GameAction::ChooseBranch { index: 0 })
                    .unwrap()
                    .events,
            );
            assert_eq!(
                runner.state().players[2].life,
                if energy == 2 { 33 } else { 38 }
            );
            assert_eq!(
                runner.state().players[2].energy,
                if energy == 2 { 1 } else { 0 }
            );
            assert_eq!(runner.state().objects[&land].tapped, energy == 2);
            assert_eq!(runner.state().players[2].mana_pool.total(), 0);
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(
                        event,
                        GameEvent::EnergyChanged {
                            player: PlayerId(2),
                            delta: -1
                        }
                    ))
                    .count(),
                usize::from(energy == 2)
            );
            for (amount, count) in [
                (-2, usize::from(energy == 2)),
                (1, usize::from(energy == 2)),
                (3, usize::from(energy == 2)),
                (7, usize::from(energy == 0)),
                (11, 1),
            ] {
                assert_eq!(
                    events
                        .iter()
                        .filter(|event| matches!(event,
                    GameEvent::LifeChanged { player_id, amount: actual, .. }
                        if *player_id == p2 && *actual == amount))
                        .count(),
                    count
                );
            }
            assert!(runner.state().payment_transaction.is_none());
            assert!(runner.state().pending_deferred_life_cost_resume.is_none());
            assert_eq!(runner.state().turn_number, turn);
            // CR 117.3b: active P0 differs from chooser/controller P2 and closer P1.
            assert_completion_entitlement(runner.state());
        }
    }

    /// The non-life output of a completion delayed observer: draw one card.
    fn completion_draw() -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        )
    }

    fn add_completion_delayed_observer(
        scenario: &mut crate::game::scenario::GameScenario,
        exclude_two: bool,
        body: AbilityDefinition,
    ) -> ObjectId {
        use crate::types::ability::{Comparator, DelayedTriggerCondition, WheneverEventExpiry};
        let p2 = PlayerId(2);
        let mut trigger = TriggerDefinition::new(TriggerMode::LifeGained);
        if exclude_two {
            trigger.life_amount = Some((Comparator::NE, 2));
        }
        for index in 0..8 {
            scenario.add_card_to_library_top(p2, &format!("Observer draw {index}"));
        }
        scenario
            .add_creature(p2, "Duration observer", 1, 1)
            .with_ability_definition(AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::CreateDelayedTrigger {
                    condition: DelayedTriggerCondition::WheneverEvent {
                        trigger: Box::new(trigger),
                        expiry: WheneverEventExpiry::EndOfTurn,
                    },
                    effect: Box::new(body),
                    uses_tracked_set: false,
                },
            ))
            .id()
    }

    fn install_completion_delayed_observer(
        runner: &mut crate::game::scenario::GameRunner,
        source: ObjectId,
    ) {
        pass_to_completion_payer(runner);
        runner.activate(source, 0).resolve();
        assert_eq!(runner.state().delayed_triggers.len(), 1);
        assert!(runner.state().stack.is_empty());
    }

    fn completion_order_contexts(state: &GameState) -> Vec<(ObjectId, GameEvent)> {
        assert!(matches!(
            state.waiting_for,
            WaitingFor::OrderTriggers {
                player: PlayerId(2),
                ..
            }
        ));
        let groups = &state.pending_trigger_order.as_ref().unwrap().groups;
        assert_eq!(groups.len(), 1);
        groups[0]
            .triggers
            .iter()
            .map(|context| {
                (
                    context.pending.source_id,
                    context.pending.trigger_event.clone().unwrap(),
                )
            })
            .collect()
    }

    fn completion_stack_contexts(state: &GameState, lower: ObjectId) -> Vec<(ObjectId, GameEvent)> {
        assert_eq!(state.objects[&lower].zone, Zone::Stack);
        assert_eq!(state.stack[0].id, lower);
        assert!(matches!(
            state.stack[0].kind,
            crate::types::game_state::StackEntryKind::Spell { .. }
        ));
        state
            .stack
            .iter()
            .skip(1)
            .map(|entry| {
                let crate::types::game_state::StackEntryKind::TriggeredAbility {
                    trigger_event,
                    ..
                } = &entry.kind
                else {
                    panic!("expected announced observer: {entry:?}");
                };
                (entry.source_id, trigger_event.clone().unwrap())
            })
            .collect()
    }

    fn completion_amount(event: &GameEvent) -> i32 {
        let GameEvent::LifeChanged {
            player_id: PlayerId(2),
            amount,
            ..
        } = event
        else {
            panic!("expected the payer's exact life occurrence: {event:?}");
        };
        *amount
    }

    #[test]
    fn transaction_keeps_carrier_until_inner_and_outer_choices_finish() {
        for energy in [2, 0] {
            let (mut scenario, source, land) = completion_payment_scenario(true, true, true);
            // CR 603.3b: each firing also puts its own occurrence's amount of
            // counters on the observer, so firings off distinct life gains are
            // distinguishable and their controller orders them; identical
            // commuting draws would be announced without a choice.
            let observer = add_completion_delayed_observer(
                &mut scenario,
                true,
                completion_draw().sub_ability(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::PutCounter {
                        counter_type: crate::types::counter::CounterType::Plus1Plus1,
                        count: QuantityExpr::Ref {
                            qty: crate::types::ability::QuantityRef::EventContextAmount,
                        },
                        target: TargetFilter::SelfRef,
                    },
                )),
            );
            let lower = scenario
                .add_spell_to_hand(PlayerId(0), "Unresolved lower instant", true)
                .with_mana_cost(ManaCost::zero())
                .with_ability_definition(AbilityDefinition::new(AbilityKind::Spell, Effect::NoOp))
                .id();
            let mut runner = scenario.build();
            runner.state_mut().players[2].energy = energy;
            install_completion_delayed_observer(&mut runner, observer);
            runner.cast(lower).commit();
            assert_eq!(runner.state().objects[&lower].zone, Zone::Stack);
            assert_eq!(runner.state().stack.len(), 1);
            let mut events = begin_completion_payment(&mut runner, source);
            let carrier = runner.state().resolving_stack_entry.as_ref().unwrap().id;
            events.extend(
                runner
                    .act(GameAction::ChooseBranch { index: 0 })
                    .unwrap()
                    .events,
            );
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::ChooseOneOfBranch {
                    player: PlayerId(2),
                    ..
                }
            ));
            assert_eq!(runner.state().players[2].life, 20);
            assert_eq!(runner.state().players[2].energy, energy);
            assert!(!runner.state().objects[&land].tapped);
            assert!(runner.state().payment_transaction.is_some());
            assert_eq!(
                runner.state().resolving_stack_entry.as_ref().unwrap().id,
                carrier
            );
            assert_eq!(
                crate::game::payment_transaction::project(runner.state()).players[2].life,
                19
            );
            assert_eq!(runner.state().stack.len(), 1);
            assert_eq!(runner.state().stack[0].id, lower);
            assert_eq!(runner.state().objects[&lower].zone, Zone::Stack);
            events.extend(
                runner
                    .act(GameAction::ChooseBranch { index: 0 })
                    .unwrap()
                    .events,
            );
            let state = runner.state();
            assert!(state.payment_transaction.is_none());
            assert!(state.pending_deferred_life_cost_resume.is_none());
            assert!(matches!(
                state.waiting_for,
                WaitingFor::ChooseOneOfBranch {
                    player: PlayerId(2),
                    ..
                }
            ));
            assert_eq!(state.resolving_stack_entry.as_ref().unwrap().id, carrier);
            assert_eq!(state.players[2].life, if energy == 2 { 24 } else { 27 });
            assert_eq!(state.objects[&land].tapped, energy == 2);
            assert_eq!(state.players[2].energy, if energy == 2 { 1 } else { 0 });
            assert_eq!(state.players[2].mana_pool.total(), 0);
            assert!(!events
                .iter()
                .any(|event| matches!(completion_amount_if_payer(event), Some(5 | 11))));
            assert_eq!(state.stack.len(), 1);
            assert_eq!(state.stack[0].id, lower);
            assert_eq!(state.objects[&lower].zone, Zone::Stack);
            let retained: Vec<_> = state
                .deferred_triggers
                .iter()
                .map(|context| completion_amount(context.pending.trigger_event.as_ref().unwrap()))
                .collect();
            assert_eq!(retained, if energy == 2 { vec![1, 3] } else { vec![7] });
            events.extend(
                runner
                    .act(GameAction::ChooseBranch { index: 0 })
                    .unwrap()
                    .events,
            );
            assert_eq!(
                runner.state().players[2].life,
                if energy == 2 { 40 } else { 43 }
            );
            assert!(runner.state().resolving_stack_entry.is_none());
            assert_eq!(runner.state().stack.len(), 1);
            assert_eq!(runner.state().stack[0].id, lower);
            assert_eq!(runner.state().objects[&lower].zone, Zone::Stack);
            let contexts = completion_order_contexts(runner.state());
            assert!(contexts
                .iter()
                .all(|(source, event)| *source == observer && events.contains(event)));
            let expected = if energy == 2 {
                vec![1, 3, 5, 11]
            } else {
                vec![7, 5, 11]
            };
            assert_eq!(
                contexts.len(),
                expected.len(),
                "FIRST ordering window is the whole group"
            );
            for amount in &expected {
                assert_eq!(
                    contexts
                        .iter()
                        .filter(|(_, event)| completion_amount(event) == *amount)
                        .count(),
                    1
                );
                assert_eq!(
                    events
                        .iter()
                        .filter(|event| completion_amount_if_payer(event) == Some(*amount))
                        .count(),
                    1
                );
            }
            let order = if energy == 2 {
                vec![2, 0, 3, 1]
            } else {
                vec![1, 0, 2]
            };
            let selected: Vec<_> = order.iter().map(|index| contexts[*index].clone()).collect();
            events.extend(
                runner
                    .act(GameAction::OrderTriggers { order })
                    .unwrap()
                    .events,
            );
            assert_eq!(completion_stack_contexts(runner.state(), lower), selected);
            assert!(!events.iter().any(|event| matches!(event,
                GameEvent::StackResolved { object_id, .. } if *object_id == lower)));
            let hand = runner.state().players[2].hand.len();
            for remaining in (1..=expected.len()).rev() {
                assert_eq!(runner.state().stack.len(), remaining + 1);
                runner.resolve_top();
                assert_eq!(runner.state().stack.len(), remaining);
                assert_eq!(runner.state().objects[&lower].zone, Zone::Stack);
            }
            assert_eq!(runner.state().stack[0].id, lower);
            assert_eq!(runner.state().players[2].hand.len(), hand + expected.len());
            // Every firing resolved once, with its own occurrence's amount.
            assert_eq!(
                runner.state().objects[&observer]
                    .counters(Reader::Outside)
                    .get(&crate::types::counter::CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0),
                u32::try_from(expected.iter().sum::<i32>()).expect("life gains are positive")
            );
            assert_eq!(runner.state().delayed_triggers.len(), 1);
            assert_completion_entitlement(runner.state());
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(
                        event,
                        GameEvent::EnergyChanged {
                            player: PlayerId(2),
                            delta: -1
                        }
                    ))
                    .count(),
                usize::from(energy == 2)
            );
            for amount in [-2, 1, 2, 3] {
                assert_eq!(
                    events
                        .iter()
                        .filter(|event| completion_amount_if_payer(event) == Some(amount))
                        .count(),
                    usize::from(energy == 2)
                );
            }
        }
    }

    fn completion_amount_if_payer(event: &GameEvent) -> Option<i32> {
        match event {
            GameEvent::LifeChanged {
                player_id: PlayerId(2),
                amount,
                ..
            } => Some(*amount),
            _ => None,
        }
    }

    #[test]
    fn canonical_payment_tail_does_not_recollect_replayed_delayed_occurrences() {
        use crate::types::ability::{Comparator, TargetRef};
        use crate::types::counter::CounterType;
        for energy in [2, 0] {
            let (mut scenario, source, land) = completion_payment_scenario(false, false, false);
            let delayed = add_completion_delayed_observer(&mut scenario, false, completion_draw());
            let lower = scenario
                .add_spell_to_hand(PlayerId(0), "Unresolved lower instant", true)
                .with_mana_cost(ManaCost::zero())
                .with_ability_definition(AbilityDefinition::new(AbilityKind::Spell, Effect::NoOp))
                .id();
            let sentinel = scenario
                .add_creature(PlayerId(2), "Cost sentinel", 1, 1)
                .id();
            let decoy = scenario
                .add_creature(PlayerId(2), "Other legal target", 1, 1)
                .id();
            let counter = |target| {
                AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::PutCounter {
                        counter_type: CounterType::Plus1Plus1,
                        count: QuantityExpr::Fixed { value: 1 },
                        target,
                    },
                )
            };
            let ordinary = scenario
                .add_creature(PlayerId(2), "Ordinary gain observer", 1, 1)
                .with_trigger_definition(
                    TriggerDefinition::new(TriggerMode::LifeGained)
                        .execute(counter(TargetFilter::Typed(TypedFilter::creature()))),
                )
                .id();
            let mut cost_trigger = TriggerDefinition::new(TriggerMode::LifeLost)
                .execute(counter(TargetFilter::SelfRef));
            cost_trigger.life_amount = Some((Comparator::EQ, 2));
            // Separate source and output make the initial direct cost observable.
            let cost = scenario
                .add_creature(PlayerId(2), "Cost observer", 1, 1)
                .with_trigger_definition(cost_trigger)
                .id();
            let mut runner = scenario.build();
            runner.state_mut().players[2].energy = energy;
            install_completion_delayed_observer(&mut runner, delayed);
            runner.cast(lower).commit();
            assert_eq!(runner.state().objects[&lower].zone, Zone::Stack);
            assert_eq!(runner.state().stack.len(), 1);
            let mut events = begin_completion_payment(&mut runner, source);
            assert_eq!(runner.state().players[2].life, 20);
            assert_eq!(
                crate::game::payment_transaction::project(runner.state()).players[2].life,
                18
            );
            events.extend(
                runner
                    .act(GameAction::ChooseBranch { index: 0 })
                    .unwrap()
                    .events,
            );
            assert_eq!(
                runner.state().players[2].life,
                if energy == 2 { 30 } else { 31 }
            );
            assert_eq!(runner.state().objects[&land].tapped, energy == 2);
            assert_eq!(
                runner.state().players[2].energy,
                if energy == 2 { 1 } else { 0 }
            );
            assert_eq!(runner.state().players[2].mana_pool.total(), 0);
            for amount in [-2, 1, 11] {
                assert_eq!(
                    events
                        .iter()
                        .filter(|event| completion_amount_if_payer(event) == Some(amount))
                        .count(),
                    if amount == 11 {
                        1
                    } else {
                        usize::from(energy == 2)
                    }
                );
            }
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(
                        event,
                        GameEvent::EnergyChanged {
                            player: PlayerId(2),
                            delta: -1
                        }
                    ))
                    .count(),
                usize::from(energy == 2)
            );
            assert!(runner.state().payment_transaction.is_none());
            assert!(runner.state().pending_deferred_life_cost_resume.is_none());
            assert!(runner.state().resolving_stack_entry.is_none());
            assert_eq!(runner.state().stack.len(), 1);
            assert_eq!(runner.state().stack[0].id, lower);
            assert_eq!(runner.state().objects[&lower].zone, Zone::Stack);
            let contexts = completion_order_contexts(runner.state());
            let expected = if energy == 2 {
                vec![
                    (cost, -2),
                    (ordinary, 1),
                    (delayed, 1),
                    (ordinary, 11),
                    (delayed, 11),
                ]
            } else {
                vec![(ordinary, 11), (delayed, 11)]
            };
            assert_eq!(
                contexts.len(),
                expected.len(),
                "FIRST whole group precedes all construction"
            );
            let mut order = Vec::new();
            for (source, amount) in &expected {
                let found: Vec<_> = contexts
                    .iter()
                    .enumerate()
                    .filter(|(_, (actual_source, event))| {
                        actual_source == source && completion_amount(event) == *amount
                    })
                    .collect();
                assert_eq!(
                    found.len(),
                    1,
                    "source plus exact occurrence identifies each firing"
                );
                assert!(
                    events.contains(&found[0].1 .1),
                    "context is an actually published occurrence"
                );
                order.push(found[0].0);
            }
            if energy == 2 {
                order = vec![order[3], order[1], order[4], order[0], order[2]];
            }
            let selected: Vec<_> = order.iter().map(|index| contexts[*index].clone()).collect();
            events.extend(
                runner
                    .act(GameAction::OrderTriggers { order })
                    .unwrap()
                    .events,
            );
            let mut target_choices = 0;
            for _ in 0..8 {
                let WaitingFor::TriggerTargetSelection { target_slots, .. } =
                    &runner.state().waiting_for
                else {
                    break;
                };
                assert!(target_slots[0].legal_targets.len() >= 2);
                assert!(target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Object(sentinel)));
                assert!(target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Object(decoy)));
                events.extend(
                    runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(sentinel)),
                        })
                        .unwrap()
                        .events,
                );
                target_choices += 1;
            }
            assert_eq!(target_choices, if energy == 2 { 2 } else { 1 });
            assert_eq!(completion_stack_contexts(runner.state(), lower), selected);
            assert!(!events.iter().any(|event| matches!(event,
                GameEvent::StackResolved { object_id, .. } if *object_id == lower)));
            let hand = runner.state().players[2].hand.len();
            for remaining in (1..=expected.len()).rev() {
                assert_eq!(runner.state().stack.len(), remaining + 1);
                runner.resolve_top();
                assert_eq!(runner.state().stack.len(), remaining);
                assert_eq!(runner.state().objects[&lower].zone, Zone::Stack);
            }
            assert_eq!(runner.state().stack[0].id, lower);
            let gains = if energy == 2 { 2 } else { 1 };
            assert_eq!(runner.state().players[2].hand.len(), hand + gains);
            assert_eq!(
                runner.state().objects[&sentinel]
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0),
                gains as u32
            );
            assert_eq!(
                runner.state().objects[&cost]
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0),
                u32::from(energy == 2)
            );
            assert_eq!(runner.state().delayed_triggers.len(), 1);
            assert_completion_entitlement(runner.state());
        }
    }

    fn gain_life(value: i32) -> Effect {
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value },
            player: TargetFilter::Controller,
        }
    }

    fn opponent_may_state(effect: Effect, remaining: Vec<PlayerId>) -> GameState {
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        let mut ability = ResolvedAbility::new(effect, vec![], ObjectId(100), PlayerId(0));
        ability.optional = true;
        ability.optional_for = Some(crate::types::ability::OpponentMayScope::AnyPlayer);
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
        state.waiting_for = WaitingFor::OpponentMayChoice {
            player: PlayerId(0),
            decision_subject_id: Some(ObjectId(44)),
            source_id: ObjectId(100),
            source_display_name: Default::default(),
            description: Some("optional test effect".to_string()),
            remaining,
        };
        state
    }

    fn pay_five_life() -> Effect {
        Effect::PayCost {
            cost: crate::types::ability::AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 5 },
            },
            scale: None,
            payer: TargetFilter::Controller,
        }
    }

    /// CR 101.4 + CR 608.2d: a self-funded acceptance leaves the offer standing
    /// for everyone after it, so the poll outlives it. This is Dash Hopes' and
    /// Temporal Extortion's printed ruling ("As soon as any player performs the
    /// action ... the remaining players still get the option") asserted at the
    /// building-block level, so it covers every card whose accepted action is
    /// paid out of the responder's own resources rather than one card's text.
    #[test]
    fn a_self_funded_acceptance_leaves_the_poll_open_for_the_next_responder() {
        let mut state = opponent_may_state(pay_five_life(), vec![PlayerId(1), PlayerId(2)]);

        // Positive reach-guard: the first responder really is on the clock, so a
        // later assertion about P1 cannot pass on an engine that offered nobody
        // anything.
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::OpponentMayChoice { player, .. } if player == PlayerId(0)
            ),
            "the poll must open on the active player (CR 101.4), got {:?}",
            state.waiting_for
        );

        crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            GameAction::DecideOptionalEffect { accept: true },
        )
        .expect("a payable self-funded acceptance resolves");

        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::OpponentMayChoice { player, .. } if player == PlayerId(1)
            ),
            "the acceptance answers one responder, not the poll: P1 must still be \
             offered (CR 101.4), got {:?}",
            state.waiting_for
        );
    }

    /// The early-stop control, and the reason the re-offer is not unconditional.
    ///
    /// Sin Prodder's "any opponent may have YOU put that card into your
    /// graveyard" is a one-shot action on a single object: once it is performed,
    /// CR 608.2d makes the same choice impossible for every later responder,
    /// which is why its printed ruling says "Once a player does so ... Sin
    /// Prodder's trigger has no further action." Every effect whose subject is
    /// not the responder takes this path, so the control is written at that
    /// shape (a controller-scoped `GainLife`) rather than at one card.
    ///
    /// This row fails on an engine that re-offers after every acceptance.
    #[test]
    fn a_one_shot_acceptance_ends_the_poll_for_the_remaining_responders() {
        let mut state = opponent_may_state(gain_life(1), vec![PlayerId(1), PlayerId(2)]);

        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::OpponentMayChoice { player, .. } if player == PlayerId(0)
            ),
            "reach-guard: the poll must open on the active player, got {:?}",
            state.waiting_for
        );

        crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            GameAction::DecideOptionalEffect { accept: true },
        )
        .expect("the one-shot acceptance resolves");

        assert!(
            !matches!(state.waiting_for, WaitingFor::OpponentMayChoice { .. }),
            "the performed one-shot action leaves no legal choice for the \
             remaining responders (CR 608.2d), so the poll must end, got {:?}",
            state.waiting_for
        );
    }

    /// Attach an "If no one does" rider to the poll frame `opponent_may_state`
    /// just pushed — a `Not(OptionalEffectPerformed)`-gated sub that gains the
    /// controller 3. This is Browbeat's shape ("Any player may have Browbeat deal
    /// 5 damage to them. If no one does, target player draws three cards.") at the
    /// building-block level, composed onto the existing helper rather than
    /// duplicating it.
    fn with_if_no_one_does_rider(state: &mut GameState) {
        let mut rider = ResolvedAbility::new(gain_life(3), vec![], ObjectId(100), PlayerId(0));
        rider.condition = Some(AbilityCondition::Not {
            condition: Box::new(AbilityCondition::effect_performed()),
        });
        state
            .active_optional_effect_frame_mut()
            .expect("the poll frame the helper just pushed")
            .ability
            .sub_ability = Some(Box::new(rider));
    }

    /// CR 118.12 + CR 608.2d: a continuing poll SPENDS its "if no one does" rider
    /// at the first acceptance, so a later responder's decline must not fire it.
    /// Browbeat: one seat took the 5 damage, so nobody draws three cards.
    ///
    /// The row that was missing when round 3 added the guard this pins — the
    /// suppression had no test of its own, so narrowing the guard could have
    /// neutered it unnoticed. Paired with
    /// `an_unspent_rider_fires_when_every_responder_declines` below: this one
    /// fails on an engine that fires the rider regardless of the acceptance, that
    /// one fails on an engine that suppresses it regardless, and neither can pass
    /// vacuously because each asserts the opposite life total on the same board.
    #[test]
    fn a_spent_rider_does_not_fire_when_a_later_responder_declines() {
        let mut state = opponent_may_state(pay_five_life(), vec![PlayerId(1), PlayerId(2)]);
        with_if_no_one_does_rider(&mut state);
        let life_before = state.players[0].life;

        crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            GameAction::DecideOptionalEffect { accept: true },
        )
        .expect("a payable self-funded acceptance resolves");

        // Positive reach-guards: the acceptance really was performed (CR 118.12
        // binds the payment to the accepting seat, so P0 is 5 life down), and the
        // poll really did continue, so the decline below is a LATER one.
        assert_eq!(
            state.players[0].life,
            life_before - 5,
            "reach-guard: the accepting seat paid its own 5 life"
        );
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::OpponentMayChoice { player, .. } if player == PlayerId(1)
            ),
            "reach-guard: the poll continues past the acceptance, got {:?}",
            state.waiting_for
        );

        for seat in [PlayerId(1), PlayerId(2)] {
            if matches!(state.waiting_for, WaitingFor::OpponentMayChoice { .. }) {
                crate::game::engine::apply(
                    &mut state,
                    seat,
                    GameAction::DecideOptionalEffect { accept: false },
                )
                .expect("a later responder declines");
            }
        }

        assert_eq!(
            state.players[0].life,
            life_before - 5,
            "a player DID pay, so the \"if no one does\" rider is spent and must \
             not gain the controller 3 on a later decline (CR 118.12)"
        );
    }

    /// CR 608.2d + CR 101.4: the unspent case. Nobody accepts a fresh poll, so
    /// its rider fires once the last seat declines.
    #[test]
    fn an_unspent_rider_fires_when_every_responder_declines() {
        let mut state = opponent_may_state(pay_five_life(), vec![PlayerId(1), PlayerId(2)]);
        with_if_no_one_does_rider(&mut state);
        let life_before = state.players[0].life;

        for seat in [PlayerId(0), PlayerId(1), PlayerId(2)] {
            assert!(
                matches!(
                    state.waiting_for,
                    WaitingFor::OpponentMayChoice { player, .. } if player == seat
                ),
                "reach-guard: every seat is offered in turn, got {:?} for {seat:?}",
                state.waiting_for
            );
            crate::game::engine::apply(
                &mut state,
                seat,
                GameAction::DecideOptionalEffect { accept: false },
            )
            .expect("each responder declines");
        }

        assert_eq!(
            state.players[0].life,
            life_before + 3,
            "no player paid, so the \"if no one does\" rider fires (CR 608.2d)"
        );
    }

    /// CR 101.4 + CR 616.1: an acceptance whose own action suspends on a prompt
    /// of its own still owes an offer to the responders after it.
    ///
    /// Two competing life-loss modifiers replace the accepted payment, which is
    /// a CR 616.1 choice the paying player must answer mid-resolution: "If two
    /// or more replacement and/or prevention effects are attempting to modify
    /// the way an event affects an object or player, … the affected player
    /// chooses one to apply." That rule cites CR 101.4 for its own ordering, so
    /// the two rules here are the same poll seen from both ends. The poll cannot
    /// own the prompt while that choice is live — only one frame may — so its
    /// cursor parks beneath it and arms once the choice is answered.
    ///
    /// This is blocker 1 of the #10741 round-3 review. The engine before this
    /// change gated the re-offer on an already-settled priority and so dropped
    /// every remaining responder in exactly this case; reverting that gate makes
    /// the final assertion below fail with `Priority`.
    #[test]
    fn a_poll_survives_a_child_prompt_raised_by_the_accepted_action() {
        let mut state = opponent_may_state(pay_five_life(), vec![PlayerId(1), PlayerId(2)]);
        // CR 616.1: two applicable LoseLife replacements on a permanent the
        // payer controls, so the payment cannot settle until it is told which
        // one applies first.
        let modifiers = create_object(
            &mut state,
            CardId(903),
            PlayerId(0),
            "Competing Life-Loss Modifiers".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&modifiers)
            .expect("the modifier permanent was just created")
            .replacement_definitions = vec![
            crate::types::ability::ReplacementDefinition::new(
                crate::types::replacements::ReplacementEvent::LoseLife,
            )
            .quantity_modification(crate::types::ability::QuantityModification::DOUBLE)
            .description("Double".to_string()),
            crate::types::ability::ReplacementDefinition::new(
                crate::types::replacements::ReplacementEvent::LoseLife,
            )
            .quantity_modification(crate::types::ability::QuantityModification::Plus { value: 1 })
            .description("Plus one".to_string()),
        ]
        .into();

        // Positive reach-guard: the first responder is on the clock.
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::OpponentMayChoice { player, .. } if player == PlayerId(0)
            ),
            "the poll must open on the active player (CR 101.4), got {:?}",
            state.waiting_for
        );

        crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            GameAction::DecideOptionalEffect { accept: true },
        )
        .expect("an acceptance whose payment defers to a replacement choice is legal");

        // Positive reach-guard for this test's whole premise: the acceptance
        // really did suspend on a child prompt. Without it the final assertion
        // would also pass on an engine where the payment simply resolved to
        // completion, which is the case the sibling test already covers.
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::ReplacementChoice { player, .. } if player == PlayerId(0)
            ),
            "the accepted payment must suspend on its own CR 616.1 ordering \
             choice for this row to exercise the parked-cursor path, got {:?}",
            state.waiting_for
        );

        crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            GameAction::ChooseReplacement { index: 0 },
        )
        .expect("the payer orders the competing replacements");

        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::OpponentMayChoice { player, ref remaining, .. }
                    if player == PlayerId(1) && remaining.as_slice() == [PlayerId(2)]
            ),
            "the responders after an acceptance that suspended must still be \
             offered the option (CR 101.4), got {:?}",
            state.waiting_for
        );
    }

    #[test]
    fn opponent_may_reprompts_preserve_latched_subject_until_terminal_resolution() {
        let mut state = opponent_may_state(gain_life(1), vec![PlayerId(1), PlayerId(2)]);

        for (actor, next) in [(PlayerId(0), PlayerId(1)), (PlayerId(1), PlayerId(2))] {
            crate::game::engine::apply(
                &mut state,
                actor,
                GameAction::DecideOptionalEffect { accept: false },
            )
            .expect("decline advances to the next APNAP participant");
            assert!(matches!(
                state.waiting_for,
                WaitingFor::OpponentMayChoice {
                    player,
                    decision_subject_id: Some(ObjectId(44)),
                    ..
                } if player == next
            ));
            assert!(
                state.active_optional_effect_frame().is_some(),
                "the parked resolution authority remains until the terminal answer"
            );
        }

        crate::game::engine::apply(
            &mut state,
            PlayerId(2),
            GameAction::DecideOptionalEffect { accept: false },
        )
        .expect("terminal decline resolves the parked frame");
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(state.active_optional_effect_frame().is_none());
    }

    /// CR 608.2d + CR 701.21a: the accepting seat is judged again when it accepts.
    /// P0 controls no creature, so its acceptance can't sacrifice one; the offer
    /// advances to P1, who controls a creature and so passes its own offer-time
    /// judgment, with the latched subject unchanged.
    #[test]
    fn opponent_may_infeasible_accept_reprompt_preserves_latched_subject() {
        let effect = Effect::Sacrifice {
            target: TargetFilter::Typed(TypedFilter::creature()),
            count: QuantityExpr::Fixed { value: 1 }.into(),
            min_count: 0,
        };
        let mut state = opponent_may_state(effect, vec![PlayerId(1)]);
        let p1_creature = crate::game::zones::create_object(
            &mut state,
            crate::types::identifiers::CardId(7),
            PlayerId(1),
            "P1 Creature".to_string(),
            Zone::Battlefield,
        );
        {
            let creature = state.objects.get_mut(&p1_creature).unwrap();
            creature
                .base_card_types
                .core_types
                .push(crate::types::card_type::CoreType::Creature);
            creature.card_types = creature.base_card_types.clone();
        }

        crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            GameAction::DecideOptionalEffect { accept: true },
        )
        .expect("an accepted choice with no legal object advances to the next player");

        assert!(matches!(
            &state.waiting_for,
            WaitingFor::OpponentMayChoice {
                player: PlayerId(1),
                decision_subject_id: Some(ObjectId(44)),
                remaining,
                ..
            } if remaining.is_empty()
        ));
        assert!(state.active_optional_effect_frame().is_some());
    }

    #[test]
    fn declining_optional_effect_resolves_not_if_you_do_subability() {
        let mut state = GameState::new_two_player(42);
        let mut optional = ResolvedAbility::new(gain_life(1), vec![], ObjectId(100), PlayerId(0));
        optional.optional = true;
        let mut decline_branch =
            ResolvedAbility::new(gain_life(3), vec![], ObjectId(100), PlayerId(0));
        decline_branch.condition = Some(AbilityCondition::Not {
            condition: Box::new(AbilityCondition::effect_performed()),
        });
        optional.sub_ability = Some(Box::new(decline_branch));
        state.push_optional_effect_frame(OptionalEffectFrame {
            completed_look: Default::default(),
            parked_poll: None,
            ability: Box::new(optional),
            trigger_event: None,
            trigger_events: Vec::new(),
            trigger_match_count: None,
            damage_total: None,
            return_result_occurrence: None,
            replacement_action: None,
            prompt_owner: crate::types::OptionalEffectPromptOwner::Frame,
        });
        state.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            source_id: ObjectId(100),
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };

        let mut events = Vec::new();
        handle_optional_effect_choice(&mut state, false, &mut events)
            .expect("decline branch should resolve");

        assert_eq!(state.players[0].life, 23);
    }

    #[test]
    fn declining_optional_effect_resolves_not_if_a_player_does_subability() {
        let mut state = GameState::new_two_player(42);
        let mut optional = ResolvedAbility::new(gain_life(1), vec![], ObjectId(100), PlayerId(0));
        optional.optional = true;
        let mut decline_branch =
            ResolvedAbility::new(gain_life(3), vec![], ObjectId(100), PlayerId(0));
        decline_branch.condition = Some(AbilityCondition::Not {
            condition: Box::new(AbilityCondition::effect_performed()),
        });
        optional.sub_ability = Some(Box::new(decline_branch));
        state.push_optional_effect_frame(OptionalEffectFrame {
            completed_look: Default::default(),
            parked_poll: None,
            ability: Box::new(optional),
            trigger_event: None,
            trigger_events: Vec::new(),
            trigger_match_count: None,
            damage_total: None,
            return_result_occurrence: None,
            replacement_action: None,
            prompt_owner: crate::types::OptionalEffectPromptOwner::Frame,
        });
        state.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            source_id: ObjectId(100),
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };

        let mut events = Vec::new();
        handle_optional_effect_choice(&mut state, false, &mut events)
            .expect("decline branch should resolve");

        assert_eq!(state.players[0].life, 23);
    }

    #[test]
    fn declining_optional_effect_prefers_else_ability() {
        let mut state = GameState::new_two_player(42);
        let mut optional = ResolvedAbility::new(gain_life(1), vec![], ObjectId(100), PlayerId(0));
        optional.optional = true;
        optional.else_ability = Some(Box::new(ResolvedAbility::new(
            gain_life(2),
            vec![],
            ObjectId(100),
            PlayerId(0),
        )));
        let mut decline_branch =
            ResolvedAbility::new(gain_life(3), vec![], ObjectId(100), PlayerId(0));
        decline_branch.condition = Some(AbilityCondition::Not {
            condition: Box::new(AbilityCondition::effect_performed()),
        });
        optional.sub_ability = Some(Box::new(decline_branch));
        state.push_optional_effect_frame(OptionalEffectFrame {
            completed_look: Default::default(),
            parked_poll: None,
            ability: Box::new(optional),
            trigger_event: None,
            trigger_events: Vec::new(),
            trigger_match_count: None,
            damage_total: None,
            return_result_occurrence: None,
            replacement_action: None,
            prompt_owner: crate::types::OptionalEffectPromptOwner::Frame,
        });
        state.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            source_id: ObjectId(100),
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };

        let mut events = Vec::new();
        handle_optional_effect_choice(&mut state, false, &mut events)
            .expect("else branch should resolve");

        assert_eq!(state.players[0].life, 22);
    }

    #[test]
    fn declining_optional_effect_resolves_if_you_do_subability_else_branch() {
        let mut state = GameState::new_two_player(42);
        let mut optional = ResolvedAbility::new(gain_life(1), vec![], ObjectId(100), PlayerId(0));
        optional.optional = true;
        let mut if_you_do = ResolvedAbility::new(gain_life(2), vec![], ObjectId(100), PlayerId(0));
        if_you_do.condition = Some(AbilityCondition::effect_performed());
        if_you_do.else_ability = Some(Box::new(ResolvedAbility::new(
            gain_life(4),
            vec![],
            ObjectId(100),
            PlayerId(0),
        )));
        optional.sub_ability = Some(Box::new(if_you_do));
        state.push_optional_effect_frame(OptionalEffectFrame {
            completed_look: Default::default(),
            parked_poll: None,
            ability: Box::new(optional),
            trigger_event: None,
            trigger_events: Vec::new(),
            trigger_match_count: None,
            damage_total: None,
            return_result_occurrence: None,
            replacement_action: None,
            prompt_owner: crate::types::OptionalEffectPromptOwner::Frame,
        });
        state.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            source_id: ObjectId(100),
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };

        let mut events = Vec::new();
        handle_optional_effect_choice(&mut state, false, &mut events)
            .expect("sub-ability else branch should resolve");

        assert_eq!(state.players[0].life, 24);
    }

    #[test]
    fn declining_optional_effect_skips_ordinary_continuation() {
        let mut state = GameState::new_two_player(42);
        let mut optional = ResolvedAbility::new(gain_life(1), vec![], ObjectId(100), PlayerId(0));
        optional.optional = true;
        let mut continuation_sub =
            ResolvedAbility::new(gain_life(3), vec![], ObjectId(100), PlayerId(0));
        // CR 608.2c: This sub is a within-clause continuation step of the
        // declined action — declining the optional must skip it. Made explicit
        // so the case under test is unambiguous to a future reader.
        continuation_sub.sub_link = SubAbilityLink::ContinuationStep;
        optional.sub_ability = Some(Box::new(continuation_sub));
        state.push_optional_effect_frame(OptionalEffectFrame {
            completed_look: Default::default(),
            parked_poll: None,
            ability: Box::new(optional),
            trigger_event: None,
            trigger_events: Vec::new(),
            trigger_match_count: None,
            damage_total: None,
            return_result_occurrence: None,
            replacement_action: None,
            prompt_owner: crate::types::OptionalEffectPromptOwner::Frame,
        });
        state.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            source_id: ObjectId(100),
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };

        let mut events = Vec::new();
        handle_optional_effect_choice(&mut state, false, &mut events)
            .expect("declining ordinary optional effect should resolve");

        assert_eq!(state.players[0].life, 20);
    }

    #[test]
    fn accepting_optional_effect_skips_not_if_you_do_subability() {
        let mut state = GameState::new_two_player(42);
        let mut optional = ResolvedAbility::new(gain_life(1), vec![], ObjectId(100), PlayerId(0));
        optional.optional = true;
        let mut decline_branch =
            ResolvedAbility::new(gain_life(3), vec![], ObjectId(100), PlayerId(0));
        decline_branch.condition = Some(AbilityCondition::Not {
            condition: Box::new(AbilityCondition::effect_performed()),
        });
        optional.sub_ability = Some(Box::new(decline_branch));
        state.push_optional_effect_frame(OptionalEffectFrame {
            completed_look: Default::default(),
            parked_poll: None,
            ability: Box::new(optional),
            trigger_event: None,
            trigger_events: Vec::new(),
            trigger_match_count: None,
            damage_total: None,
            return_result_occurrence: None,
            replacement_action: None,
            prompt_owner: crate::types::OptionalEffectPromptOwner::Frame,
        });
        state.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            source_id: ObjectId(100),
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };

        let mut events = Vec::new();
        handle_optional_effect_choice(&mut state, true, &mut events)
            .expect("accepted optional effect should resolve");

        assert_eq!(state.players[0].life, 21);
    }

    #[test]
    fn remember_optional_effect_records_key_and_resolves_choice() {
        let mut state = GameState::new_two_player(42);
        let source_id = ObjectId(100);
        let key = MayTriggerAutoChoiceKey {
            player: PlayerId(0),
            source_id,
            origin: MayTriggerOrigin::Printed { trigger_index: 0 },
        };
        let mut optional = ResolvedAbility::new(gain_life(2), vec![], source_id, PlayerId(0));
        optional.optional = true;
        state.push_optional_effect_frame(OptionalEffectFrame {
            completed_look: Default::default(),
            parked_poll: None,
            ability: Box::new(optional),
            trigger_event: None,
            trigger_events: Vec::new(),
            trigger_match_count: None,
            damage_total: None,
            return_result_occurrence: None,
            replacement_action: None,
            prompt_owner: crate::types::OptionalEffectPromptOwner::Frame,
        });
        state.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            source_id,
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            may_trigger_key: Some(key.clone()),
            same_card_may_trigger_choice_available: false,
        };

        let mut events = Vec::new();
        handle_optional_effect_choice_and_remember(
            &mut state,
            WaitingFor::OptionalEffectChoice {
                player: PlayerId(0),
                source_id,
                source_display_name: Default::default(),
                decision_subject_id: None,
                description: None,
                may_trigger_key: Some(key.clone()),
                same_card_may_trigger_choice_available: false,
            },
            AutoMayChoice::Accept,
            &mut events,
        )
        .expect("remembered optional choice should resolve");

        assert_eq!(
            state.may_trigger_auto_choice(&key),
            Some(AutoMayChoice::Accept)
        );
        assert_eq!(state.players[0].life, 22);
    }

    #[test]
    fn remember_optional_effect_rejects_unkeyed_prompt() {
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();
        let result = handle_optional_effect_choice_and_remember(
            &mut state,
            WaitingFor::OptionalEffectChoice {
                player: PlayerId(0),
                source_id: ObjectId(100),
                source_display_name: Default::default(),
                decision_subject_id: None,
                description: None,
                may_trigger_key: None,
                same_card_may_trigger_choice_available: false,
            },
            AutoMayChoice::Accept,
            &mut events,
        );

        assert!(result.is_err());
    }

    /// Stage `hand_size` discardable cards for P0 and park an unless-payment
    /// whose cost is a `count`-card discard in `selection` mode. The pending
    /// effect is a marker `gain_life(5)`: it fires only if the unless-cost goes
    /// UNPAID, so "life still 20" proves the cost was paid.
    fn unless_discard_state(
        hand_size: usize,
        count: i32,
        selection: CardSelectionMode,
    ) -> (GameState, Vec<ObjectId>) {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        let hand: Vec<ObjectId> = (0..hand_size)
            .map(|i| {
                create_object(
                    &mut state,
                    CardId(10 + i as u64),
                    PlayerId(0),
                    format!("Hand {i}"),
                    crate::types::zones::Zone::Hand,
                )
            })
            .collect();
        let pending = ResolvedAbility::new(gain_life(5), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost: AbilityCost::Discard {
                count: QuantityExpr::Fixed { value: count },
                filter: None,
                selection,
                self_scope: crate::types::ability::DiscardSelfScope::FromHand,
            },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };
        (state, hand)
    }

    fn graveyard_count(state: &GameState, hand: &[ObjectId]) -> usize {
        hand.iter()
            .filter(|id| state.objects[id].zone == crate::types::zones::Zone::Graveyard)
            .count()
    }

    /// CR 701.9b + CR 118.12a: a RANDOM unless-discard has no choice to offer,
    /// so it must be paid inline by the game — never surfaced as an interactive
    /// selection. Before the fix this arm ignored `selection` and raised
    /// `WardDiscardChoice`, letting the payer pick which card to pitch and
    /// silently making a Balduvian Horde-class cost cheaper than printed.
    #[test]
    fn unless_discard_random_pays_inline_without_prompting() {
        let (mut state, hand) = unless_discard_state(3, 1, CardSelectionMode::Random);
        let mut events = Vec::new();
        let waiting_for = state.waiting_for.clone();
        handle_unless_payment(&mut state, waiting_for, true, &mut events)
            .expect("random unless-discard should resolve");

        assert!(
            !matches!(state.waiting_for, WaitingFor::WardDiscardChoice { .. }),
            "a random discard must not surface an interactive selection, got {:?}",
            state.waiting_for
        );
        assert_eq!(
            graveyard_count(&state, &hand),
            1,
            "exactly one card must have been discarded by the game"
        );
        assert_eq!(
            state.players[0].life, 20,
            "the cost was paid, so the unless-effect (gain 5) must not happen"
        );
    }

    /// NO-REGRESSION twin of the test above: a player-CHOSEN unless-discard
    /// still routes to the interactive prompt and moves nothing until the
    /// player selects. Without this, the arm above could pass by making every
    /// discard game-selected.
    #[test]
    fn unless_discard_chosen_still_prompts() {
        let (mut state, hand) = unless_discard_state(3, 1, CardSelectionMode::Chosen);
        let mut events = Vec::new();
        let waiting_for = state.waiting_for.clone();
        handle_unless_payment(&mut state, waiting_for, true, &mut events)
            .expect("chosen unless-discard should resolve");

        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::WardDiscardChoice { remaining: 1, .. }
            ),
            "a player-chosen discard must still prompt, got {:?}",
            state.waiting_for
        );
        assert_eq!(
            graveyard_count(&state, &hand),
            0,
            "nothing may move before the player has chosen"
        );
    }

    /// CR 118.3: "A player can't pay a cost without having the necessary
    /// resources to pay it fully." A random discard demanding more cards than
    /// the payer holds is unpayable, so the unless-effect happens and the hand
    /// is left untouched — no partial random discard.
    #[test]
    fn unless_discard_random_short_hand_is_unpayable() {
        let (mut state, hand) = unless_discard_state(1, 2, CardSelectionMode::Random);
        let mut events = Vec::new();
        let waiting_for = state.waiting_for.clone();
        handle_unless_payment(&mut state, waiting_for, true, &mut events)
            .expect("unpayable unless-discard should resolve");

        assert_eq!(
            graveyard_count(&state, &hand),
            0,
            "an unpayable cost must not take a partial random discard"
        );
        assert_eq!(
            state.players[0].life, 25,
            "the cost was unpayable, so the unless-effect (gain 5) happens"
        );
    }

    /// CR 609.3 + CR 614.17b: a Tamiyo-class `CantCauseForcedAction` static makes
    /// an opponent's unless-discard payment unchoosable —
    /// `prepare_unless_selection_payment` must refuse to surface `WardDiscardChoice`
    /// and return `Unpayable` instead. The payer's hand is left untouched.
    #[test]
    fn unless_discard_muzzled_refuses_choice() {
        let mut state = muzzled_tamiyo_state();
        let hand: Vec<ObjectId> = (0..3)
            .map(|i| {
                create_object(
                    &mut state,
                    CardId(10 + i as u64),
                    PlayerId(0),
                    format!("Hand {i}"),
                    Zone::Hand,
                )
            })
            .collect();
        let pending = PendingUnlessEffect::from(ResolvedAbility::new(
            gain_life(5),
            vec![],
            ObjectId(100),
            PlayerId(1), // opponent is the cause/controller of the unless effect
        ));
        let cost = AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: CardSelectionMode::Chosen,
            self_scope: crate::types::ability::DiscardSelfScope::FromHand,
        };
        let prep = prepare_unless_selection_payment(
            &state,
            PlayerId(0), // protected payer
            &cost,
            &pending,
            None,
        )
        .expect("muzzled unless-discard preparation must not error");
        assert!(
            matches!(prep, UnlessSelectionPrep::Unpayable),
            "a muzzled unless-discard must not surface WardDiscardChoice"
        );
        assert_eq!(
            hand.iter()
                .filter(|id| state.objects[id].zone == Zone::Hand)
                .count(),
            3,
            "a muzzled discard must not discard anything"
        );
        assert_eq!(
            state.players[0].life, 20,
            "nothing may move before a legal choice"
        );
    }

    /// CR 609.3 + CR 614.17b: same as above for unless-sacrifice —
    /// `WardSacrificeChoice` must not be surfaced to the protected payer.
    #[test]
    fn unless_sacrifice_muzzled_refuses_choice() {
        let mut state = muzzled_tamiyo_state();
        let creature = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Payer Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];
        let pending = PendingUnlessEffect::from(ResolvedAbility::new(
            gain_life(4),
            vec![],
            ObjectId(100),
            PlayerId(1), // opponent is the cause/controller
        ));
        let cost = AbilityCost::Sacrifice(SacrificeCost::count(
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
            1,
        ));
        let prep = prepare_unless_selection_payment(&state, PlayerId(0), &cost, &pending, None)
            .expect("muzzled unless-sacrifice preparation must not error");
        assert!(
            matches!(prep, UnlessSelectionPrep::Unpayable),
            "a muzzled unless-sacrifice must not surface WardSacrificeChoice"
        );
        assert_eq!(
            state.objects[&creature].zone,
            Zone::Battlefield,
            "the protected player must sacrifice nothing"
        );
    }

    /// CR 614.17b + CR 609.3: `handle_unless_payment` refuses `pay: true` for a
    /// muzzled unless-discard (the cost is unchoosable), and declining lets the
    /// unless-effect happen. This exercises the `costs::resolution_cost_includes_impossible_event`
    /// gate that sits upstream of `prepare_unless_selection_payment`.
    #[test]
    fn unless_discard_muzzled_pay_refused_then_decline_resolves() {
        let mut state = muzzled_tamiyo_state();
        let hand: Vec<ObjectId> = (0..3)
            .map(|i| {
                create_object(
                    &mut state,
                    CardId(20 + i as u64),
                    PlayerId(0),
                    format!("Hand {i}"),
                    Zone::Hand,
                )
            })
            .collect();
        let pending = PendingUnlessEffect::from(ResolvedAbility::new(
            gain_life(5),
            vec![],
            ObjectId(100),
            PlayerId(1), // opponent cause
        ));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost: AbilityCost::Discard {
                count: QuantityExpr::Fixed { value: 1 },
                filter: None,
                selection: CardSelectionMode::Chosen,
                self_scope: crate::types::ability::DiscardSelfScope::FromHand,
            },
            pending_effect: Box::new(pending),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };

        let mut events = Vec::new();
        let wf = state.waiting_for.clone();
        let result = handle_unless_payment(&mut state, wf, true, &mut events);
        assert!(
            result.is_err(),
            "a muzzled unless-discard pay must be refused, got {result:?}"
        );
        // The prompt is still live (the refused pay did not consume it).
        assert!(
            matches!(state.waiting_for, WaitingFor::UnlessPayment { .. }),
            "the unless prompt must remain after a refused pay"
        );

        // Declining resolves the unless-effect; no discard happens.
        let wf = state.waiting_for.clone();
        handle_unless_payment(&mut state, wf, false, &mut events).expect("decline must resolve");
        assert_eq!(
            state.players[1].life, 25,
            "the unless effect happens when the muzzled payment is declined"
        );
        assert_eq!(
            hand.iter()
                .filter(|id| state.objects[id].zone == Zone::Hand)
                .count(),
            3,
            "nothing discarded when the unless-payer is muzzled"
        );
    }

    /// CR 118.12a: when the unless-payer is NOT protected, the sacrifice/discard
    /// choice is still surfaced normally (no regression from the muzzle gate).
    #[test]
    fn unless_discard_unmuzzled_still_prompts() {
        let mut state = GameState::new_two_player(42);
        let hand: Vec<ObjectId> = (0..3)
            .map(|i| {
                create_object(
                    &mut state,
                    CardId(30 + i as u64),
                    PlayerId(0),
                    format!("Hand {i}"),
                    Zone::Hand,
                )
            })
            .collect();
        let pending = PendingUnlessEffect::from(ResolvedAbility::new(
            gain_life(5),
            vec![],
            ObjectId(100),
            PlayerId(0),
        ));
        let cost = AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: CardSelectionMode::Chosen,
            self_scope: crate::types::ability::DiscardSelfScope::FromHand,
        };
        let prep = prepare_unless_selection_payment(&state, PlayerId(0), &cost, &pending, None)
            .expect("unmuzzled unless-discard preparation must not error");
        assert!(
            matches!(prep, UnlessSelectionPrep::Prompt { .. }),
            "an unmuzzled unless-discard must surface WardDiscardChoice"
        );
        assert_eq!(
            hand.iter()
                .filter(|id| state.objects[id].zone == Zone::Hand)
                .count(),
            3,
            "nothing may move before the player chooses"
        );
    }

    /// CR 118.12 + CR 119.4 + CR 107.3c (M1 fold): An unless-pay-life cost
    /// with a `QuantityExpr` amount evaluates the quantity at unless-time.
    /// Pre-fold the cost was an `i32`; post-fold it carries the same widened
    /// `QuantityExpr` shape as `AbilityCost::PayLife`. Using a fixed expr
    /// here exercises the resolution path without needing a dynamic ref.
    #[test]
    fn unless_pay_life_widened_to_quantity_expr_resolves_at_payment() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        let pending = ResolvedAbility::new(gain_life(5), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost: AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 3 },
            },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };

        let mut events = Vec::new();
        let waiting_for = state.waiting_for.clone();
        handle_unless_payment(&mut state, waiting_for, true, &mut events)
            .expect("unless-pay-life should resolve");
        // Player paid 3 life — life total drops by 3, gain-life effect skipped.
        assert_eq!(state.players[0].life, 17);
    }

    /// CR 605.1b + CR 605.4a: A mana ability activated to pay an unless cost
    /// resolves its TapsForMana triggered mana abilities immediately, without
    /// replacing the unresolved unless-payment continuation.
    #[test]
    fn unless_payment_mana_activation_resolves_taps_for_mana_triggers_inline() {
        let mut state = GameState::new_two_player(42);
        let pending = ResolvedAbility::new(gain_life(1), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost: AbilityCost::Mana {
                cost: ManaCost::generic(3),
            },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };

        let source = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Mana Dork".to_string(),
            Zone::Battlefield,
        );
        Arc::make_mut(&mut state.objects.get_mut(&source).unwrap().abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![crate::types::mana::ManaColor::Green],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );

        let multiplier = create_object(
            &mut state,
            CardId(102),
            PlayerId(0),
            "Mana Multiplier".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&multiplier).unwrap();
            let trigger = || {
                TriggerDefinition::new(TriggerMode::TapsForMana)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Database,
                        Effect::Mana {
                            produced: ManaProduction::TriggerEventManaType,
                            restrictions: vec![],
                            grants: vec![],
                            expiry: None,
                            target: None,
                        },
                    ))
                    .valid_card(TargetFilter::Any)
                    .valid_target(TargetFilter::Controller)
            };
            obj.trigger_definitions.push(trigger());
            obj.trigger_definitions.push(trigger());
        }

        let mut events = Vec::new();
        let current_waiting = state.waiting_for.clone();
        let waiting_for = handle_unless_payment_activate_ability(
            &mut state,
            current_waiting,
            source,
            0,
            CastPaymentMode::Auto,
            &mut events,
        )
        .expect("mana ability should activate during unless payment");

        assert!(matches!(waiting_for, WaitingFor::UnlessPayment { .. }));
        assert_eq!(
            state.players[0].mana_pool.total(),
            3,
            "the base mana plus both triggered mana abilities must resolve inline"
        );
    }

    /// CR 118.12a + CR 121.3a: "unless its controller has you draw a card"
    /// routes the draw to the spell's original controller and suppresses the
    /// primary bounce when the cost is paid.
    #[test]
    fn unless_have_you_draw_cost_resolves_for_original_controller() {
        let mut state = GameState::new_two_player(42);
        let creature = create_object(
            &mut state,
            CardId(10),
            PlayerId(1),
            "Target Creature".to_string(),
            Zone::Battlefield,
        );
        let _library_card = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Library Top".to_string(),
            Zone::Library,
        );

        let mut pending = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::Any,
                destination: None,
                selection: Default::default(),
            },
            vec![TargetRef::Object(creature)],
            ObjectId(100),
            PlayerId(0),
        );
        pending.set_original_controller_recursive(PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(1),
            cost: AbilityCost::EffectCost {
                effect: Box::new(Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::OriginalController,
                }),
            },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };

        let mut events = Vec::new();
        let waiting_for = state.waiting_for.clone();
        handle_unless_payment(&mut state, waiting_for, true, &mut events)
            .expect("unless-have-you-draw should resolve");

        assert_eq!(
            state.objects[&creature].zone,
            Zone::Battlefield,
            "paying the unless cost must suppress the bounce"
        );
        assert_eq!(
            state.players[0].hand.len(),
            1,
            "paying the unless cost must draw for the spell's original controller"
        );
        assert!(
            state
                .objects
                .values()
                .any(|obj| obj.zone == Zone::Hand && obj.name == "Library Top"),
            "the drawn card must come from the caster's library"
        );
    }

    /// CR 118.12a + CR 701.21: Unless-sacrifice costs are payer-relative.
    /// A parser-emitted `ControllerRef::You` filter must resolve against the
    /// player paying the cost, not against the ability controller or a chosen
    /// target player.
    #[test]
    fn unless_sacrifice_cost_uses_payer_relative_filter() {
        let mut state = GameState::new_two_player(42);
        let creature = create_object(
            &mut state,
            CardId(10),
            PlayerId(1),
            "Payer Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];

        let pending = ResolvedAbility::new(gain_life(4), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(1),
            cost: AbilityCost::Sacrifice(SacrificeCost::count(
                TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
                1,
            )),
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };

        let mut events = Vec::new();
        let waiting_for = state.waiting_for.clone();
        handle_unless_payment(&mut state, waiting_for, true, &mut events)
            .expect("unless-sacrifice should surface choice");
        match &state.waiting_for {
            WaitingFor::WardSacrificeChoice {
                player, permanents, ..
            } => {
                assert_eq!(*player, PlayerId(1));
                assert_eq!(permanents, &vec![creature]);
            }
            other => panic!("expected WardSacrificeChoice, got {other:?}"),
        }
    }

    /// CR 118.12a: "unless any player pays" poll — when the prompted player
    /// declines and `remaining` is non-empty, the next player is prompted and
    /// the pending effect is NOT yet resolved. When the last player declines,
    /// the effect resolves exactly once.
    #[test]
    fn unless_pay_any_player_poll_advances_then_resolves_once() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        state.players[1].life = 20;
        let pending = ResolvedAbility::new(gain_life(4), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost: AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 1 },
            },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: vec![PlayerId(1)],
            affected_object: None,
            repeat: None,
        };

        // P0 declines → P1 is prompted, poll list drained, effect not resolved.
        let mut events = Vec::new();
        let wf = state.waiting_for.clone();
        handle_unless_payment(&mut state, wf, false, &mut events).expect("poll advance");
        match &state.waiting_for {
            WaitingFor::UnlessPayment {
                player, remaining, ..
            } => {
                assert_eq!(*player, PlayerId(1));
                assert!(remaining.is_empty());
            }
            other => panic!("expected UnlessPayment for P1, got {other:?}"),
        }
        assert_eq!(
            state.players[0].life, 20,
            "effect must not resolve mid-poll"
        );

        // P1 (last) declines → the effect resolves exactly once.
        let mut events = Vec::new();
        let wf = state.waiting_for.clone();
        handle_unless_payment(&mut state, wf, false, &mut events).expect("poll resolve");
        assert_eq!(
            state.players[0].life, 24,
            "GainLife(4) resolves exactly once"
        );
    }

    /// CR 118.12a: "unless any player pays" poll — a later player paying
    /// prevents the effect; earlier decliners do not stop the poll.
    #[test]
    fn unless_pay_any_player_poll_pay_prevents_effect() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        state.players[1].life = 20;
        let pending = ResolvedAbility::new(gain_life(4), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(1),
            cost: AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 1 },
            },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };

        // P1 pays 1 life → effect prevented; P0's life unchanged.
        let mut events = Vec::new();
        let wf = state.waiting_for.clone();
        handle_unless_payment(&mut state, wf, true, &mut events).expect("poll pay");
        assert_eq!(state.players[1].life, 19, "payer paid 1 life");
        assert_eq!(state.players[0].life, 20, "effect prevented by payment");
    }

    /// CR 118.12 + CR 107.14: Unless-PayEnergy stamps an `EnergyChanged`
    /// event and skips the pending effect when the payment succeeds.
    #[test]
    fn unless_pay_energy_deducts_and_skips_effect() {
        let mut state = GameState::new_two_player(42);
        state.players[0].energy = 5;
        let pending = ResolvedAbility::new(gain_life(2), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost: AbilityCost::PayEnergy {
                amount: QuantityExpr::Fixed { value: 2 },
            },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };

        let mut events = Vec::new();
        let waiting_for = state.waiting_for.clone();
        handle_unless_payment(&mut state, waiting_for, true, &mut events)
            .expect("unless-pay-energy should resolve");
        assert_eq!(state.players[0].energy, 3);
        // Pending GainLife was skipped because payment succeeded — life unchanged.
        assert_eq!(state.players[0].life, 20);
    }

    /// CR 118.12a: **Runtime test** — choosing the PayLife branch of a
    /// disjunctive unless-cost re-enters the standard `handle_unless_payment`
    /// path, deducts life, and suppresses the pending effect. Drives the
    /// inner handler directly (not via `apply_action`); see the
    /// `unless_payment_choose_cost_via_apply_action_*` tests below for the
    /// public-surface contract.
    #[test]
    fn unless_payment_choose_cost_branch_zero_routes_to_chosen_cost() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        let pending = ResolvedAbility::new(gain_life(7), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPaymentChooseCost {
            player: PlayerId(0),
            costs: vec![
                AbilityCost::PayLife {
                    amount: crate::types::ability::QuantityExpr::Fixed { value: 3 },
                },
                AbilityCost::Discard {
                    count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                    filter: None,
                    selection: crate::types::ability::CardSelectionMode::Chosen,
                    self_scope: crate::types::ability::DiscardSelfScope::FromHand,
                },
            ],
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining_choices: vec![],
            chosen: vec![],
            affected_object: None,
        };

        let mut events = Vec::new();
        let waiting_for = state.waiting_for.clone();
        handle_unless_payment_choose_cost(
            &mut state,
            waiting_for,
            crate::types::actions::UnlessCostBranch::Pay { index: 0 },
            &mut events,
        )
        .expect("choose-cost dispatch should resolve");
        // PayLife branch was chosen and paid — life drops by 3, pending GainLife
        // was suppressed (post-fold the pending_effect's unless_pay is cleared
        // by surface_unless_payment, and the success path skips the effect).
        assert_eq!(state.players[0].life, 17);
    }

    /// CR 118.12a: **Runtime test** — declining all branches of a
    /// disjunctive unless-cost falls through to the effect happening,
    /// equivalent to `PayUnlessCost { pay: false }` on the single-cost
    /// path. Drives the inner handler directly; see the
    /// `unless_payment_choose_cost_via_apply_action_*` tests below for the
    /// public-surface contract.
    #[test]
    fn unless_payment_choose_cost_decline_runs_pending_effect() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        let pending = ResolvedAbility::new(gain_life(7), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPaymentChooseCost {
            player: PlayerId(0),
            costs: vec![AbilityCost::PayLife {
                amount: crate::types::ability::QuantityExpr::Fixed { value: 3 },
            }],
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining_choices: vec![],
            chosen: vec![],
            affected_object: None,
        };

        let mut events = Vec::new();
        let waiting_for = state.waiting_for.clone();
        handle_unless_payment_choose_cost(
            &mut state,
            waiting_for,
            crate::types::actions::UnlessCostBranch::Decline,
            &mut events,
        )
        .expect("choose-cost decline should resolve");
        // Effect happens: gain 7 life from 20 → 27.
        assert_eq!(state.players[0].life, 27);
    }

    /// CR 118.12a: **Public-surface test** — drives the choose-cost
    /// transition through `engine::apply` with a real `GameAction`. Exercises
    /// the dispatcher in `engine.rs` (the contract that actually ships) end-
    /// to-end, not just the inner handler.
    #[test]
    fn unless_payment_choose_cost_via_apply_action_pay_branch() {
        use crate::types::actions::{GameAction, UnlessCostBranch};
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        let pending = ResolvedAbility::new(gain_life(7), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPaymentChooseCost {
            player: PlayerId(0),
            costs: vec![AbilityCost::PayLife {
                amount: crate::types::ability::QuantityExpr::Fixed { value: 3 },
            }],
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining_choices: vec![],
            chosen: vec![],
            affected_object: None,
        };

        crate::game::engine::apply_as_current(
            &mut state,
            GameAction::ChooseUnlessCostBranch {
                choice: UnlessCostBranch::Pay { index: 0 },
            },
        )
        .expect("apply_action should resolve the choose-cost prompt");
        // PayLife branch paid → life 20 − 3 = 17, pending GainLife suppressed.
        assert_eq!(state.players[0].life, 17);
    }

    /// CR 118.12a: **Public-surface test** — declining via `engine::apply`
    /// runs the pending effect.
    #[test]
    fn unless_payment_choose_cost_via_apply_action_decline() {
        use crate::types::actions::{GameAction, UnlessCostBranch};
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        let pending = ResolvedAbility::new(gain_life(7), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPaymentChooseCost {
            player: PlayerId(0),
            costs: vec![AbilityCost::PayLife {
                amount: crate::types::ability::QuantityExpr::Fixed { value: 3 },
            }],
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining_choices: vec![],
            chosen: vec![],
            affected_object: None,
        };

        crate::game::engine::apply_as_current(
            &mut state,
            GameAction::ChooseUnlessCostBranch {
                choice: UnlessCostBranch::Decline,
            },
        )
        .expect("apply_action should resolve the decline");
        // Effect happens: 20 + 7 = 27.
        assert_eq!(state.players[0].life, 27);
    }

    /// CR 702.24a + CR 118.12: A `Composite`-of-`OneOf`s unless-cost (the
    /// shape `expand_per_counter` produces from a `OneOf` base at N ≥ 2 — e.g.
    /// Jötun Owl Keeper's `{W} or {U}` cumulative upkeep with 2 age counters)
    /// drives sequential disjunctive choices: each prompt resolves
    /// independently and picks accumulate into `chosen`. After the last
    /// prompt, the accumulated picks collapse into a `Composite` cost and the
    /// state transitions to `UnlessPayment` for the single combined payment.
    /// "Each choice is made separately for each age counter, then either the
    /// entire set of costs is paid, or none of them is paid."
    ///
    /// This test exercises **only the multi-choice routing** through
    /// `handle_unless_payment_choose_cost`. The single-cost
    /// `handle_unless_payment` handler's response to a `Composite` cost is
    /// out of scope here (covered by subsequent tasks); we cut the run
    /// short before that handler runs by inspecting `state.waiting_for`
    /// between the choose-cost handler and the unless-payment handler
    /// transition.
    #[test]
    fn unless_payment_composite_of_one_ofs_routes_through_sequential_choose() {
        // Two-prompt sequence: first prompt offers PayLife{3}/PayLife{1};
        // second prompt offers PayLife{2}/PayLife{5}. Distinct values per
        // prompt so the accumulated `chosen` list is unambiguous.
        let first_costs = vec![
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 3 },
            },
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 1 },
            },
        ];
        let second_costs = vec![
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 },
            },
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 5 },
            },
        ];

        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        let pending = ResolvedAbility::new(gain_life(7), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPaymentChooseCost {
            player: PlayerId(0),
            costs: first_costs,
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining_choices: vec![second_costs.clone()],
            chosen: vec![],
            affected_object: None,
        };

        // First pick: index 0 (PayLife{3}). Expected post-state: still in
        // UnlessPaymentChooseCost, now showing the second prompt;
        // remaining_choices drained to empty; chosen carries [PayLife{3}].
        let mut events = Vec::new();
        let wf = state.waiting_for.clone();
        handle_unless_payment_choose_cost(
            &mut state,
            wf,
            crate::types::actions::UnlessCostBranch::Pay { index: 0 },
            &mut events,
        )
        .expect("first choose-cost prompt should accumulate, not pay");
        match &state.waiting_for {
            WaitingFor::UnlessPaymentChooseCost {
                costs,
                remaining_choices,
                chosen,
                ..
            } => {
                assert_eq!(
                    costs, &second_costs,
                    "second prompt's costs are surfaced verbatim"
                );
                assert!(
                    remaining_choices.is_empty(),
                    "after popping the only queued prompt, remaining_choices is empty"
                );
                assert_eq!(chosen.len(), 1, "first pick accumulated into `chosen`");
                assert!(
                    matches!(
                        &chosen[0],
                        AbilityCost::PayLife {
                            amount: QuantityExpr::Fixed { value: 3 }
                        }
                    ),
                    "first pick is PayLife{{3}} as selected by index 0"
                );
            }
            other => panic!("expected second UnlessPaymentChooseCost prompt, got {other:?}"),
        }
        assert_eq!(
            state.players[0].life, 20,
            "no payment yet — picks accumulate until the final prompt"
        );

        // Second pick: index 1 (PayLife{5}). Expected post-state: the
        // multi-choice routing collapses into a `Composite` cost and
        // re-enters `handle_unless_payment` for the combined payment. The
        // single-cost handler's behavior with a Composite cost is out of
        // scope for this routing test; what matters is that the accumulated
        // picks formed the expected Composite before `handle_unless_payment`
        // was called.
        //
        // Drive the routing by hand (rather than via
        // `handle_unless_payment_choose_cost` which then re-enters
        // `handle_unless_payment`): pull out the final picks and assert the
        // shape of the would-be `UnlessPayment::cost`.
        let WaitingFor::UnlessPaymentChooseCost {
            costs,
            mut chosen,
            remaining_choices,
            ..
        } = state.waiting_for.clone()
        else {
            panic!("expected UnlessPaymentChooseCost before final pick");
        };
        assert!(remaining_choices.is_empty(), "queue is drained");
        chosen.push(costs[1].clone());
        let final_cost = if chosen.len() == 1 {
            chosen.into_iter().next().unwrap()
        } else {
            AbilityCost::Composite { costs: chosen }
        };
        match final_cost {
            AbilityCost::Composite { costs } => {
                assert_eq!(costs.len(), 2, "two picks → 2-element Composite");
                assert!(matches!(
                    &costs[0],
                    AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 3 }
                    }
                ));
                assert!(matches!(
                    &costs[1],
                    AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 5 }
                    }
                ));
            }
            other => panic!("expected Composite[PayLife{{3}}, PayLife{{5}}], got {other:?}"),
        }
    }

    /// CR 702.24a + CR 118.12: End-to-end OneOf × N flow — driving both
    /// disjunctive picks through `handle_unless_payment_choose_cost`,
    /// collapsing the accumulated picks into a `Composite` of `Mana` costs,
    /// and paying the combined mana cost in a single `handle_unless_payment`
    /// step. Mirrors Jötun Owl Keeper's "{W} or {U}" cumulative-upkeep cost
    /// at N=2 age counters: 2 prompts, each picking `{W}` or `{U}`, summed
    /// into a single `{W}{U}` (or `{W}{W}`, etc.) payment. "Then either the
    /// entire set of costs is paid, or none of them is paid."
    ///
    /// Verifies the full Task 14 contract: pick → pick → pay succeeds, the
    /// unless-effect (would-be `GainLife`) does NOT happen (life unchanged),
    /// and the combined mana cost is deducted from the player's pool.
    #[test]
    fn unless_payment_composite_of_one_ofs_pays_combined_mana_e2e() {
        use crate::types::mana::{ManaType, ManaUnit};
        // Two-prompt sequence mirroring `OneOf{[Mana{W}, Mana{U}]}` expanded
        // to N=2 (the shape Jötun Owl Keeper produces at 2 age counters).
        let oneof_wu = vec![
            AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![crate::types::mana::ManaCostShard::White],
                    generic: 0,
                },
            },
            AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![crate::types::mana::ManaCostShard::Blue],
                    generic: 0,
                },
            },
        ];

        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        // Provision {W}{W} so the payer can pay either combination of two
        // {W}-or-{U} picks if they choose {W} twice (the cheaper scenario
        // here just verifies the routing flow — picking {W} twice is the
        // simplest mana-pool model).
        for _ in 0..2 {
            state.players[0].mana_pool.add(ManaUnit::new(
                ManaType::White,
                ObjectId(0),
                false,
                vec![],
            ));
        }

        let pending = ResolvedAbility::new(gain_life(7), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPaymentChooseCost {
            player: PlayerId(0),
            costs: oneof_wu.clone(),
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining_choices: vec![oneof_wu.clone()],
            chosen: vec![],
            affected_object: None,
        };

        // First pick: {W} (index 0). State remains UnlessPaymentChooseCost.
        let mut events = Vec::new();
        let wf = state.waiting_for.clone();
        handle_unless_payment_choose_cost(
            &mut state,
            wf,
            crate::types::actions::UnlessCostBranch::Pay { index: 0 },
            &mut events,
        )
        .expect("first choose-cost prompt should accumulate, not pay");
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::UnlessPaymentChooseCost { .. }
            ),
            "intermediate state must remain UnlessPaymentChooseCost"
        );

        // Second pick: {W} (index 0) again. State transitions through
        // UnlessPayment{Composite[Mana{W}, Mana{W}]} → combined Mana{W}{W}
        // payment → success. Pending GainLife is suppressed.
        let mut events = Vec::new();
        let wf = state.waiting_for.clone();
        handle_unless_payment_choose_cost(
            &mut state,
            wf,
            crate::types::actions::UnlessCostBranch::Pay { index: 0 },
            &mut events,
        )
        .expect("final choose-cost prompt should pay the combined Composite-of-Mana");

        // Combined Mana{W}{W} drained the mana pool.
        let p0 = state.players.iter().find(|p| p.id == PlayerId(0)).unwrap();
        assert_eq!(
            p0.mana_pool.total(),
            0,
            "combined {{W}}{{W}} cost drains the two {{W}} units from the mana pool"
        );
        // Pending GainLife suppressed (CR 118.12: paying the unless-cost
        // means the effect does NOT happen).
        assert_eq!(
            p0.life, 20,
            "GainLife(7) suppressed because the combined unless-cost was paid"
        );
    }

    /// CR 118.12 + CR 702.24a: if the accumulated all-mana composite unless
    /// cost is unpayable, the pay attempt is accepted as "can't pay" and the
    /// unpaid effect happens. This mirrors the single-Mana unless arm's
    /// authority-backed failure mapping.
    #[test]
    fn unless_payment_composite_of_one_ofs_unpayable_runs_effect() {
        let oneof_wu = vec![
            AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![crate::types::mana::ManaCostShard::White],
                    generic: 0,
                },
            },
            AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![crate::types::mana::ManaCostShard::Blue],
                    generic: 0,
                },
            },
        ];

        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        let pending = ResolvedAbility::new(gain_life(7), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPaymentChooseCost {
            player: PlayerId(0),
            costs: oneof_wu.clone(),
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining_choices: vec![oneof_wu],
            chosen: vec![],
            affected_object: None,
        };

        let mut events = Vec::new();
        let wf = state.waiting_for.clone();
        handle_unless_payment_choose_cost(
            &mut state,
            wf,
            crate::types::actions::UnlessCostBranch::Pay { index: 0 },
            &mut events,
        )
        .expect("first choose-cost prompt should accumulate, not pay");

        let mut events = Vec::new();
        let wf = state.waiting_for.clone();
        handle_unless_payment_choose_cost(
            &mut state,
            wf,
            crate::types::actions::UnlessCostBranch::Pay { index: 0 },
            &mut events,
        )
        .expect("unpayable combined mana cost should resolve as not paid");

        assert_eq!(
            state.players[0].life, 27,
            "unpayable combined unless-cost must run the pending effect"
        );
        assert!(
            !matches!(state.waiting_for, WaitingFor::UnlessPayment { .. }),
            "unpayable combined cost must not leave the unless prompt stuck"
        );
    }

    /// CR 118.12 (M1 fold + Harvest Wurm shape): An unless ReturnToHand cost
    /// with `from_zone: Some(Zone::Graveyard)` collects eligible cards from
    /// the graveyard zone (not battlefield).
    #[test]
    fn unless_return_to_hand_from_graveyard_collects_graveyard_cards() {
        use crate::game::zones::create_object;
        use crate::types::card_type::CardType;
        use crate::types::card_type::CoreType;
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;
        let mut state = GameState::new_two_player(42);
        // Place a Land card in player 0's graveyard.
        let land_id = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Graveyard,
        );
        let land_types = CardType {
            core_types: vec![CoreType::Land],
            ..Default::default()
        };
        state.objects.get_mut(&land_id).unwrap().card_types = land_types;
        let pending = ResolvedAbility::new(gain_life(2), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost: AbilityCost::ReturnToHand {
                count: 1,
                filter: None, // any card in the graveyard
                from_zone: Some(Zone::Graveyard),
            },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };

        let mut events = Vec::new();
        let waiting_for = state.waiting_for.clone();
        handle_unless_payment(&mut state, waiting_for, true, &mut events)
            .expect("unless-return-to-hand should surface choice");
        match &state.waiting_for {
            WaitingFor::UnlessBounceChoice { permanents, .. } => {
                assert!(
                    permanents.contains(&land_id),
                    "graveyard card should be eligible, got {:?}",
                    permanents
                );
            }
            other => panic!("expected UnlessBounceChoice, got {:?}", other),
        }
    }

    /// CR 118.12 (M1 backward compat): An old `UnlessCost::PayLife { amount: 2 }`
    /// JSON shape deserializes as the new
    /// `AbilityCost::PayLife { amount: QuantityExpr::Fixed { value: 2 } }`.
    #[test]
    fn legacy_unless_cost_pay_life_deserializes_to_ability_cost() {
        use crate::types::ability::{deserialize_ability_cost_compat, AbilityCost, QuantityExpr};
        let json = r#"{"type":"PayLife","amount":2}"#;
        let mut de = serde_json::Deserializer::from_str(json);
        let cost: AbilityCost =
            deserialize_ability_cost_compat(&mut de).expect("legacy deserialize");
        assert_eq!(
            cost,
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 }
            }
        );
    }

    /// CR 118.12 (M1 backward compat): Legacy `UnlessCost::Fixed { cost: ... }`
    /// folds to `AbilityCost::Mana { cost: ... }`.
    #[test]
    fn legacy_unless_cost_fixed_deserializes_to_ability_cost_mana() {
        use crate::types::ability::{deserialize_ability_cost_compat, AbilityCost};
        use crate::types::mana::ManaCost;
        let json = r#"{"type":"Fixed","cost":{"type":"Cost","shards":[],"generic":3}}"#;
        let mut de = serde_json::Deserializer::from_str(json);
        let cost: AbilityCost =
            deserialize_ability_cost_compat(&mut de).expect("legacy Fixed deserialize");
        assert_eq!(
            cost,
            AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![],
                    generic: 3,
                }
            }
        );
    }

    /// CR 118.12 (M1 backward compat): Legacy `UnlessCost::Sacrifice` renames
    /// `filter` → `target` to match `AbilityCost::Sacrifice` shape.
    #[test]
    fn legacy_unless_cost_sacrifice_renames_filter_to_target() {
        use crate::types::ability::{deserialize_ability_cost_compat, AbilityCost, TargetFilter};
        let json = r#"{"type":"Sacrifice","count":2,"filter":{"type":"Any"}}"#;
        let mut de = serde_json::Deserializer::from_str(json);
        let cost: AbilityCost =
            deserialize_ability_cost_compat(&mut de).expect("legacy Sacrifice deserialize");
        assert_eq!(
            cost,
            AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::Any, 2))
        );
    }

    /// CR 614.1 + CR 614.6 regression test for the Phase-B seal+deliver
    /// migration of the top-library exile cost (`pay_top_library_exile_cost`,
    /// Thought Lash class). The loop now stashes the FULL post-replacement
    /// `ProposedEvent`s and delivers each through
    /// `ApprovedZoneChange::approve_post_replacement` + `zone_pipeline::deliver`
    /// (a consult-skipping approved delivery that preserves the event's
    /// `applied: HashSet<ReplacementId>`), rather than degrading survivors to
    /// `(object_id, to)` pairs delivered via raw `zones::move_to_zone`.
    ///
    /// This is a structural fix (consult-once/deliver-once), not a behavior
    /// change: a plain Library → Exile cost has no battlefield-entry mods to
    /// apply, and the delivery tail's continuation drain early-returns for the
    /// Exile destination (zone_pipeline.rs `apply_zone_delivery_tail`: `to ==
    /// Exile` with a source attribution and no exile-link returns `Done` before
    /// the `post_replacement_continuation` drain). The redirected destination
    /// was already honored pre-migration (the `to` field was captured from the
    /// Execute event), so this test pins the observable outcome — the top card
    /// is exiled — against both the old raw delivery and the new sealed one.
    #[test]
    fn top_library_exile_cost_exiles_top_card_through_sealed_delivery() {
        let mut state = GameState::new_two_player(42);

        let source = create_object(
            &mut state,
            CardId(8000),
            PlayerId(0),
            "Cost Source".to_string(),
            Zone::Battlefield,
        );

        // One card on top of P0's library to pay the exile cost with.
        let top = create_object(
            &mut state,
            CardId(8001),
            PlayerId(0),
            "Top Card".to_string(),
            Zone::Library,
        );

        let mut events = Vec::new();
        let paid = pay_top_library_exile_cost(&mut state, PlayerId(0), 1, source, &mut events)
            .expect("cost resolves");

        assert!(paid, "the single top-library card pays the exile cost");
        assert_eq!(
            state.objects[&top].zone,
            Zone::Exile,
            "the top library card is exiled through the sealed delivery path"
        );
        assert!(
            !state.players[0].library.contains(&top),
            "the exiled card has left the library"
        );
    }

    /// CR 701.17a + CR 118.12: Unless-mill payment (Deep Spawn class).
    /// Player has 3 library cards and pays a `Mill { count: 2 }` unless-cost.
    /// Payment must mill the top 2 cards to graveyard and suppress the effect.
    #[test]
    fn unless_mill_cost_mills_cards_and_suppresses_effect() {
        let mut state = GameState::new_two_player(42);
        // Put 3 cards in P0's library.
        for i in 0..3u64 {
            create_object(
                &mut state,
                CardId(100 + i),
                PlayerId(0),
                format!("Library Card {i}"),
                Zone::Library,
            );
        }
        let top_two: Vec<_> = state.players[0].library.iter().take(2).copied().collect();

        let pending = ResolvedAbility::new(gain_life(5), vec![], ObjectId(999), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost: AbilityCost::Mill { count: 2 },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };

        let mut events = Vec::new();
        let wf = state.waiting_for.clone();
        handle_unless_payment(&mut state, wf, true, &mut events)
            .expect("mill unless-cost should resolve");

        assert_eq!(
            state.players[0].library.len(),
            1,
            "1 card remains in library"
        );
        assert_eq!(
            state.players[0].graveyard.len(),
            2,
            "2 cards milled to graveyard"
        );
        for id in &top_two {
            assert!(
                state.players[0].graveyard.contains(id),
                "top 2 cards are in graveyard"
            );
        }
        // Effect suppressed — P0's life unchanged from starting total.
        assert_eq!(
            state.players[0].life, 20,
            "gain-life effect suppressed by payment"
        );
    }

    /// CR 701.17a + CR 118.12: Unless-mill with an empty library is an
    /// unpayable cost — effect fires (CR 118.3).
    #[test]
    fn unless_mill_cost_with_empty_library_fires_effect() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        assert!(state.players[0].library.is_empty());

        let pending = ResolvedAbility::new(gain_life(4), vec![], ObjectId(999), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost: AbilityCost::Mill { count: 2 },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };

        let mut events = Vec::new();
        let wf = state.waiting_for.clone();
        handle_unless_payment(&mut state, wf, true, &mut events)
            .expect("unless resolves even when unpayable");

        // Library empty → unpayable → effect fires → P0 gains 4 life.
        assert_eq!(
            state.players[0].life, 24,
            "gain-life fired because mill was unpayable"
        );
        assert!(
            state.players[0].graveyard.is_empty(),
            "nothing milled from empty library"
        );
    }

    /// CR 701.17a + CR 616.1: Unless-mill payment with two competing Moved
    /// replacements must park the game at WaitingFor::ReplacementChoice, not
    /// mark payment failed and fire the unless effect (regression for the
    /// apply_mill_after_replacement false-return early-exit path).
    #[test]
    fn unless_mill_cost_pauses_on_replacement_ordering_choice() {
        use crate::types::ability::{AbilityDefinition, AbilityKind, ReplacementDefinition};
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);

        // Two competing Moved replacements — one sends the milled card to Exile,
        // one sends it back to Library. No valid_card / destination_zone filter so
        // both apply to any Moved event. When two such replacements compete on the
        // same per-card mill move, CR 616.1 ordering is material and the engine
        // must surface a ReplacementChoice prompt rather than completing the mill.
        let exile_repl =
            ReplacementDefinition::new(ReplacementEvent::Moved).execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: Zone::Exile,
                    target: TargetFilter::SelfRef,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: Default::default(),
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: Vec::new(),
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
            ));
        let library_repl =
            ReplacementDefinition::new(ReplacementEvent::Moved).execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: Zone::Library,
                    target: TargetFilter::SelfRef,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: Default::default(),
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: Vec::new(),
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
            ));

        // Two battlefield permanents each hosting one of the competing redirects.
        let obj_a = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "RedirectToExile".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&obj_a)
            .unwrap()
            .replacement_definitions = vec![exile_repl].into();

        let obj_b = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "RedirectToLibrary".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&obj_b)
            .unwrap()
            .replacement_definitions = vec![library_repl].into();

        // One card in P0's library to be milled.
        create_object(
            &mut state,
            CardId(30),
            PlayerId(0),
            "Library Card".to_string(),
            Zone::Library,
        );
        assert_eq!(state.players[0].library.len(), 1);

        let pending = ResolvedAbility::new(gain_life(5), vec![], ObjectId(999), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost: AbilityCost::Mill { count: 1 },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };

        let mut events = Vec::new();
        let wf = state.waiting_for.clone();
        let result = handle_unless_payment(&mut state, wf, true, &mut events)
            .expect("mill unless-cost with competing replacements must not error");

        // CR 616.1: two competing Moved replacements must surface a prompt.
        assert!(
            matches!(result.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "expected WaitingFor::ReplacementChoice, got {:?}",
            result.waiting_for
        );
        // The unless gain-life must not have fired.
        assert_eq!(
            state.players[0].life, 20,
            "unless gain-life must not fire while replacement ordering choice is pending"
        );
    }

    /// CR 122.6 + CR 118.12: Unless-remove-counter (self) payment (Junk Golem
    /// class). Source has 2 +1/+1 counters; paying removes 1, suppresses effect.
    #[test]
    fn unless_remove_self_counter_cost_removes_counter_and_suppresses_effect() {
        use crate::types::ability::CounterCostSelection;
        use crate::types::counter::{CounterMatch, CounterType};

        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;

        let source = create_object(
            &mut state,
            CardId(50),
            PlayerId(0),
            "Junk Golem".to_string(),
            Zone::Battlefield,
        );
        // Put 2 +1/+1 counters on the source.
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 2);

        let pending = ResolvedAbility::new(gain_life(4), vec![], source, PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost: AbilityCost::RemoveCounter {
                count: 1,
                counter_type: CounterMatch::OfType(CounterType::Plus1Plus1),
                target: None,
                selection: CounterCostSelection::default(),
            },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };

        let mut events = Vec::new();
        let wf = state.waiting_for.clone();
        handle_unless_payment(&mut state, wf, true, &mut events)
            .expect("remove-counter unless-cost should resolve");

        let remaining = state
            .objects
            .get(&source)
            .and_then(|o| o.counters(Reader::Outside).get(&CounterType::Plus1Plus1))
            .copied()
            .unwrap_or(0);
        assert_eq!(remaining, 1, "1 +1/+1 counter removed, 1 remains");
        // Effect suppressed — P0's life unchanged.
        assert_eq!(
            state.players[0].life, 20,
            "gain-life effect suppressed by payment"
        );
    }

    /// Installs a synthetic MANDATORY `Prevent`-on-`AddCounter` replacement on a
    /// fresh permanent controlled by `controller`, scoped by `scope`.
    ///
    /// CR 614.17c: a MANDATORY prohibition is short-circuited by
    /// `replacement::pipeline_loop` ahead of any CR 616.1 ordering prompt. No
    /// printed card produces an OPTIONAL `AddCounter` replacement, so a
    /// synthetic definition is the only route to this state.
    ///
    /// `scope` and `controller` are the two typed axes, so `You`-scoped and
    /// `AnyPlayer`-scoped fixtures share one definition site.
    fn install_mandatory_counter_prevention(
        state: &mut GameState,
        scope: crate::types::ability::ReplacementPlayerScope,
        controller: PlayerId,
    ) {
        let source = create_object(
            state,
            CardId(9201),
            controller,
            "Mandatory Poison Warden".to_string(),
            Zone::Battlefield,
        );
        let mut def = crate::types::ability::ReplacementDefinition::new(
            crate::types::replacements::ReplacementEvent::AddCounter,
        );
        def.mode = crate::types::ability::ReplacementMode::Mandatory;
        def.quantity_modification = Some(crate::types::ability::QuantityModification::Prevent);
        def.valid_player = Some(scope);
        let reps = vec![def];
        let obj = state.objects.get_mut(&source).unwrap();
        obj.replacement_definitions = reps.clone().into();
        obj.base_replacement_definitions = Arc::new(reps);
    }

    /// CR 614.17b + CR 614.17a + CR 118.12a: the poll re-emit re-asks
    /// eligibility on the live board, so a payer who cannot CHOOSE to pay is
    /// skipped rather than prompted.
    ///
    /// The prohibition is scoped `You` on a P1-controlled permanent, so only P1
    /// is prohibited and the prompted head P0 is not — which keeps this
    /// hand-built prompt consistent with what the interceptor would construct.
    ///
    /// Revert probe: without the re-emit filter, P1 is prompted and the pending
    /// `GainLife(4)` never resolves, so P0's life stays at 20.
    #[test]
    fn unless_pay_poll_skips_a_payer_who_cannot_choose_to_pay() {
        use crate::game::effects::player_counter::preview_player_counter_addition;
        use crate::types::ability::ReplacementPlayerScope;
        use crate::types::player::PlayerCounterKind;

        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        state.players[1].life = 20;
        install_mandatory_counter_prevention(&mut state, ReplacementPlayerScope::You, PlayerId(1));

        // Reach guards: the prohibition really was installed AND is correctly
        // scoped. Without them, the skip this row asserts is satisfiable by a
        // fixture that installed nothing at all.
        assert!(
            preview_player_counter_addition(
                &state,
                PlayerId(1),
                PlayerId(1),
                PlayerCounterKind::Poison,
                5,
                // The unless-payment under test is a cost — fail closed.
                crate::types::proposed_event::CounterCause::Other,
            )
            .is_prohibited(),
            "the `You`-scoped prohibition must bite its own controller"
        );
        assert!(
            !preview_player_counter_addition(
                &state,
                PlayerId(0),
                PlayerId(0),
                PlayerCounterKind::Poison,
                5,
                // The unless-payment under test is a cost — fail closed.
                crate::types::proposed_event::CounterCause::Other,
            )
            .is_prohibited(),
            "the `You`-scoped prohibition must not bite P0"
        );

        let pending = ResolvedAbility::new(gain_life(4), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost: AbilityCost::GetPlayerCounters {
                counter_kind: PlayerCounterKind::Poison,
                count: 5,
            },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: vec![PlayerId(1)],
            affected_object: None,
            repeat: None,
        };

        let mut events = Vec::new();
        let wf = state.waiting_for.clone();
        handle_unless_payment(&mut state, wf, false, &mut events).expect("poll advance");

        assert!(
            !matches!(&state.waiting_for, WaitingFor::UnlessPayment { player, .. } if *player == PlayerId(1)),
            "a payer who cannot choose to pay must not be prompted, got {:?}",
            state.waiting_for
        );
        assert_eq!(
            state.players[0].life, 24,
            "the pending effect must resolve exactly once when nobody else qualifies"
        );
    }

    /// The control leg of `unless_pay_poll_skips_a_payer_who_cannot_choose_to_pay`:
    /// the identical poll on the identical board with a `PayLife` cost, which no
    /// counter prohibition can reach. P1 IS re-emitted and the effect does not
    /// resolve mid-poll.
    ///
    /// Written as its own `#[test]` so a failure names which leg broke.
    #[test]
    fn unless_pay_poll_control_cost_still_re_emits_for_the_next_payer() {
        use crate::types::ability::ReplacementPlayerScope;

        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        state.players[1].life = 20;
        install_mandatory_counter_prevention(&mut state, ReplacementPlayerScope::You, PlayerId(1));

        let pending = ResolvedAbility::new(gain_life(4), vec![], ObjectId(100), PlayerId(0));
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost: AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 1 },
            },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: vec![PlayerId(1)],
            affected_object: None,
            repeat: None,
        };

        let mut events = Vec::new();
        let wf = state.waiting_for.clone();
        handle_unless_payment(&mut state, wf, false, &mut events).expect("poll advance");

        assert!(
            matches!(&state.waiting_for, WaitingFor::UnlessPayment { player, .. } if *player == PlayerId(1)),
            "a cost no prohibition can reach must still re-emit for P1, got {:?}",
            state.waiting_for
        );
        assert_eq!(
            state.players[0].life, 20,
            "the effect must not resolve mid-poll"
        );
    }

    /// CR 614.17b: a prohibited BRANCH of a disjunctive unless-cost is refused
    /// AT THE PICK, before it is accumulated into `chosen`.
    ///
    /// CR 702.24a: the `Composite{[OneOf; N]}` shape `expand_per_counter`
    /// produces at two age counters surfaces the NEXT prompt and returns `Ok`,
    /// so a refusal deferred to the collapse would accept the prohibited pick,
    /// record it, and leave the player unable to take the legal branch of a
    /// prompt they had already answered — "either the entire set of costs is
    /// paid, or none of them is paid."
    ///
    /// Revert probe: without the gate, `pick(0)` returns `Ok` and `chosen`
    /// contains the prohibited `GetPlayerCounters` branch.
    #[test]
    fn unless_pay_choose_cost_refuses_a_prohibited_branch_at_the_pick() {
        use crate::game::effects::player_counter::preview_player_counter_addition;
        use crate::types::ability::ReplacementPlayerScope;
        use crate::types::actions::{GameAction, UnlessCostBranch};
        use crate::types::player::PlayerCounterKind;

        let pick = |index: usize| GameAction::ChooseUnlessCostBranch {
            choice: UnlessCostBranch::Pay { index },
        };
        let poison = AbilityCost::GetPlayerCounters {
            counter_kind: PlayerCounterKind::Poison,
            count: 5,
        };
        let life = AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: 1 },
        };

        let build = || {
            let mut state = GameState::new_two_player(42);
            state.players[0].life = 20;
            state.players[1].life = 20;
            // MANDATORY `Prevent`-on-`AddCounter`, scope `AnyPlayer`, on a
            // P0-controlled permanent — so P0, the prompted player, IS
            // prohibited.
            install_mandatory_counter_prevention(
                &mut state,
                ReplacementPlayerScope::AnyPlayer,
                PlayerId(0),
            );
            // Reach guard, asserted BEFORE the prompt so a broken install
            // cannot pass silently.
            assert!(
                preview_player_counter_addition(
                    &state,
                    PlayerId(0),
                    PlayerId(0),
                    PlayerCounterKind::Poison,
                    5,
                    // The unless-payment under test is a cost — fail closed.
                    crate::types::proposed_event::CounterCause::Other,
                )
                .is_prohibited(),
                "the prohibition must bite the prompted player"
            );
            state.waiting_for = WaitingFor::UnlessPaymentChooseCost {
                player: PlayerId(0),
                costs: vec![poison.clone(), life.clone()],
                pending_effect: Box::new(
                    ResolvedAbility::new(gain_life(4), vec![], ObjectId(100), PlayerId(0)).into(),
                ),
                trigger_event: None,
                effect_description: None,
                remaining_choices: vec![vec![poison.clone(), life.clone()]],
                chosen: vec![],
                affected_object: None,
            };
            state
        };

        // (i) index 0 is the impossible branch.
        let mut state = build();
        assert!(
            crate::game::engine::apply_as_current(&mut state, pick(0)).is_err(),
            "picking the prohibited branch must be refused"
        );
        // (iii) the refusal happens BEFORE `chosen.push`.
        assert!(
            matches!(
                &state.waiting_for,
                WaitingFor::UnlessPaymentChooseCost { chosen, .. } if chosen.is_empty()
            ),
            "the refused pick must not be accumulated, got {:?}",
            state.waiting_for
        );
        // (iv) the legality surface agrees, with two in-vector controls.
        let legal = crate::ai_support::legal_actions(&state);
        assert!(
            !legal.contains(&pick(0)),
            "the prohibited index must not be offered, got {legal:?}"
        );
        assert!(
            legal.contains(&pick(1)),
            "the payable index must still be offered, got {legal:?}"
        );
        assert!(
            legal.contains(&GameAction::ChooseUnlessCostBranch {
                choice: UnlessCostBranch::Decline
            }),
            "declining must still be offered, got {legal:?}"
        );

        // (ii) CONTROL: the same call at index 1, same board, same prompt.
        let mut control = build();
        crate::game::engine::apply_as_current(&mut control, pick(1))
            .expect("the payable branch must still be accepted");
        assert!(
            matches!(
                &control.waiting_for,
                WaitingFor::UnlessPaymentChooseCost { chosen, .. }
                    if chosen.as_slice() == [life.clone()]
            ),
            "the accepted pick must be accumulated, got {:?}",
            control.waiting_for
        );

        // (v) The stranding, positive form: after the refusal the payable route
        // is still reachable and the prompt advances to the second round.
        crate::game::engine::apply_as_current(&mut state, pick(1))
            .expect("the payable branch is still reachable after the refusal");
        assert!(
            matches!(
                &state.waiting_for,
                WaitingFor::UnlessPaymentChooseCost { chosen, remaining_choices, .. }
                    if chosen.as_slice() == [life.clone()] && remaining_choices.is_empty()
            ),
            "the prompt must advance to the second round with the payable pick recorded, got {:?}",
            state.waiting_for
        );
    }

    /// Ulamog, the Defiler (verbatim MTGJSON Oracle) — the 2-remaining Ward
    /// shape every test below drives: "Ward—Sacrifice two permanents."
    const ULAMOG_WARD_ORACLE: &str = "When you cast this spell, target opponent exiles the top half of their library, rounded up.\nWard\u{2014}Sacrifice two permanents.\nUlamog enters with a number of +1/+1 counters on it equal to the greatest mana value among cards in exile.\nUlamog has annihilator X, where X is the number of +1/+1 counters on it.";
    /// Hithlain Rope (verbatim MTGJSON Oracle) — the object-level bar source:
    /// "This artifact can't be sacrificed."
    const HITHLAIN_ROPE_ORACLE: &str = "This artifact can't be sacrificed.\n{1}, {T}: Search your library for a basic land card, put it onto the battlefield tapped, then shuffle. The player to your right gains control of this artifact.\n{2}, {T}: Draw a card. The player to your right gains control of this artifact.";

    /// Reach-guard: Ulamog's verbatim Oracle parses to the Ward Sacrifice-2
    /// shape the fixtures below stand in for.
    fn assert_ulamog_parses_to_ward_sacrifice_two() {
        use crate::parser::oracle::parse_oracle_text;
        use crate::types::keywords::WardCost;
        let doc = parse_oracle_text(
            ULAMOG_WARD_ORACLE,
            "Ulamog, the Defiler",
            &["Ward".to_string()],
            &["Creature".to_string()],
            &["Eldrazi".to_string()],
        );
        assert!(
            doc.extracted_keywords.iter().any(|keyword| matches!(
                keyword,
                Keyword::Ward(WardCost::Sacrifice { count: 2, .. })
            )),
            "reach: Ulamog's verbatim Oracle must parse to Ward Sacrifice-2, got {:?}",
            doc.extracted_keywords
        );
    }

    fn ward_rock(state: &mut GameState, name: &str, card: u64) -> ObjectId {
        let id = create_object(
            state,
            CardId(card),
            PlayerId(0),
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.controller = PlayerId(0);
        obj.card_types.core_types.push(CoreType::Creature);
        id
    }

    fn ward_two_pending(source: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(gain_life(4), vec![], source, PlayerId(0))
    }

    fn ward_two_prompt(state: &mut GameState, permanents: Vec<ObjectId>, pending: ResolvedAbility) {
        state.waiting_for = WaitingFor::WardSacrificeChoice {
            player: PlayerId(0),
            permanents,
            pending_effect: Box::new(pending.into()),
            remaining: 2,
            min_total_power: None,
            trigger_event: None,
        };
    }

    /// The bar the production static parser derives from Hithlain Rope's
    /// verbatim printed line, granted on `victim`.
    fn grant_rope_bar(state: &mut GameState, victim: ObjectId) {
        use crate::parser::oracle::parse_oracle_text;
        let doc = parse_oracle_text(HITHLAIN_ROPE_ORACLE, "Hithlain Rope", &[], &[], &[]);
        assert!(
            doc.statics.iter().any(|def| {
                def.mode == crate::types::statics::StaticMode::Other("CantBeSacrificed".to_string())
            }),
            "reach: Hithlain Rope's verbatim Oracle must parse to a CantBeSacrificed static"
        );
        let obj = state.objects.get_mut(&victim).unwrap();
        for def in doc.statics {
            obj.static_definitions.push(def.clone());
            std::sync::Arc::make_mut(&mut obj.base_static_definitions).push(def);
        }
        assert!(
            crate::game::static_abilities::object_cant_be_sacrificed_by(state, PlayerId(0), victim),
            "reach: the granted bar must read through the live-bar authority"
        );
    }

    /// CR 118.3 + CR 601.2h: a pool that shrinks below the still-owed count
    /// settles the Ward unpaid — never an unsatisfiable prompt, never a
    /// restored strand.
    ///
    /// Ulamog's "Ward—Sacrifice two permanents" prompt offers [rock_a,
    /// rock_b]; rock_b leaves the battlefield before the payer submits
    /// rock_a. The Ward settles unpaid with rock_a still on the battlefield,
    /// no `WardSacrificeChoice` re-prompt is installed, and the payment
    /// continuation is retired. The fully-payable control completes both
    /// sacrifices.
    ///
    /// Revert-to-red: deleting the shortfall checks (and the pre-validation)
    /// installs `WardSacrificeChoice { remaining: 1, permanents: [] }` — an
    /// unsatisfiable prompt — and the no-reprompt assertion fails.
    /// Restoring `Err` instead of settling strands the payer: the public
    /// boundary would restore this same unpayable choice.
    #[test]
    fn ward_reprompt_declines_when_pool_shrinks_below_remaining() {
        assert_ulamog_parses_to_ward_sacrifice_two();

        // Shrunk leg: rock_b leaves before rock_a is submitted.
        let mut state = GameState::new_two_player(42);
        let rock_a = ward_rock(&mut state, "Rock A", 7_201);
        let rock_b = ward_rock(&mut state, "Rock B", 7_202);
        let pending = ward_two_pending(ObjectId(100));
        ward_two_prompt(&mut state, vec![rock_a, rock_b], pending);
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, rock_b, Zone::Graveyard, &mut events);
        let waiting_for = state.waiting_for.clone();
        let outcome =
            handle_ward_sacrifice_choice(&mut state, waiting_for, vec![rock_a], &mut events);
        assert!(
            outcome.is_ok(),
            "a pool shrunk below remaining-1 must settle (not error), got {outcome:?}"
        );
        assert_eq!(
            state.objects[&rock_a].zone,
            Zone::Battlefield,
            "nothing may be spent when the Ward cost is unpayable"
        );
        assert!(
            !matches!(&state.waiting_for, WaitingFor::WardSacrificeChoice { .. }),
            "no Ward re-prompt may be installed after an unpaid settlement, got {:?}",
            state.waiting_for
        );
        assert!(
            state.pending_cost_move_resume.is_none(),
            "the payment continuation must be retired, got {:?}",
            state.pending_cost_move_resume
        );

        // Control: the fully-payable Ward completes both sacrifices.
        let mut control = GameState::new_two_player(42);
        let rock_a = ward_rock(&mut control, "Rock A", 7_201);
        let rock_b = ward_rock(&mut control, "Rock B", 7_202);
        let pending = ward_two_pending(ObjectId(100));
        ward_two_prompt(&mut control, vec![rock_a, rock_b], pending);
        let mut events = Vec::new();
        let waiting_for = control.waiting_for.clone();
        let outcome =
            handle_ward_sacrifice_choice(&mut control, waiting_for, vec![rock_a], &mut events);
        match outcome {
            Ok(WaitingFor::WardSacrificeChoice {
                permanents,
                remaining: 1,
                ..
            }) => assert_eq!(
                permanents,
                vec![rock_b],
                "the re-prompt must offer only the remaining permanent"
            ),
            other => panic!("a payable first sacrifice must re-prompt, got {other:?}"),
        }
        let waiting_for = control.waiting_for.clone();
        handle_ward_sacrifice_choice(&mut control, waiting_for, vec![rock_b], &mut events)
            .expect("the second sacrifice must complete the Ward");
        assert_eq!(control.objects[&rock_a].zone, Zone::Graveyard);
        assert_eq!(control.objects[&rock_b].zone, Zone::Graveyard);
    }

    /// CR 118.3 + CR 601.2h + CR 702.21a (Ward atomicity): the full remaining
    /// set is pre-validated before ANY sacrifice is committed.
    ///
    /// Ulamog's "Ward—Sacrifice two permanents" prompt offers [rock_a,
    /// rock_b]; rock_b carries Hithlain Rope's "can't be sacrificed" bar.
    /// Submitting rock_a settles the Ward unpaid with BOTH permanents still
    /// on the battlefield — the first sacrifice is never committed, and no
    /// unsatisfiable re-prompt strands the payer. The fully-payable mixed
    /// control (no bar) pays in full.
    ///
    /// Revert-to-red: deleting the pre-validation spends rock_a, installs
    /// the re-prompt, and the battlefield assertion fails.
    #[test]
    fn ward_sequential_sacrifice_prevalidates_full_remaining_set_before_spending() {
        assert_ulamog_parses_to_ward_sacrifice_two();

        // Barred leg: rock_b carries the bar (granted post-offer, pre-submit).
        let mut state = GameState::new_two_player(42);
        let rock_a = ward_rock(&mut state, "Rock A", 7_201);
        let rock_b = ward_rock(&mut state, "Rock B", 7_202);
        grant_rope_bar(&mut state, rock_b);
        let pending = ward_two_pending(ObjectId(100));
        ward_two_prompt(&mut state, vec![rock_a, rock_b], pending);
        let mut events = Vec::new();
        let waiting_for = state.waiting_for.clone();
        let outcome =
            handle_ward_sacrifice_choice(&mut state, waiting_for, vec![rock_a], &mut events);
        assert!(
            outcome.is_ok(),
            "a Ward whose second permanent is barred must settle (not error), got {outcome:?}"
        );
        assert_eq!(
            state.objects[&rock_a].zone,
            Zone::Battlefield,
            "the first permanent must still be on the battlefield"
        );
        assert_eq!(
            state.objects[&rock_b].zone,
            Zone::Battlefield,
            "the barred permanent must still be on the battlefield"
        );
        assert!(
            !matches!(&state.waiting_for, WaitingFor::WardSacrificeChoice { .. }),
            "no Ward re-prompt may be installed after an unpaid settlement, got {:?}",
            state.waiting_for
        );

        // Mixed control: both permanents payable, no bar — pays in full.
        let mut control = GameState::new_two_player(42);
        let rock_a = ward_rock(&mut control, "Rock A", 7_201);
        let rock_b = ward_rock(&mut control, "Rock B", 7_202);
        let pending = ward_two_pending(ObjectId(100));
        ward_two_prompt(&mut control, vec![rock_a, rock_b], pending);
        let mut events = Vec::new();
        let waiting_for = control.waiting_for.clone();
        handle_ward_sacrifice_choice(&mut control, waiting_for, vec![rock_a], &mut events)
            .expect("the first sacrifice of a fully-payable Ward must succeed");
        let waiting_for = control.waiting_for.clone();
        handle_ward_sacrifice_choice(&mut control, waiting_for, vec![rock_b], &mut events)
            .expect("the second sacrifice of a fully-payable Ward must succeed");
        assert_eq!(control.objects[&rock_a].zone, Zone::Graveyard);
        assert_eq!(control.objects[&rock_b].zone, Zone::Graveyard);
    }

    /// CR 118.3 + CR 601.2h: the replacement-pause resume takes the same
    /// decline path when its window shrinks the pool below the still-owed
    /// count — the Ward settles unpaid, no unsatisfiable re-prompt, and the
    /// consumed continuation is not re-installed.
    ///
    /// A Sequential resume owed one more sacrifice (`remaining: 2`, rock_a
    /// spent pre-pause) whose survivor rock_b leaves during the pause settles
    /// unpaid instead of installing `WardSacrificeChoice { remaining: 1,
    /// permanents: [] }`. The pre-pause spend stands (paper cannot
    /// un-sacrifice either).
    ///
    /// Revert-to-red: deleting the resume shortfall check installs the empty
    /// prompt and the no-reprompt assertion fails.
    #[test]
    fn ward_sequential_resume_declines_when_pause_window_shrinks_pool() {
        assert_ulamog_parses_to_ward_sacrifice_two();

        let mut state = GameState::new_two_player(42);
        let rock_a = ward_rock(&mut state, "Rock A", 7_201);
        let rock_b = ward_rock(&mut state, "Rock B", 7_202);
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, rock_a, Zone::Graveyard, &mut events);
        // The pause window leaves the survivor too.
        crate::game::zones::move_to_zone(&mut state, rock_b, Zone::Graveyard, &mut events);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.pending_cost_move_resume = Some(PendingCostMoveResume::WardSacrificePayment {
            player: PlayerId(0),
            pending_effect: Box::new(ward_two_pending(ObjectId(100)).into()),
            resume: WardSacrificePaymentResume::Sequential {
                permanents: vec![rock_a, rock_b],
                sacrificed: rock_a,
                remaining: 2,
            },
            trigger_event: None,
        });
        let outcome = resume_ward_sacrifice_payment(&mut state, &mut events);
        assert!(
            outcome.is_ok(),
            "a resume whose pool shrank below remaining-1 must settle (not error), got {outcome:?}"
        );
        assert!(
            !matches!(&state.waiting_for, WaitingFor::WardSacrificeChoice { .. }),
            "no unsatisfiable re-prompt may be installed, got {:?}",
            state.waiting_for
        );
        assert!(
            state.pending_cost_move_resume.is_none(),
            "the consumed continuation must not be re-installed, got {:?}",
            state.pending_cost_move_resume
        );
    }

    /// CR 118.3 + CR 701.21a: a MultiSacrifice resume whose fixed replay list
    /// lost a member during the pause (concession, removal) settles unpaid
    /// BEFORE replaying — replaying the departed member would error out of
    /// the consumed continuation. The fully-live control replays to
    /// completion.
    ///
    /// Revert-to-red: deleting the liveness pre-check replays rock_b off the
    /// battlefield, `sacrifice_permanent` errors, and the first assertion
    /// fails.
    #[test]
    fn ward_multi_resume_settles_unpaid_when_listed_permanent_left() {
        assert_ulamog_parses_to_ward_sacrifice_two();

        // Departed leg: rock_b leaves during the pause.
        let mut state = GameState::new_two_player(42);
        let rock_a = ward_rock(&mut state, "Rock A", 7_201);
        let rock_b = ward_rock(&mut state, "Rock B", 7_202);
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, rock_b, Zone::Graveyard, &mut events);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.pending_cost_move_resume = Some(PendingCostMoveResume::WardSacrificePayment {
            player: PlayerId(0),
            pending_effect: Box::new(ward_two_pending(ObjectId(100)).into()),
            resume: WardSacrificePaymentResume::MultiSacrifice {
                remaining: vec![rock_a, rock_b],
            },
            trigger_event: None,
        });
        let outcome = resume_ward_sacrifice_payment(&mut state, &mut events);
        assert!(
            outcome.is_ok(),
            "a replay list that lost a member must settle (not error), got {outcome:?}"
        );
        assert_eq!(
            state.objects[&rock_a].zone,
            Zone::Battlefield,
            "nothing may be spent when the replay list is unpayable"
        );
        assert!(
            state.pending_cost_move_resume.is_none(),
            "the consumed continuation must not be re-installed, got {:?}",
            state.pending_cost_move_resume
        );

        // Live control: both replay and the payment completes.
        let mut state = GameState::new_two_player(42);
        let rock_a = ward_rock(&mut state, "Rock A", 7_201);
        let rock_b = ward_rock(&mut state, "Rock B", 7_202);
        let mut events = Vec::new();
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.pending_cost_move_resume = Some(PendingCostMoveResume::WardSacrificePayment {
            player: PlayerId(0),
            pending_effect: Box::new(ward_two_pending(ObjectId(100)).into()),
            resume: WardSacrificePaymentResume::MultiSacrifice {
                remaining: vec![rock_a, rock_b],
            },
            trigger_event: None,
        });
        let outcome = resume_ward_sacrifice_payment(&mut state, &mut events);
        assert!(
            outcome.is_ok(),
            "a fully-live replay list must complete, got {outcome:?}"
        );
        assert_eq!(
            state.objects[&rock_a].zone,
            Zone::Graveyard,
            "the first replayed sacrifice must be spent"
        );
        assert_eq!(
            state.objects[&rock_b].zone,
            Zone::Graveyard,
            "the second replayed sacrifice must be spent"
        );
    }

    fn ward_one_prompt(state: &mut GameState, permanents: Vec<ObjectId>, pending: ResolvedAbility) {
        state.waiting_for = WaitingFor::WardSacrificeChoice {
            player: PlayerId(0),
            permanents,
            pending_effect: Box::new(pending.into()),
            remaining: 1,
            min_total_power: None,
            trigger_event: None,
        };
    }

    /// CR 118.3 + CR 701.21a: selecting the departed permanent settles unpaid
    /// when the live pool can no longer cover the remaining count — the
    /// sequel to the concession regression one round trip later (the
    /// `remaining: 1` re-prompt's only candidate leaves before the answer).
    ///
    /// Revert-to-red: without the liveness split the spend errors and the
    /// first assertion fails.
    #[test]
    fn ward_sequential_answer_settles_unpaid_when_selection_departed_and_pool_short() {
        assert_ulamog_parses_to_ward_sacrifice_two();

        let mut state = GameState::new_two_player(42);
        let rock_b = ward_rock(&mut state, "Rock B", 7_202);
        let pending = ward_two_pending(ObjectId(100));
        ward_one_prompt(&mut state, vec![rock_b], pending);
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, rock_b, Zone::Graveyard, &mut events);
        let waiting_for = state.waiting_for.clone();
        let outcome =
            handle_ward_sacrifice_choice(&mut state, waiting_for, vec![rock_b], &mut events);
        assert!(
            outcome.is_ok(),
            "a departed selection with no live alternative must settle (not error), got {outcome:?}"
        );
        assert!(
            !matches!(&state.waiting_for, WaitingFor::WardSacrificeChoice { .. }),
            "no Ward re-prompt may be installed after an unpaid settlement, got {:?}",
            state.waiting_for
        );
    }

    /// CR 118.3 + CR 701.21a: a departed selection with a live alternative
    /// stays a retryable rejection — failing the whole Ward on one stale
    /// click would punish the payer for the window, not the board.
    #[test]
    fn ward_sequential_answer_rejects_departed_selection_when_live_alternative_exists() {
        assert_ulamog_parses_to_ward_sacrifice_two();

        let mut state = GameState::new_two_player(42);
        let rock_a = ward_rock(&mut state, "Rock A", 7_201);
        let rock_b = ward_rock(&mut state, "Rock B", 7_202);
        let pending = ward_two_pending(ObjectId(100));
        ward_one_prompt(&mut state, vec![rock_a, rock_b], pending);
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, rock_b, Zone::Graveyard, &mut events);
        let waiting_for = state.waiting_for.clone();
        let outcome =
            handle_ward_sacrifice_choice(&mut state, waiting_for, vec![rock_b], &mut events);
        assert!(
            matches!(outcome, Err(EngineError::InvalidAction(_))),
            "a departed selection with a live alternative must stay retryable, got {outcome:?}"
        );
        let waiting_for = state.waiting_for.clone();
        let outcome =
            handle_ward_sacrifice_choice(&mut state, waiting_for, vec![rock_a], &mut events);
        assert!(
            outcome.is_ok(),
            "retrying with the live permanent must complete the Ward, got {outcome:?}"
        );
        assert_eq!(
            state.objects[&rock_a].zone,
            Zone::Graveyard,
            "the live retry selection must be spent"
        );
    }

    fn ward_rock_powered(state: &mut GameState, name: &str, card: u64, power: i32) -> ObjectId {
        let id = ward_rock(state, name, card);
        state.objects.get_mut(&id).unwrap().set_power(Some(power));
        id
    }

    fn ward_aggregate_prompt(
        state: &mut GameState,
        permanents: Vec<ObjectId>,
        pending: ResolvedAbility,
        threshold: i32,
    ) {
        state.waiting_for = WaitingFor::WardSacrificeChoice {
            player: PlayerId(0),
            permanents,
            pending_effect: Box::new(pending.into()),
            remaining: 0,
            min_total_power: Some(threshold),
            trigger_event: None,
        };
    }

    /// CR 118.3 + CR 701.21a + CR 118.12a: an aggregate submission no live set
    /// can satisfy settles unpaid — both when the chosen set is dead and when
    /// the live pool shrank below the threshold.
    ///
    /// Revert-to-red: without the no-alternative settle, the dead selection
    /// errors and the first assertion fails; without the threshold settle,
    /// the under-threshold submission errors and the third assertion fails.
    #[test]
    fn ward_aggregate_answer_settles_unpaid_when_no_live_set_meets_threshold() {
        // Dead-selection leg: the only candidate left the battlefield.
        let mut state = GameState::new_two_player(42);
        let rock_b = ward_rock_powered(&mut state, "Rock B", 7_202, 2);
        let pending = ward_two_pending(ObjectId(100));
        ward_aggregate_prompt(&mut state, vec![rock_b], pending, 2);
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, rock_b, Zone::Graveyard, &mut events);
        let waiting_for = state.waiting_for.clone();
        let outcome =
            handle_ward_sacrifice_choice(&mut state, waiting_for, vec![rock_b], &mut events);
        assert!(
            outcome.is_ok(),
            "a dead selection with no live alternative must settle (not error), got {outcome:?}"
        );
        assert!(
            !matches!(&state.waiting_for, WaitingFor::WardSacrificeChoice { .. }),
            "no Ward re-prompt may be installed after an unpaid settlement, got {:?}",
            state.waiting_for
        );

        // Shrunk-pool leg: the live pool totals below the threshold.
        let mut state = GameState::new_two_player(42);
        let rock_a = ward_rock_powered(&mut state, "Rock A", 7_201, 2);
        let rock_b = ward_rock_powered(&mut state, "Rock B", 7_202, 2);
        let pending = ward_two_pending(ObjectId(100));
        ward_aggregate_prompt(&mut state, vec![rock_a, rock_b], pending, 4);
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, rock_b, Zone::Graveyard, &mut events);
        let waiting_for = state.waiting_for.clone();
        let outcome =
            handle_ward_sacrifice_choice(&mut state, waiting_for, vec![rock_a], &mut events);
        assert!(
            outcome.is_ok(),
            "an unsatisfiable threshold must settle (not error), got {outcome:?}"
        );
        assert_eq!(
            state.objects[&rock_a].zone,
            Zone::Battlefield,
            "nothing may be spent when no live set meets the threshold"
        );
    }

    /// CR 118.3 + CR 118.12a: a dead aggregate selection with a live set
    /// available stays retryable, and the retry completes the payment.
    #[test]
    fn ward_aggregate_answer_rejects_dead_selection_when_live_set_exists() {
        let mut state = GameState::new_two_player(42);
        let rock_a = ward_rock_powered(&mut state, "Rock A", 7_201, 2);
        let rock_b = ward_rock_powered(&mut state, "Rock B", 7_202, 2);
        let pending = ward_two_pending(ObjectId(100));
        ward_aggregate_prompt(&mut state, vec![rock_a, rock_b], pending, 2);
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, rock_b, Zone::Graveyard, &mut events);
        let waiting_for = state.waiting_for.clone();
        let outcome =
            handle_ward_sacrifice_choice(&mut state, waiting_for, vec![rock_b], &mut events);
        assert!(
            matches!(outcome, Err(EngineError::InvalidAction(_))),
            "a dead selection with a live alternative must stay retryable, got {outcome:?}"
        );
        let waiting_for = state.waiting_for.clone();
        let outcome =
            handle_ward_sacrifice_choice(&mut state, waiting_for, vec![rock_a], &mut events);
        assert!(
            outcome.is_ok(),
            "retrying with the live set must complete the Ward, got {outcome:?}"
        );
        assert_eq!(
            state.objects[&rock_a].zone,
            Zone::Graveyard,
            "the live retry set must be spent"
        );
    }
}

#[cfg(test)]
mod dandan_read_sweep_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{QuantityExpr, ResolvedAbility, TargetFilter};
    use crate::types::format::FormatConfig;
    use crate::types::identifiers::CardId;

    const P1: PlayerId = PlayerId(1);

    fn pile_game(cards: u64) -> GameState {
        let mut state = GameState::new(FormatConfig::dandan(), 2, 7);
        for i in 0..cards {
            create_object(
                &mut state,
                CardId(100 + i),
                P1,
                format!("Pile {i}"),
                Zone::Library,
            );
        }
        state
    }

    /// CR 118.3 + CR 400.1: a cumulative-upkeep style "exile the top card of
    /// your library" cost is paid from the shared pile by the non-canonical seat.
    #[test]
    fn top_library_exile_cost_pays_from_the_shared_pile() {
        let mut state = pile_game(2);
        let source = create_object(
            &mut state,
            CardId(1),
            P1,
            "Cost Source".into(),
            Zone::Battlefield,
        );
        let top = state.library_of(P1)[0];

        let paid = pay_top_library_exile_cost(&mut state, P1, 1, source, &mut Vec::new())
            .expect("cost resolves");

        assert!(paid, "the pile pays the cost");
        assert_eq!(state.objects[&top].zone, Zone::Exile);
        assert_eq!(state.library_of(P1).len(), 1);
    }

    /// CR 701.17b + CR 118.12: an unless-mill payment counts and mills the pile.
    #[test]
    fn unless_mill_payment_mills_the_shared_pile() {
        let mut state = pile_game(3);
        let top_two: Vec<_> = state.library_of(P1).iter().take(2).copied().collect();
        let pending = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 5 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(999),
            P1,
        );
        state.waiting_for = WaitingFor::UnlessPayment {
            player: P1,
            cost: AbilityCost::Mill { count: 2 },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };

        let waiting = state.waiting_for.clone();
        handle_unless_payment(&mut state, waiting, true, &mut Vec::new())
            .expect("payment resolves");

        assert_eq!(
            state.graveyard_of(P1).iter().copied().collect::<Vec<_>>(),
            top_two
        );
        assert_eq!(state.library_of(P1).len(), 1);
        assert_eq!(
            state.players[1].life, 20,
            "the payment suppressed the effect"
        );
    }
}
