//! Ability cost payment authority (L2).
//!
//! This module is the single authority that executes payment of an ability's
//! cost (CLAUDE.md: "Single authority for ability costs"). It owns the only
//! `match` over `AbilityCost` that mutates player/object state to pay a cost,
//! plus the CR 616.1 replacement-pause bookkeeping. Both activation-time
//! (CR 601.2g/h) and resolution-time (CR 118.12) payment flow through it; the
//! caller selects the regime via [`PaymentScope`], which carries the genuine
//! scope differences (CR-confirmed in the unification plan §2): quantity
//! resolution context, mana payment context, and PayLife helper selection
//! (the activation helper additionally applies cast/activation life-payment
//! prohibition statics; plan R4 keeps such forks explicit in the arm).
//!
//! Originally extracted from `casting.rs` as a pure code-motion seam (Phase 1);
//! Phase 2 introduced [`PaymentScope`] and routed the resolution-time
//! `Effect::PayCost` arms (`effects/pay.rs`) through this authority, deleting
//! their duplicate Mana/ManaDynamic/PayLife/PayEnergy/Composite/Discard
//! implementations. Phase 5 added [`can_pay`] — the single affordability
//! authority that composes `AbilityCost::is_payable` (the CR 118.3
//! resource/choice-eligibility gate) with a scope-appropriate check: the
//! relocated A2 clone-and-simulate for activation, the relocated A3 resource
//! match for resolution (`supported_at_resolution` is the shared membership
//! authority for which shapes have a resolution payment arm). The activation
//! flow, the `WaitingFor::PayCost` emission/resume handlers, the cost finder
//! helpers, and the mana planner all remain in `casting.rs`;
//! `casting::can_pay_ability_cost_now` now delegates to [`can_pay`].
//!
//! L1-primitives-only rule (TARGET invariant): code here pays costs through
//! L1 resource primitives (`life_costs`, `effects::counters`, `sacrifice`,
//! `effects::discard`, `zones`, `effects::attach`, and the mana payment path
//! in `casting.rs`) and must never re-implement resource math beyond a direct
//! L1 call. This rule binds the L3 resume handlers too: the
//! `WaitingFor::PayCost` / `WardDiscardChoice` / `WardSacrificeChoice` resume
//! handlers (in `engine.rs`/`engine_payment_choices.rs`) match on
//! `PayCostKind`/`WaitingFor` variants and may call L1 primitives
//! (`sacrifice_permanent`, `discard_as_cost`, …) to execute a player's concrete
//! selection, but they must never match on `AbilityCost` or re-implement the
//! resource math that lives here (risk R8). Known exceptions carried over
//! verbatim, to be collapsed in Phase 5: the `PayEnergy` arm hand-rolls the
//! energy decrement (pending a `players::pay_energy` L1 helper) and the `Tap`
//! arm sets `tapped` directly.

use crate::game::object_reads::Reader;
use std::collections::HashSet;

use crate::game::cost_payability::AbilityCostPayability;
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::types::ability::{
    is_direct_resolution_optional_payment_branch, supported_at_resolution, AbilityCost, Effect,
    EffectKind, PlayerScope, QuantityExpr, QuantityRef, TapStateChange, TargetFilter,
    TurnUpCostSource, TypedFilter, EXILE_COST_ANY_NUMBER, REMOVE_COUNTER_COST_ALL,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{
    CostResume, GameState, ManaAbilityResume, PausedCounterCostRemoval, PayCostKind,
    PendingCostMoveCompletion, PendingCostMoveResume, PendingCounterRemoval, PersistedRestoreError,
    ReplacementSubtreeBoundary, ResolutionPaymentOrigin, StackEntry, StackEntryKind, WaitingFor,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::player::PlayerId;
use crate::types::proposed_event::CounterCause;
use crate::types::zones::Zone;

use super::casting::{
    ability_mana_payment_excluded_sources, can_pay_effect_mana_cost_after_auto_tap,
    find_eligible_discard_targets, mana_ability_cost_payment_is_paused,
    pay_ability_mana_cost_excluding, pay_effect_mana_cost_with_resume, PausedManaPayment,
};
use super::engine::EngineError;
use super::filter::FilterContext;
use super::life_costs::can_pay_life_cost;
use super::quantity::{resolve_quantity, resolve_quantity_with_targets};
use super::replacement::ReplacementResult;
use super::speed::{effective_speed, set_speed};
use super::un_actions::cost_requires_unavailable_speech;
use super::zone_pipeline::{self, ZoneMoveRequest, ZoneMoveResult};
use crate::types::ability::ResolvedAbility;

/// Helper to find eligible cards for exile cost payment at resolution.
/// Returns cards in the specified zone matching the filter, excluding the source.
pub(super) fn find_eligible_exile_targets(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    granting_object: Option<ObjectIncarnationRef>,
    zone: Zone,
    filter: Option<&TargetFilter>,
) -> Vec<ObjectId> {
    let ctx = FilterContext::from_source(state, source_id).with_granting_object(granting_object);
    let player_state = state.players.get(player.0 as usize);

    match zone {
        Zone::Graveyard => {
            // CR 118.1 + CR 701.61a: a bare graveyard exile cost means
            // "from your graveyard", including the exile branch of forage.
            // An explicit unscoped typed filter can reach across graveyards
            // (e.g. The Mimeoplasm's "creature cards from graveyards").
            let is_unrestricted = matches!(
                filter,
                Some(TargetFilter::Typed(TypedFilter {
                    controller: None,
                    ..
                }))
            );

            if is_unrestricted {
                // Scan all players' graveyards
                state
                    .players
                    .iter()
                    .flat_map(|p| p.graveyard.iter().copied())
                    .filter(|&id| {
                        id != source_id
                            && filter.is_none_or(|f| {
                                super::filter::matches_target_filter(state, id, f, &ctx)
                            })
                    })
                    .collect()
            } else {
                // CR 404.1: read the payer's graveyard from zone storage.
                player_state
                    .map(|p| {
                        state
                            .graveyard_of(p.id)
                            .iter()
                            .copied()
                            .filter(|&id| {
                                id != source_id
                                    && filter.is_none_or(|f| {
                                        super::filter::matches_target_filter(state, id, f, &ctx)
                                    })
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }
        }
        Zone::Hand => player_state
            .map(|p| {
                p.hand
                    .iter()
                    .copied()
                    .filter(|&id| {
                        id != source_id
                            && filter.is_none_or(|f| {
                                super::filter::matches_target_filter(state, id, f, &ctx)
                            })
                    })
                    .collect()
            })
            .unwrap_or_default(),
        Zone::Battlefield => state
            .battlefield
            .iter()
            .copied()
            .filter(|&id| {
                state
                    .objects
                    .get(&id)
                    .map(|obj| obj.controller == player)
                    .unwrap_or(false)
                    && id != source_id
                    && filter
                        .is_none_or(|f| super::filter::matches_target_filter(state, id, f, &ctx))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// CR 118.12 + CR 701.61a: refuse a saved optional payment picker that
/// advertises cards outside the payer's graveyard. The picker carries IDs
/// but not the elected cost. The resolving root and its parked successor
/// identify the payment: of its two branches, only exile opens this picker.
pub(crate) fn refuse_legacy_graveyard_cost_choice(
    state: &GameState,
) -> Result<(), PersistedRestoreError> {
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        source_id,
        effect_kind: EffectKind::PayCost,
        zone: Zone::Graveyard,
        destination: Some(Zone::Exile),
        is_cost_payment: true,
        up_to: false,
        ..
    } = &state.waiting_for
    else {
        return Ok(());
    };
    if state.resolution_stack.len() != 1
        || state.pending_replacement.is_some()
        || state.payment_transaction.is_some()
        || state.payment_transaction_replay
    {
        return Ok(());
    }
    let Some(StackEntry {
        controller,
        kind:
            StackEntryKind::TriggeredAbility {
                source_id: trigger_source,
                ability: root,
                ..
            },
        ..
    }) = &state.resolving_stack_entry
    else {
        return Ok(());
    };
    let Effect::PayCost {
        cost: AbilityCost::OneOf { costs },
        scale: None,
        payer: TargetFilter::Controller,
    } = &root.effect
    else {
        return Ok(());
    };
    let [AbilityCost::Exile {
        count: exile_count,
        zone: Some(Zone::Graveyard),
        filter: None,
    }, AbilityCost::Sacrifice(_)] = costs.as_slice()
    else {
        return Ok(());
    };
    let Some((successor, pending)) = root
        .sub_ability
        .as_deref()
        .zip(state.active_ability_continuation())
    else {
        return Ok(());
    };
    let pending = &pending.chain;
    if !root.optional
        || root.optional_for.is_some()
        || root.repeat_for.is_some()
        || root.player_scope.is_some()
        || controller != player
        || root.controller != *controller
        || trigger_source != source_id
        || root.source_id != *trigger_source
        || *exile_count as usize != *count
        // The resolver takes the parked tail before running it. The direct
        // leaf here is still waiting for the root's payment to finish.
        || successor.sub_ability.is_some()
        || pending.sub_ability.is_some()
        || !pending.context.optional_effect_performed
        || pending.controller != root.controller
        || pending.source_id != root.source_id
        || pending.source_incarnation != root.source_incarnation
        || root.trigger_definition_ref.is_none()
        || pending.trigger_definition_ref != root.trigger_definition_ref
        || pending.effect != successor.effect
        || pending.condition != successor.condition
        || pending.sub_link != successor.sub_link
        || !state.players.iter().any(|seat| seat.id == *player)
    {
        return Ok(());
    }

    let graveyard = state.graveyard_of(*player);
    if cards.iter().any(|id| {
        !graveyard.contains(id)
            && state
                .objects
                .get(id)
                .is_some_and(|object| object.zone == Zone::Graveyard)
    }) {
        return Err(PersistedRestoreError::LegacyGraveyardCostChoiceNotRestorable);
    }
    Ok(())
}

fn find_eligible_tap_creatures_targets(
    state: &GameState,
    player: PlayerId,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
    direction: TapStateChange,
) -> Vec<ObjectId> {
    let ctx = FilterContext::from_ability(ability);
    state
        .battlefield
        .iter()
        .copied()
        .filter(|&id| {
            super::casting::tap_state_change_cost_eligible(
                state, id, player, filter, &ctx, direction,
            )
        })
        .collect()
}

/// CR 805.4 + CR 805.6: Team-wide eligibility for a COLLECTIVE aggregate
/// tap-creatures cost. Each teammate matches the cost filter under their own
/// controller binding (`FilterContext::from_ability_with_controller` — the
/// cost text's "you control" means each hero in turn), unioned in seat
/// order. Per-hero prompts slice the union by controller; the slices are
/// disjoint (one controller per creature) and static across the session
/// because no resolution interleaves between prompts.
fn find_eligible_team_tap_creatures_targets(
    state: &GameState,
    members: &[PlayerId],
    ability: &ResolvedAbility,
    filter: &TargetFilter,
) -> Vec<ObjectId> {
    let mut eligible = Vec::new();
    for &member in members {
        let ctx = FilterContext::from_ability_with_controller(ability, member);
        eligible.extend(state.battlefield.iter().copied().filter(|&id| {
            super::casting::tap_state_change_cost_eligible(
                state,
                id,
                member,
                filter,
                &ctx,
                TapStateChange::Tap,
            )
        }));
    }
    eligible
}

/// Slice a collective session's gate-time eligible set to one hero's
/// creatures. Static across the session (controllers don't change
/// mid-payment).
fn hero_tap_slice(state: &GameState, eligible: &[ObjectId], hero: PlayerId) -> Vec<ObjectId> {
    eligible
        .iter()
        .copied()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|obj| obj.controller == hero)
        })
        .collect()
}

/// CR 805.4 + CR 805.6 + CR 118.12: Open a collective tap-creatures payment.
/// Gates the TEAM-wide eligible set against the aggregate, then prompts the
/// first hero holding creatures. The caller guarantees a multi-seat team.
fn pay_collective_tap_creatures_cost(
    state: &mut GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
    aggregate: crate::types::ability::TapCreaturesAggregate,
    members: &[PlayerId],
) -> Result<PaymentOutcome, EngineError> {
    let eligible = find_eligible_team_tap_creatures_targets(state, members, ability, filter);
    // The gate sums positive-only power as its upper bound: if even the
    // clamped team total falls short, no subset can satisfy the threshold
    // (any signed subset total is <= its clamped twin). The final combined
    // check re-sums SIGNED power (CR 107.1b).
    let total_positive_power = super::casting_costs::tap_creatures_total_power(state, &eligible);
    if !aggregate.satisfied_by(total_positive_power) {
        return Ok(payment_failed(
            "eligible creatures do not satisfy tap-creatures aggregate cost",
        ));
    }
    // Creatureless heroes are skipped, never prompted: with no creatures
    // they have no contribution decision to make.
    let first = members.iter().position(|&hero| {
        eligible.iter().any(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|obj| obj.controller == hero)
        })
    });
    let Some(index) = first else {
        // Unreachable: the gate passed, so at least one eligible creature —
        // hence at least one contributing hero — exists. Fail closed rather
        // than prompting an empty seat.
        return Ok(payment_failed(
            "eligible creatures do not satisfy tap-creatures aggregate cost",
        ));
    };
    let hero = members[index];
    let choices = hero_tap_slice(state, &eligible, hero);
    state.set_waiting_for(WaitingFor::PayCost {
        player: hero,
        kind: PayCostKind::TapCreatures {
            mode: crate::types::ability::TapCreaturesSelectionMode::VariableX,
            direction: crate::types::ability::TapStateChange::Tap,
        },
        count: choices.len(),
        min_count: 0,
        choices,
        resume: CostResume::TeamTapPayment {
            aggregate,
            eligible,
            selected: Vec::new(),
            remaining: members[index + 1..].to_vec(),
            filter: Box::new(filter.clone()),
            ability: Box::new(ability.clone()),
        },
    });
    Ok(PaymentOutcome::Paused {
        remaining_cost: None,
    })
}

/// CR 805.6 + CR 118.12 + CR 107.1b: Complete one hero's contribution to a
/// collective tap-creatures payment. Validates the hero's selection
/// (membership + no duplicates, mirroring `pay_tap_creatures_selection`'s
/// shared checks — but NOT the aggregate threshold, which only the COMBINED
/// total must meet), accumulates it untapped, and either prompts the next
/// contributing hero or settles the session: the combined SIGNED power
/// decides; on success every selected creature taps simultaneously, on
/// failure nothing taps and the resolving chain takes its didn't-pay branch
/// (`cost_payment_failed_flag`, exactly like the gate path).
///
/// `VariableX` on the per-hero prompts is a selection-semantics vehicle only
/// (any subset, including empty = pass): this completion never stamps X.
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_team_tap_payment_selection(
    state: &mut GameState,
    hero: PlayerId,
    kind: &PayCostKind,
    choices: &[ObjectId],
    chosen: &[ObjectId],
    aggregate: crate::types::ability::TapCreaturesAggregate,
    eligible: &[ObjectId],
    selected: &[ObjectId],
    remaining: &[PlayerId],
    filter: &TargetFilter,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    // Fail closed on a prompt/session mismatch: session prompts are always
    // built as VariableX any-subset selections by
    // `pay_collective_tap_creatures_cost`.
    if !matches!(
        kind,
        PayCostKind::TapCreatures {
            mode: crate::types::ability::TapCreaturesSelectionMode::VariableX,
            direction: crate::types::ability::TapStateChange::Tap,
        }
    ) {
        return Err(EngineError::InvalidAction(
            "Collective tap-creatures payment expects a per-hero subset selection".to_string(),
        ));
    }
    // Mirror `pay_tap_creatures_selection`'s membership + dedup checks (CR
    // 118.3 + CR 601.2h: one creature pays once). Cross-hero duplicates are
    // impossible (disjoint controllers) but refused anyway.
    for (index, id) in chosen.iter().enumerate() {
        if !choices.contains(id) {
            return Err(EngineError::InvalidAction(
                "Selected creature not eligible for tapping".to_string(),
            ));
        }
        if chosen[..index].contains(id) || selected.contains(id) {
            return Err(EngineError::InvalidAction(
                "Cannot tap the same creature twice for a tap-creatures cost".to_string(),
            ));
        }
    }
    let mut selected: Vec<ObjectId> = selected.to_vec();
    selected.extend(chosen.iter().copied());
    // Advance past creatureless heroes (skipped, never prompted) to the next
    // contributor, if any.
    let still_remaining: Vec<PlayerId> = remaining.iter().copied().filter(|&p| p != hero).collect();
    if let Some(next_hero) = still_remaining.iter().copied().find(|&next_hero| {
        eligible.iter().any(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|obj| obj.controller == next_hero)
        })
    }) {
        let after: Vec<PlayerId> = still_remaining
            .into_iter()
            .skip_while(|&p| p != next_hero)
            .skip(1)
            .collect();
        let choices = hero_tap_slice(state, eligible, next_hero);
        state.set_waiting_for(WaitingFor::PayCost {
            player: next_hero,
            kind: PayCostKind::TapCreatures {
                mode: crate::types::ability::TapCreaturesSelectionMode::VariableX,
                direction: crate::types::ability::TapStateChange::Tap,
            },
            count: choices.len(),
            min_count: 0,
            choices,
            resume: CostResume::TeamTapPayment {
                aggregate,
                eligible: eligible.to_vec(),
                selected,
                remaining: after,
                filter: Box::new(filter.clone()),
                ability: Box::new(ability.clone()),
            },
        });
        return Ok(state.waiting_for.clone());
    }
    // No heroes left: settle the combined selections explicitly.
    settle_team_tap_payment(state, hero, &aggregate, &selected, events)?;
    Ok(state.waiting_for.clone())
}

/// CR 805.6 + CR 118.12 + CR 107.1b: Settle a collective tap-creatures
/// payment from its accumulated selections. The combined SIGNED power
/// (negative power counts, exactly like the single-payer validator)
/// decides: on success every selected creature taps simultaneously
/// (CR 701.26a + CR 508.1f, routed through the single authority — the same
/// tap loop as `pay_tap_creatures_selection`); on a shortfall nothing taps
/// (selections were never executed) and the chain takes its didn't-pay
/// branch (`cost_payment_failed_flag`). Shared by the normal final-answer
/// path and the post-departure reconciliation, which passes the next
/// living player for priority.
fn settle_team_tap_payment(
    state: &mut GameState,
    priority_player: PlayerId,
    aggregate: &crate::types::ability::TapCreaturesAggregate,
    selected: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    let combined = super::casting_costs::tap_creatures_signed_total_power(state, selected);
    if !aggregate.satisfied_by(combined) {
        state.cost_payment_failed_flag = true;
        if matches!(state.waiting_for, WaitingFor::PayCost { .. }) {
            state.set_waiting_for(WaitingFor::Priority {
                player: priority_player,
            });
        }
        super::effects::drain_pending_continuation(state, events);
        return Ok(());
    }
    for &id in selected {
        // Several players pay together, each with creatures they control.
        let payer = state
            .objects
            .get(&id)
            .map_or(priority_player, |obj| obj.controller);
        crate::game::restrictions::tap_permanent_for_cost(state, payer, id, events)?;
    }
    state.last_effect_count = Some(selected.len() as i32);
    if matches!(state.waiting_for, WaitingFor::PayCost { .. }) {
        state.set_waiting_for(WaitingFor::Priority {
            player: priority_player,
        });
    }
    super::effects::drain_pending_continuation(state, events);
    Ok(())
}

/// CR 800.4f + CR 805.6 + CR 118.12: Reconcile an in-progress collective
/// tap-creatures payment with the surviving heroes after a departure. Runs
/// from the elimination pass before the generic dead-actor repoint, which
/// would otherwise discard the session (`selected`, `remaining`, the
/// aggregate) and strand the resolving chain.
///
/// A departed hero's required cost "is not paid": departed heroes are
/// pruned from `remaining` and their creatures from `eligible`/`selected`.
/// Both lists revalidate by re-running the gate's eligibility authority
/// over the surviving PAYING-team members — not just liveness: a steal
/// ending under CR 800.4a can return a selected creature to a living
/// non-payer (the archenemy), and an animation ending the same way can leave
/// a selected permanent a noncreature; neither must count nor tap. The
/// current prompt holder keeps answering when alive; otherwise the
/// next surviving contributor is prompted, or — with nobody left to ask —
/// the surviving selections settle explicitly and the continuation drains.
/// No-op unless `waiting_for` is a collective-payment prompt.
pub(crate) fn reconcile_team_tap_payment_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    let WaitingFor::PayCost {
        player,
        kind:
            PayCostKind::TapCreatures {
                mode: crate::types::ability::TapCreaturesSelectionMode::VariableX,
                direction: crate::types::ability::TapStateChange::Tap,
            },
        resume:
            CostResume::TeamTapPayment {
                aggregate,
                eligible,
                selected,
                remaining,
                filter,
                ability,
            },
        ..
    } = state.waiting_for.clone()
    else {
        return Ok(());
    };
    // The paying team is the prompt holder's team: every session member
    // answers for the same side, and `team_id` is seat-based so it resolves
    // even when the holder is the departed player.
    let paying_team = super::topology::team_members(state, player);
    let survivors: Vec<PlayerId> = paying_team
        .iter()
        .copied()
        .filter(|hero| super::players::is_alive(state, *hero))
        .collect();
    // Re-run the gate's eligibility authority over the survivors and
    // intersect both lists with it: team membership, living controller,
    // battlefield presence, tapped state, and the cost filter's
    // creature-ness live in exactly one place, so the gate and the
    // reconciliation cannot drift apart again.
    let fresh = find_eligible_team_tap_creatures_targets(state, &survivors, &ability, &filter);
    let eligible: Vec<ObjectId> = eligible
        .into_iter()
        .filter(|id| fresh.contains(id))
        .collect();
    let selected: Vec<ObjectId> = selected
        .into_iter()
        .filter(|id| fresh.contains(id))
        .collect();
    let remaining: Vec<PlayerId> = remaining
        .into_iter()
        .filter(|hero| super::players::is_alive(state, *hero))
        .collect();
    // The current holder answers first when alive; otherwise the survivors
    // after them, in seat order — mirroring the session's advance rule
    // (creatureless heroes are skipped, never prompted).
    let mut order = Vec::with_capacity(remaining.len() + 1);
    if super::players::is_alive(state, player) {
        order.push(player);
    }
    order.extend(remaining);
    if let Some(next_hero) = order.iter().copied().find(|&hero| {
        eligible.iter().any(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|obj| obj.controller == hero)
        })
    }) {
        let after: Vec<PlayerId> = order
            .into_iter()
            .skip_while(|&hero| hero != next_hero)
            .skip(1)
            .collect();
        let choices = hero_tap_slice(state, &eligible, next_hero);
        state.set_waiting_for(WaitingFor::PayCost {
            player: next_hero,
            kind: PayCostKind::TapCreatures {
                mode: crate::types::ability::TapCreaturesSelectionMode::VariableX,
                direction: crate::types::ability::TapStateChange::Tap,
            },
            count: choices.len(),
            min_count: 0,
            choices,
            resume: CostResume::TeamTapPayment {
                aggregate,
                eligible,
                selected,
                remaining: after,
                filter,
                ability,
            },
        });
    } else {
        // Nobody left to ask: settle the surviving selections explicitly so
        // the chain completes instead of stranding.
        settle_team_tap_payment(
            state,
            super::players::next_player(state, player),
            &aggregate,
            &selected,
            events,
        )?;
    }
    Ok(())
}

/// Selects the payment regime for `pay_ability_cost_inner`. The two variants
/// capture the only CR-confirmed differences between activation-time and
/// resolution-time payment (unification plan §2):
///
/// - **Quantity resolution.** Activation resolves dynamic amounts with
///   `resolve_quantity(state, expr, player, source)`; resolution resolves them
///   against the payer-adjusted [`ResolvedAbility`] via
///   `resolve_quantity_with_targets` so event/target refs
///   (`Power { CostPaidObject }`, …) read the right object (CR 608.2k).
/// - **Mana payment context.** Activation uses the CR 601.2g mana-ability
///   window (`pay_ability_mana_cost`); resolution uses the effect-context
///   auto-tap path (`pay_effect_mana_cost`, CR 118.12).
///
/// Failure semantics are also scope-conditioned and handled by the caller:
/// activation maps [`PaymentOutcome::Failed`] to `EngineError::ActionNotAllowed`
/// (CR 601.2h "Unpayable costs can't be paid"); resolution maps it to
/// `cost_payment_failed_flag` (CR 118.12 "if [a player] can't").
pub(crate) enum PaymentScope<'a> {
    Activation {
        excluded_sources: &'a HashSet<ObjectId>,
        /// CR 106.6: Exact activated ability whose mana cost is being paid.
        /// This builds the live activation payment context, including any
        /// source-chosen-color rider and keyword tag.
        ability_index: Option<usize>,
        grant_payment: Option<&'a crate::types::ability::GrantedActivationPaymentSnapshot>,
    },
    /// `ability` is normally the PAYER-ADJUSTED `ResolvedAbility` clone
    /// (controller swapped to the resolved payer, per `effects/pay.rs`). All
    /// quantity-resolving arms read it via `resolve_quantity_with_targets`.
    ///
    /// Caveat: the unless-payment adapter (`engine_payment_choices.rs`,
    /// PayLife / PayEnergy arms) intentionally passes the `pending_effect` RAW —
    /// the controller is NOT swapped to the unless-payer — because unless-cost
    /// dynamic quantities can be controller-relative by card text, so a blanket
    /// swap is not obviously correct there. The payer is still threaded
    /// separately (`player`), so the right player's resources are deducted; only
    /// the `QuantityExpr` resolution reads the un-swapped controller. See the
    /// per-arm comments at those call sites.
    ///
    /// The CR 614.17b choice gate runs once at the entry
    /// (`pay_ability_cost_for_resolution_with_cost_move_root`) for a fresh
    /// payment; a latched resume skips it. `origin` is the regime the leg arms
    /// read through [`PaymentScope::prevented_event_refuses_payment`]: on a
    /// latched resume every leg completes a prevented event as paid
    /// (CR 118.11 + CR 118.12).
    Resolution {
        ability: &'a ResolvedAbility,
        cost_move_root: ResolutionCostMoveRoot,
        origin: ResolutionPaymentOrigin,
    },
    /// CR 702.37e + CR 116.2b + CR 118.1 + CR 118.3: Turn a face-down permanent face up
    /// by paying its morph / megamorph / disguise cost as a special action.
    TurnFaceUp {
        source: ObjectIncarnationRef,
        cost_source: TurnUpCostSource,
    },
}

impl PaymentScope<'_> {
    /// CR 614.17b + CR 118.11 + CR 118.12: whether a cost leg whose event a
    /// can't-effect forbids refuses the payment.
    ///
    /// Choosing to pay is refused (CR 614.17b) — at activation and when turning
    /// a permanent face up, where the leg's own arm is the only gate, and on a
    /// fresh resolution choice. A latched
    /// resume continues a choice already made (CR 118.12): the prevented event
    /// is an action modified by an effect, and the cost has still been paid
    /// (CR 118.11).
    ///
    /// The `Effect::Draw` arm deliberately does not consult this: its fresh
    /// refusal is the joint CR 121.2b measure across every leg, which only the
    /// entry gate can see.
    fn prevented_event_refuses_payment(&self) -> bool {
        match self {
            PaymentScope::Activation { .. }
            | PaymentScope::TurnFaceUp { .. }
            | PaymentScope::Resolution {
                origin: ResolutionPaymentOrigin::FreshChoice,
                ..
            } => true,
            PaymentScope::Resolution {
                origin: ResolutionPaymentOrigin::LatchedSuffix,
                ..
            } => false,
        }
    }

    /// CR 201.5a: the granter stamped on the ability whose cost is being paid.
    fn granting_object(
        &self,
        state: &GameState,
        source_id: ObjectId,
    ) -> Option<ObjectIncarnationRef> {
        match self {
            PaymentScope::Activation { ability_index, .. } => {
                super::casting::activated_ability_granting_object(state, source_id, *ability_index)
            }
            PaymentScope::Resolution { ability, .. } => ability.context.granting_object,
            PaymentScope::TurnFaceUp { .. } => None,
        }
    }
}

/// The owner of a resolution-time non-self cost move. Only an accepted
/// replacement MayCost has an outer replacement to re-enter after an inner
/// `Moved` replacement choice; ordinary `Effect::PayCost` remains on its
/// established choice-driven path.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResolutionCostMoveRoot {
    EffectPayCost,
    ReplacementMayCost,
}

/// A cost payment could not be completed. The reason string is the human-
/// readable failure carried over from the original `EngineError` messages;
/// the activation adapter re-wraps it as `EngineError::ActionNotAllowed`, the
/// resolution adapter discards it and sets `cost_payment_failed_flag`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentFailure {
    pub reason: String,
}

impl PaymentFailure {
    fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

/// Build a [`PaymentOutcome::Failed`] from a reason string.
fn payment_failed(reason: impl Into<String>) -> PaymentOutcome {
    PaymentOutcome::Failed {
        reason: PaymentFailure::new(reason),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaymentOutcome {
    /// The cost was paid in full.
    Paid,
    /// CR 614.6 + CR 616.1: replacement processing interrupted payment,
    /// either for replacement ordering or for an interactive substitute.
    Paused { remaining_cost: Option<AbilityCost> },
    /// CR 601.2h / CR 118.12: the cost was not (fully) paid. The caller maps
    /// this to the scope-appropriate failure channel (see [`PaymentScope`]).
    Failed { reason: PaymentFailure },
}

pub(crate) fn combine_remaining_costs(
    paused_remaining: Option<AbilityCost>,
    following_costs: &[AbilityCost],
) -> Option<AbilityCost> {
    let mut costs = Vec::new();
    if let Some(cost) = paused_remaining {
        costs.push(cost);
    }
    costs.extend(following_costs.iter().cloned());
    match costs.len() {
        0 => None,
        1 => costs.into_iter().next(),
        _ => Some(AbilityCost::Composite { costs }),
    }
}

/// CR 118.12 + CR 605.3b + CR 616.1: A paused mana-source cost must retain
/// the *whole* concrete suffix that remains unpaid.  In particular, a dynamic
/// mana leaf is resolved before it becomes the leading component of the
/// serialized `EffectPayCost` root.
fn resume_cost_with_concrete_mana(
    resume_cost: Option<&AbilityCost>,
    mana_cost: crate::types::mana::ManaCost,
) -> AbilityCost {
    let concrete = AbilityCost::Mana { cost: mana_cost };
    let Some(resume_cost) = resume_cost else {
        return concrete;
    };
    let mut flattened = Vec::new();
    flatten_cost_components(resume_cost, &mut flattened);
    let first = flattened
        .first_mut()
        .expect("a mana payment suffix is never empty");
    if !matches!(
        first,
        AbilityCost::Mana { .. } | AbilityCost::ManaDynamic { .. }
    ) {
        unreachable!("a mana payment root must begin with mana");
    }
    *first = concrete;
    combine_remaining_costs(None, &flattened).expect("a concrete mana suffix is never empty")
}

/// CR 118.12 + CR 605.3b + CR 616.1: A deferred Phyrexian-style life
/// replacement begins only after the leading mana component was spent. Remove
/// that committed prefix while retaining every later composite component.
pub(crate) fn remaining_cost_after_paid_mana_prefix(cost: &AbilityCost) -> Option<AbilityCost> {
    let mut flattened = Vec::new();
    flatten_cost_components(cost, &mut flattened);
    let first = flattened
        .first()
        .expect("a deferred mana-payment root is never empty");
    assert!(
        matches!(
            first,
            AbilityCost::Mana { .. } | AbilityCost::ManaDynamic { .. }
        ),
        "a deferred mana-payment root must begin with mana"
    );
    flattened.remove(0);
    combine_remaining_costs(None, &flattened)
}

/// Flatten nested Composite nodes only while constructing a serialized payment
/// suffix. The runtime payment order is unchanged; this makes every later leaf
/// explicit so an interrupted nested Composite cannot drop an outer sibling.
fn flatten_cost_components(cost: &AbilityCost, components: &mut Vec<AbilityCost>) {
    match cost {
        AbilityCost::Composite { costs } => {
            for cost in costs {
                flatten_cost_components(cost, components);
            }
        }
        cost => components.push(cost.clone()),
    }
}

/// CR 601.2h + CR 602.2b: A cost component that moves objects from a library to
/// a PUBLIC zone belongs to the second payment tier — "first, they pay all costs
/// that don't involve random elements or moving objects from the library to a
/// public zone, in any order. Then they pay all remaining costs in any order."
/// CR 602.2b binds 601.2b-i to activated abilities.
///
/// CR 400.2 fixes what "public" means: graveyard, battlefield, stack, exile,
/// ante and command are public; LIBRARY AND HAND ARE HIDDEN. So a hypothetical
/// library->hand cost is NOT deferred — only moves out of a library into a
/// public zone are.
///
/// Single authority, shared by the payment partition in `pay_ability_cost_inner`
/// and the interactive activation-cost scheduler
/// (`casting_costs::surface_next_unpaid_interactive_activation_cost`) so the
/// tier plan that schedules a prompt and the tier plan that pays cannot drift.
///
/// Classifies ONE component. Callers tier a composite by flattening it to leaves
/// (`flatten_cost_components`) and applying this to each: tiering a whole child
/// `Composite` on behalf of one nested library leg would wrongly defer that
/// child's first-tier siblings too. `OneOf` and `PerCounter` never reach this
/// classification — both are rejected earlier in `pay_ability_cost_inner`
/// ("OneOf cost is only valid as an unless-cost", "PerCounter cost must be
/// expanded against game state before reaching pay_ability_cost").
pub(crate) fn is_library_to_public_zone_cost(cost: &AbilityCost) -> bool {
    matches!(
        cost,
        AbilityCost::Exile {
            zone: Some(Zone::Library),
            ..
        } | AbilityCost::ExileWithAggregate {
            zone: Zone::Library,
            ..
        }
    )
}

/// CR 118.12 + CR 605.3b + CR 616.1: A nested composite carries the unpaid
/// suffix of each enclosing composite into a paused mana-payment root. The
/// root begins with `active_cost`; anything after that prefix belongs to an
/// enclosing composite and remains unpaid when a child component pauses.
fn enclosing_composite_suffix(
    active_cost: &AbilityCost,
    resume_cost: Option<&AbilityCost>,
) -> Vec<AbilityCost> {
    let Some(resume_cost) = resume_cost else {
        return Vec::new();
    };

    let mut active_components = Vec::new();
    flatten_cost_components(active_cost, &mut active_components);
    let mut resume_components = Vec::new();
    flatten_cost_components(resume_cost, &mut resume_components);
    resume_components
        .strip_prefix(active_components.as_slice())
        .expect("an enclosing resume cost begins with its active composite")
        .to_vec()
}

/// CR 118.12 + CR 605.3b + CR 616.1: Builds the concrete unpaid suffix for a
/// composite component, including every enclosing composite's later leaves.
fn composite_cost_suffix(
    leading: Option<&AbilityCost>,
    following: &[AbilityCost],
    enclosing_suffix: &[AbilityCost],
) -> Option<AbilityCost> {
    let mut components = Vec::new();
    if let Some(leading) = leading {
        flatten_cost_components(leading, &mut components);
    }
    for cost in following {
        flatten_cost_components(cost, &mut components);
    }
    components.extend(enclosing_suffix.iter().cloned());
    combine_remaining_costs(None, &components)
}

/// Resolve a cost's dynamic amount in the active scope (plan §2): activation
/// uses `resolve_quantity` (player + source); resolution uses
/// `resolve_quantity_with_targets` against the payer-adjusted ability so
/// event/target refs read the right object (CR 608.2k).
fn resolve_cost_quantity(
    state: &GameState,
    expr: &crate::types::ability::QuantityExpr,
    player: PlayerId,
    source_id: ObjectId,
    scope: &PaymentScope,
) -> i32 {
    match scope {
        PaymentScope::Activation { .. } | PaymentScope::TurnFaceUp { .. } => {
            resolve_quantity(state, expr, player, source_id)
        }
        PaymentScope::Resolution { ability, .. } => {
            resolve_quantity_with_targets(state, expr, ability)
        }
    }
}

/// CR 118.12 + CR 605.3b: A generic `Effect::PayCost` owns the exact
/// payer-adjusted resolved ability and concrete mana cost while an auto-tapped
/// mana source is paused by a replacement effect. Other resolution roots (in
/// particular `UnlessPayment`) retain their own typed outer context.
fn effect_pay_cost_mana_resume(
    state: &GameState,
    payer: PlayerId,
    scope: &PaymentScope,
    cost: AbilityCost,
) -> Option<ManaAbilityResume> {
    // CR 601.2h + CR 605.3b + CR 616.1: A manual mana-payment window is
    // likewise already an authoritative root.  Preserve it verbatim while a
    // source selected from that window pauses, so replacement resolution
    // returns the player to the same payment flow rather than to priority.
    if let WaitingFor::ManaPayment {
        player,
        convoke_mode,
    }
    | WaitingFor::ManaSourceSelection {
        player,
        convoke_mode,
        ..
    } = &state.waiting_for
    {
        return Some(ManaAbilityResume::ManaPayment {
            outer_player: Some(*player),
            convoke_mode: *convoke_mode,
        });
    }
    // CR 605.3a + CR 616.1: a mana ability's payment window is likewise the root.
    if let WaitingFor::ManaAbilityManaPayment {
        pending_mana_ability,
        ..
    } = &state.waiting_for
    {
        return Some(ManaAbilityResume::ManaAbilityManaPayment {
            pending_mana_ability: pending_mana_ability.clone(),
        });
    }
    // CR 118.12 + CR 605.3b + CR 616.1: `UnlessPayment` is already the
    // authoritative outer payment root.  A mana source paused while funding
    // it must return to that exact prompt, not manufacture an Effect::PayCost
    // retry that would bypass the player's submitted unless-payment flow.
    if let WaitingFor::UnlessPayment {
        player,
        cost,
        pending_effect,
        trigger_event,
        effect_description,
        remaining,
        affected_object,
        repeat,
    } = &state.waiting_for
    {
        return Some(ManaAbilityResume::UnlessPayment {
            outer_player: Some(*player),
            cost: Box::new(cost.clone()),
            pending_effect: pending_effect.clone(),
            trigger_event: trigger_event.clone(),
            effect_description: effect_description.clone(),
            remaining: remaining.clone(),
            affected_object: *affected_object,
            repeat: *repeat,
        });
    }
    let PaymentScope::Resolution {
        ability,
        cost_move_root: ResolutionCostMoveRoot::EffectPayCost,
        ..
    } = scope
    else {
        return None;
    };
    let WaitingFor::Priority { player: return_to } = &state.waiting_for else {
        return None;
    };
    Some(ManaAbilityResume::EffectPayCost {
        payer,
        return_to: *return_to,
        ability: Box::new((*ability).clone()),
        cost: Box::new(cost),
    })
}

/// CR 601.2h + CR 616.1: Pause cost payment for a competing replacement effect.
pub(crate) fn pause_cost_payment_for_replacement_choice(
    state: &mut GameState,
    choice_player: PlayerId,
) {
    state.set_waiting_for(super::replacement::replacement_choice_waiting_for(
        choice_player,
        state,
    ));
}

/// CR 601.2h + CR 602.2b + CR 616.1: Move a self-referential activation cost
/// through the zone-change pipeline. The caller builds the cost-caused
/// `ZoneMoveRequest` for the source (destination and, for a library cost, its
/// placement); the moved object and the parked destination are read from it.
/// The activation caller replaces the provisional continuation with its typed
/// root after this payment function returns.
fn move_self_activation_cost(
    state: &mut GameState,
    player: PlayerId,
    request: ZoneMoveRequest,
    events: &mut Vec<GameEvent>,
) -> Option<PaymentOutcome> {
    let source_id = request.object_id;
    let destination = request.to;
    match zone_pipeline::move_object(state, request, events) {
        ZoneMoveResult::Done => None,
        ZoneMoveResult::NeedsChoice(choice_player) => {
            state.pending_cost_move_resume = Some(PendingCostMoveResume::Cast {
                player,
                pending: None,
                chosen: vec![source_id],
                paused_at_index: 0,
                destination,
                library_position: None,
                completion: PendingCostMoveCompletion::FinishPending,
                // A self-move cost owes no published count (CR 118.11 applies to
                // the deterministic library-exile shape below).
                requested_cost_count: None,
                // A self-move is one object, so no group can form.
                deferred_cost_events: Vec::new(),
                departure_record_indices: Vec::new(),
                completed_action: None,
                departure_snapshots: Vec::new(),
            });
            // A mandatory replacement may have delivered this cost move and
            // surfaced its own post-effect prompt. Only a still-pending CR
            // 616.1 ordering choice is synthesized here; never clobber the
            // live delivery-tail prompt.
            if state.pending_replacement.is_some() {
                pause_cost_payment_for_replacement_choice(state, choice_player);
            }
            Some(PaymentOutcome::Paused {
                remaining_cost: None,
            })
        }
        ZoneMoveResult::NeedsAuraAttachmentChoice => {
            unreachable!("a cost move to Hand, Exile or Library cannot require Aura attachment")
        }
    }
}

/// CR 406.6: Record an "exiled with [source] this turn" relation only for a
/// cost object that actually arrived in exile after replacements applied.
pub(crate) fn record_delivered_cost_exile(
    state: &mut GameState,
    exiled_id: ObjectId,
    source_id: ObjectId,
) {
    if state
        .objects
        .get(&exiled_id)
        .is_some_and(|object| object.zone == Zone::Exile)
    {
        super::exile_links::push_exiled_with_source_this_turn(state, exiled_id, source_id);
    }
}

/// CR 800.4f: an outstanding MayCost belongs to its latched payer, including
/// when a different player owns the current inner replacement choice. An
/// abandoned cost component is unpaid, not replacement-prevented-and-paid.
pub(crate) fn settle_replacement_may_cost_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<Option<WaitingFor>, EngineError> {
    let Some(PendingCostMoveResume::ReplacementMayCost {
        current,
        remaining,
        outer_replacement: Some(outer),
        ..
    }) = state.pending_cost_move_resume.as_ref()
    else {
        return Ok(None);
    };
    let payer_left = outer
        .choice_player
        .is_some_and(|payer| !super::players::is_alive(state, payer));
    let component_left = std::iter::once(current).chain(remaining.iter()).any(|id| {
        state
            .objects
            .get(id)
            .is_none_or(|object| !super::players::is_alive(state, object.owner))
    });
    let interrupted_component = state
        .pending_replacement
        .as_ref()
        .filter(|pending| pending.proposed.affected_object_id() == Some(*current));
    let component_impossible = interrupted_component.is_some_and(|pending| {
        !super::replacement::replacement_event_survives(state, &pending.proposed)
            || match pending.delivery_boundary_event() {
                crate::types::proposed_event::ProposedEvent::ZoneChange { from, .. } => {
                    remaining.iter().any(|id| {
                        state
                            .objects
                            .get(id)
                            .is_none_or(|object| object.zone != *from)
                    })
                }
                _ => false,
            }
    });
    if !payer_left
        && !component_left
        && !component_impossible
        && super::replacement::replacement_event_survives(state, &outer.proposed)
    {
        return Ok(None);
    }
    let Some(PendingCostMoveResume::ReplacementMayCost {
        current,
        outer_replacement: Some(outer),
        ..
    }) = state.pending_cost_move_resume.take()
    else {
        unreachable!("the exact MayCost continuation was inspected above")
    };
    if state
        .pending_replacement
        .as_ref()
        .is_some_and(|pending| pending.proposed.affected_object_id() == Some(current))
    {
        state.pending_replacement = None;
    }
    super::engine_replacement::settle_unpaid_replacement_may_cost(state, *outer, events).map(Some)
}

/// CR 614.12a + CR 616.1: Continue a forced MayCost exile after the inner
/// replacement choice delivered or prevented its current object. The outer
/// optional replacement resumes only after the whole cost has finished.
pub(crate) fn resume_replacement_may_cost_move(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if let Some(waiting) = settle_replacement_may_cost_after_departure(state, events)? {
        return Ok(waiting);
    }
    let Some(PendingCostMoveResume::ReplacementMayCost {
        source_id,
        current,
        remaining,
        paid_count,
        outer_replacement,
    }) = state.pending_cost_move_resume.take()
    else {
        unreachable!("replacement MayCost resume requires its typed continuation")
    };

    record_delivered_cost_exile(state, current, source_id);

    crate::game::layers::flush_remote_ability_recipients_before_zone_exit(
        state,
        remaining.iter().copied(),
    );
    for (index, &object_id) in remaining.iter().enumerate() {
        match zone_pipeline::move_object_with_prepared_exit_layers(
            state,
            ZoneMoveRequest::cost(object_id, Zone::Exile, source_id),
            events,
        ) {
            ZoneMoveResult::Done => record_delivered_cost_exile(state, object_id, source_id),
            ZoneMoveResult::NeedsChoice(choice_player) => {
                state.pending_cost_move_resume = Some(PendingCostMoveResume::ReplacementMayCost {
                    source_id,
                    current: object_id,
                    remaining: remaining[index + 1..].to_vec(),
                    paid_count,
                    outer_replacement,
                });
                pause_cost_payment_for_replacement_choice(state, choice_player);
                return Ok(state.waiting_for.clone());
            }
            ZoneMoveResult::NeedsAuraAttachmentChoice => {
                unreachable!("a cost move to Exile cannot require Aura attachment")
            }
        }
    }

    let Some(outer_replacement) = outer_replacement else {
        return Err(EngineError::InvalidAction(
            "replacement MayCost cost-move resume is missing its outer replacement".to_string(),
        ));
    };
    state.last_effect_count = Some(paid_count);
    state.pending_replacement = Some(*outer_replacement);
    super::engine_replacement::handle_replacement_choice(state, 0, events)
}

/// CR 614.12a + CR 614.11a + CR 118.12: Resume an accepted entry MayCost once
/// the replacement choice on its paused leg's own event has settled — for a
/// draw leg, the whole draw instruction and its substitute's work included.
/// Restoring the accepted outer replacement re-enters its paid-resume branch,
/// which pays the latched remainder and finishes the entry.
pub(crate) fn resume_replacement_may_cost_after_inner_choice(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let Some(PendingCostMoveResume::ReplacementMayCostInnerChoice { outer_replacement }) =
        state.pending_cost_move_resume.take()
    else {
        unreachable!("the dispatcher matched this typed continuation")
    };
    state.pending_replacement = Some(*outer_replacement);
    super::engine_replacement::handle_replacement_choice(state, 0, events)
}

/// CR 602.2b + CR 601.2h: pay an activated ability's cost. `cost_removed_counters`
/// is the ledger owned by this activation in flight (its continuing
/// `ResolvedAbility.context.cost_removed_counter_amount` on the stack route, its
/// `ManaAbilityCostCursor::cost_removed_counters` on the mana route): every
/// counter leg this payment completes adds the number it actually removed.
pub fn pay_ability_cost_for_activation(
    state: &mut GameState,
    player: PlayerId,
    source_id: ObjectId,
    cost: &AbilityCost,
    ability_index: Option<usize>,
    cost_removed_counters: &mut Option<u32>,
    events: &mut Vec<GameEvent>,
) -> Result<PaymentOutcome, EngineError> {
    let grant_payment =
        super::casting::snapshot_indexed_grant_payment(state, source_id, ability_index);
    pay_ability_cost_for_activation_with_cost_move_replacement(
        state,
        player,
        source_id,
        cost,
        ability_index,
        cost_removed_counters,
        None,
        grant_payment.as_deref(),
        events,
    )
}

/// CR 606.4: activation payment entry that separately tracks loyalty counters
/// while preserving the existing all-counter aggregate ledger.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pay_ability_cost_for_activation_with_loyalty_tally(
    state: &mut GameState,
    player: PlayerId,
    source_id: ObjectId,
    cost: &AbilityCost,
    ability_index: Option<usize>,
    context: &mut crate::types::ability::SpellContext,
    events: &mut Vec<GameEvent>,
) -> Result<PaymentOutcome, EngineError> {
    pay_ability_cost_for_activation_with_cost_move_replacement(
        state,
        player,
        source_id,
        cost,
        ability_index,
        &mut context.cost_removed_counter_amount,
        Some(&mut context.loyalty_counters_removed),
        context.granted_activation_mana_spending.as_deref(),
        events,
    )
}

#[allow(clippy::too_many_arguments)]
fn pay_ability_cost_for_activation_with_cost_move_replacement(
    state: &mut GameState,
    player: PlayerId,
    source_id: ObjectId,
    cost: &AbilityCost,
    ability_index: Option<usize>,
    cost_removed_counters: &mut Option<u32>,
    loyalty_counters_removed: Option<&mut Option<u32>>,
    grant_payment: Option<&crate::types::ability::GrantedActivationPaymentSnapshot>,
    events: &mut Vec<GameEvent>,
) -> Result<PaymentOutcome, EngineError> {
    let excluded_sources = ability_mana_payment_excluded_sources(cost, source_id);
    let outcome = pay_ability_cost_inner(
        state,
        player,
        source_id,
        cost,
        events,
        &PaymentScope::Activation {
            excluded_sources: &excluded_sources,
            ability_index,
            grant_payment,
        },
        Some(cost_removed_counters),
        loyalty_counters_removed,
        None,
        false,
    )?;
    // CR 601.2h: "Unpayable costs can't be paid." Activation scope maps a
    // payment failure to an illegal action — the authority's `Failed` is the
    // activation flow's `Err(ActionNotAllowed)`, preserving the pre-Phase-2
    // contract so the `if let Paused` call sites are unaffected.
    match outcome {
        PaymentOutcome::Failed { reason } => Err(EngineError::ActionNotAllowed(reason.reason)),
        paid_or_paused => Ok(paid_or_paused),
    }
}

/// CR 118.12 + CR 614.17b: a fresh resolution payment — the payer's choice to
/// pay; the choice gate applies. Pays an ability's cost during the resolution
/// of an `Effect::PayCost`. `ability` is the payer-adjusted clone (see
/// [`PaymentScope::Resolution`]); `payer` is its resolved controller.
pub(crate) fn pay_ability_cost_for_resolution(
    state: &mut GameState,
    payer: PlayerId,
    cost: &AbilityCost,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<PaymentOutcome, EngineError> {
    // Un-card: fail payment if the payer has disabled Un-card spoken actions.
    if matches!(cost, AbilityCost::SayPhrase { .. })
        && !super::un_actions::player_can_say_phrases(state, payer)
    {
        return Ok(payment_failed(
            "Player has not opted in to Un-card spoken actions".to_string(),
        ));
    }
    pay_effect_pay_cost_root(
        state,
        payer,
        cost,
        ability,
        ResolutionPaymentOrigin::FreshChoice,
        events,
    )
}

/// CR 118.12: resume the unpaid legs of a payment whose choice is already
/// latched — a parked unless-payment suffix, a paused mana-source
/// `EffectPayCost` root, a prepended `PayCost` remainder, or a replayed staged
/// transaction root. Never applies the CR 614.17b choice gate; each draw is
/// still clamped as it happens (CR 118.11 + CR 614.17a), and a prevented
/// counter event completes as paid (CR 118.11 + CR 118.12).
pub(crate) fn resume_ability_cost_for_resolution(
    state: &mut GameState,
    payer: PlayerId,
    cost: &AbilityCost,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<PaymentOutcome, EngineError> {
    pay_effect_pay_cost_root(
        state,
        payer,
        cost,
        ability,
        ResolutionPaymentOrigin::LatchedSuffix,
        events,
    )
}

/// The `Effect::PayCost` root shared by the fresh and the latched entry: pays
/// through the authority, then stamps the completed life component.
fn pay_effect_pay_cost_root(
    state: &mut GameState,
    payer: PlayerId,
    cost: &AbilityCost,
    ability: &ResolvedAbility,
    origin: ResolutionPaymentOrigin,
    events: &mut Vec<GameEvent>,
) -> Result<PaymentOutcome, EngineError> {
    let outcome = pay_ability_cost_for_resolution_with_cost_move_root(
        state,
        payer,
        cost,
        ability,
        ResolutionCostMoveRoot::EffectPayCost,
        origin,
        events,
    )?;
    // CR 118.1 + CR 119.4b: `effects::pay` records a concrete life component
    // on its continuation-owned ability before this authority can pause. Stamp
    // it only after the entire cost finishes, including a mana-root resume.
    // `None` is deliberately distinct from `Some(0)`: mana-only costs retain
    // their preceding amount, while a completed zero-life cost reports zero.
    if outcome == PaymentOutcome::Paid {
        if let Some(amount) = ability.context.pay_cost_paid_life_amount {
            super::effects::set_last_effect_amount(state, Some(amount as i32));
        }
    }
    Ok(outcome)
}

/// Pays a replacement's MayCost. Its dedicated root owns the outer
/// replacement state required by [`PendingCostMoveResume::ReplacementMayCost`].
pub(crate) fn pay_ability_cost_for_replacement_may_cost(
    state: &mut GameState,
    payer: PlayerId,
    cost: &AbilityCost,
    ability: &ResolvedAbility,
    origin: ResolutionPaymentOrigin,
    events: &mut Vec<GameEvent>,
) -> Result<PaymentOutcome, EngineError> {
    pay_ability_cost_for_resolution_with_cost_move_root(
        state,
        payer,
        cost,
        ability,
        ResolutionCostMoveRoot::ReplacementMayCost,
        origin,
        events,
    )
}

/// CR 702.37e + CR 116.2b + CR 118.1 + CR 118.3: Pay an ability cost to turn a face-down
/// permanent face up as a special action. Supported costs: ReturnToHand, Discard,
/// PayLife, Reveal, and non-self Sacrifice.
pub(crate) fn pay_ability_cost_for_turn_face_up(
    state: &mut GameState,
    player: PlayerId,
    source: ObjectIncarnationRef,
    cost_source: TurnUpCostSource,
    cost: &AbilityCost,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let outcome = pay_ability_cost_inner(
        state,
        player,
        source.object_id,
        cost,
        events,
        &PaymentScope::TurnFaceUp {
            source,
            cost_source,
        },
        None,
        None,
        Some(cost),
        false,
    )?;
    match outcome {
        PaymentOutcome::Paid => {
            super::morph::finish_paid_turn_face_up(state, player, source, cost_source, None, events)
        }
        PaymentOutcome::Paused { .. } => {
            // CR 603.2 + CR 603.3b: Retain ordinary cost observers across the
            // interactive pause until priority can drain them.
            crate::game::triggers::park_observer_triggers_if_paused(state, events, 0);
            Ok(state.waiting_for.clone())
        }
        PaymentOutcome::Failed { reason } => Err(EngineError::ActionNotAllowed(reason.reason)),
    }
}

fn pay_ability_cost_for_resolution_with_cost_move_root(
    state: &mut GameState,
    payer: PlayerId,
    cost: &AbilityCost,
    ability: &ResolvedAbility,
    cost_move_root: ResolutionCostMoveRoot,
    origin: ResolutionPaymentOrigin,
    events: &mut Vec<GameEvent>,
) -> Result<PaymentOutcome, EngineError> {
    // CR 614.17b + CR 121.2b: "If an event can't happen, a player can't choose
    // to pay a cost that includes that event." Every fresh resolution payment,
    // singleton or `Composite`, meets this one choice gate before any leg is
    // paid. A latched payment already passed it (CR 118.12). The origin is
    // carried into the scope so a latched resume's legs complete prevented
    // events as paid (CR 118.11).
    match origin {
        ResolutionPaymentOrigin::FreshChoice => {
            if resolution_cost_includes_impossible_event(state, payer, cost, ability) {
                return Ok(payment_failed(
                    "CR 614.17b: the cost includes an event that can't happen",
                ));
            }
        }
        ResolutionPaymentOrigin::LatchedSuffix => {}
    }
    pay_ability_cost_inner(
        state,
        payer,
        ability.source_id,
        cost,
        events,
        &PaymentScope::Resolution {
            ability,
            cost_move_root,
            origin,
        },
        // CR 118.12: a resolution-time PayCost has no activation to own a count.
        None,
        None,
        Some(cost),
        false,
    )
}

/// How [`pay_counter_cost_removals`] left a counter-removal cost.
pub(crate) enum CounterCostRemovalProgress {
    /// Every removal of the cost is over.
    Complete,
    /// A removal waits on a replacement choice. The record holds it and the
    /// cost's later removals, none of which has been made.
    AwaitingReplacementChoice(PausedCounterCostRemoval),
}

/// CR 602.2b + CR 118.11: credit `removed` counters to an activation's own
/// removed-counter count. A credited zero still reads `Some(0)` (a counter cost
/// that removed none; CR 107.1c lets an "any number" cost choose zero), distinct
/// from `None` (no counter removal of this payment has completed).
pub(crate) fn credit_cost_removed_counters(ledger: &mut Option<u32>, removed: u32) {
    let total = ledger.get_or_insert(0);
    *total = total.saturating_add(removed);
}

/// CR 118.3 + CR 122.1 + CR 601.2h + CR 616.1: applies planned counter removals
/// in payment order through the replacement pipeline. A pending replacement
/// choice holds the remaining removals until its owner resumes payment.
/// The ordinary activation aggregate stays `None` until the first removal
/// settles. A completed zero-removal cost records `Some(0)`.
/// Fixed negative loyalty costs use this applier with aggregate credit disabled.
/// A tracked loyalty activation starts at `Some(0)` and credits the actual
/// loyalty counters removed by its own root proposal when that result is delivered.
pub(crate) fn pay_counter_cost_removals(
    state: &mut GameState,
    removals: Vec<PendingCounterRemoval>,
    mut cost_removed_counters: Option<&mut Option<u32>>,
    mut loyalty_counters_removed: Option<&mut Option<u32>>,
    events: &mut Vec<GameEvent>,
) -> CounterCostRemovalProgress {
    // CR 616.1 + CR 608.2c: everything a removal's replacement installs sits
    // above this position, so the parked root can tell when that subtree retires.
    let replacement_subtree = ReplacementSubtreeBoundary::at(&state.resolution_stack);
    let mut removals = removals.into_iter();
    while let Some(removal) = removals.next() {
        let in_flight = super::effects::counters::begin_in_flight_counter_removal(state, removal);
        let is_loyalty =
            in_flight.removal.counter_type == crate::types::counter::CounterType::Loyalty;
        let tracks_known_loyalty_tally = loyalty_counters_removed
            .as_deref()
            .is_some_and(Option::is_some);
        let outcome = if is_loyalty && tracks_known_loyalty_tally {
            super::effects::counters::remove_loyalty_cost_counter_with_replacement(
                state,
                in_flight.removal.object_id,
                in_flight.removal.count,
                events,
            )
        } else {
            super::effects::counters::remove_counter_with_replacement(
                state,
                in_flight.removal.object_id,
                in_flight.removal.counter_type.clone(),
                in_flight.removal.count,
                events,
            )
        };
        match outcome {
            super::effects::counters::CounterRemovalOutcome::Removed(removed) => {
                if let Some(ledger) = cost_removed_counters.as_deref_mut() {
                    credit_cost_removed_counters(ledger, removed);
                }
                if is_loyalty && tracks_known_loyalty_tally {
                    if let Some(ledger) = loyalty_counters_removed.as_deref_mut() {
                        credit_cost_removed_counters(ledger, removed);
                    }
                }
            }
            super::effects::counters::CounterRemovalOutcome::AwaitingReplacementChoice => {
                return CounterCostRemovalProgress::AwaitingReplacementChoice(
                    PausedCounterCostRemoval {
                        in_flight,
                        remaining: removals.collect(),
                        aggregate_credit: if cost_removed_counters.is_some() {
                            crate::types::game_state::CounterRemovalAggregateCredit::Credit
                        } else {
                            crate::types::game_state::CounterRemovalAggregateCredit::Skip
                        },
                        replacement_subtree,
                    },
                );
            }
        }
    }
    if let Some(ledger) = cost_removed_counters {
        ledger.get_or_insert(0);
    }
    CounterCostRemovalProgress::Complete
}

/// `cost_removed_counters` is the paying activation's ledger (CR 602.2b). `None`
/// is resolution scope (CR 118.12) and the `can_pay` dry run: no activation
/// reads the count.
///
/// `dry_run`: when true, the function validates payability without emitting
/// events or mutating observable state (e.g., Gotcha offers). Used by the
/// `can_pay` activation dry-run (CR 601.2h).
#[allow(clippy::too_many_arguments)]
fn pay_ability_cost_inner(
    state: &mut GameState,
    player: PlayerId,
    source_id: ObjectId,
    cost: &AbilityCost,
    events: &mut Vec<GameEvent>,
    scope: &PaymentScope,
    mut cost_removed_counters: Option<&mut Option<u32>>,
    mut loyalty_counters_removed: Option<&mut Option<u32>>,
    resume_cost: Option<&AbilityCost>,
    dry_run: bool,
) -> Result<PaymentOutcome, EngineError> {
    // CR 118.3 / CR 601.2h: at resolution there is no interactive interceptor or
    // activation-window mana detour, so any shape outside the resolution-payable
    // set has no real payment arm here. One structural guard (shared with
    // `can_pay_resolution` via `supported_at_resolution`) refuses them as
    // `Failed` up front — never a silent `Paid` no-op, never an unintended
    // execution — so a shape that slips past the pre-gate fails loudly into the
    // effect's `cost_payment_failed_flag` branch (CR 118.12).
    if matches!(scope, PaymentScope::Resolution { .. }) && !supported_at_resolution(cost) {
        return Ok(payment_failed(
            "unsupported resolution-time AbilityCost payment shape",
        ));
    }
    if matches!(scope, PaymentScope::TurnFaceUp { .. }) && !supported_for_turn_face_up(cost) {
        return Ok(payment_failed(
            "unsupported turn-face-up AbilityCost payment shape",
        ));
    }
    match cost {
        // Un-card (no CR entry): saying the phrase is the whole payment. A
        // cumulative-upkeep expansion of a spoken cost demands one saying per age
        // counter (CR 702.24a), so this authority announces one `PhraseSaid` per
        // `repetitions` in the cost it is handed. The interactive unless-payment
        // prompt hands it one saying at a time and re-asks for the rest, so no
        // caller can report a multi-saying payment from a single action; a
        // non-interactive payment of a cost that still carries `repetitions > 1`
        // announces them all here, as one payment.
        //
        // The pace (Toy Boat's "quickly") is a wall-clock property of the saying
        // itself. As with `types::contest`, the engine never reads a clock — a
        // host that can observe wall-clock time reports what the human did, so
        // the payment records exactly the sayings that were reported.
        AbilityCost::SayPhrase {
            phrase,
            repetitions,
            ..
        } => {
            if !super::un_actions::player_can_say_phrases(state, player) {
                return Ok(payment_failed(
                    "Player has not opted in to Un-card spoken actions".to_string(),
                ));
            }
            if !dry_run {
                for _ in 0..(*repetitions).max(1) {
                    events.push(GameEvent::PhraseSaid {
                        player,
                        phrase: phrase.clone(),
                    });
                    super::un_actions::record_tell(
                        state,
                        player,
                        &crate::types::un_actions::UnTell::Said {
                            text: phrase.clone(),
                        },
                    );
                }
            }
        }
        AbilityCost::Tap => {
            let obj = state
                .objects
                .get(&source_id)
                .ok_or_else(|| EngineError::InvalidAction("Object not found".to_string()))?;
            if obj.zone != Zone::Battlefield {
                return Err(EngineError::ActionNotAllowed(
                    "Cannot activate tap ability: source is not on the battlefield".to_string(),
                ));
            }
            if obj.tapped {
                return Err(EngineError::ActionNotAllowed(
                    "Cannot activate tap ability: permanent is tapped".to_string(),
                ));
            }
            // CR 701.26a + CR 508.1f: route the {T}-cost tap through the single
            // authority so a "can't become tapped" source is refused (the primary
            // gate is `check_summoning_sickness_for_cost`; this is the backstop).
            crate::game::restrictions::tap_permanent_for_cost(state, player, source_id, events)?;
        }
        // CR 107.6: The untap symbol in a cost means "Untap this permanent. A
        // permanent that's already untapped can't be untapped again to pay the
        // cost." Mirrors the `AbilityCost::Tap` arm above: paying is illegal when
        // the source is in the wrong tap state, so the activation fails rather
        // than silently no-op'ing (which would let Umbral Mantle-style {Q} pumps
        // fire on an untapped creature, against the rules).
        AbilityCost::Untap => {
            let obj = state
                .objects
                .get(&source_id)
                .ok_or_else(|| EngineError::InvalidAction("Object not found".to_string()))?;
            if obj.zone != Zone::Battlefield {
                return Err(EngineError::ActionNotAllowed(
                    "Cannot pay untap cost: source is not on the battlefield".to_string(),
                ));
            }
            if !obj.tapped {
                return Err(EngineError::ActionNotAllowed(
                    "Cannot pay untap cost: permanent is already untapped".to_string(),
                ));
            }
            // CR 122.1d + CR 614.17b: the untap transition routes through the
            // shared cost action so stun-counter replacement and prevention are
            // single-authority with selected-set untap costs.
            crate::game::restrictions::untap_permanent_for_cost(state, source_id, events)?;
        }
        AbilityCost::Mana { cost } => match scope {
            // CR 601.2g: Activation pays through the mana-ability window. CR
            // 106.6: restriction enforcement routes through `allows_activation`
            // (not `allows_spell`) via the activation context built from the
            // source permanent's types.
            PaymentScope::Activation {
                excluded_sources,
                ability_index,
                grant_payment,
            } => {
                let resume_at_resolution_depth = state.resolution_stack.len();
                super::layers::flush_layers(state);
                let context = super::casting::announced_activation_payment_context(
                    state, source_id, *ability_index, *grant_payment,
                );
                let payment = pay_ability_mana_cost_excluding(
                    state, player, source_id, *ability_index, cost, events,
                    excluded_sources, Some(context),
                )?;
                match payment {
                    super::casting::ManaCostPayment::Paid(()) => {}
                    super::casting::ManaCostPayment::Paused {
                        remaining_life_payments,
                        ..
                    } => {
                        // CR 107.4f + CR 118.3b + CR 119.4 + CR 616.1: The
                        // announcing caller attaches its complete activation
                        // root before returning control to a player.
                        state.pending_deferred_life_cost_resume = Some(
                            crate::types::game_state::DeferredLifeCostResume::Cast {
                                player,
                                pending: None,
                                remaining_life_payments,
                                resume_at_resolution_depth,
                            },
                        );
                        return Ok(PaymentOutcome::Paused {
                            remaining_cost: None,
                        });
                    }
                }
            }
            // CR 118.12: Resolution-time mana payment uses the effect-context
            // auto-tap path. Pre-flight then pay; either step failing is a
            // payment failure (not an engine error).
            PaymentScope::Resolution { cost_move_root, .. } => {
                // CR 118.12 + CR 605.3b + CR 616.1: only an `EffectPayCost`
                // root can suspend for a choice-owing pre-spend echo. A
                // `ReplacementMayCost` payment has no resume channel, so its
                // preview counts only the choice-free bonuses the rootless
                // boundary settles, and refuses a payment that depends on a
                // choice-owing bonus or whose mana frame leaves an interaction
                // unanswered.
                let paused = match cost_move_root {
                    ResolutionCostMoveRoot::EffectPayCost => PausedManaPayment::Resumable,
                    ResolutionCostMoveRoot::ReplacementMayCost => PausedManaPayment::Unresumable,
                };
                if !can_pay_effect_mana_cost_after_auto_tap(
                    state,
                    player,
                    source_id,
                    cost,
                    paused,
                ) {
                    return Ok(payment_failed("insufficient mana"));
                }
                let resume = effect_pay_cost_mana_resume(
                    state,
                    player,
                    scope,
                    resume_cost_with_concrete_mana(resume_cost, cost.clone()),
                );
                if pay_effect_mana_cost_with_resume(
                    state,
                    player,
                    source_id,
                    cost,
                    resume.as_ref(),
                    events,
                )
                .is_err()
                {
                    // CR 118.12 + CR 605.3b + CR 616.1: The mana ability
                    // cursor, rather than the unless-payment handler, owns
                    // the replacement choice and exact resume state. A
                    // pre-spend echo choice (CR 605.4a) suspends through the
                    // same typed continuation channel.
                    if mana_ability_cost_payment_is_paused(state)
                        || state.pending_deferred_life_cost_resume.is_some()
                        || state.pending_triggered_mana_resume.is_some()
                    {
                        return Ok(PaymentOutcome::Paused {
                            remaining_cost: None,
                        });
                    }
                    return Ok(payment_failed("insufficient mana"));
                }
            }
            // Turn-face-up mana costs are paid through `TurnFaceUpCost::Mana`.
            PaymentScope::TurnFaceUp { .. } => {
                return Ok(payment_failed(
                    "turn-face-up mana costs must be paid through TurnFaceUpCost::Mana",
                ));
            }
        },
        // CR 118.4 + CR 107.3c: Dynamic-generic mana. At activation it should
        // have been announced/resolved upstream (error). At resolution it
        // resolves the dynamic generic against the payer-adjusted ability and
        // pays it via the effect-context auto-tap path.
        AbilityCost::ManaDynamic { printed: Some(_), .. } => {
            return Ok(payment_failed("Defined activation cost must be priced at announcement"));
        }
        AbilityCost::ManaDynamic { quantity, printed: None } => match scope {
            PaymentScope::Activation { .. } => {
                return Ok(payment_failed(
                    "ManaDynamic cost should be resolved upstream",
                ));
            }
            PaymentScope::Resolution { cost_move_root, .. } => {
                let amount = resolve_cost_quantity(state, quantity, player, source_id, scope);
                let mana_cost = crate::types::mana::ManaCost::generic(amount.max(0) as u32);
                // CR 118.12 + CR 605.3b + CR 616.1: mirror the concrete-Mana
                // arm's resume-capability gate for the dynamic-generic shape.
                let paused = match cost_move_root {
                    ResolutionCostMoveRoot::EffectPayCost => PausedManaPayment::Resumable,
                    ResolutionCostMoveRoot::ReplacementMayCost => PausedManaPayment::Unresumable,
                };
                if !can_pay_effect_mana_cost_after_auto_tap(
                    state,
                    player,
                    source_id,
                    &mana_cost,
                    paused,
                ) {
                    return Ok(payment_failed("insufficient mana"));
                }
                let resume = effect_pay_cost_mana_resume(
                    state,
                    player,
                    scope,
                    resume_cost_with_concrete_mana(resume_cost, mana_cost.clone()),
                );
                if pay_effect_mana_cost_with_resume(
                    state,
                    player,
                    source_id,
                    &mana_cost,
                    resume.as_ref(),
                    events,
                )
                .is_err()
                {
                    // CR 118.12 + CR 605.3b + CR 616.1: See the concrete
                    // mana-cost arm above; the replacement-aware cursor owns
                    // this pause as well, and a pre-spend echo choice
                    // (CR 605.4a) suspends through the same channel.
                    if mana_ability_cost_payment_is_paused(state)
                        || state.pending_deferred_life_cost_resume.is_some()
                        || state.pending_triggered_mana_resume.is_some()
                    {
                        return Ok(PaymentOutcome::Paused {
                            remaining_cost: None,
                        });
                    }
                    return Ok(payment_failed("insufficient mana"));
                }
            }
            // CR 702.37e: turn-face-up mana is paid through `TurnFaceUpCost::Mana`,
            // never through the ability-cost resolver.
            PaymentScope::TurnFaceUp { .. } => {
                return Ok(payment_failed(
                    "turn-face-up mana costs must be paid through TurnFaceUpCost::Mana",
                ));
            }
        },
        AbilityCost::Composite { costs } => {
            // CR 601.2h + CR 602.2b: a composite activation cost pays its
            // library-to-public-zone components LAST. `is_library_to_public_zone_cost`
            // is the single authority for that classification and carries the rule
            // text; this arm owns only the ORDER it imposes.
            //
            // Tier each LEAF, not each top-level child. A child `Composite` that
            // merely *contains* a library-to-public leg must not be deferred whole:
            // that would drag its own first-tier siblings into tier 2, which CR
            // 601.2h does not say. Flattening first also means the classification
            // needs no recursion of its own — every component it sees is a leaf.
            //
            // A STABLE partition: relative order within each tier is preserved, so a
            // mana-leading composite stays mana-leading and
            // `resume_cost_with_concrete_mana`'s "a mana payment root must begin with
            // mana" invariant still holds. Payment order is reordered here rather
            // than at parse time because a CONSTRUCTED `Composite` never passes
            // through the parser, and the suffixes below are derived from this same
            // vector. `enclosing_composite_suffix` is unaffected by the reordering:
            // it only requires a resume cost to begin with its ACTIVE cost's own
            // leaves, and `composite_cost_suffix` always emits `leading` first.
            let mut leaves = Vec::new();
            for sub_cost in costs {
                flatten_cost_components(sub_cost, &mut leaves);
            }
            let ordered: Vec<AbilityCost> = leaves
                .iter()
                .filter(|sub| !is_library_to_public_zone_cost(sub))
                .chain(leaves.iter().filter(|sub| is_library_to_public_zone_cost(sub)))
                .cloned()
                .collect();
            let enclosing_suffix = enclosing_composite_suffix(cost, resume_cost);
            for (index, sub_cost) in ordered.iter().enumerate() {
                let prior_waiting_for = state.waiting_for.clone();
                let sub_resume_cost = composite_cost_suffix(
                    Some(sub_cost),
                    &ordered[index + 1..],
                    &enclosing_suffix,
                )
                .expect("a composite component always has an unpaid suffix");
                let outcome = pay_ability_cost_inner(
                    state,
                    player,
                    source_id,
                    sub_cost,
                    events,
                    scope,
                    cost_removed_counters.as_deref_mut(),
                    loyalty_counters_removed.as_deref_mut(),
                    matches!(scope, PaymentScope::Resolution { .. }).then_some(&sub_resume_cost),
                    dry_run,
                )?;
                match outcome {
                    PaymentOutcome::Paid => {
                        // CR 118.12: Some resolution-time sub-costs acquire a
                        // player choice by setting `waiting_for` (currently
                        // `DiscardChoice`). Stop here and preserve later
                        // sub-costs as the continuation so they are paid only
                        // after the choice is committed.
                        if matches!(scope, PaymentScope::Resolution { .. })
                            && state.waiting_for != prior_waiting_for
                        {
                            return Ok(PaymentOutcome::Paused {
                                remaining_cost: composite_cost_suffix(
                                    None,
                                    &ordered[index + 1..],
                                    &enclosing_suffix,
                                ),
                            });
                        }
                    }
                    PaymentOutcome::Paused { remaining_cost } => {
                        // CR 118.12 + CR 605.3b + CR 616.1: A typed mana root
                        // already owns this component and every later component.
                        // Never copy that suffix into the generic effect
                        // continuation: it would retry a paid prefix or let the
                        // rider run before the unpaid cost is settled. A
                        // pre-spend echo (CR 605.4a) parks the same ownership in
                        // `pending_triggered_mana_resume`, so the composite must
                        // not also hand its suffix to the generic queue.
                        if matches!(scope, PaymentScope::Resolution { .. })
                            && (mana_ability_cost_payment_is_paused(state)
                                || state.pending_deferred_life_cost_resume.is_some()
                                || state.pending_triggered_mana_resume.is_some())
                        {
                            return Ok(PaymentOutcome::Paused {
                                remaining_cost: None,
                            });
                        }
                        return Ok(PaymentOutcome::Paused {
                            remaining_cost: composite_cost_suffix(
                                remaining_cost.as_ref(),
                                &ordered[index + 1..],
                                &enclosing_suffix,
                            ),
                        });
                    }
                    // CR 601.2h: Partial payments are not allowed; resolution-
                    // scope callers pre-gate the whole composite via
                    // `can_pay`, so a mid-composite `Failed` propagates without
                    // committing the remaining sub-costs.
                    failed @ PaymentOutcome::Failed { .. } => return Ok(failed),
                }
            }
        }
        // CR 119.4: Paying life IS losing life. Activation applies direct
        // "can't pay life" statics (`pay_life_as_cast_or_activation_cost`);
        // resolution routes through `pay_life_as_cost` (CR 118.12).
        AbilityCost::PayLife { amount } => {
            let amount = resolve_cost_quantity(state, amount, player, source_id, scope);
            let amount = u32::try_from(amount.max(0)).unwrap_or(0);
            if let PaymentScope::TurnFaceUp {
                source,
                cost_source,
            } = scope
            {
                // CR 614.6 + CR 616.1: Capture depth BEFORE calling helper (C4)
                let resume_at_resolution_depth = state.resolution_stack.len();
                // CR 116.2b + CR 702.37e: Turning face up is a special action, not a
                // cast or activation, so cast/activation-only prohibitions do not apply.
                let result = super::life_costs::pay_life_as_cost(state, player, amount, events);
                return match result {
                    super::life_costs::PayLifeCostResult::Paid { .. } => Ok(PaymentOutcome::Paid),
                    super::life_costs::PayLifeCostResult::PaidWithDeferredSubstitution { .. }
                    | super::life_costs::PayLifeCostResult::DeferredReplacementChoice { .. } => {
                        state.pending_deferred_life_cost_resume = Some(
                            crate::types::game_state::DeferredLifeCostResume::TurnFaceUp {
                                player,
                                source: *source,
                                cost_source: *cost_source,
                                resume_at_resolution_depth,
                                remaining_cost: None,
                            },
                        );
                        Ok(PaymentOutcome::Paused {
                            remaining_cost: None,
                        })
                    }
                    super::life_costs::PayLifeCostResult::InsufficientLife
                    | super::life_costs::PayLifeCostResult::Prohibited => {
                        Ok(payment_failed("Cannot pay life cost"))
                    }
                };
            }
            let result = match scope {
                PaymentScope::Activation { .. } => {
                    super::life_costs::pay_life_as_cast_or_activation_cost(
                        state, player, amount, events,
                    )
                }
                PaymentScope::Resolution { .. } => {
                    super::life_costs::pay_life_as_cost(state, player, amount, events)
                }
                PaymentScope::TurnFaceUp { .. } => unreachable!(),
            };
            match result {
                super::life_costs::PayLifeCostResult::Paid { .. } => {}
                super::life_costs::PayLifeCostResult::PaidWithDeferredSubstitution { .. }
                | super::life_costs::PayLifeCostResult::DeferredReplacementChoice { .. } => {
                    return Ok(PaymentOutcome::Paused {
                        remaining_cost: None,
                    });
                }
                super::life_costs::PayLifeCostResult::InsufficientLife
                | super::life_costs::PayLifeCostResult::Prohibited => {
                    return Ok(payment_failed("Cannot pay life cost"));
                }
            }
        }
        // CR 118.3: Sacrifice as a cost — sacrifice the source (SelfRef) or a chosen permanent.
        AbilityCost::Sacrifice(cost) => {
            if let PaymentScope::TurnFaceUp {
                source,
                cost_source,
            } = scope
            {
                if matches!(cost.target, TargetFilter::SelfRef) {
                    return Ok(payment_failed(
                        "Cannot sacrifice a face-down permanent to turn itself face up",
                    ));
                }
                let Some(count) = cost.requirement.fixed_count() else {
                    return Ok(payment_failed(
                        "Aggregate sacrifice requirements are not supported for turn-face-up costs",
                    ));
                };
                let count = count as usize;
                let eligible = super::casting::find_eligible_sacrifice_targets_for_scope(
                    state,
                    player,
                    source.object_id,
                    None,
                    &cost.target,
                    Some(scope),
                );
                if eligible.len() < count {
                    return Ok(payment_failed("Not enough eligible permanents to sacrifice"));
                }
                state.set_waiting_for(WaitingFor::PayCost {
                    player,
                    kind: PayCostKind::Sacrifice,
                    choices: eligible,
                    count,
                    // CR 118.3: the turn-face-up handler requires exactly `count`.
                    min_count: count,
                    resume: CostResume::TurnFaceUp {
                        source: *source,
                        cost_source: *cost_source,
                        remaining_cost: None,
                    },
                });
                return Ok(PaymentOutcome::Paused {
                    remaining_cost: None,
                });
            }
            if matches!(cost.target, TargetFilter::SelfRef) {
                // Player-level bans plus object-level bars (Call for Aid binds
                // its caster) share one authority; either fails payment.
                // CR 118.3: the general bar was evaluated by
                // object_cant_be_sacrificed_by; only the CantPayCost half runs here.
                // CR 701.21a: control may have changed since the announcement.
                if state
                    .objects
                    .get(&source_id)
                    .is_some_and(|source| source.controller != player)
                    || super::static_abilities::player_cant_pay_sacrifice_cost(
                        state, player, source_id,
                    )
                    || super::static_abilities::object_cant_be_sacrificed_by(
                        state, player, source_id,
                    )
                {
                    return Ok(payment_failed("Cannot sacrifice this permanent as a cost"));
                }
                match super::sacrifice::sacrifice_permanent(state, source_id, player, events)? {
                    super::sacrifice::SacrificeOutcome::Complete => {}
                    // CR 118.3: a mid-payment bar fails the cost, mirroring the
                    // pre-check above.
                    super::sacrifice::SacrificeOutcome::Prohibited => {
                        return Ok(payment_failed("Cannot sacrifice this permanent as a cost"));
                    }
                    super::sacrifice::SacrificeOutcome::NeedsReplacementChoice(choice_player) => {
                        pause_cost_payment_for_replacement_choice(state, choice_player);
                        return Ok(PaymentOutcome::Paused {
                            remaining_cost: None,
                        });
                    }
                }
            } else {
                // Non-self sacrifice costs (e.g., "Sacrifice a creature") are handled
                // by the interactive WaitingFor::SacrificeForCost flow — they are
                // intercepted before reaching pay_ability_cost.
            }
        }
        // CR 207.2c + CR 602.1: Discard the source card itself as part of the cost (Channel).
        AbilityCost::Discard {
            self_scope: crate::types::ability::DiscardSelfScope::SourceCard,
            ..
        } => match super::effects::discard::discard_as_cost(state, source_id, player, events) {
            super::effects::discard::DiscardOutcome::Complete => {}
            super::effects::discard::DiscardOutcome::NeedsReplacementChoice(choice_player) => {
                pause_cost_payment_for_replacement_choice(state, choice_player);
                return Ok(PaymentOutcome::Paused {
                    remaining_cost: None,
                });
            }
        },
        // CR 702.37e + CR 118.1 + CR 118.3: Turn-face-up discard cost.
        AbilityCost::Discard {
            count,
            filter,
            selection,
            self_scope,
        } if matches!(scope, PaymentScope::TurnFaceUp { .. }) => {
            if self_scope.is_source_card()
                || *selection == crate::types::ability::CardSelectionMode::Random
            {
                return Ok(payment_failed(
                    "Random or source-card discard costs are not supported for turn-face-up costs",
                ));
            }
            let PaymentScope::TurnFaceUp {
                source,
                cost_source,
            } = scope
            else {
                unreachable!()
            };
            let count_num =
                resolve_cost_quantity(state, count, player, source_id, scope).max(0) as usize;
            let eligible = super::casting::find_eligible_discard_targets(
                state,
                player,
                source.object_id,
                None,
                filter.as_ref(),
            );
            if eligible.len() < count_num {
                return Ok(payment_failed("Not enough eligible cards in hand to discard"));
            }
            let waiting_for = match super::casting::DiscardCostSelection::new(
                state,
                player,
                source.object_id,
                count_num,
                eligible,
            ) {
                // CR 702.37e + CR 701.9b + CR 404.3 + CR 400.2: nothing to choose or arrange.
                // The selection handler pays the card and finishes the special action exactly
                // as answering the prompt would. A turn-face-up cost is a single leaf
                // (`supported_for_turn_face_up` refuses `Composite`), so no suffix remains.
                super::casting::DiscardCostSelection::Forced(cards) => {
                    super::morph::handle_turn_face_up_cost_selection(
                        state,
                        player,
                        &PayCostKind::Discard,
                        &cards,
                        cards.len(),
                        &cards,
                        *source,
                        *cost_source,
                        None,
                        events,
                    )?
                }
                super::casting::DiscardCostSelection::Prompt { count, eligible } => {
                    WaitingFor::PayCost {
                        player,
                        kind: PayCostKind::Discard,
                        choices: eligible,
                        count,
                        // CR 118.3: the turn-face-up handler requires exactly `count`.
                        min_count: count,
                        resume: CostResume::TurnFaceUp {
                            source: *source,
                            cost_source: *cost_source,
                            remaining_cost: None,
                        },
                    }
                }
            };
            state.set_waiting_for(waiting_for);
            return Ok(PaymentOutcome::Paused {
                remaining_cost: None,
            });
        }
        // CR 118.12 + CR 701.9: Resolution-time "discard N cards of your choice"
        // cost (e.g. "discard a card"). The choice of which cards to discard is
        // acquired via a `WaitingFor::DiscardChoice` round-trip when there is a
        // real choice; when the eligible set exactly fills the requirement the
        // discard auto-pays. This shape is resolution-only — the activation
        // flow surfaces hand-discard costs through the `WaitingFor::PayCost`
        // detour before payment, so the activation scope falls through to the
        // interactive-pass-through arm below.
        AbilityCost::Discard {
            count,
            filter,
            selection: crate::types::ability::CardSelectionMode::Chosen,
            self_scope: crate::types::ability::DiscardSelfScope::FromHand,
        } if matches!(scope, PaymentScope::Resolution { .. }) => {
            let count =
                resolve_cost_quantity(state, count, player, source_id, scope).max(0) as usize;
            let eligible = find_eligible_discard_targets(
                state,
                player,
                source_id,
                scope.granting_object(state, source_id),
                filter.as_ref(),
            );
            if eligible.len() < count {
                return Ok(payment_failed("not enough cards to discard"));
            }
            if count == 0 {
                // CR 118.12: record the (zero) paid count for downstream chain
                // steps that read `QuantityRef::EventContextAmount`.
                state.last_effect_count = Some(0);
                return Ok(PaymentOutcome::Paid);
            }
            // Forced-choice fast path (plan R4): when the eligible set exactly
            // fills the requirement there is no choice to surface, so the
            // discard executes immediately. This is a runtime check, not a
            // classifier fact.
            if eligible.len() == count {
                for card_id in eligible {
                    if let super::effects::discard::DiscardOutcome::NeedsReplacementChoice(
                        choice_player,
                    ) = super::effects::discard::discard_as_cost(state, card_id, player, events)
                    {
                        pause_cost_payment_for_replacement_choice(state, choice_player);
                        return Ok(PaymentOutcome::Paused {
                            remaining_cost: None,
                        });
                    }
                }
                state.last_effect_count = Some(count as i32);
            } else {
                state.set_waiting_for(WaitingFor::DiscardChoice {
                    player,
                    count,
                    cards: eligible,
                    source_id,
                    effect_kind: EffectKind::PayCost,
                    up_to: false,
                    unless_filter: None,
                    discard_frame: None,
                    // CR 118.12: a cost discard belongs to the payment, never
                    // to a standalone discard instruction.
                    occurrence_owner: Some(crate::types::game_state::DiscardOccurrenceOwner::EnclosingAction), min_count: 0,
                    noun: Some(crate::types::game_state::DiscardNoun::Unrestricted),
                });
            }
        }
        // CR 118.12 + CR 701.26a: Resolution-time optional "tap N untapped
        // creatures you control" costs need a player selection before the
        // reflexive "When you do" rider can resolve. Surface the same PayCost
        // object-selection state used by activation/casting costs, but resume
        // the current effect chain instead of a spell cast.
        AbilityCost::TapCreatures {
            requirement,
            filter,
            direction,
        } if matches!(scope, PaymentScope::Resolution { .. }) => {
            let PaymentScope::Resolution { ability, .. } = scope else {
                unreachable!("guarded above");
            };
            let eligible =
                find_eligible_tap_creatures_targets(state, player, ability, filter, *direction);
            // CR 107.3a + CR 118.3 + CR 601.2h: Resolution-time TapCreatures costs
            // use the same `u32::MAX` X-sentinel encoding as activation-time costs,
            // so the payable range must come from the single bounds authority
            // (`sacrifice_cost_bounds`) rather than a raw `as usize` cast on
            // `count`. A fixed (non-X) count degrades to `(count, count)`,
            // preserving the CR 601.2h exact-payment requirement for every
            // existing card (Kitt Kanto's `count: 2`, Meanders Guide's
            // `count: 1`) unchanged, while correcting the previously-hardcoded
            // `min_count: 0` that silently allowed partial payment once the
            // shared selection validator (`pay_tap_creatures_selection`)
            // switched from an exact-match check to a `[min_count, count]`
            // range check.
            //
            // CR 107.3a: compute the selection semantics once from the
            // requirement and carry them verbatim to the completion handler.
            let Some(mode) = requirement.selection_mode() else {
                return Ok(payment_failed("activation tap count not announced"));
            };
            let (kind, count, min_count) = match requirement {
                crate::types::ability::TapCreaturesRequirement::Count { count } => {
                    let count = *count as usize;
                    if eligible.len() < count {
                        return Ok(payment_failed(if direction.is_untap() {
                            "not enough permanents to untap"
                        } else {
                            "not enough permanents to tap"
                        }));
                    }
                    (
                        PayCostKind::TapCreatures {
                            mode,
                            direction: *direction,
                        },
                        count,
                        count,
                    )
                }
                crate::types::ability::TapCreaturesRequirement::ResolutionX
                | crate::types::ability::TapCreaturesRequirement::AnyNumber => (
                    PayCostKind::TapCreatures {
                        mode,
                        direction: *direction,
                    },
                    eligible.len(),
                    0,
                ),
                crate::types::ability::TapCreaturesRequirement::AnnouncedX => {
                    return Ok(payment_failed("activation tap count not announced"));
                }
                crate::types::ability::TapCreaturesRequirement::Aggregate {
                    stat,
                    comparator,
                    value,
                    collective,
                } => {
                    if !direction.is_tap() {
                        return Ok(payment_failed(
                            "untap cost does not support aggregate selection",
                        ));
                    }
                    let aggregate = crate::types::ability::TapCreaturesAggregate {
                        stat: *stat,
                        comparator: *comparator,
                        value: *value,
                    };
                    // CR 805.6: a collective cost is paid by the payer's whole
                    // team — but only when the team actually holds several
                    // seats. A one-seat team pays through the ordinary single
                    // prompt below, so solo formats never observe the session.
                    if *collective {
                        let members = super::topology::team_members(state, player);
                        if members.len() > 1 {
                            return pay_collective_tap_creatures_cost(
                                state, ability, filter, aggregate, &members,
                            );
                        }
                    }
                    let total_positive_power =
                        super::casting_costs::tap_creatures_total_power(state, &eligible);
                    if !aggregate.satisfied_by(total_positive_power) {
                        return Ok(payment_failed(
                            "eligible creatures do not satisfy tap-creatures aggregate cost",
                        ));
                    }
                    // CR 208.1 + CR 601.2f (Crew CR 702.122a / Saddle CR 702.171a /
                    // Teamwork CR 702.194a): the aggregate form taps ANY number of
                    // creatures whose total positive power satisfies the
                    // comparator, so every subset size is admissible and the floor
                    // stays 0. `pay_tap_creatures_selection`'s `Aggregate(_)`
                    // branch validates the comparator instead of the
                    // `[min_count, count]` range.
                    (
                        PayCostKind::TapCreatures {
                            mode,
                            direction: *direction,
                        },
                        eligible.len(),
                        0,
                    )
                }
            };
            if count == 0 {
                state.last_effect_count = Some(0);
                return Ok(PaymentOutcome::Paid);
            }
            state.set_waiting_for(WaitingFor::PayCost {
                player,
                kind,
                choices: eligible,
                count,
                min_count,
                resume: CostResume::Resolution,
            });
            return Ok(PaymentOutcome::Paused {
                remaining_cost: None,
            });
        }
        // CR 118.3: A self-ref "exile this card" activation cost — the source
        // exiles itself from whatever zone the cost names. Covers exile-from-
        // graveyard costs (CR 702.97a Scavenge, Renew), the exile-from-hand
        // cost of CR 702.62a Suspend ("you may pay [cost] and exile it"), and
        // the exile-from-hand cost of CR 702.170a Plot ("you may exile this
        // card from your hand and pay [cost]"). The source is identified by
        // SelfRef; no player choice is needed, so this is an auto-payable cost
        // (no WaitingFor round-trip). Non-self exile costs (targeted exile from
        // any zone) are still handled by the catch-all below.
        AbilityCost::Exile {
            filter: Some(TargetFilter::SelfRef),
            zone,
            count: 1,
        } => {
            let obj = state.objects.get(&source_id).ok_or_else(|| {
                EngineError::InvalidAction("Source object not found for exile cost".to_string())
            })?;
            // CR 118.3 + CR 602.2b: an explicit zone validates the source's
            // location during cost payment; a missing zone exiles the source
            // from whatever zone it is currently in (e.g. a land's "Exile this
            // land" paid from the battlefield).
            if let Some(z) = zone {
                if obj.zone != *z {
                    return Ok(payment_failed(format!(
                        "Cannot exile self for cost: source is not in {z:?}"
                    )));
                }
            }
            let PaymentScope::Activation { .. } = scope
            else {
                unreachable!("self-referential exile costs are not payable at resolution")
            };
            if let Some(outcome) =
                move_self_activation_cost(
                state,
                player,
                ZoneMoveRequest::cost(source_id, Zone::Exile, source_id),
                events,
            )
            {
                return Ok(outcome);
            }
        }
        // CR 406.6: Non-self exile cost at resolution time (e.g., The Mimeoplasm's
        // "exile two creature cards from graveyards"). The interactive choice is
        // surfaced via WaitingFor::EffectZoneChoice with is_cost_payment: true.
        AbilityCost::Exile {
            count,
            zone,
            filter,
        } if !matches!(filter, Some(TargetFilter::SelfRef))
            && matches!(scope, PaymentScope::Resolution { .. }) =>
        {
            // CR 107.1c + CR 118.12: the any-number sentinel chooses its
            // count here — every eligible card is a candidate and zero is
            // legal, so the forced-choice fast path below must not fire for
            // it (eligible.len() always "fills" a whole-set maximum).
            let any_number = *count == EXILE_COST_ANY_NUMBER;
            let effective_zone = zone.unwrap_or(Zone::Graveyard);
            let eligible = find_eligible_exile_targets(
                state,
                player,
                source_id,
                scope.granting_object(state, source_id),
                effective_zone,
                filter.as_ref(),
            );
            let count = if any_number {
                eligible.len()
            } else {
                *count as usize
            };
            if eligible.len() < count {
                return Ok(payment_failed("not enough cards to exile"));
            }
            if count == 0 {
                // CR 118.12: record the (zero) paid count for downstream chain
                // steps that read `QuantityRef::EventContextAmount`.
                state.last_effect_count = Some(0);
                return Ok(PaymentOutcome::Paid);
            }
            // Forced-choice fast path: when the eligible set exactly
            // fills the requirement there is no choice to surface, so the
            // exile executes immediately.
            if !any_number
                && eligible.len() == count
                && matches!(
                    scope,
                    PaymentScope::Resolution {
                        cost_move_root: ResolutionCostMoveRoot::ReplacementMayCost,
                        ..
                    }
                )
            {
                crate::game::layers::flush_remote_ability_recipients_before_zone_exit(
                    state,
                    eligible.iter().copied(),
                );
                for (index, &card_id) in eligible.iter().enumerate() {
                    match zone_pipeline::move_object_with_prepared_exit_layers(
                        state,
                        ZoneMoveRequest::cost(card_id, Zone::Exile, source_id),
                        events,
                    ) {
                        ZoneMoveResult::Done => {
                            record_delivered_cost_exile(state, card_id, source_id);
                        }
                        ZoneMoveResult::NeedsChoice(choice_player) => {
                            state.pending_cost_move_resume =
                                Some(PendingCostMoveResume::ReplacementMayCost {
                                    source_id,
                                    current: card_id,
                                    remaining: eligible[index + 1..].to_vec(),
                                    paid_count: count as i32,
                                    outer_replacement: None,
                                });
                            pause_cost_payment_for_replacement_choice(state, choice_player);
                            return Ok(PaymentOutcome::Paused {
                                remaining_cost: None,
                            });
                        }
                        ZoneMoveResult::NeedsAuraAttachmentChoice => {
                            unreachable!("a cost move to Exile cannot require Aura attachment")
                        }
                    }
                }
                state.last_effect_count = Some(count as i32);
            } else {
                state.set_waiting_for(WaitingFor::EffectZoneChoice {
                    prior_choices: Default::default(),
                    performed_by: None,
                    player,
                    cards: eligible,
                    count,
                    min_count: 0,
                    up_to: any_number,
                    source_id,
                    effect_kind: crate::types::ability::EffectKind::PayCost,
                    zone: effective_zone,
                    destination: Some(Zone::Exile),
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enter_transformed: false,
                    enters_under_player: None,
                    enters_attacking: false,
                    owner_library: false,
                    track_exiled_by_source: true,
                    face_down_in_exile: crate::types::ability::ExileConcealment::Public,
                    face_down_profile: None,
                    with_entry_effect: None,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    count_param: 0,
                    library_position: None,
                    library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
                    mass_library_order: None,
                    is_cost_payment: true,
                    enters_modified_if: None,
                    duration: None,
                    privacy_zones: None,
                    entry_withheld: None,
                });
                return Ok(PaymentOutcome::Paused {
                    remaining_cost: None,
                });
            }
        }
        // CR 702.167a: Craft's materials are exiled by the interactive
        // `WaitingFor::PayCost { kind: ExileMaterials }` detour before this
        // resume runs, so this arm is an idempotent no-op (mirrors the non-self
        // `Sacrifice` arm above). It exists as its own arm — not folded into the
        // catch-all — so a future change to the materials payment shape forces a
        // deliberate decision here.
        AbilityCost::ExileMaterials { .. } => {}
        // Waterbend cost was already paid via ManaPayment before reaching pay_ability_cost.
        AbilityCost::Waterbend { .. } => {}
        // CR 118.1: An effect performed as a cost — "a cost is an action or
        // payment necessary to take another action … to pay a cost, a player
        // carries out the instructions specified". (NOT CR 118.3, which is the
        // resources rule and says nothing about an effect-as-cost.) Resolve the
        // effect on the source before the ability's own effect fires. The shared
        // support predicate admits only deterministic source-counter, fixed-mana
        // and context-ref draw forms, so the effect shape itself asks the payer
        // nothing. The self-to-library-position arm (shape:
        // `AbilityCost::is_self_library_position_cost`), the chosen-cards arm (shape:
        // `AbilityCost::chosen_cards_to_library_cost`, whose cards are chosen at a
        // prompt before this payer runs), the chosen-permanent counter arm (shape:
        // `AbilityCost::counters_on_chosen_permanent_cost`, prompted likewise) and
        // the `SetTapState` arm are
        // activation-only shapes outside `supports_effect_cost_payment`.
        // A replacement on the resulting event can still require a player
        // choice, which parks the payment as `Paused` in the `PutCounter`,
        // `Draw` and self-to-library-position arms below. A draw cost is one
        // instruction of its printed size.
        AbilityCost::EffectCost { effect } => {
            use crate::types::ability::Effect;
            match effect.as_ref() {
                Effect::PutCounter {
                    counter_type,
                    count,
                    target: TargetFilter::SelfRef,
                } => {
                    let count = resolve_cost_quantity(state, count, player, source_id, scope);
                    // CR 614.17b: "If an event can't happen, a player can't
                    // choose to pay a cost that includes that event." Whether a
                    // prevented placement refuses this payment depends on the
                    // regime (`PaymentScope::prevented_event_refuses_payment`):
                    // - Activation: this in-arm refusal is the only CR 614.17b
                    //   gate (see below).
                    // - Fresh resolution choice: the entry gate
                    //   (`resolution_cost_includes_impossible_event`) already
                    //   refused the choice; this refusal is defense in depth.
                    // - Latched resume (CR 118.12 + CR 118.11): the choice was
                    //   already made, so the prevented placement is an action
                    //   modified by an effect and the cost has still been paid.
                    //   `add_counter_with_replacement` reports `Prevented` as a
                    //   completed instruction, and the `Composite` continues with
                    //   its later legs.
                    //
                    // The gate is `replacement::mandatory_prevention_applies`
                    // (CR 614.17: "some effects state that something can't
                    // happen"): a candidate definition on the governing event
                    // whose `quantity_modification` is `Prevent` and whose mode
                    // is not optional. Only that pair can reach this refusal.
                    // CR 614.17c ("if an event can't happen, it can only be
                    // replaced by a self-replacement effect … other replacement
                    // and/or prevention effects can't modify or replace it") is
                    // implemented by `replacement::pipeline_loop`'s
                    // short-circuit, which fires ahead of any CR 616.1 ordering
                    // prompt. Its `AddCounter` replacement choice — a single
                    // optional candidate, or a CR 616.1 ordering — instead
                    // returns `CounterAdditionPreview::ChoiceRequired`, falls
                    // through, parks, and is settled as PAID by
                    // `engine_payment_choices::resume_counter_addition_unless_payment`
                    // (CR 118.12). The two legs partition the space; they do not
                    // disagree.
                    //
                    // The predicate `resolution_cost_includes_impossible_event` is never
                    // consulted at `PaymentScope::Activation` — `is_payable_for_activation`
                    // admits every `EffectCost` unconditionally, and `can_pay` dry-runs this
                    // arm — so here it is the only CR 614.17b gate an activated counter cost
                    // meets. The preview runs only when the regime refuses.
                    if scope.prevented_event_refuses_payment()
                        && self_counter_placement_is_prohibited(
                            state,
                            player,
                            source_id,
                            counter_type.clone(),
                            resolved_cost_count(count),
                        )
                    {
                        return Ok(payment_failed(
                            "Counter-placement cost prevented by a replacement effect",
                        ));
                    }
                    if !super::effects::counters::add_counter_with_replacement(
                        state,
                        player,
                        source_id,
                        counter_type.clone(),
                        resolved_cost_count(count),
                        // CR 614.16: paying a counter cost is neither a
                        // resolving effect nor a replacement — fail closed.
                        CounterCause::Other,
                        events,
                    ) {
                        return Ok(PaymentOutcome::Paused {
                            remaining_cost: None,
                        });
                    }
                }
                // CR 106.3 + CR 106.4: A Braid of Fire-style cost performs
                // fixed mana production directly into the payer's pool. This
                // uses the ordinary replacement-aware mana primitive but does
                // not resolve a separate ability or change priority mid-cost.
                Effect::Mana {
                    produced:
                        produced @ crate::types::ability::ManaProduction::Fixed { colors, .. },
                    restrictions,
                    grants,
                    expiry,
                    target: None,
                } => {
                    let restrictions = super::effects::mana::resolve_restrictions(
                        restrictions,
                        state,
                        source_id,
                    );
                    let source_could_produce_two_or_more_colors =
                        super::mana_sources::mana_production_could_produce_two_or_more_colors(
                            state, player, source_id, produced,
                        );
                    let mut deposited = false;
                    for color in colors {
                        deposited |=
                            !super::mana_payment::produce_mana_with_attributes_from_source_quality(
                                state,
                                source_id,
                                super::mana_sources::mana_color_to_type(color),
                                player,
                                false,
                                source_could_produce_two_or_more_colors,
                                &restrictions,
                                grants,
                                *expiry,
                                events,
                            )
                            .is_empty();
                    }
                    // CR 118.1 + CR 118.12 + CR 607.1c: paying this resolution-time cost
                    // carries out the resolving ability's own instruction to add mana, so a
                    // real deposit is mana added "with this ability". Gated on returned units:
                    // a {0}-reduced cumulative upkeep never reaches this arm
                    // (`expand_per_counter(_, 0)` is `Mana {0}`), and a prevented production
                    // (CR 614.1) returns none.
                    match scope {
                        PaymentScope::Resolution { ability, .. } => {
                            super::effects::mana::record_triggered_ability_added_mana(
                                state, ability, player, deposited,
                            )
                        }
                        // CR 602.1a: an activation cost belongs to an activated ability,
                        // which has no triggered identity to record.
                        PaymentScope::Activation { .. } | PaymentScope::TurnFaceUp { .. } => {}
                    }
                }
                // CR 118.1 + CR 121.1: a draw performed as a cost, by the cost's
                // context-ref player. Psychic Vortex's cumulative upkeep draws for
                // its controller. Decoy Gambit's "unless its controller has you
                // draw a card" is CR 118.12a grammar whose payer (the creature's
                // controller) has the spell's original controller draw, so payer
                // and drawer differ (CR 121.3a).
                Effect::Draw {
                    count,
                    target: target @ (TargetFilter::Controller | TargetFilter::OriginalController),
                } => {
                    let frame = DrawLegFrame::for_scope(scope, player, source_id);
                    let requested = frame.cards(state, count);
                    let drawer = frame.drawer(state, target);
                    // CR 608.2b + CR 608.2c: a drawer reference that names no player draws nothing, as in
                    // `draw::resolve`. `Controller` and `OriginalController` are context refs that always name
                    // one, so this only guards the resolver's general contract.
                    let Some(drawer) = drawer else {
                        return Ok(PaymentOutcome::Paid);
                    };
                    // CR 614.17b + CR 121.3 + CR 121.2b: a drawer who can't draw
                    // every card this cost includes can't choose to pay it.
                    //
                    // The whole-cost measure (every drawer's total across a `Composite`) is read before any leg is
                    // paid, at the fresh entry of each scope: activation admission (`is_payable_for_activation`)
                    // and the resolution authority's `FreshChoice` gate. A latched resolution resume must not re-gate (CR 118.12).
                    // This per-leg refusal is the activation arm's backstop for a payment reached without that
                    // admission, mirroring the `PutCounter` arm above.
                    if matches!(scope, PaymentScope::Activation { .. })
                        && super::effects::draw::allowed_draw_count(state, drawer, requested)
                            < requested
                    {
                        return Ok(payment_failed(
                            "CR 614.17b: the drawer can't draw every card this cost includes",
                        ));
                    }
                    // CR 121.2 + CR 121.2a: one instruction of the printed size; its instruction-level replacement
                    // consult sees `requested` (Alms Collector applies to a two-card cost). CR 121.3 + CR 121.4: no
                    // library clamp — an empty-library draw is recorded for the CR 704.5b state-based action.
                    // CR 118.11 + CR 118.12: a replaced, skipped or prevented draw still pays. CR 614.11a +
                    // CR 616.1: on a pause the active draw frame owns the rest of THIS instruction, and an enclosing
                    // `Composite` (CR 702.24a repetition) owns the later legs, so nothing is handed back here.
                    // CR 118.5: a zero-card cost issues no instruction. No `EffectResolved` is emitted: paying a
                    // cost is not an effect resolving, matching the sibling arms.
                    if requested > 0 {
                        match super::effects::draw::start_draw_sequence(state, drawer, requested, events) {
                            ReplacementResult::Execute(_) | ReplacementResult::Prevented => {}
                            ReplacementResult::NeedsChoice(_) => {
                                return Ok(PaymentOutcome::Paused { remaining_cost: None });
                            }
                        }
                    }
                }
                // CR 118.3 + CR 701.26a: tapping one determined permanent (the granter, or the
                // permanent the source is attached to) pays only while it is untapped.
                Effect::SetTapState {
                    target,
                    scope: crate::types::ability::EffectScope::Single,
                    state: crate::types::ability::TapStateChange::Tap,
                } if matches!(target, TargetFilter::GrantingObject { .. })
                    || target.contains_source_attachment_host() =>
                {
                    let ctx = FilterContext::from_source(state, source_id)
                        .with_granting_object(scope.granting_object(state, source_id));
                    let Some(id) = state.battlefield.iter().copied().find(|&id| {
                        !state.objects[&id].tapped
                            && super::filter::matches_target_filter(state, id, target, &ctx)
                    }) else {
                        return Ok(payment_failed("no untapped permanent to tap"));
                    };
                    super::restrictions::tap_permanent_for_cost(state, player, id, events)?;
                }
                // CR 118.1 + CR 601.2h + CR 400.3: moving the source to a fixed
                // position in its owner's library is a deterministic cost; the
                // shape is `AbilityCost::is_self_library_position_cost`.
                Effect::PutAtLibraryPosition { position, .. }
                    if cost.is_self_library_position_cost() =>
                {
                    let Some(obj) = state.objects.get(&source_id) else {
                        return Ok(payment_failed(
                            "source not found for put-into-library cost",
                        ));
                    };
                    // CR 118.3 + CR 113.6: the source's own move is payable only
                    // while it is on the battlefield (the parse carries no other
                    // origin; the released origin-dropped Daniels, Temporal Agent
                    // twin is rewritten when its `AbilityDefinition` is decoded,
                    // `LEGACY_ORIGIN_DROPPED_SELF_LIBRARY_COST_2026Q4`), mirroring
                    // the self return-to-hand default zone.
                    if obj.zone != Zone::Battlefield {
                        return Ok(payment_failed(
                            "cannot put source into library: source is not on the battlefield",
                        ));
                    }
                    let PaymentScope::Activation { .. } = scope else {
                        return Ok(payment_failed(
                            "self put-into-library costs are payable only on activation",
                        ));
                    };
                    if let Some(outcome) = move_self_activation_cost(
                        state,
                        player,
                        ZoneMoveRequest::cost(source_id, Zone::Library, source_id)
                            .at_library_position(position.clone()),
                        events,
                    ) {
                        return Ok(outcome);
                    }
                }
                // CR 118.3 + CR 601.2h: the payer chooses these cards through the
                // `PayCostKind::PutIntoLibrary` prompt, whose handler moves them and
                // removes this leg. A dry run answers only that the shape has a payer
                // (`is_payable_in` counts the cards); a real payment that still holds
                // the leg was never answered, so it fails instead of being free.
                Effect::PutAtLibraryPosition { .. }
                    if cost.chosen_cards_to_library_cost().is_some() =>
                {
                    if !matches!(scope, PaymentScope::Activation { .. }) {
                        return Ok(payment_failed(
                            "costs that put chosen cards into the library are payable only on activation",
                        ));
                    }
                    if !dry_run {
                        return Ok(payment_failed(
                            "cards to put into the library were not chosen",
                        ));
                    }
                }
                // CR 118.3 + CR 122.1: the payer chooses this permanent through the
                // `PayCostKind::PutCounters` prompt, whose handler puts the counters
                // on it and removes this leg. As with the library cost above, a dry
                // run answers only that the shape has a payer, and a real payment
                // that still holds the leg fails instead of being free.
                Effect::PutCounter { .. }
                    if cost.counters_on_chosen_permanent_cost().is_some() =>
                {
                    if !matches!(scope, PaymentScope::Activation { .. }) {
                        return Ok(payment_failed(
                            "costs that put counters on a chosen permanent are not payable at resolution",
                        ));
                    }
                    if !dry_run {
                        return Ok(payment_failed(
                            "a permanent to put the counters on was not chosen",
                        ));
                    }
                }
                _ => {
                    return Ok(payment_failed(format!(
                        "Effect-as-cost not yet resolvable: {effect:?}"
                    )));
                }
            }
        }
        AbilityCost::Unimplemented { description } => {
            return Ok(payment_failed(format!(
                "Cost not implemented: {description}"
            )));
        }
        // CR 118.9 + CR 702.62a: a borrowed keyword cost is an alternative cost on
        // the *cast spell*, paid through the casting pipeline's
        // `ExileWithAltCost` / `ExileWithAltAbilityCost` permissions
        // (casting.rs / casting_costs.rs), never as an activation cost paid here.
        // Reaching this arm means a misrouted cost — fail loudly rather than
        // silently no-op.
        AbilityCost::KeywordCostOfCastSpell { .. } => {
            return Ok(payment_failed(
                "Keyword-cost-of-cast-spell is paid by the casting pipeline, not as an \
                 activation cost",
            ));
        }
        // CR 107.14: A player can pay {E} only if they have enough energy.
        // CR 107.3c: Resolve the `QuantityExpr` so dynamic amounts read game
        // state at payment time.
        AbilityCost::PayEnergy { amount } => {
            let amount = u32::try_from(
                resolve_cost_quantity(state, amount, player, source_id, scope).max(0),
            )
            .unwrap_or(0);
            let energy = super::restrictions::energy_available_for_payment(state, player);
            if energy < amount {
                return Ok(payment_failed("Not enough energy"));
            }
            if amount > 0 {
                super::effects::life::apply_final_player_resource_edit(
                    state,
                    player,
                    crate::types::resolved_commands::ResolvedPlayerEdit::Energy {
                        delta: -(amount as i32),
                    },
                )?;
            }
            events.push(GameEvent::EnergyChanged {
                player,
                delta: -(amount as i32),
            });
        }
        // CR 702.21a + CR 122.1 + CR 104.3d: Ward cost paid by giving the
        // paying player counters of a kind (The Serpent Society). No
        // affordability check (see `can_pay_resolution`) — a player may
        // always choose to accept more counters. Routes through
        // `add_player_counter_with_replacement` — not a raw
        // `resolve_and_apply_player_edit` call — so "players can't get
        // counters" replacement effects still apply, mirroring the
        // `EffectCost`/`PutCounter` arm's use of the sibling
        // `effects::counters::add_counter_with_replacement` above. A
        // replacement that PREVENTS the addition (Solemnity) refuses the
        // CHOICE to pay — at activation and on a fresh resolution choice — so
        // Ward's deterrent is never bypassed for free: a player can't choose a
        // cost that silently gives zero counters (CR 614.17b). Once the choice
        // is latched (CR 118.12), a prevention arriving later is an action
        // modified by an effect and the leg completes as paid (CR 118.11);
        // `PaymentScope::prevented_event_refuses_payment` owns that split.
        //
        // CR 614.17b is the rule ("if an event can't happen, a player can't
        // choose to pay a cost that includes that event"). The gate that reaches
        // it is `replacement::mandatory_prevention_applies` (CR 614.17:
        // "some effects state that something can't happen"): a candidate
        // definition on the governing event whose `quantity_modification`
        // is `Prevent` and whose mode is not optional — not a semantic
        // can't-effect test. CR 614.17c is why the CR 616.1
        // ordering step never intervenes: an impossible event "can only be
        // replaced by a self-replacement effect … other replacement and/or
        // prevention effects can't modify or replace it", so
        // `replacement::pipeline_loop` short-circuits it ahead of any CR 616.1
        // prompt. Its `AddCounter` replacement choice — a single optional
        // candidate, or a CR 616.1 ordering — instead returns `NeedsChoice`,
        // parks, and is settled as PAID by
        // `engine_payment_choices::resume_counter_addition_unless_payment`
        // (CR 118.12). Same partition as the `EffectCost`/`PutCounter` cost
        // arm. `resolution_cost_includes_impossible_event` refuses the CHOICE
        // at every site that consumes it, so on a fresh resolution choice this
        // refusal is defense in depth rather than the only gate.
        AbilityCost::GetPlayerCounters {
            counter_kind,
            count,
        } => {
            match super::effects::player_counter::add_player_counter_with_replacement(
                state,
                player,
                player,
                *counter_kind,
                *count,
                // CR 614.16: paying a counter cost is neither a resolving
                // effect nor a replacement — fail closed.
                CounterCause::Other,
                events,
            ) {
                super::effects::player_counter::PlayerCounterAdditionOutcome::Applied => {}
                super::effects::player_counter::PlayerCounterAdditionOutcome::Prevented => {
                    if scope.prevented_event_refuses_payment() {
                        return Ok(payment_failed(
                            "Player-counter cost prevented by a replacement effect",
                        ));
                    }
                }
                super::effects::player_counter::PlayerCounterAdditionOutcome::NeedsChoice => {
                    return Ok(PaymentOutcome::Paused {
                        remaining_cost: None,
                    });
                }
            }
        }
        AbilityCost::PaySpeed { amount } => {
            let amount = resolve_cost_quantity(state, amount, player, source_id, scope);
            let amount = u8::try_from(amount.max(0)).unwrap_or(u8::MAX);
            let current_speed = effective_speed(state, player);
            if amount > current_speed {
                return Ok(payment_failed("Not enough speed"));
            }
            set_speed(state, player, Some(current_speed - amount), events);
        }
        // CR 701.3d: Explicit unattach cost. Legality is pre-gated by
        // `AbilityCost::is_payable`; payment clears both sides of the
        // attachment graph and keeps the Equipment on the battlefield.
        AbilityCost::Unattach => {
            let obj = state.objects.get(&source_id).ok_or_else(|| {
                EngineError::InvalidAction("Source object not found for unattach cost".to_string())
            })?;
            if obj.zone != Zone::Battlefield
                || obj.controller != player
                || !obj
                    .card_types
                    .subtypes
                    .iter()
                    .any(|subtype| subtype == "Equipment")
            {
                return Ok(payment_failed(
                    "Cannot unattach: source is not a controlled battlefield Equipment",
                ));
            }
            if obj.attached_to.is_none() {
                return Ok(payment_failed("Cannot unattach: source is not attached"));
            }
            if let Some(old_target) = super::effects::attach::unattach(state, source_id) {
                events.push(GameEvent::unattached(state, source_id, old_target));
            }
        }
        // CR 606.4: Loyalty abilities use loyalty counter adjustment as their cost.
        // Called after target selection when the ability was initiated interactively.
        // Routes through the single-authority counter resolver so replacement
        // effects (Vorinclex, Doubling Season) can apply per CR 614.1a and
        // obj.loyalty stays in sync with counters[Loyalty] (CR 306.5b).
        AbilityCost::Loyalty { amount } => {
            let amount = *amount;
            match amount.cmp(&0) {
                std::cmp::Ordering::Greater => {
                    if !super::effects::counters::add_counter_with_replacement(
                        state,
                        player,
                        source_id,
                        crate::types::counter::CounterType::Loyalty,
                        amount as u32,
                        // CR 614.16: paying a loyalty cost is neither a
                        // resolving effect nor a replacement — fail closed.
                        CounterCause::Other,
                        events,
                    ) {
                        return Ok(PaymentOutcome::Paused {
                            remaining_cost: None,
                        });
                    }
                }
                std::cmp::Ordering::Less => {
                    let removal = PendingCounterRemoval {
                        object_id: source_id,
                        counter_type: crate::types::counter::CounterType::Loyalty,
                        count: amount.unsigned_abs(),
                    };
                    match pay_counter_cost_removals(
                        state,
                        vec![removal],
                        None,
                        loyalty_counters_removed.as_deref_mut(),
                        events,
                    ) {
                        CounterCostRemovalProgress::Complete => {}
                        CounterCostRemovalProgress::AwaitingReplacementChoice(removal) => {
                            if matches!(scope, PaymentScope::Activation { .. }) {
                                state.pending_cost_move_resume =
                                    Some(PendingCostMoveResume::CounterCostRemovalPayment {
                                        player,
                                        pending: None,
                                        removal: Box::new(removal),
                                        cost_paid_object: None,
                                        completion: PendingCostMoveCompletion::FinishPending,
                                    });
                            }
                            return Ok(PaymentOutcome::Paused {
                                remaining_cost: None,
                            });
                        }
                    }
                }
                std::cmp::Ordering::Equal => {}
            }
        }
        // CR 118.3 + CR 122: Remove-counter cost. The `~` form ("Remove N {type}
        // counters from ~") and the granter form are auto-payable — no
        // player choice is needed, so they land here rather than in an
        // interactive WaitingFor round-trip.
        // Routes through the single-authority counter resolver so replacement
        // effects (Vorinclex, Doubling Season) apply per CR 614.1a and
        // obj.loyalty/obj.defense stay in sync per CR 306.5b / CR 310.4c.
        // Legality (CR 118.3: "can't pay a cost without having the necessary
        // resources") is enforced upstream by `AbilityCost::is_payable` in
        // cost_payability.rs before activation is committed.
        AbilityCost::RemoveCounter {
            count,
            counter_type,
            target:
                target @ (None | Some(TargetFilter::GrantingObject { .. })),
            ..
        } => {
            // CR 201.5a + CR 602.2b + CR 601.2h: a fixed- or ALL-count cost naming the
            // granter involves no choice, so it is paid here like `~`.
            let payer = match target {
                // CR 201.5a + CR 400.7: the granter stamped on the paying ability, while it is that object.
                // First-bound wins across re-donation (cf. `filter.rs` `bound.or(head)`):
                // after a second hop `bound` still names the original granter
                // while the head stamp moved on to the carrier.
                Some(TargetFilter::GrantingObject { bound }) => {
                    match bound
                        .or(scope.granting_object(state, source_id))
                        .filter(|granter| granter.is_current(state))
                    {
                        Some(granter) => granter.object_id,
                        None => return Ok(payment_failed("the granter is gone")),
                    }
                }
                _ => source_id,
            };
            // CR 601.2h: plan the removal before any counter moves. ALL of every
            // type removes each type present; otherwise `CounterMatch::Any`
            // resolves to the concrete type currently present on the payer
            // before the replacement pipeline sees it —
            // `remove_counter_with_replacement` operates on a single concrete
            // kind. `OfType(t)` passes through unchanged.
            let removals: Vec<PendingCounterRemoval> = if *count == REMOVE_COUNTER_COST_ALL
                && matches!(counter_type, crate::types::counter::CounterMatch::Any)
            {
                let mut counters: Vec<_> = state
                    .objects
                    .get(&payer)
                    .map(|obj| {
                        obj.counters(Reader::Ability)
                            .iter()
                            .map(|(ty, count)| (ty.clone(), *count))
                            .collect()
                    })
                    .unwrap_or_default();
                // Issue #4878: `obj.counters` is a default-RandomState HashMap;
                // sort by CounterType so the removal (and any per-type triggers
                // it emits) happen in a deterministic, process-independent order.
                counters.sort_by(|a, b| a.0.cmp(&b.0));
                counters
                    .into_iter()
                    .map(|(counter_type, count)| PendingCounterRemoval {
                        object_id: payer,
                        counter_type,
                        count,
                    })
                    .collect()
            } else {
                super::effects::counters::resolve_counter_match_for_removal(
                    state,
                    payer,
                    counter_type,
                )
                .map(|resolved| {
                    let count = if *count == REMOVE_COUNTER_COST_ALL {
                        state
                            .objects
                            .get(&payer)
                            .and_then(|obj| obj.counters(Reader::Ability).get(&resolved))
                            .copied()
                            .unwrap_or(0)
                    } else {
                        *count
                    };
                    PendingCounterRemoval {
                        object_id: payer,
                        counter_type: resolved,
                        count,
                    }
                })
                .into_iter()
                .collect()
            };
            // CR 602.2b + CR 601.2h + CR 118.3: the activation's effect reads the
            // count actually removed; a resolution-time PayCost has no activation
            // to bind (its ledger is `None`).
            match pay_counter_cost_removals(
                state,
                removals,
                cost_removed_counters,
                loyalty_counters_removed,
                events,
            ) {
                CounterCostRemovalProgress::Complete => {}
                CounterCostRemovalProgress::AwaitingReplacementChoice(removal) => match scope {
                    // CR 601.2h + CR 616.1: the activation pauses until the
                    // replacement choice settles this removal; its caller
                    // attaches the paused payment to this root, whose resume
                    // credits the measured count before anything later is paid.
                    PaymentScope::Activation { .. } => {
                        state.pending_cost_move_resume =
                            Some(PendingCostMoveResume::CounterCostRemovalPayment {
                                player,
                                pending: None,
                                removal: Box::new(removal),
                                cost_paid_object: None,
                                completion: PendingCostMoveCompletion::FinishPending,
                            });
                        return Ok(PaymentOutcome::Paused {
                            remaining_cost: None,
                        });
                    }
                    // CR 118.12: a resolution-time payment keeps no root and no
                    // count; the replacement pipeline owns the paused removal, and
                    // the cost's later planned removals are not made (an accepted
                    // resolution-scope gap: no printed card has a RemoveCounter
                    // replacement).
                    PaymentScope::Resolution { .. } => {}
                    // CR 702.37e: remove-counter costs are outside the supported
                    // turn-face-up set (`supported_for_turn_face_up`), so this is
                    // refused before payment starts.
                    PaymentScope::TurnFaceUp { .. } => {
                        return Ok(payment_failed(
                            "unsupported turn-face-up AbilityCost payment shape",
                        ));
                    }
                },
            }
        }
        // Targeted remove-counter costs are paid by the interactive
        // WaitingFor::RemoveCounterForCost path before automatic cost
        // components resume here. This arm intentionally no-ops so composite
        // activation costs can still pay their remaining automatic pieces.
        AbilityCost::RemoveCounter {
            target: Some(_), ..
        } => {}
        // CR 701.43a: "To exert a permanent, you choose to have it not untap
        // during your next untap step." Paid as part of an activated ability's
        // cost (CR 602.2b; CR 605.3b for mana abilities), so the bookkeeping -
        // exerted status, the CantUntap effect and the `CreatureExerted` event
        // that "whenever you exert" observers read - is the shared
        // `exert::exert_permanent` authority, the same one the attack-cost path
        // uses. The event goes to the caller's `events`; the post-action trigger
        // pipeline (and the mana-ability settle seam) scans it.
        //
        // CR 701.43b: "A permanent can be exerted even if it's not tapped or
        // has already been exerted in a turn." The helper exerts again.
        //
        // CR 701.43c: "An object that isn't on the battlefield can't be
        // exerted." Enforced here so off-battlefield activations (which
        // shouldn't reach this site for Exert costs on permanents) fail
        // loudly rather than creating a dangling effect.
        AbilityCost::Exert => {
            let obj = state.objects.get(&source_id).ok_or_else(|| {
                EngineError::InvalidAction("Source object not found for exert cost".to_string())
            })?;
            if obj.zone != Zone::Battlefield {
                return Ok(payment_failed(
                    "Cannot exert: source is not on the battlefield",
                ));
            }
            super::exert::exert_permanent(
                state,
                source_id,
                player,
                crate::types::events::ExertOrigin::AbilityCost,
                None,
                events,
            )?;
        }
        // CR 118.3 + CR 602.2b + CR 601.2h: Self-return costs such as
        // Recurring Nightmare and Maze's End are automatic once chosen;
        // non-self returns use the WaitingFor::PayCost detour before payment
        // begins.
        AbilityCost::ReturnToHand {
            count,
            filter: Some(TargetFilter::SelfRef),
            from_zone,
        } => {
            if *count != 1 {
                return Ok(payment_failed(
                    "self return-to-hand cost must return exactly one permanent",
                ));
            }
            let Some(obj) = state.objects.get(&source_id) else {
                return Ok(payment_failed("source not found for return-to-hand cost"));
            };
            let expected_zone = from_zone.unwrap_or(Zone::Battlefield);
            if obj.zone != expected_zone {
                return Ok(payment_failed(
                    "cannot return source to hand: source is not in the required zone",
                ));
            }
            let PaymentScope::Activation { .. } = scope
            else {
                unreachable!("self-referential return costs are not payable at resolution")
            };
            if let Some(outcome) =
                move_self_activation_cost(
                state,
                player,
                ZoneMoveRequest::cost(source_id, Zone::Hand, source_id),
                events,
            )
            {
                return Ok(outcome);
            }
        }
        // CR 118.3 + CR 601.2h + CR 406.6: "Exile the top N cards of your
        // library" is a DETERMINISTIC cost — the cards are not chosen, so no
        // interactive detour intercepts it (`find_non_self_exile` matches only
        // hand and graveyard, and `cost_payability::eligible_exile_cost_objects`
        // already treats a library exile cost as top-of-library rather than a
        // choice). Without this arm the cost fell through to the interactive
        // no-op below and was silently treated as paid, so the ability resolved
        // for free (issue #782). Covers Thought Lash, Phyrexian Devourer, Royal
        // Herbalist, Storm Elemental and Whirling Catapult (which exiles two).
        //
        // Activation scope only: resolution-time payment of this shape (Thought
        // Lash's cumulative upkeep) keeps its existing path and remains issue
        // #581's territory.
        AbilityCost::Exile {
            count,
            zone: Some(Zone::Library),
            filter: None,
        } if matches!(scope, PaymentScope::Activation { .. }) => {
            let count = *count as usize;
            let top: Vec<ObjectId> = state
                .players
                .get(player.0 as usize)
                .map(|p| p.library.iter().copied().take(count).collect())
                .unwrap_or_default();
            // CR 118.3: a player can't pay a cost without the resources to pay it.
            if top.len() < count {
                return Ok(payment_failed(
                    "not enough cards in library to exile for cost",
                ));
            }
            crate::game::layers::flush_remote_ability_recipients_before_zone_exit(
                state,
                top.iter().copied(),
            );
            for (index, &card_id) in top.iter().enumerate() {
                match zone_pipeline::move_object_with_prepared_exit_layers(
                    state,
                    ZoneMoveRequest::cost(card_id, Zone::Exile, source_id),
                    events,
                ) {
                    ZoneMoveResult::Done => record_delivered_cost_exile(state, card_id, source_id),
                    ZoneMoveResult::NeedsChoice(choice_player) => {
                        state.pending_cost_move_resume = Some(PendingCostMoveResume::Cast {
                            player,
                            pending: None,
                            chosen: top.clone(),
                            paused_at_index: index,
                            destination: Zone::Exile,
                            library_position: None,
                            completion: PendingCostMoveCompletion::FinishPending,
                            // CR 118.11: this payment pauses BEFORE the
                            // `last_effect_count` write below, so carry the count the
                            // cost called for across the round trip; the completion
                            // publishes it once every leg has settled.
                            requested_cost_count: Some(count as u32),
                            // Library cards never leave the battlefield, so no
                            // CR 603.10a simultaneous-departure group can form.
                            deferred_cost_events: Vec::new(),
                            departure_record_indices: Vec::new(),
                            completed_action: None,
                            departure_snapshots: Vec::new(),
                        });
                        if state.pending_replacement.is_some() {
                            pause_cost_payment_for_replacement_choice(state, choice_player);
                        }
                        return Ok(PaymentOutcome::Paused {
                            remaining_cost: None,
                        });
                    }
                    ZoneMoveResult::NeedsAuraAttachmentChoice => {
                        unreachable!("a cost move to Exile cannot require Aura attachment")
                    }
                }
            }
            // CR 118.11: "The actions performed when paying a cost may be modified
            // by effects. Even if they are ... the cost has still been paid." So the
            // paid count is the count the cost CALLED FOR, not how many objects a
            // replacement let arrive in exile.
            state.last_effect_count = Some(count as i32);
        }
        // CR 702.37e + CR 118.1: Turn-face-up return-to-hand cost (e.g. Fathom Seer).
        AbilityCost::ReturnToHand {
            count,
            filter,
            from_zone,
        } if matches!(scope, PaymentScope::TurnFaceUp { .. }) => {
            let PaymentScope::TurnFaceUp {
                source,
                cost_source,
            } = scope
            else {
                unreachable!()
            };
            let expected_zone = from_zone.unwrap_or(Zone::Battlefield);
            if expected_zone != Zone::Battlefield {
                return Ok(payment_failed(
                    "turn-face-up return-to-hand cost requires cards on the battlefield",
                ));
            }
            let eligible = super::casting::find_eligible_return_to_hand_targets(
                state,
                player,
                source.object_id,
                None,
                filter.as_ref(),
            );
            if (eligible.len() as u32) < *count {
                return Ok(payment_failed(
                    "Not enough eligible permanents to return to hand",
                ));
            }
            state.set_waiting_for(WaitingFor::PayCost {
                player,
                kind: PayCostKind::ReturnToHand,
                choices: eligible,
                count: *count as usize,
                // CR 118.3: the turn-face-up handler requires exactly `count`.
                min_count: *count as usize,
                resume: CostResume::TurnFaceUp {
                    source: *source,
                    cost_source: *cost_source,
                    remaining_cost: None,
                },
            });
            return Ok(PaymentOutcome::Paused {
                remaining_cost: None,
            });
        }
        // CR 702.37e + CR 701.20a/b: Turn-face-up reveal cost (e.g. Krosan Cloudscraper, Voidmage Prodigy).
        AbilityCost::Reveal {
            count,
            filter,
            shared_quality,
        } if matches!(scope, PaymentScope::TurnFaceUp { .. }) =>
        {
            let PaymentScope::TurnFaceUp {
                source,
                cost_source,
            } = scope
            else {
                unreachable!()
            };
            let eligible = match filter {
                Some(f) => super::casting::find_eligible_reveal_targets(
                    state,
                    player,
                    source.object_id,
                    None,
                    f,
                ),
                None => state.players[player.0 as usize]
                    .hand
                    .iter()
                    .copied()
                    .collect(),
            };
            // CR 107.3d: an X in a morph cost is chosen before paying it, but
            // variable non-mana morph costs are not supported yet — the parser
            // and `is_ability_cost_supported_for_morph` decline symbolic counts,
            // so this only ever resolves a fixed count.
            let count = resolve_cost_quantity(state, count, player, source.object_id, scope).max(0)
                as usize;
            if !super::cost_payability::reveal_cost_has_legal_selection(
                state,
                &eligible,
                count,
                shared_quality.as_ref(),
            ) {
                return Ok(payment_failed(
                    "Not enough eligible cards in hand to reveal",
                ));
            }
            state.set_waiting_for(WaitingFor::PayCost {
                player,
                kind: PayCostKind::Reveal {
                    shared_quality: shared_quality.clone(),
                },
                choices: eligible,
                count,
                // CR 118.3: the turn-face-up handler requires exactly `count`.
                min_count: count,
                resume: CostResume::TurnFaceUp {
                    source: *source,
                    cost_source: *cost_source,
                    remaining_cost: None,
                },
            });
            return Ok(PaymentOutcome::Paused {
                remaining_cost: None,
            });
        }
        // Other cost types require interactive resolution and are intercepted
        // before reaching pay_ability_cost, or are not yet auto-payable.
        // CR 117.1 + CR 601.2b: `ExileWithAggregate` (Baron Helmut Zemo's Boast)
        // is paid by the `WaitingFor::PayCost { kind: ExileAggregate }` detour
        // before this resume runs; this arm is an idempotent no-op (mirrors the
        // `CollectEvidence`/`ExileMaterials` interactive-cost arms).
        AbilityCost::Exile { .. }
        | AbilityCost::CollectEvidence { .. }
        | AbilityCost::ExileWithAggregate { .. }
        | AbilityCost::TapCreatures { .. }
        | AbilityCost::ReturnToHand { .. }
        | AbilityCost::Mill { .. }
        | AbilityCost::Reveal { .. }
        // CR 701.3d + CR 601.2h: A non-self unattach cost is paid by the
        // interactive `WaitingFor::PayCost { kind: UnattachFrom }` detour before
        // this resume runs, so this arm is an idempotent no-op (mirrors the
        // non-self Exile/Sacrifice interactive-cost arms).
        | AbilityCost::UnattachFrom { .. } => {}
        AbilityCost::Blight { count } => {
            // CR 601.2g + CR 602.2b: an activation's mana comes first, so its dry
            // run looks at the simulated board again: a creature sacrificed for
            // mana can't take the counters (CR 118.3 + CR 701.68b). Only a spell
            // can announce a blight X. The `BlightChoice` prompt removes this leg,
            // so a real payment that still holds it fails instead of being free.
            if !dry_run
                || !matches!(scope, PaymentScope::Activation { .. })
                || !matches!(count, crate::types::ability::BlightCount::Fixed(n)
                    if super::effects::blight::can_pay_blight(state, player, *n))
            {
                return Ok(payment_failed("Blight requires a creature choice"));
            }
        }
        // CR 614.12a + CR 118.3 + CR 701.4a: resolution-time single-object
        // Behold costs either auto-pay their sole candidate or pause for a
        // selection; the replacement resume continues after that choice.
        AbilityCost::Behold {
            count: 1,
            filter,
            action: crate::types::ability::BeholdCostAction::ChooseOrReveal,
            type_choice: None,
        } if matches!(scope, PaymentScope::Resolution { .. }) => {
            use super::effects::behold::{begin_behold, BeholdStart};
            return Ok(
                match begin_behold(state, player, source_id, filter, events) {
                    BeholdStart::Unavailable => payment_failed("no eligible object to behold"),
                    BeholdStart::Selected => PaymentOutcome::Paid,
                    BeholdStart::Parked => PaymentOutcome::Paused {
                        remaining_cost: None,
                    },
                },
            );
        }
        AbilityCost::Behold { .. } => {}
        AbilityCost::Discard { .. } | AbilityCost::NinjutsuFamily { .. } => {
            // At Activation these shapes are intercepted by the interactive
            // WaitingFor detours before payment is invoked, so passing through
            // to `Paid` is sound. At Resolution there is no interceptor — but
            // none of these shapes is in `supported_at_resolution`, so the
            // structural guard at the top of this function has already refused
            // them with `Failed` (CR 118.3 / CR 601.2h) and this arm is only
            // ever reached at Activation scope.
        }
        // CR 118.12a: `OneOf` (disjunctive unless-cost) is intercepted at
        // `surface_unless_payment` and never reaches an auto-payment site.
        AbilityCost::OneOf { .. } => {
            return Ok(payment_failed(
                "OneOf cost is only valid as an unless-cost and must be \
                 resolved interactively via UnlessPaymentChooseCost",
            ));
        }
        // CR 702.24a: `PerCounter` is expanded into a concrete cost at the
        // unless-payment entry point (Task 6 wires resolution). It must never
        // reach an auto-payment site as-is — the multiplier has to be resolved
        // against the live game state first.
        AbilityCost::PerCounter { .. } => {
            return Ok(payment_failed(
                "PerCounter cost must be expanded against game state before \
                 reaching pay_ability_cost",
            ));
        }
    }
    Ok(PaymentOutcome::Paid)
}

/// CR 601.2f + CR 602.2b: Determine an activating player's explicit
/// half-life cost before the CR 601.2g mana-ability window. The fixed typed
/// cost is also used read-only for offer and early affordability queries.
pub(crate) fn lock_half_life_activation_cost(
    state: &GameState,
    activator: PlayerId,
    source_id: ObjectId,
    cost: &AbilityCost,
) -> Option<AbilityCost> {
    match cost {
        AbilityCost::PayLife {
            amount:
                amount @ QuantityExpr::DivideRounded {
                    inner, divisor: 2, ..
                },
        } if matches!(
            inner.as_ref(),
            QuantityExpr::Ref {
                qty: QuantityRef::LifeTotal {
                    player: PlayerScope::Controller
                }
            }
        ) =>
        {
            Some(AbilityCost::PayLife {
                // CR 119.4b: Zero life remains payable even at zero or negative life.
                amount: QuantityExpr::Fixed {
                    value: resolve_quantity(state, amount, activator, source_id).max(0),
                },
            })
        }
        AbilityCost::Composite { costs } => {
            let mut locked_costs: Option<Vec<AbilityCost>> = None;
            for (index, component) in costs.iter().enumerate() {
                if let Some(locked) =
                    lock_half_life_activation_cost(state, activator, source_id, component)
                {
                    locked_costs
                        .get_or_insert_with(|| costs[..index].to_vec())
                        .push(locked);
                } else if let Some(components) = locked_costs.as_mut() {
                    components.push(component.clone());
                }
            }
            locked_costs.map(|costs| AbilityCost::Composite { costs })
        }
        _ => None,
    }
}

/// CR 118.3 + CR 601.2h: The single payability authority. Returns whether
/// `payer` could pay `cost` right now in the active [`PaymentScope`].
///
/// Activation scope reproduces the aggregate (relocated from
/// `casting::can_pay_ability_cost_now`): the [`AbilityCost::is_payable`]
/// choice-eligibility/resource gate plus a clone-and-dry-run of
/// `pay_ability_cost_inner`, which is the affordability oracle for every
/// deterministic component (including the source's tapped state for `{T}`, and
/// the activation-window mana payment). A *bare* `Waterbend` cost skips the dry
/// run — `is_payable`'s Waterbend arm already routes through
/// `can_pay_cost_after_auto_tap`, and the dry run no-ops the Waterbend arm, so
/// it would be pure waste — but a `Composite` carrying both a Waterbend leg and
/// deterministic legs (e.g. Waterbend's own `{T}` companion cost) is dry-run for
/// those legs. The skip is gated on the bare `Waterbend` *shape*, never on the
/// folded `InteractiveMana` class: the fold returns `InteractiveMana` for any
/// Composite containing a Waterbend leg, so gating on the class would wrongly
/// suppress the dry run that checks the `{T}` leg's tapped-source state.
///
/// Resolution scope answers CR 118.12 payability per `AbilityCost` (relocated
/// from the deleted `effects::pay::can_pay_resolution_ability_cost`): a resource
/// match, plus — for the two counter-placement arms — CR 614.17b event
/// possibility. It is exhaustive with no wildcard so a new `AbilityCost` variant
/// forces a deliberate decision.
pub(crate) fn can_pay(
    state: &GameState,
    payer: PlayerId,
    source_id: ObjectId,
    cost: &AbilityCost,
    scope: &PaymentScope,
) -> bool {
    match scope {
        PaymentScope::Activation {
            ability_index,
            excluded_sources,
            grant_payment,
        } => {
            // Un-card: fail payability if the payer has disabled Un-card spoken actions.
            if cost_requires_unavailable_speech(state, payer, cost) {
                return false;
            }
            // CR 601.2f + CR 602.2b: Judge an offer using the cost that would
            // lock before mana abilities, without committing that lock here.
            let locked = lock_half_life_activation_cost(state, payer, source_id, cost);
            let cost = locked.as_ref().unwrap_or(cost);
            if !cost.is_payable_for_activation(state, payer, source_id, *ability_index) {
                return false;
            }
            // CR 601.2h + CR 602.2b + CR 118.3: a disjunctive leg anywhere in the
            // activation cost is payable iff some branch, substituted into the
            // total cost, passes the same authority. Disjunctions resolve via
            // `ActivationCostOneOfChoice`; `is_payable` alone does not catch
            // tapped-source `{T}` legs (shard-style `OneOf([Composite([Mana, Tap]),
            // …])`), nor sibling mana legs summed with a branch's mana (Camellia's
            // `Composite([Mana {2}, OneOf([Exile, Sacrifice])])`).
            if let Some(branches) = super::casting::find_one_of_cost(cost) {
                // Each branch is judged on `state` as given: a manual activation's
                // CR 601.2g life retry wraps this whole check
                // (`can_pay_ability_cost_now`), so it already runs on that retry's
                // board and must not open a second one here.
                return branches.iter().any(|branch| {
                    super::casting::one_of_branch_payable_in(
                        state,
                        payer,
                        source_id,
                        cost,
                        branch,
                        *ability_index,
                        &super::casting::ActivationLifeWindow::Current,
                    )
                });
            }
            // CR 701.67a: A bare Waterbend cost has no deterministic component
            // to dry-run — its affordability is fully answered by `is_payable`'s
            // auto-tap check above. Gate on the bare `Waterbend` *shape*, not the
            // folded `InteractiveMana` class: the fold reports `InteractiveMana`
            // for any Composite that merely *contains* a Waterbend leg (e.g.
            // "Waterbend {3}, {T}"), and skipping the dry run there would leak
            // the `{T}` leg's tapped-source state — `is_payable`'s Tap arm is
            // unconditionally true. Every other shape (including such a
            // Composite) relies on the relocated A2 simulation guarantee.
            if matches!(cost, AbilityCost::Waterbend { .. }) {
                return true;
            }
            crate::game::perf_counters::record_state_clone_for_legality();
            let mut simulated = state.clone();
            // CR 601.2h: dry-run the authority on a throwaway clone. A `Failed`
            // outcome (insufficient mana, life, …) or an engine error (e.g. a
            // tapped source for a `{T}` cost) means the cost can't be paid.
            let offered_grant =
                super::casting::snapshot_indexed_grant_payment(state, source_id, *ability_index);
            let dry_run_scope = PaymentScope::Activation {
                ability_index: *ability_index,
                excluded_sources,
                grant_payment: grant_payment.or(offered_grant.as_deref()),
            };
            let dry_run_ok = matches!(
                pay_ability_cost_inner(
                    &mut simulated,
                    payer,
                    source_id,
                    cost,
                    &mut Vec::new(),
                    &dry_run_scope,
                    None,
                    None,
                    None,
                    true,
                ),
                Ok(PaymentOutcome::Paid | PaymentOutcome::Paused { .. })
            );
            if !dry_run_ok {
                return false;
            }
            // CR 601.2g + CR 601.2f / CR 602.2b: an activated ability's activation
            // cost is the analog of a spell's mana cost, so the CR 601.2g/601.2h
            // ordering applies. The mana-leg detour in `handle_activate_ability`
            // now pays the mana leg FIRST (opening the CR 601.2g mana-ability
            // window on the INTACT board) and the non-mana battlefield-removal leg
            // LAST. The dry-run above therefore matches the live path exactly —
            // both pay mana on the intact board — so no supplemental
            // remove-then-recheck witness is needed; the former over-approximation
            // is now the correct verdict.
            true
        }
        PaymentScope::Resolution { ability, .. } => can_pay_resolution(state, payer, cost, ability),
        PaymentScope::TurnFaceUp { source, .. } => {
            can_pay_turn_face_up(state, payer, source.object_id, cost, scope)
        }
    }
}

/// CR 702.37e + CR 118.1 + CR 118.3: Whether `payer` can pay `cost` right now
/// to turn `object_id` face up. `scope` is the caller's `PaymentScope::TurnFaceUp`,
/// forwarded to eligibility queries that are scope-aware.
pub(crate) fn can_pay_turn_face_up(
    state: &GameState,
    payer: PlayerId,
    object_id: ObjectId,
    cost: &AbilityCost,
    scope: &PaymentScope,
) -> bool {
    if !supported_for_turn_face_up(cost) {
        return false;
    }
    match cost {
        AbilityCost::Mana { cost } => {
            let cost = super::casting::apply_special_action_cost_reduction(
                state,
                payer,
                crate::types::mana::SpecialAction::TurnFaceUp,
                cost.clone(),
            );
            super::casting::can_pay_special_action_mana_cost_after_auto_tap(
                state,
                payer,
                Some(object_id),
                &cost,
                crate::types::mana::SpecialAction::TurnFaceUp,
                // Live payment carries `ManaAbilityResume::TurnFaceUp`.
                PausedManaPayment::Resumable,
            )
        }
        AbilityCost::ReturnToHand {
            count,
            filter,
            from_zone,
        } => {
            let expected_zone = from_zone.unwrap_or(Zone::Battlefield);
            if expected_zone != Zone::Battlefield {
                return false;
            }
            let eligible = super::casting::find_eligible_return_to_hand_targets(
                state,
                payer,
                object_id,
                None,
                filter.as_ref(),
            );
            (eligible.len() as u32) >= *count
        }
        AbilityCost::Discard {
            count,
            filter,
            selection,
            self_scope,
        } => {
            if self_scope.is_source_card()
                || *selection == crate::types::ability::CardSelectionMode::Random
            {
                return false;
            }
            let count_num = resolve_quantity(state, count, payer, object_id).max(0) as usize;
            let eligible = super::casting::find_eligible_discard_targets(
                state,
                payer,
                object_id,
                None,
                filter.as_ref(),
            );
            eligible.len() >= count_num
        }
        AbilityCost::PayLife { amount } => {
            let amount_num = resolve_quantity(state, amount, payer, object_id).max(0) as u32;
            super::life_costs::can_pay_life_cost(state, payer, amount_num)
        }
        AbilityCost::Sacrifice(cost) => {
            if matches!(cost.target, TargetFilter::SelfRef) {
                return false;
            }
            let Some(count) = cost.requirement.fixed_count() else {
                return false;
            };
            let count = count as usize;
            let eligible = super::casting::find_eligible_sacrifice_targets_for_scope(
                state,
                payer,
                object_id,
                None,
                &cost.target,
                Some(scope),
            );
            eligible.len() >= count
        }
        AbilityCost::Reveal {
            count,
            filter,
            shared_quality,
        } => {
            let eligible = match filter {
                Some(f) => {
                    super::casting::find_eligible_reveal_targets(state, payer, object_id, None, f)
                }
                None => state.players[payer.0 as usize]
                    .hand
                    .iter()
                    .copied()
                    .collect(),
            };
            // CR 107.3d: variable non-mana morph costs are not supported yet and
            // are declined upstream, so this resolves a fixed count.
            let count = super::quantity::resolve_quantity(state, count, payer, object_id).max(0);
            super::cost_payability::reveal_cost_has_legal_selection(
                state,
                &eligible,
                count as usize,
                shared_quality.as_ref(),
            )
        }
        _ => false,
    }
}

/// CR 702.37e: Supported cost shapes for turn-face-up special actions.
/// Delegates to the canonical keyword support predicate.
pub(crate) fn supported_for_turn_face_up(cost: &AbilityCost) -> bool {
    crate::types::keywords::is_ability_cost_supported_for_morph(cost)
}

/// Runtime branch family for the resolution optional-payment prompt.
///
/// Fixed non-self sacrifice is added here before parser admission because its
/// payment is intercepted by the replacement-safe sacrifice continuation
/// rather than executed by [`pay_ability_cost_inner`]. The parser keeps using
/// [`is_direct_resolution_optional_payment_branch`] until the card-facing
/// grammar is enabled in the following change.
pub(crate) fn is_resolution_optional_payment_prompt_branch(cost: &AbilityCost) -> bool {
    is_direct_resolution_optional_payment_branch(cost)
        || matches!(
            cost,
            AbilityCost::Sacrifice(sacrifice)
                if !matches!(sacrifice.target, TargetFilter::SelfRef)
                    && sacrifice.requirement.fixed_count().is_some_and(|count| count > 0)
        )
}

/// CR 702.21a + CR 118.3: Supported shape for a compound *unless* cost. The
/// unless-payment adapter hands a paused payment back to the resume channel the
/// paying source owns, so it settles only a shape whose single mana leg comes
/// before the life legs: the mana leg is then the first component, which means
/// an accepted pause happens before anything else is paid, and a resumed
/// continuation cannot replay a paid prefix. Every printed compound Ward is
/// "{N}, Pay M life."; every other leg (discard, sacrifice, energy) has no
/// resume channel on this path.
fn unless_composite_cost_shape(costs: &[AbilityCost]) -> bool {
    // Fail closed: an empty composite is not a cost the adapter invents a
    // payment for.
    if costs.is_empty() {
        return false;
    }
    let mut mana_seen = false;
    let mut life_seen = false;
    costs.iter().all(|cost| match cost {
        AbilityCost::Mana { .. } if !mana_seen && !life_seen => {
            mana_seen = true;
            true
        }
        AbilityCost::PayLife { .. } => {
            life_seen = true;
            true
        }
        _ => false,
    })
}

/// Whether a leg spends or produces one of the shared resources (mana, life)
/// whose answer can change between legs of the same payment.
fn composite_resource_leg(cost: &AbilityCost) -> bool {
    matches!(
        cost,
        AbilityCost::Mana { .. } | AbilityCost::ManaDynamic { .. } | AbilityCost::PayLife { .. }
    )
}

/// CR 118.3 + CR 118.12: Does this composite's payment need a whole-payment
/// proof instead of per-leg resource answers? Another leg can change the
/// resource a later leg reads: two life legs can each be below the life total
/// while their sum is not, a mana source's own cost can spend life (Mana
/// Confluence), and a mana source can supply life the life leg needs (Pristine
/// Talisman's "{T}: Add {C}. You gain 1 life."). Per-leg answers computed from
/// the original state would then veto a payment the payment authority can
/// complete.
fn composite_needs_joint_proof(costs: &[AbilityCost]) -> bool {
    costs.len() > 1 && costs.iter().any(composite_resource_leg)
}

/// CR 118.3 + CR 118.12: Witness the whole composite on a shadow of the game. The
/// authority pays the legs in sequence, so replaying the identical payment is
/// the only witness that covers an earlier leg spending a later leg's resource.
///
/// `Paid` is a completed proof. `Paused` is a *staged* attempt: the payment can
/// start and a live choice (`WaitingFor`) owns the rest, so a later suffix can
/// still fail. That is sound for ordinary resolution `PayCost`, whose composite
/// transaction restores the pre-payment base on failure, and for the compound
/// Ward caller, which additionally requires a completed proof or a pause that
/// carries the paying source's own resume. A caller without either boundary
/// must not read a paused witness as "affordable".
fn composite_legs_jointly_affordable(
    state: &GameState,
    payer: PlayerId,
    ability: &ResolvedAbility,
    costs: &[AbilityCost],
) -> bool {
    let mut shadow = state.clone();
    let mut events = Vec::new();
    match pay_ability_cost_for_resolution(
        &mut shadow,
        payer,
        &AbilityCost::Composite {
            costs: costs.to_vec(),
        },
        ability,
        &mut events,
    ) {
        Ok(PaymentOutcome::Paid | PaymentOutcome::Paused { .. }) => true,
        Ok(PaymentOutcome::Failed { .. }) | Err(_) => false,
    }
}

/// CR 702.21a + CR 118.3 + CR 118.12: Can `payer` settle this compound unless-cost
/// through the resolution payment authority? This is the unless adapter's single
/// eligibility entry point: shape, affordability (via [`can_pay`], including the
/// authority's joint composite proof), and pause ownership all live here, never
/// at the call site.
///
/// A paused payment is accepted only when the paying source owns the resume
/// (CR 605.3b + CR 616.1). The adapter hands the live prompt back in that case,
/// exactly like the all-mana arm. Any other pause has no resume span on this
/// path, so the cost stays unpaid before any component is spent.
pub(crate) fn can_pay_unless_composite(
    state: &GameState,
    payer: PlayerId,
    ability: &ResolvedAbility,
    cost: &AbilityCost,
) -> bool {
    let AbilityCost::Composite { costs } = cost else {
        return false;
    };
    if !unless_composite_cost_shape(costs) {
        return false;
    }
    if !can_pay(
        state,
        payer,
        ability.source_id,
        cost,
        // CR 614.17b: an unless-payment offer is a fresh choice to pay.
        &PaymentScope::Resolution {
            ability,
            cost_move_root: ResolutionCostMoveRoot::EffectPayCost,
            origin: ResolutionPaymentOrigin::FreshChoice,
        },
    ) {
        return false;
    }
    let mut shadow = state.clone();
    let mut events = Vec::new();
    match pay_ability_cost_for_resolution(&mut shadow, payer, cost, ability, &mut events) {
        Ok(PaymentOutcome::Paid) => true,
        Ok(PaymentOutcome::Paused { .. }) => {
            shadow.pending_cost_move_resume.is_some()
                || shadow.pending_deferred_life_cost_resume.is_some()
                || shadow.pending_triggered_mana_resume.is_some()
        }
        Ok(PaymentOutcome::Failed { .. }) | Err(_) => false,
    }
}

/// CR 614.17b: would a mandatory can't-effect stop this player-counter gain?
fn player_counter_gain_is_prohibited(
    state: &GameState,
    payer: PlayerId,
    counter_kind: crate::types::player::PlayerCounterKind,
    count: u32,
) -> bool {
    super::effects::player_counter::preview_player_counter_addition(
        state,
        payer,
        payer,
        counter_kind,
        count,
        // CR 614.16: this preview projects a cost payment — fail closed.
        CounterCause::Other,
    )
    .is_prohibited()
}

/// CR 614.17b: object-counter sibling, for the `EffectCost`/`PutCounter{SelfRef}` shape.
fn self_counter_placement_is_prohibited(
    state: &GameState,
    payer: PlayerId,
    source_id: ObjectId,
    counter_type: crate::types::counter::CounterType,
    count: u32,
) -> bool {
    state.objects.get(&source_id).is_some_and(|object| {
        super::effects::counters::preview_counter_addition(
            state,
            payer,
            ObjectIncarnationRef::from_object(object),
            counter_type,
            count,
            // CR 614.16: this preview projects a cost payment — fail closed.
            CounterCause::Other,
        )
        .is_some_and(super::effects::counters::CounterAdditionPreview::is_prohibited)
    })
}

/// CR 107.1b: the single clamp of a resolved effect-cost count — counters a
/// counter cost places, or cards a draw cost draws — from its resolved
/// `QuantityExpr` (CR 118.5 + CR 702.24a).
///
/// CR 107.1b: "If a calculation that would determine the result of an effect
/// yields a negative number, zero is used instead, unless that effect doubles,
/// triples, or sets to a specific value a player's life total or the power
/// and/or toughness of a creature or creature card." A counter or card count is
/// in none of those exception classes, so a negative resolved quantity performs
/// ZERO events — never its magnitude, which would turn a cost that performs no
/// event into one that places counters or draws cards the rules never asked for.
///
/// The resolver really can hand this function a negative value: `fold_compose`
/// evaluates `QuantityExpr::Offset` as an unfloored `inner + offset` and
/// `QuantityExpr::Multiply` with a signed factor, so any cost quantity whose
/// dynamic inner falls below its offset arrives here negative. `ClampMin` is
/// the *expression-level* opt-in to the same rule; a cost consumer cannot
/// assume its quantity was built with one.
///
/// `.max(0)` is the clamp every other resolved-quantity consumer in this file
/// uses (`Discard`, `PayLife`, `PayEnergy`, the dynamic generic mana cost).
///
/// Single authority on purpose. The choice-time predicate
/// (`resolution_cost_includes_impossible_event`) and the payment path
/// (`pay_ability_cost_inner`) must preview the SAME count: if they disagree, a
/// count the predicate reads as 0 short-circuits both previews to
/// `Applied { count: 0 }`, the pay branch is offered, and the payment then
/// refuses it — the exact offered-then-rejected defect CR 614.17b forbids. The
/// draw cost's choice-time arm and pay arm share it for the same reason.
fn resolved_cost_count(resolved: i32) -> u32 {
    u32::try_from(resolved.max(0)).unwrap_or(0)
}

/// Who pays a cost's draw legs and how their counts resolve, for the joint
/// CR 121.2b measure ([`draw_legs_are_drawable`]) and the `Draw` pay arm.
#[derive(Clone, Copy)]
enum DrawLegFrame<'a> {
    /// CR 602.2b: an activated ability's (or a face-down permanent's) cost. The
    /// controller and the original controller are both the paying player.
    Activation {
        player: PlayerId,
        source_id: ObjectId,
    },
    /// CR 118.12: a resolution-time payment of `ability`'s cost; its context
    /// refs resolve against the resolving ability (CR 121.3a: Decoy Gambit's
    /// payer has the spell's original controller draw).
    Resolution { ability: &'a ResolvedAbility },
}

impl<'a> DrawLegFrame<'a> {
    fn for_scope(scope: &PaymentScope<'a>, player: PlayerId, source_id: ObjectId) -> Self {
        match scope {
            PaymentScope::Resolution { ability, .. } => Self::Resolution { ability },
            PaymentScope::Activation { .. } | PaymentScope::TurnFaceUp { .. } => {
                Self::Activation { player, source_id }
            }
        }
    }

    /// CR 608.2b + CR 608.2c: the player a draw leg's context ref names, if any.
    fn drawer(self, state: &GameState, target: &TargetFilter) -> Option<PlayerId> {
        match self {
            Self::Activation { player, .. } => Some(player),
            Self::Resolution { ability } => {
                super::effects::resolve_player_for_context_ref(state, ability, target)
            }
        }
    }

    /// CR 107.1b: a draw leg's card count; a negative result is zero.
    fn cards(self, state: &GameState, count: &crate::types::ability::QuantityExpr) -> u32 {
        resolved_cost_count(match self {
            Self::Activation { player, source_id } => {
                resolve_quantity(state, count, player, source_id)
            }
            Self::Resolution { ability } => resolve_quantity_with_targets(state, count, ability),
        })
    }
}

/// CR 614.17b + CR 121.2b: fresh activation admission for a cost's draws —
/// "the player can't pay a cost that includes drawing multiple cards" a
/// can't-draw or per-turn limit forbids. The whole cost's draws are summed per
/// drawer before any leg is paid: paying legs in order would let a first-leg
/// replacement choice (Dredge) pause the payment, and so admit the cost, before
/// its later draw legs are judged. Read by
/// `AbilityCostPayability::is_payable_for_activation`, the gate both the live
/// activation path and `can_pay`'s dry run pass through.
pub(crate) fn activation_draw_legs_are_drawable(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    cost: &AbilityCost,
) -> bool {
    draw_legs_are_drawable(
        state,
        std::slice::from_ref(cost),
        DrawLegFrame::Activation { player, source_id },
    )
}

/// CR 614.17b + CR 121.2b + CR 121.3 + CR 121.3a: true when every drawer can draw the TOTAL its draw legs
/// demand. "The player can't pay a cost that includes drawing multiple cards" under a one-card limit, so the
/// legs of one cost are summed per drawer — keyed on the drawer, never the payer (Decoy Gambit: the payer
/// has the spell's caster draw). Nested `Composite`s are flattened; a `OneOf` is not a draw leg here and is
/// judged by the calling predicate's own `OneOf` arm. A zero total is always
/// drawable (CR 118.5: such a cost includes no draw). The draw-leg counterpart of
/// `cost_payability::discard_legs_jointly_payable`. The single fresh-choice
/// measure for both scopes: the resolution entry gate
/// (`resolution_cost_includes_impossible_event`) and fresh activation admission
/// (`activation_draw_legs_are_drawable`) read it before any leg is paid or prompts.
fn draw_legs_are_drawable(state: &GameState, legs: &[AbilityCost], frame: DrawLegFrame) -> bool {
    // Allocation-free for the common draw-less cost: activation admission reads
    // this for every activatable ability on every legal-action pass.
    let mut totals: Vec<(PlayerId, u32)> = Vec::new();
    for leg in legs {
        accumulate_draw_leg_totals(state, leg, frame, &mut totals);
    }
    totals.iter().all(|&(drawer, total)| {
        super::effects::draw::allowed_draw_count(state, drawer, total) >= total
    })
}

/// CR 121.1: whether `cost` includes a draw leg (nested `Composite`s flattened).
pub(crate) fn cost_includes_draw(cost: &AbilityCost) -> bool {
    match cost {
        AbilityCost::Composite { costs } => costs.iter().any(cost_includes_draw),
        AbilityCost::EffectCost { effect } => matches!(effect.as_ref(), Effect::Draw { .. }),
        _ => false,
    }
}

/// CR 605.3a + CR 117.1d: whether paying `cost` asks for a mana payment
/// (nested costs flattened). The cost predicate behind the unless-payment
/// mana window (`engine_payment_choices::unless_prompt_asks_for_no_mana`).
pub(crate) fn cost_asks_for_mana(cost: &AbilityCost) -> bool {
    match cost {
        AbilityCost::Mana { .. } | AbilityCost::ManaDynamic { .. } => true,
        // CR 701.67a: pays a mana cost, generic legs optionally by tapping.
        AbilityCost::Waterbend { .. } => true,
        // CR 702.49a: ninjutsu's [cost] is paid to activate it; this variant's
        // `mana_cost` is that payment.
        AbilityCost::NinjutsuFamily { .. } => true,
        // CR 118.9: a keyword's mana cost paid instead.
        AbilityCost::KeywordCostOfCastSpell { .. } => true,
        // An unparsed cost keeps the window it had.
        AbilityCost::Unimplemented { .. } => true,
        AbilityCost::Composite { costs } | AbilityCost::OneOf { costs } => {
            costs.iter().any(cost_asks_for_mana)
        }
        // CR 702.24a: [cost] for each counter.
        AbilityCost::PerCounter { base, .. } => cost_asks_for_mana(base),
        // Only `PayCost` carries a payment; every other effect performed as a
        // cost (draws, added mana, counters) asks for none.
        AbilityCost::EffectCost { effect } => {
            matches!(effect.as_ref(), Effect::PayCost { cost, .. } if cost_asks_for_mana(cost))
        }
        AbilityCost::Tap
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
        | AbilityCost::Blight { .. }
        | AbilityCost::Reveal { .. }
        | AbilityCost::Behold { .. }
        | AbilityCost::GetPlayerCounters { .. } => false,
    }
}

/// CR 118.12a: an unless cost paid by choosing exactly one object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SingleChoicePayment<'a> {
    /// CR 701.21a: sacrifice one permanent matching `target`.
    SacrificeOne { target: &'a TargetFilter },
    /// CR 701.9a: discard one chosen card from hand, unfiltered.
    DiscardOneChosen,
}

/// The closed classifier of single-choice unless costs. Every other cost kind
/// is listed explicitly, so a new one fails closed at compile time.
pub(crate) fn single_choice_payment(cost: &AbilityCost) -> Option<SingleChoicePayment<'_>> {
    use crate::types::ability::{CardSelectionMode, DiscardSelfScope, SacrificeCost};
    match cost {
        AbilityCost::Sacrifice(SacrificeCost {
            target,
            requirement,
        }) if requirement.fixed_count() == Some(1) => {
            Some(SingleChoicePayment::SacrificeOne { target })
        }
        AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: CardSelectionMode::Chosen,
            self_scope: DiscardSelfScope::FromHand,
        } => Some(SingleChoicePayment::DiscardOneChosen),
        AbilityCost::Sacrifice(_)
        | AbilityCost::Discard { .. }
        | AbilityCost::OneOf { .. }
        | AbilityCost::Mana { .. }
        | AbilityCost::Composite { .. }
        | AbilityCost::Waterbend { .. }
        | AbilityCost::NinjutsuFamily { .. }
        | AbilityCost::PerCounter { .. }
        | AbilityCost::SayPhrase { .. }
        | AbilityCost::ManaDynamic { .. }
        | AbilityCost::Tap
        | AbilityCost::Untap
        | AbilityCost::Loyalty { .. }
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
        | AbilityCost::EffectCost { .. }
        | AbilityCost::KeywordCostOfCastSpell { .. }
        | AbilityCost::GetPlayerCounters { .. }
        | AbilityCost::Unimplemented { .. } => None,
    }
}

/// CR 118.12a: every branch of an unless cost with its classification, or
/// `None` when any branch is not a single-choice payment. A disjunctive cost
/// ("sacrifices a nonland permanent of their choice or discards a card") is
/// single-choice only when each of its branches is.
pub(crate) fn single_choice_payment_branches(
    cost: &AbilityCost,
) -> Option<Vec<(&AbilityCost, SingleChoicePayment<'_>)>> {
    match cost {
        AbilityCost::OneOf { costs } if !costs.is_empty() => costs
            .iter()
            .map(|branch| single_choice_payment(branch).map(|kind| (branch, kind)))
            .collect(),
        single => single_choice_payment(single).map(|kind| vec![(single, kind)]),
    }
}

/// Adds each context-ref draw leaf under `cost` (nested `Composite`s
/// flattened) to its drawer's running total.
fn accumulate_draw_leg_totals(
    state: &GameState,
    cost: &AbilityCost,
    frame: DrawLegFrame,
    totals: &mut Vec<(PlayerId, u32)>,
) {
    let effect = match cost {
        AbilityCost::Composite { costs } => {
            for leg in costs {
                accumulate_draw_leg_totals(state, leg, frame, totals);
            }
            return;
        }
        AbilityCost::EffectCost { effect } => effect,
        // Non-draw legs are outside the question; their own arms judge them.
        _ => return,
    };
    let Effect::Draw {
        count,
        target: target @ (TargetFilter::Controller | TargetFilter::OriginalController),
    } = effect.as_ref()
    else {
        return;
    };
    // CR 608.2b + CR 608.2c: a drawer reference that names no player demands no draw.
    let Some(drawer) = frame.drawer(state, target) else {
        return;
    };
    let cards = frame.cards(state, count);
    match totals.iter_mut().find(|(player, _)| *player == drawer) {
        Some((_, total)) => *total = total.saturating_add(cards),
        None => totals.push((drawer, cards)),
    }
}

/// CR 614.17b: "If an event can't happen, a player can't choose to pay a cost
/// that includes that event." Answers exactly that, for a resolution-time cost.
///
/// NOT an affordability test. CR 118.3 (resources) is answered by `can_pay`; an
/// unaffordable cost may still legally be CHOSEN, because the unless-payment
/// window exists so the payer can produce the resources (CR 118.2: "the player
/// paying the cost has a chance to activate mana abilities"; CR 117.1d: mana
/// abilities may be activated "whenever a rule or effect asks for a mana
/// payment"). An impossible event admits no such window.
///
/// The verdict comes from the live replacement pipeline
/// (`replacement::pipeline_loop`'s CR 614.17c short-circuit via
/// `mandatory_prevention_applies`), reached through the read-only
/// `preview_*_counter_addition` primitives — never from a per-card test.
pub(crate) fn resolution_cost_includes_impossible_event(
    state: &GameState,
    payer: PlayerId,
    cost: &AbilityCost,
    ability: &ResolvedAbility,
) -> bool {
    use crate::types::ability::Effect;
    match cost {
        // CR 614.17b + CR 702.21a + CR 122.1: Ward's player-counter cost places the event.
        AbilityCost::GetPlayerCounters {
            counter_kind,
            count,
        } => player_counter_gain_is_prohibited(state, payer, *counter_kind, *count),
        // CR 701.68b: an unless payment cannot offer a Blight that has no recipient.
        AbilityCost::Blight { count } => match count {
            crate::types::ability::BlightCount::Fixed(count) => {
                !super::effects::blight::can_pay_blight(state, payer, *count)
            }
            crate::types::ability::BlightCount::AnnouncedX { .. } => true,
        },
        AbilityCost::EffectCost { effect } => match effect.as_ref() {
            // CR 614.17b + CR 702.24a: cumulative upkeep's source-counter effect-cost shape.
            Effect::PutCounter {
                counter_type,
                count,
                target: TargetFilter::SelfRef,
            } => {
                let resolved = resolve_quantity_with_targets(state, count, ability);
                self_counter_placement_is_prohibited(
                    state,
                    payer,
                    ability.source_id,
                    counter_type.clone(),
                    resolved_cost_count(resolved),
                )
            }
            // CR 118.1: producing mana performs no counter placement, so nothing to prohibit.
            Effect::Mana {
                produced: crate::types::ability::ManaProduction::Fixed { .. },
                ..
            } => false,
            // CR 614.17b + CR 121.3 + CR 121.3a: a can't-draw effect refuses the
            // choice to pay a draw cost. The test is keyed on the DRAWER, never on
            // `payer`: CR 121.3a applies the refusal to the player who would draw
            // even when another player makes the choice (Decoy Gambit: the payer is
            // the creature's controller, the drawer is the spell's caster).
            //
            // CR 121.2b: "the player can't pay a cost that includes drawing multiple cards" under a
            // one-card-per-turn limit, so the leaf's count — ONE instruction's size — is measured whole. A
            // `Composite` of legs is measured across all its legs by the `Composite` arm below. This differs from
            // `draw::resolve`'s "up to" doctrine (refuse only when nothing can be drawn): an up-to effect may
            // shrink, a fixed cost cannot.
            //
            // CR 118.5: a zero-card cost includes no draw, so it is never refused.
            Effect::Draw {
                target: TargetFilter::Controller | TargetFilter::OriginalController,
                ..
            } => !draw_legs_are_drawable(
                state,
                std::slice::from_ref(cost),
                DrawLegFrame::Resolution { ability },
            ),
            // `supports_effect_cost_payment` admits exactly the three shapes above
            // (source counters, fixed mana, a context-ref draw) and refuses every
            // other effect-cost shape upstream.
            // CR 614.17b: this arm swallows ANY widening of that predicate, not just a further
            // counter-placing one, so admitting any new effect-cost shape owes a matching arm
            // here in the same change — otherwise the new shape answers "no impossible event"
            // and silently loses this refusal. An `EffectCost { LoseLife }` shape is the nearest
            // example: CR 119.8 ("a cost that involves having that player pay life can't be
            // paid") is the direct analogue, and nothing else catches it, because
            // `can_pay_resolution` reaches that refusal only through `can_pay_life_cost` from its
            // `AbilityCost::PayLife` arm, which an effect-cost never matches.
            _ => false,
        },
        // Prohibition is the De Morgan dual of payability: `can_pay_resolution` answers
        // `Composite` with `.all()` and `OneOf` with `.any()`; this predicate answers them
        // with `.any()` and `.all()`. Copying one arm from the other is a rules bug in
        // whichever direction it is copied.
        // CR 614.17b: every component must be paid, so a cost that INCLUDES an impossible
        // component is itself unchoosable.
        AbilityCost::Composite { costs } => {
            costs
                .iter()
                .any(|c| resolution_cost_includes_impossible_event(state, payer, c, ability))
                // CR 121.2b: draw legs that are each drawable can still exceed a per-turn limit together.
                || !draw_legs_are_drawable(state, costs, DrawLegFrame::Resolution { ability })
        }
        // CR 614.17b + CR 118.12a: exactly one option is paid, so the cost is unchoosable
        // only if EVERY option includes an impossible event.
        // Only the offending index is refused at the pick; whether the WHOLE disjunctive
        // cost is unchoosable is this arm's question — `.all()`, not `.any()`.
        AbilityCost::OneOf { costs } => costs
            .iter()
            .all(|c| resolution_cost_includes_impossible_event(state, payer, c, ability)),
        // CR 702.24a: `expand_per_counter` resolves this into a concrete cost before the
        // predicate is consulted.
        AbilityCost::PerCounter { .. } => false,
        // CR 614.17b + CR 701.21a + CR 701.9a: a sacrifice or discard an
        // opponent's spell or ability asks of a protected payer can't happen
        // (Tamiyo, Collector of Tales; Sigarda, Host of Herons). A sacrifice
        // count is a fixed number or a floor the board must meet, never zero in
        // print, so the cost always includes the event.
        AbilityCost::Sacrifice(_) => crate::game::static_abilities::forced_action_muzzled(
            state,
            ability.cause_controller(),
            payer,
            crate::types::ability::CostCategory::SacrificesPermanent,
        ),
        // CR 701.9a: a discard moves a card. A count that resolves to zero
        // (Perplex's "discards their hand" with an empty hand) moves none, so
        // there is no event to refuse and the payer may still choose to pay.
        AbilityCost::Discard { count, .. } => {
            resolved_cost_count(resolve_quantity_with_targets(state, count, ability)) > 0
                && crate::game::static_abilities::forced_action_muzzled(
                    state,
                    ability.cause_controller(),
                    payer,
                    crate::types::ability::CostCategory::Discards,
                )
        }
        // No event a can't-effect is consulted for is performed while paying any
        // remaining variant.
        AbilityCost::Mana { .. }
        | AbilityCost::ManaDynamic { .. }
        | AbilityCost::Tap
        | AbilityCost::Untap
        | AbilityCost::SayPhrase { .. }
        | AbilityCost::Loyalty { .. }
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
        | AbilityCost::Reveal { .. }
        | AbilityCost::Behold { .. }
        | AbilityCost::Waterbend { .. }
        | AbilityCost::NinjutsuFamily { .. }
        | AbilityCost::KeywordCostOfCastSpell { .. }
        | AbilityCost::Unimplemented { .. } => false,
    }
}

/// CR 118.12a + CR 608.2d + CR 614.17b: whether an unless payment of `cost` may
/// be put to `payer` as a choice: it includes no event that can't happen and no
/// phrase `payer` hasn't opted in to say. The single authority for every place
/// that publishes an unless payment, or a branch of one. Like
/// [`resolution_cost_includes_impossible_event`], it is NOT an affordability test.
///
/// A choice among costs is open when one branch is, whatever closes the others,
/// so the two reasons are judged together on each branch.
pub(crate) fn unless_payment_is_choosable(
    state: &GameState,
    payer: PlayerId,
    cost: &AbilityCost,
    ability: &ResolvedAbility,
) -> bool {
    match cost {
        AbilityCost::OneOf { costs } => costs
            .iter()
            .any(|branch| unless_payment_is_choosable(state, payer, branch, ability)),
        // Every part is paid. The parts are also judged together (CR 121.2b).
        AbilityCost::Composite { costs } => {
            costs
                .iter()
                .all(|part| unless_payment_is_choosable(state, payer, part, ability))
                && !resolution_cost_includes_impossible_event(state, payer, cost, ability)
        }
        _ => {
            !resolution_cost_includes_impossible_event(state, payer, cost, ability)
                && !cost_requires_unavailable_speech(state, payer, cost)
        }
    }
}

/// CR 118.12a + CR 608.2d: the branches of a choice among unless costs that
/// `payer` may choose, in printed order.
pub(crate) fn choosable_unless_branches(
    state: &GameState,
    payer: PlayerId,
    branches: Vec<AbilityCost>,
    ability: &ResolvedAbility,
) -> Vec<AbilityCost> {
    branches
        .into_iter()
        .filter(|branch| unless_payment_is_choosable(state, payer, branch, ability))
        .collect()
}

/// CR 118.3 + CR 118.12: resolution-time payability. A player can't pay a cost
/// without the resources to pay it fully; used as the `Composite` pre-flight so
/// the resolver never commits a sub-cost before discovering a later sub-cost is
/// unpayable. Exhaustive over `AbilityCost`.
///
/// CR 614.17b: the counter-placement arms additionally refuse a cost whose
/// payment includes an event a mandatory can't-effect forbids — impossibility,
/// not affordability. `resolution_cost_includes_impossible_event` owns that
/// question; this function only folds its answer into those two leaves.
fn can_pay_resolution(
    state: &GameState,
    payer: PlayerId,
    cost: &AbilityCost,
    ability: &ResolvedAbility,
) -> bool {
    use crate::types::ability::{CardSelectionMode, DiscardSelfScope};
    match cost {
        // Un-card: saying a phrase needs no resources, only a player who opted in.
        AbilityCost::SayPhrase { .. } => state.un_actions.is_enabled(payer),
        AbilityCost::Mana { cost: mana_cost } => {
            can_pay_effect_mana_cost_after_auto_tap(
                state,
                payer,
                ability.source_id,
                mana_cost,
                PausedManaPayment::Resumable,
            )
        }
        // CR 118.4 + CR 107.3c: Resolve the dynamic generic to a concrete
        // amount, then check mana payability. Dynamic-generic ability costs
        // appear primarily in unless-pay contexts; activation paths normally
        // pre-resolve to `Mana { cost }` upstream.
        AbilityCost::ManaDynamic { printed: Some(_), .. } => false,
        AbilityCost::ManaDynamic { quantity, printed: None } => {
            let amount = resolve_quantity_with_targets(state, quantity, ability);
            let mana = crate::types::mana::ManaCost::generic(amount.max(0) as u32);
            can_pay_effect_mana_cost_after_auto_tap(
                state,
                payer,
                ability.source_id,
                &mana,
                PausedManaPayment::Resumable,
            )
        }
        // CR 119.4: Pay life requires the player's life total to be at least the
        // payment amount (and no CantLoseLife lock).
        AbilityCost::PayLife { amount } => {
            let amount = resolve_quantity_with_targets(state, amount, ability);
            let amount = u32::try_from(amount.max(0)).unwrap_or(0);
            can_pay_life_cost(state, payer, amount)
        }
        // CR 107.14: Pay {E} requires that many energy counters.
        AbilityCost::PayEnergy { amount } => {
            let amount =
                u32::try_from(resolve_quantity_with_targets(state, amount, ability).max(0))
                    .unwrap_or(0);
            state
                .players
                .iter()
                .find(|p| p.id == payer)
                .is_some_and(|p| p.energy >= amount)
        }
        // CR 702.179f: Pay speed requires that much current speed.
        AbilityCost::PaySpeed { amount } => {
            let amount = resolve_quantity_with_targets(state, amount, ability);
            let amount = u8::try_from(amount.max(0)).unwrap_or(u8::MAX);
            effective_speed(state, payer) >= amount
        }
        // CR 701.9: A chosen-from-hand discard requires `count` eligible cards
        // in the payer's hand (matching `filter` if present). This is the only
        // discard shape with a resolution payment arm (`supported_at_resolution`);
        // the source-card discard is an activation-cost shape and falls to the
        // unsupported list below. `random` does not affect affordability — random
        // discard still needs the card count — so it is not constrained here.
        AbilityCost::Discard {
            count,
            filter,
            selection: CardSelectionMode::Chosen,
            self_scope: DiscardSelfScope::FromHand,
        } => {
            let count = u32::try_from(resolve_quantity_with_targets(state, count, ability).max(0))
                .unwrap_or(0) as usize;
            let eligible =
                find_eligible_discard_targets(
                    state,
                    payer,
                    ability.source_id,
                    ability.context.granting_object,
                    filter.as_ref(),
                );
            eligible.len() >= count
        }
        // CR 406.6: Non-self exile cost at resolution time (e.g., The Mimeoplasm's
        // "exile two creature cards from graveyards"). The interactive choice is
        // surfaced via WaitingFor::EffectZoneChoice.
        AbilityCost::Exile {
            count,
            zone,
            filter,
            ..
        } if !matches!(filter, Some(TargetFilter::SelfRef)) => {
            // CR 107.1c: "any number" always admits zero, so it
            // is payable with any eligible set (including an empty one).
            if *count == EXILE_COST_ANY_NUMBER {
                return true;
            }
            let count = *count as usize;
            let effective_zone = zone.unwrap_or(Zone::Graveyard);
            let eligible = find_eligible_exile_targets(
                state,
                payer,
                ability.source_id,
                ability.context.granting_object,
                effective_zone,
                filter.as_ref(),
            );
            eligible.len() >= count
        }
        // CR 614.12a + CR 118.3 + CR 701.4a: a single-object Behold
        // replacement cost is payable only when a matching object exists.
        AbilityCost::Behold {
            count: 1,
            filter,
            action: crate::types::ability::BeholdCostAction::ChooseOrReveal,
            type_choice: None,
        } => !super::casting_costs::eligible_behold_choices(
            state,
            payer,
            ability.source_id,
            filter,
        )
        .is_empty(),
        // CR 118.12 + CR 701.26a: Resolution-time optional tap-creatures costs
        // are payable when enough untapped matching permanents that can become
        // tapped (CR 101.2) can be selected. The concrete selection is surfaced
        // through WaitingFor::PayCost.
        AbilityCost::TapCreatures {
            requirement,
            filter,
            direction,
        } => {
            // CR 805.6: a collective cost is payable when the TEAM-wide
            // eligible set meets the threshold — the same population the
            // payment path gates, so the optional-feasibility probe and the
            // payment gate can never disagree.
            let collective = matches!(
                requirement,
                crate::types::ability::TapCreaturesRequirement::Aggregate { collective: true, .. }
            );
            let eligible = if collective {
                let members = super::topology::team_members(state, payer);
                find_eligible_team_tap_creatures_targets(state, &members, ability, filter)
            } else {
                find_eligible_tap_creatures_targets(state, payer, ability, filter, *direction)
            };
            match requirement {
                crate::types::ability::TapCreaturesRequirement::Count { count } => {
                    eligible.len() >= *count as usize
                }
                crate::types::ability::TapCreaturesRequirement::ResolutionX
                | crate::types::ability::TapCreaturesRequirement::AnyNumber => true,
                crate::types::ability::TapCreaturesRequirement::AnnouncedX => false,
                crate::types::ability::TapCreaturesRequirement::Aggregate {
                    stat,
                    comparator,
                    value,
                    ..
                } => {
                    let aggregate = crate::types::ability::TapCreaturesAggregate {
                        stat: *stat,
                        comparator: *comparator,
                        value: *value,
                    };
                    let total_positive_power =
                        super::casting_costs::tap_creatures_total_power(state, &eligible);
                    aggregate.satisfied_by(total_positive_power)
                }
            }
        }
        // CR 118.3: fixed non-self sacrifice is payable only when the complete
        // controlled matching set can be selected at resolution.
        AbilityCost::Sacrifice(cost)
            if !matches!(cost.target, TargetFilter::SelfRef)
                && cost.requirement.fixed_count().is_some() =>
        {
            let eligible = super::casting::find_eligible_sacrifice_targets(
                state,
                payer,
                ability.source_id,
                ability.context.granting_object,
                &cost.target,
            );
            cost.requirement
                .fixed_count()
                .is_some_and(|count| eligible.len() >= count as usize)
        }
        // CR 117 + CR 118.3: Composite is payable iff every sub-cost is payable
        // AND its chosen hand-discard legs are jointly payable (CR 601.2h: one
        // physical card cannot satisfy two legs, so a per-leg check alone would
        // let the first leg pay and the second fail — a partial payment).
        // CR 614.17b + CR 121.2b: draw legs are likewise judged jointly per drawer, keeping this payability
        // authority consistent with `resolution_cost_includes_impossible_event` (the top-level
        // `Effect::PayCost` `Composite` is refused at the authority's fresh entry, because its pay.rs
        // pre-gate is bypassed under payment-transaction replay).
        AbilityCost::Composite { costs } => {
            let jointly_proven = composite_needs_joint_proof(costs);
            // CR 118.3: when legs share a resource, their original-state answers
            // cannot veto the whole payment — an earlier leg can supply what a
            // later one needs (life gained while funding mana, mana produced by
            // an earlier leg). The whole-payment witness answers those leaves;
            // every leg that uses up a chosen object is still checked per leg.
            let leaves_payable = costs.iter().all(|cost| {
                (jointly_proven && composite_resource_leg(cost))
                    || can_pay_resolution(state, payer, cost, ability)
            });
            leaves_payable
                && super::cost_payability::discard_legs_jointly_payable(
                    state,
                    payer,
                    ability.source_id,
                    ability.context.granting_object,
                    costs,
                )
                && draw_legs_are_drawable(state, costs, DrawLegFrame::Resolution { ability })
                && (!jointly_proven
                    || composite_legs_jointly_affordable(state, payer, ability, costs))
        }
        // CR 118.12a: Disjunctive — payable iff any sub-cost is payable. The
        // choice is made interactively via `UnlessPaymentChooseCost`; the
        // unconditional pre-flight check only needs at least one branch.
        AbilityCost::OneOf { costs } => costs
            .iter()
            .any(|cost| can_pay_resolution(state, payer, cost, ability)),
        // CR 118.3 + CR 104.3d: no RESOURCE limit on giving yourself counters — the
        // ten-or-more poison loss condition is a state-based action, not a
        // payment-time affordability gate.
        // CR 614.17b: the one bar is a mandatory can't-effect on the counter
        // placement, which `resolution_cost_includes_impossible_event` answers.
        AbilityCost::GetPlayerCounters {
            counter_kind,
            count,
        } => !player_counter_gain_is_prohibited(state, payer, *counter_kind, *count),
        // CR 118.3: every deterministic effect-cost payment admitted by the shared
        // support predicate has the resources to be paid; its resolver handles any
        // replacement effects while paying it.
        // CR 614.17b: it is offerable only if paying it does not require an event a
        // mandatory can't-effect forbids.
        AbilityCost::EffectCost { .. } if cost.supports_effect_cost_payment() => {
            !resolution_cost_includes_impossible_event(state, payer, cost, ability)
        }
        // Variants below have no resolution-time payment arm
        // (`supported_at_resolution` is the shared membership authority).
        // Refusing here is the conservative affordability answer (treat as
        // "can't pay" → `cost_payment_failed_flag` → the effect's didn't-pay
        // branch, per CR 118.12). The structural guard at the top of
        // `pay_ability_cost_inner` backs this up: a shape that slips past this
        // pre-gate returns `Failed`, never a silent `Paid` and never an
        // unintended execution.
        //
        // The source-card / non-chosen `Discard` shapes land here (only the
        // chosen-from-hand discard above has a resolution arm).
        //
        // CR 702.24a: `PerCounter` is expanded into a concrete cost at the
        // unless-payment entry point; the resolved base is what gets
        // payability-checked. The wrapper itself is not a direct resolution-time
        // cost, so refusing here keeps the effect proceeding pre-expansion.
        AbilityCost::Discard { .. }
        | AbilityCost::Tap
        | AbilityCost::Untap
        | AbilityCost::Unattach
        // CR 701.3d: an unattach-from cost is an activation cost, not a
        // resolution-time cost; refuse here like the unit `Unattach`.
        | AbilityCost::UnattachFrom { .. }
        | AbilityCost::Loyalty { .. }
        | AbilityCost::Sacrifice(_)
        | AbilityCost::Exile { .. }
        | AbilityCost::ExileMaterials { .. }
        | AbilityCost::CollectEvidence { .. }
        // CR 117.1: `ExileWithAggregate` is paid at activation, not resolution.
        | AbilityCost::ExileWithAggregate { .. }
        | AbilityCost::RemoveCounter { .. }
        | AbilityCost::ReturnToHand { .. }
        | AbilityCost::Mill { .. }
        | AbilityCost::Exert
        | AbilityCost::Blight { .. }
        | AbilityCost::Reveal { .. }
        | AbilityCost::Behold { .. }
        | AbilityCost::Waterbend { .. }
        | AbilityCost::NinjutsuFamily { .. }
        | AbilityCost::EffectCost { .. }
        | AbilityCost::PerCounter { .. }
        // CR 118.9: borrowed keyword cost — paid by the casting pipeline, not a
        // direct resolution-time cost.
        | AbilityCost::KeywordCostOfCastSpell { .. }
        | AbilityCost::Unimplemented { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::filter::matches_target_filter;
    use crate::game::layers::evaluate_layers;
    use crate::game::restrictions::object_cant_tap;
    use crate::game::scenario::GameScenario;
    use crate::types::ability::{
        BeholdCostAction, CardSelectionMode, CostObjectCount, DiscardSelfScope, Effect,
        ManaContribution, ManaProduction, NinjutsuVariant, QuantityExpr, SacrificeCost,
        TapCreaturesRequirement, TapCreaturesSelectionMode,
    };
    use crate::types::counter::{CounterMatch, CounterType};
    use crate::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType};
    use crate::types::player::PlayerCounterKind;

    const P0: PlayerId = PlayerId(0);
    const P1: PlayerId = PlayerId(1);

    /// Un-card: an activation whose cost is a spoken phrase is unpayable for a
    /// player who has not opted in, and the dry run emits no event.
    #[test]
    fn say_phrase_activation_requires_un_actions_opt_in() {
        let mut scenario = GameScenario::new();
        let source = scenario
            .add_enchantment_from_oracle(P0, "Phrase Source", "Flying")
            .id();
        let mut runner = scenario.build();
        let cost = AbilityCost::say_phrase("Gotcha!");
        let excluded = HashSet::new();
        let scope = PaymentScope::Activation {
            excluded_sources: &excluded,
            ability_index: None,
            grant_payment: None,
        };
        assert!(
            !can_pay(runner.state(), P0, source, &cost, &scope),
            "opted-out player cannot pay a say-it activation cost"
        );
        runner.state_mut().un_actions.set_enabled(P0, true);
        assert!(
            can_pay(runner.state(), P0, source, &cost, &scope),
            "reach guard: opted-in player can pay"
        );
    }

    fn unless_test_ability() -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 7 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            P0,
        )
    }

    /// CR 702.21a + CR 118.3: the compound unless-cost shape is one mana leg
    /// followed by life legs. These test the shape predicate directly, with a
    /// zero-mana leg so an authority payment would otherwise succeed — removing
    /// the guard is observable.
    #[test]
    fn unless_composite_cost_shape_accepts_the_printed_ward_shape() {
        let costs = vec![
            AbilityCost::Mana {
                cost: ManaCost::generic(2),
            },
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 },
            },
        ];
        assert!(unless_composite_cost_shape(&costs));
    }

    /// A life leg ahead of a mana leg is refused even though it would be
    /// payable. No printed card orders a compound Ward that way; the nearest
    /// printed shape is Captain Howler, Sea Scourge's "Ward—{2}, Pay 2 life."
    /// (covered end to end in
    /// `tests/integration/compound_ward_cost_pays_every_part.rs`).
    #[test]
    fn unless_composite_cost_shape_refuses_life_before_mana() {
        let costs = vec![
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 },
            },
            AbilityCost::Mana {
                cost: ManaCost::zero(),
            },
        ];
        assert!(!unless_composite_cost_shape(&costs));
    }

    /// A second mana leg is refused: a paused mana source resumes from the whole
    /// unless cost, which would replay an already-paid prefix. Synthetic shape:
    /// no printed compound Ward carries two mana legs.
    #[test]
    fn unless_composite_cost_shape_refuses_a_second_mana_leg() {
        let costs = vec![
            AbilityCost::Mana {
                cost: ManaCost::generic(1),
            },
            AbilityCost::Mana {
                cost: ManaCost::generic(1),
            },
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 1 },
            },
        ];
        assert!(!unless_composite_cost_shape(&costs));
    }

    /// A leg this adapter cannot finish (a discard) refuses the whole cost.
    /// Synthetic shape: no printed compound Ward mixes a discard with another
    /// leg; the nearest printed discard ward is Arna Kennerüd, Skycaptain's
    /// "Ward—Discard a card."
    #[test]
    fn unless_composite_cost_shape_refuses_an_unsupported_leg() {
        let costs = vec![
            AbilityCost::Mana {
                cost: ManaCost::zero(),
            },
            AbilityCost::Discard {
                count: QuantityExpr::Fixed { value: 1 },
                filter: None,
                selection: CardSelectionMode::Chosen,
                self_scope: DiscardSelfScope::FromHand,
            },
        ];
        assert!(!unless_composite_cost_shape(&costs));
        assert!(!unless_composite_cost_shape(&[]));
    }

    /// CR 702.21a + CR 118.3: a payable mana-then-life composite is admitted,
    /// and the eligibility witness spends nothing live.
    #[test]
    fn can_pay_unless_composite_accepts_a_payable_shape() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        let ability = unless_test_ability();
        let cost = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::zero(),
                },
                AbilityCost::PayLife {
                    amount: QuantityExpr::Fixed { value: 2 },
                },
            ],
        };
        assert!(can_pay_unless_composite(&state, P0, &ability, &cost));
        assert_eq!(
            state.players[0].life, 20,
            "the eligibility witness must not spend the live life total"
        );
    }

    /// CR 118.3: an unaffordable life leg refuses the whole cost.
    #[test]
    fn can_pay_unless_composite_refuses_an_unaffordable_life_leg() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 1;
        let ability = unless_test_ability();
        let cost = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::zero(),
                },
                AbilityCost::PayLife {
                    amount: QuantityExpr::Fixed { value: 2 },
                },
            ],
        };
        assert!(!can_pay_unless_composite(&state, P0, &ability, &cost));
        assert_eq!(state.players[0].life, 1, "the live life total is untouched");
    }

    /// CR 118.3: per-leg life checks understate a composite — two life legs each
    /// below the life total can still exceed it together.
    #[test]
    fn can_pay_resolution_composite_requires_life_legs_to_be_jointly_affordable() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 6;
        let ability = unless_test_ability();
        let cost = AbilityCost::Composite {
            costs: vec![
                AbilityCost::PayLife {
                    amount: QuantityExpr::Fixed { value: 3 },
                },
                AbilityCost::PayLife {
                    amount: QuantityExpr::Fixed { value: 5 },
                },
            ],
        };
        let scope = PaymentScope::Resolution {
            ability: &ability,
            cost_move_root: ResolutionCostMoveRoot::EffectPayCost,
            origin: ResolutionPaymentOrigin::FreshChoice,
        };
        assert!(
            !can_pay(&state, P0, ObjectId(100), &cost, &scope),
            "6 life cannot pay 3 and 5 life legs"
        );
        state.players[0].life = 10;
        assert!(
            can_pay(&state, P0, ObjectId(100), &cost, &scope),
            "reach guard: 10 life pays the same composite"
        );
    }

    #[test]
    fn half_life_activation_lock_fixes_only_explicit_typed_leaf() {
        let mut scenario = GameScenario::new();
        scenario.with_life(P0, 7);
        let source = scenario
            .add_enchantment_from_oracle(
                P0,
                "Lurking Evil",
                "Pay half your life, rounded up: This enchantment becomes a 4/4 Phyrexian Horror creature with flying.",
            )
            .id();
        let mut runner = scenario.build();
        let amount = |rounding| QuantityExpr::DivideRounded {
            inner: Box::new(QuantityExpr::Ref {
                qty: QuantityRef::LifeTotal {
                    player: PlayerScope::Controller,
                },
            }),
            divisor: 2,
            rounding,
        };
        let composite = AbilityCost::Composite {
            costs: vec![
                AbilityCost::PayLife {
                    amount: amount(crate::types::ability::RoundingMode::Up),
                },
                AbilityCost::Tap,
            ],
        };
        let locked =
            lock_half_life_activation_cost(runner.state(), P0, source, &composite).unwrap();
        assert!(matches!(
            &locked,
            AbilityCost::Composite { costs } if matches!(
                costs.as_slice(),
                [AbilityCost::PayLife { amount: QuantityExpr::Fixed { value: 4 } }, AbilityCost::Tap]
            )
        ));

        runner.state_mut().players[P0.0 as usize].life = 5;
        assert!(lock_half_life_activation_cost(runner.state(), P0, source, &locked).is_none());
        let fixed = AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: 4 },
        };
        let excluded = HashSet::new();
        let scope = PaymentScope::Activation {
            excluded_sources: &excluded,
            ability_index: Some(0),
            grant_payment: None,
        };
        assert!(can_pay(runner.state(), P0, source, &fixed, &scope));
        runner.state_mut().players[P0.0 as usize].life = 3;
        assert!(!can_pay(runner.state(), P0, source, &fixed, &scope));
        runner.state_mut().players[P0.0 as usize].life = 5;
        assert!(matches!(
            lock_half_life_activation_cost(
                runner.state(),
                P0,
                source,
                &AbilityCost::PayLife {
                    amount: amount(crate::types::ability::RoundingMode::Down),
                },
            ),
            Some(AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 }
            })
        ));
        for (life, expected) in [(0, 0), (-2, 0), (1, 1)] {
            runner.state_mut().players[P0.0 as usize].life = life;
            assert!(matches!(
                lock_half_life_activation_cost(
                    runner.state(),
                    P0,
                    source,
                    &AbilityCost::PayLife {
                        amount: amount(crate::types::ability::RoundingMode::Up),
                    },
                ),
                Some(AbilityCost::PayLife { amount: QuantityExpr::Fixed { value } }) if value == expected
            ));
        }
        assert!(lock_half_life_activation_cost(
            runner.state(),
            P0,
            source,
            &AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 }
            }
        )
        .is_none());
        assert!(lock_half_life_activation_cost(
            runner.state(),
            P0,
            source,
            &AbilityCost::Mana {
                cost: ManaCost::NoCost,
            }
        )
        .is_none());
    }

    #[test]
    fn direct_resolution_executor_does_not_support_non_self_sacrifice() {
        let cost = AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::Any, 1));
        assert!(!supported_at_resolution(&cost));
    }

    fn mana_cost_of(generic: u32) -> AbilityCost {
        AbilityCost::Mana {
            cost: ManaCost::generic(generic),
        }
    }

    fn sacrifice_one() -> AbilityCost {
        AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::Any, 1))
    }

    fn discard_one() -> AbilityCost {
        AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: CardSelectionMode::Chosen,
            self_scope: DiscardSelfScope::FromHand,
        }
    }

    fn pay_life(amount: i32) -> AbilityCost {
        AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: amount },
        }
    }

    /// CR 118.12a: the single-choice classifier admits exactly the one-object
    /// sacrifice and the one unfiltered chosen discard.
    #[test]
    fn single_choice_payment_classifies_one_object_costs() {
        assert_eq!(
            single_choice_payment(&sacrifice_one()),
            Some(SingleChoicePayment::SacrificeOne {
                target: &TargetFilter::Any
            })
        );
        assert_eq!(
            single_choice_payment(&discard_one()),
            Some(SingleChoicePayment::DiscardOneChosen)
        );
        let sacrifice_two = AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::Any, 2));
        assert_eq!(single_choice_payment(&sacrifice_two), None);
        let filtered_discard = AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: Some(TargetFilter::Any),
            selection: CardSelectionMode::Chosen,
            self_scope: DiscardSelfScope::FromHand,
        };
        assert_eq!(single_choice_payment(&filtered_discard), None);
        assert_eq!(single_choice_payment(&pay_life(2)), None);
        let one_of = AbilityCost::OneOf {
            costs: vec![sacrifice_one(), discard_one()],
        };
        assert_eq!(
            single_choice_payment_branches(&one_of).map(|branches| branches.len()),
            Some(2)
        );
        let mixed = AbilityCost::OneOf {
            costs: vec![sacrifice_one(), pay_life(2)],
        };
        assert!(single_choice_payment_branches(&mixed).is_none());
    }

    fn pay_cost_effect(cost: AbilityCost) -> AbilityCost {
        AbilityCost::EffectCost {
            effect: Box::new(Effect::PayCost {
                cost,
                scale: None,
                payer: TargetFilter::Controller,
            }),
        }
    }

    /// Braid of Fire's "Cumulative upkeep—Add {R}.": a cost that adds mana.
    fn add_red_mana() -> AbilityCost {
        AbilityCost::EffectCost {
            effect: Box::new(Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![ManaColor::Red],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            }),
        }
    }

    fn per_age_counter(base: AbilityCost) -> AbilityCost {
        AbilityCost::PerCounter {
            counter: CounterType::Age,
            target: TargetFilter::SelfRef,
            base: Box::new(base),
        }
    }

    /// CR 605.3a + CR 117.1d: every cost that includes a mana payment asks for
    /// mana, nested or not. A {0} mana payment is still a mana payment, and an
    /// unparsed cost keeps the window it had.
    #[test]
    fn cost_asks_for_mana_is_true_for_every_mana_payment() {
        assert!(
            !cost_asks_for_mana(&sacrifice_one()),
            "sanity: a sacrifice asks for no mana"
        );
        let mana_payments = [
            mana_cost_of(1),
            AbilityCost::Mana {
                cost: ManaCost::zero(),
            },
            AbilityCost::ManaDynamic {
                printed: None,
                quantity: QuantityExpr::Fixed { value: 2 },
            },
            // CR 701.67a: waterbend pays a mana cost.
            AbilityCost::Waterbend {
                cost: ManaCost::generic(2),
            },
            // CR 702.49a: ninjutsu's [cost] is a mana payment.
            AbilityCost::NinjutsuFamily {
                variant: NinjutsuVariant::Ninjutsu,
                mana_cost: ManaCost::generic(1),
            },
            // CR 118.9: a keyword's mana cost paid instead.
            AbilityCost::KeywordCostOfCastSpell {
                keyword: crate::types::keywords::KeywordKind::Suspend,
            },
            AbilityCost::Unimplemented {
                description: "unparsed".to_string(),
            },
            pay_cost_effect(mana_cost_of(1)),
            AbilityCost::Composite {
                costs: vec![draw_effect_cost(1), mana_cost_of(1)],
            },
            AbilityCost::OneOf {
                costs: vec![sacrifice_one(), mana_cost_of(1)],
            },
            // CR 702.24a: Mystic Remora's "Cumulative upkeep {1}".
            per_age_counter(mana_cost_of(1)),
        ];
        for cost in &mana_payments {
            assert!(cost_asks_for_mana(cost), "{cost:?} asks for mana");
        }
    }

    /// CR 605.3a + CR 117.1d: a cost with no mana payment anywhere in it asks
    /// for no mana: sacrifices, discards, life, taps, phrases, counters, draws,
    /// and a cost that adds mana rather than paying it (Braid of Fire).
    #[test]
    fn cost_asks_for_mana_is_false_for_every_manaless_cost() {
        assert!(
            cost_asks_for_mana(&mana_cost_of(1)),
            "sanity: a {{1}} payment asks for mana"
        );
        let manaless = [
            sacrifice_one(),
            discard_one(),
            pay_life(2),
            AbilityCost::Tap,
            AbilityCost::say_phrase("Gotcha!"),
            AbilityCost::GetPlayerCounters {
                counter_kind: PlayerCounterKind::Poison,
                count: 5,
            },
            draw_effect_cost(1),
            add_red_mana(),
            per_age_counter(add_red_mana()),
            pay_cost_effect(pay_life(2)),
            AbilityCost::Composite {
                costs: vec![draw_effect_cost(1), draw_effect_cost(1)],
            },
            AbilityCost::Composite { costs: vec![] },
            // Rottenmouth Viper's "sacrifices a nonland permanent of their
            // choice or discards a card".
            AbilityCost::OneOf {
                costs: vec![sacrifice_one(), discard_one()],
            },
            per_age_counter(sacrifice_one()),
        ];
        for cost in &manaless {
            assert!(!cost_asks_for_mana(cost), "{cost:?} asks for no mana");
        }
    }

    /// Build one representative value for EVERY `AbilityCost` variant via an
    /// exhaustive `match` over a tag enum. The `match` has no wildcard, so a new
    /// `AbilityCost` variant forces a compile error here — the lockstep gate
    /// (plan §5 / risk R5): a new payable resource must be given a
    /// `supported_at_resolution` answer and payable through `pay_cost` before
    /// this test compiles.
    fn sample_for(tag: &AbilityCost) -> AbilityCost {
        let life = QuantityExpr::Fixed { value: 1 };
        match tag {
            AbilityCost::Mana { .. } => AbilityCost::Mana {
                cost: ManaCost::NoCost,
            },
            AbilityCost::ManaDynamic { .. } => AbilityCost::ManaDynamic {
                printed: None,
                quantity: life.clone(),
            },
            AbilityCost::Tap => AbilityCost::Tap,
            AbilityCost::Untap => AbilityCost::Untap,
            AbilityCost::SayPhrase { .. } => AbilityCost::say_phrase("Gotcha!"),
            AbilityCost::Loyalty { .. } => AbilityCost::Loyalty { amount: 1 },
            AbilityCost::Sacrifice(_) => {
                AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1))
            }
            AbilityCost::PayLife { .. } => AbilityCost::PayLife {
                amount: life.clone(),
            },
            AbilityCost::Discard { .. } => AbilityCost::Discard {
                count: life.clone(),
                filter: None,
                selection: CardSelectionMode::Chosen,
                self_scope: DiscardSelfScope::FromHand,
            },
            AbilityCost::Exile { .. } => AbilityCost::Exile {
                count: 1,
                zone: None,
                filter: Some(TargetFilter::SelfRef),
            },
            AbilityCost::ExileMaterials { .. } => AbilityCost::ExileMaterials {
                materials: TargetFilter::Any,
                count: CostObjectCount::default(),
            },
            AbilityCost::CollectEvidence { .. } => AbilityCost::CollectEvidence { amount: 1 },
            AbilityCost::ExileWithAggregate { .. } => AbilityCost::ExileWithAggregate {
                filter: TargetFilter::Any,
                function: crate::types::ability::AggregateFunction::Sum,
                property: crate::types::ability::ObjectProperty::ManaSymbolCount(
                    crate::types::mana::ManaColor::Black,
                ),
                comparator: crate::types::ability::Comparator::GE,
                value: 1,
                zone: Zone::Graveyard,
            },
            AbilityCost::TapCreatures { .. } => AbilityCost::TapCreatures {
                requirement: TapCreaturesRequirement::count(1),
                filter: TargetFilter::Any,
                direction: TapStateChange::Tap,
            },
            AbilityCost::RemoveCounter { .. } => AbilityCost::RemoveCounter {
                count: 1,
                counter_type: CounterMatch::OfType(CounterType::Generic("charge".to_string())),
                target: None,
                selection: Default::default(),
            },
            AbilityCost::PayEnergy { .. } => AbilityCost::PayEnergy {
                amount: life.clone(),
            },
            AbilityCost::PaySpeed { .. } => AbilityCost::PaySpeed {
                amount: life.clone(),
            },
            AbilityCost::ReturnToHand { .. } => AbilityCost::ReturnToHand {
                count: 1,
                filter: None,
                from_zone: None,
            },
            AbilityCost::Unattach => AbilityCost::Unattach,
            AbilityCost::UnattachFrom { .. } => AbilityCost::UnattachFrom {
                filter: TargetFilter::Any,
                count: 1,
            },
            AbilityCost::Mill { .. } => AbilityCost::Mill { count: 1 },
            AbilityCost::Exert => AbilityCost::Exert,
            AbilityCost::Blight { .. } => AbilityCost::Blight {
                count: crate::types::ability::BlightCount::Fixed(1),
            },
            AbilityCost::Reveal { .. } => AbilityCost::Reveal {
                count: QuantityExpr::Fixed { value: 1 },
                filter: None,
                shared_quality: None,
            },
            AbilityCost::Behold { .. } => AbilityCost::Behold {
                count: 1,
                filter: TargetFilter::Any,
                action: BeholdCostAction::ChooseOrReveal,
                type_choice: None,
            },
            AbilityCost::Composite { .. } => AbilityCost::Composite {
                costs: vec![AbilityCost::Tap, AbilityCost::PayLife { amount: life }],
            },
            AbilityCost::OneOf { .. } => AbilityCost::OneOf {
                costs: vec![AbilityCost::Tap],
            },
            AbilityCost::Waterbend { .. } => AbilityCost::Waterbend {
                cost: ManaCost::generic(1),
            },
            AbilityCost::NinjutsuFamily { .. } => AbilityCost::NinjutsuFamily {
                variant: NinjutsuVariant::Ninjutsu,
                mana_cost: ManaCost::generic(1),
            },
            AbilityCost::EffectCost { .. } => AbilityCost::EffectCost {
                effect: Box::new(Effect::PutCounter {
                    counter_type: CounterType::Plus1Plus1,
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::SelfRef,
                }),
            },
            AbilityCost::PerCounter { .. } => AbilityCost::PerCounter {
                counter: CounterType::Age,
                target: TargetFilter::SelfRef,
                base: Box::new(AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                }),
            },
            AbilityCost::KeywordCostOfCastSpell { .. } => AbilityCost::KeywordCostOfCastSpell {
                keyword: crate::types::keywords::KeywordKind::Suspend,
            },
            AbilityCost::GetPlayerCounters { .. } => AbilityCost::GetPlayerCounters {
                counter_kind: crate::types::player::PlayerCounterKind::Poison,
                count: 1,
            },
            AbilityCost::Unimplemented { .. } => AbilityCost::Unimplemented {
                description: "test".to_string(),
            },
        }
    }

    /// One zero-data instance of every variant — `sample_for` is exhaustive, so
    /// this list is guaranteed to cover the full enum.
    fn all_variants() -> Vec<AbilityCost> {
        // The tag values only select the `match` arm; their inner data is ignored.
        let tags = [
            AbilityCost::Mana {
                cost: ManaCost::NoCost,
            },
            AbilityCost::ManaDynamic {
                printed: None,
                quantity: QuantityExpr::Fixed { value: 0 },
            },
            AbilityCost::Tap,
            AbilityCost::Untap,
            AbilityCost::Loyalty { amount: 0 },
            AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 0 },
            },
            AbilityCost::Discard {
                count: QuantityExpr::Fixed { value: 0 },
                filter: None,
                selection: CardSelectionMode::Chosen,
                self_scope: DiscardSelfScope::FromHand,
            },
            AbilityCost::Exile {
                count: 1,
                zone: None,
                filter: None,
            },
            AbilityCost::ExileMaterials {
                materials: TargetFilter::Any,
                count: CostObjectCount::default(),
            },
            AbilityCost::CollectEvidence { amount: 0 },
            AbilityCost::ExileWithAggregate {
                filter: TargetFilter::Any,
                function: crate::types::ability::AggregateFunction::Sum,
                property: crate::types::ability::ObjectProperty::ManaSymbolCount(
                    crate::types::mana::ManaColor::Black,
                ),
                comparator: crate::types::ability::Comparator::GE,
                value: 0,
                zone: Zone::Graveyard,
            },
            AbilityCost::TapCreatures {
                requirement: TapCreaturesRequirement::count(0),
                filter: TargetFilter::Any,
                direction: TapStateChange::Tap,
            },
            AbilityCost::RemoveCounter {
                count: 0,
                counter_type: CounterMatch::OfType(CounterType::Generic("charge".to_string())),
                target: None,
                selection: Default::default(),
            },
            AbilityCost::PayEnergy {
                amount: QuantityExpr::Fixed { value: 0 },
            },
            AbilityCost::PaySpeed {
                amount: QuantityExpr::Fixed { value: 0 },
            },
            AbilityCost::ReturnToHand {
                count: 0,
                filter: None,
                from_zone: None,
            },
            AbilityCost::Unattach,
            AbilityCost::UnattachFrom {
                filter: TargetFilter::Any,
                count: 1,
            },
            AbilityCost::Mill { count: 0 },
            AbilityCost::Exert,
            AbilityCost::Blight {
                count: crate::types::ability::BlightCount::Fixed(0),
            },
            AbilityCost::Reveal {
                count: QuantityExpr::Fixed { value: 0 },
                filter: None,
                shared_quality: None,
            },
            AbilityCost::Behold {
                count: 0,
                filter: TargetFilter::Any,
                action: BeholdCostAction::ChooseOrReveal,
                type_choice: None,
            },
            AbilityCost::Composite { costs: vec![] },
            AbilityCost::OneOf { costs: vec![] },
            AbilityCost::Waterbend {
                cost: ManaCost::NoCost,
            },
            AbilityCost::NinjutsuFamily {
                variant: NinjutsuVariant::Ninjutsu,
                mana_cost: ManaCost::NoCost,
            },
            AbilityCost::EffectCost {
                effect: Box::new(Effect::PutCounter {
                    counter_type: CounterType::Plus1Plus1,
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::SelfRef,
                }),
            },
            AbilityCost::PerCounter {
                counter: CounterType::Age,
                target: TargetFilter::SelfRef,
                base: Box::new(AbilityCost::Tap),
            },
            AbilityCost::KeywordCostOfCastSpell {
                keyword: crate::types::keywords::KeywordKind::Suspend,
            },
            AbilityCost::GetPlayerCounters {
                counter_kind: crate::types::player::PlayerCounterKind::Poison,
                count: 1,
            },
            AbilityCost::Unimplemented {
                description: String::new(),
            },
        ];
        tags.iter().map(sample_for).collect()
    }

    /// Plan §5 lockstep: every `AbilityCost` variant has a resolution-support
    /// answer from `supported_at_resolution` (the exhaustive `match` makes a
    /// missing arm a compile error), so a new variant is forced through a
    /// deliberate "is this payable at resolution?" decision — the single
    /// authority shared by `can_pay_resolution` and the `pay_ability_cost_inner`
    /// structural guard.
    #[test]
    fn every_ability_cost_variant_has_resolution_support_answer() {
        for cost in all_variants() {
            // `supported_at_resolution` is exhaustive; calling it on every
            // variant proves the membership predicate is total.
            let _supported = supported_at_resolution(&cost);
        }
    }

    /// CR 702.37e: every `AbilityCost` variant has a turn-face-up support
    /// answer from `supported_for_turn_face_up` (the exhaustive `match` makes a
    /// missing arm a compile error).
    #[test]
    fn every_ability_cost_variant_has_turn_face_up_support_answer() {
        for cost in all_variants() {
            let _supported = supported_for_turn_face_up(&cost);
        }
    }

    #[test]
    fn direct_resolution_optional_payment_branch_allowlist_is_exact() {
        let accepted = [
            AbilityCost::Mana {
                cost: ManaCost::generic(1),
            },
            AbilityCost::Discard {
                count: QuantityExpr::Fixed { value: 1 },
                filter: None,
                selection: CardSelectionMode::Chosen,
                self_scope: DiscardSelfScope::FromHand,
            },
            AbilityCost::Exile {
                count: 1,
                zone: Some(Zone::Graveyard),
                filter: None,
            },
        ];
        assert!(accepted
            .iter()
            .all(is_direct_resolution_optional_payment_branch));

        let rejected = [
            AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::X],
                    generic: 0,
                },
            },
            AbilityCost::Discard {
                count: QuantityExpr::Fixed { value: 1 },
                filter: None,
                selection: CardSelectionMode::Random,
                self_scope: DiscardSelfScope::FromHand,
            },
            AbilityCost::Exile {
                count: 1,
                zone: None,
                filter: None,
            },
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 1 },
            },
        ];
        assert!(rejected
            .iter()
            .all(|cost| !is_direct_resolution_optional_payment_branch(cost)));
    }

    /// Plan §5 lockstep (risk R5): for the deterministic costs that are payable
    /// in a fixture, `can_pay(Activation) == true` implies `pay_cost` does not
    /// return `Failed`. This keeps the affordability authority and the payment
    /// authority in agreement so AI legality never desyncs from the submit path.
    #[test]
    fn can_pay_implies_pay_cost_not_failed_for_payable_deterministic_costs() {
        let mut scenario = GameScenario::new();
        // A creature with loyalty + counters so loyalty/remove-counter/exert pay.
        let src = scenario.add_creature(P0, "Test Source", 2, 2).id();
        {
            let obj = scenario.state.objects.get_mut(&src).unwrap();
            obj.set_loyalty(Some(3));
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Generic("charge".to_string()), 2);
        }
        scenario.state.players[P0.0 as usize].life = 20;
        scenario.state.players[P0.0 as usize].energy = 5;

        let payable_samples = [
            AbilityCost::Tap,
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 1 },
            },
            AbilityCost::PayEnergy {
                amount: QuantityExpr::Fixed { value: 1 },
            },
            AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
            AbilityCost::Loyalty { amount: 1 },
            AbilityCost::RemoveCounter {
                count: 1,
                counter_type: CounterMatch::OfType(CounterType::Generic("charge".to_string())),
                target: None,
                selection: Default::default(),
            },
            AbilityCost::Exert,
        ];

        for cost in payable_samples {
            let excluded = ability_mana_payment_excluded_sources(&cost, src);
            let scope = PaymentScope::Activation {
                excluded_sources: &excluded,
                ability_index: Some(0),
                grant_payment: None,
            };
            assert!(
                can_pay(&scenario.state, P0, src, &cost, &scope),
                "expected can_pay == true for {cost:?}"
            );
            // Dry-run on a clone (each iteration independent): can_pay == true
            // must mean the authority does not report Failed.
            let mut sim = scenario.state.clone();
            let outcome = pay_ability_cost_inner(
                &mut sim,
                P0,
                src,
                &cost,
                &mut Vec::new(),
                &scope,
                None,
                None,
                None,
                true,
            )
            .unwrap();
            assert!(
                !matches!(outcome, PaymentOutcome::Failed { .. }),
                "can_pay==true but pay_cost returned Failed for {cost:?}"
            );
        }
    }

    #[test]
    fn untap_cost_untaps_tapped_source_and_rejects_when_already_untapped() {
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Untap Source", 2, 2).id();
        scenario.state.objects.get_mut(&src).unwrap().tapped = true;

        let cost = AbilityCost::Untap;
        let excluded = ability_mana_payment_excluded_sources(&cost, src);
        let scope = PaymentScope::Activation {
            excluded_sources: &excluded,
            ability_index: Some(0),
            grant_payment: None,
        };
        let mut events = Vec::new();
        let outcome = pay_ability_cost_inner(
            &mut scenario.state,
            P0,
            src,
            &cost,
            &mut events,
            &scope,
            None,
            None,
            None,
            false,
        )
        .unwrap();
        assert!(matches!(outcome, PaymentOutcome::Paid));
        assert!(!scenario.state.objects.get(&src).unwrap().tapped);
        assert!(events.iter().any(
            |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == src)
        ));

        // CR 107.6: a permanent that's already untapped can't be untapped again
        // to pay the cost — the second payment must FAIL, not silently no-op.
        let result = pay_ability_cost_inner(
            &mut scenario.state,
            P0,
            src,
            &cost,
            &mut events,
            &scope,
            None,
            None,
            None,
            false,
        );
        assert!(
            result.is_err(),
            "paying {{Q}} on an already-untapped permanent must be rejected (CR 107.6)"
        );
    }

    #[test]
    fn self_return_to_hand_cost_honors_explicit_from_zone() {
        let mut scenario = GameScenario::new();
        let src = scenario
            .add_creature(P0, "Self Returning Source", 2, 2)
            .id();
        let graveyard_cost = AbilityCost::ReturnToHand {
            count: 1,
            filter: Some(TargetFilter::SelfRef),
            from_zone: Some(Zone::Graveyard),
        };

        let rejected = pay_ability_cost_for_activation(
            &mut scenario.state,
            P0,
            src,
            &graveyard_cost,
            Some(0),
            &mut None,
            &mut Vec::new(),
        );
        assert!(matches!(rejected, Err(EngineError::ActionNotAllowed(_))));
        assert_eq!(scenario.state.objects[&src].zone, Zone::Battlefield);

        let battlefield_cost = AbilityCost::ReturnToHand {
            count: 1,
            filter: Some(TargetFilter::SelfRef),
            from_zone: Some(Zone::Battlefield),
        };
        pay_ability_cost_for_activation(
            &mut scenario.state,
            P0,
            src,
            &battlefield_cost,
            Some(0),
            &mut None,
            &mut Vec::new(),
        )
        .expect("battlefield self-return cost should be payable");
        assert_eq!(scenario.state.objects[&src].zone, Zone::Hand);
    }

    /// CR 201.5a + CR 400.7 + CR 601.2h: a remove-counter cost naming the granter pays
    /// from the incarnation stamped on the paying ability, and not from a new object.
    #[test]
    fn remove_counter_cost_naming_the_granter_pays_from_the_stamped_granter() {
        let charge = CounterType::Generic("charge".to_string());
        for stale in [false, true] {
            let mut scenario = GameScenario::new();
            let src = scenario.add_creature(P0, "Host", 2, 2).id();
            let granter = scenario.add_creature(P0, "Granter", 0, 3).id();
            scenario.with_counter(src, charge.clone(), 1);
            scenario.with_counter(granter, charge.clone(), 3);
            let cost = AbilityCost::RemoveCounter {
                count: 1,
                counter_type: CounterMatch::OfType(charge.clone()),
                target: Some(TargetFilter::GrantingObject { bound: None }),
                selection: Default::default(),
            };
            let mut stamp = ObjectIncarnationRef::from_object(&scenario.state.objects[&granter]);
            stamp.incarnation += u64::from(stale);
            let mut def =
                AbilityDefinition::new(AbilityKind::Activated, Effect::NoOp).cost(cost.clone());
            def.granting_object = Some(stamp);
            std::sync::Arc::make_mut(&mut scenario.state.objects.get_mut(&src).unwrap().abilities)
                .push(def);
            let paid = pay_ability_cost_for_activation(
                &mut scenario.state,
                P0,
                src,
                &cost,
                Some(0),
                &mut None,
                &mut Vec::new(),
            )
            .is_ok_and(|outcome| matches!(outcome, PaymentOutcome::Paid));
            assert_eq!(paid, !stale, "stale={stale}");
            let expected = if stale { 3 } else { 2 };
            assert_eq!(
                scenario.state.objects[&granter]
                    .counters(Reader::Outside)
                    .get(&charge),
                Some(&expected),
                "stale={stale}"
            );
            assert_eq!(
                scenario.state.objects[&src]
                    .counters(Reader::Outside)
                    .get(&charge),
                Some(&1)
            );
        }
    }

    /// CR 201.5a + CR 400.7 + CR 601.2h: a re-donated remove-counter cost naming
    /// the granter pays from the first-bound incarnation, not the head carrier.
    /// The ability lives on the carrier (second hop, e.g. Marvin) while `bound`
    /// still names the original granter (e.g. Hankyu).
    #[test]
    fn remove_counter_cost_on_granter_prefers_first_bound_over_head() {
        let charge = CounterType::Generic("charge".to_string());
        for stale in [false, true] {
            let mut scenario = GameScenario::new();
            let carrier = scenario.add_creature(P0, "Carrier", 2, 2).id();
            let granter = scenario.add_creature(P0, "Granter", 0, 3).id();
            scenario.with_counter(carrier, charge.clone(), 1);
            scenario.with_counter(granter, charge.clone(), 3);
            let mut bound = ObjectIncarnationRef::from_object(&scenario.state.objects[&granter]);
            bound.incarnation += u64::from(stale);
            let cost = AbilityCost::RemoveCounter {
                count: 1,
                counter_type: CounterMatch::OfType(charge.clone()),
                target: Some(TargetFilter::GrantingObject { bound: Some(bound) }),
                selection: Default::default(),
            };
            let mut def =
                AbilityDefinition::new(AbilityKind::Activated, Effect::NoOp).cost(cost.clone());
            def.granting_object = Some(ObjectIncarnationRef::from_object(
                &scenario.state.objects[&carrier],
            ));
            std::sync::Arc::make_mut(
                &mut scenario.state.objects.get_mut(&carrier).unwrap().abilities,
            )
            .push(def);
            let paid = pay_ability_cost_for_activation(
                &mut scenario.state,
                P0,
                carrier,
                &cost,
                Some(0),
                &mut None,
                &mut Vec::new(),
            )
            .is_ok_and(|outcome| matches!(outcome, PaymentOutcome::Paid));
            assert_eq!(paid, !stale, "stale={stale}");
            let expected = if stale { 3 } else { 2 };
            assert_eq!(
                scenario.state.objects[&granter]
                    .counters(Reader::Outside)
                    .get(&charge),
                Some(&expected),
                "stale={stale}"
            );
            assert_eq!(
                scenario.state.objects[&carrier]
                    .counters(Reader::Outside)
                    .get(&charge),
                Some(&1)
            );
        }
    }

    /// Activation-scope `can_pay` against `state` for `source`.
    fn can_pay_activation(state: &GameState, source: ObjectId, cost: &AbilityCost) -> bool {
        let excluded = ability_mana_payment_excluded_sources(cost, source);
        can_pay(
            state,
            P0,
            source,
            cost,
            &PaymentScope::Activation {
                excluded_sources: &excluded,
                ability_index: Some(0),
                grant_payment: None,
            },
        )
    }

    fn self_library_cost(
        target: TargetFilter,
        count: i32,
        position: crate::types::ability::LibraryPosition,
    ) -> AbilityCost {
        AbilityCost::EffectCost {
            effect: Box::new(Effect::PutAtLibraryPosition {
                target,
                count: QuantityExpr::Fixed { value: count },
                position,
                arranger: None,
            }),
        }
    }

    /// CR 118.3 + CR 113.6: Timestream Navigator's "Put this creature on the
    /// bottom of its owner's library" is payable at activation only while the
    /// source is on the battlefield; shapes outside both
    /// `AbilityCost::is_self_library_position_cost` and
    /// `AbilityCost::chosen_cards_to_library_cost` fall to the effect-cost
    /// catch-all.
    /// No printed card exhibits the refused two-card self, random-slot,
    /// dynamic-depth or untyped (`Any`) shapes; they pin the fail-closed boundary.
    /// The nearest printed card is Timestream Navigator.
    #[test]
    fn self_library_position_cost_payable_only_from_battlefield() {
        use crate::types::ability::LibraryPosition;
        let mut scenario = GameScenario::new();
        let on_battlefield = scenario.add_creature(P0, "Navigator", 3, 3).id();
        let in_graveyard = scenario
            .add_creature_to_graveyard(P0, "Graveyard Navigator", 3, 3)
            .id();
        let bottom = self_library_cost(TargetFilter::SelfRef, 1, LibraryPosition::Bottom);
        assert!(
            can_pay_activation(&scenario.state, on_battlefield, &bottom),
            "battlefield source pays the self-to-bottom cost"
        );
        assert!(
            !can_pay_activation(&scenario.state, in_graveyard, &bottom),
            "a graveyard source cannot pay a battlefield self-move cost"
        );
        let refused = [
            (
                "count 2",
                self_library_cost(TargetFilter::SelfRef, 2, LibraryPosition::Bottom),
            ),
            (
                "random slot",
                self_library_cost(
                    TargetFilter::SelfRef,
                    1,
                    LibraryPosition::RandomWithinTop {
                        n: QuantityExpr::Fixed { value: 5 },
                    },
                ),
            ),
            (
                "dynamic BeneathTop depth",
                self_library_cost(
                    TargetFilter::SelfRef,
                    1,
                    LibraryPosition::BeneathTop {
                        depth: QuantityExpr::Ref {
                            qty: QuantityRef::HandSize {
                                player: PlayerScope::Controller,
                            },
                        },
                    },
                ),
            ),
            (
                "target Any",
                self_library_cost(TargetFilter::Any, 1, LibraryPosition::Bottom),
            ),
        ];
        for (label, cost) in refused {
            assert!(
                !can_pay_activation(&scenario.state, on_battlefield, &cost),
                "{label}: outside the self-library-position shape, refused"
            );
        }
    }

    /// CR 118.1 + CR 118.3: the self-to-library cost is activation-only; the
    /// resolution-time support boundary is deliberately not widened.
    #[test]
    fn self_library_position_cost_stays_outside_resolution_support() {
        use crate::types::ability::LibraryPosition;
        let bottom = self_library_cost(TargetFilter::SelfRef, 1, LibraryPosition::Bottom);
        assert!(bottom.is_self_library_position_cost());
        assert!(!supported_at_resolution(&bottom));
        assert!(!bottom.supports_effect_cost_payment());
        let counter = AbilityCost::EffectCost {
            effect: Box::new(Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::SelfRef,
            }),
        };
        assert!(counter.supports_effect_cost_payment());
    }

    /// CR 118.3 + CR 601.2h: a cost that puts chosen cards into the library is
    /// offered when the cards exist, but a real payment that reaches the payer
    /// without the player's choice fails and moves nothing.
    #[test]
    fn unprompted_put_into_library_payment_fails_instead_of_being_free() {
        use crate::types::ability::{FilterProp, LibraryPosition, TypedFilter};
        let cost = self_library_cost(
            TypedFilter::new(crate::types::ability::TypeFilter::Card)
                .controller(crate::types::ability::ControllerRef::You)
                .properties(vec![FilterProp::InZone { zone: Zone::Hand }])
                .into(),
            1,
            LibraryPosition::Top,
        );
        let mut scenario = GameScenario::new();
        let source = scenario.add_creature(P0, "Leashling", 3, 3).id();
        assert!(!can_pay_activation(&scenario.state, source, &cost));
        let card = scenario.add_card_to_hand(P0, "Hand Card");
        assert!(can_pay_activation(&scenario.state, source, &cost));
        assert!(!supported_at_resolution(&cost));

        let mut events = Vec::new();
        let outcome = pay_ability_cost_for_activation(
            &mut scenario.state,
            P0,
            source,
            &cost,
            None,
            &mut None,
            &mut events,
        );
        assert!(
            matches!(
                &outcome,
                Err(EngineError::ActionNotAllowed(reason)) if reason.contains("not chosen")
            ),
            "got {outcome:?}"
        );
        assert_eq!(scenario.state.objects[&card].zone, Zone::Hand);
        assert!(events.is_empty());
    }

    /// CR 118.3 + CR 601.2h: Hatchet Bully's "put a -1/-1 counter on a creature you
    /// control" is offered while such a creature exists, but a real payment that
    /// reaches the payer without the player's choice fails and puts no counter.
    #[test]
    fn unprompted_chosen_permanent_counter_payment_fails_instead_of_being_free() {
        use crate::types::ability::{ControllerRef, TypedFilter};
        let cost = AbilityCost::EffectCost {
            effect: Box::new(Effect::PutCounter {
                counter_type: CounterType::Minus1Minus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TypedFilter::creature()
                    .controller(ControllerRef::You)
                    .into(),
            }),
        };
        let mut scenario = GameScenario::new();
        let source = scenario.add_creature(P0, "Hatchet Bully", 3, 3).id();
        assert!(can_pay_activation(&scenario.state, source, &cost));
        assert!(!supported_at_resolution(&cost));

        let mut events = Vec::new();
        let outcome = pay_ability_cost_for_activation(
            &mut scenario.state,
            P0,
            source,
            &cost,
            None,
            &mut None,
            &mut events,
        );
        assert!(
            matches!(
                &outcome,
                Err(EngineError::ActionNotAllowed(reason)) if reason.contains("not chosen")
            ),
            "got {outcome:?}"
        );
        assert!(scenario.state.objects[&source]
            .counters(Reader::Outside)
            .is_empty());
        assert!(events.is_empty());
    }

    // CR 118.3 + CR 701.68a: pin the internal activation payer. In play the
    // prompt removes Blight before this payer receives the remaining costs.
    #[test]
    fn unchosen_blight_fails_at_activation() {
        let mut scenario = GameScenario::new();
        let source = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let cost = AbilityCost::Blight {
            count: crate::types::ability::BlightCount::Fixed(1),
        };
        assert!(can_pay_activation(&scenario.state, source, &cost));
        let mut events = Vec::new();
        let activation = pay_ability_cost_for_activation(
            &mut scenario.state,
            P0,
            source,
            &cost,
            None,
            &mut None,
            &mut events,
        );
        assert!(
            matches!(activation, Err(EngineError::ActionNotAllowed(reason))
            if reason.contains("Blight requires a creature choice"))
        );
        assert!(scenario.state.objects[&source]
            .counters(Reader::Outside)
            .is_empty());
        assert!(events.is_empty());
    }

    /// Phase 5 discriminating test for the DELETED non-self-Sacrifice A2
    /// pre-check (`find_non_self_sacrifice_cost`): `can_pay` alone (is_payable +
    /// dry-run, no bespoke walk) must still reject "Sacrifice a creature" when no
    /// eligible permanent exists, and accept it once one does. CR 601.2b /
    /// CR 118.3.
    #[test]
    fn can_pay_rejects_non_self_sacrifice_without_eligible_permanent() {
        use crate::types::ability::TypedFilter;
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Altar", 0, 1).id();
        // The source is a 0/1 creature; "another creature" filter excludes it.
        let cost = AbilityCost::Sacrifice(SacrificeCost::count(
            TargetFilter::Typed(
                TypedFilter::creature()
                    .properties(vec![crate::types::ability::FilterProp::Another]),
            ),
            1,
        ));
        assert!(
            !can_pay_activation(&scenario.state, src, &cost),
            "no other creature to sacrifice → unpayable"
        );
        scenario.add_creature(P0, "Fodder", 1, 1);
        assert!(
            can_pay_activation(&scenario.state, src, &cost),
            "another creature now exists → payable"
        );
    }

    /// Phase 5 discriminating test for the DELETED PayLife A2 pre-check
    /// (`find_pay_life_cost`): `can_pay` alone must reject a life cost exceeding
    /// the player's life total (CR 118.3) and accept one within it (CR 119.4).
    #[test]
    fn can_pay_rejects_unaffordable_pay_life() {
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Source", 0, 1).id();
        scenario.state.players[P0.0 as usize].life = 3;
        let too_much = AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: 4 },
        };
        let affordable = AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: 3 },
        };
        assert!(!can_pay_activation(&scenario.state, src, &too_much));
        assert!(can_pay_activation(&scenario.state, src, &affordable));
    }

    /// Phase 5 discriminating test for the DELETED TapCreatures A2 pre-check
    /// (`find_tap_creatures_cost`): `can_pay` alone must reject "tap N creatures"
    /// when fewer than N untapped controlled creatures exist (CR 601.2b) and
    /// accept it once enough do.
    #[test]
    fn can_pay_rejects_tap_creatures_without_enough_untapped() {
        use crate::types::ability::TypedFilter;
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Lord", 2, 2).id();
        let cost = AbilityCost::TapCreatures {
            requirement: TapCreaturesRequirement::count(2),
            filter: TargetFilter::Typed(TypedFilter::creature()),
            direction: TapStateChange::Tap,
        };
        // Only the source creature is present (1 < 2).
        assert!(
            !can_pay_activation(&scenario.state, src, &cost),
            "only 1 untapped creature < 2 → unpayable"
        );
        scenario.add_creature(P0, "Helper", 1, 1);
        assert!(
            can_pay_activation(&scenario.state, src, &cost),
            "2 untapped creatures → payable"
        );
    }

    /// HIGH-1 regression (CR 118.12a + CR 118.3): shard-style
    /// `OneOf([Composite([Mana, Tap]), …])` must route each branch through the
    /// activation dry-run, not `is_payable` alone. The Tap arm is unconditionally
    /// true in `is_payable`, so a tapped source must be `can_pay == false`.
    #[test]
    fn one_of_tap_branches_respects_tapped_source() {
        use crate::parser::oracle_cost::parse_oracle_cost;
        use crate::types::mana::{ManaType, ManaUnit};

        let mut scenario = GameScenario::new();
        let src = scenario
            .add_creature(P0, "Granite Shard", 0, 0)
            .as_artifact()
            .id();
        scenario.with_mana_pool(
            P0,
            vec![
                ManaUnit::new(ManaType::Colorless, src, false, vec![]),
                ManaUnit::new(ManaType::Colorless, src, false, vec![]),
                ManaUnit::new(ManaType::Colorless, src, false, vec![]),
                ManaUnit::new(ManaType::Red, src, false, vec![]),
            ],
        );
        let cost = parse_oracle_cost("{3}, {T} or {R}, {T}");

        assert!(
            can_pay_activation(&scenario.state, src, &cost),
            "untapped source with mana → OneOf tap branches payable"
        );
        scenario.state.objects.get_mut(&src).unwrap().tapped = true;
        assert!(
            !can_pay_activation(&scenario.state, src, &cost),
            "tapped source → OneOf tap branches must be unpayable"
        );
    }
    /// HIGH-1 regression (CR 701.67a + CR 118.3): a `Composite[Waterbend, {T}]`
    /// (Avatar TLA "Waterbend [cost], {T}: …") must NOT skip the dry run just
    /// because the `payment_class` fold reports `InteractiveMana` for the
    /// Waterbend leg. The `{T}` leg's tapped-source state is only checked by the
    /// dry run (`is_payable`'s Tap arm is unconditionally true), so a TAPPED
    /// source must be `can_pay == false` and an UNTAPPED source `true`. Before
    /// the bare-shape gate fix this asserted `true` for the tapped source
    /// (leaking an unactivatable ability into legal actions).
    #[test]
    fn composite_waterbend_tap_respects_tapped_source() {
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Waterbender", 1, 1).id();
        // NoCost Waterbend leg isolates the {T} leg as the only differentiator
        // (the mana auto-tap check is trivially satisfied).
        let cost = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Waterbend {
                    cost: ManaCost::NoCost,
                },
                AbilityCost::Tap,
            ],
        };
        // Untapped source: the {T} leg can be paid → payable.
        assert!(
            can_pay_activation(&scenario.state, src, &cost),
            "untapped source → Composite[Waterbend, {{T}}] payable"
        );
        // Tap the source: the {T} leg can no longer be paid → unpayable.
        scenario.state.objects.get_mut(&src).unwrap().tapped = true;
        assert!(
            !can_pay_activation(&scenario.state, src, &cost),
            "tapped source → Composite[Waterbend, {{T}}] must be unpayable"
        );
    }

    /// CR 702.37e: Turn-face-up mana costs are paid through
    /// `TurnFaceUpCost::Mana`. A mana cost that reaches the non-mana
    /// turn-face-up entry point fails cleanly instead of panicking, and leaves
    /// the permanent face down.
    #[test]
    fn turn_face_up_non_mana_entry_rejects_mana_cost_without_panicking() {
        let mut scenario = GameScenario::new();
        let source = scenario.add_creature(P0, "Face-Down Creature", 2, 2).id();
        let mut runner = scenario.build();
        runner
            .state_mut()
            .objects
            .get_mut(&source)
            .unwrap()
            .face_down = true;
        let pin = ObjectIncarnationRef::from_object(&runner.state().objects[&source]);
        let mut events = Vec::new();

        for cost in [
            AbilityCost::Mana {
                cost: ManaCost::generic(3),
            },
            AbilityCost::ManaDynamic {
                printed: None,
                quantity: QuantityExpr::Fixed { value: 3 },
            },
        ] {
            let result = pay_ability_cost_for_turn_face_up(
                runner.state_mut(),
                P0,
                pin,
                TurnUpCostSource::Morph,
                &cost,
                &mut events,
            );
            assert!(
                matches!(result, Err(EngineError::ActionNotAllowed(_))),
                "{cost:?} through the non-mana turn-face-up entry must fail, got {result:?}"
            );
            assert!(runner.state().objects[&source].face_down);
        }
    }

    // -----------------------------------------------------------------------
    // Composite "{N}, <battlefield-removal>" mana-first affordability (CR 601.2g
    // / CR 601.2h ordering: the mana-leg detour pays mana FIRST on the intact
    // board, the removal LAST). The helpers below build the Claws-of-Gix /
    // Mox-Opal-Metalcraft minimal board.
    // -----------------------------------------------------------------------

    use crate::types::ability::{
        AbilityDefinition, AbilityKind, ActivationRestriction, Comparator, ContinuousModification,
        ControllerRef, ParsedCondition, QuantityRef, StaticCondition, StaticDefinition, TypeFilter,
        TypedFilter,
    };
    use crate::types::statics::StaticMode;

    /// `QuantityExpr::Ref(ObjectCount(artifacts you control))`.
    fn artifacts_you_control() -> QuantityExpr {
        QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Artifact).controller(ControllerRef::You),
                ),
            },
        }
    }

    /// A `{T}: Add {1}` mana ability gated by Metalcraft-style *live-eval*
    /// "control 3+ artifacts" via an `ActivationRestriction::RequiresCondition`
    /// (`ParsedCondition::QuantityComparison`). This is the Mox-Opal model: the
    /// gate reads the live battlefield, NOT the layer system.
    fn metalcraft_mox(scenario: &mut GameScenario) -> ObjectId {
        let mut def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap);
        def.activation_restrictions
            .push(ActivationRestriction::RequiresCondition {
                condition: Some(ParsedCondition::QuantityComparison {
                    lhs: artifacts_you_control(),
                    comparator: Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: 3 },
                }),
            });
        let mut b = scenario.add_creature(P0, "Mox Opal", 0, 0);
        b.as_artifact();
        b.with_ability_definition(def);
        b.id()
    }

    /// Add a plain artifact (sacrifice fodder / artifact-count filler) with no
    /// mana ability.
    fn plain_artifact(scenario: &mut GameScenario, name: &str) -> ObjectId {
        let mut b = scenario.add_creature(P0, name, 0, 1);
        b.as_artifact();
        b.id()
    }

    /// The Claws-of-Gix cost: `{1}, Sacrifice a permanent`.
    fn claws_cost() -> AbilityCost {
        AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                },
                AbilityCost::Sacrifice(SacrificeCost::count(
                    TargetFilter::Typed(TypedFilter::permanent()),
                    1,
                )),
            ],
        }
    }

    /// V1 (mana-first → payable): Metalcraft-only board — exactly 3 artifacts
    /// including Mox Opal (the only {1} source) + Claws. CR 601.2g / CR 601.2h:
    /// the mana-leg detour pays {1} FIRST while all 3 artifacts are intact
    /// (Metalcraft holds → Mox produces {1}); the sacrifice is paid LAST. So the
    /// composite IS payable even though sacrificing afterwards drops below
    /// Metalcraft — the mana was already in the pool. Reverting the mana-first
    /// detour restores the sacrifice-first ordering, which dead-ends here.
    #[test]
    fn claws_metalcraft_only_board_is_payable_mana_first() {
        let mut scenario = GameScenario::new();
        metalcraft_mox(&mut scenario);
        plain_artifact(&mut scenario, "Artifact A");
        let claws = plain_artifact(&mut scenario, "Claws of Gix");
        // 3 artifacts on board; Mox makes {1} while Metalcraft holds, and the
        // mana-first window pays {1} before the sacrifice shrinks the board.
        assert!(
            can_pay_activation(&scenario.state, claws, &claws_cost()),
            "mana paid first on the intact 3-artifact board → payable"
        );
    }

    /// V2 (no over-reject): Claws plus an untapped basic land (a non-conditional
    /// `{1}` source) plus the Metalcraft Mox plus fodder. A sacrifice can leave
    /// the `{1}` payable from the land, so `can_pay` is `true`. The full live
    /// activation and life+1 assertion is covered through the real pipeline by
    /// the phase-ai `choose_action` scenario
    /// `scenario_claws_of_gix_witness_board_does_not_dead_end`; this layer asserts
    /// only the affordability oracle's verdict.
    #[test]
    fn claws_with_unconditional_land_is_payable() {
        let mut scenario = GameScenario::new();
        metalcraft_mox(&mut scenario);
        plain_artifact(&mut scenario, "Artifact A");
        // A Forest produces one mana usable for the generic {1} — a
        // non-conditional source that survives any sacrifice.
        scenario.add_basic_land(P0, crate::types::mana::ManaColor::Green);
        let claws = plain_artifact(&mut scenario, "Claws of Gix");
        assert!(
            can_pay_activation(&scenario.state, claws, &claws_cost()),
            "land provides a non-conditional {{1}} → payable regardless of sacrifice"
        );
    }

    /// V5 (mana-first → payable): even though EVERY eligible sacrifice would break
    /// the sole {1} producer, CR 601.2g pays {1} from the Mox on the intact
    /// 3-artifact board BEFORE the sacrifice, so the composite is payable. The
    /// post-sacrifice board state is irrelevant once the mana is in the pool.
    #[test]
    fn claws_every_sacrifice_breaks_producer_is_payable_mana_first() {
        let mut scenario = GameScenario::new();
        metalcraft_mox(&mut scenario);
        plain_artifact(&mut scenario, "Filler 1");
        let claws = plain_artifact(&mut scenario, "Claws of Gix");
        assert!(
            can_pay_activation(&scenario.state, claws, &claws_cost()),
            "{{1}} paid from the Mox before the sacrifice → payable"
        );
    }

    /// V6 (payable, redundant mana): with FOUR artifacts (Mox + 3 fodder), any
    /// single sacrifice leaves 3 → Metalcraft still holds → `{1}` payable from
    /// the Mox itself → `true`.
    #[test]
    fn claws_redundant_artifact_count_keeps_metalcraft_payable() {
        let mut scenario = GameScenario::new();
        metalcraft_mox(&mut scenario);
        plain_artifact(&mut scenario, "Filler 1");
        plain_artifact(&mut scenario, "Filler 2");
        let claws = plain_artifact(&mut scenario, "Claws of Gix");
        // 4 artifacts: sacrificing any one leaves 3 → Metalcraft holds.
        assert!(
            can_pay_activation(&scenario.state, claws, &claws_cost()),
            "4 artifacts → a witness leaves Metalcraft on → payable"
        );
    }

    /// V7 (payable, disjoint producer): dedicated NON-artifact fodder distinct
    /// from the producer. Sacrificing the fodder doesn't change artifact count,
    /// so Metalcraft holds. With 3 artifacts (Mox + 2 fillers) + a creature
    /// fodder, sacrificing the creature keeps 3 artifacts → payable.
    #[test]
    fn claws_disjoint_fodder_preserves_producer() {
        let mut scenario = GameScenario::new();
        metalcraft_mox(&mut scenario);
        plain_artifact(&mut scenario, "Filler 1");
        plain_artifact(&mut scenario, "Filler 2");
        // Non-artifact creature fodder — sacrificing it leaves artifact count = 3.
        scenario.add_creature(P0, "Bear", 2, 2);
        let claws = plain_artifact(&mut scenario, "Claws of Gix");
        assert!(
            can_pay_activation(&scenario.state, claws, &claws_cost()),
            "sacrificing non-artifact fodder preserves Metalcraft → payable"
        );
    }

    /// V10 (count>1 still payable): a `Composite[{1}, Sacrifice TWO permanents]`
    /// is payable on a board where sacrificing would break the conditional mana
    /// source, because CR 601.2g pays {1} on the intact board before either
    /// sacrifice. The mana-first detour is count-agnostic — it pays the mana leg
    /// regardless of how many permanents the removal leg sacrifices.
    #[test]
    fn claws_sacrifice_two_count_gt_one_not_rejected() {
        let mut scenario = GameScenario::new();
        metalcraft_mox(&mut scenario);
        plain_artifact(&mut scenario, "Filler 1");
        let claws = plain_artifact(&mut scenario, "Claws of Gix");
        let cost_two = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                },
                AbilityCost::Sacrifice(SacrificeCost::count(
                    TargetFilter::Typed(TypedFilter::permanent()),
                    2,
                )),
            ],
        };
        assert!(
            can_pay_activation(&scenario.state, claws, &cost_two),
            "count > 1 sacrifice composite falls through to today's over-approximation (true)"
        );
    }

    /// B1 (layer-granted mana source, mana-first → payable): the Mox grants its
    /// own `{T}: Add {1}` mana ability via a continuous `StaticDefinition`
    /// (`ContinuousModification::GrantAbility`) gated by
    /// `StaticCondition::QuantityComparison(artifacts >= 3)`. Unlike
    /// `metalcraft_mox` (live-eval `activation_restrictions`), the granted ability
    /// only appears in `obj.abilities` after `flush_layers` re-derives layer 6.
    ///
    /// CR 601.2g / CR 601.2h: the mana-leg detour pays {1} from the granted
    /// ability while all 3 artifacts are intact (the grant is live), and the
    /// sacrifice is paid LAST. So the composite is payable even though sacrificing
    /// afterwards would drop below Metalcraft and the layer reflush would remove
    /// the grant — that post-removal board is irrelevant once the mana is paid.
    /// Reverting the mana-first detour restores sacrifice-first ordering, which
    /// dead-ends here (the granted {1} is gone before mana payment).
    #[test]
    fn claws_layer_granted_mana_requires_layer_reflush() {
        let mut scenario = GameScenario::new();
        // The mana ability the Mox GRANTS to itself while controlling 3+ artifacts.
        let granted = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap);
        let mut grant_static = StaticDefinition::new(StaticMode::Continuous);
        grant_static.affected = Some(TargetFilter::SelfRef);
        grant_static.modifications = vec![ContinuousModification::GrantAbility {
            definition: Box::new(granted),
        }];
        grant_static.condition = Some(StaticCondition::QuantityComparison {
            lhs: artifacts_you_control(),
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 3 },
        });

        let mox = {
            let mut b = scenario.add_creature(P0, "Layer Mox", 0, 0);
            b.as_artifact();
            b.with_static_definition(grant_static);
            b.id()
        };
        plain_artifact(&mut scenario, "Filler 1");
        let claws = plain_artifact(&mut scenario, "Claws of Gix");

        // Flush layers so the grant is live on the base 3-artifact board, proving
        // the granted ability really is the sole {1} source before any sacrifice.
        crate::game::layers::flush_layers(&mut scenario.state);
        assert!(
            scenario.state.objects[&mox]
                .abilities
                .iter()
                .any(|a| matches!(&*a.effect, Effect::Mana { .. })),
            "precondition: Mox has the granted mana ability at 3 artifacts"
        );

        assert!(
            can_pay_activation(&scenario.state, claws, &claws_cost()),
            "granted {{1}} paid on the intact 3-artifact board before the sacrifice → payable"
        );
    }

    /// BLOCKER-1 regression (CR 117.1 + CR 701.13a): a `Composite[{N}, Exile a
    /// CARD]` whose exile leg has `zone: None` and a NON-permanent filter must
    /// classify to `Zone::Hand`, so the battlefield-removal walker returns `None`
    /// and the mana-leg detour is NOT triggered — the composite keeps its
    /// payable dry-run verdict. This pins the walker's hand-vs-battlefield
    /// classification: if `find_battlefield_exile_cost` wrongly routed a
    /// hand-exile here, the detour would mis-fire on a non-battlefield cost.
    #[test]
    fn hand_exile_composite_not_routed_to_battlefield_removal() {
        use crate::types::ability::TypeFilter;
        let card_filter = TargetFilter::Typed(TypedFilter::new(TypeFilter::Card));
        // Classifier: a `zone: None` + non-permanent (Card) filter is Hand, not
        // Battlefield — the exact false-reject guard documented at the walker.
        assert_eq!(
            crate::game::cost_payability::exile_cost_effective_zone(None, Some(&card_filter)),
            Zone::Hand,
            "zone:None + Card filter must classify to Hand"
        );
        let cost = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::NoCost,
                },
                AbilityCost::Exile {
                    count: 1,
                    zone: None,
                    filter: Some(card_filter),
                },
            ],
        };
        // The battlefield-removal walker must NOT match a hand-exile leg.
        assert!(
            crate::game::casting::find_non_self_battlefield_removal_cost(&cost).is_none(),
            "hand-exile leg must not be treated as a battlefield removal"
        );
        // can_pay keeps the dry-run verdict: NoCost mana + no-op activation-scope
        // exile → payable; the hand-exile leg never triggers the mana-leg detour.
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Jhoira", 0, 1).id();
        scenario.add_card_to_hand(P0, "Some Card");
        assert!(
            can_pay_activation(&scenario.state, src, &cost),
            "hand-exile composite must keep its unchanged (payable) dry-run verdict"
        );
    }

    /// CR 601.2h + CR 602.2b: "First, they pay all costs that don't involve random
    /// elements or moving objects from the library to a public zone, in any order.
    /// Then they pay all remaining costs in any order." CR 602.2b binds 601.2b-i to
    /// activated abilities, so a composite that STORES its library-exile leg first
    /// must still pay the mana leg first.
    ///
    /// Constructed deliberately: no printed card reaches this state. All seven
    /// library-exile activation costs in the corpus store `['Mana','Exile']`, so
    /// stored order happened to satisfy CR 601.2h already and the defect was latent
    /// — which is exactly why a card-driven test cannot cover it.
    ///
    /// The discriminator is CR 601.2h's other half, "partial payments are not
    /// allowed". With an unpayable mana leg, paying in STORED order exiles the top
    /// card and only then fails, leaving the library permanently one card short;
    /// paying in TIER order fails on mana first and the library is untouched.
    #[test]
    fn a_composite_pays_mana_before_its_library_exile_leg() {
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Library Exiler", 0, 1).id();
        let top = scenario.add_card_to_library_top(P0, "Top Card");
        // Reach-guard: the card really starts in the library, so the assertion below
        // cannot pass merely because it was never there.
        assert_eq!(
            scenario.state.objects[&top].zone,
            Zone::Library,
            "reach-guard: the cost's library card starts in the library"
        );

        // Library-exile leg STORED FIRST; the mana leg is unpayable (no sources).
        let cost = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Exile {
                    count: 1,
                    zone: Some(Zone::Library),
                    filter: None,
                },
                AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                },
            ],
        };

        let outcome = pay_ability_cost_for_activation(
            &mut scenario.state,
            P0,
            src,
            &cost,
            Some(0),
            &mut None,
            &mut Vec::new(),
        );
        assert!(
            !matches!(outcome, Ok(PaymentOutcome::Paid)),
            "an unpayable mana leg must not report a paid cost, got {outcome:?}"
        );
        assert_eq!(
            scenario.state.objects[&top].zone,
            Zone::Library,
            "CR 601.2h: mana is tier 1 and is attempted first; it fails, and partial \
             payments are not allowed, so the library-to-public-zone leg must never run"
        );
    }

    /// Row 4 (count > 1 exile still payable): a `Composite[{1}, Exile TWO
    /// artifacts from the battlefield]` on a board where the only `{1}` source is
    /// Metalcraft-gated is payable, because CR 601.2g pays {1} on the intact board
    /// before either exile. The mana-first detour is count-agnostic. Mirrors the
    /// count==2 sacrifice case (`claws_sacrifice_two_count_gt_one_not_rejected`).
    #[test]
    fn exile_two_count_gt_one_not_rejected() {
        use crate::types::ability::TypeFilter;
        let mut scenario = GameScenario::new();
        metalcraft_mox(&mut scenario);
        plain_artifact(&mut scenario, "Filler 1");
        let src = plain_artifact(&mut scenario, "Exiler");
        let cost_two = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                },
                AbilityCost::Exile {
                    count: 2,
                    zone: Some(Zone::Battlefield),
                    filter: Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact))),
                },
            ],
        };
        assert!(
            can_pay_activation(&scenario.state, src, &cost_two),
            "{{1}} paid on the intact board before the exiles → payable"
        );
    }

    /// Row 5 (Discard excluded): a `Composite[{1}, Discard a card]` is NOT a
    /// battlefield removal — discard shrinks the hand, never the board, so it can
    /// never change board-derived mana. The walker must return `None` (proven
    /// no-op, deliberately out of scope).
    #[test]
    fn discard_leg_is_not_battlefield_removal() {
        let cost = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                },
                AbilityCost::Discard {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: None,
                    selection: CardSelectionMode::Chosen,
                    self_scope: DiscardSelfScope::FromHand,
                },
            ],
        };
        assert!(
            crate::game::casting::find_non_self_battlefield_removal_cost(&cost).is_none(),
            "Discard must not be treated as a battlefield removal"
        );
    }

    /// Row 6 (self-ref excluded): a self-referential Exile or Sacrifice leg
    /// (Scavenge/Suspend-style self-exile, "Sacrifice this") is the source's own
    /// removal, not a board-shrinking non-mana leg in the CR 601.2h ordering
    /// sense — the walker must return `None` for both. The SelfRef-first arm in
    /// `find_battlefield_exile_cost` exists precisely because a SelfRef filter can
    /// be permanent-implying and would otherwise pass the battlefield gate.
    #[test]
    fn self_ref_removal_legs_are_out_of_scope() {
        let self_exile = AbilityCost::Exile {
            count: 1,
            zone: None,
            filter: Some(TargetFilter::SelfRef),
        };
        assert!(
            crate::game::casting::find_non_self_battlefield_removal_cost(&self_exile).is_none(),
            "self-exile leg must not be treated as a battlefield removal"
        );
        let self_sacrifice = AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1));
        assert!(
            crate::game::casting::find_non_self_battlefield_removal_cost(&self_sacrifice).is_none(),
            "self-sacrifice leg must not be treated as a battlefield removal"
        );
        let self_return = AbilityCost::ReturnToHand {
            count: 1,
            filter: Some(TargetFilter::SelfRef),
            from_zone: None,
        };
        assert!(
            crate::game::casting::find_non_self_battlefield_removal_cost(&self_return).is_none(),
            "self-bounce leg must not be treated as a battlefield removal"
        );
    }

    /// MED-2 regression (CR 118.3 / CR 601.2h): at `PaymentScope::Resolution` a
    /// shape with no resolution payment arm must yield `Failed` via the single
    /// structural guard — never a silent fake-`Paid` no-op, never an unintended
    /// execution. A bare `Waterbend` (whose `pay_ability_cost_inner` arm is a
    /// no-op that previously returned `Paid`) and a singleton `Tap` (which
    /// previously executed, tapping the source) are the two discriminating
    /// shapes. Before the guard the Waterbend arm returned `Paid` and the Tap
    /// arm tapped the source.
    #[test]
    fn unsupported_shapes_fail_at_resolution_without_mutation() {
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Source", 1, 1).id();
        // The effect body is irrelevant — the structural guard fires before any
        // arm reads the ability; use a trivial self-counter effect as the stub.
        let ability = ResolvedAbility::new(
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::SelfRef,
            },
            Vec::new(),
            src,
            P0,
        );
        let scope = PaymentScope::Resolution {
            ability: &ability,
            cost_move_root: ResolutionCostMoveRoot::EffectPayCost,
            origin: ResolutionPaymentOrigin::FreshChoice,
        };

        // (i) Waterbend at Resolution → Failed (was a silent no-op `Paid`).
        let waterbend = AbilityCost::Waterbend {
            cost: ManaCost::generic(1),
        };
        let outcome = pay_ability_cost_inner(
            &mut scenario.state,
            P0,
            src,
            &waterbend,
            &mut Vec::new(),
            &scope,
            None,
            None,
            None,
            false,
        )
        .unwrap();
        assert!(
            matches!(outcome, PaymentOutcome::Failed { .. }),
            "Waterbend at Resolution must Failed, got {outcome:?}"
        );

        // (ii) Singleton Tap at Resolution → Failed, and the source stays
        // untapped (was: executed, tapping the source).
        let outcome = pay_ability_cost_inner(
            &mut scenario.state,
            P0,
            src,
            &AbilityCost::Tap,
            &mut Vec::new(),
            &scope,
            None,
            None,
            None,
            false,
        )
        .unwrap();
        assert!(
            matches!(outcome, PaymentOutcome::Failed { .. }),
            "singleton Tap at Resolution must Failed, got {outcome:?}"
        );
        assert!(
            !scenario.state.objects.get(&src).unwrap().tapped,
            "Tap at Resolution must not tap the source"
        );
    }

    /// Installs a synthetic MANDATORY `Prevent`-on-`AddCounter` replacement
    /// scoped `AnyPlayer` on a fresh P0 permanent — the unit-side sibling of
    /// `serpent_society_ward_poison_cost.rs`'s installers. No printed card
    /// produces an OPTIONAL `AddCounter` replacement, and CR 614.17c
    /// short-circuits every MANDATORY one ahead of the CR 616.1 prompt.
    fn install_any_player_counter_prohibition(scenario: &mut GameScenario) {
        let source = scenario.add_creature(P0, "Poison Warden", 1, 1).id();
        let mut def = crate::types::ability::ReplacementDefinition::new(
            crate::types::replacements::ReplacementEvent::AddCounter,
        );
        def.mode = crate::types::ability::ReplacementMode::Mandatory;
        def.quantity_modification = Some(crate::types::ability::QuantityModification::Prevent);
        def.valid_player = Some(crate::types::ability::ReplacementPlayerScope::AnyPlayer);
        let reps = vec![def];
        let obj = scenario.state.objects.get_mut(&source).unwrap();
        obj.replacement_definitions = reps.clone().into();
        obj.base_replacement_definitions = std::sync::Arc::new(reps);
    }

    /// CR 614.17b: the aggregate arms of
    /// `resolution_cost_includes_impossible_event`, pinned from both sides.
    ///
    /// `Composite` is `.any()` — CR 614.17b's "a cost that INCLUDES that event"
    /// — and `OneOf` is `.all()`, because CR 118.12a pays exactly one option, so
    /// a disjunctive cost is unchoosable only when EVERY option is. The two are
    /// the De Morgan dual of `can_pay_resolution`'s `.all()` / `.any()`.
    ///
    /// Affordability is held CONSTANT across the pair: every leg is affordable
    /// at life 20, and the row asserts the life totals so that stays true.
    ///
    /// Revert probe: writing the `OneOf` arm as `.any()` makes `mixed_oneof`
    /// answer `true` and fails assertion (iii) on the same board that keeps
    /// `counter_composite` answering `true`.
    #[test]
    fn resolution_cost_prohibition_covers_composite_and_disjunctive_shapes() {
        use crate::types::player::PlayerCounterKind;

        let poison5 = AbilityCost::GetPlayerCounters {
            counter_kind: PlayerCounterKind::Poison,
            count: 5,
        };
        let poison3 = AbilityCost::GetPlayerCounters {
            counter_kind: PlayerCounterKind::Poison,
            count: 3,
        };
        let pay_life_1 = AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: 1 },
        };
        let counter_composite = AbilityCost::Composite {
            costs: vec![poison5.clone(), pay_life_1.clone()],
        };
        let control_composite = AbilityCost::Composite {
            costs: vec![pay_life_1.clone(), pay_life_1.clone()],
        };
        let mixed_oneof = AbilityCost::OneOf {
            costs: vec![poison5.clone(), pay_life_1.clone()],
        };
        let all_impossible_oneof = AbilityCost::OneOf {
            costs: vec![poison5, poison3],
        };

        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Source", 1, 1).id();
        let ability = ResolvedAbility::new(
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::SelfRef,
            },
            Vec::new(),
            src,
            P0,
        );
        let scope = PaymentScope::Resolution {
            ability: &ability,
            cost_move_root: ResolutionCostMoveRoot::EffectPayCost,
            origin: ResolutionPaymentOrigin::FreshChoice,
        };

        // (v) + (vi) CLEAN board: the instrument fires only on the prohibition,
        // and every leg is affordable at life 20.
        assert_eq!(
            scenario.state.players[P0.0 as usize].life, 20,
            "affordability is held constant across the pair"
        );
        for (name, cost) in [
            ("counter_composite", &counter_composite),
            ("control_composite", &control_composite),
            ("mixed_oneof", &mixed_oneof),
            ("all_impossible_oneof", &all_impossible_oneof),
        ] {
            assert!(
                !resolution_cost_includes_impossible_event(&scenario.state, P0, cost, &ability),
                "{name} must not be prohibited on a clean board"
            );
            assert!(
                can_pay(&scenario.state, P0, src, cost, &scope),
                "{name} must be payable on a clean board"
            );
        }

        install_any_player_counter_prohibition(&mut scenario);
        assert_eq!(
            scenario.state.players[P0.0 as usize].life, 20,
            "installing the prohibition must not change affordability"
        );

        // (i) `Composite` INCLUDES an impossible component ⇒ prohibited.
        assert!(
            resolution_cost_includes_impossible_event(
                &scenario.state,
                P0,
                &counter_composite,
                &ability
            ),
            "a Composite including a prohibited counter gain must be prohibited"
        );
        // Control cost: same board, same prohibition, same affordability.
        assert!(
            !resolution_cost_includes_impossible_event(
                &scenario.state,
                P0,
                &control_composite,
                &ability
            ),
            "a Composite with no counter component must not be prohibited"
        );

        // (ii) The payability oracle follows the leaves.
        assert!(
            !can_pay(&scenario.state, P0, src, &counter_composite, &scope),
            "can_pay must refuse a Composite whose payment includes an impossible event"
        );
        assert!(
            can_pay(&scenario.state, P0, src, &control_composite, &scope),
            "can_pay must still accept the control Composite"
        );

        // (iii) The `.any()`-leak guard: one payable option keeps the whole
        // disjunctive cost choosable (CR 118.12a).
        assert!(
            !resolution_cost_includes_impossible_event(&scenario.state, P0, &mixed_oneof, &ability),
            "a OneOf with one payable option must not be prohibited"
        );
        assert!(
            can_pay(&scenario.state, P0, src, &mixed_oneof, &scope),
            "a OneOf with one payable option must stay payable"
        );

        // (iv) Its paired opposite: every option impossible ⇒ prohibited.
        assert!(
            resolution_cost_includes_impossible_event(
                &scenario.state,
                P0,
                &all_impossible_oneof,
                &ability
            ),
            "a OneOf whose every option is impossible must be prohibited"
        );
        assert!(
            !can_pay(&scenario.state, P0, src, &all_impossible_oneof, &scope),
            "a OneOf whose every option is impossible must not be payable"
        );
    }

    /// CR 614.17b: "If an event can't happen, a player can't choose to pay a
    /// cost that includes that event" — at `PaymentScope::Activation`.
    ///
    /// Wall of Roots' mana ability costs `EffectCost { PutCounter { SelfRef } }`;
    /// Solemnity's second sentence is a CR 614.17 can't-effect on exactly that
    /// placement. Activation never consults
    /// `resolution_cost_includes_impossible_event` and
    /// `is_payable_for_activation` admits every `EffectCost` unconditionally, so
    /// the refusal inside the payment arm is the only answer available here.
    ///
    /// Revert probe: rewriting that arm's `let prevented =
    /// self_counter_placement_is_prohibited(…)` as `let prevented = false` makes
    /// the payer answer `Paid` on a board where the counter is prevented, failing
    /// (ii) and (iii).
    #[test]
    fn activation_self_counter_cost_under_solemnity_is_refused() {
        let mut scenario = GameScenario::new();
        let wall = scenario.add_creature(P0, "Wall of Roots", 0, 5).id();
        let cost = AbilityCost::EffectCost {
            effect: Box::new(Effect::PutCounter {
                counter_type: CounterType::PowerToughness {
                    power: 0,
                    toughness: -1,
                },
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::SelfRef,
            }),
        };

        // (i) Reach guard: the same cost on the same board is payable before the
        // prohibition exists, so (ii) and (iii) cannot pass upstream of the arm.
        assert!(
            can_pay_activation(&scenario.state, wall, &cost),
            "an unprohibited self-counter activation cost must be payable"
        );

        scenario.add_enchantment_from_oracle(
            P0,
            "Solemnity",
            "Players can't get counters.\n\
             Counters can't be put on artifacts, creatures, enchantments, or lands.",
        );

        // (ii) The ability is no longer activatable.
        assert!(
            !can_pay_activation(&scenario.state, wall, &cost),
            "a prevented counter placement must make the activation cost unpayable"
        );

        // (iii) CR 601.2h: the payer refuses rather than reporting a cost whose
        // event the replacement swallowed.
        let refused = pay_ability_cost_for_activation(
            &mut scenario.state,
            P0,
            wall,
            &cost,
            Some(0),
            &mut None,
            &mut Vec::new(),
        );
        assert!(
            matches!(refused, Err(EngineError::ActionNotAllowed(_))),
            "a prevented counter-placement cost must refuse activation, got {refused:?}"
        );
    }

    /// Maralen of the Mornsong, verbatim Oracle text: a CR 121.3 can't-draw effect.
    const MARALEN_ORACLE: &str = "Players can't draw cards.\n\
        At the beginning of each player's draw step, that player loses 3 life, searches \
        their library for a card, puts it into their hand, then shuffles.";

    /// Stinkweed Imp, verbatim Oracle text: Dredge 5 makes every individual
    /// draw a replacement choice while the library holds five or more cards.
    const STINKWEED_IMP_ORACLE: &str = "Flying\n\
        Whenever this creature deals combat damage to a creature, destroy that creature.\n\
        Dredge 5 (If you would draw a card, you may mill five cards instead. If you do, \
        return this card from your graveyard to your hand.)";

    fn draw_effect_cost(count: i32) -> AbilityCost {
        AbilityCost::EffectCost {
            effect: Box::new(Effect::Draw {
                count: QuantityExpr::Fixed { value: count },
                target: TargetFilter::Controller,
            }),
        }
    }

    /// CR 614.17b + CR 121.3: "If an event can't happen, a player can't choose
    /// to pay a cost that includes that event" — for a draw cost at
    /// `PaymentScope::Activation`. As with the counter cost above, activation
    /// never consults `resolution_cost_includes_impossible_event`, so the gate
    /// inside the `Draw` pay arm is the only refusal available.
    ///
    /// Revert probe: dropping that gate lets (iii) report `Paid` under Maralen.
    #[test]
    fn activation_draw_cost_under_cant_draw_is_refused() {
        let mut scenario = GameScenario::new();
        scenario.with_library_top(P0, &["Top", "Second", "Third"]);
        let source = scenario.add_creature(P0, "Draw Cost Source", 1, 1).id();
        let cost = draw_effect_cost(1);

        // (i) Reach guard: the draw cost is payable before the prohibition exists.
        assert!(
            can_pay_activation(&scenario.state, source, &cost),
            "an unprohibited draw cost must be payable at activation"
        );

        // (ii) Paying it draws one card for the activating player.
        let mut paid_state = scenario.state.clone();
        let hand_before = paid_state.players[P0.0 as usize].hand.len();
        let paid = pay_ability_cost_for_activation(
            &mut paid_state,
            P0,
            source,
            &cost,
            Some(0),
            &mut None,
            &mut Vec::new(),
        );
        assert!(
            matches!(paid, Ok(PaymentOutcome::Paid)),
            "an unprohibited draw cost must pay, got {paid:?}"
        );
        assert_eq!(
            paid_state.players[P0.0 as usize].hand.len(),
            hand_before + 1,
            "paying a draw cost must draw the card"
        );

        scenario.add_creature_from_oracle(P0, "Maralen of the Mornsong", 2, 3, MARALEN_ORACLE);

        // (iii) Under a can't-draw effect the cost can't be chosen.
        assert!(
            !can_pay_activation(&scenario.state, source, &cost),
            "a draw cost must be unpayable while its drawer can't draw"
        );
        let refused = pay_ability_cost_for_activation(
            &mut scenario.state,
            P0,
            source,
            &cost,
            Some(0),
            &mut None,
            &mut Vec::new(),
        );
        assert!(
            matches!(refused, Err(EngineError::ActionNotAllowed(_))),
            "a can't-draw effect must refuse the draw cost, got {refused:?}"
        );
    }

    /// Spirit of the Labyrinth, verbatim Oracle text: a CR 121.2b one-card-per-turn limit for every player.
    const SPIRIT_OF_THE_LABYRINTH_ORACLE: &str =
        "Each player can't draw more than one card each turn.";

    /// Narset, Parter of Veils, verbatim Oracle text (Scryfall form, real U+2212 minus): a CR 121.2b
    /// one-card-per-turn limit on the controller's opponents only.
    const NARSET_PARTER_OF_VEILS_ORACLE: &str = "Each opponent can't draw more than one card each turn.\n\
        \u{2212}2: Look at the top four cards of your library. You may reveal a noncreature, nonland card from \
        among them and put it into your hand. Put the rest on the bottom of your library in a random order.";

    /// A resolution ability controlled by P0 whose effect is never read by the draw-cost predicates.
    fn draw_cost_ability(source: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Any,
            },
            vec![],
            source,
            P0,
        )
    }

    /// CR 702.24a + CR 121.2 + CR 614.11a: a pause on one leg hands back only the later legs; the paused
    /// instruction's own remaining draws belong to the active draw frame.
    #[test]
    fn a_paused_draw_leg_hands_back_only_later_legs() {
        let draw_one = draw_effect_cost(1);
        let rows = [
            (
                AbilityCost::Composite {
                    costs: vec![draw_one.clone(), draw_one.clone(), draw_one.clone()],
                },
                Some(AbilityCost::Composite {
                    costs: vec![draw_one.clone(), draw_one.clone()],
                }),
            ),
            // A one-leg tail collapses to its leaf.
            (
                AbilityCost::Composite {
                    costs: vec![draw_one.clone(), draw_one.clone()],
                },
                Some(draw_one.clone()),
            ),
            // One three-card instruction: the frame owns its remaining draws, nothing is handed back.
            (draw_effect_cost(3), None),
            (draw_one, None),
        ];
        for (cost, expected_suffix) in rows {
            let mut scenario = GameScenario::new();
            scenario.with_library_top(P0, &["L1", "L2", "L3", "L4", "L5", "L6", "L7"]);
            scenario
                .add_creature_to_graveyard(P0, "Stinkweed Imp", 1, 2)
                .from_oracle_text(STINKWEED_IMP_ORACLE);
            let source = scenario.add_creature(P0, "Draw Cost Source", 1, 1).id();
            let ability = draw_cost_ability(source);

            let outcome = pay_ability_cost_for_resolution(
                &mut scenario.state,
                P0,
                &cost,
                &ability,
                &mut Vec::new(),
            );

            let Ok(PaymentOutcome::Paused { remaining_cost }) = outcome else {
                panic!("Dredge must pause the first draw of {cost:?}, got {outcome:?}");
            };
            assert!(
                matches!(
                    scenario.state.waiting_for,
                    WaitingFor::ReplacementChoice { .. }
                ),
                "the pause is the Dredge replacement choice"
            );
            assert_eq!(
                remaining_cost, expected_suffix,
                "the pause hands back exactly the later legs of {cost:?}"
            );
            if cost == draw_effect_cost(3) {
                assert!(
                    scenario.state.active_draw_sequence().is_some(),
                    "the paused three-card instruction's remaining draws stay with its draw frame"
                );
            }
        }
    }

    /// CR 614.17b + CR 121.2b: draw legs that are each drawable are judged together against a one-card limit,
    /// by both the choice-time predicate and the payability authority. A non-draw leg between two draw legs
    /// neither drops nor double-counts them.
    #[test]
    fn draw_legs_are_judged_together_under_a_per_turn_limit() {
        let mut scenario = GameScenario::new();
        scenario.with_library_top(P0, &["L1", "L2", "L3"]);
        let source = scenario.add_creature(P0, "Draw Cost Source", 1, 1).id();
        scenario.add_creature_from_oracle(
            P1,
            "Spirit of the Labyrinth",
            3,
            1,
            SPIRIT_OF_THE_LABYRINTH_ORACLE,
        );
        let ability = draw_cost_ability(source);
        let state = &scenario.state;
        let draw_one = draw_effect_cost(1);
        let mana_one = AbilityCost::Mana {
            cost: ManaCost::generic(1),
        };

        // Reach guard: one draw is within the limit.
        let one_leg = AbilityCost::Composite {
            costs: vec![draw_one.clone()],
        };
        assert!(!resolution_cost_includes_impossible_event(
            state, P0, &one_leg, &ability
        ));
        assert!(can_pay_resolution(state, P0, &one_leg, &ability));

        let two_legs = AbilityCost::Composite {
            costs: vec![draw_one.clone(), draw_one.clone()],
        };
        assert!(
            resolution_cost_includes_impossible_event(state, P0, &two_legs, &ability),
            "two one-card legs can't be chosen under a one-card limit"
        );
        assert!(
            !can_pay_resolution(state, P0, &two_legs, &ability),
            "two one-card legs can't be paid under a one-card limit"
        );

        // Reach guard: a non-draw leg adds nothing to the drawer's total.
        let draw_and_mana = AbilityCost::Composite {
            costs: vec![draw_one.clone(), mana_one.clone()],
        };
        assert!(!resolution_cost_includes_impossible_event(
            state,
            P0,
            &draw_and_mana,
            &ability
        ));
        // The mana leg's own arm answers false, so only the aggregate can make this true.
        let draw_mana_draw = AbilityCost::Composite {
            costs: vec![draw_one.clone(), mana_one, draw_one],
        };
        assert!(
            resolution_cost_includes_impossible_event(state, P0, &draw_mana_draw, &ability),
            "draw legs separated by a non-draw leg are still summed"
        );
    }

    /// CR 121.3a + CR 121.2b: the aggregate is keyed on the DRAWER (the ability's controller here), never on
    /// the payer. Narset limits only her controller's opponents.
    #[test]
    fn draw_legs_are_summed_per_drawer_not_per_payer() {
        let two_legs = AbilityCost::Composite {
            costs: vec![draw_effect_cost(1), draw_effect_cost(1)],
        };
        for (narset_controller, expected_impossible) in [(P1, true), (P0, false)] {
            let mut scenario = GameScenario::new();
            scenario.with_library_top(P0, &["L1", "L2", "L3"]);
            scenario.with_library_top(P1, &["M1", "M2", "M3"]);
            let source = scenario.add_creature(P0, "Draw Cost Source", 1, 1).id();
            scenario.add_planeswalker_from_oracle(
                narset_controller,
                "Narset, Parter of Veils",
                "Narset",
                5,
                NARSET_PARTER_OF_VEILS_ORACLE,
            );
            let ability = draw_cost_ability(source);

            assert_eq!(
                resolution_cost_includes_impossible_event(&scenario.state, P1, &two_legs, &ability),
                expected_impossible,
                "payer P1, drawer P0, Narset controlled by {narset_controller:?}"
            );
        }
    }

    /// CR 118.5: a zero-card draw total includes no draw, so it is drawable even under a can't-draw effect.
    #[test]
    fn a_zero_card_draw_total_is_drawable() {
        let mut scenario = GameScenario::new();
        scenario.with_library_top(P0, &["L1", "L2", "L3"]);
        let source = scenario.add_creature(P0, "Draw Cost Source", 1, 1).id();
        scenario.add_creature_from_oracle(P0, "Maralen of the Mornsong", 2, 3, MARALEN_ORACLE);
        let ability = draw_cost_ability(source);

        // Reach guard: Maralen is live, so a one-card draw is not drawable.
        let frame = DrawLegFrame::Resolution { ability: &ability };
        assert!(!draw_legs_are_drawable(
            &scenario.state,
            &[draw_effect_cost(1)],
            frame
        ));
        assert!(
            draw_legs_are_drawable(&scenario.state, &[draw_effect_cost(0)], frame),
            "a zero-card draw cost includes no draw"
        );
    }

    /// CR 118.5 + CR 614.17b: the fresh resolution entry's choice gate admits a zero-card draw cost under a
    /// can't-draw effect, because such a cost includes no draw event.
    ///
    /// Revert probe: making `draw_legs_are_drawable` treat a zero total as undrawable fails the Draw0 row.
    #[test]
    fn a_zero_card_draw_cost_is_paid_fresh_under_a_cant_draw_effect() {
        let mut scenario = GameScenario::new();
        scenario.with_library_top(P0, &["L1", "L2", "L3"]);
        let source = scenario.add_creature(P0, "Draw Cost Source", 1, 1).id();
        scenario.add_creature_from_oracle(P1, "Maralen of the Mornsong", 2, 3, MARALEN_ORACLE);
        let ability = draw_cost_ability(source);

        // Reach guard: the board refuses a fresh one-card draw cost.
        let mut refused_state = scenario.state.clone();
        let refused = pay_ability_cost_for_resolution(
            &mut refused_state,
            P0,
            &draw_effect_cost(1),
            &ability,
            &mut Vec::new(),
        );
        assert!(
            matches!(refused, Ok(PaymentOutcome::Failed { .. })),
            "a fresh one-card draw cost must be refused under Maralen, got {refused:?}"
        );

        let paid = pay_ability_cost_for_resolution(
            &mut scenario.state,
            P0,
            &draw_effect_cost(0),
            &ability,
            &mut Vec::new(),
        );
        assert!(
            matches!(paid, Ok(PaymentOutcome::Paid)),
            "a zero-card draw cost includes no draw, so the fresh gate admits it, got {paid:?}"
        );
    }

    /// CR 118.12 + CR 614.17b + CR 118.11: on one board, the fresh entry refuses a draw cost its drawer can't
    /// draw, while the latched entry resumes a choice already made: it settles `Paid` and the draw is
    /// clamped as it happens.
    ///
    /// Revert probe: pointing `resume_ability_cost_for_resolution` at the fresh entry makes the latched row
    /// `Failed`.
    #[test]
    fn the_latched_entry_does_not_regate_a_chosen_payment() {
        for maralen in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.with_library_top(P0, &["L1", "L2", "L3"]);
            let source = scenario.add_creature(P0, "Draw Cost Source", 1, 1).id();
            if maralen {
                scenario.add_creature_from_oracle(
                    P1,
                    "Maralen of the Mornsong",
                    2,
                    3,
                    MARALEN_ORACLE,
                );
            }
            let ability = draw_cost_ability(source);
            let cost = draw_effect_cost(1);
            let hand_before = scenario.state.players[P0.0 as usize].hand.len();

            let mut fresh_state = scenario.state.clone();
            let fresh = pay_ability_cost_for_resolution(
                &mut fresh_state,
                P0,
                &cost,
                &ability,
                &mut Vec::new(),
            );
            let fresh_hand_delta = fresh_state.players[P0.0 as usize].hand.len() - hand_before;
            if !maralen {
                // Reach guard: without a can't-draw effect the fresh entry pays and draws.
                assert!(matches!(fresh, Ok(PaymentOutcome::Paid)), "got {fresh:?}");
                assert_eq!(
                    fresh_hand_delta, 1,
                    "an unrestricted draw cost draws its card"
                );
                continue;
            }
            assert!(
                matches!(fresh, Ok(PaymentOutcome::Failed { .. })),
                "the fresh entry refuses a draw its drawer can't draw, got {fresh:?}"
            );
            assert_eq!(fresh_hand_delta, 0, "a refused choice pays nothing");

            let latched = resume_ability_cost_for_resolution(
                &mut scenario.state,
                P0,
                &cost,
                &ability,
                &mut Vec::new(),
            );
            assert!(
                matches!(latched, Ok(PaymentOutcome::Paid)),
                "the latched entry never re-gates a choice already made, got {latched:?}"
            );
            assert_eq!(
                scenario.state.players[P0.0 as usize].hand.len(),
                hand_before,
                "the latched draw is clamped by the can't-draw effect as it happens"
            );
        }
    }

    /// CR 614.17b + CR 118.12 + CR 118.11: both prevented-event legs — a counter on the source and a
    /// counter on the payer — are refused as a CHOICE (the fresh entry fails the whole `Composite` and pays
    /// nothing), while a latched resume completes the prevented leg as paid and still pays the later
    /// mana leg. Class coverage: no printed resolution `Composite` carries a `GetPlayerCounters` leg, so
    /// its latched production entries are reached here through the shared authority.
    ///
    /// Revert probe: making `PaymentScope::prevented_event_refuses_payment` return `true` for
    /// `LatchedSuffix` turns every Solemnity + latched row `Failed` with no red mana.
    #[test]
    fn a_latched_resume_completes_a_prevented_counter_event() {
        let probe_counter = CounterType::Generic("probe".to_string());
        let red_mana_leg = AbilityCost::EffectCost {
            effect: Box::new(Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![ManaColor::Red],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            }),
        };
        let prevented_legs = [
            (
                "player counter",
                AbilityCost::GetPlayerCounters {
                    counter_kind: PlayerCounterKind::Poison,
                    count: 1,
                },
            ),
            (
                "source counter",
                AbilityCost::EffectCost {
                    effect: Box::new(Effect::PutCounter {
                        counter_type: probe_counter.clone(),
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::SelfRef,
                    }),
                },
            ),
        ];

        for (leg_name, leg) in prevented_legs {
            let is_player_leg = matches!(leg, AbilityCost::GetPlayerCounters { .. });
            let cost = AbilityCost::Composite {
                costs: vec![leg, red_mana_leg.clone()],
            };
            assert!(
                supported_at_resolution(&cost),
                "{leg_name}: the composite must be a resolution-payable shape"
            );
            for solemnity in [false, true] {
                let mut scenario = GameScenario::new();
                let source = scenario
                    .add_enchantment_from_oracle(P0, "Counter Cost Source", "")
                    .id();
                if solemnity {
                    scenario.add_enchantment_from_oracle(
                        P0,
                        "Solemnity",
                        "Players can't get counters.\n\
                         Counters can't be put on artifacts, creatures, enchantments, or lands.",
                    );
                }
                let ability = draw_cost_ability(source);

                for latched in [false, true] {
                    let mut state = scenario.state.clone();
                    let outcome = if latched {
                        resume_ability_cost_for_resolution(
                            &mut state,
                            P0,
                            &cost,
                            &ability,
                            &mut Vec::new(),
                        )
                    } else {
                        pay_ability_cost_for_resolution(
                            &mut state,
                            P0,
                            &cost,
                            &ability,
                            &mut Vec::new(),
                        )
                    };
                    let red_mana = state.players[P0.0 as usize]
                        .mana_pool
                        .count_color(ManaType::Red);
                    let poison =
                        state.players[P0.0 as usize].player_counter(&PlayerCounterKind::Poison);
                    let source_counters = state.objects[&source]
                        .counters(Reader::Outside)
                        .get(&probe_counter)
                        .copied()
                        .unwrap_or(0);
                    let placed_counters = if is_player_leg {
                        poison
                    } else {
                        source_counters
                    };
                    let row = format!("{leg_name}, solemnity={solemnity}, latched={latched}");

                    if !solemnity {
                        // Reach guard: without the prohibition both entries pay both legs, so
                        // the counter leg genuinely executes on this path.
                        assert!(
                            matches!(outcome, Ok(PaymentOutcome::Paid)),
                            "{row}: {outcome:?}"
                        );
                        assert_eq!(red_mana, 1, "{row}: the mana leg is paid");
                        assert_eq!(
                            placed_counters, 1,
                            "{row}: the counter leg places its counter"
                        );
                        continue;
                    }
                    assert_eq!(placed_counters, 0, "{row}: Solemnity prevents the counter");
                    if latched {
                        assert!(
                            matches!(outcome, Ok(PaymentOutcome::Paid)),
                            "{row}: a latched prevented counter completes as paid, got {outcome:?}"
                        );
                        assert_eq!(red_mana, 1, "{row}: the later mana leg is still paid");
                    } else {
                        assert!(
                            matches!(outcome, Ok(PaymentOutcome::Failed { .. })),
                            "{row}: the fresh choice is refused, got {outcome:?}"
                        );
                        assert_eq!(red_mana, 0, "{row}: a refused choice pays nothing");
                    }
                }
            }
        }
    }

    // ---------------------------------------------------------------------
    // Resolution-scope `AbilityCost::TapCreatures` payment bounds.
    //
    // The resolution registration site below (`pay_ability_cost_inner`'s
    // `TapCreatures` @ `PaymentScope::Resolution` arm) emits the
    // `WaitingFor::PayCost { count, min_count }` window that
    // `casting_costs::pay_tap_creatures_selection` later validates against.
    // That validator is SHARED with the activation/casting path, which moved
    // from an exact-match check to a `[min_count, count]` range check to
    // support the CR 107.3a X-sentinel ("Tap X untapped …"). The hardcoded
    // `min_count: 0` here was harmless under exact-match and load-bearing
    // (and wrong — CR 601.2h forbids partial payment) under the range check.
    // ---------------------------------------------------------------------

    /// Stub resolution ability for the tap-cost arm. The effect body is never
    /// read by the `TapCreatures` arm (it only uses the ability for
    /// `FilterContext`), so a trivial self-counter effect suffices.
    fn tap_cost_stub_ability(src: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::SelfRef,
            },
            Vec::new(),
            src,
            P0,
        )
    }

    /// Drive the real resolution-time payment entry point
    /// (`pay_ability_cost_inner` @ `PaymentScope::Resolution`, the path
    /// `effects::pay` takes for a reflexive "you may tap N creatures" cost).
    fn pay_tap_cost_at_resolution(
        state: &mut GameState,
        src: ObjectId,
        ability: &ResolvedAbility,
        requirement: TapCreaturesRequirement,
    ) -> PaymentOutcome {
        let cost = AbilityCost::TapCreatures {
            requirement,
            filter: TargetFilter::Typed(TypedFilter::creature()),
            direction: TapStateChange::Tap,
        };
        pay_ability_cost_inner(
            state,
            P0,
            src,
            &cost,
            &mut Vec::new(),
            &PaymentScope::Resolution {
                ability,
                cost_move_root: ResolutionCostMoveRoot::EffectPayCost,
                origin: ResolutionPaymentOrigin::FreshChoice,
            },
            None,
            None,
            None,
            false,
        )
        .expect("resolution-time tap-creatures payment must not error")
    }

    /// Read the emitted `[min_count, count]` payment window plus the offered
    /// choices out of `state.waiting_for`, failing loudly if the arm did not
    /// surface a `TapCreatures` PayCost prompt at all.
    fn emitted_tap_cost_window(state: &GameState) -> (usize, usize, Vec<ObjectId>) {
        match &state.waiting_for {
            WaitingFor::PayCost {
                kind: PayCostKind::TapCreatures { .. },
                choices,
                count,
                min_count,
                resume: CostResume::Resolution,
                ..
            } => (*min_count, *count, choices.clone()),
            other => panic!("expected a resolution TapCreatures PayCost prompt, got {other:?}"),
        }
    }

    /// CR 601.2h ("Partial payments are not allowed") regression discriminator
    /// for the resolution-scope registration site. Kitt-Kanto-shaped: a fixed
    /// `count: 2` reflexive tap cost with exactly two eligible untapped
    /// creatures.
    ///
    /// Reverting the `min_count` fix (back to the hardcoded `min_count: 0`)
    /// flips BOTH assertions below: the emitted floor becomes `0`, and the
    /// shared range validator then returns `Ok(())` for a one-creature
    /// selection — silently letting a "tap two creatures" cost be paid by
    /// tapping one.
    #[test]
    fn resolution_fixed_tap_cost_rejects_partial_payment() {
        let mut scenario = GameScenario::new();
        let src = scenario
            .add_creature(P0, "Kitt Kanto, Mayhem Diva", 2, 3)
            .id();
        scenario.add_creature(P0, "Helper", 1, 1);
        let ability = tap_cost_stub_ability(src);

        let outcome = pay_tap_cost_at_resolution(
            &mut scenario.state,
            src,
            &ability,
            TapCreaturesRequirement::count(2),
        );
        assert!(
            matches!(outcome, PaymentOutcome::Paused { .. }),
            "a payable fixed tap cost must pause for the player's selection, got {outcome:?}"
        );

        let (min_count, count, choices) = emitted_tap_cost_window(&scenario.state);
        assert_eq!(choices.len(), 2, "both untapped creatures must be offered");

        // Positive reach guard: the one-creature selection really is drawn from
        // the offered choice set, so the rejection below is the range check
        // firing and not the eligibility pre-check.
        let partial = vec![choices[0]];
        assert!(
            choices.contains(&partial[0]),
            "reach guard: the partial selection must be an eligible choice"
        );

        // BEHAVIORAL discriminator, asserted BEFORE the shape assertions so a
        // revert fails here on the real consequence rather than on the window
        // shape: the emitted `[min_count, count]` window is threaded verbatim
        // into the shared validator exactly as `engine.rs`'s
        // `CostResume::Resolution` handler threads it. With the hardcoded
        // `min_count: 0` this call returns `Ok(())` and TAPS ONE CREATURE to
        // pay a "tap two creatures" cost.
        let err = crate::game::casting_costs::pay_tap_creatures_selection(
            &mut scenario.state,
            PlayerId(0),
            min_count,
            count,
            TapCreaturesSelectionMode::Fixed,
            TapStateChange::Tap,
            &choices,
            &partial,
            &mut Vec::new(),
        )
        .expect_err("CR 601.2h: tapping 1 of a required 2 creatures is a partial payment");
        assert!(
            matches!(err, EngineError::InvalidAction(_)),
            "partial payment must be an InvalidAction, got {err:?}"
        );
        assert!(
            !scenario.state.objects[&partial[0]].tapped,
            "a rejected partial payment must not tap anything"
        );

        // Secondary shape pin on the emitted window itself.
        assert_eq!(
            count, 2,
            "the fixed requirement's upper bound is the printed count"
        );
        assert_eq!(
            min_count, 2,
            "CR 601.2h: a fixed `count: 2` cost must advertise a floor of 2, not 0"
        );
    }

    /// Sibling of the discriminator: full payment of the same fixed cost is
    /// still accepted and actually taps both creatures (the fix narrows the
    /// window, it must not break the legal payment).
    #[test]
    fn resolution_fixed_tap_cost_accepts_full_payment() {
        let mut scenario = GameScenario::new();
        let src = scenario
            .add_creature(P0, "Kitt Kanto, Mayhem Diva", 2, 3)
            .id();
        scenario.add_creature(P0, "Helper", 1, 1);
        let ability = tap_cost_stub_ability(src);

        pay_tap_cost_at_resolution(
            &mut scenario.state,
            src,
            &ability,
            TapCreaturesRequirement::count(2),
        );
        let (min_count, count, choices) = emitted_tap_cost_window(&scenario.state);

        crate::game::casting_costs::pay_tap_creatures_selection(
            &mut scenario.state,
            PlayerId(0),
            min_count,
            count,
            TapCreaturesSelectionMode::Fixed,
            TapStateChange::Tap,
            &choices,
            &choices,
            &mut Vec::new(),
        )
        .expect("CR 601.2h: tapping exactly the required 2 creatures is a legal full payment");
        assert!(
            choices.iter().all(|id| scenario.state.objects[id].tapped),
            "a full payment must tap every chosen creature"
        );
    }

    /// `count: 1` boundary, the other real resolution-scope card shape today —
    /// Meanders Guide ("you may tap another untapped Merfolk you control").
    /// Only the COUNT axis is reproduced here; the card's `Merfolk`/`Another`
    /// filter is orthogonal to the payment window under test, and the wider
    /// `creature` filter deliberately offers TWO eligible creatures so the
    /// `(1, 1)` window is proven to come from the requirement rather than from
    /// coinciding with the eligible-set size.
    ///
    /// Reverting the fix makes the empty selection legal — a "tap an untapped
    /// creature you control" cost paid by tapping nothing.
    #[test]
    fn resolution_single_tap_cost_rejects_empty_selection() {
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Meanders Guide", 1, 2).id();
        scenario.add_creature(P0, "Helper", 1, 1);
        let ability = tap_cost_stub_ability(src);

        pay_tap_cost_at_resolution(
            &mut scenario.state,
            src,
            &ability,
            TapCreaturesRequirement::count(1),
        );
        let (min_count, count, choices) = emitted_tap_cost_window(&scenario.state);

        // BEHAVIORAL discriminator first: with the hardcoded `min_count: 0`
        // this returns `Ok(())`, paying a "tap an untapped creature you
        // control" cost by tapping nothing at all.
        let err = crate::game::casting_costs::pay_tap_creatures_selection(
            &mut scenario.state,
            PlayerId(0),
            min_count,
            count,
            TapCreaturesSelectionMode::Fixed,
            TapStateChange::Tap,
            &choices,
            &[],
            &mut Vec::new(),
        )
        .expect_err(
            "CR 601.2h: paying a `count: 1` tap cost with zero creatures is a partial payment",
        );
        assert!(
            matches!(err, EngineError::InvalidAction(_)),
            "empty selection must be an InvalidAction, got {err:?}"
        );
        assert!(
            choices.iter().all(|id| !scenario.state.objects[id].tapped),
            "a rejected empty payment must not tap anything"
        );

        // Secondary shape pin on the emitted window.
        assert_eq!(
            (min_count, count),
            (1, 1),
            "CR 601.2h: a `count: 1` cost is an exact-1 window even with 2 eligible creatures"
        );

        // The legal one-creature payment still works.
        crate::game::casting_costs::pay_tap_creatures_selection(
            &mut scenario.state,
            PlayerId(0),
            min_count,
            count,
            TapCreaturesSelectionMode::Fixed,
            TapStateChange::Tap,
            &choices,
            &choices[..1],
            &mut Vec::new(),
        )
        .expect("tapping exactly 1 creature satisfies a `count: 1` cost");
        assert!(
            scenario.state.objects[&choices[0]].tapped,
            "the chosen creature must be tapped by the accepted payment"
        );
    }

    /// CR 208.1 + CR 601.2f (Crew CR 702.122a / Saddle CR 702.171a / Teamwork):
    /// the aggregate (Crew/Saddle/Teamwork) shape taps ANY
    /// number of creatures whose total positive power satisfies the comparator,
    /// so its floor stays 0 — unchanged by this fix. This pins that the widened
    /// `(kind, count, min_count)` binding did not leak the fixed-count floor
    /// into the aggregate arm.
    #[test]
    fn resolution_aggregate_tap_cost_keeps_zero_floor() {
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Crewed Vehicle", 1, 1).id();
        scenario.add_creature(P0, "Helper", 1, 1);
        let ability = tap_cost_stub_ability(src);

        let outcome = pay_tap_cost_at_resolution(
            &mut scenario.state,
            src,
            &ability,
            TapCreaturesRequirement::total_power_at_least(2),
        );
        assert!(
            matches!(outcome, PaymentOutcome::Paused { .. }),
            "two 1-power creatures satisfy total power >= 2, got {outcome:?}"
        );

        match &scenario.state.waiting_for {
            WaitingFor::PayCost {
                kind:
                    PayCostKind::TapCreatures {
                        mode: TapCreaturesSelectionMode::Aggregate(aggregate),
                        direction: crate::types::ability::TapStateChange::Tap,
                    },
                count,
                min_count,
                ..
            } => {
                assert_eq!(
                    *min_count, 0,
                    "CR 601.2f: the aggregate form admits any subset size, so the floor is 0"
                );
                assert_eq!(*count, 2, "the aggregate ceiling is the eligible count");
                assert_eq!(
                    aggregate.value, 2,
                    "the advertised comparator value is carried through"
                );
            }
            other => panic!("expected an aggregate TapCreatures PayCost prompt, got {other:?}"),
        }
    }

    /// CR 118.3 + CR 601.2h: the aggregate arm is the case the dedup guard
    /// actually protects. `tap_creatures_signed_total_power` sums `chosen`
    /// with NO dedup, so a repeated id double-counts its power: `[c0, c0]` on
    /// a 1-power creature sums to 2 and spuriously satisfies "total power >=
    /// 2" with only ONE real creature. Without the guard in
    /// `pay_tap_creatures_selection` this returns `Ok(())` and taps a single
    /// 1-power creature to pay a 2-power crew-shaped cost.
    #[test]
    fn resolution_aggregate_tap_cost_rejects_duplicate_creature() {
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Crewed Vehicle", 1, 1).id();
        scenario.add_creature(P0, "Helper", 1, 1);
        let ability = tap_cost_stub_ability(src);

        pay_tap_cost_at_resolution(
            &mut scenario.state,
            src,
            &ability,
            TapCreaturesRequirement::total_power_at_least(2),
        );

        let (min_count, count, choices) = emitted_tap_cost_window(&scenario.state);
        let mode = match &scenario.state.waiting_for {
            WaitingFor::PayCost {
                kind: PayCostKind::TapCreatures { mode, .. },
                ..
            } => *mode,
            other => panic!("expected a TapCreatures PayCost prompt, got {other:?}"),
        };
        assert!(
            matches!(mode, TapCreaturesSelectionMode::Aggregate(_)),
            "reach guard: this test must exercise the Aggregate arm, got {mode:?}"
        );

        // Positive reach guard: ONE creature's power alone does not satisfy the
        // threshold, but the duplicated pair sums to exactly the threshold — so
        // the aggregate check PASSES on this submission and the rejection below
        // can only be the dedup guard firing, not "does not satisfy".
        let single = [choices[0]];
        assert_eq!(
            crate::game::casting_costs::tap_creatures_signed_total_power(&scenario.state, &single),
            1,
            "reach guard: one eligible creature contributes only 1 power"
        );
        let duplicated = vec![choices[0], choices[0]];
        assert_eq!(
            crate::game::casting_costs::tap_creatures_signed_total_power(
                &scenario.state,
                &duplicated
            ),
            2,
            "reach guard: the duplicate double-counts to exactly the threshold, so the aggregate \
             check cannot be what rejects this submission"
        );
        assert!(
            duplicated.iter().all(|id| choices.contains(id)),
            "reach guard: the submitted id must be an eligible choice"
        );

        let err = crate::game::casting_costs::pay_tap_creatures_selection(
            &mut scenario.state,
            PlayerId(0),
            min_count,
            count,
            mode,
            TapStateChange::Tap,
            &choices,
            &duplicated,
            &mut Vec::new(),
        )
        .expect_err("CR 601.2h: one creature cannot pay an aggregate tap cost twice");
        let EngineError::InvalidAction(message) = &err else {
            panic!("a duplicate selection must be an InvalidAction, got {err:?}");
        };
        assert!(
            message.contains("Cannot tap the same creature twice"),
            "the dedup guard must reject this, not the aggregate comparator, got {message:?}"
        );
        assert!(
            choices.iter().all(|id| !scenario.state.objects[id].tapped),
            "a rejected duplicate payment must not tap anything"
        );
    }

    /// Hostile fixture: fewer eligible creatures than the fixed requirement.
    /// The `eligible.len() < min_count` pre-check (CR 118.3) must fail the
    /// payment outright — no `WaitingFor::PayCost` prompt may be surfaced at
    /// all, or the player would be handed an unsatisfiable selection window.
    #[test]
    fn resolution_fixed_tap_cost_fails_without_enough_eligible() {
        let mut scenario = GameScenario::new();
        let src = scenario
            .add_creature(P0, "Kitt Kanto, Mayhem Diva", 2, 3)
            .id();
        // A creature controlled by the OPPONENT and a TAPPED one of P0's own are
        // both ineligible, so only the source itself is a legal choice (1 < 2).
        scenario.add_creature(PlayerId(1), "Opposing Bear", 2, 2);
        let dozing = scenario.add_creature(P0, "Already Tapped", 1, 1).id();
        scenario.state.objects.get_mut(&dozing).unwrap().tapped = true;
        let ability = tap_cost_stub_ability(src);
        let before = scenario.state.waiting_for.clone();

        let outcome = pay_tap_cost_at_resolution(
            &mut scenario.state,
            src,
            &ability,
            TapCreaturesRequirement::count(2),
        );
        assert!(
            matches!(outcome, PaymentOutcome::Failed { .. }),
            "CR 118.3: 1 eligible creature cannot pay a `count: 2` tap cost, got {outcome:?}"
        );
        assert_eq!(
            scenario.state.waiting_for, before,
            "a failed tap cost must not surface an unsatisfiable PayCost prompt"
        );
    }

    /// CR 107.3a: the resolution-scope payability ORACLE (`can_pay_resolution`,
    /// reached in production through the `can_pay_cost` scope dispatcher) must
    /// route the `u32::MAX` X-sentinel through `sacrifice_cost_bounds` like every
    /// other checkpoint. X=0 is a legal announcement, so the cost is payable even
    /// with ZERO eligible creatures on the battlefield.
    ///
    /// Reverting the `can_pay_resolution` fix restores
    /// `eligible.len() >= *count as usize`, i.e. `0 >= u32::MAX as usize`, and
    /// the first assertion below flips to `false`.
    #[test]
    fn resolution_x_sentinel_tap_cost_is_payable_with_zero_eligible() {
        let mut scenario = GameScenario::new();
        // The only permanent is a non-creature, so the creature-typed tap cost
        // has an empty eligible set — the exact hostile shape the sentinel
        // comparison used to fail on.
        let src = scenario.add_artifact_from_oracle(P0, "Powerstone", "").id();
        let ability = tap_cost_stub_ability(src);
        let x_sentinel = AbilityCost::TapCreatures {
            requirement: TapCreaturesRequirement::ResolutionX,
            filter: TargetFilter::Typed(TypedFilter::creature()),
            direction: TapStateChange::Tap,
        };

        // Positive reach guard: prove the eligible set really is empty, so the
        // verdict below is the sentinel bound and not an accidental hit.
        assert!(
            find_eligible_tap_creatures_targets(
                &scenario.state,
                P0,
                &ability,
                &TargetFilter::Typed(TypedFilter::creature()),
                TapStateChange::Tap,
            )
            .is_empty(),
            "reach guard: the fixture must have zero eligible creatures"
        );

        assert!(
            can_pay_resolution(&scenario.state, P0, &x_sentinel, &ability),
            "CR 107.3a: X=0 is a legal announcement, so an X-sentinel resolution \
             tap cost is payable with no eligible creatures"
        );

        // Sibling/negative: a FIXED count is still gated by the eligible set, so
        // the fix widens only the sentinel case.
        assert!(
            !can_pay_resolution(
                &scenario.state,
                P0,
                &AbilityCost::TapCreatures {
                    requirement: TapCreaturesRequirement::count(1),
                    filter: TargetFilter::Typed(TypedFilter::creature()),
                    direction: TapStateChange::Tap,
                },
                &ability,
            ),
            "CR 601.2h: a fixed `count: 1` tap cost is NOT payable with zero eligible creatures"
        );
    }

    /// CR 118.3 + CR 701.26a + CR 101.2: a permanent that can't become tapped
    /// (Ood Sphere's Red-Eye grants exactly this `CantTap` static to the goaded
    /// creature) is not a resource for a resolution-time tap cost. Both
    /// eligibility functions share `casting::tap_state_change_cost_eligible`, so the
    /// single-payer offer (Redcap Raiders' "you may tap an untapped non-Human
    /// creature you control"), the payability probe, and the collective team
    /// payment (Bow to My Command's "they may tap any number of untapped
    /// creatures they control") all exclude it.
    ///
    /// Reverting the `object_cant_tap` conjunct puts the wall back in every set
    /// (`[wall, a]`, `count(2)` payable, `[wall, a, b]`); reverting only one
    /// caller to an inline closure fails that caller's assertion.
    #[test]
    fn resolution_tap_eligibility_excludes_a_permanent_that_cant_become_tapped() {
        let mut scenario = GameScenario::new();
        // A noncreature source added first, so the creature filter never
        // admits it and the eligible sets hold only the creatures below.
        let src = scenario.add_artifact_from_oracle(P0, "Powerstone", "").id();
        let wall = scenario
            .add_creature(P0, "Wall of Wood", 0, 3)
            .with_static_definition(
                StaticDefinition::new(StaticMode::CantTap).affected(TargetFilter::SelfRef),
            )
            .id();
        let a = scenario.add_creature(P0, "Vanilla A", 2, 2).id();
        let b = scenario.add_creature(P1, "Vanilla B", 2, 2).id();
        // `object_cant_tap`'s fast path reads the layer-maintained static
        // presence index.
        evaluate_layers(&mut scenario.state);

        let state = &scenario.state;
        let ability = tap_cost_stub_ability(src);
        let filter = TargetFilter::Typed(TypedFilter::creature());
        let ctx = FilterContext::from_ability(&ability);
        let tap_cost = |count| AbilityCost::TapCreatures {
            requirement: TapCreaturesRequirement::count(count),
            filter: filter.clone(),
            direction: TapStateChange::Tap,
        };

        // Reach guards: the wall is an untapped creature the filter admits and
        // only the restriction stands between it and the eligible set; the
        // source is never a candidate.
        assert!(!state.objects[&wall].tapped);
        assert!(matches_target_filter(state, wall, &filter, &ctx));
        assert!(object_cant_tap(state, wall));
        assert!(!matches_target_filter(state, src, &filter, &ctx));

        assert_eq!(
            find_eligible_tap_creatures_targets(state, P0, &ability, &filter, TapStateChange::Tap),
            vec![a],
            "CR 101.2: a permanent that can't become tapped is never offered"
        );
        assert!(
            !can_pay_resolution(state, P0, &tap_cost(2), &ability),
            "CR 118.3: the restricted wall can't help pay a `count: 2` tap cost"
        );
        // Positive sibling: the unrestricted creature still pays `count: 1`.
        assert!(can_pay_resolution(state, P0, &tap_cost(1), &ability));
        assert_eq!(
            find_eligible_team_tap_creatures_targets(state, &[P0, P1], &ability, &filter),
            vec![a, b],
            "CR 101.2: the collective team set excludes the restricted wall too"
        );
    }

    /// CR 118.3 + CR 601.2h: a resolution-time (unless / ward-style / optional
    /// "you may pay") composite of two chosen hand-discard legs is payable only
    /// when two DISTINCT cards can be discarded. The per-leg check alone passes a
    /// lone Island for both legs, then the second leg fails after the first
    /// discarded it (a partial payment).
    ///
    /// Reverting the joint-discard conjunct in `can_pay_resolution`'s Composite
    /// arm flips the `[Island]` assertion below to `true`.
    #[test]
    fn resolution_composite_discard_legs_need_distinct_cards() {
        let island_leg = AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: Some(TargetFilter::Typed(
                TypedFilter::default().subtype("Island".to_string()),
            )),
            selection: CardSelectionMode::Chosen,
            self_scope: DiscardSelfScope::FromHand,
        };
        let any_leg = AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: CardSelectionMode::Chosen,
            self_scope: DiscardSelfScope::FromHand,
        };
        let composite = AbilityCost::Composite {
            costs: vec![island_leg, any_leg],
        };

        let payable_with_hand = |hand: &[bool]| {
            let mut scenario = GameScenario::new();
            let src = scenario.add_creature(P0, "Warded Bear", 2, 2).id();
            for (i, &is_island) in hand.iter().enumerate() {
                let id = scenario.add_card_to_hand(P0, &format!("Hand Card {i}"));
                if is_island {
                    scenario
                        .state
                        .objects
                        .get_mut(&id)
                        .unwrap()
                        .card_types
                        .subtypes
                        .push("Island".to_string());
                }
            }
            let ability = tap_cost_stub_ability(src);
            let hand_before = scenario.state.players[0].hand.clone();
            let payable = can_pay(
                &scenario.state,
                P0,
                src,
                &composite,
                &PaymentScope::Resolution {
                    ability: &ability,
                    cost_move_root: ResolutionCostMoveRoot::EffectPayCost,
                    origin: ResolutionPaymentOrigin::FreshChoice,
                },
            );
            assert_eq!(
                scenario.state.players[0].hand, hand_before,
                "the payability pre-flight must not move any card"
            );
            payable
        };

        // Positive reach guard: an Island plus a second card pays both legs.
        assert!(payable_with_hand(&[true, false]));
        // Two Islands also work (the second serves as "another card").
        assert!(payable_with_hand(&[true, true]));
        // Hostile: the lone Island cannot serve both legs.
        assert!(!payable_with_hand(&[true]));
        // Hostile: two cards but no Island.
        assert!(!payable_with_hand(&[false, false]));
    }
}

#[cfg(test)]
mod dandan_read_sweep_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{ControllerRef, TypeFilter, TypedFilter};
    use crate::types::card_type::CoreType;
    use crate::types::format::FormatConfig;
    use crate::types::game_state::GameState;
    use crate::types::identifiers::CardId;

    /// CR 400.1: a controller-scoped graveyard exile cost reads the
    /// payer's storage seat, which holds the shared pile in Dandan.
    #[test]
    fn payer_scoped_graveyard_exile_reads_the_shared_pile() {
        let mut state = GameState::new(FormatConfig::dandan(), 2, 42);
        let payer = PlayerId(1);
        let source = create_object(
            &mut state,
            CardId(1),
            payer,
            "Source".into(),
            Zone::Battlefield,
        );
        let creature = create_object(&mut state, CardId(2), payer, "Bear".into(), Zone::Graveyard);
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];
        let filter = TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Creature).controller(ControllerRef::You),
        );

        let eligible = find_eligible_exile_targets(
            &state,
            payer,
            source,
            None,
            Zone::Graveyard,
            Some(&filter),
        );

        assert_eq!(eligible, vec![creature]);
    }
}

#[cfg(test)]
mod loyalty_cost_magnitude_tests {
    use super::{pay_ability_cost_for_activation_with_loyalty_tally, AbilityCost, PaymentOutcome};
    use crate::game::object_reads::Reader;
    use crate::game::scenario::{GameScenario, P0};
    use crate::types::counter::CounterType;

    // Synthetic arithmetic probe: no printed planeswalker has a [−2147483648]
    // loyalty ability. It pins the tally's magnitude conversion at the i32
    // boundary; the nearest printed shape is the Jace token Way of the Mind
    // Sculptor empowers ("[−3]: Draw a card.").
    #[test]
    fn negative_loyalty_payment_magnitude_handles_i32_min() {
        let magnitude = 1_u32 << 31;
        let mut scenario = GameScenario::new();
        let walker = scenario
            .add_planeswalker_from_oracle(P0, "Jace", "Jace", magnitude + 1, "[−3]: Draw a card.")
            .id();
        let mut context = crate::types::ability::SpellContext {
            loyalty_counters_removed: Some(0),
            ..Default::default()
        };
        let paid = pay_ability_cost_for_activation_with_loyalty_tally(
            &mut scenario.state,
            P0,
            walker,
            &AbilityCost::Loyalty { amount: i32::MIN },
            Some(0),
            &mut context,
            &mut Vec::new(),
        )
        .expect("the walker has enough loyalty to pay the full fixed cost");
        assert_eq!(paid, PaymentOutcome::Paid);
        assert_eq!(
            scenario.state.objects[&walker].counters(Reader::Outside)[&CounterType::Loyalty],
            1
        );
        assert_eq!(
            scenario.state.objects[&walker].loyalty(Reader::Outside),
            Some(1)
        );
        assert_eq!(context.loyalty_counters_removed, Some(magnitude));
        assert_eq!(context.cost_removed_counter_amount, None);
    }
}

#[cfg(test)]
mod untap_cost_resolution_tests {
    //! Synthetic resolution-time Untap `TapCreatures` cost-shape coverage:
    //! no printed card has a resolution-time Untap `TapCreatures` cost; the
    //! nearest printed class card is Halo Fountain — "{W}, {T}, Untap a tapped
    //! creature you control: Create a 1/1 green and white Citizen creature
    //! token." (CR 118.3, CR 601.2h, CR 701.26b)
    use super::*;
    use crate::game::scenario::{GameRunner, GameScenario, P0};
    use crate::types::ability::{
        TapCreaturesRequirement, TapCreaturesSelectionMode, TapStateChange, TypedFilter,
    };
    use crate::types::counter::CounterType;
    use crate::types::events::GameEvent;
    use crate::types::phase::Phase;

    const BLOSSOMBIND_ORACLE: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature.\nEnchanted creature can't become untapped and can't have counters put on it.";

    fn untap_cost_stub_ability(src: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::SelfRef,
            },
            Vec::new(),
            src,
            P0,
        )
    }

    fn pay_untap_cost_at_resolution(
        state: &mut GameState,
        src: ObjectId,
        ability: &ResolvedAbility,
        requirement: TapCreaturesRequirement,
    ) -> PaymentOutcome {
        let cost = AbilityCost::TapCreatures {
            requirement,
            filter: TargetFilter::Typed(TypedFilter::creature()),
            direction: TapStateChange::Untap,
        };
        pay_ability_cost_inner(
            state,
            P0,
            src,
            &cost,
            &mut Vec::new(),
            &PaymentScope::Resolution {
                ability,
                cost_move_root: ResolutionCostMoveRoot::EffectPayCost,
                origin: ResolutionPaymentOrigin::FreshChoice,
            },
            None,
            None,
            None,
            false,
        )
        .expect("resolution-time untap-creatures payment must not error")
    }

    fn emitted_untap_cost_window(state: &GameState) -> (usize, usize, Vec<ObjectId>) {
        match &state.waiting_for {
            WaitingFor::PayCost {
                kind:
                    PayCostKind::TapCreatures {
                        direction: TapStateChange::Untap,
                        ..
                    },
                choices,
                count,
                min_count,
                resume: CostResume::Resolution,
                ..
            } => (*min_count, *count, choices.clone()),
            other => {
                panic!("expected a resolution TapCreatures Untap PayCost prompt, got {other:?}")
            }
        }
    }

    fn set_tapped(runner: &mut GameRunner, id: ObjectId, tapped: bool) {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = tapped;
    }

    fn tapped_untap_board(count: usize) -> (GameRunner, ObjectId, Vec<ObjectId>) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario.add_artifact_from_oracle(P0, "Powerstone", "").id();
        let creatures: Vec<ObjectId> = (0..count)
            .map(|i| scenario.add_creature(P0, &format!("Tapped {i}"), 2, 2).id())
            .collect();
        let mut runner = scenario.build();
        for &id in &creatures {
            set_tapped(&mut runner, id, true);
        }
        (runner, source, creatures)
    }

    /// CR 601.2h: a resolution-scope fixed Untap `TapCreatures` cost rejects a
    /// partial selection and performs no untap.
    #[test]
    fn resolution_fixed_untap_cost_rejects_partial_payment() {
        let (mut runner, src, creatures) = tapped_untap_board(2);
        let ability = untap_cost_stub_ability(src);
        let outcome = pay_untap_cost_at_resolution(
            runner.state_mut(),
            src,
            &ability,
            TapCreaturesRequirement::count(2),
        );
        assert!(
            matches!(outcome, PaymentOutcome::Paused { .. }),
            "a payable fixed Untap cost must pause for selection, got {outcome:?}"
        );
        let (min_count, count, choices) = emitted_untap_cost_window(runner.state());
        assert_eq!((min_count, count), (2, 2));
        assert_eq!(choices.len(), 2);
        assert!(
            creatures.iter().all(|id| choices.contains(id)),
            "both tapped creatures are offered"
        );

        let partial = vec![choices[0]];
        let err = crate::game::casting_costs::pay_tap_creatures_selection(
            runner.state_mut(),
            PlayerId(0),
            min_count,
            count,
            TapCreaturesSelectionMode::Fixed,
            TapStateChange::Untap,
            &choices,
            &partial,
            &mut Vec::new(),
        )
        .expect_err("CR 601.2h: untapping 1 of 2 required permanents is partial payment");
        assert!(matches!(err, EngineError::InvalidAction(_)));
        assert!(
            creatures.iter().all(|id| runner.state().objects[id].tapped),
            "a refused partial payment must not untap anything"
        );
    }

    /// CR 601.2h + CR 701.26b: full payment of the fixed Untap cost untaps every
    /// selected permanent and emits `PermanentUntapped`.
    #[test]
    fn resolution_fixed_untap_cost_accepts_full_payment() {
        let (mut runner, src, creatures) = tapped_untap_board(2);
        let ability = untap_cost_stub_ability(src);
        pay_untap_cost_at_resolution(
            runner.state_mut(),
            src,
            &ability,
            TapCreaturesRequirement::count(2),
        );
        let (min_count, count, choices) = emitted_untap_cost_window(runner.state());
        let mut events = Vec::new();
        crate::game::casting_costs::pay_tap_creatures_selection(
            runner.state_mut(),
            PlayerId(0),
            min_count,
            count,
            TapCreaturesSelectionMode::Fixed,
            TapStateChange::Untap,
            &choices,
            &choices,
            &mut events,
        )
        .expect("CR 601.2h: untapping exactly the required 2 permanents is legal");
        assert!(
            creatures
                .iter()
                .all(|id| !runner.state().objects[id].tapped),
            "a full payment must untap every chosen permanent"
        );
        for &id in &creatures {
            assert!(
                events.iter().any(
                    |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == id)
                ),
                "untapping emits PermanentUntapped for {id:?}"
            );
        }
    }

    /// CR 118.3 + CR 601.2h + CR 701.26b: an untapped permanent, a duplicate
    /// selection, and an unselected id are all rejected without mutation.
    #[test]
    fn untap_cost_rejects_untapped_and_duplicate_and_unselected_ids() {
        // Untapped id is not part of the production candidate authority.
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario.add_artifact_from_oracle(P0, "Powerstone", "").id();
        let tapped = scenario.add_creature(P0, "Tapped", 2, 2).id();
        let untapped = scenario.add_creature(P0, "Untapped", 2, 2).id();
        let mut runner = scenario.build();
        set_tapped(&mut runner, tapped, true);
        let ability = untap_cost_stub_ability(source);
        let filter = TargetFilter::Typed(TypedFilter::creature());
        let legal = find_eligible_tap_creatures_targets(
            runner.state(),
            P0,
            &ability,
            &filter,
            TapStateChange::Untap,
        );
        assert_eq!(legal, vec![tapped]);

        let err = crate::game::casting_costs::pay_tap_creatures_selection(
            runner.state_mut(),
            PlayerId(0),
            1,
            1,
            TapCreaturesSelectionMode::Fixed,
            TapStateChange::Untap,
            &legal,
            &[untapped],
            &mut Vec::new(),
        )
        .expect_err("an untapped id is not a legal untap cost resource");
        assert!(matches!(err, EngineError::InvalidAction(_)));
        assert!(!runner.state().objects[&untapped].tapped);
        assert!(runner.state().objects[&tapped].tapped);

        // Duplicate selection is rejected even when both ids are legal.
        let (mut pair_runner, pair_source, pair) = tapped_untap_board(2);
        let pair_ability = untap_cost_stub_ability(pair_source);
        let pair_legal = find_eligible_tap_creatures_targets(
            pair_runner.state(),
            P0,
            &pair_ability,
            &filter,
            TapStateChange::Untap,
        );
        assert_eq!(pair_legal.len(), 2);
        let duplicate = vec![pair[0], pair[0]];
        let err = crate::game::casting_costs::pay_tap_creatures_selection(
            pair_runner.state_mut(),
            PlayerId(0),
            2,
            2,
            TapCreaturesSelectionMode::Fixed,
            TapStateChange::Untap,
            &pair_legal,
            &duplicate,
            &mut Vec::new(),
        )
        .expect_err("duplicate untap selection must be rejected");
        assert!(matches!(err, EngineError::InvalidAction(_)));
        assert!(
            pair.iter().all(|id| pair_runner.state().objects[id].tapped),
            "a rejected duplicate selection mutates nothing"
        );

        // Unselected but tapped id rejected because it was not offered.
        let err = crate::game::casting_costs::pay_tap_creatures_selection(
            pair_runner.state_mut(),
            PlayerId(0),
            1,
            1,
            TapCreaturesSelectionMode::Fixed,
            TapStateChange::Untap,
            &[pair[0]],
            &[pair[1]],
            &mut Vec::new(),
        )
        .expect_err("a tapped id not in the offered selection is rejected");
        assert!(matches!(err, EngineError::InvalidAction(_)));
        assert!(pair.iter().all(|id| pair_runner.state().objects[id].tapped));

        // Positive reach guard: a legal selected pair untaps.
        crate::game::casting_costs::pay_tap_creatures_selection(
            pair_runner.state_mut(),
            PlayerId(0),
            2,
            2,
            TapCreaturesSelectionMode::Fixed,
            TapStateChange::Untap,
            &pair_legal,
            &pair_legal,
            &mut Vec::new(),
        )
        .expect("legal tapped ids untap");
        assert!(pair
            .iter()
            .all(|id| !pair_runner.state().objects[id].tapped));
    }

    /// CR 122.1d: a stun counter replaces the untap with one counter removal
    /// and the permanent stays tapped while the cost is still paid.
    #[test]
    fn untap_cost_stun_counter_removes_one_and_stays_tapped() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let src = scenario.add_artifact_from_oracle(P0, "Powerstone", "").id();
        let creature = scenario.add_creature(P0, "Stunned", 2, 2).id();
        scenario.with_counter(creature, CounterType::Stun, 2);
        let mut runner = scenario.build();
        set_tapped(&mut runner, creature, true);
        let ability = untap_cost_stub_ability(src);
        let outcome = pay_untap_cost_at_resolution(
            runner.state_mut(),
            src,
            &ability,
            TapCreaturesRequirement::count(1),
        );
        assert!(matches!(outcome, PaymentOutcome::Paused { .. }));
        let (min_count, count, choices) = emitted_untap_cost_window(runner.state());
        let mut events = Vec::new();
        crate::game::casting_costs::pay_tap_creatures_selection(
            runner.state_mut(),
            PlayerId(0),
            min_count,
            count,
            TapCreaturesSelectionMode::Fixed,
            TapStateChange::Untap,
            &choices,
            &[creature],
            &mut events,
        )
        .expect("a stun-counter permanent still pays the Untap cost");
        assert!(
            runner.state().objects[&creature].tapped,
            "CR 122.1d: the permanent stays tapped"
        );
        assert_eq!(
            runner.state().objects[&creature]
                .counters(Reader::Outside)
                .get(&CounterType::Stun)
                .copied(),
            Some(1),
            "exactly one stun counter was removed"
        );
        assert!(
            !events.iter().any(
                |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == creature)
            ),
            "a replaced untap emits no PermanentUntapped"
        );
    }

    /// CR 614.17b + CR 101.2: a prevented untap is rejected and plain tapped
    /// permanents still untap; the prevented permanent stays tapped.
    #[test]
    fn untap_cost_prevented_rejected_plain_untaps() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let src = scenario.add_artifact_from_oracle(P0, "Powerstone", "").id();
        let prevented = scenario.add_creature(P0, "Frozen", 2, 2).id();
        let plain = scenario.add_creature(P0, "Plain", 2, 2).id();
        let aura = scenario
            .add_enchantment_from_oracle(P0, "Blossombind", BLOSSOMBIND_ORACLE)
            .id();
        let mut runner = scenario.build();
        set_tapped(&mut runner, prevented, true);
        set_tapped(&mut runner, plain, true);
        {
            let state = runner.state_mut();
            state
                .objects
                .get_mut(&prevented)
                .unwrap()
                .attachments
                .push(aura);
            state.objects.get_mut(&aura).unwrap().attached_to = Some(prevented.into());
        }
        crate::game::layers::flush_layers(runner.state_mut());
        let ability = untap_cost_stub_ability(src);
        let filter = TargetFilter::Typed(TypedFilter::creature());
        let eligible = find_eligible_tap_creatures_targets(
            runner.state(),
            P0,
            &ability,
            &filter,
            TapStateChange::Untap,
        );
        assert_eq!(
            eligible,
            vec![plain],
            "CR 614.17b: the prevented permanent is not offered"
        );

        let err = crate::game::casting_costs::pay_tap_creatures_selection(
            runner.state_mut(),
            PlayerId(0),
            1,
            1,
            TapCreaturesSelectionMode::Fixed,
            TapStateChange::Untap,
            &[prevented, plain],
            &[prevented],
            &mut Vec::new(),
        )
        .expect_err("CR 614.17b: a prevented untap cannot be paid");
        assert!(matches!(err, EngineError::ActionNotAllowed(_)));
        assert!(
            runner.state().objects[&prevented].tapped,
            "the prevented permanent stays tapped"
        );

        let mut events = Vec::new();
        crate::game::casting_costs::pay_tap_creatures_selection(
            runner.state_mut(),
            PlayerId(0),
            1,
            1,
            TapCreaturesSelectionMode::Fixed,
            TapStateChange::Untap,
            &eligible,
            &[plain],
            &mut events,
        )
        .expect("the plain tapped permanent untaps normally");
        assert!(!runner.state().objects[&plain].tapped);
        assert!(events.iter().any(
            |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == plain)
        ));
    }
}
