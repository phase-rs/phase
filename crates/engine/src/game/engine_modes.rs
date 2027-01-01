use crate::types::events::GameEvent;
use crate::types::game_state::{ActivationResidual, GameState, PendingCast, WaitingFor};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::mana::ManaCost;
use crate::types::player::PlayerId;

use super::ability_utils::{
    assign_selected_slots_in_chain, auto_select_targets_for_ability,
    begin_target_selection_for_ability, build_chained_resolved, build_target_slots_labelled,
    cap_distribution_target_slots, live_modal_history_source, random_select_targets_for_ability,
    record_modal_mode_choices, selected_mode_labels, target_constraints_from_modal,
    validate_modal_indices,
};
use super::engine::{finish_trigger_construction_at_priority_boundary, EngineError};
use super::engine_stack;
use super::triggers;
use super::{casting, casting_costs, priority};

pub(super) fn handle_ability_mode_choice(
    state: &mut GameState,
    waiting_for: WaitingFor,
    indices: Vec<usize>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let WaitingFor::AbilityModeChoice {
        player,
        modal,
        source_id,
        mode_abilities,
        is_activated,
        ability_index,
        ability_cost,
        activation_cost_snapshot,
        activation_payment_mode,
        unavailable_modes,
    } = waiting_for
    else {
        return Err(EngineError::InvalidAction(
            "Not waiting for ability mode choice".to_string(),
        ));
    };

    validate_modal_indices(&modal, &indices, &unavailable_modes)?;
    // CR 602.2b: an activated ability's mode prompt always names the printed
    // ability it is activating.
    let activated_ability_index = match (is_activated, ability_index) {
        (true, Some(index)) => Some(index),
        (true, None) => {
            return Err(EngineError::InvalidAction(
                "an activated mode choice must name its ability index".to_string(),
            ));
        }
        (false, _) => None,
    };

    // CR 603.3c + CR 700.2b: a modal triggered ability answered with zero modes
    // ("choose up to one" / "choose any number") is removed from the stack. It
    // is never finalized as a no-op entry, and no mode usage is recorded.
    if activated_ability_index.is_none() && indices.is_empty() {
        let produced = remove_modal_trigger_with_no_mode(state, player, events);
        return finish_trigger_construction_at_priority_boundary(state, events, produced);
    }

    // CR 400.7 + CR 700.2: record against the same incarnation the prompt's
    // `unavailable_modes` was computed from — the live source for an activated
    // ability (CR 602.2b), the trigger's captured source for a triggered one
    // (CR 603.10a).
    let history_source = match activated_ability_index {
        Some(_) => live_modal_history_source(state, source_id),
        None => pending_trigger_modal_history_source(state)?,
    };
    record_modal_mode_choices(state, history_source, &modal, &indices);
    // CR 700.2a + CR 700.2b + CR 700.2e: the prompted player chooses the modes;
    // the prompted player faces one dilemma for this mode choice.
    let dilemma_chooser = super::ability_utils::mode_choice_dilemma_chooser(player, &indices);

    let mut resolved =
        build_chained_resolved(&mode_abilities, indices.as_slice(), source_id, player)?;
    resolved.selected_mode_labels = selected_mode_labels(&modal.mode_descriptions, &indices);

    let waiting_for = if let Some(ability_index) = activated_ability_index {
        // CR 602.2b + CR 700.2a: modes are chosen as part of activating, before
        // costs (CR 601.2h). The event is collected by the activation's
        // `end_action` custody; the history is recorded at stack placement.
        resolved.context.mode_chooser = dilemma_chooser;
        if let Some(chooser) = dilemma_chooser {
            super::ability_utils::emit_face_dilemma_event(chooser, events);
        }
        handle_activated_mode_choice(
            state,
            ActivatedModeChoice {
                player,
                source_id,
                resolved,
                ability_index,
                ability_cost,
                activation_cost_snapshot,
                payment_mode: activation_payment_mode,
                phyrexian_intent: None,
                modal,
                mode_abilities,
                indices,
            },
            events,
        )
    } else {
        // CR 603.3c: the controller
        // chooses a modal triggered ability's modes as it is put on the stack, and
        // the choice cannot be undone (no CancelCast for a triggered mode prompt).
        // The chooser is latched on the chosen modes. When no chosen mode needs a
        // target, the no-target (or auto-target) step is the mode choice and the
        // finisher in one reducer step, so the dilemma is faced inside the
        // finisher's own span. When a target prompt separates them, the dilemma is
        // faced at the mode choice (`face_dilemma_at_parked_mode_choice`) while the
        // half-built entry (CR 603.3d) stays alone on the stack until the target
        // answer; the latch then carries only the history and log bookkeeping to
        // `engine_stack::place_trigger_targets`.
        resolved.context.mode_chooser = dilemma_chooser;
        // Round-20 seam 2: the finisher wraps the result HERE, at the public
        // `SelectModes` entry, and never inside `handle_triggered_mode_choice`.
        // That function is re-entered inside trigger dispatch (via
        // `resolve_random_modal_trigger`), where a `Priority` result is
        // discarded — consuming the recipient there would lose it mid-batch.
        let produced = handle_triggered_mode_choice(
            state,
            TriggeredModeChoice {
                player,
                source_id,
                resolved,
                modal,
                mode_abilities,
                indices,
                // CR 603.3c: the `SelectModes` action seam finishes this
                // construction, so it owns the span it emits (ConstructionSpanOwner::Finisher).
                span_owner: triggers::ConstructionSpanOwner::Finisher,
            },
            events,
        )?;
        finish_trigger_construction_at_priority_boundary(state, events, produced)
    }?;

    Ok(waiting_for)
}

/// CR 400.7 + CR 603.10a: the modal history key of the trigger whose modes are
/// being chosen. Its absence means the mode prompt has no trigger behind it.
fn pending_trigger_modal_history_source(
    state: &GameState,
) -> Result<ObjectIncarnationRef, EngineError> {
    state
        .pending_trigger
        .as_ref()
        .map(|trigger| trigger.modal_history_source(state))
        .ok_or_else(|| EngineError::InvalidAction("No pending trigger".to_string()))
}

/// CR 603.3c + CR 700.2b: "If no mode is chosen, the ability is removed from
/// the stack." Drops the push-first in-construction entry through the single
/// mid-construction removal authority, then announces any sibling triggers
/// deferred behind it (CR 603.3b), exactly as a completed construction does.
fn remove_modal_trigger_with_no_mode(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    events: &mut Vec<GameEvent>,
) -> WaitingFor {
    super::engine::drop_mid_construction_pending_trigger(state);
    // CR 603.2c: reached only from the `SelectModes` action arm, so the drain's
    // windows run on the action buffer and their ranges are claimed.
    triggers::drain_on_action_buffer(
        state,
        events,
        triggers::drain_deferred_triggers_after_trigger_construction,
    )
    .unwrap_or(WaitingFor::Priority { player })
}

struct ActivatedModeChoice {
    player: crate::types::player::PlayerId,
    source_id: ObjectId,
    resolved: crate::types::ability::ResolvedAbility,
    ability_index: usize,
    ability_cost: Option<crate::types::ability::AbilityCost>,
    /// CR 601.2f + CR 602.2b: the activation's cost-modifier carrier.
    activation_cost_snapshot: Option<Box<crate::types::casting_costs::ActivationCostSnapshot>>,
    /// CR 602.2b + CR 601.2g-h: the activation's payment mode.
    payment_mode: crate::types::game_state::CastPaymentMode,
    /// CR 118.13a + CR 601.2b: a manual activation's Phyrexian announcement,
    /// made after its modes; `None` until then, and for every activation that
    /// makes none. Every root built from here carries it.
    phyrexian_intent: Option<crate::types::game_state::ActivationPhyrexianIntent>,
    modal: crate::types::ability::ModalChoice,
    /// CR 700.2: the card's mode definitions and the chosen indices, carried so
    /// per-slot mode labels can be built at the SAME post-flush point as slots
    /// (Finding 4 — slot count is state-dependent; the two vectors must come
    /// from one `build_target_slots_labelled` call).
    mode_abilities: Vec<crate::types::ability::AbilityDefinition>,
    indices: Vec<usize>,
}

fn handle_activated_mode_choice(
    state: &mut GameState,
    mut choice: ActivatedModeChoice,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    // CR 602.2 + CR 601.2c (capture A, modal): the chosen modes' chain is built
    // here, after the announcement returned for the mode choice, so its journal
    // facts are captured now, before any cost is paid. Target settlement adds
    // the committed targets. CR 700.2a: modes are chosen as part of
    // activating; no game action can intervene while `AbilityModeChoice` is
    // pending, so this is still the announcement layout (CR 602.2a: provenance
    // too).
    casting::record_activation_announcement(
        state,
        choice.player,
        choice.source_id,
        choice.ability_index,
        &mut choice.resolved,
    );

    // CR 601.2b + CR 700.2a + CR 118.13a: a manually paid modal activation
    // announces how it will pay its printed Phyrexian symbols after its modes,
    // before its targets and the lock that waited for them; nothing is paid. A
    // mana {X} is announced first, on its own root, after `ChooseX`.
    let awaits_announcement = choice.phyrexian_intent.is_none()
        && choice.ability_cost.as_ref().is_some_and(|cost| {
            casting_costs::extract_x_mana_cost(cost).is_none()
                && !casting::manual_native_phyrexian_domain(choice.payment_mode, cost).is_empty()
        })
        && choice
            .activation_cost_snapshot
            .as_deref()
            .is_some_and(|snapshot| {
                matches!(
                    snapshot.lock,
                    crate::types::casting_costs::ActivationCostLock::Open { .. }
                )
            });
    if awaits_announcement {
        let target_constraints = target_constraints_from_modal(&choice.modal);
        let mode_distribute = choice.indices.iter().find_map(|&i| {
            choice
                .mode_abilities
                .get(i)
                .and_then(|m| m.distribute.clone())
        });
        let whole_cost = choice
            .ability_cost
            .clone()
            .expect("an announcement is only awaited for a present cost");
        let mut root = PendingCast::for_activation(
            choice.source_id,
            choice.resolved,
            ManaCost::NoCost,
            choice.ability_index,
            choice.activation_cost_snapshot,
            choice.payment_mode,
        );
        root.activation_cost = choice.ability_cost;
        root.target_constraints = target_constraints;
        root.distribute = mode_distribute;
        let mut chosen_modes = choice.indices;
        chosen_modes.sort_unstable();
        root.chosen_modes = chosen_modes;
        return Ok(casting::native_phyrexian_announcement_prompt(
            state,
            choice.player,
            root,
            &whole_cost,
        ));
    }
    route_activated_modes(state, choice, events)
}

/// CR 601.2b + CR 700.2a + CR 118.13a: a modal manual activation whose printed
/// Phyrexian symbols were just announced after its modes, on its proposal root:
/// its `Announcement` lock runs now -- raising the reduction-order election when
/// two orders lock different totals, after a dry run of the continuation proves
/// the activation legal -- and it continues to its targets and payment. A lock
/// deferred to target settlement runs there instead.
pub(super) fn continue_modal_activation_after_announcement(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    mut root: PendingCast,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let announcement_lock = root
        .activation_cost_snapshot
        .as_deref()
        .is_some_and(|snapshot| {
            matches!(
                snapshot.lock,
                crate::types::casting_costs::ActivationCostLock::Open {
                    point: crate::types::casting_costs::ActivationCostLockPoint::Announcement,
                }
            )
        });
    if !announcement_lock {
        return continue_modal_activation_after_lock(state, player, root, events);
    }
    let Some(outcomes) =
        casting::lock_proposed_activation_at_announcement(state, player, &mut root)?
    else {
        return continue_modal_activation_after_lock(state, player, root, events);
    };
    // CR 602.2 + CR 602.2b -> CR 601.2: only a LEGAL activation may raise the
    // election. Dry-run the continuation under the default (cheapest) order on
    // an owned clone, discarded with everything it did.
    let mut dry_run = root.clone();
    if let Some(snapshot) = dry_run.activation_cost_snapshot.as_deref_mut() {
        snapshot.lock = crate::types::casting_costs::ActivationCostLock::Locked {
            point: crate::types::casting_costs::ActivationCostLockPoint::Announcement,
            order: None,
        };
    }
    casting::write_back_announcement_lock(state, player, &mut dry_run)?;
    let mut probe = state.clone();
    continue_modal_activation_after_lock(&mut probe, player, dry_run, &mut Vec::new())?;
    let reductions = root
        .activation_cost_snapshot
        .as_deref()
        .map(|snapshot| snapshot.reductions.clone())
        .unwrap_or_default();
    Ok(WaitingFor::OrderCostReductions {
        player,
        reductions,
        hybrid_symbols: Vec::new(),
        outcomes,
        pending_cast: Box::new(root),
    })
}

/// CR 602.2b + CR 700.2a: continue a modal activation past its chosen modes on
/// its own root -- whose modes, chain and Phyrexian announcement are bound and
/// whose cost is locked (or deferred to target settlement) -- to its targets and
/// payment, exactly as the mode choice itself continues. The modes are never
/// announced again.
pub(super) fn continue_modal_activation_after_lock(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    root: PendingCast,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let ability_index = root.activation_ability_index.ok_or_else(|| {
        EngineError::InvalidAction("a modal activation needs its ability index".to_string())
    })?;
    let definition = casting::activation_ability_definition(state, root.object_id, ability_index)
        .ok_or_else(|| {
        EngineError::InvalidAction("the activated ability is gone".to_string())
    })?;
    let modal = definition.modal.clone().ok_or_else(|| {
        EngineError::InvalidAction("a modal continuation needs a modal ability".to_string())
    })?;
    route_activated_modes(
        state,
        ActivatedModeChoice {
            player,
            source_id: root.object_id,
            resolved: *root.ability,
            ability_index,
            ability_cost: root.activation_cost,
            activation_cost_snapshot: root.activation_cost_snapshot,
            payment_mode: root.payment_mode,
            phyrexian_intent: root.activation_phyrexian_intent,
            modal,
            mode_abilities: definition.mode_abilities.clone(),
            indices: root.chosen_modes,
        },
        events,
    )
}

/// CR 602.2b + CR 601.2b-c + CR 700.2: route a modal activation, its modes
/// chosen and announced, to its X announcement, its targets or straight to its
/// payment boundary.
fn route_activated_modes(
    state: &mut GameState,
    choice: ActivatedModeChoice,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let ActivatedModeChoice {
        player,
        source_id,
        resolved,
        ability_index,
        ability_cost,
        activation_cost_snapshot,
        payment_mode,
        phyrexian_intent,
        modal,
        mode_abilities,
        indices,
    } = choice;

    let target_constraints = target_constraints_from_modal(&modal);

    // CR 602.2b + CR 601.2b/c: Activating an ability follows the spell
    // announcement steps, and CR 601.2b announces a mana `{X}` together with the
    // modes — before targets are chosen (CR 601.2c) and before any cost is paid
    // (CR 601.2h). So once modes are chosen, a mana-`{X}` activation announces X
    // next, then resumes through the same deferred target-selection path modal
    // spells use, so per-mode labels and X-dependent legality stay in sync (an
    // empty slot set continues straight to payment). CR 601.2d: a chosen mode
    // that divides an X-dependent pool is likewise X-bounded (issue #2856). This
    // mirrors the non-modal X detour in `activate_with_cost_carrier`, including
    // its outstanding-residual marker.
    let mode_distribute = indices
        .iter()
        .find_map(|&i| mode_abilities.get(i).and_then(|m| m.distribute.clone()));
    if let Some(cost) = ability_cost.as_ref() {
        if let Some((mana_cost, remaining)) = casting_costs::extract_x_mana_cost(cost) {
            let mut pending_x = PendingCast::for_activation(
                source_id,
                resolved,
                mana_cost,
                ability_index,
                activation_cost_snapshot.clone(),
                payment_mode,
            );
            pending_x.activation_phyrexian_intent = phyrexian_intent.clone();
            pending_x.activation_cost = remaining;
            pending_x.target_constraints = target_constraints;
            pending_x.distribute = mode_distribute.clone();
            pending_x.deferred_target_selection = true;
            pending_x.activation_residual = ActivationResidual::XMana;
            let mut chosen_modes = indices.clone();
            chosen_modes.sort_unstable();
            pending_x.chosen_modes = chosen_modes;
            state.pending_cast = Some(Box::new(pending_x));
            return casting_costs::enter_payment_step(state, player, None, events);
        }
    }

    if let Some(cost) = ability_cost.as_ref() {
        if casting_costs::activation_cost_needs_x_choice(&resolved, cost) {
            // CR 602.2b + CR 601.2f + CR 700.2: After modes are chosen, a
            // symbolic Remove X counters activation cost uses the same pending
            // X announcement path as non-modal activated abilities, then resumes
            // through deferred target selection with the chosen modes preserved.
            let (mana_cost, remaining) = casting::split_alt_cost_components(cost);
            let mut pending_x = PendingCast::for_activation(
                source_id,
                resolved,
                mana_cost.unwrap_or(ManaCost::NoCost),
                ability_index,
                activation_cost_snapshot.clone(),
                payment_mode,
            );
            pending_x.activation_phyrexian_intent = phyrexian_intent.clone();
            pending_x.activation_cost = remaining;
            pending_x.target_constraints = target_constraints;
            pending_x.distribute = mode_distribute.clone();
            pending_x.deferred_target_selection = true;
            if casting_costs::activation_has_announced_tap_count(cost) {
                pending_x.activation_residual = ActivationResidual::XMana;
            }
            let mut chosen_modes = indices.clone();
            chosen_modes.sort_unstable();
            pending_x.chosen_modes = chosen_modes;
            state.pending_cast = Some(Box::new(pending_x));
            return casting_costs::enter_payment_step(state, player, None, events);
        }
    }

    super::layers::flush_layers(state);

    // CR 700.2 / CR 601.2b: Build slots and per-mode labels together against the
    // SAME post-flush state (Finding 4 — never let the two vectors diverge in
    // length). `resolved.context` is the chained ability's context, reapplied
    // per-mode by the labelled builder.
    let (mut target_slots, mode_labels) = build_target_slots_labelled(
        state,
        &mode_abilities,
        &indices,
        &modal.mode_descriptions,
        source_id,
        player,
        &resolved.context,
        resolved.chosen_x,
    )?;
    cap_distribution_target_slots(
        state,
        &resolved,
        mode_distribute.as_ref(),
        &mut target_slots,
    );

    if !target_slots.is_empty() {
        // CR 115.1 + CR 701.9b: Random-target modal activated abilities — the
        // game picks each target via `state.rng`. Same auto-resolve shape as the
        // controller-choice degenerate path; routes to push without prompting.
        let resolved_targets = if matches!(
            resolved.target_selection_mode,
            crate::types::ability::TargetSelectionMode::Random
        ) {
            Some(random_select_targets_for_ability(
                state,
                &target_slots,
                &target_constraints,
            )?)
        } else {
            auto_select_targets_for_ability(state, &resolved, &target_slots, &target_constraints)?
        };

        if let Some(targets) = resolved_targets {
            let mut resolved = resolved;
            assign_selected_slots_in_chain(state, &mut resolved, &targets)?;
            // CR 602.2b + CR 601.2c: automatic target assignment is still a
            // declaration before activation costs are paid.
            casting::emit_targeting_events(
                state,
                &super::ability_utils::declared_targets_in_chain(&resolved),
                source_id,
                player,
                Some(crate::types::events::Targeter::Ability(
                    crate::types::events::AbilityTargeter::announced_activation(),
                )),
                events,
            );
            let mut pending = PendingCast::for_activation(
                source_id,
                resolved,
                ManaCost::NoCost,
                ability_index,
                activation_cost_snapshot.clone(),
                payment_mode,
            );
            pending.activation_phyrexian_intent = phyrexian_intent.clone();
            pending.activation_cost = ability_cost.clone();
            pending.target_constraints = target_constraints;
            pending.distribute = mode_distribute;
            pending.begin_activation_trigger_collection();
            casting_costs::finish_target_selected_activated_ability_at_payment_boundary(
                state, player, pending, events,
            )
        } else {
            let mut pending = PendingCast::for_activation(
                source_id,
                resolved,
                ManaCost::NoCost,
                ability_index,
                activation_cost_snapshot.clone(),
                payment_mode,
            );
            pending.activation_phyrexian_intent = phyrexian_intent.clone();
            pending.activation_cost = ability_cost;
            pending.target_constraints = target_constraints;
            pending.distribute = mode_distribute;
            super::casting_targets::begin_activated_target_selection(
                state,
                player,
                pending,
                target_slots,
                mode_labels,
            )
        }
    } else {
        let mut pending = PendingCast::for_activation(
            source_id,
            resolved,
            ManaCost::NoCost,
            ability_index,
            activation_cost_snapshot.clone(),
            payment_mode,
        );
        pending.activation_phyrexian_intent = phyrexian_intent.clone();
        pending.activation_cost = ability_cost;
        pending.target_constraints = target_constraints;
        pending.distribute = mode_distribute;
        // CR 601.2f + CR 602.2b: the chosen modes declare no target, so no target
        // settlement will follow. A lock the announcement deferred (because another
        // mode could target) runs here instead, where the modes are known.
        casting::settle_activation_cost(
            state,
            player,
            pending,
            crate::types::casting_costs::SettledTail::Boundary,
            events,
        )
    }
}

struct TriggeredModeChoice {
    player: crate::types::player::PlayerId,
    source_id: ObjectId,
    resolved: crate::types::ability::ResolvedAbility,
    modal: crate::types::ability::ModalChoice,
    /// CR 700.2b: mode definitions + chosen indices, carried so per-slot mode
    /// labels build from the same state as the slots (Finding 4).
    mode_abilities: Vec<crate::types::ability::AbilityDefinition>,
    indices: Vec<usize>,
    /// CR 603.2c: who collects the span this construction's finisher emits.
    span_owner: triggers::ConstructionSpanOwner,
}

/// Complete a modal *triggered* ability whose `selection` is `Random` (Cult of
/// Skaro "choose one at random") without prompting `modal.chooser`. The game
/// draws the mode index/indices via `random_select_modal_indices` (seeded `state.rng`), then routes through the
/// SAME finalization path the interactive controller-choice flow uses
/// (`handle_triggered_mode_choice`) so target legality, per-mode labels, and
/// stack-entry mutation stay identical. The controller remains the mode chooser
/// (CR 700.2b: the controller of a modal triggered ability chooses the mode(s)
/// as part of putting it on the stack), so a nonempty draw faces one dilemma,
/// which the construction step that completes the entry emits and records
/// exactly as on the prompted path. Ruling 2025-06-06 (Umaro, Raging Yeti;
/// Summon: Magus Sisters): "you choose a mode at random", so the controller is
/// the mode chooser.
///
/// Preconditions (the "push first, choose second" contract — see
/// `dispatch_pending_trigger_context`): `state.pending_trigger` is set and its
/// stack entry is already pushed and tracked by `state.pending_trigger_entry`.
///
/// Returns `Ok(None)` when no mode is chosen, whether none can be or an "up to"
/// draw chose zero (CR 603.3c); the caller drops the pushed entry through
/// `drop_mid_construction_pending_trigger`.
pub(super) fn resolve_random_modal_trigger(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    source_id: ObjectId,
    modal: crate::types::ability::ModalChoice,
    mode_abilities: Vec<crate::types::ability::AbilityDefinition>,
    unavailable_modes: &[crate::types::game_state::UnavailableMode],
    events: &mut Vec<GameEvent>,
) -> Result<Option<WaitingFor>, EngineError> {
    // CR 603.3c + CR 700.2b: no mode can be chosen, or an "up to" draw chose
    // none. Either way the ability is removed from the stack; the caller drops
    // the pushed entry through `drop_mid_construction_pending_trigger`.
    let Some(indices) =
        super::ability_utils::random_select_modal_indices(state, &modal, unavailable_modes)
            .filter(|indices| !indices.is_empty())
    else {
        return Ok(None);
    };

    // CR 700.2: Track per-turn/per-game mode usage exactly as the interactive
    // path does, then build the chained resolved ability for the drawn modes.
    record_modal_mode_choices(
        state,
        pending_trigger_modal_history_source(state)?,
        &modal,
        &indices,
    );
    // The controller is still the mode chooser of a random draw (the ruling
    // cited above), so the nonempty draw faces one dilemma.
    let dilemma_chooser = super::ability_utils::mode_choice_dilemma_chooser(player, &indices);
    let mut resolved =
        build_chained_resolved(&mode_abilities, indices.as_slice(), source_id, player)?;
    resolved.selected_mode_labels = selected_mode_labels(&modal.mode_descriptions, &indices);

    // Latch the chooser as on the prompted `SelectModes` path; the construction
    // step that completes the entry faces the dilemma.
    resolved.context.mode_chooser = dilemma_chooser;
    let waiting_for = handle_triggered_mode_choice(
        state,
        TriggeredModeChoice {
            player,
            source_id,
            resolved,
            modal,
            mode_abilities,
            indices,
            // CR 603.3c + CR 700.2b: the random mode is chosen inside the
            // dispatch window, whose range collection owns the span and whose
            // dispatcher places the queue (ConstructionSpanOwner::EnclosingWindow).
            span_owner: triggers::ConstructionSpanOwner::EnclosingWindow,
        },
        events,
    )?;
    Ok(Some(waiting_for))
}

/// CR 603.3c: choosing a modal trigger's modes is part of putting that one
/// ability on the stack, so the chosen modes keep every stamp the trigger
/// received when it triggered and was pushed.
fn carry_trigger_provenance(
    pending: &crate::types::ability::ResolvedAbility,
    chosen: &mut crate::types::ability::ResolvedAbility,
) {
    if let Some(source) = &pending.trigger_source {
        chosen.set_trigger_source_recursive(source.clone());
    }
    if pending.source_incarnation.is_some() {
        chosen.set_source_incarnation_recursive(pending.source_incarnation);
    }
    if let Some(player) = pending.original_controller {
        chosen.set_original_controller_recursive(player);
    }
    if let Some(definition_ref) = &pending.trigger_definition_ref {
        chosen.set_trigger_definition_ref_recursive(definition_ref.clone());
    }
    if let Some(origin) = &pending.may_trigger_origin {
        chosen.set_may_trigger_origin_recursive(origin.clone());
    }
    chosen.carry_player_binding_recursive(pending);
    if let Some(x) = pending.chosen_x {
        chosen.set_chosen_x_recursive(x);
    }
    if let Some(snapshot) = &pending.cost_paid_object {
        chosen.set_cost_paid_object_recursive(snapshot.clone());
    }
    if let Some(snapshot) = &pending.sacrificed_object {
        chosen.set_sacrificed_object_recursive(Some(snapshot));
    }
    if chosen.unless_pay.is_none() {
        chosen.unless_pay.clone_from(&pending.unless_pay);
    }
    let context = &pending.context;
    if context.source_transformation_count.is_some() {
        chosen.set_source_transformation_count_recursive(context.source_transformation_count);
    }
    if context.source_ability_provenance.is_some() {
        chosen.set_source_ability_provenance_recursive(context.source_ability_provenance);
    }
    if context.self_granted_linked_pair.is_some() {
        chosen.set_self_granted_linked_pair_recursive(context.self_granted_linked_pair);
    }
    if context.acquired_exile_origin.is_some() {
        chosen.set_acquired_exile_origin_recursive(context.acquired_exile_origin);
    }
    if let Some(event) = &context.creation_lookback_event {
        chosen.set_creation_lookback_event_recursive(event);
    }
    for &event in &context.duration_events {
        chosen.record_duration_event_recursive(event);
    }
    // The trigger build stamps the source's cast facts on the root only.
    chosen.context.cast_from_zone = chosen.context.cast_from_zone.or(context.cast_from_zone);
    if !context.kickers_paid.is_empty() {
        chosen
            .context
            .kickers_paid
            .clone_from(&context.kickers_paid);
    }
    if !context.additional_cost_payments.is_empty() {
        chosen
            .context
            .additional_cost_payments
            .clone_from(&context.additional_cost_payments);
    }
    chosen.context.additional_cost_payment_count = context.additional_cost_payment_count;
    chosen.context.additional_cost_paid |= context.additional_cost_paid;
    chosen.bind_force_block_source_recursive(pending.source_incarnation.map(|incarnation| {
        crate::types::identifiers::ObjectIncarnationRef {
            object_id: pending.source_id,
            incarnation,
        }
    }));
}

/// CR 603.2 + CR 603.3b + CR 603.3c: a modal trigger whose chosen mode needs a
/// target faces its dilemma at the mode choice,
/// not at the target answer. The observers are matched here, while the event is
/// current, so a player leaving the game before the target answer cannot make
/// them miss it; they stay queued (not on the stack) until the construction
/// completes, so none lands above the half-built entry.
fn face_dilemma_at_parked_mode_choice(
    state: &mut GameState,
    chooser: Option<PlayerId>,
    events: &mut Vec<GameEvent>,
    span_owner: triggers::ConstructionSpanOwner,
) {
    let Some(chooser) = chooser else { return };
    let span_start = events.len();
    super::ability_utils::emit_face_dilemma_event(chooser, events);
    triggers::queue_mode_choice_span(state, events, span_start, span_owner);
}

fn handle_triggered_mode_choice(
    state: &mut GameState,
    choice: TriggeredModeChoice,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let TriggeredModeChoice {
        player,
        source_id,
        mut resolved,
        modal,
        mode_abilities,
        indices,
        span_owner,
    } = choice;

    let mut trigger = state
        .pending_trigger
        .take()
        .ok_or_else(|| EngineError::InvalidAction("No pending trigger".to_string()))?;
    // The stack entry holds the push-time stamps the pending carrier lacks.
    let pending = state
        .pending_trigger_entry
        .and_then(|id| state.stack.iter().rev().find(|entry| entry.id == id))
        .and_then(|entry| entry.ability())
        .unwrap_or(trigger.ability.as_ref());
    carry_trigger_provenance(pending, &mut resolved);
    // CR 603.2 + CR 109.4: Re-establish the trigger event context for
    // the duration of mode-target computation. The modal was paused for mode
    // choice (`trigger_dispatch`) AFTER restoring the context to its pre-dispatch
    // value, so `state.current_trigger_event` is now unset. A chosen mode body
    // whose target filter references the triggering event — e.g. Grenzo, Havoc
    // Raiser's "Goad target creature that player controls" (`ControllerRef::
    // TriggeringPlayer`) — must resolve "that player" to the damaged player while
    // its legal targets are computed here, exactly as the dispatch-time
    // `filter_modes_by_target_legality` did. Without this, the Goad slot finds no
    // legal target and `build_target_slots_labelled` errors ("No legal targets
    // available"). Restored on every return path below.
    let trigger_event_batch = state.pending_trigger_event_batch.clone();
    let mode_context_snapshot = triggers::push_trigger_event_context(
        state,
        trigger.trigger_event.as_ref(),
        &trigger_event_batch,
        trigger.subject_match_count,
        trigger.damage_total,
    );
    // CR 700.2 / CR 700.2b: slots + per-mode labels built together (Finding 4).
    let (target_slots, mode_labels) = match build_target_slots_labelled(
        state,
        &mode_abilities,
        &indices,
        &modal.mode_descriptions,
        source_id,
        player,
        &resolved.context,
        // CR 107.1b: Triggered abilities don't use a chosen X here.
        None,
    ) {
        Ok(pair) => pair,
        Err(err) => {
            triggers::restore_trigger_event_context(state, mode_context_snapshot);
            return Err(err);
        }
    };
    let target_constraints = target_constraints_from_modal(&modal);

    // CR 603.3c + CR 603.3d: the chosen modes declare only the targets chosen
    // for them.
    resolved.start_target_record_recursive();
    trigger.ability = Box::new(resolved);
    trigger.target_constraints = target_constraints.clone();
    trigger.modal = None;
    trigger.mode_abilities.clear();

    if !target_slots.is_empty() {
        // CR 115.1 + CR 701.9b: Random-target triggered abilities — game picks
        // via `state.rng` instead of prompting the controller.
        let resolved_targets = if matches!(
            trigger.ability.target_selection_mode,
            crate::types::ability::TargetSelectionMode::Random
        ) {
            match random_select_targets_for_ability(state, &target_slots, &target_constraints) {
                Ok(targets) => Some(targets),
                Err(err) => {
                    triggers::restore_trigger_event_context(state, mode_context_snapshot);
                    return Err(err);
                }
            }
        } else {
            match auto_select_targets_for_ability(
                state,
                &trigger.ability,
                &target_slots,
                &target_constraints,
            ) {
                Ok(targets) => targets,
                Err(err) => {
                    triggers::restore_trigger_event_context(state, mode_context_snapshot);
                    return Err(err);
                }
            }
        };

        if let Some(targets) = resolved_targets {
            // Targets resolved; the trigger event context is no longer needed
            // here — the resulting stack entry carries `trigger_event` for the
            // resolution-time re-establishment in `stack::resolve_top`.
            triggers::restore_trigger_event_context(state, mode_context_snapshot);
            // `Box::clone` allocates first and clones into the allocation
            // (`Box::new_uninit_in` + `CloneToUninit`), which *lets* the
            // optimizer build the 5,264 B `ResolvedAbility` in place. It does
            // not guarantee it: std's generic path is
            // `ptr::write(dst, src.clone())`, and std's own comment there
            // (`library/core/src/clone/uninit.rs`, `CopySpec::clone_one`) calls
            // in-place construction something it *hopes* the optimizer figures
            // out. At `opt-level = 0` — the regime every stack measurement
            // behind this change was taken in — it does not, and a temporary is
            // materialized here. `(*trigger.ability).clone()` gives the
            // optimizer no such opening: it builds the temporary
            // unconditionally and then moves it into a fresh box. So
            // `Box::clone` is never worse and is strictly better once
            // optimized, which is why the mechanical `(*b).clone()` rewrite was
            // reverted at this call site.
            let mut resolved = trigger.ability.clone();
            assign_selected_slots_in_chain(state, &mut resolved, &targets)?;
            // CR 113.2c + CR 603.2 + CR 603.3b: under `ConstructionSpanOwner::Finisher`,
            // `finalize_trigger_target_selection` drains the deferred-trigger queue and
            // surfaces the next WaitingFor if a sibling trigger needs input; under
            // `EnclosingWindow` it does not drain (the enclosing dispatcher's end-of-batch
            // drain places the queue). Use its result instead of falling through to Priority below.
            return Ok(engine_stack::finalize_trigger_target_selection(
                state,
                trigger,
                resolved,
                events,
                span_owner,
                engine_stack::ModeDilemmaMatching::AtFinisher,
            ));
        } else {
            // CR 601.2c + CR 603.3d: Mode chosen but target choice still
            // outstanding. The entry is already on the stack (pushed at modal
            // pause-time); mutate its ability with the resolved mode so the
            // target prompt operates on the chosen mode. `pending_trigger_entry`
            // stays set — construction continues through target selection.
            if !triggers::mutate_pending_trigger_entry(state, &trigger.ability) {
                // Unexpected dangling cursor: the entry is gone before the target
                // prompt could open. Recover per CR 608.1 (resolution selects the
                // spell or ability on top of the stack, so an entry absent from it
                // is never selected to begin resolving) — record the diagnostic,
                // abandon, return priority (re-normalized next pass; CR 117.3b
                // would give the active player).
                triggers::restore_trigger_event_context(state, mode_context_snapshot);
                triggers::abandon_ceased_pending_trigger(state, &trigger.ability);
                return Ok(WaitingFor::Priority { player });
            }
            let description = trigger.description.clone();
            state.pending_trigger = Some(trigger);
            let pending_trigger = state
                .pending_trigger
                .as_ref()
                .expect("pending trigger stored before target selection");
            let selection = match begin_target_selection_for_ability(
                state,
                &pending_trigger.ability,
                &target_slots,
                &target_constraints,
            ) {
                Ok(selection) => selection,
                Err(err) => {
                    triggers::restore_trigger_event_context(state, mode_context_snapshot);
                    return Err(err);
                }
            };
            // CR 601.2c + CR 603.3d + CR 109.5: a targeted "of their choice" trigger
            // routes target selection to the scoped (upkeep) player, not the source's
            // controller. Magus is non-modal so this is defensive class-consistency
            // with the non-modal path in `begin_pending_trigger_target_selection`.
            // Snapshot all `pending_trigger` reads into locals here so the trigger
            // event context can be restored (needs `&mut state`) before returning.
            let player = pending_trigger
                .ability
                .target_chooser
                .as_ref()
                .and_then(|f| {
                    crate::game::targeting::resolve_effect_player_ref(
                        state,
                        &pending_trigger.ability,
                        f,
                    )
                })
                .unwrap_or(player);
            let trigger_controller = pending_trigger.controller;
            let trigger_event = pending_trigger.trigger_event.clone();
            // Slot legality computed; the pending `TriggerTargetSelection` carries
            // `trigger_event` so the per-slot prompt re-establishes the context.
            triggers::restore_trigger_event_context(state, mode_context_snapshot);
            // CR 603.2: the target prompt separates mode choice from the
            // finisher. The mode choice is the dilemma, so match its observers now.
            let dilemma_chooser = state
                .pending_trigger
                .as_ref()
                .and_then(|pending| pending.ability.context.mode_chooser);
            face_dilemma_at_parked_mode_choice(state, dilemma_chooser, events, span_owner);
            return Ok(WaitingFor::TriggerTargetSelection {
                player,
                trigger_controller: Some(trigger_controller),
                trigger_event,
                trigger_events: state.pending_trigger_event_batch.clone(),
                target_slots,
                mode_labels,
                target_constraints,
                selection,
                source_id: Some(source_id),
                description,
            });
        }
    } else {
        // No target slots for the chosen mode; the trigger event context is no
        // longer needed during construction (the resolver re-establishes it).
        triggers::restore_trigger_event_context(state, mode_context_snapshot);
        // CR 603.3c: Mode chosen and no further input needed. Entry is already
        // on the stack (pushed at modal pause-time); mutate its ability with
        // the resolved mode and clear `pending_trigger_entry` so the resolver
        // may fire this entry.
        let dilemma_chooser = trigger.ability.context.mode_chooser.take();
        if !triggers::finalize_pending_trigger_entry(state, &trigger.ability) {
            // Unexpected dangling cursor: the entry is no longer on the stack.
            // Recover per CR 608.1 (resolution selects the spell or ability on
            // top of the stack, so an entry absent from it is never selected to
            // begin resolving) — record the diagnostic, abandon, and hand back
            // priority instead of panicking (re-normalized next pass; CR 117.3b
            // would give the active player).
            triggers::abandon_ceased_pending_trigger(state, &trigger.ability);
            priority::clear_priority_passes(state);
            return Ok(WaitingFor::Priority { player });
        }
        priority::clear_priority_passes(state);
        // CR 603.3c: no mode needs a
        // target, so the entry is complete and the dilemma is faced now, inside
        // the finisher's own span: an observer that triggers on it is matched
        // here and queued before the drain below runs, so a sibling's mode prompt
        // that surfaces from the drain cannot swallow it (CR 603.2 + CR 603.3b
        // govern the matching and stacking; the span ownership is engine plumbing).
        let span_start = events.len();
        if let Some(chooser) = dilemma_chooser {
            super::ability_utils::emit_face_dilemma_event(chooser, events);
            super::ability_utils::record_face_dilemma_after_stack_placement(
                state,
                Some(chooser),
                events,
            );
        }
        triggers::queue_construction_span(state, events, span_start, span_owner);
        debug_assert!(
            !triggers::is_pending_trigger_construction_active(state),
            "deferred-trigger drain entered with construction still active",
        );
        let drained = match span_owner {
            // CR 113.2c + CR 603.2 + CR 603.3b: Drain siblings deferred behind
            // this modal trigger so each independent instance reaches the stack
            // (issue #416). CR 603.2c: the windows of that drain run on the
            // action buffer, so their ranges are claimed.
            triggers::ConstructionSpanOwner::Finisher => triggers::drain_on_action_buffer(
                state,
                events,
                triggers::drain_deferred_triggers_after_trigger_construction,
            ),
            // CR 603.3b: inside a dispatch window, the enclosing dispatcher's
            // end-of-batch drain places the queue after the batch's remaining
            // siblings; no nested window runs inside this one.
            triggers::ConstructionSpanOwner::EnclosingWindow => None,
        };
        if let Some(waiting_for) = drained {
            return Ok(waiting_for);
        }
    }

    Ok(WaitingFor::Priority { player })
}
